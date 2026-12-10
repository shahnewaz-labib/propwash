// Camera motion blur from depth and the camera's last pose (see blur.rs).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var screen: texture_2d<f32>;
@if(MULTISAMPLED)
@group(0) @binding(1) var depth_t: texture_depth_multisampled_2d;
@else
@group(0) @binding(1) var depth_t: texture_depth_2d;
@group(0) @binding(2) var samp: sampler;

struct Blur {
    reproj: mat4x4<f32>,
    view_from_clip: mat4x4<f32>,
    // x = shutter, y = samples, z = frame, w = longest blur (fraction of the picture)
    params: vec4<f32>,
}
@group(0) @binding(3) var<uniform> b: Blur;

fn ign(p: vec2<f32>, frame: f32) -> f32 {
    let q = p + 5.588238 * frame;
    return fract(52.9829189 * fract(dot(q, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn main(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(screen));
    let dsize = vec2<f32>(textureDimensions(depth_t));
    let px = vec2<i32>(in.uv * dsize);
    let d = textureLoad(depth_t, px, 0);
    // this pixel in view space (homogeneous: the sky at infinite depth is a direction, w = 0)
    let v = b.view_from_clip * vec4<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0, d, 1.0);
    // where last frame's camera saw it
    let pc = b.reproj * v;
    let base = textureSampleLevel(screen, samp, in.uv, 0.0);
    if pc.w <= 1e-6 {
        return base;
    }
    let prev = vec2<f32>(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
    // the distance it moved while the shutter was open (capped: a snap turn shouldn't smear
    // the whole picture)
    var exposure = (in.uv - prev) * b.params.x;
    let len = length(exposure);
    if len > b.params.w {
        exposure *= b.params.w / len;
    }
    if len * size.x < 0.5 {
        return base;
    }
    let n = i32(b.params.y);
    let noise = ign(in.position.xy, b.params.z);
    var acc = vec4<f32>(0.0);
    var total = 0.0;
    for (var i = -n; i < n; i++) {
        let uv = in.uv + 0.5 * exposure * (f32(i) + noise) / f32(n);
        if uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 {
            continue;
        }
        acc += textureSampleLevel(screen, samp, uv, 0.0);
        total += 1.0;
    }
    if total < 1.0 {
        return base;
    }
    return acc / total;
}
