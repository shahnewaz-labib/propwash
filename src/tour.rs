//! `fpv-sim --tour out.mp4 [--map maps/x.toml]`: a smooth camera fly-through of a map's course,
//! rendered at a fixed time step (so the video is smooth whatever the frame rate) and piped to
//! ffmpeg. The path takes off from the spawn point, flies one lap through every gate in order and
//! comes to a stop just after the first gate.

use crate::quad::RaceState;
use crate::terrain::Terrain;
use crate::world::{Colliders, Course, Gate, MapInfo, Solid};
use bevy::camera::{PerspectiveProjection, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Child, Command, Stdio};

/// Command-line options for a tour recording.
#[derive(Resource, Clone)]
pub struct TourArgs {
    pub out: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Vertical field of view, degrees.
    pub vfov: f32,
    /// Top speed (m/s); 0 = pick one from the course length.
    pub speed: f32,
    /// `--still x,y,z,yaw,pitch`: render one frame from there to a PNG instead (map work).
    pub still: Option<(Vec3, f32, f32)>,
}

impl TourArgs {
    /// Parse `--tour <out> [--size WxH] [--fps N] [--fov DEG] [--speed M/S]`, or
    /// `--still x,y,z,yaw,pitch <out.png>` (yaw 0 = looking towards -Z, degrees).
    pub fn from_args(args: &[String]) -> Option<Self> {
        let still = args.iter().position(|a| a == "--still").and_then(|j| {
            let v: Vec<f32> = args.get(j + 1)?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (v.len() == 5).then(|| (Vec3::new(v[0], v[1], v[2]), v[3], v[4]))
        });
        let i = args.iter().position(|a| a == "--tour" || a == "--still")?;
        let i = if still.is_some() { i + 1 } else { i };
        let get = |flag: &str| args.iter().position(|a| a == flag).and_then(|j| args.get(j + 1)).cloned();
        let (width, height) = get("--size")
            .and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))))
            .unwrap_or((1920, 1080));
        Some(Self {
            out: args.get(i + 1).filter(|a| !a.starts_with("--")).cloned().unwrap_or_else(|| "tour.mp4".into()),
            width,
            height,
            fps: get("--fps").and_then(|s| s.parse().ok()).unwrap_or(60),
            vfov: get("--fov").and_then(|s| s.parse().ok()).unwrap_or(62.0),
            speed: get("--speed").and_then(|s| s.parse().ok()).unwrap_or(0.0),
            still,
        })
    }
}

/// One video frame's camera pose.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub pos: Vec3,
    pub rot: Quat,
    pub next_gate: usize,
}

// ---------------------------------------------------------------------------
// Path planning
// ---------------------------------------------------------------------------

/// Waypoints: take-off from the spawn, then for each gate a point before it, its centre and a point
/// after it (along its normal, in the direction of travel), and back through the first gate.
pub fn waypoints(gates: &[Gate], via: &[Vec<Vec3>], spawn: Vec3, spawn_yaw: f32) -> Vec<Vec3> {
    let yaw = spawn_yaw.to_radians();
    let fwd = Vec3::new(-yaw.sin(), 0.0, -yaw.cos());
    let start = spawn + Vec3::Y * 0.05;
    let mut pts = vec![start, start + Vec3::Y * 0.18 + fwd * 0.3];
    if gates.is_empty() {
        pts.push(start + Vec3::Y * 0.8 + fwd * 2.0);
        return pts;
    }
    let order: Vec<usize> = (0..gates.len()).chain([0]).collect();
    let vias = |k: usize| -> &[Vec3] {
        // the first gate's via points lead back to it at the end of the lap, not from the spawn
        if k == 0 { &[] } else { via.get(order[k]).map_or(&[], |v| v.as_slice()) }
    };
    for (k, &i) in order.iter().enumerate() {
        let g = &gates[i];
        pts.extend_from_slice(vias(k));
        let prev = *pts.last().unwrap();
        let next = order.get(k + 1).map_or(g.center + (g.center - prev), |&j| vias(k + 1).first().copied().unwrap_or(gates[j].center));
        let n = g.normal();
        let s = if n.dot(next - prev) >= 0.0 { 1.0 } else { -1.0 };
        // Run-in/out: long enough to go through square-on, short enough not to overshoot the
        // neighbouring gates.
        let reach = (0.5 * g.width.max(g.height)).clamp(0.3, 1.2);
        let d_in = reach.min(0.4 * prev.distance(g.center));
        let d_out = reach.min(0.4 * next.distance(g.center));
        let last = k == order.len() - 1;
        for p in [g.center - n * s * d_in, g.center, g.center + n * s * if last { d_out.max(0.6) } else { d_out }] {
            if p.distance(*pts.last().unwrap()) > 0.05 {
                pts.push(p);
            }
        }
    }
    pts
}

