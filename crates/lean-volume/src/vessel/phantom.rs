//! Analytic vessels for tests and the demonstration. The line and the lumen are formulas (straight
//! and circular pieces); voxels are filled by counting sub-samples inside them. Nothing here uses
//! the search or the edge finder, and those never see this module's truth.

use std::f64::consts::PI;
use std::sync::Arc;

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};

use super::each;
use crate::{Builder, Mapping, Volume};

pub fn hash(n: u64) -> u64 {
    let mut z = n
        .wrapping_add(0x9E37_79B9_7F4A_7C15)
        .wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn normal_noise(n: u64) -> f64 {
    let u = |k| (hash(n ^ k) >> 11) as f64 / (1u64 << 53) as f64;
    (-2.0 * u(0x5555).max(1e-300).ln()).sqrt() * (2.0 * PI * u(0xAAAA_0000)).cos()
}

enum Piece {
    Line {
        from: Vec3,
        t: Vec3,
        len: f64,
    },
    /// From `centre + e1·r`, first in the direction `e2`.
    Arc {
        centre: Vec3,
        e1: Vec3,
        e2: Vec3,
        r: f64,
        angle: f64,
    },
}

impl Piece {
    fn len(&self) -> f64 {
        match self {
            Self::Line { len, .. } => *len,
            Self::Arc { r, angle, .. } => r * angle,
        }
    }
    fn at(&self, s: f64) -> (Vec3, Vec3) {
        match self {
            Self::Line { from, t, .. } => (*from + *t * s, *t),
            Self::Arc {
                centre, e1, e2, r, ..
            } => {
                let (sin, cos) = (s / r).sin_cos();
                (
                    *centre + (*e1 * cos + *e2 * sin) * *r,
                    *e2 * cos - *e1 * sin,
                )
            }
        }
    }
    fn nearest(&self, q: Vec3) -> f64 {
        match self {
            Self::Line { from, t, len } => (q - *from).dot(*t).clamp(0.0, *len),
            Self::Arc {
                centre,
                e1,
                e2,
                r,
                angle,
            } => {
                let w = q - *centre;
                let mut a = w.dot(*e2).atan2(w.dot(*e1));
                if a < 0.0 {
                    // Beyond the arc: whichever end is closer.
                    let over = 2.0 * PI + a;
                    a = if over <= *angle || over - *angle < -a {
                        over
                    } else {
                        0.0
                    };
                }
                a.clamp(0.0, *angle) * r
            }
        }
    }
}

type Radii = Arc<dyn Fn(f64) -> [f64; 2] + Send + Sync>;

/// A planar tube. Its half axes lie in the plane of the bend and across it.
pub struct Tube {
    pieces: Vec<Piece>,
    plane: Vec3,
    radii: Radii,
    widest: f64,
    pub value: f64,
}

impl Tube {
    /// `plane` is the direction the tube never bends towards.
    pub fn new(from: Vec3, t: Vec3, len: f64, plane: Vec3, value: f64) -> Self {
        let t = t.try_normalize().unwrap_or(Vec3::Z);
        let plane = (plane - t * plane.dot(t))
            .try_normalize()
            .unwrap_or(Vec3::X);
        Self {
            pieces: vec![Piece::Line { from, t, len }],
            plane,
            radii: Arc::new(|_| [3.0; 2]),
            widest: 3.0,
            value,
        }
    }
    pub fn line(mut self, len: f64) -> Self {
        let (from, t) = self.end();
        self.pieces.push(Piece::Line { from, t, len });
        self
    }
    /// Turns by `angle` radians, to the other side when negative.
    pub fn arc(mut self, r: f64, angle: f64) -> Self {
        let (p, t) = self.end();
        let side = self.plane.cross(t) * angle.signum();
        self.pieces.push(Piece::Arc {
            centre: p + side * r,
            e1: -side,
            e2: t,
            r,
            angle: angle.abs(),
        });
        self
    }
    pub fn radii(mut self, f: impl Fn(f64) -> [f64; 2] + Send + Sync + 'static) -> Self {
        self.widest = (0..=2000)
            .map(|i| f(self.length() * f64::from(i) / 2000.0))
            .fold(0.0, |m, [a, b]| m.max(a).max(b));
        self.radii = Arc::new(f);
        self
    }
    pub fn round(self, r: f64) -> Self {
        self.radii(move |_| [r, r])
    }
    fn end(&self) -> (Vec3, Vec3) {
        self.pieces
            .last()
            .map_or((Vec3::ZERO, Vec3::Z), |p| p.at(p.len()))
    }
    pub fn length(&self) -> f64 {
        self.pieces.iter().map(Piece::len).sum()
    }
    /// Point and direction at arc length `s`.
    pub fn at(&self, s: f64) -> (Vec3, Vec3) {
        let mut left = s;
        for p in &self.pieces {
            if left <= p.len() {
                return p.at(left.max(0.0));
            }
            left -= p.len();
        }
        self.end()
    }
    /// Half axes at `s`: in the plane of the bend, and across it.
    pub fn half(&self, s: f64) -> [f64; 2] {
        (self.radii)(s)
    }
    /// Arc length of the closest point of the line, and the distance.
    pub fn nearest(&self, q: Vec3) -> (f64, f64) {
        let (mut best, mut before) = ((0.0, f64::MAX), 0.0);
        for p in &self.pieces {
            let s = p.nearest(q);
            let d = p.at(s).0.distance(q);
            if d < best.1 {
                best = (before + s, d);
            }
            before += p.len();
        }
        best
    }
    /// Below zero inside; roughly millimeters near the edge.
    fn edge(&self, q: Vec3) -> f64 {
        let (s, d) = self.nearest(q);
        if d > self.widest + 4.0 {
            return d - self.widest;
        }
        let (p, t) = self.at(s);
        let [a, b] = self.half(s);
        let w = q - p;
        let across = self.plane;
        let within = across.cross(t);
        let k = ((w.dot(within) / a).powi(2)
            + (w.dot(across) / b).powi(2)
            + (w.dot(t) / a.min(b)).powi(2))
        .sqrt();
        (k - 1.0) * a.min(b)
    }
}

pub enum Shape {
    Tube(Tube),
    Ball {
        centre: Vec3,
        r: f64,
        value: f64,
    },
    /// A rod along `t`: hard shell, softer inside.
    Bone {
        from: Vec3,
        t: Vec3,
        r: f64,
        shell: f64,
        hard: f64,
        soft: f64,
    },
}

impl Shape {
    fn edge(&self, q: Vec3) -> f64 {
        match self {
            Self::Tube(t) => t.edge(q),
            Self::Ball { centre, r, .. } => q.distance(*centre) - r,
            Self::Bone {
                from, t, r, shell, ..
            } => {
                let w = q - *from;
                let d = (w - *t * w.dot(*t)).length();
                // Both faces of the shell count as edges.
                if d < r - shell {
                    (r - shell - d).min(r - d).copysign(-1.0)
                } else {
                    d - r
                }
            }
        }
    }
    fn value(&self, q: Vec3) -> Option<f64> {
        match self {
            Self::Tube(t) => (t.edge(q) <= 0.0).then_some(t.value),
            Self::Ball { centre, r, value } => (q.distance(*centre) <= *r).then_some(*value),
            Self::Bone {
                from,
                t,
                r,
                shell,
                hard,
                soft,
            } => {
                let w = q - *from;
                let d = (w - *t * w.dot(*t)).length();
                (d <= *r).then_some(if d < r - shell { *soft } else { *hard })
            }
        }
    }
}

/// Later shapes lie over earlier ones.
pub struct Scene {
    pub size: [usize; 3],
    /// Column, row and slice distance, mm. The middle of the volume is the origin.
    pub spacing: [f64; 3],
    pub background: f64,
    pub noise: f64,
    pub shapes: Vec<Shape>,
}

impl Scene {
    pub fn world(&self, at: [f64; 3]) -> Vec3 {
        let x = |a: usize| (at[a] - (self.size[a] as f64 - 1.0) / 2.0) * self.spacing[a];
        Vec3::new(x(0), x(1), x(2))
    }

    pub fn tube(&self, n: usize) -> &Tube {
        let mut tubes = self.shapes.iter().filter_map(|s| match s {
            Shape::Tube(t) => Some(t),
            _ => None,
        });
        tubes.nth(n).expect("the scene has this tube")
    }

    /// The true lumen of tube `n` in the plane of `f`: its area in mm², the middle of that area in
    /// the plane, and the area of all contrast that hangs together with it there (larger where
    /// another vessel touches). What lies over the tube (calcium, bone) is not lumen.
    pub fn lumen(&self, f: &super::curve::Frame, n: usize) -> Option<(f64, [f64; 2], f64)> {
        const H: f64 = 0.06;
        let own = self.tube(n);
        let half = own.half(own.nearest(f.p).0);
        let reach = 1.7 * half[0].max(half[1]) + 1.5;
        let side = (2.0 * reach / H).ceil() as usize + 1;
        let at = |i: usize| i as f64 * H - reach;
        // 1: this tube's lumen, 2: contrast of another tube.
        let cells: Vec<u8> = (0..side * side)
            .map(|k| {
                let q = f.point([at(k % side), at(k / side)]);
                match self.shapes.iter().rev().find(|s| s.value(q).is_some()) {
                    Some(Shape::Tube(_)) if own.edge(q) <= 0.0 => 1,
                    Some(Shape::Tube(_)) => 2,
                    _ => 0,
                }
            })
            .collect();
        let (mut count, mut x, mut y) = (0usize, 0.0, 0.0);
        for (k, _) in cells.iter().enumerate().filter(|c| *c.1 == 1) {
            count += 1;
            x += at(k % side);
            y += at(k / side);
        }
        if count == 0 {
            return None;
        }
        let mid = [x / count as f64, y / count as f64];
        let start = {
            let cell = |v: f64| (((v + reach) / H).round() as usize).min(side - 1);
            cell(mid[1]) * side + cell(mid[0])
        };
        let mut seen = vec![false; cells.len()];
        let mut open = vec![start];
        let mut joined = 0usize;
        while let Some(k) = open.pop() {
            if seen[k] || cells[k] == 0 {
                continue;
            }
            seen[k] = true;
            joined += 1;
            let (i, j) = (k % side, k / side);
            if i > 0 {
                open.push(k - 1);
            }
            if i + 1 < side {
                open.push(k + 1);
            }
            if j > 0 {
                open.push(k - side);
            }
            if j + 1 < side {
                open.push(k + side);
            }
        }
        Some((count as f64 * H * H, mid, joined as f64 * H * H))
    }

    fn value(&self, q: Vec3) -> f64 {
        self.shapes
            .iter()
            .rev()
            .find_map(|s| s.value(q))
            .unwrap_or(self.background)
    }

    /// Hounsfield values, slices one after the other: sub-samples averaged over each voxel, a
    /// small in-plane blur like that of a soft kernel, then noise.
    pub fn render(&self) -> Vec<i16> {
        let [w, h, d] = self.size;
        let n = self
            .spacing
            .map(|s| ((s / 0.2).ceil() as usize).clamp(2, 10));
        let half = self.spacing.iter().map(|s| s * s).sum::<f64>().sqrt() / 2.0;
        let mut out = vec![0i16; w * h * d];
        let mut slices: Vec<&mut [i16]> = out.chunks_mut(w * h).collect();
        each(&mut slices, |z, slice| {
            let mut raw = vec![self.background; w * h];
            const B: usize = 8;
            for by in 0..h.div_ceil(B) {
                for bx in 0..w.div_ceil(B) {
                    let mid = |b: usize| (b * B) as f64 + (B as f64 - 1.0) / 2.0;
                    let centre = self.world([mid(bx), mid(by), z as f64]);
                    let reach = (self.spacing[0].hypot(self.spacing[1])) * B as f64 / 2.0 + half;
                    // Values are constant where no edge is near.
                    let close = self
                        .shapes
                        .iter()
                        .any(|s| s.edge(centre).abs() < reach * 3.0 + 4.0);
                    let flat = (!close).then(|| self.value(centre));
                    for y in by * B..(by * B + B).min(h) {
                        for x in bx * B..(bx * B + B).min(w) {
                            let q = self.world([x as f64, y as f64, z as f64]);
                            raw[y * w + x] = flat.unwrap_or_else(|| {
                                if self.shapes.iter().all(|s| s.edge(q).abs() > half * 2.0) {
                                    return self.value(q);
                                }
                                let mut sum = 0.0;
                                for k in 0..n[2] {
                                    for j in 0..n[1] {
                                        for i in 0..n[0] {
                                            let o = |i: usize, a: usize| {
                                                ((i as f64 + 0.5) / n[a] as f64 - 0.5)
                                                    * self.spacing[a]
                                            };
                                            sum += self
                                                .value(q + Vec3::new(o(i, 0), o(j, 1), o(k, 2)));
                                        }
                                    }
                                }
                                sum / (n[0] * n[1] * n[2]) as f64
                            });
                        }
                    }
                }
            }
            let get = |x: isize, y: isize| {
                raw[y.clamp(0, h as isize - 1) as usize * w + x.clamp(0, w as isize - 1) as usize]
            };
            for y in 0..h {
                for x in 0..w {
                    let mut sum = 0.0;
                    for (dy, wy) in [(-1, 0.2), (0, 0.6), (1, 0.2)] {
                        for (dx, wx) in [(-1, 0.2), (0, 0.6), (1, 0.2)] {
                            sum += wx * wy * get(x as isize + dx, y as isize + dy);
                        }
                    }
                    let grain = if self.noise > 0.0 {
                        self.noise * normal_noise((z * w * h + y * w + x) as u64)
                    } else {
                        0.0
                    };
                    slice[y * w + x] = (sum + grain).round().clamp(-1024.0, 3071.0) as i16;
                }
            }
        });
        out
    }

    pub fn volume(&self) -> Volume {
        self.volume_of(&self.render())
    }

    pub fn volume_of(&self, values: &[i16]) -> Volume {
        build(
            values,
            self.size,
            self.spacing,
            self.world([0.0; 3]),
            Vec3::ZERO,
            None,
        )
    }
}

pub fn manager() -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::gib(4)))
}

