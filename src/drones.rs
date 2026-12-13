//! The drones you can fly: physical presets and their 3D models (used in flight for the
//! line-of-sight view and on the main menu's turntable).

use crate::config::{Config, QuadConfig};
use bevy::prelude::*;

pub struct Drone {
    pub id: &'static str,
    pub name: &'static str,
    /// For the menu line.
    pub short: &'static str,
    pub craft: &'static str,
    pub blurb: &'static str,
    pub specs: &'static [(&'static str, &'static str)],
    pub uptilt: f32,
    pub quad: fn() -> QuadConfig,
    /// The VTX power this kind of craft usually runs (dBm).
    pub vtx_dbm: f32,
    /// Rough size (m), for framing the menu preview.
    pub size: f32,
    /// Planes: a camera on the tail looking forward over the airframe, [right, up, back] from
    /// the centre of mass (m), and its tilt (deg, negative = looking down).
    pub tail_cam: Option<([f32; 3], f32)>,
}

pub fn all() -> [Drone; 6] {
    [
        Drone {
            id: "meteor75",
            name: "BetaFPV Meteor75 Pro",
            short: "Meteor75 Pro",
            craft: "METEOR75",
            blurb: "1S tiny whoop. Ducted props, bounces off walls, made for flying indoors.",
            specs: &[
                ("Class", "75 mm tiny whoop"),
                ("Weight", "32 g with battery"),
                ("Motors", "0802 19000KV"),
                ("Props", "40 mm 3-blade, ducted"),
                ("Battery", "1S 300 mAh LiHV"),
                ("Thrust/weight", "about 3.7 : 1"),
                ("Camera uptilt", "15 deg"),
            ],
            uptilt: 15.0,
            quad: QuadConfig::default,
            vtx_dbm: 14.0,
            size: 0.08,
            tail_cam: None,
        },
        Drone {
            id: "5inch",
            name: "5\" Freestyle",
            short: "5\" Freestyle 6S",
            craft: "5INCH",
            blurb: "6S freestyle quad. Ten times its weight in thrust, fast and heavy: take it outside.",
            specs: &[
                ("Class", "5 inch freestyle, 220 mm"),
                ("Weight", "650 g with battery"),
                ("Motors", "2207 1950KV"),
                ("Props", "5.1 inch 3-blade"),
                ("Battery", "6S 1100 mAh LiPo"),
                ("Thrust/weight", "about 10 : 1"),
                ("Camera uptilt", "30 deg"),
            ],
            uptilt: 30.0,
            quad: five_inch,
            vtx_dbm: 27.0,
            size: 0.33,
            tail_cam: None,
        },
        Drone {
            id: "dolphin",
            name: "AtomRC Dolphin",
            short: "AtomRC Dolphin (wing)",
            craft: "DOLPHIN",
            blurb: "845 mm FPV plane, pusher prop and V-tail. Hand launch: arm, full throttle, it's thrown. ANGLE mode banks and turns for you.",
            specs: &[
                ("Class", "fixed wing, 845 mm span"),
                ("Weight", "1150 g with battery"),
                ("Motor", "2806.5 1800KV pusher"),
                ("Prop", "7x4.5 2-blade"),
                ("Battery", "4S 5000 mAh 21700 Li-ion"),
                ("Speed", "cruise 65 km/h, top ~110"),
                ("Flight time", "40+ min"),
            ],
            uptilt: 0.0,
            quad: dolphin,
            vtx_dbm: 30.0,
            size: 0.85,
            tail_cam: Some(([0.0, 0.28, 0.7], -12.0)),
        },
        Drone {
            id: "arwing",
            name: "Sonicmodell AR Wing Pro",
            short: "AR Wing Pro (flying wing)",
            craft: "ARWING",
            blurb: "1 m flying wing: no tail, elevons do pitch and roll. Fast, rolls quickly, slides a little in turns. Hand launch like the Dolphin.",
            specs: &[
                ("Class", "flying wing, 1000 mm span"),
                ("Weight", "about 950 g with battery"),
                ("Motor", "2306 2450KV pusher"),
                ("Prop", "7x6 2-blade"),
                ("Battery", "4S 3300 mAh LiPo"),
                ("Speed", "cruise 70 km/h, top ~140"),
                ("Controls", "elevons"),
            ],
            uptilt: 0.0,
            quad: arwing,
            vtx_dbm: 30.0,
            size: 1.0,
            tail_cam: Some(([0.0, 0.3, 0.85], -14.0)),
        },
        Drone {
            id: "glider",
            name: "1.5 m FPV motor glider",
            short: "Motor glider 1.5 m",
            craft: "GLIDER",
            blurb: "Long wings, a folding prop in the nose and a conventional tail. Slow and floaty, made for soaring: cut the motor in a thermal and circle.",
            specs: &[
                ("Class", "motor glider, 1500 mm span"),
                ("Weight", "about 900 g with battery"),
                ("Motor", "2212 1000KV tractor"),
                ("Prop", "9x6 folding"),
                ("Battery", "3S 2200 mAh LiPo"),
                ("Speed", "cruise 40 km/h, top ~80"),
                ("Controls", "ailerons, elevator, rudder"),
            ],
            uptilt: 0.0,
            quad: glider,
            vtx_dbm: 27.0,
            size: 1.5,
            tail_cam: Some(([0.0, 0.24, 0.84], -10.0)),
        },
        // its specs, name and physics come from the parts in [build] (builder.rs)
        Drone { id: "custom", name: "Custom build", short: "Custom build", craft: "CUSTOM", blurb: "", specs: &[], uptilt: 25.0, quad: QuadConfig::default, vtx_dbm: 25.0, size: 0.2, tail_cam: None },
    ]
}

