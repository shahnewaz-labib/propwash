//! "Hills" terrain: a Black Sea style coast. Forested foothills dotted with villages rise behind a
//! coastal plain and a long pebble beach; a river winds out of the mountains through a flat valley
//! floor, a motorway runs along the foot of the hills on viaducts, and village roads wind up the
//! slopes. High mountains stand far behind in the haze.
//!
//! The ground is built once per map load (and cached on disk):
//! 1. a procedural landform (sea floor, beach, plain, hills, mountains) with the river valleys
//!    carved in, on a ~16 m grid covering 20 km;
//! 2. droplet hydraulic erosion, which cuts real branching gullies and ridges into the hills;
//! 3. roads routed with A* over the eroded ground (grades are expensive, so they wind up hills in
//!    switchbacks like real mountain roads), then villages along them, and a town on the plain;
//! 4. a land cover map (forest, fields, tea terraces, town, gravel, beach, rock) for the shader.
//!
//! At runtime `height()` adds fine detail, the river channel and road beds to the bicubic grid,
//! so physics and rendering agree to the centimetre.

use crate::terrain::{fbm, perlin, ridged, smoothstep};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BinaryHeap, HashMap};

#[derive(Deserialize, Serialize, Clone, Debug, Hash)]
#[serde(default)]
pub struct HillsDef {
    pub seed: u32,
    /// The coastline runs north-south at about this x (sea to the west).
    pub coast_x: i32,
    /// Width of the flat coastal plain between the beach and the first hills (m).
    pub plain_width: i32,
    /// Typical height of the foothills, and of the mountain range behind (m).
    pub hill_height: i32,
    pub mountain_height: i32,
    /// How far behind the first hills the mountains start rising (m).
    pub mountain_distance: i32,
    /// The detailed (eroded) area: side length and centre (m), and grid cells per side.
    pub size: i32,
    pub center: [i32; 2],
    pub cells: u32,
    /// Erosion droplets (more = deeper, more branched gullies).
    pub droplets: u32,
    /// Village roads to route up into the hills, and roughly how many houses to place.
    pub hill_roads: u32,
    pub houses: u32,
    /// Where to launch: "" = a grassy hilltop with the sea in view, "viaduct" = the meadow by
    /// the main river where the motorway crosses it on its viaduct, "beach" = on the pebble
    /// beach just up the coast from the main river mouth, the town ahead.
    pub launch: String,
    /// Width of the pebble beach (m), and how much the coastline wanders (% of the default).
    pub beach_width: i32,
    pub coast_wiggle: i32,
    /// The town is a seaside resort: a seawall and promenade with pines, hotel towers along
    /// the sea boulevard (some still going up, with cranes), a stone pine park.
    pub resort: bool,
    /// Where snow starts on the mountains (m).
    pub snow_line: i32,
    /// How steeply the sea bed drops off the beach (cm per m near the shore): pebble beaches
    /// shelve steeply.
    pub shore_slope: i32,
    /// "" = a coast (sea to the west, plain, hills, mountains); "plateau" = a high volcanic
    /// plateau with a lake and cones, no sea.
    pub landform: String,
    /// Plateau: the lake's surface height (the land rolls a little above it).
    pub plateau_height: i32,
    /// Plateau: the lake: centre x, z, half length (north-south) and half width (m).
    pub lake: [i32; 4],
    /// Plateau: how many volcanic cones rise from it.
    pub cones: u32,
    /// Share of conifers among the trees (%).
    pub conifers: i32,
    /// How dry and golden the grass is (%).
    pub dry: i32,
}

