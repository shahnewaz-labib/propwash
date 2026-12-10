//! Betaflight OSD, rendered the way a MAX7456 does it: a 30x16 grid of 12x18-pixel glyphs from the
//! real Betaflight font, drawn into a 360x288 overlay that the analog video shader composites
//! *before* noise and breakup (so the OSD tears with the picture, like real analog).
//! Digital systems use Betaflight's HD canvas instead: 53x20 characters over a 16:9 picture.

use crate::config::{Config, OsdConfig, OsdPos};
use crate::input::{InputSource, Sticks};
use crate::quad::{attitude, QuadState, RaceState};
use crate::world::{Colliders, Course, MapInfo};
use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// SD (analog PAL) canvas; element positions in the config are on this grid.
pub const COLS: usize = 30;
pub const ROWS: usize = 16;
/// HD canvas (DJI O3/O4, Walksnail, HDZero).
const HD_COLS: usize = 53;
const HD_ROWS: usize = 20;
const GW: usize = 12;
const GH: usize = 18;

/// The character grid in use: SD for analog, HD for digital.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Layout {
    cols: usize,
    rows: usize,
    /// Glyph pixel size: 1 = the MCM's 12x18, 3 = smoothed 36x54 for HD.
    scale: usize,
}

impl Layout {
    fn for_config(cfg: &Config) -> Self {
        if cfg.video.digital() { Self { cols: HD_COLS, rows: HD_ROWS, scale: 3 } } else { Self { cols: COLS, rows: ROWS, scale: 1 } }
    }
    /// Screen centre used by crosshairs / horizon / sidebars (BF: column 14, row 7 on PAL).
    fn center(&self) -> (i32, i32) {
        (self.cols as i32 / 2 - 1, self.rows as i32 / 2 - 1)
    }
    /// Move an SD position onto this grid (spread out proportionally).
    fn map(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let fx = x as f32 * (self.cols - 1) as f32 / (COLS - 1) as f32;
        let fy = y as f32 * (self.rows - 1) as f32 / (ROWS - 1) as f32;
        (fx.round() as i32, fy.round() as i32)
    }
    fn pixels(&self) -> (u32, u32) {
        ((self.cols * GW * self.scale) as u32, (self.rows * GH * self.scale) as u32)
    }
}

const FONT_MCM: &str = include_str!("../assets/betaflight.mcm");

// Betaflight symbol codes (src/main/drivers/osd_symbols.h).
mod sym {
    pub const RSSI: u8 = 0x01;
    pub const AH_RIGHT: u8 = 0x02;
    pub const AH_LEFT: u8 = 0x03;
    pub const THR: u8 = 0x04;
    pub const VOLT: u8 = 0x06;
    pub const MAH: u8 = 0x07;
    pub const M: u8 = 0x0C;
    pub const AH_DECORATION: u8 = 0x13;
    pub const AH_CENTER_LINE: u8 = 0x72;
    pub const AH_CENTER: u8 = 0x73;
    pub const AH_CENTER_LINE_RIGHT: u8 = 0x74;
    pub const LINK_QUALITY: u8 = 0x7B;
    pub const ALTITUDE: u8 = 0x7F;
    pub const AH_BAR9_0: u8 = 0x80;
    pub const BATT_FULL: u8 = 0x90;
    pub const BATT_EMPTY: u8 = 0x96;
    pub const AMP: u8 = 0x9A;
    pub const ON_M: u8 = 0x9B;
    pub const FLY_M: u8 = 0x9C;
    pub const SPEED: u8 = 0x70;
    pub const KPH: u8 = 0x9E;
    pub const KM: u8 = 0x7D;
    pub const HOME: u8 = 0x11;
    /// 16 direction arrows: 0x60 points down, 0x64 right, 0x68 up, 0x6C left.
    pub const ARROW_SOUTH: u8 = 0x60;
    pub const SMALL_UP: u8 = 0x75;
    pub const SMALL_DOWN: u8 = 0x76;
}

/// Glyph pixels: 0 = black, 1 = white, 2 = transparent.
#[derive(Resource)]
struct Font {
    sd: Vec<[u8; GW * GH]>,
    /// Scale3x-smoothed glyphs (36x54) for the HD canvas.
    hd: Vec<Vec<u8>>,
}

