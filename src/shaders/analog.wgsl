// FPV video: fisheye lens remap, then either analog (chroma bleed, grain, scanlines, and
// signal-dependent breakup: line jitter, tearing bands, colour loss, snow, dropped frames) or
// digital (clean HD; a weak link lowers the bitrate: softer picture, then macroblocks).

struct UiVertexOutput {
    @location(0) uv: vec2<f32>,
    @location(1) border_widths: vec4<f32>,
    @location(2) border_radius_x: vec4<f32>,
    @location(3) border_radius_y: vec4<f32>,
    @location(4) @interpolate(flat) size: vec2<f32>,
    @builtin(position) position: vec4<f32>,
};

struct Params {
    // x = time (s), y = signal quality 0..1, z = base grain, w = tan(corner angle) (0 = no fisheye)
    a: vec4<f32>,
    // x = corner angle (rad), y = battery sag 0..1, z = mode (0 clean, 1 analog, 2 digital),
    // w = picture aspect ratio
    b: vec4<f32>,
};

@group(1) @binding(0) var<uniform> p: Params;
@group(1) @binding(1) var video: texture_2d<f32>;
@group(1) @binding(2) var video_sampler: sampler;
@group(1) @binding(3) var osd_tex: texture_2d<f32>;
@group(1) @binding(4) var osd_sampler: sampler;

fn hash21(v: vec2<f32>) -> f32 {
    let q = fract(v * vec2<f32>(123.34, 456.21));
    let r = q + dot(q, q + 45.32);
    return fract(r.x * r.y);
}

