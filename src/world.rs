//! Map loading and world building. Maps are TOML files of axis-aligned boxes (see maps/house.toml);
//! static geometry is merged into one mesh per material and lit by a baked lightmap.

use crate::bake::{self, BakeLight, Face};
use bevy::asset::RenderAssetUsages;
use bevy::image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::Lightmap;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use serde::Deserialize;
use std::collections::BTreeMap;

pub const BUILTIN_MAP: &str = include_str!("../maps/house.toml");

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

/// Static collision geometry.
#[derive(Resource, Default)]
pub struct Colliders(pub Vec<Aabb>);

/// Spawn point, pilot position etc. of the loaded map.
#[derive(Resource, Clone, Debug)]
pub struct MapInfo {
    pub name: String,
    pub spawn: Vec3,
    pub spawn_yaw: f32,
    pub pilot: Vec3,
}

impl Default for MapInfo {
    fn default() -> Self {
        Self { name: String::new(), spawn: Vec3::ZERO, spawn_yaw: 0.0, pilot: Vec3::new(0.0, 1.6, 0.0) }
    }
}

// ---------------------------------------------------------------------------
// Map file format
// ---------------------------------------------------------------------------

#[derive(Deserialize, Clone, Debug)]
pub struct MapFile {
    #[serde(default)]
    pub name: String,
    pub spawn: [f32; 2],
    #[serde(default)]
    pub spawn_yaw: f32,
    pub pilot: [f32; 3],
    #[serde(default = "default_ambient")]
    pub ambient: f32,
    #[serde(default = "default_density")]
    pub lightmap_density: f32,
    #[serde(default)]
    pub materials: BTreeMap<String, MatDef>,
    #[serde(default)]
    pub light: Vec<LightDef>,
    #[serde(default, rename = "box")]
    pub boxes: Vec<BoxDef>,
    #[serde(default, rename = "gate")]
    pub gates: Vec<GateDef>,
}

fn default_ambient() -> f32 {
    300.0
}
fn default_density() -> f32 {
    20.0
}

#[derive(Deserialize, Clone, Debug)]
pub struct MatDef {
    #[serde(default)]
    pub texture: String,
    #[serde(default = "one")]
    pub tile: f32,
    #[serde(default = "white3")]
    pub color: [f32; 3],
    #[serde(default = "half")]
    pub roughness: f32,
}
fn one() -> f32 {
    1.0
}
fn half() -> f32 {
    0.5
}
fn white3() -> [f32; 3] {
    [1.0; 3]
}

#[derive(Deserialize, Clone, Debug)]
pub struct LightDef {
    pub pos: [f32; 3],
    pub intensity: f32,
    #[serde(default = "warm")]
    pub color: [f32; 3],
}
fn warm() -> [f32; 3] {
    [1.0, 0.92, 0.8]
}

#[derive(Deserialize, Clone, Debug)]
pub struct BoxDef {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub mat: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct GateDef {
    pub center: [f32; 3],
    pub facing: String,
    pub size: [f32; 2],
    #[serde(default = "solid")]
    pub frame: String,
}
fn solid() -> String {
    "solid".into()
}

/// Load a map file ("" = the built-in house). Falls back to the built-in map on errors.
pub fn load_map(path: &str) -> MapFile {
    let builtin = || toml::from_str::<MapFile>(BUILTIN_MAP).expect("built-in map is valid");
    if path.is_empty() {
        return builtin();
    }
    match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| toml::from_str::<MapFile>(&t).map_err(|e| e.to_string())) {
        Ok(m) => m,
        Err(e) => {
            error!("map {path}: {e} - using the built-in house");
            builtin()
        }
    }
}

// ---------------------------------------------------------------------------
// Gates
// ---------------------------------------------------------------------------

/// A gate the quad must fly through. `along_x` = the opening faces ±X (otherwise ±Z).
#[derive(Clone, Copy, Debug)]
pub struct Gate {
    pub center: Vec3,
    pub along_x: bool,
    pub width: f32,
    pub height: f32,
}

