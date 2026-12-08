//! Lightmap baker. The map is made of axis-aligned boxes, so direct light, hard shadows and
//! ambient occlusion can be ray-traced exactly on the CPU at startup (≈1 s), then sampled by
//! Bevy's lightmap path. Real-time shadow maps are no longer needed for the static scene.

use crate::world::Aabb;
use bevy::asset::RenderAssetUsages;
use bevy::image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

pub struct BakeLight {
    pub pos: Vec3,
    /// Luminous power in lumens (same unit as Bevy's PointLight::intensity).
    pub lumens: f32,
    pub color: Vec3,
    pub range: f32,
}

/// One visible box face to bake: p(s,t) = origin + s*eu + t*ev for s,t in 0..1.
#[derive(Clone, Copy)]
pub struct Face {
    pub origin: Vec3,
    pub eu: Vec3,
    pub ev: Vec3,
    pub normal: Vec3,
}

pub struct Baked {
    pub image: Image,
    /// Atlas UV rect (min, max) of each face's interior, in the same order as the input faces.
    pub uv: Vec<(Vec2, Vec2)>,
    pub texels: usize,
}

const PAD: u32 = 2;
const AO_RAYS: usize = 20;
const AO_DIST: f32 = 0.5;

/// The 6 faces of a box, outward-facing with consistent (CCW) winding for s,t = (0,0),(1,0),(1,1),(0,1).
pub fn box_faces(b: &Aabb) -> [Face; 6] {
    let (mn, mx) = (b.min, b.max);
    let d = mx - mn;
    [
        Face { origin: Vec3::new(mx.x, mn.y, mx.z), eu: Vec3::new(0.0, 0.0, -d.z), ev: Vec3::new(0.0, d.y, 0.0), normal: Vec3::X },
        Face { origin: Vec3::new(mn.x, mn.y, mn.z), eu: Vec3::new(0.0, 0.0, d.z), ev: Vec3::new(0.0, d.y, 0.0), normal: -Vec3::X },
        Face { origin: Vec3::new(mn.x, mx.y, mx.z), eu: Vec3::new(d.x, 0.0, 0.0), ev: Vec3::new(0.0, 0.0, -d.z), normal: Vec3::Y },
        Face { origin: Vec3::new(mn.x, mn.y, mn.z), eu: Vec3::new(d.x, 0.0, 0.0), ev: Vec3::new(0.0, 0.0, d.z), normal: -Vec3::Y },
        Face { origin: Vec3::new(mn.x, mn.y, mx.z), eu: Vec3::new(d.x, 0.0, 0.0), ev: Vec3::new(0.0, d.y, 0.0), normal: Vec3::Z },
        Face { origin: Vec3::new(mx.x, mn.y, mn.z), eu: Vec3::new(-d.x, 0.0, 0.0), ev: Vec3::new(0.0, d.y, 0.0), normal: -Vec3::Z },
    ]
}

/// Segment a→b blocked by any box?
pub fn occluded(a: Vec3, b: Vec3, boxes: &[Aabb]) -> bool {
    boxes.iter().any(|bx| crate::world::segment_hits_box(a, b, bx.min, bx.max))
}