/// Scale3x (AdvMAME3x): triples a pixel-art image keeping diagonals smooth instead of blocky.
fn scale3x(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let at = |x: isize, y: isize| -> u8 {
        if x < 0 || y < 0 || x >= w as isize || y >= h as isize { 2 } else { src[y as usize * w + x as usize] }
    };
    let mut out = vec![2u8; w * h * 9];
    for y in 0..h as isize {
        for x in 0..w as isize {
            let (a, b, c) = (at(x - 1, y - 1), at(x, y - 1), at(x + 1, y - 1));
            let (d, e, f) = (at(x - 1, y), at(x, y), at(x + 1, y));
            let (g, hh, i) = (at(x - 1, y + 1), at(x, y + 1), at(x + 1, y + 1));
            let px = if b != hh && d != f {
                [
                    if d == b { d } else { e },
                    if (d == b && e != c) || (b == f && e != a) { b } else { e },
                    if b == f { f } else { e },
                    if (d == b && e != g) || (d == hh && e != a) { d } else { e },
                    e,
                    if (b == f && e != i) || (hh == f && e != c) { f } else { e },
                    if d == hh { d } else { e },
                    if (d == hh && e != i) || (hh == f && e != g) { hh } else { e },
                    if hh == f { f } else { e },
                ]
            } else {
                [e; 9]
            };
            for k in 0..9 {
                let (ox, oy) = (k % 3, k / 3);
                out[(y as usize * 3 + oy) * w * 3 + x as usize * 3 + ox] = px[k];
            }
        }
    }
    out
}

fn parse_mcm(text: &str) -> Vec<[u8; GW * GH]> {
    let lines: Vec<&str> = text.split_whitespace().skip(1).collect();
    (0..256)
        .map(|c| {
            let mut g = [2u8; GW * GH];
            for (b, line) in lines.iter().skip(c * 64).take(54).enumerate() {
                for k in 0..4 {
                    g[b * 4 + k] = match &line[k * 2..k * 2 + 2] {
                        "00" => 0,
                        "10" => 1,
                        _ => 2,
                    };
                }
            }
            g
        })
        .collect()
}

/// The overlay image the video shader composites.
#[derive(Resource, Clone)]
pub struct OsdImage(pub Handle<Image>);

#[derive(Resource, Default)]
struct OsdState {
    was_armed: bool,
    armed_at: f32,
    on_since: f32,
    show_stats: bool,
    stats: FlightStats,
    last_grid: Vec<u8>,
    layout: Option<Layout>,
    last_draw: f32,
    /// Distance flown since arming (m), and where it was last measured.
    trip: f32,
    last_pos: Option<Vec3>,
}

#[derive(Default, Clone, Copy)]
struct FlightStats {
    start_fly: f32,
    start_mah: f32,
    start_crashes: u32,
    fly_time: f32,
    max_speed: f32,
    min_voltage: f32,
    max_alt: f32,
    max_dist: f32,
    mah: f32,
    crashes: u32,
}

/// Simulated radio + video links from the pilot's spot (distance + walls in the way).
#[derive(Resource, Default)]
pub struct Link {
    pub rssi_dbm: f32,
    pub lq: u32,
    /// 5.8 GHz analog video signal at the goggles (dBm) and resulting picture quality 0..1.
    pub video_dbm: f32,
    pub video_quality: f32,
}

pub struct OsdPlugin;

impl Plugin for OsdPlugin {
    fn build(&self, app: &mut App) {
        let mut img = Image::new_fill(
            Extent3d { width: (COLS * GW) as u32, height: (ROWS * GH) as u32, depth_or_array_layers: 1 },
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD,
        );
        img.sampler = ImageSampler::linear();
        let handle = app.world_mut().resource_mut::<Assets<Image>>().add(img);
        app.insert_resource(OsdImage(handle))
            .insert_resource({
                let sd = parse_mcm(FONT_MCM);
                let hd = sd.iter().map(|g| scale3x(g, GW, GH)).collect();
                Font { sd, hd }
            })
            .init_resource::<OsdState>()
            .init_resource::<Link>()
            .add_systems(Update, (update_link, track_flight, draw_osd).chain());
    }
}

