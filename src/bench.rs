//! `fpv-sim --bench [out.toml]`: a repeatable performance benchmark, to catch regressions.
//!
//! Each map is loaded in turn and flown along a fixed path through the real FPV pipeline (video
//! effects, OSD, clouds, terrain streaming) with vsync off and a fixed picture size, so runs are
//! comparable. Race maps fly their gate course (the tour's racing line); outdoor maps fly a
//! figure of eight around the launch, climbing to ~1 km above the ground and back (streaming,
//! clouds, the far view). After a warm-up (shaders, first streaming), every frame's time is
//! recorded: average, median, 95th and 99th percentile, worst, share of frames slower than
//! 60 and 30 fps.
//!
//! Options:
//!   --maps a.toml,b.toml   which maps (default: every map in maps/ plus the built-in house)
//!   --seconds 25           measured time per map (after a 5 s warm-up)
//!   --repeat 1             measure each map this many times and keep the best (less noise)
//!   --user-config          measure with your fpv-sim.toml (default: the built-in defaults, so
//!                          runs stay comparable whatever your settings)
//!   --video digital        video system to measure (analog, digital, gopro; default: config)
//!   --size 1920x1080       picture size (the HD render scale is applied on top, as in play)
//!   --baseline base.toml   compare with an earlier run: exit code 2 on a regression
//!   --tolerance 10         % slower allowed before it counts as a regression
//!   --max-p95 25           ms: a map whose 95th percentile frame is slower is "unplayable"
//!   --gpu                  also time every render pass on the GPU (timestamp queries) and
//!                          list where each map's frame goes
//!
//! With several maps, each one runs in a fresh process of its own (so memory doesn't pile up
//! from map to map, and every map starts cold as it would from the menu); the parent merges
//! the reports, compares and sets the exit code.

use crate::quad::QuadState;
use crate::world::{Colliders, Course, MapInfo};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Resource)]
pub struct Bench {
    maps: Vec<String>,
    idx: usize,
    seconds: f32,
    warmup: f32,
    size: UVec2,
    out: String,
    baseline: Option<String>,
    tolerance: f32,
    max_p95: f32,
    repeat: u32,
    run: u32,
    phase: Phase,
    samples: Vec<f32>,
    path: Path,
    results: Vec<MapResult>,
    /// --gpu: per render pass GPU time, summed over the measured frames (ms, frames).
    pub gpu: bool,
    gpu_acc: std::collections::BTreeMap<String, (f64, Option<bevy::platform::time::Instant>)>,
    gpu_frames: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Waiting for the loading screen to finish (the map is then fully loaded).
    Loading,
    /// Another map was asked for: waiting for the loading screen to start.
    Switching,
    Warmup(f32),
    Measure(f32),
}

