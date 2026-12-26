//! The inner view on the processor: for every pixel a ray from the camera, in true perspective,
//! to the first place where the values rise to the wall level. It is the reference the GPU
//! picture (`lean_gpu::endo`, `endo.wgsl`) is held against, and it shares its numbers with it.
//!
//! Nothing is drawn that the volume does not hold: where the data ends the ray ends in a flat
//! dark blue, where no wall is met in black. The color of the wall is a chosen one and means
//! nothing.

use lean_geometry::Vec3;

use super::look::{FAR, Pose};
use crate::vessel::{Sampler, each};

/// Bisections of the step in which the wall was met.
pub const HALVINGS: usize = 7;
/// Where the data ends, and inside a wall.
pub const EDGE_RGB: [f64; 3] = [0.04, 0.06, 0.11];
pub const INSIDE_RGB: [f64; 3] = [0.20, 0.07, 0.06];
/// A warm tissue color and a neutral gray.
pub const WARM: [f64; 3] = [0.86, 0.55, 0.47];
pub const GREY: [f64; 3] = [0.74, 0.74, 0.72];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Wall level, HU.
    pub wall: f64,
    /// Vertical angle of view, degrees.
    pub fov: f64,
    /// Strength of the lamp at the camera; 1 is the usual one.
    pub light: f64,
    pub base: [f64; 3],
}

impl Look {
    pub fn tan(&self) -> f64 {
        (0.5 * self.fov.to_radians()).tan()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    /// Distance, and the unit normal towards the air.
    Wall {
        t: f64,
        n: Vec3,
    },
    Edge(f64),
    Far,
    /// The camera itself is not in air.
    Inside,
}

/// Step of a ray, mm.
pub fn step(s: &Sampler) -> f64 {
    0.5 * s.finest()
}

fn value_or(s: &Sampler, at: [f64; 3], fallback: f32) -> f32 {
    let top = s.size().map(|n| (n - 1) as f64);
    let v = s.at_index(std::array::from_fn(|a| at[a].clamp(0.0, top[a])));
    if v.is_nan() { fallback } else { v }
}

/// The direction of the wall for the light: differences between the corners of two cubes around
/// `p`, one and two voxels from it, in equal parts. Each direction is a mean of four
/// differences, so the stairs of the voxel grid do not show in the light.
pub fn gradient(s: &Sampler, p: Vec3) -> Vec3 {
    let q = s.index(p);
    let v = value_or(s, q, 0.0);
    let mut g = [0.0; 3];
    for (reach, weight) in [(1.0, 0.0625), (2.0, 0.03125)] {
        for k in 0..8 {
            let sign: [f64; 3] = std::array::from_fn(|a| if k >> a & 1 == 1 { 1.0 } else { -1.0 });
            let c: [f64; 3] = std::array::from_fn(|a| q[a] + sign[a] * reach);
            let value = f64::from(value_or(s, c, v));
            for a in 0..3 {
                g[a] += sign[a] * value * weight;
            }
        }
    }
    s.patient_gradient(g)
}

pub fn trace(s: &Sampler, wall: f32, eye: Vec3, dir: Vec3, most: f64) -> Hit {
    let o = s.index(eye);
    let unit = {
        let (a, b) = (s.index(Vec3::ZERO), s.index(dir));
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
    };
    let at = |t: f64| s.at_index([o[0] + unit[0] * t, o[1] + unit[1] * t, o[2] + unit[2] * t]);
    let first = at(0.0);
    if first.is_nan() {
        return Hit::Edge(0.0);
    }
    if first >= wall {
        return Hit::Inside;
    }
    let step = step(s);
    let mut t = 0.0;
    while t < most {
        let next = t + step;
        let v = at(next);
        if v.is_nan() {
            return Hit::Edge(t);
        }
        if v >= wall {
            let (mut lo, mut hi) = (t, next);
            for _ in 0..HALVINGS {
                let mid = 0.5 * (lo + hi);
                if at(mid) >= wall {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            let t = 0.5 * (lo + hi);
            let g = gradient(s, eye + dir * t);
            let n = (-g).try_normalize().unwrap_or(-dir);
            let n = if n.dot(dir) > 0.0 { -n } else { n };
            return Hit::Wall { t, n };
        }
        t = next;
    }
    Hit::Far
}

/// The color of a hit, 0…1. The lamp is at the camera: a wall is bright where it faces the
/// camera and near, dim far away and in folds; nothing burns out.
/// How far the light of the lamp wraps around a wall that is seen along its length.
const WRAP: f64 = 0.5;

pub fn colour(s: &Sampler, look: &Look, eye: Vec3, dir: Vec3, hit: Hit) -> [f64; 3] {
    let (t, n) = match hit {
        Hit::Wall { t, n } => (t, n),
        Hit::Edge(_) => return EDGE_RGB,
        Hit::Far => return [0.0; 3],
        Hit::Inside => return INSIDE_RGB,
    };
    let p = eye + dir * t;
    let facing = (-n.dot(dir)).max(0.0);
    // A lamp at the eye that also reaches walls seen along their length.
    let lit = (facing + WRAP) / (1.0 + WRAP);
    let reach = 30.0 * look.light;
    let fall = 1.0 / (1.0 + (t / reach) * (t / reach));
    let open = |mm: f64| {
        ((look.wall - f64::from(value_or(s, s.index(p + n * mm), look.wall as f32))) / 150.0)
            .clamp(0.0, 1.0)
    };
    let open = 0.5 * open(1.5) + 0.5 * open(4.0);
    let k = (0.04 + 0.06 * look.light + 0.90 * lit * fall + 0.10 * fall) * (0.55 + 0.45 * open);
    let shine = 0.10 * facing.powi(24) * fall;
    look.base
        .map(|c| 1.0 - (-1.8 * (c * k * 1.3 + shine)).exp())
}

fn pixel_ray(pose: &Pose, look: &Look, w: usize, h: usize, x: usize, y: usize) -> Vec3 {
    pose.ray(
        (x as f64 + 0.5) / w as f64 * 2.0 - 1.0,
        (y as f64 + 0.5) / h as f64 * 2.0 - 1.0,
        look.tan(),
        w as f64 / h as f64,
    )
}

/// The picture, RGBA rows from the top.
pub fn render(s: &Sampler, pose: &Pose, look: &Look, w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![255u8; w * h * 4];
    let mut rows: Vec<&mut [u8]> = out.chunks_mut(w.max(1) * 4).collect();
    each(&mut rows, |y, row| {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let d = pixel_ray(pose, look, w, h, x, y);
            let hit = trace(s, look.wall as f32, pose.eye, d, FAR);
            let c = colour(s, look, pose.eye, d, hit);
            for a in 0..3 {
                px[a] = (c[a] * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    });
    out
}

/// Distance to the wall for every pixel; infinite where none is met, NaN where the data ends.
pub fn depths(s: &Sampler, pose: &Pose, look: &Look, w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0f32; w * h];
    let mut rows: Vec<&mut [f32]> = out.chunks_mut(w.max(1)).collect();
    each(&mut rows, |y, row| {
        for (x, v) in row.iter_mut().enumerate() {
            let d = pixel_ray(pose, look, w, h, x, y);
            *v = match trace(s, look.wall as f32, pose.eye, d, FAR) {
                Hit::Wall { t, .. } => t as f32,
                Hit::Edge(_) => f32::NAN,
                Hit::Far => f32::INFINITY,
                Hit::Inside => 0.0,
            };
        }
    });
    out
}
