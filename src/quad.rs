//! Whoop flight model, run at a fixed 500 Hz.
//!
//! The flight controller is modelled as a rate loop: body angular velocity chases the
//! Betaflight "Actual" rate target with a first-order lag. Thrust comes from four lagged
//! motors (treated collectively), scaled by battery voltage sag, duct inflow and ground effect.
//! Drag is anisotropic in the body frame (a whoop falls flat much slower than it slices forward).

use crate::config::{throttle_curve, Config};
use crate::input::{KeyboardState, Sticks};
use crate::world::{Colliders, Course, MapInfo};
use bevy::prelude::*;

const GRAVITY: f32 = 9.81;
pub const PHYSICS_HZ: f64 = 500.0;

#[derive(Component)]
pub struct Quad;

#[derive(Resource, Debug, Clone)]
pub struct QuadState {
    pub pos: Vec3,
    pub prev_pos: Vec3,
    pub vel: Vec3,
    pub rot: Quat,
    /// Body-frame angular velocity (rad/s): x = pitch-up, y = yaw-left, z = roll-left.
    pub omega: Vec3,
    /// Lagged output of each motor 0..1: [front-right, front-left, rear-right, rear-left].
    pub motors: [f32; 4],
    /// Average motor output (for OSD / sound / battery).
    pub motor: f32,
    /// Rate-PID integrator and previous gyro reading (body axes).
    pub(crate) pid_i: Vec3,
    pub(crate) prev_omega: Vec3,
    pub armed: bool,
    /// Turtle mode ("crash flip"): props reversed to flip the quad back over.
    pub turtle: bool,
    /// Last arm attempt was refused because the quad was tilted too far (BF small_angle).
    pub arm_refused_angle: bool,
    /// Arming is refused until the switch is cycled with throttle low.
    pub arm_blocked: bool,
    pub voltage: f32,
    /// Battery current draw (A).
    pub current: f32,
    pub mah_used: f32,
    pub flight_time: f32,
    pub last_impact: f32,
    pub crashes: u32,
    /// Prop condition 0..1 per motor (crash damage): chipped props lose thrust and shake, under
    /// 0.3 one is broken and gives nothing.
    pub props: [f32; 4],
    /// Current propwash intensity 0..1 (for the OSD / debugging).
    pub propwash: f32,
    /// Band-pass filter state per body axis (low, band) shaping the wash turbulence.
    pub(crate) wash_filter: [[f32; 2]; 3],
    pub(crate) rng: u32,
    /// Fixed wing: control surfaces [aileron, elevator, rudder] -1..1, airspeed (m/s), the air's
    /// own movement (gusts), and whether the plane is still in your hand waiting to be thrown.
    pub surfaces: Vec3,
    pub airspeed: f32,
    pub gust: Vec3,
    pub held: bool,
    /// Seconds since the hand launch while launch mode is still holding the climb (< 0 = off).
    pub launch: f32,
    /// The mean air movement here (wind, thermals, ridge lift; m/s), and the air sampler.
    pub wind: Vec3,
    pub(crate) air: crate::air::Probe,
}

impl QuadState {
    /// Fresh quad sitting on the floor at the map's spawn point (a plane: in your hand, ready
    /// to throw).
    pub fn at_spawn(map: &MapInfo, cfg: &crate::config::QuadConfig) -> Self {
        let yaw = Quat::from_rotation_y(map.spawn_yaw.to_radians());
        if cfg.wing.is_some() {
            let pos = map.spawn + Vec3::Y * 1.6;
            return Self { pos, prev_pos: pos, rot: yaw * Quat::from_rotation_x(8f32.to_radians()), held: true, ..default() };
        }
        let pos = map.spawn + Vec3::Y * (cfg.radius + 0.001);
        Self { pos, prev_pos: pos, rot: yaw, ..default() }
    }
}

impl Default for QuadState {
    fn default() -> Self {
        let pos = Vec3::new(0.0, 0.046, 0.0);
        Self {
            pos,
            prev_pos: pos,
            vel: Vec3::ZERO,
            rot: Quat::IDENTITY,
            omega: Vec3::ZERO,
            motors: [0.0; 4],
            motor: 0.0,
            pid_i: Vec3::ZERO,
            prev_omega: Vec3::ZERO,
            armed: false,
            turtle: false,
            arm_refused_angle: false,
            arm_blocked: true,
            voltage: 4.35,
            current: 0.0,
            mah_used: 0.0,
            flight_time: 0.0,
            last_impact: 0.0,
            crashes: 0,
            props: [1.0; 4],
            propwash: 0.0,
            wash_filter: [[0.0; 2]; 3],
            rng: 0x9E37_79B9,
            surfaces: Vec3::ZERO,
            airspeed: 0.0,
            gust: Vec3::ZERO,
            held: false,
            launch: -1.0,
            wind: Vec3::ZERO,
            air: crate::air::Probe::default(),
        }
    }
}

#[derive(Resource, Default, Debug)]
pub struct RaceState {
    pub next_gate: usize,
    pub lap_start: Option<f64>,
    pub last_lap: Option<f32>,
    pub best_lap: Option<f32>,
    pub laps: u32,
    pub sim_time: f64,
    /// The last gate flown through in order, and when (for split times).
    pub last_gate: Option<(usize, f64)>,
    /// When a gate was flown through out of order (the one that should have been next was missed).
    pub missed: Option<f64>,
    /// A race countdown is on: the motors stay at idle.
    pub hold: bool,
    /// Counters that tell the race what happened: R (or a new map), and respawns.
    pub resets: u32,
    pub respawns: u32,
}

/// Where the quad has been lately, for respawning a moment back (see `respawn_point`).
#[derive(Resource, Default, Debug)]
pub struct Trail {
    /// (sim time, position, yaw, speed), a few a second while flying clear of everything.
    points: std::collections::VecDeque<(f64, Vec3, f32, f32)>,
    last_hit: f64,
    next: f64,
}

const TRAIL_SECS: f64 = 20.0;

