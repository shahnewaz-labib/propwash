//! Radio setup (F1): the raw axes and buttons, and a wizard that maps the radio for you. It asks
//! you to move each stick and flip each switch, works out which axis is which (and which way
//! round), measures the stick ranges and writes the result to `[input]`.
//!
//! Each step moves on by itself once it has seen a clear movement held for a moment; Enter skips
//! a step (or, at the end, saves) and F1 closes the screen without saving.

use crate::config::{AxisBinding, InputConfig};
use crate::radio::{Pad, Pads};
use bevy::prelude::*;
use std::collections::BTreeMap;

/// How far an axis has to move from where it rested to count (of its -1..1 range).
const MOVED: f32 = 0.6;
/// How long a movement has to be held before the step accepts it (s).
const HOLD: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Rest,
    Throttle,
    Roll,
    Pitch,
    Yaw,
    Circles,
    Arm,
    Mode,
    Turtle,
    Reset,
    Done,
}

impl Step {
    fn next(self) -> Step {
        use Step::*;
        match self {
            Rest => Throttle,
            Throttle => Roll,
            Roll => Pitch,
            Pitch => Yaw,
            Yaw => Circles,
            Circles => Arm,
            Arm => Mode,
            Mode => Turtle,
            Turtle => Reset,
            Reset | Done => Done,
        }
    }

    fn prompt(self) -> &'static str {
        match self {
            Step::Rest => "Throttle all the way DOWN, the other sticks centred, every switch in its\n\
                           off position (disarmed, acro). Then let go and keep still.",
            Step::Throttle => "Push the THROTTLE all the way UP and hold it there.",
            Step::Roll => "Throttle back down. Now hold ROLL fully RIGHT.",
            Step::Pitch => "Hold PITCH fully FORWARD (nose down).",
            Step::Yaw => "Hold YAW fully RIGHT.",
            Step::Circles => "Move both sticks round their full circles a few times, then centre\n\
                              them (throttle down) and let go.",
            Step::Arm => "Flip your ARM switch to armed (or press the arm button).",
            Step::Mode => "Arm switch back off. Flip your flight MODE switch to ANGLE\n\
                           (Enter to skip: M toggles it on the keyboard).",
            Step::Turtle => "Mode back to acro. Flip your TURTLE (crash flip) switch on\n\
                             (Enter to skip: T on the keyboard).",
            Step::Reset => "Turtle switch off. Press the button you want for RESET\n\
                            (tap: respawn a moment back, hold: back to the launch). Enter to skip.",
            Step::Done => "All set. Enter saves it to [input]; F1 closes without saving.",
        }
    }
}

/// A switch the wizard found: the axis and the value with it on.
#[derive(Clone, Debug, PartialEq)]
struct Switch {
    axis: String,
    on: f32,
}

#[derive(Clone, Debug)]
pub struct Wizard {
    pub step: Step,
    /// Every axis where it rested at the start (sticks centred, throttle down, switches off).
    rest: BTreeMap<String, f32>,
    prev: BTreeMap<String, f32>,
    /// The candidate for this step and how long it's been held.
    candidate: Option<(String, f32)>,
    held: f32,
    sticks: [Option<(String, bool)>; 4], // throttle, roll, pitch, yaw: axis, inverted
    range: BTreeMap<String, (f32, f32)>,
    arm: Option<Switch>,
    arm_button: Option<i32>,
    mode: Option<Switch>,
    turtle: Option<Switch>,
    reset_button: Option<i32>,
    pub note: String,
}

impl Default for Wizard {
    fn default() -> Self {
        Self {
            step: Step::Rest,
            rest: BTreeMap::new(),
            prev: BTreeMap::new(),
            candidate: None,
            held: 0.0,
            sticks: Default::default(),
            range: BTreeMap::new(),
            arm: None,
            arm_button: None,
            mode: None,
            turtle: None,
            reset_button: None,
            note: String::new(),
        }
    }
}

/// `Other(5)` → 5 (the buttons the config can name).
fn button_code(name: &str) -> Option<i32> {
    name.strip_prefix("Other(")?.strip_suffix(')')?.parse().ok()
}

