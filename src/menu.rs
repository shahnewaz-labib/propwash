//! Main menu: shown at start-up (the map only loads when you hit FLY). Pick the drone (shown on
//! a turntable with its specs), the map and the video system, open the settings, or quit.

use crate::config::Config;
use crate::drones;
use crate::input::Sticks;
use bevy::prelude::*;

#[derive(States, Default, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppState {
    #[default]
    Menu,
    /// The loading screen (see loading.rs).
    Loading,
    Flying,
}

/// The menu's turntable lives far away from any map so nothing else shows up in its shot.
const STAGE: Vec3 = Vec3::new(0.0, 10_000.0, 0.0);
/// Minimum width of the left panel (logical px).
const PANEL_MIN: f32 = 440.0;

#[derive(Component)]
struct MenuEntity;
#[derive(Component)]
struct Turntable;
#[derive(Component)]
struct Preview;
#[derive(Component)]
struct Disc;
#[derive(Component)]
struct MenuCamera;
#[derive(Component)]
struct ItemRow(usize);
#[derive(Component)]
struct ItemText(usize);
#[derive(Component)]
struct DroneTitle;
#[derive(Component)]
struct DroneInfo;
#[derive(Component)]
struct MapInfoText;

#[derive(Resource, Default)]
struct MenuState {
    selected: usize,
    maps: Vec<(String, String, String)>, // (path, name, description)
    preview_built: Option<String>,
    nav_held: f32,
    /// The training lesson picked.
    lesson: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Fly,
    Drone,
    /// The custom build's parts (only shown for it).
    Frame,
    Battery,
    Motors,
    Map,
    Video,
    Training,
    Settings,
    Quit,
}
const ITEMS: [Item; 10] = [Item::Fly, Item::Drone, Item::Frame, Item::Battery, Item::Motors, Item::Map, Item::Video, Item::Training, Item::Settings, Item::Quit];

/// Whether a menu line is there (the parts only for the custom build).
fn shown(item: Item, cfg: &Config) -> bool {
    !matches!(item, Item::Frame | Item::Battery | Item::Motors) || cfg.drone == "custom"
}

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MenuState>()
            .add_systems(OnEnter(AppState::Menu), enter)
            .add_systems(OnExit(AppState::Menu), exit)
            .add_systems(Update, (navigate, refresh, spin).chain().run_if(in_state(AppState::Menu)));
    }
}

/// Map list: (path, display name, first lines of the file's header comment).
fn read_maps() -> Vec<(String, String, String)> {
    crate::settings::maps_available()
        .into_iter()
        .map(|path| {
            let text = if path.is_empty() { crate::world::BUILTIN_MAP.to_string() } else { std::fs::read_to_string(&path).unwrap_or_default() };
            let name = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("name").and_then(|r| r.trim().strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string()))
                .unwrap_or_else(|| path.clone());
            let mut desc = String::new();
            for l in text.lines() {
                let Some(c) = l.strip_prefix('#') else { break };
                let c = c.trim();
                if c.starts_with("See maps/README") || c.is_empty() {
                    continue;
                }
                if !desc.is_empty() {
                    desc.push(' ');
                }
                desc.push_str(c);
            }
            (path, name, desc)
        })
        .collect()
}

