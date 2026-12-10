//! Radio / gamepad / keyboard → normalized stick values.

use crate::config::{AxisBinding, Config};
use crate::radio::{Pad, Pads};
use bevy::prelude::*;

/// Normalized pilot input, read every frame and consumed by the physics step.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct Sticks {
    /// 0..1
    pub throttle: f32,
    /// -1..1, positive = roll right / pitch forward (nose down) / yaw right
    pub roll: f32,
    pub pitch: f32,
    pub yaw: f32,
    /// Arm switch position as the pilot set it.
    pub arm_switch: bool,
    /// Self-levelling (ANGLE) instead of ACRO.
    pub angle_mode: bool,
    /// Turtle mode / crash flip switch.
    pub turtle_switch: bool,
    /// Back to the launch (R, or holding the radio's reset button).
    pub reset: bool,
    /// Back to where you were a couple of seconds ago (Backspace, or a tap of the reset button).
    pub respawn: bool,
    pub source: InputSource,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSource {
    #[default]
    Keyboard,
    Radio,
}

/// Keyboard throttle is stateful (held keys move it), so it lives between frames.
#[derive(Resource, Default)]
pub struct KeyboardState {
    pub throttle: f32,
    pub armed: bool,
    /// None until the first frame, then follows the M key.
    pub angle_mode: Option<bool>,
    pub turtle: bool,
    last_arm_button: bool,
    /// How long the radio's reset button has been held (None = released, or already acted on).
    reset_held: Option<f32>,
}

/// The radio's reset button: a tap respawns a moment back, holding it resets to the launch.
const RESET_HOLD: f32 = 0.6;

pub struct InputPlugin;

impl Plugin for InputPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Sticks>()
            .init_resource::<KeyboardState>()
            .add_systems(Update, read_input);
        if std::env::var_os("FPV_DUMP_AXES").is_some() {
            app.add_systems(Update, dump_axes);
        }
    }
}

pub fn parse_axis(name: &str) -> Option<GamepadAxis> {
    Some(match name {
        "LeftStickX" => GamepadAxis::LeftStickX,
        "LeftStickY" => GamepadAxis::LeftStickY,
        "LeftZ" => GamepadAxis::LeftZ,
        "RightStickX" => GamepadAxis::RightStickX,
        "RightStickY" => GamepadAxis::RightStickY,
        "RightZ" => GamepadAxis::RightZ,
        other => GamepadAxis::Other(other.strip_prefix("Other")?.parse().ok()?),
    })
}

pub fn axis_name(axis: &GamepadAxis) -> String {
    match axis {
        GamepadAxis::Other(n) => format!("Other{n}"),
        a => format!("{a:?}"),
    }
}

/// Raw axis → -1..1 using the calibration range.
fn read_binding(pad: &Pad, b: &AxisBinding) -> Option<f32> {
    let raw = pad.axis(&axis_name(&parse_axis(&b.axis)?))?;
    let span = (b.max - b.min).max(1e-3);
    let v = ((raw - b.min) / span * 2.0 - 1.0).clamp(-1.0, 1.0);
    Some(if b.invert { -v } else { v })
}

/// A switch on an axis: on above `threshold`, or (inverted) below `-threshold`.
pub fn switch_on(v: f32, threshold: f32, invert: bool) -> bool {
    if invert { v < -threshold } else { v > threshold }
}

fn deadband(v: f32, d: f32) -> f32 {
    if v.abs() <= d { 0.0 } else { (v - d * v.signum()) / (1.0 - d) }
}

