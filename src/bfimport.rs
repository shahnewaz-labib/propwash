//! Import settings from a Betaflight CLI `diff all` (or `dump`): rates (Actual or Betaflight type),
//! throttle curve/limit, craft name, small_angle, angle limit and the OSD layout.
//!
//!     fpv-sim --import-bf my-quad-diff.txt

use crate::config::{Config, OsdPos, CONFIG_PATH};
use std::collections::BTreeMap;

/// Settings of one `rateprofile` (only keys that appear in the diff).
type Section = BTreeMap<String, String>;

pub fn run(path: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut cfg = std::fs::read_to_string(CONFIG_PATH)
        .ok()
        .and_then(|t| toml::from_str::<Config>(&t).ok())
        .unwrap_or_default();
    let report = apply(&text, &mut cfg);
    let out = toml::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    std::fs::write(CONFIG_PATH, out).map_err(|e| format!("{CONFIG_PATH}: {e}"))?;
    Ok(report)
}

/// Apply a BF diff to the config; returns a human-readable summary.
pub fn apply(text: &str, cfg: &mut Config) -> String {
    let mut global = Section::new();
    let mut rate_profiles: BTreeMap<u32, Section> = BTreeMap::new();
    let mut current_rate: Option<u32> = None;
    let mut active_rate = 0;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(n) = line.strip_prefix("rateprofile ") {
            if let Ok(n) = n.trim().parse() {
                current_rate = Some(n);
                active_rate = n; // the last selection in a diff restores the active profile
            }
            continue;
        }
        if line.starts_with("profile ") {
            current_rate = None;
            continue;
        }
        let Some(rest) = line.strip_prefix("set ") else { continue };
        let Some((k, v)) = rest.split_once('=') else { continue };
        let (k, v) = (k.trim().to_lowercase(), v.trim().to_string());
        match current_rate {
            Some(n) if is_rate_key(&k) => {
                rate_profiles.entry(n).or_default().insert(k, v);
            }
            _ if is_rate_key(&k) => {
                rate_profiles.entry(0).or_default().insert(k, v);
            }
            _ => {
                global.insert(k, v);
            }
        }
    }

    let mut notes = Vec::new();
    let rp = rate_profiles.get(&active_rate).cloned().unwrap_or_default();
    let num = |s: &Section, k: &str, default: f32| s.get(k).and_then(|v| v.parse::<f32>().ok()).unwrap_or(default);

    // --- rates (BF 4.x defaults when a key is absent from the diff) ---
    let kind = rp.get("rates_type").map(|s| s.to_lowercase()).unwrap_or_else(|| "actual".into());
    let axes = ["roll", "pitch", "yaw"];
    match kind.as_str() {
        "actual" => {
            for (i, a) in axes.iter().enumerate() {
                cfg.rates.center[i] = num(&rp, &format!("{a}_rc_rate"), 7.0) * 10.0;
                cfg.rates.max[i] = num(&rp, &format!("{a}_srate"), 67.0) * 10.0;
                cfg.rates.expo[i] = num(&rp, &format!("{a}_expo"), 0.0) / 100.0;
            }
            cfg.rates.kind = "actual".into();
            notes.push(format!(
                "rates (Actual, rateprofile {active_rate}): center {:?}  max {:?}  expo {:?}",
                cfg.rates.center, cfg.rates.max, cfg.rates.expo
            ));
        }
        "betaflight" => {
            for (i, a) in axes.iter().enumerate() {
                cfg.rates.rc_rate[i] = num(&rp, &format!("{a}_rc_rate"), 100.0) / 100.0;
                cfg.rates.super_rate[i] = num(&rp, &format!("{a}_srate"), 70.0) / 100.0;
                cfg.rates.expo[i] = num(&rp, &format!("{a}_expo"), 0.0) / 100.0;
            }
            cfg.rates.kind = "betaflight".into();
            notes.push(format!(
                "rates (Betaflight, rateprofile {active_rate}): rc_rate {:?}  super {:?}  expo {:?}",
                cfg.rates.rc_rate, cfg.rates.super_rate, cfg.rates.expo
            ));
        }
        other => notes.push(format!("rates_type {other} isn't supported - kept your current rates")),
    }
    cfg.rates.throttle_mid = num(&rp, "thr_mid", 50.0) / 100.0;
    cfg.rates.throttle_expo = num(&rp, "thr_expo", 0.0) / 100.0;
    let limit_type = rp.get("throttle_limit_type").map(|s| s.to_uppercase()).unwrap_or_else(|| "OFF".into());
    cfg.rates.throttle_limit = if limit_type == "OFF" { 1.0 } else { num(&rp, "throttle_limit_percent", 100.0) / 100.0 };
    notes.push(format!(
        "throttle: mid {:.2} expo {:.2} limit {:.0}%",
        cfg.rates.throttle_mid,
        cfg.rates.throttle_expo,
        cfg.rates.throttle_limit * 100.0
    ));

    // --- misc ---
    if let Some(name) = global.get("craft_name").filter(|n| !n.is_empty() && *n != "-") {
        cfg.osd.craft_name = name.to_uppercase();
        notes.push(format!("craft name: {}", cfg.osd.craft_name));
    }
    if let Some(v) = global.get("small_angle").and_then(|v| v.parse().ok()) {
        cfg.quad.small_angle = v;
        notes.push(format!("small_angle: {v}"));
    }
    if let Some(v) = global.get("angle_limit").or_else(|| global.get("level_limit")).and_then(|v| v.parse().ok()) {
        cfg.angle.limit = v;
        notes.push(format!("angle limit: {v}"));
    }

    // --- OSD layout ---
    let map = [
        ("osd_craft_name_pos", "craft_name"),
        ("osd_link_quality_pos", "link_quality"),
        ("osd_rssi_dbm_pos", "rssi_dbm"),
        ("osd_tim_1_pos", "on_time"),
        ("osd_tim_2_pos", "fly_time"),
        ("osd_flymode_pos", "flight_mode"),
        ("osd_vbat_pos", "battery"),
        ("osd_current_pos", "current"),
        ("osd_mah_drawn_pos", "mah_drawn"),
        ("osd_throttle_pos", "throttle"),
        ("osd_altitude_pos", "altitude"),
        ("osd_gps_speed_pos", "speed"),
        ("osd_warnings_pos", "warnings"),
    ];
    let mut moved = 0;
    for (bf, ours) in map {
        if let Some(v) = global.get(bf).and_then(|v| v.parse::<u32>().ok()) {
            let (x, y, on) = decode_pos(v);
            cfg.osd.elements.insert(ours.to_string(), OsdPos { x, y, on });
            moved += 1;
        }
    }
    for (bf, flag) in [("osd_crosshairs_pos", 0), ("osd_ah_pos", 1), ("osd_ah_sbar_pos", 2)] {
        if let Some(v) = global.get(bf).and_then(|v| v.parse::<u32>().ok()) {
            let on = decode_pos(v).2;
            match flag {
                0 => cfg.osd.crosshairs = on,
                1 => cfg.osd.artificial_horizon = on,
                _ => cfg.osd.horizon_sidebars = on,
            }
            moved += 1;
        }
    }
    if moved > 0 {
        notes.push(format!("OSD: {moved} element positions/visibility imported"));
    }
    notes.join("\n")
}

