//! Time of day and the quad's own lights.
//!
//! `time_of_day` ("map", "morning", "noon", "evening", "night") moves the sun before a map is
//! built (so baked maps bake it in, and the physically lit ones get the sun and exposure). At
//! night outdoors there's a faint blue moon; indoors the lamps go out but for a faint glow, so it's down
//! to the quad's headlight and LEDs.
//!
//! The headlight is a spotlight along the FPV camera (on at night by default); the LEDs are a
//! glowing ring under the quad that lights up what's near it.

use crate::config::Config;
use crate::quad::QuadState;
use crate::world::MapFile;
use bevy::prelude::*;

/// Physically lit maps at night: the moon against the sun, and how many stops the camera opens.
const NIGHT_PHYSICAL: f32 = 0.003;
const NIGHT_STOPS: f32 = 4.3;

pub const TIMES: [&str; 5] = ["map", "morning", "noon", "evening", "night"];

/// Change the map's light for the time of day (before it's built).
pub fn apply(map: &mut MapFile, tod: &str) {
    if tod == "map" || !TIMES.contains(&tod) {
        return;
    }
    let physical = map.atmosphere.is_some();
    let outdoor = map.sky.is_some() || map.sun.is_some() || physical;
    if !outdoor {
        // indoors only night changes anything: the lamps are off (even a dimmed one burns a hot
        // spot on the ceiling next to it), with a little light from outside
        if tod == "night" {
            map.light.clear();
            // lamp tubes and screens dim with them
            for m in map.materials.values_mut() {
                m.emissive = m.emissive.map(|c| c * 0.002);
            }
            map.ambient *= 0.04;
        }
        return;
    }
    let Some(sun) = map.sun.as_mut() else { return };
    sun.descend = 0.0;
    // (elevation, azimuth, colour, how much of the map's sunlight, ambient, sky)
    let (el, az, color, light, ambient, sky): (f32, f32, [f32; 3], f32, f32, [f32; 3]) = match tod {
        "morning" => (12.0, 100.0, [1.0, 0.8, 0.6], 0.75, 0.75, [0.72, 0.72, 0.78]),
        "noon" => (68.0, 180.0, [1.0, 0.97, 0.92], 1.0, 1.0, [0.52, 0.7, 0.95]),
        "evening" => (6.0, 265.0, [1.0, 0.62, 0.36], 0.55, 0.6, [0.85, 0.58, 0.42]),
        // the moon: high, faint and blue
        _ => (40.0, sun.azimuth, [0.55, 0.65, 1.0], 0.12, 0.25, [0.03, 0.045, 0.09]),
    };
    sun.azimuth = az;
    if physical {
        // the atmosphere colours and dims the sun itself. At night a faint blue moon stands in
        // for it (a sun just under the horizon would still light every far slope facing it) and
        // the camera opens up a little
        let a = map.atmosphere.as_mut().unwrap();
        match tod {
            "night" => {
                sun.elevation = el;
                sun.color = color;
                sun.illuminance *= NIGHT_PHYSICAL;
                a.exposure -= NIGHT_STOPS;
                a.auto_exposure = 0.0;
            }
            "morning" | "evening" => {
                sun.elevation = el;
                a.exposure -= 1.0;
            }
            _ => sun.elevation = el,
        }
    } else {
        sun.elevation = el;
        sun.color = color;
        sun.illuminance *= light;
        map.ambient *= ambient;
        if tod == "night" {
            map.ambient_color = [0.5, 0.6, 1.0];
        }
        map.sky = Some(sky);
    }
}

#[derive(Component)]
struct Headlight;
#[derive(Component)]
struct Leds;

pub struct DaylightPlugin;

impl Plugin for DaylightPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, quad_lights.after(crate::hud::update_camera).run_if(in_state(crate::menu::AppState::Flying)))
            .add_systems(OnExit(crate::menu::AppState::Flying), despawn_lights);
    }
}

fn despawn_lights(mut commands: Commands, q: Query<Entity, Or<(With<Headlight>, With<Leds>)>>) {
    for e in &q {
        commands.entity(e).despawn();
    }
}

/// How bright the quad's lights are in this map's light units (the baked maps use their own
/// scale; the physically lit ones real lux, metered for the dark).
fn light_scale(outdoor: &crate::terrain::Outdoor) -> f32 {
    // (metered for the night exposure: the lights are what you see by then)
    if outdoor.atmosphere.is_some() { 0.4 * 2f32.powf(6.0 - NIGHT_STOPS) } else { 1.0 }
}

