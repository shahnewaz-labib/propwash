// Volumetric clouds (see clouds.rs). Two entry points: `main` ray marches the cloud layers for a
// camera view after the main pass and blends them over the scene (premultiplied: clouds + scene
// * transmittance); `shadow_main` (SHADOW_PASS) renders the sunlight that gets through the clouds
// into a top-down map for the ground shaders.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

struct Clouds {
    // xyz = towards the sun, w = shadow texel (m)
    sun_dir: vec4<f32>,
    // rgb = sun illuminance, w = extinction per metre at density 1
    sun_color: vec4<f32>,
    // rgb = sky light on cloud tops, w = earth radius
    amb_top: vec4<f32>,
    // rgb = light from below, w = number of layers
    amb_bottom: vec4<f32>,
    // xy = weather map origin, z = size, w = time
    weather: vec4<f32>,
    // x = max distance, y = haze visibility, z = max steps, w = shadow strength
    params: vec4<f32>,
    // xy = shape noise offset, zw = detail noise offset
    wind: vec4<f32>,
    // base, top, coverage scale, density
    la: array<vec4<f32>, 3>,
    // kind, shape tile, detail tile, detail erosion
    lb: array<vec4<f32>, 3>,
    // x = streak stretch, y = streak direction
    lc: array<vec4<f32>, 3>,
    // shadow map plane (facing the sun) centre, w = half size
    shadow: vec4<f32>,
    shadow_x: vec4<f32>,
    shadow_y: vec4<f32>,
    // x = frame number, y = march resolution divisor
    frame: vec4<f32>,
}

struct MarchOut {
    // rgb = cloud light, a = scene transmittance
    @location(0) color: vec4<f32>,
    // distance to the clouds (light weighted), for reprojection
    @location(1) dist: f32,
}

@group(0) @binding(0) var<uniform> cl: Clouds;
@group(0) @binding(1) var shape_t: texture_3d<f32>;
@group(0) @binding(2) var detail_t: texture_3d<f32>;
@group(0) @binding(3) var repeat_s: sampler;
@group(0) @binding(4) var weather_t: texture_2d<f32>;
@group(0) @binding(5) var clamp_s: sampler;
@group(0) @binding(6) var<uniform> view: View;
@if(MULTISAMPLED)
@group(0) @binding(7) var depth_t: texture_depth_multisampled_2d;
@else
@group(0) @binding(7) var depth_t: texture_depth_2d;

const PI: f32 = 3.14159265;

fn remap(v: f32, l0: f32, h0: f32, l1: f32, h1: f32) -> f32 {
    return l1 + (v - l0) * (h1 - l1) / (h0 - l0);
}

fn hg(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (4.0 * PI * pow(max(1.0 + g2 - 2.0 * g * c, 1e-4), 1.5));
}

fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// Height above sea level, with the Earth curving away from the camera at `o` (xz).
fn altitude(p: vec3<f32>, o: vec2<f32>) -> f32 {
    let d = p.xz - o;
    return p.y + dot(d, d) / (2.0 * cl.amb_top.w);
}

fn weather(xz: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(weather_t, clamp_s, (xz - cl.weather.xy) / cl.weather.z, 0.0);
}

fn coverage(w: vec4<f32>, li: u32) -> f32 {
    if li == 0u {
        return w.r;
    } else if li == 1u {
        return w.g;
    }
    return w.b;
}

// How much cloud there can be at height h (0..1) in the layer, per kind.
// `top` (from the weather map) = how high the clouds reach here, 0..1 of the layer; it varies
// from cloud to cloud and grows over the mountains.
fn profile(kind: f32, h: f32, top: f32) -> f32 {
    if kind < 0.5 {
        // stratus / altostratus: a sheet
        return smoothstep(0.0, 0.25, h) * (1.0 - smoothstep(0.5, 1.0, h));
    } else if kind < 1.5 {
        // stratocumulus: a deck with lumpy, mostly flat tops
        let t = mix(0.45, 1.0, top);
        return smoothstep(0.0, 0.2, h) * (1.0 - smoothstep(t * 0.5, t, h));
    }
    // cumulus: flat bases, towers
    let t = clamp(top, 0.18, 1.0);
    return smoothstep(0.0, 0.05, h) * (1.0 - smoothstep(t * 0.45, t, h));
}

