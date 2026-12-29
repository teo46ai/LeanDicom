//! Synthetic scenes with a known answer, for tests, measurements and the demonstration.
//!
//! Bodies are given by their distance to the border, blurred like a scanner does (partial volume),
//! with noise that is correlated between neighbours. They resemble situations of a study, not a
//! person.

use lean_geometry::Vec3;
use lean_volume::Mapping;

use crate::grid::{Block, Grid};
use crate::image::Image;
use crate::mask::Mask;

pub struct Scene {
    pub name: &'static str,
    pub grid: Grid,
    pub values: Vec<i16>,
    pub truth: Mask,
    pub ct: bool,
    /// Used to choose parameters. The others only judge them.
    pub tuning: bool,
}

const SIGNED: Mapping = Mapping {
    signed: true,
    slope: 1.0,
    intercept: 0.0,
    padding: None,
};

impl Scene {
    /// Stored numbers and their calibration, as a volume holds them.
    pub fn stored(&self) -> (Vec<u16>, Vec<Mapping>) {
        let codes = self
            .values
            .iter()
            .map(|v| (i32::from(*v) + 32768) as u16)
            .collect();
        (codes, vec![SIGNED; self.grid.n()[2]])
    }

    pub fn image<'a>(&self, stored: &'a (Vec<u16>, Vec<Mapping>)) -> Image<'a> {
        Image::new(self.grid.n(), &stored.0, &stored.1)
    }
}

/// Random numbers that are the same on every run.
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn normal(&mut self) -> f64 {
        let u = self.unit().max(1e-12);
        (-2.0 * u.ln()).sqrt() * (self.unit() * std::f64::consts::TAU).cos()
    }
}

/// Distances to a border, negative inside.
fn ball(p: Vec3, c: [f64; 3], r: f64) -> f64 {
    (p - at(c)).length() - r
}
fn at(c: [f64; 3]) -> Vec3 {
    Vec3::new(c[0], c[1], c[2])
}
fn oval(p: Vec3, c: [f64; 3], r: [f64; 3]) -> f64 {
    let d = p - at(c);
    let k = ((d.x / r[0]).powi(2) + (d.y / r[1]).powi(2) + (d.z / r[2]).powi(2)).sqrt();
    let g = ((d.x / (r[0] * r[0])).powi(2)
        + (d.y / (r[1] * r[1])).powi(2)
        + (d.z / (r[2] * r[2])).powi(2))
    .sqrt();
    if g < 1e-9 {
        return -r[0].min(r[1]).min(r[2]);
    }
    k * (k - 1.0) / g
}
fn rod(p: Vec3, a: [f64; 3], b: [f64; 3], r: f64) -> f64 {
    let (a, b) = (at(a), at(b));
    let d = b - a;
    let t = ((p - a).dot(d) / d.length_squared()).clamp(0.0, 1.0);
    (p - a - d * t).length() - r
}
/// Lumps: a smooth pattern between -1 and 1.
fn lumps(p: Vec3, wide: f64) -> f64 {
    let q = p * (std::f64::consts::TAU / wide);
    ((q.x + 0.7 * q.y).sin() + (q.y - 0.4 * q.z + 1.3).sin() + (q.z + 0.5 * q.x + 2.1).sin()) / 3.0
}

struct Plan {
    name: &'static str,
    n: [usize; 3],
    mm: [f64; 3],
    /// Lean of the slices, and turn of the whole grid.
    tilt: f64,
    turn: f64,
    /// Width of a blurred border, millimeters, and noise.
    blur: f64,
    noise: f64,
    ct: bool,
    tuning: bool,
    /// Value and distance to the border of the target at a place from the center.
    body: fn(Vec3, f64) -> (f64, f64),
}

/// Lays bodies over each other: `from` where `d` is outside, `to` inside, mixed over the border.
fn lay(from: f64, to: f64, d: f64, blur: f64) -> f64 {
    let t = (0.5 - d / blur).clamp(0.0, 1.0);
    let t = t * t * (3.0 - 2.0 * t);
    from + (to - from) * t
}