/// Rough size (m) of the drone as configured (the custom build's depends on its frame).
pub fn size(cfg: &Config) -> f32 {
    if cfg.drone == "custom" {
        let f = crate::builder::frame(&cfg.build.frame);
        f.arm * 2.0 * std::f32::consts::SQRT_2 + f.prop * 0.0254
    } else {
        by_id(&cfg.drone).size
    }
}

pub fn by_id(id: &str) -> Drone {
    all().into_iter().find(|d| d.id == id).unwrap_or_else(|| all().into_iter().next().unwrap())
}

/// If the config names a drone but its [quad] numbers are clearly another drone's (e.g. `drone`
/// was edited by hand), load that drone's preset.
pub fn ensure_consistent(cfg: &mut Config) {
    let preset = if cfg.drone == "custom" { crate::builder::build(&cfg.build) } else { (by_id(&cfg.drone).quad)() };
    let ratio = cfg.quad.mass / preset.mass;
    if cfg.quad.cells != preset.cells || !(0.6..1.6).contains(&ratio) {
        let id = cfg.drone.clone();
        select(cfg, &id);
    }
}

/// Switch the config to a drone: its physics, camera uptilt and OSD craft name.
pub fn select(cfg: &mut Config, id: &str) {
    let d = by_id(id);
    cfg.drone = d.id.to_string();
    if d.id == "custom" {
        let f = crate::builder::frame(&cfg.build.frame);
        cfg.quad = crate::builder::build(&cfg.build);
        cfg.camera.uptilt = f.uptilt;
        cfg.osd.craft_name = d.craft.to_string();
        cfg.video.vtx_power_dbm = f.vtx_dbm;
        return;
    }
    cfg.quad = (d.quad)();
    cfg.camera.uptilt = d.uptilt;
    cfg.osd.craft_name = d.craft.to_string();
    cfg.video.vtx_power_dbm = d.vtx_dbm;
}

/// 5" freestyle on 6S: 2207 1950KV, 5.1x3.1x3 props, 6S 1100 mAh, ~650 g all-up.
fn five_inch() -> QuadConfig {
    QuadConfig {
        mass: 0.65,
        // ~1.6 kgf per motor
        max_thrust: 63.0,
        thrust_exponent: 1.5,
        motor_tau: 0.035,
        motor_idle: 0.04,
        drag_quad: [0.011, 0.03, 0.011],
        drag_lin: [0.02, 0.04, 0.02],
        // prop pitch speed: 3.1" x ~30k rpm
        inflow_max: 52.0,
        radius: 0.14,
        restitution: 0.25,
        battery_mah: 1100.0,
        cells: 6,
        max_current: 120.0,
        internal_resistance: 0.025,
        propwash: 1.0,
        // sqrt(T / (2 rho A)) at hover with four 5.1" discs
        induced_velocity: 7.3,
        propwash_hz: 12.0,
        // 220 mm motor-to-motor diagonal
        arm_length: 0.078,
        inertia: [1.6e-3, 1.6e-3, 2.8e-3],
        yaw_torque: 0.014,
        rot_damping: 2.5e-4,
        pid_p: [0.045, 0.045, 0.1],
        pid_i: [0.1, 0.1, 0.2],
        pid_d: [0.0011, 0.0011, 0.0],
        small_angle: 25.0,
        turtle_power: 0.5,
        max_rpm: 30_000.0,
        ducted: false,
        camera_offset: [0.0, 0.02, -0.065],
        wing: None,
    }
}

/// AtomRC Dolphin on 4S 21700 Li-ion: 1.15 kg, 2806.5 1800KV on a 7x4.5 pusher.
fn dolphin() -> QuadConfig {
    QuadConfig {
        mass: 1.15,
        motor_tau: 0.12,
        motor_idle: 0.0,
        radius: 0.2,
        restitution: 0.15,
        battery_mah: 5000.0,
        cells: 4,
        max_current: 48.0,
        internal_resistance: 0.07,
        propwash: 0.0,
        inertia: [0.026, 0.021, 0.045],
        small_angle: 180.0,
        max_rpm: 21_000.0,
        ducted: false,
        camera_offset: [0.0, 0.035, -0.3],
        wing: Some(crate::config::WingConfig::default()),
        ..QuadConfig::default()
    }
}

