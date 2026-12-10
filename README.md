# propwash

An FPV simulator written in Rust + Bevy 0.20. Pick a drone on the main menu: a Meteor75 Pro
tiny whoop on 1S, a 6S 5" freestyle quad, or an AtomRC Dolphin FPV plane, and it renders like analog goggles (the real Betaflight OSD font,
fisheye lens, grain, and video breakup behind walls) or, in digital mode, like HD goggles.

```
cargo run --release                       # fly
cargo run --release -- --import-bf diff.txt   # import rates/OSD from a Betaflight `diff all`
cargo run --release -- --sound-preview a.wav  # render 9 s of motor sound (idle, hover, punch, spin)
cargo run --release -- --map maps/garage.toml # fly a map without changing the config
cargo run --release -- --tour garage.mp4 --map maps/garage.toml   # render a fly-through video
cargo run --release -- --still 0,25,-80,180,-6 shot.png --map maps/coast.toml  # one frame from x,y,z,yaw,pitch
cargo run --release -- --map maps/hills.toml  # 20 km of Black Sea coast and hills (made for the plane)
cargo run --release -- --map maps/javakheti.toml  # sunset over a cloud deck on a volcanic plateau
```

## Main menu

The sim opens on a main menu (keyboard arrows + Enter, or the radio sticks):

- **Fly** loads the map and puts you on the spawn point. A loading screen covers the wait: the
  terrain is generated on a thread of its own, and the screen stays up until the ground around
  the launch has streamed in and the shaders have compiled, so the flight starts smooth.
  Switching maps from the settings in flight goes through it too.
