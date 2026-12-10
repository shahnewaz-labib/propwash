//! Outdoor terrain: a procedural coastline (sea floor, beach, dunes, rocky headlands, hills and a
//! mountain range behind), with an ocean surface shader and Bevy's physically based atmosphere.
//!
//! Maps opt in with a `[terrain]` table (and usually `[atmosphere]`). The height function is pure,
//! so physics, the video link, the tour planner and the map tests all use the exact same ground
//! the GPU draws.

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::atmosphere::ScatteringMedium;
use bevy::light::{Atmosphere, AtmosphereEnvironmentMapLight, CascadeShadowConfigBuilder, DirectionalLightShadowMap, NotShadowCaster};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, Extent3d, ShaderType, TextureDimension, TextureFormat};
use bevy::shader::ShaderRef;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Map definition
// ---------------------------------------------------------------------------

/// `[terrain]`: a coastline. The sea is towards -Z, land rises towards +Z.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default)]
pub struct TerrainDef {
    /// "coast" (this file) or "hills" (hills.rs: a whole stretch of coast with hills, rivers,
    /// roads and villages, streamed in levels of detail).
    pub style: String,
    pub hills: crate::hills::HillsDef,
    pub seed: u32,
    /// Half-size of the terrain around `center` (m). Mountains a few km away need a few km.
    pub extent: f32,
    /// Centre of the detailed area (where you fly).
    pub center: [f32; 2],
    /// Grid cells per side, and the cell size at the centre (cells get bigger further out).
    pub cells: u32,
    pub detail: f32,
    pub sea_level: f32,
    /// How big the waves and the surf are (1 = a moderate swell, 0.3 = flat calm).
    pub sea_state: f32,
    /// Colour of the sea bed seen through shallow water (linear rgb): sand, or grey pebbles.
    pub seabed: [f32; 3],
    /// The bay: the beach curves this far inland at x = 0, and the bay is about this wide.
    pub bay_depth: f32,
    pub bay_width: f32,
    pub beach_width: f32,
    pub dune_height: f32,
    pub hill_height: f32,
    /// Peak height of the range, and how far inland it starts rising.
    pub mountain_height: f32,
    pub mountain_distance: f32,
    /// Cliffs on the headlands either side of the bay.
    pub cliff_height: f32,
    #[serde(rename = "rock")]
    pub rocks: Vec<RockDef>,
}

impl Default for TerrainDef {
    fn default() -> Self {
        Self {
            style: "coast".into(),
            hills: Default::default(),
            seed: 1,
            extent: 9000.0,
            center: [0.0, 0.0],
            cells: 820,
            detail: 0.5,
            sea_level: 0.0,
            sea_state: 1.0,
            seabed: [0.5, 0.43, 0.3],
            bay_depth: 60.0,
            bay_width: 170.0,
            beach_width: 50.0,
            dune_height: 3.0,
            hill_height: 35.0,
            mountain_height: 2600.0,
            mountain_distance: 1500.0,
            cliff_height: 28.0,
            rocks: Vec::new(),
        }
    }
}

/// A rock or sea stack: a craggy bump `height` m above the ground around it.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct RockDef {
    pub at: [f32; 2],
    pub radius: f32,
    pub height: f32,
}

/// `[atmosphere]`: physically based sky + real-time sun with shadows (instead of baked light).
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default)]
pub struct AtmosphereDef {
    /// Camera exposure (EV100). ~13-15 for full daylight.
    pub exposure: f32,
    /// How far sun shadows reach (m), and the first cascade's far end.
    pub shadow_distance: f32,
    pub first_cascade: f32,
    /// Extra haze (aerosols) on top of the clear-air atmosphere: 1 = clear, more = hazier.
    pub haze: f32,
    /// With haze: how far you can see (m) before things fade into it.
    pub visibility: f32,
    /// Sky (ambient) light multiplier: >1 stands in for light bounced off the ground and haze.
    pub sky_light: f32,
    /// Let the camera adjust its exposure like a real one (0 = fixed at `exposure`; otherwise
    /// how many stops either way it may go), metering a little brighter than mid grey by
    /// `exposure_bias` stops.
    pub auto_exposure: f32,
    pub exposure_bias: f32,
}

impl Default for AtmosphereDef {
    fn default() -> Self {
        Self { exposure: 13.5, shadow_distance: 350.0, first_cascade: 4.0, haze: 1.0, visibility: 30_000.0, sky_light: 1.0, auto_exposure: 0.0, exposure_bias: 0.0 }
    }
}

// ---------------------------------------------------------------------------
// Noise
// ---------------------------------------------------------------------------

pub(crate) fn hash(ix: i32, iy: i32, seed: u32) -> u32 {
    let mut h = (ix as u32).wrapping_mul(0x8da6_b343) ^ (iy as u32).wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^ (h >> 15)
}

fn grad(h: u32) -> Vec2 {
    let a = (h & 0xffff) as f32 * (std::f32::consts::TAU / 65536.0);
    Vec2::new(a.cos(), a.sin())
}

/// Gradient noise, roughly -0.7..0.7.
pub(crate) fn perlin(p: Vec2, seed: u32) -> f32 {
    let i = p.floor();
    let f = p - i;
    let (ix, iy) = (i.x as i32, i.y as i32);
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v) = (fade(f.x), fade(f.y));
    let g = |dx: i32, dy: i32| grad(hash(ix + dx, iy + dy, seed)).dot(f - Vec2::new(dx as f32, dy as f32));
    let a = g(0, 0) + (g(1, 0) - g(0, 0)) * u;
    let b = g(0, 1) + (g(1, 1) - g(0, 1)) * u;
    a + (b - a) * v
}