/// Centripetal Catmull-Rom through `pts`, sampled densely.
fn spline(pts: &[Vec3]) -> Vec<Vec3> {
    let n = pts.len();
    let p = |i: isize| -> Vec3 {
        if i < 0 {
            2.0 * pts[0] - pts[1]
        } else if i as usize >= n {
            2.0 * pts[n - 1] - pts[n - 2]
        } else {
            pts[i as usize]
        }
    };
    let mut out = vec![pts[0]];
    for i in 0..n as isize - 1 {
        let (p0, p1, p2, p3) = (p(i - 1), p(i), p(i + 1), p(i + 2));
        let t01 = p0.distance(p1).max(1e-4).sqrt();
        let t12 = p1.distance(p2).max(1e-4).sqrt();
        let t23 = p2.distance(p3).max(1e-4).sqrt();
        // Hermite tangents of the centripetal spline (Yuksel et al.), scaled to the segment.
        let m1 = (p1 - p0) / t01 - (p2 - p0) / (t01 + t12) + (p2 - p1) / t12;
        let m2 = (p2 - p1) / t12 - (p3 - p1) / (t12 + t23) + (p3 - p2) / t23;
        let (m1, m2) = (m1 * t12, m2 * t12);
        let steps = ((p1.distance(p2) / 0.005).ceil() as usize).clamp(8, 2000);
        for k in 1..=steps {
            let t = k as f32 / steps as f32;
            let (t2, t3) = (t * t, t * t * t);
            out.push(
                (2.0 * t3 - 3.0 * t2 + 1.0) * p1 + (t3 - 2.0 * t2 + t) * m1 + (-2.0 * t3 + 3.0 * t2) * p2 + (t3 - t2) * m2,
            );
        }
    }
    out
}

/// Push the path out of solids and smooth it again, keeping the gate centres (and the ends) fixed.
/// Works on a resampled 4 cm polyline.
fn relax(path: &Path, gates: &[Gate], solids: &[Solid], ground: Option<&Terrain>, clearance: f32) -> Vec<Vec3> {
    let step = 0.04;
    let n = (path.len() / step).ceil().max(2.0) as usize + 1;
    let mut p: Vec<Vec3> = (0..n).map(|i| path.at(path.len() * i as f32 / (n - 1) as f32)).collect();
    let mut pinned = vec![false; n];
    pinned[0] = true;
    pinned[n - 1] = true;
    for g in gates {
        // every pass through the gate: the nearest sample within 5 cm of the opening's centre
        for i in 1..n - 1 {
            let d = p[i].distance(g.center);
            if d < 0.05 && d <= p[i - 1].distance(g.center) && d <= p[i + 1].distance(g.center) {
                pinned[i] = true;
            }
        }
    }
    let near: Vec<Vec<usize>> = p
        .iter()
        .map(|&q| {
            let r = Vec3::splat(clearance + 0.6);
            let bb = crate::geom::Aabb { min: q - r, max: q + r };
            (0..solids.len()).filter(|&k| solids[k].bounds.overlaps(&bb)).collect()
        })
        .collect();
    for it in 0..400 {
        let mut moved = 0.0f32;
        for i in 0..n {
            if pinned[i] {
                continue;
            }
            for &k in &near[i] {
                if let Some((nrm, depth)) = solids[k].sphere_contact(p[i], clearance) {
                    p[i] += nrm * (depth + 0.002);
                    moved = moved.max(depth);
                }
            }
            if let Some((nrm, depth)) = ground.and_then(|t| t.sphere_contact(p[i], clearance * 2.0)) {
                p[i] += nrm * (depth + 0.002);
                moved = moved.max(depth);
            }
        }
        if moved < 1e-4 && it > 20 {
            break;
        }
        if it < 380 {
            for _ in 0..4 {
                let prev = p.clone();
                for i in 1..n - 1 {
                    if !pinned[i] {
                        p[i] = prev[i] * 0.5 + (prev[i - 1] + prev[i + 1]) * 0.25;
                    }
                }
            }
        }
    }
    p
}

