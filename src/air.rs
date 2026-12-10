//! The air the drones fly through: wind that grows with height, gusts, thermals and ridge lift.
//!
//! - Wind: a power-law profile above the ground (calm at the surface, the full gradient wind a
//!   few hundred metres up), from the map's `[wind]` section.
//! - Gusts: each axis is white noise through a low-pass whose time constant is the eddy size
//!   over the wind speed, with a strength that grows with the wind, near thermals and in the
//!   lee of hills (rotor).
//! - Thermals: on maps with a cumulus layer they sit under the clouds you can see: the lift at a
//!   point is the cloud footprint above it, sampled from the same noise and weather map the
//!   cloud renderer draws (on the CPU), leaning downwind below the cloud base the way a real
//!   thermal does, with sinking air around them. Without cumulus, "blue" thermals: invisible
//!   columns scattered on a grid that drift with the wind, grow and die. Both follow the sun
//!   (none at sunset) and stay weak over the sea.
//! - Ridge lift: wind blowing at a slope has to go up it: the vertical air speed is the wind
//!   times the slope, fading with height over the size of the hill (and sink on the lee side).

use crate::quad::{next_noise, QuadState};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// `[wind]` in a map file.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default)]
pub struct WindDef {
    /// Wind speed (m/s) 10 m above the ground.
    pub speed: f32,
    /// Compass direction the wind blows from, degrees (0 = north = -Z, 90 = east = +X).
    pub from: f32,
    /// How fast the wind grows with height (power-law exponent: 0.11 over the sea, 0.16 open
    /// land, 0.25 rough hills). It stops growing at `mixed_top`.
    pub shear: f32,
    /// Height above the ground where the wind reaches its full (gradient) speed (m).
    pub mixed_top: f32,
    /// Gustiness: turbulence strength as a fraction of the wind speed.
    pub gusts: f32,
    /// Peak climb (m/s) in a thermal with a high sun; 0 = no thermals.
    pub thermals: f32,
    /// Without cumulus clouds: how high the thermals go (m above the ground), and how far apart
    /// they are (m).
    pub thermal_top: f32,
    pub thermal_spacing: f32,
    /// Ridge lift (1 = what the slope and wind give).
    pub ridge: f32,
}

impl Default for WindDef {
    fn default() -> Self {
        Self { speed: 0.0, from: 270.0, shear: 0.16, mixed_top: 600.0, gusts: 0.15, thermals: 0.0, thermal_top: 1200.0, thermal_spacing: 1600.0, ridge: 1.0 }
    }
}

impl WindDef {
    /// Unit vector the wind blows towards (horizontal).
    pub fn toward(&self) -> Vec3 {
        let a = self.from.to_radians();
        -Vec3::new(a.sin(), 0.0, -a.cos())
    }
    /// Wind speed at `agl` metres above the ground.
    pub fn speed_at(&self, agl: f32) -> f32 {
        self.speed * (agl.clamp(0.3, self.mixed_top.max(10.0)) / 10.0).powf(self.shear)
    }
    /// Horizontal wind (m/s, xz) at `agl` metres above the ground.
    pub fn at(&self, agl: f32) -> Vec2 {
        self.toward().xz() * self.speed_at(agl)
    }
}

/// The cloud weather map on the CPU (see `clouds::bake_weather`).
pub struct Weather {
    pub res: usize,
    pub origin: Vec2,
    pub size: f32,
    pub data: Vec<[u8; 4]>,
}

impl Weather {
    /// Bilinear sample, clamped at the edges (as the GPU samples it).
    pub fn sample(&self, xz: Vec2) -> Vec4 {
        let n = self.res;
        let c = (xz - self.origin) / self.size * n as f32 - 0.5;
        let (x0, z0) = (c.x.floor(), c.y.floor());
        let (fx, fz) = (c.x - x0, c.y - z0);
        let at = |x: f32, z: f32| {
            let (x, z) = ((x as i64).clamp(0, n as i64 - 1) as usize, (z as i64).clamp(0, n as i64 - 1) as usize);
            let p = self.data[z * n + x];
            Vec4::new(p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32) / 255.0
        };
        let a = at(x0, z0).lerp(at(x0 + 1.0, z0), fx);
        let b = at(x0, z0 + 1.0).lerp(at(x0 + 1.0, z0 + 1.0), fx);
        a.lerp(b, fz)
    }
}

