//! Race mode on maps with a gate course: arm on the launch for a 3-2-1-GO start (the motors stay
//! at idle until GO), fly `race_laps` laps against the clock, and get the results with your
//! records. Every lap, race or not, shows split times against your best lap at each gate and
//! warns when a gate is missed. Records are kept per map in `records/<map>.toml`.

use crate::config::Config;
use crate::quad::{QuadState, RaceState};
use crate::world::{Course, MapInfo};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const COUNTDOWN: f64 = 3.0;
/// How long the results stay up (s).
const RESULTS: f64 = 12.0;
const POPUP: f64 = 1.6;

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Records {
    pub best_lap: Option<f32>,
    /// Time into the best lap at each gate (index = gate; gate 0 is the lap time itself).
    pub best_lap_splits: Vec<f32>,
    /// Best race time per number of laps ("3" = 3 laps).
    pub best_race: BTreeMap<String, f32>,
    /// Recent races, newest last.
    pub races: Vec<RaceRecord>,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct RaceRecord {
    pub date: String,
    pub total: f32,
    pub laps: Vec<f32>,
}

const KEEP_RACES: usize = 50;

fn records_path(map: &str) -> String {
    let safe: String = map.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    format!("records/{}.toml", if safe.is_empty() { "map".into() } else { safe })
}

fn load(map: &str) -> Records {
    std::fs::read_to_string(records_path(map)).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

fn save(map: &str, r: &Records) {
    let _ = std::fs::create_dir_all("records");
    match toml::to_string_pretty(r) {
        Ok(s) => {
            if let Err(e) = std::fs::write(records_path(map), s) {
                warn!("couldn't save records: {e}");
            }
        }
        Err(e) => warn!("couldn't save records: {e}"),
    }
}

/// `83.456` → `1:23.46`; under a minute `23.46`.
pub fn fmt_time(s: f32) -> String {
    if s >= 60.0 {
        format!("{}:{:05.2}", (s / 60.0) as u32, s % 60.0)
    } else {
        format!("{s:.2}")
    }
}

/// Today as yyyy-mm-dd (UTC), from the unix clock.
fn today() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}")
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// No race (practice, or race_laps = 0): laps and splits only.
    Practice,
    /// On the launch, waiting for you to arm.
    Ready,
    Countdown { go_at: f64 },
    Racing { start: f64 },
    Finished { at: f64, total: f32, record: bool, prev: Option<f32> },
}

#[derive(Resource)]
pub struct Session {
    pub phase: Phase,
    pub records: Records,
    map: Option<String>,
    resets: u32,
    respawns: u32,
    /// Race bookkeeping: laps done when it started, lap times, and whether a respawn spoiled it.
    laps_at_start: u32,
    pub lap_times: Vec<f32>,
    respawned: bool,
    /// This lap's splits so far.
    splits: Vec<f32>,
    seen_gate: Option<(usize, f64)>,
    seen_laps: u32,
    /// What pops up under the timer: text, colour, until when.
    popup: Option<(String, Color, f64)>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            phase: Phase::Practice,
            records: Records::default(),
            map: None,
            resets: 0,
            respawns: 0,
            laps_at_start: 0,
            lap_times: Vec::new(),
            respawned: false,
            splits: Vec::new(),
            seen_gate: None,
            seen_laps: 0,
            popup: None,
        }
    }
}

impl Session {
    /// A fresh session that starts on the start line (as if R had just been pressed).
    pub fn new(records: Records, race: &RaceState) -> Self {
        Self { records, resets: race.resets.wrapping_sub(1), respawns: race.respawns, seen_laps: race.laps, seen_gate: race.last_gate, ..default() }
    }

