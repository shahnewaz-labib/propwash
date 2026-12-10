//! Volumetric clouds: up to three layers (cumulus, stratocumulus, stratus / altostratus) ray
//! marched after the main pass, against the depth buffer, so terrain, the quad and the trees cut
//! into them correctly and you can fly into, through and above them.
//!
//! - Shape: a tiling Perlin-Worley 3D noise (big billows) eroded by a finer Worley noise (the
//!   cauliflower edges), under a height profile per cloud type.
//! - Where: a weather map (one coverage channel per layer, plus how tall the cumulus grow) baked
//!   from the map's layer settings and the terrain: cumulus can pile up over the mountains, a
//!   stratocumulus deck can end in a front.
//! - Light: the sun with multiple scattering (several octaves of ever weaker extinction and
//!   phase), forward and back scattering lobes, sky light from above and ground bounce from
//!   below, distant clouds fading into the haze. Layers are curved with the Earth so a deck
//!   bends down to the horizon.
//! - Shadows: a top-down map of how much sunlight gets through the clouds, rendered every frame
//!   around the camera and used by the land and object shaders (see `CloudShadow`).

use bevy::asset::RenderAssetUsages;
use bevy::core_pipeline::{FullscreenShader, schedule::Core3d, Core3dSystems};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::{
    Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
    extract_resource::{ExtractResource, ExtractResourcePlugin},
    render_asset::RenderAssets,
    render_resource::{
        binding_types::{sampler, texture_2d, texture_3d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer},
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent, BlendFactor, BlendOperation,
        BlendState, CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d, FragmentState, LoadOp, Operations, PipelineCache,
        RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
        ShaderStages, ShaderType, StoreOp, TextureDimension, TextureFormat, TextureSampleType, TextureUsages, UniformBuffer,
    },
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_world::RenderEntity,
    texture::GpuImage,
    view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniformOffset, ViewUniforms},
};
use bevy::light::DirectionalLightTexture;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::shader::ShaderDefVal;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Map settings
// ---------------------------------------------------------------------------

/// `[clouds]` in a map file.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default)]
pub struct CloudsDef {
    /// Wind at cloud level, m/s (x = east, y = south / +z): the clouds drift with it. Left out:
    /// the map's `[wind]` at the cloud base (or a light breeze without one).
    pub wind: Option<[f32; 2]>,
    /// How far you can see through the haze to a cloud (m).
    pub visibility: f32,
    /// Sky light on the clouds, relative to the default for the sun's height.
    pub ambient: f32,
    /// Tint of the sky light (linear rgb).
    pub ambient_color: [f32; 3],
    /// Size of the weather map (m) around the map centre; coverage is clamped beyond it.
    pub extent: f32,
    /// Cloud shadows on the ground.
    pub shadows: bool,
    #[serde(rename = "layer")]
    pub layers: Vec<LayerDef>,
}

impl Default for CloudsDef {
    fn default() -> Self {
        Self { wind: None, visibility: 60_000.0, ambient: 1.0, ambient_color: [0.55, 0.7, 1.0], extent: 80_000.0, shadows: true, layers: Vec::new() }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default)]
pub struct LayerDef {
    /// "cumulus", "stratocumulus", "altocumulus", "stratus", "altostratus" or "cirrus".
    pub kind: String,
    /// Cloud base and the highest tops (m above sea level).
    pub base: f32,
    pub top: f32,
    /// Fraction of the sky covered (0..1), and how much that varies from place to place.
    pub coverage: f32,
    pub variation: f32,
    /// Size of the patches of more / less cloud (m).
    pub patch_size: f32,
    /// Optical thickness multiplier (1 = a typical cloud of the kind).
    pub density: f32,
    /// Size of the individual clouds relative to the default for the kind.
    pub scale: f32,
    /// Extra coverage where the ground is high (cumulus over the mountains), reaching full
    /// strength at `mountain_height` (m).
    pub over_mountains: f32,
    pub mountain_height: f32,
    /// A front: the layer only exists on one side of a line through `front_point` (x, z) facing
    /// `front_dir` (degrees, compass: the side the cloud is on), fading over `front_width` (m).
    pub front_point: Option<[f32; 2]>,
    pub front_dir: f32,
    pub front_width: f32,
    pub seed: u32,
}

impl Default for LayerDef {
    fn default() -> Self {
        Self {
            kind: "cumulus".into(),
            base: 1500.0,
            top: 3500.0,
            coverage: 0.35,
            variation: 0.3,
            patch_size: 9000.0,
            density: 1.0,
            scale: 1.0,
            over_mountains: 0.0,
            mountain_height: 1500.0,
            front_point: None,
            front_dir: 0.0,
            front_width: 2000.0,
            seed: 1,
        }
    }
}

impl CloudsDef {
    pub fn wind(&self) -> [f32; 2] {
        self.wind.unwrap_or([3.0, 1.0])
    }
}

impl LayerDef {
    fn kind_index(&self) -> f32 {
        match self.kind.as_str() {
            "stratus" | "altostratus" | "cirrus" => 0.0,
            "stratocumulus" | "altocumulus" => 1.0,
            _ => 2.0,
        }
    }
    /// Shape noise tile (m), detail noise tile (m), how much the detail eats into the edges.
    fn shape(&self) -> (f32, f32, f32) {
        let (tile, detail, erode) = match self.kind.as_str() {
            "stratus" => (14_000.0, 900.0, 0.18),
            "cirrus" => (9_000.0, 700.0, 0.6),
            "altocumulus" => (3_000.0, 260.0, 0.42),
            "altostratus" => (22_000.0, 1400.0, 0.22),
            "stratocumulus" => (6_000.0, 420.0, 0.36),
            _ => (5_600.0, 260.0, 0.45),
        };
        (tile * self.scale, detail * self.scale.sqrt(), erode)
    }
}

