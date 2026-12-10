//! Map loading and world building. Maps are TOML files of boxes (optionally rotated), cylinders,
//! lights, an optional sun + sky for outdoor maps, and a gate course (see maps/house.toml and
//! maps/README.md). Static geometry is merged into one mesh per material and lit by a baked lightmap.

use crate::bake::{self, BakeLight, BakeSettings, BakeSun};
pub use crate::geom::{Face, Solid};
use crate::geom::euler_deg;
use bevy::asset::RenderAssetUsages;
use bevy::image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::Lightmap;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const BUILTIN_MAP: &str = include_str!("../maps/house.toml");

/// Static collision geometry.
#[derive(Resource, Default)]
pub struct Colliders(pub Vec<Solid>, pub Option<std::sync::Arc<crate::terrain::Terrain>>);

impl Colliders {
    /// Sphere contacts against every solid and the ground, deepest first is not guaranteed.
    pub fn contacts(&self, p: Vec3, radius: f32) -> impl Iterator<Item = (Vec3, f32)> + '_ {
        self.0.iter().filter_map(move |s| s.sphere_contact(p, radius)).chain(self.1.as_ref().and_then(|t| t.sphere_contact(p, radius)))
    }
}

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

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct MapFile {
    #[serde(default)]
    pub name: String,
    pub spawn: [f32; 2],
    /// Height of the floor under the spawn point (e.g. spawning on a table).
    #[serde(default)]
    pub spawn_height: f32,
    #[serde(default)]
    pub spawn_yaw: f32,
    pub pilot: [f32; 3],
    #[serde(default = "default_ambient")]
    pub ambient: f32,
    #[serde(default = "warm")]
    pub ambient_color: [f32; 3],
    #[serde(default = "default_density")]
    pub lightmap_density: f32,
    /// Ambient occlusion reach in metres (indoors ~0.5; outdoors a few metres = sky visibility).
    #[serde(default = "default_ao")]
    pub ao_distance: f32,
    /// Sky colour. Setting it makes the map an outdoor map (no ceiling assumed).
    #[serde(default)]
    pub sky: Option<[f32; 3]>,
    #[serde(default)]
    pub sun: Option<SunDef>,
    #[serde(default)]
    pub materials: BTreeMap<String, MatDef>,
    #[serde(default)]
    pub light: Vec<LightDef>,
    #[serde(default, rename = "box")]
    pub boxes: Vec<BoxDef>,
    #[serde(default, rename = "cylinder")]
    pub cylinders: Vec<CylDef>,
    #[serde(default, rename = "gate")]
    pub gates: Vec<GateDef>,
    /// Procedural ground (a coastline with mountains). See terrain.rs.
    #[serde(default)]
    pub terrain: Option<crate::terrain::TerrainDef>,
    /// Physically based sky with real-time sun and shadows instead of baked lighting.
    #[serde(default)]
    pub atmosphere: Option<crate::terrain::AtmosphereDef>,
    /// Volumetric cloud layers. See clouds.rs.
    #[serde(default)]
    pub clouds: Option<crate::clouds::CloudsDef>,
    /// Wind, thermals and ridge lift. See air.rs.
    #[serde(default)]
    pub wind: Option<crate::air::WindDef>,
    /// Built from `terrain` when the map is loaded.
    #[serde(skip)]
    pub ground: Option<std::sync::Arc<crate::terrain::Terrain>>,
}