/// Fractal noise, roughly -1..1.
pub(crate) fn fbm(p: Vec2, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for o in 0..octaves {
        sum += perlin(p * freq + Vec2::splat(o as f32 * 17.3), seed.wrapping_add(o * 101)) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.03;
    }
    sum / norm * 1.6
}

/// Ridged multifractal, 0..1: sharp crests like eroded mountain ridges.
pub(crate) fn ridged(p: Vec2, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut freq, mut weight, mut norm) = (0.0, 1.0, 1.0, 1.0, 0.0);
    for o in 0..octaves {
        let n = 1.0 - (perlin(p * freq + Vec2::splat(o as f32 * 31.7), seed.wrapping_add(o * 59)) * 1.4).abs();
        let n = n * n * weight;
        weight = (n * 1.6).clamp(0.0, 1.0);
        sum += n * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.1;
    }
    sum / norm
}

pub(crate) fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---------------------------------------------------------------------------
// The height function
// ---------------------------------------------------------------------------

/// A built terrain: everything needed to evaluate height, normal and colour anywhere.
#[derive(Clone, Debug)]
pub struct Terrain {
    pub def: TerrainDef,
    pub hills: Option<Arc<crate::hills::Hills>>,
}

impl Terrain {
    pub fn new(mut def: TerrainDef) -> Self {
        let hills = (def.style == "hills").then(|| Arc::new(crate::hills::Hills::new(def.hills.clone())));
        if hills.is_some() {
            // (a plateau's water is its lake)
            def.sea_level = if def.hills.landform == "plateau" { def.hills.plateau_height as f32 } else { 0.0 };
        }
        Self { def, hills }
    }

    pub fn sea_level(&self) -> f32 {
        self.def.sea_level
    }

    /// Distance inland from the shoreline (negative = out at sea), and how much "headland" this is.
    fn shore(&self, x: f32, z: f32) -> (f32, f32) {
        let d = &self.def;
        let s = d.seed;
        let xr = x / d.bay_width.max(1.0);
        let shore_z = d.bay_depth * (-xr * xr).exp() + 6.0 * fbm(Vec2::new(x / 120.0, 0.5), 3, s + 1);
        let head = smoothstep(0.8, 1.5, xr.abs());
        (z - shore_z, head)
    }

    pub fn height(&self, x: f32, z: f32) -> f32 {
        if let Some(h) = &self.hills {
            return h.height(x, z);
        }
        let d = &self.def;
        let s = d.seed;
        let p = Vec2::new(x, z);
        let (dist, head) = self.shore(x, z);

        // Beach profile: a gentle slope that keeps going under water, getting steeper offshore.
        let mut h = if dist < 0.0 {
            let a = -dist;
            -(0.03 * a + 0.000_12 * a * a + head * (0.12 * a).min(10.0)).min(45.0)
        } else {
            0.03 * dist.min(d.beach_width) + 0.012 * (dist - d.beach_width).max(0.0)
        };
        // Sand ripples and lumps on the beach and the shallow sea floor.
        let near = 1.0 - smoothstep(60.0, 200.0, dist.abs());
        if near > 0.0 {
            h += near * (0.05 * fbm(p / 4.0, 2, s + 2) + 0.25 * fbm(p / 35.0, 2, s + 3));
        }
        // Dunes behind the beach.
        let dunes = smoothstep(d.beach_width * 0.75, d.beach_width + 15.0, dist) * (1.0 - smoothstep(d.beach_width + 70.0, d.beach_width + 170.0, dist));
        if dunes > 0.0 {
            let warp = Vec2::new(fbm(p / 50.0, 2, s + 4), fbm(p / 50.0 + 9.0, 2, s + 5)) * 12.0;
            h += dunes * d.dune_height * (0.4 + ridged((p + warp) / Vec2::new(30.0, 14.0), 3, s + 6));
        }
        // Rolling hills rising inland.
        let inland = dist + 0.8 * head * dist.max(0.0);
        let hills = smoothstep(d.beach_width, d.beach_width + 600.0, inland);
        if hills > 0.0 {
            h += hills * d.hill_height * (0.55 + 0.45 * fbm(p / 260.0, 4, s + 7));
        }
        // Mountain range: domain-warped ridged noise.
        // (measured from the shore without the headland boost: a narrow boost would build walls)
        let mtn = smoothstep(d.mountain_distance * 0.45, d.mountain_distance * 2.6, dist);
        if mtn > 0.0 {
            // Broad massifs (smooth, big) carved by ridges and valleys, peaks sharpened by a power.
            let warp = Vec2::new(fbm(p / 2600.0, 3, s + 8), fbm(p / 2600.0 + 5.0, 3, s + 9)) * 600.0;
            let q = (p + warp) / 3200.0;
            let massif = (fbm(q, 4, s + 11) * 0.5 + 0.55).clamp(0.0, 1.0);
            let ridges = ridged(q * 2.2, 7, s + 10);
            let m = (massif * (0.45 + 0.55 * ridges)).powf(1.5);
            h += mtn * d.mountain_height * m;
            // far edge of the terrain: let the land fall away into the haze instead of ending in a wall
            let edge = (p - Vec2::from(d.center)).abs().max_element() / d.extent;
            h *= 1.0 - smoothstep(0.82, 1.0, edge) * 0.85;
        }
        // Headland cliffs dropping into the sea, with craggy rock.
        if head > 0.0 {
            let cliff = d.cliff_height * (0.7 + 0.5 * fbm(p / 70.0, 3, s + 12));
            let top = smoothstep(-3.0, 9.0, dist) * cliff * head + 0.03 * dist.max(0.0);
            let crag = head * (1.5 * fbm(p / 8.0, 3, s + 13) + 0.6 * fbm(p / 2.0, 2, s + 14));
            // only on land and at the cliff foot: the sea floor stays where it is
            let on_land = smoothstep(-4.0, 1.0, dist);
            h = h + (top - h).max(0.0) * on_land + crag * smoothstep(-25.0, 0.0, dist);
        }
        // Rocks and sea stacks.
        for (i, r) in d.rocks.iter().enumerate() {
            let c = Vec2::from(r.at);
            let off = p - c;
            let l2 = off.length_squared();
            let reach = r.radius * 1.35;
            if l2 > reach * reach {
                continue;
            }
            let seed = s.wrapping_add(100 + i as u32 * 7);
            let wobble = 1.0 + 0.3 * fbm(off / (r.radius * 0.6), 3, seed);
            let t = (l2.sqrt() / (r.radius * wobble)).min(1.0);
            let body = (1.0 - t * t).max(0.0).powf(0.45);
            let crag = 1.0 + 0.18 * fbm(off / (r.radius * 0.25), 3, seed + 1);
            h += r.height * body * crag;
        }
        d.sea_level + h
    }

