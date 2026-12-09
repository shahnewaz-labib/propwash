//! Static map geometry: boxes (optionally rotated) and cylinders. The same shapes drive
//! rendering (faces), the lightmap baker (ray occlusion), collisions and the radio/video link model.

use bevy::prelude::*;

/// World-space bounding box.
#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn overlaps(&self, o: &Aabb) -> bool {
        self.max.cmpge(o.min).all() && self.min.cmple(o.max).all()
    }
}

/// A solid: an oriented box, or a cylinder whose axis is its local Y.
#[derive(Clone, Copy, Debug)]
pub struct Solid {
    pub center: Vec3,
    /// Local → world rotation.
    pub rot: Quat,
    /// Box: half extents. Cylinder: (radius, half height, radius).
    pub half: Vec3,
    pub cylinder: bool,
    /// World bounds (for cheap rejection).
    pub bounds: Aabb,
}

impl Solid {
    pub fn new(center: Vec3, half: Vec3, rot: Quat, cylinder: bool) -> Self {
        // Bounds of the rotated local box (a cylinder fits in the same box).
        let m = Mat3::from_quat(rot);
        let ext = Vec3::new(
            m.row(0).abs().dot(half),
            m.row(1).abs().dot(half),
            m.row(2).abs().dot(half),
        );
        Self { center, rot, half, cylinder, bounds: Aabb { min: center - ext, max: center + ext } }
    }

    pub fn from_aabb(min: Vec3, max: Vec3) -> Self {
        let (lo, hi) = (min.min(max), min.max(max));
        Self::new((lo + hi) * 0.5, (hi - lo) * 0.5, Quat::IDENTITY, false)
    }

    /// Largest dimension: used to tell walls/furniture from thin bars.
    pub fn size(&self) -> f32 {
        self.half.max_element() * 2.0
    }

    fn to_local(&self, p: Vec3) -> Vec3 {
        self.rot.inverse() * (p - self.center)
    }

    /// Strictly inside?
    pub fn contains(&self, p: Vec3) -> bool {
        if !(p.cmpgt(self.bounds.min).all() && p.cmplt(self.bounds.max).all()) {
            return false;
        }
        let l = self.to_local(p);
        if self.cylinder {
            l.y.abs() < self.half.y && Vec2::new(l.x, l.z).length() < self.half.x
        } else {
            l.abs().cmplt(self.half).all()
        }
    }

    /// Push a sphere out of the solid: returns (outward normal, penetration depth) on contact.
    pub fn sphere_contact(&self, p: Vec3, radius: f32) -> Option<(Vec3, f32)> {
        let r = Vec3::splat(radius);
        if p.cmplt(self.bounds.min - r).any() || p.cmpgt(self.bounds.max + r).any() {
            return None;
        }
        let l = self.to_local(p);
        let h = self.half;
        let closest = if self.cylinder {
            let xz = Vec2::new(l.x, l.z);
            let len = xz.length();
            let xz = if len > h.x { xz * (h.x / len) } else { xz };
            Vec3::new(xz.x, l.y.clamp(-h.y, h.y), xz.y)
        } else {
            l.clamp(-h, h)
        };
        let d = l - closest;
        let dist2 = d.length_squared();
        if dist2 >= radius * radius {
            return None;
        }
        let (n, depth) = if dist2 > 1e-10 {
            let dist = dist2.sqrt();
            (d / dist, radius - dist)
        } else if self.cylinder {
            // Centre inside: leave through the nearest of side / top / bottom.
            let xz = Vec2::new(l.x, l.z);
            let side = h.x - xz.length();
            let cap = h.y - l.y.abs();
            if side < cap {
                let dir = xz.try_normalize().unwrap_or(Vec2::X);
                (Vec3::new(dir.x, 0.0, dir.y), side + radius)
            } else {
                (Vec3::Y * l.y.signum(), cap + radius)
            }
        } else {
            let to_min = l + h;
            let to_max = h - l;
            let faces = [
                (to_min.x, -Vec3::X), (to_max.x, Vec3::X),
                (to_min.y, -Vec3::Y), (to_max.y, Vec3::Y),
                (to_min.z, -Vec3::Z), (to_max.z, Vec3::Z),
            ];
            let (pen, n) = faces.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
            (n, pen + radius)
        };
        Some((self.rot * n, depth))
    }

