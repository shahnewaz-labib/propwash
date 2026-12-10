//! Head tracking through opentrack (its "UDP over network" output): turn your head and the FPV
//! camera turns with it, like a camera on a pan-tilt gimbal; in line-of-sight view you look
//! around from where you stand. Works with whatever opentrack reads: a webcam (neuralnet face
//! tracker), an IR clip, a phone app, or a VR headset's tracking.
//!
//! `[head_tracking]`: `enabled`, `port` (4242, opentrack's default), `scale` (1 = your head's
//! angle; more turns further), `invert_yaw` / `invert_pitch`, `center` = the key that zeroes it
//! (Home).

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::net::UdpSocket;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct HeadConfig {
    pub enabled: bool,
    pub port: u16,
    pub scale: f32,
    pub invert_yaw: bool,
    pub invert_pitch: bool,
}

impl Default for HeadConfig {
    fn default() -> Self {
        Self { enabled: false, port: 4242, scale: 1.0, invert_yaw: false, invert_pitch: false }
    }
}

/// opentrack's packet: x, y, z (cm), yaw, pitch, roll (degrees), little-endian f64.
pub fn parse(b: &[u8]) -> Option<[f64; 6]> {
    if b.len() != 48 {
        return None;
    }
    let mut v = [0.0; 6];
    for (i, x) in v.iter_mut().enumerate() {
        *x = f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().ok()?);
        if !x.is_finite() {
            return None;
        }
    }
    Some(v)
}

/// Where the head points, relative to straight ahead (with the zero you set).
#[derive(Resource, Default)]
pub struct Head {
    socket: Option<(UdpSocket, u16)>,
    raw: [f64; 6],
    zero: [f64; 6],
    /// Smoothed, as a pan-tilt gimbal does it: the pan (around the frame's up axis) and then the
    /// tilt and roll; and how long since the last packet.
    pub pan: Quat,
    pub tilt: Quat,
    pub age: f32,
}

pub struct HeadTrackPlugin;

impl Plugin for HeadTrackPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Head>().add_systems(Update, track.before(crate::hud::update_camera));
    }
}

fn track(time: Res<Time<Real>>, keys: Res<ButtonInput<KeyCode>>, cfg: Res<crate::config::Config>, mut head: ResMut<Head>) {
    let hc = &cfg.head_tracking;
    if !hc.enabled {
        head.socket = None;
        head.pan = Quat::IDENTITY;
        head.tilt = Quat::IDENTITY;
        return;
    }
    if head.socket.as_ref().is_none_or(|(_, p)| *p != hc.port) {
        head.socket = UdpSocket::bind(("0.0.0.0", hc.port)).ok().map(|s| {
            let _ = s.set_nonblocking(true);
            info!("head tracking: listening for opentrack on UDP port {}", hc.port);
            (s, hc.port)
        });
    }
    head.age += time.delta_secs();
    let mut buf = [0u8; 64];
    let mut got = None;
    if let Some((s, _)) = &head.socket {
        while let Ok((n, _)) = s.recv_from(&mut buf) {
            got = parse(&buf[..n]).or(got);
        }
    }
    if let Some(v) = got {
        head.raw = v;
        head.age = 0.0;
    }
    if keys.just_pressed(KeyCode::Home) {
        head.zero = head.raw;
    }
    // no tracking for a while (opentrack stopped): drift back to straight ahead
    let (r, z) = (head.raw, head.zero);
    let k = hc.scale as f64;
    let (mut yaw, mut pitch, roll) = (((r[3] - z[3]) * k).to_radians(), ((r[4] - z[4]) * k).to_radians(), ((r[5] - z[5]) * k).to_radians());
    if hc.invert_yaw {
        yaw = -yaw;
    }
    if hc.invert_pitch {
        pitch = -pitch;
    }
    // (opentrack: yaw right +, pitch up +; Bevy: turning left is +Y)
    let lost = head.age > 1.0;
    let pan = if lost { Quat::IDENTITY } else { Quat::from_rotation_y(-yaw as f32) };
    let tilt = if lost { Quat::IDENTITY } else { Quat::from_rotation_x(pitch as f32) * Quat::from_rotation_z(-roll as f32) };
    let a = 1.0 - (-time.delta_secs() / 0.03).exp();
    head.pan = head.pan.slerp(pan, a);
    head.tilt = head.tilt.slerp(tilt, a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_opentrack_packets() {
        let v = [1.0, -2.0, 3.0, 30.0, -10.0, 5.0f64];
        let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(parse(&b), Some(v));
        assert_eq!(parse(&b[..40]), None);
        let mut bad = b.clone();
        bad[24..32].copy_from_slice(&f64::NAN.to_le_bytes());
        assert_eq!(parse(&bad), None);
    }
}