// ---------------------------------------------------------------------------
// Uniforms (must match clouds.wesl)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default, ShaderType, Debug)]
pub struct CloudUniform {
    /// xyz = towards the sun, w = shadow map texel size (m)
    pub sun_dir: Vec4,
    /// rgb = sun illuminance (lux, coloured), w = extinction per metre at density 1
    pub sun_color: Vec4,
    /// rgb = sky light radiance on top of a cloud, w = earth radius
    pub amb_top: Vec4,
    /// rgb = light from below (ground bounce), w = number of layers
    pub amb_bottom: Vec4,
    /// xy = weather map origin (world xz), z = size (m), w = time (s)
    pub weather: Vec4,
    /// x = max distance, y = haze visibility (m), z = max steps, w = shadow strength
    pub params: Vec4,
    /// xy = shape noise offset (wind, m), zw = detail noise offset
    pub wind: Vec4,
    /// per layer: base, top, coverage scale, density
    pub la: [Vec4; 3],
    /// per layer: kind, shape tile (m), detail tile (m), detail erosion
    pub lb: [Vec4; 3],
    /// per layer: x = streak stretch (1 = none), y = streak direction (radians)
    pub lc: [Vec4; 3],
    /// The shadow map lies in the plane through `shadow.xyz` facing the sun (the sun light's
    /// own frame, as Bevy projects a light texture): w = half size (m)
    pub shadow: Vec4,
    /// world directions of the shadow map's x and y
    pub shadow_x: Vec4,
    pub shadow_y: Vec4,
    /// x = frame number (for the jitter), y = march resolution divisor (1 = full, 2 = half),
    /// z = interleave (2: each frame marches one texel of every 2x2, in turn; 1: all of them)
    pub frame: Vec4,
}

/// On a camera: render clouds into this view.
#[derive(Component, Clone, Copy, Default)]
pub struct CloudCamera;

/// The current cloud setup (main world), updated every frame.
#[derive(Resource, Clone, Default)]
pub struct CloudState {
    pub def: Option<CloudsDef>,
    pub uniform: CloudUniform,
    /// Map generation the weather map was built for.
    built: u32,
    /// The weather map on the CPU (for the thermals under the cumulus, see air.rs).
    pub weather: Option<std::sync::Arc<crate::air::Weather>>,
    /// Cloud shadow map, built progressively: frames into the current cycle, the buffer being
    /// built (the other one is shown) and the centre it is built around.
    shadow_frame: u32,
    shadow_back: usize,
    shadow_centre: Vec3,
}

/// The cloud shadow map is rebuilt over this many frames (a slice of rows each), then swapped
/// in: a sixth of the work every frame instead of a 5 ms spike every third.
const SHADOW_SLICES: u32 = 6;

impl CloudState {
    /// The clouds have been set up for this map generation.
    pub fn ready_for(&self, generation: u32) -> bool {
        self.built == generation
    }

    /// The first cumulus layer, for the thermals that feed it.
    pub fn cumulus(&self) -> Option<crate::air::Cumulus> {
        let def = self.def.as_ref()?;
        let weather = self.weather.clone()?;
        let (index, l) = def.layers.iter().take(3).enumerate().find(|(_, l)| l.kind == "cumulus")?;
        let (tile, _, erode) = l.shape();
        Some(crate::air::Cumulus {
            index,
            base: l.base,
            top: l.top,
            tile,
            erode,
            drift: Vec2::from(def.wind()),
            weather,
            noise: shape_noise(),
            n: SHAPE_N,
        })
    }
}

/// The shape noise on the CPU (the same bytes the GPU texture holds).
static SHAPE_NOISE: std::sync::OnceLock<std::sync::Arc<Vec<u8>>> = std::sync::OnceLock::new();

pub fn shape_noise() -> std::sync::Arc<Vec<u8>> {
    SHAPE_NOISE.get_or_init(|| std::sync::Arc::new(noise_bytes()[..SHAPE_N * SHAPE_N * SHAPE_N * 4].to_vec())).clone()
}

/// Textures shared by the cloud pass and the shaders that read the cloud shadow.
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct CloudTextures {
    pub shape: Handle<Image>,
    pub detail: Handle<Image>,
    pub weather: Handle<Image>,
    /// Sunlight transmitted through the clouds, top-down around the camera (R): one shown, one
    /// being built.
    pub shadow: [Handle<Image>; 2],
}

#[derive(Resource, Clone, Default)]
struct ExtractedCloudUniform(Option<CloudUniform>, ShadowWork);

/// This frame's slice of the cloud shadow map: which buffer, which slice.
#[derive(Clone, Copy, Default)]
struct ShadowWork {
    target: usize,
    slice: u32,
}

pub const SHADOW_RES: u32 = 1024;
pub const SHADOW_HALF: f32 = 20_000.0;

pub struct CloudsPlugin;

impl Plugin for CloudsPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "shaders/clouds.wesl");
        bevy::asset::embedded_asset!(app, "shaders/clouds_composite.wesl");
        bevy::asset::embedded_asset!(app, "shaders/clouds_resolve.wesl");
        let textures = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            let (shape, detail) = noise_textures();
            let shape = images.add(shape);
            let detail = images.add(detail);
            let weather = images.add(weather_image(1, &[[0u8; 4]]));
            let shadow = [images.add(shadow_target()), images.add(shadow_target())];
            CloudTextures { shape, detail, weather, shadow }
        };
        app.insert_resource(textures)
            .init_resource::<CloudState>()
            .init_resource::<ExtractedCloudUniform>()
            .add_plugins((ExtractResourcePlugin::<CloudTextures>::default(), ExtractResourcePlugin::<ExtractedCloudUniform>::default()))
            .add_systems(Update, (setup_clouds, update_clouds.after(setup_clouds), tag_cameras));

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(ExtractSchedule, extract_cloud_views)
            .add_systems(Render, (prepare_clouds.in_set(RenderSystems::PrepareBindGroups), render_shadow_map.in_set(RenderSystems::Render).before(RenderSystems::Cleanup)))
            .add_systems(Core3d, draw_clouds.in_set(Core3dSystems::EarlyPostProcess));
    }
}

impl ExtractResource<RenderApp> for ExtractedCloudUniform {
    type Source = CloudState;
    fn extract_resource(source: &CloudState) -> Self {
        ExtractedCloudUniform(
            source.def.as_ref().filter(|d| !d.layers.is_empty()).map(|_| source.uniform),
            ShadowWork { target: source.shadow_back, slice: source.shadow_frame % SHADOW_SLICES },
        )
    }
}

// ---------------------------------------------------------------------------
// Noise
// ---------------------------------------------------------------------------

fn hash3(x: i32, y: i32, z: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f) ^ seed.wrapping_mul(0x1656_67b1);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^ (h >> 15)
}

fn unit(h: u32) -> f32 {
    (h & 0xff_ffff) as f32 / 16_777_216.0
}

/// Tiling Worley noise: 1 - distance to the nearest feature point, `cells` cells per tile.
fn worley(p: Vec3, cells: i32, seed: u32) -> f32 {
    let q = p * cells as f32;
    let c = q.floor();
    let (cx, cy, cz) = (c.x as i32, c.y as i32, c.z as i32);
    let mut best = 9.0f32;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (ix, iy, iz) = (cx + dx, cy + dy, cz + dz);
                let h = hash3(ix.rem_euclid(cells), iy.rem_euclid(cells), iz.rem_euclid(cells), seed);
                let f = Vec3::new(ix as f32 + unit(h), iy as f32 + unit(h.rotate_left(11) ^ 0x9e37_79b9), iz as f32 + unit(h.rotate_left(22) ^ 0x7f4a_7c15));
                best = best.min(f.distance_squared(q));
            }
        }
    }
    (1.0 - best.sqrt()).clamp(0.0, 1.0)
}

