//! Drawing the "hills" terrain: a streamed quadtree of terrain chunks (2.5 m triangles under the
//! camera, kilometres at the horizon), the land shader, roads and viaducts, the river, houses,
//! 3D trees near the camera and the launch site.

use crate::hills::{Hills, House, RoadKind};
use crate::terrain::{hash, perlin};
use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, Extent3d, ShaderType, TextureDimension, TextureFormat};
use bevy::shader::ShaderRef;
use bevy::tasks::{block_on, futures_lite::future, AsyncComputeTaskPool, Task};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The quadtree's root square (m) and depth: leaves are ROOT >> MAX_LEVEL = 160 m.
const ROOT: f32 = 81920.0;
const MAX_LEVEL: u8 = 9;
const CELLS: usize = 64;
/// Split a chunk when the camera is closer than this many chunk sizes.
const SPLIT: f32 = 1.7;

/// Quadtree split distance, scaled by the render quality's detail.
fn split() -> f32 {
    SPLIT * crate::quality::detail()
}
/// Trees: cell size (one tree candidate per cell; must match land.wesl), tile size, range.
pub const TREE_CELL: f32 = 8.0;
const TREE_TILE: f32 = 256.0;
pub const TREE_RANGE: f32 = 850.0;

/// 3D trees reach this far (m), with the render quality.
pub fn tree_range() -> f32 {
    TREE_RANGE * crate::quality::detail()
}

/// Detailed trees nearer than this.
fn tree_near() -> f32 {
    TREE_NEAR * crate::quality::detail()
}

// ---------------------------------------------------------------------------
// Land material
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default, ShaderType, Debug)]
pub struct LandParams {
    /// xy = cover map origin (world xz), z = cover map size (m), w = seed
    pub rect: Vec4,
    /// x = 3D tree range (m), y = tree cell (m), z = sea level, w = snow line (m)
    pub trees: Vec4,
    /// x = conifer threshold (of 256), y = grass dryness (0..1)
    pub misc: Vec4,
}

#[derive(Asset, AsBindGroup, TypePath, Clone, Debug)]
pub struct LandExt {
    #[uniform(100)]
    pub params: LandParams,
    #[texture(101)]
    #[sampler(102)]
    pub cover_a: Handle<Image>,
    #[texture(103)]
    #[sampler(104)]
    pub cover_b: Handle<Image>,
    #[texture(105)]
    #[sampler(106)]
    pub noise: Handle<Image>,
}

impl MaterialExtension for LandExt {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path("embedded://fpv_sim/shaders/land.wesl".into())
    }
}

pub type LandMaterial = ExtendedMaterial<StandardMaterial, LandExt>;

fn cover_image(res: usize, data: &[[u8; 4]]) -> Image {
    let mut img = Image::new(
        Extent3d { width: res as u32, height: res as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data.iter().flatten().copied().collect(),
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    img
}

/// Tileable noise, four independent octave mixes in RGBA, with mipmaps.
fn noise_image() -> Image {
    const S: usize = 512;
    let tile = |p: Vec2, f: f32, seed: u32| {
        // perlin on a torus: blend the four wrapped copies
        let n = |q: Vec2| perlin(q * f, seed);
        let (u, v) = (p.x, p.y);
        (n(p) * (1.0 - u) + n(p - Vec2::X) * u) * (1.0 - v) + (n(p - Vec2::Y) * (1.0 - u) + n(p - Vec2::ONE) * u) * v
    };
    let mut levels: Vec<Vec<[f32; 4]>> = vec![(0..S * S)
        .map(|k| {
            let p = Vec2::new((k % S) as f32, (k / S) as f32) / S as f32;
            let oct = |c: u32| {
                let s = 900 + c * 10;
                0.5 + 0.5 * (tile(p, 4.0, s) * 0.5 + tile(p, 8.0, s + 1) * 0.3 + tile(p, 16.0, s + 2) * 0.2 + tile(p, 32.0, s + 3) * 0.12 + tile(p, 64.0, s + 4) * 0.07) * 1.3
            };
            [oct(0), oct(1), oct(2), oct(3)]
        })
        .collect()];
    let mut size = S;
    while size > 1 {
        let prev = levels.last().unwrap();
        let half = size / 2;
        let next = (0..half * half)
            .map(|k| {
                let (x, y) = (k % half * 2, k / half * 2);
                let mut o = [0.0; 4];
                for (c, v) in o.iter_mut().enumerate() {
                    *v = (prev[y * size + x][c] + prev[y * size + x + 1][c] + prev[(y + 1) * size + x][c] + prev[(y + 1) * size + x + 1][c]) * 0.25;
                }
                o
            })
            .collect();
        levels.push(next);
        size = half;
    }
    let data: Vec<u8> = levels.iter().flatten().flat_map(|v| v.map(|c| (c.clamp(0.0, 1.0) * 255.0) as u8)).collect();
    let mut img = Image::new(
        Extent3d { width: S as u32, height: S as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.texture_descriptor.mip_level_count = levels.len() as u32;
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..default()
    });
    img
}

// ---------------------------------------------------------------------------
// Terrain chunks
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug)]
pub struct Key {
    level: u8,
    x: i32,
    z: i32,
}

impl Key {
    fn size(self) -> f32 {
        ROOT / (1u32 << self.level) as f32
    }
    fn min(self, center: Vec2) -> Vec2 {
        center - Vec2::splat(ROOT * 0.5) + Vec2::new(self.x as f32, self.z as f32) * self.size()
    }
    fn children(self) -> [Key; 4] {
        let (l, x, z) = (self.level + 1, self.x * 2, self.z * 2);
        [Key { level: l, x, z }, Key { level: l, x: x + 1, z }, Key { level: l, x, z: z + 1 }, Key { level: l, x: x + 1, z: z + 1 }]
    }
    fn parent(self) -> Key {
        Key { level: self.level - 1, x: self.x.div_euclid(2), z: self.z.div_euclid(2) }
    }
    fn is_within(self, anc: Key) -> bool {
        if self.level < anc.level {
            return false;
        }
        let d = self.level - anc.level;
        self.x >> d == anc.x && self.z >> d == anc.z
    }
}

/// Where the camera is: xz and height above the ground.
#[derive(Clone, Copy)]
struct Eye {
    pos: Vec2,
    agl: f32,
}

fn wants_split(k: Key, center: Vec2, eye: Eye) -> bool {
    if k.level >= MAX_LEVEL {
        return false;
    }
    let lo = k.min(center);
    let hi = lo + Vec2::splat(k.size());
    let d = (eye.pos.clamp(lo, hi) - eye.pos).length();
    (d * d + eye.agl * eye.agl).sqrt() < k.size() * split()
}

fn chunk_mesh(h: &Hills, k: Key, center: Vec2) -> (Mesh, f32) {
    let size = k.size();
    let step = size / CELLS as f32;
    let lo = k.min(center);
    let mid = lo + Vec2::splat(size * 0.5);
    let w = CELLS + 3; // one extra row/column each side for normals
    let mut hs = vec![0.0f32; w * w];
    for j in 0..w {
        for i in 0..w {
            let p = lo + Vec2::new(i as f32 - 1.0, j as f32 - 1.0) * step;
            hs[j * w + i] = h.height(p.x, p.y);
        }
    }
    let at = |i: usize, j: usize| hs[(j + 1) * w + i + 1];
    let nv = CELLS + 1;
    let mut pos = Vec::with_capacity(nv * nv + 4 * nv);
    let mut nrm = Vec::with_capacity(nv * nv + 4 * nv);
    let mut uv = Vec::with_capacity(nv * nv + 4 * nv);
    let mut top = f32::MIN;
    for j in 0..nv {
        for i in 0..nv {
            let y = at(i, j);
            top = top.max(y);
            let l = hs[(j + 1) * w + i];
            let r = hs[(j + 1) * w + i + 2];
            let d = hs[j * w + i + 1];
            let u = hs[(j + 2) * w + i + 1];
            pos.push([i as f32 * step - size * 0.5, y, j as f32 * step - size * 0.5]);
            nrm.push(Vec3::new(l - r, 2.0 * step, d - u).normalize().to_array());
            uv.push([i as f32 / CELLS as f32, j as f32 / CELLS as f32]);
        }
    }
    let mut idx = Vec::with_capacity(CELLS * CELLS * 6 + CELLS * 24);
    for j in 0..CELLS {
        for i in 0..CELLS {
            let a = (j * nv + i) as u32;
            let (b, c, d) = (a + 1, a + nv as u32, a + nv as u32 + 1);
            // alternate the diagonal for a less directional look
            if (i + j) % 2 == 0 {
                idx.extend_from_slice(&[a, c, b, b, c, d]);
            } else {
                idx.extend_from_slice(&[a, c, d, a, d, b]);
            }
        }
    }
    // skirts hide the cracks between chunks of different detail
    let drop = step * 1.5 + 1.0;
    let edges: [Vec<usize>; 4] = [
        (0..nv).collect(),                                // z = 0 row
        (0..nv).map(|i| (nv - 1) * nv + i).collect(),     // z = max
        (0..nv).map(|j| j * nv).collect(),                // x = 0
        (0..nv).map(|j| j * nv + nv - 1).collect(),       // x = max
    ];
    for (e, edge) in edges.iter().enumerate() {
        let base = pos.len() as u32;
        for &v in edge {
            let p = pos[v];
            pos.push([p[0], p[1] - drop, p[2]]);
            nrm.push(nrm[v]);
            uv.push(uv[v]);
        }
        for s in 0..edge.len() - 1 {
            let (a, b) = (edge[s] as u32, edge[s + 1] as u32);
            let (c, d) = (base + s as u32, base + s as u32 + 1);
            // winding so the skirt faces outwards (both sides drawn by culling rules otherwise)
            if e == 0 || e == 3 {
                idx.extend_from_slice(&[a, b, c, b, d, c]);
            } else {
                idx.extend_from_slice(&[a, c, b, b, c, d]);
            }
        }
    }
    let mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, nrm)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv)
        .with_inserted_indices(Indices::U32(idx));
    let _ = mid;
    (mesh, top)
}

#[derive(Component)]
pub struct HillsEntity;

