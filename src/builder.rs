//! The quad builder: pick a frame class, the battery (cells and capacity) and the motor KV, and
//! the physics follow from the parts: weight, thrust, inertia, drag, battery, current draw, prop
//! inflow, rotor wash and PID gains. The scaling laws are fitted so that the 75 mm whoop and the
//! 5" freestyle classes come out as the hand-tuned Meteor75 and 5" presets.

use crate::config::QuadConfig;
use serde::{Deserialize, Serialize};

/// `[build]` in the config: the parts of the "custom" drone.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct BuildConfig {
    /// Frame class id (see `FRAMES`).
    pub frame: String,
    pub cells: u32,
    pub mah: f32,
    /// Motor KV.
    pub kv: f32,
}

impl Default for BuildConfig {
    fn default() -> Self {
        let f = frame("3in");
        Self { frame: f.id.into(), cells: f.cells, mah: f.mah, kv: f.kv }
    }
}

pub struct Frame {
    pub id: &'static str,
    pub name: &'static str,
    /// Prop diameter and pitch (inches).
    pub prop: f32,
    pub pitch: f32,
    pub blades: u32,
    /// Motor-to-centre distance along each axis (m) (motor-to-motor diagonal = 2.83 x this).
    pub arm: f32,
    /// Everything but the battery (g).
    pub dry_g: f32,
    pub ducted: bool,
    pub stator: &'static str,
    /// The stock setup: cells, capacity (mAh), KV, and the thrust-to-weight it gives.
    pub cells: u32,
    pub mah: f32,
    pub kv: f32,
    pub twr: f32,
    pub cell_range: (u32, u32),
    pub mah_options: &'static [f32],
    pub uptilt: f32,
    pub vtx_dbm: f32,
    pub blurb: &'static str,
}

pub const FRAMES: [Frame; 8] = [
    Frame { id: "65mm", name: "65 mm whoop", prop: 1.2, pitch: 0.8, blades: 3, arm: 0.023, dry_g: 15.0, ducted: true, stator: "0702", cells: 1, mah: 250.0, kv: 25_000.0, twr: 3.2, cell_range: (1, 1), mah_options: &[200.0, 250.0, 300.0], uptilt: 12.0, vtx_dbm: 14.0, blurb: "The smallest whoop: floaty, gentle, for small rooms." },
    Frame { id: "75mm", name: "75 mm whoop", prop: 1.6, pitch: 0.9, blades: 3, arm: 0.0265, dry_g: 24.6, ducted: true, stator: "0802", cells: 1, mah: 300.0, kv: 19_000.0, twr: 3.6, cell_range: (1, 2), mah_options: &[250.0, 300.0, 380.0, 450.0], uptilt: 15.0, vtx_dbm: 14.0, blurb: "The classic tiny whoop (the Meteor75 class)." },
    Frame { id: "85mm", name: "85 mm whoop", prop: 1.8, pitch: 1.0, blades: 4, arm: 0.030, dry_g: 34.0, ducted: true, stator: "1102", cells: 2, mah: 450.0, kv: 13_500.0, twr: 4.5, cell_range: (1, 2), mah_options: &[300.0, 450.0, 550.0], uptilt: 18.0, vtx_dbm: 17.0, blurb: "A bigger, punchier 2S whoop: indoors and the backyard." },
    Frame { id: "2.5in", name: "2.5\" cinewhoop", prop: 2.5, pitch: 1.8, blades: 5, arm: 0.040, dry_g: 95.0, ducted: true, stator: "1404", cells: 4, mah: 550.0, kv: 4500.0, twr: 4.0, cell_range: (3, 4), mah_options: &[450.0, 550.0, 650.0, 850.0], uptilt: 10.0, vtx_dbm: 23.0, blurb: "Ducted and heavy for its size: smooth, steady shots." },
    Frame { id: "3in", name: "3\" toothpick", prop: 3.0, pitch: 2.0, blades: 3, arm: 0.045, dry_g: 62.0, ducted: false, stator: "1404", cells: 4, mah: 450.0, kv: 4600.0, twr: 8.0, cell_range: (2, 4), mah_options: &[300.0, 450.0, 550.0, 650.0], uptilt: 25.0, vtx_dbm: 23.0, blurb: "Light and twitchy: open props, very agile, fragile." },
    Frame { id: "3.5in", name: "3.5\" freestyle", prop: 3.5, pitch: 2.5, blades: 3, arm: 0.055, dry_g: 190.0, ducted: false, stator: "1804", cells: 6, mah: 650.0, kv: 2450.0, twr: 8.0, cell_range: (4, 6), mah_options: &[550.0, 650.0, 850.0, 1100.0], uptilt: 28.0, vtx_dbm: 25.0, blurb: "A small freestyle quad: 5\" moves in tighter spaces." },
    Frame { id: "5in", name: "5\" freestyle", prop: 5.1, pitch: 3.1, blades: 3, arm: 0.078, dry_g: 490.0, ducted: false, stator: "2207", cells: 6, mah: 1100.0, kv: 1950.0, twr: 9.7, cell_range: (4, 6), mah_options: &[850.0, 1100.0, 1300.0, 1550.0], uptilt: 30.0, vtx_dbm: 27.0, blurb: "The standard: lots of power, fast, heavy." },
    Frame { id: "7in", name: "7\" long range", prop: 7.0, pitch: 3.5, blades: 2, arm: 0.11, dry_g: 640.0, ducted: false, stator: "2806.5", cells: 6, mah: 1800.0, kv: 1300.0, twr: 5.5, cell_range: (4, 6), mah_options: &[1300.0, 1800.0, 2200.0, 3000.0], uptilt: 22.0, vtx_dbm: 30.0, blurb: "Efficient cruiser: long flights, big distances." },
];