impl Default for HillsDef {
    fn default() -> Self {
        Self {
            seed: 3,
            coast_x: -2600,
            plain_width: 1300,
            hill_height: 650,
            mountain_height: 2000,
            mountain_distance: 9000,
            size: 20480,
            center: [4000, 0],
            cells: 1280,
            droplets: 700_000,
            hill_roads: 22,
            houses: 5000,
            launch: String::new(),
            beach_width: 45,
            coast_wiggle: 100,
            resort: false,
            snow_line: 2500,
            shore_slope: 7,
            landform: String::new(),
            plateau_height: 2000,
            lake: [0, 0, 0, 0],
            cones: 0,
            conifers: 10,
            dry: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Features
// ---------------------------------------------------------------------------

/// A river: dense centreline points from source to mouth with the water level, the wetted width
/// and the width of its gravel bed.
#[derive(Clone, Debug)]
pub struct River {
    pub pts: Vec<Vec2>,
    pub level: Vec<f32>,
    pub width: Vec<f32>,
    pub gravel: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoadKind {
    Motorway,
    Road,
    Street,
}

/// A road: dense centreline points (x, surface height, z).
#[derive(Clone, Debug)]
pub struct Road {
    pub pts: Vec<Vec3>,
    pub width: f32,
    pub kind: RoadKind,
}

#[derive(Clone, Debug)]
pub struct House {
    pub pos: Vec3,
    pub yaw: f32,
    /// Footprint (m), storeys, and colour/roof variants.
    pub size: Vec2,
    pub floors: u32,
    pub style: u32,
    /// Town apartment block (flat roof, many floors).
    pub block: bool,
    /// What it is: one of the `KIND_*` (a home or block, a hotel tower, a boat, ...).
    pub kind: u8,
}

pub const KIND_HOME: u8 = 0;
/// Resort hotels: white with balconies, glass, pastel, and a bare concrete frame going up.
pub const KIND_HOTEL_WHITE: u8 = 1;
pub const KIND_HOTEL_GLASS: u8 = 2;
pub const KIND_HOTEL_PASTEL: u8 = 3;
pub const KIND_HOTEL_FRAME: u8 = 4;
/// A fishing boat on the sea, a tracked excavator, a tower crane.
pub const KIND_BOAT: u8 = 10;
pub const KIND_EXCAVATOR: u8 = 11;
pub const KIND_CRANE: u8 = 12;

/// A seaside resort's front: the seawall top line, stone pines, the park.
#[derive(Clone, Debug, Default)]
pub struct Resort {
    /// The town along the coast (z range) and the promenade's distances from the waterline:
    /// beach, top of the stepped seawall, promenade, green strip, boulevard centre (m).
    pub z0: f32,
    pub z1: f32,
    pub beach: f32,
    /// Stone pines: base, height.
    pub pines: Vec<(Vec3, f32)>,
    /// The pine park: z range.
    pub park: (f32, f32),
}

impl Resort {
    pub const WALL: f32 = 6.0;
    pub const PROM: f32 = 20.0;
    pub const GREEN: f32 = 34.0;
    pub const BLVD: f32 = 40.0;
    pub const HOTELS: f32 = 50.0;
    /// Promenade height above the sea.
    pub const TOP: f32 = 4.4;
}

/// Segments bucketed on a coarse grid for nearest-segment queries.
#[derive(Default, Clone)]
struct SegGrid {
    cell: f32,
    buckets: HashMap<(i32, i32), Vec<(u32, u32)>>,
}

impl SegGrid {
    fn new(cell: f32) -> Self {
        Self { cell, buckets: HashMap::new() }
    }
    fn insert(&mut self, a: Vec2, b: Vec2, reach: f32, id: (u32, u32)) {
        let lo = a.min(b) - Vec2::splat(reach);
        let hi = a.max(b) + Vec2::splat(reach);
        for j in (lo.y / self.cell).floor() as i32..=(hi.y / self.cell).floor() as i32 {
            for i in (lo.x / self.cell).floor() as i32..=(hi.x / self.cell).floor() as i32 {
                self.buckets.entry((i, j)).or_default().push(id);
            }
        }
    }
    fn get(&self, p: Vec2) -> &[(u32, u32)] {
        self.buckets.get(&((p.x / self.cell).floor() as i32, (p.y / self.cell).floor() as i32)).map_or(&[], |v| v.as_slice())
    }
}

/// Closest point on segment ab to p: (distance, t).
fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> (f32, f32) {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
    ((a + ab * t).distance(p), t)
}

/// Land cover, two RGBA8 maps over the detailed area:
/// a = [forest, fields, town, tea], b = [gravel, beach, rock, village gardens].
#[derive(Clone)]
pub struct Cover {
    pub res: usize,
    pub a: Vec<[u8; 4]>,
    pub b: Vec<[u8; 4]>,
}

pub struct Hills {
    pub def: HillsDef,
    origin: Vec2,
    cell: f32,
    n: usize,
    heights: Vec<f32>,
    pub rivers: Vec<River>,
    river_grid: SegGrid,
    pub roads: Vec<Road>,
    road_grid: SegGrid,
    pub houses: Vec<House>,
    pub cover: Cover,
    pub spawn: Vec3,
    pub spawn_yaw: f32,
    /// The launch clearing: centre, its long axis (unit), half length ahead / behind and half
    /// width (m).
    clearing: (Vec2, Vec2, f32, f32, f32),
    /// Where the town is (centre, half extents along / across the coast).
    pub town: (Vec2, Vec2),
    /// The river centrelines before levels (for carving valleys outside the eroded grid).
    raw_rivers: Vec<River>,
    valley_grid: SegGrid,
    /// Houses by 64 m cell, for collisions.
    house_grid: HashMap<(i32, i32), Vec<u32>>,
    /// The seaside resort (when the def asks for one).
    pub resort: Option<Resort>,
    /// Stone pines by 32 m cell, for collisions.
    pine_grid: HashMap<(i32, i32), Vec<u32>>,
}

impl std::fmt::Debug for Hills {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hills").field("def", &self.def).field("roads", &self.roads.len()).field("houses", &self.houses.len()).finish()
    }
}

// ---------------------------------------------------------------------------
// The landform
// ---------------------------------------------------------------------------

/// River centrelines, source to mouth, as control points (before meanders).
fn river_controls(d: &HillsDef) -> Vec<Vec<Vec2>> {
    if plateau(d) {
        // a stream winding down from the east into the lake
        let [cx, cz, _, b] = d.lake;
        let (cx, cz, b) = (cx as f32, cz as f32, b as f32);
        return vec![vec![
            Vec2::new(cx + b + 8500.0, cz + 3200.0),
            Vec2::new(cx + b + 6000.0, cz + 1200.0),
            Vec2::new(cx + b + 3500.0, cz + 2000.0),
            Vec2::new(cx + b + 1400.0, cz + 600.0),
            Vec2::new(cx + b * 0.75, cz + 300.0),
        ]];
    }
    let c = d.coast_x as f32;
    vec![
        // the main river: out of the mountains in the east, across the plain to the sea
        vec![
            Vec2::new(c + 15200.0, 2900.0),
            Vec2::new(c + 13000.0, 3400.0),
            Vec2::new(c + 10500.0, 1800.0),
            Vec2::new(c + 7500.0, 2300.0),
            Vec2::new(c + 5200.0, 900.0),
            Vec2::new(c + 3000.0, 1300.0),
            Vec2::new(c + 1200.0, 600.0),
            Vec2::new(c - 120.0, 700.0),
        ],
        // a smaller one further north
        vec![
            Vec2::new(c + 9500.0, -5200.0),
            Vec2::new(c + 6800.0, -6100.0),
            Vec2::new(c + 4200.0, -5300.0),
            Vec2::new(c + 2000.0, -5900.0),
            Vec2::new(c + 600.0, -5600.0),
            Vec2::new(c - 120.0, -5750.0),
        ],
    ]
}

/// Catmull-Rom through the control points, plus meanders, resampled every `step` m.
fn meander(ctrl: &[Vec2], step: f32, seed: u32) -> Vec<Vec2> {
    let mut raw = Vec::new();
    for i in 0..ctrl.len() - 1 {
        let p0 = ctrl[i.saturating_sub(1)];
        let (p1, p2) = (ctrl[i], ctrl[i + 1]);
        let p3 = ctrl[(i + 2).min(ctrl.len() - 1)];
        let n = (p1.distance(p2) / 5.0).ceil() as usize;
        for k in 0..n {
            let t = k as f32 / n as f32;
            let (t2, t3) = (t * t, t * t * t);
            raw.push(0.5 * (2.0 * p1 + (p2 - p0) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t3));
        }
    }
    raw.push(*ctrl.last().unwrap());
    // sideways meanders, stronger downstream where the valley is wide
    let mut s = 0.0;
    let total: f32 = raw.windows(2).map(|w| w[0].distance(w[1])).sum();
    let mut out: Vec<Vec2> = Vec::new();
    for i in 0..raw.len() {
        if i > 0 {
            s += raw[i].distance(raw[i - 1]);
        }
        let dir = (raw[(i + 1).min(raw.len() - 1)] - raw[i.saturating_sub(1)]).normalize_or_zero();
        let side = Vec2::new(-dir.y, dir.x);
        let f = s / total;
        let amp = 25.0 + 90.0 * f;
        let off = perlin(Vec2::new(s / 420.0, 0.3), seed + 70) * amp * 1.6 + perlin(Vec2::new(s / 160.0, 1.7), seed + 71) * amp * 0.5;
        let fade = smoothstep(0.0, 300.0, s) * smoothstep(0.0, 200.0, total - s);
        out.push(raw[i] + side * off * fade);
    }
    // resample evenly
    let mut res = vec![out[0]];
    let mut carry = 0.0;
    for w in out.windows(2) {
        let len = w[0].distance(w[1]);
        let mut t = step - carry;
        while t <= len {
            res.push(w[0].lerp(w[1], t / len));
            t += step;
        }
        carry = len - (t - step);
    }
    res.push(*out.last().unwrap());
    res
}

fn plateau(d: &HillsDef) -> bool {
    d.landform == "plateau"
}

/// Plateau lake: roughly how far outside the shore p is (m; negative = in the water).
pub fn lake_sd(d: &HillsDef, p: Vec2) -> f32 {
    let [cx, cz, a, b] = d.lake;
    if a <= 0 || b <= 0 {
        return 1e6;
    }
    let (a, b) = (a as f32, b as f32);
    let rel = p - Vec2::new(cx as f32, cz as f32);
    let q = Vec2::new(rel.x / b, rel.y / a);
    let r = q.length();
    // bays and headlands, and a waist where the lake narrows
    let ang = q.y.atan2(q.x);
    let shore = 1.0 + 0.13 * fbm(Vec2::new(ang.cos(), ang.sin()) * 2.2 + 11.0, 3, d.seed + 400) - 0.12 * (-(q.y * 1.6).powi(2)).exp() * (q.x.abs() < 0.8) as i32 as f32;
    (r - shore) * b.min(a) * (0.85 + 0.15 * r.min(2.0))
}

/// Volcanic cones on a plateau: centre, height, radius.
fn cones(d: &HillsDef) -> Vec<(Vec2, f32, f32)> {
    let c = Vec2::new(d.lake[0] as f32, d.lake[1] as f32);
    (0..d.cones)
        .map(|k| {
            let h = crate::terrain::hash(k as i32, 7, d.seed + 410);
            let ang = (h & 0xffff) as f32 / 65535.0 * std::f32::consts::TAU;
            let dist = 6500.0 + ((h >> 16) & 0xff) as f32 / 255.0 * 9000.0;
            let height = 450.0 + ((h >> 24) & 0xff) as f32 / 255.0 * 900.0;
            (c + Vec2::new(ang.cos(), ang.sin()) * dist, height, 2200.0 + height * 1.6)
        })
        .collect()
}

/// The coastline x at z.
fn coast(d: &HillsDef, z: f32) -> f32 {
    let w = d.coast_wiggle as f32 / 100.0;
    d.coast_x as f32 + w * (140.0 * (z / 2600.0).sin() + 50.0 * fbm(Vec2::new(z / 900.0, 3.3), 3, d.seed + 5))
}

fn plain_width(d: &HillsDef, z: f32) -> f32 {
    d.plain_width as f32 * (0.8 + 0.45 * fbm(Vec2::new(z / 3200.0, 9.1), 3, d.seed + 6))
}

/// The landform before erosion, with rivers' valleys carved in (`valleys` = nearest valley
/// distance, floor height, floor half width, side width).
fn landform(d: &HillsDef, p: Vec2, valley: Option<(f32, f32, f32, f32)>) -> f32 {
    if plateau(d) {
        return landform_plateau(d, p, valley);
    }
    let s = d.seed;
    let dist = p.x - coast(d, p.y);
    let pw = plain_width(d, p.y);
    let mut h = if dist < 0.0 {
        let a = -dist;
        -(d.shore_slope as f32 * 0.01 * a + 0.000_05 * a * a).min(400.0) + 1.5 * fbm(p / 300.0, 3, s + 8) * smoothstep(0.0, 60.0, a)
    } else if dist < d.beach_width as f32 {
        2.6 * dist / d.beach_width as f32
    } else {
        2.6 + 9.0 * ((dist - d.beach_width as f32) / pw).min(1.6) + 1.2 * fbm(p / 500.0, 3, s + 9)
    };
    let t = dist - pw;
    if t > -400.0 {
        // hills: warped fbm and ridges under an envelope that grows inland
        let w = Vec2::new(fbm(p / 3000.0, 3, s + 10), fbm(p / 3000.0 + 5.2, 3, s + 11)) * 900.0;
        let q = (p + w) / 2100.0;
        let lumps = fbm(q, 6, s + 12) * 0.5 + 0.5;
        let crest = ridged(q * 0.7 + 3.1, 5, s + 13);
        let shape = (0.25 + 0.75 * (0.55 * lumps + 0.6 * crest)).max(0.05);
        let hills = d.hill_height as f32 * (1.0 - (-t.max(0.0) / 2600.0).exp()) * 1.35;
        let md = d.mountain_distance as f32;
        let mountains = d.mountain_height as f32 * smoothstep(md - 3000.0, md + 8000.0, t).powf(1.2) * (0.6 + 0.25 * ridged(p / 5200.0 + 7.0, 5, s + 14) + 0.25 * fbm(q * 0.6, 4, s + 16));
        // isolated hills poke up out of the plain near the edge
        let front = smoothstep(-400.0, 500.0, t + 300.0 * fbm(p / 1500.0, 3, s + 15));
        let hh = (hills + mountains) * shape * front;
        h = h.max(h + hh);
    }
    if let Some((vd, floor, half, side)) = valley {
        if h > floor {
            let k = smoothstep(half, half + side, vd);
            h = floor + (h - floor) * k;
        }
    }
    h
}

/// A high volcanic plateau: smooth rolling grassland, old rounded volcanoes, a lake.
fn landform_plateau(d: &HillsDef, p: Vec2, valley: Option<(f32, f32, f32, f32)>) -> f32 {
    let s = d.seed;
    let lake = d.plateau_height as f32;
    let w = Vec2::new(fbm(p / 3500.0, 3, s + 10), fbm(p / 3500.0 + 5.2, 3, s + 11)) * 800.0;
    let q = (p + w) / 2800.0;
    let rolling = 150.0 * (fbm(q, 5, s + 12) * 0.5 + 0.5) + 70.0 * ridged(q * 1.4 + 3.1, 4, s + 13) + 25.0 * fbm(p / 400.0, 3, s + 14);
    let mut h = lake + 30.0 + rolling;
    for (c, ht, r) in cones(d) {
        let t = p.distance(c) / r;
        if t < 1.0 {
            // a worn cone with a flattish top
            let cone = ht * (1.0 - t).powf(1.7) * (1.0 - 0.15 * (1.0 - smoothstep(0.0, 0.12, t)));
            h += cone * (0.85 + 0.15 * fbm(p / 700.0, 3, s + 15));
        }
    }
    // gentle shores down to the lake, and its basin
    let sd = lake_sd(d, p);
    if sd < 0.0 {
        h = lake - (sd.abs() * 0.05).min(35.0) - 0.3;
    } else {
        let k = smoothstep(0.0, 700.0, sd);
        h = lake + 0.6 + sd.min(40.0) * 0.04 + (h - lake - 0.6) * k * k;
    }
    if let Some((vd, floor, half, side)) = valley {
        if h > floor {
            let k = smoothstep(half, half + side, vd);
            h = floor + (h - floor) * k;
        }
    }
    h
}

// ---------------------------------------------------------------------------
// Erosion
// ---------------------------------------------------------------------------

/// Droplet hydraulic erosion (after Hans Theobald Beyer / Sebastian Lague), on heights in grid
/// cell units.
fn erode(h: &mut [f32], n: usize, droplets: u32, seed: u32) {
    let (inertia, capacity, min_cap, deposit, erosion, evaporate, gravity) = (0.06f32, 5.0f32, 0.008f32, 0.3f32, 0.35f32, 0.012f32, 4.0f32);
    let radius = 3i32;
    // erosion brush weights
    let mut brush = Vec::new();
    let mut wsum = 0.0;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let r = ((dx * dx + dy * dy) as f32).sqrt();
            if r < radius as f32 {
                let w = 1.0 - r / radius as f32;
                brush.push((dx, dy, w));
                wsum += w;
            }
        }
    }
    for b in &mut brush {
        b.2 /= wsum;
    }
    let mut rng = seed.wrapping_mul(747_796_405) | 1;
    let mut rand = || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng as f32 / u32::MAX as f32
    };
    let sample = |h: &[f32], x: f32, y: f32| -> (f32, Vec2) {
        let (ix, iy) = (x as usize, y as usize);
        let (fx, fy) = (x - ix as f32, y - iy as f32);
        let i = iy * n + ix;
        let (a, b, c, d) = (h[i], h[i + 1], h[i + n], h[i + n + 1]);
        let g = Vec2::new((b - a) * (1.0 - fy) + (d - c) * fy, (c - a) * (1.0 - fx) + (d - b) * fx);
        (a * (1.0 - fx) * (1.0 - fy) + b * fx * (1.0 - fy) + c * (1.0 - fx) * fy + d * fx * fy, g)
    };
    let lim = (n - 2) as f32;
    for _ in 0..droplets {
        let mut pos = Vec2::new(rand() * lim, rand() * lim);
        if h[pos.y as usize * n + pos.x as usize] < 0.05 {
            continue; // the sea
        }
        let mut dir = Vec2::ZERO;
        let (mut speed, mut water, mut sediment) = (1.0f32, 1.0f32, 0.0f32);
        for _ in 0..90 {
            let (ix, iy) = (pos.x as usize, pos.y as usize);
            let (fx, fy) = (pos.x - ix as f32, pos.y - iy as f32);
            let (hh, g) = sample(h, pos.x, pos.y);
            dir = dir * inertia - g * (1.0 - inertia);
            let len = dir.length();
            if len < 1e-6 {
                break;
            }
            dir /= len;
            pos += dir;
            if pos.x < 1.0 || pos.y < 1.0 || pos.x >= lim || pos.y >= lim {
                break;
            }
            let (nh, _) = sample(h, pos.x, pos.y);
            let dh = nh - hh;
            let cap = (-dh * speed * water * capacity).max(min_cap);
            let i = iy * n + ix;
            if sediment > cap || dh > 0.0 {
                let amount = if dh > 0.0 { dh.min(sediment) } else { (sediment - cap) * deposit };
                sediment -= amount;
                h[i] += amount * (1.0 - fx) * (1.0 - fy);
                h[i + 1] += amount * fx * (1.0 - fy);
                h[i + n] += amount * (1.0 - fx) * fy;
                h[i + n + 1] += amount * fx * fy;
            } else {
                let amount = ((cap - sediment) * erosion).min(-dh);
                for &(dx, dy, w) in &brush {
                    let (x, y) = (ix as i32 + dx, iy as i32 + dy);
                    if x < 0 || y < 0 || x >= n as i32 || y >= n as i32 {
                        continue;
                    }
                    let k = y as usize * n + x as usize;
                    let take = (amount * w).min(h[k].max(0.0));
                    h[k] -= take;
                    sediment += take;
                }
            }
            if nh < 0.0 {
                break; // reached the sea
            }
            speed = (speed * speed + dh * gravity).max(0.0).sqrt();
            water *= 1.0 - evaporate;
        }
    }
}

// ---------------------------------------------------------------------------
// Road routing
// ---------------------------------------------------------------------------

#[derive(PartialEq)]
struct Open(f32, u32);
impl Eq for Open {}
impl PartialOrd for Open {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Open {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        o.0.total_cmp(&self.0)
    }
}

const MOVES: [(i32, i32); 16] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1), (2, 1), (2, -1), (-2, 1), (-2, -1), (1, 2), (1, -2), (-1, 2), (-1, -2)];

/// How a road prices the ground.
struct RouteCost<'a> {
    /// Ideal maximum grade; steeper costs a lot more.
    grade: f32,
    /// Extra cost per metre per metre of height (keeps motorways low).
    altitude: f32,
    /// Stay near x = corridor(z) (cost per metre per 100 m away).
    corridor: Option<&'a dyn Fn(f32) -> f32>,
    /// Cells the road must not enter (sea) / pays extra for (river channel).
    blocked: &'a [bool],
    river: &'a [bool],
}

impl Hills {
    fn idx(&self, i: usize, j: usize) -> usize {
        j * self.n + i
    }
    fn cell_of(&self, p: Vec2) -> (usize, usize) {
        let g = ((p - self.origin) / self.cell).round();
        (g.x.clamp(1.0, (self.n - 2) as f32) as usize, g.y.clamp(1.0, (self.n - 2) as f32) as usize)
    }
    fn cell_pos(&self, i: usize, j: usize) -> Vec2 {
        self.origin + Vec2::new(i as f32, j as f32) * self.cell
    }