fn enter(
    mut commands: Commands,
    mut st: ResMut<MenuState>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut window: Query<&mut Window, With<bevy::window::PrimaryWindow>>,
) {
    // The turntable must turn smoothly: always vsync on the menu.
    if let Ok(mut w) = window.single_mut() {
        w.present_mode = bevy::window::PresentMode::AutoVsync;
    }
    st.maps = read_maps();
    st.preview_built = None;
    commands.insert_resource(GlobalAmbientLight { color: Color::srgb(0.75, 0.82, 1.0), brightness: 250.0, affects_lightmapped_meshes: true });

    // --- the turntable scene ---
    // a camera that sees nothing and only clears the whole window behind the menu
    commands.spawn((
        MenuEntity,
        Camera3d::default(),
        bevy::camera::Hdr,
        Camera { order: -1, clear_color: ClearColorConfig::Custom(Color::srgb(0.035, 0.04, 0.055)), ..default() },
        bevy::camera::visibility::RenderLayers::layer(31),
    ));
    commands.spawn((
        MenuEntity,
        MenuCamera,
        Camera3d::default(),
        Camera { order: 0, clear_color: ClearColorConfig::Custom(Color::srgb(0.035, 0.04, 0.055)), ..default() },
        bevy::camera::Hdr,
        bevy::post_process::bloom::Bloom { intensity: 0.08, ..bevy::post_process::bloom::Bloom::NATURAL },
        Projection::Perspective(PerspectiveProjection { fov: 30f32.to_radians(), near: 0.01, ..default() }),
        Transform::from_translation(STAGE + Vec3::new(0.0, 0.3, 1.0)).looking_at(STAGE, Vec3::Y),
    ));
    commands.spawn((
        MenuEntity,
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        // one tight shadow cascade around the turntable: crisp, stable shadow edges (the default
        // cascades spread the shadow map over a kilometre and the edges crawl as it turns)
        bevy::light::CascadeShadowConfigBuilder { num_cascades: 1, minimum_distance: 0.05, maximum_distance: 4.0, first_cascade_far_bound: 4.0, overlap_proportion: 0.0 }.build(),
        Transform::from_translation(STAGE).looking_to(Vec3::new(-0.5, -1.0, -0.6), Vec3::Y),
    ));
    commands.spawn((
        MenuEntity,
        PointLight { intensity: 60_000.0, color: Color::srgb(0.4, 0.6, 1.0), range: 20.0, shadow_maps_enabled: false, ..default() },
        Transform::from_translation(STAGE + Vec3::new(1.5, 0.6, -2.0)),
    ));
    commands.spawn((
        MenuEntity,
        PointLight { intensity: 40_000.0, color: Color::srgb(1.0, 0.55, 0.3), range: 20.0, shadow_maps_enabled: false, ..default() },
        Transform::from_translation(STAGE + Vec3::new(-2.0, 0.4, 1.0)),
    ));
    // the turntable: a dark glossy disc with a glowing rim
    let disc = mats.add(StandardMaterial { base_color: Color::srgb(0.06, 0.065, 0.08), perceptual_roughness: 0.25, metallic: 0.3, ..default() });
    let rim = mats.add(StandardMaterial { base_color: Color::BLACK, emissive: LinearRgba::rgb(0.2, 1.6, 0.6), ..default() });
    commands
        .spawn((MenuEntity, Turntable, Transform::from_translation(STAGE), Visibility::default()))
        .with_children(|t| {
            t.spawn((Disc, Transform::default(), Visibility::default())).with_children(|d| {
                d.spawn((Mesh3d(meshes.add(Cylinder::new(1.0, 0.02))), MeshMaterial3d(disc), Transform::from_xyz(0.0, -0.01, 0.0)));
                d.spawn((Mesh3d(meshes.add(Torus::new(0.995, 1.005))), MeshMaterial3d(rim), Transform::IDENTITY));
            });
        });

    // --- the UI ---
    let accent = Color::srgb(0.3, 1.0, 0.55);
    commands
        .spawn((
            MenuEntity,
            Node { width: percent(100), height: percent(100), flex_direction: FlexDirection::Row, ..default() },
            GlobalZIndex(5),
        ))
        .with_children(|root| {
            // left: title + items
            root.spawn((
                Node {
                    width: percent(36),
                    min_width: px(PANEL_MIN),
                    height: percent(100),
                    flex_direction: FlexDirection::Column,
                    justify_content: JustifyContent::Center,
                    padding: UiRect::left(percent(5)),
                    row_gap: px(10),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.35)),
            ))
            .with_children(|left| {
                left.spawn((Text::new("PROPWASH"), TextFont { font_size: bevy::text::FontSize::Px(64.0), ..default() }, TextColor(Color::WHITE)));
                left.spawn((
                    Text::new("FPV SIMULATOR"),
                    TextFont { font_size: bevy::text::FontSize::Px(18.0), ..default() },
                    TextColor(accent),
                    Node { margin: UiRect::bottom(px(36)), ..default() },
                ));
                for (i, _) in ITEMS.iter().enumerate() {
                    left.spawn((
                        ItemRow(i),
                        Node { padding: UiRect::axes(px(14), px(8)), width: percent(90), ..default() },
                        BackgroundColor(Color::NONE),
                    ))
                    .with_children(|row| {
                        row.spawn((ItemText(i), Text::new(""), TextFont { font_size: bevy::text::FontSize::Px(21.0), ..default() }, TextColor(Color::WHITE)));
                    });
                }
                left.spawn((
                    MapInfoText,
                    Text::new(""),
                    TextFont { font_size: bevy::text::FontSize::Px(15.0), ..default() },
                    TextColor(Color::srgb(0.7, 0.75, 0.8)),
                    Node { margin: UiRect::top(px(24)), max_width: percent(88), ..default() },
                ));
                left.spawn((
                    Text::new("Up/Down select    Left/Right change    Enter choose    (radio sticks work too)"),
                    TextFont { font_size: bevy::text::FontSize::Px(13.0), ..default() },
                    TextColor(Color::srgb(0.5, 0.55, 0.6)),
                    Node { margin: UiRect::top(px(28)), max_width: percent(88), ..default() },
                ));
            });
            // right: the drone's name and specs over the turntable
            root.spawn(Node {
                width: percent(64),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::FlexEnd,
                padding: UiRect::new(px(40), px(40), px(40), px(48)),
                ..default()
            })
            .with_children(|right| {
                right.spawn((DroneTitle, Text::new(""), TextFont { font_size: bevy::text::FontSize::Px(34.0), ..default() }, TextColor(Color::WHITE)));
                right.spawn((
                    DroneInfo,
                    Text::new(""),
                    TextFont { font_size: bevy::text::FontSize::Px(16.0), ..default() },
                    TextColor(Color::srgb(0.78, 0.82, 0.86)),
                    Node { margin: UiRect::top(px(8)), ..default() },
                ));
            });
        });
}

