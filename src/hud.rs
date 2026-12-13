//! FPV and line-of-sight cameras, and the FPS meter.

use crate::config::Config;
use crate::quad::QuadState;
use bevy::camera::PerspectiveProjection;
use bevy::prelude::*;

#[derive(Component)]
pub struct FpvCamera;

#[derive(Component)]
struct FpsText;

/// Frames counted for the FPS meter since its last update.
#[derive(Default)]
struct FpsWindow {
    frames: u32,
    time: f32,
    worst: f32,
}

#[derive(Resource, Default)]
pub(crate) struct View {
    line_of_sight: bool,
    /// Planes: the camera on the tail, looking forward over the airframe.
    tail: bool,
}

impl View {
    /// The view to start in (`--view tail|los`).
    pub fn starting(tail: bool, line_of_sight: bool) -> Self {
        Self { line_of_sight, tail: tail && !line_of_sight }
    }

    pub fn line_of_sight(&self) -> bool {
        self.line_of_sight
    }
}

/// Another camera position for the view (the replay's chase cam, ...): the quad is shown.
#[derive(Resource, Default)]
pub struct CameraOverride(pub Option<Transform>);

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<View>()
            .init_resource::<CameraOverride>()
            .add_systems(Startup, setup)
            .add_systems(Update, (toggles, update_camera, fps_meter));
    }
}

fn setup(mut commands: Commands, target: Res<crate::video::VideoTarget>) {
    commands.spawn((
        FpvCamera,
        Camera3d::default(),
        bevy::camera::RenderTarget::Image(target.0.clone().into()),
        Projection::Perspective(PerspectiveProjection { near: 0.01, far: 100.0, aspect_ratio: 4.0 / 3.0, ..default() }),
        Transform::default(),
    ));

    commands.spawn((
        FpsText,
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(15.0), ..default() },
        TextColor(Color::srgb(0.75, 1.0, 0.8)),
        BackgroundColor(Color::BLACK.with_alpha(0.55)),
        Visibility::Hidden,
        Node { position_type: PositionType::Absolute, right: px(8), top: px(8), padding: UiRect::axes(px(8), px(4)), ..default() },
        GlobalZIndex(40),
    ));
}

fn toggles(
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<Config>,
    mut view: ResMut<View>,
    mut los: ResMut<crate::video::LineOfSight>,
    mut exit: MessageWriter<AppExit>,
) {
    // C: FPV -> tail cam (planes) -> line of sight -> FPV
    if keys.just_pressed(KeyCode::KeyC) {
        let has_tail = crate::drones::by_id(&cfg.drone).tail_cam.is_some();
        if view.line_of_sight {
            view.line_of_sight = false;
            view.tail = false;
        } else if !view.tail && has_tail {
            view.tail = true;
        } else {
            view.tail = false;
            view.line_of_sight = true;
        }
        los.0 = view.line_of_sight;
    }
    if keys.just_pressed(KeyCode::KeyQ) && (keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight)) {
        exit.write(AppExit::Success);
    }
}