/// A dense polyline with cumulative arc length.
pub struct Path {
    pub pts: Vec<Vec3>,
    pub s: Vec<f32>,
}

impl Path {
    pub fn new(pts: Vec<Vec3>) -> Self {
        let mut s = vec![0.0];
        for w in pts.windows(2) {
            s.push(s.last().unwrap() + w[0].distance(w[1]));
        }
        Self { pts, s }
    }

    pub fn len(&self) -> f32 {
        *self.s.last().unwrap()
    }

    fn index(&self, d: f32) -> (usize, f32) {
        let d = d.clamp(0.0, self.len());
        let i = self.s.partition_point(|&x| x <= d).clamp(1, self.s.len() - 1) - 1;
        let seg = (self.s[i + 1] - self.s[i]).max(1e-6);
        (i, ((d - self.s[i]) / seg).clamp(0.0, 1.0))
    }

    pub fn at(&self, d: f32) -> Vec3 {
        let (i, f) = self.index(d);
        self.pts[i].lerp(self.pts[i + 1], f)
    }
}

fn gaussian_smooth<T: Copy + std::ops::Add<Output = T> + std::ops::Mul<f32, Output = T>>(v: &[T], sigma: f32) -> Vec<T> {
    if sigma < 0.5 {
        return v.to_vec();
    }
    let r = (sigma * 3.0).ceil() as isize;
    let w: Vec<f32> = (-r..=r).map(|k| (-(k * k) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    (0..v.len() as isize)
        .map(|i| {
            let mut acc: Option<T> = None;
            let mut wsum = 0.0;
            for k in -r..=r {
                let j = (i + k).clamp(0, v.len() as isize - 1) as usize;
                let wk = w[(k + r) as usize];
                acc = Some(match acc {
                    None => v[j] * wk,
                    Some(a) => a + v[j] * wk,
                });
                wsum += wk;
            }
            acc.unwrap() * (1.0 / wsum)
        })
        .collect()
}

/// Plan the whole fly-through: one camera pose per video frame.
#[allow(clippy::too_many_arguments)]
pub fn plan(
    gates: &[Gate],
    via: &[Vec<Vec3>],
    solids: &[Solid],
    ground: Option<&Terrain>,
    spawn: Vec3,
    spawn_yaw: f32,
    fps: f32,
    top_speed: f32,
) -> Vec<Pose> {
    let rough = Path::new(spline(&waypoints(gates, via, spawn, spawn_yaw)));
    let path = Path::new(spline(&relax(&rough, gates, solids, ground, 0.06)));
    let len = path.len();
    let vmax = if top_speed > 0.0 { top_speed } else { (len / 28.0).clamp(1.0, 5.0) };
    let (a_lat, a_long) = (2.0 + vmax * 0.6, 0.8 + vmax * 0.25);

    // Speed profile on a 2 cm grid: curvature limit, then acceleration limits both ways.
    let ds = 0.02;
    let n = (len / ds).ceil() as usize + 1;
    let at = |i: usize| path.at(i as f32 * ds);
    let mut v: Vec<f32> = (0..n)
        .map(|i| {
            let (a, b, c) = (at(i.saturating_sub(10)), at(i), at((i + 10).min(n - 1)));
            let (u, w) = ((b - a).normalize_or_zero(), (c - b).normalize_or_zero());
            let kappa = u.angle_between(w) / (a.distance(c) * 0.5).max(1e-3);
            if kappa.is_finite() && kappa > 1e-4 { (a_lat / kappa).sqrt().min(vmax) } else { vmax }
        })
        .collect();
    v = gaussian_smooth(&v, 15.0).into_iter().zip(&v).map(|(s, &r)| s.min(r * 1.15)).collect();
    v[0] = 0.0;
    v[n - 1] = 0.0;
    for i in 1..n {
        v[i] = v[i].min((v[i - 1] * v[i - 1] + 2.0 * a_long * ds).sqrt());
    }
    for i in (0..n - 1).rev() {
        v[i] = v[i].min((v[i + 1] * v[i + 1] + 2.0 * a_long * ds).sqrt());
    }
    let v = gaussian_smooth(&v, 12.0);
    let speed = |d: f32| {
        let x = (d / ds).clamp(0.0, (n - 1) as f32);
        let i = (x as usize).min(n - 2);
        v[i] + (v[i + 1] - v[i]) * (x - i as f32)
    };

    // Distance along the path for each frame.
    let dt = 1.0 / fps;
    let mut dist = vec![0.0f32];
    let mut d = 0.0;
    while d < len {
        d += speed(d).max(0.06) * dt;
        dist.push(d.min(len));
    }
    // Hold a moment at the start and the end.
    let hold = (0.6 * fps) as usize;
    let mut frames: Vec<f32> = std::iter::repeat_n(0.0, hold).chain(dist).collect();
    frames.extend(std::iter::repeat_n(len, hold));

    // Camera: looks a little ahead along the path, banks into turns.
    let pos: Vec<Vec3> = frames.iter().map(|&d| path.at(d)).collect();
    let look: Vec<Vec3> = frames
        .iter()
        .zip(&pos)
        .map(|(&d, &p)| {
            let ahead = 0.35 + 0.45 * speed(d);
            let mut f = path.at(d + ahead) - p;
            if d + ahead > len {
                f += path.at(len) - path.at(len - 0.3); // keep looking forward at the end
            }
            f.normalize_or(Vec3::NEG_Z)
        })
        .collect();
    let look: Vec<Vec3> = gaussian_smooth(&look, 0.12 * fps).into_iter().map(|f| f.normalize_or(Vec3::NEG_Z)).collect();

    // Bank from the yaw rate: tan(bank) = v * yaw_rate / g, softened.
    let yaw: Vec<f32> = look.iter().map(|f| f.x.atan2(-f.z) * -1.0).collect();
    let mut bank: Vec<f32> = (0..frames.len())
        .map(|i| {
            let (a, b) = (yaw[i.saturating_sub(1)], yaw[(i + 1).min(frames.len() - 1)]);
            let mut dy = b - a;
            while dy > std::f32::consts::PI {
                dy -= std::f32::consts::TAU;
            }
            while dy < -std::f32::consts::PI {
                dy += std::f32::consts::TAU;
            }
            let rate = dy / (2.0 * dt);
            // Little bank when looking steeply up/down (dives).
            let level = 1.0 - look[i].y.abs();
            ((speed(frames[i]) * rate / 9.81).atan() * 0.7 * level).clamp(-0.45, 0.45)
        })
        .collect();
    bank = gaussian_smooth(&bank, 0.2 * fps);

    // Up vector: carried along (so straight-down dives don't flip), pulled back towards level.
    let mut up = Vec3::Y;
    let mut race = 0usize;
    let mut poses = Vec::with_capacity(frames.len());
    for i in 0..frames.len() {
        let f = look[i];
        let carried = (up - f * up.dot(f)).normalize_or(Vec3::Y);
        let level = Vec3::Y - f * f.y;
        up = if level.length() > 0.15 { carried.lerp(level.normalize(), 0.12).normalize() } else { carried };
        let rot = Transform::default().looking_to(f, up).rotation * Quat::from_rotation_z(bank[i]);
        if i > 0 && !gates.is_empty() && gates[race].crossed(pos[i - 1], pos[i]) {
            race = (race + 1) % gates.len();
        }
        poses.push(Pose { pos: pos[i], rot, next_gate: race });
    }
    poses
}

// ---------------------------------------------------------------------------
// Recording
// ---------------------------------------------------------------------------

#[derive(Component)]
pub struct TourCamera;

#[derive(Resource, Default)]
struct Tour {
    poses: Vec<Pose>,
    frame: usize,
    warmup: usize,
    target: Handle<Image>,
    /// Captured frames waiting to be written in order.
    pending: BTreeMap<usize, Vec<u8>>,
    written: usize,
    ffmpeg: Option<Child>,
    done: bool,
}

pub struct TourPlugin;

impl Plugin for TourPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Tour>().add_systems(Startup, setup).add_systems(Update, drive);
    }
}