    /// Surface normal by finite differences over `e` metres.
    pub fn normal(&self, x: f32, z: f32, e: f32) -> Vec3 {
        let h = self.height(x, z);
        let hx = self.height(x + e, z);
        let hz = self.height(x, z + e);
        Vec3::new(h - hx, e, h - hz).normalize()
    }

    /// Ground colour (linear albedo) from height, slope and position.
    pub fn color(&self, x: f32, z: f32, h: f32, n: Vec3) -> Vec3 {
        let d = &self.def;
        let s = d.seed;
        let p = Vec2::new(x, z);
        let rel = h - d.sea_level;
        let slope = 1.0 - n.y;
        let (dist, head) = self.shore(x, z);
        let n1 = fbm(p / 9.0, 3, s + 40) * 0.5 + 0.5;
        let n2 = fbm(p / 90.0, 3, s + 41) * 0.5 + 0.5;

        let sand_dry = Vec3::new(0.62, 0.53, 0.38).lerp(Vec3::new(0.55, 0.45, 0.31), n1);
        let sand_wet = Vec3::new(0.33, 0.28, 0.2);
        let seabed = Vec3::new(0.46, 0.4, 0.28).lerp(Vec3::new(0.32, 0.3, 0.22), n2);
        let dune_grass = Vec3::new(0.2, 0.22, 0.09).lerp(Vec3::new(0.32, 0.3, 0.15), n1);
        let grass = Vec3::new(0.09, 0.15, 0.045).lerp(Vec3::new(0.2, 0.2, 0.08), n2);
        let forest = Vec3::new(0.035, 0.07, 0.03).lerp(Vec3::new(0.05, 0.09, 0.035), n1);
        let rock = Vec3::new(0.13, 0.125, 0.12).lerp(Vec3::new(0.22, 0.2, 0.17), n1 * 0.6 + n2 * 0.4);
        let snow = Vec3::new(0.85, 0.87, 0.92);

        // Sand: under water, the wet strip and the dry beach; vegetation takes over inland.
        let mut c = if rel < -0.25 {
            seabed
        } else if rel < 0.35 {
            sand_wet.lerp(sand_dry, smoothstep(-0.25, 0.35, rel))
        } else {
            sand_dry
        };
        let veg = smoothstep(d.beach_width * 0.85, d.beach_width + 40.0, dist) * smoothstep(1.2, 2.2, rel);
        let patchy = smoothstep(0.35, 0.65, n2 + 0.3 * (n1 - 0.5));
        c = c.lerp(dune_grass.lerp(grass, smoothstep(d.beach_width + 60.0, d.beach_width + 250.0, dist)), veg * (0.55 + 0.45 * patchy));
        // Forest: thick on the lower mountain slopes, thinning out towards the tree line.
        let treeline = 900.0 + 150.0 * (n1 - 0.5);
        let woods = smoothstep(20.0, 90.0, rel) * (1.0 - smoothstep(treeline - 250.0, treeline, rel)) * smoothstep(0.2, 0.45, n2 + 0.25 * smoothstep(150.0, 400.0, rel));
        c = c.lerp(forest, woods * (1.0 - smoothstep(0.4, 0.6, slope)));
        // Bare rock on steep ground, above the tree line, and on the headlands.
        let steep = smoothstep(0.32, 0.55, slope + 0.15 * (n1 - 0.5)) + smoothstep(treeline, treeline + 200.0, rel) * smoothstep(0.08, 0.25, slope);
        let cliffs = head * smoothstep(-2.0, 3.0, rel) * smoothstep(0.08, 0.25, slope);
        c = c.lerp(rock, steep.min(1.0).max(cliffs));
        // Snow on the high, not-too-steep ground.
        let snowline = 1050.0 + 200.0 * (n2 - 0.5);
        c = c.lerp(snow, smoothstep(snowline, snowline + 120.0, rel) * (1.0 - smoothstep(0.35, 0.6, slope)));
        c
    }