/// A cumulus layer the thermals feed, with what's needed to evaluate its shape on the CPU.
pub struct Cumulus {
    pub index: usize,
    pub base: f32,
    pub top: f32,
    pub tile: f32,
    pub erode: f32,
    /// The cloud noise drift (m/s, xz), the same as the renderer's.
    pub drift: Vec2,
    pub weather: Arc<Weather>,
    /// Shape noise: `n`³ RGBA8, x fastest.
    pub noise: Arc<Vec<u8>>,
    pub n: usize,
}

fn remap(v: f32, l0: f32, h0: f32, l1: f32, h1: f32) -> f32 {
    l1 + (v - l0) * (h1 - l1) / (h0 - l0)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Cumulus {
    fn noise(&self, q: Vec3) -> Vec4 {
        let n = self.n;
        let c = q * n as f32 - 0.5;
        let f = c - c.floor();
        let i = c.floor();
        let wrap = |v: f32| (v as i64).rem_euclid(n as i64) as usize;
        let mut out = Vec4::ZERO;
        for k in 0..8 {
            let (dx, dy, dz) = ((k & 1) as f32, ((k >> 1) & 1) as f32, ((k >> 2) & 1) as f32);
            let w = (if dx > 0.0 { f.x } else { 1.0 - f.x }) * (if dy > 0.0 { f.y } else { 1.0 - f.y }) * (if dz > 0.0 { f.z } else { 1.0 - f.z });
            let idx = ((wrap(i.z + dz) * n + wrap(i.y + dy)) * n + wrap(i.x + dx)) * 4;
            let p = &self.noise[idx..idx + 4];
            out += Vec4::new(p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32) * w;
        }
        out / 255.0
    }

    /// The cloud's footprint at its base (the cheap, rounded shape the renderer lights with),
    /// 0..1, at `xz` at time `t`. Follows `density_lod` in clouds.wesl.
    pub fn footprint(&self, xz: Vec2, t: f32) -> f32 {
        let w = self.weather.sample(xz);
        let cov = w[self.index].clamp(0.0, 1.0);
        if cov < 0.004 {
            return 0.0;
        }
        let h = 0.06;
        let y = self.base + h * (self.top - self.base);
        let off = -self.drift * t;
        let q = (Vec3::new(xz.x + off.x, y, xz.y + off.y)) / self.tile + Vec3::splat(self.index as f32 * 0.37);
        let n = self.noise(q);
        let top = w.w.clamp(0.18, 1.0);
        let prof = smoothstep(0.0, 0.05, h) * (1.0 - smoothstep(top * 0.45, top, h));
        let fbm = n.y * 0.625 + n.z * 0.25 + n.w * 0.125;
        let c = remap(n.x, fbm - 1.0, 1.0, 0.0, 1.0).clamp(0.0, 1.0) * prof;
        let c = remap(c, 1.0 - cov, 1.0, 0.0, 1.0).clamp(0.0, 1.0) * cov;
        // at the base the detail noise eats about 0.42..0.62 of `erode` into the edges: what
        // survives that is a visible cloud
        (remap(c, 0.4 * self.erode, 1.0, 0.0, 1.0).clamp(0.0, 1.0) * 4.0).clamp(0.0, 1.0)
    }
}

pub type GroundFn = dyn Fn(f32, f32) -> f32 + Send + Sync;

/// Everything about the air on the current map.
pub struct AirField {
    pub def: WindDef,
    pub ground: Option<Arc<GroundFn>>,
    pub sea_level: f32,
    pub cumulus: Option<Cumulus>,
}

/// What the air is doing at one point: the mean flow and how gusty it is there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AirSample {
    pub wind: Vec3,
    /// Gust strength (m/s rms) and eddy time (s).
    pub sigma: f32,
    pub tau: f32,
    /// The parts of the vertical air speed (for the OSD and tests).
    pub thermal: f32,
    pub ridge: f32,
}

