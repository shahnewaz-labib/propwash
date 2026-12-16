# propwash

An FPV simulator in Rust + Bevy 0.20. Fly a Meteor75 Pro tiny whoop, a 6S 5" freestyle quad, or
one of three FPV planes (an AtomRC Dolphin, an AR Wing Pro flying wing, a 1.5 m motor glider), through analog goggles (real Betaflight OSD font, fisheye, breakup),
a digital HD feed, or a clean GoPro-style camera.

![The Dolphin banking over Cumulus Hills, from the tail camera](docs/shots/dolphin-tail.jpg)

```sh
cargo run --release                             # fly
cargo run --release -- --map maps/garage.toml   # fly a map without changing the config
cargo run --release -- --import-bf diff.txt     # rates/OSD from a Betaflight `diff all`
cargo run --release -- --tour out.mp4 --map maps/garage.toml   # render a fly-through video
cargo run --release -- --fly --screenshot a.png --after 5       # skip the menu; save the screen
cargo run --release -- --fly --screenshot a.png --after 9 --keys "0.5:Space 0.7:W+3 2.5:Down+5"
                                                # ...with scripted keys (at seconds, +held for)
```

| | |
|---|---|
| ![Main menu](docs/shots/menu.jpg) | ![Instant replay, chase camera](docs/shots/replay.jpg) |
| Main menu, with a live preview of the craft | Instant replay from the chase camera |
| ![Analog goggles, 5" in the warehouse](docs/shots/fs-fpv.jpg) | ![Meteor75 in the kids' room](docs/shots/whoop-fpv.jpg) |
| Analog goggles: a 5" diving into the warehouse bando | Meteor75 whoop racing the kids' room course |
| ![Glider over the Kobuleti coast](docs/shots/glider-tail.jpg) | ![Dolphin FPV, analog](docs/shots/dolphin-fpv.jpg) |
| 1.5 m glider turning over the Kobuleti coast | The Dolphin's own FPV camera with a Betaflight-style OSD |
| ![Settings over the tail cam](docs/shots/settings.jpg) | |
| In-flight settings (Esc): rates, video, OSD and more, live | |

## Controls

| | Radio | Keyboard |
|---|---|---|
| Throttle / yaw | left stick | W S / A D (X = cut) |
| Pitch / roll | right stick | arrow keys |
| Arm | `arm_axis` | Space |
| Angle / acro | `mode_axis` | M |
| Turtle | `turtle_axis` | T |
| Back to launch | hold `reset_button` | R |
| Respawn a moment back | tap `reset_button` | Backspace |

Esc/Tab: settings (pauses) · V: instant replay · O: stick overlay · C: view (FPV, tail cam on planes, line of sight) ·
N: sound · F1: radio setup · F3: FPS · F9: DVR · Ctrl+Q: quit.

**Instant replay (V):** the last two minutes, from 10 s back, through the FPV camera (OSD and
all) or a chase (2), orbit (3) or pilot's-eye (4) camera. Space pauses, Left/Right seek,
Up/Down change speed, S saves it to `replays/`; `--replay <file>` plays a saved one. F9 records
what's on screen.

**Radio:** plug it in as a USB joystick (picked up while running), press F1 and then Enter: a
wizard asks you to move each stick and flip each switch, and maps the radio for you. The
defaults fit a Radiomaster Pocket (EdgeTX, AETR, arm on CH5).

## What's simulated

- 500 Hz flight model: four motors with spin-up lag, rate PID and an airmode mixer, real
  torque and inertia, battery sag, ground effect, propwash. Angle mode and turtle mode work
  like Betaflight's.
- The planes fly a real fixed-wing model through an INAV-like controller (ANGLE, ACRO,
  hand launch) and can soar in thermals. Their ailerons, elevons, ruddervators, elevator and
  rudder move with the servo outputs: watch them from the tail cam (C, or `--view tail`).
- Outdoors: wind that grows with height, gusts, thermals under the visible cumulus, ridge lift.
- Video link from VTX power, distance and walls: analog breakup, or digital bitrate drops and
  freezes. Betaflight OSD with warnings, stats and INAV-style GPS data.
- Motor sound synthesized from each motor's RPM.
- Gate courses with lap timing, a best-lap ghost, and DVR recording via ffmpeg.

## Multiplayer (LAN)

One pilot sets *Multiplayer* to `host` in the Esc menu, the others to `join`: they find the host
on the LAN (or set `[multiplayer] address = "192.168.1.20:7777"`). Everyone sees the other quads
with name tags (`name`, default your user name) and a leaderboard of laps and best laps; joining
pilots fly the host's map. It's UDP on port 7777 (`port`).

## Head tracking

Turn *Head tracking* on in the Esc menu and point opentrack's **UDP over network** output at
`127.0.0.1:4242` (webcam face tracking, an IR clip, a phone app, a headset's tracker): the FPV
camera turns with your head like a camera on a pan-tilt gimbal, and in line-of-sight view you
look around. Home re-centres it; `[head_tracking]` has `scale`, `invert_yaw` and `invert_pitch`.

## Training

Main menu → Training: seven lessons on an open field, each checked as you fly: hover in a ball
for 10 s, yaw a full circle each way, fly a box of markers, a gate out and back, a figure eight
round two poles, a flip, and a landing on a pad. Passed lessons and best times are kept;
`--lesson <n>` starts one directly.

## Settings

Everything is in `fpv-sim.toml` (created on first run, hot-reloaded, and edited by the Esc
menu). Handy ones:

- `infinite_battery = true`: the pack never runs down (it still sags on a punch).
- `wind = false`: dead-calm air, with no wind, gusts or thermals.
- `crash_damage = true`: hard hits chip or break props (ducts take more).
- `time_of_day`: `"map"`, `"morning"`, `"noon"`, `"evening"` or `"night"` (a faint moon outside,
  the lamps off inside). `headlight = "auto"` (on at night), `leds` and `led_color` light the
  quad.
- `race_laps = 3`: on maps with gates, arm on the launch for a 3-2-1-GO race. Split times
  against your best lap show at every gate; records go to `records/`. 0 = just practice.
- `[rates]`, `[angle]`, `[camera]`: rates, tilt limit, uptilt and FOV.
- `[video] system`: `"analog"`, `"digital"` or `"gopro"`. GoPro quality knobs are in `[gopro]`.
- `[quad]`: the physics. Picking a drone in the menu loads its preset.
- **Custom build** (Drone in the main menu): pick a frame class (65 mm whoop up to 7" long
  range), battery and motor KV. Weight, thrust, inertia, drag, current, PIDs and the model
  follow from the parts, with the spec sheet (thrust/weight, hover throttle, flight time).
- `[osd]`: element positions on Betaflight's grid.

## Maps

House, Kids' Room, Garage, Office and Bando Warehouse are indoor whoop tracks. Backyard and
Ocean Shore are small outdoor maps, and Freestyle Spot is a bando, a tower dive, power-loop
goalposts and gaps for 3" to 5" quads. Black Sea Hills, Kobuleti Beach, Cumulus Hills and
Javakheti Sunset are kilometres of terrain and clouds for the plane.

**Map editor (F4 in flight, or `--edit --map maps/x.toml`):** fly a free camera (WASD, R/F,
right mouse to look), click to select, arrows and PgUp/PgDn to move, Q/E to turn, `[ ]` `; '`
`, .` to resize, M for the material; N/Y/B add a box, cylinder or gate, P moves the launch,
Ctrl+Z undoes and Ctrl+S saves. Terrain maps aren't editable here. Saving rewrites the file
(the header comment is kept).

Maps are TOML files in `maps/` and rebuild live when you save one. The format is documented in
[`maps/README.md`](maps/README.md).

## Benchmark

```sh
scripts/bench.sh --save     # fly every map on a fixed path and keep the result as the baseline
scripts/bench.sh            # after a change: exits 2 on a regression
```

Add `--gpu` to time each render pass. `PROPWASH_QUALITY=key=value,...` switches features off
to see what they cost. Results go to `bench/`. Baselines belong to one machine.

`PROPWASH_WM_CLASS=propwash-test` sets the window class so a window manager rule can move
test windows aside. A hidden window presents slower, so compare hidden runs only with hidden
runs. The saved baseline is one.

## License

GPL-3.0-or-later, matching the bundled Betaflight OSD font (`assets/betaflight.mcm`, from
betaflight-configurator).
