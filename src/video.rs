//! Video pipeline: the FPV camera renders into an image (4:3 for analog, 16:9 HD for digital),
//! which a UI shader then distorts (fisheye) and degrades while upscaling it to the window:
//! grain and snow for analog, compression blocks for digital, both driven by the simulated video
//! link. Digital also stutters and freezes on a weak link. Also handles the FPS cap.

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

#[derive(Component)]
struct UiCam;

/// Digital lens: how fisheye it is (1 = equidistant fisheye, 0 = rectilinear). Must match the
/// shader's `DIGITAL_LENS_MIX`.
pub const DIGITAL_LENS_MIX: f32 = 0.5;

/// Lens setup shared with the camera: rectilinear render FOV and the fisheye remap parameters.
pub struct Lens {
    /// Vertical FOV (rad) of the rectilinear render.
    pub render_vfov: f32,
    /// Fisheye corner half-angle (rad), 0 when the lens is rectilinear.
    pub corner_angle: f32,
}

pub fn lens_for(cfg: &Config, line_of_sight: bool) -> Lens {
    let aspect = cfg.video.aspect();
    if line_of_sight {
        return Lens { render_vfov: if cfg.video.digital() { 40f32 } else { 50f32 }.to_radians(), corner_angle: 0.0 };
    }
    // the GoPro has its own lens: Wide (barrel distortion) or Linear
    let (fov, fisheye) = if cfg.video.gopro() { (cfg.gopro.fov, cfg.gopro.lens != "linear") } else { (cfg.camera.fov, cfg.video.fisheye) };
    let half_h = (fov * 0.5).to_radians();
    // Edge positions as a fraction of the corner radius (4:3: 0.8 and 0.6).
    let diag = (1.0 + aspect * aspect).sqrt();
    let (ex, ey) = (aspect / diag, 1.0 / diag);
    if cfg.video.digital() && fisheye {
        // HD action-cam lens: between rectilinear and fisheye (r ~ a*angle + (1-a)*tan(angle)):
        // wide, straight-ish in the middle, bending towards the edges. Find the corner angle that
        // puts the configured horizontal FOV at the horizontal edge.
        let g = |t: f32| DIGITAL_LENS_MIX * t + (1.0 - DIGITAL_LENS_MIX) * t.tan();
        let (mut lo, mut hi) = (half_h, 80f32.to_radians());
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            if g(half_h) > ex * g(mid) { lo = mid } else { hi = mid }
        }
        let corner = 0.5 * (lo + hi);
        return Lens { render_vfov: 2.0 * (corner.tan() * ey).atan(), corner_angle: corner };
    }
    if fisheye {
        // Equidistant: angle grows linearly with the radius; the horizontal edge sits at `ex`.
        let corner = (half_h / ex).min(82f32.to_radians());
        Lens { render_vfov: 2.0 * (corner.tan() * ey).atan(), corner_angle: corner }
    } else {
        Lens { render_vfov: 2.0 * (half_h.min(85f32.to_radians()).tan() / aspect).atan(), corner_angle: 0.0 }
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

        let (w, h) = app.world().resource::<Config>().video.target_size();
        let target = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(w, h, TextureFormat::Rgba8UnormSrgb, None));
        app.insert_resource(VideoTarget(target))
            .init_resource::<LineOfSight>()
            .add_plugins(UiMaterialPlugin::<AnalogMaterial>::default())
            .add_systems(Startup, setup)
            .init_resource::<Freeze>()
            .add_systems(Update, (update_video, digital_freeze, digital_resolution, digital_camera))
            .add_systems(Last, fps_cap);
    }
}