    /// Sphere vs ground (and the sea surface: the water is as hard as the ground for a whoop).
    pub fn sphere_contact(&self, p: Vec3, radius: f32) -> Option<(Vec3, f32)> {
        let h = self.height(p.x, p.z);
        if let Some(hl) = &self.hills {
            // trees and houses stand up to ~30 m above the ground
            if p.y - radius < h + 32.0 {
                let ground = self.ground_contact(p, radius, h);
                let obj = hl.object_contact(p, radius);
                return match (ground, obj) {
                    (Some(a), Some(b)) => Some(if a.1 > b.1 { a } else { b }),
                    (a, b) => a.or(b),
                };
            }
            return None;
        }
        self.ground_contact(p, radius, h)
    }

    fn ground_contact(&self, p: Vec3, radius: f32, h: f32) -> Option<(Vec3, f32)> {
        if p.y - radius > h + 0.5 && p.y - radius > self.def.sea_level {
            return None; // quick reject
        }
        let mut best: Option<(Vec3, f32)> = None;
        let n = self.normal(p.x, p.z, 0.15);
        let dist = (p.y - h) * n.y;
        if dist < radius {
            best = Some((n, radius - dist));
        }
        let sea = p.y - self.def.sea_level;
        if sea < radius && best.is_none_or(|(_, d)| radius - sea > d) {
            best = Some((Vec3::Y, radius - sea));
        }
        best
    }

    /// Does the segment a->b go through the ground? (steps of ~1 m)
    pub fn segment_hits(&self, a: Vec3, b: Vec3) -> bool {
        let steps = (a.distance(b).ceil() as usize).clamp(2, 400);
        (1..steps).any(|i| {
            let p = a.lerp(b, i as f32 / steps as f32);
            p.y < self.height(p.x, p.z)
        })
    }
}

// ---------------------------------------------------------------------------
// Meshes
// ---------------------------------------------------------------------------

/// Grid coordinate: fine cells near the centre, growing towards the edge.
fn grid_coord(i: u32, def: &TerrainDef) -> f32 {
    let n = def.cells as f32;
    let u = i as f32 / n * 2.0 - 1.0;
    let a = (def.detail * n / (2.0 * def.extent)).clamp(0.001, 1.0);
    def.extent * u.signum() * (a * u.abs() + (1.0 - a) * u.abs().powi(4))
}

const CHUNK: u32 = 60;

/// Build the terrain as chunked meshes (so they frustum-cull), in parallel. Each chunk is split
/// into dry and underwater triangles: the sea floor is hidden by the (opaque) water and must not
/// cast shadows onto it (that's shadow acne all over the sea).
fn build_meshes(t: &Terrain) -> Vec<(Mesh, bool)> {
    let def = &t.def;
    let n = def.cells;
    let coords: Vec<f32> = (0..=n).map(|i| grid_coord(i, def)).collect();
    let (cx, cz) = (def.center[0], def.center[1]);
    let chunks: Vec<(u32, u32)> = (0..n.div_ceil(CHUNK)).flat_map(|j| (0..n.div_ceil(CHUNK)).map(move |i| (i, j))).collect();
    let threads = std::thread::available_parallelism().map_or(4, |v| v.get());
    let per = chunks.len().div_ceil(threads);
    let mut out: Vec<(Mesh, bool)> = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .chunks(per)
            .map(|work| {
                let coords = &coords;
                scope.spawn(move || {
                    work.iter()
                        .map(|&(ci, cj)| {
                            let (i0, j0) = (ci * CHUNK, cj * CHUNK);
                            let (i1, j1) = ((i0 + CHUNK).min(n), (j0 + CHUNK).min(n));
                            let (w, h) = ((i1 - i0 + 1) as usize, (j1 - j0 + 1) as usize);
                            let mut pos = Vec::with_capacity(w * h);
                            let mut nrm = Vec::with_capacity(w * h);
                            let mut col = Vec::with_capacity(w * h);
                            let mut uv = Vec::with_capacity(w * h);
                            for j in j0..=j1 {
                                for i in i0..=i1 {
                                    let (x, z) = (cx + coords[i as usize], cz + coords[j as usize]);
                                    let spacing = (coords[(i as usize + 1).min(n as usize)] - coords[i as usize]).abs().max(0.2);
                                    let y = t.height(x, z);
                                    let nn = t.normal(x, z, spacing);
                                    let c = t.color(x, z, y, nn);
                                    pos.push([x, y, z]);
                                    nrm.push(nn.to_array());
                                    col.push([c.x, c.y, c.z, 1.0]);
                                    uv.push([x / 3.0, z / 3.0]);
                                }
                            }
                            let (mut dry, mut wet) = (Vec::new(), Vec::new());
                            let sea = t.sea_level() - 0.25;
                            for y in 0..h - 1 {
                                for x in 0..w - 1 {
                                    let a = (y * w + x) as u32;
                                    let (b, c, d) = (a + 1, a + w as u32, a + w as u32 + 1);
                                    let under = [a, b, c, d].iter().all(|&k| pos[k as usize][1] < sea);
                                    (if under { &mut wet } else { &mut dry }).extend_from_slice(&[a, c, b, b, c, d]);
                                }
                            }
                            let mesh = |idx: Vec<u32>| {
                                Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
                                    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos.clone())
                                    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, nrm.clone())
                                    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv.clone())
                                    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, col.clone())
                                    .with_inserted_indices(Indices::U32(idx))
                            };
                            let mut parts = Vec::new();
                            if !dry.is_empty() {
                                parts.push((mesh(dry), false));
                            }
                            if !wet.is_empty() {
                                parts.push((mesh(wet), true));
                            }
                            parts
                        })
                        .flatten()
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for hdl in handles {
            out.extend(hdl.join().expect("terrain thread"));
        }
    });
    out
}

