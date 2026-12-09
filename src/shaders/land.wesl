// Land surface for the "hills" maps: a StandardMaterial extension that paints the ground from two
// land cover maps (forest, fields, town, tea / gravel, beach, rock, gardens) with procedural
// detail: individual tree crowns in the forest (the same cells the 3D trees use, so the two line
// up), patchwork fields with crop rows, tea terraces along the contours, pebbles, rock and snow.
// Everything fades to its average colour once it gets smaller than a pixel, so nothing shimmers.

import bevy_pbr::render::{
    pbr_fragment::pbr_input_from_standard_material,
    forward_io::{VertexOutput, FragmentOutput},
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
    mesh_view_bindings::view,
};

struct LandParams {
    // xy = cover map origin (world xz), z = cover map size (m), w = seed
    rect: vec4<f32>,
    // x = 3D tree range (m), y = tree cell (m), z = sea level, w = snow line (m)
    trees: vec4<f32>,
    // x = conifer threshold (of 256), y = grass dryness
    misc: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> land: LandParams;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var cover_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var cover_a_s: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var cover_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var cover_b_s: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var noise_t: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var noise_s: sampler;

// Same integer hash as terrain.rs `hash`.
fn hash_u(ix: i32, iy: i32, seed: u32) -> u32 {
    var h = (bitcast<u32>(ix) * 0x8da6b343u) ^ (bitcast<u32>(iy) * 0xd8163841u) ^ (seed * 0xcb1ab31fu);
    h = h ^ (h >> 13u);
    h = h * 0x5bd1e995u;
    return h ^ (h >> 15u);
}

fn byte(k: u32, shift: u32) -> f32 {
    return f32((k >> shift) & 0xffu) / 255.0;
}

// Same palette as hills_render.rs `tree_color`.
fn tree_color(v: u32) -> vec3<f32> {
    let pick = byte(v, 0u);
    let shade = 0.8 + 0.4 * byte(v, 8u);
    var c = vec3<f32>(0.11, 0.1, 0.06);
    if (pick < 0.62) {
        c = vec3<f32>(0.045, 0.085, 0.03);
    } else if (pick < 0.8) {
        c = vec3<f32>(0.07, 0.1, 0.035);
    } else if (pick < 0.9) {
        c = vec3<f32>(0.16, 0.13, 0.03);
    } else if (pick < 0.96) {
        c = vec3<f32>(0.2, 0.09, 0.025);
    }
    return c * shade;
}

fn cover_uv(p: vec2<f32>) -> vec2<f32> {
    return (p - land.rect.xy) / land.rect.z;
}

fn in_rect(uv: vec2<f32>) -> f32 {
    let e = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    return smoothstep(0.0, 0.01, e);
}

fn noise_at(p: vec2<f32>, scale: f32) -> vec4<f32> {
    return textureSampleLevel(noise_t, noise_s, p / scale, 0.0);
}

struct Canopy {
    color: vec3<f32>,
    cover: f32,
    tilt: vec2<f32>,
}

// The nearest tree crown over this point (3x3 cells around it).
fn canopy(p: vec2<f32>) -> Canopy {
    let cell = land.trees.y;
    let seed = u32(land.rect.w);
    let base = vec2<i32>(floor(p / cell));
    var out: Canopy;
    out.color = vec3<f32>(0.0);
    out.cover = 0.0;
    out.tilt = vec2<f32>(0.0);
    var best = 1.0;
    for (var dz = -1; dz <= 1; dz++) {
        for (var dx = -1; dx <= 1; dx++) {
            let ij = base + vec2<i32>(dx, dz);
            let k = hash_u(ij.x, ij.y, seed + 500u);
            let c = (vec2<f32>(ij) + vec2<f32>(0.15 + 0.7 * byte(k, 0u), 0.15 + 0.7 * byte(k, 8u))) * cell;
            let dens = textureSampleLevel(cover_a, cover_a_s, cover_uv(c), 0.0).r;
            if (byte(k, 16u) >= dens * 0.97) {
                continue;
            }
            let v = hash_u(ij.x, ij.y, seed + 501u);
            var r = 3.2 + 2.2 * byte(k, 24u);
            if ((v & 0xffu) < u32(land.misc.x)) {
                r = r * 0.6;
            }
            let f = length(p - c) / r;
            if (f < best) {
                best = f;
                out.color = tree_color(v >> 8u);
                out.tilt = (p - c) / r;
                out.cover = 1.0;
            }
        }
    }
    // dome shading: bright tops, darker rims
    out.color = out.color * (0.55 + 0.5 * sqrt(max(1.0 - best * best, 0.0)));
    return out;
}

// Patchwork fields: plots on a slowly rotating grid, each with its own crop and rows.
fn fields(p: vec2<f32>, fw: f32, seed: u32) -> vec3<f32> {
    // each ~400 m block of farmland has its own orientation (no swirls)
    let blk = vec2<i32>(floor((p + (noise_at(p, 1200.0).rg - 0.5) * 160.0) / 420.0));
    let ang = (byte(hash_u(blk.x, blk.y, seed + 620u), 0u) - 0.5) * 1.2;
    let cs = cos(ang);
    let sn = sin(ang);
    let q = vec2<f32>(cs * p.x - sn * p.y, sn * p.x + cs * p.y);
    let size = vec2<f32>(85.0, 34.0);
    let id = vec2<i32>(floor(q / size));
    let f = fract(q / size);
    let k = hash_u(id.x, id.y, seed + 600u);
    let pick = byte(k, 0u);
    var c = vec3<f32>(0.1, 0.15, 0.045);
    if (pick < 0.25) {
        c = vec3<f32>(0.3, 0.25, 0.12);
    } else if (pick < 0.42) {
        c = vec3<f32>(0.13, 0.09, 0.06);
    } else if (pick < 0.62) {
        c = vec3<f32>(0.22, 0.2, 0.1);
    } else if (pick < 0.8) {
        c = vec3<f32>(0.07, 0.12, 0.035);
    }
    c = c * (0.85 + 0.3 * byte(k, 8u));
    // crop rows (only where they're bigger than a pixel)
    let rows = sin(q.y * 6.2832 / 1.4) * 0.5 + 0.5;
    c = c * (1.0 - 0.25 * rows * (1.0 - smoothstep(0.3, 1.0, fw)) * step(0.25, pick) * step(pick, 0.62));
    // hedges / grass margins between plots
    let e = min(min(f.x, 1.0 - f.x) * size.x, min(f.y, 1.0 - f.y) * size.y);
    let hedge = 1.0 - smoothstep(0.8, 2.2 + fw, e);
    return mix(c, vec3<f32>(0.06, 0.09, 0.03), hedge * 0.8);
}

// Village gardens: small plots of vegetables, lawn, orchard and bare earth.
fn gardens(p: vec2<f32>, seed: u32) -> vec3<f32> {
    let q = p + (noise_at(p, 300.0).rg - 0.5) * 30.0;
    let id = vec2<i32>(floor(q / vec2<f32>(19.0, 14.0)));
    let k = hash_u(id.x, id.y, seed + 610u);
    let pick = byte(k, 0u);
    var c = vec3<f32>(0.12, 0.16, 0.05);
    if (pick < 0.2) {
        c = vec3<f32>(0.15, 0.11, 0.07);
    } else if (pick < 0.45) {
        c = vec3<f32>(0.2, 0.19, 0.09);
    } else if (pick < 0.6) {
        c = vec3<f32>(0.06, 0.1, 0.03);
    }
    return c * (0.85 + 0.3 * byte(k, 8u));
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let P = in.world_position.xyz;
    let p = P.xz;
    let seed = u32(land.rect.w);
    let dist = length(view.world_position.xyz - P);
    let fw = max(length(fwidth(p)), 1e-3); // metres per pixel
    var N = normalize(in.world_normal);
    let slope = 1.0 - N.y;

    // noise (top level: derivatives are fine here)
    let n_macro = textureSample(noise_t, noise_s, p / 2600.0);
    let n_mid = textureSample(noise_t, noise_s, p / 160.0);
    let n_fine = textureSample(noise_t, noise_s, p / 9.0);
    let n_grain = textureSample(noise_t, noise_s, p / 1.7);

    // cover maps, with the lookup wobbled a little so edges aren't blurry squares
    let uv = cover_uv(p);
    let warp = (n_mid.rg - 0.5) * 22.0 / land.rect.z;
    var ca = textureSample(cover_a, cover_a_s, uv + warp);
    var cb = textureSample(cover_b, cover_b_s, uv + warp);
    let inside = in_rect(uv);
    // outside the detailed area: forest on the mountains, rock high up
    let far_forest = (1.0 - smoothstep(1700.0, 2100.0, P.y)) * (1.0 - smoothstep(0.6, 0.9, slope)) * smoothstep(5.0, 30.0, P.y);
    ca = mix(vec4<f32>(far_forest, 0.0, 0.0, 0.0), ca, inside);
    cb = mix(vec4<f32>(0.0, 0.0, smoothstep(0.65, 0.9, slope) + smoothstep(2300.0, 2600.0, P.y), 0.0), cb, inside);

    // meadow grass: autumn greens to straw
    let straw = smoothstep(0.35, 0.75, n_mid.b * 0.7 + n_macro.g * 0.5 + land.misc.y * 0.6);
    var col = mix(vec3<f32>(0.08, 0.115, 0.04), vec3<f32>(0.17, 0.16, 0.075), straw);
    // dry steppe: golden grass, darker greener hollows
    col = mix(col, mix(vec3<f32>(0.2, 0.17, 0.08), vec3<f32>(0.3, 0.23, 0.1), n_fine.g), land.misc.y * smoothstep(0.2, 0.6, straw));
    col = col * (0.85 + 0.3 * n_fine.r) * (0.92 + 0.16 * n_grain.g * (1.0 - smoothstep(0.1, 0.6, fw)));
    var rough = 0.92;

    // fields, gardens, tea
    col = mix(col, fields(p, fw, seed), smoothstep(0.25, 0.65, ca.g));
    col = mix(col, gardens(p, seed), smoothstep(0.2, 0.6, cb.a) * (1.0 - smoothstep(0.3, 0.7, ca.g)));
    let tea_amt = smoothstep(0.3, 0.6, ca.a);
    if (tea_amt > 0.0) {
        // rows of clipped bushes along the contours (P.y), spaced ~0.55 m in height
        let spacing_px = 0.55 / max(slope * 1.6, 0.05) / fw;
        let phase = fract(P.y / 0.55 + (n_fine.r - 0.5) * 0.4);
        let rows = smoothstep(0.15, 0.35, phase) * (1.0 - smoothstep(0.7, 0.9, phase));
        let tea = mix(vec3<f32>(0.13, 0.1, 0.07), vec3<f32>(0.05, 0.13, 0.03), mix(0.72, rows, smoothstep(1.5, 4.0, spacing_px)));
        col = mix(col, tea, tea_amt);
    }

    // forest: individual crowns near, their average far; inside the 3D tree range the crowns
    // are real geometry, so the ground there is the shaded forest floor
    let dens = ca.r;
    let floor_col = vec3<f32>(0.022, 0.03, 0.014) * (0.8 + 0.4 * n_fine.g);
    col = mix(col, floor_col, smoothstep(0.35, 0.8, dens));
    if (dens > 0.02) {
        let detail = 1.0 - smoothstep(0.15, 0.45, fw / land.trees.y);
        let painted = smoothstep(land.trees.x * 0.92, land.trees.x * 1.02, dist);
        // the average canopy, darkened by the shade inside and between the crowns
        let avg = vec3<f32>(0.036, 0.05, 0.02) * (0.85 + 0.3 * n_macro.b) * (0.9 + 0.2 * n_mid.a);
        var crown = avg;
        var cover = min(dens * 1.05, 0.92);
        // (under the 3D trees the painted crowns are hidden: skip the work)
        if (detail > 0.0 && painted > 0.0) {
            let c = canopy(p);
            crown = mix(avg, c.color * 0.7, detail);
            cover = mix(cover, c.cover, detail);
            N = normalize(mix(N, normalize(N + vec3<f32>(c.tilt.x, 0.0, c.tilt.y) * 0.9), c.cover * detail * painted));
        }
        col = mix(col, crown, cover * painted);
        rough = mix(rough, 0.82, cover);
    }

    // river gravel, beach pebbles, town, rock, snow, the sea floor
    let gravel = mix(vec3<f32>(0.21, 0.205, 0.19), vec3<f32>(0.3, 0.29, 0.27), n_fine.b) * (0.85 + 0.3 * n_grain.r);
    col = mix(col, gravel, smoothstep(0.35, 0.65, cb.r));
    let wet = 1.0 - smoothstep(0.2, 0.9, P.y - land.trees.z);
    // pebbles: grey, mottled down to the stones when you're close, dark where wet
    var pebble = 0.0;
    if (fw < 0.08) {
        let n_peb = textureSampleLevel(noise_t, noise_s, p / 0.37, 0.0);
        pebble = (n_peb.r - 0.5) * (1.0 - smoothstep(0.02, 0.08, fw));
    }
    let beach = mix(vec3<f32>(0.33, 0.325, 0.31), vec3<f32>(0.45, 0.44, 0.42), n_fine.r) * (0.85 + 0.3 * n_grain.b + 0.35 * pebble) * (1.0 - 0.5 * wet);
    col = mix(col, beach, smoothstep(0.3, 0.7, cb.g));
    let town = mix(vec3<f32>(0.17, 0.17, 0.17), vec3<f32>(0.26, 0.25, 0.23), n_fine.g);
    // town: yards, gardens and lawns between concrete and asphalt lots
    let yards = smoothstep(0.38, 0.62, n_mid.r * 0.6 + n_fine.g * 0.4);
    col = mix(col, mix(town, gardens(p, seed), yards), smoothstep(0.3, 0.7, ca.b));
    let rock = mix(vec3<f32>(0.17, 0.16, 0.14), vec3<f32>(0.27, 0.25, 0.22), n_fine.a) * (0.85 + 0.3 * n_mid.g);
    col = mix(col, rock, smoothstep(0.35, 0.75, cb.b));
    let snow = smoothstep(land.trees.w, land.trees.w + 200.0, P.y + 250.0 * n_macro.r) * (1.0 - smoothstep(0.5, 0.75, slope));
    col = mix(col, vec3<f32>(0.78, 0.8, 0.84), snow);
    rough = mix(rough, 0.55, snow);
    col = mix(col, vec3<f32>(0.3, 0.28, 0.22), 1.0 - smoothstep(-1.2, -0.4, P.y - land.trees.z));

    // fine bump on open ground
    let bump = (n_grain.rg - 0.5) * 0.25 * (1.0 - smoothstep(0.1, 0.5, fw));
    N = normalize(N + vec3<f32>(bump.x, 0.0, bump.y));

    pbr_input.material.base_color = vec4<f32>(col, 1.0);
    pbr_input.material.perceptual_roughness = rough;
    pbr_input.N = N;
    var out: FragmentOutput;
    out.color = apply_pbr_lighting(pbr_input);
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}