fn build(
    values: &[i16],
    size: [usize; 3],
    spacing: [f64; 3],
    origin: Vec3,
    lean: Vec3,
    padding: Option<(i32, i32)>,
) -> Volume {
    let n = size[0] * size[1];
    let planes: Vec<ImagePlane> = (0..size[2])
        .map(|k| {
            ImagePlane::new(
                PatientPoint(origin + (Vec3::Z * spacing[2] + lean) * k as f64),
                Vec3::X,
                Vec3::Y,
                PixelSpacing::new(spacing[1], spacing[0]),
                size[1] as u32,
                size[0] as u32,
            )
            .expect("a sound plane")
        })
        .collect();
    let map = Mapping {
        signed: true,
        slope: 1.0,
        intercept: 0.0,
        padding,
    };
    let mut b = Builder::new(&manager(), &planes, &|| false).expect("a sound stack");
    while let Some(k) = b.next_index() {
        b.push(k, &values[k * n..(k + 1) * n], map, &|| false)
            .expect("a sound slice");
    }
    b.finish().expect("a full stack")
}

/// Noise on a stack whose slices are shifted against each other, with some padding.
pub fn tilted_noise() -> Volume {
    let size = [30, 26, 18];
    let values: Vec<i16> = (0..size.iter().product::<usize>() as u64)
        .map(|n| {
            if hash(n).is_multiple_of(97) {
                -2000
            } else {
                (hash(n) % 1500) as i16 - 500
            }
        })
        .collect();
    build(
        &values,
        size,
        [0.7, 0.9, 2.1],
        Vec3::new(-11.0, 40.0, 7.0),
        Vec3::new(0.0, 0.6, 0.0),
        Some((-2000, -2000)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_analytic_line_is_what_it_says() {
        let t = Tube::new(Vec3::ZERO, Vec3::Z, 10.0, Vec3::Y, 300.0)
            .arc(12.0, PI)
            .line(10.0);
        assert!((t.length() - (20.0 + 12.0 * PI)).abs() < 1e-9);
        // A half turn: back at the start height, one diameter aside.
        let (p, d) = t.at(t.length());
        assert!((p.z).abs() < 1e-9 && (p.x.abs() - 24.0).abs() < 1e-9 && d.dot(Vec3::Z) < -0.999);
        for k in 0..60 {
            let s = t.length() * f64::from(k) / 59.0;
            let (p, d) = t.at(s);
            let side = d.cross(Vec3::Y);
            let (back, away) = t.nearest(p + side * 1.5 + Vec3::Y * 2.0);
            assert!((back - s).abs() < 1e-6 && (away - 2.5).abs() < 1e-6, "{k}");
        }
    }

    #[test]
    fn a_filled_tube_holds_its_volume() {
        let scene = Scene {
            size: [40, 40, 30],
            spacing: [0.5, 0.5, 1.0],
            background: 0.0,
            noise: 0.0,
            shapes: vec![Shape::Tube(
                Tube::new(Vec3::new(0.3, -0.2, -40.0), Vec3::Z, 80.0, Vec3::Y, 400.0)
                    .radii(|_| [4.0, 2.0]),
            )],
        };
        let v = scene.render();
        let mean = |z: usize| {
            v[z * 1600..(z + 1) * 1600]
                .iter()
                .map(|x| f64::from(*x))
                .sum::<f64>()
        };
        let area = mean(15) / 400.0 * 0.25;
        assert!((area - 8.0 * PI).abs() < 0.15, "{area}");
    }
}
