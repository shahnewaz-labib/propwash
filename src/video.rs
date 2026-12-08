//! Analog video pipeline: the FPV camera renders into a low-resolution 4:3 image (like a real
//! analog camera), which a UI shader then distorts (fisheye) and degrades (grain, breakup driven by
//! the simulated video link) while upscaling it to the window. Also handles the FPS cap.

use crate::config::Config;
use crate::osd::{canvas, Link};
use crate::quad::QuadState;
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType, TextureFormat};
use bevy::shader::{Shader, ShaderRef};
use bevy::window::PrimaryWindow;
use std::sync::OnceLock;

static SHADER: OnceLock<Handle<Shader>> = OnceLock::new();

/// The low-res image the FPV camera renders into.
#[derive(Resource, Clone)]
pub struct VideoTarget(pub Handle<Image>);

#[derive(Clone, Copy, Default, ShaderType)]
struct AnalogParams {
    a: Vec4,
    b: Vec4,
}

#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub struct AnalogMaterial {
    #[uniform(0)]
    params: AnalogParams,
    #[texture(1)]
    #[sampler(2)]
    video: Handle<Image>,
    #[texture(3)]
    #[sampler(4)]
    osd: Handle<Image>,
}

impl UiMaterial for AnalogMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Handle(SHADER.get().expect("analog shader registered").clone())
    }
}

#[derive(Component)]
struct VideoNode;

/// Lens setup shared with the camera: rectilinear render FOV and the fisheye remap parameters.
pub struct Lens {
    /// Vertical FOV (rad) of the rectilinear render.
    pub render_vfov: f32,
    /// Fisheye corner half-angle (rad), 0 when the lens is rectilinear.
    pub corner_angle: f32,
}

pub fn lens_for(cfg: &Config, line_of_sight: bool) -> Lens {
    if line_of_sight {
        return Lens { render_vfov: 50f32.to_radians(), corner_angle: 0.0 };
    }
    let half_h = (cfg.camera.fov * 0.5).to_radians();
    if cfg.video.fisheye {
        // Equidistant: horizontal edge sits at radius 0.8 of the 4:3 corner.
        let corner = (half_h / 0.8).min(82f32.to_radians());
        Lens { render_vfov: 2.0 * (corner.tan() * 0.6).atan(), corner_angle: corner }
    } else {
        Lens { render_vfov: 2.0 * (half_h.min(85f32.to_radians()).tan() * 0.75).atan(), corner_angle: 0.0 }
    }
}

/// Is the line-of-sight view active? (owned by hud.rs, mirrored here for the shader)
#[derive(Resource, Default)]
pub struct LineOfSight(pub bool);

pub struct VideoPlugin;

impl Plugin for VideoPlugin {
    fn build(&self, app: &mut App) {
        let shader = app
            .world_mut()
            .resource_mut::<Assets<Shader>>()
            .add(Shader::from_wgsl(include_str!("shaders/analog.wgsl"), "fpv_sim/analog.wgsl"));
        let _ = SHADER.set(shader);

        let (w, h) = {
            let cfg = app.world().resource::<Config>();
            (cfg.video.width.clamp(160, 3840), cfg.video.height.clamp(120, 2160))
        };
        let target = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(w, h, TextureFormat::Rgba8UnormSrgb, None));
        app.insert_resource(VideoTarget(target))
            .init_resource::<LineOfSight>()
            .add_plugins(UiMaterialPlugin::<AnalogMaterial>::default())
            .add_systems(Startup, setup)
            .add_systems(Update, update_video)
            .add_systems(Last, fps_cap);
    }
}

fn setup(mut commands: Commands, target: Res<VideoTarget>, osd: Res<crate::osd::OsdImage>, mut materials: ResMut<Assets<AnalogMaterial>>) {
    // The window only shows UI: the video node + OSD on top.
    commands.spawn((Camera2d, IsDefaultUiCamera, Camera { order: 1, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() }));
    commands.spawn((
        VideoNode,
        MaterialNode(materials.add(AnalogMaterial { params: AnalogParams::default(), video: target.0.clone(), osd: osd.0.clone() })),
        Node { position_type: PositionType::Absolute, ..default() },
        GlobalZIndex(-10),
    ));
}

fn update_video(
    time: Res<Time>,
    cfg: Res<Config>,
    q: Res<QuadState>,
    link: Res<Link>,
    los: Res<LineOfSight>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut node: Query<(&mut Node, &MaterialNode<AnalogMaterial>), With<VideoNode>>,
    mut materials: ResMut<Assets<AnalogMaterial>>,
) {
    let Ok(window) = window.single() else { return };
    let Ok((mut n, handle)) = node.single_mut() else { return };
    let (origin, cell) = canvas(window);
    let size = cell * Vec2::new(30.0, 16.0);
    if n.left != px(origin.x) || n.width != px(size.x) || n.height != px(size.y) {
        n.left = px(origin.x);
        n.top = px(origin.y);
        n.width = px(size.x);
        n.height = px(size.y);
    }
    let lens = lens_for(&cfg, los.0);
    let sag = ((3.6 - q.voltage) / 0.6).clamp(0.0, 1.0);
    if let Some(mut m) = materials.get_mut(&handle.0) {
        let tan_c = if lens.corner_angle > 0.0 { lens.corner_angle.tan() } else { 0.0 };
        let quality = if los.0 { 1.0 } else { link.video_quality };
        m.params = AnalogParams {
            a: Vec4::new(time.elapsed_secs_wrapped(), quality, cfg.video.grain, tan_c),
            b: Vec4::new(lens.corner_angle, sag, if cfg.video.analog && !los.0 { 1.0 } else { 0.0 }, 0.0),
        };
    }
}

/// Optional frame cap (0 = off): sleep most of the remaining frame time, spin the last bit.
fn fps_cap(cfg: Res<Config>, mut last: Local<Option<std::time::Instant>>) {
    let cap = cfg.video.fps_cap;
    let now = std::time::Instant::now();
    if cap > 0.0 {
        if let Some(prev) = *last {
            let target = std::time::Duration::from_secs_f32(1.0 / cap);
            let elapsed = now - prev;
            if elapsed < target {
                let remaining = target - elapsed;
                if remaining > std::time::Duration::from_millis(2) {
                    std::thread::sleep(remaining - std::time::Duration::from_millis(1));
                }
                while prev.elapsed() < target {
                    std::hint::spin_loop();
                }
            }
        }
    }
    *last = Some(std::time::Instant::now());
}
