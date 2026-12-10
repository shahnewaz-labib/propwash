//! Instant replay. The last two minutes of flight are recorded at 60 Hz (the quad, its motors,
//! battery and sticks). V pauses the sim and plays them back from a few seconds before, through
//! the FPV camera (OSD and all, like goggle DVR) or a chase, orbit or pilot's-eye camera. A replay
//! can be saved to `replays/` and watched again with `--replay <file>`.
//!
//! Also the stick overlay (O): your sticks drawn at the bottom of the screen, live or replayed.

use crate::config::Config;
use crate::input::Sticks;
use crate::quad::{QuadState, RaceState};
use crate::world::MapInfo;
use bevy::prelude::*;
use std::collections::VecDeque;

const RATE: f64 = 60.0;
const KEEP_SECS: f64 = 120.0;
/// Where an instant replay starts: this long before now.
const LOOK_BACK: f64 = 10.0;
const SPEEDS: [f32; 6] = [0.1, 0.25, 0.5, 1.0, 1.5, 2.0];

/// One recorded moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub t: f64,
    pub pos: Vec3,
    pub rot: Quat,
    pub vel: Vec3,
    pub motors: [f32; 4],
    pub voltage: f32,
    pub current: f32,
    pub mah: f32,
    pub armed: bool,
    pub turtle: bool,
    pub held: bool,
    pub props: [f32; 4],
    pub flight_time: f32,
    pub airspeed: f32,
    pub wind: Vec3,
    pub surfaces: Vec3,
    /// throttle 0..1, roll, pitch, yaw -1..1
    pub sticks: [f32; 4],
    pub angle_mode: bool,
}

const FLOATS: usize = 1 + 3 + 4 + 3 + 4 + 3 + 1 + 4 + 2 + 3 + 3 + 4 + 1;

impl Frame {
    fn capture(t: f64, q: &QuadState, s: &Sticks) -> Self {
        Self {
            t,
            pos: q.pos,
            rot: q.rot,
            vel: q.vel,
            motors: q.motors,
            voltage: q.voltage,
            current: q.current,
            mah: q.mah_used,
            armed: q.armed,
            turtle: q.turtle,
            held: q.held,
            props: q.props,
            flight_time: q.flight_time,
            airspeed: q.airspeed,
            wind: q.wind,
            surfaces: q.surfaces,
            sticks: [s.throttle, s.roll, s.pitch, s.yaw],
            angle_mode: s.angle_mode,
        }
    }

    /// Between two frames (a jump, like a reset, isn't smoothed over).
    fn lerp(&self, b: &Frame, k: f32) -> Frame {
        if self.pos.distance(b.pos) > 3.0 {
            return if k < 0.5 { *self } else { *b };
        }
        let l = |x: f32, y: f32| x + (y - x) * k;
        let l4 = |x: [f32; 4], y: [f32; 4]| [l(x[0], y[0]), l(x[1], y[1]), l(x[2], y[2]), l(x[3], y[3])];
        Frame {
            t: self.t + (b.t - self.t) * k as f64,
            pos: self.pos.lerp(b.pos, k),
            rot: self.rot.slerp(b.rot, k),
            vel: self.vel.lerp(b.vel, k),
            motors: l4(self.motors, b.motors),
            voltage: l(self.voltage, b.voltage),
            current: l(self.current, b.current),
            mah: l(self.mah, b.mah),
            props: if k < 0.5 { self.props } else { b.props },
            flight_time: l(self.flight_time, b.flight_time),
            airspeed: l(self.airspeed, b.airspeed),
            wind: self.wind.lerp(b.wind, k),
            surfaces: self.surfaces.lerp(b.surfaces, k),
            sticks: l4(self.sticks, b.sticks),
            ..if k < 0.5 { *self } else { *b }
        }
    }