#[derive(Component)]
pub struct Chunk(#[allow(dead_code)] Key);

/// The streaming state for the current hills map.
#[derive(Resource)]
pub struct HillsStream {
    hills: Arc<Hills>,
    center: Vec2,
    material: Handle<LandMaterial>,
    displayed: HashSet<Key>,
    built: HashMap<Key, (Entity, u32)>,
    pending: HashMap<Key, Task<(Mesh, f32)>>,
    frame: u32,
    trees: HashMap<(i32, i32), (Entity, bool)>,
    tree_pending: HashMap<(i32, i32), (Task<Option<Mesh>>, bool)>,
    tree_mat: Handle<StandardMaterial>,
}

impl HillsStream {
    /// The terrain around the camera is built and nothing is waiting (for the loading screen).
    pub fn settled(&self) -> bool {
        !self.displayed.is_empty() && self.pending.is_empty() && self.tree_pending.is_empty()
    }
}

fn spawn_chunk(commands: &mut Commands, meshes: &mut Assets<Mesh>, s: &HillsStream, k: Key, mesh: Mesh, top: f32) -> Entity {
    let mid = k.min(s.center) + Vec2::splat(k.size() * 0.5);
    let mut e = commands.spawn((
        HillsEntity,
        crate::world::MapEntity,
        Chunk(k),
        Mesh3d(meshes.add(mesh)),
        MeshMaterial3d(s.material.clone()),
        Transform::from_xyz(mid.x, 0.0, mid.y),
        Visibility::Hidden,
    ));
    // underwater, or so big (far) that its shadows would fall outside the cascades anyway
    if top < -2.0 || k.size() > 2000.0 || crate::quality::DEV_NO_TERRAIN_SHADOWS.load(std::sync::atomic::Ordering::Relaxed) {
        e.insert(NotShadowCaster);
    }
    e.id()
}

/// The camera that matters for detail: the tour camera when recording, else the FPV camera.
fn eye(h: &Hills, cams: &Query<(&GlobalTransform, Has<crate::tour::TourCamera>), Or<(With<crate::hud::FpvCamera>, With<crate::tour::TourCamera>)>>) -> Option<Eye> {
    let mut best: Option<(Vec3, bool)> = None;
    for (t, tour) in cams {
        if best.is_none_or(|(_, bt)| tour && !bt) {
            best = Some((t.translation(), tour));
        }
    }
    let p = best?.0;
    Some(Eye { pos: Vec2::new(p.x, p.z), agl: (p.y - h.height(p.x, p.z).max(0.0)).max(1.0) })
}

/// Build the first view synchronously (no blurry world on the first frame), in threads.
fn initial_cut(h: &Hills, center: Vec2, e: Eye) -> Vec<Key> {
    let mut out = Vec::new();
    let mut stack = vec![Key { level: 0, x: 0, z: 0 }];
    while let Some(k) = stack.pop() {
        if wants_split(k, center, e) {
            stack.extend(k.children());
        } else {
            out.push(k);
        }
    }
    let _ = h;
    out
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_hills(
    commands: &mut Commands,
    h: Arc<Hills>,
    meshes: &mut Assets<Mesh>,
    mats: &mut Assets<StandardMaterial>,
    land_mats: &mut Assets<LandMaterial>,
    water_mats: &mut Assets<crate::terrain::WaterMaterial>,
    images: &mut Assets<Image>,
) {
    let t0 = std::time::Instant::now();
    let (origin, size) = h.cover_rect();
    let material = land_mats.add(LandMaterial {
        base: StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.9, reflectance: 0.25, ..default() },
        extension: LandExt {
            params: LandParams {
                rect: Vec4::new(origin.x, origin.y, size, h.def.seed as f32),
                trees: Vec4::new(tree_range(), TREE_CELL, if h.def.landform == "plateau" { h.def.plateau_height as f32 } else { 0.0 }, h.def.snow_line as f32),
                misc: Vec4::new((h.def.conifers.clamp(0, 100) * 256 / 100) as f32, h.def.dry as f32 / 100.0, 0.0, 0.0),
            },
            cover_a: images.add(cover_image(h.cover.res, &h.cover.a)),
            cover_b: images.add(cover_image(h.cover.res, &h.cover.b)),
            noise: images.add(noise_image()),
        },
    });
    let center = Vec2::new(h.def.center[0] as f32, h.def.center[1] as f32);
    let spawn_eye = Eye { pos: Vec2::new(h.spawn.x, h.spawn.z), agl: 2.0 };
    let cut = initial_cut(&h, center, spawn_eye);
    let threads = std::thread::available_parallelism().map_or(4, |v| v.get());
    let built_meshes: Vec<(Key, Mesh, f32)> = std::thread::scope(|scope| {
        let handles: Vec<_> = cut
            .chunks(cut.len().div_ceil(threads))
            .map(|part| {
                let h = &h;
                scope.spawn(move || part.iter().map(|&k| {
                    let (m, top) = chunk_mesh(h, k, center);
                    (k, m, top)
                }).collect::<Vec<_>>())
            })
            .collect();
        handles.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    let tree_mat = mats.add(StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.85, reflectance: 0.2, ..default() });
    let mut stream = HillsStream {
        hills: h.clone(),
        center,
        material,
        displayed: HashSet::new(),
        built: HashMap::new(),
        pending: HashMap::new(),
        frame: 0,
        trees: HashMap::new(),
        tree_pending: HashMap::new(),
        tree_mat,
    };
    for (k, m, top) in built_meshes {
        let e = spawn_chunk(commands, meshes, &stream, k, m, top);
        commands.entity(e).insert(Visibility::Inherited);
        stream.built.insert(k, (e, 0));
        stream.displayed.insert(k);
    }
    // trees around the spawn, also up front
    let tiles = tree_tiles_near(spawn_eye.pos);
    let tree_built: Vec<((i32, i32), Option<Mesh>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = tiles
            .chunks(tiles.len().div_ceil(threads).max(1))
            .map(|part| {
                let h = &h;
                scope.spawn(move || part.iter().map(|&t| (t, tree_tile_mesh(h, t, tile_dist(t, spawn_eye.pos) < tree_near()))).collect::<Vec<_>>())
            })
            .collect();
        handles.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    for (t, m) in tree_built {
        let hi = tile_dist(t, spawn_eye.pos) < tree_near();
        let e = spawn_tree_tile(commands, meshes, &stream.tree_mat, t, m, hi);
        stream.trees.insert(t, (e, hi));
    }
    let n_chunks = stream.built.len();
    commands.insert_resource(stream);

    spawn_static(commands, &h, meshes, mats, water_mats, images);
    info!("hills: {n_chunks} terrain chunks + statics in {:.2}s", t0.elapsed().as_secs_f32());
}

/// Stream terrain chunks and tree tiles around the camera.
#[allow(clippy::too_many_arguments)]
pub fn stream(
    mut commands: Commands,
    stream: Option<ResMut<HillsStream>>,
    cams: Query<(&GlobalTransform, Has<crate::tour::TourCamera>), Or<(With<crate::hud::FpvCamera>, With<crate::tour::TourCamera>)>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut vis: Query<&mut Visibility, With<Chunk>>,
    tour: Option<Res<crate::tour::TourArgs>>,
) {
    let Some(mut s) = stream else { return };
    let Some(e) = eye(&s.hills, &cams) else { return };
    s.frame += 1;
    let frame = s.frame;
    let pool = AsyncComputeTaskPool::get();

    // finished chunk builds
    // a few per frame: uploading many meshes at once makes a visible hitch
    let mut finished: Vec<(Key, (Mesh, f32))> = Vec::new();
    for (k, t) in s.pending.iter_mut() {
        if finished.len() >= 6 {
            break;
        }
        if let Some(r) = block_on(future::poll_once(t)) {
            finished.push((*k, r));
        }
    }
    for (k, (m, top)) in finished {
        s.pending.remove(&k);
        let ent = spawn_chunk(&mut commands, &mut meshes, &s, k, m, top);
        s.built.insert(k, (ent, frame));
    }

    // refine / coarsen the displayed cut
    let center = s.center;
    let mut request: Vec<Key> = Vec::new();
    let mut changes: Vec<(Vec<Key>, Vec<Key>)> = Vec::new();
    let mut removed: HashSet<Key> = HashSet::new();
    for &k in s.displayed.iter() {
        if removed.contains(&k) {
            continue;
        }
        if wants_split(k, center, e) {
            let kids = k.children();
            let missing: Vec<Key> = kids.iter().copied().filter(|c| !s.built.contains_key(c)).collect();
            if missing.is_empty() {
                changes.push((vec![k], kids.to_vec()));
                removed.insert(k);
            } else {
                request.extend(missing);
            }
        } else if k.level > 0 && !wants_split(k.parent(), center, e) {
            let p = k.parent();
            if s.built.contains_key(&p) {
                let under: Vec<Key> = s.displayed.iter().copied().filter(|d| d.is_within(p)).collect();
                for u in &under {
                    removed.insert(*u);
                }
                changes.push((under, vec![p]));
            } else {
                request.push(p);
            }
        }
    }
    for (old, new) in changes {
        for o in old {
            s.displayed.remove(&o);
        }
        for n in new {
            s.displayed.insert(n);
        }
    }
    // coarse first: they unlock the most
    request.sort_by_key(|k| k.level);
    request.dedup();
    let budget = if tour.is_some() { 64 } else { 12 };
    for k in request {
        if s.pending.len() >= budget {
            break;
        }
        if s.pending.contains_key(&k) || s.built.contains_key(&k) {
            continue;
        }
        let h = s.hills.clone();
        s.pending.insert(k, pool.spawn(async move { chunk_mesh(&h, k, center) }));
    }
    // visibility, and drop chunks not shown for a while (keep a cache of recent ones)
    let displayed = s.displayed.clone();
    let mut evict = Vec::new();
    for (k, (ent, last)) in s.built.iter_mut() {
        let show = displayed.contains(k);
        if show {
            *last = frame;
        }
        if let Ok(mut v) = vis.get_mut(*ent) {
            let want = if show { Visibility::Inherited } else { Visibility::Hidden };
            if *v != want {
                *v = want;
            }
        }
        if !show && frame.wrapping_sub(*last) > 600 {
            evict.push(*k);
        }
    }
    for k in evict {
        if let Some((ent, _)) = s.built.remove(&k) {
            commands.entity(ent).despawn();
        }
    }

    // trees: tiles in range, detailed near the camera; a tile is swapped when its new mesh is in
    let tiles = tree_tiles_near(e.pos);
    let want: HashSet<(i32, i32)> = tiles.iter().copied().collect();
    let mut done: Vec<((i32, i32), Option<Mesh>, bool)> = Vec::new();
    for (k, (t, hi)) in s.tree_pending.iter_mut() {
        if done.len() >= 1 {
            break;
        }
        if let Some(m) = block_on(future::poll_once(t)) {
            done.push((*k, m, *hi));
        }
    }
    for (t, m, hi) in done {
        s.tree_pending.remove(&t);
        if let Some((old, _)) = s.trees.remove(&t) {
            commands.entity(old).despawn();
        }
        let ent = spawn_tree_tile(&mut commands, &mut meshes, &s.tree_mat, t, m, hi);
        s.trees.insert(t, (ent, hi));
    }
    let gone: Vec<(i32, i32)> = s.trees.keys().copied().filter(|t| !want.contains(t) && tile_dist(*t, e.pos) > tree_range() + TREE_TILE * 1.5).collect();
    for t in gone {
        if let Some((ent, _)) = s.trees.remove(&t) {
            commands.entity(ent).despawn();
        }
    }
    let mut tiles = tiles;
    tiles.sort_by(|a, b| tile_dist(*a, e.pos).total_cmp(&tile_dist(*b, e.pos)));
    for t in tiles {
        if s.tree_pending.len() >= budget / 2 {
            break;
        }
        let d = tile_dist(t, e.pos);
        // hysteresis so tiles at the boundary don't flip back and forth
        let hi = match s.trees.get(&t) {
            Some(&(_, was)) => if was { d < tree_near() + 60.0 } else { d < tree_near() - 60.0 },
            None => d < tree_near(),
        };
        if s.trees.get(&t).is_some_and(|&(_, h)| h == hi) || s.tree_pending.contains_key(&t) {
            continue;
        }
        let h = s.hills.clone();
        s.tree_pending.insert(t, (pool.spawn(async move { tree_tile_mesh(&h, t, hi) }), hi));
    }
}

// ---------------------------------------------------------------------------
// Trees
// ---------------------------------------------------------------------------

fn tile_dist(t: (i32, i32), p: Vec2) -> f32 {
    let c = (Vec2::new(t.0 as f32, t.1 as f32) + 0.5) * TREE_TILE;
    c.distance(p)
}

fn tree_tiles_near(p: Vec2) -> Vec<(i32, i32)> {
    let r = ((tree_range() + TREE_TILE) / TREE_TILE).ceil() as i32;
    let (ci, cj) = ((p.x / TREE_TILE).floor() as i32, (p.y / TREE_TILE).floor() as i32);
    let mut out = Vec::new();
    for j in cj - r..=cj + r {
        for i in ci - r..=ci + r {
            if tile_dist((i, j), p) < tree_range() + TREE_TILE * 0.71 {
                out.push((i, j));
            }
        }
    }
    out
}

/// A tree candidate in cell (i, j): position, crown radius, colour variant, conifer? -- the same
/// numbers land.wesl uses for its painted canopy, so the 3D trees sit exactly on it.
pub fn tree_in_cell(h: &Hills, i: i32, j: i32) -> Option<(Vec2, f32, u32, bool)> {
    let seed = h.def.seed;
    let k = hash(i, j, seed.wrapping_add(500));
    let jx = 0.15 + 0.7 * (k & 0xff) as f32 / 255.0;
    let jz = 0.15 + 0.7 * ((k >> 8) & 0xff) as f32 / 255.0;
    let p = (Vec2::new(i as f32 + jx, j as f32 + jz)) * TREE_CELL;
    let dens = h.cover_sample(p).0[0];
    let present = ((k >> 16) & 0xff) as f32 / 255.0;
    if present >= dens * 0.97 {
        return None;
    }
    let v = hash(i, j, seed.wrapping_add(501));
    let conifer = (v & 0xff) < (h.def.conifers.clamp(0, 100) as u32 * 256 / 100);
    let r = (3.2 + 2.2 * ((k >> 24) & 0xff) as f32 / 255.0) * if conifer { 0.6 } else { 1.0 };
    Some((p, r, v >> 8, conifer))
}

/// Tree colours (linear), shared with the shader's canopy palette.
pub fn tree_color(v: u32) -> Vec3 {
    let pick = (v & 0xff) as f32 / 255.0;
    let shade = 0.8 + 0.4 * ((v >> 8) & 0xff) as f32 / 255.0;
    let c = if pick < 0.62 {
        Vec3::new(0.045, 0.085, 0.03)
    } else if pick < 0.8 {
        Vec3::new(0.07, 0.1, 0.035)
    } else if pick < 0.9 {
        Vec3::new(0.16, 0.13, 0.03)
    } else if pick < 0.96 {
        Vec3::new(0.2, 0.09, 0.025)
    } else {
        Vec3::new(0.11, 0.1, 0.06)
    };
    c * shade
}

/// Tree tiles nearer than this get the detailed trees (multi-lobed crowns, tiered conifers).
const TREE_NEAR: f32 = 380.0;

fn tree_tile_mesh(h: &Hills, t: (i32, i32), hi: bool) -> Option<Mesh> {
    let per = (TREE_TILE / TREE_CELL) as i32;
    let origin = Vec2::new(t.0 as f32, t.1 as f32) * TREE_TILE;
    let mut b = Builder::default();
    let (crown_v, crown_f) = unit_crown();
    let trunk_c = Vec3::new(0.045, 0.035, 0.025);
    for j in 0..per {
        for i in 0..per {
            let (ci, cj) = (t.0 * per + i, t.1 * per + j);
            let Some(ts) = tree_shape(h, ci, cj) else { continue };
            let k = hash(ci, cj, 77);
            let kk = hash(ci, cj, 78);
            let c = tree_color(ts.color);
            let base = Vec3::new(ts.pos.x - origin.x, ts.ground, ts.pos.y - origin.y);
            let th = ts.trunk_top - ts.ground;
            let (sn, cs) = ts.rot.sin_cos();
            let spin = |v: Vec3| Vec3::new(v.x * cs - v.z * sn, v.y, v.x * sn + v.z * cs);
            // trunk: a thin tapering post (hidden inside the crown at the top)
            let tw = ts.trunk_r;
            let sides = if hi { 5 } else { 3 };
            let b0 = b.pos.len() as u32;
            for s in 0..sides {
                let a = s as f32 * std::f32::consts::TAU / sides as f32;
                let d = Vec3::new(a.cos(), 0.0, a.sin());
                for (y, w) in [(-0.5, tw), (th + ts.crown.y * 0.3, tw * 0.6)] {
                    b.pos.push((base + d * w + Vec3::Y * y).to_array());
                    b.nrm.push(d.to_array());
                    b.col.push([trunk_c.x, trunk_c.y, trunk_c.z, 1.0]);
                    b.uv.push([0.0, 0.0]);
                }
            }
            for s in 0..sides as u32 {
                let (a, n) = (b0 + s * 2, b0 + ((s + 1) % sides as u32) * 2);
                b.idx.extend_from_slice(&[a, a + 1, n, n, a + 1, n + 1]);
            }
            let centre = base + Vec3::Y * (ts.crown_y - ts.ground);
            if ts.conifer {
                // tiers of drooping cones, narrowing to the top
                let tiers = if hi { 4 } else { 2 };
                let segs = if hi { 9 } else { 6 };
                let bottom = centre.y - ts.crown.y;
                let height = ts.crown.y * 2.0;
                for tier in 0..tiers {
                    let f0 = tier as f32 / tiers as f32;
                    let y0 = bottom + height * f0 * 0.85;
                    let y1 = bottom + height * ((tier as f32 + 1.0) / tiers as f32 * 0.85 + 0.15);
                    let rad = ts.crown.x * (1.0 - f0 * 0.75);
                    let shade = 0.6 + 0.4 * f0;
                    let col = c * Vec3::new(0.8, 0.95, 0.9) * shade;
                    let tip = Vec3::new(base.x, y1, base.z);
                    let ring0 = b.pos.len() as u32;
                    for s in 0..segs {
                        let a = (s as f32 + tier as f32 * 0.5) * std::f32::consts::TAU / segs as f32;
                        let jr = 1.0 + 0.15 * (((k >> ((s * 3 + tier) % 28)) & 7) as f32 / 7.0 - 0.5);
                        let d = Vec3::new(a.cos(), 0.0, a.sin());
                        b.pos.push((Vec3::new(base.x, y0 - rad * 0.15, base.z) + d * rad * jr).to_array());
                        b.nrm.push((d + Vec3::Y * 0.7).normalize().to_array());
                        b.col.push([col.x * 0.75, col.y * 0.75, col.z * 0.75, 1.0]);
                        b.uv.push([0.0, 0.0]);
                    }
                    let apex = b.pos.len() as u32;
                    b.pos.push(tip.to_array());
                    b.nrm.push([0.0, 1.0, 0.0]);
                    b.col.push([col.x * 1.1, col.y * 1.1, col.z * 1.1, 1.0]);
                    b.uv.push([0.0, 0.0]);
                    for s in 0..segs as u32 {
                        b.idx.extend_from_slice(&[ring0 + s, apex, ring0 + (s + 1) % segs as u32]);
                    }
                }
                continue;
            }
            // broadleaf: a few lumpy lobes around the crown (one when far)
            let lobes: &[(Vec3, f32)] = if hi {
                &[(Vec3::new(0.0, 0.22, 0.0), 0.78), (Vec3::new(0.38, -0.12, 0.2), 0.64), (Vec3::new(-0.34, -0.1, -0.22), 0.66)]
            } else {
                &[(Vec3::ZERO, 1.0)]
            };
            for (li, &(off, rad)) in lobes.iter().enumerate() {
                let lk = hash(ci * 7 + li as i32, cj, 79);
                let lc = c * (0.88 + 0.24 * (lk & 0xff) as f32 / 255.0);
                let jitter = Vec3::new(((lk >> 8) & 0xff) as f32 / 255.0 - 0.5, 0.0, ((lk >> 16) & 0xff) as f32 / 255.0 - 0.5) * 0.25;
                let lc_pos = centre + spin((off + jitter) * ts.crown);
                let scale = ts.crown * rad;
                let b0 = b.pos.len() as u32;
                for (vi, u) in crown_v.iter().enumerate() {
                    let bump = 1.0 + 0.22 * ((((kk ^ lk) >> (vi % 26)) & 7) as f32 / 7.0 - 0.5);
                    let world = lc_pos + spin(*u * scale * bump);
                    b.pos.push((world).to_array());
                    // shade as one rounded crown: normals from the crown centre, a little from the lobe
                    let whole = (world - centre) / ts.crown;
                    let n = (whole.normalize_or(Vec3::Y) * 0.65 + *u * 0.35 + Vec3::Y * 0.35).normalize();
                    b.nrm.push(n.to_array());
                    // darker underneath and inside (leaf self-shadowing), lighter tops
                    let up = whole.y.clamp(-1.0, 1.0) * 0.5 + 0.5;
                    let out = whole.length().min(1.0);
                    let shade = 0.45 + 0.45 * up + 0.2 * out;
                    b.col.push([lc.x * shade, lc.y * shade, lc.z * shade, 1.0]);
                    b.uv.push([0.0, 0.0]);
                }
                for f in &crown_f {
                    b.idx.extend_from_slice(&[b0 + f[0], b0 + f[1], b0 + f[2]]);
                }
            }
        }
    }
    b.mesh()
}

/// A tree's solid shape (world space): the same numbers draw it and collide with it.
pub struct TreeShape {
    pub pos: Vec2,
    pub ground: f32,
    pub trunk_top: f32,
    pub trunk_r: f32,
    /// Crown half extents (x, y, z) and centre height.
    pub crown: Vec3,
    pub crown_y: f32,
    pub color: u32,
    pub conifer: bool,
    pub rot: f32,
}

pub fn tree_shape(h: &Hills, i: i32, j: i32) -> Option<TreeShape> {
    let (p, r, v, conifer) = tree_in_cell(h, i, j)?;
    let ground = h.height(p.x, p.y);
    if ground < 0.5 {
        return None;
    }
    let k = hash(i, j, 77);
    let tall = 0.8 + 0.5 * (k & 0xff) as f32 / 255.0;
    let th = if conifer { 2.0 } else { r * 1.1 * tall + 1.0 };
    let (crown, lift) = if conifer {
        (Vec3::new(r * 1.1, r * 3.6 * tall, r * 1.1), th + r * 1.8 * tall)
    } else {
        (Vec3::new(r, r * 0.85 * tall, r), th + r * 0.55 * tall)
    };
    Some(TreeShape { pos: p, ground, trunk_top: ground + th, trunk_r: 0.18 + r * 0.04, crown, crown_y: ground + lift, color: v, conifer, rot: (k >> 8) as f32 * 1e-4 })
}

/// Sphere vs the trees around p: (normal, depth) of the deepest contact.
pub fn tree_contact(h: &Hills, p: Vec3, radius: f32) -> Option<(Vec3, f32)> {
    let (ci, cj) = ((p.x / TREE_CELL).floor() as i32, (p.z / TREE_CELL).floor() as i32);
    let mut best: Option<(Vec3, f32)> = None;
    for j in cj - 1..=cj + 1 {
        for i in ci - 1..=ci + 1 {
            let Some(t) = tree_shape(h, i, j) else { continue };
            let flat = Vec2::new(p.x, p.z) - t.pos;
            let d = flat.length();
            // trunk
            if p.y > t.ground && p.y < t.trunk_top && d < t.trunk_r + radius {
                let depth = t.trunk_r + radius - d;
                if best.is_none_or(|b| depth > b.1) {
                    let n = if d > 1e-4 { flat / d } else { Vec2::X };
                    best = Some((Vec3::new(n.x, 0.0, n.y), depth));
                }
            }
            // crown: an ellipsoid (conifers are pointier, near enough)
            let e = t.crown * 0.92 + Vec3::splat(radius);
            let rel = Vec3::new(flat.x, p.y - t.crown_y, flat.y);
            let q = rel / e;
            let f = q.length();
            if f < 1.0 {
                let depth = (1.0 - f) * e.min_element();
                if best.is_none_or(|b| depth > b.1) {
                    let n = (rel / (e * e)).normalize_or(Vec3::Y);
                    best = Some((n, depth));
                }
            }
        }
    }
    best
}

fn unit_crown() -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let mut v = vec![Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z];
    let faces = [[2, 4, 0], [2, 0, 5], [2, 5, 1], [2, 1, 4], [3, 0, 4], [3, 5, 0], [3, 1, 5], [3, 4, 1]];
    let mut mid: HashMap<(u32, u32), u32> = HashMap::new();
    let mut out = Vec::new();
    let mut m = |a: u32, b: u32, v: &mut Vec<Vec3>| -> u32 {
        let key = (a.min(b), a.max(b));
        *mid.entry(key).or_insert_with(|| {
            v.push(((v[a as usize] + v[b as usize]) * 0.5).normalize());
            (v.len() - 1) as u32
        })
    };
    for f in faces {
        let (a, b, c) = (f[0], f[1], f[2]);
        let ab = m(a, b, &mut v);
        let bc = m(b, c, &mut v);
        let ca = m(c, a, &mut v);
        out.extend_from_slice(&[[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
    }
    (v, out)
}

fn spawn_tree_tile(commands: &mut Commands, meshes: &mut Assets<Mesh>, mat: &Handle<StandardMaterial>, t: (i32, i32), m: Option<Mesh>, hi: bool) -> Entity {
    let origin = Vec2::new(t.0 as f32, t.1 as f32) * TREE_TILE;
    let mut e = commands.spawn((HillsEntity, crate::world::MapEntity, Transform::from_xyz(origin.x, 0.0, origin.y), Visibility::default()));
    if let Some(m) = m {
        e.insert((Mesh3d(meshes.add(m)), MeshMaterial3d(mat.clone())));
    }
    if !hi || crate::quality::DEV_NO_TREE_SHADOWS.load(std::sync::atomic::Ordering::Relaxed) {
        // far trees: their shadows would be a few texels of the last cascade anyway
        e.insert(NotShadowCaster);
    }
    e.id()
}

// ---------------------------------------------------------------------------
// Static scenery: sea, river, roads, bridges, houses, the launch site
// ---------------------------------------------------------------------------

/// Simple mesh builder with vertex colours.
#[derive(Default)]
struct Builder {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
    uv: Vec<[f32; 2]>,
    idx: Vec<u32>,
}

impl Builder {
    fn quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: Vec3) {
        let n = (b - a).cross(d - a).normalize_or_zero();
        let base = self.pos.len() as u32;
        for p in [a, b, c, d] {
            self.pos.push(p.to_array());
            self.nrm.push(n.to_array());
            self.col.push([color.x, color.y, color.z, 1.0]);
            self.uv.push([0.0, 0.0]);
        }
        self.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: Vec3) {
        let n = (b - a).cross(c - a).normalize_or_zero();
        let base = self.pos.len() as u32;
        for p in [a, b, c] {
            self.pos.push(p.to_array());
            self.nrm.push(n.to_array());
            self.col.push([color.x, color.y, color.z, 1.0]);
            self.uv.push([0.0, 0.0]);
        }
        self.idx.extend_from_slice(&[base, base + 1, base + 2]);
    }
    /// Axis-aligned-in-local-frame box from a centre, half extents and a yaw.
    fn cuboid(&mut self, c: Vec3, half: Vec3, yaw: f32, color: Vec3, top_color: Vec3) {
        let r = Quat::from_rotation_y(yaw);
        let p = |x: f32, y: f32, z: f32| c + r * Vec3::new(x * half.x, y * half.y, z * half.z);
        let (a, b, cc, d) = (p(-1.0, -1.0, 1.0), p(1.0, -1.0, 1.0), p(1.0, 1.0, 1.0), p(-1.0, 1.0, 1.0));
        let (e, f, g, h) = (p(-1.0, -1.0, -1.0), p(1.0, -1.0, -1.0), p(1.0, 1.0, -1.0), p(-1.0, 1.0, -1.0));
        self.quad(a, b, cc, d, color); // +z
        self.quad(f, e, h, g, color); // -z
        self.quad(b, f, g, cc, color); // +x
        self.quad(e, a, d, h, color); // -x
        self.quad(d, cc, g, h, top_color); // top
    }
    /// Split into square tiles (by each triangle's centre; `origin` = where this builder's
    /// positions are measured from): one long mesh (a viaduct, the sea front) is drawn whole
    /// into every shadow cascade it touches, tiles only where they are. Returns each tile's
    /// origin and builder.
    fn split(self, origin: Vec3, tile: f32) -> Vec<(Vec3, Builder)> {
        let mut out: HashMap<(i32, i32), (Builder, HashMap<u32, u32>)> = HashMap::new();
        for t in self.idx.chunks_exact(3) {
            let c = (Vec3::from(self.pos[t[0] as usize]) + Vec3::from(self.pos[t[1] as usize]) + Vec3::from(self.pos[t[2] as usize])) / 3.0 + origin;
            let key = ((c.x / tile).floor() as i32, (c.z / tile).floor() as i32);
            let shift = origin - Vec3::new(key.0 as f32 * tile, 0.0, key.1 as f32 * tile);
            let (b, remap) = out.entry(key).or_default();
            for &i in t {
                let j = *remap.entry(i).or_insert_with(|| {
                    b.pos.push((Vec3::from(self.pos[i as usize]) + shift).to_array());
                    b.nrm.push(self.nrm[i as usize]);
                    b.col.push(self.col[i as usize]);
                    b.uv.push(self.uv[i as usize]);
                    b.pos.len() as u32 - 1
                });
                b.idx.push(j);
            }
        }
        out.into_iter().map(|(k, (b, _))| (Vec3::new(k.0 as f32 * tile, 0.0, k.1 as f32 * tile), b)).collect()
    }
    fn mesh(self) -> Option<Mesh> {
        if self.idx.is_empty() {
            return None;
        }
        Some(
            Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
                .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nrm)
                .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
                .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uv)
                .with_inserted_indices(Indices::U32(self.idx)),
        )
    }
}

fn srgb(r: f32, g: f32, b: f32) -> Vec3 {
    let l = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    Vec3::new(l(r), l(g), l(b))
}

/// One house: plastered walls on a plinth (hillside houses stand on a concrete base), windows,
/// and a hip or gable roof in tile, tin or slate.
fn house(b: &mut Builder, h: &Hills, o: &House, origin: Vec3) {
    match o.kind {
        crate::hills::KIND_HOTEL_WHITE | crate::hills::KIND_HOTEL_GLASS | crate::hills::KIND_HOTEL_PASTEL | crate::hills::KIND_HOTEL_FRAME => return hotel(b, h, o, origin),
        crate::hills::KIND_CRANE => return crane(b, h, o, origin),
        crate::hills::KIND_BOAT => return boat(b, o, origin),
        crate::hills::KIND_EXCAVATOR => return excavator(b, h, o, origin),
        _ => {}
    }
    let s = o.style;
    let walls = [srgb(0.93, 0.92, 0.88), srgb(0.95, 0.93, 0.85), srgb(0.9, 0.88, 0.84), srgb(0.88, 0.85, 0.75), srgb(0.7, 0.69, 0.67), srgb(0.93, 0.85, 0.74), srgb(0.84, 0.87, 0.9), srgb(0.9, 0.8, 0.7), srgb(0.78, 0.84, 0.78), srgb(0.6, 0.6, 0.6)];
    let roofs = [srgb(0.55, 0.2, 0.13), srgb(0.6, 0.25, 0.15), srgb(0.48, 0.18, 0.12), srgb(0.35, 0.35, 0.37), srgb(0.25, 0.42, 0.48), srgb(0.28, 0.4, 0.3), srgb(0.62, 0.32, 0.2), srgb(0.7, 0.72, 0.74)];
    let wall = walls[(s % walls.len() as u32) as usize];
    let roof = roofs[((s / 7) % roofs.len() as u32) as usize];
    let glass = srgb(0.08, 0.09, 0.1);
    let r = Quat::from_rotation_y(o.yaw);
    let half = Vec3::new(o.size.x * 0.5, 0.0, o.size.y * 0.5);
    // floor level: the highest ground under the corners (the downhill side gets a tall plinth)
    let mut floor = f32::MIN;
    let mut low = f32::MAX;
    for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let p = o.pos + r * Vec3::new(x * half.x, 0.0, z * half.z);
        let g = h.height(p.x, p.z);
        floor = floor.max(g);
        low = low.min(g);
    }
    let storey = 3.0;
    let height = storey * o.floors as f32;
    let c = Vec3::new(o.pos.x, 0.0, o.pos.z) - origin;
    if floor - low > 0.3 || o.block {
        let ph = (floor - low) + 0.6;
        b.cuboid(c + Vec3::Y * (floor - ph * 0.5 + 0.3), Vec3::new(half.x + 0.05, ph * 0.5, half.z + 0.05), o.yaw, srgb(0.55, 0.54, 0.52), srgb(0.55, 0.54, 0.52));
    }
    let base = floor + 0.3;
    b.cuboid(c + Vec3::Y * (base + height * 0.5), Vec3::new(half.x, height * 0.5, half.z), o.yaw, wall, if o.block { srgb(0.45, 0.45, 0.45) } else { wall });
    // windows on the long sides and the ends
    let win = |b: &mut Builder, along: Vec3, out: Vec3, len: f32, centre: Vec3| {
        let n = ((len - 2.0) / 3.2).floor().max(1.0) as i32;
        for fl in 0..o.floors {
            let y = base + fl as f32 * storey + 1.0;
            for k in 0..n {
                let t = (k as f32 + 0.5) / n as f32 - 0.5;
                let m = centre + along * (t * (len - 2.0)) + out * 0.04 + Vec3::Y * y;
                let (w2, hh) = (0.6, 1.3);
                b.quad(m - along * w2, m + along * w2, m + along * w2 + Vec3::Y * hh, m - along * w2 + Vec3::Y * hh, glass);
            }
        }
    };
    let ax = r * Vec3::X;
    let az = r * Vec3::Z;
    win(b, ax, az, o.size.x, c + az * half.z);
    win(b, -ax, -az, o.size.x, c - az * half.z);
    win(b, -az, ax, o.size.y, c + ax * half.x);
    win(b, az, -ax, o.size.y, c - ax * half.x);
    if o.block {
        return;
    }
    // roof: overhang, hip (pyramid-ish) or gable
    let top = base + height;
    let over = 0.6;
    let hx = half.x + over;
    let hz = half.z + over;
    let rise = 1.4 + 0.5 * o.size.y * 0.1 + (s % 3) as f32 * 0.3;
    let p = |x: f32, y: f32, z: f32| c + r * Vec3::new(x, 0.0, z) + Vec3::Y * y;
    let eave = top - 0.15;
    let (a, bb, cc, d) = (p(-hx, eave, hz), p(hx, eave, hz), p(hx, eave, -hz), p(-hx, eave, -hz));
    if (s / 3) % 3 == 0 {
        // gable along x
        let (e, f) = (p(-hx, top + rise, 0.0), p(hx, top + rise, 0.0));
        b.quad(a, bb, f, e, roof);
        b.quad(cc, d, e, f, roof);
        b.tri(bb, cc, f, wall);
        b.tri(d, a, e, wall);
    } else {
        // hip roof with a short ridge
        let ridge = (hx - hz).max(0.0) * 0.9;
        let (e, f) = (p(-ridge, top + rise, 0.0), p(ridge, top + rise, 0.0));
        b.quad(a, bb, f, e, roof);
        b.quad(cc, d, e, f, roof);
        b.tri(bb, cc, f, roof * 0.92);
        b.tri(d, a, e, roof * 0.92);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_static(
    commands: &mut Commands,
    h: &Arc<Hills>,
    meshes: &mut Assets<Mesh>,
    mats: &mut Assets<StandardMaterial>,
    water_mats: &mut Assets<crate::terrain::WaterMaterial>,
    images: &mut Assets<Image>,
) {
    let vc = mats.add(StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.8, reflectance: 0.3, ..default() });

    // houses, merged per 250 m tile: small enough that each shadow cascade (the nearest is a few
    // tens of metres across) only draws the houses actually in it, not a whole square kilometre
    const TILE: f32 = 250.0;
    let mut tiles: HashMap<(i32, i32), Builder> = HashMap::new();
    for o in &h.houses {
        let t = ((o.pos.x / TILE).floor() as i32, (o.pos.z / TILE).floor() as i32);
        let origin = Vec3::new(t.0 as f32 * TILE, 0.0, t.1 as f32 * TILE);
        house(tiles.entry(t).or_default(), h, o, origin);
    }
    // a resort's sea front and stone pines (per tile too)
    if let Some(rs) = &h.resort {
        for (k, (base, ht)) in rs.pines.iter().enumerate() {
            let t = ((base.x / TILE).floor() as i32, (base.z / TILE).floor() as i32);
            let origin = Vec3::new(t.0 as f32 * TILE, 0.0, t.1 as f32 * TILE);
            pine(tiles.entry(t).or_default(), *base - origin, *ht, k as u32);
        }
        let mut front = Builder::default();
        let o = Vec3::new(h.coast_x(rs.z0), 0.0, rs.z0);
        resort_front(&mut front, h, o);
        gravel_heaps(&mut front, h, o);
        for (to, part) in front.split(o, TILE) {
            if let Some(m) = part.mesh() {
                commands.spawn((HillsEntity, crate::world::MapEntity, Mesh3d(meshes.add(m)), MeshMaterial3d(vc.clone()), Transform::from_translation(to)));
            }
        }
    }
    for (t, b) in tiles {
        if let Some(m) = b.mesh() {
            commands.spawn((HillsEntity, crate::world::MapEntity, Mesh3d(meshes.add(m)), MeshMaterial3d(vc.clone()), Transform::from_xyz(t.0 as f32 * TILE, 0.0, t.1 as f32 * TILE)));
        }
    }

    // roads: asphalt ribbons (markings in the texture), bridges where they leave the ground
    let road_tex = images.add(road_texture());
    let road_mat = mats.add(StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: Some(road_tex),
        perceptual_roughness: 0.85,
        reflectance: 0.3,
        depth_bias: 60.0,
        ..default()
    });
    let concrete = srgb(0.62, 0.61, 0.58);
    for road in &h.roads {
        let mut b = Builder::default();
        let mut bridge = Builder::default();
        let pts = &road.pts;
        let o = pts[0];
        let half = road.width * 0.5;
        // u: 0..1 across (texture rows: motorway uses the left half, roads the right)
        let (u0, u1) = match road.kind {
            RoadKind::Motorway => (0.0, 0.5),
            _ => (0.5, 1.0),
        };
        let mut vlen = 0.0;
        let mut last_pillar = -100.0;
        let mut was_tunnel = false;
        for i in 0..pts.len() {
            let dir = (pts[(i + 1).min(pts.len() - 1)] - pts[i.saturating_sub(1)]).with_y(0.0).normalize_or_zero();
            let side = Vec3::new(-dir.z, 0.0, dir.x);
            if i > 0 {
                vlen += pts[i].distance(pts[i - 1]);
            }
            let c = pts[i] - o;
            b.pos.push((c - side * half).to_array());
            b.pos.push((c + side * half).to_array());
            b.nrm.extend_from_slice(&[[0.0, 1.0, 0.0]; 2]);
            b.col.extend_from_slice(&[[1.0; 4]; 2]);
            let v = vlen / (road.width * 2.0);
            b.uv.push([u0, v]);
            b.uv.push([u1, v]);
            let p = pts[i];
            let ground = h.height_natural(p.x, p.z);
            let over_river = h.river_at(Vec2::new(p.x, p.z)).is_some_and(|r| r.dist < r.gravel * 0.5 + 8.0);
            let clear = if over_river { (p.y - ground).max(3.5) } else { p.y - ground };
            let in_tunnel = clear < -19.0;
            if i > 0 && !in_tunnel && !was_tunnel {
                let k = (i as u32 - 1) * 2;
                b.idx.extend_from_slice(&[k, k + 1, k + 2, k + 1, k + 3, k + 2]);
            }
            // a tunnel portal where the road goes into the hill
            if i > 0 && in_tunnel != was_tunnel {
                let at = c + Vec3::Y * 3.5;
                bridge.cuboid(at, Vec3::new(half + 2.0, 4.5, 1.2), dir.x.atan2(dir.z), concrete, concrete);
            }
            was_tunnel = in_tunnel;
            // bridge deck sides and pillars where the road is well above the natural ground
            if clear > 3.0 && i > 0 {
                let q = pts[i - 1] - o;
                let qside = {
                    let d = (pts[i] - pts[i - 1]).with_y(0.0).normalize_or_zero();
                    Vec3::new(-d.z, 0.0, d.x)
                };
                let deck = 1.4;
                for sgn in [-1.0f32, 1.0] {
                    let (a, bb) = (q + qside * sgn * (half + 0.3), c + side * sgn * (half + 0.3));
                    let (ta, tb) = (a + Vec3::Y * 0.9, bb + Vec3::Y * 0.9);
                    let (da, db) = (a - Vec3::Y * deck, bb - Vec3::Y * deck);
                    if sgn > 0.0 {
                        bridge.quad(da, db, tb, ta, concrete);
                    } else {
                        bridge.quad(db, da, ta, tb, concrete);
                    }
                }
                // underside
                bridge.quad(q + qside * (half + 0.3) - Vec3::Y * deck, c + side * (half + 0.3) - Vec3::Y * deck, c - side * (half + 0.3) - Vec3::Y * deck, q - qside * (half + 0.3) - Vec3::Y * deck, concrete * 0.6);
                if vlen - last_pillar > 38.0 && clear > 4.0 {
                    last_pillar = vlen;
                    let cols: &[f32] = if road.kind == RoadKind::Motorway { &[-0.6, 0.6] } else { &[0.0] };
                    for &f in cols {
                        let at = c + side * half * f;
                        let ph = clear + 2.0;
                        bridge.cuboid(at - Vec3::Y * (ph * 0.5 + deck * 0.5), Vec3::new(0.9, ph * 0.5, 0.9), dir.x.atan2(dir.z), concrete * 0.85, concrete * 0.85);
                    }
                }
            }
        }
        if let Some(m) = b.mesh() {
            commands.spawn((HillsEntity, crate::world::MapEntity, Mesh3d(meshes.add(m)), MeshMaterial3d(road_mat.clone()), Transform::from_translation(o), NotShadowCaster));
        }
        for (to, part) in bridge.split(o, 250.0) {
            if let Some(m) = part.mesh() {
                commands.spawn((HillsEntity, crate::world::MapEntity, Mesh3d(meshes.add(m)), MeshMaterial3d(vc.clone()), Transform::from_translation(to)));
            }
        }
    }

    // rivers: a water ribbon at the water level, a little wider than the channel
    let one = images.add(depth_pixel(2.2));
    let river_mat = water_mats.add(crate::terrain::WaterMaterial {
        base: StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.08, reflectance: 0.3, ..default() },
        extension: crate::terrain::WaterExt {
            params: crate::terrain::WaterParams { a: Vec4::new(-1000.0, 1.0e6, 16.0, 0.0), b: Vec4::ZERO, c: Vec4::ZERO },
            depth: one,
        },
    });
    for rv in &h.rivers {
        let mut b = Builder::default();
        let o = Vec3::new(rv.pts[0].x, 0.0, rv.pts[0].y);
        for i in 0..rv.pts.len() {
            let d = (rv.pts[(i + 1).min(rv.pts.len() - 1)] - rv.pts[i.saturating_sub(1)]).normalize_or_zero();
            let side = Vec3::new(-d.y, 0.0, d.x);
            let c = Vec3::new(rv.pts[i].x, rv.level[i], rv.pts[i].y) - o;
            let w = rv.width[i] * 0.5 + 1.5;
            b.pos.push((c - side * w).to_array());
            b.pos.push((c + side * w).to_array());
            b.nrm.extend_from_slice(&[[0.0, 1.0, 0.0]; 2]);
            b.col.extend_from_slice(&[[1.0; 4]; 2]);
            b.uv.extend_from_slice(&[[0.0, 0.0]; 2]);
            if i > 0 {
                let k = (i as u32 - 1) * 2;
                b.idx.extend_from_slice(&[k, k + 1, k + 2, k + 1, k + 3, k + 2]);
            }
        }
        if let Some(m) = b.mesh() {
            commands.spawn((HillsEntity, crate::world::MapEntity, Mesh3d(meshes.add(m)), MeshMaterial3d(river_mat.clone()), Transform::from_translation(o), NotShadowCaster));
        }
    }

    // the launch site: pampas grass, a parked car, a power pole (not on a beach)
    if h.def.launch == "beach" {
        return;
    }
    let mut b = Builder::default();
    let sp = h.spawn;
    let mut rng = 12345u32;
    let mut rand = || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng as f32 / u32::MAX as f32
    };
    let plume = srgb(0.86, 0.8, 0.68);
    let stalk = srgb(0.55, 0.5, 0.33);
    let leaf = srgb(0.42, 0.42, 0.25);
    for _ in 0..120 {
        let a = rand() * std::f32::consts::TAU;
        let d = 7.0 + rand() * 45.0;
        let at = Vec2::new(sp.x, sp.z) + Vec2::new(a.cos(), a.sin()) * d;
        let g = h.height(at.x, at.y);
        let base = Vec3::new(at.x, g, at.y) - sp;
        // a clump: leaves arching out, then tall stalks with plumes
        for k in 0..10 {
            let a2 = rand() * std::f32::consts::TAU;
            let dir = Vec3::new(a2.cos(), 0.0, a2.sin());
            let side = Vec3::new(-dir.z, 0.0, dir.x) * 0.05;
            let len = 0.9 + rand() * 0.6;
            let tip = base + dir * len * 0.8 + Vec3::Y * len * 0.6;
            b.tri(base - side, base + side, tip, leaf);
            b.tri(base + side, base - side, tip, leaf);
            if k < 5 {
                let lean = dir * (0.2 + rand() * 0.4);
                let top = base + lean + Vec3::Y * (1.6 + rand() * 0.9);
                let s2 = Vec3::new(-dir.z, 0.0, dir.x) * 0.012;
                b.quad(base - s2, base + s2, top + s2, top - s2, stalk);
                b.quad(base + s2, base - s2, top - s2, top + s2, stalk);
                // plume: a feathery spindle (two crossed blades)
                let pl = top + lean * 0.3 + Vec3::Y * 0.55;
                for w in [Vec3::new(-dir.z, 0.0, dir.x) * 0.09, dir * 0.09] {
                    b.quad(top - w, top + w, pl + w * 0.3, pl - w * 0.3, plume);
                    b.quad(top + w, top - w, pl - w * 0.3, pl + w * 0.3, plume);
                }
            }
        }
    }
    // a dark SUV parked by the road below the top, and a wooden pole
    if let Some((_, _, ri)) = h.road_at(Vec2::new(sp.x, sp.z)) {
        let road = &h.roads[ri];
        let near = road.pts.iter().min_by(|a, b| a.distance(sp).total_cmp(&b.distance(sp))).copied().unwrap_or(sp);
        let to = (sp - near).with_y(0.0).normalize_or_zero();
        let at = near + to * (road.width * 0.5 + 2.5);
        let g = h.height(at.x, at.z);
        let yaw = to.x.atan2(to.z) + std::f32::consts::FRAC_PI_2;
        let c = Vec3::new(at.x, g, at.z) - sp;
        let body = srgb(0.12, 0.14, 0.16);
        b.cuboid(c + Vec3::Y * 0.75, Vec3::new(0.95, 0.42, 2.3), yaw, body, body);
        b.cuboid(c + Vec3::Y * 1.45 - Quat::from_rotation_y(yaw) * Vec3::Z * 0.2, Vec3::new(0.85, 0.32, 1.5), yaw, srgb(0.05, 0.06, 0.07), body);
        for (x, z) in [(-0.9, 1.4), (0.9, 1.4), (-0.9, -1.4), (0.9, -1.4)] {
            b.cuboid(c + Quat::from_rotation_y(yaw) * Vec3::new(x, 0.36, z), Vec3::new(0.14, 0.36, 0.36), yaw, srgb(0.02, 0.02, 0.02), srgb(0.02, 0.02, 0.02));
        }
        let pole = c + Quat::from_rotation_y(yaw) * Vec3::new(4.0, 0.0, 6.0);
        b.cuboid(pole + Vec3::Y * 4.5, Vec3::new(0.13, 4.5, 0.13), 0.0, srgb(0.3, 0.24, 0.17), srgb(0.3, 0.24, 0.17));
        b.cuboid(pole + Vec3::Y * 8.6, Vec3::new(0.08, 0.08, 0.9), yaw, srgb(0.3, 0.24, 0.17), srgb(0.3, 0.24, 0.17));
    }
    if let Some(m) = b.mesh() {
        let mat = mats.add(StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.85, double_sided: true, cull_mode: None, ..default() });
        commands.spawn((HillsEntity, crate::world::MapEntity, Mesh3d(meshes.add(m)), MeshMaterial3d(mat), Transform::from_translation(sp)));
    }
}