pub fn frame(id: &str) -> &'static Frame {
    FRAMES.iter().find(|f| f.id == id).unwrap_or(&FRAMES[1])
}

/// LiPo pack mass (kg): about 140 Wh/kg.
fn battery_kg(cells: u32, mah: f32) -> f32 {
    cells as f32 * 3.7 * mah / 1000.0 / 140.0
}

/// Disc area of the four props (m^2).
fn disc_area(f: &Frame) -> f32 {
    let r = f.prop * 0.0254 / 2.0;
    4.0 * std::f32::consts::PI * r * r
}

/// What the parts add up to.
pub struct Derived {
    pub mass: f32,
    pub thrust: f32,
    pub hover: f32,
    pub rpm: f32,
    pub amps: f32,
    pub hover_amps: f32,
}

pub fn derive(b: &BuildConfig) -> Derived {
    let f = frame(&b.frame);
    let cells = b.cells.clamp(f.cell_range.0, f.cell_range.1);
    // the stock setup's thrust, scaled with prop speed squared (rpm ~ KV x volts)
    let stock_mass = f.dry_g / 1000.0 + battery_kg(f.cells, f.mah);
    let r = (b.kv / f.kv) * (cells as f32 / f.cells as f32);
    let thrust = f.twr * 9.81 * stock_mass * r * r;
    let mass = f.dry_g / 1000.0 + battery_kg(cells, b.mah);
    let exponent = if f.ducted { 1.3 } else { 1.5 };
    let hover = (mass * 9.81 / thrust).powf(1.0 / exponent);
    // electrical power from momentum theory, with a figure of merit (ducts help)
    let k = if f.ducted { 2.5 } else { 1.4 };
    let power = |t: f32| k * t.powf(1.5) / disc_area(f).sqrt();
    let volts = cells as f32 * 3.8;
    Derived { mass, thrust, hover, rpm: b.kv * cells as f32 * 4.2 * 0.62, amps: power(thrust) / volts, hover_amps: power(mass * 9.81) / volts }
}

