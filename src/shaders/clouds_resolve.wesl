// Clouds temporal resolve (half resolution): blend this frame's noisy cloud march with last
// frame's result, reprojected through the clouds' distance, clamped to this frame's local range
// so nothing ghosts. The jitter changes every frame, so several frames average into a clean
// image.
//
// Interleaved (step 2): the march only did one texel of every 2x2 block this frame (they take
// turns over 4 frames). A texel marched this frame blends its fresh sample in; the other three
// keep their reprojected history, clamped to the fresh samples around them. Where there's no
// history (off screen last frame, the first frame) the fresh samples are upsampled.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

struct Resolve {
    reproj: mat4x4<f32>,
    // x = history valid, y = weight of a fresh sample, z = this frame's texel of each 2x2
    // (0..3), w = interleave step (1 or 2)
    params: vec4<f32>,
}

@group(0) @binding(0) var cur_t: texture_2d<f32>;
@group(0) @binding(1) var dist_t: texture_2d<f32>;
@group(0) @binding(2) var hist_t: texture_2d<f32>;
@group(0) @binding(3) var lin_s: sampler;
@group(0) @binding(4) var<uniform> view: View;
@group(0) @binding(5) var<uniform> rs: Resolve;

fn offset(k: u32) -> vec2<i32> {
    return vec2<i32>(i32(k == 1u || k == 2u), i32(k == 1u || k == 3u));
}

// The fresh samples, bilinearly at half-res texel position `hp` (a float position).
fn upsample(hp: vec2<f32>, off: vec2<i32>, st: f32, qsize: vec2<i32>) -> vec4<f32> {
    let q = (hp - vec2<f32>(off)) / st;
    let q0 = vec2<i32>(floor(q));
    let f = q - vec2<f32>(q0);
    let hi = qsize - 1;
    let a = textureLoad(cur_t, clamp(q0, vec2<i32>(0), hi), 0);
    let b = textureLoad(cur_t, clamp(q0 + vec2<i32>(1, 0), vec2<i32>(0), hi), 0);
    let c = textureLoad(cur_t, clamp(q0 + vec2<i32>(0, 1), vec2<i32>(0), hi), 0);
    let d = textureLoad(cur_t, clamp(q0 + vec2<i32>(1, 1), vec2<i32>(0), hi), 0);
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

@fragment
fn main(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let hp = vec2<i32>(floor(in.position.xy));
    let hsize = vec2<i32>(textureDimensions(hist_t));
    let qsize = vec2<i32>(textureDimensions(cur_t));
    let st = i32(rs.params.w);
    let off = select(vec2<i32>(0), offset(u32(rs.params.z)), st > 1);
    // the nearest texel marched this frame, and whether it is this one
    let rel = hp - off;
    let qp = clamp(vec2<i32>(floor(vec2<f32>(rel) / f32(st))), vec2<i32>(0), qsize - 1);
    let fresh = all(qp * st == rel);
    let cur = textureLoad(cur_t, qp, 0);
    let spatial = select(upsample(vec2<f32>(hp), off, f32(st), qsize), cur, fresh);
    if rs.params.x < 0.5 {
        return spatial;
    }
    // this frame's neighbourhood: the history may not stray outside it
    var mn = cur;
    var mx = cur;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            if i == 0 && j == 0 {
                continue;
            }
            let v = textureLoad(cur_t, clamp(qp + vec2<i32>(i, j), vec2<i32>(0), qsize - 1), 0);
            mn = min(mn, v);
            mx = max(mx, v);
        }
    }
    // where this texel's clouds were on screen last frame
    let div = round(view.viewport.z / f32(hsize.x));
    let fpix = vec2<f32>(hp) * div;
    let uv = (fpix + 0.5) / view.viewport.zw;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let vn = view.view_from_clip * vec4<f32>(ndc, 1.0, 1.0);
    let rd = normalize((view.world_from_view * vec4<f32>(normalize(vn.xyz / vn.w), 0.0)).xyz);
    let d = textureLoad(dist_t, qp, 0).r;
    let pc = rs.reproj * vec4<f32>(rd * d, 1.0);
    if pc.w <= 0.0 {
        return spatial;
    }
    let puv = (pc.xy / pc.w) * vec2<f32>(0.5, -0.5) + 0.5;
    if any(puv < vec2<f32>(0.0)) || any(puv > vec2<f32>(1.0)) {
        return spatial;
    }
    // half texel j sits at full pixel 2j: to the history's sampling coordinates
    let hc = (puv * view.viewport.zw - 0.5) / div;
    let hist = textureSampleLevel(hist_t, lin_s, (hc + 0.5) / vec2<f32>(hsize), 0.0);
    let clamped = clamp(hist, mn, mx);
    if fresh {
        return mix(clamped, cur, rs.params.y);
    }
    return clamped;
}