    /// A* over the grid from `start` to any cell where `goal` is true (or to `end`), within a
    /// box. Returns the path as world points.
    fn route(&self, start: Vec2, goal: &dyn Fn(usize) -> bool, end: Option<Vec2>, cost: &RouteCost, bounds: (Vec2, Vec2)) -> Option<Vec<Vec2>> {
        let n = self.n;
        let (lo_i, lo_j) = self.cell_of(bounds.0);
        let (hi_i, hi_j) = self.cell_of(bounds.1);
        let (si, sj) = self.cell_of(start);
        let end_cell = end.map(|e| self.cell_of(e));
        let mut g: Vec<(f32, u32)> = vec![(f32::INFINITY, u32::MAX); n * n];
        let mut closed = vec![false; n * n];
        let mut open = BinaryHeap::new();
        let s = self.idx(si, sj) as u32;
        g[s as usize] = (0.0, u32::MAX);
        let heur = |i: usize, j: usize| end_cell.map_or(0.0, |(ei, ej)| ((i as f32 - ei as f32).hypot(j as f32 - ej as f32)) * self.cell);
        open.push(Open(heur(si, sj), s));
        let mut found = None;
        let mut expanded = 0;
        while let Some(Open(_, k)) = open.pop() {
            let (i, j) = (k as usize % n, k as usize / n);
            if closed[k as usize] {
                continue;
            }
            closed[k as usize] = true;
            let gk = g[k as usize].0;
            if goal(k as usize) || end_cell == Some((i, j)) {
                found = Some(k);
                break;
            }
            expanded += 1;
            if expanded > 1_500_000 {
                break;
            }
            let hk = self.heights[k as usize];
            for (di, dj) in MOVES {
                let (ni, nj) = (i as i32 + di, j as i32 + dj);
                if ni < lo_i as i32 || nj < lo_j as i32 || ni > hi_i as i32 || nj > hi_j as i32 {
                    continue;
                }
                let m = self.idx(ni as usize, nj as usize);
                if cost.blocked[m] {
                    continue;
                }
                let len = ((di * di + dj * dj) as f32).sqrt() * self.cell;
                let dh = (self.heights[m] - hk).abs();
                let grade = dh / len;
                let r = grade / cost.grade;
                let mut c = len * (1.0 + r * r * r * r + cost.altitude * self.heights[m].max(0.0));
                if grade > cost.grade * 2.2 {
                    c += len * 200.0;
                }
                if cost.river[m] {
                    c += 60.0 * len;
                }
                if let Some(f) = cost.corridor {
                    let q = self.cell_pos(ni as usize, nj as usize);
                    let off = (q.x - f(q.y)).abs();
                    c += len * (off / 150.0).powi(2);
                }
                let ng = gk + c;
                let e = &mut g[m];
                if ng < e.0 {
                    *e = (ng, k);
                    open.push(Open(ng + heur(ni as usize, nj as usize), m as u32));
                }
            }
        }
        let mut k = found?;
        let mut path = Vec::new();
        while k != u32::MAX {
            path.push(self.cell_pos(k as usize % n, k as usize / n));
            k = g[k as usize].1;
        }
        path.reverse();
        Some(path)
    }
}

/// Smooth a polyline (moving average, keeping the ends) and resample it every `step` m.
fn smooth_path(pts: &[Vec2], window: f32, step: f32) -> Vec<Vec2> {
    // resample first so the window is in metres
    let mut res = vec![pts[0]];
    for w in pts.windows(2) {
        let len = w[0].distance(w[1]);
        let k = (len / step).ceil().max(1.0) as usize;
        for i in 1..=k {
            res.push(w[0].lerp(w[1], i as f32 / k as f32));
        }
    }
    let half = (window / step / 2.0).round() as isize;
    let mut out = Vec::with_capacity(res.len());
    for i in 0..res.len() as isize {
        let r = half.min(i).min(res.len() as isize - 1 - i);
        let mut sum = Vec2::ZERO;
        for k in i - r..=i + r {
            sum += res[k as usize];
        }
        out.push(sum / (2 * r + 1) as f32);
    }
    out
}

fn smooth_values(v: &[f32], half: usize) -> Vec<f32> {
    (0..v.len())
        .map(|i| {
            let r = half.min(i).min(v.len() - 1 - i);
            v[i - r..=i + r].iter().sum::<f32>() / (2 * r + 1) as f32
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Building it
// ---------------------------------------------------------------------------

fn cache_path(def: &HillsDef) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut hs = std::collections::hash_map::DefaultHasher::new();
    // the launch spot doesn't change the ground: maps that only differ there share it
    let mut d = def.clone();
    d.launch.clear();
    d.hash(&mut hs);
    5u32.hash(&mut hs); // bump when the generator changes
    let base = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))?;
    Some(base.join("propwash").join(format!("hills-{:016x}.bin", hs.finish())))
}

impl Hills {
    pub fn new(def: HillsDef) -> Self {
        let t0 = std::time::Instant::now();
        let n = def.cells as usize + 1;
        let cell = def.size as f32 / def.cells as f32;
        let origin = Vec2::new(def.center[0] as f32, def.center[1] as f32) - Vec2::splat(def.size as f32 / 2.0);

        // rivers (centrelines only for now)
        let mut rivers: Vec<River> = river_controls(&def)
            .iter()
            .enumerate()
            .map(|(k, c)| {
                let pts = meander(c, 10.0, def.seed + k as u32 * 13);
                let m = pts.len();
                River { pts, level: vec![0.0; m], width: vec![0.0; m], gravel: vec![0.0; m] }
            })
            .collect();
        let mut river_grid = SegGrid::new(128.0);
        for (r, river) in rivers.iter().enumerate() {
            for s in 0..river.pts.len() - 1 {
                river_grid.insert(river.pts[s], river.pts[s + 1], 1500.0, (r as u32, s as u32));
            }
        }

        let heights = match cache_path(&def).and_then(|p| std::fs::read(p).ok()).filter(|b| b.len() == n * n * 4) {
            Some(bytes) => bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
            None => {
                let mut h = vec![0.0f32; n * n];
                let threads = std::thread::available_parallelism().map_or(4, |v| v.get());
                let rows_per = n.div_ceil(threads);
                std::thread::scope(|scope| {
                    for (part, chunk) in h.chunks_mut(rows_per * n).enumerate() {
                        let (def, rivers, river_grid) = (&def, &rivers, &river_grid);
                        scope.spawn(move || {
                            for (k, v) in chunk.iter_mut().enumerate() {
                                let idx = part * rows_per * n + k;
                                let p = origin + Vec2::new((idx % n) as f32, (idx / n) as f32) * cell;
                                *v = landform(def, p, valley_at(def, rivers, river_grid, p));
                            }
                        });
                    }
                });
                let t1 = std::time::Instant::now();
                for v in &mut h {
                    *v /= cell;
                }
                erode(&mut h, n, def.droplets, def.seed);
                for v in &mut h {
                    *v *= cell;
                }
                info!("hills: erosion {:.1}s", t1.elapsed().as_secs_f32());
                if let Some(p) = cache_path(&def) {
                    let dir = p.parent().unwrap();
                    let _ = std::fs::create_dir_all(dir);
                    // keep the few most recent terrains (6.5 MB each), drop the rest
                    if let Ok(rd) = std::fs::read_dir(dir) {
                        let mut old: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd
                            .flatten()
                            .filter(|e| e.file_name().to_string_lossy().starts_with("hills-") && e.path() != p)
                            .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
                            .collect();
                        old.sort_by(|a, b| b.0.cmp(&a.0));
                        for (_, path) in old.into_iter().skip(3) {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                    let bytes: Vec<u8> = h.iter().flat_map(|v| v.to_le_bytes()).collect();
                    let _ = std::fs::write(p, bytes);
                }
                h
            }
        };

        let mut hills = Hills {
            def: def.clone(),
            origin,
            cell,
            n,
            heights,
            rivers: Vec::new(),
            river_grid: SegGrid::new(64.0),
            roads: Vec::new(),
            road_grid: SegGrid::new(64.0),
            houses: Vec::new(),
            cover: Cover { res: 0, a: Vec::new(), b: Vec::new() },
            spawn: Vec3::ZERO,
            spawn_yaw: 0.0,
            clearing: (Vec2::ZERO, Vec2::X, 85.0, 85.0, 85.0),
            town: (Vec2::ZERO, Vec2::ZERO),
            raw_rivers: rivers.clone(),
            valley_grid: river_grid.clone(),
            house_grid: HashMap::new(),
            resort: None,
            pine_grid: HashMap::new(),
        };

        // River levels: follow the eroded valley floor downhill, never rising.
        for river in &mut rivers {
            let m = river.pts.len();
            let total = (m - 1) as f32 * 10.0;
            let mut lvl = f32::INFINITY;
            for s in 0..m {
                let f = s as f32 * 10.0 / total;
                let ground = hills.grid_height(river.pts[s]);
                lvl = lvl.min(ground - 0.6).max(if plateau(&def) { def.plateau_height as f32 + 0.15 } else { 0.15 });
                river.level[s] = lvl;
                river.width[s] = 6.0 + 26.0 * f.powf(1.3);
                river.gravel[s] = river.width[s] * 1.3 + 8.0 + 40.0 * f * (0.6 + 0.4 * perlin(Vec2::new(s as f32 / 60.0, 0.5), def.seed + 77).abs() * 2.0);
            }
            let lv = smooth_values(&river.level, 30);
            // smoothing may lift it a little above the running minimum: keep it monotonic
            let mut prev = f32::INFINITY;
            for (s, v) in lv.into_iter().enumerate() {
                prev = prev.min(v);
                river.level[s] = prev;
            }
        }
        for (r, river) in rivers.iter().enumerate() {
            for s in 0..river.pts.len() - 1 {
                hills.river_grid.insert(river.pts[s], river.pts[s + 1], river.gravel[s] + 40.0, (r as u32, s as u32));
            }
        }
        hills.rivers = rivers;
        let t_roads = std::time::Instant::now();
        eprintln!("hills: grid {:.1}s", t0.elapsed().as_secs_f32());
        hills.build_roads();
        let t_houses = std::time::Instant::now();
        eprintln!("hills: roads {:.1}s", (t_houses - t_roads).as_secs_f32());
        hills.find_spawn();
        hills.place_houses();
        for (k, hs) in hills.houses.iter().enumerate() {
            let r = hs.size.length() * 0.5 + 2.0;
            for (dx, dz) in [(-r, -r), (r, -r), (-r, r), (r, r)] {
                let c = ((hs.pos.x + dx) / 64.0).floor() as i32;
                let d = ((hs.pos.z + dz) / 64.0).floor() as i32;
                let v = hills.house_grid.entry((c, d)).or_default();
                if v.last() != Some(&(k as u32)) {
                    v.push(k as u32);
                }
            }
        }
        for v in hills.house_grid.values_mut() {
            v.sort_unstable();
            v.dedup();
        }
        let t_cover = std::time::Instant::now();
        eprintln!("hills: houses {:.1}s", (t_cover - t_houses).as_secs_f32());
        hills.bake_cover();
        info!(
            "hills: built in {:.1}s (roads {:.1}s, houses {:.1}s, cover {:.1}s): {} roads, {} houses, launch at {:.0} {:.0} {:.0}{}",
            t0.elapsed().as_secs_f32(),
            (t_houses - t_roads).as_secs_f32(),
            (t_cover - t_houses).as_secs_f32(),
            t_cover.elapsed().as_secs_f32(),
            hills.roads.len(),
            hills.houses.len(),
            hills.spawn.x,
            hills.spawn.y,
            hills.spawn.z,
            hills.resort.as_ref().map_or(String::new(), |r| format!(", resort z {:.0}..{:.0} at x {:.0}", r.z0, r.z1, coast(&hills.def, r.z1)))
        );
        hills
    }

    fn build_roads(&mut self) {
        let tm = std::time::Instant::now();
        let def = self.def.clone();
        let n = self.n;
        let floor = if plateau(&def) { def.plateau_height as f32 + 0.8 } else { 0.8 };
        let blocked: Vec<bool> = self.heights.iter().map(|&h| h < floor).collect();
        let river: Vec<bool> = (0..n * n)
            .map(|k| {
                let p = self.cell_pos(k % n, k / n);
                self.river_at(p).is_some_and(|r| r.dist < r.width * 0.5 + 6.0)
            })
            .collect();
        eprintln!("  masks {:.2}", tm.elapsed().as_secs_f32());
        let half = def.size as f32 * 0.5 - 200.0;
        let (zmin, zmax) = (def.center[1] as f32 - half, def.center[1] as f32 + half);
        let all = (self.origin + Vec2::splat(self.cell * 2.0), self.origin + Vec2::splat(def.size as f32 - self.cell * 2.0));

        // Motorway: a long, nearly straight alignment through the foothills; its smoothed profile
        // puts it on viaducts over the valleys and through cuttings and tunnels in the spurs.
        if plateau(&def) {
            self.plateau_roads(&blocked, &river, all);
            return;
        }
        let mx = |z: f32| coast(&def, z) + plain_width(&def, z) + 330.0;
        let line: Vec<Vec2> = (0..=((zmax - zmin) / 12.0) as usize).map(|i| zmin + i as f32 * 12.0).map(|z| Vec2::new(mx(z), z)).collect();
        self.add_road(smooth_path(&line, 900.0, 12.0), 21.0, RoadKind::Motorway, 45);

        eprintln!("  motorway {:.2}", tm.elapsed().as_secs_f32());
        // Coast road just behind the beach.
        // (in a resort town it becomes the sea boulevard, right behind the promenade)
        let blvd = def.beach_width as f32 + Resort::BLVD;
        let cpts: Vec<Vec2> = (0..=((zmax - zmin) / 20.0) as usize)
            .map(|i| zmin + i as f32 * 20.0)
            .map(|z| Vec2::new(coast(&def, z) + 150.0 + (blvd - 150.0) * self.resort_weight(z), z))
            .collect();
        self.add_road(smooth_path(&cpts, 200.0, 10.0), 8.0, RoadKind::Road, 6);

        // Valley roads up each river, a little to one side.
        let rcost = RouteCost { grade: 0.07, altitude: 0.0, corridor: None, blocked: &blocked, river: &river };
        for r in 0..self.rivers.len() {
            let rv = &self.rivers[r];
            let m = rv.pts.len();
            let at = |s: usize| {
                let d = (rv.pts[(s + 1).min(m - 1)] - rv.pts[s.saturating_sub(1)]).normalize_or_zero();
                rv.pts[s] + Vec2::new(-d.y, d.x) * (rv.gravel[s] + 60.0)
            };
            let start = at(m - 30);
            let end = at(m / 6);
            if let Some(path) = self.route(start, &|_| false, Some(end), &rcost, all) {
                self.add_road(smooth_path(&path, 90.0, 8.0), 7.0, RoadKind::Road, 6);
            }
        }

        eprintln!("  valleys {:.2}", tm.elapsed().as_secs_f32());
        // Village roads: from hilltops down to whatever road is nearest.
        let mut targets = Vec::new();
        let mut rng = def.seed.wrapping_mul(2_654_435_761) | 1;
        let mut rand = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as f32 / u32::MAX as f32
        };
        let mut tries = 0;
        while targets.len() < def.hill_roads as usize && tries < 20000 {
            tries += 1;
            let p = Vec2::new(
                coast(&def, 0.0) + plain_width(&def, 0.0) + rand() * 9000.0,
                def.center[1] as f32 + (rand() - 0.5) * def.size as f32 * 0.8,
            );
            let h = self.grid_height(p);
            if !(80.0..900.0).contains(&h) {
                continue;
            }
            // climb to the local top
            let mut q = p;
            for _ in 0..40 {
                let g = self.grid_gradient(q);
                if g.length() < 0.01 {
                    break;
                }
                q += g.normalize() * 30.0;
            }
            if targets.iter().any(|t: &Vec2| t.distance(q) < 900.0) || self.road_distance(q) < 500.0 {
                continue;
            }
            targets.push(q);
        }
        let lcost = RouteCost { grade: 0.085, altitude: 0.0, corridor: None, blocked: &blocked, river: &river };
        for t in targets {
            let mask = self.road_mask();
            let bounds = (t - Vec2::splat(3500.0), t + Vec2::splat(3500.0));
            if let Some(path) = self.route(t, &|k| mask[k], None, &lcost, bounds) {
                if path.len() > 4 {
                    let mut pts = smooth_path(&path, 60.0, 7.0);
                    pts.reverse();
                    self.add_road(pts, 5.5, RoadKind::Road, 5);
                }
            }
        }
    }

    /// Plateau roads: a road round the lake a little back from the shore, one up the stream
    /// valley, tracks from the hilltop villages down to them.
    fn plateau_roads(&mut self, blocked: &[bool], river: &[bool], all: (Vec2, Vec2)) {
        let def = self.def.clone();
        let [cx, cz, a, b] = def.lake;
        let c = Vec2::new(cx as f32, cz as f32);
        // ring road: march out from the lake centre along each bearing to where the shore is
        // ~150 m behind
        let mut ring = Vec::new();
        let n = 260;
        for i in 0..=n {
            let ang = i as f32 / n as f32 * std::f32::consts::TAU;
            let dir = Vec2::new(ang.cos() * b as f32, ang.sin() * a as f32).normalize();
            let mut t = 200.0;
            while t < 20_000.0 && lake_sd(&def, c + dir * t) < 150.0 {
                t += 20.0;
            }
            ring.push(c + dir * t);
        }
        self.add_road(smooth_path(&ring, 250.0, 10.0), 6.0, RoadKind::Road, 8);
        let rcost = RouteCost { grade: 0.07, altitude: 0.0, corridor: None, blocked, river };
        let rv = &self.rivers[0];
        let m = rv.pts.len();
        let at = |s: usize| {
            let d = (rv.pts[(s + 1).min(m - 1)] - rv.pts[s.saturating_sub(1)]).normalize_or_zero();
            rv.pts[s] + Vec2::new(-d.y, d.x) * (rv.gravel[s] + 50.0)
        };
        let (start, end) = (at(m * 4 / 5), at(m / 8));
        if let Some(path) = self.route(start, &|_| false, Some(end), &rcost, all) {
            self.add_road(smooth_path(&path, 90.0, 8.0), 5.5, RoadKind::Road, 6);
        }
        let mut rng = def.seed.wrapping_mul(2_654_435_761) | 1;
        let mut rand = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as f32 / u32::MAX as f32
        };
        let mut targets: Vec<Vec2> = Vec::new();
        let mut tries = 0;
        while targets.len() < def.hill_roads as usize && tries < 20000 {
            tries += 1;
            let p = c + Vec2::new(rand() - 0.5, rand() - 0.5) * def.size as f32 * 0.8;
            let sd = lake_sd(&def, p);
            if !(600.0..7000.0).contains(&sd) || self.grid_gradient(p).length() > 0.2 {
                continue;
            }
            if targets.iter().any(|t| t.distance(p) < 1500.0) || self.road_distance(p) < 600.0 {
                continue;
            }
            targets.push(p);
        }
        let lcost = RouteCost { grade: 0.08, altitude: 0.0, corridor: None, blocked, river };
        for t in targets {
            let mask = self.road_mask();
            let bounds = (t - Vec2::splat(6000.0), t + Vec2::splat(6000.0));
            if let Some(path) = self.route(t, &|k| mask[k], None, &lcost, bounds) {
                if path.len() > 4 {
                    let mut pts = smooth_path(&path, 80.0, 8.0);
                    pts.reverse();
                    self.add_road(pts, 4.5, RoadKind::Road, 5);
                }
            }
        }
    }