/// Sonicmodell AR Wing Pro: 1 m flying wing, 4S 3300 LiPo, 2306 2450KV on a 7x6 pusher, ~950 g.
/// No tail: a reflexed, swept wing is its own stabiliser, so it's lightly damped in pitch, barely
/// weathercocks (only the winglets) and has no rudder; the elevons do pitch and roll.
fn arwing() -> QuadConfig {
    QuadConfig {
        mass: 0.95,
        motor_tau: 0.1,
        motor_idle: 0.0,
        radius: 0.22,
        restitution: 0.15,
        battery_mah: 3300.0,
        cells: 4,
        max_current: 55.0,
        internal_resistance: 0.04,
        propwash: 0.0,
        inertia: [0.035, 0.018, 0.05],
        small_angle: 180.0,
        max_rpm: 26_000.0,
        ducted: false,
        camera_offset: [0.0, 0.03, -0.3],
        wing: Some(crate::config::WingConfig {
            span: 1.0,
            area: 0.24,
            cl0: 0.05,
            cl_alpha: 3.6,
            stall_deg: 16.0,
            cd0: 0.026,
            oswald: 0.85,
            static_thrust: 17.0,
            pitch_speed: 55.0,
            cm0: 0.01,
            cm_alpha: -0.25,
            cn_beta: 0.035,
            cl_beta: -0.08,
            cy_beta: -0.3,
            cl_p: -0.4,
            cm_q: -3.0,
            cn_r: -0.05,
            roll_power: 0.1,
            pitch_power: 0.06,
            yaw_power: 0.004,
            servo_tau: 0.03,
            rates: [400.0, 200.0, 40.0],
            expo: 0.35,
            max_bank: 60.0,
            max_pitch: 35.0,
            launch_speed: 11.0,
            turbulence: 0.5,
        }),
        ..QuadConfig::default()
    }
}

/// A 1.5 m FPV motor glider: 3S 2200 LiPo, 2212 1000KV on a 9x6 folding prop in the nose,
/// ~900 g. High aspect ratio and dihedral: slow, very stable, glides about 12:1.
fn glider() -> QuadConfig {
    QuadConfig {
        mass: 0.9,
        motor_tau: 0.1,
        motor_idle: 0.0,
        radius: 0.25,
        restitution: 0.15,
        battery_mah: 2200.0,
        cells: 3,
        max_current: 30.0,
        internal_resistance: 0.05,
        propwash: 0.0,
        inertia: [0.1, 0.035, 0.13],
        small_angle: 180.0,
        max_rpm: 11_000.0,
        ducted: false,
        camera_offset: [0.0, 0.05, -0.43],
        wing: Some(crate::config::WingConfig {
            span: 1.5,
            area: 0.26,
            cl0: 0.3,
            cl_alpha: 5.0,
            stall_deg: 12.0,
            cd0: 0.022,
            oswald: 0.85,
            static_thrust: 10.0,
            pitch_speed: 30.0,
            cm0: 0.03,
            cm_alpha: -0.8,
            cn_beta: 0.06,
            cl_beta: -0.08,
            cy_beta: -0.4,
            cl_p: -0.5,
            cm_q: -12.0,
            cn_r: -0.12,
            roll_power: 0.06,
            pitch_power: 0.12,
            yaw_power: 0.04,
            servo_tau: 0.04,
            rates: [180.0, 120.0, 60.0],
            expo: 0.35,
            max_bank: 45.0,
            max_pitch: 25.0,
            launch_speed: 9.0,
            turbulence: 0.5,
        }),
        ..QuadConfig::default()
    }
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

/// A spinning prop (index = motor) so the menu turntable / line-of-sight view can turn it.
#[derive(Component)]
pub struct Prop(pub usize);

fn mat(mats: &mut Assets<StandardMaterial>, c: Color, rough: f32, metal: f32) -> Handle<StandardMaterial> {
    mats.add(StandardMaterial { base_color: c, perceptual_roughness: rough, metallic: metal, ..default() })
}

/// Build the drone's model as children of `parent`. The quad's origin is its centre of mass;
/// -Z is forward. `blades` = individual prop blades (menu); otherwise a translucent prop disc.
pub fn spawn_model(id: &str, build: &crate::builder::BuildConfig, parent: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, blades: bool) {
    if id == "custom" {
        // a whoop or an open-prop quad, scaled to the frame
        let f = crate::builder::frame(&build.frame);
        let (base, scale) = if f.ducted { ("meteor75", f.arm / 0.0265) } else { ("5inch", f.arm / 0.078) };
        parent.spawn((Transform::from_scale(Vec3::splat(scale)), Visibility::default())).with_children(|p| spawn_model(base, build, p, meshes, mats, blades));
        return;
    }
    match id {
        "5inch" => five_inch_model(parent, meshes, mats, blades),
        "dolphin" => dolphin_model(parent, meshes, mats, blades),
        "arwing" => arwing_model(parent, meshes, mats, blades),
        "glider" => glider_model(parent, meshes, mats, blades),
        _ => whoop_model(parent, meshes, mats, blades),
    }
}

fn props(
    parent: &mut ChildSpawnerCommands,
    meshes: &mut Assets<Mesh>,
    mats: &mut Assets<StandardMaterial>,
    centres: &[Vec3],
    radius: f32,
    color: Color,
    blades: bool,
    nblades: usize,
) {
    let disc_mat = mats.add(StandardMaterial { base_color: color.with_alpha(0.35), alpha_mode: AlphaMode::Blend, perceptual_roughness: 0.6, ..default() });
    let blade_mat = mat(mats, color, 0.45, 0.0);
    let blade = meshes.add(Cuboid::new(radius * 0.95, radius * 0.012 + 0.0008, radius * 0.2));
    let disc = meshes.add(Cylinder::new(radius, 0.001));
    for (i, &c) in centres.iter().enumerate() {
        if blades {
            parent.spawn((Prop(i), Transform::from_translation(c), Visibility::default())).with_children(|p| {
                for k in 0..nblades {
                    let a = k as f32 * std::f32::consts::TAU / nblades as f32;
                    let dir = Vec3::new(a.cos(), 0.0, a.sin());
                    p.spawn((
                        Mesh3d(blade.clone()),
                        MeshMaterial3d(blade_mat.clone()),
                        Transform::from_translation(dir * radius * 0.5)
                            .with_rotation(Quat::from_rotation_y(-a) * Quat::from_rotation_x(0.25)),
                    ));
                }
            });
        } else {
            parent.spawn((Prop(i), Mesh3d(disc.clone()), MeshMaterial3d(disc_mat.clone()), Transform::from_translation(c)));
        }
    }
}

fn whoop_model(parent: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, blades: bool) {
    let duct = mat(mats, Color::srgb(0.08, 0.08, 0.1), 0.5, 0.0);
    let canopy = mat(mats, Color::srgb(1.0, 0.3, 0.6), 0.35, 0.0);
    let board = mat(mats, Color::srgb(0.05, 0.25, 0.1), 0.6, 0.0);
    let lens = mat(mats, Color::srgb(0.02, 0.02, 0.03), 0.1, 0.5);
    let batt = mat(mats, Color::srgb(0.85, 0.75, 0.15), 0.5, 0.0);
    let motor = mat(mats, Color::srgb(0.6, 0.6, 0.65), 0.3, 0.9);
    let a = 0.0265;
    let centres = [Vec3::new(a, 0.004, a), Vec3::new(-a, 0.004, a), Vec3::new(a, 0.004, -a), Vec3::new(-a, 0.004, -a)];
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.026, 0.002, 0.026))), MeshMaterial3d(board), Transform::from_xyz(0.0, 0.0, 0.0)));
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.024, 0.012, 0.034))), MeshMaterial3d(canopy), Transform::from_xyz(0.0, 0.009, 0.0)));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.004, 0.004))), MeshMaterial3d(lens), Transform::from_xyz(0.0, 0.011, -0.018).with_rotation(Quat::from_rotation_x(1.31))));
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.012, 0.006, 0.045))), MeshMaterial3d(batt), Transform::from_xyz(0.0, -0.005, 0.0)));
    for c in centres {
        parent.spawn((Mesh3d(meshes.add(Torus::new(0.017, 0.0195))), MeshMaterial3d(duct.clone()), Transform::from_translation(c).with_scale(Vec3::new(1.0, 2.6, 1.0))));
        parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.0045, 0.006))), MeshMaterial3d(motor.clone()), Transform::from_translation(c - Vec3::Y * 0.002)));
    }
    props(parent, meshes, mats, &centres.map(|c| c + Vec3::Y * 0.002), 0.0175, Color::srgb(0.9, 0.9, 0.95), blades, 3);
}