enum Path {
    None,
    /// The tour's racing line, one pose per 1/60 s (looped).
    Poses(Vec<crate::tour::Pose>),
    /// A figure of eight round the launch at `radius`, climbing to `climb` m above the ground,
    /// flown in `period` s (the same speed however long the measurement).
    Eight { centre: Vec3, yaw: f32, radius: f32, climb: f32, period: f32, terrain: std::sync::Arc<crate::terrain::Terrain> },
    /// A slow circle round the spawn (indoor maps without gates).
    Circle { centre: Vec3, radius: f32 },
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct MapResult {
    pub map: String,
    pub name: String,
    pub frames: u32,
    pub fps: f32,
    pub avg_ms: f32,
    pub p50_ms: f32,
    pub p95_ms: f32,
    pub p99_ms: f32,
    pub max_ms: f32,
    /// Share of frames slower than 16.7 ms (60 fps) and 33.3 ms (30 fps), %.
    pub over_16ms: f32,
    pub over_33ms: f32,
    /// With --gpu: average GPU time per render pass (ms).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub gpu_ms: std::collections::BTreeMap<String, f32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Meta {
    pub commit: String,
    pub gpu: String,
    pub video: String,
    pub render: String,
    pub seconds: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Report {
    pub meta: Meta,
    #[serde(rename = "map")]
    pub maps: Vec<MapResult>,
}

impl Bench {
    pub fn from_args(args: &[String]) -> Option<Self> {
        let i = args.iter().position(|a| a == "--bench")?;
        let get = |flag: &str| args.iter().position(|a| a == flag).and_then(|j| args.get(j + 1)).cloned();
        let maps = get("--maps")
            .map(|m| m.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).map(|s| if s == "house" { String::new() } else { s }).collect())
            .unwrap_or_else(all_maps);
        let size = get("--size")
            .and_then(|s| s.split_once('x').and_then(|(w, h)| Some(UVec2::new(w.parse().ok()?, h.parse().ok()?))))
            .unwrap_or(UVec2::new(1920, 1080));
        Some(Self {
            maps,
            idx: 0,
            seconds: get("--seconds").and_then(|s| s.parse().ok()).unwrap_or(25.0),
            warmup: 5.0,
            size,
            out: args.get(i + 1).filter(|a| !a.starts_with("--")).cloned().unwrap_or_else(|| "bench.toml".into()),
            baseline: get("--baseline"),
            tolerance: get("--tolerance").and_then(|s| s.parse().ok()).unwrap_or(10.0),
            max_p95: get("--max-p95").and_then(|s| s.parse().ok()).unwrap_or(25.0),
            repeat: get("--repeat").and_then(|s| s.parse().ok()).unwrap_or(1u32).max(1),
            run: 0,
            phase: Phase::Loading,
            samples: Vec::new(),
            path: Path::None,
            results: Vec::new(),
            gpu: args.iter().any(|a| a == "--gpu"),
            gpu_acc: Default::default(),
            gpu_frames: 0,
        })
    }

    /// The first map to load.
    pub fn first_map(&self) -> String {
        self.maps.first().cloned().unwrap_or_default()
    }

    /// The HD render size: the picture size times the render scale (as the window would be).
    pub fn render_size(&self, scale: f32) -> Vec2 {
        self.size.as_vec2() * scale
    }

    pub fn window_size(&self) -> UVec2 {
        self.size
    }
}

/// Every map in maps/, plus the built-in house ("").
fn all_maps() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("maps")
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")).map(|p| p.to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v.retain(|m| !m.ends_with("house.toml"));
    v.insert(0, String::new());
    v
}

pub struct BenchPlugin;

impl Plugin for BenchPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, drive.before(crate::hud::update_camera)).add_systems(Last, progress);
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Path {
    /// The tour's pose at time t (s), between its 1/60 s poses (frame times vary: picking the
    /// nearest pose would judder), ping-ponged so a short course still fills the measuring time
    /// without a jump.
    fn pose(p: &[crate::tour::Pose], t: f32) -> Option<(Vec3, Quat)> {
        let n = p.len();
        if n == 0 {
            return None;
        }
        let x = (t * 60.0).rem_euclid(2.0 * n as f32);
        let x = if x < n as f32 { x } else { 2.0 * n as f32 - x };
        let (i, f) = ((x as usize).min(n - 1), x.fract());
        let (a, b) = (&p[i], &p[(i + 1).min(n - 1)]);
        Some((a.pos.lerp(b.pos, f), a.rot.slerp(b.rot, f)))
    }

    /// Position at time t (s) along the path.
    fn at(&self, t: f32) -> Option<Vec3> {
        match self {
            Path::None => None,
            Path::Poses(p) => Path::pose(p, t).map(|(pos, _)| pos),
            Path::Eight { centre, yaw, radius, climb, period, terrain } => {
                let u = (t / period).fract();
                let a = u * std::f32::consts::TAU;
                let local = Vec3::new(radius * a.sin(), 0.0, -radius * 0.55 * (2.0 * a).sin() - radius * 0.2 * (1.0 - a.cos()));
                let rot = Quat::from_rotation_y(yaw.to_radians());
                let p = *centre + rot * local;
                // climb away from the launch, up to `climb` above the ground, and back down
                let up = smoothstep(0.0, 0.35, u) * (1.0 - smoothstep(0.65, 1.0, u));
                let ground = terrain.height(p.x, p.z).max(terrain.sea_level());
                Some(Vec3::new(p.x, ground + 25.0 + climb * up, p.z))
            }
            Path::Circle { centre, radius } => {
                let a = t * 0.6;
                Some(*centre + Vec3::new(a.sin() * radius, 0.4, a.cos() * radius))
            }
        }
    }
}

