//! Procedural whoop sound, synthesised per motor from its live RPM:
//!
//! * blade-pass buzz: 3-blade props → sharp pressure pulses at 3× rotation (band-limited saw)
//! * ESC/motor commutation whine at 6× rotation (12-pole motor), the "angry bee" edge
//! * blade imbalance: amplitude wobble at the rotation rate
//! * flight-controller jitter: tiny fast RPM corrections, different per motor → swarm/beating
//! * duct whoosh: turbulent band-limited noise rising with thrust, plus duct resonance
//! * Doppler shift as the quad passes you; muffling with distance and walls
//!
//! `fpv-sim --sound-preview out.wav` renders a scripted 9 s flight so it can be heard (and tuned)
//! without launching the sim.

use crate::config::Config;
use crate::quad::QuadState;
use crate::world::{Colliders, MapInfo};
use bevy::audio::{AddAudioSource, ChannelCount, Decodable, SampleRate, Source};
use bevy::prelude::*;
use std::f32::consts::TAU;
use std::num::NonZero;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

pub const RATE: u32 = 44_100;
const BLADES: f32 = 3.0;
const POLE_PAIRS: f32 = 6.0;
/// 0802 19000KV on 1S under load.
const IDLE_RPM: f32 = 7_000.0;
const MAX_RPM: f32 = 50_000.0;

// ---------------------------------------------------------------------------
// DSP building blocks
// ---------------------------------------------------------------------------

/// PolyBLEP correction: removes aliasing from the discontinuity of saw/square waves.
fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

fn saw(phase: f32, dt: f32) -> f32 {
    2.0 * phase - 1.0 - poly_blep(phase, dt)
}

fn square(phase: f32, dt: f32) -> f32 {
    let s = if phase < 0.5 { 1.0 } else { -1.0 };
    s + poly_blep(phase, dt) - poly_blep((phase + 0.5).fract(), dt)
}

/// Chamberlin state-variable filter (band-pass output).
#[derive(Default, Clone, Copy)]
struct Svf {
    low: f32,
    band: f32,
}

impl Svf {
    fn bandpass(&mut self, x: f32, hz: f32, q: f32) -> f32 {
        let f = (2.0 * (std::f32::consts::PI * hz / RATE as f32).sin()).min(1.2);
        self.low += f * self.band;
        let high = x - self.low - self.band / q;
        self.band += f * high;
        self.band
    }
}

#[derive(Default, Clone, Copy)]
struct Motor {
    rpm: f32,
    blade: f32,
    rot: f32,
    elec: f32,
    jitter: f32,
    wander: f32,
    flutter: f32,
}

/// The whole synthesiser, independent of Bevy so it can render previews and be tested.
pub struct Synth {
    motors: [Motor; 4],
    rng: u32,
    noise_bp: Svf,
    rumble_lp: f32,
    duct: Svf,
    muffle_lp: f32,
    // inputs
    pub targets: [f32; 4],
    pub volume: f32,
    pub doppler: f32,
    /// 0 = clear, 1 = behind several walls
    pub muffle: f32,
    /// Motor RPM relative to the whoop's (a 5" spins slower: lower pitch).
    pub rpm_scale: f32,
    /// 1 = ducted whoop (whoosh + duct ring), 0 = open props.
    pub ducted: f32,
    vol_smooth: f32,
}

impl Default for Synth {
    fn default() -> Self {
        Self {
            motors: [Motor::default(); 4],
            rng: 0x9E37_79B9,
            noise_bp: Svf::default(),
            rumble_lp: 0.0,
            duct: Svf::default(),
            muffle_lp: 0.0,
            targets: [0.0; 4],
            volume: 0.0,
            doppler: 1.0,
            muffle: 0.0,
            rpm_scale: 1.0,
            ducted: 1.0,
            vol_smooth: 0.0,
        }
    }
}