fn setup(mut commands: Commands, args: Res<TourArgs>, mut images: ResMut<Assets<Image>>, mut tour: ResMut<Tour>) {
    tour.target = images.add(Image::new_target_texture(args.width, args.height, TextureFormat::Rgba8UnormSrgb, None));
    commands.spawn((
        TourCamera,
        Camera3d::default(),
        RenderTarget::Image(tour.target.clone().into()),
        Projection::Perspective(PerspectiveProjection {
            near: 0.01,
            far: 150.0,
            fov: args.vfov.to_radians(),
            aspect_ratio: args.width as f32 / args.height as f32,
            ..default()
        }),
        Transform::default(),
    ));
}

#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    args: Res<TourArgs>,
    map: Res<MapInfo>,
    course: Option<Res<Course>>,
    colliders: Res<Colliders>,
    mut tour: ResMut<Tour>,
    mut race: ResMut<RaceState>,
    mut cam: Query<&mut Transform, With<TourCamera>>,
    mut fpv: Query<&mut Camera, (With<crate::hud::FpvCamera>, Without<TourCamera>)>,
    mut exit: MessageWriter<AppExit>,
) {
    for mut c in &mut fpv {
        c.is_active = false;
    }
    let Some(course) = course else { return };
    if (colliders.0.is_empty() && colliders.1.is_none()) || tour.done {
        return;
    }
    if tour.poses.is_empty() {
        if let Some((pos, yaw, pitch)) = args.still {
            let rot = Quat::from_euler(EulerRot::YXZ, yaw.to_radians(), pitch.to_radians(), 0.0);
            tour.poses = vec![Pose { pos, rot, next_gate: 0 }];
            let Ok(mut t) = cam.single_mut() else { return };
            *t = Transform { translation: pos, rotation: rot, ..default() };
            return;
        }
        tour.poses = plan(&course.gates, &course.via, &colliders.0, colliders.1.as_deref(), map.spawn, map.spawn_yaw, args.fps as f32, args.speed);
        info!(
            "tour of '{}': {} frames ({:.1} s at {} fps) -> {}",
            map.name,
            tour.poses.len(),
            tour.poses.len() as f32 / args.fps as f32,
            args.fps,
            args.out
        );
        tour.ffmpeg = Command::new("ffmpeg")
            .args(["-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s"])
            .arg(format!("{}x{}", args.width, args.height))
            .args(["-r", &args.fps.to_string(), "-i", "-"])
            .args(["-c:v", "libx264", "-preset", "slow", "-crf", "20", "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
            .arg(&args.out)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| error!("couldn't start ffmpeg: {e}"))
            .ok();
        if tour.ffmpeg.is_none() {
            tour.done = true;
            exit.write(AppExit::error());
            return;
        }
    }

    // Write captured frames in order.
    while let Some(data) = {
        let w = tour.written;
        tour.pending.remove(&w)
    } {
        if let Some(stdin) = tour.ffmpeg.as_mut().and_then(|c| c.stdin.as_mut()) {
            if let Err(e) = stdin.write_all(&data) {
                error!("ffmpeg: {e}");
                tour.done = true;
                exit.write(AppExit::error());
                return;
            }
        }
        tour.written += 1;
        if tour.written % (args.fps as usize * 5) == 0 {
            info!("tour: {}/{} frames", tour.written, tour.poses.len());
        }
    }
    if tour.written >= tour.poses.len() {
        if let Some(mut child) = tour.ffmpeg.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
        info!("tour saved: {}", args.out);
        tour.done = true;
        exit.write(AppExit::Success);
        return;
    }

    // Let textures, meshes and lightmaps upload before the first frame.
    let Ok(mut t) = cam.single_mut() else { return };
    if args.still.is_some() {
        tour.warmup += 1;
        if tour.warmup == 90 {
            // the atmosphere's sky lighting needs a few frames to converge
            let out = args.out.clone();
            commands.spawn(Screenshot::image(tour.target.clone())).observe(bevy::render::view::screenshot::save_to_disk(out));
        }
        if tour.warmup == 100 {
            info!("still saved: {}", args.out);
            tour.done = true;
            exit.write(AppExit::Success);
        }
        return;
    }
    if tour.warmup < 30 {
        tour.warmup += 1;
        let p = tour.poses[0];
        *t = Transform { translation: p.pos, rotation: p.rot, ..default() };
        return;
    }
    // Keep only a few frames in flight.
    if tour.frame >= tour.poses.len() || tour.frame - tour.written > 6 {
        return;
    }
    let i = tour.frame;
    let p = tour.poses[i];
    *t = Transform { translation: p.pos, rotation: p.rot, ..default() };
    if race.next_gate != p.next_gate {
        race.next_gate = p.next_gate;
    }
    commands.spawn(Screenshot::image(tour.target.clone())).observe(move |ev: On<ScreenshotCaptured>, mut tour: ResMut<Tour>| {
        if let Some(data) = ev.image.data.clone() {
            tour.pending.insert(i, data);
        }
    });
    tour.frame += 1;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::parse_map_file;

    /// The tour camera never flies through anything (walls, furniture, gate frames).
    #[test]
    fn tours_are_clear() {
        let mut report = Vec::new();
        for entry in std::fs::read_dir("maps").unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "toml") {
                continue;
            }
            let p = path.to_string_lossy().into_owned();
            let map = parse_map_file(&p).unwrap();
            let mut solids: Vec<Solid> = map.solids().unwrap().into_iter().map(|(s, _)| s).collect();
            for (g, def) in map.gate_list().iter().zip(&map.gates) {
                let solid = def.frame != "marker";
                let (bars, stands) = g.frame(if solid { 0.03 } else { 0.012 }, solid);
                if solid {
                    solids.extend(bars);
                }
                solids.extend(stands);
            }
            let gates = map.gate_list();
            let via: Vec<Vec<Vec3>> = map.gates.iter().map(|g| g.via.iter().map(|&p| Vec3::from(p)).collect()).collect();
            let spawn = Vec3::new(map.spawn[0], map.spawn_height, map.spawn[1]);
            let poses = plan(&gates, &via, &solids, map.ground.as_deref(), spawn, map.spawn_yaw, 60.0, 0.0);
            let mut hits = 0;
            for (i, pose) in poses.iter().enumerate() {
                if let Some(s) = solids.iter().find(|s| s.sphere_contact(pose.pos, 0.025).is_some()) {
                    if hits < 3 {
                        report.push(format!("{p}: frame {i} at {:.2} hits solid at {:.2} (half {:.2})", pose.pos, s.center, s.half));
                    }
                    hits += 1;
                }
                if map.ground.as_ref().is_some_and(|t| t.sphere_contact(pose.pos, 0.025).is_some()) {
                    if hits < 3 {
                        report.push(format!("{p}: frame {i} at {:.2} hits the ground", pose.pos));
                    }
                    hits += 1;
                }
            }
            assert_eq!(poses.last().unwrap().next_gate, if gates.len() > 1 { 1 } else { 0 }, "{p}: lap not completed");
            println!("{p}: {:.1} s", poses.len() as f32 / 60.0);
        }
        assert!(report.is_empty(), "\n{}", report.join("\n"));
    }
}