impl Trail {
    fn record(&mut self, now: f64, q: &QuadState) {
        if q.last_impact > 0.0 {
            self.last_hit = now;
        }
        if now < self.next {
            return;
        }
        self.next = now + 0.25;
        // only spots in clear air are worth coming back to
        if q.armed && !q.held && !q.turtle && now - self.last_hit > 1.0 && q.vel.length() > 0.5 {
            let (yaw, _, _) = q.rot.to_euler(EulerRot::YXZ);
            self.points.push_back((now, q.pos, yaw, q.vel.length()));
        }
        while self.points.front().is_some_and(|p| now - p.0 > TRAIL_SECS) {
            self.points.pop_front();
        }
    }

    /// A spot about two seconds back, and at least a second before the last crash.
    /// Pressing it again goes further back.
    fn respawn_point(&mut self, now: f64) -> Option<(Vec3, f32, f32)> {
        let before = (now - 2.0).min(if now - self.last_hit < 5.0 { self.last_hit - 1.0 } else { f64::MAX });
        let &(t, pos, yaw, speed) = self.points.iter().rev().find(|p| p.0 <= before)?;
        self.points.retain(|p| p.0 < t);
        self.next = now + 1.0;
        Some((pos, yaw, speed))
    }
}

pub struct QuadPlugin;

impl Plugin for QuadPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Time::<Fixed>::from_hz(PHYSICS_HZ))
            .init_resource::<QuadState>()
            .init_resource::<RaceState>()
            .init_resource::<Trail>()
            .add_systems(Update, spawn_quad)
            .add_systems(FixedUpdate, (step_physics, race_gates).chain().run_if(in_state(crate::menu::AppState::Flying)).run_if(not(resource_exists::<crate::bench::Bench>)))
            .add_systems(Update, (handle_reset, sync_transform, highlight_next_gate, crate::drones::animate_surfaces));
    }
}

/// The quad's 3D model (seen in line-of-sight view), rebuilt when you switch drones.
fn spawn_quad(
    mut commands: Commands,
    cfg: Res<Config>,
    mut built: Local<Option<String>>,
    old: Query<Entity, With<Quad>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
) {
    // (the custom build's model depends on its frame)
    let key = format!("{}:{}", cfg.drone, cfg.build.frame);
    if built.as_deref() == Some(key.as_str()) {
        return;
    }
    *built = Some(key);
    for e in &old {
        commands.entity(e).despawn();
    }
    commands
        .spawn((Quad, Transform::default(), Visibility::Hidden))
        .with_children(|p| crate::drones::spawn_model(&cfg.drone, &cfg.build, p, &mut meshes, &mut mats, false));
}

/// Integrate one physics tick.
fn step_physics(
    time: Res<Time>,
    cfg: Res<Config>,
    sticks: Res<Sticks>,
    colliders: Res<Colliders>,
    air: Res<crate::air::Air>,
    race: Res<RaceState>,
    mut q: ResMut<QuadState>,
) {
    let mut sticks = *sticks;
    if race.hold {
        sticks = Sticks { throttle: 0.0, roll: 0.0, pitch: 0.0, yaw: 0.0, ..sticks };
    }
    step(&mut q, &cfg, &sticks, &colliders, &air, time.delta_secs());
}

