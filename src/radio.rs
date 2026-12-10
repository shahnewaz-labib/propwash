//! Radio / gamepad connection. This runs gilrs directly instead of Bevy's gamepad plugin, so a
//! radio plugged in while the sim is running is always picked up. Besides gilrs' own hotplug
//! events, we watch /dev/input for joysticks appearing and re-scan when gilrs missed one (for
//! example when the device node wasn't readable yet at the moment it appeared). This also covers
//! an EdgeTX radio, which only shows up as a joystick once you pick "USB Joystick" on it.

use bevy::platform::cell::SyncCell;
use bevy::prelude::*;
use gilrs::{Axis, EventType, GilrsBuilder};
use std::collections::{BTreeMap, BTreeSet};

/// One connected radio / gamepad, as last read.
#[derive(Default, Clone, Debug)]
pub struct Pad {
    pub name: String,
    /// Axis name (`LeftStickX` ... `RightZ`, or `Other<code>`) -> value -1..1.
    pub axes: BTreeMap<String, f32>,
    /// Pressed buttons (`South`, ... or `Other(<code>)`, like Bevy names them).
    pub pressed: BTreeSet<String>,
    pub just_pressed: BTreeSet<String>,
    /// USB vendor and product id, when the driver reports them.
    pub usb_id: Option<(u16, u16)>,
}

impl Pad {
    pub fn axis(&self, name: &str) -> Option<f32> {
        self.axes.get(name).copied()
    }
    /// Unmapped buttons are addressed by their code (`arm_button = 3` in the config).
    pub fn pressed_code(&self, code: i32) -> bool {
        code >= 0 && self.pressed.contains(&format!("Other({code})"))
    }
    pub fn just_pressed_code(&self, code: i32) -> bool {
        code >= 0 && self.just_pressed.contains(&format!("Other({code})"))
    }
}

/// All connected radios / gamepads.
#[derive(Resource, Default)]
pub struct Pads(pub Vec<Pad>);

#[derive(Resource)]
struct Backend {
    gilrs: Option<SyncCell<gilrs::Gilrs>>,
    /// Joystick device nodes seen in /dev/input last time we looked.
    devices: BTreeSet<String>,
    next_look: f32,
    /// A re-scan is due at this time (seconds), with this many tries left.
    rescan_at: Option<f32>,
    retries: u32,
    prev_pressed: BTreeMap<usize, BTreeSet<String>>,
}

fn new_gilrs() -> Option<SyncCell<gilrs::Gilrs>> {
    // Raw values: radios have no stick drift, so no deadzone / jitter filters.
    match GilrsBuilder::new().with_default_filters(false).build() {
        Ok(g) => Some(SyncCell::new(g)),
        Err(e) => {
            warn!("gamepad support unavailable: {e}");
            None
        }
    }
}

/// Joystick device nodes currently present (udev's by-id joystick links and the js* nodes).
fn joystick_nodes() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Ok(dir) = std::fs::read_dir("/dev/input/by-id") {
        for e in dir.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.ends_with("-event-joystick") {
                out.insert(n);
            }
        }
    }
    if let Ok(dir) = std::fs::read_dir("/dev/input") {
        for e in dir.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("js") {
                out.insert(n);
            }
        }
    }
    out
}

/// How many gamepads gilrs should be seeing, judging by the device nodes.
fn expected(nodes: &BTreeSet<String>) -> usize {
    let event = nodes.iter().filter(|n| n.ends_with("-event-joystick")).count();
    if event > 0 { event } else { nodes.iter().filter(|n| n.starts_with("js")).count() }
}

fn axis_name(gp: &gilrs::Gamepad, code: gilrs::ev::Code) -> Option<String> {
    let std = |a: Axis| match a {
        Axis::LeftStickX => Some("LeftStickX".to_string()),
        Axis::LeftStickY => Some("LeftStickY".into()),
        Axis::LeftZ => Some("LeftZ".into()),
        Axis::RightStickX => Some("RightStickX".into()),
        Axis::RightStickY => Some("RightStickY".into()),
        Axis::RightZ => Some("RightZ".into()),
        Axis::DPadX | Axis::DPadY => None,
        Axis::Unknown => Some(format!("Other{}", code.into_u32())),
    };
    match gp.axis_or_btn_name(code) {
        Some(gilrs::ev::AxisOrBtn::Axis(a)) => std(a),
        Some(gilrs::ev::AxisOrBtn::Btn(_)) => None,
        None => Some(format!("Other{}", code.into_u32())),
    }
}