/// Fly the camera along the path: the quad's state is set directly (no physics in a benchmark),
/// and the "pilot" rides along so the radio link stays perfect (a frozen digital picture would
/// make a frame look cheap).
fn drive(time: Res<Time<Real>>, bench: Res<Bench>, mut q: ResMut<QuadState>, mut map: ResMut<MapInfo>) {
    let t = match bench.phase {
        Phase::Measure(start) => time.elapsed_secs() - start,
        Phase::Warmup(_) => 0.0,
        Phase::Loading | Phase::Switching => return,
    };
    let (Some(p0), Some(p1)) = (bench.path.at(t), bench.path.at(t + 0.25)) else { return };
    let dir = (p1 - p0).normalize_or(Vec3::NEG_Z);
    let rot = if let Path::Poses(p) = &bench.path {
        Path::pose(p, t).map_or(Quat::IDENTITY, |(_, r)| r)
    } else {
        Transform::default().looking_to(dir, Vec3::Y).rotation
    };
    q.prev_pos = q.pos;
    q.pos = p0;
    q.vel = (p1 - p0) * 4.0;
    q.rot = rot;
    q.armed = false;
    // (without marking the map changed: that means "a new map" to the reset, which would put
    // the quad back on the launch every frame and the picture would flick between the two)
    map.bypass_change_detection().pilot = p0 + Vec3::new(1.5, 0.5, 1.5);
}

