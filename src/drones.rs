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
}

pub fn all() -> [Drone; 4] {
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
        },
        // its specs, name and physics come from the parts in [build] (builder.rs)
        Drone { id: "custom", name: "Custom build", short: "Custom build", craft: "CUSTOM", blurb: "", specs: &[], uptilt: 25.0, quad: QuadConfig::default, vtx_dbm: 25.0, size: 0.2 },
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

/// A thin wing/tail panel: trapezoid planform with a rounded-ish section (a flattened box with
/// bevelled edges is enough at FPV distances). Spans along +X from the root, chord along Z.
fn panel(span: f32, root: f32, tip: f32, thick: f32, sweep: f32, mirror: bool) -> Mesh {
    use bevy::mesh::{Indices, PrimitiveTopology};
    let lead = |x: f32| -x * sweep.tan();
    // section points (z offset fraction of chord, y fraction of thickness): leading edge rounded
    let section = [(0.0, 0.0), (0.06, 0.45), (0.3, 0.5), (0.7, 0.3), (1.0, 0.0), (0.7, -0.15), (0.3, -0.3), (0.06, -0.3)];
    let mut pos = Vec::new();
    let mut idx = Vec::new();
    for (k, x) in [0.0, span].into_iter().enumerate() {
        let chord = if k == 0 { root } else { tip };
        let z0 = lead(x) - chord * 0.35;
        for (fz, fy) in section {
            pos.push([if mirror { -x } else { x }, fy * thick * if k == 0 { 1.0 } else { 0.7 }, z0 + fz * chord]);
        }
    }
    let n = section.len() as u32;
    for i in 0..n {
        let j = (i + 1) % n;
        idx.extend_from_slice(&[i, j, n + i, j, n + j, n + i]);
    }
    for i in 1..n - 1 {
        idx.extend_from_slice(&[0, i + 1, i, n, n + i, n + i + 1]);
    }
    if mirror {
        for t in idx.chunks_mut(3) {
            t.swap(1, 2);
        }
    }
    let mut m = Mesh::new(PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::default());
    m.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
    m.insert_indices(Indices::U32(idx));
    m.duplicate_vertices();
    m.compute_flat_normals();
    m
}

fn dolphin_model(parent: &mut ChildSpawnerCommands, meshes: &mut Assets<Mesh>, mats: &mut Assets<StandardMaterial>, blades: bool) {
    let foam = mat(mats, Color::srgb(0.9, 0.9, 0.88), 0.8, 0.0);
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
    // forward-swept wing panels on top of the pod, orange tips
    let sweep = 7f32.to_radians();
    for side in [1.0f32, -1.0] {
        let wing = meshes.add(panel(0.39, 0.2, 0.13, 0.024, sweep, side < 0.0));
        parent.spawn((Mesh3d(wing), MeshMaterial3d(foam.clone()), Transform::from_xyz(side * 0.03, 0.05, 0.02)));
        parent.spawn((
            Mesh3d(meshes.add(Cuboid::new(0.05, 0.016, 0.12))),
            MeshMaterial3d(accent.clone()),
            Transform::from_xyz(side * 0.39, 0.05, 0.02 - 0.37 * sweep.tan() + 0.01),
        ));
        // aileron hinge line
        parent.spawn((
            Mesh3d(meshes.add(Cuboid::new(0.2, 0.006, 0.035))),
            MeshMaterial3d(grey.clone()),
            Transform::from_xyz(side * 0.24, 0.048, 0.07 - 0.24 * sweep.tan()).with_rotation(Quat::from_rotation_y(-side * sweep)),
        ));
    }
    // tail boom and V-tail
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.009, 0.36))), MeshMaterial3d(carbon.clone()), Transform::from_xyz(0.0, 0.0, 0.3).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    for side in [1.0f32, -1.0] {
        // ruddervators raised 35 deg above the horizontal, swept back
        let fin = meshes.add(panel(0.15, 0.1, 0.06, 0.01, -0.35, side < 0.0));
        parent.spawn((
            Mesh3d(fin),
            MeshMaterial3d(foam.clone()),
            Transform::from_xyz(side * 0.008, 0.005, 0.46).with_rotation(Quat::from_rotation_z(side * 35f32.to_radians())),
        ));
    }
    // pusher motor on a pylon behind the wing, prop disc above the boom
    let hub = Vec3::new(0.0, 0.11, 0.17);
    parent.spawn((Mesh3d(meshes.add(Cuboid::new(0.02, 0.07, 0.05))), MeshMaterial3d(foam.clone()), Transform::from_xyz(0.0, 0.07, 0.13)));
    parent.spawn((Mesh3d(meshes.add(Cylinder::new(0.017, 0.03))), MeshMaterial3d(bell), Transform::from_translation(hub - Vec3::Z * 0.01).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))));
    // the shared prop helper spins props about their local Y: stand it up so Y points backwards
    parent.spawn((Transform::from_translation(hub + Vec3::Z * 0.012).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)), Visibility::default())).with_children(|p| {
        props(p, meshes, mats, &[Vec3::ZERO], 0.089, Color::srgb(0.1, 0.1, 0.1), blades, 2);
    });
}
