//! Training: lessons on the Training Field (main menu: Training), each checked as you fly.
//!
//! 1. Hover in the ball for 10 s, 2. turn a full circle each way, 3. fly to four markers in turn,
//! 4. through a gate, 5. a figure eight round two poles, 6. a flip, 7. land on a pad.
//! Markers scale with the quad. Passed lessons and best times go in `records/training.toml`.

use crate::config::Config;
use crate::quad::{QuadState, RaceState};
use crate::world::MapInfo;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAP: &str = "maps/training.toml";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Hover,
    Yaw,
    Box,
    Gate,
    Eight,
    Flip,
    Land,
}

pub struct Lesson {
    pub kind: Kind,
    pub title: &'static str,
    pub brief: &'static str,
}

pub const LESSONS: [Lesson; 7] = [
    Lesson { kind: Kind::Hover, title: "Hover", brief: "Take off and hold a hover inside the ball for 10 seconds. Small throttle moves; angle mode (M) helps." },
    Lesson { kind: Kind::Yaw, title: "Yaw", brief: "Hover near the ball and turn a full circle to the right, then one to the left." },
    Lesson { kind: Kind::Box, title: "Box", brief: "Fly to the glowing marker, then the next: four corners of a box." },
    Lesson { kind: Kind::Gate, title: "Gate", brief: "Fly through the ring ahead, then come back through it the other way." },
    Lesson { kind: Kind::Eight, title: "Figure eight", brief: "Fly a figure eight round the two poles: through the middle, round one pole, back through the middle, round the other." },
    Lesson { kind: Kind::Flip, title: "Flip", brief: "Climb to a safe height and do a flip or a roll (acro mode: M), then catch it." },
    Lesson { kind: Kind::Land, title: "Land", brief: "Take off, then land gently on the pad ahead and disarm." },
];

/// Passed lessons and the best time for each (seconds from take-off).
#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Progress {
    pub best: BTreeMap<String, f32>,
}

const PROGRESS: &str = "records/training.toml";

