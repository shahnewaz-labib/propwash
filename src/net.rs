//! LAN multiplayer over UDP (no server needed): one pilot hosts, the others join, by address or
//! found on the LAN by broadcast. Everyone sees everyone's quad (with a name tag) and a
//! leaderboard of laps; the host's map is the one flown (joining pilots switch to it).
//!
//! `[multiplayer]`: `mode = "off" | "host" | "join"`, `name`, `address` (the host's
//! `ip:port` to join; empty = look for one on the LAN), `port` (7777).
//!
//! Each pilot sends its state 30 times a second; the host passes every pilot's state on to all the
//! others. A pilot not heard from for 3 s is gone.

use crate::config::Config;
use crate::quad::{QuadState, RaceState};
use crate::world::MapInfo;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{SocketAddr, UdpSocket};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct NetConfig {
    pub mode: String,
    pub name: String,
    pub address: String,
    pub port: u16,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self { mode: "off".into(), name: String::new(), address: String::new(), port: 7777 }
    }
}

const STATE: &[u8; 4] = b"PWS1";
const HELLO: &[u8; 4] = b"PWH1";
const BYE: &[u8; 4] = b"PWB1";
const SEND_HZ: f32 = 30.0;
const TIMEOUT: f32 = 3.0;

/// One pilot's state, as sent.
#[derive(Clone, Debug, PartialEq)]
pub struct PilotState {
    pub id: u32,
    pub host: bool,
    pub armed: bool,
    pub pos: Vec3,
    pub rot: Quat,
    pub vel: Vec3,
    pub motor: f32,
    pub laps: u16,
    pub best: Option<f32>,
    pub last: Option<f32>,
    pub name: String,
    pub drone: String,
    pub map: String,
}

fn put_str(out: &mut Vec<u8>, s: &str, max: usize) {
    let b = &s.as_bytes()[..s.len().min(max)];
    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
    out.extend_from_slice(b);
}

impl PilotState {
    pub fn encode(&self) -> Vec<u8> {
        let mut o = STATE.to_vec();
        o.extend_from_slice(&self.id.to_le_bytes());
        o.push(self.host as u8 | (self.armed as u8) << 1);
        for f in self.pos.to_array().into_iter().chain(self.rot.to_array()).chain(self.vel.to_array()).chain([self.motor, self.best.unwrap_or(f32::NAN), self.last.unwrap_or(f32::NAN)]) {
            o.extend_from_slice(&f.to_le_bytes());
        }
        o.extend_from_slice(&self.laps.to_le_bytes());
        put_str(&mut o, &self.name, 32);
        put_str(&mut o, &self.drone, 32);
        put_str(&mut o, &self.map, 200);
        o
    }

    pub fn decode(b: &[u8]) -> Option<PilotState> {
        if b.len() < 4 + 4 + 1 + 13 * 4 + 2 || &b[..4] != STATE {
            return None;
        }
        let mut i = 4;
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let f = |i: usize| f32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let id = u32_at(i);
        i += 4;
        let flags = b[i];
        i += 1;
        let v: Vec<f32> = (0..13).map(|k| f(i + k * 4)).collect();
        i += 13 * 4;
        let laps = u16::from_le_bytes([b[i], b[i + 1]]);
        i += 2;
        let mut s = || -> Option<String> {
            let n = u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize;
            let t = String::from_utf8_lossy(b.get(i + 2..i + 2 + n)?).into_owned();
            i += 2 + n;
            Some(t)
        };
        let (name, drone, map) = (s()?, s()?, s()?);
        let opt = |x: f32| (!x.is_nan()).then_some(x);
        if v.iter().take(10).any(|x| !x.is_finite()) {
            return None;
        }
        Some(PilotState {
            id,
            host: flags & 1 != 0,
            armed: flags & 2 != 0,
            pos: Vec3::new(v[0], v[1], v[2]),
            rot: Quat::from_xyzw(v[3], v[4], v[5], v[6]).normalize(),
            vel: Vec3::new(v[7], v[8], v[9]),
            motor: v[10],
            best: opt(v[11]),
            last: opt(v[12]),
            laps,
            name,
            drone,
            map,
        })
    }
}