/// 1x1 depth texture for the river water (a constant depth).
fn depth_pixel(depth: f32) -> Image {
    let v = crate::terrain::f16_bits((depth / 16.0).clamp(0.0, 1.0));
    let mut img = Image::new(
        Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2,
        v.to_le_bytes().to_vec(),
        TextureFormat::R16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.sampler = ImageSampler::linear();
    img
}

/// Asphalt with markings: left half = motorway (two carriageways, dashed lanes, central
/// reservation), right half = a two-lane road with a dashed centre line and worn edges.
fn road_texture() -> Image {
    const W: usize = 512;
    const H: usize = 256;
    let mut levels: Vec<Vec<Vec3>> = vec![(0..W * H)
        .map(|k| {
            let (x, y) = (k % W, k / W);
            let (u, v) = ((x as f32 + 0.5) / W as f32, (y as f32 + 0.5) / H as f32);
            let grit = 0.85 + 0.15 * perlin(Vec2::new(x as f32, y as f32) * 0.35, 3) + 0.08 * perlin(Vec2::new(x as f32, y as f32) * 0.05, 4);
            let asphalt = Vec3::new(0.11, 0.11, 0.115) * grit;
            let white = Vec3::splat(0.75);
            let mut c = asphalt;
            if u < 0.5 {
                let a = u * 2.0; // 0..1 across the motorway
                let edge = |p: f32, w: f32| (a - p).abs() < w;
                if edge(0.03, 0.006) || edge(0.97, 0.006) || edge(0.46, 0.005) || edge(0.54, 0.005) {
                    c = white;
                }
                for lane in [0.165, 0.31, 0.69, 0.835] {
                    if edge(lane, 0.004) && (v * 4.0).fract() < 0.4 {
                        c = white;
                    }
                }
                if a > 0.47 && a < 0.53 {
                    c = Vec3::new(0.3, 0.32, 0.28) * grit; // central barrier strip
                }
            } else {
                let a = (u - 0.5) * 2.0;
                if (a - 0.5).abs() < 0.012 && (v * 2.0).fract() < 0.5 {
                    c = white * 0.85;
                }
                if a < 0.06 || a > 0.94 {
                    c = asphalt * 1.4 + Vec3::new(0.05, 0.04, 0.02); // crumbling edges
                }
            }
            c
        })
        .collect()];
    let (mut w, mut hgt) = (W, H);
    while w > 1 && hgt > 1 {
        let prev = levels.last().unwrap();
        let (nw, nh) = (w / 2, hgt / 2);
        let next = (0..nw * nh)
            .map(|k| {
                let (x, y) = (k % nw * 2, k / nw * 2);
                (prev[y * w + x] + prev[y * w + x + 1] + prev[(y + 1) * w + x] + prev[(y + 1) * w + x + 1]) * 0.25
            })
            .collect();
        levels.push(next);
        w = nw;
        hgt = nh;
    }
    let to8 = |c: f32| {
        let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        (s.clamp(0.0, 1.0) * 255.0) as u8
    };
    let data: Vec<u8> = levels.iter().flatten().flat_map(|c| [to8(c.x), to8(c.y), to8(c.z), 255]).collect();
    let mut img = Image::new(Extent3d { width: W as u32, height: H as u32, depth_or_array_layers: 1 }, TextureDimension::D2, data, TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::RENDER_WORLD);
    img.texture_descriptor.mip_level_count = levels.len() as u32;
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 16,
        ..default()
    });
    img
}