fn hash2(x: i32, z: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (z as u32).wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^ (h >> 15)
}

fn unit(h: u32) -> f32 {
    (h & 0xff_ffff) as f32 / 16_777_216.0
}

/// Rise speed of a thermal bubble used for the lean (m/s).
const RISE: f32 = 2.5;

impl AirField {
    pub fn ground(&self, x: f32, z: f32) -> f32 {
        self.ground.as_ref().map_or(0.0, |g| g(x, z))
    }

    /// Thermal strength for the sun's height (sin of the elevation): none with a low sun.
    pub fn sun_factor(sin_e: f32) -> f32 {
        smoothstep(0.08, 0.6, sin_e).sqrt()
    }

    /// Vertical air speed from thermals at `p` (m/s), plus how stirred-up the air is there.
    pub fn thermal(&self, p: Vec3, ground: f32, t: f32, sun: f32) -> (f32, f32) {
        let def = &self.def;
        if def.thermals <= 0.0 || sun <= 0.0 {
            return (0.0, 0.0);
        }
        // weak over the (cold) sea, full over land
        let land = if ground <= self.sea_level + 0.5 { 0.25 } else { 1.0 };
        let wstar = def.thermals * sun * land;
        let agl = (p.y - ground).max(0.0);
        if let Some(cu) = &self.cumulus {
            let depth = (cu.base - ground).max(150.0);
            if p.y > cu.top {
                return (0.0, 0.0);
            }
            // profile: grows from the ground, strongest just below and inside the cloud, fading
            // towards the tops
            let s = if p.y < cu.base {
                ((agl / depth) / 0.2).clamp(0.0, 1.0).powf(1.0 / 3.0)
            } else {
                let hh = (p.y - cu.base) / (cu.top - cu.base).max(1.0);
                (1.0 + 0.15 * smoothstep(0.0, 0.2, hh)) * (1.0 - smoothstep(0.3, 1.0, hh))
            };
            // the column leans downwind: the cloud above is where this air will get to
            let mid = def.at(depth * 0.5);
            let lean = (mid * (cu.base - p.y).max(0.0) / RISE).clamp_length_max(1200.0);
            let c = p.xz() + lean;
            let ring = |r: f32| -> f32 {
                (0..6).map(|k| {
                    let a = k as f32 * std::f32::consts::TAU / 6.0;
                    cu.footprint(c + Vec2::new(a.cos(), a.sin()) * r, t)
                })
                .sum::<f32>()
                    / 6.0
            };
            let core = smoothstep(0.02, 0.35, 0.4 * cu.footprint(c, t) + 0.6 * ring(150.0));
            let outer = smoothstep(0.02, 0.35, ring(550.0));
            let sink = 0.08 + 0.4 * (outer - core).max(0.0);
            let w = wstar * s * (core - (1.0 - core) * sink);
            return (w, wstar * s * (core * (1.0 - core) * 1.2 + 0.08));
        }
        // blue thermals: columns on a jittered grid, moving with the wind at mid height
        let top = def.thermal_top.max(100.0);
        if agl > top {
            return (0.0, 0.0);
        }
        let x = agl / top;
        let s = (x / 0.2).clamp(0.0, 1.0).powf(1.0 / 3.0) * (1.0 - smoothstep(0.75, 1.0, x));
        let spacing = def.thermal_spacing.max(200.0);
        let q = p.xz() - def.at(top * 0.5) * t;
        let cell = (q / spacing).floor();
        let mut w = 0.0;
        let mut near: f32 = 0.0;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (cx, cz) = (cell.x as i32 + dx, cell.y as i32 + dz);
                let h = hash2(cx, cz, 7);
                if unit(h) < 0.25 {
                    continue; // not every cell has one
                }
                let centre = (Vec2::new(cx as f32, cz as f32) + 0.2 + 0.6 * Vec2::new(unit(hash2(cx, cz, 8)), unit(hash2(cx, cz, 9)))) * spacing;
                // each lives for 8..16 minutes, then another starts there
                let period = 480.0 + 480.0 * unit(hash2(cx, cz, 10));
                // (most of that at full strength)
                let life = (std::f32::consts::PI * (t / period + unit(hash2(cx, cz, 11))).fract()).sin().sqrt();
                let strength = (0.7 + 0.5 * unit(hash2(cx, cz, 12))) * life;
                // wider higher up (entrainment)
                let radius = (60.0 + 90.0 * unit(hash2(cx, cz, 13))) * (0.6 + 0.6 * x.sqrt());
                let r = (q - centre).length() / radius;
                let shape = (-r * r).exp() - 0.2 * (-(r - 2.0) * (r - 2.0)).exp();
                w += strength * shape;
                near = near.max(strength * (-(r - 1.0) * (r - 1.0)).exp());
            }
        }
        (wstar * s * (w - 0.04), wstar * s * (0.08 + 0.35 * near))
    }

    /// Vertical air speed (m/s) from wind meeting the slopes at `p`, and the lee turbulence.
    pub fn ridge(&self, p: Vec3, ground: f32) -> (f32, f32) {
        if self.def.speed <= 0.0 || self.def.ridge == 0.0 || self.ground.is_none() {
            return (0.0, 0.0);
        }
        let agl = (p.y - ground).max(0.0);
        let grad = |d: f32| {
            let gx = (self.ground(p.x + d, p.z) - self.ground(p.x - d, p.z)) / (2.0 * d);
            let gz = (self.ground(p.x, p.z + d) - self.ground(p.x, p.z - d)) / (2.0 * d);
            Vec2::new(gx, gz).clamp_length_max(1.5)
        };
        // a small slope lifts a thin layer; a whole hillside lifts the air hundreds of metres up
        let wind = self.def.at(agl.max(30.0));
        let near = wind.dot(grad(40.0)) * (-agl / 60.0).exp();
        let far = wind.dot(grad(220.0)) * (-agl / 300.0).exp();
        let w = (0.35 * near + 0.65 * far) * self.def.ridge;
        // in the lee the flow breaks up into rotor
        let rotor = (-w).max(0.0) * 0.6 * (-agl / 150.0).exp();
        (w.clamp(-self.def.speed_at(agl) * 1.2, self.def.speed_at(agl) * 1.2), rotor)
    }

    /// The air at `p` at time `t` with the sun at sin(elevation) = `sin_e`.
    pub fn sample(&self, p: Vec3, t: f32, sin_e: f32) -> AirSample {
        let ground = self.ground(p.x, p.z).max(self.sea_level);
        let agl = (p.y - ground).max(0.0);
        let h = self.def.at(agl);
        let (thermal, stir) = self.thermal(p, ground, t, Self::sun_factor(sin_e));
        let (ridge, rotor) = self.ridge(p, ground);
        let v = self.def.speed_at(agl);
        let sigma = (self.def.gusts * v).hypot(stir).hypot(rotor);
        // eddies are about as big as the height above the ground (up to a few hundred metres)
        let tau = (agl.clamp(15.0, 300.0) / v.max(1.5)).clamp(0.6, 4.0);
        AirSample { wind: Vec3::new(h.x, thermal + ridge, h.y), sigma, tau, thermal, ridge }
    }
}