fn load_progress() -> Progress {
    std::fs::read_to_string(PROGRESS).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

fn save_progress(p: &Progress) {
    let _ = std::fs::create_dir_all("records");
    if let Ok(s) = toml::to_string_pretty(p) {
        let _ = std::fs::write(PROGRESS, s);
    }
}

/// Where a lesson's markers are, around the launch.
#[derive(Clone, Debug)]
pub struct Layout {
    pub spawn: Vec3,
    pub fwd: Vec3,
    pub right: Vec3,
    /// How big things are for this quad (1 = a tiny whoop).
    pub k: f32,
}

impl Layout {
    pub fn new(spawn: Vec3, yaw_deg: f32, k: f32) -> Self {
        let rot = Quat::from_rotation_y(yaw_deg.to_radians());
        Self { spawn, fwd: rot * Vec3::NEG_Z, right: rot * Vec3::X, k }
    }
    fn at(&self, fwd: f32, right: f32, up: f32) -> Vec3 {
        self.spawn + self.fwd * fwd * self.k + self.right * right * self.k + Vec3::Y * up * self.k.sqrt()
    }
    pub fn ball(&self) -> (Vec3, f32) {
        (self.at(2.0, 0.0, 1.2), 0.6 * self.k)
    }
    pub fn corners(&self) -> [Vec3; 4] {
        [self.at(2.0, -2.0, 1.2), self.at(2.0, 2.0, 1.2), self.at(6.0, 2.0, 1.2), self.at(6.0, -2.0, 1.2)]
    }
    pub fn marker_radius(&self) -> f32 {
        0.45 * self.k
    }
    /// The gate: centre and radius (it faces along `fwd`).
    pub fn gate(&self) -> (Vec3, f32) {
        (self.at(5.0, 0.0, 1.3), 0.7 * self.k)
    }
    /// The figure eight's poles (left, right) and the middle line between them.
    pub fn poles(&self) -> (Vec3, Vec3, Vec3) {
        (self.at(5.0, -2.0, 0.0), self.at(5.0, 2.0, 0.0), self.at(5.0, 0.0, 0.0))
    }
    pub fn pad(&self) -> (Vec3, f32) {
        (self.at(4.0, 0.0, 0.0), 0.5 * self.k)
    }
}

/// One lesson in progress.
#[derive(Clone, Debug, Default)]
pub struct Check {
    /// Seconds into the lesson, and since take-off.
    pub time: f32,
    pub flying_since: Option<f32>,
    /// Hover: time held in the ball.
    held: f32,
    /// Yaw: turned so far, and which ways are done.
    turned: f32,
    yaw_done: [bool; 2],
    last_yaw: Option<f32>,
    /// Box / figure eight / gate: the step reached.
    pub step: usize,
    /// Flip: rotation built up about the pitch and roll axes, and since when.
    flip: Vec2,
    flip_t: f32,
    was_high: bool,
    prev: Option<Vec3>,
    pub passed: Option<f32>,
    pub hint: String,
}

impl Check {
    /// One frame of the lesson: the quad's state and the frame time. True when just passed.
    pub fn update(&mut self, kind: Kind, l: &Layout, q: &QuadState, ground: f32, dt: f32) -> bool {
        if self.passed.is_some() {
            return false;
        }
        self.time += dt;
        let agl = q.pos.y - ground;
        let airborne = q.armed && agl > 0.15 * l.k.sqrt();
        if airborne && self.flying_since.is_none() {
            self.flying_since = Some(self.time);
        }
        let prev = self.prev.replace(q.pos).unwrap_or(q.pos);
        let ok = match kind {
            Kind::Hover => {
                let (c, r) = l.ball();
                if q.pos.distance(c) < r && airborne {
                    self.held += dt;
                } else {
                    self.held = 0.0;
                }
                self.hint = format!("In the ball: {:.1} / 10 s", self.held);
                self.held >= 10.0
            }
            Kind::Yaw => {
                let (c, _) = l.ball();
                let near = q.pos.distance(c) < 2.5 * l.k && airborne;
                let (yaw, _, _) = q.rot.to_euler(EulerRot::YXZ);
                if let Some(last) = self.last_yaw {
                    let mut d = yaw - last;
                    d = (d + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
                    // turning right is a negative yaw angle
                    if near { self.turned += -d } else { self.turned = 0.0 }
                }
                self.last_yaw = Some(yaw);
                if self.turned >= std::f32::consts::TAU {
                    self.yaw_done[0] = true;
                    self.turned = 0.0;
                }
                if self.turned <= -std::f32::consts::TAU {
                    self.yaw_done[1] = true;
                    self.turned = 0.0;
                }
                let deg = self.turned.to_degrees();
                self.hint = format!(
                    "Right {}   Left {}   (now {:+.0} deg){}",
                    if self.yaw_done[0] { "done" } else { "-" },
                    if self.yaw_done[1] { "done" } else { "-" },
                    deg,
                    if near { "" } else { "   (get back near the ball)" }
                );
                self.yaw_done[0] && self.yaw_done[1]
            }
            Kind::Box => {
                let c = l.corners();
                if self.step < 4 && q.pos.distance(c[self.step]) < l.marker_radius() {
                    self.step += 1;
                }
                self.hint = format!("Markers: {} / 4", self.step);
                self.step >= 4
            }
            Kind::Gate => {
                let (c, r) = l.gate();
                // through the ring's plane, inside the ring, in the right direction
                let (da, db) = ((prev - c).dot(l.fwd), (q.pos - c).dot(l.fwd));
                if da.signum() != db.signum() && da != db {
                    let hit = prev + (q.pos - prev) * (da / (da - db));
                    let inside = (hit - c).length() < r;
                    let forward = db > da;
                    match (self.step, inside, forward) {
                        (0, true, true) | (1, true, false) => self.step += 1,
                        _ => {}
                    }
                }
                self.hint = match self.step {
                    0 => "Through the ring".into(),
                    1 => "Now turn round and back through it".into(),
                    _ => String::new(),
                };
                self.step >= 2
            }
            Kind::Eight => {
                let (a, b, mid) = l.poles();
                let side = |p: Vec3| (p - mid).dot(l.right);
                let ahead = |p: Vec3| (p - mid).dot(l.fwd);
                // through the middle (between the poles), out round one pole, through the middle
                // again, round the other, and through the middle once more
                let crossed = ahead(prev).signum() != ahead(q.pos).signum() && side(q.pos).abs() < (b - a).length() * 0.5 && airborne;
                let beyond = if side(q.pos) > side(b) + 0.3 * l.k {
                    Some(1)
                } else if side(q.pos) < side(a) - 0.3 * l.k {
                    Some(-1)
                } else {
                    None
                };
                match self.step {
                    0 | 2 | 4 if crossed => self.step += 1,
                    1 if beyond.is_some() => {
                        self.turned = beyond.unwrap() as f32;
                        self.step += 1;
                    }
                    3 if beyond.is_some_and(|s| s as f32 == -self.turned) => self.step += 1,
                    _ => {}
                }
                self.hint = match self.step {
                    0 => "Through the middle, between the poles".into(),
                    1 => "Round either pole".into(),
                    2 | 4 => "Back through the middle".into(),
                    3 => format!("Round the {} pole", if self.turned > 0.0 { "left" } else { "right" }),
                    _ => String::new(),
                };
                self.step >= 5
            }
            Kind::Flip => {
                let high = agl > 2.0 * l.k.sqrt();
                if high && q.armed {
                    self.was_high = true;
                    // body rates: x = pitch, z = roll
                    self.flip += Vec2::new(q.omega.x, q.omega.z) * dt;
                    self.flip_t += dt;
                    if self.flip_t > 2.0 {
                        self.flip = Vec2::ZERO;
                        self.flip_t = 0.0;
                    }
                } else {
                    self.flip = Vec2::ZERO;
                    self.flip_t = 0.0;
                }
                let done = self.flip.abs().max_element() >= std::f32::consts::TAU * 0.95;
                if done {
                    self.step = 1;
                }
                self.hint = if self.step == 1 {
                    "Caught it? Level out".into()
                } else if high {
                    format!("Flip! {:.0} deg", self.flip.abs().max_element().to_degrees())
                } else {
                    format!("Climb: {:.1} / {:.1} m", agl.max(0.0), 2.0 * l.k.sqrt())
                };
                // passed once it's flipped and flying level again, still in the air
                self.step == 1 && airborne && (q.rot * Vec3::Y).y > 0.8
            }
            Kind::Land => {
                let (c, r) = l.pad();
                if agl > 0.5 * l.k.sqrt() {
                    self.was_high = true;
                }
                let on = Vec2::new(q.pos.x - c.x, q.pos.z - c.z).length() < r;
                let still = q.vel.length() < 0.2 && (q.rot * Vec3::Y).y > 0.9 && agl < 0.2 * l.k.sqrt();
                self.hint = if !self.was_high { "Take off first".into() } else if on { "On the pad: settle and disarm".into() } else { "Land on the pad".into() };
                self.was_high && on && still && !q.armed
            }
        };
        if ok {
            self.passed = Some(self.time - self.flying_since.unwrap_or(0.0));
        }
        ok
    }
}

/// The training session: which lesson (None = not training), its check, and the map to go back to.
#[derive(Resource, Default)]
pub struct Training {
    pub lesson: Option<usize>,
    pub check: Check,
    pub previous_map: Option<String>,
    pub progress: Progress,
    resets: u32,
    built: Option<(usize, String)>,
}

impl Training {
    /// Start a lesson from the main menu: switch to the training field.
    pub fn start(&mut self, i: usize, cfg: &mut Config) {
        if self.lesson.is_none() {
            self.previous_map = Some(cfg.map.clone());
        }
        self.lesson = Some(i);
        self.check = Check::default();
        self.built = None;
        cfg.map = MAP.into();
    }
}

#[derive(Component)]
struct Marker(usize);
#[derive(Component)]
struct Panel;

pub struct TrainingPlugin;

impl Plugin for TrainingPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Training { progress: load_progress(), ..default() })
            .add_systems(Startup, spawn_panel)
            .add_systems(Update, run.run_if(in_state(crate::menu::AppState::Flying)))
            .add_systems(OnEnter(crate::menu::AppState::Menu), leave);
    }
}