/// Grey detail texture (sand grains / grass / rock grit) with a full mip chain, so it doesn't
/// shimmer in the distance.
fn detail_texture() -> Image {
    const S: usize = 256;
    let mut levels: Vec<Vec<f32>> = vec![(0..S * S)
        .map(|k| {
            let (x, y) = ((k % S) as f32, (k / S) as f32);
            // tileable: sample noise on a torus-ish wrap by blending
            let p = Vec2::new(x, y) / S as f32;
            let n = |q: Vec2, f: f32, seed: u32| {
                let a = perlin(q * f, seed);
                let b = perlin((q - Vec2::X) * f, seed);
                let c = perlin((q - Vec2::Y) * f, seed);
                let d = perlin((q - Vec2::ONE) * f, seed);
                let (u, v) = (q.x, q.y);
                (a * (1.0 - u) + b * u) * (1.0 - v) + (c * (1.0 - u) + d * u) * v
            };
            0.86 + 0.22 * n(p, 8.0, 7) + 0.16 * n(p, 32.0, 8) + 0.1 * n(p, 96.0, 9)
        })
        .collect()];
    let mut size = S;
    while size > 1 {
        let prev = levels.last().unwrap();
        let half = size / 2;
        let next: Vec<f32> = (0..half * half)
            .map(|k| {
                let (x, y) = (k % half * 2, k / half * 2);
                (prev[y * size + x] + prev[y * size + x + 1] + prev[(y + 1) * size + x] + prev[(y + 1) * size + x + 1]) * 0.25
            })
            .collect();
        levels.push(next);
        size = half;
    }
    let data: Vec<u8> = levels.iter().flatten().flat_map(|&v| {
        let g = (v.clamp(0.0, 1.0) * 255.0) as u8;
        [g, g, g, 255]
    }).collect();
    let mut img = Image::new(
        Extent3d { width: S as u32, height: S as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.texture_descriptor.mip_level_count = levels.len() as u32;
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..default()
    });
    img
}

// ---------------------------------------------------------------------------
// Water
// ---------------------------------------------------------------------------

/// How far the water depth map reaches from the centre (m), and its resolution.
const DEPTH_REACH: f32 = 600.0;
const DEPTH_RES: u32 = 2048;
/// Depth map encodes 0..DEPTH_MAX metres.
const DEPTH_MAX: f32 = 16.0;

#[derive(Clone, Copy, Default, ShaderType, Debug)]
pub struct WaterParams {
    /// x = sea level, y = depth map reach (m), z = depth map max depth (m), w = sea state (0 = 1)
    pub a: Vec4,
    /// xy = depth map centre (world xz), z = reach along z if different from x (0 = same)
    pub b: Vec4,
    /// rgb = sea bed colour (0 = sand)
    pub c: Vec4,
}

#[derive(Asset, AsBindGroup, TypePath, Clone, Debug)]
pub struct WaterExt {
    #[uniform(100)]
    pub params: WaterParams,
    #[texture(101)]
    #[sampler(102)]
    pub depth: Handle<Image>,
}

impl MaterialExtension for WaterExt {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path("embedded://fpv_sim/shaders/water.wesl".into())
    }
    fn enable_shadows() -> bool {
        false
    }
}

pub type WaterMaterial = ExtendedMaterial<StandardMaterial, WaterExt>;

/// f32 -> IEEE half (for values in 0..1: no infinities or NaNs to care about).
pub(crate) fn f16_bits(v: f32) -> u16 {
    if v <= 6.1e-5 {
        return 0;
    }
    let b = v.to_bits();
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let mant = (b >> 13) & 0x3ff;
    ((exp.clamp(0, 30) as u32) << 10 | mant) as u16
}

fn depth_map(t: &Terrain) -> Image {
    depth_map_rect(t, Vec2::new(t.def.center[0], t.def.center[1]), Vec2::splat(DEPTH_REACH), DEPTH_RES, DEPTH_RES)
}