    /// Grid cells that are on a road (for routing new roads into the network).
    fn road_mask(&self) -> Vec<bool> {
        let n = self.n;
        let mut m = vec![false; n * n];
        for r in &self.roads {
            if r.kind == RoadKind::Motorway {
                continue; // no junctions onto the motorway
            }
            for p in &r.pts {
                let (i, j) = self.cell_of(Vec2::new(p.x, p.z));
                m[self.idx(i, j)] = true;
            }
        }
        m
    }

    /// Add a road: heights follow the ground, smoothed over `smooth` points either side.
    fn add_road(&mut self, pts: Vec<Vec2>, width: f32, kind: RoadKind, smooth: usize) {
        if pts.len() < 2 {
            return;
        }
        let ground: Vec<f32> = pts.iter().map(|&p| self.grid_height(p).max(if kind == RoadKind::Motorway { 8.0 } else { 1.2 })).collect();
        let mut h = smooth_values(&ground, smooth);
        if kind == RoadKind::Motorway {
            // motorways: long smoothing (viaducts over valleys, cuttings through spurs)
            h = smooth_values(&smooth_values(&smooth_values(&ground, smooth), smooth), smooth);
        }
        let id = self.roads.len() as u32;
        let reach = width * 0.5 + 40.0;
        for s in 0..pts.len() - 1 {
            self.road_grid.insert(pts[s], pts[s + 1], reach, (id, s as u32));
        }
        self.roads.push(Road { pts: pts.iter().zip(h).map(|(p, y)| Vec3::new(p.x, y + 0.15, p.y)).collect(), width, kind });
    }

    fn find_spawn(&mut self) {
        if self.def.launch == "viaduct" && self.find_viaduct_spawn() {
            return;
        }
        if plateau(&self.def) {
            // a grassy hill east of the lake, the water (and the evening sun) to the west
            let def = self.def.clone();
            let c = Vec2::new(def.lake[0] as f32 + def.lake[3] as f32 + 1600.0, def.lake[1] as f32);
            let mut best = (f32::MIN, c);
            for j in -50..=50 {
                for i in -40..=40 {
                    let p = c + Vec2::new(i as f32, j as f32 * 1.6) * 40.0;
                    let sd = lake_sd(&def, p);
                    if !(500.0..2800.0).contains(&sd) || self.river_at(p).is_some_and(|r| r.dist < r.gravel * 0.5 + 250.0) {
                        continue;
                    }
                    let h = self.grid_height(p);
                    let around = (0..8).map(|k| {
                        let a = k as f32 * std::f32::consts::TAU / 8.0;
                        self.grid_height(p + Vec2::new(a.cos(), a.sin()) * 150.0)
                    });
                    let prominence = h - around.fold(f32::MIN, f32::max);
                    let g = self.grid_gradient(p).length();
                    let score = prominence * 2.5 + (h - def.plateau_height as f32) * 0.15 - g * 300.0 - (self.road_distance(p) - 120.0).abs() * 0.05 - (sd - 1300.0).abs() * 0.008;
                    if score > best.0 && self.road_distance(p) > 40.0 {
                        best = (score, p);
                    }
                }
            }
            let p = best.1;
            self.spawn = Vec3::new(p.x, self.grid_height(p), p.y);
            self.spawn_yaw = 90.0; // west, over the lake
            self.clearing = (p, Vec2::new(-1.0, 0.0), 120.0, 70.0, 70.0);
            return;
        }
        if self.def.launch == "beach" {
            // on the pebbles up the coast from the river mouth, facing along the beach to town
            let mouth = *self.rivers[0].pts.last().unwrap();
            let z = mouth.y - 300.0;
            let p = Vec2::new(coast(&self.def, z) + self.def.beach_width as f32 * 0.55, z);
            self.spawn = Vec3::new(p.x, self.height(p.x, p.y), p.y);
            self.spawn_yaw = 0.0;
            self.clearing = (p, Vec2::new(0.0, -1.0), 150.0, 60.0, 30.0);
            return;
        }
        // a grassy hilltop near the middle with the sea in view, close to a road
        let def = &self.def;
        let c = Vec2::new(coast(def, 0.0) + plain_width(def, 0.0) + 2200.0, def.center[1] as f32 + 200.0);
        let mut best = (f32::MIN, c);
        for j in -40..=40 {
            for i in -40..=40 {
                let p = c + Vec2::new(i as f32, j as f32) * 40.0;
                let h = self.grid_height(p);
                if !(170.0..480.0).contains(&h) {
                    continue;
                }
                let g = self.grid_gradient(p).length();
                let rd = self.road_distance(p);
                // a top: higher than its surroundings 150 m out
                let around = (0..8).map(|k| {
                    let a = k as f32 * std::f32::consts::TAU / 8.0;
                    self.grid_height(p + Vec2::new(a.cos(), a.sin()) * 150.0)
                });
                let prominence = h - around.fold(f32::MIN, f32::max);
                let score = prominence * 2.0 - g * 400.0 - (rd - 90.0).abs() * 0.3 - p.distance(c) * 0.01;
                if score > best.0 && rd > 35.0 {
                    best = (score, p);
                }
            }
        }
        let p = best.1;
        self.spawn = Vec3::new(p.x, self.grid_height(p), p.y);
        // face east, into the hills and the sun
        self.spawn_yaw = -90.0;
        self.clearing = (p, Vec2::X, 85.0, 85.0, 85.0);
    }

