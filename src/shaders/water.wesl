// Ocean surface: a StandardMaterial extension. Waves are summed directional (deep-water) waves
// travelling towards the beach; colour comes from the water depth (a depth map baked from the
// terrain): sand showing through turquoise shallows, deep blue-green further out, caustics on the
// shallow sand, and breaking-wave foam bands rolling in to the waterline. Reflections of the sky
// and the sun glint come from Bevy's PBR lighting (atmosphere environment map + the sun).

import bevy_pbr::render::{
    pbr_fragment::pbr_input_from_standard_material,
    forward_io::{VertexOutput, FragmentOutput},
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
    mesh_view_bindings::{globals, view},
};

struct WaterParams {
    // x = sea level, y = depth map reach (m), z = depth map max depth (m)
    a: vec4<f32>,
    // xy = depth map centre (world xz), z = reach along z
    b: vec4<f32>,
    // rgb = sea bed colour (0 = sand)
    c: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> water: WaterParams;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var depth_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var depth_samp: sampler;

fn hash2(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(127.1, 311.7));
    let r = q + dot(q, q + 34.53);
    return fract(r.x * r.y);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2<f32>(1.0, 0.0));
    let c = hash2(i + vec2<f32>(0.0, 1.0));
    let d = hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// Slope (dh/dx, dh/dz) of the wave field. Short waves fade out with distance (no shimmer).