/// Tiling gradient noise, about -1..1.
fn perlin(p: Vec3, period: i32, seed: u32) -> f32 {
    let q = p * period as f32;
    let i = q.floor();
    let f = q - i;
    let (ix, iy, iz) = (i.x as i32, i.y as i32, i.z as i32);
    let grad = |x: i32, y: i32, z: i32, d: Vec3| {
        let h = hash3(x.rem_euclid(period), y.rem_euclid(period), z.rem_euclid(period), seed);
        let g = match h % 12 {
            0 => Vec3::new(1.0, 1.0, 0.0),
            1 => Vec3::new(-1.0, 1.0, 0.0),
            2 => Vec3::new(1.0, -1.0, 0.0),
            3 => Vec3::new(-1.0, -1.0, 0.0),
            4 => Vec3::new(1.0, 0.0, 1.0),
            5 => Vec3::new(-1.0, 0.0, 1.0),
            6 => Vec3::new(1.0, 0.0, -1.0),
            7 => Vec3::new(-1.0, 0.0, -1.0),
            8 => Vec3::new(0.0, 1.0, 1.0),
            9 => Vec3::new(0.0, -1.0, 1.0),
            10 => Vec3::new(0.0, 1.0, -1.0),
            _ => Vec3::new(0.0, -1.0, -1.0),
        };
        g.dot(d)
    };
    let s = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let mut v = [0.0f32; 8];
    for (k, item) in v.iter_mut().enumerate() {
        let (dx, dy, dz) = ((k & 1) as i32, ((k >> 1) & 1) as i32, ((k >> 2) & 1) as i32);
        *item = grad(ix + dx, iy + dy, iz + dz, f - Vec3::new(dx as f32, dy as f32, dz as f32));
    }
    let lx = |a: f32, b: f32| a + (b - a) * s.x;
    let x00 = lx(v[0], v[1]);
    let x10 = lx(v[2], v[3]);
    let x01 = lx(v[4], v[5]);
    let x11 = lx(v[6], v[7]);
    let y0 = x00 + (x10 - x00) * s.y;
    let y1 = x01 + (x11 - x01) * s.y;
    y0 + (y1 - y0) * s.z
}

fn worley_fbm(p: Vec3, cells: i32, seed: u32) -> f32 {
    worley(p, cells, seed) * 0.625 + worley(p, cells * 2, seed + 1) * 0.25 + worley(p, cells * 4, seed + 2) * 0.125
}

fn remap(v: f32, l0: f32, h0: f32, l1: f32, h1: f32) -> f32 {
    l1 + (v - l0) * (h1 - l1) / (h0 - l0)
}

const SHAPE_N: usize = 128;
const DETAIL_N: usize = 32;

fn noise_cache() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))?;
    Some(base.join("propwash").join("cloud-noise-v1.bin"))
}

/// The shape (128³ RGBA: Perlin-Worley, then Worley fbm at 3 frequencies) and detail (32³ RGBA:
/// Worley fbm at 3 frequencies) noise. Cached on disk (about 8.5 MB).
fn noise_bytes() -> Vec<u8> {
    let n1 = SHAPE_N * SHAPE_N * SHAPE_N * 4;
    let n2 = DETAIL_N * DETAIL_N * DETAIL_N * 4;
    noise_cache().and_then(|p| std::fs::read(p).ok()).filter(|b| b.len() == n1 + n2).unwrap_or_else(|| {
        let t0 = std::time::Instant::now();
        let generate = |n: usize, f: &(dyn Fn(Vec3) -> [u8; 4] + Sync)| -> Vec<u8> {
            let mut out = vec![0u8; n * n * n * 4];
            let threads = std::thread::available_parallelism().map_or(4, |v| v.get());
            let per = (n * n * n).div_ceil(threads);
            std::thread::scope(|s| {
                for (part, chunk) in out.chunks_mut(per * 4).enumerate() {
                    s.spawn(move || {
                        for (k, px) in chunk.chunks_exact_mut(4).enumerate() {
                            let i = part * per + k;
                            let p = Vec3::new((i % n) as f32 + 0.5, ((i / n) % n) as f32 + 0.5, (i / (n * n)) as f32 + 0.5) / n as f32;
                            px.copy_from_slice(&f(p));
                        }
                    });
                }
            });
            out
        };
        let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let mut shape = generate(SHAPE_N, &|p| {
            let pf = perlin(p, 4, 11) * 0.6 + perlin(p, 8, 12) * 0.3 + perlin(p, 16, 13) * 0.15;
            let pn = (pf * 0.5 + 0.5).clamp(0.0, 1.0);
            let w = worley_fbm(p, 4, 20);
            let pw = remap(pn, 0.0, 1.0, w, 1.0).clamp(0.0, 1.0);
            [to8(pw), to8(worley_fbm(p, 4, 30)), to8(worley_fbm(p, 8, 40)), to8(worley_fbm(p, 16, 50))]
        });
        let detail = generate(DETAIL_N, &|p| [to8(worley_fbm(p, 2, 60)), to8(worley_fbm(p, 4, 70)), to8(worley_fbm(p, 8, 80)), 255]);
        shape.extend_from_slice(&detail);
        info!("clouds: noise generated in {:.1}s", t0.elapsed().as_secs_f32());
        if let Some(p) = noise_cache() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            let _ = std::fs::write(p, &shape);
        }
        shape
    })
}

fn noise_textures() -> (Image, Image) {
    let n1 = SHAPE_N * SHAPE_N * SHAPE_N * 4;
    let bytes = noise_bytes();
    let _ = SHAPE_NOISE.set(std::sync::Arc::new(bytes[..n1].to_vec()));
    let make = |n: usize, data: Vec<u8>| {
        let mut img = Image::new(
            Extent3d { width: n as u32, height: n as u32, depth_or_array_layers: n as u32 },
            TextureDimension::D3,
            data,
            TextureFormat::Rgba8Unorm,
            RenderAssetUsages::RENDER_WORLD,
        );
        img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::Repeat,
            address_mode_v: ImageAddressMode::Repeat,
            address_mode_w: ImageAddressMode::Repeat,
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            ..default()
        });
        img
    };
    (make(SHAPE_N, bytes[..n1].to_vec()), make(DETAIL_N, bytes[n1..].to_vec()))
}