/// Pure physics tick, separated from the ECS so it can be unit-tested.
pub fn step(q: &mut QuadState, cfg: &Config, sticks: &Sticks, colliders: &Colliders, air: &crate::air::Air, dt: f32) {
    if let Some(w) = &cfg.quad.wing {
        return crate::plane::step(q, cfg, w, sticks, colliders, air, dt);
    }
    let calm = crate::air::Air::default();
    crate::air::update(q, if cfg.wind { air } else { &calm }, 0.0, dt);
    // velocity through the air (what the props and the frame feel)
    let rel = q.vel - q.wind - q.gust;
    let qc = &cfg.quad;
    let rc = &cfg.rates;
    q.prev_pos = q.pos;

    // --- Arming (Betaflight-style) ---
    // Needs low throttle when the switch flips on, and refuses beyond small_angle unless the
    // turtle (crash flip) switch is on, in which case it arms into turtle mode.
    let up_now = q.rot * Vec3::Y;
    if !sticks.arm_switch {
        q.armed = false;
        q.turtle = false;
        q.arm_blocked = false;
        q.arm_refused_angle = false;
    } else if !q.armed && !q.arm_blocked {
        let tilted = up_now.y < qc.small_angle.to_radians().cos();
        if sticks.throttle >= 0.05 {
            q.arm_blocked = true;
        } else if tilted && !sticks.turtle_switch {
            q.arm_blocked = true;
            q.arm_refused_angle = true;
        } else {
            q.armed = true;
            q.turtle = tilted && sticks.turtle_switch;
            q.pid_i = Vec3::ZERO;
        }
    }
    // Flipped back over: the crash flip ends and the quad disarms (cycle arm to fly), like BF.
    if q.turtle && up_now.y > 0.7 {
        q.turtle = false;
        q.armed = false;
        q.arm_blocked = true;
    }

    // --- Rate targets ---
    let deg = |i: usize, s: f32| rc.rate(i, s).to_radians();
    // Rates are expressed as roll-right / pitch-nose-down / yaw-right (rad/s), then mapped to
    // body axes. Bevy: forward = -Z, up = +Y, right = +X.
    let (roll_rate, pitch_rate) = if sticks.angle_mode {
        let (roll, pitch) = attitude(q.rot);
        let ac = &cfg.angle;
        let limit = ac.limit.to_radians();
        let cap = ac.max_rate.to_radians();
        (
            ((sticks.roll * limit - roll) * ac.strength).clamp(-cap, cap),
            ((sticks.pitch * limit - pitch) * ac.strength).clamp(-cap, cap),
        )
    } else {
        (deg(0, sticks.roll), deg(1, sticks.pitch))
    };
    let target = Vec3::new(-pitch_rate, -deg(2, sticks.yaw), -roll_rate);

    // --- Flight controller: rate PID (D on gyro) → quad-X mixer with airmode ---
    // Body axes: x = pitch (nose up +), y = yaw (left +), z = roll (left +). Config is [roll, pitch, yaw].
    let axes = |v: [f32; 3]| Vec3::new(v[1], v[2], v[0]);
    let mut cmd = [0.0f32; 4];
    if q.armed && !q.turtle {
        let (kp, ki, kd) = (axes(qc.pid_p), axes(qc.pid_i), axes(qc.pid_d));
        let err = target - q.omega;
        let i_limit = Vec3::splat(0.3) / ki.max(Vec3::splat(1e-6));
        q.pid_i = (q.pid_i + err * dt).clamp(-i_limit, i_limit);
        let gyro_rate = (q.omega - q.prev_omega) / dt;
        let u = kp * err + ki * q.pid_i - kd * gyro_rate;
        let t = throttle_curve(sticks.throttle, rc.throttle_mid, rc.throttle_expo) * rc.throttle_limit.clamp(0.1, 1.0);
        cmd = mix(t, u);
    } else if q.turtle {
        // Crash flip: spin the motors on the side the stick points to, in reverse.
        for (i, m) in MOTORS.iter().enumerate() {
            cmd[i] = (m.roll * sticks.roll + m.pitch * sticks.pitch).clamp(0.0, 1.0);
        }
    }
    q.prev_omega = q.omega;

    // --- Motors: each spins up/down with its own lag ---
    let a_motor = 1.0 - (-dt / qc.motor_tau).exp();
    for i in 0..4 {
        let want = if !q.armed {
            0.0
        } else if q.turtle {
            cmd[i] * qc.turtle_power
        } else {
            qc.motor_idle + cmd[i] * (1.0 - qc.motor_idle)
        };
        q.motors[i] += (want - q.motors[i]) * a_motor;
    }
    q.motor = q.motors.iter().sum::<f32>() / 4.0;

    // --- Battery: open-circuit voltage falls with charge used, sags with current ---
    let current: f32 = q.motors.iter().map(|m| qc.max_current * 0.25 * m.max(0.0).powf(1.5)).sum();
    q.current = current;
    q.mah_used += current * dt / 3.6;
    let soc = if cfg.infinite_battery { 1.0 } else { (1.0 - q.mah_used / qc.battery_mah).clamp(0.0, 1.0) };
    // LiHV-ish curve: 4.35 V full, flat middle, knee below 10%.
    let knee = if soc < 0.1 { (0.1 - soc) * 4.0 } else { 0.0 };
    let ocv = 3.3 + 1.05 * soc - knee;
    q.voltage = (ocv - current * qc.internal_resistance / qc.cells.max(1) as f32).max(2.8);
    let volt_scale = (q.voltage / 4.2).powi(2);

    // --- Aerodynamic thrust modifiers ---
    let up = q.rot * Vec3::Y;
    let inflow = rel.dot(up);
    let inflow_scale = (1.0 - inflow / qc.inflow_max).clamp(0.2, 1.3);
    let height = q.pos.y - qc.radius;
    let ground_effect = if height < 0.12 { 1.0 + 0.2 * (1.0 - height / 0.12).max(0.0) * up.y.max(0.0) } else { 1.0 };
    // Propwash: descending along the thrust axis puts the props in their own turbulent wake
    // (worst around the induced velocity: vortex ring state). Edgewise speed carries them into clean air.
    let descent = (-inflow / qc.induced_velocity.max(0.1)).max(0.0);
    let vrs = descent * descent * (2.0 * (1.0 - descent)).exp();
    let edgewise = (rel - up * inflow).length();
    let clean_air = (-edgewise / 5.0).exp();
    let loaded = (0.2 + q.motor).min(1.0); // wobble needs the props to be working
    q.propwash = if q.armed && !q.turtle { (vrs * clean_air * loaded * qc.propwash).min(1.5) } else { 0.0 };
    let wash_thrust_loss = 1.0 - 0.25 * (vrs * clean_air * qc.propwash).min(1.0);
    let scale = volt_scale * inflow_scale * ground_effect * wash_thrust_loss;

    // --- Per-motor thrust → total force and body torques ---
    let direction = if q.turtle { -1.0 } else { 1.0 }; // reversed props push the other way
    let mut thrust = 0.0;
    let mut torque = Vec3::ZERO;
    for (i, m) in MOTORS.iter().enumerate() {
        let t = direction * qc.max_thrust * 0.25 * q.motors[i].max(0.0).powf(qc.thrust_exponent) * scale * prop_efficiency(q.props[i]);
        thrust += t;
        let (x, z) = (m.roll * qc.arm_length, -m.pitch * qc.arm_length);
        // r × F with F along body +Y: (-z·T, 0, x·T), plus the prop's reaction torque around yaw.
        torque += Vec3::new(-z * t, m.spin * qc.yaw_torque * t, x * t);
    }
    torque -= q.omega * qc.rot_damping;

    let v_body = q.rot.inverse() * rel;
    let dq = Vec3::from(qc.drag_quad);
    let dl = Vec3::from(qc.drag_lin);
    let drag_body = -(dq * v_body.abs() * v_body + dl * v_body);
    let force = up * thrust + q.rot * drag_body - Vec3::Y * GRAVITY * qc.mass;

    let acc = force / qc.mass;
    q.vel += acc * dt;
    let v = q.vel;
    q.pos += v * dt;

    let inertia = axes(qc.inertia);
    q.omega += torque / inertia * dt;
    if !q.armed {
        // Props stopped: extra air damping on rotation.
        let w = q.omega;
        q.omega = w * (1.0 - 3.0 * dt).max(0.0);
    }

    // Turbulence torque: white noise → resonant band-pass (state-variable filter) per axis, so the
    // disturbance sits around propwash_hz like the real 15-30 Hz wobble. The rate loop then fights it.
    if q.propwash > 1e-3 {
        let f = 2.0 * (std::f32::consts::PI * qc.propwash_hz * dt).sin().min(0.9);
        let damping = 0.7;
        // angular acceleration amplitude (rad/s²) per axis [pitch, yaw, roll]
        let gain = [1300.0, 400.0, 1300.0];
        let mut kick = Vec3::ZERO;
        for axis in 0..3 {
            let noise = next_noise(&mut q.rng);
            let [low, band] = q.wash_filter[axis];
            let low = low + f * band;
            let high = noise - low - damping * band;
            let band = band + f * high;
            q.wash_filter[axis] = [low, band];
            kick[axis] = band * gain[axis] * q.propwash;
        }
        q.omega += kick * dt;
    }

    // A chipped prop is out of balance: a buzz the gyro sees and the PID can't quite cancel.
    let shake: f32 = q.props.iter().zip(q.motors).map(|(h, m)| if *h < 0.3 { 0.0 } else { (1.0 - h) * m.max(0.0) }).sum();
    if shake > 1e-3 && q.armed {
        let k = Vec3::new(next_noise(&mut q.rng), next_noise(&mut q.rng) * 0.3, next_noise(&mut q.rng));
        q.omega += k * shake * 900.0 * dt;
    }

    // --- Orientation ---
    let w = q.omega;
    let angle = w.length() * dt;
    if angle > 0.0 {
        let r = q.rot;
        q.rot = (r * Quat::from_axis_angle(w / w.length(), angle)).normalize();
    }

    // --- Collisions: sphere vs map solids ---
    let mut hit_speed: f32 = 0.0;
    let mut on_ground = false;
    let contacts: Vec<(Vec3, f32)> = colliders.contacts(q.pos, qc.radius).collect();
    let mut hit_normal = Vec3::Y;
    for (normal, depth) in contacts {
        q.pos += normal * depth;
        on_ground |= normal.y > 0.7;
        let vn = q.vel.dot(normal);
        if vn < 0.0 {
            if -vn > hit_speed {
                hit_speed = -vn;
                hit_normal = normal;
            }
            let tangential = q.vel - normal * vn;
            // Bounce + friction; resting contact (slow) just stops.
            let bounce = if -vn > 0.4 { -vn * qc.restitution } else { 0.0 };
            let friction = if normal.y > 0.7 && !q.armed { 0.0 } else { 0.85 };
            q.vel = tangential * friction + normal * bounce;
        }
    }
    if hit_speed > 2.5 {
        // Hard hit: knock the attitude around a bit like a real prop strike.
        let kick = Vec3::new(hit_speed * 1.7, hit_speed * 0.9, -hit_speed * 1.3);
        q.omega += kick;
        q.crashes += 1;
        q.last_impact = hit_speed;
    }
    if cfg.crash_damage {
        damage_props(q, qc, hit_speed, hit_normal);
    }

    // Resting disarmed on the floor: settle level-ish so you can re-arm.
    if !q.armed && on_ground && q.vel.length() < 0.05 {
        let (yaw, _, _) = q.rot.to_euler(EulerRot::YXZ);
        let r = q.rot;
        q.rot = r.slerp(Quat::from_rotation_y(yaw), (dt * 4.0).min(1.0));
        q.omega = Vec3::ZERO;
    }

    if q.armed {
        q.flight_time += dt;
    }
}