fn five_inch_model(parent: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, blades: bool) {
    let carbon = mat(mats, Color::srgb(0.035, 0.035, 0.04), 0.35, 0.2);
    let alu = mat(mats, Color::srgb(0.7, 0.15, 0.2), 0.3, 0.9);
    let bell = mat(mats, Color::srgb(0.2, 0.2, 0.22), 0.25, 0.9);
    let tpu = mat(mats, Color::srgb(0.95, 0.4, 0.05), 0.7, 0.0);
    let lens = mat(mats, Color::srgb(0.02, 0.02, 0.03), 0.08, 0.6);
    let wrap = mat(mats, Color::srgb(0.12, 0.35, 0.8), 0.45, 0.0);
    let strap = mat(mats, Color::srgb(0.15, 0.15, 0.15), 0.9, 0.0);
    let stack = mat(mats, Color::srgb(0.05, 0.2, 0.08), 0.6, 0.0);
    let a = 0.078;
    let centres = [Vec3::new(a, 0.0, a), Vec3::new(-a, 0.0, a), Vec3::new(a, 0.0, -a), Vec3::new(-a, 0.0, -a)];
    // arms (one-piece X), bottom plate, top plate on standoffs
    let arm = meshes.add(Cuboid::new(0.024, 0.005, 0.235));
    for yaw in [45f32, -45.0] {
        parent.spawn((Mesh3d(arm.clone()), MeshMaterial3d(carbon.clone()), Transform::from_rotation(Quat::from_rotation_y(yaw.to_radians()))));
    }
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.045, 0.004, 0.11))), MeshMaterial3d(carbon.clone()), Transform::from_xyz(0.0, 0.0, 0.0)));
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.04, 0.002, 0.095))), MeshMaterial3d(carbon.clone()), Transform::from_xyz(0.0, 0.029, 0.0)));
    for (x, z) in [(0.016, 0.04), (-0.016, 0.04), (0.016, -0.04), (-0.016, -0.04)] {
        parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.0025, 0.028))), MeshMaterial3d(alu.clone()), Transform::from_xyz(x, 0.015, z)));
    }
    // flight controller / ESC stack
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.03, 0.012, 0.03))), MeshMaterial3d(stack), Transform::from_xyz(0.0, 0.009, 0.005)));
    // camera in a TPU cage at the front, tilted up
    let tilt = Quat::from_rotation_x(30f32.to_radians());
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.021, 0.021, 0.02))), MeshMaterial3d(tpu.clone()), Transform::from_xyz(0.0, 0.016, -0.05).with_rotation(tilt)));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.007, 0.01))), MeshMaterial3d(lens), Transform::from_xyz(0.0, 0.019, -0.062).with_rotation(tilt * Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    // battery strapped on top, antenna out the back
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.035, 0.034, 0.075))), MeshMaterial3d(wrap), Transform::from_xyz(0.0, 0.048, 0.008)));
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.038, 0.036, 0.012))), MeshMaterial3d(strap.clone()), Transform::from_xyz(0.0, 0.048, 0.0)));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.0025, 0.07))), MeshMaterial3d(tpu.clone()), Transform::from_xyz(0.0, 0.02, 0.07).with_rotation(Quat::from_rotation_x(-0.9))));
    for c in centres {
        parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.014, 0.012))), MeshMaterial3d(bell.clone()), Transform::from_translation(c + Vec3::Y * 0.009)));
        parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.0145, 0.004))), MeshMaterial3d(alu.clone()), Transform::from_translation(c + Vec3::Y * 0.004)));
    }
    props(parent, meshes, mats, &centres.map(|c| c + Vec3::Y * 0.019), 0.065, Color::srgb(0.95, 0.2, 0.55), blades, 3);
}

