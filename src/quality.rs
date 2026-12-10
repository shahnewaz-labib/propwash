//! Rendering quality: the knobs GoPro mode turns up. Everything else uses the normal settings.
//! The benchmark (bench.rs) records which quality it measured.

use crate::config::Config;
use bevy::prelude::*;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    /// How far full terrain, tree and town detail reaches (1 = normal).
    pub detail: f32,
    /// Sun shadow map size and reach (multiple of the map's shadow distance).
    pub shadow_map: u32,
    pub shadow_distance: f32,
    /// Shadow cascades (0 = no sun shadows).
    pub cascades: u32,
    /// Clouds marched at full resolution, and the step budget per pixel.
    pub clouds_full_res: bool,
    pub cloud_steps: f32,
    /// March a quarter of the cloud texels each frame and fill in from history.
    pub cloud_interleave: bool,
}

impl Quality {
    pub const NORMAL: Self = Self { detail: 1.0, shadow_map: 4096, shadow_distance: 1.0, cascades: 4, clouds_full_res: false, cloud_steps: 200.0, cloud_interleave: true };

    pub fn from_config(cfg: &Config) -> Self {
        let q = if !cfg.video.gopro() {
            Self::NORMAL
        } else {
            let g = &cfg.gopro;
            Self {
                detail: g.detail.clamp(0.5, 3.0),
                shadow_map: g.shadow_map.clamp(1024, 8192).next_power_of_two(),
                shadow_distance: g.shadow_distance.clamp(0.5, 4.0),
                cascades: 4,
                clouds_full_res: g.clouds_full_res,
                cloud_steps: g.cloud_steps.clamp(64, 512) as f32,
                cloud_interleave: g.cloud_interleave,
            }
        };
        q.with_overrides(&std::env::var("PROPWASH_QUALITY").unwrap_or_default())
    }

    /// Developer overrides for performance work, e.g. `PROPWASH_QUALITY=cascades=0,cloud_steps=100`
    /// (keys: detail, shadow_map, shadow_distance, cascades, cloud_steps, clouds_full_res,
    /// cloud_interleave).
    pub fn with_overrides(mut self, spec: &str) -> Self {
        for kv in spec.split(',').filter(|s| !s.trim().is_empty()) {
            let Some((k, v)) = kv.split_once('=') else { continue };
            let f: f32 = v.trim().parse().unwrap_or(f32::NAN);
            if f.is_nan() {
                continue;
            }
            match k.trim() {
                "detail" => self.detail = f,
                "shadow_map" => self.shadow_map = (f as u32).max(256).next_power_of_two(),
                "shadow_distance" => self.shadow_distance = f,
                "cascades" => self.cascades = (f as u32).min(4),
                "cloud_steps" => self.cloud_steps = f,
                "clouds_full_res" => self.clouds_full_res = f > 0.0,
                "cloud_interleave" => self.cloud_interleave = f > 0.0,
                // (measuring only: which streamed geometry casts sun shadows)
                "tree_shadows" => DEV_NO_TREE_SHADOWS.store(f <= 0.0, Ordering::Relaxed),
                "terrain_shadows" => DEV_NO_TERRAIN_SHADOWS.store(f <= 0.0, Ordering::Relaxed),
                "shadow_filter" => DEV_SHADOW_FILTER.store(f as u32 + 1, Ordering::Relaxed),
                _ => warn!("PROPWASH_QUALITY: unknown key {k}"),
            }
        }
        self
    }
}

pub static DEV_SHADOW_FILTER: AtomicU32 = AtomicU32::new(0);
pub static DEV_NO_TREE_SHADOWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static DEV_NO_TERRAIN_SHADOWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The detail multiplier, for code that runs outside the ECS (terrain streaming in tasks).
static DETAIL: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0

pub fn detail() -> f32 {
    f32::from_bits(DETAIL.load(Ordering::Relaxed))
}

pub struct QualityPlugin;

impl Plugin for QualityPlugin {
    fn build(&self, app: &mut App) {
        let q = Quality::from_config(app.world().resource::<Config>());
        DETAIL.store(q.detail.to_bits(), Ordering::Relaxed);
        app.insert_resource(q).add_systems(PreUpdate, follow_config);

        // The sky's ambient light (Bevy's atmosphere environment map) is re-filtered from scratch
        // every frame: a 1024-sample irradiance convolution and the specular mips, ~1.8 ms on an
        // RX 5500 XT. The sky changes over minutes, not frames: refilter every few frames (the
        // filtered maps persist in between).
        if let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) {
            use bevy::pbr::generate::{downsampling_system, prepare_generated_environment_map_bind_groups};
            use bevy::render::RenderSystems;
            render_app
                .init_resource::<RenderFrame>()
                .add_systems(bevy::render::ExtractSchedule, |mut f: ResMut<RenderFrame>| f.0 = f.0.wrapping_add(1))
                // the filter passes need the bind groups Bevy prepares every frame: on the frames
                // in between, take them away again before the passes run
                .add_systems(
                    bevy::render::Render,
                    skip_env_map_filter
                        .after(RenderSystems::PrepareBindGroups)
                        .after(prepare_generated_environment_map_bind_groups)
                        .before(downsampling_system)
                        .before(RenderSystems::Render),
                );
        }
    }
}

/// Render frames since startup.
#[derive(Resource, Default)]
struct RenderFrame(u32);

/// Refilter the sky's environment map this frame? The first frames (a new map's empty probe),
/// then every 6th.
fn skip_env_map_filter(world: &mut World) {
    let f = world.resource::<RenderFrame>().0;
    if f < 30 || f % 6 == 0 {
        return;
    }
    let mut q = world.query_filtered::<Entity, With<bevy::pbr::generate::GeneratorBindGroups>>();
    let ents: Vec<Entity> = q.iter(world).collect();
    for e in ents {
        world.entity_mut(e).remove::<bevy::pbr::generate::GeneratorBindGroups>();
    }
}

/// Settings changed (video mode, [gopro]): new quality. Terrain and sky pick it up on the next
/// map load; shadows and clouds right away.
fn follow_config(cfg: Res<Config>, mut q: ResMut<Quality>) {
    if !cfg.is_changed() {
        return;
    }
    let new = Quality::from_config(&cfg);
    if new != *q {
        DETAIL.store(new.detail.to_bits(), Ordering::Relaxed);
        *q = new;
        info!("render quality: {new:?}");
    }
}