    /// One update: what the race and the quad did since last time. Returns true when the records
    /// changed (to be saved).
    pub fn update(&mut self, race: &RaceState, armed: bool, gates: usize, laps_wanted: u32) -> bool {
        let now = race.sim_time;
        let mut changed = false;
        let racing_map = gates > 0 && laps_wanted > 0;
        // R, or a new map: back to the start line
        if race.resets != self.resets {
            self.resets = race.resets;
            self.phase = if racing_map { Phase::Ready } else { Phase::Practice };
            self.splits.clear();
            self.popup = None;
        }
        if race.respawns != self.respawns {
            self.respawns = race.respawns;
            self.respawned = true;
            self.splits.clear();
        }
        if !racing_map && self.phase != Phase::Practice {
            self.phase = Phase::Practice;
        }
        match self.phase.clone() {
            Phase::Ready if armed => {
                self.phase = Phase::Countdown { go_at: now + COUNTDOWN };
            }
            Phase::Countdown { go_at } if !armed => {
                let _ = go_at;
                self.phase = Phase::Ready;
            }
            Phase::Countdown { go_at } if now >= go_at => {
                self.phase = Phase::Racing { start: go_at };
                self.laps_at_start = race.laps;
                self.lap_times.clear();
                self.respawned = false;
                self.popup = Some(("GO!".into(), Color::srgb(0.4, 1.0, 0.5), now + 1.0));
            }
            _ => {}
        }

        // a gate flown through in order: the split against the best lap
        if race.last_gate != self.seen_gate {
            self.seen_gate = race.last_gate;
            if let (Some((gate, t)), Some(start)) = (race.last_gate, race.lap_start) {
                // (gate 0 ends the lap: that split is handled with the lap below)
                if gate > 0 {
                    let split = (t - start) as f32;
                    if self.splits.len() < gate + 1 {
                        self.splits.resize(gate + 1, 0.0);
                    }
                    self.splits[gate] = split;
                    if let Some(best) = self.records.best_lap_splits.get(gate).filter(|b| **b > 0.0) {
                        let d = split - best;
                        let col = if d <= 0.0 { Color::srgb(0.4, 1.0, 0.5) } else { Color::srgb(1.0, 0.45, 0.35) };
                        self.popup = Some((format!("GATE {}   {:+.2}", gate + 1, d), col, now + POPUP));
                    }
                }
            }
        }
        if race.missed.is_some_and(|t| now - t < 0.05) {
            self.popup = Some((format!("MISSED GATE {}", race.next_gate + 1), Color::srgb(1.0, 0.7, 0.2), now + POPUP));
        }

        // a lap done
        if race.laps != self.seen_laps {
            self.seen_laps = race.laps;
            if let Some(lap) = race.last_lap {
                let prev = self.records.best_lap;
                if prev.is_none_or(|b| lap < b) {
                    self.records.best_lap = Some(lap);
                    let mut splits = std::mem::take(&mut self.splits);
                    splits.resize(gates.max(1), 0.0);
                    splits[0] = lap;
                    self.records.best_lap_splits = splits;
                    changed = true;
                }
                let msg = match prev {
                    Some(b) if lap < b => (format!("LAP {}   BEST LAP! {:+.2}", fmt_time(lap), lap - b), Color::srgb(0.4, 1.0, 0.5)),
                    Some(b) => (format!("LAP {}   {:+.2}", fmt_time(lap), lap - b), Color::srgb(1.0, 0.45, 0.35)),
                    None => (format!("LAP {}", fmt_time(lap)), Color::WHITE),
                };
                self.popup = Some((msg.0, msg.1, now + POPUP * 1.5));
                self.splits.clear();
                if let Phase::Racing { start } = self.phase {
                    self.lap_times.push(lap);
                    if race.laps - self.laps_at_start >= laps_wanted {
                        let total = (now - start) as f32;
                        let key = laps_wanted.to_string();
                        let prev = self.records.best_race.get(&key).copied();
                        let record = !self.respawned && prev.is_none_or(|b| total < b);
                        if record {
                            self.records.best_race.insert(key, total);
                        }
                        if !self.respawned {
                            self.records.races.push(RaceRecord { date: today(), total, laps: self.lap_times.clone() });
                            let n = self.records.races.len();
                            if n > KEEP_RACES {
                                self.records.races.drain(..n - KEEP_RACES);
                            }
                            changed = true;
                        }
                        self.phase = Phase::Finished { at: now, total, record, prev };
                        self.popup = None;
                    }
                }
            }
        }
        if let Phase::Finished { at, .. } = self.phase {
            if now - at > RESULTS {
                self.phase = Phase::Practice;
            }
        }
        changed
    }

    /// The big text in the middle: the start, the countdown, the results.
    pub fn centre_text(&self, now: f64, laps_wanted: u32) -> Option<String> {
        match &self.phase {
            Phase::Ready => Some(format!("RACE - {laps_wanted} LAP{}\nARM TO START", if laps_wanted == 1 { "" } else { "S" })),
            Phase::Countdown { go_at } => Some(format!("{}", (go_at - now).ceil().max(1.0) as u32)),
            Phase::Finished { total, record, prev, .. } => {
                let mut s = format!("FINISHED   {}", fmt_time(*total));
                if self.respawned {
                    s += "\n(respawned: not a record)";
                } else if *record {
                    s += &match prev {
                        Some(p) => format!("\nNEW RECORD!  {:+.2}", total - p),
                        None => "\nNEW RECORD!".into(),
                    };
                } else if let Some(p) = prev {
                    s += &format!("\nrecord {}  ({:+.2})", fmt_time(*p), total - p);
                }
                let best = self.lap_times.iter().cloned().fold(f32::MAX, f32::min);
                for (i, l) in self.lap_times.iter().enumerate() {
                    s += &format!("\nlap {}   {}{}", i + 1, fmt_time(*l), if *l == best && self.lap_times.len() > 1 { "  best" } else { "" });
                }
                if let Some(b) = self.records.best_lap {
                    s += &format!("\n\nbest lap ever {}", fmt_time(b));
                }
                s += "\nR: race again";
                Some(s)
            }
            _ => None,
        }
    }