impl Synth {
    fn white(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    pub fn sample(&mut self) -> f32 {
        let dt = 1.0 / RATE as f32;
        let mut tonal = 0.0;
        let mut load = 0.0;
        for i in 0..4 {
            let m = self.targets[i].clamp(0.0, 1.0);
            let target = if m > 0.001 { (IDLE_RPM + (MAX_RPM - IDLE_RPM) * m.powf(0.75)) * self.rpm_scale } else { 0.0 };
            // Motors spin up faster than they coast down.
            let k = if target > self.motors[i].rpm { 0.004 } else { 0.0015 };
            let (w1, w2) = (self.white(), self.white());
            let mo = &mut self.motors[i];
            mo.rpm += (target - mo.rpm) * k;
            // PID corrections + gyro noise: RPM wanders ~±2.5% with ~70 Hz bandwidth, independently
            // per motor. This smears each tone into the raspy band real quads have.
            // (one-pole: std ≈ A·sqrt(k/2) → 0.35·sqrt(0.005) ≈ 2.5%)
            mo.jitter += (w1 * 0.35 - mo.jitter) * 0.01;
            // Slower attitude-correction wander (~6 Hz, ~±2%): this is what turns a clean tone
            // into the warbling, smeared whine of a real quad (FM index > 1).
            let w3 = (w1 * 0.7 + w2 * 0.7).clamp(-1.0, 1.0);
            mo.wander += (w3 * 1.7 - mo.wander) * 0.0008;
            // Turbulence on the blades: ~±15% loudness flutter.
            mo.flutter += (w2 * 2.0 - mo.flutter) * 0.006;
            let detune = 1.0 + 0.006 * (i as f32 - 1.5);
            let f_rot = mo.rpm / 60.0 * self.doppler * detune * (1.0 + mo.jitter + mo.wander);
            if f_rot < 1.0 {
                continue;
            }
            let (d_rot, d_blade, d_elec) = (f_rot * dt, f_rot * BLADES * dt, f_rot * POLE_PAIRS * dt);
            mo.rot = (mo.rot + d_rot).fract();
            mo.blade = (mo.blade + d_blade).fract();
            mo.elec = (mo.elec + d_elec).fract();
            let level = (mo.rpm / (MAX_RPM * self.rpm_scale)).powf(1.4);
            let imbalance = (1.0 + 0.18 * (mo.rot * TAU).sin()) * (1.0 + mo.flutter * 0.15);
            let buzz = saw(mo.blade, d_blade.min(0.5));
            let whine = square(mo.elec, d_elec.min(0.5)) * 0.22 * (0.4 + 0.6 * (1.0 - level));
            tonal += level * imbalance * (buzz + whine);
            load += level;
        }
        load /= 4.0;

        // Turbulent air through the ducts: band-passed noise that opens up with thrust.
        let w = self.white();
        // open props: lower, broader air noise and more low-end thump
        let whoosh_hz = (1_800.0 + 2_500.0 * load) * (0.45 + 0.55 * self.ducted);
        let whoosh = self.noise_bp.bandpass(w, whoosh_hz, 0.8) * load.powf(1.2) * (0.9 + 0.5 * self.ducted);
        self.rumble_lp += (w - self.rumble_lp) * 0.02;
        let rumble = self.rumble_lp * load * 0.8;

        let mut x = tonal * 0.22 + whoosh + rumble;
        // Duct resonance adds the characteristic high-pitched ring.
        x += self.duct.bandpass(x, 3_400.0, 2.5) * 0.35 * self.ducted;

        // Distance / walls: air and drywall eat the highs first.
        let cutoff = 14_000.0 * (1.0 - self.muffle * 0.9);
        let a = 1.0 - (-TAU * cutoff / RATE as f32).exp();
        self.muffle_lp += (x - self.muffle_lp) * a;

        self.vol_smooth += (self.volume - self.vol_smooth) * 0.001;
        (self.muffle_lp * 1.6).tanh() * self.vol_smooth
    }
}

// ---------------------------------------------------------------------------
// Bevy plumbing
// ---------------------------------------------------------------------------

/// Values written by the game every frame, read by the audio thread.
#[derive(Default)]
struct Shared {
    motors: [AtomicU32; 4],
    volume: AtomicU32,
    doppler: AtomicU32,
    muffle: AtomicU32,
    rpm_scale: AtomicU32,
    ducted: AtomicU32,
}

fn store(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}
fn load(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

#[derive(Asset, TypePath, Clone)]
pub struct MotorSound {
    shared: Arc<Shared>,
}

impl Decodable for MotorSound {
    type Decoder = MotorStream;
    fn decoder(&self) -> MotorStream {
        MotorStream { shared: self.shared.clone(), synth: Synth::default(), n: 0 }
    }
}

pub struct MotorStream {
    shared: Arc<Shared>,
    synth: Synth,
    n: u32,
}

impl Iterator for MotorStream {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.n % 32 == 0 {
            for i in 0..4 {
                self.synth.targets[i] = load(&self.shared.motors[i]);
            }
            self.synth.volume = load(&self.shared.volume);
            let d = load(&self.shared.doppler);
            self.synth.doppler = if d > 0.5 { d } else { 1.0 };
            self.synth.muffle = load(&self.shared.muffle);
            let rs = load(&self.shared.rpm_scale);
            self.synth.rpm_scale = if rs > 0.05 { rs } else { 1.0 };
            self.synth.ducted = load(&self.shared.ducted);
        }
        self.n = self.n.wrapping_add(1);
        Some(self.synth.sample())
    }
}

impl Source for MotorStream {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        NonZero::new(1).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        NonZero::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

#[derive(Resource)]
struct SoundState(Arc<Shared>);

pub struct SoundPlugin;

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        app.add_audio_source::<MotorSound>()
            .insert_resource(SoundState(Arc::new(Shared::default())))
            .add_systems(Startup, start)
            .add_systems(Update, feed);
    }
}