    /// Show this moment: the quad as it was (the rest of the live state is kept).
    fn apply(&self, q: &mut QuadState) {
        q.prev_pos = self.pos;
        q.pos = self.pos;
        q.rot = self.rot;
        q.vel = self.vel;
        q.motors = self.motors;
        q.motor = self.motors.iter().sum::<f32>() / 4.0;
        q.voltage = self.voltage;
        q.current = self.current;
        q.mah_used = self.mah;
        q.armed = self.armed;
        q.turtle = self.turtle;
        q.held = self.held;
        q.props = self.props;
        q.flight_time = self.flight_time;
        q.airspeed = self.airspeed;
        q.wind = self.wind;
        q.surfaces = self.surfaces;
    }

    fn to_floats(&self, t0: f64) -> [f32; FLOATS] {
        let flags = (self.armed as u32) | (self.turtle as u32) << 1 | (self.held as u32) << 2 | (self.angle_mode as u32) << 3;
        let mut out = [0.0; FLOATS];
        let v: Vec<f32> = [(self.t - t0) as f32]
            .into_iter()
            .chain(self.pos.to_array())
            .chain(self.rot.to_array())
            .chain(self.vel.to_array())
            .chain(self.motors)
            .chain([self.voltage, self.current, self.mah])
            .chain([flags as f32])
            .chain(self.props)
            .chain([self.flight_time, self.airspeed])
            .chain(self.wind.to_array())
            .chain(self.surfaces.to_array())
            .chain(self.sticks)
            .chain([0.0])
            .collect();
        out.copy_from_slice(&v);
        out
    }

    fn from_floats(f: &[f32]) -> Frame {
        let v3 = |i: usize| Vec3::new(f[i], f[i + 1], f[i + 2]);
        let a4 = |i: usize| [f[i], f[i + 1], f[i + 2], f[i + 3]];
        let flags = f[18] as u32;
        Frame {
            t: f[0] as f64,
            pos: v3(1),
            rot: Quat::from_array(a4(4)).normalize(),
            vel: v3(8),
            motors: a4(11),
            voltage: f[15],
            current: f[16],
            mah: f[17],
            armed: flags & 1 != 0,
            turtle: flags & 2 != 0,
            held: flags & 4 != 0,
            angle_mode: flags & 8 != 0,
            props: a4(19),
            flight_time: f[23],
            airspeed: f[24],
            wind: v3(25),
            surfaces: v3(28),
            sticks: a4(31),
        }
    }
}