pub(crate) fn update_camera(
    time: Res<Time>,
    mut smooth: Local<Option<Quat>>,
    cfg: Res<Config>,
    view: Res<View>,
    over: Res<CameraOverride>,
    head: Res<crate::headtrack::Head>,
    q: Res<QuadState>,
    map: Res<crate::world::MapInfo>,
    mut cam: Query<(&mut Transform, &mut Projection), With<FpvCamera>>,
    mut model: Query<&mut Visibility, With<crate::quad::Quad>>,
) {
    let tail = if view.tail && !view.line_of_sight { crate::drones::by_id(&cfg.drone).tail_cam } else { None };
    for mut v in &mut model {
        let want = if view.line_of_sight || over.0.is_some() || tail.is_some() { Visibility::Inherited } else { Visibility::Hidden };
        if *v != want {
            *v = want;
        }
    }
    let Ok((mut t, mut proj)) = cam.single_mut() else { return };
    let lens = crate::video::lens_for(&cfg, view.line_of_sight || over.0.is_some());
    if let Projection::Perspective(p) = proj.as_mut() {
        if (p.fov - lens.render_vfov).abs() > 1e-4 {
            p.fov = lens.render_vfov;
        }
        let aspect = cfg.video.aspect();
        if (p.aspect_ratio - aspect).abs() > 1e-4 {
            p.aspect_ratio = aspect;
        }
    }
    if let Some(o) = over.0 {
        *t = o;
    } else if view.line_of_sight {
        // Pilot standing in the living room corner, head height.
        let eye = map.pilot;
        *t = Transform::from_translation(eye).looking_at(q.pos, Vec3::Y);
        // looking round from where you stand: pan around the vertical, then tilt
        t.rotation = head.pan * t.rotation * head.tilt;
    } else if let Some((offset, tilt)) = tail {
        // rigidly on the tail: shakes and banks with the airframe
        t.translation = q.pos + q.rot * Vec3::from(offset);
        t.rotation = q.rot * head.pan * Quat::from_rotation_x(tilt.to_radians()) * head.tilt;
        *smooth = None;
    } else {
        let tilt = Quat::from_rotation_x(cfg.camera.uptilt.to_radians());
        // head tracking: the camera on a pan-tilt gimbal (pan around the frame's up axis)
        let mut rot = q.rot * head.pan * tilt * head.tilt;
        t.translation = q.pos + q.rot * Vec3::from(cfg.quad.camera_offset);
        if cfg.video.gopro() && (cfg.gopro.stabilize || cfg.gopro.horizon_lock) {
            rot = stabilized(&cfg.gopro, rot, time.delta_secs(), &mut smooth);
        } else {
            *smooth = None;
        }
        t.rotation = rot;
    }
}

/// GoPro HyperSmooth: the camera follows the quad's attitude through a low-pass filter (shake and
/// twitches gone, deliberate moves kept), never lagging more than ~20 degrees; horizon lock
/// takes the roll out entirely.
fn stabilized(g: &crate::config::GoproConfig, target: Quat, dt: f32, smooth: &mut Option<Quat>) -> Quat {
    let mut rot = target;
    if g.stabilize {
        let s = smooth.get_or_insert(target);
        let k = 1.0 - (-dt / 0.12).exp();
        let mut next = s.slerp(target, k);
        let lag = next.angle_between(target);
        let max = 20f32.to_radians();
        if lag > max {
            next = target.slerp(next, max / lag);
        }
        *s = next;
        rot = next;
    }
    if g.horizon_lock {
        let fwd = rot * Vec3::NEG_Z;
        if fwd.y.abs() < 0.995 {
            rot = Transform::default().looking_to(fwd, Vec3::Y).rotation;
        }
    }
    rot
}

/// FPS meter: average FPS and frame time over the last half second, plus the slowest frame in
/// that window (a stutter shows up there even when the average looks fine).
fn fps_meter(
    time: Res<Time<Real>>,
    cfg: Res<Config>,
    mut win: Local<FpsWindow>,
    mut text: Query<(&mut Text, &mut Visibility, &mut TextColor), With<FpsText>>,
) {
    let Ok((mut text, mut vis, mut color)) = text.single_mut() else { return };
    let want = if cfg.video.show_fps { Visibility::Visible } else { Visibility::Hidden };
    if *vis != want {
        *vis = want;
    }
    if !cfg.video.show_fps {
        *win = FpsWindow::default();
        return;
    }
    let dt = time.delta_secs();
    win.frames += 1;
    win.time += dt;
    win.worst = win.worst.max(dt);
    if win.time >= 0.5 {
        let fps = win.frames as f32 / win.time;
        let avg_ms = win.time * 1000.0 / win.frames as f32;
        text.0 = format!("{fps:.0} FPS  {avg_ms:.1} ms  (worst {:.1} ms)", win.worst * 1000.0);
        // green when smooth, yellow under 60, red under 30
        color.0 = if fps >= 60.0 { Color::srgb(0.75, 1.0, 0.8) } else if fps >= 30.0 { Color::srgb(1.0, 0.85, 0.3) } else { Color::srgb(1.0, 0.4, 0.3) };
        *win = FpsWindow::default();
    }
}
