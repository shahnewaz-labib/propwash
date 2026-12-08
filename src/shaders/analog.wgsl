// Analog FPV video: fisheye lens remap, chroma bleed, grain, scanlines, and signal-dependent
// breakup (line jitter, tearing bands, colour loss, snow, dropped frames).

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
    // x = corner angle (rad), y = battery sag 0..1, z = analog effects on (1) / off (0), w = unused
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
    let aspect = vec2<f32>(0.8, 0.6); // 4:3, normalised so the corner has radius 1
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
    let analog = p.b.z;
    let frame = floor(time * 50.0); // PAL field rate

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