/// Airfoil section as (fraction of chord from the leading edge, fraction of thickness): over the
/// top to the trailing edge (index 4), back along the bottom.
const SECTION: [(f32, f32); 8] = [(0.0, 0.0), (0.06, 0.45), (0.3, 0.5), (0.7, 0.3), (1.0, 0.0), (0.7, -0.15), (0.3, -0.3), (0.06, -0.3)];

/// Height of the section's top (or bottom) surface at chord fraction `f`.
fn section_y(upper: bool, f: f32) -> f32 {
    let s = SECTION;
    let pts = if upper { [s[0], s[1], s[2], s[3], s[4]] } else { [s[0], s[7], s[6], s[5], s[4]] };
    for w in pts.windows(2) {
        if f <= w[1].0 {
            let t = (f - w[0].0) / (w[1].0 - w[0].0).max(1e-6);
            return w[0].1 + (w[1].1 - w[0].1) * t.clamp(0.0, 1.0);
        }
    }
    0.0
}

/// One spanwise station of a lofted panel: x, leading edge z, chord, thickness, and the chord
/// fraction the section ends at (1 = whole; less where a control surface takes the rest).
#[derive(Clone, Copy)]
struct Station {
    x: f32,
    le: f32,
    chord: f32,
    thick: f32,
    cut: f32,
}

/// A closed panel through the stations (spanning +X, chord along +Z; -X when mirrored).
/// Two stations at the same x with different cuts make the step at a control surface's end.
fn loft(stations: &[Station], mirror: bool) -> Mesh {
    use bevy::mesh::{Indices, PrimitiveTopology};
    let n = SECTION.len() as u32;
    let mut pos: Vec<[f32; 3]> = Vec::new();
    for st in stations {
        for (i, &(fz, fy)) in SECTION.iter().enumerate() {
            let (fz, fy) = if fz <= st.cut {
                (fz, fy)
            } else if i == 4 {
                (st.cut, 0.5 * (section_y(true, st.cut) + section_y(false, st.cut)))
            } else {
                (st.cut, section_y(i < 4, st.cut))
            };
            pos.push([if mirror { -st.x } else { st.x }, fy * st.thick, st.le + fz * st.chord]);
        }
    }
    let mut idx: Vec<u32> = Vec::new();
    for k in 0..stations.len() as u32 - 1 {
        let (a, b) = (k * n, (k + 1) * n);
        for i in 0..n {
            let j = (i + 1) % n;
            idx.extend_from_slice(&[a + i, a + j, b + i, a + j, b + j, b + i]);
        }
    }
    let last = (stations.len() as u32 - 1) * n;
    for i in 1..n - 1 {
        idx.extend_from_slice(&[0, i + 1, i, last, last + i, last + i + 1]);
    }
    // drop the slivers where a cut section's points coincide
    let mut tris: Vec<u32> = Vec::new();
    for t in idx.chunks(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(pos[i as usize]));
        if (b - a).cross(c - a).length_squared() > 1e-14 {
            if mirror {
                tris.extend_from_slice(&[t[0], t[2], t[1]]);
            } else {
                tris.extend_from_slice(t);
            }
        }
    }
    let mut m = Mesh::new(PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::default());
    m.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
    m.insert_indices(Indices::U32(tris));
    m.duplicate_vertices();
    m.compute_flat_normals();
    m
}