impl Gate {
    pub fn normal(&self) -> Vec3 {
        if self.along_x { Vec3::X } else { Vec3::Z }
    }
    /// Does the segment a→b cross the opening?
    pub fn crossed(&self, a: Vec3, b: Vec3) -> bool {
        let n = self.normal();
        let da = (a - self.center).dot(n);
        let db = (b - self.center).dot(n);
        if da.signum() == db.signum() || (da - db).abs() < 1e-6 {
            return false;
        }
        let p = a + (b - a) * (da / (da - db)) - self.center;
        let lateral = if self.along_x { p.z } else { p.x };
        lateral.abs() <= self.width * 0.5 && p.y.abs() <= self.height * 0.5
    }

    /// Frame bars (+ a floor stand for solid gates).
    fn frame_boxes(&self, bar: f32, stand: bool) -> Vec<Aabb> {
        let (hw, hh) = (self.width * 0.5, self.height * 0.5);
        let lat = if self.along_x { Vec3::Z } else { Vec3::X };
        let depth = self.normal() * bar * 0.5;
        let c = self.center;
        let mut out: Vec<Aabb> = [
            (c + Vec3::Y * (hh + bar * 0.5), lat * (hw + bar) + Vec3::Y * bar * 0.5),
            (c - Vec3::Y * (hh + bar * 0.5), lat * (hw + bar) + Vec3::Y * bar * 0.5),
            (c + lat * (hw + bar * 0.5), lat * bar * 0.5 + Vec3::Y * (hh + bar)),
            (c - lat * (hw + bar * 0.5), lat * bar * 0.5 + Vec3::Y * (hh + bar)),
        ]
        .into_iter()
        .map(|(center, half)| {
            let half = (half + depth).abs();
            Aabb { min: center - half, max: center + half }
        })
        .collect();
        if stand {
            let foot = c - Vec3::Y * (hh + bar);
            out.push(Aabb {
                min: Vec3::new(foot.x - 0.015, 0.0, foot.z - 0.015),
                max: Vec3::new(foot.x + 0.015, foot.y, foot.z + 0.015),
            });
        }
        out
    }
}

#[derive(Resource)]
pub struct Course {
    pub gates: Vec<Gate>,
    pub idle_mat: Handle<StandardMaterial>,
    pub next_mat: Handle<StandardMaterial>,
}

#[derive(Component)]
pub struct GateBar(pub usize);

/// Marks every entity built from the map (so a map reload can despawn them).
#[derive(Component)]
pub struct MapEntity;

pub struct WorldPlugin;

impl Plugin for WorldPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Colliders>()
            .init_resource::<MapInfo>()
            .insert_resource(ClearColor(Color::srgb(0.02, 0.02, 0.03)))
            .insert_resource(GlobalAmbientLight {
                color: Color::srgb(1.0, 0.95, 0.88),
                brightness: 300.0,
                // ambient is baked into the lightmap for static geometry
                affects_lightmapped_meshes: false,
            })
            .add_systems(Startup, build_world);
    }
}

fn build_world(
    mut commands: Commands,
    cfg: Res<crate::config::Config>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    let map = load_map(&cfg.map);
    spawn_map(&map, &mut commands, &mut meshes, &mut mats, &mut images);
    ambient.brightness = map.ambient;
}