// Cloud density (times the layer density) at p in layer li, h = height in the layer (0..1).
// Without `detail` it is the cheap, rounded shape (for skipping empty air and for light).
fn density(p: vec3<f32>, li: u32, h: f32, detail: bool) -> f32 {
    return density_lod(p, li, h, detail, 1.0);
}

fn density_lod(p: vec3<f32>, li: u32, h: f32, detail: bool, lod: f32) -> f32 {
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    let a = cl.la[li];
    let b = cl.lb[li];
    let w = weather(p.xz);
    // lod < 0: a generous probe for striding through clear air (never misses a thin top)
    // (lod -1 near .. -2 far: a little more generous far away, where the strides are long)
    let probe = select(0.0, 0.04 - 0.16 * (1.0 + lod), lod < 0.0);
    let cov = clamp(coverage(w, li) * a.z, 0.0, 1.0);
    if cov + probe < 0.004 {
        return 0.0;
    }
    var q = (p + vec3<f32>(cl.wind.x, 0.0, cl.wind.y)) / b.y + vec3<f32>(f32(li) * 0.37);
    let st = cl.lc[li];
    if st.x > 1.0 {
        // streaks: squash the noise across the streak direction
        let d = vec2<f32>(cos(st.y), sin(st.y));
        let along = dot(q.xz, d);
        let across = dot(q.xz, vec2<f32>(-d.y, d.x));
        q = vec3<f32>(along / st.x, q.y, across);
    }
    let n = textureSampleLevel(shape_t, repeat_s, q, 0.0);
    // stratocumulus: each cell domes up on its own (billowy tops with hollows between)
    var top = w.a;
    if b.x > 0.5 && b.x < 1.5 {
        top = clamp(top * 0.6 + n.b * 0.75 - 0.15, 0.0, 1.0);
    }
    let prof = profile(b.x, h + select(0.0, -0.05 + 0.1 * (1.0 + lod), lod < 0.0), top);
    if prof <= 0.0 {
        return 0.0;
    }
    let fbm = n.g * 0.625 + n.b * 0.25 + n.a * 0.125;
    var c = clamp(remap(n.r, fbm - 1.0, 1.0, 0.0, 1.0), 0.0, 1.0) * prof;
    c = clamp(remap(c, 1.0 - cov - probe, 1.0, 0.0, 1.0), 0.0, 1.0) * (cov + probe);
    if lod < 0.0 {
        // the probe: the rounded shape with a little less than the average erosion taken off
        return clamp(remap(c, 0.5 * b.w - 0.1, 1.0, 0.0, 1.0), 0.0, 1.0) * a.w;
    }
    if c <= 0.0 || !detail {
        // the cheap shape (for light and shadows): what the detail erodes on average taken off
        let e = clamp(remap(c, 0.5 * b.w, 1.0, 0.0, 1.0), 0.0, 1.0);
        return clamp(e * 3.0, 0.0, 1.0) * a.w;
    }
    // two detail scales at a non-integer ratio, so the pattern never visibly repeats
    let dp = p + vec3<f32>(cl.wind.z, 0.0, cl.wind.w);
    let d1 = textureSampleLevel(detail_t, repeat_s, dp / b.z, 0.0);
    let d2 = textureSampleLevel(detail_t, repeat_s, dp.zyx / (b.z * 2.63) + vec3<f32>(0.31, 0.17, 0.53), 0.0);
    let dfbm = d1.r * 0.45 + d2.g * 0.35 + d1.b * 0.2;
    // wispy at the base, billowy higher up
    let dm = mix(dfbm, 1.0 - dfbm, clamp(h * 5.0, 0.0, 1.0));
    c = clamp(remap(c, dm * b.w * lod, 1.0, 0.0, 1.0), 0.0, 1.0);
    // real clouds end within metres: steepen the edge, saturate the core (less so far away,
    // where an edge thinner than a pixel would only sparkle)
    return clamp(c * mix(1.6, 3.5, lod), 0.0, 1.0) * a.w;
}