    /// The race clock at the top: lap count and time.
    pub fn clock(&self, race: &RaceState, laps_wanted: u32) -> Option<String> {
        match self.phase {
            Phase::Racing { start } => {
                let lap = (race.laps - self.laps_at_start + 1).min(laps_wanted);
                Some(format!("LAP {lap}/{laps_wanted}   {}", fmt_time((race.sim_time - start) as f32)))
            }
            Phase::Countdown { .. } | Phase::Ready => Some(format!("LAP 0/{laps_wanted}   0.00")),
            _ => None,
        }
    }
}

#[derive(Component)]
struct Clock;
#[derive(Component)]
struct Centre;
#[derive(Component)]
struct Popup;

pub struct RacePlugin;

impl Plugin for RacePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Session>()
            .add_systems(Startup, spawn_hud)
            .add_systems(Update, run.run_if(in_state(crate::menu::AppState::Flying)).run_if(not(resource_exists::<crate::bench::Bench>)).run_if(not(resource_exists::<crate::tour::TourArgs>)))
            .add_systems(OnExit(crate::menu::AppState::Flying), hide_hud);
    }
}

fn spawn_hud(mut commands: Commands) {
    let font = |px: f32| TextFont { font_size: bevy::text::FontSize::Px(px), ..default() };
    let top = |t: f32| Node { position_type: PositionType::Absolute, top: px(t), width: percent(100), justify_content: JustifyContent::Center, ..default() };
    commands.spawn((top(14.0), Visibility::Hidden, GlobalZIndex(25), Clock)).with_children(|p| {
        p.spawn((Text::new(""), font(30.0), TextColor(Color::WHITE), TextShadow::default()));
    });
    commands.spawn((top(56.0), Visibility::Hidden, GlobalZIndex(25), Popup)).with_children(|p| {
        p.spawn((Text::new(""), font(26.0), TextColor(Color::WHITE), TextShadow::default()));
    });
    commands
        .spawn((
            Node { position_type: PositionType::Absolute, width: percent(100), height: percent(100), justify_content: JustifyContent::Center, align_items: AlignItems::Center, ..default() },
            Visibility::Hidden,
            GlobalZIndex(25),
            Centre,
        ))
        .with_children(|p| {
            p.spawn((
                Text::new(""),
                font(34.0),
                TextColor(Color::WHITE),
                TextLayout::default().with_justify(Justify::Center),
                TextShadow::default(),
                BackgroundColor(Color::BLACK.with_alpha(0.45)),
                Node { padding: UiRect::axes(px(28), px(16)), ..default() },
            ));
        });
}

