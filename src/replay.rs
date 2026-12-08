//! Ghost replay of your best lap (saved per map) and DVR recording of the goggle view.
//!
//! * Ghost: every lap is recorded at 60 Hz; a new best lap replaces the ghost, which is saved to
//!   `ghosts/<map>.ghost` and flown as a translucent whoop alongside your current lap.
//! * DVR: F9 starts/stops recording the window (video + OSD, like goggle DVR) to an mp4 with ffmpeg.

use crate::config::Config;
use crate::quad::{QuadState, RaceState};
use crate::world::MapInfo;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, RawHandleWrapper};
use std::io::Write;
use std::process::{Child, Command, Stdio};

const SAMPLE_DT: f64 = 1.0 / 60.0;

#[derive(Clone, Copy)]
struct Sample {
    pos: Vec3,
    rot: Quat,
}

#[derive(Resource, Default)]
struct Ghost {
    /// Best lap, sampled every SAMPLE_DT from the lap start.
    best: Vec<Sample>,
    best_time: Option<f32>,
    /// Lap being recorded right now.
    current: Vec<Sample>,
    recording_lap: Option<f64>,
    last_laps: u32,
    next_sample: f64,
    loaded_for: Option<String>,
}

#[derive(Component)]
struct GhostModel;

#[derive(Resource, Default)]
struct Dvr {
    child: Option<Child>,
    file: String,
}

#[derive(Component)]
struct RecIndicator;

pub struct ReplayPlugin;

impl Plugin for ReplayPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Ghost>()
            .init_resource::<Dvr>()
            .add_systems(Startup, spawn_ghost)
            .add_systems(Update, (load_ghost, record_and_play).chain())
            .add_systems(Update, dvr_toggle)
            .add_systems(Last, dvr_stop_on_exit);
    }
}

fn ghost_path(map: &str) -> String {
    let safe: String = map.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    format!("ghosts/{}.ghost", if safe.is_empty() { "map".into() } else { safe })
}

fn spawn_ghost(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut mats: ResMut<Assets<StandardMaterial>>) {
    let mat = mats.add(StandardMaterial {
        base_color: Color::srgba(0.3, 0.9, 1.0, 0.45),
        emissive: LinearRgba::rgb(0.2, 1.2, 1.6),
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        ..default()
    });
    commands
        .spawn((GhostModel, Transform::default(), Visibility::Hidden))
        .with_children(|p| {
            p.spawn((Mesh3d(meshes.add(Cuboid::new(0.03, 0.012, 0.045))), MeshMaterial3d(mat.clone()), Transform::from_xyz(0.0, 0.01, 0.0)));
            for (x, z) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
                p.spawn((
                    Mesh3d(meshes.add(Torus::new(0.016, 0.02))),
                    MeshMaterial3d(mat.clone()),
                    Transform::from_xyz(x * 0.026, 0.0, z * 0.026).with_scale(Vec3::new(1.0, 2.0, 1.0)),
                ));
            }
        });
}

/// Ghost file: little-endian f32 lap time, then [pos.xyz, rot.xyzw] per sample.
fn load_ghost(map: Res<MapInfo>, mut ghost: ResMut<Ghost>) {
    if ghost.loaded_for.as_deref() == Some(map.name.as_str()) {
        return;
    }
    ghost.loaded_for = Some(map.name.clone());
    ghost.best.clear();
    ghost.best_time = None;
    let Ok(bytes) = std::fs::read(ghost_path(&map.name)) else { return };
    let f: Vec<f32> = bytes.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
    if f.len() < 8 || (f.len() - 1) % 7 != 0 {
        return;
    }
    ghost.best_time = Some(f[0]);
    ghost.best = f[1..]
        .chunks_exact(7)
        .map(|s| Sample { pos: Vec3::new(s[0], s[1], s[2]), rot: Quat::from_xyzw(s[3], s[4], s[5], s[6]).normalize() })
        .collect();
    info!("loaded ghost: {:.2}s lap, {} samples", f[0], ghost.best.len());
}