// ---------------------------------------------------------------------------
// Seaside resort: hotels, cranes, boats, the excavator, the promenade, stone pines
// ---------------------------------------------------------------------------

/// The ground under a footprint: (highest, lowest).
fn footprint_ground(h: &Hills, o: &House) -> (f32, f32) {
    let r = Quat::from_rotation_y(o.yaw);
    let half = Vec3::new(o.size.x * 0.5, 0.0, o.size.y * 0.5);
    let (mut hi, mut lo) = (f32::MIN, f32::MAX);
    for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (0.0, 0.0)] {
        let p = o.pos + r * Vec3::new(x * half.x, 0.0, z * half.z);
        let g = h.height(p.x, p.z);
        hi = hi.max(g);
        lo = lo.min(g);
    }
    (hi, lo)
}

/// A hotel tower facing the sea (its local -x side): white with balcony bands, a glass
/// curtain wall, pastel render with a window grid, or a bare concrete frame going up.
fn hotel(b: &mut Builder, h: &Hills, o: &House, origin: Vec3) {
    use crate::hills::{KIND_HOTEL_FRAME, KIND_HOTEL_GLASS, KIND_HOTEL_PASTEL};
    let s = o.style;
    let r = Quat::from_rotation_y(o.yaw);
    let ax = r * Vec3::X; // inland
    let az = r * Vec3::Z; // along the coast
    let (hx, hz) = (o.size.x * 0.5, o.size.y * 0.5);
    let (floor, low) = footprint_ground(h, o);
    let c = Vec3::new(o.pos.x, 0.0, o.pos.z) - origin;
    let storey = 3.1;
    let base = floor + 0.4;
    let height = storey * o.floors as f32;
    let concrete = srgb(0.62, 0.61, 0.58);
    // plinth down to the lowest ground
    b.cuboid(c + Vec3::Y * ((floor + low) * 0.5 - 0.4), Vec3::new(hx + 0.3, (floor - low) * 0.5 + 1.2, hz + 0.3), o.yaw, srgb(0.5, 0.49, 0.47), srgb(0.5, 0.49, 0.47));
    let glass = [srgb(0.2, 0.25, 0.3), srgb(0.16, 0.2, 0.24), srgb(0.26, 0.3, 0.33)][(s % 3) as usize];
    if o.kind == KIND_HOTEL_FRAME {
        // slabs and columns; the lowest floors bricked in, the top ones not yet poured
        let built = (o.floors as f32 * (0.6 + 0.35 * ((s % 7) as f32 / 7.0))) as u32;
        let cols_x = ((o.size.x / 6.0).ceil() as i32).max(2);
        let cols_z = ((o.size.y / 6.0).ceil() as i32).max(2);
        for fl in 0..=built {
            let y = base + fl as f32 * storey;
            b.cuboid(c + Vec3::Y * y, Vec3::new(hx, 0.12, hz), o.yaw, concrete, concrete);
            if fl == built {
                break;
            }
            for i in 0..=cols_x {
                for j in 0..=cols_z {
                    if i != 0 && i != cols_x && j != 0 && j != cols_z && (i + j) % 2 == 1 {
                        continue;
                    }
                    let at = c + ax * (-hx + i as f32 * o.size.x / cols_x as f32) + az * (-hz + j as f32 * o.size.y / cols_z as f32);
                    b.cuboid(at + Vec3::Y * (y + storey * 0.5), Vec3::new(0.25, storey * 0.5, 0.25), o.yaw, concrete * 0.95, concrete);
                }
            }
            if fl < built / 3 {
                // brick infill with dark window holes
                let brick = srgb(0.5, 0.3, 0.24);
                b.cuboid(c + Vec3::Y * (y + storey * 0.5), Vec3::new(hx - 0.3, storey * 0.5 - 0.15, hz - 0.3), o.yaw, brick, brick);
            }
        }
        // the lift core sticking up
        b.cuboid(c + Vec3::Y * (base + built as f32 * storey + 3.0), Vec3::new(2.5, 3.0, 3.0), o.yaw, concrete * 0.9, concrete);
        return;
    }
    let (wall, band) = match o.kind {
        KIND_HOTEL_GLASS => {
            let tints = [srgb(0.22, 0.3, 0.36), srgb(0.3, 0.36, 0.38), srgb(0.18, 0.24, 0.3)];
            (tints[(s % 3) as usize], srgb(0.85, 0.86, 0.86))
        }
        KIND_HOTEL_PASTEL => {
            let p = [srgb(0.93, 0.7, 0.62), srgb(0.95, 0.85, 0.65), srgb(0.75, 0.83, 0.86), srgb(0.9, 0.62, 0.55), srgb(0.86, 0.88, 0.8)];
            (p[(s % 5) as usize], srgb(0.95, 0.95, 0.93))
        }
        _ => {
            let w = [srgb(0.94, 0.94, 0.92), srgb(0.92, 0.9, 0.85), srgb(0.88, 0.89, 0.9)];
            (w[(s % 3) as usize], srgb(0.96, 0.96, 0.95))
        }
    };
    b.cuboid(c + Vec3::Y * (base + height * 0.5), Vec3::new(hx, height * 0.5, hz), o.yaw, wall, srgb(0.5, 0.5, 0.5));
    // rooftop: lift housing and a parapet
    b.cuboid(c + ax * (hx * 0.3) + Vec3::Y * (base + height + 1.6), Vec3::new(2.2, 1.6, 3.0), o.yaw, band, band);
    let face = |b: &mut Builder, along: Vec3, out: Vec3, len: f32, centre: Vec3, sea: bool| {
        let n = ((len - 1.0) / 3.4).floor().max(1.0) as i32;
        for fl in 0..o.floors {
            let y = base + fl as f32 * storey;
            if o.kind == KIND_HOTEL_GLASS {
                // floor lines on the glass
                let m = centre + out * 0.03 + Vec3::Y * (y + 0.05);
                b.quad(m - along * len * 0.5, m + along * len * 0.5, m + along * len * 0.5 + Vec3::Y * 0.35, m - along * len * 0.5 + Vec3::Y * 0.35, band);
                continue;
            }
            for k in 0..n {
                let t = (k as f32 + 0.5) / n as f32 - 0.5;
                let m = centre + along * (t * (len - 1.0)) + out * 0.04 + Vec3::Y * (y + 0.8);
                let (w2, hh) = (0.75, 1.7);
                b.quad(m - along * w2, m + along * w2, m + along * w2 + Vec3::Y * hh, m - along * w2 + Vec3::Y * hh, glass);
            }
            // balconies along the sea side (white: every floor; pastel: some)
            if sea && fl > 0 && (o.kind != KIND_HOTEL_PASTEL || (s + fl) % 3 != 0) {
                let at = centre + out * 0.7 + Vec3::Y * (y + 0.05);
                let yaw = along.x.atan2(along.z);
                b.cuboid(at, Vec3::new(0.7, 0.1, len * 0.47), yaw, band, band);
                // railing: a glass/steel strip
                let rail = at + out * 0.65 + Vec3::Y * 0.5;
                b.quad(rail - along * len * 0.47 - Vec3::Y * 0.45, rail + along * len * 0.47 - Vec3::Y * 0.45, rail + along * len * 0.47 + Vec3::Y * 0.45, rail - along * len * 0.47 + Vec3::Y * 0.45, srgb(0.55, 0.6, 0.62));
            }
        }
    };
    face(b, az, -ax, o.size.y, c - ax * hx, true);
    face(b, -az, ax, o.size.y, c + ax * hx, false);
    face(b, ax, az, o.size.x, c + az * hz, false);
    face(b, -ax, -az, o.size.x, c - az * hz, false);
}