// Roots of k t^2 + b t + c = 0 (k >= 0), ascending; x > y when there are none.
fn roots(k: f32, b: f32, c: f32) -> vec2<f32> {
    if k < 1e-13 {
        if abs(b) < 1e-9 {
            return select(vec2<f32>(1.0, 0.0), vec2<f32>(-1e30, 1e30), c <= 0.0);
        }
        let t = -c / b;
        if b > 0.0 {
            return vec2<f32>(-1e30, t);
        }
        return vec2<f32>(t, 1e30);
    }
    let disc = b * b - 4.0 * k * c;
    if disc < 0.0 {
        return vec2<f32>(1.0, 0.0);
    }
    let s = sqrt(disc);
    let q = -0.5 * (b + select(-s, s, b >= 0.0));
    let r1 = q / k;
    var r2 = r1;
    if abs(q) > 1e-20 {
        r2 = c / q;
    }
    return vec2<f32>(min(r1, r2), max(r1, r2));
}

// The first stretch of the ray (from altitude oy, vertical direction dy) between altitudes lo
// and hi, with the Earth's curvature: altitude(t) = oy + dy t + (1 - dy^2) t^2 / 2R.
fn layer_span(oy: f32, dy: f32, lo: f32, hi: f32) -> vec2<f32> {
    let k = (1.0 - dy * dy) / (2.0 * cl.amb_top.w);
    let top = roots(k, dy, oy - hi);
    if top.x > top.y || top.y < 0.0 {
        return vec2<f32>(1.0, 0.0);
    }
    let start = max(top.x, 0.0);
    let bot = roots(k, dy, oy - lo);
    if bot.x <= bot.y && bot.x < top.y {
        if start < bot.x {
            return vec2<f32>(start, min(bot.x, top.y));
        }
        if start < bot.y {
            return vec2<f32>(bot.y, top.y);
        }
    }
    return vec2<f32>(start, top.y);
}

// Optical depth towards the sun from p (cheap shape after the first two samples).
fn light_od(p: vec3<f32>, li: u32, o: vec2<f32>, n: i32, dist: f32) -> f32 {
    let a = cl.la[li];
    let thick = a.y - a.x;
    let sun = cl.sun_dir.xyz;
    var od = 0.0;
    // far away only the big shapes' shadows show: longer steps reach through the whole cloud
    var s = max(clamp(thick * 0.014, 12.0, 50.0), dist * 0.02);
    var t = s * 0.5;
    for (var i = 0; i < n; i++) {
        let q = p + sun * t;
        let h = (altitude(q, o) - a.x) / thick;
        if h >= 1.0 || h <= 0.0 {
            break;
        }
        od += density(q, li, h, i < 1) * s;
        t += s * 1.5;
        s *= 2.4;
    }
    return od * cl.sun_color.w;
}