/// The flight model for these parts.
pub fn build(b: &BuildConfig) -> QuadConfig {
    let f = frame(&b.frame);
    let d = derive(b);
    let cells = b.cells.clamp(f.cell_range.0, f.cell_range.1);
    let s = f.arm / 0.0265; // size against the 75 mm whoop
    let inertia_k = if f.ducted { 1.0 } else { 0.4 };
    let i_rp = inertia_k * d.mass * f.arm * f.arm;
    let inertia = [i_rp, i_rp, i_rp * 1.75];
    let induced = (d.mass * 9.81 / (2.0 * 1.2 * disc_area(f))).sqrt();
    // rate loop gain: P x torque authority / inertia, held where the presets are tuned
    let p = 115.0 * i_rp / (d.thrust * f.arm);
    let yaw_p = p * 2.15;
    let pitch_speed = d.rpm * f.pitch * 0.0254 / 60.0;
    QuadConfig {
        mass: d.mass,
        max_thrust: d.thrust,
        thrust_exponent: if f.ducted { 1.3 } else { 1.5 },
        motor_tau: 0.025 + 0.004 * f.prop,
        motor_idle: if f.ducted { 0.05 } else { 0.04 },
        drag_quad: [0.0065 * s.powf(0.49), 0.011 * s.powf(0.93), 0.0065 * s.powf(0.49)],
        drag_lin: [0.012 * s.powf(0.47), 0.02 * s.powf(0.64), 0.012 * s.powf(0.47)],
        inflow_max: pitch_speed * if f.ducted { 1.0 } else { 1.3 },
        radius: f.arm * if f.ducted { 1.7 } else { 1.8 },
        restitution: if f.ducted { 0.35 } else { 0.25 },
        battery_mah: b.mah,
        max_current: d.amps,
        // small packs sag harder per cell
        internal_resistance: cells as f32 * 4.6 / b.mah * if cells == 1 { 3.0 } else { 1.0 },
        propwash: 1.0,
        induced_velocity: induced,
        propwash_hz: 20.0 * (1.6 / f.prop).powf(0.45),
        arm_length: f.arm,
        inertia,
        yaw_torque: 0.0095 * (f.prop / 1.6).powf(0.35),
        rot_damping: 8.0 * f.arm.powi(4),
        pid_p: [p, p, yaw_p],
        pid_i: [p * 2.0, p * 2.0, yaw_p * 1.8],
        // bigger props need more damping (the 5" preset runs D/P = 0.024, the whoop 0.014)
        pid_d: [p * (0.012 + 0.0025 * f.prop), p * (0.012 + 0.0025 * f.prop), 0.0],
        small_angle: 25.0,
        turtle_power: if f.ducted { 0.45 } else { 0.5 },
        cells,
        max_rpm: d.rpm,
        ducted: f.ducted,
        camera_offset: [0.0, f.arm * 0.45, -f.arm * 0.75],
        wing: None,
    }
}

/// The spec sheet for the menu.
pub fn specs(b: &BuildConfig) -> Vec<(String, String)> {
    let f = frame(&b.frame);
    let d = derive(b);
    let cells = b.cells.clamp(f.cell_range.0, f.cell_range.1);
    let minutes = |amps: f32| b.mah / 1000.0 * 0.8 / amps.max(0.01) * 60.0;
    vec![
        ("Frame".into(), format!("{}, {:.0} mm", f.name, f.arm * 2.0 * std::f32::consts::SQRT_2 * 1000.0)),
        ("Motors".into(), format!("{} {:.0}KV", f.stator, b.kv)),
        ("Props".into(), format!("{}\" {}-blade{}", f.prop, f.blades, if f.ducted { ", ducted" } else { "" })),
        ("Battery".into(), format!("{cells}S {:.0} mAh ({:.0} g)", b.mah, battery_kg(cells, b.mah) * 1000.0)),
        ("Weight".into(), format!("{:.0} g", d.mass * 1000.0)),
        ("Thrust/weight".into(), format!("{:.1} : 1", d.thrust / (d.mass * 9.81))),
        ("Hover throttle".into(), format!("{:.0}%", d.hover * 100.0)),
        ("Flight time".into(), format!("~{:.1} min cruising, {:.1} flat out", minutes(d.hover_amps * 2.6), minutes(d.amps * 0.55))),
    ]
}

/// The next setting in a list (wrapping), `d` = +1 / -1.
fn cycle<T: PartialEq + Copy>(cur: T, options: &[T], d: i32) -> T {
    let i = options.iter().position(|o| *o == cur).unwrap_or(0) as i32;
    options[(i + d).rem_euclid(options.len() as i32) as usize]
}

impl BuildConfig {
    /// Another frame class, with its stock parts.
    pub fn step_frame(&mut self, d: i32) {
        let ids: Vec<&str> = FRAMES.iter().map(|f| f.id).collect();
        let f = frame(cycle(self.frame.as_str(), &ids, d));
        *self = Self { frame: f.id.into(), cells: f.cells, mah: f.mah, kv: f.kv };
    }

    /// The next battery: through the capacities, then the cell counts.
    pub fn step_battery(&mut self, d: i32) {
        let f = frame(&self.frame);
        let mut packs = Vec::new();
        for c in f.cell_range.0..=f.cell_range.1 {
            for m in f.mah_options {
                packs.push((c, *m));
            }
        }
        let i = packs.iter().position(|p| *p == (self.cells, self.mah)).unwrap_or(0) as i32;
        (self.cells, self.mah) = packs[(i + d).rem_euclid(packs.len() as i32) as usize];
    }

