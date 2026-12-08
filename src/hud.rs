//! FPV camera, analog-style OSD, video noise overlay and the radio calibration screen.

use crate::config::Config;
use crate::input::{axis_name, Sticks};
use crate::quad::QuadState;
use bevy::camera::PerspectiveProjection;
use bevy::input::gamepad::GamepadInput;
use bevy::prelude::*;

#[derive(Component)]
pub struct FpvCamera;

#[derive(Component)]
struct CalibrationText;

#[derive(Resource, Default)]
struct View {
    line_of_sight: bool,
    calibration: bool,
}

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<View>()
            .add_systems(Startup, setup)
            .add_systems(Update, (toggles, update_camera, update_calibration));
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
        CalibrationText, Text::new(""), TextFont { font_size: bevy::text::FontSize::Px(18.0), ..default() }, TextColor(Color::srgb(0.6, 1.0, 0.7)),
        BackgroundColor(Color::BLACK.with_alpha(0.75)),
        Visibility::Hidden,
        Node { position_type: PositionType::Absolute, left: px(20), top: px(20), padding: UiRect::all(px(12)), ..default() },
    ));
}

fn toggles(
    keys: Res<ButtonInput<KeyCode>>,
    mut view: ResMut<View>,
    mut los: ResMut<crate::video::LineOfSight>,
    mut exit: MessageWriter<AppExit>,
) {
    if keys.just_pressed(KeyCode::KeyC) {
        view.line_of_sight = !view.line_of_sight;
        los.0 = view.line_of_sight;
    }
    if keys.just_pressed(KeyCode::F1) {
        view.calibration = !view.calibration;
    }
    if keys.just_pressed(KeyCode::KeyQ) && (keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight)) {
        exit.write(AppExit::Success);
    }
}

fn update_camera(
    cfg: Res<Config>,
    view: Res<View>,
    q: Res<QuadState>,
    map: Res<crate::world::MapInfo>,
    mut cam: Query<(&mut Transform, &mut Projection), With<FpvCamera>>,
    mut model: Query<&mut Visibility, With<crate::quad::Quad>>,
) {
    for mut v in &mut model {
        let want = if view.line_of_sight { Visibility::Inherited } else { Visibility::Hidden };
        if *v != want {
            *v = want;
        }
    }
    let Ok((mut t, mut proj)) = cam.single_mut() else { return };
    let lens = crate::video::lens_for(&cfg, view.line_of_sight);
    if let Projection::Perspective(p) = proj.as_mut() {
        if (p.fov - lens.render_vfov).abs() > 1e-4 {
            p.fov = lens.render_vfov;
            p.aspect_ratio = 4.0 / 3.0;
        }
    }
    if view.line_of_sight {
        // Pilot standing in the living room corner, head height.
        let eye = map.pilot;
        *t = Transform::from_translation(eye).looking_at(q.pos, Vec3::Y);
    } else {
        let tilt = Quat::from_rotation_x(cfg.camera.uptilt.to_radians());
        let rot = q.rot * tilt;
        t.translation = q.pos + q.rot * Vec3::new(0.0, 0.012, -0.018);
        t.rotation = rot;
    }
}

fn update_calibration(
    view: Res<View>,
    cfg: Res<Config>,
    sticks: Res<Sticks>,
    pads: Query<(Option<&Name>, &Gamepad)>,
    mut text: Query<(&mut Text, &mut Visibility), With<CalibrationText>>,
) {
    let Ok((mut text, mut vis)) = text.single_mut() else { return };
    *vis = if view.calibration { Visibility::Visible } else { Visibility::Hidden };
    if !view.calibration {
        return;
    }
    let mut s = String::from("RADIO SETUP (F1 to close)\n\n");
    if pads.is_empty() {
        s += "No gamepad/radio detected.\nPlug the radio in via USB and pick \"USB Joystick (HID)\".\n";
    }
    for (name, pad) in &pads {
        s += &format!("{}\n", name.map_or("gamepad", |n| n.as_str()));
        let mut axes: Vec<_> = pad
            .analog()
            .all_axes_and_values()
            .filter_map(|(i, v)| match i {
                GamepadInput::Axis(a) => Some((axis_name(a), v)),
                _ => None,
            })
            .collect();
        axes.sort_by(|a, b| a.0.cmp(&b.0));
        for (n, v) in axes {
            let bar_len = ((v + 1.0) * 10.0).round().clamp(0.0, 20.0) as usize;
            s += &format!("  {n:<12} {v:+.3}  [{:<20}]\n", "#".repeat(bar_len));
        }
        let pressed: Vec<String> = pad.get_pressed().map(|b| format!("{b:?}")).collect();
        s += &format!("  buttons: {}\n\n", if pressed.is_empty() { "-".into() } else { pressed.join(" ") });
    }
    s += &format!(
        "Mapped:  T {:.2}  R {:+.2}  P {:+.2}  Y {:+.2}  arm {}\n\n\
         Move each stick, note which axis moves, then edit [input] in\n\
         {} (axis name, invert, min/max). Restart to apply.",
        sticks.throttle, sticks.roll, sticks.pitch, sticks.yaw, sticks.arm_switch,
        crate::config::CONFIG_PATH,
    );
    let _ = &cfg;
    text.0 = s;
}