/// The air on the current map (None = still air, indoors), the time, and the sun's height.
#[derive(Resource, Clone)]
pub struct Air {
    pub field: Option<Arc<AirField>>,
    pub time: f32,
    pub sin_sun: f32,
}

impl Default for Air {
    fn default() -> Self {
        Self { field: None, time: 0.0, sin_sun: 0.8 }
    }
}

impl Air {
    #[cfg(test)]
    pub fn calm() -> Self {
        Self::default()
    }
}

/// Per-drone cache: the air is re-sampled every few metres / hundredths of a second (the
/// terrain and cloud lookups are too slow for every 500 Hz tick) and blended smoothly.
#[derive(Clone, Debug, Default)]
pub struct Probe {
    at: Option<(Vec3, f32)>,
    target: AirSample,
    pub now: AirSample,
}

/// Advance the air around the drone by `dt`: sets `q.wind` (mean flow) and `q.gust`.
/// `base_sigma` is turbulence the drone always feels (a plane's light chop).
pub fn update(q: &mut QuadState, air: &Air, base_sigma: f32, dt: f32) {
    if let Some(f) = &air.field {
        let stale = q.air.at.is_none_or(|(p, t)| p.distance_squared(q.pos) > 9.0 || (air.time - t).abs() > 0.05);
        if stale {
            q.air.target = f.sample(q.pos, air.time, air.sin_sun);
            if q.air.at.is_none() {
                q.air.now = q.air.target;
            }
            q.air.at = Some((q.pos, air.time));
        }
        let a = (dt / 0.12).min(1.0);
        let (n, t) = (q.air.now, q.air.target);
        q.air.now = AirSample {
            wind: n.wind.lerp(t.wind, a),
            sigma: n.sigma + (t.sigma - n.sigma) * a,
            tau: n.tau + (t.tau - n.tau) * a,
            thermal: n.thermal + (t.thermal - n.thermal) * a,
            ridge: n.ridge + (t.ridge - n.ridge) * a,
        };
    } else {
        q.air = Probe { now: AirSample { tau: 1.6, ..default() }, ..default() };
    }
    let s = q.air.now;
    q.wind = s.wind;
    let sigma = s.sigma.hypot(base_sigma);
    let tau = if s.tau > 0.0 { s.tau } else { 1.6 };
    let a = (dt / tau).min(1.0);
    if sigma <= 0.0 {
        // still air (indoors): leave the random sequence alone for the propwash noise
        q.gust *= 1.0 - a;
        return;
    }
    for i in 0..3 {
        // white noise through a low-pass, scaled so the output has rms `sigma`
        let n = next_noise(&mut q.rng) * sigma * (2.0 / a).sqrt() * if i == 1 { 0.6 } else { 1.0 };
        q.gust[i] += (n - q.gust[i]) * a;
    }
}

