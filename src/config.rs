//! User-tunable settings, loaded from `fpv-sim.toml` (written with defaults on first run).

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub const CONFIG_PATH: &str = "fpv-sim.toml";

#[derive(Resource, Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Map file to fly ("" = built-in house). See maps/house.toml for the format.
    pub map: String,
    /// Which drone: "meteor75" or "5inch" (picking one in the menu loads its [quad] preset).
    pub drone: String,
    /// Fly a ghost of your best lap on each map.
    pub ghost: bool,
    /// The pack never runs down: voltage still sags under load but always recovers to full.
    pub infinite_battery: bool,
    /// "map" (as the map has it), "morning", "noon", "evening" or "night".
    pub time_of_day: String,
    /// The quad's headlight: "auto" (on at night), "on" or "off".
    pub headlight: String,
    /// LEDs under the quad, and their colour.
    pub leds: bool,
    pub led_color: [f32; 3],
    /// Laps in a race on maps with gates (arm on the launch for the countdown); 0 = just practice.
    pub race_laps: u32,
    /// Hard crashes chip and break props (R for a fresh quad).
    pub crash_damage: bool,
    /// Moving air outdoors (wind, gusts, thermals, ridge lift). Off = dead calm.
    pub wind: bool,
    /// Where F9 DVR recordings go.
    pub dvr_dir: String,
    pub quad: QuadConfig,
    pub rates: RatesConfig,
    pub angle: AngleConfig,
    pub camera: CameraConfig,
    pub video: VideoConfig,
    pub sound: SoundConfig,
    pub osd: OsdConfig,
    pub input: InputConfig,
    /// GoPro mode (`video.system = "gopro"`): what the onboard action camera records.
    pub gopro: GoproConfig,
    /// LAN multiplayer.
    pub multiplayer: crate::net::NetConfig,
    /// Head tracking from opentrack.
    pub head_tracking: crate::headtrack::HeadConfig,
    /// The parts of the "custom" drone (main menu: Drone = Custom build).
    pub build: crate::builder::BuildConfig,
}

/// GoPro mode: the footage an action camera on the quad records, everything rendered at its
/// best. Clean (no OSD, no radio link troubles), stabilised like HyperSmooth, high resolution,
/// full detail. Heavy: turn things down here if it doesn't keep up.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct GoproConfig {
    /// Render at this multiple of the window's pixels (up to ~16 MP).
    pub render_scale: f32,
    /// Horizontal field of view (GoPro Wide ~118, Linear ~92).
    pub fov: f32,
    /// "wide" (barrel distortion like the GoPro Wide lens) or "linear" (straight lines).
    pub lens: String,
    /// Smooth out shake and twitches like HyperSmooth.
    pub stabilize: bool,
    /// Keep the horizon level whatever the quad does.
    pub horizon_lock: bool,
    /// Motion blur from a 180 degree shutter.
    pub motion_blur: bool,
    /// MSAA samples (1, 2, 4).
    pub msaa: u32,
    /// Terrain, tree and town detail: how far out the full detail reaches (1 = normal).
    pub detail: f32,
    /// Sun shadow map size, and how far the shadows reach (multiple of the map's).
    pub shadow_map: u32,
    pub shadow_distance: f32,
    /// Clouds marched at full resolution (instead of half), with this many steps.
    pub clouds_full_res: bool,
    pub cloud_steps: u32,
    /// March a quarter of the cloud pixels each frame (taking turns) and rebuild the rest from
    /// the previous frames: the same sharp clouds for a quarter of the cost.
    pub cloud_interleave: bool,
    /// Show the OSD anyway.
    pub osd: bool,
}

impl Default for GoproConfig {
    fn default() -> Self {
        Self {
            render_scale: 1.5,
            fov: 118.0,
            lens: "wide".into(),
            stabilize: true,
            horizon_lock: false,
            motion_blur: true,
            msaa: 4,
            detail: 1.6,
            shadow_map: 8192,
            shadow_distance: 2.0,
            clouds_full_res: true,
            cloud_steps: 320,
            cloud_interleave: true,
            osd: false,
        }
    }
}