@fragment
fn main(in: FullscreenVertexOutput) -> MarchOut {
    // this pass runs at half resolution: each texel stands for the top left of its 2x2 full
    // resolution pixels (the composite pass knows that and matches depths)
    // interleaved: this frame marches one texel of every 2x2 block (they take turns)
    let k = u32(cl.frame.x) % 4u;
    let off = select(vec2<f32>(0.0), vec2<f32>(f32(k == 1u || k == 2u), f32(k == 1u || k == 3u)), cl.frame.z > 1.5);
    let hp = floor(in.position.xy) * cl.frame.z + off;
    let fpix = hp * cl.frame.y;
    let uv = (fpix + 0.5) / view.viewport.zw;

    // the ray, built in view space: subtracting the camera position from a world-space point on
    // the near plane loses most of the precision kilometres from the origin
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let vn = view.view_from_clip * vec4<f32>(ndc, 1.0, 1.0);
    let rd = normalize((view.world_from_view * vec4<f32>(normalize(vn.xyz / vn.w), 0.0)).xyz);
    let ro = view.world_position;

    // how far until the scene (terrain, trees, the quad) blocks the view
    let depth = textureLoad(depth_t, vec2<i32>(fpix), 0);
    var t_scene = cl.params.x;
    if depth > 0.0 {
        let vp = view.view_from_clip * vec4<f32>(ndc, depth, 1.0);
        t_scene = min(t_scene, length(vp.xyz / vp.w));
    }

    // the stretch of the ray in each layer, nearest first
    let nl = u32(cl.amb_bottom.w);
    var spans: array<vec3<f32>, 3>;
    for (var i = 0u; i < 3u; i++) {
        spans[i] = vec3<f32>(1.0, 0.0, f32(i));
        if i < nl {
            let s = layer_span(ro.y, rd.y, cl.la[i].x, cl.la[i].y);
            spans[i] = vec3<f32>(s.x, min(s.y, t_scene), f32(i));
        }
    }
    for (var i = 0u; i < 2u; i++) {
        for (var j = 0u; j < 2u - i; j++) {
            if spans[j].x > spans[j + 1u].x {
                let tmp = spans[j];
                spans[j] = spans[j + 1u];
                spans[j + 1u] = tmp;
            }
        }
    }

    let sun = cl.sun_dir.xyz;
    let mu = dot(rd, sun);
    // phase for three scattering octaves (each blurrier than the last): strong forward lobe
    // (the silver lining), some back scattering
    var ph: array<f32, 3>;
    var c = 1.0;
    for (var o = 0; o < 3; o++) {
        ph[o] = mix(hg(mu, 0.8 * c), hg(mu, -0.3 * c), 0.3);
        c *= 0.5;
    }
    // a different jitter every frame (golden ratio steps): the temporal resolve averages it
    let jitter = fract(ign(hp) + cl.frame.x * 0.618034);
    var dsum = 0.0;
    var wsum = 0.0;
    var tr = 1.0;
    var col = vec3<f32>(0.0);
    var haze = 0.0;
    var budget = i32(cl.params.z);
    let sigma0 = cl.sun_color.w;

    for (var si = 0u; si < 3u; si++) {
        let span = spans[si];
        if span.x >= span.y || tr < 0.02 || budget <= 0 {
            continue;
        }
        let li = u32(span.z);
        let a = cl.la[li];
        let thick = a.y - a.x;
        // big strides through clear air on the cheap shape; on hitting cloud, step back and
        // walk through it in fine steps (finer close up), back to striding once out of it
        let fine0 = clamp(thick / 120.0, 6.0, 40.0);
        var t = span.x;
        var fine = false;
        var empty = 0;
        var first = true;
        loop {
            if t >= span.y || tr < 0.01 || budget <= 0 {
                break;
            }
            budget -= 1;
            // steps lengthen as the budget runs down, so a long grazing ray still gets through
            // the whole layer instead of stopping short
            let used = cl.params.z - f32(budget);
            let dt_fine = max(fine0, t * 0.006) * (1.0 + used / 90.0);
            let dt_coarse = dt_fine * 4.0;
            if !fine {
                // the first stride starts at a random fraction, so the bands of the steps
                // become fine noise
                let tj = select(t, t + dt_coarse * jitter, first);
                first = false;
                let p = ro + rd * tj;
                let h = (altitude(p, ro.xz) - a.x) / thick;
                // the probe gets more generous with distance, where the strides are long
                if density_lod(p, li, h, false, -1.0 - smoothstep(4000.0, 20000.0, tj)) <= 0.0 {
                    t = tj + dt_coarse;
                    continue;
                }
                fine = true;
                empty = 0;
                t = max(span.x, tj - dt_coarse + dt_fine * jitter);
                continue;
            }
            let p = ro + rd * t;
            let h = (altitude(p, ro.xz) - a.x) / thick;
            // fine detail fades out with distance (it would only shimmer)
            let den = density_lod(p, li, h, true, 1.0 - smoothstep(2500.0, 12000.0, t));
            if den > 0.0 {
                empty = 0;
                let sig = den * sigma0;
                let od = light_od(p, li, ro.xz, select(4, 2, t > 5000.0), t);
                // single scattering with the full phase (silver linings), a blurrier second
                // order, and light that has bounced around inside the cloud many times, which
                // is what makes a sunlit cumulus nearly white whichever way you look at it
                let ls = ph[0] * exp(-od) + 0.6 * ph[1] * exp(-0.35 * od)
                    + 0.26 * (0.75 * exp(-0.15 * od) + 0.25 * exp(-0.05 * od));
                // a little darker inside the cloud mass than at its edges (sky light is blocked)
                let hh = clamp(h, 0.0, 1.0);
                let amb = mix(cl.amb_bottom.rgb, cl.amb_top.rgb, hh * hh * (3.0 - 2.0 * hh)) * (1.0 - 0.25 * clamp(den, 0.0, 1.0));
                let rad = (cl.sun_color.rgb * ls + amb) * view.exposure;
                let step_t = exp(-sig * dt_fine);
                let e = exp(-t / cl.params.y);
                col += tr * (1.0 - step_t) * rad * e;
                let wgt = tr * (1.0 - step_t);
                dsum += wgt * t;
                wsum += wgt;
                haze += tr * (1.0 - step_t) * (1.0 - e);
                tr *= step_t;
            } else {
                empty += 1;
                if empty > 4 {
                    fine = false;
                }
            }
            t += dt_fine;
        }
    }
    // premultiplied: rgb = cloud light reaching the camera, a = how much of the scene still
    // shows (through the gaps, and in place of clouds lost in the haze)
    var out: MarchOut;
    out.color = vec4<f32>(col, clamp(tr + haze, 0.0, 1.0));
    out.dist = select(min(t_scene, 30000.0), dsum / wsum, wsum > 1e-4);
    return out;
}