const PLANS: &[Plan] = &[
    Plan {
        name: "organs that touch, 15 HU apart",
        n: [110, 100, 60],
        mm: [0.9, 0.9, 1.5],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.6,
        noise: 12.0,
        ct: true,
        tuning: true,
        body: |p, w| {
            let a = oval(p, [-15.0, 0.0, 0.0], [26.0, 32.0, 30.0]);
            let b = oval(p, [32.0, 6.0, 0.0], [20.0, 26.0, 24.0]).max(-a);
            let v = lay(-95.0, 48.0, b, w);
            (lay(v, 63.0, a, w), a)
        },
    },
    Plan {
        name: "kidney in fat, cortex and medulla",
        n: [100, 100, 60],
        mm: [0.8, 0.8, 1.5],
        tilt: 0.0,
        turn: 0.3,
        blur: 1.5,
        noise: 14.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let a =
                oval(p, [0.0, 0.0, 0.0], [17.0, 25.0, 36.0]).max(-ball(p, [20.0, 0.0, 0.0], 10.0));
            let core = oval(p, [2.0, 0.0, 0.0], [9.0, 17.0, 28.0]);
            let v = lay(180.0, 125.0, core, w * 2.0);
            (lay(-95.0, v, a, w), a)
        },
    },
    Plan {
        name: "nodule with a vessel",
        n: [90, 90, 60],
        mm: [0.7, 0.7, 1.0],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.4,
        noise: 25.0,
        ct: true,
        tuning: true,
        body: |p, w| {
            let a = ball(p, [0.0, 0.0, 0.0], 8.0) + 0.8 * lumps(p, 9.0);
            let v = rod(p, [5.0, 2.0, 0.0], [32.0, 14.0, 18.0], 2.2);
            (lay(lay(-860.0, 45.0, v, w), 35.0, a, w), a)
        },
    },
    Plan {
        name: "nodule on the pleura",
        n: [90, 90, 60],
        mm: [0.7, 0.7, 1.0],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.4,
        noise: 25.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let wall = ball(p, [0.0, -30.0, 0.0], 60.0);
            let a = ball(p, [2.0, 24.0, 0.0], 8.0).max(wall);
            let v = lay(48.0, -860.0, wall, w);
            (lay(v, 35.0, a, w), a)
        },
    },
    Plan {
        name: "fluid between lung and chest wall",
        n: [120, 100, 50],
        mm: [0.8, 0.8, 1.5],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.6,
        noise: 14.0,
        ct: true,
        tuning: true,
        body: |p, w| {
            let wall = oval(p, [0.0, -30.0, 0.0], [44.0, 58.0, 90.0]);
            let lung = oval(p, [0.0, -42.0, 0.0], [43.0, 55.0, 88.0]);
            let a = wall.max(-lung);
            let v = lay(58.0, 8.0, wall, w);
            (lay(v, -850.0, lung, w), a)
        },
    },
    Plan {
        name: "contrast-filled vessel beside bone",
        n: [100, 100, 60],
        mm: [0.6, 0.6, 1.0],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.3,
        noise: 18.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let a = rod(p, [-9.0, 0.0, -40.0], [-9.0, 6.0, 40.0], 8.0);
            let bone = oval(p, [14.5, 3.0, 0.0], [14.0, 18.0, 60.0]);
            let inner = oval(p, [14.5, 3.0, 0.0], [11.0, 15.0, 57.0]);
            let v = lay(
                lay(55.0, 900.0, bone, w),
                280.0 + 60.0 * lumps(p, 6.0),
                inner,
                w,
            );
            (lay(v, 340.0, a, w), a)
        },
    },
    Plan {
        name: "two muscles with a film of fat",
        n: [110, 100, 50],
        mm: [0.7, 0.7, 2.0],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.5,
        noise: 9.0,
        ct: true,
        tuning: true,
        body: |p, w| {
            let bend = p.x - 5.0 * (p.y / 18.0).sin();
            let all = oval(p, [0.0, 0.0, 0.0], [32.0, 26.0, 70.0]);
            let a = all.max(bend + 0.6);
            let b = all.max(-bend + 0.6);
            (lay(-100.0, 58.0, a.min(b), w), a)
        },
    },
    Plan {
        name: "cyst in the liver",
        n: [90, 90, 50],
        mm: [0.8, 0.8, 1.5],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.6,
        noise: 15.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let a = oval(p, [0.0, 0.0, 0.0], [15.0, 12.0, 13.0]);
            (lay(62.0 + 4.0 * lumps(p, 30.0), 7.0, a, w), a)
        },
    },
    Plan {
        name: "mass with a dark core and a bright rim",
        n: [110, 110, 60],
        mm: [0.8, 0.8, 1.5],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.8,
        noise: 14.0,
        ct: true,
        tuning: true,
        body: |p, w| {
            let a = oval(p, [0.0, 0.0, 0.0], [22.0, 19.0, 21.0]) + 1.5 * lumps(p, 21.0);
            let core = oval(p, [3.0, -2.0, 0.0], [13.0, 11.0, 12.0]) + 2.0 * lumps(p, 14.0);
            let v = lay(105.0 + 14.0 * lumps(p, 8.0), 28.0, core, w * 1.5);
            (lay(62.0, v, a, w), a)
        },
    },
    Plan {
        name: "lesion with little contrast",
        n: [90, 90, 50],
        mm: [0.8, 0.8, 1.5],
        tilt: 0.0,
        turn: 0.0,
        blur: 2.4,
        noise: 13.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let a = oval(p, [0.0, 0.0, 0.0], [14.0, 12.0, 13.0]) + lumps(p, 17.0);
            (lay(64.0, 42.0, a, w), a)
        },
    },
    Plan {
        name: "noise as large as the contrast",
        n: [90, 90, 50],
        mm: [0.8, 0.8, 1.5],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.6,
        noise: 38.0,
        ct: true,
        tuning: true,
        body: |p, w| {
            let a = oval(p, [0.0, 0.0, 0.0], [16.0, 13.0, 15.0]);
            (lay(60.0, 18.0, a, w), a)
        },
    },
    Plan {
        name: "MR with uneven brightness",
        n: [110, 100, 40],
        mm: [0.9, 0.9, 3.0],
        tilt: 0.0,
        turn: 0.5,
        blur: 1.8,
        noise: 16.0,
        ct: false,
        tuning: false,
        body: |p, w| {
            let a = oval(p, [0.0, 0.0, 0.0], [24.0, 18.0, 30.0]);
            let b = oval(p, [-8.0, 34.0, 0.0], [30.0, 14.0, 40.0]);
            let v = lay(lay(90.0, 210.0, b, w), 380.0, a, w);
            (v * (1.0 + 0.3 * (p.x / 40.0 + p.y / 90.0).sin()), a)
        },
    },
    Plan {
        name: "thick slices",
        n: [100, 100, 14],
        mm: [0.8, 0.8, 5.0],
        tilt: 0.0,
        turn: 0.0,
        blur: 3.0,
        noise: 9.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let a = oval(p, [0.0, 0.0, 0.0], [22.0, 17.0, 20.0]);
            (lay(-90.0, 55.0 + 8.0 * lumps(p, 25.0), a, w), a)
        },
    },
    Plan {
        name: "leaning slices",
        n: [100, 110, 40],
        mm: [0.8, 0.8, 2.0],
        tilt: 0.35,
        turn: 0.4,
        blur: 1.6,
        noise: 14.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let a = oval(p, [0.0, 0.0, 0.0], [22.0, 15.0, 18.0]);
            let b = ball(p, [-24.0, 12.0, 0.0], 12.0).max(-a);
            (lay(lay(-60.0, 20.0, b, w), 70.0, a, w), a)
        },
    },
    Plan {
        name: "thin branching vessel",
        n: [100, 100, 60],
        mm: [0.6, 0.6, 0.8],
        tilt: 0.0,
        turn: 0.0,
        blur: 1.2,
        noise: 20.0,
        ct: true,
        tuning: false,
        body: |p, w| {
            let a = rod(p, [-26.0, -10.0, -10.0], [0.0, 0.0, 0.0], 3.0)
                .min(rod(p, [0.0, 0.0, 0.0], [24.0, 14.0, 12.0], 2.2))
                .min(rod(p, [0.0, 0.0, 0.0], [22.0, -16.0, 4.0], 1.8));
            (lay(45.0, 320.0, a, w), a)
        },
    },
];