/// Physical model. Defaults approximate a Meteor75 Pro on a 1S 300mAh pack.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct QuadConfig {
    /// All-up weight in kg (frame + battery + camera).
    pub mass: f32,
    /// Maximum total static thrust of all four motors at full battery, in newtons.
    pub max_thrust: f32,
    /// thrust = max_thrust * motor^exponent. ~1.3 gives a whoop-like hover around 35-40%.
    pub thrust_exponent: f32,
    /// Motor spin-up/down time constant (s).
    pub motor_tau: f32,
    /// Idle throttle while armed (airmode keeps authority at zero throttle).
    pub motor_idle: f32,
    /// Quadratic drag per body axis [right, up, forward] (N per (m/s)^2).
    pub drag_quad: [f32; 3],
    /// Linear drag per body axis (N per m/s).
    pub drag_lin: [f32; 3],
    /// Axial inflow speed (m/s) at which duct thrust drops to zero; models thrust loss when climbing fast.
    pub inflow_max: f32,
    /// Collision sphere radius (m). 75mm whoop with ducts ≈ 0.045.
    pub radius: f32,
    /// Bounce factor on impacts (0 = dead stop, 1 = perfect bounce).
    pub restitution: f32,
    /// Battery capacity (mAh).
    pub battery_mah: f32,
    /// Current draw at full throttle (A).
    pub max_current: f32,
    /// Pack internal resistance (ohm) — causes voltage sag under load.
    pub internal_resistance: f32,
    /// Propwash: attitude disturbance when descending into your own prop wake. 0 = off, 1 = realistic.
    pub propwash: f32,
    /// Rotor induced velocity at hover (m/s). Propwash peaks when descending at about this speed.
    pub induced_velocity: f32,
    /// Centre frequency of the propwash wobble (Hz).
    pub propwash_hz: f32,
    /// Motor offset from the centre along each axis (m). 75 mm diagonal → 0.0265.
    pub arm_length: f32,
    /// Moments of inertia [roll, pitch, yaw] (kg·m²).
    pub inertia: [f32; 3],
    /// Prop reaction torque per newton of thrust (m) - sets yaw authority.
    pub yaw_torque: f32,
    /// Aerodynamic damping of body rotation (N·m per rad/s).
    pub rot_damping: f32,
    /// Rate PID gains [roll, pitch, yaw]; output is normalised motor differential.
    pub pid_p: [f32; 3],
    pub pid_i: [f32; 3],
    pub pid_d: [f32; 3],
    /// Max tilt (deg) at which arming is allowed (Betaflight small_angle).
    pub small_angle: f32,
    /// Motor power used by turtle mode / crash flip (0..1).
    pub turtle_power: f32,
    /// Battery cells in series (voltages elsewhere are per cell).
    pub cells: u32,
    /// Motor RPM at full throttle under load (sound).
    pub max_rpm: f32,
    /// Ducted props (whoop) - changes the sound.
    pub ducted: bool,
    /// FPV camera position relative to the centre of mass [right, up, forward(-Z)] (m).
    pub camera_offset: [f32; 3],
    /// Fixed wing: when set, this craft flies on wings (plane.rs) instead of four rotors.
    pub wing: Option<WingConfig>,
}

/// A fixed-wing airframe and its flight controller (INAV-like). Coefficients are the usual
/// nondimensional stability derivatives (per radian; rates normalised by b/2V or c/2V).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct WingConfig {
    /// Wingspan (m) and wing area (m^2).
    pub span: f32,
    pub area: f32,
    /// Lift: zero-alpha lift, lift slope, stall angle (deg). Drag: parasitic, Oswald efficiency.
    pub cl0: f32,
    pub cl_alpha: f32,
    pub stall_deg: f32,
    pub cd0: f32,
    pub oswald: f32,
    /// Prop: static thrust at full throttle (N) and the speed at which it falls to zero (m/s).
    pub static_thrust: f32,
    pub pitch_speed: f32,
    /// Static stability: pitch (cm_alpha < 0), weathercock (cn_beta > 0), dihedral (cl_beta < 0),
    /// side force (cy_beta < 0), and the pitching moment at zero alpha (sets the trim speed).
    pub cm0: f32,
    pub cm_alpha: f32,
    pub cn_beta: f32,
    pub cl_beta: f32,
    pub cy_beta: f32,
    /// Rotation damping: roll, pitch, yaw.
    pub cl_p: f32,
    pub cm_q: f32,
    pub cn_r: f32,
    /// Moment coefficient at full control deflection: ailerons, elevator, rudder.
    pub roll_power: f32,
    pub pitch_power: f32,
    pub yaw_power: f32,
    /// Servo time constant (s).
    pub servo_tau: f32,
    /// ACRO rates at full stick (deg/s) [roll, pitch, yaw] and expo.
    pub rates: [f32; 3],
    pub expo: f32,
    /// ANGLE mode limits (deg): bank, pitch.
    pub max_bank: f32,
    pub max_pitch: f32,
    /// Hand launch: throw speed (m/s).
    pub launch_speed: f32,
    /// Gusty air: turbulence strength (m/s rms).
    pub turbulence: f32,
}