fn read_input(
    cfg: Res<Config>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    pads: Res<Pads>,
    mut kb: ResMut<KeyboardState>,
    mut sticks: ResMut<Sticks>,
    menu: Option<Res<crate::settings::MenuOpen>>,
    setup: Option<Res<crate::calibrate::RadioSetup>>,
    playback: Option<Res<crate::playback::Playback>>,
    editor: Option<Res<crate::editor::Editor>>,
) {
    // a replay or the map editor has the keyboard (and the sim is paused)
    if playback.is_some_and(|p| p.active) || editor.is_some_and(|e| e.active) {
        return;
    }
    // the radio setup screen has the sticks: nothing flies (and nothing arms)
    if setup.is_some_and(|s| s.open) {
        *sticks = Sticks { source: sticks.source, ..default() };
        kb.armed = false;
        return;
    }
    let menu_open = menu.is_some_and(|m| m.0);
    let ic = &cfg.input;
    let reset_key = keys.just_pressed(KeyCode::KeyR) && !menu_open;
    let respawn_key = keys.just_pressed(KeyCode::Backspace) && !menu_open;
    // planes start self-levelling on the keyboard (ACRO on arrow keys is a handful)
    let mut key_angle = kb.angle_mode.unwrap_or(cfg.angle.start_in_angle || cfg.quad.wing.is_some());
    if keys.just_pressed(KeyCode::KeyM) {
        key_angle = !key_angle;
    }
    kb.angle_mode = Some(key_angle);
    if keys.just_pressed(KeyCode::KeyT) {
        kb.turtle = !kb.turtle;
    }
    let key_turtle = kb.turtle;

    // Prefer the first gamepad that reports the configured stick axes (i.e. a radio).
    for pad in &pads.0 {
        let (Some(t), Some(r), Some(p), Some(y)) = (
            read_binding(pad, &ic.throttle),
            read_binding(pad, &ic.roll),
            read_binding(pad, &ic.pitch),
            read_binding(pad, &ic.yaw),
        ) else {
            continue;
        };

        let arm_switch = if let Some(axis) = parse_axis(&ic.arm_axis) {
            let v = pad.axis(&axis_name(&axis)).unwrap_or(0.0);
            switch_on(v, ic.arm_threshold, ic.arm_invert)
        } else {
            let pressed = pad.pressed_code(ic.arm_button);
            if (pressed && !kb.last_arm_button) || keys.just_pressed(KeyCode::Space) {
                kb.armed = !kb.armed;
            }
            kb.last_arm_button = pressed;
            kb.armed
        };
        let angle_mode = match parse_axis(&ic.mode_axis) {
            Some(axis) => switch_on(pad.axis(&axis_name(&axis)).unwrap_or(0.0), ic.mode_threshold, ic.mode_invert),
            None => key_angle,
        };
        let turtle_switch = match parse_axis(&ic.turtle_axis) {
            Some(axis) => switch_on(pad.axis(&axis_name(&axis)).unwrap_or(0.0), ic.turtle_threshold, ic.turtle_invert),
            None => key_turtle,
        };
        let (mut reset_btn, mut respawn_btn) = (false, false);
        if pad.pressed_code(ic.reset_button) {
            if pad.just_pressed_code(ic.reset_button) {
                kb.reset_held = Some(0.0);
            }
            if let Some(h) = kb.reset_held.as_mut() {
                *h += time.delta_secs();
                if *h >= RESET_HOLD {
                    reset_btn = true;
                    kb.reset_held = None;
                }
            }
        } else if kb.reset_held.take().is_some() {
            respawn_btn = true;
        }

        *sticks = Sticks {
            throttle: (t + 1.0) * 0.5,
            roll: deadband(r, ic.deadband),
            pitch: deadband(p, ic.deadband),
            yaw: deadband(y, ic.deadband),
            arm_switch,
            angle_mode,
            turtle_switch,
            reset: reset_key || reset_btn,
            respawn: respawn_key || respawn_btn,
            source: InputSource::Radio,
        };
        return;
    }

    // Keyboard fallback: W/S throttle, A/D yaw, arrows pitch & roll, Space arm.
    let dt = time.delta_secs();
    let axis = |pos: KeyCode, neg: KeyCode| {
        if menu_open { 0.0 } else { (keys.pressed(pos) as i32 - keys.pressed(neg) as i32) as f32 }
    };
    kb.throttle = (kb.throttle + axis(KeyCode::KeyW, KeyCode::KeyS) * dt * 0.8).clamp(0.0, 1.0);
    if keys.just_pressed(KeyCode::KeyX) {
        kb.throttle = 0.0;
    }
    if keys.just_pressed(KeyCode::Space) {
        kb.armed = !kb.armed;
    }
    *sticks = Sticks {
        throttle: kb.throttle,
        roll: axis(KeyCode::ArrowRight, KeyCode::ArrowLeft) * 0.6,
        pitch: axis(KeyCode::ArrowUp, KeyCode::ArrowDown) * 0.6,
        yaw: axis(KeyCode::KeyD, KeyCode::KeyA) * 0.6,
        arm_switch: kb.armed,
        angle_mode: key_angle,
        turtle_switch: key_turtle,
        reset: reset_key,
        respawn: respawn_key,
        source: InputSource::Keyboard,
    };
}


/// Debug aid: `FPV_DUMP_AXES=1` prints every raw gamepad axis twice a second.
fn dump_axes(time: Res<Time>, mut acc: Local<f32>, pads: Res<Pads>) {
    *acc += time.delta_secs();
    if *acc < 0.5 {
        return;
    }
    *acc = 0.0;
    for pad in &pads.0 {
        let axes: Vec<String> = pad.axes.iter().map(|(n, v)| format!("{n}={v:+.2}")).collect();
        let buttons: Vec<&str> = pad.pressed.iter().map(|s| s.as_str()).collect();
        println!("AXES {} | {} | btn {}", pad.name, axes.join(" "), buttons.join(","));
    }
}
