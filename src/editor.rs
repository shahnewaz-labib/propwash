//! The map editor (F4 in flight): fly a free camera round the map, click things to select them,
//! move, turn, resize and re-material them, add boxes, cylinders and gates, move the launch,
//! and save the map file. The sim is paused; while you edit, the map is shown lit live (quick
//! to rebuild), and it's baked again when you leave.
//!
//! Camera: WASD, R/F up/down, hold the right mouse button to look, Shift faster.
//! Selection: click. Arrows / PgUp PgDn move (Shift x10, Ctrl x0.1), Q/E turn, T/G tilt,
//! [ ] width, ; ' height, , . depth, M material, Ctrl+D duplicate, Delete.
//! New: N box, Y cylinder, B gate (where you're looking). P puts the launch here.
//! Ctrl+Z undo, Ctrl+S save, F4 back to flying. `--edit` (with `--map`) starts in the editor.

use crate::config::Config;
use crate::geom::Solid;
use crate::world::{BoxDef, CylDef, GateDef, MapFile};
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sel {
    Box(usize),
    Cyl(usize),
    Gate(usize),
    Spawn,
}

#[derive(Resource, Default)]
pub struct Editor {
    pub active: bool,
    pub map: Option<MapFile>,
    path: String,
    /// The file's leading comment (kept when saving).
    header: String,
    pub sel: Option<Sel>,
    undo: Vec<MapFile>,
    cam: Transform,
    look: Vec2,
    /// A rebuild is due (the preview), and when the last one was.
    dirty: bool,
    last_build: f32,
    changed: bool,
    pub unsaved: bool,
    msg: Option<(String, f32)>,
    los_before: bool,
    /// `--edit`: open as soon as the map is up.
    pub open_on_start: bool,
}

#[derive(Component)]
struct Panel;

pub struct EditorPlugin;

impl Plugin for EditorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Editor>()
            .add_systems(Startup, spawn_panel)
            .add_systems(Update, (toggle.after(crate::settings::menu_input), (camera, edit, rebuild, draw, panel).chain().before(crate::hud::update_camera)).chain().run_if(in_state(crate::menu::AppState::Flying)))
            .add_systems(OnExit(crate::menu::AppState::Flying), leave);
    }
}

fn spawn_panel(mut commands: Commands) {
    commands.spawn((
        Panel,
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(15.0), ..default() },
        TextColor(Color::WHITE),
        BackgroundColor(Color::BLACK.with_alpha(0.6)),
        Node { position_type: PositionType::Absolute, left: px(10), top: px(10), max_width: percent(60), padding: UiRect::all(px(10)), ..default() },
        Visibility::Hidden,
        GlobalZIndex(32),
    ));
}

fn leave(mut ed: ResMut<Editor>, mut over: ResMut<crate::hud::CameraOverride>, mut vtime: ResMut<Time<Virtual>>) {
    if ed.active {
        ed.active = false;
        over.0 = None;
        vtime.unpause();
    }
}

