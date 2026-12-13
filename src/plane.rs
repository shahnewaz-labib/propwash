//! Fixed-wing flight model (the AtomRC Dolphin), run at the same 500 Hz as the quads.
//!
//! Aerodynamics are the textbook small-UAV model: lift and drag from angle of attack with a
//! smooth stall into flat-plate behaviour, induced drag, side force from sideslip, and moments
//! from stability and damping derivatives plus the control surfaces. The pusher prop's thrust
//! falls off with airspeed (a fixed-pitch prop unloads as the plane speeds up).
//!
//! The flight controller works like INAV on a wing: ANGLE mode holds bank and pitch angles and
//! adds the yaw/pitch rate a coordinated turn needs; ACRO holds body rates with turn assist.
//! Surfaces are computed by inverting the moment model (feed-forward), plus P and I terms, scaled
//! by dynamic pressure so the controls feel the same slow and fast. Before launch the plane is in
//! your hand: arm, give it throttle and it's thrown.

use crate::config::{Config, WingConfig};
use crate::input::Sticks;
use crate::quad::QuadState;
use crate::world::Colliders;
use bevy::prelude::*;

const GRAVITY: f32 = 9.81;
const RHO: f32 = 1.225;

/// Aerodynamic coefficients at angle of attack `alpha` (rad): (CL, CD).
pub fn lift_drag(w: &WingConfig, alpha: f32) -> (f32, f32) {
    let ar = w.span * w.span / w.area;
    let stall = w.stall_deg.to_radians();
    // blend from the linear (attached flow) curve to a flat plate past the stall
    let sigma = 1.0 / (1.0 + (-60.0 * (alpha.abs() - stall)).clamp(-60.0, 60.0).exp());
    let linear = w.cl0 + w.cl_alpha * alpha;
    let plate = 2.0 * alpha.signum() * alpha.sin().powi(2) * alpha.cos();
    let cl = (1.0 - sigma) * linear + sigma * plate;
    let induced = linear * linear / (std::f32::consts::PI * w.oswald * ar);
    let cd = w.cd0 + (1.0 - sigma) * induced + sigma * 1.3 * alpha.sin().powi(2);
    (cl, cd)
}

/// Bank (roll right +) and pitch (nose up +) angles in radians.
pub fn euler(rot: Quat) -> (f32, f32) {
    let fwd = rot * Vec3::NEG_Z;
    let right = rot * Vec3::X;
    let up = rot * Vec3::Y;
    ((-right.y).atan2(up.y), fwd.y.clamp(-1.0, 1.0).asin())
}

/// Throw speed and a slight nose-up attitude for the hand launch.
fn launch(q: &mut QuadState, w: &WingConfig) {
    let fwd = q.rot * Vec3::NEG_Z;
    q.vel = fwd * w.launch_speed + Vec3::Y * 2.0;
    q.held = false;
    q.launch = 0.0;
}