// ---------------------------------------------------------------------------
// ECS
// ---------------------------------------------------------------------------

pub struct AirPlugin;

impl Plugin for AirPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Air>()
            .add_systems(Update, (build_air.after(crate::clouds::setup_clouds), track_sun))
            .add_systems(FixedFirst, |time: Res<Time>, mut air: ResMut<Air>| air.time = time.elapsed_secs());
    }
}

/// On a map (re)load: the wind, the ground, and the cumulus layer the thermals feed.
fn build_air(outdoor: Res<crate::terrain::Outdoor>, clouds: Res<crate::clouds::CloudState>, mut air: ResMut<Air>, mut built: Local<u32>) {
    if *built == outdoor.generation || !clouds.ready_for(outdoor.generation) {
        return;
    }
    *built = outdoor.generation;
    let Some(def) = outdoor.wind.clone() else {
        air.field = None;
        return;
    };
    let terrain = outdoor.terrain.clone();
    let sea_level = terrain.as_ref().map_or(0.0, |t| t.sea_level());
    let ground: Option<Arc<GroundFn>> = terrain.map(|t| Arc::new(move |x: f32, z: f32| t.height(x, z)) as Arc<GroundFn>);
    let cumulus = clouds.cumulus();
    if def.thermals > 0.0 {
        info!("air: wind {:.1} m/s from {:.0}, thermals {:.1} m/s ({})", def.speed, def.from, def.thermals, if cumulus.is_some() { "under the cumulus" } else { "blue" });
    }
    air.field = Some(Arc::new(AirField { def, ground, sea_level, cumulus }));
}