/// Water depth over a rectangle (centre, half extents) at w x h texels.
fn depth_map_rect(t: &Terrain, centre: Vec2, reach: Vec2, w: u32, h: u32) -> Image {
    let (cx, cz) = (centre.x, centre.y);
    let (resx, res) = (w as usize, h as usize);
    let rows: Vec<usize> = (0..res).collect();
    let threads = std::thread::available_parallelism().map_or(4, |v| v.get());
    let mut data = vec![0u16; resx * res];
    std::thread::scope(|scope| {
        for (k, part) in data.chunks_mut(resx * res.div_ceil(threads)).enumerate() {
            let rows = &rows;
            let first = k * res.div_ceil(threads);
            scope.spawn(move || {
                for (r, row) in part.chunks_mut(resx).enumerate() {
                    let y = rows[first + r];
                    for (x, px) in row.iter_mut().enumerate() {
                        let wx = cx + ((x as f32 + 0.5) / resx as f32 * 2.0 - 1.0) * reach.x;
                        let wz = cz + ((y as f32 + 0.5) / res as f32 * 2.0 - 1.0) * reach.y;
                        let depth = t.sea_level() - t.height(wx, wz);
                        *px = f16_bits((depth / DEPTH_MAX).clamp(0.0, 1.0));
                    }
                }
            });
        }
    });
    let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut img = Image::new(
        Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        TextureDimension::D2,
        bytes,
        TextureFormat::R16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.sampler = ImageSampler::linear();
    img
}

// ---------------------------------------------------------------------------
// Spawning + sky
// ---------------------------------------------------------------------------

/// What the outdoor part of the current map needs (set by `world::spawn_map`).
#[derive(Resource, Clone, Default)]
pub struct Outdoor {
    pub terrain: Option<Arc<Terrain>>,
    pub atmosphere: Option<AtmosphereDef>,
    pub clouds: Option<crate::clouds::CloudsDef>,
    pub wind: Option<crate::air::WindDef>,
    /// Bumped on every map (re)load so the terrain is rebuilt.
    pub generation: u32,
}

#[derive(Component)]
pub struct TerrainEntity;

pub struct TerrainPlugin;

impl Plugin for TerrainPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "shaders/water.wesl");
        bevy::asset::embedded_asset!(app, "shaders/land.wesl");
        app.add_plugins(MaterialPlugin::<WaterMaterial>::default())
            .add_plugins(MaterialPlugin::<crate::hills_render::LandMaterial>::default())
            .init_resource::<Outdoor>()
            .add_systems(Update, (spawn_outdoor, apply_sky_to_cameras, swell, sun_quality, crate::hills_render::stream.after(spawn_outdoor)));
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_outdoor(
    mut commands: Commands,
    outdoor: Res<Outdoor>,
    mut built: Local<Option<u32>>,
    old: Query<Entity, With<TerrainEntity>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut water_mats: ResMut<Assets<WaterMaterial>>,
    mut land_mats: ResMut<Assets<crate::hills_render::LandMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut media: ResMut<Assets<ScatteringMedium>>,
    quality: Res<crate::quality::Quality>,
) {
    if *built == Some(outdoor.generation) {
        return;
    }
    *built = Some(outdoor.generation);
    for e in &old {
        commands.entity(e).despawn();
    }
    commands.remove_resource::<crate::hills_render::HillsStream>();
    if let Some(a) = &outdoor.atmosphere {
        let mut medium = ScatteringMedium::default();
        if a.haze > 1.0 {
            // humid, hazy air: more (bright, forward scattering) aerosol
            if let Some(mie) = medium.terms.get_mut(1) {
                mie.scattering = Vec3::splat(3.996e-6 * a.haze);
                mie.absorption = Vec3::splat(0.444e-6 * a.haze);
            }
        }
        commands.spawn((TerrainEntity, Atmosphere::earth(media.add(medium))));
        commands.insert_resource(DirectionalLightShadowMap { size: quality.shadow_map as usize });
    }
    let Some(t) = outdoor.terrain.clone() else { return };
    if let Some(h) = t.hills.clone() {
        crate::hills_render::spawn_hills(&mut commands, h.clone(), &mut meshes, &mut mats, &mut land_mats, &mut water_mats, &mut images);
        if h.def.landform == "plateau" {
            // the lake: a sheet at its level, depth from the terrain over its extent
            let [lx, lz, la, lb] = h.def.lake;
            let centre = Vec2::new(lx as f32, lz as f32);
            let reach = Vec2::new(lb as f32 * 1.5 + 800.0, la as f32 * 1.5 + 800.0);
            let depth = images.add(depth_map_rect(&t, centre, reach, 1024, 2048));
            let water = water_mats.add(WaterMaterial {
                base: StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.06, reflectance: 0.35, ..default() },
                extension: WaterExt {
                    params: WaterParams {
                        a: Vec4::new(t.sea_level(), reach.x, DEPTH_MAX, t.def.sea_state),
                        b: Vec4::new(centre.x, centre.y, reach.y, 0.0),
                        c: Vec3::from(t.def.seabed).extend(0.0),
                    },
                    depth,
                },
            });
            let sheet = meshes.add(Plane3d::default().mesh().size(reach.x * 2.0, reach.y * 2.0).subdivisions(200));
            commands.spawn((TerrainEntity, Water, crate::world::MapEntity, Mesh3d(sheet), MeshMaterial3d(water), Transform::from_xyz(centre.x, t.sea_level(), centre.y), NotShadowCaster));
            return;
        }
        // the sea: depth over the coastal strip for the shallows and the surf
        let cz = h.def.center[1] as f32;
        let half_z = h.def.size as f32 * 0.5;
        let cx = h.coast_distance(Vec2::new(0.0, cz)) * -1.0 + 0.0;
        let centre = Vec2::new(cx - 300.0, cz);
        let depth = images.add(depth_map_rect(&t, centre, Vec2::new(700.0, half_z), 512, 8192));
        let water = water_mats.add(WaterMaterial {
            base: StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.06, reflectance: 0.35, ..default() },
            extension: WaterExt {
                params: WaterParams { a: Vec4::new(0.0, 700.0, DEPTH_MAX, t.def.sea_state), b: Vec4::new(centre.x, centre.y, half_z, 0.0), c: Vec3::from(t.def.seabed).extend(0.0) },
                depth,
            },
        });
        let sheet = meshes.add(Plane3d::default().mesh().size(160_000.0, 160_000.0).subdivisions(800));
        commands.spawn((TerrainEntity, Water, crate::world::MapEntity, Mesh3d(sheet), MeshMaterial3d(water), Transform::from_xyz(centre.x - 40_000.0, 0.0, cz), NotShadowCaster));
        return;
    }
    let t0 = std::time::Instant::now();
    let ground = mats.add(StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: Some(images.add(detail_texture())),
        perceptual_roughness: 0.92,
        reflectance: 0.3,
        ..default()
    });
    let chunks = build_meshes(&t);
    let verts: usize = chunks.iter().map(|(m, _)| m.count_vertices()).sum();
    for (m, underwater) in chunks {
        let mut e = commands.spawn((TerrainEntity, crate::world::MapEntity, Mesh3d(meshes.add(m)), MeshMaterial3d(ground.clone())));
        if underwater {
            e.insert(NotShadowCaster);
        }
    }
    // Ocean: a big flat sheet out to the horizon; the shader does the waves.
    let depth = images.add(depth_map(&t));
    let water = water_mats.add(WaterMaterial {
        base: StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.06, reflectance: 0.35, ..default() },
        extension: WaterExt {
            params: WaterParams {
                a: Vec4::new(t.sea_level(), DEPTH_REACH, DEPTH_MAX, t.def.sea_state),
                b: Vec4::new(t.def.center[0], t.def.center[1], 0.0, 0.0),
                c: Vec3::from(t.def.seabed).extend(0.0),
            },
            depth,
        },
    });
    let sheet = meshes.add(Plane3d::default().mesh().size(60_000.0, 60_000.0).subdivisions(400));
    commands.spawn((
        TerrainEntity,
        Water,
        crate::world::MapEntity,
        Mesh3d(sheet),
        MeshMaterial3d(water),
        Transform::from_xyz(t.def.center[0], t.sea_level(), t.def.center[1]),
        NotShadowCaster,
    ));
    info!("terrain: {verts} vertices in {:.2}s", t0.elapsed().as_secs_f32());
}

