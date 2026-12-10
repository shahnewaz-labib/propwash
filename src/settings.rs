//! Live settings: `fpv-sim.toml` is hot-reloaded when it changes on disk, and Tab opens an in-game
//! menu (pauses the sim) that edits the same settings and saves them back to the file.

use crate::config::{Config, CONFIG_PATH};
use crate::video::VideoTarget;
use crate::world::{parse_map_file, spawn_map, MapEntity};
use bevy::prelude::*;
use bevy::render::render_resource::Extent3d;
use bevy::window::{PresentMode, PrimaryWindow};
use std::time::SystemTime;

/// Whether the settings menu is open (input and Esc handling check this).
#[derive(Resource, Default)]
pub struct MenuOpen(pub bool);

/// Set by other screens (the main menu) to have the config written back to the file.
#[derive(Resource, Default)]
pub struct SaveRequested(pub bool);

#[derive(Resource)]
pub(crate) struct Watch {
    mtime: Option<SystemTime>,
    /// The map file being flown and its modification time (maps hot-reload too).
    map: (String, Option<SystemTime>),
    map_changed: bool,
    timer: Timer,
}

#[derive(Resource, Default)]
pub(crate) struct Menu {
    selected: usize,
}

#[derive(Component)]
pub(crate) struct MenuText;

struct Item {
    label: &'static str,
    get: fn(&Config) -> String,
    /// Adjust by a step in direction `d` (-1 / +1).
    adjust: fn(&mut Config, i32),
}

fn step(v: &mut f32, d: i32, by: f32, lo: f32, hi: f32) {
    *v = ((*v + d as f32 * by) / by).round() * by;
    *v = v.clamp(lo, hi);
}

fn cycle<T: PartialEq + Clone>(cur: &T, options: &[T], d: i32) -> T {
    let i = options.iter().position(|o| o == cur).unwrap_or(0) as i32;
    options[((i + d).rem_euclid(options.len() as i32)) as usize].clone()
}

pub fn maps_available() -> Vec<String> {
    let mut v = vec![String::new()];
    if let Ok(dir) = std::fs::read_dir("maps") {
        let mut files: Vec<String> = dir
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        files.sort();
        v.extend(files);
    }
    v
}