/// A tower crane: lattice mast, jib with trolley, counter jib and counterweights, cab.
fn crane(b: &mut Builder, h: &Hills, o: &House, origin: Vec3) {
    let c = Vec3::new(o.pos.x, h.height(o.pos.x, o.pos.z), o.pos.z) - origin;
    let height = 3.1 * o.floors as f32;
    let col = if o.style % 2 == 0 { srgb(0.9, 0.72, 0.1) } else { srgb(0.85, 0.85, 0.82) };
    let w = 0.8;
    // corner posts and cross bracing
    for (x, z) in [(-w, -w), (w, -w), (w, w), (-w, w)] {
        b.cuboid(c + Vec3::new(x, height * 0.5, z), Vec3::new(0.09, height * 0.5, 0.09), 0.0, col, col);
    }
    let mut y = 0.0;
    while y < height {
        for (a0, a1) in [(Vec3::new(-w, 0.0, -w), Vec3::new(w, 0.0, -w)), (Vec3::new(w, 0.0, -w), Vec3::new(w, 0.0, w)), (Vec3::new(w, 0.0, w), Vec3::new(-w, 0.0, w)), (Vec3::new(-w, 0.0, w), Vec3::new(-w, 0.0, -w))] {
            let (p0, p1) = (c + a0 + Vec3::Y * y, c + a1 + Vec3::Y * (y + 2.4));
            let n = (a1 - a0).normalize().cross(Vec3::Y) * 0.0;
            let t = Vec3::Y * 0.06;
            b.quad(p0 - t + n, p1 - t + n, p1 + t + n, p0 + t + n, col);
            b.quad(p1 - t, p0 - t, p0 + t, p1 + t, col);
        }
        y += 2.4;
    }
    let r = Quat::from_rotation_y(o.yaw);
    let fwd = r * Vec3::Z;
    let top = c + Vec3::Y * height;
    // jib and counter jib
    b.cuboid(top + fwd * 20.0 + Vec3::Y * 0.6, Vec3::new(0.6, 0.6, 21.0), o.yaw, col, col);
    b.cuboid(top - fwd * 7.0 + Vec3::Y * 0.6, Vec3::new(0.7, 0.5, 7.0), o.yaw, col, col);
    b.cuboid(top - fwd * 12.0 + Vec3::Y * 0.2, Vec3::new(1.2, 1.2, 1.6), o.yaw, srgb(0.5, 0.5, 0.5), srgb(0.5, 0.5, 0.5));
    // apex and the cab
    b.cuboid(top + Vec3::Y * 3.5, Vec3::new(0.4, 3.0, 0.4), o.yaw, col, col);
    b.cuboid(top + fwd * 1.4 - Vec3::Y * 0.6, Vec3::new(0.9, 0.9, 0.9), o.yaw, srgb(0.15, 0.18, 0.2), col);
    // the hook block on its cable
    let hook = top + fwd * (12.0 + (o.style % 20) as f32);
    let drop = 6.0 + (o.style % 13) as f32 * 2.0;
    b.cuboid(hook - Vec3::Y * drop * 0.5, Vec3::new(0.03, drop * 0.5, 0.03), 0.0, srgb(0.1, 0.1, 0.1), srgb(0.1, 0.1, 0.1));
    b.cuboid(hook - Vec3::Y * drop, Vec3::new(0.3, 0.4, 0.3), 0.0, srgb(0.9, 0.5, 0.1), srgb(0.9, 0.5, 0.1));
}

