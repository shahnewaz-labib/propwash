mod air;
mod bake;
mod bench;
mod blur;
mod builder;
mod bfimport;
mod calibrate;
mod clouds;
mod config;
mod daylight;
mod drones;
mod editor;
mod geom;
mod headtrack;
mod hills;
mod hills_render;
mod hud;
mod input;
mod loading;
mod menu;
mod net;
mod osd;
mod playback;
mod plane;
mod quality;
mod quad;
mod race;
mod radio;
mod replay;
mod settings;
mod sound;
mod terrain;
mod tour;
mod training;
mod video;
mod world;

use bevy::prelude::*;
use bevy::window::WindowMode;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--import-bf") {
        let Some(path) = args.get(i + 1) else {
            eprintln!("usage: fpv-sim --import-bf <betaflight diff file>");
            std::process::exit(2);
        };
        match bfimport::run(path) {
            Ok(report) => {
                println!("imported from {path} into {}:\n{report}", config::CONFIG_PATH);
                return;
            }
            Err(e) => {
                eprintln!("import failed: {e}");
                std::process::exit(1);
            }
        }
    }
    if let Some(i) = args.iter().position(|a| a == "--sound-preview") {
        let path = args.get(i + 1).map_or("sound-preview.wav", |s| s.as_str());
        match sound::render_preview(path) {
            Ok(()) => println!("wrote {path}: idle, hover, punch, chop, yaw spin, flip, hover (9 s)"),
            Err(e) => eprintln!("{path}: {e}"),
        }
        return;
    }
    let mut cfg = config::Config::load_or_create();
    drones::ensure_consistent(&mut cfg);
    // --map overrides the map for this run (not saved).
    if let Some(m) = args.iter().position(|a| a == "--map").and_then(|i| args.get(i + 1)) {
        cfg.map = m.clone();
    }
    // a benchmark over several maps runs each in its own process
    if let Some(code) = bench::run_children(&args) {
        std::process::exit(code);
    }
    let tour = tour::TourArgs::from_args(&args);
    let bench = bench::Bench::from_args(&args);
    if tour.is_some() || bench.is_some() {
        cfg.sound.enabled = false;
        cfg.ghost = false;
    }
    let mut window_size = None;
    if let Some(b) = &bench {
        // comparable runs: the built-in defaults (with the Dolphin, so outdoor maps get a plane's
        // camera), not whatever fpv-sim.toml says, unless asked
        if !args.iter().any(|a| a == "--user-config") {
            cfg = config::Config::default();
            cfg.drone = "dolphin".into();
            cfg.video.system = "digital".into();
            drones::ensure_consistent(&mut cfg);
            cfg.sound.enabled = false;
            cfg.ghost = false;
        }
        // measure the real work: no vsync or frame cap, a fixed picture size, the chosen video
        cfg.map = b.first_map();
        cfg.video.present_mode = "immediate".into();
        cfg.video.fps_cap = 0.0;
        cfg.video.show_fps = false;
        if let Some(v) = args.iter().position(|a| a == "--video").and_then(|i| args.get(i + 1)) {
            cfg.video.system = v.clone();
        }
        window_size = Some(b.window_size());
    }
    let mut app = App::new();
    // --replay <file> watches a saved replay (on its map, with its drone)
    let mut replay = None;
    if let Some(path) = args.iter().position(|a| a == "--replay").and_then(|i| args.get(i + 1)) {
        match std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| playback::decode(&b)) {
            Ok((map, drone, frames)) => {
                cfg.map = map;
                if cfg.drone != drone {
                    drones::select(&mut cfg, &drone);
                }
                replay = Some(frames);
            }
            Err(e) => {
                eprintln!("{path}: {e}");
                std::process::exit(1);
            }
        }
    }
    // --lesson <n> starts a training lesson
    let lesson = args.iter().position(|a| a == "--lesson").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<usize>().ok()).map(|n| n.clamp(1, training::LESSONS.len()) - 1);
    // --fly skips the main menu
    let edit = args.iter().any(|a| a == "--edit");
    let fly = args.iter().any(|a| a == "--fly") || replay.is_some() || lesson.is_some() || edit;
    let start = if tour.is_some() || bench.is_some() || fly { menu::AppState::Loading } else { menu::AppState::Menu };
    app
        // Radios are read through our own gilrs instance (radio.rs), which handles hotplug.
        .add_plugins(DefaultPlugins.build().disable::<bevy::gilrs::GilrsPlugin>().set(WindowPlugin {
            primary_window: Some(Window {
                title: "fpv-sim".into(),
                // the X11 window class (default "fpv-sim"): test runs set it so the window
                // manager can put them out of the way
                name: std::env::var("PROPWASH_WM_CLASS").ok().filter(|s| !s.is_empty()),
                present_mode: settings::present_mode(&cfg.video.present_mode),
                mode: WindowMode::Windowed,
                resolution: window_size.map_or_else(default, |s| bevy::window::WindowResolution::new(s.x, s.y)),
                ..default()
            }),
            ..default()
        }).set(bevy::render::RenderPlugin {
            // A tour video must not show half-loaded frames while shaders compile.
            synchronous_pipeline_compilation: tour.is_some() || bench.is_some(),
            ..default()
        }))
        .insert_resource(cfg)
        .add_plugins((radio::RadioPlugin, input::InputPlugin, world::WorldPlugin, quad::QuadPlugin, hud::HudPlugin, osd::OsdPlugin, video::VideoPlugin, sound::SoundPlugin))
        .insert_state(start)
        .add_plugins((replay::ReplayPlugin, settings::SettingsPlugin, terrain::TerrainPlugin, clouds::CloudsPlugin, menu::MenuPlugin, air::AirPlugin, loading::LoadingPlugin, blur::BlurPlugin, calibrate::CalibratePlugin, race::RacePlugin, playback::PlaybackPlugin, daylight::DaylightPlugin))
        .add_plugins((training::TrainingPlugin, editor::EditorPlugin, net::NetPlugin, headtrack::HeadTrackPlugin))
        .add_plugins((bevy::post_process::auto_exposure::AutoExposurePlugin, quality::QualityPlugin))
        .add_plugins(fps_logging);
    if let Some(t) = tour {
        app.insert_resource(t).add_plugins(tour::TourPlugin);
    }
    if let Some(b) = bench {
        if b.gpu {
            app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
        }
        app.insert_resource(b).add_plugins(bench::BenchPlugin);
    }
    // --view tail|los: start on the plane's tail camera, or in line-of-sight view
    if let Some(v) = args.iter().position(|a| a == "--view").and_then(|i| args.get(i + 1)) {
        let los = v == "los";
        app.insert_resource(hud::View::starting(v == "tail", los));
        app.world_mut().resource_mut::<video::LineOfSight>().0 = los;
    }
    if edit {
        app.world_mut().resource_mut::<editor::Editor>().open_on_start = true;
    }
    if let Some(i) = lesson {
        let world = app.world_mut();
        let mut cfg = world.resource::<config::Config>().clone();
        world.resource_mut::<training::Training>().start(i, &mut cfg);
        world.insert_resource(cfg);
    }
    if let Some(frames) = replay {
        app.insert_resource(playback::Playback::from_file(frames));
    }
    if let Some(path) = args.iter().position(|a| a == "--screenshot").and_then(|i| args.get(i + 1)) {
        let after = args.iter().position(|a| a == "--after").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(4.0);
        // (without --fly: of the main menu)
        let state = if start == menu::AppState::Menu { menu::AppState::Menu } else { menu::AppState::Flying };
        app.add_plugins(ScreenshotAfter { path: path.clone(), after, state });
        // --keys "1:Space 1.5:W+2": keys pressed at those times (seconds into the screenshot's
        // state, `+d` holds for d seconds), to set up the shot
        if let Some(script) = args.iter().position(|a| a == "--keys").and_then(|i| args.get(i + 1)) {
            app.insert_resource(KeyScript(parse_keys(script))).add_systems(PreUpdate, key_script.after(bevy::input::InputSystems).run_if(in_state(state)));
        }
    }
    if let AppExit::Error(code) = app.run() {
        std::process::exit(code.get() as i32);
    }
}

