// Clouds composite: upsample the half resolution cloud image over the scene. Each full
// resolution pixel takes the four nearest cloud texels, weighted by distance and by how well the
// depth each of them was marched against matches its own, so clouds stay sharp against
// mountains, trees and the quad without halos.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

@group(0) @binding(0) var half_t: texture_2d<f32>;
@group(0) @binding(1) var<uniform> view: View;
@if(MULTISAMPLED)
@group(0) @binding(2) var depth_t: texture_depth_multisampled_2d;
@else
@group(0) @binding(2) var depth_t: texture_depth_2d;

// view distance (sky = very far) for a full resolution pixel
fn dist_at(pix: vec2<i32>) -> f32 {
    let size = vec2<i32>(view.viewport.zw);
    let p = clamp(pix, vec2<i32>(0), size - 1);
    let depth = textureLoad(depth_t, p, 0);
    if depth <= 0.0 {
        return 1e7;
    }
    let uv = (vec2<f32>(p) + 0.5) / view.viewport.zw;
    let vp = view.view_from_clip * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return length(vp.xyz / vp.w);
}

@fragment
fn main(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let pix = vec2<i32>(floor(in.position.xy));
    let d0 = dist_at(pix);
    // cloud texel i was marched at full pixel div*i (div = 2 at half resolution, 1 at full)
    let hsize = vec2<i32>(textureDimensions(half_t));
    let div = round(view.viewport.z / f32(hsize.x));
    let hp = vec2<f32>(pix) / div;
    let i0 = vec2<i32>(floor(hp));
    let f = hp - vec2<f32>(i0);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    var best = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    var best_err = 1e9;
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let o = vec2<i32>(i, j);
            let h = clamp(i0 + o, vec2<i32>(0), hsize - 1);
            let v = textureLoad(half_t, h, 0);
            let d = dist_at(h * i32(div));
            let err = abs(log(d) - log(d0));
            let bw = select(1.0 - f.x, f.x, i == 1) * select(1.0 - f.y, f.y, j == 1);
            let w = (bw + 1e-3) / (1e-3 + err * err * 400.0);
            acc += v * w;
            wsum += w;
            if err < best_err {
                best_err = err;
                best = v;
            }
        }
    }
    // no neighbour at this depth (a thin twig against the sky): take the closest match
    var c = select(acc / max(wsum, 1e-6), best, best_err > 0.2);
    return vec4<f32>(c.rgb, clamp(c.a, 0.0, 1.0));
}