- **Drone** picks the quad, shown turning on a turntable next to its spec sheet:
  - *BetaFPV Meteor75 Pro*: 1S 75 mm tiny whoop, 32 g, ducted props.
  - *5" Freestyle*: 6S, 2207 1950KV motors, 5.1" props, 650 g, about 10:1 thrust-to-weight. It
    hovers near 19% throttle and reaches about 120 km/h.
  - *AtomRC Dolphin*: 845 mm fixed wing on 4S Li-ion, pusher prop and V-tail. It flies on a real
    fixed-wing model (lift and drag with a stall, stability and damping derivatives, control
    surfaces, a prop that unloads with speed, gusty air) through an INAV-like flight controller:
    - *ANGLE*: the roll stick sets the bank (up to 55 deg) and the turn is coordinated for you;
      the pitch stick sets the climb angle, so centred sticks fly level at any speed.
    - *ACRO*: the sticks set roll / pitch / yaw rates, with turn assist.
    - *Hand launch*: the plane starts in your hand. Arm, push the throttle up past a third and it's
      thrown; launch mode holds a 15 deg climb with the wings level for 2.5 s (or until you move
      the sticks). After a landing, R puts it back in your hand.

    It cruises around 65 km/h on half throttle (4-5 A, 40+ minutes on 5000 mAh), tops out near
    120 km/h and glides at about 9:1. On the keyboard it starts in ANGLE.

  Picking a drone loads its physics into `[quad]`, plus its camera uptilt, OSD craft name and a
  typical VTX power (25 mW whoop, 500 mW 5", 1 W for the Dolphin's O4 Air Unit Pro).
- **Map** cycles the maps, with a description of each.
- **Video** switches between analog and digital HD.
- **Settings** opens the same settings menu as Esc in flight. In flight, Esc also has
  *Exit to main menu*.

A radio plugged in while the sim is running is picked up automatically.

## Controls

| | Radio | Keyboard |
|---|---|---|
| Throttle | left stick | W / S (X = cut) |
| Yaw | left stick | A / D |
| Pitch / roll | right stick | arrow keys |
| Arm | arm switch (`arm_axis`) | Space |
| Angle / acro | `mode_axis` switch | M |
| Turtle (crash flip) | `turtle_axis` switch | T |
| Reset (new battery) | `reset_button` | R |

Other keys:

| Key | Action |
|---|---|
| Esc / Tab | Settings menu (pauses the sim) |
| C | Line-of-sight view |
| N | Motor sound on/off (off by default) |
| F1 | Radio setup (live raw axes) |
| F9 | DVR recording on/off |
| F3 | FPS meter (average FPS, frame time and the slowest recent frame) |
| Ctrl+Q | Quit |

## What's simulated

- **Flight model, at 500 Hz:**
  - Four motors, each with its own spin-up lag, in an X layout.
  - A rate PID controller and a Betaflight-style mixer with airmode.
  - Real torque and inertia: yaw authority is weak on punch-outs, and flips slow down at full
    throttle.
  - Battery sag, duct inflow, ground effect, per-axis drag. *Infinite battery* in the Esc menu
    (`infinite_battery = true`) keeps the pack full: it still sags on a punch but never runs
    down.
- **Propwash:** turbulence when you descend into your own prop wash, plus thrust loss in
  vortex-ring conditions.
- **Angle mode:** self-levelling like Betaflight ANGLE. **Turtle mode:** arm upside down with
  the turtle switch on, push a stick to flip over, and the quad disarms once upright. Arming is
  refused past `small_angle`, just like Betaflight.
- **Video:**
  - The camera renders at analog resolution (960×720 by default), then gets an equidistant
    fisheye lens, chroma smear, grain and scanlines.
  - Signal breakup comes from a 5.8 GHz link model (VTX power, distance, walls): line jitter,
    tearing, colour loss, snow, dropped frames.
  - **Digital mode** (`[video] system = "digital"`, or *Video system* in the Esc menu) is like a
    DJI O4 / Walksnail feed: a clean 16:9 HD picture with Betaflight's 53×20 HD OSD canvas.
    It stays perfect until the link gets weak, then the bitrate drops (softer picture), blocks
    appear, the picture stutters, and it freezes on the last frame when the link is lost.
  - **GoPro mode** (`system = "gopro"`, or *Video* in the main menu) is the footage an action
    camera on the quad would record: no OSD, no radio link troubles, the GoPro Wide (or Linear)
    lens, HyperSmooth-like stabilisation (optionally horizon lock), a 180° shutter's motion
    blur, and everything rendered at its best: supersampled with MSAA, terrain, trees and towns
    in full detail further out, a big shadow map reaching twice as far, clouds marched at full
    resolution. It's heavy; every knob is in `[gopro]` (see below) to turn down.
- **Betaflight OSD:**
  - Drawn like a MAX7456 chip: a 30×16 grid of glyphs from the official Betaflight font,
    composited into the video so it tears along with the picture.
  - Betaflight's own artificial-horizon algorithm.
  - Warnings (ARMED, LOW BATTERY, LAND NOW, THROTTLE, ANGLE, CRASH FLIP) and the post-flight
    stats screen.
  - Altitude above the launch point and, with GPS (the plane, or any outdoor map), INAV-style
    nav data: ground speed (GS), airspeed (AS, plane only), vertical speed, distance home with
    an arrow pointing to it, heading, and trip distance. The stats screen adds max distance and
    trip, and on maps with wind, the wind's speed with an arrow for where it blows. Each is an
    OSD element (`ground_speed`, `air_speed`, `vario`, `home`, `heading`, `trip`, `wind`) you
    can move or hide in `[osd.elements]`.
- **Wind, thermals and ridge lift** (outdoor maps):
  - Wind that grows with height above the ground, with gusts that get stronger in wind, around
    thermals and in the lee of hills.
  - Thermals under the cumulus clouds you can see. The lift is worked out from the same cloud
    shapes the renderer draws, leaning upwind lower down (the way a real thermal drifts), with
    sinking air between the clouds. Without cumulus there are "blue" thermals: invisible
    columns that drift, grow and die, so you find them by watching the vario. Thermals follow
    the sun (gone at sunset) and stay weak over the sea.
  - Ridge lift where the wind meets a slope, and sink in the lee.
  - The Dolphin can soar: circle in a strong thermal with the motor off and it climbs. Ground
    speed and airspeed differ with the wind, and launching into the wind gets you flying
    sooner. Quads drift in the wind too.
  - *Wind and thermals* in the Esc menu (`wind = false`) turns all of it off for dead-calm air.
- **Radio link:** RSSI and LQ from the same distance-and-walls model.
- **Motor sound:** synthesized live from each motor's RPM. Each motor has a 3-blade buzz and a
  6-pole-pair motor whine, with flight-controller RPM jitter that makes the warble. On top of
  that: duct whoosh, Doppler, and muffling with distance and walls.
- **Lighting:** baked at startup by ray-tracing lamps or the sun, hard shadows and ambient
  occlusion (0.3 to 2.6 s depending on the map). The outdoor Ocean Shore map instead uses a
  physically based sky with distance haze, a real-time sun with cascaded shadows, and sky
  lighting.
- **Gates and laps:**
  - A gate course with lap timing.
  - A ghost of your best lap, saved per map in `ghosts/`.
  - DVR recordings via ffmpeg, saved to `dvr_dir` (default `~/Videos/fpv/sim`).

## Radio setup

1. Plug the radio in over USB and choose **USB Joystick (HID)**.
2. Press **F1** in the sim and move each stick and switch to see its axis.
3. Edit `[input]` in `fpv-sim.toml`: for each channel set the axis name, `invert`, and `min`/`max`.
   Also set `arm_axis`, `mode_axis` and `turtle_axis`.

The defaults match a Radiomaster Pocket running EdgeTX with an AETR model, arm on CH5.

## Settings

All settings live in `fpv-sim.toml` (created on first run). The file is **hot-reloaded** while
you fly, and the in-game menu (Esc) edits and saves the same values. When new settings are added
in a later version, they get merged into your existing file automatically.

| Section | What's in it |
|---|---|
| `map` | Map file to fly, e.g. `"maps/garage.toml"` (`""` is the built-in house) |
| `infinite_battery`, `wind` | A pack that never runs down (off); moving air outdoors (on) |
| `[quad]` | Mass, thrust, motor lag, inertia, PID gains, drag, battery, propwash, `small_angle`, turtle power |
| `[rates]` | `kind = "actual"` (center/max/expo) or `"betaflight"` (rc_rate/super_rate/expo); throttle mid, expo and limit |
| `[angle]` | Tilt limit, levelling strength, start in angle mode |
| `[camera]` | Uptilt and horizontal FOV |
| `[video]` | `system` (`"analog"`, `"digital"` or `"gopro"`), render resolution, analog effects, fisheye, grain, VTX power, wall loss, `present_mode` (vsync by default, immediate, or mailbox: lower latency but it judders on some drivers), `fps_cap` |
| `[gopro]` | GoPro mode quality: `render_scale` (1.5 × the window's pixels), `fov` (118) and `lens` (`"wide"`/`"linear"`), `stabilize`, `horizon_lock`, `motion_blur`, `msaa` (4), `detail` (1.6: how far full terrain/tree detail reaches), `shadow_map` (8192) and `shadow_distance` (2 × the map's), `clouds_full_res` and `cloud_steps` (320), `cloud_interleave` (march a quarter of the cloud pixels each frame and rebuild the rest from the last frames: on), `osd` (off) |
| `[sound]` | On/off (`enabled`, default off) and volume |
| `[osd]` | Craft name, element positions on BF's 30×16 grid (spread over the 53×20 HD grid in digital mode), horizon, sidebars, crosshairs, stats, voltage warnings |

### Importing from Betaflight

In the Betaflight configurator CLI, run `diff all` and save the output to a file. Then run:

```
fpv-sim --import-bf that-file.txt
```

It imports from the active rate profile:
- Rates (Actual or Betaflight type)
- Throttle mid, expo and limit
- Craft name
- `small_angle` and the angle limit
- OSD element positions and visibility

## Maps

Eleven maps come with it (pick one in the Esc menu):

| Map | |
|---|---|
| House (built in) | Living room and kitchen, 7 gates |
| Kids' Room | Small bedroom whoop track: under the bed, a cardboard tunnel, over the wardrobe |
| Garage | Under the car (22 cm), under the workbench, over a hanging kayak |
| Office | Two under-desk runs in a line, a meeting-room door and interior window |
| Bando Warehouse | 30 × 20 m: open racking bays, mezzanine with open stairs, scaffold tower, containers |
| Backyard | Outdoor with sun and sky: trampoline, swing set, a shed to fly straight through |
| Ocean Shore | A sandy bay with a pier, sea stacks, dunes and a snow-capped mountain range behind: real sky, sun shadows and an ocean with waves and surf |
| Black Sea Hills | 20 km of coast for the plane: pebble beach, town, forested foothills with villages, river valleys, a motorway on viaducts |
| Kobuleti Beach | A long pebble beach and a flat calm sea; a resort sea front with a stepped seawall, a promenade under stone pines, hotel towers and cranes; cirrus overhead |
| Cumulus Hills | Volumetric cumulus over the foothills and a cloud bank on the mountain ridge to fly into and over |
| Javakheti Sunset | A volcanic plateau with a lake: climb through a stratocumulus deck and surf its golden tops as the sun goes down |

Maps are TOML files in `maps/`. They're made of boxes (optionally rotated, for ramps and
leaning planks) and cylinders, with 13 procedural textures, lamps or a sun, and square, round
and dive gates. A map can also have procedural terrain (a coastline with mountains, or a
volcanic plateau with a lake), an ocean, volumetric clouds and a physically based sky. Saving a map file while the sim is running rebuilds it in about a second.
The full format is in [`maps/README.md`](maps/README.md).

