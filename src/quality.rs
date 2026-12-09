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
    /// Clouds marched at full resolution, and the step budget per pixel.
    pub clouds_full_res: bool,
    pub cloud_steps: f32,
}

impl Quality {
    pub const NORMAL: Self = Self { detail: 1.0, shadow_map: 4096, shadow_distance: 1.0, clouds_full_res: false, cloud_steps: 200.0 };

    pub fn from_config(cfg: &Config) -> Self {
        if !cfg.video.gopro() {
            return Self::NORMAL;
        }
        let g = &cfg.gopro;
        Self {
            detail: g.detail.clamp(0.5, 3.0),
            shadow_map: g.shadow_map.clamp(1024, 8192).next_power_of_two(),
            shadow_distance: g.shadow_distance.clamp(0.5, 4.0),
            clouds_full_res: g.clouds_full_res,
            cloud_steps: g.cloud_steps.clamp(64, 512) as f32,
        }
    }
}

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