/// A saved replay: `FPVREC1`, the map and drone on a line each, then little-endian f32 frames.
pub fn encode(map: &str, drone: &str, frames: &VecDeque<Frame>) -> Vec<u8> {
    let mut out = format!("FPVREC1\n{map}\n{drone}\n").into_bytes();
    let t0 = frames.front().map_or(0.0, |f| f.t);
    for f in frames {
        for x in f.to_floats(t0) {
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    out
}

pub fn decode(bytes: &[u8]) -> Result<(String, String, VecDeque<Frame>), String> {
    let mut lines = 0;
    let mut cut = 0;
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            lines += 1;
            if lines == 3 {
                cut = i + 1;
                break;
            }
        }
    }
    let head = std::str::from_utf8(&bytes[..cut]).map_err(|_| "not a replay file")?;
    let mut h = head.lines();
    if h.next() != Some("FPVREC1") {
        return Err("not a replay file".into());
    }
    let (map, drone) = (h.next().unwrap_or("").to_string(), h.next().unwrap_or("meteor75").to_string());
    let floats: Vec<f32> = bytes[cut..].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
    if floats.is_empty() || floats.len() % FLOATS != 0 {
        return Err("the replay file is cut short".into());
    }
    Ok((map, drone, floats.chunks_exact(FLOATS).map(Frame::from_floats).collect()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cam {
    Fpv,
    Chase,
    Orbit,
    Pilot,
}

#[derive(Resource)]
pub struct Playback {
    /// The recording (sim time).
    pub frames: VecDeque<Frame>,
    next: f64,
    pub active: bool,
    /// Playing position (sim time), paused or not, how fast.
    pub at: f64,
    pub paused: bool,
    speed: usize,
    pub cam: Cam,
    orbit: (f32, f32),
    chase: Option<Vec3>,
    /// The live flight to go back to.
    live: Option<QuadState>,
    los_before: bool,
    /// A replay loaded from a file (`--replay`): starts once the map is up.
    pub from_file: bool,
    message: Option<(String, f32)>,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            frames: VecDeque::new(),
            next: 0.0,
            active: false,
            at: 0.0,
            paused: false,
            speed: 3,
            cam: Cam::Chase,
            orbit: (0.0, 3.0),
            chase: None,
            live: None,
            los_before: false,
            from_file: false,
            message: None,
        }
    }
}

impl Playback {
    /// A saved replay, to play as soon as its map is up.
    pub fn from_file(frames: VecDeque<Frame>) -> Self {
        Self { frames, from_file: true, ..default() }
    }

    pub fn record(&mut self, t: f64, q: &QuadState, s: &Sticks) {
        if t < self.next {
            return;
        }
        // a step back in time means the clock restarted (a new flight): start over
        if self.frames.back().is_some_and(|f| f.t > t) {
            self.frames.clear();
        }
        // (on the 60 Hz grid, however the physics ticks fall)
        self.next = if self.next + 1.0 / RATE < t { t + 1.0 / RATE } else { self.next + 1.0 / RATE };
        self.frames.push_back(Frame::capture(t, q, s));
        while self.frames.front().is_some_and(|f| t - f.t > KEEP_SECS) {
            self.frames.pop_front();
        }
    }

    fn span(&self) -> Option<(f64, f64)> {
        Some((self.frames.front()?.t, self.frames.back()?.t))
    }

    /// The recording at time `t`.
    pub fn sample(&self, t: f64) -> Option<Frame> {
        let (a, b) = self.span()?;
        let t = t.clamp(a, b);
        let i = self.frames.partition_point(|f| f.t <= t);
        if i == 0 {
            return self.frames.front().copied();
        }
        if i >= self.frames.len() {
            return self.frames.back().copied();
        }
        let (f0, f1) = (&self.frames[i - 1], &self.frames[i]);
        let k = ((t - f0.t) / (f1.t - f0.t).max(1e-9)) as f32;
        Some(f0.lerp(f1, k))
    }
}

#[derive(Component)]
struct Bar;
#[derive(Component)]
struct BarText;
#[derive(Component)]
struct BarFill;
#[derive(Component)]
struct StickPanel;
/// The dot of the left (0) or right (1) stick.
#[derive(Component)]
struct StickDot(usize);

pub struct PlaybackPlugin;

impl Plugin for PlaybackPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Playback>()
            .add_systems(Startup, spawn_ui)
            .add_systems(
                FixedPostUpdate,
                record.run_if(in_state(crate::menu::AppState::Flying)).run_if(not(resource_exists::<crate::bench::Bench>)).run_if(not(resource_exists::<crate::tour::TourArgs>)),
            )
            .add_systems(Update, (keys.after(crate::settings::menu_input), play, ui).chain().before(crate::hud::update_camera).run_if(in_state(crate::menu::AppState::Flying)))
            .add_systems(Update, sticks_overlay)
            .add_systems(OnExit(crate::menu::AppState::Flying), stop_on_exit);
    }
}

fn record(race: Res<RaceState>, q: Res<QuadState>, sticks: Res<Sticks>, mut pb: ResMut<Playback>) {
    if !pb.active && !pb.from_file {
        pb.record(race.sim_time, &q, &sticks);
    }
}