/// Canvas = the video frame (4:3 analog or 16:9 digital) fitted inside the window.
/// Returns (origin, size).
pub fn canvas(window: &Window, aspect: f32) -> (Vec2, Vec2) {
    let (w, h) = (window.width(), window.height());
    let (cw, ch) = if w / h > aspect { (h * aspect, h) } else { (w, w / aspect) };
    let origin = Vec2::new((w - cw) * 0.5, (h - ch) * 0.5);
    (origin, Vec2::new(cw, ch))
}

fn pos_of(cfg: &OsdConfig, name: &str) -> Option<(i32, i32)> {
    let p: OsdPos = cfg.elements.get(name).copied().or_else(|| OsdConfig::default().elements.get(name).copied())?;
    p.on.then_some((p.x, p.y))
}

fn update_link(
    time: Res<Time<Real>>,
    cfg: Res<Config>,
    q: Res<QuadState>,
    colliders: Res<Colliders>,
    map: Res<MapInfo>,
    mut link: ResMut<Link>,
    mut terrain_los: Local<(f32, Vec3, bool)>,
) {
    let pilot = map.pilot;
    // the terrain line of sight (up to 400 height samples) every 0.1 s or 5 m is plenty
    let now = time.elapsed_secs();
    if colliders.is_changed() || now - terrain_los.0 > 0.1 || terrain_los.1.distance_squared(q.pos) > 25.0 {
        *terrain_los = (now, q.pos, colliders.1.as_ref().is_some_and(|t| t.segment_hits(pilot, q.pos)));
    }
    let d = (q.pos - pilot).length().max(0.5);
    // Count walls / big furniture crossing the line of sight (thin gate bars and legs don't count).
    let walls = colliders
        .0
        .iter()
        .filter(|b| b.size() > 1.0)
        .filter(|b| b.segment_hits(pilot, q.pos))
        .count() as f32
        // a hill or dune between you and the quad blocks like a few walls
        + if terrain_los.2 { 3.0 } else { 0.0 };
    // Control link: an ELRS-class 2.4 GHz radio (~100 mW, -20 dBm at 1 m, good for 10+ km in the open)
    link.rssi_dbm = -20.0 - 20.0 * d.log10() - 9.0 * walls;
    // Video: VTX power - free-space loss at 5.8 GHz (47.7 dB @ 1 m) - walls. Analog stays clean
    // down to about -75 dBm and is mostly snow by -92 dBm.
    link.video_dbm = cfg.video.vtx_power_dbm - 47.7 - 20.0 * d.log10() - cfg.video.wall_loss_db * walls;
    link.video_quality = if cfg.video.digital() {
        // Digital: antenna gain on both ends (+5 dB), a perfect picture down to about -88 dBm,
        // then a short cliff (bitrate drops, blocks, stutter) until it's lost around -100 dBm.
        // 25 mW: clean to ~1 km; 1 W: clean to ~6 km.
        link.video_dbm += 5.0;
        ((link.video_dbm + 100.0) / 12.0).clamp(0.0, 1.0)
    } else {
        ((link.video_dbm + 92.0) / 17.0).clamp(0.0, 1.0)
    };
    let margin = link.rssi_dbm - (-105.0); // dB above receiver sensitivity
    link.lq = (100.0 - (10.0 - margin).max(0.0) * 8.0).clamp(0.0, 100.0) as u32;
}

fn track_flight(time: Res<Time>, cfg: Res<Config>, q: Res<QuadState>, sticks: Res<Sticks>, map: Res<MapInfo>, mut st: ResMut<OsdState>) {
    let now = time.elapsed_secs();
    if sticks.reset {
        // New battery: reset on-timer and drop the stats screen.
        st.on_since = now;
        st.show_stats = false;
    }
    if q.armed && !st.was_armed {
        st.armed_at = now;
        st.trip = 0.0;
        st.last_pos = None;
        st.show_stats = false;
        st.stats = FlightStats {
            start_fly: q.flight_time,
            start_mah: q.mah_used,
            start_crashes: q.crashes,
            min_voltage: q.voltage,
            ..default()
        };
    }
    if q.armed {
        let st = &mut *st;
        let s = &mut st.stats;
        s.fly_time = q.flight_time - s.start_fly;
        s.max_speed = s.max_speed.max(q.vel.length());
        s.min_voltage = s.min_voltage.min(q.voltage);
        s.max_alt = s.max_alt.max(q.pos.y - map.spawn.y - cfg.quad.radius);
        s.max_dist = s.max_dist.max((q.pos - map.spawn).with_y(0.0).length());
        if let Some(prev) = st.last_pos {
            st.trip += (q.pos - prev).length().min(50.0);
        }
        st.last_pos = Some(q.pos);
        s.mah = q.mah_used - s.start_mah;
        s.crashes = q.crashes - s.start_crashes;
    }
    if !q.armed && st.was_armed && st.stats.fly_time > 1.0 && cfg.osd.stats {
        st.show_stats = true;
    }
    st.was_armed = q.armed;
}