    /// Motor KV in 10% steps around the stock one.
    pub fn step_kv(&mut self, d: i32) {
        let stock = frame(&self.frame).kv;
        let steps = [0.7, 0.8, 0.9, 1.0, 1.1, 1.2, 1.3];
        let k = steps.iter().map(|s| (s * stock / 50.0).round() * 50.0).collect::<Vec<f32>>();
        let i = k.iter().position(|v| (*v - self.kv).abs() < 1.0).unwrap_or(3) as i32;
        self.kv = k[(i + d).clamp(0, k.len() as i32 - 1) as usize];
    }

    pub fn battery_label(&self) -> String {
        format!("{}S {:.0} mAh", self.cells, self.mah)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stock(id: &str) -> BuildConfig {
        let f = frame(id);
        BuildConfig { frame: id.into(), cells: f.cells, mah: f.mah, kv: f.kv }
    }

    /// The builder lands on the hand-tuned presets for the classes they belong to.
    #[test]
    fn stock_builds_match_the_tuned_presets() {
        for (id, preset) in [("75mm", QuadConfig::default()), ("5in", (crate::drones::by_id("5inch").quad)())] {
            let q = build(&stock(id));
            let near = |a: f32, b: f32, tol: f32| (a / b - 1.0).abs() < tol;
            println!(
                "{id}: mass {:.3}/{:.3} thrust {:.2}/{:.2} inertia {:.2e}/{:.2e} P {:.3}/{:.3} amps {:.0}/{:.0} induced {:.1}/{:.1} inflow {:.0}/{:.0} rpm {:.0}/{:.0}",
                q.mass, preset.mass, q.max_thrust, preset.max_thrust, q.inertia[0], preset.inertia[0], q.pid_p[0], preset.pid_p[0],
                q.max_current, preset.max_current, q.induced_velocity, preset.induced_velocity, q.inflow_max, preset.inflow_max, q.max_rpm, preset.max_rpm
            );
            assert!(near(q.mass, preset.mass, 0.05));
            assert!(near(q.max_thrust, preset.max_thrust, 0.05));
            assert!(near(q.inertia[0], preset.inertia[0], 0.15));
            assert!(near(q.pid_p[0], preset.pid_p[0], 0.3));
            assert!(near(q.max_current, preset.max_current, 0.25));
            assert!(near(q.induced_velocity, preset.induced_velocity, 0.3));
            assert!(near(q.max_rpm, preset.max_rpm, 0.1));
        }
    }

    /// Every class, stock and with the parts at their extremes, makes a flyable quad: it can
    /// hover with room to spare, and the rate loop is crisp without ringing.
    #[test]
    fn every_build_flies() {
        for f in &FRAMES {
            let mut variants = vec![stock(f.id)];
            let mut b = stock(f.id);
            b.step_kv(-3);
            variants.push(b.clone());
            b.step_kv(6);
            b.step_battery(-1);
            variants.push(b);
            for b in variants {
                let d = derive(&b);
                let mut cfg = crate::config::Config::default();
                cfg.quad = build(&b);
                let (t90, overshoot) = crate::quad::tests_support::step_response(&cfg, 720.0);
                println!(
                    "{:>6} {}S {:>5.0}mAh {:>6.0}KV: {:>4.0} g, T/W {:>4.1}, hover {:>3.0}%, roll 90% in {t90:>3.0} ms, overshoot {overshoot:>3.0}%",
                    f.id, b.cells, b.mah, b.kv, d.mass * 1000.0, d.thrust / (d.mass * 9.81), d.hover * 100.0
                );
                assert!(d.hover < 0.8, "{} can't hover with room to spare", f.id);
                assert!(t90 < 150.0 && overshoot < 25.0, "{}: rate loop t90 {t90} overshoot {overshoot}", f.id);
            }
        }
    }

    #[test]
    fn stepping_the_parts() {
        let mut b = stock("5in");
        b.step_battery(1);
        assert_eq!(b.battery_label(), "6S 1300 mAh");
        b.step_kv(1);
        assert_eq!(b.kv, 2150.0);
        b.step_frame(1);
        assert_eq!(b.frame, "7in");
        assert_eq!(b.kv, 1300.0);
        b.step_frame(1);
        assert_eq!(b.frame, "65mm");
    }
}