    /// The floodplain meadow just upstream of where the motorway crosses the main river: flat
    /// grass beside the gravel bars, the viaduct's piers a stone's throw away.
    fn find_viaduct_spawn(&mut self) -> bool {
        let Some(mw) = self.roads.iter().find(|r| r.kind == RoadKind::Motorway) else { return false };
        let Some(river) = self.rivers.first() else { return false };
        let cross = |a: Vec2, b: Vec2, c: Vec2, d: Vec2| -> Option<Vec2> {
            let r = b - a;
            let s = d - c;
            let den = r.perp_dot(s);
            if den.abs() < 1e-6 {
                return None;
            }
            let t = (c - a).perp_dot(s) / den;
            let u = (c - a).perp_dot(r) / den;
            ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then(|| a + r * t)
        };
        let mut hit = None;
        'outer: for i in 0..river.pts.len() - 1 {
            for w in mw.pts.windows(2) {
                if let Some(x) = cross(river.pts[i], river.pts[i + 1], w[0].xz(), w[1].xz()) {
                    hit = Some((i, x));
                    break 'outer;
                }
            }
        }
        let Some((i, x)) = hit else { return false };
        // upstream along the river, and across it
        let up = (river.pts[i.saturating_sub(20)] - river.pts[(i + 20).min(river.pts.len() - 1)]).normalize_or_zero();
        let side = Vec2::new(-up.y, up.x);
        let level = river.level[i];
        let mut best = (f32::MIN, None);
        for a in 4..30 {
            for sgn in [-1.0f32, 1.0] {
                for c in 0..14 {
                    let p = x + up * (a as f32 * 15.0) + side * sgn * (river.gravel[i] * 0.5 + 25.0 + c as f32 * 12.0);
                    if self.river_at(p).is_some_and(|r| r.dist < r.gravel * 0.5 + 12.0) || self.road_distance(p) < 30.0 {
                        continue;
                    }
                    let h = self.height(p.x, p.y);
                    let g = self.grid_gradient(p).length();
                    let score = -g * 300.0 - (h - level - 3.0).abs() * 2.0 - (a as f32 * 15.0 - 160.0).abs() * 0.05;
                    if score > best.0 {
                        best = (score, Some(p));
                    }
                }
            }
        }
        let Some(p) = best.1 else { return false };
        self.spawn = Vec3::new(p.x, self.height(p.x, p.y), p.y);
        // face up the valley, towards the mountains
        self.spawn_yaw = (-up.x).atan2(-up.y).to_degrees();
        // a long meadow up the valley floor to take off over
        self.clearing = (p, up, 650.0, 220.0, 140.0);
        true
    }

    /// The town: centre and half extents (across, along the coast). A resort is a long strip
    /// with its street grid behind the sea front.
    fn town_frame(&self) -> (Vec2, Vec2) {
        let def = &self.def;
        if plateau(def) {
            return (Vec2::splat(1e7), Vec2::ZERO);
        }
        let mouth = *self.rivers[0].pts.last().unwrap();
        if def.resort {
            let (z0, z1) = self.resort_range();
            let zc = (z0 + z1) * 0.5;
            let across = 420.0;
            (Vec2::new(coast(def, zc) + def.beach_width as f32 + Resort::HOTELS + 70.0 + across, zc), Vec2::new(across, (z1 - z0) * 0.5))
        } else {
            (Vec2::new(coast(def, mouth.y - 1700.0) + 420.0, mouth.y - 1700.0), Vec2::new(380.0, 1300.0))
        }
    }

    /// A resort's sea front along the coast: from 650 m up the coast from the main river mouth,
    /// 5 km on.
    fn resort_range(&self) -> (f32, f32) {
        let mouth = *self.rivers[0].pts.last().unwrap();
        let z1 = mouth.y - 650.0;
        (z1 - 5000.0, z1)
    }

    /// 0..1: how much a point along the coast (z) is in the resort's sea front.
    fn resort_weight(&self, z: f32) -> f32 {
        if !self.def.resort {
            return 0.0;
        }
        let (z0, z1) = self.resort_range();
        smoothstep(z0 - 120.0, z0, z) * (1.0 - smoothstep(z1, z1 + 120.0, z))
    }

    /// The sea front: hotel towers along the boulevard (some bare concrete frames with a crane
    /// beside them), a stone pine park, pines along the promenade; an excavator digging gravel
    /// at the river mouth and a fishing boat offshore.
    fn place_resort(&mut self, houses: &mut Vec<House>, rand: &mut dyn FnMut() -> f32, claim: &mut dyn FnMut(Vec2, f32) -> bool) {
        let def = self.def.clone();
        let bw = def.beach_width as f32;
        let (z0, z1) = self.resort_range();
        let park = (z1 - 700.0, z1 - 60.0);
        let mut resort = Resort { z0, z1, beach: bw, pines: Vec::new(), park };
        let tangent = |z: f32| {
            let d = Vec2::new(coast(&def, z + 5.0) - coast(&def, z - 5.0), 10.0).normalize();
            d.x.atan2(d.y)
        };
        // hotels along the boulevard, facing the sea
        let mut z = z0 + 30.0;
        while z < z1 - 30.0 {
            let len = 18.0 + rand() * 26.0;
            let zc = z + len * 0.5;
            z += len + 6.0 + rand() * 30.0;
            if zc > park.0 - 20.0 && zc < park.1 + 20.0 && rand() < 0.85 {
                continue;
            }
            let depth = 14.0 + rand() * 10.0;
            let x = coast(&def, zc) + bw + Resort::HOTELS + depth * 0.5 + rand() * 6.0;
            let p = Vec2::new(x, zc);
            if self.river_at(p).is_some_and(|r| r.dist < r.gravel * 0.5 + 40.0) || !claim(p, 12.0) {
                continue;
            }
            let central = 1.0 - ((zc - (z0 + z1) * 0.5).abs() / ((z1 - z0) * 0.5)).clamp(0.0, 1.0);
            let r = rand();
            let floors = if r < 0.2 { 4 + (rand() * 4.0) as u32 } else if r < 0.8 { 8 + (rand() * (6.0 + 6.0 * central)) as u32 } else { 16 + (rand() * 7.0) as u32 };
            let k = rand();
            let kind = if k < 0.38 { KIND_HOTEL_WHITE } else if k < 0.56 { KIND_HOTEL_GLASS } else if k < 0.8 { KIND_HOTEL_PASTEL } else { KIND_HOTEL_FRAME };
            let yaw = tangent(zc);
            let g = self.grid_height(p);
            houses.push(House { pos: Vec3::new(x, g, zc), yaw, size: Vec2::new(depth, len), floors, style: (rand() * 1000.0) as u32, block: true, kind });
            // a tower crane beside the ones going up (and some finished ones being fitted out)
            if kind == KIND_HOTEL_FRAME || (floors > 10 && rand() < 0.12) {
                let c = Vec2::new(x + depth * 0.5 + 6.0, zc + (rand() - 0.5) * len * 0.6);
                if claim(c, 4.0) {
                    let gc = self.grid_height(c);
                    houses.push(House { pos: Vec3::new(c.x, gc, c.y), yaw: rand() * std::f32::consts::TAU, size: Vec2::new(2.2, 2.2), floors: floors + 5, style: (rand() * 1000.0) as u32, block: true, kind: KIND_CRANE });
                }
            }
        }
        // stone pines: two rows on the promenade's green strip, and the park behind the front
        let mut z = z0;
        while z < z1 {
            for row in [Resort::PROM + 4.0, Resort::PROM + 10.5] {
                let zz = z + (rand() - 0.5) * 5.0;
                let p = Vec2::new(coast(&def, zz) + bw + row + (rand() - 0.5) * 2.0, zz);
                if rand() < 0.82 && self.river_at(p).is_none_or(|r| r.dist > r.gravel * 0.5 + 20.0) {
                    resort.pines.push((Vec3::new(p.x, self.grid_height(p), p.y), 11.0 + rand() * 7.0));
                }
            }
            z += 10.0 + rand() * 6.0;
        }
        let mut z = park.0;
        while z < park.1 {
            let mut d = Resort::HOTELS;
            while d < Resort::HOTELS + 320.0 {
                let p = Vec2::new(coast(&def, z) + bw + d + (rand() - 0.5) * 6.0, z + (rand() - 0.5) * 6.0);
                if rand() < 0.9 && self.road_distance(p) > 6.0 && claim(p, 7.0) {
                    resort.pines.push((Vec3::new(p.x, self.grid_height(p), p.y), 14.0 + rand() * 9.0));
                }
                d += 9.0 + rand() * 5.0;
            }
            z += 9.0 + rand() * 5.0;
        }
        // gravel digging at the river mouth
        let rv = &self.rivers[0];
        let m = rv.pts.len();
        let mouth = rv.pts[m - 1];
        // where the river meets the beach
        let shore = (0..m).rev().find(|&i| rv.pts[i].x > coast(&def, rv.pts[i].y) + 15.0).unwrap_or(m - 1);
        let dir = (rv.pts[(shore + 4).min(m - 1)] - rv.pts[shore.saturating_sub(8)]).normalize_or_zero();
        let side = Vec2::new(-dir.y, dir.x);
        let side = if side.y < 0.0 { side } else { -side };
        let ex = rv.pts[shore] - dir * 25.0 + side * (rv.width[shore] * 0.5 + 9.0);
        let ge = self.height(ex.x, ex.y);
        houses.push(House { pos: Vec3::new(ex.x, ge, ex.y), yaw: dir.x.atan2(dir.y) + 2.3, size: Vec2::new(3.2, 5.2), floors: 1, style: 1, block: true, kind: KIND_EXCAVATOR });
        // a red and white fishing boat a few hundred metres out, and one far off
        for (zo, off, yaw) in [(-900.0f32, 520.0f32, 0.15f32), (-2600.0, 2100.0, 1.9)] {
            let zb = mouth.y + zo;
            let xb = coast(&def, zb) - off;
            houses.push(House { pos: Vec3::new(xb, 0.0, zb), yaw, size: Vec2::new(7.0, 24.0), floors: 2, style: 2, block: true, kind: KIND_BOAT });
        }
        for (k, (b, _)) in resort.pines.iter().enumerate() {
            self.pine_grid.entry(((b.x / 32.0).floor() as i32, (b.z / 32.0).floor() as i32)).or_default().push(k as u32);
        }
        self.resort = Some(resort);
    }

    fn place_houses(&mut self) {
        let def = self.def.clone();
        let mut rng = def.seed.wrapping_mul(1_597_334_677) | 1;
        let mut rand = move || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as f32 / u32::MAX as f32
        };
        let mut taken: HashMap<(i32, i32), Vec<Vec2>> = HashMap::new();
        let fits = |taken: &HashMap<(i32, i32), Vec<Vec2>>, p: Vec2, r: f32| {
            let (ci, cj) = ((p.x / 50.0).floor() as i32, (p.y / 50.0).floor() as i32);
            for dj in -1..=1 {
                for di in -1..=1 {
                    if let Some(v) = taken.get(&(ci + di, cj + dj)) {
                        if v.iter().any(|q| q.distance(p) < r) {
                            return false;
                        }
                    }
                }
            }
            true
        };
        let take = |taken: &mut HashMap<(i32, i32), Vec<Vec2>>, p: Vec2| {
            taken.entry(((p.x / 50.0).floor() as i32, (p.y / 50.0).floor() as i32)).or_default().push(p);
        };
        let mut houses = Vec::new();
        let spawn = Vec2::new(self.spawn.x, self.spawn.z);

        // The town: a street grid on the plain north of the main river mouth.
        let (tc, ext) = self.town_frame();
        let (across, along) = (ext.x, ext.y);
        self.town = (tc, ext);
        if def.resort {
            self.place_resort(&mut houses, &mut rand, &mut |p, r| {
                if fits(&taken, p, r) {
                    take(&mut taken, p);
                    true
                } else {
                    false
                }
            });
        }
        let mut streets = Vec::new();
        let blocks_z = if plateau(&def) { -1 } else { (along * 2.0 / 110.0) as i32 };
        let skew = if def.resort { 0.07 } else { 0.0 };
        for k in 0..=(if plateau(&def) { -1 } else { 4 }) {
            let x = tc.x - across + k as f32 * across * 0.5 + if def.resort && k > 0 { (rand() - 0.5) * 40.0 } else { 0.0 };
            streets.push(vec![Vec2::new(x, tc.y - along), Vec2::new(x, tc.y + along)]);
        }
        for k in 0..=blocks_z {
            let z = tc.y - along + k as f32 * along * 2.0 / blocks_z as f32 + if def.resort { (rand() - 0.5) * 30.0 } else { 0.0 };
            if def.resort && rand() < 0.3 {
                continue;
            }
            // (in a resort the side streets run down to the sea front, a little askew)
            let x0 = if def.resort { coast(&def, z) + def.beach_width as f32 + Resort::BLVD } else { tc.x - across };
            streets.push(vec![Vec2::new(x0, z - skew * (x0 - tc.x)), Vec2::new(tc.x + across, z + skew * across)]);
        }
        for s in streets {
            let pts = smooth_path(&s, 0.0, 10.0);
            self.add_road(pts, 7.0, RoadKind::Street, 2);
        }
        let mut gx = tc.x - across;
        while gx < tc.x + across && !plateau(&def) {
            let mut gz = tc.y - along;
            while gz < tc.y + along {
                let p = Vec2::new(gx + 10.0 + rand() * 8.0, gz + 10.0 + rand() * 8.0);
                gz += 18.0 + rand() * 18.0;
                if rand() < if def.resort { 0.42 } else { 0.25 } || self.road_distance(p) < 12.0 || !fits(&taken, p, 16.0) || self.grid_height(p) < 1.5 {
                    continue;
                }
                let beachward = 1.0 - ((p.x - (tc.x - across)) / (across * 2.0)).clamp(0.0, 1.0);
                let central = 1.0 - ((p.y - tc.y).abs() / along).clamp(0.0, 1.0);
                let block = rand() < 0.03 + 0.16 * beachward * central;
                let floors = if block { 4 + (rand() * 5.0 + 5.0 * beachward * central * rand()) as u32 } else { 1 + (rand() * 2.6) as u32 };
                let size = if block { Vec2::new(14.0 + rand() * 10.0, 11.0 + rand() * 5.0) } else { Vec2::new(8.0 + rand() * 4.0, 7.0 + rand() * 3.0) };
                take(&mut taken, p);
                houses.push(House { pos: Vec3::new(p.x, self.grid_height(p), p.y), yaw: 0.0, size, floors, style: (rand() * 1000.0) as u32, block, kind: KIND_HOME });
            }
            gx += 22.0 + rand() * 10.0;
        }

        // Villages: along the roads in the hills and on the valley floors.
        let vill = |p: Vec2| (fbm(p / 1100.0, 3, def.seed + 90) * 0.5 + 0.55 + 0.25 * fbm(p / 300.0, 2, def.seed + 91)).clamp(0.0, 1.0);
        let road_snapshot = self.roads.clone();
        let target = def.houses as usize;
        for road in road_snapshot.iter().filter(|r| r.kind == RoadKind::Road) {
            let mut acc = 0.0;
            for s in 1..road.pts.len() {
                let a = Vec2::new(road.pts[s - 1].x, road.pts[s - 1].z);
                let b = Vec2::new(road.pts[s].x, road.pts[s].z);
                acc += a.distance(b);
                if acc < 22.0 {
                    continue;
                }
                acc = 0.0;
                if houses.len() >= target {
                    break;
                }
                let d = (b - a).normalize_or_zero();
                let side = Vec2::new(-d.y, d.x) * if rand() < 0.5 { 1.0 } else { -1.0 };
                let p = b + side * (road.width * 0.5 + 9.0 + rand() * 16.0) + d * (rand() - 0.5) * 10.0;
                let h = self.grid_height(p);
                let rel = if plateau(&def) { h - def.plateau_height as f32 } else { h };
                let density = vill(p) * (1.0 - smoothstep(500.0, 900.0, rel)) * if plateau(&def) { 1.0 - smoothstep(1500.0, 3000.0, lake_sd(&def, p)) } else { 1.0 };
                if rand() > density * 0.9 || rel < 2.0 || p.distance(spawn) < 120.0 || self.clearing_at(p) > 0.0 {
                    continue;
                }
                if self.grid_gradient(p).length() > 0.55 || self.road_distance(p) < road.width * 0.5 + 6.0 || self.river_at(p).is_some_and(|r| r.dist < r.gravel * 0.5 + 25.0) {
                    continue;
                }
                if (p - tc).abs().cmplt(Vec2::new(across + 60.0, along + 60.0)).all() || !fits(&taken, p, 16.0) {
                    continue;
                }
                take(&mut taken, p);
                let yaw = (-side.y).atan2(-side.x) + (rand() - 0.5) * 0.3; // front faces the road
                let floors = 1 + (rand() < 0.55) as u32;
                houses.push(House {
                    pos: Vec3::new(p.x, h, p.y),
                    yaw,
                    size: Vec2::new(8.0 + rand() * 5.0, 7.0 + rand() * 3.5),
                    floors,
                    style: (rand() * 1000.0) as u32,
                    block: false,
                    kind: KIND_HOME,
                });
                // a neighbour or two further back from the road (houses with yards)
                if rand() < 0.5 * density {
                    let q = p + side * (20.0 + rand() * 25.0) + d * (rand() - 0.5) * 30.0;
                    let hq = self.grid_height(q);
                    if hq > 2.0 && self.grid_gradient(q).length() < 0.5 && fits(&taken, q, 16.0) && self.road_distance(q) > 10.0 {
                        take(&mut taken, q);
                        houses.push(House {
                            pos: Vec3::new(q.x, hq, q.y),
                            yaw: yaw + (rand() - 0.5) * 0.8,
                            size: Vec2::new(7.0 + rand() * 5.0, 6.5 + rand() * 3.0),
                            floors: 1 + (rand() < 0.4) as u32,
                            style: (rand() * 1000.0) as u32,
                            block: false,
                            kind: KIND_HOME,
                        });
                    }
                }
            }
        }
        // scattered farmsteads on the gentler hill slopes and around the plain
        let mut tries = 0;
        while houses.len() < target && tries < target * 30 {
            tries += 1;
            let p = self.origin + Vec2::new(rand(), rand()) * def.size as f32;
            let h = self.grid_height(p);
            let density = if plateau(&def) {
                let sd = lake_sd(&def, p);
                vill(p) * smoothstep(60.0, 200.0, sd) * (1.0 - smoothstep(3000.0, 6000.0, sd)) * (1.0 - smoothstep(def.plateau_height as f32 + 250.0, def.plateau_height as f32 + 450.0, h))
            } else {
                let dist = p.x - coast(&def, p.y);
                vill(p) * (1.0 - smoothstep(450.0, 800.0, h)) * smoothstep(150.0, 400.0, dist) * (1.0 - smoothstep(9000.0, 11000.0, dist))
            };
            let near_road = 1.0 - smoothstep(60.0, 450.0, self.road_distance(p));
            if rand() > density * density * (0.15 + 0.85 * near_road) || h < 2.0 + if plateau(&def) { def.plateau_height as f32 } else { 0.0 } || p.distance(spawn) < 150.0 || self.clearing_at(p) > 0.0 {
                continue;
            }
            if self.grid_gradient(p).length() > 0.45 || self.road_distance(p) < 10.0 || self.river_at(p).is_some_and(|r| r.dist < r.gravel * 0.5 + 25.0) || !fits(&taken, p, 18.0) {
                continue;
            }
            take(&mut taken, p);
            houses.push(House {
                pos: Vec3::new(p.x, h, p.y),
                yaw: rand() * std::f32::consts::TAU,
                size: Vec2::new(7.5 + rand() * 5.0, 6.5 + rand() * 3.5),
                floors: 1 + (rand() < 0.5) as u32,
                style: (rand() * 1000.0) as u32,
                block: false,
                kind: KIND_HOME,
            });
        }
        self.houses = houses;
    }

    /// Bake the land cover maps (~10 m per texel over the detailed area).
    fn bake_cover(&mut self) {
        let res = 2048usize;
        let def = self.def.clone();
        let px = def.size as f32 / res as f32;
        // village influence: houses splatted onto a coarse grid
        let vres = 512usize;
        let vcell = def.size as f32 / vres as f32;
        let mut village = vec![0.0f32; vres * vres];
        for h in &self.houses {
            let g = (Vec2::new(h.pos.x, h.pos.z) - self.origin) / vcell;
            for dj in -2i32..=2 {
                for di in -2i32..=2 {
                    let (i, j) = (g.x as i32 + di, g.y as i32 + dj);
                    if i < 0 || j < 0 || i >= vres as i32 || j >= vres as i32 {
                        continue;
                    }
                    let c = Vec2::new(i as f32 + 0.5, j as f32 + 0.5);
                    let w = (1.0 - c.distance(g) / 2.6).max(0.0);
                    village[j as usize * vres + i as usize] += w * 0.55;
                }
            }
        }
        let village_at = |p: Vec2| {
            let g = (p - self.origin) / vcell - 0.5;
            let (i, j) = (g.x.floor().clamp(0.0, (vres - 2) as f32) as usize, g.y.floor().clamp(0.0, (vres - 2) as f32) as usize);
            let (fx, fy) = ((g.x - i as f32).clamp(0.0, 1.0), (g.y - j as f32).clamp(0.0, 1.0));
            let v = |i: usize, j: usize| village[j * vres + i];
            (v(i, j) * (1.0 - fx) * (1.0 - fy) + v(i + 1, j) * fx * (1.0 - fy) + v(i, j + 1) * (1.0 - fx) * fy + v(i + 1, j + 1) * fx * fy).min(1.0)
        };
        let mut a = vec![[0u8; 4]; res * res];
        let mut b = vec![[0u8; 4]; res * res];
        let threads = std::thread::available_parallelism().map_or(4, |v| v.get());
        let rows = res.div_ceil(threads);
        let spawn = Vec2::new(self.spawn.x, self.spawn.z);
        let this = &*self;
        std::thread::scope(|scope| {
            for (part, (ca, cb)) in a.chunks_mut(rows * res).zip(b.chunks_mut(rows * res)).enumerate() {
                let (def, village_at) = (&def, &village_at);
                scope.spawn(move || {
                    for k in 0..ca.len() {
                        let idx = part * rows * res + k;
                        let p = this.origin + (Vec2::new((idx % res) as f32, (idx / res) as f32) + 0.5) * px;
                        let (ta, tb) = this.cover_at(def, p, village_at(p), spawn);
                        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                        ca[k] = ta.map(q);
                        cb[k] = tb.map(q);
                    }
                });
            }
        });
        self.cover = Cover { res, a, b };
    }

    /// Land cover at p: ([forest, fields, town, tea], [gravel, beach, rock, gardens]).
    /// 1 inside the launch clearing, fading to 0 over 40 m outside it.
    fn clearing_at(&self, p: Vec2) -> f32 {
        let (c, ax, ahead, behind, half) = self.clearing;
        let d = p - c;
        let along = d.dot(ax);
        let across = d.perp_dot(ax).abs();
        let out_along = if along > 0.0 { along - ahead } else { -along - behind };
        1.0 - smoothstep(-10.0, 40.0, out_along.max(across - half))
    }

    fn cover_at(&self, def: &HillsDef, p: Vec2, village: f32, spawn: Vec2) -> ([f32; 4], [f32; 4]) {
        let _ = spawn;
        if plateau(def) {
            return self.cover_plateau(def, p, village);
        }
        let s = def.seed;
        let h = self.grid_height(p);
        let slope = self.grid_gradient(p).length();
        let dist = p.x - coast(def, p.y);
        let pw = plain_width(def, p.y);
        let hilly = smoothstep(pw - 300.0, pw + 300.0, dist).max(smoothstep(25.0, 60.0, h) * smoothstep(0.06, 0.15, slope));
        let n1 = fbm(p / 700.0, 4, s + 100) * 0.5 + 0.5;
        let n2 = fbm(p / 180.0, 3, s + 101) * 0.5 + 0.5;
        let river = self.river_at(p);
        let gravel = river.as_ref().map_or(0.0, |r| 1.0 - smoothstep(r.gravel * 0.5 - 6.0, r.gravel * 0.5 + 6.0, r.dist));
        let riparian = river.as_ref().map_or(0.0, |r| {
            let e = r.dist - r.gravel * 0.5;
            smoothstep(0.0, 8.0, e) * (1.0 - smoothstep(25.0, 60.0 + 40.0 * n2, e))
        });
        let bw = def.beach_width as f32;
        let beach = if dist > -5.0 { 1.0 - smoothstep(bw - 5.0, bw + 10.0, dist) } else { 0.0 };
        let (tc, te) = self.town;
        let town = {
            let d = (p - tc).abs() - te;
            1.0 - smoothstep(-30.0, 30.0, d.x.max(d.y))
        };
        // a resort's sea front: paved from the seawall to the hotels, but for the promenade's
        // green strip and the pine park
        let town = {
            let rw = self.resort_weight(p.y);
            if rw > 0.0 {
                let bw = def.beach_width as f32;
                let paved = smoothstep(bw + Resort::WALL - 2.0, bw + Resort::WALL, dist) * (1.0 - smoothstep(bw + Resort::HOTELS + 40.0, bw + Resort::HOTELS + 70.0, dist));
                let green = smoothstep(bw + Resort::PROM, bw + Resort::PROM + 1.0, dist) * (1.0 - smoothstep(bw + Resort::GREEN - 1.0, bw + Resort::GREEN, dist));
                let park = self.resort.as_ref().map_or(0.0, |r| smoothstep(r.park.0 - 10.0, r.park.0, p.y) * (1.0 - smoothstep(r.park.1, r.park.1 + 10.0, p.y)) * smoothstep(bw + Resort::HOTELS - 5.0, bw + Resort::HOTELS, dist));
                town.max(rw * paved * (1.0 - green) * (1.0 - park))
            } else {
                town
            }
        };
        let rock = smoothstep(1.15, 1.5, slope + 0.2 * (n2 - 0.5)) + smoothstep(2400.0, 2700.0, h + 200.0 * n1);
        // forest: thick on the hills, with clearings; little on the flat farmland
        let clearings = smoothstep(0.62, 0.72, n1 + 0.15 * n2);
        let mut forest = hilly * (1.0 - clearings) * (1.0 - smoothstep(0.15, 0.55, village)) * (1.0 - smoothstep(1900.0, 2300.0, h));
        forest = forest.max(riparian * 0.85).max((1.0 - hilly) * 0.06 * smoothstep(0.5, 0.8, n2));
        // fields on the flat land; gardens and orchards around houses
        let flat = 1.0 - smoothstep(0.08, 0.2, slope);
        let fields = ((1.0 - hilly) * flat * smoothstep(40.0, 120.0, dist)).max(clearings * hilly * flat * 0.7);
        let gardens = smoothstep(0.1, 0.6, village);
        // tea terraces on moderate slopes near villages
        let tea = smoothstep(0.08, 0.14, slope) * (1.0 - smoothstep(0.35, 0.5, slope)) * smoothstep(0.15, 0.4, village + 0.2 * n1) * smoothstep(0.58, 0.66, fbm(p / 420.0, 3, s + 102) * 0.5 + 0.5) * (1.0 - smoothstep(500.0, 700.0, h));
        // the launch hill: open grass
        let open = self.clearing_at(p);
        let keep = (1.0 - gravel) * (1.0 - beach) * (1.0 - town) * (1.0 - open);
        // street trees and gardens in town
        let street_trees = if def.resort { 0.35 } else { 0.2 };
        let forest = (forest * keep * (1.0 - tea)).max(town * street_trees * smoothstep(0.3, 0.7, n2)).min(1.0 - rock.min(1.0));
        (
            [forest, fields * keep * (1.0 - gardens * 0.5), town, tea * keep],
            [gravel, beach * (h > -1.0) as i32 as f32, rock.min(1.0), gardens * (1.0 - town)],
        )
    }

    /// Plateau cover: steppe grass everywhere, pine woods in patches on the slopes (mostly the
    /// shady north faces), fields and gardens around the villages, a gravel lake shore, rock
    /// on the steep volcano tops.
    fn cover_plateau(&self, def: &HillsDef, p: Vec2, village: f32) -> ([f32; 4], [f32; 4]) {
        let s = def.seed;
        let h = self.grid_height(p);
        let g = self.grid_gradient(p);
        let slope = g.length();
        let sd = lake_sd(def, p);
        let n1 = fbm(p / 900.0, 4, s + 100) * 0.5 + 0.5;
        let n2 = fbm(p / 220.0, 3, s + 101) * 0.5 + 0.5;
        let north = smoothstep(-0.02, 0.12, g.y); // ground rising to the south: a north face
        let woods = smoothstep(0.63, 0.74, n1 + 0.25 * north + 0.1 * smoothstep(0.08, 0.25, slope) - 0.1 * (1.0 - smoothstep(200.0, 600.0, sd)));
        let river = self.river_at(p);
        let gravel = river.as_ref().map_or(0.0, |r| 1.0 - smoothstep(r.gravel * 0.5 - 6.0, r.gravel * 0.5 + 6.0, r.dist));
        let shore = 1.0 - smoothstep(4.0, 14.0, sd.abs());
        let rock = smoothstep(0.9, 1.3, slope + 0.2 * (n2 - 0.5)) + smoothstep(def.plateau_height as f32 + 1100.0, def.plateau_height as f32 + 1300.0, h + 150.0 * n1);
        let open = self.clearing_at(p);
        let flat = 1.0 - smoothstep(0.06, 0.16, slope);
        let fields = flat * smoothstep(0.2, 0.55, village) * (1.0 - woods) * smoothstep(30.0, 80.0, sd);
        let gardens = smoothstep(0.3, 0.7, village) * smoothstep(20.0, 60.0, sd);
        let keep = (1.0 - gravel) * (1.0 - shore) * (1.0 - open) * smoothstep(0.0, 20.0, sd);
        let forest = (woods * keep * (1.0 - smoothstep(0.2, 0.5, village))).min(1.0 - rock.min(1.0));
        ([forest, fields * keep * (1.0 - gardens * 0.5), 0.0, 0.0], [gravel.max(shore * 0.8), 0.0, rock.min(1.0), gardens * keep])
    }

    // -----------------------------------------------------------------------
    // Queries
    // -----------------------------------------------------------------------

    /// Bicubic (Catmull-Rom) sample of the eroded grid; outside it, the plain landform.
    pub fn grid_height(&self, p: Vec2) -> f32 {
        let g = (p - self.origin) / self.cell;
        let lim = (self.n - 3) as f32;
        if g.x < 1.0 || g.y < 1.0 || g.x > lim || g.y > lim {
            return landform(&self.def, p, valley_at(&self.def, &self.raw_rivers, &self.valley_grid, p));
        }
        let (i, j) = (g.x.floor() as usize, g.y.floor() as usize);
        let (fx, fy) = (g.x - i as f32, g.y - j as f32);
        let cr = |a: f32, b: f32, c: f32, d: f32, t: f32| b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)));
        let row = |jj: usize| {
            let k = jj * self.n + i;
            let h = &self.heights;
            cr(h[k - 1], h[k], h[k + 1], h[k + 2], fx)
        };
        let v = cr(row(j - 1), row(j), row(j + 1), row(j + 2), fy);
        // fade into the landform at the very edge of the grid
        let edge = g.x.min(g.y).min(lim - g.x).min(lim - g.y);
        if edge < 30.0 {
            let w = smoothstep(1.0, 30.0, edge);
            return landform(&self.def, p, valley_at(&self.def, &self.raw_rivers, &self.valley_grid, p)) * (1.0 - w) + v * w;
        }
        v
    }

    pub fn grid_gradient(&self, p: Vec2) -> Vec2 {
        let e = self.cell;
        Vec2::new(
            self.grid_height(p + Vec2::X * e) - self.grid_height(p - Vec2::X * e),
            self.grid_height(p + Vec2::Y * e) - self.grid_height(p - Vec2::Y * e),
        ) / (2.0 * e)
    }

    /// The coastline x at z.
    pub fn coast_x(&self, z: f32) -> f32 {
        coast(&self.def, z)
    }

    pub fn coast_distance(&self, p: Vec2) -> f32 {
        p.x - coast(&self.def, p.y)
    }

    /// Nearest river point near p.
    pub fn river_at(&self, p: Vec2) -> Option<RiverHit> {
        let mut best: Option<RiverHit> = None;
        for &(r, s) in self.river_grid.get(p) {
            let rv = &self.rivers.get(r as usize)?;
            let (s, r) = (s as usize, r as usize);
            if s + 1 >= rv.pts.len() {
                continue;
            }
            let (d, t) = seg_dist(p, rv.pts[s], rv.pts[s + 1]);
            if best.as_ref().is_none_or(|b| d < b.dist) {
                let lerp = |v: &[f32]| v[s] + (v[s + 1] - v[s]) * t;
                best = Some(RiverHit { dist: d, level: lerp(&rv.level), width: lerp(&rv.width), gravel: lerp(&rv.gravel), river: r, seg: s });
            }
        }
        best
    }

    /// Nearest road point near p: (distance, surface height, road index).
    pub fn road_at(&self, p: Vec2) -> Option<(f32, f32, usize)> {
        let mut best: Option<(f32, f32, usize)> = None;
        for &(r, s) in self.road_grid.get(p) {
            let road = &self.roads[r as usize];
            let (a, b) = (road.pts[s as usize], road.pts[s as usize + 1]);
            let (d, t) = seg_dist(p, Vec2::new(a.x, a.z), Vec2::new(b.x, b.z));
            if best.is_none_or(|bst| d - road.width * 0.5 < bst.0 - self.roads[bst.2].width * 0.5) {
                best = Some((d, a.y + (b.y - a.y) * t, r as usize));
            }
        }
        best
    }

    fn road_distance(&self, p: Vec2) -> f32 {
        let mut best = f32::INFINITY;
        for &(r, s) in self.road_grid.get(p) {
            let road = &self.roads[r as usize];
            let (a, b) = (road.pts[s as usize], road.pts[s as usize + 1]);
            best = best.min(seg_dist(p, Vec2::new(a.x, a.z), Vec2::new(b.x, b.z)).0 - road.width * 0.5);
        }
        if best.is_infinite() { 1000.0 } else { best }
    }

    /// The ground height: eroded grid + fine detail + river channel + road beds.
    pub fn height(&self, x: f32, z: f32) -> f32 {
        self.height_with(x, z, true)
    }

    /// The ground without road embankments (what's under a bridge).
    pub fn height_natural(&self, x: f32, z: f32) -> f32 {
        self.height_with(x, z, false)
    }

    fn height_with(&self, x: f32, z: f32, roads: bool) -> f32 {
        let p = Vec2::new(x, z);
        let base = self.grid_height(p);
        let s = self.def.seed;
        // fine relief, strongest on slopes (smooth farmland, rough hillsides)
        let g = self.grid_gradient_fast(p);
        let rough = smoothstep(0.04, 0.3, g) * smoothstep(0.0, 4.0, base);
        let mut h = base + rough * (2.2 * fbm(p / 70.0, 3, s + 200) + 0.5 * perlin(p / 13.0, s + 201)) + 0.25 * perlin(p / 23.0, s + 202) * smoothstep(1.0, 3.0, base);
        let mut on_river = false;
        if let Some(r) = self.river_at(p) {
            on_river = r.dist < r.gravel * 0.5 + 12.0;
            let half_g = r.gravel * 0.5;
            if r.dist < half_g + 25.0 {
                let half_w = r.width * 0.5;
                let bars = 0.45 + 0.35 * perlin(p / 35.0, s + 203);
                let bed = if r.dist < half_w {
                    let u = r.dist / half_w;
                    r.level - 0.25 - 1.3 * (1.0 - u * u)
                } else {
                    r.level - 0.25 + bars * smoothstep(half_w, half_w + 8.0, r.dist)
                };
                let k = smoothstep(half_g, half_g + 25.0, r.dist);
                let carved = bed + (h - bed) * k;
                // out past the waterline the river only deepens the sea bed, never builds bars
                h = if x < coast(&self.def, z) + 2.0 { carved.min(h) } else { carved };
            }
        }
        // the beach stays dry above the waterline (no puddles the sea would show up in)
        {
            let dist = x - coast(&self.def, z);
            let bw = self.def.beach_width as f32;
            if dist > 1.0 && dist < bw * 1.4 && !on_river {
                h = h.max(0.25 + 2.0 * (dist - 1.0) / bw * smoothstep(1.0, 6.0, dist));
            }
        }
        // a resort's sea front: the beach rising to the foot of the seawall, the promenade
        // level and flat behind it
        let rw = self.resort_weight(z);
        if rw > 0.0 && !on_river {
            let bw = self.def.beach_width as f32;
            let dist = x - coast(&self.def, z);
            if dist > -3.0 && dist < bw + 140.0 {
                let profile = if dist < bw {
                    2.2 * dist.max(0.0) / bw - 0.4 * (1.0 - smoothstep(-3.0, 0.0, dist))
                } else if dist < bw + Resort::WALL {
                    // (under the stepped seawall, a little below its steps)
                    1.9 + (Resort::TOP - 2.3) * (dist - bw) / Resort::WALL
                } else {
                    Resort::TOP
                };
                let k = rw * (1.0 - smoothstep(bw + 90.0, bw + 140.0, dist)) * smoothstep(-3.0, 1.0, dist);
                h = h + (profile - h) * k;
            }
        }
        // roads cross rivers on bridges: never fill the river bed
        if let Some((d, rh, ri)) = self.road_at(p).filter(|_| roads && !on_river) {
            let road = &self.roads[ri];
            let half = road.width * 0.5 + 0.8;
            let fill = rh - h;
            // embankments 1:1.5; no fill under bridges (more than ~5 m up), and no cutting more
            // than ~20 m deep (the road is in a tunnel there)
            let bank = half + 2.0 + fill.abs().min(22.0) * 1.5;
            if d < bank {
                let bridge = smoothstep(3.5, 6.0, fill).max(smoothstep(16.0, 21.0, -fill));
                let k = smoothstep(half, bank, d);
                let target = rh - 0.12;
                h = (target + (h - target) * k) * (1.0 - bridge) + h * bridge;
            }
        }
        h
    }

    /// Cheap slope estimate from the raw grid cells (no bicubic), for detail weighting.
    fn grid_gradient_fast(&self, p: Vec2) -> f32 {
        let g = (p - self.origin) / self.cell;
        let lim = (self.n - 2) as f32;
        if g.x < 0.0 || g.y < 0.0 || g.x >= lim || g.y >= lim {
            return 0.3;
        }
        let k = g.y as usize * self.n + g.x as usize;
        let h = &self.heights;
        Vec2::new(h[k + 1] - h[k], h[k + self.n] - h[k]).length() / self.cell
    }

    /// Sphere vs houses and trees: the deepest contact.
    pub fn object_contact(&self, p: Vec3, radius: f32) -> Option<(Vec3, f32)> {
        let mut best: Option<(Vec3, f32)> = None;
        if let Some(list) = self.house_grid.get(&((p.x / 64.0).floor() as i32, (p.z / 64.0).floor() as i32)) {
            for &k in list {
                let o = &self.houses[k as usize];
                let top = o.pos.y + 0.3 + 3.0 * o.floors as f32 + if o.block { 0.0 } else { 2.0 };
                let half = Vec3::new(o.size.x * 0.5 + 0.3, (top - o.pos.y + 3.0) * 0.5, o.size.y * 0.5 + 0.3);
                let centre = Vec3::new(o.pos.x, (top + o.pos.y - 3.0) * 0.5, o.pos.z);
                let rot = Quat::from_rotation_y(o.yaw);
                let local = rot.inverse() * (p - centre);
                let closest = local.clamp(-half, half);
                let d = local - closest;
                let dist = d.length();
                let (n, depth) = if dist > 1e-5 {
                    (d / dist, radius - dist)
                } else {
                    // centre inside the box: push out along the shallowest axis
                    let pen = half - local.abs();
                    let axis = if pen.x < pen.y && pen.x < pen.z { Vec3::X * local.x.signum() } else if pen.y < pen.z { Vec3::Y * local.y.signum() } else { Vec3::Z * local.z.signum() };
                    (axis, pen.min_element() + radius)
                };
                if depth > 0.0 && best.is_none_or(|b| depth > b.1) {
                    best = Some((rot * n, depth));
                }
            }
        }
        if let (Some(r), Some(list)) = (&self.resort, self.pine_grid.get(&((p.x / 32.0).floor() as i32, (p.z / 32.0).floor() as i32))) {
            for &k in list {
                let (b, ht) = r.pines[k as usize];
                // trunk, and the umbrella crown up top
                let crown = b + Vec3::Y * (ht - 1.5);
                let rel = p - crown;
                let e = Vec3::new(rel.x / (ht * 0.33), rel.y / 1.8, rel.z / (ht * 0.33));
                let (n, depth) = if e.length() < 1.0 + radius / 2.0 {
                    (e.normalize_or_zero(), radius + (1.0 - e.length()) * 1.8)
                } else {
                    let d = Vec2::new(p.x - b.x, p.z - b.z);
                    let dist = d.length();
                    if p.y > b.y && p.y < b.y + ht && dist < radius + 0.35 {
                        ((d / dist.max(1e-4)).extend(0.0).xzy(), radius + 0.35 - dist)
                    } else {
                        continue;
                    }
                };
                if depth > 0.0 && best.is_none_or(|bb| depth > bb.1) {
                    best = Some((n, depth));
                }
            }
        }
        if let Some(c) = crate::hills_render::tree_contact(self, p, radius) {
            if best.is_none_or(|b| c.1 > b.1) {
                best = Some(c);
            }
        }
        best
    }

    /// Cover maps' world rectangle: origin and size.
    pub fn cover_rect(&self) -> (Vec2, f32) {
        (self.origin, self.def.size as f32)
    }

    /// Bilinear cover sample (0..1 per channel) at p.
    pub fn cover_sample(&self, p: Vec2) -> ([f32; 4], [f32; 4]) {
        let res = self.cover.res;
        if res == 0 {
            return ([0.0; 4], [0.0; 4]);
        }
        let g = (p - self.origin) / (self.def.size as f32 / res as f32) - 0.5;
        let (i, j) = (g.x.floor(), g.y.floor());
        let (fx, fy) = (g.x - i, g.y - j);
        let at = |i: f32, j: f32| {
            let (i, j) = (i.clamp(0.0, (res - 1) as f32) as usize, j.clamp(0.0, (res - 1) as f32) as usize);
            (self.cover.a[j * res + i], self.cover.b[j * res + i])
        };
        let (a00, b00) = at(i, j);
        let (a10, b10) = at(i + 1.0, j);
        let (a01, b01) = at(i, j + 1.0);
        let (a11, b11) = at(i + 1.0, j + 1.0);
        let mix = |c: usize, x00: [u8; 4], x10: [u8; 4], x01: [u8; 4], x11: [u8; 4]| {
            let f = |v: [u8; 4]| v[c] as f32 / 255.0;
            (f(x00) * (1.0 - fx) + f(x10) * fx) * (1.0 - fy) + (f(x01) * (1.0 - fx) + f(x11) * fx) * fy
        };
        (
            [0, 1, 2, 3].map(|c| mix(c, a00, a10, a01, a11)),
            [0, 1, 2, 3].map(|c| mix(c, b00, b10, b01, b11)),
        )
    }
}