/// All scenes, or the ones that `want` names.
pub fn scenes(want: impl Fn(&str, bool) -> bool) -> Vec<Scene> {
    PLANS
        .iter()
        .enumerate()
        .filter(|(_, p)| want(p.name, p.tuning))
        .map(|(i, p)| build(p, i as u64 + 1))
        .collect()
}

fn build(p: &Plan, seed: u64) -> Scene {
    let (s, c) = p.turn.sin_cos();
    let x = Vec3::new(c, s, 0.0);
    let y = Vec3::new(-s, c, 0.0);
    let z = Vec3::new(0.0, 0.0, 1.0) + y * p.tilt.tan();
    let grid = Grid::even(
        p.n,
        Vec3::new(0.0, 0.0, 0.0),
        x * p.mm[0],
        y * p.mm[1],
        z * p.mm[2],
    );
    let mid = grid.offset(p.n.map(|n| (n as f64 - 1.0) / 2.0));
    let b = Block::whole(p.n);
    let mut value = vec![0.0f32; b.len()];
    let mut inside = vec![0u8; b.len()];
    for i in 0..b.len() {
        let (v, d) = (p.body)(grid.offset(b.place(i).map(|v| v as f64)) - mid, p.blur);
        value[i] = v as f32;
        inside[i] = u8::from(d <= 0.0);
    }
    let mut dice = Dice::new(seed);
    let mut noise: Vec<f32> = (0..b.len()).map(|_| dice.normal() as f32).collect();
    let small = p.mm[0].min(p.mm[1]);
    for a in 0..2 {
        crate::edit::blur(&mut noise, b, &grid, a, small * 0.6);
    }
    let power = (noise.iter().map(|v| f64::from(v * v)).sum::<f64>() / noise.len() as f64).sqrt();
    let k = (p.noise / power) as f32;
    let values = value
        .iter()
        .zip(&noise)
        .map(|(v, n)| (v + n * k).round() as i16)
        .collect();
    Scene {
        name: p.name,
        truth: Mask::from_bytes(p.n, b, &inside),
        grid,
        values,
        ct: p.ct,
        tuning: p.tuning,
    }
}