pub fn step(q: &mut QuadState, cfg: &Config, w: &WingConfig, sticks: &Sticks, colliders: &Colliders, air_field: &crate::air::Air, dt: f32) {
    let qc = &cfg.quad;
    q.prev_pos = q.pos;

    // --- Arming: throttle low, any attitude (INAV doesn't check tilt on a wing) ---
    if !sticks.arm_switch {
        q.armed = false;
        q.arm_blocked = false;
        q.arm_refused_angle = false;
    } else if !q.armed && !q.arm_blocked {
        if sticks.throttle >= 0.05 {
            q.arm_blocked = true;
        } else {
            q.armed = true;
            q.pid_i = Vec3::ZERO;
        }
    }
    q.turtle = false;

    // --- Air data ---
    // The wind, thermals and ridge lift where the plane is, plus gusts (light chop always, more
    // in wind, around thermals and in the lee of hills). See air.rs.
    let calm = crate::air::Air::default();
    if cfg.wind {
        crate::air::update(q, air_field, w.turbulence, dt);
    } else {
        crate::air::update(q, &calm, 0.0, dt);
    }
    let air = q.vel - q.wind - if q.held { Vec3::ZERO } else { q.gust };
    let vb = q.rot.inverse() * air;
    // aerospace body frame: u forward, v right, w down
    let (u, v, wd) = (-vb.z, vb.x, -vb.y);
    let speed = vb.length();
    q.airspeed = speed;
    let alpha = if speed > 0.5 { wd.atan2(u) } else { 0.0 };
    let beta = if speed > 0.5 { (v / speed).clamp(-1.0, 1.0).asin() } else { 0.0 };
    let qbar = 0.5 * RHO * speed * speed;
    let (b, s) = (w.span, w.area);
    let c = s / b;

    // body rates in aerospace convention: p roll right, q pitch up, r yaw right
    let (p, qr, r) = (-q.omega.z, q.omega.x, -q.omega.y);
    let (bank, pitch) = euler(q.rot);

    // --- Flight controller: rate targets ---
    let v_ctl = speed.max(8.0);
    let curve = |x: f32, rate: f32| (x * (1.0 - w.expo) + x.powi(3) * w.expo) * rate.to_radians();
    // Launch mode (like INAV's): after the throw, hold the wings level and a 15 deg climb until
    // the plane has flying speed, or the pilot moves the sticks.
    if q.launch >= 0.0 {
        q.launch += dt;
        let sticks_moved = sticks.roll.abs().max(sticks.pitch.abs()) > 0.3;
        if q.launch > 2.5 || (q.launch > 0.6 && sticks_moved) || !q.armed {
            q.launch = -1.0;
        }
    }
    let launching = q.launch >= 0.0;
    let (pt, qt, rt) = if sticks.angle_mode || launching {
        let (bank_t, pitch_t) = if launching {
            (0.0, 15f32.to_radians())
        } else {
            (sticks.roll * w.max_bank.to_radians(), -sticks.pitch * w.max_pitch.to_radians())
        };
        // angle errors -> Euler rates, capped at the ACRO rates
        let wrap = |a: f32| (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
        let bank_rate = (wrap(bank_t - bank) * 3.5).clamp(-w.rates[0].to_radians(), w.rates[0].to_radians());
        // The pitch stick sets the climb angle (flight path), not the nose attitude: centred stick
        // is level flight at any speed, like INAV with its auto trim and altitude hold.
        // (relative to the air mass, as an attitude-based angle mode effectively is: in a thermal
        // the plane is carried up instead of being pushed nose down to hold its height)
        let through_air = q.vel - q.wind;
        let gamma = if speed > 6.0 { (through_air.y / through_air.length().max(0.1)).clamp(-1.0, 1.0).asin() } else { pitch };
        let pitch_rate = ((pitch_t - gamma) * 2.5).clamp(-w.rates[1].to_radians(), w.rates[1].to_radians());
        // coordinated turn: heading rate g tan(bank) / V, plus the rudder stick
        let turn = GRAVITY * bank.clamp(-1.2, 1.2).tan() / v_ctl * (bank.abs() < 1.6) as i32 as f32 + curve(sticks.yaw, w.rates[2]);
        let (sb, cb, sp, cp) = (bank.sin(), bank.cos(), pitch.sin(), pitch.cos());
        (bank_rate - turn * sp, pitch_rate * cb + turn * sb * cp, -pitch_rate * sb + turn * cb * cp)
    } else {
        // ACRO with turn assist: the yaw rate a coordinated turn at this bank needs.
        let assist = GRAVITY * bank.sin() * pitch.cos() / v_ctl;
        (curve(sticks.roll, w.rates[0]), -curve(sticks.pitch, w.rates[1]), curve(sticks.yaw, w.rates[2]) + assist)
    };

    // --- Surfaces: feed-forward from the moment model, plus P and I ---
    let inertia = Vec3::new(qc.inertia[0], qc.inertia[1], qc.inertia[2]); // roll, pitch, yaw
    let q_ctl = 0.5 * RHO * v_ctl * v_ctl;
    let mut cmd = Vec3::ZERO; // aileron (roll right), elevator (nose up), rudder (nose right)
    if q.armed && !q.held {
        let bandwidth = Vec3::new(14.0, 12.0, 6.0);
        let err = Vec3::new(pt - p, qt - qr, rt - r);
        let ki = Vec3::new(1.5, 2.5, 1.0);
        q.pid_i = (q.pid_i + err * ki * dt).clamp(Vec3::splat(-0.3), Vec3::splat(0.3));
        let ff = Vec3::new(
            -(w.cl_p * pt * b / (2.0 * v_ctl)) / w.roll_power,
            -(w.cm0 + w.cm_alpha * alpha.clamp(-0.3, 0.3) + w.cm_q * qt * c / (2.0 * v_ctl)) / w.pitch_power,
            -(w.cn_r * rt * b / (2.0 * v_ctl)) / w.yaw_power,
        );
        let gain = Vec3::new(
            inertia.x / (q_ctl * s * b * w.roll_power),
            inertia.y / (q_ctl * s * c * w.pitch_power),
            inertia.z / (q_ctl * s * b * w.yaw_power),
        );
        cmd = (ff + gain * bandwidth * err + q.pid_i).clamp(Vec3::splat(-1.0), Vec3::splat(1.0));
    }
    let a_servo = 1.0 - (-dt / w.servo_tau).exp();
    q.surfaces += (cmd - q.surfaces) * a_servo;

    // --- Motor + battery ---
    let a_motor = 1.0 - (-dt / qc.motor_tau).exp();
    let want = if q.armed { sticks.throttle.clamp(0.0, 1.0) } else { 0.0 };
    q.motor += (want - q.motor) * a_motor;
    q.motors = [q.motor; 4];
    let n = q.motor.max(0.0);
    let unload = (1.0 - 0.6 * u.max(0.0) / (w.pitch_speed * n + 1e-3)).clamp(0.35, 1.0);
    let current = qc.max_current * n.powi(3) * unload;
    q.current = current;
    q.mah_used += current * dt / 3.6;
    let soc = if cfg.infinite_battery { 1.0 } else { (1.0 - q.mah_used / qc.battery_mah).clamp(0.0, 1.0) };
    let knee = if soc < 0.1 { (0.1 - soc) * 4.0 } else { 0.0 };
    let ocv = 3.15 + 1.05 * soc - knee;
    q.voltage = (ocv - current * qc.internal_resistance / qc.cells.max(1) as f32).max(2.8);
    let volt_scale = (q.voltage / 4.0).powi(2);
    let thrust = crate::quad::prop_efficiency(q.props[0]) * w.static_thrust * volt_scale * (n * n - n * u.max(0.0) / w.pitch_speed).max(-0.02);

    // Hand launch: held still until armed with throttle up, then thrown.
    if q.held {
        q.vel = Vec3::ZERO;
        q.omega = Vec3::ZERO;
        if q.armed && q.motor > 0.35 {
            launch(q, w);
        } else {
            return;
        }
    }

    // --- Forces (Bevy body frame: +X right, +Y up, -Z forward) ---
    let (cl, cd) = lift_drag(w, alpha);
    let mut force_b = Vec3::new(0.0, 0.0, -thrust);
    if speed > 0.1 {
        let d = vb / speed;
        let lift_dir = Vec3::X.cross(d);
        let lift_dir = if lift_dir.length_squared() > 1e-6 { lift_dir.normalize() } else { Vec3::Y };
        force_b += lift_dir * qbar * s * cl - d * qbar * s * (cd + 0.4 * beta.sin().powi(2));
        force_b.x += qbar * s * w.cy_beta * beta;
    }
    let force = q.rot * force_b - Vec3::Y * GRAVITY * qc.mass;

    // --- Moments ---
    let vm = speed.max(3.0);
    let (ph, qh, rh) = (p * b / (2.0 * vm), qr * c / (2.0 * vm), r * b / (2.0 * vm));
    let stalled = ((alpha.abs() - w.stall_deg.to_radians()) * 10.0).clamp(0.0, 1.0);
    let cl_roll = w.cl_beta * beta + w.cl_p * ph + 0.12 * rh + w.roll_power * q.surfaces.x;
    let cm = w.cm0 + w.cm_alpha * (1.0 + stalled) * alpha + w.cm_q * qh + w.pitch_power * q.surfaces.y;
    let cn = w.cn_beta * beta + w.cn_r * rh - 0.03 * ph + w.yaw_power * q.surfaces.z - 0.01 * q.surfaces.x;
    let moment = Vec3::new(qbar * s * b * cl_roll, qbar * s * c * cm, qbar * s * b * cn); // roll, pitch, yaw
    // prop torque rolls the plane a little against the prop's spin
    let prop_roll = -0.004 * thrust;
    // to Bevy body axes: x = pitch up, y = yaw left, z = roll left; plus some still-air damping
    let mut torque = Vec3::new(moment.y, -moment.z, -(moment.x + prop_roll)) - q.omega * 2e-4;
    let i_body = Vec3::new(inertia.y, inertia.z, inertia.x);
    torque -= q.omega.cross(i_body * q.omega);

    q.vel += force / qc.mass * dt;
    let vel = q.vel;
    q.pos += vel * dt;
    q.omega += torque / i_body * dt;
    let wv = q.omega;
    let angle = wv.length() * dt;
    if angle > 0.0 {
        let rot = q.rot;
        q.rot = (rot * Quat::from_axis_angle(wv / wv.length(), angle)).normalize();
    }

    // --- Ground: a belly landing slides to a stop; a hard hit is a crash ---
    let mut hit_speed: f32 = 0.0;
    let mut on_ground = false;
    let contacts: Vec<(Vec3, f32)> = colliders.contacts(q.pos, qc.radius).collect();
    for (normal, depth) in contacts {
        q.pos += normal * depth;
        on_ground |= normal.y > 0.6;
        let vn = q.vel.dot(normal);
        if vn < 0.0 {
            hit_speed = hit_speed.max(-vn);
            let tangential = q.vel - normal * vn;
            let bounce = if -vn > 1.0 { -vn * qc.restitution } else { 0.0 };
            // sliding friction ~0.5 g
            let ts = tangential.length();
            let slowed = if ts > 1e-4 { tangential * ((ts - 0.45 * GRAVITY * dt).max(0.0) / ts) } else { Vec3::ZERO };
            q.vel = slowed + normal * bounce;
        }
    }
    if on_ground {
        // the wing on the ground stops it turning
        q.omega *= (1.0 - 12.0 * dt).max(0.0);
        if q.vel.length() < 1.0 {
            let (yaw, _, _) = q.rot.to_euler(EulerRot::YXZ);
            let rot = q.rot;
            q.rot = rot.slerp(Quat::from_rotation_y(yaw), (dt * 3.0).min(1.0));
        }
    }
    if hit_speed > 6.0 {
        q.crashes += 1;
        q.last_impact = hit_speed;
        q.omega += Vec3::new(hit_speed * 0.4, hit_speed * 0.3, -hit_speed * 0.5);
        // the pusher prop hits the ground in a hard crash
        if cfg.crash_damage && hit_speed > 9.0 {
            let p = (q.props[0] - (hit_speed - 9.0) / 6.0).max(0.0);
            q.props = [p; 4];
        }
    }
    if q.armed {
        q.flight_time += dt;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quad::PHYSICS_HZ;

    fn dolphin() -> Config {
        let mut cfg = Config::default();
        crate::drones::select(&mut cfg, "dolphin");
        cfg
    }

    fn run(cfg: &Config, q: &mut QuadState, s: Sticks, secs: f32) {
        let w = cfg.quad.wing.clone().unwrap();
        let none = Colliders(vec![], None);
        for _ in 0..(secs * PHYSICS_HZ as f32) as usize {
            step(q, cfg, &w, &s, &none, &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
        }
    }

    /// Armed and thrown from 300 m up, in calm air.
    fn launched(cfg: &mut Config) -> QuadState {
        cfg.quad.wing.as_mut().unwrap().turbulence = 0.0;
        let mut q = QuadState { held: true, pos: Vec3::new(0.0, 300.0, 0.0), ..default() };
        q.prev_pos = q.pos;
        run(cfg, &mut q, Sticks::default(), 0.02);
        run(cfg, &mut q, Sticks { arm_switch: true, ..default() }, 0.02);
        assert!(q.armed && q.held);
        run(cfg, &mut q, Sticks { arm_switch: true, angle_mode: true, throttle: 1.0, ..default() }, 3.0);
        assert!(!q.held && q.launch < 0.0, "never launched");
        q
    }

    #[test]
    fn stall_and_lift_curve() {
        let w = WingConfig::default();
        let (cl5, cd5) = lift_drag(&w, 5f32.to_radians());
        let (cl14, _) = lift_drag(&w, 14f32.to_radians());
        let (cl25, cd25) = lift_drag(&w, 25f32.to_radians());
        println!("CL 5deg {cl5:.2} (CD {cd5:.3}), 14deg {cl14:.2}, 25deg {cl25:.2} (CD {cd25:.2})");
        assert!(cl14 > cl5 && cl25 < cl14 * 0.9 && cd25 > 4.0 * cd5);
    }

    #[test]
    fn dolphin_cruises_climbs_and_glides() {
        let mut cfg = dolphin();
        let base = Sticks { arm_switch: true, angle_mode: true, ..default() };

        // level flight at half throttle settles at a sensible cruise speed
        let mut q = launched(&mut cfg);
        run(&cfg, &mut q, Sticks { throttle: 0.55, ..base }, 25.0);
        let (bank, pitch) = euler(q.rot);
        println!(
            "55% cruise: {:.1} m/s ({:.0} km/h), climb {:.2} m/s, pitch {:.1} deg, {:.1} A",
            q.airspeed, q.airspeed * 3.6, q.vel.y, pitch.to_degrees(), q.current
        );
        assert!((14.0..24.0).contains(&q.airspeed), "cruise {}", q.airspeed);
        assert!(bank.abs() < 0.05);
        assert!(q.current < 12.0);

        // full throttle level: top speed
        run(&cfg, &mut q, Sticks { throttle: 1.0, ..base }, 25.0);
        println!("full throttle: {:.1} m/s ({:.0} km/h), climb {:.2}, {:.0} A", q.airspeed, q.airspeed * 3.6, q.vel.y, q.current);
        assert!((26.0..40.0).contains(&q.airspeed), "top speed {}", q.airspeed);

        // full throttle, stick back: climbs
        run(&cfg, &mut q, Sticks { throttle: 1.0, pitch: -1.0, ..base }, 8.0);
        println!("climb: {:.1} m/s at {:.1} m/s airspeed", q.vel.y, q.airspeed);
        assert!(q.vel.y > 3.0);

        // motor off, a bit nose down: glides without stalling, sink a couple of m/s
        run(&cfg, &mut q, Sticks { throttle: 0.0, pitch: 0.2, ..base }, 20.0);
        let glide = Vec2::new(q.vel.x, q.vel.z).length() / -q.vel.y;
        println!("glide: {:.1} m/s, sink {:.2} m/s, L/D {glide:.1}", q.airspeed, -q.vel.y);
        assert!(q.vel.y < 0.0 && glide > 5.0 && q.airspeed > 10.0);
    }

    /// Every plane in the hangar launches, cruises level, banks when asked, climbs and glides.
    #[test]
    fn every_plane_flies() {
        for d in crate::drones::all().iter().filter(|d| (d.quad)().wing.is_some()) {
            let mut cfg = Config::default();
            crate::drones::select(&mut cfg, d.id);
            let base = Sticks { arm_switch: true, angle_mode: true, ..default() };
            let mut q = launched(&mut cfg);
            run(&cfg, &mut q, Sticks { throttle: 0.55, ..base }, 25.0);
            let cruise = q.airspeed;
            let (bank, pitch) = euler(q.rot);
            run(&cfg, &mut q, Sticks { throttle: 0.55, roll: 0.6, ..base }, 6.0);
            let turn_bank = euler(q.rot).0.to_degrees();
            run(&cfg, &mut q, Sticks { throttle: 0.55, ..base }, 4.0);
            run(&cfg, &mut q, Sticks { throttle: 1.0, ..base }, 20.0);
            let top = q.airspeed;
            run(&cfg, &mut q, Sticks { throttle: 1.0, pitch: -1.0, ..base }, 6.0);
            let climb = q.vel.y;
            run(&cfg, &mut q, Sticks { throttle: 0.0, pitch: 0.2, ..base }, 20.0);
            let glide = Vec2::new(q.vel.x, q.vel.z).length() / -q.vel.y;
            println!(
                "{}: cruise {:.0} km/h (pitch {:.1}), bank {turn_bank:.0} deg, top {:.0} km/h, climb {climb:.1} m/s, glide {:.0} km/h L/D {glide:.1}",
                d.id, cruise * 3.6, pitch.to_degrees(), top * 3.6, q.airspeed * 3.6
            );
            assert!((8.0..26.0).contains(&cruise), "{} cruise {cruise}", d.id);
            assert!(bank.abs() < 0.05, "{} not level", d.id);
            assert!(turn_bank > 15.0, "{} doesn't bank", d.id);
            assert!(top > cruise * 1.2, "{} top {top}", d.id);
            assert!(climb > 2.0, "{} climb {climb}", d.id);
            assert!(q.vel.y < 0.0 && glide > 5.0, "{} glide {glide}", d.id);
        }
    }

    #[test]
    fn angle_mode_turns_coordinated_and_holds_altitude() {
        let mut cfg = dolphin();
        let mut q = launched(&mut cfg);
        let base = Sticks { arm_switch: true, angle_mode: true, throttle: 0.6, ..default() };
        run(&cfg, &mut q, base, 10.0);
        let h0 = q.pos.y;
        run(&cfg, &mut q, Sticks { roll: 0.6, ..base }, 10.0);
        let (bank, _) = euler(q.rot);
        let vb = q.rot.inverse() * q.vel;
        let slip = (vb.x / vb.length()).asin().to_degrees();
        let turn = q.omega.length().to_degrees();
        println!("bank {:.1} deg, slip {slip:.1} deg, turn {turn:.0} deg/s, height change {:.1} m", bank.to_degrees(), q.pos.y - h0);
        assert!((bank.to_degrees() - 33.0).abs() < 4.0);
        assert!(slip.abs() < 4.0, "slipping {slip}");
        assert!((q.pos.y - h0).abs() < 25.0);
        // back to level
        run(&cfg, &mut q, base, 3.0);
        assert!(euler(q.rot).0.abs().to_degrees() < 3.0);
    }

    #[test]
    fn acro_rolls_at_the_set_rate() {
        let mut cfg = dolphin();
        let mut q = launched(&mut cfg);
        let base = Sticks { arm_switch: true, throttle: 0.7, ..default() };
        run(&cfg, &mut q, Sticks { angle_mode: true, ..base }, 6.0);
        run(&cfg, &mut q, Sticks { roll: 1.0, ..base }, 0.5);
        let rate = (-q.omega.z).to_degrees();
        println!("acro full-stick roll: {rate:.0} deg/s at {:.1} m/s", q.airspeed);
        assert!((rate - 320.0).abs() < 50.0);
    }

    #[test]
    fn stays_in_hand_until_throttle() {
        let cfg = dolphin();
        let mut q = QuadState { held: true, pos: Vec3::new(0.0, 2.0, 0.0), ..default() };
        run(&cfg, &mut q, Sticks { arm_switch: true, ..default() }, 1.0);
        assert!(q.held && q.pos.y == 2.0);
    }
}

#[cfg(test)]
mod map_probe {
    use super::*;
    use crate::quad::PHYSICS_HZ;

    /// Launch on the hills map from the real spawn and print the first seconds.
    #[test]
    #[ignore]
    fn launch_on_hills() {
        let map = crate::world::parse_map_file("maps/hills.toml").unwrap();
        let mut cfg = Config::default();
        crate::drones::select(&mut cfg, "dolphin");
        let info = crate::world::MapInfo { name: String::new(), spawn: Vec3::new(map.spawn[0], map.spawn_height, map.spawn[1]), spawn_yaw: map.spawn_yaw, pilot: Vec3::ZERO };
        let mut q = QuadState::at_spawn(&info, &cfg.quad);
        let col = Colliders(vec![], map.ground.clone());
        let mut s = Sticks { angle_mode: true, ..default() };
        for k in 0..(12 * PHYSICS_HZ as usize) {
            let t = k as f32 / PHYSICS_HZ as f32;
            s.arm_switch = t > 0.1;
            s.throttle = if t > 0.3 { 0.7 } else { 0.0 };
            crate::quad::step(&mut q, &cfg, &s, &col, &crate::air::Air::calm(), 1.0 / PHYSICS_HZ as f32);
            if k % 100 == 0 {
                let g = map.ground.as_ref().unwrap().height(q.pos.x, q.pos.z);
                println!("t {t:5.1} pos {:.1?} agl {:.2} vel {:.1?} air {:.1} held {} pitch {:.1}", q.pos, q.pos.y - g, q.vel, q.airspeed, q.held, euler(q.rot).1.to_degrees());
            }
        }
    }
}
