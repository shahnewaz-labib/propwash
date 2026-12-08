mod bake;
mod bfimport;
mod config;
mod hud;
mod input;
mod osd;
mod quad;
mod replay;
mod settings;
mod sound;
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
    let cfg = config::Config::load_or_create();
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "fpv-sim".into(),
                present_mode: settings::present_mode(&cfg.video.present_mode),
                mode: WindowMode::Windowed,
                ..default()
            }),
            ..default()
        }))
        .insert_resource(cfg)
        .add_plugins((input::InputPlugin, world::WorldPlugin, quad::QuadPlugin, hud::HudPlugin, osd::OsdPlugin, video::VideoPlugin, sound::SoundPlugin))
        .add_plugins((replay::ReplayPlugin, settings::SettingsPlugin))
        .add_plugins(fps_logging)
        .run();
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
