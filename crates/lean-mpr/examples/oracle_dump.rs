//! Independent geometry comparison: writes the Rust MPR results line by line;
//! `tools/09g1/oracle/oracle.cpp` computes the same inputs with the ORIGINAL C++ `mpr_math.h` and
//! compares them. Usage: `oracle_dump <dosya>`.

use std::fmt::Write as _;
use std::sync::Arc;

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_mpr::labels::direction_label;
use lean_mpr::measure::{Measurement, Tool};
use lean_mpr::plane::{Geo, Sampling, fitted_plane, intersection};
use lean_mpr::reslice::reslice;
use lean_mpr::triad::{Basis, Triad, anatomical, rotate};
use lean_mpr::window::{Voi, gray8};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Builder, Mapping, Volume};

const PAD: i32 = -2000;

#[derive(Clone, Copy)]
struct Spec {
    n: (u32, u32, u32),
    sp: (f64, f64, f64),
    x: Vec3,
    y: Vec3,
    shear: Vec3,
    reversed: bool,
    slope: f64,
    intercept: f64,
}

/// The same formula on the C++ side. Not linear: a wrong neighbor or a wrong weight shows up.
fn raw(i: u32, j: u32, k: u32) -> i32 {
    // Padding block.
    if (3..6).contains(&i) && (2..5).contains(&j) && (1..3).contains(&k) {
        return PAD;
    }
    ((i * 37 + j * 101 + k * 211 + i * j * k) % 2000) as i32 - 1000
}

const ORIGIN: Vec3 = Vec3::new(-30.0, -20.0, 10.0);

impl Spec {
    fn build(&self, m: &Arc<ResourceManager>) -> Arc<Volume> {
        let normal = self.x.cross(self.y);
        let step = normal * self.sp.2 + self.shear;
        let mut order: Vec<u32> = (0..self.n.2).collect();
        if self.reversed {
            order.reverse();
        }
        let planes: Vec<_> = order
            .iter()
            .map(|&k| {
                ImagePlane::new(
                    PatientPoint(ORIGIN + step * f64::from(k)),
                    self.x,
                    self.y,
                    PixelSpacing::new(self.sp.1, self.sp.0),
                    self.n.1,
                    self.n.0,
                )
                .expect("plane")
            })
            .collect();
        let mut b = Builder::new(m, &planes, &|| false).expect("kurucu");
        while let Some(slot) = b.next_index() {
            let k = order[slot];
            let data: Vec<i16> = (0..self.n.1)
                .flat_map(|j| (0..self.n.0).map(move |i| raw(i, j, k) as i16))
                .collect();
            let map = Mapping {
                signed: true,
                slope: self.slope,
                intercept: self.intercept,
                padding: Some((PAD, PAD)),
            };
            b.push(slot, &data, map, &|| false).expect("kesit");
        }
        Arc::new(b.finish().expect("hacim"))
    }
}

struct Rng(u64);
impl Rng {
    /// [-1, 1)
    fn unit(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }
    fn vec(&mut self, s: f64) -> Vec3 {
        Vec3::new(self.unit() * s, self.unit() * s, self.unit() * s)
    }
}

fn v(out: &mut String, a: Vec3) {
    let _ = write!(out, " {} {} {}", a.x, a.y, a.z);
}

fn line(out: &mut String, tag: &str, vecs: &[Vec3], nums: &[f64]) {
    out.push_str(tag);
    for &a in vecs {
        v(out, a);
    }
    for n in nums {
        let _ = write!(out, " {n}");
    }
    out.push('\n');
}