fn spawn_ui(mut commands: Commands) {
    // the replay bar along the bottom
    commands
        .spawn((
            Bar,
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                right: px(0),
                bottom: px(0),
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(16), px(8)),
                row_gap: px(6),
                ..default()
            },
            BackgroundColor(Color::BLACK.with_alpha(0.6)),
            Visibility::Hidden,
            GlobalZIndex(28),
        ))
        .with_children(|p| {
            p.spawn((BarText, Text::new(""), TextFont { font_size: bevy::text::FontSize::Px(17.0), ..default() }, TextColor(Color::WHITE)));
            p.spawn((Node { height: px(6), width: percent(100), ..default() }, BackgroundColor(Color::WHITE.with_alpha(0.2)))).with_children(|p| {
                p.spawn((BarFill, Node { height: percent(100), width: percent(0), ..default() }, BackgroundColor(Color::srgb(1.0, 0.3, 0.25))));
            });
        });
    // the stick overlay: two gimbals, bottom centre
    commands
        .spawn((
            StickPanel,
            Node { position_type: PositionType::Absolute, bottom: px(84), width: percent(100), justify_content: JustifyContent::Center, column_gap: px(18), ..default() },
            Visibility::Hidden,
            GlobalZIndex(27),
        ))
        .with_children(|p| {
            for i in 0..2 {
                p.spawn((
                    Node { width: px(96), height: px(96), border: UiRect::all(px(2)), ..default() },
                    BorderColor::all(Color::WHITE.with_alpha(0.8)),
                    BackgroundColor(Color::BLACK.with_alpha(0.35)),
                ))
                .with_children(|p| {
                    p.spawn((
                        StickDot(i),
                        Node { position_type: PositionType::Absolute, width: px(14), height: px(14), margin: UiRect::all(px(-7)), border_radius: BorderRadius::MAX, ..default() },
                        BackgroundColor(Color::srgb(1.0, 0.35, 0.3)),
                    ));
                });
            }
        });
}