fn wave_slope(p: vec2<f32>, t: f32, dist: f32, calm: f32, state: f32) -> vec2<f32> {
    var g = vec2<f32>(0.0);
    // (direction angle in radians from +X, wavelength m, steepness)
    let waves = array<vec3<f32>, 16>(
        vec3<f32>(1.57, 27.0, 0.04),
        vec3<f32>(1.31, 17.3, 0.05),
        vec3<f32>(1.93, 11.9, 0.055),
        vec3<f32>(1.12, 7.7, 0.06),
        vec3<f32>(2.21, 5.6, 0.065),
        vec3<f32>(1.68, 4.1, 0.07),
        vec3<f32>(0.83, 2.9, 0.07),
        vec3<f32>(2.57, 2.13, 0.07),
        vec3<f32>(1.44, 1.57, 0.07),
        vec3<f32>(0.37, 1.13, 0.065),
        vec3<f32>(2.93, 0.83, 0.065),
        vec3<f32>(1.79, 0.61, 0.06),
        vec3<f32>(0.61, 0.44, 0.06),
        vec3<f32>(2.36, 0.33, 0.055),
        vec3<f32>(1.05, 0.24, 0.05),
        vec3<f32>(3.4, 0.17, 0.045),
    );
    // domain warp so the crests aren't perfectly straight lines
    let wp = p + vec2<f32>(vnoise(p * 0.035 + 3.1), vnoise(p * 0.035 + 7.7)) * 14.0;
    for (var i = 0; i < 16; i++) {
        let w = waves[i];
        let k = 6.28318 / w.y;
        let omega = sqrt(9.81 * k);
        let d = vec2<f32>(cos(w.x), sin(w.x));
        let fade = 1.0 - smoothstep(w.y * 30.0, w.y * 160.0, dist);
        // long swell calms down over the shallows (the energy goes into the breakers)
        // (a calm sea: the long swell nearly gone, the ripples less so)
        let amp = w.z * fade * mix(1.0, 0.35, calm * step(2.0, w.y)) * mix(state, sqrt(state), step(w.y, 2.0));
        g += d * amp * cos(k * dot(d, wp) - omega * t + f32(i) * 1.7);
    }
    return g;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let t = globals.time;
    let P = in.world_position.xyz;
    let p = P.xz;
    let to_eye = view.world_position.xyz - P;
    let dist = length(to_eye);
    let V = to_eye / max(dist, 1e-4);

    // Water depth under this point (the swell moves the surface a few cm).
    let reach = vec2<f32>(water.a.y, select(water.a.y, water.b.z, water.b.z > 0.0));
    let duv = (p - water.b.xy) / reach * 0.5 + 0.5;
    var depth = water.a.z;
    if (all(duv > vec2<f32>(0.0)) && all(duv < vec2<f32>(1.0))) {
        depth = textureSampleLevel(depth_tex, depth_samp, duv, 0.0).r * water.a.z;
    }
    depth = max(depth + (P.y - water.a.x), 0.0);
    let shallow = 1.0 - smoothstep(0.0, 4.0, depth);

    // Waves. Far away they're smaller than a pixel: the sea turns into a slightly rough mirror.
    let far = smoothstep(40.0, 600.0, dist);
    let state = select(1.0, water.a.w, water.a.w > 0.0);
    let g = wave_slope(p, t, dist, shallow, state) * (1.0 - 0.75 * far);
    var N = normalize(vec3<f32>(-g.x, 1.0, -g.y));

    // Colour seen through the water: sand fading into blue-green with depth along the view ray.
    let path = depth * (1.0 + 1.0 / max(V.y, 0.2));
    let trans = exp(-path * vec3<f32>(0.42, 0.085, 0.06));
    let sand = select(vec3<f32>(0.5, 0.43, 0.3), water.c.rgb, water.c.r + water.c.g > 0.0);
    // caustics: interfering warped ripples, bright where they line up (no grid alignment)
    let a = p * 1.4;
    let w1 = sin(dot(a, vec2<f32>(0.83, 0.55)) * 2.3 + sin(dot(a, vec2<f32>(-0.4, 0.92)) * 1.7 + t * 0.9) * 1.3 + t * 0.8);
    let w2 = sin(dot(a, vec2<f32>(-0.62, 0.78)) * 2.1 + sin(dot(a, vec2<f32>(0.95, 0.3)) * 1.5 - t * 0.7) * 1.4 - t * 0.7);
    let w3 = sin(dot(a, vec2<f32>(0.12, -0.99)) * 2.6 + sin(dot(a, vec2<f32>(0.7, 0.7)) * 1.3 + t * 0.6) * 1.2 + t * 0.5);
    let caustic = pow(1.0 - abs(w1 + w2 + w3) / 3.0, 9.0);
    let bed = sand * (0.8 + 0.7 * caustic * (1.0 - smoothstep(0.2, 3.0, depth)));
    let body = vec3<f32>(0.006, 0.045, 0.06);
    var base = bed * trans + body * (vec3<f32>(1.0) - trans);

    // Foam: breaking-wave bands rolling towards the beach, and the swash line at the edge.
    let wobble = vnoise(p * 0.25 + vec2<f32>(0.0, t * 0.05)) * 0.6 + vnoise(p * 1.1) * 0.25;
    let phase = fract(depth * 0.75 + t * 0.11 + wobble);
    let breaker = smoothstep(0.82, 0.97, phase) * (1.0 - smoothstep(0.15, 0.3 + 1.5 * state, depth)) * smoothstep(0.0, 0.08, depth);
    let lace = smoothstep(0.35, 0.75, vnoise(p * 3.0 + t * 0.3) * 0.7 + vnoise(p * 9.0 - t * 0.2) * 0.3);
    let edge = (1.0 - smoothstep(0.0, 0.1 + 0.08 * wobble, depth));
    let foam = clamp(breaker * (0.4 + 0.6 * lace) + edge * (0.5 + 0.5 * lace), 0.0, 1.0);
    base = mix(base, vec3<f32>(0.88, 0.9, 0.9), foam);
    N = normalize(mix(N, vec3<f32>(0.0, 1.0, 0.0), foam * 0.7));

    // A wave facet can't reflect what's below the horizon (it would see more water, not the
    // ground): tilt such normals back up so reflections stay on the sky.
    let R = reflect(-V, N);
    N = normalize(mix(N, vec3<f32>(0.0, 1.0, 0.0), smoothstep(0.06, -0.15, R.y)));

    pbr_input.material.base_color = vec4<f32>(base, 1.0);
    pbr_input.material.perceptual_roughness = mix(mix(0.05, 0.2, far), 0.75, foam);
    pbr_input.material.reflectance = vec3<f32>(mix(0.35, 0.1, foam));
    pbr_input.N = N;

    var out: FragmentOutput;
    out.color = apply_pbr_lighting(pbr_input);
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}
