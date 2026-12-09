# Maps

| File | What it is |
|---|---|
| `house.toml` | Living room + kitchen, 7 gates (the built-in default) |
| `kids-room.toml` | Small bedroom whoop track, 11 tight gates: under the bed, a cardboard tunnel, over the wardrobe |
| `garage.toml` | Cluttered garage: under the car (22 cm), under the workbench, over a hanging kayak |
| `office.toml` | Open-plan office: two under-desk runs in a line, columns, a meeting room door and interior window |
| `warehouse.toml` | 30 × 20 m bando: racking with open bays, mezzanine with open stairs, scaffold tower, containers |
| `backyard.toml` | Outdoor, with sun and sky: trampoline, swing set, a shed to fly through, trees |
| `coast.toml` | Ocean shore: a bay with a pier, sea stacks and dunes, mountains behind; terrain, ocean and a physically based sky |
| `hills.toml` | Black Sea Hills: 20 km of coast for the plane: pebble beach and town, forested foothills with villages and tea terraces, river valleys, a motorway on viaducts, hazy mountains |

Pick one in the Esc menu (**Map**) or set `map = "maps/garage.toml"` in `fpv-sim.toml`.

**Maps hot-reload:** save the map file while the sim is running and it's rebuilt in about a
second (the quad goes back to the spawn point). If your edit has an error, the sim keeps the
current map and logs what's wrong.

## Format

Units are metres, Y is up, the floor is at Y = 0. Every map is checked by `cargo test`
(`all_maps_are_valid`): it must parse, and the spawn, pilot, lights and gate openings must not be
inside anything.

### Top level

```toml
name = "My Map"
spawn = [x, z]            # where the quad sits
spawn_height = 0.0        # floor height at the spawn (e.g. on a table)
spawn_yaw = 0.0           # degrees: 0 = facing -Z, 90 = facing -X, 180 = facing +Z
pilot = [x, y, z]         # your eyes: line-of-sight camera and the radio/video link origin
ambient = 300.0           # fill light, baked with ambient occlusion
ambient_color = [1.0, 0.92, 0.8]
lightmap_density = 20.0   # lightmap texels per metre (lower for big maps)
ao_distance = 0.5         # how far ambient occlusion reaches; outdoors use a few metres
sky = [0.55, 0.72, 0.95]  # setting a sky colour makes it an outdoor map
```

### Sun (outdoor maps)

```toml
[sun]
elevation = 50.0          # degrees above the horizon
azimuth = 200.0           # direction of the sun: 0 = -Z, 90 = +X
illuminance = 3000.0
color = [1.0, 0.96, 0.88]
```

### Materials

```toml
[materials]
floor = { texture = "wood", tile = 1.2, color = [1, 1, 1], roughness = 0.5 }
tv    = { color = [0.02, 0.02, 0.02], emissive = [1.2, 1.5, 2.0] }
```

`texture` is one of `wood`, `plaster`, `checker`, `brick`, `concrete`, `carpet`, `metal`,
`grass`, `asphalt`, `bark`, `tiles`, `leaves`, `cardboard`, or leave it out for a flat colour.
`tile` is how many metres one repeat covers; `color` tints the texture. `emissive` makes it glow
(screens, windows, LED strips) but doesn't light anything: add a `[[light]]` for that.

### Lights

```toml
[[light]]
pos = [0.0, 2.45, -1.0]
intensity = 140000.0      # lumens; ~140000 lights a room from a 2.5 m ceiling
color = [1.0, 0.92, 0.8]
range = 14.0
fixture = true            # draw a glowing lamp disc
```

### Boxes

```toml
[[box]]                   # by corners...
min = [-4.0, 0.0, -5.0]
max = [4.0, 2.6, -4.9]
mat = "wall"

[[box]]                   # ...or by centre and size, optionally rotated (degrees)
center = [2.0, 0.5, -1.0]
size = [3.0, 0.04, 2.2]
roll = 17.0               # yaw (around Y), pitch (around X), roll (around Z): ramps, leaning planks
mat = "roof"
repeat = [4, 3.0, 0.0, 0.0]   # 4 copies, each 3 m further along X
```

### Cylinders

```toml
[[cylinder]]              # standing: base = bottom centre
base = [-3.4, 0.0, -3.5]
radius = 0.25
height = 2.7
mat = "column"

[[cylinder]]              # lying along X or Z: base = centre of one end
base = [-14.75, 6.0, -10.0]
axis = "z"
length = 20.0
radius = 0.15
mat = "pipe"
repeat = [2, 0.0, 0.45, 0.0]
```