#[allow(clippy::too_many_arguments)]
fn progress(
    time: Res<Time<Real>>,
    mut bench: ResMut<Bench>,
    mut cfg: ResMut<crate::config::Config>,
    map: Res<MapInfo>,
    colliders: Res<Colliders>,
    course: Option<Res<Course>>,
    adapter: Option<Res<bevy::render::renderer::RenderAdapterInfo>>,
    target: Res<crate::video::VideoTarget>,
    images: Res<Assets<Image>>,
    diagnostics: Res<bevy::diagnostic::DiagnosticsStore>,
    state: Res<State<crate::menu::AppState>>,
    mut exit: MessageWriter<AppExit>,
) {
    let now = time.elapsed_secs();
    let flying = *state.get() == crate::menu::AppState::Flying;
    match bench.phase {
        Phase::Switching => {
            if !flying {
                bench.phase = Phase::Loading;
            }
        }
        Phase::Loading => {
            if !flying {
                return;
            }
            bench.path = match (&course, &colliders.1) {
                (Some(c), ground) if !c.gates.is_empty() => {
                    Path::Poses(crate::tour::plan(&c.gates, &c.via, &colliders.0, ground.as_deref(), map.spawn, map.spawn_yaw, 60.0, 0.0))
                }
                // ~3.2 km round at 60 m/s (a fast plane): 25 s takes it from the launch up to 1 km
                (_, Some(t)) => Path::Eight { centre: map.spawn, yaw: map.spawn_yaw, radius: 500.0, climb: 1000.0, period: 54.0, terrain: t.clone() },
                _ => Path::Circle { centre: map.spawn, radius: 1.5 },
            };
            bench.samples.clear();
            bench.phase = Phase::Warmup(now);
            info!("bench: {} ({}/{}): warming up", name_of(&bench.maps[bench.idx]), bench.idx + 1, bench.maps.len());
        }
        Phase::Warmup(start) => {
            // (a repeat only needs a short settle: everything is loaded)
            if now - start > if bench.run > 0 { 1.5 } else { bench.warmup } {
                bench.phase = Phase::Measure(now);
            }
        }
        Phase::Measure(start) => {
            bench.samples.push(time.delta_secs() * 1000.0);
            if bench.gpu {
                // each new measurement once (a pass that skips frames keeps its last value in
                // the store); averaged over all measured frames = its cost per frame
                bench.gpu_frames += 1;
                for d in diagnostics.iter() {
                    let path = d.path().as_str();
                    if let (Some(name), Some(m)) = (path.strip_prefix("render/").and_then(|p| p.strip_suffix("/elapsed_gpu")), d.measurement()) {
                        let e = bench.gpu_acc.entry(name.to_string()).or_insert((0.0, None));
                        if e.1 != Some(m.time) {
                            e.0 += m.value;
                            e.1 = Some(m.time);
                        }
                    }
                }
            }
            if now - start < bench.seconds {
                return;
            }
            // (performance work: every frame's time, to line spikes up with the path)
            if let Ok(path) = std::env::var("PROPWASH_BENCH_FRAMES") {
                let csv: String = bench.samples.iter().map(|v| format!("{v:.3}\n")).collect();
                let _ = std::fs::write(path, csv);
            }
            let mut r = stats(&bench.maps[bench.idx], &bench.samples, bench.seconds);
            let frames = std::mem::take(&mut bench.gpu_frames).max(1) as f64;
            r.gpu_ms = std::mem::take(&mut bench.gpu_acc).into_iter().map(|(k, (sum, _))| (k, (sum / frames) as f32)).collect();
            info!("bench: {}: {:.1} fps, median {:.2} ms, p95 {:.2} ms, p99 {:.2} ms, worst {:.1} ms", r.name, r.fps, r.p50_ms, r.p95_ms, r.p99_ms, r.max_ms);
            // best of the repeats: each figure is the lowest any run got (background load only
            // ever makes things slower)
            if bench.run > 0 {
                if let Some(b) = bench.results.last_mut() {
                    *b = MapResult {
                        frames: b.frames.max(r.frames),
                        fps: b.fps.max(r.fps),
                        avg_ms: b.avg_ms.min(r.avg_ms),
                        p50_ms: b.p50_ms.min(r.p50_ms),
                        p95_ms: b.p95_ms.min(r.p95_ms),
                        p99_ms: b.p99_ms.min(r.p99_ms),
                        max_ms: b.max_ms.min(r.max_ms),
                        over_16ms: b.over_16ms.min(r.over_16ms),
                        over_33ms: b.over_33ms.min(r.over_33ms),
                        gpu_ms: if r.p50_ms < b.p50_ms { r.gpu_ms.clone() } else { b.gpu_ms.clone() },
                        ..r
                    };
                }
            } else {
                bench.results.push(r);
            }
            bench.run += 1;
            if bench.run < bench.repeat {
                bench.samples.clear();
                bench.phase = Phase::Warmup(now);
                return;
            }
            bench.run = 0;
            bench.idx += 1;
            if bench.idx < bench.maps.len() {
                cfg.map = bench.maps[bench.idx].clone();
                bench.phase = Phase::Switching;
                return;
            }
            // done: write the report, compare, exit
            let render = images.get(&target.0).map_or(String::new(), |i| format!("{}x{}", i.width(), i.height()));
            let report = Report {
                meta: Meta {
                    commit: git_commit(),
                    gpu: adapter.map_or(String::new(), |a| a.name.clone()),
                    video: cfg.video.system.clone(),
                    render,
                    seconds: bench.seconds,
                },
                maps: bench.results.clone(),
            };
            match toml::to_string_pretty(&report) {
                Ok(s) => {
                    if let Err(e) = std::fs::write(&bench.out, s) {
                        error!("bench: couldn't write {}: {e}", bench.out);
                    }
                }
                Err(e) => error!("bench: {e}"),
            }
            let failed = summarize(&report, bench.baseline.as_deref(), bench.tolerance, bench.max_p95);
            println!("bench: report written to {}", bench.out);
            exit.write(if failed { AppExit::from_code(2) } else { AppExit::Success });
        }
    }
}