    /// Does the segment a→b pass through the solid?
    pub fn segment_hits(&self, a: Vec3, b: Vec3) -> bool {
        if !segment_hits_aabb(a, b, self.bounds.min, self.bounds.max) {
            return false;
        }
        if self.rot == Quat::IDENTITY && !self.cylinder {
            return true; // the bounds are the box
        }
        let (la, lb) = (self.to_local(a), self.to_local(b));
        if !self.cylinder {
            return segment_hits_aabb(la, lb, -self.half, self.half);
        }
        // Cylinder: intersect the y-slab interval with the infinite-cylinder interval.
        let d = lb - la;
        let (mut t0, mut t1) = (0.0f32, 1.0f32);
        if d.y.abs() < 1e-7 {
            if la.y.abs() > self.half.y {
                return false;
            }
        } else {
            let (mut n, mut f) = ((-self.half.y - la.y) / d.y, (self.half.y - la.y) / d.y);
            if n > f {
                std::mem::swap(&mut n, &mut f);
            }
            t0 = t0.max(n);
            t1 = t1.min(f);
        }
        let (o, dd) = (Vec2::new(la.x, la.z), Vec2::new(d.x, d.z));
        let r2 = self.half.x * self.half.x;
        let qa = dd.length_squared();
        let qc = o.length_squared() - r2;
        if qa < 1e-12 {
            return qc <= 0.0 && t0 <= t1;
        }
        let qb = 2.0 * o.dot(dd);
        let disc = qb * qb - 4.0 * qa * qc;
        if disc < 0.0 {
            return false;
        }
        let s = disc.sqrt();
        t0 = t0.max((-qb - s) / (2.0 * qa));
        t1 = t1.min((-qb + s) / (2.0 * qa));
        t0 <= t1
    }

    /// Surface quads. Texture coordinates are in metres (divided by the material's tile later).
    pub fn faces(&self) -> Vec<Face> {
        let tf = |f: Face| Face {
            p: f.p.map(|p| self.center + self.rot * p),
            n: f.n.map(|n| self.rot * n),
            tex: f.tex,
        };
        if !self.cylinder {
            let world_aligned = self.rot == Quat::IDENTITY;
            return box_faces_local(self.half)
                .into_iter()
                .map(|f| {
                    let mut w = tf(f);
                    // Axis-aligned boxes: anchor textures to the world so tiling continues across boxes.
                    let src = if world_aligned { w.p } else { f.p };
                    let du = (src[1] - src[0]).normalize_or_zero();
                    let dv = (src[3] - src[0]).normalize_or_zero();
                    w.tex = src.map(|p| Vec2::new(p.dot(du), -p.dot(dv)));
                    w
                })
                .collect();
        }
        let (r, hh) = (self.half.x, self.half.y);
        let segs = if r > 0.15 { 20 } else if r > 0.04 { 12 } else { 8 };
        let ring = |i: usize| {
            let a = i as f32 / segs as f32 * std::f32::consts::TAU;
            Vec3::new(a.cos(), 0.0, -a.sin())
        };
        let mut out = Vec::new();
        for i in 0..segs {
            let (d0, d1) = (ring(i), ring(i + 1));
            let (u0, u1) = (i as f32 / segs as f32, (i + 1) as f32 / segs as f32);
            let circ = std::f32::consts::TAU * r;
            out.push(tf(Face {
                p: [d0 * r - Vec3::Y * hh, d1 * r - Vec3::Y * hh, d1 * r + Vec3::Y * hh, d0 * r + Vec3::Y * hh],
                n: [d0, d1, d1, d0],
                tex: [Vec2::new(u0 * circ, hh), Vec2::new(u1 * circ, hh), Vec2::new(u1 * circ, -hh), Vec2::new(u0 * circ, -hh)],
            }));
        }
        // Caps as quads fanned around vertex 0 (planar, so the bilinear bake stays on the surface).
        for top in [true, false] {
            let y = if top { hh } else { -hh };
            let n = if top { Vec3::Y } else { -Vec3::Y };
            let mut k = 1;
            while k + 1 < segs {
                let k2 = (k + 2).min(segs);
                let idx = [0, k, k + 1, k2 % segs];
                let mut p = idx.map(|i| ring(i) * r + Vec3::Y * y);
                if k + 2 > segs {
                    p[3] = p[2]; // last piece is a triangle
                }
                if !top {
                    p.swap(1, 3);
                }
                out.push(tf(Face { p, n: [n; 4], tex: p.map(|q| Vec2::new(q.x, q.z)) }));
                k += 2;
            }
        }
        out
    }
}