/// The header comment of a map file (to keep it when saving).
fn header_of(text: &str) -> String {
    text.lines().take_while(|l| l.starts_with('#') || l.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

/// The map as the editor writes it.
pub fn to_text(map: &MapFile, header: &str) -> Result<String, String> {
    let body = toml::to_string_pretty(map).map_err(|e| e.to_string())?;
    let head = if header.trim().is_empty() { "# Edited in the propwash map editor. See maps/README.md.".to_string() } else { header.trim_end().to_string() };
    Ok(format!("{head}\n\n{body}"))
}

#[allow(clippy::too_many_arguments)]
fn toggle(
    keys: Res<ButtonInput<KeyCode>>,
    mut cfg: ResMut<Config>,
    menu: Res<crate::settings::MenuOpen>,
    playback: Res<crate::playback::Playback>,
    mut ed: ResMut<Editor>,
    cam: Query<&Transform, With<crate::hud::FpvCamera>>,
    mut over: ResMut<crate::hud::CameraOverride>,
    mut vtime: ResMut<Time<Virtual>>,
    mut los: ResMut<crate::video::LineOfSight>,
    mut save: ResMut<crate::settings::SaveRequested>,
) {
    let start = std::mem::take(&mut ed.open_on_start);
    if menu.0 || playback.active || !(keys.just_pressed(KeyCode::F4) || start) {
        return;
    }
    if ed.active {
        // back to flying: bake the edited map
        ed.active = false;
        over.0 = None;
        los.0 = ed.los_before;
        vtime.unpause();
        if ed.changed {
            ed.dirty = true;
        }
        if ed.unsaved {
            ed.msg = Some(("Not saved: F4 then Ctrl+S to keep the changes".into(), 4.0));
        }
        return;
    }
    let path = if cfg.map.is_empty() { "maps/house.toml".to_string() } else { cfg.map.clone() };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    match crate::world::parse_map_file(&path) {
        Ok(map) if map.terrain.is_some() => {
            ed.msg = Some(("Terrain maps can't be edited here (only their boxes would be): edit the file".into(), 4.0));
        }
        Ok(map) => {
            if cfg.map.is_empty() {
                cfg.map = path.clone();
                save.0 = true;
            }
            let t = cam.single().copied().unwrap_or_default();
            let (yaw, pitch, _) = t.rotation.to_euler(EulerRot::YXZ);
            *ed = Editor { active: true, map: Some(map), path, header: header_of(&text), cam: t, look: Vec2::new(yaw, pitch), los_before: los.0, dirty: true, ..default() };
            los.0 = true;
            vtime.pause();
        }
        Err(e) => ed.msg = Some((format!("Can't edit {path}: {e}"), 4.0)),
    }
}

#[allow(clippy::too_many_arguments)]
fn camera(
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    mut ed: ResMut<Editor>,
    mut over: ResMut<crate::hud::CameraOverride>,
) {
    if !ed.active {
        return;
    }
    let dt = time.delta_secs();
    if mouse.pressed(MouseButton::Right) {
        ed.look.x -= motion.delta.x * 0.004;
        ed.look.y = (ed.look.y - motion.delta.y * 0.004).clamp(-1.5, 1.5);
    }
    let rot = Quat::from_euler(EulerRot::YXZ, ed.look.x, ed.look.y, 0.0);
    let flat_f = Quat::from_rotation_y(ed.look.x) * Vec3::NEG_Z;
    let flat_r = Quat::from_rotation_y(ed.look.x) * Vec3::X;
    let k = |c: KeyCode| keys.pressed(c) as i32 as f32;
    let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    let mv = if ctrl { Vec3::ZERO } else { flat_f * (k(KeyCode::KeyW) - k(KeyCode::KeyS)) + flat_r * (k(KeyCode::KeyD) - k(KeyCode::KeyA)) + Vec3::Y * (k(KeyCode::KeyR) - k(KeyCode::KeyF)) };
    let speed = if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) { 12.0 } else { 3.0 };
    ed.cam.translation += mv * speed * dt;
    ed.cam.rotation = rot;
    over.0 = Some(ed.cam);
}

/// The ray under the mouse cursor (from the editor camera, through the video picture).
fn cursor_ray(window: &Window, cfg: &Config, cam: &Transform) -> Option<(Vec3, Vec3)> {
    let c = window.cursor_position()?;
    let (origin, size) = crate::osd::canvas(window, cfg.video.aspect());
    let uv = (c - origin) / size;
    if !(0.0..=1.0).contains(&uv.x) || !(0.0..=1.0).contains(&uv.y) {
        return None;
    }
    let lens = crate::video::lens_for(cfg, true);
    let t = (lens.render_vfov * 0.5).tan();
    let v = Vec3::new((uv.x * 2.0 - 1.0) * t * cfg.video.aspect(), (1.0 - uv.y * 2.0) * t, -1.0);
    Some((cam.translation, (cam.rotation * v).normalize()))
}

/// Distance along the ray to where it enters the solid (bisection on the segment test).
fn ray_hit(s: &Solid, o: Vec3, d: Vec3, max: f32) -> Option<f32> {
    if !s.segment_hits(o, o + d * max) {
        return None;
    }
    let (mut lo, mut hi) = (0.0, max);
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        if s.segment_hits(o, o + d * mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(hi)
}

/// The solids of one thing on the map (a box or cylinder with all its repeats; a gate's frame).
fn solids_of(map: &MapFile, sel: Sel) -> Vec<Solid> {
    match sel {
        Sel::Box(i) => map.boxes.get(i).and_then(|b| b.solids(None).ok()).unwrap_or_default(),
        Sel::Cyl(i) => map.cylinders.get(i).map(|c| c.solids(None)).unwrap_or_default(),
        Sel::Gate(i) => {
            let g = map.gate_list();
            g.get(i).map(|g| vec![Solid::new(g.center, Vec3::new(g.width * 0.5 + 0.06, g.height * 0.5 + 0.06, 0.1), g.rot, false)]).unwrap_or_default()
        }
        Sel::Spawn => {
            let p = Vec3::new(map.spawn[0], map.spawn_height + 0.1, map.spawn[1]);
            vec![Solid::new(p, Vec3::splat(0.15), Quat::IDENTITY, false)]
        }
    }
}

fn everything(map: &MapFile) -> Vec<Sel> {
    let mut v: Vec<Sel> = (0..map.boxes.len()).map(Sel::Box).collect();
    v.extend((0..map.cylinders.len()).map(Sel::Cyl));
    v.extend((0..map.gates.len()).map(Sel::Gate));
    v.push(Sel::Spawn);
    v
}

/// What the ray hits first, and where.
pub fn pick(map: &MapFile, o: Vec3, d: Vec3) -> Option<(Sel, Vec3)> {
    let mut best: Option<(f32, Sel)> = None;
    for sel in everything(map) {
        for s in solids_of(map, sel) {
            if let Some(t) = ray_hit(&s, o, d, 500.0) {
                // gates and the launch win over what's behind them at about the same distance
                let t = if matches!(sel, Sel::Gate(_) | Sel::Spawn) { t - 0.05 } else { t };
                if best.is_none_or(|b| t < b.0) {
                    best = Some((t, sel));
                }
            }
        }
    }
    best.map(|(t, s)| (s, o + d * t))
}

/// A box in centre + size form (so moving, turning and resizing are simple).
fn centred(b: &mut BoxDef) {
    if let (Some(a), Some(c)) = (b.min, b.max) {
        let (a, c) = (Vec3::from(a), Vec3::from(c));
        b.center = Some(((a + c) * 0.5).to_array());
        b.size = Some((a - c).abs().to_array());
        b.min = None;
        b.max = None;
    }
}

/// Apply one edit to the selection: move by `mv`, turn by `yaw`/`tilt` (degrees), grow by `grow`.
pub fn apply(map: &mut MapFile, sel: Sel, mv: Vec3, yaw: f32, tilt: f32, grow: Vec3) {
    match sel {
        Sel::Box(i) => {
            let Some(b) = map.boxes.get_mut(i) else { return };
            centred(b);
            let c = Vec3::from(b.center.unwrap_or_default()) + mv;
            let s = (Vec3::from(b.size.unwrap_or([1.0; 3])) + grow).max(Vec3::splat(0.01));
            b.center = Some(round3(c));
            b.size = Some(round3(s));
            b.yaw = (b.yaw + yaw).rem_euclid(360.0);
            b.pitch = (b.pitch + tilt).clamp(-89.0, 89.0);
        }
        Sel::Cyl(i) => {
            let Some(c) = map.cylinders.get_mut(i) else { return };
            c.base = round3(Vec3::from(c.base) + mv);
            c.radius = (c.radius + grow.x * 0.5 + grow.z * 0.5).max(0.005);
            c.height = (c.height + grow.y).max(0.01);
        }
        Sel::Gate(i) => {
            let Some(g) = map.gates.get_mut(i) else { return };
            g.center = round3(Vec3::from(g.center) + mv);
            g.yaw = (g.yaw + yaw).rem_euclid(360.0);
            g.size = [(g.size[0] + grow.x).max(0.1), (g.size[1] + grow.y).max(0.1)];
        }
        Sel::Spawn => {
            map.spawn = [map.spawn[0] + mv.x, map.spawn[1] + mv.z];
            map.spawn_height = (map.spawn_height + mv.y).max(0.0);
            map.spawn_yaw = (map.spawn_yaw + yaw).rem_euclid(360.0);
        }
    }
}

fn round3(v: Vec3) -> [f32; 3] {
    (v * 1000.0).round().to_array().map(|x| x / 1000.0)
}

#[allow(clippy::too_many_arguments)]
fn edit(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut cfg: ResMut<Config>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut ed: ResMut<Editor>,
) {
    if !ed.active {
        return;
    }
    let Some(mut map) = ed.map.clone() else { return };
    let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    let ray = window.single().ok().and_then(|w| cursor_ray(w, &cfg, &ed.cam));
    let mut changed = false;
    let before = map.clone();

    // click: select what's under the cursor
    if mouse.just_pressed(MouseButton::Left) {
        if let Some((o, d)) = ray {
            ed.sel = pick(&map, o, d).map(|(s, _)| s);
        }
    }
    // where new things go: on what the cursor points at, or in front of the camera
    let place = ray.and_then(|(o, d)| pick(&map, o, d).map(|(_, p)| p)).unwrap_or(ed.cam.translation + ed.cam.rotation * Vec3::NEG_Z * 4.0);
    let flat = Quat::from_rotation_y(ed.look.x);
    let mat = map.materials.keys().next().cloned().unwrap_or_default();
    let last_mat = match ed.sel {
        Some(Sel::Box(i)) => map.boxes.get(i).map(|b| b.mat.clone()),
        Some(Sel::Cyl(i)) => map.cylinders.get(i).map(|c| c.mat.clone()),
        _ => None,
    }
    .unwrap_or(mat);
    if !ctrl && keys.just_pressed(KeyCode::KeyN) {
        map.boxes.push(BoxDef { min: None, max: None, center: Some(round3(place + Vec3::Y * 0.5)), size: Some([1.0, 1.0, 1.0]), yaw: 0.0, pitch: 0.0, roll: 0.0, mat: last_mat.clone(), repeat: None, agl: false });
        ed.sel = Some(Sel::Box(map.boxes.len() - 1));
        changed = true;
    }
    if !ctrl && keys.just_pressed(KeyCode::KeyY) {
        map.cylinders.push(CylDef { base: round3(place), radius: 0.15, height: 1.5, axis: "y".into(), mat: last_mat.clone(), repeat: None, agl: false });
        ed.sel = Some(Sel::Cyl(map.cylinders.len() - 1));
        changed = true;
    }
    if !ctrl && keys.just_pressed(KeyCode::KeyB) {
        let (yaw, _, _) = ed.cam.rotation.to_euler(EulerRot::YXZ);
        map.gates.push(GateDef {
            center: round3(place + Vec3::Y * 1.0),
            facing: "z".into(),
            yaw: (yaw.to_degrees()).round().rem_euclid(360.0),
            size: [1.4, 1.4],
            frame: "solid".into(),
            shape: "square".into(),
            via: Vec::new(),
            agl: false,
        });
        ed.sel = Some(Sel::Gate(map.gates.len() - 1));
        changed = true;
    }
    if !ctrl && keys.just_pressed(KeyCode::KeyP) {
        let (yaw, _, _) = ed.cam.rotation.to_euler(EulerRot::YXZ);
        let below = pick(&map, ed.cam.translation, Vec3::NEG_Y).map_or(Vec3::new(ed.cam.translation.x, 0.0, ed.cam.translation.z), |(_, p)| p);
        map.spawn = [below.x, below.z];
        map.spawn_height = below.y.max(0.0);
        map.spawn_yaw = yaw.to_degrees().round().rem_euclid(360.0);
        ed.sel = Some(Sel::Spawn);
        changed = true;
    }

    if let Some(sel) = ed.sel {
        let step = if shift { 1.0 } else if ctrl { 0.01 } else { 0.1 };
        let p = |k: KeyCode| keys.just_pressed(k) as i32 as f32;
        let mv = flat * Vec3::NEG_Z * (p(KeyCode::ArrowUp) - p(KeyCode::ArrowDown)) + flat * Vec3::X * (p(KeyCode::ArrowRight) - p(KeyCode::ArrowLeft)) + Vec3::Y * (p(KeyCode::PageUp) - p(KeyCode::PageDown));
        // (arrows move along the camera's view, snapped to the nearest axis)
        let snap = |v: Vec3| if v.x.abs() > v.z.abs() { Vec3::new(v.x.signum(), 0.0, 0.0) * v.length() } else if v.z.abs() > 0.0 { Vec3::new(0.0, 0.0, v.z.signum()) * v.length() } else { Vec3::ZERO };
        let mv = snap(Vec3::new(mv.x, 0.0, mv.z)) + Vec3::Y * mv.y;
        let deg = if shift { 45.0 } else if ctrl { 1.0 } else { 15.0 };
        let yaw = (p(KeyCode::KeyQ) - p(KeyCode::KeyE)) * deg;
        let tilt = if ctrl { 0.0 } else { (p(KeyCode::KeyT) - p(KeyCode::KeyG)) * deg / 3.0 };
        let grow = Vec3::new(p(KeyCode::BracketRight) - p(KeyCode::BracketLeft), p(KeyCode::Quote) - p(KeyCode::Semicolon), p(KeyCode::Period) - p(KeyCode::Comma)) * step;
        if mv != Vec3::ZERO || yaw != 0.0 || tilt != 0.0 || grow != Vec3::ZERO {
            apply(&mut map, sel, mv * step, yaw, tilt, grow);
            changed = true;
        }
        if !ctrl && keys.just_pressed(KeyCode::KeyM) {
            let names: Vec<String> = map.materials.keys().cloned().collect();
            let next = |cur: &str| {
                let i = names.iter().position(|n| n == cur).unwrap_or(0) as i32 + if shift { -1 } else { 1 };
                names[i.rem_euclid(names.len().max(1) as i32) as usize].clone()
            };
            if !names.is_empty() {
                match sel {
                    Sel::Box(i) => map.boxes[i].mat = next(&map.boxes[i].mat),
                    Sel::Cyl(i) => map.cylinders[i].mat = next(&map.cylinders[i].mat),
                    Sel::Gate(i) => map.gates[i].shape = if map.gates[i].shape == "hoop" { "square".into() } else { "hoop".into() },
                    Sel::Spawn => {}
                }
                changed = true;
            }
        }
        if ctrl && keys.just_pressed(KeyCode::KeyD) {
            let off = flat * Vec3::X * 0.5;
            match sel {
                Sel::Box(i) => {
                    let mut b = map.boxes[i].clone();
                    centred(&mut b);
                    b.center = b.center.map(|c| round3(Vec3::from(c) + off));
                    map.boxes.push(b);
                    ed.sel = Some(Sel::Box(map.boxes.len() - 1));
                }
                Sel::Cyl(i) => {
                    let mut c = map.cylinders[i].clone();
                    c.base = round3(Vec3::from(c.base) + off);
                    map.cylinders.push(c);
                    ed.sel = Some(Sel::Cyl(map.cylinders.len() - 1));
                }
                Sel::Gate(i) => {
                    let mut g = map.gates[i].clone();
                    g.center = round3(Vec3::from(g.center) + off * 4.0);
                    map.gates.push(g);
                    ed.sel = Some(Sel::Gate(map.gates.len() - 1));
                }
                Sel::Spawn => {}
            }
            changed = true;
        }
        if keys.just_pressed(KeyCode::Delete) || keys.just_pressed(KeyCode::Backspace) {
            match sel {
                Sel::Box(i) => {
                    map.boxes.remove(i);
                }
                Sel::Cyl(i) => {
                    map.cylinders.remove(i);
                }
                Sel::Gate(i) => {
                    map.gates.remove(i);
                }
                Sel::Spawn => {}
            }
            ed.sel = None;
            changed = true;
        }
    }
    if changed {
        if let Err(e) = map.solids() {
            ed.msg = Some((format!("Can't do that: {e}"), 3.0));
        } else {
            ed.undo.push(before);
            if ed.undo.len() > 200 {
                ed.undo.remove(0);
            }
            ed.map = Some(map);
            ed.dirty = true;
            ed.changed = true;
            ed.unsaved = true;
        }
    }
    if ctrl && keys.just_pressed(KeyCode::KeyZ) {
        if let Some(prev) = ed.undo.pop() {
            ed.map = Some(prev);
            ed.dirty = true;
            ed.unsaved = true;
            ed.sel = None;
        }
    }
    if ctrl && keys.just_pressed(KeyCode::KeyS) {
        let Some(map) = ed.map.clone() else { return };
        let msg = match to_text(&map, &ed.header).and_then(|t| std::fs::write(&ed.path, t).map_err(|e| e.to_string())) {
            Ok(()) => {
                ed.unsaved = false;
                if cfg.map != ed.path {
                    cfg.map = ed.path.clone();
                }
                format!("Saved {}", ed.path)
            }
            Err(e) => format!("Couldn't save: {e}"),
        };
        ed.msg = Some((msg, 3.0));
    }
}

/// Rebuild the map after a change: live-lit while editing (quick), baked once you're done.
#[allow(clippy::too_many_arguments)]
fn rebuild(
    time: Res<Time<Real>>,
    cfg: Res<Config>,
    mut ed: ResMut<Editor>,
    mut commands: Commands,
    old: Query<Entity, With<crate::world::MapEntity>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    let now = time.elapsed_secs();
    if !ed.dirty || (ed.active && now - ed.last_build < 0.12) {
        return;
    }
    let Some(map) = ed.map.clone() else { return };
    ed.dirty = false;
    ed.last_build = now;
    let mut shown = map;
    crate::daylight::apply(&mut shown, &cfg.time_of_day);
    for e in &old {
        commands.entity(e).despawn();
    }
    crate::world::spawn_map_with(&shown, &mut commands, &mut meshes, &mut mats, &mut images, !ed.active);
    if !ed.active {
        ed.changed = false;
    }
}

/// The selection, outlined, and the launch arrow.
fn draw(ed: Res<Editor>, mut gizmos: Gizmos) {
    if !ed.active {
        return;
    }
    let Some(map) = &ed.map else { return };
    let spawn = Vec3::new(map.spawn[0], map.spawn_height + 0.05, map.spawn[1]);
    let dir = Quat::from_rotation_y(map.spawn_yaw.to_radians()) * Vec3::NEG_Z;
    gizmos.arrow(spawn, spawn + dir * 0.6, Color::srgb(0.3, 1.0, 0.4));
    for (i, g) in map.gate_list().iter().enumerate() {
        let c = if ed.sel == Some(Sel::Gate(i)) { Color::srgb(1.0, 0.9, 0.2) } else { Color::srgb(0.4, 0.8, 1.0) };
        gizmos.arrow(g.center, g.center + g.normal() * 0.8, c);
    }
    if let Some(sel) = ed.sel {
        for s in solids_of(map, sel) {
            let t = Transform::from_translation(s.center).with_rotation(s.rot).with_scale(s.half * 2.0 + Vec3::splat(0.01));
            gizmos.cube(t, Color::srgb(1.0, 0.9, 0.2));
        }
    }
}

fn describe(map: &MapFile, sel: Sel) -> String {
    let v = |a: [f32; 3]| format!("{:.2}, {:.2}, {:.2}", a[0], a[1], a[2]);
    match sel {
        Sel::Box(i) => {
            let b = &map.boxes[i];
            let (c, s) = match (b.center, b.size, b.min, b.max) {
                (Some(c), Some(s), ..) => (c, s),
                (_, _, Some(a), Some(z)) => (((Vec3::from(a) + Vec3::from(z)) * 0.5).to_array(), (Vec3::from(a) - Vec3::from(z)).abs().to_array()),
                _ => ([0.0; 3], [0.0; 3]),
            };
            format!("Box {}  \"{}\"\n  centre {}  size {}\n  yaw {:.0}  pitch {:.0}{}", i + 1, b.mat, v(c), v(s), b.yaw, b.pitch, if b.repeat.is_some() { "  (repeated)" } else { "" })
        }
        Sel::Cyl(i) => {
            let c = &map.cylinders[i];
            format!("Cylinder {}  \"{}\"\n  base {}  radius {:.2}  {} {:.2}", i + 1, c.mat, v(c.base), c.radius, if c.axis == "y" { "height" } else { "length" }, c.height)
        }
        Sel::Gate(i) => {
            let g = &map.gates[i];
            format!("Gate {} of {}  ({}, {})\n  centre {}  {:.2} x {:.2}  yaw {:.0}", i + 1, map.gates.len(), g.shape, g.frame, v(g.center), g.size[0], g.size[1], g.yaw)
        }
        Sel::Spawn => format!("Launch  {:.2}, {:.2}, {:.2}  facing {:.0}", map.spawn[0], map.spawn_height, map.spawn[1], map.spawn_yaw),
    }
}

fn panel(time: Res<Time<Real>>, mut ed: ResMut<Editor>, mut q: Query<(&mut Text, &mut Visibility), With<Panel>>) {
    let Ok((mut text, mut vis)) = q.single_mut() else { return };
    if let Some((_, left)) = ed.msg.as_mut() {
        *left -= time.delta_secs();
        if *left <= 0.0 {
            ed.msg = None;
        }
    }
    let show = ed.active || ed.msg.is_some();
    let want = if show { Visibility::Inherited } else { Visibility::Hidden };
    if *vis != want {
        *vis = want;
    }
    if !show {
        return;
    }
    let mut s = String::new();
    if ed.active {
        s += &format!("MAP EDITOR  {}{}\n", ed.path, if ed.unsaved { "  (unsaved)" } else { "" });
        s += "WASD R/F move, right mouse look, Shift fast | click select\n";
        s += "Arrows PgUp/PgDn move (Shift x10 Ctrl x0.1) | Q/E turn  T/G tilt\n";
        s += "[ ] width  ; ' height  , . depth | M material  Ctrl+D copy  Del\n";
        s += "N box  Y cylinder  B gate  P launch here | Ctrl+Z undo  Ctrl+S save  F4 fly\n\n";
        match (&ed.map, ed.sel) {
            (Some(m), Some(sel)) => s += &describe(m, sel),
            _ => s += "Nothing selected",
        }
    }
    if let Some((m, _)) = &ed.msg {
        if !s.is_empty() {
            s += "\n\n";
        }
        s += m;
    }
    if text.0 != s {
        text.0 = s;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_move_and_save_a_box() {
        let mut map = crate::world::parse_map_file("maps/training.toml").unwrap();
        // look straight down onto the field
        let (sel, p) = pick(&map, Vec3::new(0.0, 2.0, 0.0), Vec3::NEG_Y).expect("something below");
        println!("picked {sel:?} at {p:?}");
        assert!(p.y < 2.0);
        // a new box, moved, turned and grown
        map.boxes.push(BoxDef { min: Some([0.0, 0.0, 0.0]), max: Some([1.0, 1.0, 1.0]), center: None, size: None, yaw: 0.0, pitch: 0.0, roll: 0.0, mat: map.boxes[0].mat.clone(), repeat: None, agl: false });
        let i = map.boxes.len() - 1;
        apply(&mut map, Sel::Box(i), Vec3::new(1.0, 0.0, 0.0), 30.0, 0.0, Vec3::new(1.0, 0.0, 0.0));
        let b = &map.boxes[i];
        assert_eq!(b.center, Some([1.5, 0.5, 0.5]));
        assert_eq!(b.size, Some([2.0, 1.0, 1.0]));
        assert_eq!(b.yaw, 30.0);
        // a ray at it finds it
        let (hit, _) = pick(&map, Vec3::new(1.5, 0.5, 5.0), Vec3::NEG_Z).unwrap();
        assert_eq!(hit, Sel::Box(i));
        // saved and read back: the same box, the header kept
        let text = to_text(&map, "# Garage\n# a test").unwrap();
        assert!(text.starts_with("# Garage\n# a test\n"));
        let back: MapFile = toml::from_str(&text).unwrap();
        assert_eq!(back.boxes[i].center, Some([1.5, 0.5, 0.5]));
        assert_eq!(back.boxes.len(), map.boxes.len());
    }
}