/// The character grid being composed this frame.
struct Grid(Vec<u8>, Layout);

impl Grid {
    fn put(&mut self, x: i32, y: i32, c: u8) {
        let Layout { cols, rows, .. } = self.1;
        if (0..cols as i32).contains(&x) && (0..rows as i32).contains(&y) {
            self.0[y as usize * cols + x as usize] = c;
        }
    }
    fn text(&mut self, x: i32, y: i32, s: &[u8]) {
        for (i, &c) in s.iter().enumerate() {
            self.put(x + i as i32, y, c.to_ascii_uppercase());
        }
    }
    /// Text that already holds glyph codes in the letter range (arrows): no case folding.
    fn raw(&mut self, x: i32, y: i32, s: &[u8]) {
        for (i, &c) in s.iter().enumerate() {
            self.put(x + i as i32, y, c);
        }
    }
    fn centered(&mut self, y: i32, s: &[u8]) {
        self.text((self.1.cols as i32 - s.len() as i32) / 2, y, s);
    }
}

fn mmss(t: f32) -> String {
    let t = t.max(0.0) as u32;
    format!("{:02}:{:02}", t / 60, t % 60)
}

/// `[symbol] + text` as OSD bytes.
/// "1234M" below a kilometre, "1.23KM" above (with the font's unit glyphs).
fn dist_glyphs(m: f32) -> Vec<u8> {
    if m < 1000.0 {
        let mut v = format!("{:>3.0}", m).into_bytes();
        v.push(sym::M);
        v
    } else {
        let mut v = if m < 10_000.0 { format!("{:.2}", m / 1000.0) } else { format!("{:.1}", m / 1000.0) }.into_bytes();
        v.push(sym::KM);
        v
    }
}

fn fmt_dist(m: f32) -> String {
    if m < 1000.0 { format!("{m:.0}M") } else { format!("{:.2}KM", m / 1000.0) }
}

fn with_sym(s: u8, text: &str) -> Vec<u8> {
    let mut v = vec![s];
    v.extend_from_slice(text.as_bytes());
    v
}

