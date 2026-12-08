# propwash

A tiny-whoop FPV simulator written in Rust + Bevy 0.20. Out of the box it's tuned to fly like a
Meteor75 Pro on a 1S pack, and it renders like analog goggles: the real Betaflight OSD font,
fisheye lens, grain, and video breakup behind walls.

```
cargo run --release                       # fly
cargo run --release -- --import-bf diff.txt   # import rates/OSD from a Betaflight `diff all`
cargo run --release -- --sound-preview a.wav  # render 9 s of motor sound (idle, hover, punch, spin)
```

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
| Ctrl+Q | Quit |

## What's simulated

- **Flight model, at 500 Hz:**
  - Four motors, each with its own spin-up lag, in an X layout.
  - A rate PID controller and a Betaflight-style mixer with airmode.
  - Real torque and inertia: yaw authority is weak on punch-outs, and flips slow down at full
    throttle.
  - Battery sag, duct inflow, ground effect, per-axis drag.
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
- **Betaflight OSD:**
  - Drawn like a MAX7456 chip: a 30×16 grid of glyphs from the official Betaflight font,
    composited into the video so it tears along with the picture.
  - Betaflight's own artificial-horizon algorithm.
  - Warnings (ARMED, LOW BATTERY, LAND NOW, THROTTLE, ANGLE, CRASH FLIP) and the post-flight
    stats screen.
- **Radio link:** RSSI and LQ from the same distance-and-walls model.
- **Motor sound:** synthesized live from each motor's RPM. Each motor has a 3-blade buzz and a
  6-pole-pair motor whine, with flight-controller RPM jitter that makes the warble. On top of
  that: duct whoosh, Doppler, and muffling with distance and walls.
- **Lighting:** baked at startup by ray-tracing direct light, hard shadows and ambient
  occlusion (about 0.2 s), so there are no real-time shadow maps.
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
| `map` | Map file to fly (`""` is the built-in house) |
| `[quad]` | Mass, thrust, motor lag, inertia, PID gains, drag, battery, propwash, `small_angle`, turtle power |
| `[rates]` | `kind = "actual"` (center/max/expo) or `"betaflight"` (rc_rate/super_rate/expo); throttle mid, expo and limit |
| `[angle]` | Tilt limit, levelling strength, start in angle mode |
| `[camera]` | Uptilt and horizontal FOV |
| `[video]` | Render resolution, analog effects, fisheye, grain, VTX power, wall loss, `present_mode` (mailbox, immediate or vsync), `fps_cap` |
| `[sound]` | On/off (`enabled`, default off) and volume |
| `[osd]` | Craft name, element positions on BF's 30×16 grid, horizon, sidebars, crosshairs, stats, voltage warnings |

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

Maps are TOML files made of boxes; `maps/house.toml` is the built-in one. Each map defines:
- Materials (wood, plaster or checker texture, or a flat color)
- Lights
- Boxes, each with min/max corners and a material
- A gate course
- The spawn point and where the pilot stands

Put new maps in `maps/` and pick them in the menu or with `map = "maps/yours.toml"`.

## Code map

| File | What it does |
|---|---|
| `src/quad.rs` | Flight model, PID, mixer, turtle mode, collisions, lap timing |
| `src/world.rs` | Map loading, merged meshes, gates, procedural textures |
| `src/bake.rs` | Lightmap ray tracer |
| `src/video.rs` + `src/shaders/analog.wgsl` | Low-res render target, fisheye, analog effects, FPS cap |
| `src/osd.rs` | MAX7456-style Betaflight OSD, radio/video link model, flight stats |
| `src/sound.rs` | Procedural motor sound |
| `src/replay.rs` | Best-lap ghost, DVR recording |
| `src/settings.rs` | Hot reload, in-game menu |
| `src/bfimport.rs` | Betaflight `diff` import |
| `src/input.rs` | Radio, gamepad and keyboard input |
| `src/hud.rs` | FPV / line-of-sight camera, calibration screen |
| `src/config.rs` | Settings and the Betaflight rate formulas |

Performance check: run with `FPV_FPS=1` to log frame time and FPS once a second.

The OSD font (`assets/betaflight.mcm`) comes from
[betaflight-configurator](https://github.com/betaflight/betaflight-configurator) (GPL-3.0).

## License

GPL-3.0-or-later (see `LICENSE`), matching the bundled Betaflight OSD font.