/// Thrust a prop in this condition gives, as a share of a good one.
pub fn prop_efficiency(health: f32) -> f32 {
    if health < 0.3 { 0.0 } else { health.min(1.0) }
}

/// Crash damage: a hit faster than the airframe shrugs off (ducts take a lot more) chips the props
/// on the side that hit, and all of them when it lands on its back. Gentle bumps do nothing.
fn damage_props(q: &mut QuadState, qc: &crate::config::QuadConfig, hit_speed: f32, normal: Vec3) {
    let safe = if qc.ducted { 7.0 } else { 4.0 };
    if hit_speed <= safe {
        return;
    }
    let hard = (hit_speed - safe) / safe;
    let into = -normal;
    let top = (q.rot * Vec3::Y).dot(into).max(0.0);
    for (i, m) in MOTORS.iter().enumerate() {
        let arm = (q.rot * Vec3::new(m.roll, 0.0, -m.pitch)).normalize();
        let exposure = arm.dot(into).max(0.0) * 0.9 + top * 0.6;
        q.props[i] = (q.props[i] - exposure * hard).max(0.0);
    }
}

/// Quad-X motor layout: roll/pitch factors (+1 = right / front) and prop spin direction.
pub struct MotorPos {
    pub roll: f32,
    pub pitch: f32,
    pub spin: f32,
}

/// [front-right, front-left, rear-right, rear-left]
pub const MOTORS: [MotorPos; 4] = [
    MotorPos { roll: 1.0, pitch: 1.0, spin: 1.0 },
    MotorPos { roll: -1.0, pitch: 1.0, spin: -1.0 },
    MotorPos { roll: 1.0, pitch: -1.0, spin: -1.0 },
    MotorPos { roll: -1.0, pitch: -1.0, spin: 1.0 },
];

/// Betaflight-style mixer with airmode: torque demand u (x = pitch-up, y = yaw-left, z = roll-left)
/// plus throttle → motor outputs in 0..1. If the mix needs more than the full range it is scaled
/// down; then throttle is shifted so no motor leaves 0..1 (airmode keeps authority at zero
/// throttle and gives up throttle - not attitude - at full throttle).
pub fn mix(throttle: f32, u: Vec3) -> [f32; 4] {
    let mut m = [0.0f32; 4];
    for (i, p) in MOTORS.iter().enumerate() {
        // pitch-up → front motors, roll-left → right motors, yaw → by spin direction
        m[i] = 0.5 * (p.pitch * u.x + p.roll * u.z + p.spin * u.y);
    }
    let (mut lo, mut hi) = (m.iter().cloned().fold(f32::MAX, f32::min), m.iter().cloned().fold(f32::MIN, f32::max));
    let range = hi - lo;
    if range > 1.0 {
        for v in &mut m {
            *v /= range;
        }
        lo /= range;
        hi /= range;
    }
    let t = throttle.max(-lo).min(1.0 - hi);
    m.map(|v| (t + v).clamp(0.0, 1.0))
}