impl Default for WingConfig {
    fn default() -> Self {
        // AtomRC Dolphin: 845 mm span, 15.24 dm^2, ~1.15 kg on a 4S 21700 Li-ion pack.
        Self {
            span: 0.845,
            area: 0.1524,
            cl0: 0.12,
            cl_alpha: 4.4,
            stall_deg: 14.0,
            cd0: 0.032,
            oswald: 0.8,
            static_thrust: 15.0,
            pitch_speed: 46.0,
            cm0: 0.02,
            cm_alpha: -0.5,
            cn_beta: 0.08,
            cl_beta: -0.05,
            cy_beta: -0.6,
            cl_p: -0.45,
            cm_q: -7.0,
            cn_r: -0.14,
            roll_power: 0.085,
            pitch_power: 0.11,
            yaw_power: 0.035,
            servo_tau: 0.035,
            rates: [320.0, 180.0, 60.0],
            expo: 0.35,
            max_bank: 55.0,
            max_pitch: 30.0,
            launch_speed: 11.0,
            turbulence: 0.5,
        }
    }
}

impl Default for QuadConfig {
    fn default() -> Self {
        Self {
            mass: 0.032,
            max_thrust: 1.15,
            thrust_exponent: 1.3,
            motor_tau: 0.03,
            motor_idle: 0.05,
            drag_quad: [0.0065, 0.011, 0.0065],
            drag_lin: [0.012, 0.02, 0.012],
            inflow_max: 16.0,
            radius: 0.045,
            restitution: 0.35,
            battery_mah: 300.0,
            max_current: 11.0,
            internal_resistance: 0.06,
            propwash: 1.0,
            induced_velocity: 4.5,
            propwash_hz: 20.0,
            arm_length: 0.0265,
            inertia: [2.2e-5, 2.2e-5, 3.8e-5],
            yaw_torque: 0.0095,
            rot_damping: 4e-6,
            pid_p: [0.07, 0.07, 0.15],
            pid_i: [0.12, 0.12, 0.25],
            pid_d: [0.001, 0.001, 0.0],
            small_angle: 25.0,
            turtle_power: 0.45,
            cells: 1,
            max_rpm: 50_000.0,
            ducted: true,
            camera_offset: [0.0, 0.012, -0.018],
            wing: None,
        }
    }
}

/// Betaflight rates. Order: [roll, pitch, yaw]. `kind` = "actual" (center/max deg/s + expo) or
/// "betaflight" (rc_rate / super_rate / expo, the classic BF curve).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct RatesConfig {
    pub kind: String,
    pub center: [f32; 3],
    pub max: [f32; 3],
    pub expo: [f32; 3],
    pub rc_rate: [f32; 3],
    pub super_rate: [f32; 3],
    /// Throttle limit (Betaflight throttle_limit_type = SCALE), 1.0 = off.
    pub throttle_limit: f32,
    /// Throttle curve: mid point (0..1) and expo (0..1), like Betaflight's thr_mid / thr_expo.
    pub throttle_mid: f32,
    pub throttle_expo: f32,
}

impl Default for RatesConfig {
    fn default() -> Self {
        Self {
            kind: "actual".into(),
            rc_rate: [1.0, 1.0, 1.0],
            super_rate: [0.7, 0.7, 0.7],
            throttle_limit: 1.0,
            center: [200.0, 200.0, 200.0],
            max: [720.0, 720.0, 600.0],
            expo: [0.35, 0.35, 0.25],
            throttle_mid: 0.5,
            throttle_expo: 0.0,
        }
    }
}