impl Wizard {
    pub fn prompt(&self) -> &'static str {
        self.step.prompt()
    }

    fn used(&self) -> Vec<String> {
        let mut v: Vec<String> = self.sticks.iter().flatten().map(|(a, _)| a.clone()).collect();
        v.extend([&self.arm, &self.mode, &self.turtle].into_iter().flatten().map(|s| s.axis.clone()));
        v
    }

    /// The unused axis furthest from where it rested, if it moved far enough.
    fn moved_axis(&self, pad: &Pad) -> Option<(String, f32)> {
        let used = self.used();
        pad.axes
            .iter()
            .filter(|(n, _)| !used.contains(n))
            .filter_map(|(n, &v)| Some((n.clone(), v, (v - *self.rest.get(n)?).abs())))
            .filter(|(_, _, d)| *d > MOVED)
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(n, v, _)| (n, v))
    }

    /// Whether the given movement has been held long enough (same axis, same side of rest).
    fn held_long_enough(&mut self, found: Option<(String, f32)>, dt: f32) -> Option<(String, f32)> {
        let same = match (&self.candidate, &found) {
            (Some((a, v0)), Some((b, v))) => a == b && (v - self.rest[a]).signum() == (v0 - self.rest[a]).signum(),
            _ => false,
        };
        self.held = if same { self.held + dt } else { 0.0 };
        self.candidate = found;
        if self.candidate.is_some() && self.held >= HOLD {
            self.held = 0.0;
            return self.candidate.take();
        }
        None
    }

    /// The first step: true once nothing has moved for a second.
    fn settled(&mut self, pad: &Pad, dt: f32) -> bool {
        let calm = pad.axes.iter().all(|(n, &v)| self.prev.get(n).is_some_and(|p| (v - p).abs() < 0.02));
        self.prev = pad.axes.clone();
        self.held = if calm { self.held + dt } else { 0.0 };
        if self.held >= 1.0 {
            self.held = 0.0;
            return true;
        }
        false
    }

    /// One frame: the radio as it reads now, and whether Enter was pressed.
    pub fn update(&mut self, pad: &Pad, dt: f32, enter: bool) {
        match self.step {
            Step::Rest => {
                if self.settled(pad, dt) || enter {
                    self.rest = pad.axes.clone();
                    self.step = self.step.next();
                }
            }
            Step::Throttle | Step::Roll | Step::Pitch | Step::Yaw => {
                let i = match self.step { Step::Throttle => 0, Step::Roll => 1, Step::Pitch => 2, _ => 3 };
                // the throttle has to come back down before the next stick counts
                let throttle_down = self.sticks[0].as_ref().is_none_or(|(a, _)| (pad.axis(a).unwrap_or(0.0) - self.rest[a]).abs() < 0.3);
                let found = if i == 0 || throttle_down { self.moved_axis(pad) } else { None };
                if let Some((axis, v)) = self.held_long_enough(found, dt) {
                    let r = self.rest[&axis];
                    self.range.insert(axis.clone(), (v.min(r), v.max(r)));
                    self.sticks[i] = Some((axis.clone(), v < r));
                    self.step = self.step.next();
                } else if enter {
                    self.note = "The four sticks can't be skipped.".into();
                }
            }
            Step::Circles => {
                for (a, _) in self.sticks.iter().flatten() {
                    let v = pad.axis(a).unwrap_or(0.0);
                    let r = self.range.entry(a.clone()).or_insert((v, v));
                    *r = (r.0.min(v), r.1.max(v));
                }
                let covered = self.sticks.iter().flatten().all(|(a, _)| self.range.get(a).is_some_and(|r| r.1 - r.0 > 1.2));
                let centred = self.sticks.iter().flatten().all(|(a, _)| (pad.axis(a).unwrap_or(0.0) - self.rest[a]).abs() < 0.15);
                if covered && centred {
                    self.held += dt;
                } else {
                    self.held = 0.0;
                }
                if self.held > 0.5 || enter {
                    self.held = 0.0;
                    self.step = self.step.next();
                }
            }
            Step::Arm | Step::Mode | Step::Turtle => {
                // a button works for arming
                if self.step == Step::Arm {
                    if let Some(code) = pad.just_pressed.iter().find_map(|b| button_code(b)) {
                        self.arm_button = Some(code);
                        self.step = self.step.next();
                        return;
                    }
                }
                let found = self.moved_axis(pad);
                if let Some((axis, on)) = self.held_long_enough(found, dt) {
                    let s = Some(Switch { axis, on });
                    match self.step {
                        Step::Arm => self.arm = s,
                        Step::Mode => self.mode = s,
                        _ => self.turtle = s,
                    }
                    self.step = self.step.next();
                } else if enter {
                    if self.step == Step::Arm {
                        self.note = "Skipped: Space arms on the keyboard.".into();
                    }
                    self.step = self.step.next();
                }
            }
            Step::Reset => {
                // a switch that's still on from the turtle step isn't a press
                if let Some(code) = pad.just_pressed.iter().find_map(|b| button_code(b)) {
                    self.reset_button = Some(code);
                    self.step = self.step.next();
                } else if enter {
                    self.step = self.step.next();
                }
            }
            Step::Done => {}
        }
    }

    /// The mapping found, on top of the current one (what wasn't found stays as it was, except
    /// switches that were skipped, which go back to the keyboard).
    pub fn result(&self, old: &InputConfig) -> InputConfig {
        let mut c = old.clone();
        for (i, b) in [&mut c.throttle, &mut c.roll, &mut c.pitch, &mut c.yaw].into_iter().enumerate() {
            if let Some((axis, invert)) = &self.sticks[i] {
                let (min, max) = self.range.get(axis).copied().unwrap_or((-1.0, 1.0));
                // sticks centre on their resting value: make the range symmetric around it
                let (min, max) = if i == 0 {
                    (min, max)
                } else {
                    let r = self.rest[axis];
                    let half = (r - min).max(max - r);
                    (r - half, r + half)
                };
                *b = AxisBinding { axis: axis.clone(), invert: *invert, min, max };
            }
        }
        let switch = |s: &Option<Switch>, rest: &BTreeMap<String, f32>| -> (String, f32, bool) {
            match s {
                Some(s) => {
                    let off = rest.get(&s.axis).copied().unwrap_or(0.0);
                    let mid = (s.on + off) * 0.5;
                    if s.on > off { (s.axis.clone(), mid, false) } else { (s.axis.clone(), -mid, true) }
                }
                None => (String::new(), 0.5, false),
            }
        };
        (c.arm_axis, c.arm_threshold, c.arm_invert) = switch(&self.arm, &self.rest);
        c.arm_button = self.arm_button.unwrap_or(-1);
        (c.mode_axis, c.mode_threshold, c.mode_invert) = switch(&self.mode, &self.rest);
        (c.turtle_axis, c.turtle_threshold, c.turtle_invert) = switch(&self.turtle, &self.rest);
        c.reset_button = self.reset_button.unwrap_or(old.reset_button);
        c
    }

    pub fn summary(&self) -> String {
        let name = ["Throttle", "Roll", "Pitch", "Yaw"];
        let mut s = String::new();
        for (i, st) in self.sticks.iter().enumerate() {
            if let Some((a, inv)) = st {
                let r = self.range.get(a).copied().unwrap_or((-1.0, 1.0));
                s += &format!("  {:<9} {a}{}  ({:+.2} .. {:+.2})\n", name[i], if *inv { " inverted" } else { "" }, r.0, r.1);
            }
        }
        let sw = |l: &str, x: &Option<Switch>| match x {
            Some(x) => format!("  {l:<9} {} (on at {:+.2})\n", x.axis, x.on),
            None => format!("  {l:<9} keyboard\n"),
        };
        if let Some(b) = self.arm_button {
            s += &format!("  Arm       button {b}\n");
        } else {
            s += &sw("Arm", &self.arm);
        }
        s += &sw("Mode", &self.mode);
        s += &sw("Turtle", &self.turtle);
        s += &match self.reset_button {
            Some(b) => format!("  Reset     button {b}\n"),
            None => "  Reset     unchanged\n".into(),
        };
        s
    }
}