/// Another pilot.
pub struct Peer {
    pub state: PilotState,
    /// Seconds since we last heard from them.
    pub age: f32,
    /// Where we show them (smoothed).
    pub shown: Option<(Vec3, Quat)>,
    model: Option<(Entity, String)>,
    tag: Option<Entity>,
}

#[derive(Resource, Default)]
pub struct Net {
    socket: Option<UdpSocket>,
    pub id: u32,
    /// What we're set up as (to notice a change in the settings).
    running: Option<NetConfig>,
    /// The host (joining), once found.
    host: Option<SocketAddr>,
    /// Who the host passes states on to.
    clients: BTreeMap<SocketAddr, f32>,
    pub peers: BTreeMap<u32, Peer>,
    send_t: f32,
    hello_t: f32,
    pub status: String,
}

/// Where our quad starts, so pilots don't spawn inside each other (joiners line up to the right).
#[derive(Resource, Default, Clone, Copy)]
pub struct SpawnOffset(pub f32);

#[derive(Component)]
struct Board;
#[derive(Component)]
struct Tag;

pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Net { id: rand_id(), ..default() })
            .init_resource::<SpawnOffset>()
            .add_systems(Startup, spawn_board)
            .add_systems(Update, (setup, receive, send, show_peers, follow_host_map, board).chain())
            .add_systems(Last, goodbye);
    }
}