fn weather_image(res: usize, data: &[[u8; 4]]) -> Image {
    let mut img = Image::new(
        Extent3d { width: res as u32, height: res as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data.iter().flatten().copied().collect(),
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    img
}

fn shadow_target() -> Image {
    let mut img = Image::new_fill(
        Extent3d { width: SHADOW_RES, height: SHADOW_RES, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[255, 255, 255, 255],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_DST;
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    img
}

/// Bake the weather map: per layer, the coverage at each point (0..1) from the layer's base
/// coverage, large patches of more and less cloud, the mountains and the front; alpha = how
/// tall the cumulus grow there (0..1 of the layer).
#[cfg(test)]
pub fn bake_weather(def: &CloudsDef, centre: Vec2, height: &(dyn Fn(f32, f32) -> f32 + Sync)) -> (Image, Vec2, f32) {
    let w = bake_weather_data(def, centre, height);
    (weather_image(w.res, &w.data), w.origin, w.size)
}

pub fn bake_weather_data(def: &CloudsDef, centre: Vec2, height: &(dyn Fn(f32, f32) -> f32 + Sync)) -> crate::air::Weather {
    let res = 512usize;
    let size = def.extent;
    let origin = centre - Vec2::splat(size * 0.5);
    let mut data = vec![[0u8; 4]; res * res];
    let threads = std::thread::available_parallelism().map_or(4, |v| v.get());
    let per = (res * res).div_ceil(threads);
    std::thread::scope(|s| {
        for (part, chunk) in data.chunks_mut(per).enumerate() {
            s.spawn(move || {
                for (k, px) in chunk.iter_mut().enumerate() {
                    let i = part * per + k;
                    let p = origin + (Vec2::new((i % res) as f32, (i / res) as f32) + 0.5) * (size / res as f32);
                    // the mountains' bulk, not every ridge and gully: average the ground
                    let mut ground = 0.0;
                    for (dx, dz) in [(0.0, 0.0), (-900.0, 0.0), (900.0, 0.0), (0.0, -900.0), (0.0, 900.0), (-700.0, -700.0), (700.0, 700.0), (-700.0, 700.0), (700.0, -700.0)] {
                        ground += height(p.x + dx, p.y + dz).max(0.0) / 9.0;
                    }
                    let mut tall = 0.55 + 0.35 * crate::terrain::fbm(p / 7000.0 + 40.0, 3, 901);
                    for (li, l) in def.layers.iter().take(3).enumerate() {
                        let n = crate::terrain::fbm(p / l.patch_size.max(500.0) + li as f32 * 17.3, 4, l.seed + 300);
                        let mut c = l.coverage + l.variation * n * 1.4;
                        if l.over_mountains != 0.0 {
                            let m = smoothstep(l.mountain_height * 0.35, l.mountain_height, ground);
                            c += l.over_mountains * m;
                            if li == 0 {
                                tall += 0.45 * m;
                            }
                        }
                        if let Some(fp) = l.front_point {
                            let a = l.front_dir.to_radians();
                            let n_dir = Vec2::new(a.sin(), -a.cos());
                            let d = (p - Vec2::from(fp)).dot(n_dir) + crate::terrain::fbm(p / 2500.0, 3, l.seed + 310) * l.front_width * 0.8;
                            c *= smoothstep(-l.front_width * 0.5, l.front_width * 0.5, d);
                        }
                        px[li] = (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    }
                    // each cloud reaches its own height: a coarse noise under the tall limit
                    let vary = crate::terrain::fbm(p / 2600.0 + 70.0, 3, 905) * 0.5 + 0.5;
                    let top = tall.clamp(0.0, 1.0) * (0.35 + 0.8 * vary.clamp(0.0, 1.0));
                    px[3] = (top.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            });
        }
    });
    crate::air::Weather { res, origin, size, data }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---------------------------------------------------------------------------
// Main world
// ---------------------------------------------------------------------------

/// On a map (re)load: bake the weather map for its clouds.
pub(crate) fn setup_clouds(outdoor: Res<crate::terrain::Outdoor>, mut state: ResMut<CloudState>, textures: Res<CloudTextures>, mut images: ResMut<Assets<Image>>) {
    if state.built == outdoor.generation {
        return;
    }
    state.built = outdoor.generation;
    state.def = outdoor.clouds.clone().filter(|d| !d.layers.is_empty());
    state.weather = None;
    let Some(def) = state.def.clone() else { return };
    let t0 = std::time::Instant::now();
    let terrain = outdoor.terrain.clone();
    let centre = terrain.as_ref().and_then(|t| t.hills.as_ref().map(|h| h.spawn.xz())).unwrap_or(Vec2::ZERO);
    let h = move |x: f32, z: f32| terrain.as_ref().map_or(0.0, |t| t.height(x, z));
    let weather = bake_weather_data(&def, centre, &h);
    if let Some(mut w) = images.get_mut(&textures.weather) {
        *w = weather_image(weather.res, &weather.data);
    }
    state.uniform.weather = Vec4::new(weather.origin.x, weather.origin.y, weather.size, 0.0);
    state.weather = Some(std::sync::Arc::new(weather));
    info!("clouds: weather map baked in {:.2}s", t0.elapsed().as_secs_f32());
}

/// Cameras that render clouds.
fn tag_cameras(mut commands: Commands, state: Res<CloudState>, cams: Query<(Entity, Has<CloudCamera>), With<Camera3d>>) {
    let want = state.def.is_some();
    for (e, has) in &cams {
        if want && !has {
            commands.entity(e).insert(CloudCamera);
        } else if !want && has {
            commands.entity(e).remove::<CloudCamera>();
        }
    }
}

/// Every frame: sun, sky light, wind drift, and the shadow map: a texture the sun light carries
/// (Bevy's light textures), centred on the camera.
#[allow(clippy::type_complexity)]
fn update_clouds(
    mut commands: Commands,
    time: Res<Time>,
    mut state: ResMut<CloudState>,
    textures: Res<CloudTextures>,
    mut sun: Query<(Entity, &DirectionalLight, &mut Transform, Has<DirectionalLightTexture>), With<crate::terrain::Sun>>,
    cam: Query<(&GlobalTransform, &Camera), (With<Camera3d>, Without<crate::terrain::Sun>)>,
    quality: Res<crate::quality::Quality>,
) {
    let Some(def) = state.def.clone() else {
        for (e, _, mut t, has) in &mut sun {
            if has {
                commands.entity(e).remove::<DirectionalLightTexture>();
                t.scale = Vec3::ONE;
            }
        }
        return;
    };
    let mut sun_dir = Vec3::new(0.3, 0.8, 0.2).normalize();
    let mut sun_lux = Vec3::splat(100_000.0);
    let mut frame = (Vec3::X, Vec3::Y, Quat::IDENTITY);
    // the camera that matters most: the FPV one if it is drawing, else any
    let camp = cam.iter().find(|(_, c)| c.is_active).or(cam.iter().next()).map_or(Vec3::ZERO, |(g, _)| g.translation());
    state.shadow_frame = state.shadow_frame.wrapping_add(1);
    let new_cycle = state.shadow_frame % SHADOW_SLICES == 0;
    for (e, l, mut t, has) in &mut sun {
        let c = l.color.to_linear();
        sun_dir = t.back().as_vec3();
        sun_lux = Vec3::new(c.red, c.green, c.blue) * l.illuminance;
        frame = (t.rotation * Vec3::X, t.rotation * Vec3::Y, t.rotation);
        if def.shadows {
            // centred on the camera, snapped to texels in the light's plane so it doesn't crawl
            let texel = 2.0 * SHADOW_HALF / SHADOW_RES as f32;
            let local = t.rotation.inverse() * camp;
            let snapped = t.rotation * Vec3::new((local.x / texel).round() * texel, (local.y / texel).round() * texel, local.z);
            if new_cycle || !has {
                // the map built over the last cycle is complete: show it, where it was built,
                // and start the next one in the other buffer around the camera now
                let done = state.shadow_back;
                if has {
                    t.translation = state.shadow_centre;
                } else {
                    t.translation = snapped;
                }
                commands.entity(e).insert(DirectionalLightTexture { image: textures.shadow[done].clone(), tiled: true });
                state.shadow_back = 1 - done;
                state.shadow_centre = snapped;
            }
            t.scale = Vec3::splat(SHADOW_HALF);
        }
    }
    // the sunlight reaching the clouds has crossed the atmosphere (as Bevy's sky does for the
    // ground): Rayleigh and haze extinction along the air mass for the sun's height
    let sun_lux0 = sun_lux;
    let sun_lux = sun_lux * sun_transmittance(sun_dir.y, camp.y.max(0.0));
    let u = &mut state.uniform;
    let tsec = time.elapsed_secs();
    let elev = sun_dir.y.clamp(-0.1, 1.0);
    u.sun_dir = sun_dir.extend(2.0 * SHADOW_HALF / SHADOW_RES as f32);
    u.sun_color = sun_lux.extend(0.045);
    // sky light: a fraction of the sunlight scattered by the air, blue by day, warmer and much
    // weaker with a low sun
    let lum = sun_lux.dot(Vec3::new(0.2126, 0.7152, 0.0722)).max(1.0);
    // (from the sunlight above the atmosphere: the sky stays bright while the sun reddens)
    let lum0 = (sun_lux0).dot(Vec3::new(0.2126, 0.7152, 0.0722)).max(1.0);
    let sky = (lum * (0.024 + 0.06 * elev.max(0.0).sqrt())).max(lum0 * 0.022) * def.ambient;
    let tint = Vec3::from(def.ambient_color);
    let warm = sun_lux / lum;
    let amb_col = tint.lerp(tint * 0.6 + warm * 0.4, (1.0 - elev * 4.0).clamp(0.0, 1.0));
    u.amb_top = (amb_col * sky).extend(6_371_000.0);
    // ground bounce: sunlight on the ground (albedo ~0.15) lighting the cloud bases
    let bounce = sun_lux * elev.max(0.0) * 0.12 / std::f32::consts::PI * 0.5;
    u.amb_bottom = (bounce + amb_col * sky * 0.25).extend(def.layers.len().min(3) as f32);
    u.weather.w = tsec;
    u.frame.x = (u.frame.x + 1.0) % 1024.0;
    u.params = Vec4::new(80_000.0, def.visibility, quality.cloud_steps, if def.shadows { 1.0 } else { 0.0 });
    u.frame.y = if quality.clouds_full_res { 1.0 } else { 2.0 };
    // at the normal quality only a quarter of the cloud texels are marched each frame; the
    // temporal resolve fills in the rest from the reprojected history (4x cheaper march)
    u.frame.z = if quality.cloud_interleave { 2.0 } else { 1.0 };
    let w = Vec2::from(def.wind()) * tsec;
    u.wind = Vec4::new(-w.x, -w.y, -w.x * 1.3, -w.y * 1.3);
    for (i, l) in def.layers.iter().take(3).enumerate() {
        let (tile, detail, erode) = l.shape();
        u.la[i] = Vec4::new(l.base, l.top, 1.0, l.density);
        u.lb[i] = Vec4::new(l.kind_index(), tile, detail, erode);
        // cirrus: long streaks along the wind
        let stretch = if l.kind == "cirrus" { 5.0 } else { 1.0 };
        u.lc[i] = Vec4::new(stretch, def.wind()[1].atan2(def.wind()[0]), 0.0, 0.0);
    }
    let centre = state.shadow_centre;
    let u = &mut state.uniform;
    u.shadow = centre.extend(SHADOW_HALF);
    u.shadow_x = frame.0.extend(0.0);
    u.shadow_y = frame.1.extend(0.0);
}

/// Fraction of sunlight (rgb) that gets through the atmosphere to `alt` with the sun at
/// sin(elevation) = `sin_e`: Kasten-Young air mass over Rayleigh (Bevy's Earth coefficients)
/// and a little aerosol.
pub fn sun_transmittance(sin_e: f32, alt: f32) -> Vec3 {
    let e = sin_e.clamp(-0.05, 1.0).asin().to_degrees().max(-2.0);
    let m = 1.0 / (e.to_radians().sin().max(0.0) + 0.50572 * (e + 6.07995).max(0.5).powf(-1.6364));
    let rayleigh = Vec3::new(5.802e-6, 13.558e-6, 33.1e-6) * 8000.0 * (-alt / 8000.0).exp();
    let mie = Vec3::splat(4.44e-6 * 1200.0 * 2.0) * (-alt / 1200.0).exp();
    Vec3::new((-m * (rayleigh.x + mie.x)).exp(), (-m * (rayleigh.y + mie.y)).exp(), (-m * (rayleigh.z + mie.z)).exp())
}

// ---------------------------------------------------------------------------
// Render world
// ---------------------------------------------------------------------------

#[derive(Resource)]
struct CloudsPipeline {
    layout: BindGroupLayoutDescriptor,
    layout_msaa: BindGroupLayoutDescriptor,
    resolve_layout: BindGroupLayoutDescriptor,
    composite_layout: BindGroupLayoutDescriptor,
    composite_layout_msaa: BindGroupLayoutDescriptor,
    shadow_layout: BindGroupLayoutDescriptor,
    repeat: Sampler,
    clamp: Sampler,
    shader: Handle<Shader>,
    resolve_shader: Handle<Shader>,
    composite_shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    march_ids: HashMap<bool, CachedRenderPipelineId>,
    resolve_id: Option<CachedRenderPipelineId>,
    composite_ids: HashMap<(TextureFormat, bool), CachedRenderPipelineId>,
    shadow_id: Option<CachedRenderPipelineId>,
}

/// The half resolution cloud images: rgb = cloud light, a = scene transmittance; and the
/// distance to the clouds (for reprojecting last frame's image).
const MARCH_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const DEPTH_FORMAT: TextureFormat = TextureFormat::R32Float;

/// Per view reprojection data for the temporal resolve (must match clouds_resolve.wesl).
#[derive(Clone, Copy, Default, ShaderType)]
struct ResolveUniform {
    /// last frame's clip_from_world, times a translation to this frame's camera position (so
    /// it takes camera relative points)
    reproj: Mat4,
    /// x = 1 if there is a usable history, y = blend weight of the new frame
    params: Vec4,
}

fn init_pipeline(mut commands: Commands, device: Res<RenderDevice>, assets: Res<AssetServer>, fullscreen: Res<FullscreenShader>) {
    let depth = |msaa: bool| if msaa { texture_depth_2d_multisampled() } else { texture_depth_2d() };
    let entries = |msaa: bool| {
        BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<CloudUniform>(false),
                texture_3d(TextureSampleType::Float { filterable: true }),
                texture_3d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<bevy::render::view::ViewUniform>(true),
                depth(msaa),
            ),
        )
    };
    let composite = |msaa: bool| {
        BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (texture_2d(TextureSampleType::Float { filterable: false }), uniform_buffer::<bevy::render::view::ViewUniform>(true), depth(msaa)),
        )
    };
    let resolve = BindGroupLayoutEntries::sequential(
        ShaderStages::FRAGMENT,
        (
            texture_2d(TextureSampleType::Float { filterable: false }),
            texture_2d(TextureSampleType::Float { filterable: false }),
            texture_2d(TextureSampleType::Float { filterable: true }),
            sampler(SamplerBindingType::Filtering),
            uniform_buffer::<bevy::render::view::ViewUniform>(true),
            uniform_buffer::<ResolveUniform>(false),
        ),
    );
    let shadow_layout = BindGroupLayoutDescriptor::new(
        "clouds_shadow_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<CloudUniform>(false),
                texture_3d(TextureSampleType::Float { filterable: true }),
                texture_3d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let mk = |addr| {
        device.create_sampler(&SamplerDescriptor {
            address_mode_u: addr,
            address_mode_v: addr,
            address_mode_w: addr,
            mag_filter: bevy::render::render_resource::FilterMode::Linear,
            min_filter: bevy::render::render_resource::FilterMode::Linear,
            ..default()
        })
    };
    commands.insert_resource(CloudsPipeline {
        layout: BindGroupLayoutDescriptor::new("clouds_layout", &entries(false)),
        layout_msaa: BindGroupLayoutDescriptor::new("clouds_layout_msaa", &entries(true)),
        resolve_layout: BindGroupLayoutDescriptor::new("clouds_resolve_layout", &resolve),
        composite_layout: BindGroupLayoutDescriptor::new("clouds_composite_layout", &composite(false)),
        composite_layout_msaa: BindGroupLayoutDescriptor::new("clouds_composite_layout_msaa", &composite(true)),
        shadow_layout,
        repeat: mk(bevy::render::render_resource::AddressMode::Repeat),
        clamp: mk(bevy::render::render_resource::AddressMode::ClampToEdge),
        shader: assets.load("embedded://fpv_sim/shaders/clouds.wesl"),
        resolve_shader: assets.load("embedded://fpv_sim/shaders/clouds_resolve.wesl"),
        composite_shader: assets.load("embedded://fpv_sim/shaders/clouds_composite.wesl"),
        fullscreen: fullscreen.clone(),
        march_ids: HashMap::new(),
        resolve_id: None,
        composite_ids: HashMap::new(),
        shadow_id: None,
    });
    commands.insert_resource(CloudHistories::default());
}

fn msaa_defs(msaa: bool) -> Vec<ShaderDefVal> {
    if msaa { vec!["MULTISAMPLED".into()] } else { Vec::new() }
}

impl CloudsPipeline {
    fn march_pipeline(&mut self, cache: &PipelineCache, msaa: bool) -> CachedRenderPipelineId {
        let (layout, shader, fullscreen) = (if msaa { &self.layout_msaa } else { &self.layout }, &self.shader, &self.fullscreen);
        *self.march_ids.entry(msaa).or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("clouds_march_pipeline".into()),
                layout: vec![layout.clone()],
                vertex: fullscreen.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: shader.clone(),
                    shader_defs: msaa_defs(msaa),
                    entry_point: Some("main".into()),
                    targets: vec![
                        Some(ColorTargetState { format: MARCH_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
                        Some(ColorTargetState { format: DEPTH_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
                    ],
                    constants: Vec::new(),
                }),
                ..default()
            })
        })
    }
    fn resolve_pipeline(&mut self, cache: &PipelineCache) -> CachedRenderPipelineId {
        let (layout, shader, fullscreen) = (&self.resolve_layout, &self.resolve_shader, &self.fullscreen);
        *self.resolve_id.get_or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("clouds_resolve_pipeline".into()),
                layout: vec![layout.clone()],
                vertex: fullscreen.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: shader.clone(),
                    shader_defs: Vec::new(),
                    entry_point: Some("main".into()),
                    targets: vec![Some(ColorTargetState { format: MARCH_FORMAT, blend: None, write_mask: ColorWrites::ALL })],
                    constants: Vec::new(),
                }),
                ..default()
            })
        })
    }
    fn composite_pipeline(&mut self, cache: &PipelineCache, format: TextureFormat, msaa: bool) -> CachedRenderPipelineId {
        let (layout, shader, fullscreen) =
            (if msaa { &self.composite_layout_msaa } else { &self.composite_layout }, &self.composite_shader, &self.fullscreen);
        *self.composite_ids.entry((format, msaa)).or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("clouds_composite_pipeline".into()),
                layout: vec![layout.clone()],
                vertex: fullscreen.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: shader.clone(),
                    shader_defs: msaa_defs(msaa),
                    entry_point: Some("main".into()),
                    targets: vec![Some(ColorTargetState {
                        format,
                        // premultiplied: result = clouds + scene * transmittance
                        blend: Some(BlendState {
                            color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::SrcAlpha, operation: BlendOperation::Add },
                            alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                        }),
                        write_mask: ColorWrites::ALL,
                    })],
                    constants: Vec::new(),
                }),
                ..default()
            })
        })
    }
    fn shadow_pipeline(&mut self, cache: &PipelineCache) -> CachedRenderPipelineId {
        let (layout, shader, fullscreen) = (&self.shadow_layout, &self.shader, &self.fullscreen);
        *self.shadow_id.get_or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("clouds_shadow_pipeline".into()),
                layout: vec![layout.clone()],
                vertex: fullscreen.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: shader.clone(),
                    shader_defs: vec!["SHADOW_PASS".into()],
                    entry_point: Some("shadow_main".into()),
                    targets: vec![Some(ColorTargetState { format: TextureFormat::Rgba8Unorm, blend: None, write_mask: ColorWrites::ALL })],
                    constants: Vec::new(),
                }),
                ..default()
            })
        })
    }
}