fn start(mut commands: Commands, state: Res<SoundState>, mut sounds: ResMut<Assets<MotorSound>>) {
    let handle = sounds.add(MotorSound { shared: state.0.clone() });
    commands.spawn((AudioPlayer::<MotorSound>(handle), PlaybackSettings::LOOP));
}

/// You hear the quad from where you stand: louder close by, duller far away and behind walls,
/// and pitched up/down as it flies towards/away from you.
fn feed(cfg: Res<Config>, q: Res<QuadState>, map: Res<MapInfo>, colliders: Res<Colliders>, state: Res<SoundState>) {
    for (i, m) in q.motors.iter().enumerate() {
        store(&state.0.motors[i], *m);
    }
    let to_pilot = map.pilot - q.pos;
    let d = to_pilot.length().max(0.3);
    let walls = colliders
        .0
        .iter()
        .filter(|b| b.size() > 1.0 && b.segment_hits(map.pilot, q.pos))
        .count() as f32;
    let approach = q.vel.dot(to_pilot / d);
    store(&state.0.doppler, 343.0 / (343.0 - approach.clamp(-60.0, 60.0)));
    store(&state.0.muffle, (walls * 0.45 + d / 25.0).min(1.0));
    store(&state.0.rpm_scale, cfg.quad.max_rpm / MAX_RPM);
    store(&state.0.ducted, if cfg.quad.ducted { 1.0 } else { 0.0 });
    let vol = if cfg.sound.enabled { cfg.sound.volume * 1.5 / (1.0 + d * 0.4) * 0.6f32.powf(walls) } else { 0.0 };
    store(&state.0.volume, vol.min(1.0));
}

// ---------------------------------------------------------------------------
// Offline preview
// ---------------------------------------------------------------------------

/// Motor outputs over a scripted flight: idle → hover → punch → chop → yaw spin → flip → hover.
fn script(t: f32, rng: &mut u32) -> [f32; 4] {
    let mut wobble = || {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 17;
        *rng ^= *rng << 5;
        (*rng as f32 / u32::MAX as f32 - 0.5) * 0.06
    };
    let hover = 0.36;
    let base = match t {
        t if t < 1.0 => [0.05; 4],                               // armed, idling on the floor
        t if t < 3.0 => [hover; 4],                              // hover
        t if t < 4.0 => [1.0; 4],                                // punch out
        t if t < 4.8 => [0.05; 4],                               // throttle chop, falling
        t if t < 6.5 => [0.7, 0.15, 0.15, 0.7],                  // yaw spin: diagonal pairs split
        t if t < 7.0 => [0.95, 0.05, 0.95, 0.05],                // roll flip
        _ => [hover; 4],                                         // hover again
    };
    base.map(|b| if b > 0.06 { (b + wobble()).clamp(0.0, 1.0) } else { b })
}

pub fn render_preview(path: &str) -> std::io::Result<()> {
    let secs = 9.0;
    let n = (secs * RATE as f32) as usize;
    let mut synth = Synth { volume: 0.7, ..default() };
    synth.vol_smooth = 0.7;
    let mut rng = 1u32;
    let mut pcm = Vec::with_capacity(n);
    let mut motors = [0.0f32; 4];
    for k in 0..n {
        let t = k as f32 / RATE as f32;
        if k % 64 == 0 {
            let want = script(t, &mut rng);
            // same 30 ms motor lag as the sim
            let a = 1.0 - (-(64.0 / RATE as f32) / 0.03f32).exp();
            for i in 0..4 {
                motors[i] += (want[i] - motors[i]) * a;
            }
            synth.targets = motors;
        }
        pcm.push((synth.sample().clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    write_wav(path, &pcm)
}

fn write_wav(path: &str, pcm: &[i16]) -> std::io::Result<()> {
    let data_len = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + pcm.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_pitch_and_level_are_sane() {
        let mut s = Synth { volume: 1.0, vol_smooth: 1.0, ..default() };
        s.targets = [0.36; 4];
        for _ in 0..RATE {
            s.sample();
        }
        let mut peak: f32 = 0.0;
        let mut zero_crossings = 0;
        let mut prev = 0.0;
        for _ in 0..RATE {
            let v = s.sample();
            peak = peak.max(v.abs());
            if prev <= 0.0 && v > 0.0 {
                zero_crossings += 1;
            }
            prev = v;
        }
        // hover ≈ 31k rpm → blade pass ≈ 1.5 kHz; noise adds crossings, so just bound it
        println!("hover: peak {peak:.2}, ~{zero_crossings} zero crossings/s");
        assert!(peak > 0.1 && peak <= 1.0);
        assert!(zero_crossings > 800);
    }
}