#[allow(clippy::too_many_arguments)]
fn draw_osd(
    time: Res<Time>,
    cfg: Res<Config>,
    q: Res<QuadState>,
    sticks: Res<Sticks>,
    race: Res<RaceState>,
    course: Option<Res<Course>>,
    link: Res<Link>,
    font: Res<Font>,
    image: Res<OsdImage>,
    map: Res<MapInfo>,
    outdoor: Res<crate::terrain::Outdoor>,
    mut st: ResMut<OsdState>,
    mut images: ResMut<Assets<Image>>,
    playback: Option<Res<crate::playback::Playback>>,
) {
    let now = time.elapsed_secs();
    let blink = (now * 2.5) as u32 % 2 == 0;
    let osd = &cfg.osd;
    let layout = Layout::for_config(&cfg);
    let (cx, cy) = layout.center();
    let mut g = Grid(vec![b' '; layout.cols * layout.rows], layout);
    let fmt_lap = |v: Option<f32>| v.map_or("--.--".to_string(), |s| format!("{s:.2}"));

    if st.show_stats {
        let s = st.stats;
        let lines = [
            "  --- STATS ---".to_string(),
            String::new(),
            format!("FLY TIME     : {}", mmss(s.fly_time)),
            format!("MAX SPEED    : {:.0}KM/H", s.max_speed * 3.6),
            format!("MIN BATTERY  : {:.2}V", s.min_voltage * cfg.quad.cells.max(1) as f32),
            format!("USED MAH     : {:.0}", s.mah),
            format!("MAX ALTITUDE : {:.1}M", s.max_alt),
            format!("MAX DISTANCE : {}", fmt_dist(s.max_dist)),
            format!("TRIP         : {}", fmt_dist(st.trip)),
            format!("CRASHES      : {}", s.crashes),
            format!("BEST LAP     : {}", fmt_lap(race.best_lap)),
        ];
        for (i, l) in lines.iter().enumerate() {
            let (x, y) = layout.map((5, 3));
            g.text(x, y + i as i32, l.as_bytes());
        }
    } else {
        let el = |name: &str| pos_of(osd, name).map(|p| layout.map(p));
        if let Some((x, y)) = el("craft_name") {
            g.text(x, y, osd.craft_name.as_bytes());
        }
        if let Some((x, y)) = el("link_quality") {
            g.text(x, y, &with_sym(sym::LINK_QUALITY, &format!("{:>3}", link.lq)));
        }
        if let Some((x, y)) = el("rssi_dbm") {
            g.text(x, y, &with_sym(sym::RSSI, &format!("{:>4.0}", link.rssi_dbm)));
        }
        if let Some((x, y)) = el("on_time") {
            g.text(x, y, &with_sym(sym::ON_M, &mmss(now - st.on_since)));
        }
        if let Some((x, y)) = el("fly_time") {
            g.text(x, y, &with_sym(sym::FLY_M, &mmss(q.flight_time)));
        }
        if let Some((x, y)) = el("flight_mode") {
            let mode = if q.turtle { "TURT" } else if sticks.angle_mode { "ANGL" } else { "ACRO" };
            g.text(x, y, mode.as_bytes());
        }
        if let Some((x, y)) = el("battery") {
            // 1S: the battery glyph steps from full to empty between 4.2 V and 3.3 V.
            let frac = ((q.voltage - 3.3) / 0.9).clamp(0.0, 1.0);
            let icon = sym::BATT_EMPTY - (frac * (sym::BATT_EMPTY - sym::BATT_FULL) as f32).round() as u8;
            let mut v = vec![icon];
            v.extend_from_slice(format!("{:.2}", q.voltage * cfg.quad.cells.max(1) as f32).as_bytes());
            v.push(sym::VOLT);
            g.text(x, y, &v);
        }
        if let Some((x, y)) = el("current") {
            let mut v = format!("{:>5.2}", q.current).into_bytes();
            v.push(sym::AMP);
            g.text(x, y, &v);
        }
        if let Some((x, y)) = el("mah_drawn") {
            let mut v = format!("{:>4.0}", q.mah_used).into_bytes();
            v.push(sym::MAH);
            g.text(x, y, &v);
        }
        if let Some((x, y)) = el("throttle") {
            g.text(x, y, &with_sym(sym::THR, &format!("{:>3.0}", sticks.throttle * 100.0)));
        }
        if let Some((x, y)) = el("altitude") {
            // above the launch point, like a flight controller's baro altitude
            let mut v = with_sym(sym::ALTITUDE, &format!("{:.1}", q.pos.y - map.spawn.y - cfg.quad.radius));
            v.push(sym::M);
            g.text(x, y, &v);
        }
        // GPS items (a plane or an outdoor map: a whoop indoors has no GPS); airspeed needs a pitot
        let gps = cfg.quad.wing.is_some() || outdoor.terrain.is_some();
        let el_gps = |name: &str| el(name).filter(|_| gps);
        let speed_text = |label: &str, v: f32| {
            let mut t = format!("{label}{:>3.0}", v * 3.6).into_bytes();
            t.push(sym::KPH);
            t
        };
        if let Some((x, y)) = el_gps("ground_speed") {
            g.text(x, y, &speed_text("GS", Vec2::new(q.vel.x, q.vel.z).length()));
        }
        if let Some((x, y)) = el("air_speed").filter(|_| cfg.quad.wing.is_some()) {
            g.text(x, y, &speed_text("AS", q.airspeed));
        }
        if let Some((x, y)) = el_gps("vario") {
            let vs = q.vel.y;
            let mut t = vec![if vs >= 0.0 { sym::SMALL_UP } else { sym::SMALL_DOWN }];
            t.extend_from_slice(format!("{:.1}M/S", vs.abs()).as_bytes());
            g.raw(x, y, &t);
        }
        // heading (compass degrees, 0 = north = -Z) and the way home
        let fwd = q.rot * Vec3::NEG_Z;
        let heading = fwd.x.atan2(-fwd.z).to_degrees().rem_euclid(360.0);
        if let Some((x, y)) = el_gps("heading") {
            g.text(x, y, format!("HDG {:03.0}", heading.round() % 360.0).as_bytes());
        }
        if let Some((x, y)) = el_gps("home") {
            let to = (map.spawn - q.pos).with_y(0.0);
            let dist = to.length();
            let bearing = to.x.atan2(-to.z).to_degrees();
            let rel = (bearing - heading).rem_euclid(360.0);
            let arrow = sym::ARROW_SOUTH + ((8 - (rel / 22.5).round() as i32).rem_euclid(16)) as u8;
            let mut t = vec![sym::HOME];
            t.extend_from_slice(&dist_glyphs(dist));
            t.push(b' ');
            t.push(if dist < 5.0 { b' ' } else { arrow });
            g.raw(x, y, &t);
        }
        // wind (an estimate on a real wing; here the true horizontal wind): an arrow for where
        // it blows relative to the nose, and its speed
        if let Some((x, y)) = el_gps("wind").filter(|_| outdoor.wind.is_some() && cfg.wind) {
            let w = Vec2::new(q.wind.x, q.wind.z);
            let to = w.x.atan2(-w.y).to_degrees();
            let rel = (to - heading).rem_euclid(360.0);
            let arrow = sym::ARROW_SOUTH + ((8 - (rel / 22.5).round() as i32).rem_euclid(16)) as u8;
            let mut t = b"W".to_vec();
            t.push(if w.length() < 0.3 { b' ' } else { arrow });
            t.extend_from_slice(format!("{:>2.0}", w.length() * 3.6).as_bytes());
            t.push(sym::KPH);
            g.raw(x, y, &t);
        }
        if let Some((x, y)) = el_gps("trip") {
            let mut t = b"TR".to_vec();
            t.extend_from_slice(&dist_glyphs(st.trip));
            g.raw(x, y, &t);
        }
        if let Some((x, y)) = el("speed") {
            let mut v = with_sym(sym::SPEED, &format!("{:>3.0}", q.vel.length() * 3.6));
            v.push(sym::KPH);
            g.text(x, y, &v);
        }
        let gates = course.as_ref().map_or(0, |c| c.gates.len());
        // race elements only on maps with a course
        if let Some((x, y)) = el("gate").filter(|_| gates > 0) {
            g.text(x, y, format!("GATE {}/{}", race.next_gate + 1, gates).as_bytes());
        }
        if let Some((x, y)) = el("lap_time").filter(|_| gates > 0) {
            g.text(x, y, format!("LAP {}", fmt_lap(race.lap_start.map(|s| (race.sim_time - s) as f32))).as_bytes());
        }
        if let Some((x, y)) = el("best_lap").filter(|_| gates > 0) {
            g.text(x, y, format!("BEST {}", fmt_lap(race.best_lap)).as_bytes());
        }

        // Crosshairs, horizon sidebars and artificial horizon, using Betaflight's own glyph logic.
        if osd.crosshairs {
            g.put(cx - 1, cy, sym::AH_CENTER_LINE);
            g.put(cx, cy, sym::AH_CENTER);
            g.put(cx + 1, cy, sym::AH_CENTER_LINE_RIGHT);
        }
        if osd.horizon_sidebars {
            for y in -3..=3 {
                g.put(cx - 7, cy + y, sym::AH_DECORATION);
                g.put(cx + 7, cy + y, sym::AH_DECORATION);
            }
            g.put(cx - 6, cy, sym::AH_LEFT);
            g.put(cx + 6, cy, sym::AH_RIGHT);
        }
        if osd.artificial_horizon {
            // osdElementArtificialHorizon(): decidegrees, 9 sub-rows per character cell.
            let (roll, pitch) = attitude(q.rot);
            let roll = (roll.to_degrees() * 10.0).clamp(-400.0, 400.0) as i32;
            let max_pitch = osd.ahi_max_pitch.max(1.0);
            let mut pitch = (pitch.to_degrees() * 10.0).clamp(-max_pitch * 10.0, max_pitch * 10.0) as i32;
            pitch = pitch * 25 / max_pitch as i32;
            pitch -= 41;
            for x in -4..=4 {
                let y = (-roll * x) / 64 - pitch;
                if (0..=81).contains(&y) {
                    g.put(cx + x, cy - 4 + y / 9, sym::AH_BAR9_0 + (y % 9) as u8);
                }
            }
        }

        // Warnings (blinking), BF style.
        let warning: Option<&str> = if q.turtle {
            Some("CRASH FLIP")
        } else if q.armed && now - st.armed_at < 1.5 {
            Some("ARMED")
        } else if q.armed && q.voltage < osd.critical_voltage {
            blink.then_some("LAND NOW")
        } else if q.armed && q.voltage < osd.warn_voltage {
            blink.then_some("LOW BATTERY")
        } else if q.props.iter().any(|h| *h < 0.3) {
            blink.then_some("PROP BROKEN")
        } else if q.props.iter().any(|h| *h < 0.95) {
            Some("PROP DAMAGE")
        } else if !q.armed && sticks.arm_switch && q.arm_refused_angle {
            blink.then_some("ANGLE")
        } else if !q.armed && sticks.arm_switch && (q.arm_blocked || sticks.throttle >= 0.05) {
            blink.then_some("THROTTLE")
        } else if !q.armed {
            Some("DISARMED")
        } else {
            None
        };
        if let (Some(w), Some((_, y))) = (warning, el("warnings")) {
            g.centered(y, w.as_bytes());
        }
        if !q.armed {
            if let Some((_, y)) = el("help") {
                let arm = if sticks.source == InputSource::Radio { "SW" } else { "SPC" };
                g.centered(y, format!("{arm} ARM M MODE R RESET C VIEW").as_bytes());
            }
        }
    }

    // The GoPro records the camera alone (no OSD, unless asked for)
    if cfg.video.gopro() && !cfg.gopro.osd {
        g.0.fill(b' ');
    }
    // nor do the replay's outside cameras
    if playback.is_some_and(|p| p.active && p.cam != crate::playback::Cam::Fpv) {
        g.0.fill(b' ');
    }

    // Only re-rasterise when a character changed. The HD canvas is big, so it's refreshed at
    // most 20 times a second (about what the flight controller's HD OSD link sends anyway).
    let new_layout = st.layout != Some(layout);
    if !new_layout && st.last_grid.as_slice() == g.0.as_slice() {
        return;
    }
    if !new_layout && layout.scale > 1 && now - st.last_draw < 0.05 {
        return;
    }
    st.last_draw = now;
    let Some(mut img) = images.get_mut(&image.0) else { return };
    let (w, h) = layout.pixels();
    if new_layout {
        img.resize(Extent3d { width: w, height: h, depth_or_array_layers: 1 });
        st.layout = Some(layout);
        st.last_grid.clear();
    }
    let (gw, gh) = (GW * layout.scale, GH * layout.scale);
    let Some(data) = img.data.as_mut() else { return };
    for row in 0..layout.rows {
        for col in 0..layout.cols {
            let k = row * layout.cols + col;
            let ch = g.0[k];
            if st.last_grid.get(k) == Some(&ch) {
                continue; // only redraw cells that changed
            }
            let glyph: &[u8] = if layout.scale > 1 { &font.hd[ch as usize] } else { &font.sd[ch as usize] };
            for py in 0..gh {
                let dst = ((row * gh + py) * w as usize + col * gw) * 4;
                for px in 0..gw {
                    let rgba: [u8; 4] = match glyph[py * gw + px] {
                        0 => [0, 0, 0, 255],
                        1 => [255, 255, 255, 255],
                        _ => [0, 0, 0, 0],
                    };
                    data[dst + px * 4..dst + px * 4 + 4].copy_from_slice(&rgba);
                }
            }
        }
    }
    st.last_grid = g.0.clone();
}
