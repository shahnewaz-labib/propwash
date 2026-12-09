mod bake;
mod bfimport;
mod clouds;
mod config;
mod drones;
mod geom;
mod hills;
mod hills_render;
mod hud;
mod input;
mod menu;
mod osd;
mod plane;
mod quad;
mod radio;
mod replay;
mod settings;
mod sound;
mod terrain;
mod tour;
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
    let tour = tour::TourArgs::from_args(&args);
    if tour.is_some() {
        cfg.sound.enabled = false;
        cfg.ghost = false;
    }
    let mut app = App::new();
    let start = if tour.is_some() { menu::AppState::Flying } else { menu::AppState::Menu };
    app
        // Radios are read through our own gilrs instance (radio.rs), which handles hotplug.
        .add_plugins(DefaultPlugins.build().disable::<bevy::gilrs::GilrsPlugin>().set(WindowPlugin {
            primary_window: Some(Window {
                title: "fpv-sim".into(),
                present_mode: settings::present_mode(&cfg.video.present_mode),
                mode: WindowMode::Windowed,
                ..default()
            }),
            ..default()
        }).set(bevy::render::RenderPlugin {
            // A tour video must not show half-loaded frames while shaders compile.
            synchronous_pipeline_compilation: tour.is_some(),
            ..default()
        }))
        .insert_resource(cfg)
        .add_plugins((radio::RadioPlugin, input::InputPlugin, world::WorldPlugin, quad::QuadPlugin, hud::HudPlugin, osd::OsdPlugin, video::VideoPlugin, sound::SoundPlugin))
        .insert_state(start)
        .add_plugins((replay::ReplayPlugin, settings::SettingsPlugin, terrain::TerrainPlugin, clouds::CloudsPlugin, menu::MenuPlugin))
        .add_plugins(bevy::post_process::auto_exposure::AutoExposurePlugin)
        .add_plugins(fps_logging);
    if let Some(t) = tour {
        app.insert_resource(t).add_plugins(tour::TourPlugin);
    }
    app.run();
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