fn setup(mut commands: Commands, target: Res<VideoTarget>, osd: Res<crate::osd::OsdImage>, mut materials: ResMut<Assets<AnalogMaterial>>) {
    // The window only shows UI: the video node + OSD on top.
    commands.spawn((UiCam, Camera2d, IsDefaultUiCamera, Camera { order: 1, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() }));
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
    mut node: Query<(&mut Node, &MaterialNode<AnalogMaterial>, &mut Visibility), With<VideoNode>>,
    mut materials: ResMut<Assets<AnalogMaterial>>,
    state: Res<State<crate::menu::AppState>>,
    mut ui_cam: Query<&mut Camera, With<UiCam>>,
) {
    // On the main menu the window shows the menu's own 3D scene, not the FPV feed.
    let flying = *state.get() == crate::menu::AppState::Flying;
    if let Ok(mut c) = ui_cam.single_mut() {
        // (transparent, not "don't clear": this camera draws into its own texture, which would
        // otherwise still hold the last flight frame and cover the menu's 3D view)
        let want = ClearColorConfig::Custom(if flying { Color::BLACK } else { Color::NONE });
        if !matches!((&c.clear_color, &want), (ClearColorConfig::Custom(a), ClearColorConfig::Custom(b)) if a == b) {
            c.clear_color = want;
        }
    }
    let Ok(window) = window.single() else { return };
    let Ok((mut n, handle, mut vis)) = node.single_mut() else { return };
    let want_vis = if flying { Visibility::Inherited } else { Visibility::Hidden };
    if *vis != want_vis {
        *vis = want_vis;
    }
    let (origin, size) = canvas(window, cfg.video.aspect());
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
        // (the GoPro records onboard: no radio link in the way)
        let quality = if los.0 || cfg.video.gopro() { 1.0 } else { link.video_quality };
        // 0 = clean, 1 = analog, 2 = digital
        let mode = if los.0 { 0.0 } else if cfg.video.digital() { 2.0 } else if cfg.video.analog { 1.0 } else { 0.0 };
        m.params = AnalogParams {
            a: Vec4::new(time.elapsed_secs_wrapped(), quality, cfg.video.grain, tan_c),
            b: Vec4::new(lens.corner_angle, sag, mode, cfg.video.aspect()),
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

/// Digital link stutter: on a weak signal the goggles show the last good frame for a moment
/// (we stop rendering the FPV camera, so its image holds), and freeze completely when it's lost.
#[derive(Resource, Default)]
struct Freeze {
    until: f32,
    rng: u32,
    /// While frozen the FPV camera renders into this tiny throwaway image, so the video texture
    /// keeps the last frame. (Deactivating the camera instead would leave a frame with no 3D view
    /// at all, which Bevy's atmosphere environment probe can't handle.)
    sink: Option<Handle<Image>>,
    sunk: bool,
}

fn digital_freeze(
    time: Res<Time<Real>>,
    cfg: Res<Config>,
    link: Res<Link>,
    los: Res<LineOfSight>,
    tour: Option<Res<crate::tour::TourArgs>>,
    state: Res<State<crate::menu::AppState>>,
    mut freeze: ResMut<Freeze>,
    mut cam: Query<(&mut Camera, &mut bevy::camera::RenderTarget), With<crate::hud::FpvCamera>>,
    target: Res<VideoTarget>,
    mut images: ResMut<Assets<Image>>,
) {
    if tour.is_some() {
        return; // the tour records with its own camera
    }
    let now = time.elapsed_secs();
    let q = link.video_quality;
    let mut frozen = false;
    if cfg.video.digital() && !cfg.video.gopro() && !los.0 {
        if q < 0.04 {
            frozen = true; // signal lost: last frame stays up
        } else if now < freeze.until {
            frozen = true;
        } else if q < 0.45 {
            // xorshift for the stutter dice
            freeze.rng ^= freeze.rng << 13;
            freeze.rng ^= freeze.rng >> 17;
            freeze.rng ^= freeze.rng << 5;
            if freeze.rng == 0 {
                freeze.rng = 0x9E37_79B9;
            }
            let roll = (freeze.rng % 10_000) as f32 / 10_000.0;
            let bad = (0.45 - q) / 0.45;
            // chance per second of a hitch, scaled to this frame
            if roll < bad * bad * 6.0 * time.delta_secs() {
                freeze.until = now + 0.06 + 0.35 * bad * roll.fract().max(0.3);
                frozen = true;
            }
        }
    }
    // no FPV rendering on the main menu (but behind the loading screen, so the first frames of
    // flight are ready: terrain streamed, shaders compiled)
    let active = *state.get() != crate::menu::AppState::Menu;
    let sink = freeze.sink.get_or_insert_with(|| images.add(Image::new_target_texture(8, 8, TextureFormat::Rgba8UnormSrgb, None))).clone();
    for (mut c, mut rt) in &mut cam {
        if c.is_active != active {
            c.is_active = active;
        }
        if frozen != freeze.sunk {
            *rt = bevy::camera::RenderTarget::Image(if frozen { sink.clone() } else { target.0.clone() }.into());
        }
    }
    freeze.sunk = frozen;
}

/// Digital: render at the window's real resolution times `digital_scale` (so the HD picture is
/// never upscaled), following window resizes.
fn digital_resolution(
    time: Res<Time<Real>>,
    cfg: Res<Config>,
    window: Query<&Window, With<PrimaryWindow>>,
    target: Res<VideoTarget>,
    mut images: ResMut<Assets<Image>>,
    mut pending: Local<Option<(UVec2, f32)>>,
    bench: Option<Res<crate::bench::Bench>>,
) {
    if !cfg.video.digital() {
        *pending = None;
        return;
    }
    let Ok(window) = window.single() else { return };
    let (_, size) = canvas(window, cfg.video.aspect());
    let (scale, max_px) = if cfg.video.gopro() { (cfg.gopro.render_scale.clamp(0.5, 3.0), 16.6e6) } else { (cfg.video.digital_scale.clamp(0.5, 2.0), 8.3e6) };
    let px = bench.as_ref().map_or(size * window.scale_factor() * scale, |b| b.render_size(scale));
    // at most 4K-ish worth of pixels (twice that for the GoPro)
    let k = (max_px / (px.x * px.y)).sqrt().min(1.0);
    let want = UVec2::new(((px.x * k / 2.0).round() as u32 * 2).clamp(320, 5760), ((px.y * k / 2.0).round() as u32 * 2).clamp(180, 3240));
    let Some(img) = images.get(&target.0) else { return };
    let have = UVec2::new(img.width(), img.height());
    if have == want {
        *pending = None;
        return;
    }
    // wait until the window has stopped changing size
    let now = time.elapsed_secs();
    match *pending {
        Some((w, since)) if w == want && now - since > 0.25 => {
            if let Some(mut img) = images.get_mut(&target.0) {
                img.resize(bevy::render::render_resource::Extent3d { width: want.x, height: want.y, depth_or_array_layers: 1 });
                info!("digital video: rendering at {}x{}", want.x, want.y);
            }
            *pending = None;
        }
        Some((w, _)) if w == want => {}
        _ => *pending = Some((want, now)),
    }
}

/// Marks the FPV camera as set up for digital.
#[derive(Component)]
struct DigitalCam;

/// Digital: the camera pipeline of an HD FPV camera. HDR, a touch of bloom on highlights, light
/// sharpening, the punchy default colour, and motion blur from the shutter. Analog cameras get
/// none of it.
#[allow(clippy::type_complexity)]
fn digital_camera(
    mut commands: Commands,
    cfg: Res<Config>,
    outdoor: Res<crate::terrain::Outdoor>,
    mut applied: Local<Option<(f32, bool, bool, u32)>>,
    cams: Query<(Entity, Has<DigitalCam>, Has<bevy::camera::Hdr>), With<crate::hud::FpvCamera>>,
) {
    use bevy::anti_alias::contrast_adaptive_sharpening::ContrastAdaptiveSharpening;
    use bevy::post_process::bloom::Bloom;
    use bevy::render::view::{ColorGrading, ColorGradingGlobal, ColorGradingSection};
    let base = outdoor.atmosphere.as_ref().map_or(bevy::camera::Exposure::default().ev100, |a| a.exposure);
    let want = cfg.video.digital();
    let gopro = cfg.video.gopro();
    let blur = if gopro { cfg.gopro.motion_blur } else { cfg.video.motion_blur };
    let key = (base, blur, gopro, cfg.gopro.msaa);
    for (e, has_ae, has_hdr) in &cams {
        if want {
            if has_ae && has_hdr && *applied == Some(key) {
                continue;
            }
            let section = ColorGradingSection { saturation: 1.0, contrast: 1.06, gamma: 1.0, gain: 1.0, lift: 0.0 };
            commands.entity(e).insert((
                bevy::camera::Hdr,
                bevy::camera::Exposure { ev100: base },
                DigitalCam,
                Bloom { intensity: 0.05, ..Bloom::NATURAL },
                ContrastAdaptiveSharpening { enabled: true, sharpening_strength: 0.3, denoise: false },
                // the picture is rendered above display resolution and filtered down by the lens
                // pass (supersampling), so MSAA would only cost time
                Msaa::Off,
                ColorGrading {
                    global: ColorGradingGlobal { post_saturation: 1.12, ..default() },
                    shadows: section,
                    midtones: section,
                    highlights: section,
                },
            ));
            if gopro {
                // the action camera: MSAA on top of supersampling, a 180 degree shutter, its
                // natural colour profile, gentle sharpening
                let msaa = match cfg.gopro.msaa {
                    0 | 1 => Msaa::Off,
                    2 => Msaa::Sample2,
                    _ => Msaa::Sample4,
                };
                let natural = ColorGradingSection { saturation: 1.0, contrast: 1.03, gamma: 1.0, gain: 1.0, lift: 0.0 };
                commands.entity(e).insert((
                    msaa,
                    Bloom { intensity: 0.04, ..Bloom::NATURAL },
                    ContrastAdaptiveSharpening { enabled: true, sharpening_strength: 0.15, denoise: false },
                    ColorGrading {
                        global: ColorGradingGlobal { post_saturation: 1.05, ..default() },
                        shadows: natural,
                        midtones: natural,
                        highlights: natural,
                    },
                ));
            }
            if blur {
                let (shutter, samples) = if gopro { (0.5, 4) } else { (0.35, 2) };
                commands.entity(e).insert(crate::blur::CameraBlur { shutter, samples });
            } else {
                commands.entity(e).remove::<crate::blur::CameraBlur>();
            }
            *applied = Some(key);
        } else if has_ae {
            let mut ec = commands.entity(e);
            ec.remove::<(DigitalCam, Bloom, ContrastAdaptiveSharpening, crate::blur::CameraBlur)>().insert((ColorGrading::default(), Msaa::Sample4));
            if outdoor.atmosphere.is_none() {
                ec.remove::<bevy::camera::Hdr>();
            }
            *applied = None;
        }
    }
}