// Equidistant fisheye: output radius ∝ angle; look up the matching ray in the rectilinear render.
fn lens(uv: vec2<f32>) -> vec2<f32> {
    if (p.a.w <= 0.0) {
        return uv;
    }
    let diag = sqrt(1.0 + p.b.w * p.b.w);
    let aspect = vec2<f32>(p.b.w / diag, 1.0 / diag); // normalised so the corner has radius 1
    let q = (uv * 2.0 - 1.0) * aspect;
    let r = length(q);
    if (r < 1e-5) {
        return uv;
    }
    let theta = r * p.b.x;
    let t = tan(theta) / p.a.w;
    return (q / r * t / aspect) * 0.5 + 0.5;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    let time = p.a.x;
    let quality = clamp(p.a.y, 0.0, 1.0);
    let bad = 1.0 - quality;
    let analog = select(0.0, 1.0, p.b.z > 0.5 && p.b.z < 1.5);
    let frame = floor(time * 50.0); // PAL field rate
    if (p.b.z > 1.5) {
        return digital(in.uv, quality, time);
    }

    var uv = in.uv;
    if (analog > 0.5) {
        // Sync trouble: per-line horizontal jitter, a tearing band, and vertical roll when very weak.
        let line = floor(uv.y * 288.0);
        uv.x += (hash21(vec2<f32>(line, frame)) - 0.5) * 0.03 * bad * bad;
        let band_y = fract(time * 0.37 + hash21(vec2<f32>(floor(time * 2.0), 7.0)));
        let band = smoothstep(0.08, 0.0, abs(uv.y - band_y)) * smoothstep(0.3, 0.6, bad);
        uv.x += band * 0.06 * (hash21(vec2<f32>(line, frame + 3.0)) - 0.3);
        uv.y = fract(uv.y + smoothstep(0.8, 1.0, bad) * hash21(vec2<f32>(floor(time * 6.0), 3.0)) * 0.15);
    }

    let luv = lens(uv);
    let inside = all(luv >= vec2<f32>(0.0)) && all(luv <= vec2<f32>(1.0));
    var col = textureSampleLevel(video, video_sampler, clamp(luv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    if (!inside) {
        col = vec3<f32>(0.0);
    }
    // The OSD chip inserts its characters into the video signal on the quad: not lens-distorted,
    // but it does ride along with the sync jitter and gets the same noise below.
    let o = textureSampleLevel(osd_tex, osd_sampler, uv, 0.0);
    let video_col = col;
    col = mix(col, o.rgb, o.a);
    if (analog < 0.5) {
        return vec4<f32>(col, 1.0);
    }

    // Composite video: luma is sharp-ish, chroma smears to the right; weak signal kills colour.
    let smear = textureSampleLevel(video, video_sampler, clamp(luv + vec2<f32>(0.006, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let y = luma(col);
    let chroma = ((video_col + smear) * 0.5 - luma((video_col + smear) * 0.5)) * (1.0 - o.a);
    let saturation = 0.85 * smoothstep(0.12, 0.5, quality);
    col = vec3<f32>(y) + chroma * saturation;

    // Grain + snow.
    let pix = floor(in.uv * vec2<f32>(720.0, 576.0));
    let n = hash21(pix + vec2<f32>(frame * 17.0, frame * 31.0));
    let grain = p.a.z + 0.12 * p.b.y + 0.7 * bad * bad;
    col += (n - 0.5) * grain;
    if (n > 1.0 - 0.12 * bad * bad * bad) {
        col = vec3<f32>(1.0);
    }

    // Occasional fully dropped fields when the link is nearly gone.
    if (hash21(vec2<f32>(frame, 11.0)) < bad * bad * bad * 0.6) {
        col = vec3<f32>(n * 0.8);
    }

    // Scanlines + soft vignette.
    let scan = 0.93 + 0.07 * sin(in.uv.y * 576.0 * 3.14159);
    let d = (in.uv - 0.5) * vec2<f32>(1.0, 0.9);
    let vignette = 1.0 - 0.35 * dot(d, d) * 2.0;
    col *= scan * vignette;

    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// Digital lens: between rectilinear and fisheye, r ~ a*angle + (1-a)*tan(angle). Must match
// DIGITAL_LENS_MIX in video.rs. Returns the matching point in the rectilinear render.
const DIGITAL_LENS_MIX: f32 = 0.5;

fn lens_digital(uv: vec2<f32>, radial_scale: f32) -> vec2<f32> {
    let corner = p.b.x;
    if (corner <= 0.0) {
        return (uv - 0.5) * radial_scale + 0.5;
    }
    let diag = sqrt(1.0 + p.b.w * p.b.w);
    let aspect = vec2<f32>(p.b.w / diag, 1.0 / diag);
    let q = (uv * 2.0 - 1.0) * aspect;
    let r = length(q) * radial_scale;
    if (r < 1e-5) {
        return uv;
    }
    let a = DIGITAL_LENS_MIX;
    let gc = a * corner + (1.0 - a) * tan(corner);
    let goal = r * gc;
    var th = r * corner;
    for (var i = 0; i < 5; i++) {
        let c = cos(th);
        let f = a * th + (1.0 - a) * tan(th) - goal;
        th = clamp(th - f / (a + (1.0 - a) / (c * c)), 0.0, 1.55);
    }
    let t = tan(th) / tan(corner);
    return (normalize(q) * t / aspect) * 0.5 + 0.5;
}

// Sample the render where the lens squeezes it: spread a few taps over the pixel's footprint so
// the edges don't shimmer (the render has no mipmaps).
fn sample_footprint(uv: vec2<f32>, dims: vec2<f32>) -> vec3<f32> {
    let dx = dpdx(uv) * dims;
    let dy = dpdy(uv) * dims;
    let fp = max(length(dx), length(dy));
    let c = textureSampleLevel(video, video_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    if (fp < 1.3) {
        return c;
    }
    let ox = dpdx(uv) * 0.3;
    let oy = dpdy(uv) * 0.3;
    var acc = c;
    acc += textureSampleLevel(video, video_sampler, clamp(uv + ox + oy, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    acc += textureSampleLevel(video, video_sampler, clamp(uv - ox + oy, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    acc += textureSampleLevel(video, video_sampler, clamp(uv + ox - oy, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    acc += textureSampleLevel(video, video_sampler, clamp(uv - ox - oy, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    return acc / 5.0;
}

// Digital HD link (DJI O4-like): a clean, sharp 1080p picture with a wide lens (slight colour
// fringing and vignetting towards the corners). As the link weakens the encoder drops bitrate
// (softer picture), then 16x16 macroblocks smear or go flat. The OSD is drawn on top by the
// goggles, so it stays sharp. Stutter/freezes are done on the CPU (the camera stops rendering).
fn digital(uv0: vec2<f32>, quality: f32, time: f32) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(video));
    let luv = lens_digital(uv0, 1.0);
    let inside = all(luv >= vec2<f32>(0.0)) && all(luv <= vec2<f32>(1.0));
    let suv = clamp(luv, vec2<f32>(0.0), vec2<f32>(1.0));
    var col = sample_footprint(suv, dims);

    // Lateral chromatic aberration: red lands a hair further out than blue, towards the corners.
    let rc = length((uv0 - 0.5) * vec2<f32>(p.b.w, 1.0)) / length(vec2<f32>(p.b.w, 1.0) * 0.5);
    let ca = 0.0035 * rc * rc;
    if (ca > 0.0004) {
        let r_uv = lens_digital(uv0, 1.0 + ca);
        let b_uv = lens_digital(uv0, 1.0 - ca);
        col.r = textureSampleLevel(video, video_sampler, clamp(r_uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).r * 0.6 + col.r * 0.4;
        col.b = textureSampleLevel(video, video_sampler, clamp(b_uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).b * 0.6 + col.b * 0.4;
    }

    // Low bitrate: lose fine detail.
    let soft = smoothstep(0.7, 0.2, quality);
    if (soft > 0.0) {
        let r = soft * 2.5 / dims * (dims.y / 1080.0);
        var acc = col;
        acc += textureSampleLevel(video, video_sampler, suv + vec2<f32>(r.x, 0.0), 0.0).rgb;
        acc += textureSampleLevel(video, video_sampler, suv - vec2<f32>(r.x, 0.0), 0.0).rgb;
        acc += textureSampleLevel(video, video_sampler, suv + vec2<f32>(0.0, r.y), 0.0).rgb;
        acc += textureSampleLevel(video, video_sampler, suv - vec2<f32>(0.0, r.y), 0.0).rgb;
        col = acc / 5.0;
    }

    // Macroblocks: corrupted blocks show a stale/shifted patch or go flat, with chroma errors.
    let corrupt = smoothstep(0.45, 0.05, quality);
    if (corrupt > 0.0) {
        let bsize = 16.0 / vec2<f32>(1920.0, 1080.0);
        let block = floor(suv / bsize);
        let tick = floor(time * 12.0);
        let h = hash21(block + vec2<f32>(tick * 1.7, tick * 3.1));
        // corruption spreads along rows like a real decoder error
        let row = hash21(vec2<f32>(block.y, tick));
        if (h < corrupt * 0.55 || (row < corrupt * 0.25 && block.x > row * 120.0)) {
            let shift = (vec2<f32>(hash21(block + 3.0), hash21(block + 7.0)) - 0.5) * bsize * 3.0;
            let sub = (floor(suv / (bsize * 0.25)) + 0.5) * bsize * 0.25; // 4x4 detail only
            var b = textureSampleLevel(video, video_sampler, clamp(sub + shift, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
            if (hash21(block + tick) < 0.3) {
                b = textureSampleLevel(video, video_sampler, (block + 0.5) * bsize, 0.0).rgb; // flat
            }
            let tint = vec3<f32>(0.94, 1.05, 0.95) + (hash21(block * 1.3) - 0.5) * vec3<f32>(0.14, -0.08, 0.14);
            col = b * mix(vec3<f32>(1.0), tint, corrupt * 0.7);
        }
    }
    // Lens vignetting, and a little dither so sky gradients don't band.
    col *= 1.0 - 0.22 * pow(rc, 2.6);
    col += (hash21(uv0 * dims + fract(time) * 91.0) - 0.5) / 255.0;
    if (!inside) {
        col = vec3<f32>(0.0);
    }
    let o = textureSampleLevel(osd_tex, osd_sampler, uv0, 0.0);
    col = mix(col, o.rgb, o.a);
    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