fn hide_hud(mut q: Query<&mut Visibility, Or<(With<Clock>, With<Centre>, With<Popup>)>>) {
    for mut v in &mut q {
        *v = Visibility::Hidden;
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    cfg: Res<Config>,
    map: Res<MapInfo>,
    course: Option<Res<Course>>,
    q: Res<QuadState>,
    mut race: ResMut<RaceState>,
    mut session: ResMut<Session>,
    mut boxes: Query<(&Children, &mut Visibility, Has<Clock>, Has<Centre>), Or<(With<Clock>, With<Centre>, With<Popup>)>>,
    mut texts: Query<(&mut Text, &mut TextColor)>,
    playback: Res<crate::playback::Playback>,
    editor: Res<crate::editor::Editor>,
) {
    // a replay or the editor has the screen (and the race is paused with the sim)
    if playback.active || editor.active {
        for (_, mut vis, ..) in &mut boxes {
            *vis = Visibility::Hidden;
        }
        return;
    }
    if session.map.as_deref() != Some(map.name.as_str()) {
        *session = Session::new(load(&map.name), &race);
        session.map = Some(map.name.clone());
    }
    let gates = course.as_ref().map_or(0, |c| c.gates.len());
    let laps = cfg.race_laps;
    if session.update(&race, q.armed, gates, laps) {
        save(&map.name, &session.records);
    }
    race.hold = matches!(session.phase, Phase::Countdown { .. });
    let now = race.sim_time;
    let clock = session.clock(&race, laps).map(|s| (s, Color::WHITE));
    let centre = session.centre_text(now, laps).map(|s| (s, Color::WHITE));
    let popup = session.popup.clone().filter(|p| now < p.2).map(|p| (p.0, p.1));
    for (children, mut vis, is_clock, is_centre) in &mut boxes {
        let want = if is_clock { &clock } else if is_centre { &centre } else { &popup };
        let v = if want.is_some() { Visibility::Inherited } else { Visibility::Hidden };
        if *vis != v {
            *vis = v;
        }
        let Some((s, colour)) = want else { continue };
        for c in children.iter() {
            if let Ok((mut t, mut col)) = texts.get_mut(c) {
                if t.0 != *s {
                    t.0 = s.clone();
                }
                if col.0 != *colour {
                    col.0 = *colour;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_dates_format() {
        assert_eq!(fmt_time(23.456), "23.46");
        assert_eq!(fmt_time(83.456), "1:23.46");
        let d = today();
        assert_eq!(d.len(), 10);
        assert!(d.starts_with("20"));
    }

    /// Drive a session through a 2-lap race on a 3-gate course.
    #[test]
    fn a_race_counts_down_times_laps_and_keeps_records() {
        let mut race = RaceState::default();
        let mut s = Session::new(Records::default(), &race);
        let tick = |s: &mut Session, race: &mut RaceState, armed: bool, dt: f64| {
            race.sim_time += dt;
            s.update(race, armed, 3, 2)
        };
        tick(&mut s, &mut race, false, 0.1);
        assert_eq!(s.phase, Phase::Ready);
        tick(&mut s, &mut race, true, 0.1);
        assert!(matches!(s.phase, Phase::Countdown { .. }));
        assert_eq!(s.centre_text(race.sim_time, 2).unwrap(), "3");
        for _ in 0..31 {
            tick(&mut s, &mut race, true, 0.1);
        }
        let Phase::Racing { start } = s.phase else { panic!("{:?}", s.phase) };
        // holeshot through gate 0, then two laps of 10 s and 9 s with splits at gates 1 and 2
        let gate = |race: &mut RaceState, g: usize| race.last_gate = Some((g, race.sim_time));
        tick(&mut s, &mut race, true, 1.0);
        gate(&mut race, 0);
        race.lap_start = Some(race.sim_time);
        race.next_gate = 1;
        let mut lap_start = race.sim_time;
        let mut saved = false;
        for (k, lap) in [10.0, 9.0].into_iter().enumerate() {
            for g in [1, 2] {
                tick(&mut s, &mut race, true, lap / 3.0);
                gate(&mut race, g);
            }
            tick(&mut s, &mut race, true, lap / 3.0);
            gate(&mut race, 0);
            race.laps += 1;
            race.last_lap = Some((race.sim_time - lap_start) as f32);
            lap_start = race.sim_time;
            race.lap_start = Some(lap_start);
            saved |= tick(&mut s, &mut race, true, 0.0);
            if k == 1 {
                let Phase::Finished { total, record, .. } = s.phase.clone() else { panic!("{:?}", s.phase) };
                assert!((total - (race.sim_time - start) as f32).abs() < 1e-3);
                assert!(record);
            }
        }
        assert!(saved);
        assert_eq!(s.lap_times.len(), 2);
        assert!((s.records.best_lap.unwrap() - 9.0).abs() < 1e-3);
        assert_eq!(s.records.best_lap_splits.len(), 3);
        assert!((s.records.best_lap_splits[1] - 3.0).abs() < 1e-3);
        assert_eq!(s.records.races.len(), 1);
        println!("{}", s.centre_text(race.sim_time, 2).unwrap());
        // a slower split on the next lap shows red, with the difference
        tick(&mut s, &mut race, true, 3.5);
        gate(&mut race, 1);
        tick(&mut s, &mut race, true, 0.0);
        assert_eq!(s.popup.as_ref().unwrap().0, "GATE 2   +0.50");
        // R puts you back on the start line
        race.resets += 1;
        tick(&mut s, &mut race, false, 0.1);
        assert_eq!(s.phase, Phase::Ready);
    }

    #[test]
    fn records_survive_a_round_trip() {
        let r = Records {
            best_lap: Some(9.5),
            best_lap_splits: vec![9.5, 3.0, 6.0],
            best_race: [("3".to_string(), 30.1)].into(),
            races: vec![RaceRecord { date: "2026-12-10".into(), total: 30.1, laps: vec![10.0, 10.0, 10.1] }],
        };
        let back: Records = toml::from_str(&toml::to_string_pretty(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }
}