### Gates

Flown in the order they're listed; crossing the first one starts and finishes a lap.

```toml
[[gate]]
center = [0.0, 2.0, 0.0]
facing = "x"              # the axis you fly along through it: "z", "x", or "y" (a dive gate)
yaw = 0.0                 # extra turn in degrees, for gates at an angle
shape = "hoop"            # "square" or "hoop"
size = [1.4, 1.4]         # width, height (a hoop with equal sizes is round)
frame = "solid"           # "solid" = free-standing on a stand, you can hit it;
                          # "marker" = thin outline for an opening that already exists
                          # (under a table, a doorway, between swings)
via = [[3.3, 2.6, 1.5]]   # optional: points the racing line passes on the way to this gate
                          # (the --tour camera follows it; on the first gate they lead back to
                          # it at the end of the lap)
```

### Terrain, ocean and sky (outdoor maps)

```toml
[terrain]                 # a procedural coastline: sea towards -Z, land rising towards +Z
seed = 7
extent = 9000.0           # half-size in metres (mountains a few km away need a few km)
center = [0.0, 0.0]       # the detailed area where you fly
cells = 820               # grid cells per side; `detail` = cell size at the centre (m)
detail = 0.5
sea_level = 0.0
bay_depth = 60.0          # the beach curves this far inland at x = 0...
bay_width = 170.0         # ...across a bay about this wide, with rocky headlands either side
beach_width = 50.0
dune_height = 3.0
hill_height = 35.0
mountain_height = 2600.0
mountain_distance = 1500.0  # how far inland the range starts to rise
cliff_height = 28.0

[[terrain.rock]]          # a rock or sea stack, `height` m above the ground around it
at = [-112.0, 4.0]
radius = 3.5
height = 11.0

[atmosphere]              # physically based sky, real-time sun with shadows, sky lighting
exposure = 13.5           # camera EV100: ~13-15 for full daylight

[sun]
elevation = 28.0
azimuth = 340.0
illuminance = 130000.0    # real sunlight in lux: the atmosphere dims and colours it
```

With `[atmosphere]` the map is lit in real time (nothing is baked). The ocean fills everything
below `sea_level`, and hitting the water counts as hitting the ground.

#### Hills terrain

`style = "hills"` builds a whole stretch of coast instead of a bay: a procedural landform (sea
floor, beach, coastal plain, foothills, mountains) with river valleys carved in, eroded by a
water-droplet simulation on a ~16 m grid, then roads routed over it with A* (grades cost a lot,
so village roads wind up the hills), villages along the roads, a town on the plain, and a land
cover map (forest, fields, tea, gravel, beach, rock) the land shader paints from. The terrain is
streamed as a quadtree of chunks around the camera (2.5 m triangles nearby, kilometres at the
horizon); 3D trees within ~850 m stand exactly on the painted forest crowns. Trees and houses are
solid. The eroded grid is cached in `~/.cache/propwash` (about 5 s to build the first time).

```toml
[terrain]
style = "hills"

[terrain.hills]
seed = 3
coast_x = -2600           # the coastline runs north-south near this x (sea to the west, -X)
plain_width = 1300        # flat coastal plain between the beach and the hills
hill_height = 650
mountain_height = 2000
mountain_distance = 9000  # how far behind the first hills the mountains rise
size = 20480              # the detailed (eroded) square, its centre and grid cells per side
center = [4000, 0]
cells = 1280
droplets = 700000         # erosion droplets: more = deeper, more branched gullies
hill_roads = 22           # village roads routed up into the hills
houses = 5000

[atmosphere]
exposure = 14.2
shadow_distance = 1100.0  # sun shadow reach (m) and the first cascade's far end
first_cascade = 25.0
haze = 3.0                # more aerosol than clear air: a pale, sunlit haze
visibility = 22000.0      # with haze: distance fog (m)
sky_light = 3.0           # sky light multiplier (stands in for bounce light)
```

A hills map picks its own launch hill (a grassy top near a road, with pampas grass and a parked
car): `spawn` and `pilot` are offsets from it.

On terrain maps, the spawn height and the pilot's height are measured above the ground. Add
`agl = true` to a box, cylinder or gate to measure its heights above the ground under it
(each `repeat` copy sits on its own patch of ground). Gates over water should use absolute
heights instead, since `agl` measures from the sea floor.