#[derive(Component)]
struct Water;

/// The sea breathes: a slow swell raises and lowers the water a few cm, so it laps the beach.
fn swell(time: Res<Time>, outdoor: Res<Outdoor>, mut q: Query<&mut Transform, With<Water>>) {
    let Some(t) = &outdoor.terrain else { return };
    let s = time.elapsed_secs();
    for mut tr in &mut q {
        tr.translation.y = t.sea_level() + 0.05 * (s * 0.55).sin() + 0.025 * (s * 1.31 + 1.0).sin();
    }
}

/// The sun for real-time lit maps: shadows in cascades tuned for a whoop's eye view.
/// The map's sun (the directional light the clouds shadow), with its shadow cascades' reach at
/// normal quality (first cascade, last).
#[derive(Component)]
pub struct Sun(pub f32, pub f32);

/// Shadow reach and map size follow the render quality.
pub fn sun_quality(quality: Res<crate::quality::Quality>, mut map: ResMut<DirectionalLightShadowMap>, mut sun: Query<(Ref<Sun>, &mut bevy::light::CascadeShadowConfig, &mut DirectionalLight)>) {
    let changed = quality.is_changed();
    if changed && map.size != quality.shadow_map as usize && map.size > 1024 {
        map.size = quality.shadow_map as usize;
    }
    for (s, mut c, mut light) in &mut sun {
        if changed || s.is_added() {
            light.shadow_maps_enabled = quality.cascades > 0;
            *c = CascadeShadowConfigBuilder {
                num_cascades: quality.cascades.max(1) as usize,
                minimum_distance: 0.05,
                first_cascade_far_bound: s.0 * quality.shadow_distance.sqrt(),
                maximum_distance: s.1 * quality.shadow_distance,
                overlap_proportion: 0.25,
            }
            .build();
        }
    }
}

pub fn sun_bundle(dir: Vec3, illuminance: f32, color: Color, first_cascade: f32, shadow_distance: f32) -> impl Bundle {
    (
        Sun(first_cascade, shadow_distance),
        DirectionalLight { illuminance, color, shadow_maps_enabled: true, shadow_depth_bias: 0.05, shadow_normal_bias: 2.0, ..default() },
        CascadeShadowConfigBuilder {
            num_cascades: 4,
            minimum_distance: 0.05,
            first_cascade_far_bound: first_cascade,
            maximum_distance: shadow_distance,
            overlap_proportion: 0.25,
        }
        .build(),
        Transform::default().looking_to(-dir, Vec3::Y),
    )
}