fn button_name(gp: &gilrs::Gamepad, code: gilrs::ev::Code) -> String {
    match gp.axis_or_btn_name(code) {
        Some(gilrs::ev::AxisOrBtn::Btn(b)) if b != gilrs::Button::Unknown => format!("{b:?}"),
        _ => format!("Other({})", code.into_u32()),
    }
}

pub struct RadioPlugin;

impl Plugin for RadioPlugin {
    fn build(&self, app: &mut App) {
        let nodes = joystick_nodes();
        app.insert_resource(Backend { gilrs: new_gilrs(), devices: nodes, next_look: 0.0, rescan_at: None, retries: 0, prev_pressed: BTreeMap::new() })
            .init_resource::<Pads>()
            .add_systems(Startup, spawn_toast)
            .add_systems(PreUpdate, poll)
            .add_systems(Update, toast);
    }
}

#[derive(Component)]
struct Toast {
    /// Seconds left on screen.
    left: f32,
}

const TOAST_SECS: f32 = 6.0;

fn spawn_toast(mut commands: Commands) {
    commands.spawn((
        Toast { left: 0.0 },
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(16.0), ..default() },
        TextColor(Color::srgb(0.75, 1.0, 0.8)),
        BackgroundColor(Color::srgba(0.02, 0.08, 0.04, 0.85)),
        BorderColor::all(Color::srgb(0.3, 0.9, 0.5)),
        Visibility::Hidden,
        // under the FPS meter
        Node { position_type: PositionType::Absolute, right: px(8), top: px(44), padding: UiRect::axes(px(12), px(8)), border: UiRect::left(px(3)), ..default() },
        GlobalZIndex(45),
    ));
}

/// What the toast says about a radio that just showed up.
fn describe(pad: &Pad, ic: &crate::config::InputConfig) -> String {
    let mut s = format!("RADIO CONNECTED\n{}\n", pad.name);
    let id = pad.usb_id.map_or(String::new(), |(v, p)| format!("  -  USB {v:04x}:{p:04x}"));
    s += &format!("{} {}{id}\n", pad.axes.len(), if pad.axes.len() == 1 { "axis" } else { "axes" });
    let sticks = [&ic.throttle, &ic.roll, &ic.pitch, &ic.yaw];
    let mapped = sticks.iter().all(|b| pad.axes.contains_key(&b.axis));
    let arm = if !ic.arm_axis.is_empty() && pad.axes.contains_key(&ic.arm_axis) {
        format!("arm on {}", ic.arm_axis)
    } else if ic.arm_button >= 0 {
        format!("arm on button {}", ic.arm_button)
    } else {
        "arm with Space".into()
    };
    if mapped {
        s += &format!("Sticks mapped ({arm})");
    } else {
        s += "Not mapped yet: F1, then Enter to set it up";
    }
    s
}

fn toast(
    time: Res<Time<Real>>,
    cfg: Res<crate::config::Config>,
    pads: Res<Pads>,
    mut known: Local<BTreeSet<String>>,
    mut t: Query<(&mut Toast, &mut Text, &mut Visibility, &mut TextColor, &mut BorderColor)>,
) {
    let Ok((mut toast, mut text, mut vis, mut color, mut border)) = t.single_mut() else { return };
    let now: BTreeSet<String> = pads.0.iter().map(|p| p.name.clone()).collect();
    if let Some(pad) = pads.0.iter().find(|p| !known.contains(&p.name)) {
        text.0 = describe(pad, &cfg.input);
        color.0 = Color::srgb(0.75, 1.0, 0.8);
        *border = BorderColor::all(Color::srgb(0.3, 0.9, 0.5));
        toast.left = TOAST_SECS;
    } else if let Some(gone) = known.difference(&now).next() {
        text.0 = format!("RADIO DISCONNECTED\n{gone}");
        color.0 = Color::srgb(1.0, 0.8, 0.6);
        *border = BorderColor::all(Color::srgb(1.0, 0.5, 0.3));
        toast.left = TOAST_SECS;
    }
    *known = now;
    toast.left -= time.delta_secs();
    let want = if toast.left > 0.0 { Visibility::Visible } else { Visibility::Hidden };
    if *vis != want {
        *vis = want;
    }
}