fn default_ambient() -> f32 {
    300.0
}
fn default_density() -> f32 {
    20.0
}
fn default_ao() -> f32 {
    0.5
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct SunDef {
    /// Degrees above the horizon.
    pub elevation: f32,
    /// Compass direction the sun is in, degrees: 0 = -Z, 90 = +X.
    pub azimuth: f32,
    #[serde(default = "default_sun_lux")]
    pub illuminance: f32,
    #[serde(default = "sunlight")]
    pub color: [f32; 3],
    /// The sun moves: degrees per minute it sinks (negative: rises), sliding a little north
    /// along the horizon as it goes (a summer evening). 0 = it stays put.
    #[serde(default)]
    pub descend: f32,
}
fn default_sun_lux() -> f32 {
    3000.0
}
fn sunlight() -> [f32; 3] {
    [1.0, 0.96, 0.88]
}

impl SunDef {
    pub fn dir(&self) -> Vec3 {
        sun_dir(self.elevation, self.azimuth)
    }
}

pub fn sun_dir(elevation: f32, azimuth: f32) -> Vec3 {
    let (e, a) = (elevation.to_radians(), azimuth.to_radians());
    Vec3::new(e.cos() * a.sin(), e.sin(), -e.cos() * a.cos()).normalize()
}

/// A sun that moves during the flight (from `[sun] descend`).
#[derive(Resource, Clone, Copy)]
pub struct SunMotion {
    pub elevation: f32,
    pub azimuth: f32,
    pub rate: f32,
    pub start: f32,
}

/// Move the sun along its evening (or morning) path.
pub fn move_sun(time: Res<Time>, motion: Option<ResMut<SunMotion>>, mut sun: Query<&mut Transform, With<crate::terrain::Sun>>) {
    let Some(mut m) = motion else { return };
    if m.start.is_nan() {
        m.start = time.elapsed_secs();
    }
    let minutes = (time.elapsed_secs() - m.start) / 60.0;
    let e = m.elevation - m.rate * minutes;
    let a = m.azimuth + 0.12 * m.rate * minutes;
    let rot = Transform::default().looking_to(-sun_dir(e, a), Vec3::Y).rotation;
    for mut t in &mut sun {
        t.rotation = rot;
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct MatDef {
    #[serde(default)]
    pub texture: String,
    #[serde(default = "one")]
    pub tile: f32,
    #[serde(default = "white3")]
    pub color: [f32; 3],
    #[serde(default = "half")]
    pub roughness: f32,
    #[serde(default)]
    pub metallic: f32,
    /// Glow (screens, LED strips, windows). In "nits"-ish units: 1-10 is a bright glow.
    #[serde(default)]
    pub emissive: [f32; 3],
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

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct LightDef {
    pub pos: [f32; 3],
    pub intensity: f32,
    #[serde(default = "warm")]
    pub color: [f32; 3],
    #[serde(default = "default_range")]
    pub range: f32,
    /// Draw a glowing ceiling-lamp disc.
    #[serde(default = "yes")]
    pub fixture: bool,
}
fn warm() -> [f32; 3] {
    [1.0, 0.92, 0.8]
}
fn default_range() -> f32 {
    14.0
}
fn yes() -> bool {
    true
}

/// `repeat = [count, dx, dy, dz]`: place `count` copies, each offset by (dx, dy, dz).
type Repeat = Option<[f32; 4]>;

fn repeats(r: &Repeat) -> impl Iterator<Item = Vec3> + '_ {
    let n = r.map_or(1, |r| r[0].max(1.0) as usize);
    let step = r.map_or(Vec3::ZERO, |r| Vec3::new(r[1], r[2], r[3]));
    (0..n).map(move |i| step * i as f32)
}

/// A box: either `min`/`max` corners, or `center`/`size`. `yaw`/`pitch`/`roll` (degrees)
/// rotate it about its centre - pitch makes ramps.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct BoxDef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub center: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub yaw: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pitch: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub roll: f32,
    pub mat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Repeat,
    /// Heights are above the ground under each copy (terrain maps).
    #[serde(default, skip_serializing_if = "is_false")]
    pub agl: bool,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_false(v: &bool) -> bool {
    !*v
}

impl BoxDef {
    pub(crate) fn solids(&self, ground: Option<&crate::terrain::Terrain>) -> Result<Vec<Solid>, String> {
        let (c, half) = match (self.min, self.max, self.center, self.size) {
            (Some(a), Some(b), _, _) => {
                let (a, b) = (Vec3::from(a), Vec3::from(b));
                ((a + b) * 0.5, (a - b).abs() * 0.5)
            }
            (_, _, Some(c), Some(s)) => (Vec3::from(c), Vec3::from(s).abs() * 0.5),
            _ => return Err("box needs min+max or center+size".into()),
        };
        let rot = euler_deg(self.yaw, self.pitch, self.roll);
        Ok(repeats(&self.repeat).map(|o| Solid::new(lift(c + o, self.agl, ground), half, rot, false)).collect())
    }
}

/// A cylinder standing on `base` (bottom centre), or lying along X/Z from `base` with `axis`.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct CylDef {
    pub base: [f32; 3],
    pub radius: f32,
    #[serde(alias = "length")]
    pub height: f32,
    #[serde(default = "axis_y", skip_serializing_if = "is_y")]
    pub axis: String,
    pub mat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Repeat,
    #[serde(default, skip_serializing_if = "is_false")]
    pub agl: bool,
}
fn is_y(a: &String) -> bool {
    a.eq_ignore_ascii_case("y")
}
fn axis_y() -> String {
    "y".into()
}

/// Raise a point by the ground height under it (for `agl` shapes on terrain maps).
fn lift(p: Vec3, agl: bool, ground: Option<&crate::terrain::Terrain>) -> Vec3 {
    match (agl, ground) {
        (true, Some(t)) => p + Vec3::Y * t.height(p.x, p.z),
        _ => p,
    }
}

impl CylDef {
    pub(crate) fn solids(&self, ground: Option<&crate::terrain::Terrain>) -> Vec<Solid> {
        let (dir, rot) = match self.axis.as_str() {
            "x" | "X" => (Vec3::X, Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2)),
            "z" | "Z" => (Vec3::Z, Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
            _ => (Vec3::Y, Quat::IDENTITY),
        };
        let c = Vec3::from(self.base) + dir * self.height * 0.5;
        let half = Vec3::new(self.radius, self.height * 0.5, self.radius);
        let base = Vec3::from(self.base);
        repeats(&self.repeat)
            .map(|o| {
                let lifted = lift(base + o, self.agl, ground) - base - o;
                Solid::new(c + o + lifted, half, rot, true)
            })
            .collect()
    }
}

/// A gate. `facing` = the axis you fly along through it: "z" (default), "x", or "y" for a
/// horizontal dive gate. `yaw` turns it further (degrees). `shape` = "square" or "hoop"
/// (size = [width, height]; a hoop is round when both are equal).
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct GateDef {
    pub center: [f32; 3],
    #[serde(default = "axis_z")]
    pub facing: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub yaw: f32,
    pub size: [f32; 2],
    #[serde(default = "solid")]
    pub frame: String,
    #[serde(default = "square")]
    pub shape: String,
    /// Points the racing line passes on the way to this gate (used by the `--tour` camera).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<[f32; 3]>,
    /// The centre height (and via heights) are above the ground (terrain maps).
    #[serde(default, skip_serializing_if = "is_false")]
    pub agl: bool,
}
fn axis_z() -> String {
    "z".into()
}
fn solid() -> String {
    "solid".into()
}
fn square() -> String {
    "square".into()
}

/// Load a map file ("" = the built-in house). Falls back to the built-in map on errors.
pub fn load_map(path: &str) -> MapFile {
    let builtin = || toml::from_str::<MapFile>(BUILTIN_MAP).expect("built-in map is valid");
    if path.is_empty() {
        return builtin();
    }
    match parse_map_file(path) {
        Ok(m) => m,
        Err(e) => {
            error!("map {path}: {e} - using the built-in house");
            builtin()
        }
    }
}

pub fn parse_map_file(path: &str) -> Result<MapFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut map: MapFile = toml::from_str(&text).map_err(|e| e.to_string())?;
    if let Some(def) = map.terrain.clone() {
        let t = crate::terrain::Terrain::new(def);
        // Hills maps pick their own launch hill: spawn and pilot are relative to it.
        if let Some(h) = &t.hills {
            map.spawn = [map.spawn[0] + h.spawn.x, map.spawn[1] + h.spawn.z];
            map.pilot = [map.pilot[0] + h.spawn.x, map.pilot[1], map.pilot[2] + h.spawn.z];
            // a launch spot the terrain picked comes with the way to face
            if !h.def.launch.is_empty() {
                map.spawn_yaw = h.spawn_yaw;
            }
        }
        // On terrain maps the spawn and pilot heights are above the ground.
        map.spawn_height += t.height(map.spawn[0], map.spawn[1]);
        map.pilot[1] += t.height(map.pilot[0], map.pilot[2]);
        for g in &mut map.gates {
            if g.agl {
                g.center[1] += t.height(g.center[0], g.center[2]);
                for v in &mut g.via {
                    v[1] += t.height(v[0], v[2]);
                }
                g.agl = false;
            }
        }
        map.ground = Some(std::sync::Arc::new(t));
    }
    map.solids()?;
    Ok(map)
}

impl MapFile {
    /// All static solids with their material names.
    pub fn solids(&self) -> Result<Vec<(Solid, String)>, String> {
        let mut out = Vec::new();
        let ground = self.ground.as_deref();
        for b in &self.boxes {
            for s in b.solids(ground)? {
                out.push((s, b.mat.clone()));
            }
        }
        for c in &self.cylinders {
            for s in c.solids(ground) {
                out.push((s, c.mat.clone()));
            }
        }
        Ok(out)
    }

    pub fn gate_list(&self) -> Vec<Gate> {
        self.gates
            .iter()
            .map(|g| {
                let base = match g.facing.as_str() {
                    "x" | "X" => Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                    "y" | "Y" => Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
                    _ => Quat::IDENTITY,
                };
                Gate {
                    center: Vec3::from(g.center),
                    rot: Quat::from_rotation_y(g.yaw.to_radians()) * base,
                    width: g.size[0],
                    height: g.size[1],
                    hoop: g.shape.eq_ignore_ascii_case("hoop"),
                }
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Gates
// ---------------------------------------------------------------------------

/// A gate the quad must fly through. Its opening lies in the local XY plane; local Z is the
/// direction you fly through it.
#[derive(Clone, Copy, Debug)]
pub struct Gate {
    pub center: Vec3,
    pub rot: Quat,
    pub width: f32,
    pub height: f32,
    pub hoop: bool,
}

impl Gate {
    pub fn normal(&self) -> Vec3 {
        self.rot * Vec3::Z
    }

    /// Does the segment a→b cross the opening?
    pub fn crossed(&self, a: Vec3, b: Vec3) -> bool {
        let n = self.normal();
        let da = (a - self.center).dot(n);
        let db = (b - self.center).dot(n);
        if da.signum() == db.signum() || (da - db).abs() < 1e-6 {
            return false;
        }
        let p = self.rot.inverse() * (a + (b - a) * (da / (da - db)) - self.center);
        let (hw, hh) = (self.width * 0.5, self.height * 0.5);
        if self.hoop {
            (p.x / hw).powi(2) + (p.y / hh).powi(2) <= 1.0
        } else {
            p.x.abs() <= hw && p.y.abs() <= hh
        }
    }

    /// Frame pieces (lit up as the next gate) and the stand that holds it up.
    pub(crate) fn frame(&self, bar: f32, stand: bool) -> (Vec<Solid>, Vec<Solid>) {
        let (hw, hh) = (self.width * 0.5, self.height * 0.5);
        let piece = |local: Vec3, half: Vec3, spin: f32| {
            Solid::new(self.center + self.rot * local, half, self.rot * Quat::from_rotation_z(spin), false)
        };
        let mut bars = Vec::new();
        let mut feet: Vec<Vec3> = Vec::new(); // local points the stand legs hang from
        if self.hoop {
            let n = 24;
            let pt = |i: usize| {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                Vec3::new((hw + bar * 0.5) * a.cos(), (hh + bar * 0.5) * a.sin(), 0.0)
            };
            for i in 0..n {
                let (p0, p1) = (pt(i), pt(i + 1));
                let d = p1 - p0;
                bars.push(piece((p0 + p1) * 0.5, Vec3::new(d.length() * 0.5 + bar * 0.15, bar * 0.5, bar * 0.5), d.y.atan2(d.x)));
            }
            feet.extend([pt(n * 3 / 4), pt(n / 4), pt(0), pt(n / 2)]);
        } else {
            bars.push(piece(Vec3::Y * (hh + bar * 0.5), Vec3::new(hw + bar, bar * 0.5, bar * 0.5), 0.0));
            bars.push(piece(-Vec3::Y * (hh + bar * 0.5), Vec3::new(hw + bar, bar * 0.5, bar * 0.5), 0.0));
            bars.push(piece(Vec3::X * (hw + bar * 0.5), Vec3::new(bar * 0.5, hh + bar, bar * 0.5), 0.0));
            bars.push(piece(-Vec3::X * (hw + bar * 0.5), Vec3::new(bar * 0.5, hh + bar, bar * 0.5), 0.0));
            let (x, y) = (hw + bar * 0.5, hh + bar * 0.5);
            feet.extend([Vec3::new(0.0, -y - bar * 0.5, 0.0), Vec3::new(x, y, 0.0), Vec3::new(-x, y, 0.0), Vec3::new(x, -y, 0.0), Vec3::new(-x, -y, 0.0)]);
        }
        let mut stands = Vec::new();
        if stand {
            let dive = self.normal().y.abs() > 0.7;
            let legs: Vec<Vec3> = if dive {
                // horizontal gate: a leg at each side
                if self.hoop { feet.clone() } else { feet[1..].to_vec() }
            } else {
                // upright gate: one pole from the bottom
                vec![feet[0]]
            };
            for l in legs {
                let top = self.center + self.rot * l;
                if top.y > 0.03 {
                    stands.push(Solid::from_aabb(Vec3::new(top.x - 0.012, 0.0, top.z - 0.012), Vec3::new(top.x + 0.012, top.y, top.z + 0.012)));
                }
            }
        }
        (bars, stands)
    }
}

#[derive(Resource)]
pub struct Course {
    pub gates: Vec<Gate>,
    /// Per gate: the racing line's via points on the way to it.
    pub via: Vec<Vec<Vec3>>,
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
            .add_systems(Update, move_sun)
            .add_systems(OnEnter(crate::menu::AppState::Menu), unload_world);
    }
}

/// Back to the main menu: drop the map (and its terrain/sky) until the next FLY.
fn unload_world(mut commands: Commands, q: Query<Entity, Or<(With<MapEntity>, With<crate::terrain::TerrainEntity>)>>) {
    unload(&mut commands, &q);
}

/// Despawn the current map (and its terrain/sky). Maps are built by the loading screen.
pub fn unload(commands: &mut Commands, q: &Query<Entity, Or<(With<MapEntity>, With<crate::terrain::TerrainEntity>)>>) {
    for e in q {
        commands.entity(e).despawn();
    }
    commands.insert_resource(crate::terrain::Outdoor::default());
    commands.insert_resource(Colliders::default());
}

pub fn spawn_map(map: &MapFile, commands: &mut Commands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, images: &mut Assets<Image>) {
    spawn_map_with(map, commands, meshes, mats, images, true);
}

/// `bake = false`: no lightmap, lit live instead (the editor's quick preview).
pub fn spawn_map_with(
    map: &MapFile,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    mats: &mut Assets<StandardMaterial>,
    images: &mut Assets<Image>,
    bake: bool,
) {
    let t0 = std::time::Instant::now();
    let v3 = |a: [f32; 3]| Vec3::from(a);
    let realtime = map.atmosphere.is_some();
    let outdoor = map.sky.is_some() || map.terrain.is_some() || realtime;
    static GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    commands.insert_resource(crate::terrain::Outdoor {
        terrain: map.ground.clone(),
        atmosphere: map.atmosphere.clone(),
        clouds: map.clouds.clone().map(|mut c| {
            // the clouds drift with the wind at their height
            if let (None, Some(w)) = (c.wind, &map.wind) {
                c.wind = Some(w.at(f32::MAX).into());
            }
            c
        }),
        wind: map.wind.clone(),
        generation: GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
    });

    // --- sky & ambient ---
    let sky = map.sky.unwrap_or([0.02, 0.02, 0.03]);
    commands.insert_resource(ClearColor(Color::srgb(sky[0], sky[1], sky[2])));
    let ac = map.ambient_color;
    commands.insert_resource(GlobalAmbientLight {
        color: Color::srgb(ac[0], ac[1], ac[2]),
        brightness: if realtime { 0.0 } else if bake { map.ambient } else { map.ambient * 0.6 },
        // ambient is baked into the lightmap for static geometry (atmosphere maps light the
        // scene from the sky instead)
        affects_lightmapped_meshes: false,
    });

    // --- materials ---
    let mut textures: BTreeMap<&str, Handle<Image>> = BTreeMap::new();
    let mut mat_handles: BTreeMap<String, (Handle<StandardMaterial>, f32)> = BTreeMap::new();
    for (name, m) in &map.materials {
        let tex = (!m.texture.is_empty() && m.texture != "none").then(|| {
            let key = m.texture.as_str();
            textures.entry(key).or_insert_with(|| images.add(texture(key))).clone()
        });
        let h = mats.add(StandardMaterial {
            base_color: Color::srgb(m.color[0], m.color[1], m.color[2]),
            base_color_texture: tex,
            perceptual_roughness: m.roughness,
            metallic: m.metallic,
            emissive: LinearRgba::rgb(m.emissive[0], m.emissive[1], m.emissive[2]),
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

    // --- solids: map shapes + solid gate frames (gates stay separate entities so they can light up) ---
    let solids = map.solids().unwrap_or_else(|e| {
        error!("map '{}': {e}", map.name);
        Vec::new()
    });
    let gates = map.gate_list();
    let mut colliders: Vec<Solid> = solids.iter().map(|(s, _)| *s).collect();
    let mut gate_parts: Vec<(usize, Solid, bool)> = Vec::new(); // (gate, piece, is_bar)
    for (i, (g, def)) in gates.iter().zip(&map.gates).enumerate() {
        let solid = def.frame != "marker";
        let (bars, stands) = g.frame(if solid { 0.03 } else { 0.012 }, solid);
        for b in bars {
            if solid {
                colliders.push(b);
            }
            gate_parts.push((i, b, true));
        }
        for s in stands {
            colliders.push(s);
            gate_parts.push((i, s, false));
        }
    }

    // --- visible faces (skip faces buried in other solids or facing out of the map) ---
    let bounds_min = solids.iter().fold(Vec3::splat(f32::MAX), |a, (s, _)| a.min(s.bounds.min));
    let bounds_max = solids.iter().fold(Vec3::splat(f32::MIN), |a, (s, _)| a.max(s.bounds.max));
    let mut faces: Vec<(usize, Face)> = Vec::new();
    for (si, (s, _)) in solids.iter().enumerate() {
        for f in s.faces() {
            let probe = f.center() + f.normal_at(0.5, 0.5) * 0.003;
            let outside_map = if outdoor {
                probe.y < bounds_min.y
            } else {
                probe.cmplt(bounds_min).any() || probe.cmpgt(bounds_max).any()
            };
            // Buried = the centre and all (slightly inset) corners are inside other solids, so
            // partly covered faces stay.
            let buried = [(0.5, 0.5), (0.02, 0.02), (0.98, 0.02), (0.98, 0.98), (0.02, 0.98)].iter().all(|&(u, v)| {
                let p = f.point(u, v) + f.normal_at(u, v) * 0.003;
                solids.iter().enumerate().any(|(k, (o, _))| k != si && o.contains(p))
            });
            if outside_map || buried {
                continue;
            }
            faces.push((si, f));
        }
    }

    // --- bake (atmosphere maps are lit in real time instead) ---
    let lights: Vec<BakeLight> = map
        .light
        .iter()
        .map(|l| BakeLight { pos: v3(l.pos), lumens: l.intensity, color: v3(l.color), range: l.range })
        .collect();
    let sun = map.sun.as_ref().map(|s| BakeSun { dir: s.dir(), lux: s.illuminance, color: v3(s.color) });
    let settings = BakeSettings { ambient: v3(map.ambient_color) * map.ambient, density: map.lightmap_density, ao_distance: map.ao_distance };
    let face_list: Vec<Face> = faces.iter().map(|(_, f)| *f).collect();
    let unbaked = realtime || !bake;
    let baked = if unbaked {
        bake::Baked { image: Image::default(), uv: vec![(Vec2::ZERO, Vec2::ZERO); face_list.len()], texels: 0 }
    } else {
        bake::bake(&face_list, &colliders, &lights, sun.as_ref(), &settings)
    };
    let lightmap = images.add(baked.image);
    info!(
        "map '{}': {} solids, {} visible faces, {} lightmap texels baked in {:.2}s",
        map.name,
        solids.len(),
        faces.len(),
        baked.texels,
        t0.elapsed().as_secs_f32()
    );

    // --- merge static faces into one mesh per material ---
    let mut builders: BTreeMap<String, MeshBuilder> = BTreeMap::new();
    for (k, (si, f)) in faces.iter().enumerate() {
        let mat = &solids[*si].1;
        let tile = mat_handles.get(mat).map_or(1.0, |m| m.1);
        builders.entry(mat.clone()).or_default().face(f, tile, Some(baked.uv[k]));
    }
    for (mat, b) in builders {
        let handle = mat_handles.get(&mat).map_or(fallback.clone(), |m| m.0.clone());
        let mut e = commands.spawn((MapEntity, Mesh3d(meshes.add(b.build())), MeshMaterial3d(handle), Transform::IDENTITY));
        if !unbaked {
            e.insert(Lightmap { image: lightmap.clone(), uv_rect: Rect::new(0.0, 0.0, 1.0, 1.0), bicubic_sampling: false });
        }
    }

    // --- gate frames: one mesh per gate (bars swap material for the "next gate" highlight) ---
    let mut per_gate: BTreeMap<usize, (MeshBuilder, MeshBuilder)> = BTreeMap::new();
    for (gi, s, is_bar) in &gate_parts {
        let entry = per_gate.entry(*gi).or_default();
        let target = if *is_bar { &mut entry.0 } else { &mut entry.1 };
        for f in s.faces() {
            target.face(&f, 1.0, None);
        }
    }
    for (gi, (bars, stand)) in per_gate {
        commands.spawn((MapEntity, GateBar(gi), Mesh3d(meshes.add(bars.build())), MeshMaterial3d(idle_mat.clone()), NotShadowCaster));
        if !stand.is_empty() {
            commands.spawn((MapEntity, Mesh3d(meshes.add(stand.build())), MeshMaterial3d(black.clone())));
        }
    }

    // --- real-time lights only for dynamic objects (the quad); the world uses the lightmap ---
    let fixture = meshes.add(Cylinder::new(0.12, 0.02));
    let glow = mats.add(StandardMaterial { base_color: Color::WHITE, emissive: LinearRgba::rgb(40.0, 36.0, 30.0), ..default() });
    for l in &map.light {
        commands.spawn((
            MapEntity,
            PointLight {
                intensity: l.intensity,
                range: l.range,
                shadow_maps_enabled: false,
                affects_lightmapped_mesh_diffuse: false,
                color: Color::srgb(l.color[0], l.color[1], l.color[2]),
                ..default()
            },
            Transform::from_translation(v3(l.pos)),
        ));
        if l.fixture {
            commands.spawn((MapEntity, Mesh3d(fixture.clone()), MeshMaterial3d(glow.clone()), Transform::from_translation(v3(l.pos) + Vec3::Y * 0.1), NotShadowCaster));
        }
    }
    commands.remove_resource::<SunMotion>();
    if let (Some(s), true) = (&map.sun, realtime) {
        if s.descend != 0.0 {
            commands.insert_resource(SunMotion { elevation: s.elevation, azimuth: s.azimuth, rate: s.descend, start: f32::NAN });
        }
        let a = map.atmosphere.clone().unwrap_or_default();
        commands.spawn((MapEntity, crate::terrain::sun_bundle(s.dir(), s.illuminance, Color::srgb(s.color[0], s.color[1], s.color[2]), a.first_cascade, a.shadow_distance)));
    } else if let Some(s) = &map.sun {
        commands.spawn((
            MapEntity,
            DirectionalLight {
                illuminance: s.illuminance,
                color: Color::srgb(s.color[0], s.color[1], s.color[2]),
                shadow_maps_enabled: false,
                affects_lightmapped_mesh_diffuse: false,
                ..default()
            },
            Transform::default().looking_to(-s.dir(), Vec3::Y),
        ));
    }

    commands.insert_resource(Colliders(colliders, map.ground.clone()));
    let via = map.gates.iter().map(|g| g.via.iter().map(|&p| v3(p)).collect()).collect();
    commands.insert_resource(Course { gates, via, idle_mat, next_mat });
    commands.insert_resource(MapInfo {
        name: map.name.clone(),
        spawn: Vec3::new(map.spawn[0], map.spawn_height, map.spawn[1]),
        spawn_yaw: map.spawn_yaw,
        pilot: v3(map.pilot),
    });
}

/// Accumulates faces into a single mesh (UV0 = texture coords, UV1 = lightmap atlas).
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
        let (mn, mx) = lightmap_uv.unwrap_or((Vec2::ZERO, Vec2::ZERO));
        for (k, (s, t)) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].into_iter().enumerate() {
            self.pos.push(f.p[k].to_array());
            self.nrm.push(f.n[k].to_array());
            self.uv0.push((f.tex[k] / tile).to_array());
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

/// Tileable value noise: `cells` lattice cells across the texture.
fn vnoise(x: u32, y: u32, size: u32, cells: u32, seed: u32) -> f32 {
    let fx = x as f32 / size as f32 * cells as f32;
    let fy = y as f32 / size as f32 * cells as f32;
    let (ix, iy) = (fx.floor() as u32, fy.floor() as u32);
    let (tx, ty) = (fx.fract(), fy.fract());
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let h = |i: u32, j: u32| hash(i % cells, j % cells, seed);
    let a = h(ix, iy) + (h(ix + 1, iy) - h(ix, iy)) * sx;
    let b = h(ix, iy + 1) + (h(ix + 1, iy + 1) - h(ix, iy + 1)) * sx;
    a + (b - a) * sy
}

/// Fractal noise in 0..1 (octaves from `cells` upwards).
fn fbm(x: u32, y: u32, size: u32, cells: u32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm) = (0.0, 1.0, 0.0);
    for o in 0..octaves {
        sum += vnoise(x, y, size, cells << o, seed + o * 17) * amp;
        norm += amp;
        amp *= 0.5;
    }
    sum / norm
}

/// Texture by name (see maps/README.md). Unknown names give plain white.
fn texture(name: &str) -> Image {
    match name {
        "wood" => wood_texture(),
        "plaster" => plaster_texture(),
        "checker" => checker_texture(),
        "brick" => brick_texture(),
        "concrete" => concrete_texture(),
        "carpet" => carpet_texture(),
        "metal" => metal_texture(),
        "grass" => grass_texture(),
        "asphalt" => asphalt_texture(),
        "bark" => bark_texture(),
        "tiles" => tiles_texture(),
        "leaves" => leaves_texture(),
        "cardboard" => cardboard_texture(),
        _ => {
            warn!("unknown texture '{name}'");
            make_image(4, |_, _| [1.0; 3])
        }
    }
}

/// Red bricks in running bond, 16 courses per tile.
fn brick_texture() -> Image {
    make_image(512, |x, y| {
        let row = y / 32;
        let xo = x + if row % 2 == 1 { 32 } else { 0 };
        let col = (xo / 64) % 8;
        let mortar = y % 32 < 3 || xo % 64 < 3;
        let n = fbm(x, y, 512, 32, 3, 4) * 0.25;
        if mortar {
            let v = 0.62 + n * 0.3;
            return [v, v * 0.97, v * 0.92];
        }
        let tint = 0.7 + hash(col, row, 21) * 0.4;
        let burnt = if hash(col, row, 22) > 0.85 { 0.65 } else { 1.0 };
        let v = (tint - n) * burnt;
        [0.62 * v, 0.27 * v, 0.19 * v]
    })
}

/// Poured concrete: blotchy grey with pores and faint form-panel seams.
fn concrete_texture() -> Image {
    make_image(512, |x, y| {
        let blotch = fbm(x, y, 512, 4, 4, 31);
        let pores = if hash(x, y, 32) > 0.985 { 0.75 } else { 1.0 };
        let seam = if x % 256 < 2 { 0.85 } else { 1.0 };
        let v = (0.62 + (blotch - 0.5) * 0.35 + hash(x, y, 33) * 0.05) * pores * seam;
        [v, v * 0.99, v * 0.97]
    })
}

/// Loop-pile carpet: fine grain, tint with the material colour.
fn carpet_texture() -> Image {
    make_image(256, |x, y| {
        let v = 0.78 + hash(x, y, 41) * 0.16 + (fbm(x, y, 256, 8, 2, 42) - 0.5) * 0.12 - if (x + y) % 4 == 0 { 0.04 } else { 0.0 };
        [v, v, v]
    })
}

/// Brushed steel panels.
fn metal_texture() -> Image {
    make_image(256, |x, y| {
        let streak = vnoise(x, y / 64, 256, 64, 51) * 0.08 + hash(x, y, 52) * 0.04;
        let seam = if y % 128 < 2 || x % 256 < 2 { 0.6 } else { 1.0 };
        let rivet = {
            let (dx, dy) = ((x % 64) as i32 - 32, (y % 128) as i32 - 6);
            if dx * dx + dy * dy < 9 { 0.8 } else { 1.0 }
        };
        let v = (0.78 + streak) * seam * rivet;
        [v, v, v * 1.02]
    })
}

/// Lawn: patchy green with blade speckle.
fn grass_texture() -> Image {
    make_image(512, |x, y| {
        let patch = fbm(x, y, 512, 4, 3, 61);
        let blades = hash(x, y, 62);
        let dry = (fbm(x, y, 512, 8, 2, 63) - 0.6).max(0.0) * 1.5;
        let v = 0.55 + patch * 0.35 + blades * 0.25;
        [(0.28 + dry * 0.5) * v, (0.55 + dry * 0.1) * v, 0.18 * v]
    })
}

/// Asphalt: dark with light aggregate.
fn asphalt_texture() -> Image {
    make_image(256, |x, y| {
        let stone = if hash(x, y, 71) > 0.93 { 0.15 } else { 0.0 };
        let v = 0.24 + fbm(x, y, 256, 8, 3, 72) * 0.1 + hash(x, y, 73) * 0.05 + stone;
        [v, v, v * 1.03]
    })
}

/// Tree bark: vertical furrows.
fn bark_texture() -> Image {
    make_image(256, |x, y| {
        let furrow = vnoise(x, y / 16, 256, 24, 81);
        let v = 0.45 + furrow * 0.45 + hash(x, y, 82) * 0.1 - if furrow < 0.3 { 0.2 } else { 0.0 };
        [0.42 * v, 0.32 * v, 0.24 * v]
    })
}

/// Small square ceramic tiles, 8×8 per tile repeat.
fn tiles_texture() -> Image {
    make_image(256, |x, y| {
        if x % 32 < 2 || y % 32 < 2 {
            return [0.55, 0.55, 0.53];
        }
        let v = 0.88 + hash(x / 32, y / 32, 91) * 0.08 + hash(x, y, 92) * 0.02;
        [v, v, v]
    })
}

/// Clumpy foliage for hedges and tree crowns.
fn leaves_texture() -> Image {
    make_image(256, |x, y| {
        let clump = fbm(x, y, 256, 16, 3, 101);
        let gap = if clump < 0.35 { 0.55 } else { 1.0 };
        let v = (0.6 + clump * 0.6 + hash(x, y, 102) * 0.15) * gap;
        [0.27 * v, 0.56 * v, 0.2 * v]
    })
}

/// Corrugated cardboard boxes (tape strip across the middle).
fn cardboard_texture() -> Image {
    make_image(256, |x, y| {
        let tape = (120..136).contains(&y);
        let v = 0.85 + hash(x, y, 111) * 0.06 + (fbm(x, y, 256, 8, 2, 112) - 0.5) * 0.15;
        if tape { [0.75 * v, 0.62 * v, 0.42 * v] } else { [0.72 * v, 0.55 * v, 0.36 * v] }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the editor writes back reads in as the same map (maps without terrain).
    #[test]
    fn maps_survive_a_save_and_load() {
        for e in std::fs::read_dir("maps").unwrap().flatten() {
            let p = e.path().to_string_lossy().into_owned();
            if !p.ends_with(".toml") {
                continue;
            }
            let map = parse_map_file(&p).unwrap();
            if map.terrain.is_some() {
                continue;
            }
            let text = toml::to_string_pretty(&map).unwrap_or_else(|e| panic!("{p}: {e}"));
            let back: MapFile = toml::from_str(&text).unwrap_or_else(|e| panic!("{p}: {e}\n{text}"));
            let (a, b) = (map.solids().unwrap(), back.solids().unwrap());
            assert_eq!(a.len(), b.len(), "{p}");
            for ((x, m), (y, n)) in a.iter().zip(&b) {
                assert!(m == n && (x.center - y.center).length() < 1e-4 && (x.half - y.half).length() < 1e-4 && x.rot.angle_between(y.rot) < 1e-3, "{p}: {m} {:?} {:?} {:?} / {n} {:?} {:?} {:?}", x.center, x.half, x.rot, y.center, y.half, y.rot);
            }
            assert_eq!(map.gates.len(), back.gates.len());
            assert_eq!(map.materials.len(), back.materials.len());
            assert_eq!(map.light.len(), back.light.len());
            assert_eq!((map.spawn, map.spawn_yaw, map.pilot), (back.spawn, back.spawn_yaw, back.pilot));
            println!("{p}: {} solids, {} bytes", a.len(), text.len());
        }
    }

    /// Every map in maps/ parses, and its spawn, pilot and gates are not stuck inside geometry.
    #[test]
    fn all_maps_are_valid() {
        let mut n = 0;
        for entry in std::fs::read_dir("maps").unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "toml") {
                continue;
            }
            let p = path.to_string_lossy().into_owned();
            let map = parse_map_file(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
            let solids: Vec<Solid> = map.solids().unwrap().into_iter().map(|(s, _)| s).collect();
            for (k, m) in &map.solids().unwrap() {
                assert!(map.materials.contains_key(m), "{p}: unknown material '{m}' (solid at {:?})", k.center);
            }
            let spawn = Vec3::new(map.spawn[0], map.spawn_height + 0.046, map.spawn[1]);
            for s in &solids {
                assert!(s.sphere_contact(spawn, 0.04).is_none(), "{p}: spawn {spawn} touches a solid at {}", s.center);
                assert!(!s.contains(Vec3::from(map.pilot)), "{p}: pilot inside a solid at {}", s.center);
            }
            for (i, g) in map.gate_list().iter().enumerate() {
                // fly-through line: 30 cm either side of the gate centre must be clear
                let (a, b) = (g.center - g.normal() * 0.3, g.center + g.normal() * 0.3);
                for s in &solids {
                    assert!(!s.segment_hits(a, b), "{p}: gate {} at {} is blocked by a solid at {}", i + 1, g.center, s.center);
                }
            }
            if let Some(t) = &map.ground {
                assert!(Vec3::from(map.pilot).y > t.height(map.pilot[0], map.pilot[2]), "{p}: pilot is underground");
                for (i, g) in map.gate_list().iter().enumerate() {
                    let (a, b) = (g.center - g.normal() * 0.3, g.center + g.normal() * 0.3);
                    assert!(!t.segment_hits(a, b), "{p}: gate {} at {} is in the ground", i + 1, g.center);
                    let bottom = g.center - g.rot * Vec3::Y * g.height * 0.5;
                    assert!(bottom.y > t.height(bottom.x, bottom.z).max(t.sea_level()), "{p}: gate {} at {} has its bottom in the ground or water", i + 1, g.center);
                }
            }
            for l in &map.light {
                assert!(!solids.iter().any(|s| s.contains(Vec3::from(l.pos))), "{p}: light inside a solid at {:?}", l.pos);
            }
            n += 1;
        }
        assert!(n >= 1);
    }
}