/// Self-levelling flight mode, modelled on Betaflight's ANGLE mode.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AngleConfig {
    /// Start in angle mode instead of acro.
    pub start_in_angle: bool,
    /// Maximum tilt at full stick (degrees). Betaflight default: 55.
    pub limit: f32,
    /// Levelling stiffness: commanded rotation rate per degree of attitude error (deg/s per deg).
    pub strength: f32,
    /// Cap on the self-levelling rotation rate (deg/s).
    pub max_rate: f32,
}

impl Default for AngleConfig {
    fn default() -> Self {
        Self { start_in_angle: false, limit: 55.0, strength: 8.0, max_rate: 500.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct CameraConfig {
    /// Camera uptilt in degrees.
    pub uptilt: f32,
    /// Horizontal field of view of the final image in degrees (fisheye or rectilinear).
    pub fov: f32,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self { uptilt: 15.0, fov: 120.0 }
    }
}

/// Video pipeline: render resolution, analog look, video link, frame pacing.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct VideoConfig {
    /// "analog" (4:3, MAX7456 OSD, snow when the signal fades), "digital" (16:9 HD like a DJI
    /// O4 / Walksnail: clean picture, HD OSD, stutter, blocks and freezes when the signal fades)
    /// or "gopro" (the onboard action camera's footage at the highest quality, see [gopro]).
    pub system: String,
    /// Internal render resolution for analog (4:3). Analog video is ~720x576, so this is plenty.
    /// Digital renders 16:9 at the same height.
    pub width: u32,
    pub height: u32,
    /// Analog effects: grain, scanlines, chroma smear, signal breakup.
    pub analog: bool,
    /// Equidistant fisheye lens like a whoop camera (false = rectilinear).
    pub fisheye: bool,
    /// Base grain strength.
    pub grain: f32,
    /// VTX output power in dBm (14 = 25 mW, 20 = 100 mW).
    pub vtx_power_dbm: f32,
    /// Extra loss per wall / big piece of furniture between you and the quad (dB).
    pub wall_loss_db: f32,
    /// "vsync" (smooth), "immediate" (lowest latency, tears) or "mailbox" (low latency, but on some
    /// drivers frames come out of order and the picture judders).
    pub present_mode: String,
    /// Frame-rate cap, 0 = uncapped.
    pub fps_cap: f32,
    /// Digital: render at this multiple of the window's pixels (supersampling keeps the wide lens
    /// sharp in the middle and smooth at the edges).
    pub digital_scale: f32,
    /// Digital: motion blur from the camera's shutter, like real HD footage.
    pub motion_blur: bool,
    /// FPS meter in the corner (F3 toggles it).
    pub show_fps: bool,
    /// Your sticks drawn at the bottom of the screen (O).
    pub stick_overlay: bool,
}

impl VideoConfig {
    /// The HD (16:9) picture: digital FPV or the GoPro.
    pub fn digital(&self) -> bool {
        self.system == "digital" || self.system == "gopro"
    }

    /// The onboard action camera's recording (see `GoproConfig`).
    pub fn gopro(&self) -> bool {
        self.system == "gopro"
    }

    /// Picture aspect ratio: 4:3 analog, 16:9 digital.
    pub fn aspect(&self) -> f32 {
        if self.digital() { 16.0 / 9.0 } else { 4.0 / 3.0 }
    }

    /// Size of the image the FPV camera renders into (digital follows the window instead, see
    /// `video::digital_resolution`; this is just its starting size).
    pub fn target_size(&self) -> (u32, u32) {
        if self.digital() { (1920, 1080) } else { (self.width.clamp(160, 3840), self.height.clamp(120, 2160)) }
    }
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            system: "analog".into(),
            width: 960,
            height: 720,
            analog: true,
            fisheye: true,
            grain: 0.05,
            vtx_power_dbm: 14.0,
            wall_loss_db: 10.0,
            present_mode: "vsync".into(),
            fps_cap: 0.0,
            digital_scale: 1.4,
            motion_blur: true,
            show_fps: false,
            stick_overlay: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct SoundConfig {
    pub enabled: bool,
    /// Master volume 0..1.
    pub volume: f32,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self { enabled: false, volume: 0.6 }
    }
}

/// Grid position of one OSD element on Betaflight's 30x16 (PAL) character grid.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct OsdPos {
    pub x: i32,
    pub y: i32,
    pub on: bool,
}