fn exit(
    mut commands: Commands,
    q: Query<Entity, With<MenuEntity>>,
    cfg: Res<Config>,
    mut window: Query<&mut Window, With<bevy::window::PrimaryWindow>>,
) {
    if let Ok(mut w) = window.single_mut() {
        w.present_mode = crate::settings::present_mode(&cfg.video.present_mode);
    }
    for e in &q {
        commands.entity(e).despawn();
    }
}

#[allow(clippy::too_many_arguments)]
fn navigate(
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    sticks: Res<Sticks>,
    mut st: ResMut<MenuState>,
    mut cfg: ResMut<Config>,
    mut settings_open: ResMut<crate::settings::MenuOpen>,
    mut save: ResMut<crate::settings::SaveRequested>,
    mut next: ResMut<NextState<AppState>>,
    mut exit: MessageWriter<AppExit>,
    mut training: ResMut<crate::training::Training>,
) {
    if settings_open.0 {
        return; // the settings overlay has the keyboard
    }
    // radio sticks navigate too (pitch = up/down, roll = left/right), with key-repeat
    let (mut up, mut down, mut left, mut right) = (
        keys.just_pressed(KeyCode::ArrowUp),
        keys.just_pressed(KeyCode::ArrowDown),
        keys.just_pressed(KeyCode::ArrowLeft),
        keys.just_pressed(KeyCode::ArrowRight),
    );
    if sticks.source == crate::input::InputSource::Radio {
        let held = sticks.pitch.abs() > 0.6 || sticks.roll.abs() > 0.6;
        if held {
            let fire = st.nav_held == 0.0 || st.nav_held > 0.45;
            st.nav_held += time.delta_secs();
            if st.nav_held > 0.45 {
                st.nav_held = 0.3; // repeat
            }
            if fire {
                up |= sticks.pitch > 0.6;
                down |= sticks.pitch < -0.6;
                left |= sticks.roll < -0.6;
                right |= sticks.roll > 0.6;
            }
        } else {
            st.nav_held = 0.0;
        }
    }
    let n = ITEMS.len();
    let step = |from: usize, by: usize| {
        let mut i = from;
        loop {
            i = (i + by) % n;
            if shown(ITEMS[i], &cfg) || i == from {
                return i;
            }
        }
    };
    if up {
        st.selected = step(st.selected, n - 1);
    }
    if down {
        st.selected = step(st.selected, 1);
    }
    let d = right as i32 - left as i32;
    let enter = keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::Space);
    match ITEMS[st.selected] {
        Item::Fly if enter => next.set(AppState::Loading),
        Item::Drone if d != 0 || enter => {
            let ids: Vec<&str> = drones::all().iter().map(|d| d.id).collect();
            let i = ids.iter().position(|id| *id == cfg.drone).unwrap_or(0) as i32;
            let id = ids[(i + if d == 0 { 1 } else { d }).rem_euclid(ids.len() as i32) as usize];
            drones::select(&mut cfg, id);
            save.0 = true;
        }
        Item::Frame | Item::Battery | Item::Motors if d != 0 || enter => {
            let d = if d == 0 { 1 } else { d };
            match ITEMS[st.selected] {
                Item::Frame => cfg.build.step_frame(d),
                Item::Battery => cfg.build.step_battery(d),
                _ => cfg.build.step_kv(d),
            }
            drones::select(&mut cfg, "custom");
            save.0 = true;
        }
        Item::Map if d != 0 || enter => {
            let paths: Vec<String> = st.maps.iter().map(|m| m.0.clone()).collect();
            if !paths.is_empty() {
                let i = paths.iter().position(|p| *p == cfg.map).unwrap_or(0) as i32;
                cfg.map = paths[(i + if d == 0 { 1 } else { d }).rem_euclid(paths.len() as i32) as usize].clone();
                save.0 = true;
            }
        }
        Item::Video if d != 0 || enter => {
            let modes = ["analog", "digital", "gopro"];
            let i = modes.iter().position(|m| *m == cfg.video.system).unwrap_or(0) as i32;
            cfg.video.system = modes[(i + if d == 0 { 1 } else { d }).rem_euclid(modes.len() as i32) as usize].into();
            save.0 = true;
        }
        Item::Training if d != 0 => {
            let n = crate::training::LESSONS.len() as i32;
            st.lesson = (st.lesson as i32 + d).rem_euclid(n) as usize;
        }
        Item::Training if enter => {
            training.start(st.lesson, &mut cfg);
            next.set(AppState::Loading);
        }
        Item::Settings if enter => settings_open.0 = true,
        Item::Quit if enter => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn refresh(
    mut commands: Commands,
    cfg: Res<Config>,
    mut st: ResMut<MenuState>,
    mut rows: Query<(&ItemRow, &mut BackgroundColor, &mut Node)>,
    mut texts: Query<(&ItemText, &mut Text, &mut TextColor)>,
    mut title: Query<&mut Text, (With<DroneTitle>, Without<ItemText>, Without<DroneInfo>, Without<MapInfoText>)>,
    mut info: Query<&mut Text, (With<DroneInfo>, Without<ItemText>, Without<DroneTitle>, Without<MapInfoText>)>,
    mut map_info: Query<&mut Text, (With<MapInfoText>, Without<ItemText>, Without<DroneTitle>, Without<DroneInfo>)>,
    turntable: Query<Entity, With<Turntable>>,
    mut disc: Query<&mut Transform, (With<Disc>, Without<MenuCamera>)>,
    preview: Query<Entity, With<Preview>>,
    mut cam: Query<(&mut Transform, &mut Camera, &Projection), With<MenuCamera>>,
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    training: Res<crate::training::Training>,
) {
    let drone = drones::by_id(&cfg.drone);
    let map = st.maps.iter().find(|m| m.0 == cfg.map).cloned().unwrap_or_else(|| {
        let file = std::path::Path::new(&cfg.map).file_stem().map_or(String::new(), |f| f.to_string_lossy().into_owned());
        (cfg.map.clone(), file, String::new())
    });
    let custom = cfg.drone == "custom";
    let part = crate::builder::frame(&cfg.build.frame);
    for (row, mut bg, mut node) in &mut rows {
        *bg = if row.0 == st.selected { BackgroundColor(Color::srgba(0.3, 1.0, 0.55, 0.16)) } else { BackgroundColor(Color::NONE) };
        let display = if shown(ITEMS[row.0], &cfg) { Display::Flex } else { Display::None };
        if node.display != display {
            node.display = display;
        }
    }
    for (it, mut text, mut color) in &mut texts {
        let sel = it.0 == st.selected;
        let arrows = |s: &str| if sel { format!("<  {s}  >") } else { s.to_string() };
        text.0 = match ITEMS[it.0] {
            Item::Fly => "FLY".to_string(),
            Item::Drone => format!("Drone  {}", arrows(drone.short)),
            Item::Frame => format!("   Frame    {}", arrows(part.name)),
            Item::Battery => format!("   Battery  {}", arrows(&cfg.build.battery_label())),
            Item::Motors => format!("   Motors   {}", arrows(&format!("{} {:.0}KV", part.stator, cfg.build.kv))),
            Item::Map => format!("Map    {}", arrows(&map.1)),
            Item::Video => format!("Video  {}", arrows(if cfg.video.gopro() { "GOPRO" } else if cfg.video.digital() { "DIGITAL HD" } else { "ANALOG" })),
            Item::Training => {
                let l = &crate::training::LESSONS[st.lesson];
                let done = if training.progress.best.contains_key(l.title) { "  (passed)" } else { "" };
                format!("Training  {}", arrows(&format!("{}. {}{done}", st.lesson + 1, l.title)))
            }
            Item::Settings => "Settings".to_string(),
            Item::Quit => "Quit".to_string(),
        };
        color.0 = if sel { Color::srgb(0.3, 1.0, 0.55) } else { Color::srgb(0.88, 0.9, 0.92) };
    }
    if let Ok(mut t) = title.single_mut() {
        t.0 = if custom { format!("Custom build: {}", part.name) } else { drone.name.to_string() };
    }
    if let Ok(mut t) = info.single_mut() {
        let (blurb, specs): (&str, Vec<(String, String)>) = if custom {
            (part.blurb, crate::builder::specs(&cfg.build))
        } else {
            (drone.blurb, drone.specs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
        };
        let mut s = format!("{blurb}\n\n");
        for (k, v) in specs {
            s += &format!("{k:<16}{v}\n");
        }
        t.0 = s;
    }
    if let Ok(mut t) = map_info.single_mut() {
        t.0 = if ITEMS[st.selected] == Item::Training { crate::training::LESSONS[st.lesson].brief.to_string() } else { map.2.clone() };
    }

    // rebuild the turntable model when the drone changes, and frame it
    let drone_size = drones::size(&cfg);
    let key = format!("{}:{}", drone.id, cfg.build.frame);
    if st.preview_built.as_deref() != Some(key.as_str()) {
        st.preview_built = Some(key);
        for e in &preview {
            commands.entity(e).despawn();
        }
        if let Ok(tt) = turntable.single() {
            let lift = drone_size * 0.12;
            commands.entity(tt).with_children(|t| {
                t.spawn((Preview, Transform::from_xyz(0.0, lift, 0.0), Visibility::default()))
                    .with_children(|p| drones::spawn_model(drone.id, &cfg.build, p, &mut meshes, &mut mats, true));
            });
        }
        // scale the disc to the drone
        if let Ok(mut d) = disc.single_mut() {
            *d = Transform::from_scale(Vec3::splat(drone_size * 0.75));
        }
    }
    // The 3D view fills the right-hand panel above the spec sheet; frame the turntable in it.
    if let (Ok((mut t, mut c, proj)), Ok(w)) = (cam.single_mut(), window.single()) {
        let (ww, wh) = (w.physical_width().max(64), w.physical_height().max(64));
        let panel = (ww as f32 * 0.36).max(PANEL_MIN * w.scale_factor()) as u32;
        let pos = UVec2::new(panel.min(ww - 16), 0);
        let size = UVec2::new(ww - pos.x, (wh as f32 * 0.66) as u32).max(UVec2::splat(16));
        if c.viewport.as_ref().is_none_or(|v| v.physical_position != pos || v.physical_size != size) {
            c.viewport = Some(bevy::camera::Viewport { physical_position: pos, physical_size: size, ..default() });
        }
        let half_fov = if let Projection::Perspective(p) = proj { p.fov * 0.5 } else { 0.26 };
        let aspect = size.x as f32 / size.y as f32;
        let r = drone_size * 0.8; // disc radius plus a margin
        let dist = (r / half_fov.tan()).max(r / (half_fov.tan() * aspect)) * 1.15;
        let dir = Vec3::new(0.42, 0.45, 1.0).normalize();
        *t = Transform::from_translation(STAGE + dir * dist).looking_at(STAGE + Vec3::Y * drone_size * 0.08, Vec3::Y);
    }
}

/// Turntable rotation and slowly spinning props.
fn spin(time: Res<Time<Real>>, mut q: Query<&mut Transform, With<Turntable>>, mut props: Query<(&drones::Prop, &mut Transform), Without<Turntable>>) {
    let dt = time.delta_secs();
    // angle from the clock, not accumulated steps: smooth however uneven the frames are
    let angle = (time.elapsed_secs_f64() * 0.35 % std::f64::consts::TAU) as f32;
    for mut t in &mut q {
        t.rotation = Quat::from_rotation_y(angle);
    }
    for (p, mut t) in &mut props {
        // alternate directions like a real quad (props-out)
        let dir = if p.0 == 0 || p.0 == 3 { 1.0 } else { -1.0 };
        t.rotate_y(dir * dt * 2.5);
    }
}