/// `FPV_FPS=1` logs frame time / FPS once a second (for performance work).
fn fps_logging(app: &mut App) {
    if std::env::var_os("FPV_FPS").is_some() {
        app.add_plugins((
            bevy::diagnostic::FrameTimeDiagnosticsPlugin::default(),
            bevy::diagnostic::LogDiagnosticsPlugin::default(),
        ));
    }
}

/// `--screenshot out.png [--after secs]`: save the window (UI included) that long into the
/// flight, then quit. For checking on-screen things without anyone at the keyboard.
#[derive(Resource, Clone)]
struct ScreenshotAfter {
    path: String,
    after: f32,
    state: menu::AppState,
}

impl Plugin for ScreenshotAfter {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.clone()).add_systems(Update, screenshot_after.run_if(in_state(self.state)));
    }
}

/// Scripted key presses: (at, hold, key).
#[derive(Resource)]
struct KeyScript(Vec<(f32, f32, KeyCode)>);

fn parse_keys(script: &str) -> Vec<(f32, f32, KeyCode)> {
    script
        .split_whitespace()
        .filter_map(|item| {
            let (at, rest) = item.split_once(':')?;
            let (name, hold) = rest.split_once('+').map_or((rest, 0.0), |(n, h)| (n, h.parse().unwrap_or(0.0)));
            let key = match name {
                "Space" => KeyCode::Space,
                "Enter" => KeyCode::Enter,
                "Escape" => KeyCode::Escape,
                "Tab" => KeyCode::Tab,
                "Up" => KeyCode::ArrowUp,
                "Down" => KeyCode::ArrowDown,
                "Left" => KeyCode::ArrowLeft,
                "Right" => KeyCode::ArrowRight,
                "F1" => KeyCode::F1,
                "F3" => KeyCode::F3,
                n if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() => [KeyCode::Digit0, KeyCode::Digit1, KeyCode::Digit2, KeyCode::Digit3, KeyCode::Digit4, KeyCode::Digit5, KeyCode::Digit6, KeyCode::Digit7, KeyCode::Digit8, KeyCode::Digit9][(n.as_bytes()[0] - b'0') as usize],
                n if n.len() == 1 && n.as_bytes()[0].is_ascii_alphabetic() => [
                    KeyCode::KeyA, KeyCode::KeyB, KeyCode::KeyC, KeyCode::KeyD, KeyCode::KeyE, KeyCode::KeyF, KeyCode::KeyG, KeyCode::KeyH, KeyCode::KeyI, KeyCode::KeyJ, KeyCode::KeyK, KeyCode::KeyL, KeyCode::KeyM,
                    KeyCode::KeyN, KeyCode::KeyO, KeyCode::KeyP, KeyCode::KeyQ, KeyCode::KeyR, KeyCode::KeyS, KeyCode::KeyT, KeyCode::KeyU, KeyCode::KeyV, KeyCode::KeyW, KeyCode::KeyX, KeyCode::KeyY, KeyCode::KeyZ,
                ][(n.as_bytes()[0].to_ascii_uppercase() - b'A') as usize],
                _ => {
                    eprintln!("--keys: unknown key {name}");
                    return None;
                }
            };
            Some((at.parse().ok()?, hold, key))
        })
        .collect()
}

fn key_script(script: Res<KeyScript>, time: Res<Time<Real>>, mut t: Local<f32>, mut keys: ResMut<ButtonInput<KeyCode>>) {
    let before = *t;
    *t += time.delta_secs();
    for &(at, hold, key) in &script.0 {
        if *t >= at && *t < at + hold.max(0.0) + 1e-3 || before < at && *t >= at {
            keys.press(key);
        } else if before < at + hold + 0.05 && *t >= at + hold + 0.05 {
            keys.release(key);
        }
    }
}

fn screenshot_after(
    mut commands: Commands,
    time: Res<Time<Real>>,
    shot: Res<ScreenshotAfter>,
    mut flying_for: Local<f32>,
    mut taken: Local<Option<f32>>,
    mut exit: MessageWriter<AppExit>,
) {
    use bevy::render::view::screenshot::{save_to_disk, Screenshot};
    *flying_for += time.delta_secs();
    match *taken {
        None if *flying_for >= shot.after => {
            commands.spawn(Screenshot::primary_window()).observe(save_to_disk(shot.path.clone()));
            *taken = Some(*flying_for);
        }
        Some(t) if *flying_for - t > 1.0 => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}