/// A view's cloud images: this frame's march (colour + distance) and two history images that
/// take turns being read and written.
struct History {
    size: (u32, u32, u32),
    cur: bevy::render::render_resource::TextureView,
    depth: bevy::render::render_resource::TextureView,
    hist: [bevy::render::render_resource::TextureView; 2],
    _textures: Vec<bevy::render::render_resource::Texture>,
    index: usize,
    prev: Option<Mat4>,
}

#[derive(Resource, Default)]
struct CloudHistories(HashMap<Entity, History>);

impl History {
    /// `w` x `h` = the resolved cloud image; the march writes one texel in `step` x `step`.
    fn new(device: &RenderDevice, w: u32, h: u32, step: u32) -> Self {
        let mk = |format, label, (w, h): (u32, u32)| {
            let t = device.create_texture(&bevy::render::render_resource::TextureDescriptor {
                label: Some(label),
                size: Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let v = t.create_view(&bevy::render::render_resource::TextureViewDescriptor::default());
            (t, v)
        };
        let q = (w.div_ceil(step).max(1), h.div_ceil(step).max(1));
        let (t0, cur) = mk(MARCH_FORMAT, "clouds_cur", q);
        let (t1, depth) = mk(DEPTH_FORMAT, "clouds_depth", q);
        let (t2, h0) = mk(MARCH_FORMAT, "clouds_hist0", (w, h));
        let (t3, h1) = mk(MARCH_FORMAT, "clouds_hist1", (w, h));
        Self { size: (w, h, step), cur, depth, hist: [h0, h1], _textures: vec![t0, t1, t2, t3], index: 0, prev: None }
    }
}

#[derive(Component)]
struct CloudViewEnabled;

#[derive(Component)]
struct CloudsBind {
    march: BindGroup,
    march_pipeline: CachedRenderPipelineId,
    resolve: BindGroup,
    resolve_pipeline: CachedRenderPipelineId,
    composite: BindGroup,
    composite_pipeline: CachedRenderPipelineId,
    cur: bevy::render::render_resource::TextureView,
    depth: bevy::render::render_resource::TextureView,
    out: bevy::render::render_resource::TextureView,
}

fn extract_cloud_views(mut commands: Commands, cams: Extract<Query<(RenderEntity, Has<CloudCamera>), With<Camera3d>>>) {
    for (e, on) in &cams {
        if on {
            commands.entity(e).insert(CloudViewEnabled);
        } else {
            commands.entity(e).try_remove::<(CloudViewEnabled, CloudsBind)>();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_clouds(
    mut commands: Commands,
    mut pipeline: ResMut<CloudsPipeline>,
    mut histories: ResMut<CloudHistories>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    view_uniforms: Res<ViewUniforms>,
    uniform: Res<ExtractedCloudUniform>,
    textures: Option<Res<CloudTextures>>,
    images: Res<RenderAssets<GpuImage>>,
    views: Query<(Entity, &ViewTarget, &ViewDepthStencilTexture, &Msaa, &ExtractedView), With<CloudViewEnabled>>,
) {
    let (Some(u), Some(textures), Some(view_binding)) = (uniform.0, textures, view_uniforms.uniforms.binding()) else {
        for (e, ..) in &views {
            commands.entity(e).remove::<CloudsBind>();
        }
        histories.0.clear();
        return;
    };
    let (Some(shape), Some(detail), Some(weather)) = (images.get(&textures.shape), images.get(&textures.detail), images.get(&textures.weather)) else {
        return;
    };
    let mut buf = UniformBuffer::from(u);
    buf.write_buffer(&device, &queue);
    let Some(ub) = buf.binding() else { return };
    let live: Vec<Entity> = views.iter().map(|v| v.0).collect();
    histories.0.retain(|e, _| live.contains(e));
    for (e, target, depth, msaa, view) in &views {
        let ms = msaa.samples() > 1;
        let march_pipeline = pipeline.march_pipeline(&cache, ms);
        let resolve_pipeline = pipeline.resolve_pipeline(&cache);
        let composite_pipeline = pipeline.composite_pipeline(&cache, target.main_texture_format(), ms);
        let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { continue };
        let div = (u.frame.y as u32).max(1);
        let (w, h) = (view.viewport.z.div_ceil(div).max(1), view.viewport.w.div_ceil(div).max(1));
        let step = (u.frame.z as u32).max(1);
        let hist = histories.0.entry(e).or_insert_with(|| History::new(&device, w, h, step));
        if hist.size != (w, h, step) {
            *hist = History::new(&device, w, h, step);
        }
        hist.index ^= 1;
        let (read, write) = (hist.index ^ 1, hist.index);
        // reprojection: last frame's view-projection, fed camera relative points
        let cam = view.world_from_view.translation();
        let clip_from_world = view.clip_from_world.unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        let reproj = hist.prev.map(|m| m * Mat4::from_translation(cam));
        hist.prev = Some(clip_from_world);
        let mut rbuf = UniformBuffer::from(ResolveUniform {
            reproj: reproj.unwrap_or(Mat4::IDENTITY),
            // (interleaved, each texel gets a fresh sample every 4th frame: a bigger share of it)
            params: Vec4::new(if reproj.is_some() { 1.0 } else { 0.0 }, if step > 1 { 0.3 } else { 0.14 }, ((u.frame.x as u32) % 4) as f32, step as f32),
        });
        rbuf.write_buffer(&device, &queue);
        let Some(rb) = rbuf.binding() else { continue };
        let march = device.create_bind_group(
            "clouds_march_bind_group",
            &cache.get_bind_group_layout(if ms { &pipeline.layout_msaa } else { &pipeline.layout }),
            &BindGroupEntries::sequential((
                ub.clone(),
                &shape.texture_view,
                &detail.texture_view,
                &pipeline.repeat,
                &weather.texture_view,
                &pipeline.clamp,
                view_binding.clone(),
                depth_view,
            )),
        );
        let resolve = device.create_bind_group(
            "clouds_resolve_bind_group",
            &cache.get_bind_group_layout(&pipeline.resolve_layout),
            &BindGroupEntries::sequential((&hist.cur, &hist.depth, &hist.hist[read], &pipeline.clamp, view_binding.clone(), rb)),
        );
        let composite = device.create_bind_group(
            "clouds_composite_bind_group",
            &cache.get_bind_group_layout(if ms { &pipeline.composite_layout_msaa } else { &pipeline.composite_layout }),
            &BindGroupEntries::sequential((&hist.hist[write], view_binding.clone(), depth_view)),
        );
        commands.entity(e).insert(CloudsBind {
            march,
            march_pipeline,
            resolve,
            resolve_pipeline,
            composite,
            composite_pipeline,
            cur: hist.cur.clone(),
            depth: hist.depth.clone(),
            out: hist.hist[write].clone(),
        });
    }
}

fn draw_clouds(view: ViewQuery<(&ViewTarget, &ViewUniformOffset, &CloudsBind)>, cache: Res<PipelineCache>, mut ctx: RenderContext) {
    let (target, view_offset, bind) = view.into_inner();
    let (Some(march), Some(resolve), Some(composite)) = (
        cache.get_render_pipeline(bind.march_pipeline),
        cache.get_render_pipeline(bind.resolve_pipeline),
        cache.get_render_pipeline(bind.composite_pipeline),
    ) else {
        return;
    };
    let attach = |view| RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: Operations { load: LoadOp::Clear(LinearRgba::new(0.0, 0.0, 0.0, 1.0).into()), store: StoreOp::Store },
    };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "clouds_march");
    {
        // ray march at half resolution, with a jitter that changes every frame
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("clouds_march"),
            color_attachments: &[Some(attach(&bind.cur)), Some(attach(&bind.depth))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(march);
        pass.set_bind_group(0, &bind.march, &[view_offset.offset]);
        pass.draw(0..3, 0..1);
    }
    span.end(ctx.command_encoder());
    let span = diagnostics.time_span(ctx.command_encoder(), "clouds_resolve_composite");
    {
        // blend with last frame's clouds, reprojected: the noise averages out
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("clouds_resolve"),
            color_attachments: &[Some(attach(&bind.out))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(resolve);
        pass.set_bind_group(0, &bind.resolve, &[view_offset.offset]);
        pass.draw(0..3, 0..1);
    }
    // depth-aware upsample over the scene
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("clouds_composite"),
        color_attachments: &[Some(target.get_unsampled_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(composite);
    pass.set_bind_group(0, &bind.composite, &[view_offset.offset]);
    pass.draw(0..3, 0..1);
    drop(pass);
    span.end(ctx.command_encoder());
}

/// Once per frame (before the views draw): the cloud shadow map.
#[allow(clippy::too_many_arguments)]
fn render_shadow_map(
    mut pipeline: ResMut<CloudsPipeline>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    uniform: Res<ExtractedCloudUniform>,
    textures: Option<Res<CloudTextures>>,
    images: Res<RenderAssets<GpuImage>>,
) {
    let (Some(u), Some(textures)) = (uniform.0, textures) else { return };
    // one slice of rows of the map being built (see SHADOW_SLICES)
    let work = uniform.1;
    let (Some(shape), Some(detail), Some(weather), Some(shadow)) =
        (images.get(&textures.shape), images.get(&textures.detail), images.get(&textures.weather), images.get(&textures.shadow[work.target]))
    else {
        return;
    };
    let id = pipeline.shadow_pipeline(&cache);
    let Some(rp) = cache.get_render_pipeline(id) else { return };
    let mut buf = UniformBuffer::from(u);
    buf.write_buffer(&device, &queue);
    let Some(ub) = buf.binding() else { return };
    let bind_group = device.create_bind_group(
        "clouds_shadow_bind_group",
        &cache.get_bind_group_layout(&pipeline.shadow_layout),
        &BindGroupEntries::sequential((ub, &shape.texture_view, &detail.texture_view, &pipeline.repeat, &weather.texture_view, &pipeline.clamp)),
    );
    let mut encoder = device.create_command_encoder(&bevy::render::render_resource::CommandEncoderDescriptor { label: Some("cloud_shadow") });
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("cloud_shadow"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &shadow.texture_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let rows = SHADOW_RES.div_ceil(SHADOW_SLICES);
        let y0 = (work.slice * rows).min(SHADOW_RES);
        pass.set_scissor_rect(0, y0, SHADOW_RES, rows.min(SHADOW_RES - y0));
        pass.set_pipeline(rp);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coverage_at(img: &Image, origin: Vec2, size: f32, p: Vec2, ch: usize) -> f32 {
        let res = img.width() as usize;
        let uv = (p - origin) / size;
        let (i, j) = ((uv.x * res as f32) as usize, (uv.y * res as f32) as usize);
        img.data.as_ref().unwrap()[(j * res + i) * 4 + ch] as f32 / 255.0
    }

    #[test]
    fn weather_follows_mountains_and_fronts() {
        let def = CloudsDef {
            layers: vec![
                LayerDef { coverage: 0.1, variation: 0.0, over_mountains: 0.5, mountain_height: 1000.0, ..default() },
                LayerDef { kind: "stratocumulus".into(), coverage: 0.9, variation: 0.0, front_point: Some([0.0, 0.0]), front_dir: 90.0, front_width: 1000.0, ..default() },
            ],
            ..default()
        };
        // mountains to the east (x > 5 km), flat to the west
        let ground = |x: f32, _z: f32| if x > 5000.0 { 2000.0 } else { 0.0 };
        let (img, origin, size) = bake_weather(&def, Vec2::ZERO, &ground);
        let c = |x: f32, ch| coverage_at(&img, origin, size, Vec2::new(x, 300.0), ch);
        assert!((c(-10_000.0, 0) - 0.1).abs() < 0.02, "plain {}", c(-10_000.0, 0));
        assert!(c(15_000.0, 0) > 0.55, "mountains {}", c(15_000.0, 0));
        // the deck is east of the front line through the origin (facing 90 = east), gone west of it
        assert!(c(8_000.0, 1) > 0.85 && c(-8_000.0, 1) < 0.05, "front {} {}", c(8_000.0, 1), c(-8_000.0, 1));
    }
}