/// A control surface: a wedge from its hinge line (thick) to the trailing edge (thin), spanning
/// local X, hinged at z = 0 and reaching back along +Z.
fn wedge(span: f32, chord: f32, thick: f32) -> Mesh {
    use bevy::mesh::{Indices, PrimitiveTopology};
    let (h, t, te) = (span * 0.5, thick * 0.5, 0.0006);
    let mut pos = Vec::new();
    for x in [-h, h] {
        pos.extend_from_slice(&[[x, t, 0.0], [x, te, chord], [x, -te, chord], [x, -t, 0.0]]);
    }
    let mut idx = vec![0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7];
    for i in 0..4u32 {
        let j = (i + 1) % 4;
        idx.extend_from_slice(&[i, j, 4 + i, j, 4 + j, 4 + i]);
    }
    let mut m = Mesh::new(PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::default());
    m.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
    m.insert_indices(Indices::U32(idx));
    m.duplicate_vertices();
    m.compute_flat_normals();
    m
}

/// A moving control surface, deflected from the plane's servo positions (`QuadState::surfaces`:
/// aileron, elevator, rudder): angle = clamp(mix . surfaces) * max, trailing edge down for +.
#[derive(Component)]
pub struct ControlSurface {
    base: Quat,
    mix: Vec3,
    max: f32,
}

/// The control surface on a wing or tail half: hinged along the trailing edge from `from` to
/// `to` (m out from the root), `chord` deep. `mix` and `max_deg` as in `ControlSurface`.
struct Surf {
    from: f32,
    to: f32,
    chord: f32,
    mix: Vec3,
    max_deg: f32,
}

/// One half of a wing or tail: a trapezoid panel along +X (-X when `side` < 0) with its root at
/// the origin of `at`, leading edge swept back by `-sweep` (rad; + sweeps forward), and an
/// optional control surface cut out of the trailing edge.
#[allow(clippy::too_many_arguments)]
fn wing_half(
    p: &mut ChildSpawnerCommands,
    meshes: &mut Assets<Mesh>,
    skin: &Handle<StandardMaterial>,
    surf_mat: &Handle<StandardMaterial>,
    side: f32,
    at: Transform,
    (span, root, tip, thick, sweep): (f32, f32, f32, f32, f32),
    surf: Option<Surf>,
) {
    let chord = |x: f32| root + (tip - root) * x / span;
    let th = |x: f32| thick * (1.0 - 0.3 * x / span);
    let le = |x: f32| -x * sweep.tan() - 0.35 * chord(x);
    let full = |x: f32| Station { x, le: le(x), chord: chord(x), thick: th(x), cut: 1.0 };
    let mirror = side < 0.0;
    p.spawn((at, Visibility::default())).with_children(|c| {
        let Some(s) = surf else {
            c.spawn((Mesh3d(meshes.add(loft(&[full(0.0), full(span)], mirror))), MeshMaterial3d(skin.clone())));
            return;
        };
        let (from, to) = (s.from.clamp(0.0, span), s.to.clamp(0.0, span));
        let cut_at = |x: f32| (1.0 - s.chord / chord(x)).clamp(0.3, 1.0);
        let cut = |x: f32| Station { cut: cut_at(x), ..full(x) };
        let mut st = Vec::new();
        if from > 0.0 {
            st.extend_from_slice(&[full(0.0), full(from)]);
        }
        st.extend_from_slice(&[cut(from), cut(to)]);
        if to < span {
            st.extend_from_slice(&[full(to), full(span)]);
        }
        c.spawn((Mesh3d(meshes.add(loft(&st, mirror))), MeshMaterial3d(skin.clone())));

        // the hinge line, mid-thickness at the cut
        let hinge = |x: f32| {
            let f = cut_at(x);
            let y = 0.5 * (section_y(true, f) + section_y(false, f)) * th(x);
            Vec3::new(x * side, y, le(x) + f * chord(x))
        };
        let (h0, h1) = (hinge(from), hinge(to));
        let along = if mirror { h0 - h1 } else { h1 - h0 };
        let ax = along.normalize();
        let az = (Vec3::Z - ax * ax.z).normalize();
        let ay = az.cross(ax);
        let base = Quat::from_mat3(&Mat3::from_cols(ax, ay, az));
        let mid = 0.5 * (from + to);
        let f = cut_at(mid);
        let depth = (section_y(true, f) - section_y(false, f)) * th(mid);
        c.spawn((ControlSurface { base, mix: s.mix, max: s.max_deg.to_radians() }, Transform::from_translation(0.5 * (h0 + h1)).with_rotation(base), Visibility::default()))
            .with_children(|h| {
                h.spawn((Mesh3d(meshes.add(wedge(along.length(), s.chord, depth))), MeshMaterial3d(surf_mat.clone())));
            });
    });
}

/// Move the flown plane's control surfaces to its servo positions.
pub fn animate_surfaces(
    q: Res<crate::quad::QuadState>,
    model: Query<Entity, With<crate::quad::Quad>>,
    children: Query<&Children>,
    mut surfaces: Query<(&ControlSurface, &mut Transform)>,
) {
    for root in &model {
        for e in children.iter_descendants(root) {
            if let Ok((s, mut t)) = surfaces.get_mut(e) {
                let rot = s.base * Quat::from_rotation_x(s.mix.dot(q.surfaces).clamp(-1.0, 1.0) * s.max);
                if t.rotation != rot {
                    t.rotation = rot;
                }
            }
        }
    }
}