pub fn spawn_map(
    map: &MapFile,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    mats: &mut Assets<StandardMaterial>,
    images: &mut Assets<Image>,
) {
    let t0 = std::time::Instant::now();
    let v3 = |a: [f32; 3]| Vec3::from(a);

    // --- materials ---
    let wood = images.add(wood_texture());
    let plaster = images.add(plaster_texture());
    let checker = images.add(checker_texture());
    let mut mat_handles: BTreeMap<String, (Handle<StandardMaterial>, f32)> = BTreeMap::new();
    for (name, m) in &map.materials {
        let tex = match m.texture.as_str() {
            "wood" => Some(wood.clone()),
            "plaster" => Some(plaster.clone()),
            "checker" => Some(checker.clone()),
            _ => None,
        };
        let h = mats.add(StandardMaterial {
            base_color: Color::srgb(m.color[0], m.color[1], m.color[2]),
            base_color_texture: tex,
            perceptual_roughness: m.roughness,
            ..default()
        });
        mat_handles.insert(name.clone(), (h, m.tile.max(0.01)));
    }
    let fallback = mats.add(StandardMaterial { base_color: Color::srgb(1.0, 0.0, 1.0), ..default() });

    let idle_mat = mats.add(StandardMaterial {
        base_color: Color::srgb(1.0, 0.45, 0.05),
        emissive: LinearRgba::rgb(1.5, 0.4, 0.0),
        ..default()
    });
    let next_mat = mats.add(StandardMaterial {
        base_color: Color::srgb(0.1, 1.0, 0.3),
        emissive: LinearRgba::rgb(0.3, 4.0, 0.8),
        ..default()
    });
    let black = mats.add(StandardMaterial { base_color: Color::srgb(0.05, 0.05, 0.05), ..default() });

    // --- gates ---
    let gates: Vec<Gate> = map
        .gates
        .iter()
        .map(|g| Gate { center: v3(g.center), along_x: g.facing.eq_ignore_ascii_case("x"), width: g.size[0], height: g.size[1] })
        .collect();

    // --- solids: map boxes + solid gate frames (gates stay separate entities so they can light up) ---
    let map_boxes: Vec<Aabb> = map.boxes.iter().map(|b| Aabb { min: v3(b.min).min(v3(b.max)), max: v3(b.min).max(v3(b.max)) }).collect();
    let mut colliders = map_boxes.clone();
    let mut gate_parts: Vec<(usize, Aabb, bool)> = Vec::new(); // (gate, box, is_bar)
    for (i, (g, def)) in gates.iter().zip(&map.gates).enumerate() {
        let solid = def.frame != "marker";
        let parts = g.frame_boxes(if solid { 0.03 } else { 0.012 }, solid);
        for (k, b) in parts.into_iter().enumerate() {
            if solid {
                colliders.push(b);
            }
            gate_parts.push((i, b, k < 4));
        }
    }

    // --- visible faces of static boxes (skip faces buried in other boxes or facing outside the map) ---
    let bounds_min = map_boxes.iter().fold(Vec3::splat(f32::MAX), |a, b| a.min(b.min));
    let bounds_max = map_boxes.iter().fold(Vec3::splat(f32::MIN), |a, b| a.max(b.max));
    let inside_any = |p: Vec3, skip: usize| {
        map_boxes.iter().enumerate().any(|(k, b)| k != skip && p.cmpgt(b.min).all() && p.cmplt(b.max).all())
    };
    let mut faces: Vec<(usize, Face)> = Vec::new();
    for (bi, b) in map_boxes.iter().enumerate() {
        for f in bake::box_faces(b) {
            let center = f.origin + (f.eu + f.ev) * 0.5;
            let probe = center + f.normal * 0.003;
            let outside_map = probe.cmplt(bounds_min).any() || probe.cmpgt(bounds_max).any();
            if outside_map || inside_any(probe, bi) {
                continue;
            }
            faces.push((bi, f));
        }
    }

    // --- bake ---
    let lights: Vec<BakeLight> = map
        .light
        .iter()
        .map(|l| BakeLight { pos: v3(l.pos), lumens: l.intensity, color: v3(l.color), range: 14.0 })
        .collect();
    let ambient = Vec3::new(1.0, 0.95, 0.88) * map.ambient;
    let face_list: Vec<Face> = faces.iter().map(|(_, f)| *f).collect();
    let baked = bake::bake(&face_list, &colliders, &lights, ambient, map.lightmap_density);
    let lightmap = images.add(baked.image);
    info!(
        "map '{}': {} boxes, {} visible faces, {} lightmap texels baked in {:.2}s",
        map.name,
        map_boxes.len(),
        faces.len(),
        baked.texels,
        t0.elapsed().as_secs_f32()
    );

    // --- merge static faces into one mesh per material ---
    let mut builders: BTreeMap<String, MeshBuilder> = BTreeMap::new();
    for (k, (bi, f)) in faces.iter().enumerate() {
        let mat = &map.boxes[*bi].mat;
        let tile = mat_handles.get(mat).map_or(1.0, |m| m.1);
        builders.entry(mat.clone()).or_default().face(f, tile, Some(baked.uv[k]));
    }
    for (mat, b) in builders {
        let handle = mat_handles.get(&mat).map_or(fallback.clone(), |m| m.0.clone());
        commands.spawn((
            MapEntity,
            Mesh3d(meshes.add(b.build())),
            MeshMaterial3d(handle),
            Lightmap { image: lightmap.clone(), uv_rect: Rect::new(0.0, 0.0, 1.0, 1.0), bicubic_sampling: false },
            Transform::IDENTITY,
        ));
    }

    // --- gate frames: one mesh per gate (bars swap material for the "next gate" highlight) ---
    let mut per_gate: BTreeMap<usize, (MeshBuilder, MeshBuilder)> = BTreeMap::new();
    for (gi, b, is_bar) in &gate_parts {
        let entry = per_gate.entry(*gi).or_default();
        let target = if *is_bar { &mut entry.0 } else { &mut entry.1 };
        for f in bake::box_faces(b) {
            target.face(&f, 1.0, None);
        }
    }
    for (gi, (bars, stand)) in per_gate {
        commands.spawn((MapEntity, GateBar(gi), Mesh3d(meshes.add(bars.build())), MeshMaterial3d(idle_mat.clone()), NotShadowCaster));
        if !stand.is_empty() {
            commands.spawn((MapEntity, Mesh3d(meshes.add(stand.build())), MeshMaterial3d(black.clone())));
        }
    }

    // --- real-time lights only for dynamic objects (the quad); the room uses the lightmap ---
    let fixture = meshes.add(Cylinder::new(0.12, 0.02));
    let glow = mats.add(StandardMaterial { base_color: Color::WHITE, emissive: LinearRgba::rgb(40.0, 36.0, 30.0), ..default() });
    for l in &map.light {
        commands.spawn((
            MapEntity,
            PointLight {
                intensity: l.intensity,
                range: 14.0,
                shadow_maps_enabled: false,
                affects_lightmapped_mesh_diffuse: false,
                color: Color::srgb(l.color[0], l.color[1], l.color[2]),
                ..default()
            },
            Transform::from_translation(v3(l.pos)),
        ));
        commands.spawn((MapEntity, Mesh3d(fixture.clone()), MeshMaterial3d(glow.clone()), Transform::from_translation(v3(l.pos) + Vec3::Y * 0.1), NotShadowCaster));
    }

    commands.insert_resource(Colliders(colliders));
    commands.insert_resource(Course { gates, idle_mat, next_mat });
    commands.insert_resource(MapInfo {
        name: map.name.clone(),
        spawn: Vec3::new(map.spawn[0], 0.0, map.spawn[1]),
        spawn_yaw: map.spawn_yaw,
        pilot: v3(map.pilot),
    });
}

