//! The loading screen between the main menu (or a map switch) and flying.
//!
//! 1. The map file is read and its terrain generated on a background thread, while the screen
//!    animates.
//! 2. The world is built (lightmaps, meshes, clouds' weather map) behind the screen.
//! 3. It stays up while the world renders underneath it until the terrain around the launch has
//!    streamed in and the shaders have compiled, so the first seconds of flight don't stutter.

use crate::menu::AppState;
use crate::world::MapFile;
use bevy::prelude::*;

pub struct LoadingPlugin;

impl Plugin for LoadingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(OnEnter(AppState::Loading), start)
            .add_systems(Update, (advance, animate).chain().run_if(in_state(AppState::Loading)))
            .add_systems(OnExit(AppState::Loading), finish);
    }
}

enum Stage {
    /// Reading the map and generating its terrain (a thread of its own: not Bevy's async
    /// compute pool, whose one worker on a 4-core CPU also compiles the shaders, and the
    /// renderer would wait for it).
    Parsing(std::thread::JoinHandle<MapFile>),
    /// The map is ready; build it next frame (so the screen shows this step first).
    Build(Box<MapFile>),
    /// Built; waiting for the terrain to stream in and the shaders to compile.
    Settling { since: f32, frames: u32 },
}

#[derive(Resource)]
struct Load {
    stage: Option<Stage>,
    frames: u32,
    started: f32,
}

#[derive(Component)]
struct LoadingUi;
#[derive(Component)]
struct StageText;
#[derive(Component)]
struct Bar;

/// The map's `name` (read cheaply from the file), else its file name.
fn title(path: &str) -> String {
    if path.is_empty() {
        return "House".into();
    }
    #[derive(serde::Deserialize)]
    struct Named {
        #[serde(default)]
        name: String,
    }
    if let Some(n) = std::fs::read_to_string(path).ok().and_then(|t| toml::from_str::<Named>(&t).ok()).filter(|n| !n.name.is_empty()) {
        return n.name;
    }
    let stem = std::path::Path::new(path).file_stem().map_or(path.to_string(), |s| s.to_string_lossy().into_owned());
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default().replace(['-', '_'], " ")
}

fn start(
    mut commands: Commands,
    cfg: Res<crate::config::Config>,
    time: Res<Time<Real>>,
    old: Query<Entity, Or<(With<crate::world::MapEntity>, With<crate::terrain::TerrainEntity>)>>,
) {
    // drop the previous map (a map switch in flight)
    crate::world::unload(&mut commands, &old);
    let path = cfg.map.clone();
    let tod = cfg.time_of_day.clone();
    let task = std::thread::Builder::new()
        .name("map loader".into())
        .spawn(move || {
            let mut map = crate::world::load_map(&path);
            crate::daylight::apply(&mut map, &tod);
            map
        })
        .expect("spawn the map loader");
    commands.insert_resource(Load { stage: Some(Stage::Parsing(task)), frames: 0, started: time.elapsed_secs() });

    let drone = crate::drones::all().into_iter().find(|d| d.id == cfg.drone).map_or(cfg.drone.clone(), |d| d.short.to_string());
    let accent = Color::srgb(0.3, 1.0, 0.55);
    commands
        .spawn((
            LoadingUi,
            Node { width: percent(100), height: percent(100), position_type: PositionType::Absolute, flex_direction: FlexDirection::Column, justify_content: JustifyContent::Center, align_items: AlignItems::Center, row_gap: px(14), ..default() },
            BackgroundColor(Color::srgb(0.035, 0.04, 0.055)),
            GlobalZIndex(1000),
        ))
        .with_children(|p| {
            p.spawn((Text::new("PROPWASH"), TextFont { font_size: bevy::text::FontSize::Px(22.0), ..default() }, TextColor(Color::srgb(0.5, 0.55, 0.6))));
            p.spawn((Text::new(title(&cfg.map)), TextFont { font_size: bevy::text::FontSize::Px(56.0), ..default() }, TextColor(Color::WHITE)));
            p.spawn((Text::new(drone), TextFont { font_size: bevy::text::FontSize::Px(18.0), ..default() }, TextColor(Color::srgb(0.7, 0.75, 0.8))));
            // an indeterminate progress bar: a segment sweeping along a track
            p.spawn((Node { width: px(360), height: px(4), margin: UiRect::top(px(26)), overflow: Overflow::clip(), ..default() }, BackgroundColor(Color::srgb(0.12, 0.13, 0.16))))
                .with_children(|t| {
                    t.spawn((Bar, Node { width: px(110), height: percent(100), position_type: PositionType::Absolute, left: px(0), ..default() }, BackgroundColor(accent)));
                });
            p.spawn((StageText, Text::new("Reading the map"), TextFont { font_size: bevy::text::FontSize::Px(15.0), ..default() }, TextColor(Color::srgb(0.6, 0.65, 0.7))));
        });
}

#[allow(clippy::too_many_arguments)]
fn advance(
    mut commands: Commands,
    mut load: ResMut<Load>,
    time: Res<Time<Real>>,
    stream: Option<Res<crate::hills_render::HillsStream>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut text: Query<&mut Text, With<StageText>>,
    mut next: ResMut<NextState<AppState>>,
) {
    load.frames += 1;
    let now = time.elapsed_secs();
    let mut say = |s: &str| {
        if let Ok(mut t) = text.single_mut() {
            if t.0 != s {
                t.0 = s.to_string();
            }
        }
    };
    match load.stage.take() {
        Some(Stage::Parsing(task)) => {
            // (a couple of frames first, so the screen is up before anything heavy)
            if load.frames > 2 && task.is_finished() {
                let map = task.join().unwrap_or_else(|_| crate::world::load_map(""));
                say("Building the world");
                load.stage = Some(Stage::Build(Box::new(map)));
                return;
            }
            if now - load.started > 0.6 {
                say("Generating the terrain");
            }
            load.stage = Some(Stage::Parsing(task));
        }
        Some(Stage::Build(map)) => {
            crate::world::spawn_map(&map, &mut commands, &mut meshes, &mut mats, &mut images);
            say("Streaming the terrain and compiling shaders");
            load.stage = Some(Stage::Settling { since: now, frames: 0 });
        }
        Some(Stage::Settling { since, frames }) => {
            // the world renders underneath: give it some frames for the first pipelines, then
            // wait for the terrain around the launch (outdoor maps), within reason
            let settled = stream.as_ref().is_none_or(|s| s.settled());
            let waited = now - since;
            if (frames >= 20 && settled && waited > 0.4) || waited > 20.0 {
                info!("loaded in {:.1}s", now - load.started);
                next.set(AppState::Flying);
            }
            load.stage = Some(Stage::Settling { since, frames: frames + 1 });
        }
        None => {}
    }
}

fn animate(time: Res<Time<Real>>, mut bar: Query<&mut Node, With<Bar>>) {
    let t = time.elapsed_secs();
    for mut n in &mut bar {
        // ease back and forth along the 360 px track
        let u = 0.5 - 0.5 * (t * 2.2).cos();
        n.left = px(u * 250.0);
    }
}

fn finish(mut commands: Commands, ui: Query<Entity, With<LoadingUi>>) {
    for e in &ui {
        commands.entity(e).despawn();
    }
    commands.remove_resource::<Load>();
}