pub fn bake(faces: &[Face], occluders: &[Aabb], lights: &[BakeLight], ambient: Vec3, density: f32) -> Baked {
    // --- size & pack faces into an atlas (shelf packing, tallest first) ---
    let dims: Vec<(u32, u32)> = faces
        .iter()
        .map(|f| {
            let w = (f.eu.length() * density).ceil().clamp(2.0, 512.0) as u32;
            let h = (f.ev.length() * density).ceil().clamp(2.0, 512.0) as u32;
            (w, h)
        })
        .collect();
    let area: u64 = dims.iter().map(|&(w, h)| ((w + 2 * PAD) * (h + 2 * PAD)) as u64).sum();
    let atlas_w = ((area as f64 * 1.15).sqrt() as u32).next_power_of_two().clamp(256, 4096);
    let mut order: Vec<usize> = (0..faces.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(dims[i].1));
    let mut rects = vec![(0u32, 0u32); faces.len()];
    let (mut x, mut y, mut shelf_h) = (0u32, 0u32, 0u32);
    for &i in &order {
        let (w, h) = (dims[i].0 + 2 * PAD, dims[i].1 + 2 * PAD);
        if x + w > atlas_w {
            x = 0;
            y += shelf_h;
            shelf_h = 0;
        }
        rects[i] = (x, y);
        x += w;
        shelf_h = shelf_h.max(h);
    }
    let atlas_h = (y + shelf_h).max(4);

    // Per face, only boxes near it can occlude its ambient rays.
    let near: Vec<Vec<Aabb>> = faces
        .iter()
        .map(|f| {
            let a = f.origin;
            let b = f.origin + f.eu + f.ev;
            let lo = a.min(b) - Vec3::splat(AO_DIST);
            let hi = a.max(b) + Vec3::splat(AO_DIST);
            occluders
                .iter()
                .filter(|o| o.max.cmpge(lo).all() && o.min.cmple(hi).all())
                .copied()
                .collect()
        })
        .collect();

    // --- trace, in parallel over faces ---
    let mut texels = vec![Vec3::ZERO; (atlas_w * atlas_h) as usize];
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let results: Vec<Vec<(usize, Vec<Vec3>)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let (dims, near) = (&dims, &near);
                scope.spawn(move || {
                    (t..faces.len())
                        .step_by(threads)
                        .map(|i| (i, bake_face(&faces[i], dims[i], occluders, &near[i], lights, ambient)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut count = 0;
    for (i, data) in results.into_iter().flatten() {
        let (w, h) = dims[i];
        let (rx, ry) = rects[i];
        count += (w * h) as usize;
        // Write interior + clamp-extended padding so bilinear filtering never bleeds across faces.
        for py in 0..h + 2 * PAD {
            for px in 0..w + 2 * PAD {
                let sx = (px as i32 - PAD as i32).clamp(0, w as i32 - 1) as u32;
                let sy = (py as i32 - PAD as i32).clamp(0, h as i32 - 1) as u32;
                texels[((ry + py) * atlas_w + rx + px) as usize] = data[(sy * w + sx) as usize];
            }
        }
    }

    let uv = (0..faces.len())
        .map(|i| {
            let (w, h) = dims[i];
            let (rx, ry) = rects[i];
            let min = Vec2::new((rx + PAD) as f32 / atlas_w as f32, (ry + PAD) as f32 / atlas_h as f32);
            let max = Vec2::new((rx + PAD + w) as f32 / atlas_w as f32, (ry + PAD + h) as f32 / atlas_h as f32);
            (min, max)
        })
        .collect();

    let data: Vec<u8> = texels.iter().flat_map(|c| rgb9e5(*c).to_le_bytes()).collect();
    let mut image = Image::new(
        Extent3d { width: atlas_w, height: atlas_h, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgb9e5Ufloat,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    Baked { image, uv, texels: count }
}

fn bake_face(face: &Face, (w, h): (u32, u32), occluders: &[Aabb], near: &[Aabb], lights: &[BakeLight], ambient: Vec3) -> Vec<Vec3> {
    let n = face.normal;
    // Tangent frame for hemisphere rays.
    let t1 = if n.y.abs() < 0.9 { n.cross(Vec3::Y).normalize() } else { n.cross(Vec3::X).normalize() };
    let t2 = n.cross(t1);
    let mut out = Vec::with_capacity((w * h) as usize);
    for j in 0..h {
        for i in 0..w {
            let s = (i as f32 + 0.5) / w as f32;
            let t = (j as f32 + 0.5) / h as f32;
            let p = face.origin + face.eu * s + face.ev * t + n * 0.004;
            let mut c = Vec3::ZERO;
            for l in lights {
                let to = l.pos - p;
                let d2 = to.length_squared().max(1e-4);
                let ndl = n.dot(to) / d2.sqrt();
                if ndl <= 0.0 || occluded(p, l.pos, occluders) {
                    continue;
                }
                // Bevy point light: candela = lumens / 4π, Lambert diffuse = albedo / π,
                // plus its smooth range window.
                let window = (1.0 - (d2 / (l.range * l.range)).powi(2)).clamp(0.0, 1.0).powi(2);
                c += l.color * (l.lumens / (4.0 * std::f32::consts::PI)) * ndl / d2 / std::f32::consts::PI * window;
            }
            // Ambient occlusion: cosine-weighted rays, rotated per texel to avoid banding.
            let rot = hash(i, j) * std::f32::consts::TAU;
            let mut open = 0.0;
            for k in 0..AO_RAYS {
                let u1 = (k as f32 + 0.5) / AO_RAYS as f32;
                let phi = rot + k as f32 * 2.399_963; // golden angle
                let r = u1.sqrt();
                let dir = t1 * (r * phi.cos()) + t2 * (r * phi.sin()) + n * (1.0 - u1).sqrt();
                if !occluded(p, p + dir * AO_DIST, near) {
                    open += 1.0;
                }
            }
            let visibility = 0.15 + 0.85 * open / AO_RAYS as f32;
            c += ambient * visibility;
            out.push(c);
        }
    }
    out
}

fn hash(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

/// Pack linear RGB into the shared-exponent RGB9E5 format.
fn rgb9e5(c: Vec3) -> u32 {
    const MAX: f32 = 65408.0; // (2^9-1)/2^9 * 2^16
    let r = c.x.clamp(0.0, MAX);
    let g = c.y.clamp(0.0, MAX);
    let b = c.z.clamp(0.0, MAX);
    let maxc = r.max(g).max(b);
    if maxc <= 0.0 {
        return 0;
    }
    let mut exp = (maxc.log2().floor() as i32).max(-16) + 1 + 15;
    let mut denom = 2f32.powi(exp - 15 - 9);
    if (maxc / denom + 0.5).floor() as i32 == 512 {
        exp += 1;
        denom *= 2.0;
    }
    let rm = (r / denom + 0.5).floor() as u32;
    let gm = (g / denom + 0.5).floor() as u32;
    let bm = (b / denom + 0.5).floor() as u32;
    (exp as u32) << 27 | bm << 18 | gm << 9 | rm
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(v: u32) -> Vec3 {
        let e = (v >> 27) as i32 - 15 - 9;
        let s = 2f32.powi(e);
        Vec3::new((v & 511) as f32 * s, ((v >> 9) & 511) as f32 * s, ((v >> 18) & 511) as f32 * s)
    }

    #[test]
    fn rgb9e5_round_trips() {
        for c in [Vec3::new(1.0, 0.5, 0.25), Vec3::new(1000.0, 3.0, 0.01), Vec3::splat(0.002)] {
            let d = decode(rgb9e5(c));
            assert!((d - c).abs().max_element() <= c.max_element() / 200.0, "{c} -> {d}");
        }
    }

    #[test]
    fn shadow_and_light_falloff() {
        // floor with a light above and a table blocking half of it
        let floor = Aabb { min: Vec3::new(-2.0, -0.1, -2.0), max: Vec3::new(2.0, 0.0, 2.0) };
        let table = Aabb { min: Vec3::new(0.0, 0.5, -2.0), max: Vec3::new(2.0, 0.55, 2.0) };
        let top = box_faces(&floor)[2];
        let lights = [BakeLight { pos: Vec3::new(0.0, 2.0, 0.0), lumens: 100_000.0, color: Vec3::ONE, range: 20.0 }];
        let baked = bake(&[top], &[floor, table], &lights, Vec3::ZERO, 4.0);
        assert_eq!(baked.texels, 16 * 16);
        // left half lit, right half (under the table) dark
        let (min, max) = baked.uv[0];
        let w = baked.image.width() as f32;
        let h = baked.image.height() as f32;
        let data = baked.image.data.as_ref().unwrap();
        let px = |s: f32, t: f32| {
            let x = (min.x + (max.x - min.x) * s) * w;
            let y = (min.y + (max.y - min.y) * t) * h;
            let i = (y as usize * w as usize + x as usize) * 4;
            decode(u32::from_le_bytes(data[i..i + 4].try_into().unwrap())).x
        };
        let lit = px(0.25, 0.5);
        let shadow = px(0.75, 0.5);
        // E = (100000/4π)/4 cd·m⁻² ≈ 1989 lux, /π ≈ 633 at the centre; 0.25 in from the edge is a bit less
        println!("lit {lit:.0}, shadowed {shadow:.0}");
        assert!(lit > 400.0 && lit < 700.0);
        assert!(shadow < 1.0);
    }
}