**Tour videos:** `--tour out.mp4` renders a smooth fly-through of the map's course and exits:
take-off from the spawn point, one lap through every gate, stopping just past the first gate. Frames
are rendered at a fixed time step and piped to ffmpeg, so the video is smooth however slowly
your GPU renders. Options: `--size 1920x1080`, `--fps 60`, `--fov 62` (vertical degrees),
`--speed 3` (top speed in m/s; by default it's picked from the course length, giving 25–40 s).
The camera path is pushed clear of walls and furniture automatically, and `cargo test` checks
that no tour touches anything. Where the automatic path can't find its way around something,
add `via` points to a gate (see the map format).

## Code map

| File | What it does |
|---|---|
| `src/quad.rs` | Flight model, PID, mixer, turtle mode, collisions, lap timing |
| `src/world.rs` | Map format and loading, merged meshes, gates, procedural textures |
| `src/geom.rs` | Shapes (rotated boxes, cylinders): collision, ray tests, faces |
| `src/bake.rs` | Lightmap ray tracer (lamps, sun, ambient occlusion) |
| `src/video.rs` + `src/shaders/analog.wgsl` | Low-res render target, fisheye, analog effects, FPS cap |
| `src/osd.rs` | MAX7456-style Betaflight OSD, radio/video link model, flight stats |
| `src/sound.rs` | Procedural motor sound |
| `src/replay.rs` | Best-lap ghost, DVR recording |
| `src/tour.rs` | `--tour` fly-through videos and `--still` renders: path planning and frame capture |
| `src/terrain.rs` | Procedural coastline terrain, ocean material, sky/atmosphere setup |
| `src/shaders/water.wesl` | Ocean surface: waves, depth colour, caustics, surf foam |
| `src/settings.rs` | Hot reload, in-game menu |
| `src/bfimport.rs` | Betaflight `diff` import |
| `src/input.rs` | Radio, gamepad and keyboard input |
| `src/hud.rs` | FPV / line-of-sight camera, calibration screen |
| `src/config.rs` | Settings and the Betaflight rate formulas |

| `src/clouds.rs` + `src/shaders/clouds*.wesl` | Volumetric clouds: weather map, ray march, temporal resolve, cloud shadows |
| `src/air.rs` | Wind, gusts, thermals (under the cumulus, or blue) and ridge lift |
| `src/blur.rs` + `src/shaders/blur.wesl` | Camera motion blur from depth and the last camera pose (no prepass) |
| `src/loading.rs` | Loading screen: the map on a thread, then waiting for streaming and shaders |
| `src/hills.rs` / `src/hills_render.rs` | Hills and plateau terrain: landform, erosion, rivers, roads, towns, resort, streaming |
| `src/quality.rs` | Render quality (what GoPro mode turns up) |
| `src/bench.rs` | `--bench` performance benchmark and regression check |

## Benchmark

`scripts/bench.sh` flies every map along a fixed path through the real FPV pipeline (video
effects, OSD, clouds, terrain streaming) with vsync off at a fixed picture size, and records
every frame's time: average, median, 95th/99th percentile, worst, and the share of frames
slower than 60 and 30 fps. Race maps fly their gate course; outdoor maps fly a figure of eight
from the launch up to a kilometre above the ground. Each map is measured twice and the best
run kept (background load only makes things slower).

```sh
scripts/bench.sh --save                 # measure and keep it as the baseline
scripts/bench.sh                        # after a change: compare with the baseline
VIDEO=gopro scripts/bench.sh            # GoPro (or analog) instead of digital
scripts/bench.sh --maps maps/cumulus.toml,maps/kobuleti.toml --tolerance 5
```

It exits with code 2 if a map got slower than the baseline (median or 95th percentile more
than 10% slower, 99th more than 15%, beyond a little noise) or is unplayable (95th percentile
frame over 25 ms; `--max-p95` changes that), and with code 3 if a map failed to run (then
`--save` keeps the old baseline). Results go to `bench/latest-<video>.toml`, next to
the baseline `bench/baseline-<video>.toml`. The benchmark uses the built-in default settings
(with the Dolphin), not your `fpv-sim.toml`, so runs stay comparable; `--user-config` measures
your own setup. Baselines belong to one machine: the report notes the GPU and resolution, and
warns when they differ. Directly: `fpv-sim --bench out.toml [--maps ...] [--seconds 25]
[--repeat 2] [--video digital] [--size 1920x1080] [--baseline base.toml]`.

To keep the benchmark window out of the way, `PROPWASH_WM_CLASS=propwash-test` gives it its own
X11 window class (otherwise `fpv-sim`) for a window manager rule to act on; in i3:
`assign [class="^propwash-test$"] → workspace number 42` and `no_focus [class="^propwash-test$"]`.
Compare like with like, though: on a hidden workspace the window is unmapped and presenting
costs more (here ~1.5-3 ms a frame on the light maps), and tiled next to another window under a
compositor the frame rate can get held to the monitor's 60 Hz. The saved baseline was measured
on a hidden workspace.

For a quick look while flying, `FPV_FPS=1` logs frame time and FPS once a second (F3 shows it
on screen).

Finding where the time goes:

- `--gpu` times every render pass on the GPU (timestamp queries) and lists, per map, what each
  costs per frame (a pass that only runs every few frames is averaged over all of them). The
  shadow passes aren't timed by Bevy: measure them by switching shadows off (below).
- `PROPWASH_QUALITY=key=value,...` overrides the render quality to see what a feature costs:
  `cascades` (0 = no sun shadows), `shadow_map`, `shadow_distance`, `detail`, `cloud_steps`,
  `clouds_full_res`, `cloud_interleave`, and for shadows only `tree_shadows=0`,
  `terrain_shadows=0` and `shadow_filter=0` (hardware 2x2 instead of Gaussian).
- `PROPWASH_BENCH_FRAMES=frames.csv` writes every measured frame's time, to line spikes up
  with the path or spot a pattern (a spike every Nth frame is work done every Nth frame).
- The release build keeps its symbol table, so `perf record -- fpv-sim --bench ...` names the
  functions.

The GPU is usually what limits a frame here (on the outdoor maps it's busy ~90% of the time),
so check GPU numbers before CPU ones. Things that turned out to matter: work done every few
frames shows up as spikes (spread it over the frames instead), long jobs on Bevy's async
compute pool hold up shader compilation (one worker on a 4-core CPU: use a thread of your
own), and merged meshes should be tiled small enough that a shadow cascade only draws what's
in it.

The OSD font (`assets/betaflight.mcm`) comes from
[betaflight-configurator](https://github.com/betaflight/betaflight-configurator) (GPL-3.0).

## License

GPL-3.0-or-later (see `LICENSE`), matching the bundled Betaflight OSD font.