fn main() {
    let path = std::env::args().nth(1).expect("output file");
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(1024)));
    let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
    let ax = Spec {
        n: (24, 20, 12),
        sp: (0.9, 1.1, 2.5),
        x: Vec3::new(1.0, 0.0, 0.0),
        y: Vec3::new(0.0, 1.0, 0.0),
        shear: Vec3::new(0.0, 0.0, 0.0),
        reversed: false,
        slope: 1.0,
        intercept: 0.0,
    };
    let specs = [
        ax,
        Spec {
            sp: (0.8, 0.8, 3.0),
            x: Vec3::new(c, s, 0.0),
            y: Vec3::new(-s, c, 0.0),
            ..ax
        },
        Spec {
            n: (20, 16, 14),
            sp: (0.7, 0.7, 5.0),
            x: Vec3::new(0.0, 1.0, 0.0),
            y: Vec3::new(0.0, 0.0, -1.0),
            ..ax
        },
        Spec {
            reversed: true,
            sp: (1.0, 1.0, 2.0),
            ..ax
        },
        Spec {
            shear: Vec3::new(0.0, 1.7, 0.0),
            sp: (1.0, 1.0, 2.0),
            ..ax
        },
        Spec {
            sp: (1.2, 0.6, 1.5),
            slope: -0.75,
            intercept: 300.5,
            ..ax
        },
    ];
    let angles = [
        0.0, 1.0, 15.0, 30.0, 44.0, 45.0, 46.0, 60.0, 89.0, 90.0, 91.0, -1.0, 179.0, 180.0,
    ];
    let mut rng = Rng(9);
    let mut out = String::new();

    for spec in &specs {
        let volume = spec.build(&m);
        let g = Geo(volume.geometry());
        let _ = write!(
            out,
            "V {} {} {} {} {} {}",
            spec.n.0, spec.n.1, spec.n.2, spec.sp.0, spec.sp.1, spec.sp.2
        );
        for a in [spec.x, spec.y, ORIGIN, spec.shear] {
            v(&mut out, a);
        }
        let _ = writeln!(
            out,
            " {} {} {}",
            u8::from(spec.reversed),
            spec.slope,
            spec.intercept
        );
        line(&mut out, "C", &[g.center()], &[]);
        let center = g.center();
        for _ in 0..200 {
            let (i, j, k) = (rng.unit() * 30.0, rng.unit() * 30.0, rng.unit() * 20.0);
            line(&mut out, "W", &[g.world(i, j, k)], &[i, j, k]);
            let p = center + rng.vec(60.0);
            let q = g.index(p).expect("indeks");
            line(
                &mut out,
                "I",
                &[p, g.clamp(p)],
                &[q.i, q.j, q.k, g.step_along(p - center)],
            );
        }
        // Planes: the anatomical set + a triple rotated at each angle.
        let mut bases: Vec<Basis> = Vec::new();
        for &deg in &angles {
            for view in 0..3 {
                let mut t = Triad::new();
                t.rotate_in_view(view, f64::to_radians(deg));
                bases.extend(t.planes);
            }
        }
        for (n, &basis) in bases.iter().enumerate() {
            let cursor = if n % 7 == 0 {
                center
            } else {
                center + rng.vec(9.0)
            };
            let max_side = [96, 256, 2048, 37][n % 4];
            let plane = fitted_plane(&g, basis, cursor, max_side);
            line(
                &mut out,
                "F",
                &[basis.u, basis.v, cursor, plane.origin],
                &[
                    f64::from(max_side),
                    plane.dx,
                    plane.dy,
                    f64::from(plane.width),
                    f64::from(plane.height),
                ],
            );
            let origin = cursor + rng.vec(5.0);
            let normal = anatomical(n % 3).normal();
            let normal = rotate(normal, basis.u, rng.unit());
            let seg = intersection(origin, normal, &plane);
            let ((x1, y1), (x2, y2)) = seg.unwrap_or(((0.0, 0.0), (0.0, 0.0)));
            line(
                &mut out,
                "X",
                &[origin, normal],
                &[f64::from(u8::from(seg.is_some())), x1, y1, x2, y2],
            );
        }
        // Reslice: every pixel.
        for (n, &basis) in bases.iter().enumerate().step_by(5) {
            let cursor = center + rng.vec(4.0);
            let plane: Sampling = fitted_plane(&g, basis, cursor, 48);
            for linear in [true, false] {
                let image = reslice(&volume, &m, plane, linear, 4, &|| false).expect("reslice");
                let _ = write!(out, "S");
                for a in [basis.u, basis.v, cursor] {
                    v(&mut out, a);
                }
                let _ = write!(out, " {} {n}", u8::from(linear));
                for value in image.values.as_slice() {
                    let _ = write!(out, " {value}");
                }
                out.push('\n');
            }
        }
    }

    for &deg in &angles {
        for _ in 0..20 {
            let (a, axis) = (rng.vec(10.0), rng.vec(1.0));
            let r = f64::to_radians(deg);
            line(&mut out, "R", &[a, axis, rotate(a, axis, r)], &[r]);
        }
    }
    // Long rotation sequences: drift and orthogonality.
    for seq in 0..20 {
        let n = if seq < 18 { 50 } else { 5000 };
        let mut t = Triad::new();
        let _ = write!(out, "T {n}");
        for _ in 0..n {
            let view = ((rng.unit() + 1.0) * 1.5) as usize % 3;
            let r = rng.unit() * 0.4;
            t.rotate_in_view(view, r);
            let _ = write!(out, " {view} {r}");
        }
        for p in t.planes {
            v(&mut out, p.u);
            v(&mut out, p.v);
        }
        out.push('\n');
    }
    let mut dirs = vec![
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, -1.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::new(0.0, 0.1, -0.995),
        Vec3::new(
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
        ),
    ];
    dirs.extend((0..500).map(|_| rng.vec(1.0)));
    for d in dirs {
        let label = direction_label(d);
        let label = if label.is_empty() { "-".into() } else { label };
        out.push('L');
        v(&mut out, d);
        let _ = writeln!(out, " {label}");
    }
    for n in 0..4000 {
        let width = [1.0, 2.0, 80.0, 400.0, 1500.0, 0.5][n % 6];
        let voi = Voi {
            center: (rng.unit() * 500.0).round(),
            width,
            invert: n % 2 == 0,
        };
        let value = if n % 11 == 0 {
            voi.center - 0.5
        } else {
            voi.center + rng.unit() * width
        };
        line(
            &mut out,
            "G",
            &[],
            &[
                value,
                voi.center,
                voi.width,
                f64::from(u8::from(voi.invert)),
                f64::from(gray8(value, voi)),
            ],
        );
    }
    for n in 0..200 {
        let mut t = Triad::new();
        t.rotate_in_view(n % 3, rng.unit() * 3.0);
        let basis = t.planes[(n / 3) % 3];
        let base = rng.vec(20.0);
        let at = |a: f64, b: f64| base + basis.u * a + basis.v * b;
        let mut distance = Measurement::new(Tool::Distance, basis, base);
        distance.b = base + rng.vec(40.0);
        line(
            &mut out,
            "D",
            &[distance.a, distance.b],
            &[distance.value()],
        );
        // Simple star-shaped polygon.
        let count = 3 + n % 6;
        let points: Vec<Vec3> = (0..count)
            .map(|i| {
                let angle = std::f64::consts::TAU * i as f64 / count as f64;
                let r = 10.0 + rng.unit() * 6.0;
                at(r * angle.cos(), r * angle.sin())
            })
            .collect();
        let mut area = Measurement::new(Tool::Area, basis, points[0]);
        for &p in &points[1..] {
            area.push_point(p).expect("nokta");
        }
        let area = area.finish().expect("alan");
        let _ = write!(out, "A");
        for a in [basis.u, basis.v] {
            v(&mut out, a);
        }
        let _ = write!(out, " {count}");
        for &p in &points {
            v(&mut out, p);
        }
        let _ = writeln!(out, " {}", area.value());
    }
    std::fs::write(&path, out).expect("yazma");
}