fn poll(time: Res<Time<Real>>, mut be: ResMut<Backend>, mut pads: ResMut<Pads>) {
    let now = time.elapsed_secs();

    // Watch /dev/input twice a second for joysticks coming and going.
    if now >= be.next_look {
        be.next_look = now + 0.5;
        let nodes = joystick_nodes();
        if nodes != be.devices {
            if nodes.difference(&be.devices).next().is_some() {
                // give udev a moment to set the device's permissions, then check gilrs saw it
                be.rescan_at = Some(now + 0.8);
                be.retries = 6;
            }
            be.devices = nodes;
        }
    }

    let Backend { gilrs, rescan_at, retries, devices, prev_pressed, .. } = &mut *be;
    // Drain gilrs events (its own hotplug detection included) so its state is current.
    if let Some(cell) = gilrs.as_mut() {
        let g = cell.get();
        while let Some(ev) = g.next_event() {
            match ev.event {
                EventType::Connected => info!("radio/gamepad connected: {}", g.gamepad(ev.id).name()),
                EventType::Disconnected => info!("radio/gamepad disconnected: {}", g.gamepad(ev.id).name()),
                _ => {}
            }
        }
    }

    // gilrs missed a new joystick: build a fresh instance, which enumerates every device again.
    if rescan_at.is_some_and(|t| now >= t) {
        let seen = gilrs.as_mut().map_or(0, |c| c.get().gamepads().count());
        if seen < expected(devices) {
            *gilrs = new_gilrs();
            prev_pressed.clear();
            let names: Vec<String> = gilrs.as_mut().map_or(Vec::new(), |c| c.get().gamepads().map(|(_, gp)| gp.name().to_string()).collect());
            info!("re-scanned input devices, found: {}", if names.is_empty() { "none".into() } else { names.join(", ") });
        }
        let seen = gilrs.as_mut().map_or(0, |c| c.get().gamepads().count());
        *rescan_at = (seen < expected(devices) && *retries > 0).then(|| {
            *retries -= 1;
            now + 1.5
        });
    }

    // Snapshot every connected pad for the rest of the frame.
    pads.0.clear();
    let Some(cell) = gilrs.as_mut() else { return };
    let g = cell.get();
    for (id, gp) in g.gamepads() {
        let usb_id = gp.vendor_id().zip(gp.product_id());
        let mut pad = Pad { name: gp.name().to_string(), usb_id, ..default() };
        // Standard axes the device has read as centred until it reports them (like Bevy).
        for a in [Axis::LeftStickX, Axis::LeftStickY, Axis::LeftZ, Axis::RightStickX, Axis::RightStickY, Axis::RightZ] {
            if let Some(code) = gp.axis_code(a) {
                if let Some(n) = axis_name(&gp, code) {
                    pad.axes.insert(n, 0.0);
                }
            }
        }
        for (code, data) in gp.state().axes() {
            if let Some(n) = axis_name(&gp, code) {
                pad.axes.insert(n, data.value());
            }
        }
        for (code, data) in gp.state().buttons() {
            if data.is_pressed() {
                pad.pressed.insert(button_name(&gp, code));
            }
        }
        let key: usize = id.into();
        let before = prev_pressed.get(&key).cloned().unwrap_or_default();
        pad.just_pressed = pad.pressed.difference(&before).cloned().collect();
        prev_pressed.insert(key, pad.pressed.clone());
        pads.0.push(pad);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_names_the_radio_and_says_whether_it_is_mapped() {
        let ic = crate::config::InputConfig::default();
        let mut pad = Pad { name: "Radiomaster Pocket Joystick".into(), usb_id: Some((0x1209, 0x4f54)), ..default() };
        for a in ["LeftStickX", "LeftStickY", "LeftZ", "RightStickX", "RightStickY", "RightZ", "Other6", "Other7"] {
            pad.axes.insert(a.into(), 0.0);
        }
        let s = describe(&pad, &ic);
        println!("{s}\n");
        assert!(s.contains("Radiomaster Pocket") && s.contains("8 axes") && s.contains("1209:4f54"));
        assert!(s.contains("Sticks mapped (arm on RightStickY)"));
        let pad = Pad { name: "Some Gamepad".into(), axes: [("Other3".to_string(), 0.0)].into(), ..default() };
        let s = describe(&pad, &ic);
        println!("{s}");
        assert!(s.contains("Not mapped yet"));
    }
}
