# Maps

| File | What it is |
|---|---|
| `house.toml` | Living room + kitchen, 7 gates (the built-in default) |
| `kids-room.toml` | Small bedroom whoop track, 11 tight gates: under the bed, a cardboard tunnel, over the wardrobe |
| `garage.toml` | Cluttered garage: under the car (22 cm), under the workbench, over a hanging kayak |
| `office.toml` | Open-plan office: two under-desk runs in a line, columns, a meeting room door and interior window |
| `warehouse.toml` | 30 × 20 m bando: racking with open bays, mezzanine with open stairs, scaffold tower, containers |
| `backyard.toml` | Outdoor, with sun and sky: trampoline, swing set, a shed to fly through, trees |
| `freestyle.toml` | Freestyle Spot: a three-storey bando with window gaps and a hole up through the floors, power-loop goalposts, a 28 m lattice tower to dive through, a container gap, a tunnel, a walkway and a skatepark |
| `coast.toml` | Ocean shore: a bay with a pier, sea stacks and dunes, mountains behind; terrain, ocean and a physically based sky |
| `hills.toml` | Black Sea Hills: 20 km of coast for the plane: pebble beach and town, forested foothills with villages and tea terraces, river valleys, a motorway on viaducts, hazy mountains |
| `kobuleti.toml` | Kobuleti Beach: a long straight pebble beach and a calm sea; a resort sea front (stepped seawall, promenade with stone pines and a cycle lane, hotel towers, cranes), a river mouth with an excavator, cirrus overhead |
| `cumulus.toml` | Cumulus Hills: the Black Sea Hills with volumetric cumulus over the foothills and a cloud bank on the ridge; launch by the river under the motorway viaduct |
| `javakheti.toml` | Javakheti Sunset: a volcanic plateau 2 km up with a lake, golden steppe and pine woods; a broken stratocumulus deck to climb through and surf at sunset, the sun going down as you fly |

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
descend = 0.0             # degrees a minute it sinks while you fly (0.18 = sunset in an hour)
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
car): `spawn` and `pilot` are offsets from it. More options:

```toml
[terrain]
sea_state = 1.0           # waves and surf: 1 = a moderate swell, 0.35 = flat calm
seabed = [0.5, 0.43, 0.3] # sea bed colour through shallow water (grey for pebbles)

[terrain.hills]
launch = ""               # "" = a hilltop, "viaduct" = the meadow by the river under the
                          # motorway viaduct, "beach" = on the beach up from the river mouth
beach_width = 45          # the pebble beach (m)
coast_wiggle = 100        # how much the coastline wanders (%)
shore_slope = 7           # how fast the sea bed drops (cm per m): pebble beaches shelve steeply
snow_line = 2500          # where snow starts on the mountains (m)
resort = false            # the town is a seaside resort: stepped seawall, promenade with stone
                          # pines and a cycle lane, hotel towers (some going up, with cranes) along
                          # the sea boulevard, a pine park; an excavator at the river mouth and a
                          # fishing boat offshore
conifers = 10             # share of conifers among the trees (%)
dry = 0                   # how dry and golden the grass is (%)

# a high volcanic plateau with a lake instead of a coast
landform = "plateau"
plateau_height = 2000     # the lake's surface (the land rolls a little above it)
lake = [0, 0, 5200, 1900] # lake centre x, z, half length (north-south), half width
cones = 6                 # worn volcanic cones around it
```

On a plateau there's no sea or town: a road runs round the lake, villages sit along the roads,
and the launch is a hill east of the lake.

### Clouds

Volumetric clouds in up to three layers, ray marched against the scene so you can fly into,
through and above them. They drift with the wind, light up with the sun (silver linings,
golden at sunset, dark bases) and cast shadows on the ground (that needs a GPU with texture
binding arrays; without it the clouds still render, unshadowed).

```toml
[clouds]
wind = [3.0, 1.0]         # drift, m/s, x = east, y = south (+Z); left out: the [wind] aloft
visibility = 60000.0      # how far you can see a cloud through the haze
ambient = 1.0             # sky light on the clouds, and its tint
ambient_color = [0.55, 0.7, 1.0]
shadows = true

[[clouds.layer]]
kind = "cumulus"          # cumulus, stratocumulus, altocumulus, stratus, altostratus, cirrus
base = 1500.0             # cloud base and the highest tops (m above sea level)
top = 3500.0
coverage = 0.35           # share of the sky, and how much it varies in patches this big (m)
variation = 0.3
patch_size = 9000.0
density = 1.0             # optical thickness relative to the kind's usual
scale = 1.0               # size of the individual clouds relative to the kind's usual
over_mountains = 0.0      # extra coverage (and taller towers) where the ground is high,
mountain_height = 1500.0  # reaching full strength at this height
front_point = [0.0, 0.0]  # optional: the layer ends in a front through this point (x, z),
front_dir = 0.0           # existing on the side this compass bearing points to,
front_width = 2000.0      # fading out over this distance
seed = 1
```

Clouds cost a few milliseconds a frame (they're marched at half resolution and accumulated over
frames). With `[atmosphere] auto_exposure = 2.0` the camera meters the scene like a real one,
up to that many stops either side of `exposure`: handy at sunset, with bright cloud tops and a
dark ground.

### Wind, thermals and ridge lift

```toml
[wind]
speed = 4.0               # m/s 10 m above the ground
from = 270.0              # compass bearing it blows from (0 = north = -Z, 90 = east = +X)
shear = 0.16              # how it grows with height: 0.11 sea, 0.16 open land, 0.25 rough hills
mixed_top = 600.0         # height above the ground where it stops growing (m)
gusts = 0.15              # turbulence as a fraction of the wind speed
thermals = 3.0            # peak climb in a thermal with a high sun (m/s); 0 = none
thermal_top = 1200.0      # without cumulus: how high the thermals go (m above the ground)
thermal_spacing = 1600.0  # and how far apart they are (m)
ridge = 1.0               # ridge lift multiplier
```

With a `cumulus` cloud layer, the thermals sit under the clouds (the first cumulus layer's base
is their top). Without one they're blue thermals scattered on a grid. Both fade with a low sun.
A map without `[wind]` has still air. A light foam wing like the Dolphin sinks about 1.7 m/s
gliding and 2.4 m/s circling, so it needs `thermals` around 3 or more to climb.

On terrain maps, the spawn height and the pilot's height are measured above the ground. Add
`agl = true` to a box, cylinder or gate to measure its heights above the ground under it
(each `repeat` copy sits on its own patch of ground). Gates over water should use absolute
heights instead, since `agl` measures from the sea floor.