fn track_sun(sun: Query<&GlobalTransform, With<crate::terrain::Sun>>, mut air: ResMut<Air>) {
    if let Some(t) = sun.iter().next() {
        let y = t.back().y;
        if (y - air.sin_sun).abs() > 1e-4 {
            air.sin_sun = y;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::input::Sticks;
    use crate::quad::PHYSICS_HZ;
    use crate::world::Colliders;

    fn field(def: WindDef, ground: Option<Arc<GroundFn>>) -> AirField {
        AirField { def, ground, sea_level: -100.0, cumulus: None }
    }

    #[test]
    fn wind_grows_with_height_and_blows_from_where_it_says() {
        let def = WindDef { speed: 5.0, from: 270.0, ..default() };
        let f = field(def.clone(), None);
        let low = f.sample(Vec3::new(0.0, 2.0, 0.0), 0.0, 0.8).wind;
        let ten = f.sample(Vec3::new(0.0, 10.0, 0.0), 0.0, 0.8).wind;
        let high = f.sample(Vec3::new(0.0, 500.0, 0.0), 0.0, 0.8).wind;
        println!("wind at 2 m {low:.2?}, 10 m {ten:.2?}, 500 m {high:.2?}");
        // a westerly blows towards the east (+X)
        assert!(ten.x > 4.9 && ten.z.abs() < 1e-3);
        assert!(low.x < ten.x && high.x > 1.6 * ten.x);
        // a northerly blows south (+Z)
        let n = WindDef { speed: 5.0, from: 0.0, ..default() }.at(10.0);
        assert!(n.y > 4.9 && n.x.abs() < 1e-3);
    }

    #[test]
    fn ridge_lifts_on_the_windward_side_and_sinks_in_the_lee() {
        // a long north-south ridge 300 m high at x = 0, wind from the west
        let ridge: Arc<GroundFn> = Arc::new(|x: f32, _z: f32| 300.0 * (-(x / 400.0) * (x / 400.0)).exp());
        let f = field(WindDef { speed: 8.0, from: 270.0, gusts: 0.0, ..default() }, Some(ridge.clone()));
        let at = |x: f32, agl: f32| f.sample(Vec3::new(x, ridge(x, 0.0) + agl, 0.0), 0.0, 0.8);
        let windward = at(-300.0, 50.0);
        let lee = at(300.0, 50.0);
        let high = at(-300.0, 600.0);
        println!("windward {:.2} m/s, lee {:.2} m/s (rotor {:.2}), 600 m up {:.2}", windward.wind.y, lee.wind.y, lee.sigma, high.wind.y);
        assert!(windward.wind.y > 3.0);
        assert!(lee.wind.y < -2.0 && lee.sigma > windward.sigma);
        assert!(high.wind.y > 0.0 && high.wind.y < windward.wind.y * 0.4);
    }

    #[test]
    fn blue_thermals_lift_in_places_and_sink_between() {
        let f = field(WindDef { thermals: 3.0, ..default() }, None);
        let (mut best, mut sum, mut n) = (0.0f32, 0.0, 0);
        for i in 0..200 {
            for j in 0..200 {
                let p = Vec3::new(i as f32 * 25.0, 400.0, j as f32 * 25.0);
                let w = f.sample(p, 100.0, 0.8).wind.y;
                best = best.max(w);
                sum += w;
                n += 1;
            }
        }
        let mean = sum / n as f32;
        println!("strongest thermal {best:.2} m/s, mean {mean:.3} m/s over 5 km");
        assert!(best > 2.0 && mean < 0.15);
        // no thermals at sunset
        assert_eq!(f.sample(Vec3::new(0.0, 400.0, 0.0), 100.0, 0.05).thermal, 0.0);
    }

    /// Under a cumulus there's lift (upwind of it lower down, as the thermal leans), and between
    /// the clouds the air sinks a little.
    #[test]
    fn cumulus_thermals_sit_under_the_clouds() {
        let layer = crate::clouds::LayerDef { kind: "cumulus".into(), base: 1700.0, top: 4100.0, coverage: 0.3, variation: 0.1, ..default() };
        let clouds = crate::clouds::CloudsDef { wind: Some([6.0, 0.0]), layers: vec![layer], ..default() };
        let flat = |_x: f32, _z: f32| 100.0;
        let weather = Arc::new(crate::clouds::bake_weather_data(&clouds, Vec2::ZERO, &flat));
        let (tile, erode) = (5600.0, 0.45);
        let cu = Cumulus { index: 0, base: 1700.0, top: 4100.0, tile, erode, drift: Vec2::new(6.0, 0.0), weather, noise: crate::clouds::shape_noise(), n: 128 };
        let t = 50.0;
        // the biggest cloud near the middle
        let mut cloud = (Vec2::ZERO, 0.0f32);
        let mut covered = 0;
        for i in -60..60 {
            for j in -60..60 {
                let p = Vec2::new(i as f32, j as f32) * 50.0;
                let c = cu.footprint(p, t);
                covered += (c > 0.05) as usize;
                if c > cloud.1 {
                    cloud = (p, c);
                }
            }
        }
        println!("cloud at {:.0?} (footprint {:.2}), {:.0}% of the sky covered at the base", cloud.0, cloud.1, covered as f32 / 144.0);
        assert!(cloud.1 > 0.3);
        // westerly 4 m/s at 10 m: the mid-layer wind blows east; the thermal leans with it
        let def = WindDef { speed: 4.0, from: 270.0, thermals: 3.5, gusts: 0.0, ..default() };
        let f = AirField { def, ground: Some(Arc::new(flat)), sea_level: 0.0, cumulus: Some(cu) };
        let lean = f.def.at(800.0).x * (1700.0 - 900.0) / RISE;
        let under = f.sample(Vec3::new(cloud.0.x, 1650.0, cloud.0.y), t, 0.8);
        let low = f.sample(Vec3::new(cloud.0.x - lean.min(1200.0), 900.0, cloud.0.y), t, 0.8);
        let mut clear = 0.0;
        let mut n = 0;
        for i in -60..60 {
            for j in -60..60 {
                let p = Vec2::new(i as f32, j as f32) * 50.0;
                if f.cumulus.as_ref().unwrap().footprint(p, t) < 0.01 {
                    clear += f.sample(Vec3::new(p.x, 1650.0, p.y), t, 0.8).thermal;
                    n += 1;
                }
            }
        }
        let clear = clear / n.max(1) as f32;
        println!("under the base {:.2} m/s, 800 m lower and {lean:.0} m upwind {:.2} m/s, clear sky {clear:.2} m/s", under.thermal, low.thermal);
        assert!(under.thermal > 2.0 && low.thermal > 1.5);
        assert!(clear < 0.0 && clear > -1.0);
    }

    /// The Dolphin gliding with the motor off: circling in a thermal it climbs, in still air it
    /// sinks.
    #[test]
    fn dolphin_climbs_circling_in_a_thermal() {
        let mut cfg = Config::default();
        crate::drones::select(&mut cfg, "dolphin");
        cfg.quad.wing.as_mut().unwrap().turbulence = 0.0;
        // a strong summer day: a 1.15 kg foam wing needs 2.5+ m/s to climb
        let f = field(WindDef { thermals: 4.0, gusts: 0.0, ..default() }, None);
        // find a strong thermal at 400 m
        let t0 = 100.0;
        let mut core = (Vec3::ZERO, 0.0f32);
        for i in 0..160 {
            for j in 0..160 {
                let p = Vec3::new(i as f32 * 20.0, 400.0, j as f32 * 20.0);
                let w = f.sample(p, t0, 0.8).thermal;
                if w > core.1 {
                    core = (p, w);
                }
            }
        }
        println!("thermal core {:.0?} {:.2} m/s", core.0, core.1);
        let thermal = Air { field: Some(Arc::new(f)), time: t0, sin_sun: 0.8 };
        let glide = |air: &Air| {
            let mut q = QuadState { held: true, pos: core.0 + Vec3::new(30.0, 0.0, 0.0), ..default() };
            q.prev_pos = q.pos;
            let none = Colliders(vec![], None);
            let dt = 1.0 / PHYSICS_HZ as f32;
            let run = |q: &mut QuadState, s: Sticks, secs: f32| {
                for _ in 0..(secs * PHYSICS_HZ as f32) as usize {
                    crate::quad::step(q, &cfg, &s, &none, air, dt);
                }
            };
            run(&mut q, Sticks::default(), 0.02);
            run(&mut q, Sticks { arm_switch: true, ..default() }, 0.02);
            run(&mut q, Sticks { arm_switch: true, angle_mode: true, throttle: 1.0, ..default() }, 3.0);
            // motor off, banked turn (about 30 deg), settle, then measure
            let turn = Sticks { arm_switch: true, angle_mode: true, roll: 0.5, pitch: 0.1, ..default() };
            run(&mut q, turn, 6.0);
            // centre the circle on the core (as a pilot would): the turn centre is to the right
            let v = (q.vel - q.wind).xz().length();
            let r = v * v / (9.81 * crate::plane::euler(q.rot).0.tan());
            let right = (q.rot * Vec3::X).with_y(0.0).normalize();
            q.pos = (core.0 - right * r).with_y(core.0.y);
            let h0 = q.pos.y;
            run(&mut q, turn, 30.0);
            println!("  airspeed {:.1} m/s, bank {:.0} deg", q.airspeed, crate::plane::euler(q.rot).0.to_degrees());
            ((q.pos.y - h0) / 30.0, q.pos.xz().distance(core.0.xz()))
        };
        let (climb, off) = glide(&thermal);
        let (sink, _) = glide(&Air::calm());
        println!("circling: {climb:.2} m/s in the thermal ({off:.0} m from the core), {sink:.2} m/s in still air");
        assert!(sink < -0.5, "still air should sink: {sink}");
        assert!(climb > 0.5, "thermal should lift: {climb}");
    }
}

#[cfg(test)]
mod probe {
    use super::*;

    /// What sampling the air costs on a real map (terrain + cumulus).
    #[test]
    #[ignore]
    fn sample_cost_on_cumulus_hills() {
        let map = crate::world::parse_map_file("maps/cumulus.toml").unwrap();
        let terrain = map.ground.clone().unwrap();
        let t2 = terrain.clone();
        let h = move |x: f32, z: f32| t2.height(x, z);
        let clouds = map.clouds.clone().unwrap();
        let centre = terrain.hills.as_ref().unwrap().spawn.xz();
        let weather = Arc::new(crate::clouds::bake_weather_data(&clouds, centre, &h));
        let l = &clouds.layers[0];
        let cu = Cumulus { index: 0, base: l.base, top: l.top, tile: 5600.0, erode: 0.45, drift: Vec2::from(clouds.wind()), weather, noise: crate::clouds::shape_noise(), n: 128 };
        let f = AirField { def: map.wind.clone().unwrap(), ground: Some(Arc::new(h)), sea_level: 0.0, cumulus: Some(cu) };
        let t0 = std::time::Instant::now();
        let mut acc = 0.0;
        let n = 4000;
        for i in 0..n {
            let p = Vec3::new(centre.x + i as f32 * 3.0, 600.0, centre.y + (i as f32 * 0.7).sin() * 500.0);
            acc += f.sample(p, i as f32 * 0.05, 0.5).wind.y;
        }
        let us = t0.elapsed().as_secs_f64() * 1e6 / n as f64;
        println!("air sample: {us:.1} us each (at 20 Hz: {:.3}% of a core), mean lift {:.2}", us * 20.0 / 1e4, acc / n as f32);
    }
}