/// Uniform noise in -1..1 (xorshift32), deterministic so tests are reproducible.
pub(crate) fn next_noise(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

/// Roll-right and pitch-nose-down angles (rad) relative to the horizon, full ±180° range,
/// so self-levelling also recovers from upside down.
pub fn attitude(rot: Quat) -> (f32, f32) {
    let up = rot * Vec3::Y;
    let right = rot * Vec3::X;
    let fwd = rot * Vec3::NEG_Z;
    ((-right.y).atan2(up.y), (-fwd.y).atan2(up.y))
}

fn race_gates(time: Res<Time>, course: Option<Res<Course>>, mut q: ResMut<QuadState>, mut race: ResMut<RaceState>, mut trail: ResMut<Trail>) {
    race.sim_time += time.delta_secs_f64();
    trail.record(race.sim_time, &q);
    if q.last_impact > 0.0 {
        q.last_impact = 0.0;
    }
    let Some(course) = course else { return };
    if course.gates.is_empty() {
        return;
    }
    let now = race.sim_time;
    let g = &course.gates[race.next_gate];
    if !g.crossed(q.prev_pos, q.pos) {
        if course.gates.iter().enumerate().any(|(i, g)| i != race.next_gate && g.crossed(q.prev_pos, q.pos)) {
            race.missed = Some(now);
        }
        return;
    }
    race.last_gate = Some((race.next_gate, now));
    if race.next_gate == 0 {
        if let Some(start) = race.lap_start {
            let lap = (now - start) as f32;
            race.last_lap = Some(lap);
            race.best_lap = Some(race.best_lap.map_or(lap, |b| b.min(lap)));
            race.laps += 1;
        }
        race.lap_start = Some(now);
    }
    race.next_gate = (race.next_gate + 1) % course.gates.len();
}

fn handle_reset(
    cfg: Res<Config>,
    sticks: Res<Sticks>,
    map: Res<MapInfo>,
    mut q: ResMut<QuadState>,
    mut race: ResMut<RaceState>,
    mut kb: ResMut<KeyboardState>,
    mut trail: ResMut<Trail>,
    offset: Option<Res<crate::net::SpawnOffset>>,
) {
    if map.is_changed() {
        *trail = Trail::default();
    }
    // Backspace / a tap of the reset button: back a moment, in the air and still armed, with
    // fresh props. The lap in progress no longer counts.
    let point = if sticks.respawn && !map.is_changed() { trail.respawn_point(race.sim_time) } else { None };
    if let Some((pos, yaw, speed)) = point {
        let rot = Quat::from_rotation_y(yaw);
        let plane = cfg.quad.wing.is_some();
        // a plane comes back flying at its speed then (cruise at least), a quad hovering still
        let vel = if plane { rot * Vec3::NEG_Z * speed.max(15.0) } else { Vec3::ZERO };
        let keep = QuadState { crashes: q.crashes, mah_used: q.mah_used, flight_time: q.flight_time, ..default() };
        *q = QuadState { pos, prev_pos: pos, rot, vel, armed: sticks.arm_switch, arm_blocked: !sticks.arm_switch, ..keep };
        if plane {
            q.airspeed = vel.length();
        }
        race.lap_start = None;
        race.respawns += 1;
        return;
    }
    // R, a new map, falling off the edge of an outdoor map, or nowhere to respawn yet.
    if sticks.reset || sticks.respawn || map.is_changed() || q.pos.y < -20.0 {
        let crashes = if map.is_changed() { 0 } else { q.crashes };
        *q = QuadState { crashes, ..QuadState::at_spawn(&map, &cfg.quad) };
        // in multiplayer, joining pilots line up beside the launch
        if let Some(o) = offset.filter(|o| o.0 != 0.0) {
            let right = Quat::from_rotation_y(map.spawn_yaw.to_radians()) * Vec3::X;
            q.pos += right * o.0 * (cfg.quad.radius * 8.0).max(0.4);
            q.prev_pos = q.pos;
        }
        race.next_gate = 0;
        race.lap_start = None;
        race.resets += 1;
        kb.armed = false;
        kb.throttle = 0.0;
    }
}

fn sync_transform(q: Res<QuadState>, mut t: Query<&mut Transform, With<Quad>>) {
    if let Ok(mut t) = t.single_mut() {
        t.translation = q.pos;
        t.rotation = q.rot;
    }
}

fn highlight_next_gate(
    race: Res<RaceState>,
    course: Option<Res<Course>>,
    mut bars: Query<(&crate::world::GateBar, &mut MeshMaterial3d<StandardMaterial>)>,
) {
    let Some(course) = course else { return };
    if !race.is_changed() && !course.is_added() {
        return;
    }
    for (bar, mut mat) in &mut bars {
        let want = if bar.0 == race.next_gate { &course.next_mat } else { &course.idle_mat };
        if mat.0 != *want {
            mat.0 = want.clone();
        }
    }
}

/// Test helpers other modules' tests use.
#[cfg(test)]
pub(crate) mod tests_support {
    /// Full roll from a hover: (ms to 90% of `target` deg/s, overshoot %).
    pub fn step_response(cfg: &crate::config::Config, target: f32) -> (f32, f32) {
        super::tests::step_response(cfg, crate::input::Sticks { roll: 1.0, throttle: 0.4, ..Default::default() }, 2, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Solid;

    fn sim(cfg: &Config, q: &mut QuadState, sticks: Sticks, secs: f32) {
        let walls = Colliders(vec![], None);
        for _ in 0..(secs * PHYSICS_HZ as f32) as usize {
            step(q, cfg, &sticks, &walls, &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
        }
    }

    fn armed(cfg: &Config) -> QuadState {
        let mut q = QuadState::default();
        q.pos.y = 1.0;
        let mut s = Sticks { arm_switch: false, ..default() };
        sim(cfg, &mut q, s, 0.01);
        s.arm_switch = true;
        sim(cfg, &mut q, s, 0.01);
        assert!(q.armed);
        q
    }

    /// Fly level into a wall at `speed` (m/s) and return the props afterwards.
    fn hit_wall(cfg: &Config, speed: f32) -> [f32; 4] {
        let wall = Colliders(vec![Solid::from_aabb(Vec3::new(-5.0, -5.0, -1.2), Vec3::new(5.0, 5.0, -1.0))], None);
        let mut q = armed(cfg);
        q.pos = Vec3::new(0.0, 1.0, 0.0);
        q.vel = Vec3::new(0.0, 0.0, -speed);
        let s = Sticks { arm_switch: true, angle_mode: true, throttle: 0.35, ..default() };
        for _ in 0..(0.5 * PHYSICS_HZ) as usize {
            step(&mut q, cfg, &s, &wall, &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
        }
        q.props
    }

    #[test]
    fn hard_crashes_break_props_when_damage_is_on() {
        let mut cfg = Config::default(); // the whoop, ducted
        assert_eq!(hit_wall(&cfg, 15.0), [1.0; 4], "damage is off by default");
        cfg.crash_damage = true;
        let bump = hit_wall(&cfg, 5.0);
        let hard = hit_wall(&cfg, 15.0);
        println!("whoop: 5 m/s {bump:.2?}, 15 m/s {hard:.2?}");
        assert_eq!(bump, [1.0; 4], "ducts shrug off a bump");
        // the front props took it, the rear ones are fine
        assert!(hard[0] < 0.8 && hard[1] < 0.8 && hard[2] > 0.9 && hard[3] > 0.9);
        let mut five = cfg.clone();
        five.drone = "5inch".into();
        crate::drones::ensure_consistent(&mut five);
        let five = hit_wall(&five, 25.0);
        println!("5 inch at 25 m/s {five:.2?}");
        assert!(five[0] < 0.3 && five[1] < 0.3, "open props break");
        // a broken prop gives no thrust, a chipped one some
        assert_eq!(prop_efficiency(0.2), 0.0);
        assert!(prop_efficiency(0.7) > 0.6);
    }

    #[test]
    fn respawn_goes_back_before_the_crash_and_further_on_each_press() {
        let mut trail = Trail::default();
        let mut q = QuadState { armed: true, vel: Vec3::new(0.0, 0.0, -5.0), ..default() };
        // fly along -z at 5 m/s for 10 s, crash at t = 10
        for k in 0..=1000 {
            let t = k as f64 * 0.01;
            q.pos = Vec3::new(0.0, 2.0, -5.0 * t as f32);
            q.last_impact = if k == 1000 { 6.0 } else { 0.0 };
            trail.record(t, &q);
        }
        let (a, ..) = trail.respawn_point(10.5).unwrap();
        let (b, ..) = trail.respawn_point(11.0).unwrap();
        println!("respawn at z {:.1}, then {:.1}", a.z, b.z);
        // at least a second before the crash at z = -50, and the next press is further back
        assert!(a.z > -45.5 && a.z < -40.0);
        assert!(b.z > a.z);
    }

    #[test]
    fn infinite_battery_never_runs_down() {
        let mut cfg = Config::default();
        let punch = Sticks { arm_switch: true, angle_mode: true, throttle: 0.9, ..default() };
        let mut q = armed(&cfg);
        q.mah_used = cfg.quad.battery_mah * 0.98; // all but flat
        sim(&cfg, &mut q, punch, 0.2);
        let flat = q.voltage;
        cfg.infinite_battery = true;
        let mut q = armed(&cfg);
        q.mah_used = cfg.quad.battery_mah * 0.98;
        sim(&cfg, &mut q, punch, 0.2);
        let full_sag = q.voltage;
        sim(&cfg, &mut q, Sticks { throttle: 0.0, ..punch }, 0.5);
        println!("punch on a flat pack {flat:.2} V/cell, infinite {full_sag:.2} V/cell, resting {:.2} V/cell, {:.0} mAh counted", q.voltage, q.mah_used);
        assert!(full_sag > flat + 0.4);
        assert!(q.voltage > 4.2);
        assert!(q.mah_used > cfg.quad.battery_mah * 0.98 + 0.5, "the OSD still counts what was used");
    }

    #[test]
    fn wind_off_means_still_air() {
        let def = crate::air::WindDef { speed: 8.0, from: 270.0, thermals: 3.0, ..default() };
        let air = crate::air::Air { field: Some(std::sync::Arc::new(crate::air::AirField { def, ground: None, sea_level: -100.0, cumulus: None })), ..default() };
        let walls = Colliders(vec![], None);
        let hover = Sticks { arm_switch: true, angle_mode: true, throttle: 0.0, ..default() };
        for wind in [true, false] {
            let cfg = Config { wind, ..default() };
            let mut q = armed(&cfg);
            q.pos.y = 30.0;
            for _ in 0..PHYSICS_HZ as usize {
                step(&mut q, &cfg, &hover, &walls, &air, 1.0 / PHYSICS_HZ as f32);
            }
            println!("wind {wind}: air {:.2?} gust {:.2?}", q.wind, q.gust);
            assert_eq!(q.wind.length() > 1.0, wind);
            if !wind {
                assert!(q.gust.length() < 1e-3);
            }
        }
    }

    #[test]
    fn angle_mode_holds_tilt_and_self_levels() {
        let cfg = Config::default();
        let mut q = armed(&cfg);
        let base = Sticks { arm_switch: true, angle_mode: true, throttle: 0.35, ..default() };
        // full right roll + forward pitch → settles at the angle limit, not a continuous flip
        sim(&cfg, &mut q, Sticks { roll: 1.0, pitch: 1.0, ..base }, 1.0);
        let (r, p) = attitude(q.rot);
        println!("angle mode full stick: roll {:.1} pitch {:.1} deg", r.to_degrees(), p.to_degrees());
        assert!((r.to_degrees() - 55.0).abs() < 3.0 && (p.to_degrees() - 55.0).abs() < 3.0);
        // sticks released → level
        sim(&cfg, &mut q, base, 1.0);
        let (r, p) = attitude(q.rot);
        assert!(r.abs().to_degrees() < 1.0 && p.abs().to_degrees() < 1.0);
        // recovers from upside down
        q.rot = Quat::from_rotation_z(3.0);
        q.omega = Vec3::ZERO;
        sim(&cfg, &mut q, base, 1.5);
        let (r, p) = attitude(q.rot);
        println!("after inverted recovery: roll {:.1} pitch {:.1}", r.to_degrees(), p.to_degrees());
        assert!(r.abs().to_degrees() < 2.0 && p.abs().to_degrees() < 2.0);
    }

    /// Fly level for 0.4 s from a given velocity; return RMS roll/pitch rate (deg/s) and peak wash.
    fn wobble(cfg: &Config, vel: Vec3, throttle: f32) -> (f32, f32) {
        let mut q = armed(cfg);
        q.pos.y = 200.0;
        q.vel = vel;
        let s = Sticks { arm_switch: true, throttle, ..default() };
        sim(cfg, &mut q, s, 0.05); // let motors spool
        let (mut sum, mut n, mut peak) = (0.0, 0, 0.0f32);
        for _ in 0..200 {
            step(&mut q, cfg, &s, &Colliders(vec![], None), &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
            let w = q.omega;
            sum += w.x * w.x + w.z * w.z;
            n += 1;
            peak = peak.max(q.propwash);
        }
        ((sum / n as f32).sqrt().to_degrees(), peak)
    }

    #[test]
    fn propwash_only_when_descending_into_wash() {
        let cfg = Config::default();
        let (hover, _) = wobble(&cfg, Vec3::ZERO, 0.34);
        let (climb, _) = wobble(&cfg, Vec3::new(0.0, 3.0, 0.0), 0.6);
        let (forward, _) = wobble(&cfg, Vec3::new(0.0, -1.0, -8.0), 0.6);
        let (dive_pullout, wash) = wobble(&cfg, Vec3::new(0.0, -4.5, 0.0), 0.7);
        println!(
            "rms roll/pitch rate deg/s: hover {hover:.1}, climb {climb:.1}, fast forward {forward:.1}, \
             vertical-descent pullout {dive_pullout:.1} (wash {wash:.2})"
        );
        assert!(hover < dive_pullout * 0.05 && climb < 1.0);
        assert!(forward < dive_pullout * 0.3);
        assert!(dive_pullout > 40.0 && dive_pullout < 200.0);

        let mut off = cfg.clone();
        off.quad.propwash = 0.0;
        assert!(wobble(&off, Vec3::new(0.0, -4.5, 0.0), 0.7).0 < 1.0);
    }

    /// Step response of one axis: (ms to reach 90% of target, overshoot %).
    pub(super) fn step_response(cfg: &Config, sticks: Sticks, axis: usize, target_dps: f32) -> (f32, f32) {
        let mut q = armed(cfg);
        q.pos.y = 50.0;
        let mut s = sticks;
        s.arm_switch = true;
        let (mut t90, mut peak) = (f32::NAN, 0.0f32);
        for k in 0..250 {
            step(&mut q, cfg, &s, &Colliders(vec![], None), &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
            let w = q.omega[axis].abs().to_degrees();
            if t90.is_nan() && w >= 0.9 * target_dps {
                t90 = k as f32 * 2.0;
            }
            peak = peak.max(w);
        }
        (t90, (peak / target_dps - 1.0) * 100.0)
    }

    #[test]
    fn pid_step_response_is_crisp_and_yaw_is_weaker() {
        let cfg = Config::default();
        let base = Sticks { throttle: 0.4, ..default() };
        let (roll_t90, roll_os) = step_response(&cfg, Sticks { roll: 1.0, ..base }, 2, 720.0);
        let (yaw_t90, yaw_os) = step_response(&cfg, Sticks { yaw: 1.0, ..base }, 1, 600.0);
        println!("roll: 90% in {roll_t90} ms, overshoot {roll_os:.0}%   yaw: 90% in {yaw_t90} ms, overshoot {yaw_os:.0}%");
        assert!(roll_t90 < 120.0, "roll too slow");
        assert!(roll_os < 15.0, "roll overshoots");
        assert!(yaw_t90 > roll_t90, "yaw should be slower than roll on a whoop");
        assert!(yaw_os < 25.0);
    }

    #[test]
    #[ignore]
    fn pid_sweep() {
        let base = Sticks { throttle: 0.4, ..default() };
        for p in [0.035, 0.045, 0.06] {
            for i in [0.1, 0.2, 0.35] {
                for d in [0.0009, 0.0015, 0.0022] {
                    let mut cfg = Config::default();
                    cfg.quad.pid_p[0] = p;
                    cfg.quad.pid_i[0] = i;
                    cfg.quad.pid_d[0] = d;
                    let (t, os) = step_response(&cfg, Sticks { roll: 1.0, ..base }, 2, 720.0);
                    // settle: rms error over the last 200 ms of a hover with propwash-free air
                    println!("P {p} I {i} D {d}: t90 {t} ms, overshoot {os:.0}%");
                }
            }
        }
        for p in [0.08, 0.12, 0.18] {
            for i in [0.2, 0.5] {
                let mut cfg = Config::default();
                cfg.quad.pid_p[2] = p;
                cfg.quad.pid_i[2] = i;
                let (t, os) = step_response(&cfg, Sticks { yaw: 1.0, ..base }, 1, 600.0);
                println!("YAW P {p} I {i}: t90 {t} ms, overshoot {os:.0}%");
            }
        }
    }

    #[test]
    fn airmode_mixer_keeps_authority_at_both_ends() {
        let u = Vec3::new(0.0, 0.0, 0.6); // roll-left demand
        for t in [0.0, 1.0] {
            let m = mix(t, u);
            assert!(m.iter().all(|v| (0.0..=1.0).contains(v)));
            // right motors (0, 2) higher than left (1, 3) by the full demanded differential
            assert!((m[0] - m[1] - 0.6).abs() < 1e-5, "{m:?}");
        }
        // at full throttle the mixer gives up throttle, not attitude
        let m = mix(1.0, u);
        assert!(m.iter().sum::<f32>() / 4.0 < 1.0);
    }

    #[test]
    fn turtle_mode_flips_back_over() {
        let cfg = Config::default();
        let floor = Colliders(vec![Solid::from_aabb(Vec3::new(-5.0, -0.1, -5.0), Vec3::new(5.0, 0.0, 5.0))], None);
        let mut q = QuadState::default();
        q.rot = Quat::from_rotation_z(std::f32::consts::PI); // upside down on the floor
        let run = |q: &mut QuadState, s: Sticks, secs: f32| {
            for _ in 0..(secs * PHYSICS_HZ as f32) as usize {
                step(q, &cfg, &s, &floor, &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
            }
        };
        run(&mut q, Sticks::default(), 0.05);
        // without the turtle switch: refused because of the angle
        run(&mut q, Sticks { arm_switch: true, ..default() }, 0.05);
        assert!(!q.armed && q.arm_refused_angle);
        run(&mut q, Sticks::default(), 0.05);
        // with the turtle switch: arms into turtle, roll stick flips it, then it disarms
        run(&mut q, Sticks { arm_switch: true, turtle_switch: true, ..default() }, 0.05);
        assert!(q.armed && q.turtle);
        let mut flipped_at = None;
        for k in 0..1000 {
            run(&mut q, Sticks { arm_switch: true, turtle_switch: true, roll: 1.0, ..default() }, 0.002);
            if !q.turtle {
                flipped_at = Some(k as f32 * 2.0);
                break;
            }
        }
        println!("crash flip took {:?} ms", flipped_at);
        assert!(flipped_at.is_some(), "never flipped");
        assert!(!q.armed && (q.rot * Vec3::Y).y > 0.7);
    }

    #[test]
    fn arming_needs_low_throttle() {
        let cfg = Config::default();
        let mut q = QuadState::default();
        sim(&cfg, &mut q, Sticks { arm_switch: false, ..default() }, 0.01);
        sim(&cfg, &mut q, Sticks { arm_switch: true, throttle: 0.5, ..default() }, 0.1);
        assert!(!q.armed && q.arm_blocked);
    }

    #[test]
    fn hover_throttle_is_whoop_like() {
        let cfg = Config::default();
        // binary search the throttle that holds altitude
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..20 {
            let mid = (lo + hi) * 0.5;
            let mut q = armed(&cfg);
            sim(&cfg, &mut q, Sticks { arm_switch: true, throttle: mid, ..default() }, 1.0);
            if q.vel.y > 0.0 { hi = mid } else { lo = mid }
        }
        println!("hover throttle = {:.1}%", lo * 100.0);
        assert!((0.25..0.45).contains(&lo), "hover {lo}");
    }

    #[test]
    fn top_speed_and_rates() {
        let cfg = Config::default();
        let mut q = armed(&cfg);
        // full roll stick for 0.1 s: should reach close to max rate
        sim(&cfg, &mut q, Sticks { arm_switch: true, throttle: 0.4, roll: 1.0, ..default() }, 0.1);
        let rate = q.omega.z.abs().to_degrees();
        println!("full-stick roll rate = {rate:.0} deg/s");
        assert!(rate > 650.0);

        // pitch forward ~50 deg, then full throttle level-ish dash
        let mut q = armed(&cfg);
        q.rot = Quat::from_rotation_x(-50f32.to_radians());
        q.pos.y = 100.0;
        sim(&cfg, &mut q, Sticks { arm_switch: true, throttle: 1.0, ..default() }, 4.0);
        let horiz = Vec2::new(q.vel.x, q.vel.z).length();
        println!("speed after 4s full throttle at 50deg: {horiz:.1} m/s horiz, {:.1} m/s vert, {:.2}V", q.vel.y, q.voltage);
        assert!((6.0..20.0).contains(&horiz));
    }

    fn five_inch_cfg() -> Config {
        let mut cfg = Config::default();
        crate::drones::select(&mut cfg, "5inch");
        cfg
    }

    #[test]
    fn five_inch_flies_like_a_five_inch() {
        let cfg = five_inch_cfg();
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..20 {
            let mid = (lo + hi) * 0.5;
            let mut q = armed(&cfg);
            sim(&cfg, &mut q, Sticks { arm_switch: true, throttle: mid, ..default() }, 1.0);
            if q.vel.y > 0.0 { hi = mid } else { lo = mid }
        }
        println!("5in hover throttle = {:.1}%", lo * 100.0);
        assert!((0.15..0.32).contains(&lo), "hover {lo}");

        let base = Sticks { throttle: 0.3, ..default() };
        let (t90, os) = step_response(&cfg, Sticks { roll: 1.0, ..base }, 2, 720.0);
        println!("5in roll: 90% in {t90} ms, overshoot {os:.0}%");
        assert!(t90 < 100.0 && os < 20.0, "5in roll response {t90} ms / {os}%");

        let mut q = armed(&cfg);
        sim(&cfg, &mut q, Sticks { arm_switch: true, throttle: 0.3, roll: 1.0, ..default() }, 0.1);
        let rate = q.omega.z.abs().to_degrees();
        println!("5in full-stick roll rate = {rate:.0} deg/s");
        assert!(rate > 650.0);

        let mut q = armed(&cfg);
        q.rot = Quat::from_rotation_x(-60f32.to_radians());
        q.pos.y = 300.0;
        sim(&cfg, &mut q, Sticks { arm_switch: true, throttle: 1.0, ..default() }, 5.0);
        let horiz = Vec2::new(q.vel.x, q.vel.z).length();
        println!("5in after 5s full throttle at 60deg: {horiz:.1} m/s ({:.0} km/h), climb {:.1} m/s, {:.2}V/cell", horiz * 3.6, q.vel.y, q.voltage);
        assert!((25.0..55.0).contains(&horiz), "5in top speed {horiz}");
    }

}