fn spawn_panel(mut commands: Commands) {
    commands.spawn((
        Panel,
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(20.0), ..default() },
        TextColor(Color::WHITE),
        TextShadow::default(),
        BackgroundColor(Color::BLACK.with_alpha(0.45)),
        // (middle left, clear of the OSD)
        Node { position_type: PositionType::Absolute, top: percent(24), left: percent(1.5), max_width: percent(27), padding: UiRect::axes(px(16), px(10)), ..default() },
        Visibility::Hidden,
        GlobalZIndex(26),
    ));
}

/// Back on the main menu: training is over, the map goes back to what it was.
fn leave(mut commands: Commands, mut t: ResMut<Training>, mut cfg: ResMut<Config>, markers: Query<Entity, With<Marker>>, mut panel: Query<&mut Visibility, With<Panel>>) {
    if t.lesson.take().is_some() {
        if let Some(m) = t.previous_map.take() {
            cfg.map = m;
        }
    }
    for e in &markers {
        commands.entity(e).despawn();
    }
    if let Ok(mut v) = panel.single_mut() {
        *v = Visibility::Hidden;
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    mut commands: Commands,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<Config>,
    map: Res<MapInfo>,
    colliders: Res<crate::world::Colliders>,
    mut q: ResMut<QuadState>,
    mut race: ResMut<RaceState>,
    mut t: ResMut<Training>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut markers: Query<(Entity, &Marker, &MeshMaterial3d<StandardMaterial>)>,
    mut panel: Query<(&mut Text, &mut Visibility), With<Panel>>,
    playback: Res<crate::playback::Playback>,
) {
    let Ok((mut text, mut vis)) = panel.single_mut() else { return };
    let Some(i) = t.lesson else {
        if *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
        return;
    };
    let want = if playback.active { Visibility::Hidden } else { Visibility::Inherited };
    if *vis != want {
        *vis = want;
    }
    let lesson = &LESSONS[i];
    let k = (crate::drones::size(&cfg) / 0.08).sqrt().clamp(1.0, 3.0);
    let layout = Layout::new(map.spawn, map.spawn_yaw, k);
    // the markers for this lesson on this map
    let key = (i, map.name.clone());
    if t.built.as_ref() != Some(&key) {
        for (e, ..) in &markers {
            commands.entity(e).despawn();
        }
        spawn_markers(&mut commands, lesson.kind, &layout, &mut meshes, &mut mats);
        t.built = Some(key);
        t.check = Check::default();
        t.resets = race.resets;
    }
    // R: the lesson starts over
    if race.resets != t.resets {
        t.resets = race.resets;
        t.check = Check::default();
    }
    if cfg.quad.wing.is_some() {
        text.0 = "Training is for quads: pick one on the main menu.".into();
        return;
    }
    let ground = colliders.1.as_ref().map_or(0.0, |g| g.height(q.pos.x, q.pos.z)).max(0.0);
    if !playback.active && t.check.update(lesson.kind, &layout, &q, ground, time.delta_secs()) {
        let secs = t.check.passed.unwrap_or(0.0);
        let best = t.progress.best.entry(lesson.title.to_string()).or_insert(f32::MAX);
        *best = best.min(secs);
        let p = t.progress.clone();
        save_progress(&p);
    }
    // highlight: the current marker bright, the rest dim
    for (_, m, mat) in &mut markers {
        let on = match lesson.kind {
            Kind::Box => m.0 == t.check.step,
            Kind::Hover | Kind::Yaw => t.check.passed.is_none(),
            _ => true,
        };
        if let Some(mut mm) = mats.get_mut(&mat.0) {
            let a = if on { 0.55 } else { 0.12 };
            if (mm.base_color.alpha() - a).abs() > 0.01 {
                mm.base_color.set_alpha(a);
            }
        }
    }
    let mut s = format!("TRAINING {}/{}: {}\n{}\n\n", i + 1, LESSONS.len(), lesson.title.to_uppercase(), lesson.brief);
    match t.check.passed {
        Some(secs) => {
            let best = t.progress.best.get(lesson.title).copied().unwrap_or(secs);
            s += &format!("PASSED in {secs:.1} s (best {best:.1} s)\n");
            s += if i + 1 < LESSONS.len() { "Enter: next lesson   R: again   Esc: menu" } else { "All lessons done!   R: again   Esc: menu" };
            if keys.just_pressed(KeyCode::Enter) && i + 1 < LESSONS.len() {
                t.lesson = Some(i + 1);
                t.built = None;
                *q = QuadState::at_spawn(&map, &cfg.quad);
                race.resets += 1;
            }
        }
        None => s += &t.check.hint,
    }
    if text.0 != s {
        text.0 = s;
    }
}

fn spawn_markers(commands: &mut Commands, kind: Kind, l: &Layout, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>) {
    let glow = |mats: &mut Assets<StandardMaterial>, c: Color| {
        mats.add(StandardMaterial { base_color: c.with_alpha(0.55), emissive: c.to_linear() * 2.0, alpha_mode: AlphaMode::Blend, unlit: true, ..default() })
    };
    let mut spawn = |commands: &mut Commands, i: usize, mesh: Mesh, mat: Handle<StandardMaterial>, t: Transform| {
        commands.spawn((Marker(i), crate::world::MapEntity, Mesh3d(meshes.add(mesh)), MeshMaterial3d(mat), t, bevy::light::NotShadowCaster));
    };
    let face = Quat::from_rotation_arc(Vec3::Y, l.fwd);
    match kind {
        Kind::Hover | Kind::Yaw => {
            let (c, r) = l.ball();
            spawn(commands, 0, Sphere::new(r).mesh().ico(3).unwrap(), glow(mats, Color::srgb(0.3, 1.0, 0.5)), Transform::from_translation(c));
        }
        Kind::Box => {
            for (i, c) in l.corners().into_iter().enumerate() {
                spawn(commands, i, Sphere::new(l.marker_radius() * 0.6).mesh().ico(2).unwrap(), glow(mats, Color::srgb(1.0, 0.8, 0.2)), Transform::from_translation(c));
            }
        }
        Kind::Gate => {
            let (c, r) = l.gate();
            spawn(commands, 0, Torus::new(r, r + 0.06 * l.k).into(), glow(mats, Color::srgb(0.3, 0.8, 1.0)), Transform::from_translation(c).with_rotation(face));
        }
        Kind::Eight => {
            let (a, b, mid) = l.poles();
            let h = 2.5 * l.k.sqrt();
            for (i, p) in [a, b].into_iter().enumerate() {
                spawn(commands, i, Cylinder::new(0.06 * l.k, h).into(), glow(mats, Color::srgb(1.0, 0.45, 0.2)), Transform::from_translation(p + Vec3::Y * h * 0.5));
            }
            // a line on the ground through the middle
            spawn(commands, 2, Cuboid::new(0.05, 0.01, 1.0).into(), glow(mats, Color::WHITE), Transform::from_translation(mid + Vec3::Y * 0.02).with_rotation(Quat::from_rotation_arc(Vec3::Z, l.right)).with_scale(Vec3::new(1.0, 1.0, (b - a).length())));
        }
        Kind::Flip => {
            let h = 2.0 * l.k.sqrt();
            spawn(commands, 0, Torus::new(1.5 * l.k, 1.55 * l.k).into(), glow(mats, Color::srgb(0.8, 0.4, 1.0)), Transform::from_translation(l.spawn + Vec3::Y * h));
        }
        Kind::Land => {
            let (c, r) = l.pad();
            spawn(commands, 0, Cylinder::new(r, 0.02).into(), glow(mats, Color::srgb(0.3, 1.0, 0.5)), Transform::from_translation(c + Vec3::Y * 0.015));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Sticks;
    use crate::quad::{step, PHYSICS_HZ};
    use crate::world::Colliders;

    /// Fly the whoop's physics with a simple autopilot and check each lesson passes, and that
    /// sitting on the ground passes none of them.
    struct Sim {
        cfg: Config,
        q: QuadState,
        floor: Colliders,
        l: Layout,
    }

    impl Sim {
        fn new() -> Self {
            let cfg = Config::default();
            let floor = Colliders(vec![crate::geom::Solid::from_aabb(Vec3::new(-50.0, -0.1, -50.0), Vec3::new(50.0, 0.0, 50.0))], None);
            let mut q = QuadState { pos: Vec3::new(0.0, cfg.quad.radius + 0.001, 0.0), ..default() };
            // arm on the ground, throttle down (switch off first, like a pilot would)
            for arm in [false, true] {
                for _ in 0..10 {
                    step(&mut q, &cfg, &Sticks { arm_switch: arm, angle_mode: true, ..default() }, &floor, &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
                }
            }
            assert!(q.armed);
            Self { cfg, q, floor, l: Layout::new(Vec3::ZERO, 0.0, 1.0) }
        }
        /// Fly towards `target` (angle mode, a P controller on position) for `secs`, checking.
        fn fly(&mut self, c: &mut Check, kind: Kind, target: Vec3, yaw_rate: f32, secs: f32) {
            let dt = 1.0 / PHYSICS_HZ as f32;
            for _ in 0..(secs / dt) as usize {
                let e = target - self.q.pos;
                let v = self.q.vel;
                let (yaw, _, _) = self.q.rot.to_euler(EulerRot::YXZ);
                let (f, r) = (Vec3::new(-yaw.sin(), 0.0, -yaw.cos()), Vec3::new(yaw.cos(), 0.0, -yaw.sin()));
                let want = e * 1.2 - v * 1.0;
                let s = Sticks {
                    arm_switch: true,
                    angle_mode: true,
                    throttle: (0.37 + (e.y * 0.6 - v.y * 0.35)).clamp(0.0, 1.0),
                    pitch: (want.dot(f) * 0.35).clamp(-0.6, 0.6),
                    roll: (want.dot(r) * 0.35).clamp(-0.6, 0.6),
                    yaw: yaw_rate,
                    ..default()
                };
                step(&mut self.q, &self.cfg, &s, &self.floor, &crate::air::Air::calm(), dt);
                c.update(kind, &self.l, &self.q, 0.0, dt);
            }
        }
    }

    #[test]
    fn lessons_pass_when_flown_and_not_otherwise() {
        // hover
        let (mut s, mut c) = (Sim::new(), Check::default());
        let (ball, _) = s.l.ball();
        s.fly(&mut c, Kind::Hover, ball, 0.0, 16.0);
        println!("hover: {:?} ({})", c.passed, c.hint);
        assert!(c.passed.is_some());
        // yaw: spin right then left in the ball
        let (mut s, mut c) = (Sim::new(), Check::default());
        s.fly(&mut c, Kind::Yaw, ball, 0.0, 4.0);
        s.fly(&mut c, Kind::Yaw, ball, 0.6, 5.0);
        s.fly(&mut c, Kind::Yaw, ball, -0.6, 5.0);
        println!("yaw: {:?} ({})", c.passed, c.hint);
        assert!(c.passed.is_some());
        // the box
        let (mut s, mut c) = (Sim::new(), Check::default());
        for p in s.l.corners() {
            s.fly(&mut c, Kind::Box, p, 0.0, 6.0);
        }
        println!("box: {:?} ({})", c.passed, c.hint);
        assert!(c.passed.is_some());
        // the gate, out and back
        let (mut s, mut c) = (Sim::new(), Check::default());
        let (g, _) = s.l.gate();
        s.fly(&mut c, Kind::Gate, g - s.l.fwd * 2.0, 0.0, 5.0);
        s.fly(&mut c, Kind::Gate, g + s.l.fwd * 2.0, 0.0, 5.0);
        s.fly(&mut c, Kind::Gate, g - s.l.fwd * 2.0, 0.0, 6.0);
        println!("gate: {:?} ({})", c.passed, c.hint);
        assert!(c.passed.is_some());
        // a figure eight
        let (mut s, mut c) = (Sim::new(), Check::default());
        let (a, b, mid) = s.l.poles();
        let (f, r, up) = (s.l.fwd, s.l.right, Vec3::Y * 1.2);
        for p in [mid - f * 2.0, mid + f * 1.5, b + f * 1.2, b + r * 1.2, b - f * 1.2, mid + f * 1.5, a + f * 1.2, a - r * 1.2, a - f * 1.2, mid + f * 1.5] {
            s.fly(&mut c, Kind::Eight, p + up, 0.0, 5.0);
        }
        println!("eight: {:?} ({}) step {}", c.passed, c.hint, c.step);
        assert!(c.passed.is_some());
        // land on the pad
        let (mut s, mut c) = (Sim::new(), Check::default());
        let (pad, _) = s.l.pad();
        s.fly(&mut c, Kind::Land, pad + Vec3::Y, 0.0, 6.0);
        s.fly(&mut c, Kind::Land, pad - Vec3::Y * 0.2, 0.0, 6.0);
        // disarm
        for _ in 0..500 {
            step(&mut s.q, &s.cfg, &Sticks::default(), &s.floor, &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
            c.update(Kind::Land, &s.l, &s.q, 0.0, 1.0 / PHYSICS_HZ as f32);
        }
        println!("land: {:?} ({})", c.passed, c.hint);
        assert!(c.passed.is_some());
        // sitting on the launch passes nothing
        for lesson in &LESSONS {
            let (mut s, mut c) = (Sim::new(), Check::default());
            s.fly(&mut c, lesson.kind, Vec3::ZERO, 0.0, 3.0);
            assert!(c.passed.is_none(), "{} passed on the ground", lesson.title);
        }
    }

    #[test]
    fn a_flip_counts() {
        let (mut s, mut c) = (Sim::new(), Check::default());
        s.fly(&mut c, Kind::Flip, Vec3::Y * 4.0, 0.0, 5.0);
        // acro, full roll for a moment, then let angle mode catch it
        let dt = 1.0 / PHYSICS_HZ as f32;
        for k in 0..(1.2 / dt) as usize {
            let roll = if (k as f32) * dt < 0.55 { 1.0 } else { 0.0 };
            let st = Sticks { arm_switch: true, angle_mode: roll == 0.0, throttle: 0.5, roll, ..default() };
            step(&mut s.q, &s.cfg, &st, &s.floor, &crate::air::Air::calm(), dt);
            c.update(Kind::Flip, &s.l, &s.q, 0.0, dt);
        }
        s.fly(&mut c, Kind::Flip, s.q.pos, 0.0, 2.0);
        println!("flip: {:?} ({})", c.passed, c.hint);
        assert!(c.passed.is_some());
    }
}