/// Atmosphere maps: give every 3D camera the sky, sky lighting, exposure and a far horizon;
/// indoor maps put them back.
#[allow(clippy::type_complexity)]
fn apply_sky_to_cameras(
    mut commands: Commands,
    outdoor: Res<Outdoor>,
    mut curves: ResMut<Assets<bevy::post_process::auto_exposure::AutoExposureCompensationCurve>>,
    mut curve: Local<Option<Handle<bevy::post_process::auto_exposure::AutoExposureCompensationCurve>>>,
    mut cams: Query<(Entity, Has<bevy::pbr::AtmosphereSettings>, &mut Projection), With<Camera3d>>,
) {
    let want = outdoor.atmosphere.as_ref();
    for (e, has, mut proj) in &mut cams {
        if let Some(a) = want {
            if !has {
                match crate::quality::DEV_SHADOW_FILTER.load(std::sync::atomic::Ordering::Relaxed) {
                    1 => {
                        commands.entity(e).insert(bevy::light::ShadowFilteringMethod::Hardware2x2);
                    }
                    2 => {
                        commands.entity(e).insert(bevy::light::ShadowFilteringMethod::Gaussian);
                    }
                    _ => {}
                }
                commands.entity(e).insert((
                    bevy::pbr::AtmosphereSettings::default(),
                    AtmosphereEnvironmentMapLight { intensity: a.sky_light, ..default() },
                    bevy::camera::Exposure { ev100: a.exposure },
                    bevy::core_pipeline::tonemapping::Tonemapping::AcesFitted,
                ));
                if a.auto_exposure > 0.0 {
                    // meter towards a mid grey (the scene's average log luminance at -2.3, about
                    // what the fixed exposures are tuned for), correcting at most this many stops
                    use bevy::post_process::auto_exposure::{AutoExposure, AutoExposureCompensationCurve};
                    let mid = -2.3 + a.exposure_bias;
                    let h = curve
                        .get_or_insert_with(|| {
                            let flat = bevy::curve::cubic_splines::LinearSpline::new([Vec2::new(-12.0, mid), Vec2::new(8.0, mid)]);
                            curves.add(AutoExposureCompensationCurve::from_curve(flat).unwrap_or_default())
                        })
                        .clone();
                    commands.entity(e).insert(AutoExposure {
                        range: (mid - a.auto_exposure)..=(mid + a.auto_exposure),
                        filter: 0.15..=0.92,
                        speed_brighten: 1.2,
                        speed_darken: 1.6,
                        compensation_curve: h,
                        ..default()
                    });
                }
                if a.haze > 1.0 {
                    // humid sea air: distant ridges fade into a pale blue haze
                    commands.entity(e).insert(DistanceFog {
                        color: Color::srgb(0.6, 0.68, 0.78),
                        directional_light_color: Color::srgba(1.0, 0.93, 0.8, 0.6),
                        directional_light_exponent: 10.0,
                        falloff: FogFalloff::from_visibility(a.visibility),
                    });
                }
            }
            if let Projection::Perspective(p) = proj.as_mut() {
                let far = if a.haze > 1.0 { 120_000.0 } else { 60_000.0 };
                if p.far < far * 0.8 {
                    p.far = far;
                }
            }
        } else {
            if has {
                commands
                    .entity(e)
                    .remove::<(bevy::pbr::AtmosphereSettings, AtmosphereEnvironmentMapLight, bevy::camera::Hdr, DistanceFog, bevy::post_process::auto_exposure::AutoExposure)>()
                    .insert((bevy::camera::Exposure::default(), bevy::core_pipeline::tonemapping::Tonemapping::default()));
            }
            if let Projection::Perspective(p) = proj.as_mut() {
                if p.far > 1000.0 {
                    p.far = 150.0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coast_profile() {
        let t = Terrain::new(TerrainDef::default());
        // out at sea is deep, the beach is just above the water, the mountains are high
        assert!(t.height(0.0, -400.0) < -10.0);
        let beach = t.height(0.0, 60.0 + 20.0);
        assert!(beach > 0.0 && beach < 3.0, "beach {beach}");
        let peak = (0..40).map(|i| t.height(i as f32 * 100.0 - 2000.0, 3500.0)).fold(0.0f32, f32::max);
        assert!(peak > 300.0, "mountains only {peak} m");
        // contact with the sand from above
        let p = Vec3::new(0.0, beach + 0.03, 80.0);
        let (n, depth) = t.sphere_contact(p, 0.04).expect("touching the beach");
        assert!(n.y > 0.9 && depth > 0.0);
        assert!(t.sphere_contact(p + Vec3::Y, 0.04).is_none());
        assert!(t.segment_hits(Vec3::new(0.0, 5.0, 80.0), Vec3::new(0.0, -5.0, 80.0)));
    }
}

#[cfg(test)]
mod probe {
    use super::*;
    #[test]
    #[ignore]
    fn print_profile() {
        let map = crate::world::parse_map_file("maps/coast.toml").unwrap();
        let t = map.ground.unwrap();
        for x in [-1200.0f32, -800.0, -500.0, -300.0, -150.0, 0.0, 150.0, 300.0, 500.0, 800.0, 1200.0] {
            let row: Vec<String> = [-100.0f32, 0.0, 50.0, 80.0, 110.0, 150.0, 200.0, 300.0, 400.0, 600.0, 900.0, 1500.0, 2500.0, 4000.0, 6000.0]
                .iter()
                .map(|&z| format!("{:7.1}", t.height(x, z)))
                .collect();
            println!("x={x:6}: {}", row.join(""));
        }
        // shoreline (height = sea level) along the bay
        for x in (-16..=16).map(|i| i as f32 * 10.0) {
            let (mut lo, mut hi) = (-150.0f32, 200.0f32);
            for _ in 0..40 {
                let mid = (lo + hi) * 0.5;
                if t.height(x, mid) < 0.0 { lo = mid } else { hi = mid }
            }
            let z = lo;
            println!("shore x={x:5}: z={z:6.1}  h(z+20)={:5.2} h(z+40)={:5.2} h(z+60)={:5.2} h(z+80)={:5.2}  h(z-20)={:5.2} h(z-40)={:5.2}",
                t.height(x, z + 20.0), t.height(x, z + 40.0), t.height(x, z + 60.0), t.height(x, z + 80.0), t.height(x, z - 20.0), t.height(x, z - 40.0));
        }
        for (x, z) in [(-112.0f32, 4.0f32), (-125.0, -1.0), (-118.5, 1.5), (-82.0, 72.0), (30.0, 92.0), (-30.0, 125.0), (0.0, 85.0)] {
            println!("h({x},{z}) = {:.2}", t.height(x, z));
        }
    }
}