/// A (planar) quad with corners at s,t = (0,0),(1,0),(1,1),(0,1), CCW seen from outside.
/// A triangle repeats its last corner.
#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub p: [Vec3; 4],
    /// Per-corner normals (smooth shading for cylinders).
    pub n: [Vec3; 4],
    /// Per-corner texture coordinates in metres.
    pub tex: [Vec2; 4],
}

impl Face {
    pub fn point(&self, s: f32, t: f32) -> Vec3 {
        let [a, b, c, d] = self.p;
        (a * (1.0 - s) + b * s) * (1.0 - t) + (d * (1.0 - s) + c * s) * t
    }
    pub fn normal_at(&self, s: f32, t: f32) -> Vec3 {
        let [a, b, c, d] = self.n;
        ((a * (1.0 - s) + b * s) * (1.0 - t) + (d * (1.0 - s) + c * s) * t).normalize_or_zero()
    }
    pub fn center(&self) -> Vec3 {
        self.point(0.5, 0.5)
    }
    /// Size in metres along s and t (longest of the two opposite edges).
    pub fn extent(&self) -> (f32, f32) {
        let [a, b, c, d] = self.p;
        ((b - a).length().max((c - d).length()), (d - a).length().max((c - b).length()))
    }
    pub fn bounds(&self) -> Aabb {
        let lo = self.p.iter().fold(Vec3::splat(f32::MAX), |m, p| m.min(*p));
        let hi = self.p.iter().fold(Vec3::splat(f32::MIN), |m, p| m.max(*p));
        Aabb { min: lo, max: hi }
    }
}

/// The 6 faces of a local box centred on the origin.
fn box_faces_local(h: Vec3) -> [Face; 6] {
    let (mn, mx) = (-h, h);
    let q = |o: Vec3, eu: Vec3, ev: Vec3, n: Vec3| Face { p: [o, o + eu, o + eu + ev, o + ev], n: [n; 4], tex: [Vec2::ZERO; 4] };
    let d = mx - mn;
    [
        q(Vec3::new(mx.x, mn.y, mx.z), Vec3::new(0.0, 0.0, -d.z), Vec3::new(0.0, d.y, 0.0), Vec3::X),
        q(Vec3::new(mn.x, mn.y, mn.z), Vec3::new(0.0, 0.0, d.z), Vec3::new(0.0, d.y, 0.0), -Vec3::X),
        q(Vec3::new(mn.x, mx.y, mx.z), Vec3::new(d.x, 0.0, 0.0), Vec3::new(0.0, 0.0, -d.z), Vec3::Y),
        q(Vec3::new(mn.x, mn.y, mn.z), Vec3::new(d.x, 0.0, 0.0), Vec3::new(0.0, 0.0, d.z), -Vec3::Y),
        q(Vec3::new(mn.x, mn.y, mx.z), Vec3::new(d.x, 0.0, 0.0), Vec3::new(0.0, d.y, 0.0), Vec3::Z),
        q(Vec3::new(mx.x, mn.y, mn.z), Vec3::new(-d.x, 0.0, 0.0), Vec3::new(0.0, d.y, 0.0), -Vec3::Z),
    ]
}