/// A fishing boat (red hull, white superstructure) afloat at sea level.
fn boat(b: &mut Builder, o: &House, origin: Vec3) {
    let c = Vec3::new(o.pos.x, 0.0, o.pos.z) - origin;
    let r = Quat::from_rotation_y(o.yaw);
    let (hw, hl) = (o.size.x * 0.5, o.size.y * 0.5);
    let p = |x: f32, y: f32, z: f32| c + r * Vec3::new(x, y, z);
    let red = srgb(0.62, 0.1, 0.08);
    let white = srgb(0.92, 0.92, 0.9);
    // hull: sides tapering to the bow, a flat transom
    let (keel, deck) = (-1.6, 1.6);
    let bow = hl;
    let sides = [(-hw, -hl), (-hw, hl * 0.45), (0.0, bow), (hw, hl * 0.45), (hw, -hl)];
    for k in 0..sides.len() - 1 {
        let (x0, z0) = sides[k];
        let (x1, z1) = sides[k + 1];
        b.quad(p(x0 * 0.7, keel, z0), p(x1 * 0.7, keel, z1), p(x1, 0.2, z1), p(x0, 0.2, z0), red);
        b.quad(p(x0, 0.2, z0), p(x1, 0.2, z1), p(x1, deck + if k == 1 || k == 2 { 0.6 } else { 0.0 }, z1), p(x0, deck + if k == 1 || k == 2 { 0.6 } else { 0.0 }, z0), white);
    }
    b.quad(p(hw, keel, -hl), p(-hw, keel, -hl), p(-hw, deck, -hl), p(hw, deck, -hl), white);
    // deck
    b.quad(p(-hw, deck, -hl), p(hw, deck, -hl), p(hw, deck, hl * 0.45), p(-hw, deck, hl * 0.45), srgb(0.45, 0.42, 0.38));
    // superstructure and wheelhouse, a mast and a boom
    b.cuboid(p(0.0, deck + 1.5, -hl * 0.35), Vec3::new(hw * 0.8, 1.5, hl * 0.28), o.yaw, white, white);
    b.cuboid(p(0.0, deck + 4.1, -hl * 0.4), Vec3::new(hw * 0.65, 1.1, hl * 0.16), o.yaw, white, srgb(0.3, 0.3, 0.3));
    b.cuboid(p(0.0, deck + 4.3, -hl * 0.4 + hl * 0.165), Vec3::new(hw * 0.6, 0.45, 0.02), o.yaw, srgb(0.06, 0.08, 0.1), srgb(0.06, 0.08, 0.1));
    b.cuboid(p(0.0, deck + 7.5, -hl * 0.1), Vec3::new(0.12, 3.5, 0.12), o.yaw, white, white);
    b.cuboid(p(0.0, deck + 5.0, hl * 0.2), Vec3::new(0.1, 0.1, hl * 0.3), o.yaw, srgb(0.85, 0.55, 0.1), srgb(0.85, 0.55, 0.1));
}

