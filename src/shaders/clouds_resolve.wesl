// Clouds temporal resolve (half resolution): blend this frame's noisy cloud march with last
// frame's result, reprojected through the clouds' distance, clamped to this frame's local range
// so nothing ghosts. The jitter changes every frame, so ~8 frames average into a clean image.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

struct Resolve {
    reproj: mat4x4<f32>,
    // x = history valid, y = weight of the new frame
    params: vec4<f32>,
}

@group(0) @binding(0) var cur_t: texture_2d<f32>;
@group(0) @binding(1) var dist_t: texture_2d<f32>;
@group(0) @binding(2) var hist_t: texture_2d<f32>;
@group(0) @binding(3) var lin_s: sampler;
@group(0) @binding(4) var<uniform> view: View;
@group(0) @binding(5) var<uniform> rs: Resolve;

@fragment
fn main(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let hp = vec2<i32>(floor(in.position.xy));
    let size = vec2<i32>(textureDimensions(cur_t));
    let cur = textureLoad(cur_t, hp, 0);
    if rs.params.x < 0.5 {
        return cur;
    }
    // this frame's neighbourhood: the history may not stray outside it
    var mn = cur;
    var mx = cur;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            if i == 0 && j == 0 {
                continue;
            }
            let v = textureLoad(cur_t, clamp(hp + vec2<i32>(i, j), vec2<i32>(0), size - 1), 0);
            mn = min(mn, v);
            mx = max(mx, v);
        }
    }
    // where this texel's clouds were on screen last frame
    let div = round(view.viewport.z / f32(size.x));
    let fpix = vec2<f32>(hp) * div;
    let uv = (fpix + 0.5) / view.viewport.zw;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let vn = view.view_from_clip * vec4<f32>(ndc, 1.0, 1.0);
    let rd = normalize((view.world_from_view * vec4<f32>(normalize(vn.xyz / vn.w), 0.0)).xyz);
    let d = textureLoad(dist_t, hp, 0).r;
    let pc = rs.reproj * vec4<f32>(rd * d, 1.0);
    if pc.w <= 0.0 {
        return cur;
    }
    let puv = (pc.xy / pc.w) * vec2<f32>(0.5, -0.5) + 0.5;
    if any(puv < vec2<f32>(0.0)) || any(puv > vec2<f32>(1.0)) {
        return cur;
    }
    // half texel j sits at full pixel 2j: to the history's sampling coordinates
    let hsize = vec2<f32>(size);
    let hc = (puv * view.viewport.zw - 0.5) / div;
    let hist = textureSampleLevel(hist_t, lin_s, (hc + 0.5) / hsize, 0.0);
    let clamped = clamp(hist, mn, mx);
    return mix(clamped, cur, rs.params.y);
}