// Sunlight transmitted through the clouds along the sun line through this texel. The texture
// lies in the sun light's own frame (as Bevy projects light textures: local x = 1 - 2u,
// y = 2v - 1, scaled by the half size), so every point on that line, the ground included, reads
// this texel.
@fragment
fn shadow_main(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let half = cl.shadow.w;
    let lx = 1.0 - 2.0 * in.uv.x;
    let ly = 2.0 * in.uv.y - 1.0;
    let w0 = cl.shadow.xyz + (cl.shadow_x.xyz * lx + cl.shadow_y.xyz * ly) * half;
    let sun = cl.sun_dir.xyz;
    let sy = max(sun.y, 0.03);
    let nl = u32(cl.amb_bottom.w);
    var od = 0.0;
    for (var li = 0u; li < 3u; li++) {
        if li >= nl {
            break;
        }
        let a = cl.la[li];
        let thick = a.y - a.x;
        let s0 = (a.x - w0.y) / sy;
        let s1 = (a.y - w0.y) / sy;
        let n = 12;
        let ds = (s1 - s0) / f32(n);
        for (var i = 0; i < n; i++) {
            let q = w0 + sun * (s0 + (f32(i) + 0.5) * ds);
            od += density(q, li, (q.y - a.x) / thick, false) * ds;
        }
    }
    // a cloud's shadow is never pitch black: light scatters through and around it
    let tr = mix(1.0, 0.15 + 0.85 * exp(-od * cl.sun_color.w * 0.5), cl.params.w);
    return vec4<f32>(tr, tr, tr, 1.0);
}