/// Slab test: does the segment a→b pass through the axis-aligned box?
pub fn segment_hits_aabb(a: Vec3, b: Vec3, min: Vec3, max: Vec3) -> bool {
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for i in 0..3 {
        if d[i].abs() < 1e-7 {
            if a[i] < min[i] || a[i] > max[i] {
                return false;
            }
        } else {
            let (mut n, mut f) = ((min[i] - a[i]) / d[i], (max[i] - a[i]) / d[i]);
            if n > f {
                std::mem::swap(&mut n, &mut f);
            }
            t0 = t0.max(n);
            t1 = t1.min(f);
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

/// Rotation from yaw/pitch/roll in degrees (applied yaw, then pitch, then roll).
pub fn euler_deg(yaw: f32, pitch: f32, roll: f32) -> Quat {
    Quat::from_euler(EulerRot::YXZ, yaw.to_radians(), pitch.to_radians(), roll.to_radians())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cylinder_segment_and_contact() {
        let c = Solid::new(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.5, 1.0, 0.5), Quat::IDENTITY, true);
        assert!(c.segment_hits(Vec3::new(-2.0, 1.0, 0.0), Vec3::new(2.0, 1.0, 0.0)));
        // passes the bounding-box corner but misses the round side
        assert!(!c.segment_hits(Vec3::new(-2.0, 1.0, 0.48), Vec3::new(0.48, 1.0, -2.0)));
        assert!(!c.segment_hits(Vec3::new(0.0, 2.5, 0.0), Vec3::new(3.0, 2.5, 0.0)));
        assert!(c.segment_hits(Vec3::new(0.1, 3.0, 0.1), Vec3::new(0.1, 1.5, 0.1)));
        let (n, d) = c.sphere_contact(Vec3::new(0.0, 1.0, 0.55), 0.1).unwrap();
        assert!((n - Vec3::Z).length() < 1e-4 && (d - 0.05).abs() < 1e-4, "{n} {d}");
        // corner of the bounding box is outside the cylinder
        assert!(c.sphere_contact(Vec3::new(0.45, 1.0, 0.45), 0.1).is_none());
        assert!(c.contains(Vec3::new(0.2, 0.5, -0.2)) && !c.contains(Vec3::new(0.45, 0.5, 0.45)));
    }

    #[test]
    fn rotated_box() {
        // 45° yawed box: its bounding box corner is empty
        let b = Solid::new(Vec3::ZERO, Vec3::splat(0.5), euler_deg(45.0, 0.0, 0.0), false);
        assert!((b.bounds.max.x - 0.7071).abs() < 1e-3);
        assert!(!b.contains(Vec3::new(0.6, 0.0, 0.6)));
        assert!(b.contains(Vec3::new(0.6, 0.0, 0.0)));
        let (n, _) = b.sphere_contact(Vec3::new(0.5, 0.0, 0.5), 0.25).unwrap();
        assert!((n - Vec3::new(0.7071, 0.0, 0.7071)).length() < 1e-3, "{n}");
        assert!(!b.segment_hits(Vec3::new(0.65, -1.0, 0.65), Vec3::new(0.65, 1.0, 0.65)));
    }

    #[test]
    fn cylinder_faces_are_outward() {
        let c = Solid::new(Vec3::ZERO, Vec3::new(0.3, 0.5, 0.3), euler_deg(0.0, 90.0, 0.0), true);
        for f in c.faces() {
            let geo = (f.p[1] - f.p[0]).cross(f.p[2] - f.p[0]);
            let geo = if geo.length() < 1e-9 { (f.p[2] - f.p[0]).cross(f.p[3] - f.p[0]) } else { geo };
            assert!(geo.dot(f.normal_at(0.5, 0.5)) > 0.0, "inward face {f:?}");
            assert!(geo.dot(f.center() - c.center) > 0.0);
        }
    }
}