/// Betaflight-style OSD. Positions use the same 30 columns x 16 rows grid as the BF configurator.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct OsdConfig {
    pub craft_name: String,
    pub artificial_horizon: bool,
    pub horizon_sidebars: bool,
    pub crosshairs: bool,
    /// Pitch (deg) at which the artificial horizon reaches the edge of the sidebars (BF osd_ahi_max_pitch).
    pub ahi_max_pitch: f32,
    /// Show the post-flight statistics screen after disarming.
    pub stats: bool,
    /// Cell voltage warnings (V, under load).
    pub warn_voltage: f32,
    pub critical_voltage: f32,
    pub elements: std::collections::BTreeMap<String, OsdPos>,
}

impl Default for OsdConfig {
    fn default() -> Self {
        let el = |x, y, on| OsdPos { x, y, on };
        let elements = [
            ("craft_name", el(11, 1, true)),
            ("link_quality", el(1, 1, true)),
            ("rssi_dbm", el(1, 2, true)),
            ("on_time", el(21, 1, false)),
            ("fly_time", el(21, 1, true)),
            ("flight_mode", el(1, 11, true)),
            ("battery", el(1, 12, true)),
            ("current", el(1, 13, true)),
            ("mah_drawn", el(1, 14, true)),
            ("throttle", el(22, 14, true)),
            ("altitude", el(22, 13, true)),
            ("speed", el(22, 12, false)),
            ("ground_speed", el(1, 4, true)),
            ("air_speed", el(1, 5, true)),
            ("trip", el(1, 6, true)),
            ("wind", el(1, 7, true)),
            ("vario", el(22, 12, true)),
            ("home", el(11, 2, true)),
            ("heading", el(11, 3, true)),
            ("gate", el(21, 2, true)),
            ("lap_time", el(21, 3, true)),
            ("best_lap", el(20, 11, true)),
            ("warnings", el(0, 10, true)),
            ("help", el(0, 15, true)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        Self {
            craft_name: "METEOR75".into(),
            artificial_horizon: true,
            horizon_sidebars: true,
            crosshairs: true,
            ahi_max_pitch: 20.0,
            stats: true,
            warn_voltage: 3.4,
            critical_voltage: 3.2,
            elements,
        }
    }
}

/// One stick channel bound to a raw gamepad axis.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AxisBinding {
    /// Axis name: LeftStickX, LeftStickY, LeftZ, RightStickX, RightStickY, RightZ, or Other0..Other255.
    pub axis: String,
    pub invert: bool,
    /// Raw readings at stick extremes (the F1 radio setup measures them).
    pub min: f32,
    pub max: f32,
}

impl AxisBinding {
    fn new(axis: &str, invert: bool) -> Self {
        Self { axis: axis.into(), invert, min: -1.0, max: 1.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct InputConfig {
    pub throttle: AxisBinding,
    pub roll: AxisBinding,
    pub pitch: AxisBinding,
    pub yaw: AxisBinding,
    /// Arm switch axis (radio switches show up as axes). Leave empty to arm with a button / Space.
    pub arm_axis: String,
    pub arm_threshold: f32,
    /// Flip the arm switch direction (armed when the axis is BELOW -arm_threshold).
    pub arm_invert: bool,
    /// Turtle-mode (crash flip) switch axis. Leave empty to toggle with the T key.
    pub turtle_axis: String,
    pub turtle_threshold: f32,
    pub turtle_invert: bool,
    /// Flight-mode switch axis: above +mode_threshold = ANGLE, otherwise ACRO.
    /// Leave empty to toggle with the M key instead.
    pub mode_axis: String,
    pub mode_threshold: f32,
    /// ANGLE when the axis is BELOW -mode_threshold instead.
    pub mode_invert: bool,
    /// Gamepad button index that toggles arm (used when arm_axis is empty), -1 = none.
    pub arm_button: i32,
    pub reset_button: i32,
    /// Stick deadband applied to roll/pitch/yaw after calibration.
    pub deadband: f32,
}

impl Default for InputConfig {
    fn default() -> Self {
        // EdgeTX "USB Joystick" with an AETR model (CH1 roll, CH2 pitch, CH3 throttle,
        // CH4 yaw, CH5 arm), as gilrs reports it on Linux (Y axes come out sign-flipped).
        // Verified with a Radiomaster Pocket. Press F1 in the sim to check other radios.
        Self {
            throttle: AxisBinding::new("LeftZ", false),
            roll: AxisBinding::new("LeftStickX", false),
            pitch: AxisBinding::new("LeftStickY", true),
            yaw: AxisBinding::new("RightStickX", false),
            arm_axis: "RightStickY".into(),
            arm_threshold: 0.5,
            arm_invert: false,
            mode_axis: String::new(),
            turtle_axis: String::new(),
            turtle_threshold: 0.5,
            turtle_invert: false,
            mode_threshold: 0.5,
            mode_invert: false,
            arm_button: -1,
            reset_button: -1,
            deadband: 0.01,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            map: String::new(),
            drone: "meteor75".into(),
            ghost: true,
            infinite_battery: false,
            crash_damage: false,
            race_laps: 3,
            time_of_day: "map".into(),
            headlight: "auto".into(),
            leds: true,
            led_color: [0.1, 0.8, 1.0],
            wind: true,
            dvr_dir: "~/Videos/fpv/sim".into(),
            quad: QuadConfig::default(),
            rates: RatesConfig::default(),
            angle: AngleConfig::default(),
            camera: CameraConfig::default(),
            video: VideoConfig::default(),
            sound: SoundConfig::default(),
            osd: OsdConfig::default(),
            input: InputConfig::default(),
            gopro: GoproConfig::default(),
            build: Default::default(),
            multiplayer: Default::default(),
            head_tracking: Default::default(),
        }
    }
}

impl Config {
    pub fn load_or_create() -> Self {
        match std::fs::read_to_string(CONFIG_PATH) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(cfg) => {
                    // Add settings introduced since the file was written (user values are kept).
                    if let Ok(merged) = toml::to_string_pretty(&cfg) {
                        let have: toml::Table = toml::from_str(&text).unwrap_or_default();
                        let want: toml::Table = toml::from_str(&merged).unwrap_or_default();
                        if have != want {
                            let _ = std::fs::write(CONFIG_PATH, merged);
                            info!("added new settings to {CONFIG_PATH}");
                        }
                    }
                    cfg
                }
                Err(e) => {
                    error!("{CONFIG_PATH} is invalid, using defaults: {e}");
                    Self::default()
                }
            },
            Err(_) => {
                let cfg = Self::default();
                if let Ok(text) = toml::to_string_pretty(&cfg) {
                    let _ = std::fs::write(CONFIG_PATH, text);
                    info!("wrote default settings to {CONFIG_PATH}");
                }
                cfg
            }
        }
    }
}

impl RatesConfig {
    /// Stick (-1..1) → deg/s for axis i, using whichever rate type is configured.
    pub fn rate(&self, i: usize, stick: f32) -> f32 {
        if self.kind.eq_ignore_ascii_case("betaflight") {
            betaflight_rate(stick, self.rc_rate[i], self.super_rate[i], self.expo[i])
        } else {
            actual_rate(stick, self.center[i], self.max[i], self.expo[i])
        }
    }
}

/// Classic Betaflight rates (applyBetaflightRates).
pub fn betaflight_rate(stick: f32, rc_rate: f32, super_rate: f32, expo: f32) -> f32 {
    let a = stick.abs();
    let cmd = if expo > 0.0 { stick * a.powi(3) * expo + stick * (1.0 - expo) } else { stick };
    let rc = if rc_rate > 2.0 { rc_rate + 14.54 * (rc_rate - 2.0) } else { rc_rate };
    let mut rate = 200.0 * rc * cmd;
    if super_rate > 0.0 {
        rate /= (1.0 - a * super_rate).clamp(0.01, 1.0);
    }
    rate
}

/// Betaflight "Actual" rates: stick (-1..1) → deg/s.
pub fn actual_rate(stick: f32, center: f32, max: f32, expo: f32) -> f32 {
    let a = stick.abs();
    let curve = a * (stick.powi(5) * expo + stick * (1.0 - expo));
    let movement = (max - center).max(0.0);
    stick * center + movement * curve
}

/// Betaflight throttle curve.
pub fn throttle_curve(t: f32, mid: f32, expo: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let tmp = t - mid;
    let y = if tmp > 0.0 { 1.0 - mid } else if tmp < 0.0 { mid } else { 1.0 };
    let y = y.max(1e-4);
    mid + tmp * (1.0 - expo + expo * (tmp * tmp) / (y * y))
}