/// Several maps: run each in a child process (`--maps <one>` with the same options), merge.
/// Returns the exit code, or None to run in this process (a single map).
pub fn run_children(args: &[String]) -> Option<i32> {
    let b = Bench::from_args(args)?;
    if b.maps.len() < 2 {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let tmp = std::env::temp_dir().join(format!("propwash-bench-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    // the child gets every option but the map list, the output and the baseline
    let mut rest = Vec::new();
    let mut skip = false;
    for (k, a) in args.iter().enumerate().skip(1) {
        if skip {
            skip = false;
            continue;
        }
        if a == "--maps" || a == "--baseline" {
            skip = true;
            continue;
        }
        if a == "--bench" {
            if args.get(k + 1).is_some_and(|n| !n.starts_with("--")) {
                skip = true;
            }
            continue;
        }
        rest.push(a.clone());
    }
    let mut merged = Report::default();
    for (k, map) in b.maps.iter().enumerate() {
        let part = tmp.join(format!("{k}.toml"));
        println!("bench: {} ({}/{})", name_of(map), k + 1, b.maps.len());
        let status = std::process::Command::new(&exe).arg("--bench").arg(&part).arg("--maps").arg(if map.is_empty() { "house" } else { map }).args(&rest).arg("--max-p95").arg("1e9").status();
        match std::fs::read_to_string(&part).ok().and_then(|t| toml::from_str::<Report>(&t).ok()) {
            Some(r) => {
                if merged.meta.gpu.is_empty() {
                    merged.meta = r.meta.clone();
                }
                merged.maps.extend(r.maps);
            }
            None => println!("bench: {} failed ({status:?})", name_of(map)),
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    if let Ok(s) = toml::to_string_pretty(&merged) {
        let _ = std::fs::write(&b.out, s);
    }
    let failed = summarize(&merged, b.baseline.as_deref(), b.tolerance, b.max_p95);
    println!("bench: report written to {}", b.out);
    if merged.maps.len() < b.maps.len() {
        // a map didn't run at all: not a measurement, so never a baseline
        println!("bench: {} of {} maps failed to run", b.maps.len() - merged.maps.len(), b.maps.len());
        return Some(3);
    }
    Some(if failed { 2 } else { 0 })
}

fn name_of(map: &str) -> String {
    if map.is_empty() {
        return "house (built in)".into();
    }
    std::path::Path::new(map).file_stem().map_or(map.to_string(), |s| s.to_string_lossy().into_owned())
}

fn git_commit() -> String {
    std::process::Command::new("git")
        .args(["-C", env!("CARGO_MANIFEST_DIR"), "describe", "--always", "--dirty"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn pct(sorted: &[f32], p: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let k = ((sorted.len() - 1) as f32 * p).round() as usize;
    sorted[k.min(sorted.len() - 1)]
}

fn stats(map: &str, samples: &[f32], seconds: f32) -> MapResult {
    let mut s = samples.to_vec();
    s.sort_by(f32::total_cmp);
    let n = s.len().max(1) as f32;
    MapResult {
        map: map.to_string(),
        name: name_of(map),
        frames: s.len() as u32,
        fps: s.len() as f32 / seconds,
        avg_ms: s.iter().sum::<f32>() / n,
        p50_ms: pct(&s, 0.5),
        p95_ms: pct(&s, 0.95),
        p99_ms: pct(&s, 0.99),
        max_ms: s.last().copied().unwrap_or(0.0),
        over_16ms: s.iter().filter(|&&v| v > 1000.0 / 60.0).count() as f32 / n * 100.0,
        over_33ms: s.iter().filter(|&&v| v > 1000.0 / 30.0).count() as f32 / n * 100.0,
        gpu_ms: Default::default(),
    }
}

/// Did this map get slower than the baseline (beyond the tolerance and a little noise)?
pub fn regressed(new: &MapResult, base: &MapResult, tolerance: f32) -> Vec<String> {
    let tol = tolerance / 100.0;
    let mut why = Vec::new();
    for (label, n, b, slack, tol) in [("median", new.p50_ms, base.p50_ms, 0.3, tol), ("p95", new.p95_ms, base.p95_ms, 0.6, tol), ("p99", new.p99_ms, base.p99_ms, 1.5, tol * 1.5)] {
        if n > b * (1.0 + tol) + slack {
            why.push(format!("{label} {b:.2} -> {n:.2} ms ({:+.0}%)", (n / b - 1.0) * 100.0));
        }
    }
    why
}

/// Print the results table (against the baseline if there is one). True if anything regressed or
/// is unplayable.
fn summarize(report: &Report, baseline: Option<&str>, tolerance: f32, max_p95: f32) -> bool {
    let base: Option<Report> = baseline.and_then(|p| match std::fs::read_to_string(p).map_err(|e| e.to_string()).and_then(|t| toml::from_str(&t).map_err(|e| e.to_string())) {
        Ok(r) => Some(r),
        Err(e) => {
            println!("bench: can't read baseline {p}: {e}");
            None
        }
    });
    let m = &report.meta;
    println!("\nbench {} on {} | video {} at {} | {} s per map", m.commit, m.gpu, m.video, m.render, m.seconds);
    if let Some(b) = &base {
        if b.meta.video != m.video || b.meta.render != m.render || b.meta.gpu != m.gpu {
            println!("warning: the baseline was measured differently ({} {} on {}): not a fair comparison", b.meta.video, b.meta.render, b.meta.gpu);
        }
    }
    println!("{:<22} {:>7} {:>8} {:>8} {:>8} {:>8} {:>7}  {}", "map", "fps", "median", "p95", "p99", "worst", ">16ms", "vs baseline");
    let mut failed = false;
    for r in &report.maps {
        let mut notes = Vec::new();
        if let Some(b) = base.as_ref().and_then(|b| b.maps.iter().find(|x| x.map == r.map)) {
            let why = regressed(r, b, tolerance);
            if why.is_empty() {
                notes.push(format!("ok (median {:+.0}%)", (r.p50_ms / b.p50_ms.max(0.01) - 1.0) * 100.0));
            } else {
                failed = true;
                notes.push(format!("REGRESSION: {}", why.join(", ")));
            }
        } else if base.is_some() {
            notes.push("new".into());
        }
        if r.p95_ms > max_p95 {
            failed = true;
            notes.push(format!("UNPLAYABLE (p95 over {max_p95} ms)"));
        }
        println!(
            "{:<22} {:>7.1} {:>7.2}ms {:>7.2}ms {:>7.2}ms {:>7.1}ms {:>6.1}%  {}",
            r.name, r.fps, r.p50_ms, r.p95_ms, r.p99_ms, r.max_ms, r.over_16ms, notes.join("; ")
        );
    }
    // --gpu: where each map's GPU time goes (top-level passes; nested ones indented)
    for r in report.maps.iter().filter(|r| !r.gpu_ms.is_empty()) {
        let mut v: Vec<(&String, &f32)> = r.gpu_ms.iter().collect();
        v.sort_by(|a, b| b.1.total_cmp(a.1));
        let total: f32 = v.iter().filter(|(k, _)| !k.contains('/')).map(|(_, ms)| **ms).sum();
        println!("{} GPU: {total:.2} ms in passes", r.name);
        for (k, ms) in v.iter().filter(|(_, ms)| **ms >= 0.05) {
            let depth = k.matches('/').count();
            println!("  {:indent$}{:<40} {:>6.2} ms", "", k.rsplit('/').next().unwrap_or(k), ms, indent = depth * 2);
        }
    }
    println!();
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(p50: f32, p95: f32, p99: f32) -> MapResult {
        MapResult { p50_ms: p50, p95_ms: p95, p99_ms: p99, ..default() }
    }

    #[test]
    fn regressions_need_more_than_noise() {
        let base = r(10.0, 14.0, 20.0);
        assert!(regressed(&r(10.5, 14.5, 21.0), &base, 10.0).is_empty(), "within tolerance");
        assert_eq!(regressed(&r(12.0, 14.0, 20.0), &base, 10.0).len(), 1, "median 20% slower");
        assert_eq!(regressed(&r(10.0, 18.0, 30.0), &base, 10.0).len(), 2, "spikes");
        let s = stats("maps/x.toml", &[10.0, 12.0, 11.0, 40.0], 1.0);
        assert_eq!((s.frames, s.name.as_str()), (4, "x"));
        assert!((s.over_33ms - 25.0).abs() < 1e-4 && s.max_ms == 40.0);
    }
}