/// Accumulates box faces into a single mesh (UV0 = world-scale texture coords, UV1 = lightmap atlas).
#[derive(Default)]
struct MeshBuilder {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    uv0: Vec<[f32; 2]>,
    uv1: Vec<[f32; 2]>,
    idx: Vec<u32>,
}

impl MeshBuilder {
    fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    fn face(&mut self, f: &Face, tile: f32, lightmap_uv: Option<(Vec2, Vec2)>) {
        let base = self.pos.len() as u32;
        let (du, dv) = (f.eu.normalize_or_zero(), f.ev.normalize_or_zero());
        for (s, t) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            let p = f.origin + f.eu * s + f.ev * t;
            self.pos.push(p.to_array());
            self.nrm.push(f.normal.to_array());
            // world-anchored texture coords so tiling is continuous across boxes
            self.uv0.push([p.dot(du) / tile, -p.dot(dv) / tile]);
            let (mn, mx) = lightmap_uv.unwrap_or((Vec2::ZERO, Vec2::ZERO));
            self.uv1.push([mn.x + (mx.x - mn.x) * s, mn.y + (mx.y - mn.y) * t]);
        }
        self.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn build(self) -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nrm)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uv0)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, self.uv1)
            .with_inserted_indices(Indices::U32(self.idx))
    }
}