/// A yellow tracked excavator, boom out over the gravel.
fn excavator(b: &mut Builder, h: &Hills, o: &House, origin: Vec3) {
    let g = h.height(o.pos.x, o.pos.z);
    let c = Vec3::new(o.pos.x, g, o.pos.z) - origin;
    let r = Quat::from_rotation_y(o.yaw);
    let p = |x: f32, y: f32, z: f32| c + r * Vec3::new(x, y, z);
    let yellow = srgb(0.95, 0.72, 0.06);
    let dark = srgb(0.08, 0.08, 0.08);
    for sx in [-1.25f32, 1.25] {
        b.cuboid(p(sx, 0.45, 0.0), Vec3::new(0.38, 0.45, 2.3), o.yaw, dark, dark);
    }
    b.cuboid(p(0.0, 1.35, -0.3), Vec3::new(1.3, 0.5, 1.7), o.yaw, yellow, yellow);
    b.cuboid(p(0.0, 1.35, -1.9), Vec3::new(1.25, 0.55, 0.35), o.yaw, srgb(0.2, 0.2, 0.2), yellow);
    // cab with glass
    b.cuboid(p(-0.55, 2.55, 0.6), Vec3::new(0.5, 0.75, 0.6), o.yaw, srgb(0.15, 0.2, 0.22), yellow);
    // boom up and out, the arm down, the bucket
    let (s0, s1, s2) = (p(0.4, 1.9, 1.0), p(0.4, 4.6, 3.8), p(0.4, 1.0, 6.0));
    for (a, bb, w) in [(s0, s1, 0.32f32), (s1, s2, 0.24)] {
        let d = (bb - a).normalize();
        let side = (r * Vec3::X) * w;
        let up = d.cross(r * Vec3::X).normalize() * w;
        b.quad(a - side - up, bb - side - up, bb - side + up, a - side + up, yellow);
        b.quad(a + side + up, bb + side + up, bb + side - up, a + side - up, yellow);
        b.quad(a - side + up, bb - side + up, bb + side + up, a + side + up, yellow);
        b.quad(a + side - up, bb + side - up, bb - side - up, a - side - up, yellow);
    }
    b.cuboid(s2 - Vec3::Y * 0.4, Vec3::new(0.6, 0.45, 0.5), o.yaw, dark, dark);
}