/// A prop disc (or blades) at `hub` spinning about the fuselage axis.
fn axial_prop(p: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, hub: Vec3, radius: f32, color: Color, blades: bool) {
    // the shared prop helper spins props about their local Y: stand it up so Y points backwards
    p.spawn((Transform::from_translation(hub).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)), Visibility::default())).with_children(|p| {
        props(p, meshes, mats, &[Vec3::ZERO], radius, color, blades, 2);
    });
}

fn dolphin_model(parent: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, blades: bool) {
    let foam = mat(mats, Color::srgb(0.9, 0.9, 0.88), 0.8, 0.0);
    let surface = mat(mats, Color::srgb(0.78, 0.79, 0.8), 0.75, 0.0);
    let grey = mat(mats, Color::srgb(0.3, 0.32, 0.35), 0.7, 0.0);
    let accent = mat(mats, Color::srgb(0.95, 0.35, 0.05), 0.6, 0.0);
    let carbon = mat(mats, Color::srgb(0.03, 0.03, 0.035), 0.35, 0.2);
    let lens = mat(mats, Color::srgb(0.02, 0.02, 0.03), 0.08, 0.6);
    let bell = mat(mats, Color::srgb(0.2, 0.2, 0.22), 0.25, 0.9);
    let sphere = meshes.add(Sphere::new(1.0).mesh().uv(32, 18));
    // fuselage pod with the camera in the nose, and the canopy hatch
    parent.spawn((Mesh3d(sphere.clone()), MeshMaterial3d(foam.clone()), Transform::from_xyz(0.0, 0.0, -0.06).with_scale(Vec3::new(0.068, 0.07, 0.27))));
    parent.spawn((Mesh3d(sphere.clone()), MeshMaterial3d(grey.clone()), Transform::from_xyz(0.0, 0.035, -0.12).with_scale(Vec3::new(0.05, 0.045, 0.14))));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.012, 0.02))), MeshMaterial3d(lens), Transform::from_xyz(0.0, 0.02, -0.315).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    // forward-swept wing panels on top of the pod, orange tips, ailerons on the outer trailing edge
    let sweep = 7f32.to_radians();
    for side in [1.0f32, -1.0] {
        let ail = Surf { from: 0.12, to: 0.34, chord: 0.04, mix: Vec3::new(-side, 0.0, 0.0), max_deg: 22.0 };
        wing_half(parent, meshes, &foam, &surface, side, Transform::from_xyz(side * 0.03, 0.05, 0.02), (0.39, 0.2, 0.13, 0.024, sweep), Some(ail));
        parent.spawn((
            Mesh3d(meshes.add(Cuboid::new(0.05, 0.016, 0.12))),
            MeshMaterial3d(accent.clone()),
            Transform::from_xyz(side * 0.39, 0.05, 0.02 - 0.37 * sweep.tan() + 0.01),
        ));
    }
    // tail boom and V-tail
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.009, 0.36))), MeshMaterial3d(carbon.clone()), Transform::from_xyz(0.0, 0.0, 0.3).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    for side in [1.0f32, -1.0] {
        // ruddervators raised 35 deg above the horizontal, swept back: both up for nose up, both
        // to the right for nose right
        let rv = Surf { from: 0.015, to: 0.14, chord: 0.03, mix: Vec3::new(0.0, -1.0, side), max_deg: 25.0 };
        let at = Transform::from_xyz(side * 0.008, 0.005, 0.46).with_rotation(Quat::from_rotation_z(side * 35f32.to_radians()));
        wing_half(parent, meshes, &foam, &surface, side, at, (0.15, 0.1, 0.06, 0.01, -0.35), Some(rv));
    }
    // pusher motor on a pylon behind the wing, prop disc above the boom
    let hub = Vec3::new(0.0, 0.11, 0.17);
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.02, 0.07, 0.05))), MeshMaterial3d(foam.clone()), Transform::from_xyz(0.0, 0.07, 0.13)));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.017, 0.03))), MeshMaterial3d(bell), Transform::from_translation(hub - Vec3::Z * 0.01).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    axial_prop(parent, meshes, mats, hub + Vec3::Z * 0.012, 0.089, Color::srgb(0.1, 0.1, 0.1), blades);
}