/// Slab test: does the segment a→b pass through the box?
pub fn segment_hits_box(a: Vec3, b: Vec3, min: Vec3, max: Vec3) -> bool {
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for i in 0..3 {
        if d[i].abs() < 1e-6 {
            if a[i] < min[i] || a[i] > max[i] {
                return false;
            }
        } else {
            let (mut n, mut f) = ((min[i] - a[i]) / d[i], (max[i] - a[i]) / d[i]);
            if n > f {
                std::mem::swap(&mut n, &mut f);
            }
            t0 = t0.max(n);
            t1 = t1.min(f);
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Procedural textures (with mipmaps so the floor does not shimmer at FPV speeds)
// ---------------------------------------------------------------------------

fn hash(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263) ^ seed.wrapping_mul(2246822519);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

fn make_image(size: u32, mut px: impl FnMut(u32, u32) -> [f32; 3]) -> Image {
    let mut level: Vec<[f32; 3]> = (0..size * size).map(|i| px(i % size, i / size)).collect();
    let mut data = Vec::new();
    let mut s = size;
    let mut mips = 0;
    loop {
        for c in &level {
            for v in c {
                data.push((v.clamp(0.0, 1.0) * 255.0) as u8);
            }
            data.push(255);
        }
        mips += 1;
        if s == 1 {
            break;
        }
        let n = s / 2;
        level = (0..n * n)
            .map(|i| {
                let (x, y) = (i % n * 2, i / n * 2);
                let mut acc = [0.0; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = level[((y + dy) * s + x + dx) as usize];
                    for k in 0..3 {
                        acc[k] += p[k] * 0.25;
                    }
                }
                acc
            })
            .collect();
        s = n;
    }
    let mut img = Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data[..(size * size * 4) as usize].to_vec(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.texture_descriptor.mip_level_count = mips;
    img.data = Some(data);
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 16,
        ..default()
    });
    img
}

/// Oak planks: 8 planks per tile, staggered joints, per-plank tint + grain.
fn wood_texture() -> Image {
    make_image(512, |x, y| {
        let plank = y / 64;
        let offset = (hash(plank, 0, 7) * 512.0) as u32;
        let seg = ((x + offset) % 512) / 256;
        let id = plank * 2 + seg;
        let tint = 0.75 + hash(id, 1, 3) * 0.35;
        let grain = ((x as f32 * 0.05 + hash(id, 2, 5) * 30.0 + (y as f32 * 0.35).sin() * 1.5).sin() * 0.5 + 0.5) * 0.12;
        let speck = hash(x, y, 11) * 0.06;
        let edge = if y % 64 < 2 || (x + offset) % 256 < 2 { 0.55 } else { 1.0 };
        let v = (tint - grain - speck) * edge;
        [0.62 * v, 0.42 * v, 0.25 * v]
    })
}

fn plaster_texture() -> Image {
    make_image(256, |x, y| {
        let n = hash(x, y, 1) * 0.05 + hash(x / 4, y / 4, 2) * 0.05;
        let v = 0.92 + n;
        [v, v, v]
    })
}

fn checker_texture() -> Image {
    make_image(256, |x, y| {
        let c = ((x / 128) + (y / 128)) % 2 == 0;
        let grout = x % 128 < 3 || y % 128 < 3;
        let v = if grout { 0.45 } else if c { 0.92 } else { 0.18 };
        let n = hash(x, y, 9) * 0.04;
        [v - n, v - n, v - n]
    })
}