/// The radio setup screen: open (F1) and, when running, the wizard. While it's open the sticks
/// don't fly the quad.
#[derive(Resource, Default)]
pub struct RadioSetup {
    pub open: bool,
    pub wizard: Option<Wizard>,
}

#[derive(Component)]
struct SetupText;

pub struct CalibratePlugin;

impl Plugin for CalibratePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RadioSetup>().add_systems(Startup, spawn_text).add_systems(Update, run);
    }
}

fn spawn_text(mut commands: Commands) {
    commands.spawn((
        SetupText,
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(18.0), ..default() },
        TextColor(Color::srgb(0.6, 1.0, 0.7)),
        BackgroundColor(Color::BLACK.with_alpha(0.8)),
        Visibility::Hidden,
        Node { position_type: PositionType::Absolute, left: px(20), top: px(20), padding: UiRect::all(px(12)), ..default() },
        GlobalZIndex(35),
    ));
}

fn run(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    pads: Res<Pads>,
    mut setup: ResMut<RadioSetup>,
    mut cfg: ResMut<crate::config::Config>,
    mut save: ResMut<crate::settings::SaveRequested>,
    mut text: Query<(&mut Text, &mut Visibility), With<SetupText>>,
) {
    if keys.just_pressed(KeyCode::F1) {
        setup.open = !setup.open;
        setup.wizard = None;
    }
    let Ok((mut text, mut vis)) = text.single_mut() else { return };
    let want = if setup.open { Visibility::Visible } else { Visibility::Hidden };
    if *vis != want {
        *vis = want;
    }
    if !setup.open {
        return;
    }
    let enter = keys.just_pressed(KeyCode::Enter);
    let mut s = String::from("RADIO SETUP   (F1 closes)\n\n");
    let pad = pads.0.first();
    match (&mut setup.wizard, pad) {
        (Some(w), Some(pad)) => {
            if w.step == Step::Done && enter {
                cfg.input = w.result(&cfg.input);
                save.0 = true;
                info!("radio setup saved to [input]");
                setup.wizard = None;
                setup.open = false;
                return;
            }
            w.update(pad, time.delta_secs(), enter);
            s += &format!("{}\n\n{}\n\n", pad.name, w.prompt());
            if !w.note.is_empty() {
                s += &format!("{}\n\n", w.note);
            }
            s += &w.summary();
        }
        (Some(_), None) => {
            s += "The radio was unplugged. Plug it back in and press Enter to start again.";
            setup.wizard = None;
        }
        (None, _) => {
            if pads.0.is_empty() {
                s += "No radio found. Plug it in over USB and pick \"USB Joystick (HID)\".\n";
            } else if enter {
                setup.wizard = Some(Wizard::default());
            } else {
                s += "Enter: step-by-step setup (move the sticks when asked, it works out the rest)\n\n";
            }
            for pad in &pads.0 {
                s += &format!("{}\n", pad.name);
                for (n, &v) in &pad.axes {
                    let bar = ((v + 1.0) * 10.0).round().clamp(0.0, 20.0) as usize;
                    s += &format!("  {n:<12} {v:+.3}  [{:<20}]\n", "#".repeat(bar));
                }
                let pressed: Vec<&str> = pad.pressed.iter().map(|b| b.as_str()).collect();
                s += &format!("  buttons: {}\n\n", if pressed.is_empty() { "-".into() } else { pressed.join(" ") });
            }
        }
    }
    text.0 = s;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A radio with the given raw axis values (AETR as gilrs reports an EdgeTX radio, but with
    /// throttle on an axis that reads +1 at the bottom, to check inversion).
    fn pad(t: f32, r: f32, p: f32, y: f32, arm: f32, mode: f32) -> Pad {
        let mut pad = Pad { name: "test radio".into(), ..default() };
        for (n, v) in [("LeftZ", -t), ("LeftStickX", r), ("LeftStickY", -p), ("RightStickX", y), ("RightStickY", arm), ("RightZ", mode)] {
            pad.axes.insert(n.into(), v);
        }
        pad
    }

    fn hold(w: &mut Wizard, p: &Pad, secs: f32) {
        for _ in 0..(secs * 60.0) as usize {
            w.update(p, 1.0 / 60.0, false);
        }
    }

    #[test]
    fn wizard_maps_a_radio_from_stick_movements() {
        let mut w = Wizard::default();
        let rest = pad(-1.0, 0.0, 0.0, 0.0, -1.0, -1.0);
        hold(&mut w, &rest, 1.5);
        assert_eq!(w.step, Step::Throttle);
        hold(&mut w, &pad(1.0, 0.0, 0.0, 0.0, -1.0, -1.0), 0.6);
        assert_eq!(w.step, Step::Roll);
        // roll right while the throttle is still up doesn't count
        hold(&mut w, &pad(1.0, 0.9, 0.0, 0.0, -1.0, -1.0), 0.6);
        assert_eq!(w.step, Step::Roll);
        hold(&mut w, &pad(-1.0, 0.9, 0.0, 0.0, -1.0, -1.0), 0.6);
        assert_eq!(w.step, Step::Pitch);
        hold(&mut w, &pad(-1.0, 0.0, 0.95, 0.0, -1.0, -1.0), 0.6);
        hold(&mut w, &pad(-1.0, 0.0, 0.0, 0.9, -1.0, -1.0), 0.6);
        assert_eq!(w.step, Step::Circles);
        for k in 0..240 {
            let a = k as f32 / 40.0;
            w.update(&pad(a.sin(), a.cos(), a.sin(), a.cos(), -1.0, -1.0), 1.0 / 60.0, false);
        }
        hold(&mut w, &rest, 1.0);
        assert_eq!(w.step, Step::Arm);
        hold(&mut w, &pad(-1.0, 0.0, 0.0, 0.0, 1.0, -1.0), 0.6);
        assert_eq!(w.step, Step::Mode);
        hold(&mut w, &pad(-1.0, 0.0, 0.0, 0.0, -1.0, 1.0), 0.6);
        assert_eq!(w.step, Step::Turtle);
        w.update(&rest, 0.01, true);
        w.update(&rest, 0.01, true);
        assert_eq!(w.step, Step::Done);
        println!("{}", w.summary());

        let c = w.result(&InputConfig::default());
        assert_eq!((c.throttle.axis.as_str(), c.throttle.invert), ("LeftZ", true));
        assert_eq!((c.roll.axis.as_str(), c.roll.invert), ("LeftStickX", false));
        assert_eq!((c.pitch.axis.as_str(), c.pitch.invert), ("LeftStickY", true));
        assert_eq!((c.yaw.axis.as_str(), c.yaw.invert), ("RightStickX", false));
        assert!(c.roll.min < -0.95 && c.roll.max > 0.95);
        assert_eq!(c.arm_axis, "RightStickY");
        assert!(crate::input::switch_on(1.0, c.arm_threshold, c.arm_invert) && !crate::input::switch_on(-1.0, c.arm_threshold, c.arm_invert));
        assert_eq!(c.mode_axis, "RightZ");
        assert!(crate::input::switch_on(1.0, c.mode_threshold, c.mode_invert));
        assert_eq!(c.turtle_axis, "");
    }

    #[test]
    fn a_switch_that_reads_low_when_on_is_inverted() {
        let mut w = Wizard { step: Step::Arm, ..default() };
        w.rest.insert("Other7".into(), 1.0);
        let mut p = Pad::default();
        p.axes.insert("Other7".into(), -1.0);
        hold(&mut w, &p, 0.6);
        let c = w.result(&InputConfig::default());
        assert_eq!(c.arm_axis, "Other7");
        assert!(crate::input::switch_on(-1.0, c.arm_threshold, c.arm_invert));
        assert!(!crate::input::switch_on(1.0, c.arm_threshold, c.arm_invert));
    }
}