fn items() -> Vec<Item> {
    let onoff = |b: bool| if b { "ON".to_string() } else { "OFF".to_string() };
    let _ = onoff;
    vec![
        Item { label: "Roll/pitch center rate", get: |c| format!("{:.0} deg/s", c.rates.center[0]), adjust: |c, d| { step(&mut c.rates.center[0], d, 10.0, 10.0, 1500.0); c.rates.center[1] = c.rates.center[0]; } },
        Item { label: "Roll/pitch max rate", get: |c| format!("{:.0} deg/s", c.rates.max[0]), adjust: |c, d| { step(&mut c.rates.max[0], d, 10.0, 100.0, 2000.0); c.rates.max[1] = c.rates.max[0]; } },
        Item { label: "Roll/pitch expo", get: |c| format!("{:.2}", c.rates.expo[0]), adjust: |c, d| { step(&mut c.rates.expo[0], d, 0.05, 0.0, 1.0); c.rates.expo[1] = c.rates.expo[0]; } },
        Item { label: "Yaw center rate", get: |c| format!("{:.0} deg/s", c.rates.center[2]), adjust: |c, d| step(&mut c.rates.center[2], d, 10.0, 10.0, 1500.0) },
        Item { label: "Yaw max rate", get: |c| format!("{:.0} deg/s", c.rates.max[2]), adjust: |c, d| step(&mut c.rates.max[2], d, 10.0, 100.0, 2000.0) },
        Item { label: "Throttle mid", get: |c| format!("{:.2}", c.rates.throttle_mid), adjust: |c, d| step(&mut c.rates.throttle_mid, d, 0.05, 0.1, 0.9) },
        Item { label: "Throttle expo", get: |c| format!("{:.2}", c.rates.throttle_expo), adjust: |c, d| step(&mut c.rates.throttle_expo, d, 0.05, 0.0, 1.0) },
        Item { label: "Throttle limit", get: |c| format!("{:.0}%", c.rates.throttle_limit * 100.0), adjust: |c, d| step(&mut c.rates.throttle_limit, d, 0.05, 0.3, 1.0) },
        Item { label: "Camera uptilt", get: |c| format!("{:.0} deg", c.camera.uptilt), adjust: |c, d| step(&mut c.camera.uptilt, d, 1.0, -10.0, 60.0) },
        Item { label: "Field of view", get: |c| format!("{:.0} deg", c.camera.fov), adjust: |c, d| step(&mut c.camera.fov, d, 5.0, 60.0, 160.0) },
        Item { label: "Video system", get: |c| c.video.system.to_uppercase(), adjust: |c, d| c.video.system = cycle(&c.video.system, &["analog".to_string(), "digital".into(), "gopro".into()], d) },
        Item { label: "Fisheye lens", get: |c| if c.video.fisheye { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.video.fisheye = !c.video.fisheye },
        Item { label: "Analog video effects", get: |c| if c.video.analog { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.video.analog = !c.video.analog },
        Item { label: "Digital render scale", get: |c| format!("{:.2}x", c.video.digital_scale), adjust: |c, d| step(&mut c.video.digital_scale, d, 0.1, 0.5, 2.0) },
        Item { label: "Digital motion blur", get: |c| if c.video.motion_blur { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.video.motion_blur = !c.video.motion_blur },
        Item { label: "GoPro render scale", get: |c| format!("{:.2}x", c.gopro.render_scale), adjust: |c, d| step(&mut c.gopro.render_scale, d, 0.1, 0.5, 3.0) },
        Item { label: "GoPro detail", get: |c| format!("{:.1}x", c.gopro.detail), adjust: |c, d| step(&mut c.gopro.detail, d, 0.1, 0.5, 3.0) },
        Item { label: "GoPro stabilisation", get: |c| if c.gopro.stabilize { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.gopro.stabilize = !c.gopro.stabilize },
        Item { label: "GoPro horizon lock", get: |c| if c.gopro.horizon_lock { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.gopro.horizon_lock = !c.gopro.horizon_lock },
        Item { label: "GoPro full-res clouds", get: |c| if c.gopro.clouds_full_res { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.gopro.clouds_full_res = !c.gopro.clouds_full_res },
        Item { label: "Grain", get: |c| format!("{:.2}", c.video.grain), adjust: |c, d| step(&mut c.video.grain, d, 0.01, 0.0, 0.3) },
        Item {
            label: "Render resolution",
            get: |c| format!("{}x{}", c.video.width, c.video.height),
            adjust: |c, d| {
                let opts = [(480, 360), (640, 480), (800, 600), (960, 720), (1280, 960), (1600, 1200)];
                let (w, h) = cycle(&(c.video.width, c.video.height), &opts, d);
                c.video.width = w;
                c.video.height = h;
            },
        },
        Item { label: "FPS meter (F3)", get: |c| if c.video.show_fps { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.video.show_fps = !c.video.show_fps },
        Item { label: "FPS cap", get: |c| if c.video.fps_cap > 0.0 { format!("{:.0}", c.video.fps_cap) } else { "off".into() }, adjust: |c, d| c.video.fps_cap = cycle(&c.video.fps_cap, &[0.0, 60.0, 90.0, 120.0, 144.0, 165.0, 240.0], d) },
        Item { label: "Present mode", get: |c| c.video.present_mode.clone(), adjust: |c, d| c.video.present_mode = cycle(&c.video.present_mode, &["mailbox".to_string(), "immediate".into(), "vsync".into()], d) },
        Item { label: "VTX power", get: |c| format!("{:.0} dBm ({:.0} mW)", c.video.vtx_power_dbm, 10f32.powf(c.video.vtx_power_dbm / 10.0)), adjust: |c, d| step(&mut c.video.vtx_power_dbm, d, 1.0, 0.0, 30.0) },
        Item { label: "Propwash", get: |c| format!("{:.1}", c.quad.propwash), adjust: |c, d| step(&mut c.quad.propwash, d, 0.1, 0.0, 3.0) },
        Item { label: "Angle mode tilt limit", get: |c| format!("{:.0} deg", c.angle.limit), adjust: |c, d| step(&mut c.angle.limit, d, 5.0, 10.0, 85.0) },
        Item { label: "Start in angle mode", get: |c| if c.angle.start_in_angle { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.angle.start_in_angle = !c.angle.start_in_angle },
        Item { label: "Turtle power", get: |c| format!("{:.0}%", c.quad.turtle_power * 100.0), adjust: |c, d| step(&mut c.quad.turtle_power, d, 0.05, 0.1, 1.0) },
        Item { label: "Motor sound", get: |c| if c.sound.enabled { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.sound.enabled = !c.sound.enabled },
        Item { label: "Volume", get: |c| format!("{:.0}%", c.sound.volume * 100.0), adjust: |c, d| step(&mut c.sound.volume, d, 0.05, 0.0, 1.0) },
        Item { label: "Infinite battery", get: |c| if c.infinite_battery { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.infinite_battery = !c.infinite_battery },
        Item { label: "Head tracking (opentrack)", get: |c| if c.head_tracking.enabled { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.head_tracking.enabled = !c.head_tracking.enabled },
        Item { label: "Multiplayer (LAN)", get: |c| c.multiplayer.mode.clone(), adjust: |c, d| c.multiplayer.mode = cycle(&c.multiplayer.mode, &["off".to_string(), "host".into(), "join".into()], d) },
        Item { label: "Time of day (reloads)", get: |c| c.time_of_day.clone(), adjust: |c, d| c.time_of_day = cycle(&c.time_of_day, &crate::daylight::TIMES.map(String::from), d) },
        Item { label: "Headlight", get: |c| c.headlight.clone(), adjust: |c, d| c.headlight = cycle(&c.headlight, &["auto".to_string(), "on".into(), "off".into()], d) },
        Item { label: "LEDs", get: |c| if c.leds { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.leds = !c.leds },
        Item { label: "Race laps", get: |c| if c.race_laps == 0 { "practice".into() } else { c.race_laps.to_string() }, adjust: |c, d| c.race_laps = cycle(&c.race_laps, &[0, 1, 2, 3, 5, 10], d) },
        Item { label: "Crash damage", get: |c| if c.crash_damage { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.crash_damage = !c.crash_damage },
        Item { label: "Wind and thermals", get: |c| if c.wind { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.wind = !c.wind },
        Item { label: "Ghost of best lap", get: |c| if c.ghost { "ON".into() } else { "OFF".into() }, adjust: |c, _| c.ghost = !c.ghost },
    ]
}

pub struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        let mtime = std::fs::metadata(CONFIG_PATH).and_then(|m| m.modified()).ok();
        app.init_resource::<MenuOpen>()
            .init_resource::<SaveRequested>()
            .init_resource::<Menu>()
            .insert_resource(Watch { mtime, map: Default::default(), map_changed: false, timer: Timer::from_seconds(0.5, TimerMode::Repeating) })
            .add_systems(Startup, spawn_menu)
            .add_systems(Update, (menu_input, watch_file, apply_changes).chain());
    }
}

fn spawn_menu(mut commands: Commands) {
    commands.spawn((
        MenuText,
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(20.0), ..default() },
        TextColor(Color::srgb(0.9, 1.0, 0.9)),
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.82)),
        Node { position_type: PositionType::Absolute, left: px(30), top: px(30), padding: UiRect::all(px(16)), ..default() },
        GlobalZIndex(30),
        Visibility::Hidden,
    ));
}

/// Write the config back to the file without triggering a hot reload of our own write.
fn save(cfg: &Config, watch: &mut Watch) {
    if let Ok(s) = toml::to_string_pretty(cfg) {
        if std::fs::write(CONFIG_PATH, s).is_ok() {
            watch.mtime = std::fs::metadata(CONFIG_PATH).and_then(|m| m.modified()).ok();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn menu_input(
    keys: Res<ButtonInput<KeyCode>>,
    state: Res<State<crate::menu::AppState>>,
    mut next_state: ResMut<NextState<crate::menu::AppState>>,
    mut save_req: ResMut<SaveRequested>,
    mut open: ResMut<MenuOpen>,
    mut menu: ResMut<Menu>,
    mut cfg: ResMut<Config>,
    mut watch: ResMut<Watch>,
    mut vtime: ResMut<Time<Virtual>>,
    mut text: Query<(&mut Text, &mut Visibility), With<MenuText>>,
    playback: Option<Res<crate::playback::Playback>>,
    editor: Option<Res<crate::editor::Editor>>,
) {
    // (during a replay Esc leaves the replay; the editor has the keys)
    let flying = *state.get() == crate::menu::AppState::Flying && !playback.is_some_and(|p| p.active) && !editor.is_some_and(|e| e.active);
    if std::mem::take(&mut save_req.0) {
        save(&cfg, &mut watch);
    }
    // In flight Esc/Tab opens the settings; on the main menu they only close it.
    let toggle = (keys.just_pressed(KeyCode::Tab) || keys.just_pressed(KeyCode::Escape)) && (flying || open.0);
    if toggle {
        open.0 = !open.0;
        if open.0 {
            vtime.pause();
        } else {
            vtime.unpause();
            save(&cfg, &mut watch);
        }
    }
    // F3 shows/hides the FPS meter (saved).
    if keys.just_pressed(KeyCode::F3) {
        cfg.video.show_fps = !cfg.video.show_fps;
        save(&cfg, &mut watch);
    }
    // N mutes/unmutes the motor sound while flying (saved, so it sticks).
    if !open.0 && keys.just_pressed(KeyCode::KeyN) {
        cfg.sound.enabled = !cfg.sound.enabled;
        info!("motor sound {}", if cfg.sound.enabled { "on" } else { "off" });
        save(&cfg, &mut watch);
    }
    let Ok((mut text, mut vis)) = text.single_mut() else { return };
    *vis = if open.0 { Visibility::Visible } else { Visibility::Hidden };
    if !open.0 {
        return;
    }
    let list = items();
    // the last line (in flight) leaves for the main menu
    let lines = list.len() + flying as usize;
    menu.selected = menu.selected.min(lines - 1);
    if keys.just_pressed(KeyCode::ArrowDown) {
        menu.selected = (menu.selected + 1) % lines;
    }
    if keys.just_pressed(KeyCode::ArrowUp) {
        menu.selected = (menu.selected + lines - 1) % lines;
    }
    let d = keys.just_pressed(KeyCode::ArrowRight) as i32 - keys.just_pressed(KeyCode::ArrowLeft) as i32
        + keys.just_pressed(KeyCode::Enter) as i32;
    if menu.selected == list.len() {
        if keys.just_pressed(KeyCode::Enter) {
            open.0 = false;
            vtime.unpause();
            save(&cfg, &mut watch);
            next_state.set(crate::menu::AppState::Menu);
            return;
        }
    } else if d != 0 {
        (list[menu.selected].adjust)(&mut cfg, d.signum());
    }
    let mut s = String::from("SETTINGS   (paused)   Up/Down select   Left/Right change   Esc save & close   Ctrl+Q quit\n\n");
    for (i, item) in list.iter().enumerate() {
        let mark = if i == menu.selected { ">" } else { " " };
        s += &format!("{mark} {:<26} {}\n", item.label, (item.get)(&cfg));
    }
    if flying {
        let mark = if menu.selected == list.len() { ">" } else { " " };
        s += &format!("\n{mark} EXIT TO MAIN MENU (Enter)\n");
    }
    text.0 = s;
}

/// Reload fpv-sim.toml when it changes on disk (e.g. you edit it while flying).
fn watch_file(time: Res<Time<Real>>, mut watch: ResMut<Watch>, mut cfg: ResMut<Config>) {
    if !watch.timer.tick(time.delta()).just_finished() {
        return;
    }
    // The map file: flag a reload when it's edited (not when switching maps - that's a config change).
    let map_mtime = (!cfg.map.is_empty()).then(|| std::fs::metadata(&cfg.map).and_then(|m| m.modified()).ok()).flatten();
    if watch.map.0 == cfg.map && watch.map.1.is_some() && map_mtime.is_some() && map_mtime != watch.map.1 {
        watch.map_changed = true;
    }
    watch.map = (cfg.map.clone(), map_mtime);

    let mtime = std::fs::metadata(CONFIG_PATH).and_then(|m| m.modified()).ok();
    if mtime == watch.mtime {
        return;
    }
    watch.mtime = mtime;
    match std::fs::read_to_string(CONFIG_PATH).map_err(|e| e.to_string()).and_then(|t| toml::from_str::<Config>(&t).map_err(|e| e.to_string())) {
        Ok(new) => {
            *cfg = new;
            info!("reloaded {CONFIG_PATH}");
        }
        Err(e) => warn!("{CONFIG_PATH} has an error, keeping current settings: {e}"),
    }
}

/// Settings that need more than reading the config each frame: map, render size, present mode.
#[allow(clippy::too_many_arguments)]
fn apply_changes(
    cfg: Res<Config>,
    mut last: Local<Option<Config>>,
    mut commands: Commands,
    map_entities: Query<Entity, With<MapEntity>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    target: Res<VideoTarget>,
    mut window: Query<&mut Window, With<PrimaryWindow>>,
    mut watch: ResMut<Watch>,
    state: Res<State<crate::menu::AppState>>,
    mut next_state: ResMut<NextState<crate::menu::AppState>>,
) {
    let flying = *state.get() == crate::menu::AppState::Flying;
    // The map file was edited: rebuild it (keep the current map if the edit has an error).
    if std::mem::take(&mut watch.map_changed) && flying {
        match parse_map_file(&cfg.map) {
            Ok(mut map) => {
                crate::daylight::apply(&mut map, &cfg.time_of_day);
                for e in &map_entities {
                    commands.entity(e).despawn();
                }
                spawn_map(&map, &mut commands, &mut meshes, &mut mats, &mut images);
                info!("reloaded map {}", cfg.map);
            }
            Err(e) => warn!("map {} has an error, keeping the current one: {e}", cfg.map),
        }
    }
    let Some(prev) = last.as_ref() else {
        *last = Some(cfg.clone());
        return;
    };
    if !cfg.is_changed() {
        return;
    }
    if (prev.map != cfg.map || prev.time_of_day != cfg.time_of_day) && flying {
        // another map: through the loading screen
        next_state.set(crate::menu::AppState::Loading);
    }
    if prev.video.target_size() != cfg.video.target_size() && !cfg.video.digital() {
        if let Some(mut img) = images.get_mut(&target.0) {
            let (width, height) = cfg.video.target_size();
            img.resize(Extent3d { width, height, depth_or_array_layers: 1 });
        }
    }
    if prev.video.present_mode != cfg.video.present_mode {
        if let Ok(mut w) = window.single_mut() {
            w.present_mode = present_mode(&cfg.video.present_mode);
        }
    }
    *last = Some(cfg.clone());
}

pub fn present_mode(name: &str) -> PresentMode {
    match name {
        "vsync" => PresentMode::AutoVsync,
        "immediate" => PresentMode::Immediate,
        _ => PresentMode::Mailbox,
    }
}