fn is_rate_key(k: &str) -> bool {
    k.ends_with("_rc_rate")
        || k.ends_with("_srate")
        || k.ends_with("_expo") && k != "thr_expo" && !k.starts_with("rc_")
        || k == "rates_type"
        || k == "thr_mid"
        || k == "thr_expo"
        || k.starts_with("throttle_limit")
}

/// BF OSD_POS: x in bits 0-4 (+ bit 10 for HD), y in bits 5-9, visible in OSD profile bits 11-13.
pub fn decode_pos(v: u32) -> (i32, i32, bool) {
    let x = (v & 0x1F) | ((v & 0x400) >> 5);
    let y = (v >> 5) & 0x1F;
    (x as i32, y as i32, v & 0x3800 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "\
# diff all
# version
# Betaflight / STM32F411 (S411) 4.4.2
name METEOR75
set small_angle = 180
set craft_name = Meteor75
set osd_vbat_pos = 2465
set osd_rssi_dbm_pos = 2081
set osd_crosshairs_pos = 205
set osd_ah_pos = 2126
profile 0
set p_roll = 60
rateprofile 0
set thr_mid = 40
set roll_rc_rate = 25
set pitch_rc_rate = 25
set yaw_rc_rate = 25
set roll_expo = 54
set pitch_expo = 54
set roll_srate = 85
set pitch_srate = 85
set yaw_srate = 60
set throttle_limit_type = SCALE
set throttle_limit_percent = 90
rateprofile 1
set roll_srate = 20
# restore original rateprofile selection
rateprofile 0
";

    #[test]
    fn imports_actual_rates_and_osd() {
        let mut cfg = Config::default();
        let report = apply(DIFF, &mut cfg);
        println!("{report}");
        assert_eq!(cfg.rates.center, [250.0, 250.0, 250.0]);
        assert_eq!(cfg.rates.max, [850.0, 850.0, 600.0]);
        assert!((cfg.rates.expo[0] - 0.54).abs() < 1e-6 && cfg.rates.expo[2] == 0.0);
        assert!((cfg.rates.throttle_mid - 0.4).abs() < 1e-6);
        assert!((cfg.rates.throttle_limit - 0.9).abs() < 1e-6);
        assert_eq!(cfg.osd.craft_name, "METEOR75");
        assert_eq!(cfg.quad.small_angle, 180.0);
        // 2465 = 0x9A1: x = 1, y = 13, visible (bit 11)
        let b = cfg.osd.elements["battery"];
        assert_eq!((b.x, b.y, b.on), (1, 13, true));
        assert!(!cfg.osd.crosshairs); // 205 has no visibility bits
        assert!(cfg.osd.artificial_horizon);
    }

    #[test]
    fn decodes_hd_x_bit() {
        assert_eq!(decode_pos(0x400 | (3 << 5) | 5 | 0x800), (37, 3, true));
    }
}