fn rand_id() -> u32 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
    let x = (t ^ (std::process::id() as u64).rotate_left(32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    ((x >> 32) as u32).max(1)
}

fn pilot_name(cfg: &Config) -> String {
    let n = cfg.multiplayer.name.trim();
    if !n.is_empty() {
        n.to_string()
    } else {
        std::env::var("USER").map_or("pilot".into(), |u| u.chars().take(16).collect())
    }
}

/// (Re)start networking when the settings change.
fn setup(cfg: Res<Config>, mut net: ResMut<Net>, mut offset: ResMut<SpawnOffset>) {
    let want = &cfg.multiplayer;
    if net.running.as_ref() == Some(want) {
        return;
    }
    if let Some(s) = &net.socket {
        let bye = [BYE.as_slice(), &net.id.to_le_bytes()].concat();
        for to in net.host.iter().copied().chain(net.clients.keys().copied()) {
            let _ = s.send_to(&bye, to);
        }
    }
    let id = net.id;
    *net = Net { id, running: Some(want.clone()), ..default() };
    offset.0 = 0.0;
    let bind = match want.mode.as_str() {
        "host" => format!("0.0.0.0:{}", want.port),
        "join" => "0.0.0.0:0".to_string(),
        _ => return,
    };
    match UdpSocket::bind(&bind) {
        Ok(s) => {
            let _ = s.set_nonblocking(true);
            let _ = s.set_broadcast(true);
            net.status = if want.mode == "host" { format!("Hosting on port {} ({})", want.port, lan_ip().unwrap_or_else(|| "no network".into())) } else { "Looking for a host...".into() };
            if want.mode == "join" {
                // line up beside the host's launch
                offset.0 = 1.0 + (id % 4) as f32;
                net.host = want.address.parse().ok();
            }
            net.socket = Some(s);
            info!("multiplayer: {}", net.status);
        }
        Err(e) => {
            net.status = format!("Multiplayer: can't open port {} ({e})", want.port);
            warn!("{}", net.status);
        }
    }
}

/// This machine's LAN address (asking for a route to a documentation address sends nothing).
fn lan_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

fn receive(time: Res<Time<Real>>, cfg: Res<Config>, mut net: ResMut<Net>) {
    let dt = time.delta_secs();
    for p in net.peers.values_mut() {
        p.age += dt;
    }
    let clients: Vec<SocketAddr> = net.clients.keys().copied().collect();
    for c in clients {
        *net.clients.get_mut(&c).unwrap() += dt;
    }
    net.clients.retain(|_, age| *age < TIMEOUT);
    let Some(s) = net.socket.as_ref().and_then(|s| s.try_clone().ok()) else { return };
    let hosting = cfg.multiplayer.mode == "host";
    let mut buf = [0u8; 1500];
    while let Ok((n, from)) = s.recv_from(&mut buf) {
        let b = &buf[..n];
        if b.len() < 8 {
            continue;
        }
        let id = u32::from_le_bytes(b[4..8].try_into().unwrap());
        if id == net.id {
            continue; // our own broadcast
        }
        match &b[..4] {
            m if m == HELLO && hosting => {
                if net.clients.insert(from, 0.0).is_none() {
                    info!("multiplayer: hello from {from}");
                }
            }
            m if m == BYE => {
                net.peers.remove(&id);
                net.clients.remove(&from);
            }
            m if m == STATE => {
                let Some(st) = PilotState::decode(b) else { continue };
                if hosting {
                    // a joining pilot: keep it, and pass its state on to everyone else
                    if !st.host {
                        net.clients.insert(from, 0.0);
                    }
                    for (&to, _) in net.clients.iter().filter(|(a, _)| **a != from) {
                        let _ = s.send_to(b, to);
                    }
                } else if st.host && net.host.is_none() {
                    net.host = Some(from);
                }
                if !hosting && st.host {
                    net.status = format!("Joined {} ({})", st.name, from);
                }
                if !net.peers.contains_key(&st.id) {
                    info!("multiplayer: {} joined from {from}", st.name);
                }
                let e = net.peers.entry(st.id).or_insert(Peer { state: st.clone(), age: 0.0, shown: None, model: None, tag: None });
                e.state = st;
                e.age = 0.0;
            }
            _ => {}
        }
    }
    if !hosting && net.host.is_some() && !net.peers.values().any(|p| p.state.host) && net.status.starts_with("Joined") {
        net.status = "Lost the host, looking again...".into();
        if cfg.multiplayer.address.is_empty() {
            net.host = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send(time: Res<Time<Real>>, cfg: Res<Config>, q: Res<QuadState>, race: Res<RaceState>, state: Res<State<crate::menu::AppState>>, mut net: ResMut<Net>) {
    let Some(s) = net.socket.as_ref().and_then(|s| s.try_clone().ok()) else { return };
    let dt = time.delta_secs();
    let hosting = cfg.multiplayer.mode == "host";
    // joining with no host yet: ask the LAN (and the given address) once a second
    if !hosting && net.host.is_none() {
        net.hello_t -= dt;
        if net.hello_t <= 0.0 {
            net.hello_t = 1.0;
            let hello = [HELLO.as_slice(), &net.id.to_le_bytes()].concat();
            let _ = s.send_to(&hello, ("255.255.255.255", cfg.multiplayer.port));
            let _ = s.send_to(&hello, ("127.0.0.1", cfg.multiplayer.port));
        }
        return;
    }
    net.send_t -= dt;
    if net.send_t > 0.0 {
        return;
    }
    net.send_t = 1.0 / SEND_HZ;
    let flying = *state.get() == crate::menu::AppState::Flying;
    let me = PilotState {
        id: net.id,
        host: hosting,
        armed: q.armed && flying,
        pos: if flying { q.pos } else { Vec3::splat(-10_000.0) },
        rot: q.rot,
        vel: q.vel,
        motor: q.motor,
        laps: race.laps.min(u16::MAX as u32) as u16,
        best: race.best_lap,
        last: race.last_lap,
        name: pilot_name(&cfg),
        drone: cfg.drone.clone(),
        map: cfg.map.clone(),
    }
    .encode();
    let targets: Vec<SocketAddr> = if hosting { net.clients.keys().copied().collect() } else { net.host.into_iter().collect() };
    for to in targets {
        let _ = s.send_to(&me, to);
    }
}

/// Joining: fly the host's map.
fn follow_host_map(mut cfg: ResMut<Config>, net: Res<Net>, training: Res<crate::training::Training>, state: Res<State<crate::menu::AppState>>, mut announced: Local<String>) {
    // (only in flight: that's when a map change goes through the loading screen)
    if cfg.multiplayer.mode != "join" || training.lesson.is_some() || *state.get() != crate::menu::AppState::Flying {
        return;
    }
    let Some(host) = net.peers.values().find(|p| p.state.host && p.age < TIMEOUT) else { return };
    let m = &host.state.map;
    if *m != cfg.map && *announced != *m {
        *announced = m.clone();
        if m.is_empty() || std::path::Path::new(m).exists() {
            info!("multiplayer: switching to the host's map {m}");
            cfg.map = m.clone();
        } else {
            warn!("multiplayer: the host flies {m}, which isn't here");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_peers(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut net: ResMut<Net>,
    map: Option<Res<MapInfo>>,
    state: Res<State<crate::menu::AppState>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut models: Query<(&mut Transform, &mut Visibility), Without<Tag>>,
    mut tags: Query<(&mut Node, &mut Text, &mut Visibility), With<Tag>>,
    cam: Query<(&Camera, &GlobalTransform), With<crate::hud::FpvCamera>>,
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
    cfg: Res<Config>,
) {
    let dt = time.delta_secs();
    let flying = *state.get() == crate::menu::AppState::Flying;
    let my_map = cfg.map.clone();
    let _ = map;
    // gone: despawn
    let gone: Vec<u32> = net.peers.iter().filter(|(_, p)| p.age > TIMEOUT).map(|(id, _)| *id).collect();
    for id in gone {
        if let Some(p) = net.peers.remove(&id) {
            if let Some((e, _)) = p.model {
                commands.entity(e).despawn();
            }
            if let Some(e) = p.tag {
                commands.entity(e).despawn();
            }
        }
    }
    let cam = cam.single().ok();
    let win = window.single().ok();
    for p in net.peers.values_mut() {
        let st = &p.state;
        // their model, rebuilt when they change drones
        if p.model.as_ref().is_none_or(|(_, d)| *d != st.drone) {
            if let Some((e, _)) = p.model.take() {
                commands.entity(e).despawn();
            }
            let drone = if crate::drones::all().iter().any(|d| d.id == st.drone) { st.drone.clone() } else { "meteor75".into() };
            let build = crate::builder::BuildConfig::default();
            let e = commands
                .spawn((Transform::default(), Visibility::Hidden))
                .with_children(|c| crate::drones::spawn_model(&drone, &build, c, &mut meshes, &mut mats, false))
                .id();
            p.model = Some((e, st.drone.clone()));
        }
        if p.tag.is_none() {
            p.tag = Some(
                commands
                    .spawn((
                        Tag,
                        Text::new(""),
                        TextFont { font_size: bevy::text::FontSize::Px(15.0), ..default() },
                        TextColor(Color::srgb(1.0, 0.95, 0.6)),
                        TextShadow::default(),
                        Node { position_type: PositionType::Absolute, ..default() },
                        Visibility::Hidden,
                        GlobalZIndex(24),
                    ))
                    .id(),
            );
        }
        // follow where they are (and a little ahead, by their speed), smoothly
        let target = (st.pos + st.vel * p.age.min(0.2), st.rot);
        let k = 1.0 - (-dt / 0.06).exp();
        let shown = match p.shown {
            Some((pos, rot)) if pos.distance(target.0) < 5.0 => (pos.lerp(target.0, k), rot.slerp(target.1, k)),
            _ => target,
        };
        p.shown = Some(shown);
        let here = flying && st.map == my_map && st.pos.y > -1000.0;
        if let Some((e, _)) = &p.model {
            if let Ok((mut t, mut v)) = models.get_mut(*e) {
                t.translation = shown.0;
                t.rotation = shown.1;
                let want = if here { Visibility::Inherited } else { Visibility::Hidden };
                if *v != want {
                    *v = want;
                }
            }
        }
        // the name tag over them, on screen
        if let (Some(tag), Some((camera, gt)), Some(w)) = (p.tag, cam, win) {
            if let Ok((mut node, mut text, mut v)) = tags.get_mut(tag) {
                let dist = gt.translation().distance(shown.0);
                let spot = camera.world_to_viewport(gt, shown.0 + Vec3::Y * 0.15).ok();
                let size = camera.logical_viewport_size();
                let want = match (here, spot, size) {
                    (true, Some(vp), Some(size)) => {
                        let (origin, canvas) = crate::osd::canvas(w, cfg.video.aspect());
                        let at = origin + vp / size * canvas;
                        node.left = px(at.x - 30.0);
                        node.top = px(at.y - 22.0);
                        let s = format!("{}  {:.0} m", st.name, dist);
                        if text.0 != s {
                            text.0 = s;
                        }
                        Visibility::Inherited
                    }
                    _ => Visibility::Hidden,
                };
                if *v != want {
                    *v = want;
                }
            }
        }
    }
}

fn spawn_board(mut commands: Commands) {
    commands.spawn((
        Board,
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(15.0), ..default() },
        TextColor(Color::WHITE),
        BackgroundColor(Color::BLACK.with_alpha(0.5)),
        Node { position_type: PositionType::Absolute, right: px(8), top: percent(40), padding: UiRect::axes(px(10), px(6)), ..default() },
        Visibility::Hidden,
        GlobalZIndex(24),
    ));
}

/// The pilots: laps and best laps.
fn board(cfg: Res<Config>, net: Res<Net>, race: Res<RaceState>, mut q: Query<(&mut Text, &mut Visibility), With<Board>>) {
    let Ok((mut text, mut vis)) = q.single_mut() else { return };
    let on = net.running.as_ref().is_some_and(|r| r.mode != "off");
    let want = if on { Visibility::Inherited } else { Visibility::Hidden };
    if *vis != want {
        *vis = want;
    }
    if !on {
        return;
    }
    let fmt = |b: Option<f32>| b.map_or("--.--".into(), crate::race::fmt_time);
    let mut rows: Vec<(String, u16, Option<f32>, bool)> = vec![(pilot_name(&cfg), race.laps as u16, race.best_lap, true)];
    rows.extend(net.peers.values().filter(|p| p.state.map == cfg.map).map(|p| (p.state.name.clone(), p.state.laps, p.state.best, false)));
    rows.sort_by(|a, b| a.2.unwrap_or(f32::MAX).total_cmp(&b.2.unwrap_or(f32::MAX)));
    let mut s = format!("{}\n", net.status);
    for (name, laps, best, me) in rows {
        s += &format!("{}{name:<12} {laps:>3} laps  best {}\n", if me { "> " } else { "  " }, fmt(best));
    }
    if text.0 != s {
        text.0 = s;
    }
}

fn goodbye(mut exit: MessageReader<AppExit>, net: Res<Net>) {
    if exit.read().next().is_none() {
        return;
    }
    if let Some(s) = &net.socket {
        let bye = [BYE.as_slice(), &net.id.to_le_bytes()].concat();
        for to in net.host.iter().copied().chain(net.clients.keys().copied()) {
            let _ = s.send_to(&bye, to);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_survive_the_wire() {
        let s = PilotState {
            id: 42,
            host: true,
            armed: true,
            pos: Vec3::new(1.0, 2.0, 3.0),
            rot: Quat::from_rotation_y(0.7),
            vel: Vec3::new(0.0, 0.0, -9.0),
            motor: 0.4,
            laps: 3,
            best: Some(12.5),
            last: None,
            name: "pilot".into(),
            drone: "5inch".into(),
            map: "maps/garage.toml".into(),
        };
        let back = PilotState::decode(&s.encode()).unwrap();
        assert_eq!(back, PilotState { rot: back.rot, ..s.clone() });
        assert!(back.rot.angle_between(s.rot) < 1e-5);
        assert!(PilotState::decode(b"PWS1 nonsense").is_none());
        assert!(PilotState::decode(&s.encode()[..30]).is_none());
    }

    /// A host and a joining pilot on this machine find each other and see each other's state.
    #[test]
    fn host_and_join_over_loopback() {
        let port = 47000 + (std::process::id() % 1000) as u16;
        let host = UdpSocket::bind(("127.0.0.1", port)).unwrap();
        host.set_nonblocking(true).unwrap();
        let join = UdpSocket::bind("127.0.0.1:0").unwrap();
        join.set_nonblocking(true).unwrap();
        // the joiner says hello, the host learns its address and sends its state back
        join.send_to(&[HELLO.as_slice(), &7u32.to_le_bytes()].concat(), ("127.0.0.1", port)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut buf = [0u8; 1500];
        let (n, from) = host.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..4], HELLO);
        let st = PilotState { id: 1, host: true, armed: false, pos: Vec3::ONE, rot: Quat::IDENTITY, vel: Vec3::ZERO, motor: 0.0, laps: 0, best: None, last: None, name: "host".into(), drone: "meteor75".into(), map: String::new() };
        let _ = n;
        host.send_to(&st.encode(), from).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (n, _) = join.recv_from(&mut buf).unwrap();
        assert_eq!(PilotState::decode(&buf[..n]).unwrap().name, "host");
    }
}