#[allow(clippy::too_many_arguments)]
fn quad_lights(
    mut commands: Commands,
    cfg: Res<Config>,
    q: Res<QuadState>,
    outdoor: Res<crate::terrain::Outdoor>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut head: Query<(&mut Transform, &mut SpotLight, &mut Visibility), (With<Headlight>, Without<Leds>)>,
    mut leds: Query<(&mut Transform, &mut PointLight, &mut Visibility, &MeshMaterial3d<StandardMaterial>), (With<Leds>, Without<Headlight>)>,
) {
    // bigger quads carry bigger lights
    let size = ((cfg.quad.arm_length - 0.0265) / (0.078 - 0.0265)).clamp(0.0, 1.5);
    let scale = light_scale(&outdoor);
    let night = cfg.time_of_day == "night";
    let head_on = match cfg.headlight.as_str() {
        "on" => true,
        "off" => false,
        _ => night,
    };
    let plane = cfg.quad.wing.is_some();
    let tilt = Quat::from_rotation_x(cfg.camera.uptilt.to_radians());
    let cam = q.pos + q.rot * Vec3::from(cfg.quad.camera_offset);
    if head.is_empty() {
        commands.spawn((
            Headlight,
            SpotLight { shadow_maps_enabled: true, inner_angle: 0.35, outer_angle: 0.62, ..default() },
            Transform::default(),
            Visibility::Hidden,
        ));
    }
    if let Ok((mut t, mut light, mut vis)) = head.single_mut() {
        *t = Transform::from_translation(cam).with_rotation(q.rot * tilt);
        light.intensity = 150_000.0 * scale * (0.4 + 0.6 * size) * if plane { 3.0 } else { 1.0 };
        light.range = 15.0 + 25.0 * size + if plane { 60.0 } else { 0.0 };
        let want = if head_on { Visibility::Inherited } else { Visibility::Hidden };
        if *vis != want {
            *vis = want;
        }
    }
    let c = cfg.led_color;
    let color = Color::srgb(c[0], c[1], c[2]);
    if leds.is_empty() {
        let mat = mats.add(StandardMaterial { base_color: Color::BLACK, emissive: LinearRgba::rgb(c[0], c[1], c[2]) * 40.0, unlit: true, ..default() });
        commands.spawn((
            Leds,
            PointLight { shadow_maps_enabled: false, radius: 0.02, ..default() },
            Mesh3d(meshes.add(Torus::new(0.9, 1.0))),
            MeshMaterial3d(mat),
            bevy::light::NotShadowCaster,
            Transform::default(),
            Visibility::Hidden,
        ));
    }
    if let Ok((mut t, mut light, mut vis, mat)) = leds.single_mut() {
        // a ring around the frame, just under it
        let r = cfg.quad.arm_length * 1.2;
        *t = Transform::from_translation(q.pos + q.rot * Vec3::new(0.0, -0.012 - r * 0.15, 0.0)).with_rotation(q.rot).with_scale(Vec3::new(r, r * 0.6, r));
        light.color = color;
        // (in daylight they barely light anything around them)
        light.intensity = 6_000.0 * scale * (0.4 + 0.6 * size) * if night { 1.0 } else { 0.08 };
        light.range = 1.5 + 3.0 * size;
        if let Some(mut m) = mats.get_mut(&mat.0) {
            let e = LinearRgba::rgb(c[0], c[1], c[2]) * 40.0;
            if m.emissive != e {
                m.emissive = e;
            }
        }
        let want = if cfg.leds && !plane { Visibility::Inherited } else { Visibility::Hidden };
        if *vis != want {
            *vis = want;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_dims_every_kind_of_map() {
        // indoors: the lamps go out
        let mut house = crate::world::load_map("maps/house.toml");
        assert!(!house.light.is_empty());
        apply(&mut house, "night");
        assert!(house.light.is_empty());
        // a baked outdoor map: a faint blue moon and a dark sky
        let mut yard = crate::world::load_map("maps/backyard.toml");
        let sun = yard.sun.as_ref().unwrap().illuminance;
        apply(&mut yard, "night");
        let moon = yard.sun.as_ref().unwrap();
        assert!(moon.illuminance < sun * 0.05 && moon.color[2] > moon.color[0]);
        assert!(yard.sky.unwrap()[2] < 0.1);
        // a physically lit one: the sun is down and the camera opens up
        let mut hills = crate::world::parse_map_file("maps/hills.toml").unwrap();
        let ev = hills.atmosphere.as_ref().unwrap().exposure;
        apply(&mut hills, "night");
        assert!(hills.sun.as_ref().unwrap().illuminance < 1000.0);
        assert!(hills.atmosphere.as_ref().unwrap().exposure < ev - 4.0);
        // the evening: low in the west
        let mut yard = crate::world::load_map("maps/backyard.toml");
        apply(&mut yard, "evening");
        let s = yard.sun.unwrap();
        assert!(s.elevation < 10.0 && s.azimuth > 240.0);
        // "map" leaves it alone
        let mut yard2 = crate::world::load_map("maps/backyard.toml");
        apply(&mut yard2, "map");
        assert_eq!(yard2.sun.unwrap().elevation, crate::world::load_map("maps/backyard.toml").sun.unwrap().elevation);
    }
}