/// The chase / orbit / pilot camera (None = the FPV camera, which hud.rs drives).
fn camera(pb: &mut Playback, f: &Frame, map: &MapInfo, size: f32, dt: f32, snap: bool) -> Option<Transform> {
    let dist = (size * 11.0).clamp(0.45, 5.0);
    match pb.cam {
        Cam::Fpv => None,
        Cam::Pilot => Some(Transform::from_translation(map.pilot).looking_at(f.pos, Vec3::Y)),
        Cam::Chase => {
            // behind where it's heading (or facing, when slow), a little above
            let fwd = if f.vel.length() > 2.0 { f.vel } else { f.rot * Vec3::NEG_Z };
            let flat = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::NEG_Z);
            let want = f.pos - flat * dist + Vec3::Y * dist * 0.35;
            let k = 1.0 - (-dt / 0.15).exp();
            let p = match pb.chase {
                Some(p) if !snap && p.distance(want) < dist * 4.0 => p.lerp(want, k),
                _ => want,
            };
            pb.chase = Some(p);
            Some(Transform::from_translation(p).looking_at(f.pos, Vec3::Y))
        }
        Cam::Orbit => {
            let (yaw, zoom) = pb.orbit;
            let d = dist * zoom / 3.0 * 1.5;
            let off = Quat::from_rotation_y(yaw) * Vec3::new(0.0, 0.4, 1.0).normalize() * d;
            Some(Transform::from_translation(f.pos + off).looking_at(f.pos, Vec3::Y))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn keys(
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<Config>,
    map: Res<MapInfo>,
    menu: Res<crate::settings::MenuOpen>,
    mut pb: ResMut<Playback>,
    mut q: ResMut<QuadState>,
    mut vtime: ResMut<Time<Virtual>>,
    mut los: ResMut<crate::video::LineOfSight>,
    view: Res<crate::hud::View>,
) {
    if menu.0 {
        return;
    }
    let start = |pb: &mut Playback, q: &mut QuadState, vtime: &mut Time<Virtual>, at: f64| {
        pb.active = true;
        pb.live = Some(q.clone());
        pb.at = at;
        pb.paused = false;
        pb.chase = None;
        pb.los_before = view.line_of_sight();
        vtime.pause();
    };
    if !pb.active {
        if pb.from_file && pb.span().is_some() {
            let a = pb.span().unwrap().0;
            start(&mut pb, &mut q, &mut vtime, a);
        } else if keys.just_pressed(KeyCode::KeyV) {
            match pb.span() {
                Some((a, b)) if b - a > 1.0 => start(&mut pb, &mut q, &mut vtime, (b - LOOK_BACK).max(a)),
                _ => pb.message = Some(("Nothing to replay yet".into(), 2.0)),
            }
        }
        return;
    }
    if keys.just_pressed(KeyCode::KeyV) || keys.just_pressed(KeyCode::Escape) {
        // back to the flight, as it was
        pb.active = false;
        pb.from_file = false;
        if let Some(live) = pb.live.take() {
            *q = live;
        }
        los.0 = pb.los_before;
        vtime.unpause();
        return;
    }
    let (a, b) = pb.span().unwrap_or((0.0, 0.0));
    let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    let jump = if shift { 0.5 } else { 3.0 };
    if keys.just_pressed(KeyCode::Space) {
        if pb.at >= b {
            pb.at = a;
        }
        pb.paused = !pb.paused;
    }
    if keys.just_pressed(KeyCode::ArrowLeft) {
        pb.at = (pb.at - jump).max(a);
        pb.chase = None;
    }
    if keys.just_pressed(KeyCode::ArrowRight) {
        pb.at = (pb.at + jump).min(b);
        pb.chase = None;
    }
    if keys.just_pressed(KeyCode::Home) {
        pb.at = a;
        pb.chase = None;
    }
    if pb.paused {
        let step = 1.0 / RATE;
        if keys.just_pressed(KeyCode::Comma) {
            pb.at = (pb.at - step).max(a);
        }
        if keys.just_pressed(KeyCode::Period) {
            pb.at = (pb.at + step).min(b);
        }
    }
    if keys.just_pressed(KeyCode::ArrowUp) {
        pb.speed = (pb.speed + 1).min(SPEEDS.len() - 1);
    }
    if keys.just_pressed(KeyCode::ArrowDown) {
        pb.speed = pb.speed.saturating_sub(1);
    }
    for (k, c) in [(KeyCode::Digit1, Cam::Fpv), (KeyCode::Digit2, Cam::Chase), (KeyCode::Digit3, Cam::Orbit), (KeyCode::Digit4, Cam::Pilot)] {
        if keys.just_pressed(k) {
            pb.cam = c;
            pb.chase = None;
        }
    }
    if keys.just_pressed(KeyCode::KeyS) {
        let dir = "replays";
        let _ = std::fs::create_dir_all(dir);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let name: String = std::path::Path::new(&map.name).file_stem().map_or("house".into(), |s| s.to_string_lossy().into_owned());
        let path = format!("{dir}/{name}-{stamp}.fpvrec");
        let msg = match std::fs::write(&path, encode(&cfg.map, &cfg.drone, &pb.frames)) {
            Ok(()) => format!("Saved {path}"),
            Err(e) => format!("Couldn't save: {e}"),
        };
        info!("{msg}");
        pb.message = Some((msg, 3.0));
    }
}

#[allow(clippy::too_many_arguments)]
fn play(
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<Config>,
    map: Res<MapInfo>,
    mut pb: ResMut<Playback>,
    mut q: ResMut<QuadState>,
    mut los: ResMut<crate::video::LineOfSight>,
    mut over: ResMut<crate::hud::CameraOverride>,
) {
    if !pb.active {
        over.0 = None;
        return;
    }
    let dt = time.delta_secs();
    let (_, b) = pb.span().unwrap_or((0.0, 0.0));
    if !pb.paused {
        pb.at += dt as f64 * SPEEDS[pb.speed] as f64;
        if pb.at >= b {
            pb.at = b;
            pb.paused = true;
        }
    }
    // the orbit camera: A/D round, W/S closer and further
    let axis = |p: KeyCode, n: KeyCode| keys.pressed(p) as i32 as f32 - keys.pressed(n) as i32 as f32;
    pb.orbit.0 += axis(KeyCode::KeyD, KeyCode::KeyA) * dt * 1.5;
    pb.orbit.1 = (pb.orbit.1 * (1.0 - axis(KeyCode::KeyW, KeyCode::KeyS) * dt)).clamp(0.5, 12.0);
    let Some(f) = pb.sample(pb.at) else { return };
    f.apply(&mut q);
    let snap = pb.chase.is_none();
    let size = cfg.quad.radius;
    over.0 = camera(&mut pb, &f, &map, size, dt, snap);
    let want_los = pb.cam != Cam::Fpv;
    if los.0 != want_los {
        los.0 = want_los;
    }
}

fn ui(
    time: Res<Time<Real>>,
    mut pb: ResMut<Playback>,
    mut bar: Query<&mut Visibility, With<Bar>>,
    mut text: Query<&mut Text, With<BarText>>,
    mut fill: Query<&mut Node, With<BarFill>>,
) {
    if let Some((_, left)) = pb.message.as_mut() {
        *left -= time.delta_secs();
        if *left <= 0.0 {
            pb.message = None;
        }
    }
    let show = pb.active || pb.message.is_some();
    if let Ok(mut v) = bar.single_mut() {
        let want = if show { Visibility::Inherited } else { Visibility::Hidden };
        if *v != want {
            *v = want;
        }
    }
    if !show {
        return;
    }
    let (a, b) = pb.span().unwrap_or((0.0, 0.0));
    let cam = |c: Cam, n: &str, k: u8| if pb.cam == c { format!("[{k} {n}]") } else { format!(" {k} {n} ") };
    let mut s = if pb.active {
        format!(
            "REPLAY {}  {:.1}x   -{:.1} s   {}{}{}{}   Space play/pause  Left/Right seek (Shift: fine)  , . frame  Up/Down speed  A/D W/S orbit  S save  V back to flying",
            if pb.paused { "||" } else { ">" },
            SPEEDS[pb.speed],
            (b - pb.at).max(0.0),
            cam(Cam::Fpv, "FPV", 1),
            cam(Cam::Chase, "Chase", 2),
            cam(Cam::Orbit, "Orbit", 3),
            cam(Cam::Pilot, "Pilot", 4),
        )
    } else {
        String::new()
    };
    if let Some((m, _)) = &pb.message {
        if !s.is_empty() {
            s += "\n";
        }
        s += m;
    }
    if let Ok(mut t) = text.single_mut() {
        if t.0 != s {
            t.0 = s;
        }
    }
    if let Ok(mut n) = fill.single_mut() {
        let k = if b > a { ((pb.at - a) / (b - a)) as f32 } else { 0.0 };
        n.width = percent(k * 100.0);
    }
}

fn stop_on_exit(mut pb: ResMut<Playback>, mut vtime: ResMut<Time<Virtual>>, mut q: ResMut<QuadState>, mut over: ResMut<crate::hud::CameraOverride>) {
    if pb.active {
        pb.active = false;
        if let Some(live) = pb.live.take() {
            *q = live;
        }
        vtime.unpause();
    }
    pb.frames.clear();
    over.0 = None;
}

/// O shows your sticks (Mode 2: throttle/yaw left, pitch/roll right), live or replayed.
fn sticks_overlay(
    keys: Res<ButtonInput<KeyCode>>,
    state: Res<State<crate::menu::AppState>>,
    menu: Res<crate::settings::MenuOpen>,
    mut cfg: ResMut<Config>,
    mut save: ResMut<crate::settings::SaveRequested>,
    sticks: Res<Sticks>,
    pb: Res<Playback>,
    mut panel: Query<&mut Visibility, With<StickPanel>>,
    mut dots: Query<(&StickDot, &mut Node)>,
) {
    let flying = *state.get() == crate::menu::AppState::Flying;
    if flying && !menu.0 && keys.just_pressed(KeyCode::KeyO) {
        cfg.video.stick_overlay = !cfg.video.stick_overlay;
        save.0 = true;
    }
    let show = flying && cfg.video.stick_overlay;
    if let Ok(mut v) = panel.single_mut() {
        let want = if show { Visibility::Inherited } else { Visibility::Hidden };
        if *v != want {
            *v = want;
        }
    }
    if !show {
        return;
    }
    let s = match pb.active.then(|| pb.sample(pb.at)).flatten() {
        Some(f) => f.sticks,
        None => [sticks.throttle, sticks.roll, sticks.pitch, sticks.yaw],
    };
    let (left, right) = (Vec2::new(s[3], s[0] * 2.0 - 1.0), Vec2::new(s[1], s[2]));
    for (dot, mut n) in &mut dots {
        let v = if dot.0 == 0 { left } else { right };
        n.left = percent((v.x.clamp(-1.0, 1.0) + 1.0) * 50.0);
        n.top = percent((1.0 - v.y.clamp(-1.0, 1.0)) * 50.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> Playback {
        let mut pb = Playback::default();
        let mut q = QuadState { armed: true, ..default() };
        for k in 0..600 {
            let t = k as f64 / 500.0 * 5.0; // 6 s at 500 Hz steps of 0.01
            q.pos = Vec3::new(t as f32, 1.0, 0.0);
            q.voltage = 4.2 - t as f32 * 0.01;
            pb.record(t, &q, &Sticks { throttle: 0.5, roll: 0.25, ..default() });
        }
        pb
    }

    #[test]
    fn records_at_60_hz_and_plays_back_smoothly() {
        let pb = frames();
        let (a, b) = pb.span().unwrap();
        println!("{} frames over {:.2} s", pb.frames.len(), b - a);
        assert!((pb.frames.len() as f64 - (b - a) * RATE).abs() < 2.0);
        let f = pb.sample(2.505).unwrap();
        assert!((f.pos.x - 2.505).abs() < 1e-3, "{}", f.pos.x);
        assert_eq!(f.sticks[0], 0.5);
        // past either end: the ends
        assert_eq!(pb.sample(-5.0).unwrap().pos, pb.frames[0].pos);
    }

    #[test]
    fn a_saved_replay_reads_back_the_same() {
        let pb = frames();
        let bytes = encode("maps/garage.toml", "5inch", &pb.frames);
        let (map, drone, back) = decode(&bytes).unwrap();
        assert_eq!((map.as_str(), drone.as_str()), ("maps/garage.toml", "5inch"));
        assert_eq!(back.len(), pb.frames.len());
        let (x, y) = (&pb.frames[100], &back[100]);
        assert!((x.pos - y.pos).length() < 1e-5 && x.armed == y.armed && (x.voltage - y.voltage).abs() < 1e-6 && x.sticks == y.sticks);
        assert!(decode(b"hello").is_err());
    }
}

/// `PROPWASH_TEST_REPLAY=out.fpvrec cargo test --release write_test_replay -- --ignored`: a
/// 6 s replay of a whoop flying forward from the garage spawn, to check the replay screen.
#[cfg(test)]
#[test]
#[ignore]
fn write_test_replay() {
    let Ok(path) = std::env::var("PROPWASH_TEST_REPLAY") else { return };
    let map = crate::world::load_map("maps/garage.toml");
    let spawn = Vec3::new(map.spawn[0], map.spawn_height, map.spawn[1]);
    let yaw = Quat::from_rotation_y(map.spawn_yaw.to_radians());
    let mut pb = Playback::default();
    let mut q = QuadState { armed: true, voltage: 4.1, ..default() };
    for k in 0..360 {
        let t = k as f64 / 60.0;
        let fwd = yaw * Vec3::NEG_Z;
        q.pos = spawn + Vec3::Y * (0.05 + (t as f32 * 0.8).min(0.9)) + fwd * (t as f32 * 1.2);
        q.vel = fwd * 1.2;
        q.rot = yaw * Quat::from_rotation_x(-0.25) * Quat::from_rotation_z((t as f32 * 2.0).sin() * 0.3);
        q.motors = [0.45; 4];
        pb.record(t, &q, &Sticks { throttle: 0.45, roll: (t as f32 * 2.0).sin() * 0.6, pitch: 0.4, yaw: -0.1, angle_mode: false, ..default() });
    }
    std::fs::write(&path, encode("maps/garage.toml", "meteor75", &pb.frames)).unwrap();
    println!("wrote {path}");
}