fn arwing_model(parent: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, blades: bool) {
    let skin = mat(mats, Color::srgb(0.12, 0.13, 0.15), 0.55, 0.0);
    let surface = mat(mats, Color::srgb(0.95, 0.75, 0.1), 0.6, 0.0);
    let pod = mat(mats, Color::srgb(0.85, 0.85, 0.87), 0.5, 0.0);
    let lens = mat(mats, Color::srgb(0.02, 0.02, 0.03), 0.08, 0.6);
    let bell = mat(mats, Color::srgb(0.2, 0.2, 0.22), 0.25, 0.9);
    let sphere = meshes.add(Sphere::new(1.0).mesh().uv(32, 18));
    // centre pod (battery and electronics) with the camera in its nose
    parent.spawn((Mesh3d(sphere.clone()), MeshMaterial3d(pod.clone()), Transform::from_xyz(0.0, 0.005, -0.04).with_scale(Vec3::new(0.065, 0.05, 0.25))));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.011, 0.02))), MeshMaterial3d(lens), Transform::from_xyz(0.0, 0.02, -0.285).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    // swept wing halves with full-span elevons (yellow), winglets at the tips
    let (span, root, tip, sweep) = (0.46, 0.3, 0.15, -28f32.to_radians());
    for side in [1.0f32, -1.0] {
        let elevon = Surf { from: 0.06, to: 0.45, chord: 0.055, mix: Vec3::new(-side, -1.0, 0.0), max_deg: 22.0 };
        wing_half(parent, meshes, &skin, &surface, side, Transform::from_xyz(side * 0.04, 0.0, 0.0), (span, root, tip, 0.035, sweep), Some(elevon));
        let tip_mid = Vec3::new(side * (0.04 + span), 0.0, -span * sweep.tan());
        let up = Quat::from_rotation_z(side * 85f32.to_radians());
        wing_half(parent, meshes, &skin, &surface, side, Transform::from_translation(tip_mid + Vec3::Z * 0.01).with_rotation(up), (0.1, 0.13, 0.07, 0.008, -35f32.to_radians()), None);
    }
    // pusher motor at the back of the pod, between the wing roots
    let hub = Vec3::new(0.0, 0.01, 0.235);
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.016, 0.03))), MeshMaterial3d(bell), Transform::from_translation(hub - Vec3::Z * 0.02).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    axial_prop(parent, meshes, mats, hub, 0.089, Color::srgb(0.1, 0.1, 0.1), blades);
}

fn glider_model(parent: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, blades: bool) {
    let skin = mat(mats, Color::srgb(0.93, 0.93, 0.95), 0.6, 0.0);
    let surface = mat(mats, Color::srgb(0.85, 0.15, 0.12), 0.6, 0.0);
    let canopy = mat(mats, Color::srgb(0.08, 0.1, 0.14), 0.15, 0.3);
    let carbon = mat(mats, Color::srgb(0.03, 0.03, 0.035), 0.35, 0.2);
    let lens = mat(mats, Color::srgb(0.02, 0.02, 0.03), 0.08, 0.6);
    let spinner = mat(mats, Color::srgb(0.7, 0.7, 0.72), 0.3, 0.9);
    let sphere = meshes.add(Sphere::new(1.0).mesh().uv(32, 18));
    // slim fuselage, canopy with the FPV camera, carbon boom to the tail
    parent.spawn((Mesh3d(sphere.clone()), MeshMaterial3d(skin.clone()), Transform::from_xyz(0.0, 0.0, -0.2).with_scale(Vec3::new(0.045, 0.055, 0.33))));
    parent.spawn((Mesh3d(sphere.clone()), MeshMaterial3d(canopy), Transform::from_xyz(0.0, 0.035, -0.3).with_scale(Vec3::new(0.035, 0.032, 0.12))));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.009, 0.016))), MeshMaterial3d(lens), Transform::from_xyz(0.0, 0.05, -0.425).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.008, 0.62))), MeshMaterial3d(carbon), Transform::from_xyz(0.0, 0.0, 0.38).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    // long wings on top with a little dihedral, ailerons on the outer half
    for side in [1.0f32, -1.0] {
        let ail = Surf { from: 0.34, to: 0.7, chord: 0.04, mix: Vec3::new(-side, 0.0, 0.0), max_deg: 20.0 };
        let at = Transform::from_xyz(side * 0.02, 0.055, -0.15).with_rotation(Quat::from_rotation_z(side * 3f32.to_radians()));
        wing_half(parent, meshes, &skin, &surface, side, at, (0.73, 0.2, 0.12, 0.022, -2f32.to_radians()), Some(ail));
    }
    // conventional tail: stabiliser with the elevator, fin with the rudder
    for side in [1.0f32, -1.0] {
        let elev = Surf { from: 0.0, to: 0.21, chord: 0.035, mix: Vec3::new(0.0, -1.0, 0.0), max_deg: 25.0 };
        wing_half(parent, meshes, &skin, &surface, side, Transform::from_xyz(side * 0.008, 0.0, 0.68), (0.21, 0.11, 0.07, 0.008, -10f32.to_radians()), Some(elev));
    }
    let rudder = Surf { from: 0.015, to: 0.15, chord: 0.045, mix: Vec3::new(0.0, 0.0, 1.0), max_deg: 25.0 };
    let fin = Transform::from_xyz(0.0, 0.006, 0.68).with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
    wing_half(parent, meshes, &skin, &surface, 1.0, fin, (0.16, 0.13, 0.07, 0.008, -25f32.to_radians()), Some(rudder));
    // folding prop on a spinner in the nose
    let hub = Vec3::new(0.0, 0.0, -0.545);
    parent.spawn((Mesh3d(sphere), MeshMaterial3d(spinner), Transform::from_translation(hub + Vec3::Z * 0.01).with_scale(Vec3::new(0.017, 0.017, 0.03))));
    axial_prop(parent, meshes, mats, hub, 0.114, Color::srgb(0.08, 0.08, 0.08), blades);
}