fn save_ghost(map: &str, time: f32, samples: &[Sample]) {
    let mut out = time.to_le_bytes().to_vec();
    for s in samples {
        for v in [s.pos.x, s.pos.y, s.pos.z, s.rot.x, s.rot.y, s.rot.z, s.rot.w] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = ghost_path(map);
    let _ = std::fs::create_dir_all("ghosts");
    if let Err(e) = std::fs::write(&path, out) {
        warn!("couldn't save ghost {path}: {e}");
    }
}

fn record_and_play(
    cfg: Res<Config>,
    q: Res<QuadState>,
    race: Res<RaceState>,
    map: Res<MapInfo>,
    mut ghost: ResMut<Ghost>,
    mut model: Query<(&mut Transform, &mut Visibility), With<GhostModel>>,
) {
    // A lap just finished: keep it if it's the best so far.
    if race.laps != ghost.last_laps {
        ghost.last_laps = race.laps;
        if let Some(lap) = race.last_lap {
            if ghost.best_time.is_none_or(|b| lap < b) && ghost.current.len() > 10 {
                ghost.best = std::mem::take(&mut ghost.current);
                ghost.best_time = Some(lap);
                save_ghost(&map.name, lap, &ghost.best);
                info!("new best lap {lap:.2}s - ghost saved");
            }
        }
    }
    // (Re)start recording at every lap start.
    if race.lap_start != ghost.recording_lap {
        ghost.recording_lap = race.lap_start;
        ghost.current.clear();
        ghost.next_sample = 0.0;
    }
    let lap_t = race.lap_start.map(|s| race.sim_time - s);
    if let Some(t) = lap_t {
        while t >= ghost.next_sample {
            ghost.current.push(Sample { pos: q.pos, rot: q.rot });
            ghost.next_sample += SAMPLE_DT;
        }
    }

    // Fly the ghost in sync with the current lap.
    let Ok((mut tf, mut vis)) = model.single_mut() else { return };
    let show = cfg.ghost && !ghost.best.is_empty();
    match (lap_t, show) {
        (Some(t), true) => {
            let f = (t / SAMPLE_DT) as f32;
            let i = f.floor() as usize;
            if i + 1 < ghost.best.len() {
                let (a, b) = (ghost.best[i], ghost.best[i + 1]);
                let k = f.fract();
                tf.translation = a.pos.lerp(b.pos, k);
                tf.rotation = a.rot.slerp(b.rot, k);
                *vis = Visibility::Inherited;
            } else {
                *vis = Visibility::Hidden;
            }
        }
        _ => *vis = Visibility::Hidden,
    }
}

fn dvr_toggle(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<Config>,
    window: Query<&RawHandleWrapper, With<PrimaryWindow>>,
    mut dvr: ResMut<Dvr>,
    indicator: Query<Entity, With<RecIndicator>>,
) {
    if !keys.just_pressed(KeyCode::F9) {
        return;
    }
    if dvr.child.is_some() {
        stop(&mut dvr);
        for e in &indicator {
            commands.entity(e).despawn();
        }
        return;
    }
    let Ok(handle) = window.single() else { return };
    let window_id: u64 = match handle.get_window_handle() {
        raw_window_handle::RawWindowHandle::Xlib(h) => h.window as u64,
        raw_window_handle::RawWindowHandle::Xcb(h) => h.window.get() as u64,
        _ => {
            warn!("DVR recording needs X11 (ffmpeg x11grab)");
            return;
        }
    };
    let dir = expand_home(&cfg.dvr_dir);
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let file = format!("{dir}/fpv-sim-dvr-{stamp}.mp4");
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
    let spawned = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "x11grab", "-framerate", "60", "-window_id"])
        .arg(format!("0x{window_id:x}"))
        .args(["-i", &display, "-c:v", "libx264", "-preset", "ultrafast", "-crf", "20", "-pix_fmt", "yuv420p"])
        .args(["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2"])
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn();
    match spawned {
        Ok(child) => {
            info!("DVR recording to {file}");
            dvr.child = Some(child);
            dvr.file = file;
            commands.spawn((
                RecIndicator,
                Text::new("REC"),
                TextColor(Color::srgb(1.0, 0.15, 0.1)),
                Node { position_type: PositionType::Absolute, right: px(12), top: px(8), ..default() },
                GlobalZIndex(20),
            ));
        }
        Err(e) => warn!("couldn't start ffmpeg for DVR: {e}"),
    }
}

fn stop(dvr: &mut Dvr) {
    if let Some(mut child) = dvr.child.take() {
        // 'q' lets ffmpeg finalise the mp4 properly.
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(b"q");
        }
        let _ = child.wait();
        info!("DVR saved: {}", dvr.file);
    }
}

fn dvr_stop_on_exit(mut exit: MessageReader<AppExit>, mut dvr: ResMut<Dvr>) {
    if exit.read().next().is_some() {
        stop(&mut dvr);
    }
}

fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => p.to_string(),
    }
}