#[allow(dead_code)]
pub struct RiverHit {
    pub dist: f32,
    pub level: f32,
    pub width: f32,
    pub gravel: f32,
    pub river: usize,
    pub seg: usize,
}

/// Valley carving parameters at p (nearest river): (distance, floor height, half width, sides).
fn valley_at(def: &HillsDef, rivers: &[River], grid: &SegGrid, p: Vec2) -> Option<(f32, f32, f32, f32)> {
    let mut best: Option<(f32, usize, usize, f32)> = None;
    for &(r, s) in grid.get(p) {
        let rv = &rivers[r as usize];
        let (r, s) = (r as usize, s as usize);
        let (d, t) = seg_dist(p, rv.pts[s], rv.pts[s + 1]);
        if best.is_none_or(|b| d < b.0) {
            best = Some((d, r, s, t));
        }
    }
    let (d, r, s, t) = best?;
    let rv = &rivers[r];
    let f = ((s as f32 + t) / (rv.pts.len() - 1) as f32).clamp(0.0, 1.0);
    let main = r == 0;
    let src = rv.pts[0];
    if plateau(def) {
        let lake = def.plateau_height as f32;
        let src_h = landform(def, src, None);
        let floor = lake + 1.0 + (src_h - lake) * 0.55 * (1.0 - f).powf(1.5);
        return Some((d, floor, 25.0 + 120.0 * f, 280.0 + 320.0 * f));
    }
    let src_h = landform(def, src, None) * if main { 0.45 } else { 0.5 };
    let floor = src_h * (1.0 - f).powf(1.8) + 1.5 * f;
    let half = if main { 50.0 + 330.0 * f.powf(0.7) } else { 30.0 + 160.0 * f.powf(0.7) };
    let side = if main { 550.0 + 650.0 * f } else { 350.0 + 400.0 * f };
    Some((d, floor, half, side))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write debug maps (shaded relief with cover, roads, rivers, houses) to the scratch dir.
    #[test]
    #[ignore]
    fn hills_debug_maps() {
        let t0 = std::time::Instant::now();
        let h = Hills::new(HillsDef::default());
        println!("built in {:.1}s: {} roads, {} houses, spawn {:?}", t0.elapsed().as_secs_f32(), h.roads.len(), h.houses.len(), h.spawn);
        let out = std::env::var("HILLS_OUT").unwrap_or_else(|_| "/tmp".into());
        let res = 1024usize;
        let px = h.def.size as f32 / res as f32;
        let mut img = vec![0u8; res * res * 3];
        for j in 0..res {
            for i in 0..res {
                let p = h.origin + (Vec2::new(i as f32, j as f32) + 0.5) * px;
                let y = h.grid_height(p);
                let g = h.grid_gradient(p);
                let light = (0.6 + (-g.x * 0.7 - g.y * 0.5) * 1.5).clamp(0.1, 1.2);
                let (a, b) = h.cover_sample(p);
                let mut c = if y < 0.0 {
                    Vec3::new(0.1, 0.25, 0.45)
                } else {
                    let base = Vec3::new(0.55, 0.6, 0.35).lerp(Vec3::new(0.7, 0.65, 0.6), (y / 2500.0).min(1.0));
                    let c = base.lerp(Vec3::new(0.12, 0.3, 0.1), a[0]).lerp(Vec3::new(0.8, 0.7, 0.4), a[1] * 0.6);
                    let c = c.lerp(Vec3::new(0.5, 0.5, 0.5), a[2]).lerp(Vec3::new(0.3, 0.6, 0.2), a[3]);
                    let c = c.lerp(Vec3::new(0.85, 0.85, 0.8), b[0]).lerp(Vec3::new(0.9, 0.85, 0.7), b[1]).lerp(Vec3::new(0.7, 0.6, 0.5), b[3] * 0.5);
                    c * light
                };
                if h.river_at(p).is_some_and(|r| r.dist < r.width * 0.5 + px * 0.5) {
                    c = Vec3::new(0.1, 0.3, 0.8);
                }
                if h.road_at(p).is_some_and(|(d, _, ri)| d < h.roads[ri].width * 0.5 + px * 0.5) {
                    c = Vec3::new(0.9, 0.2, 0.1);
                }
                let k = (j * res + i) * 3;
                img[k..k + 3].copy_from_slice(&[c.x, c.y, c.z].map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8));
            }
        }
        for house in &h.houses {
            let g = ((Vec2::new(house.pos.x, house.pos.z) - h.origin) / px).as_ivec2();
            if g.x >= 0 && g.y >= 0 && (g.x as usize) < res && (g.y as usize) < res {
                let k = (g.y as usize * res + g.x as usize) * 3;
                img[k..k + 3].copy_from_slice(&[255, 255, 255]);
            }
        }
        let s = ((Vec2::new(h.spawn.x, h.spawn.z) - h.origin) / px).as_ivec2();
        for d in -4..=4 {
            for (x, y) in [(s.x + d, s.y), (s.x, s.y + d)] {
                let k = (y as usize * res + x as usize) * 3;
                img[k..k + 3].copy_from_slice(&[255, 0, 255]);
            }
        }
        let mut f = format!("P6 {res} {res} 255\n").into_bytes();
        f.extend_from_slice(&img);
        std::fs::write(format!("{out}/hills.ppm"), f).unwrap();
        // a few profiles
        for z in [-6000.0f32, -2000.0, 0.0, 2000.0, 6000.0] {
            let row: Vec<String> = (-4..=14).map(|k| format!("{:6.0}", h.height(k as f32 * 1000.0 - 1000.0, z))).collect();
            println!("z={z:6}: {}", row.join(""));
        }
    }
}

#[cfg(test)]
mod probe {
    use super::*;
    /// Print a few landmarks (for picking camera spots).
    #[test]
    #[ignore]
    fn landmarks() {
        let h = Hills::new(HillsDef::default());
        for z in [-3000.0f32, 0.0, 3000.0] {
            println!("coast at z={z}: x={:.0}", coast(&h.def, z));
        }
        let m = &h.roads.iter().find(|r| r.kind == RoadKind::Motorway).unwrap().pts;
        let bridge: Vec<&Vec3> = m.iter().filter(|p| p.y - h.height_natural(p.x, p.z) > 8.0).collect();
        println!("motorway bridge points: {} e.g. {:?}", bridge.len(), bridge.get(bridge.len() / 2));
        for p in m.iter().step_by(60) {
            println!("  mw {:7.0} {:7.0}  road {:6.1}  natural {:6.1}  coast+ {:5.0}", p.x, p.z, p.y, h.height_natural(p.x, p.z), p.x - coast(&h.def, p.z));
        }
        println!("town {:?}", h.town);
        let r = &h.rivers[0];
        println!("river mouth {:?}", r.pts.last());
    }
}