/// The resort's sea front: stepped seawall with stepped buttresses, the promenade (paving,
/// a red cycle lane, lamps, benches), the boulevard's landward pavement.
fn resort_front(b: &mut Builder, h: &Hills, origin: Vec3) {
    use crate::hills::Resort;
    let Some(rs) = &h.resort else { return };
    let bw = rs.beach;
    let at = |z: f32, d: f32, y: f32| Vec3::new(h.coast_x(z) + bw + d, y, z) - origin;
    let concrete = srgb(0.58, 0.57, 0.54);
    let step = 4.0;
    let n = ((rs.z1 - rs.z0) / step) as i32;
    let steps = 6;
    let paving = srgb(0.66, 0.64, 0.6);
    let lane = srgb(0.55, 0.2, 0.15);
    let pave = srgb(0.6, 0.6, 0.58);
    for i in 0..n {
        let (za, zb) = (rs.z0 + i as f32 * step, rs.z0 + (i + 1) as f32 * step);
        if h.river_at(Vec2::new(h.coast_x(za) + bw, za)).is_some_and(|r| r.dist < r.gravel * 0.5 + 20.0) {
            continue;
        }
        // the stepped revetment: risers and treads from the beach up to the promenade
        for k in 0..steps {
            let (d0, d1) = (Resort::WALL * k as f32 / steps as f32, Resort::WALL * (k + 1) as f32 / steps as f32);
            let (y0, y1) = (2.2 + (Resort::TOP - 2.2) * k as f32 / steps as f32 - 0.3, 2.2 + (Resort::TOP - 2.2) * (k + 1) as f32 / steps as f32);
            let shade = if k % 2 == 0 { 1.0 } else { 0.94 };
            b.quad(at(za, d0, y0), at(zb, d0, y0), at(zb, d0, y1), at(za, d0, y1), concrete * 0.85 * shade);
            b.quad(at(za, d0, y1), at(zb, d0, y1), at(zb, d1, y1), at(za, d1, y1), concrete * shade);
        }
        // a low parapet on the edge, the paving, the cycle lane, the pavement over the road
        let y = Resort::TOP + 0.08;
        b.quad(at(za, Resort::WALL, y), at(zb, Resort::WALL, y), at(zb, Resort::PROM, y), at(za, Resort::PROM, y), paving * if i % 2 == 0 { 1.0 } else { 0.96 });
        b.quad(at(za, Resort::PROM - 5.5, y + 0.01), at(zb, Resort::PROM - 5.5, y + 0.01), at(zb, Resort::PROM - 3.0, y + 0.01), at(za, Resort::PROM - 3.0, y + 0.01), lane);
        let yb = h.height(h.coast_x(za) + bw + Resort::BLVD + 6.0, za) + 0.12;
        b.quad(at(za, Resort::BLVD + 4.2, yb), at(zb, Resort::BLVD + 4.2, yb), at(zb, Resort::HOTELS - 1.0, yb), at(za, Resort::HOTELS - 1.0, yb), pave);
        if i % 9 == 0 {
            // stepped buttress jutting out onto the beach
            let zc = (za + zb) * 0.5;
            for k in 0..4 {
                let w = 6.0 - k as f32 * 1.3;
                let out = 7.0 - k as f32 * 1.6;
                let yk = 2.2 + k as f32 * 0.55;
                let c = at(zc, -out * 0.5, yk * 0.5 + 0.1);
                b.cuboid(c, Vec3::new(out * 0.5, yk * 0.5 + 0.3, w), 0.0, concrete * 0.9, concrete);
            }
        }
        if i % 6 == 0 {
            // lamp post
            let base = at(za, Resort::PROM - 1.0, Resort::TOP);
            b.cuboid(base + Vec3::Y * 2.4, Vec3::new(0.06, 2.4, 0.06), 0.0, srgb(0.15, 0.15, 0.16), srgb(0.15, 0.15, 0.16));
            b.cuboid(base + Vec3::new(-0.35, 4.75, 0.0), Vec3::new(0.4, 0.08, 0.15), 0.0, srgb(0.15, 0.15, 0.16), srgb(0.9, 0.9, 0.85));
        }
        if i % 10 == 5 {
            // bench facing the sea
            let base = at(za, Resort::WALL + 1.6, Resort::TOP);
            b.cuboid(base + Vec3::Y * 0.45, Vec3::new(0.25, 0.05, 0.9), 0.0, srgb(0.4, 0.28, 0.18), srgb(0.4, 0.28, 0.18));
            b.cuboid(base + Vec3::new(0.3, 0.75, 0.0), Vec3::new(0.04, 0.3, 0.9), 0.0, srgb(0.4, 0.28, 0.18), srgb(0.4, 0.28, 0.18));
        }
        // parapet
        b.cuboid(at((za + zb) * 0.5, Resort::WALL + 0.2, Resort::TOP + 0.3), Vec3::new(0.2, 0.3, step * 0.5), 0.0, concrete, concrete * 1.05);
    }
}

/// Stone pines: tall bare trunks with a flat umbrella crown.
fn pine(b: &mut Builder, base: Vec3, ht: f32, k: u32) {
    let rnd = |s: u32| ((k.wrapping_mul(2_654_435_761).wrapping_add(s.wrapping_mul(40_503))) >> 8 & 0xffff) as f32 / 65535.0;
    let lean = Vec3::new(rnd(1) - 0.5, 0.0, rnd(2) - 0.5) * 1.6;
    let top = base + Vec3::Y * (ht - 2.2) + lean;
    let bark = srgb(0.36, 0.24, 0.17);
    let w = 0.22 + ht * 0.012;
    for (a, bb) in [(Vec3::X, Vec3::Z), (Vec3::Z, -Vec3::X), (-Vec3::X, -Vec3::Z), (-Vec3::Z, Vec3::X)] {
        b.quad(base + a * w + bb * w, base + bb * w - a * w, top + bb * w * 0.6 - a * w * 0.6, top + a * w * 0.6 + bb * w * 0.6, bark);
    }
    // the crown: several overlapping, flattened lobes making a broad umbrella
    let greens = [srgb(0.16, 0.24, 0.09), srgb(0.2, 0.27, 0.1), srgb(0.14, 0.21, 0.08), srgb(0.22, 0.28, 0.12)];
    let rad = ht * (0.3 + 0.08 * rnd(3));
    for d in 0..5 {
        let a = d as f32 * 1.26 + rnd(60 + d) * 0.8;
        let off = if d == 0 { Vec3::ZERO } else { Vec3::new(a.cos(), 0.0, a.sin()) * rad * (0.45 + 0.25 * rnd(10 + d)) + Vec3::Y * (rnd(20 + d) - 0.3) * rad * 0.25 };
        let cc = top + off + Vec3::Y * 0.8;
        let rr = rad * if d == 0 { 0.75 } else { 0.42 + 0.2 * rnd(40 + d) };
        let col = greens[((k + d) % 4) as usize];
        let seg = 8;
        let ring: Vec<Vec3> = (0..seg)
            .map(|i| {
                let a = i as f32 / seg as f32 * std::f32::consts::TAU + rnd(50 + d);
                cc + Vec3::new(a.cos() * rr, 0.0, a.sin() * rr) * (0.85 + 0.3 * rnd(70 + i as u32 + d * 9))
            })
            .collect();
        let apex = cc + Vec3::Y * rr * 0.5;
        let under = cc - Vec3::Y * rr * 0.28;
        for i in 0..seg {
            let (p0, p1) = (ring[i], ring[(i + 1) % seg]);
            b.tri(p1, p0, apex, col);
            b.tri(p0, p1, under, col * 0.85);
        }
    }
}

/// Gravel heaps by the river mouth.
fn gravel_heaps(b: &mut Builder, h: &Hills, origin: Vec3) {
    let Some(ex) = h.houses.iter().find(|o| o.kind == crate::hills::KIND_EXCAVATOR) else { return };
    let r = Quat::from_rotation_y(ex.yaw);
    for (k, (dx, dz, rad, ht)) in [(9.0f32, 4.0f32, 7.0f32, 3.2f32), (16.0, -6.0, 9.0, 4.0), (4.0, -12.0, 5.5, 2.4)].into_iter().enumerate() {
        let c = ex.pos + r * Vec3::new(dx, 0.0, dz);
        let g = h.height(c.x, c.z);
        let top = Vec3::new(c.x, g + ht, c.z) - origin;
        let seg = 10;
        let col = srgb(0.48, 0.47, 0.44) * (0.95 + 0.05 * k as f32);
        for i in 0..seg {
            let a0 = i as f32 / seg as f32 * std::f32::consts::TAU;
            let a1 = (i + 1) as f32 / seg as f32 * std::f32::consts::TAU;
            let p0 = Vec3::new(c.x + a0.cos() * rad, 0.0, c.z + a0.sin() * rad);
            let p1 = Vec3::new(c.x + a1.cos() * rad, 0.0, c.z + a1.sin() * rad);
            let p0 = p0.with_y(h.height(p0.x, p0.z) - 0.2) - origin;
            let p1 = p1.with_y(h.height(p1.x, p1.z) - 0.2) - origin;
            b.tri(p1, p0, top, col);
        }
    }
}
