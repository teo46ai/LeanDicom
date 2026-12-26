//! 12F.1: where on a ray the eye finds something, for choosing a turning point. A volume has no
//! single surface; this is a viewing aid, not a measurement.
//!
//! The rule is deterministic: absorption is summed along the ray as the renderer defines it, and
//! the thinnest layer that takes [`SHARE`] of the light is searched. Bone behind translucent muscle
//! is such a layer, muscle in front of it is not. Without one the ray has no trustworthy depth.

use std::sync::Arc;

use crate::cinematic::{Scene, Table};
use crate::dvr::{Cut, Grid, add, dot, mul, ray_box, sub};
use lean_geometry::Vec3;

/// Depth over which a border may spread and still count as one place, in millimeters.
pub const LAYER_MM: f64 = 4.0;
/// Part of the light that has to end inside one layer.
pub const SHARE: f64 = 0.3;
/// Less than this along the whole ray is background.
const VISIBLE: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Picked {
    /// Patient position.
    At(Vec3),
    /// Something is there, but nowhere concentrated.
    Unclear,
    Nothing,
}

/// `value` samples the volume at a voxel position of `grid`.
pub fn pick(
    grid: &Grid,
    value: impl Fn([f64; 3]) -> Option<f64>,
    table: &Table,
    scene: &Scene,
    cuts: &[Arc<Cut>],
    (origin, dir): (Vec3, Vec3),
) -> Picked {
    let (o, d) = (grid.voxel_of(origin), grid.voxel_of_vector(dir));
    let Some((mut near, mut far)) = ray_box(o, d, [0.0; 3], grid.size.map(|n| f64::from(n - 1)))
    else {
        return Picked::Nothing;
    };
    if let Some((lo, hi)) = scene.clip.slab {
        let ahead = scene.camera.forward();
        let rate = dot(dir, ahead).max(1e-6);
        let depth = dot(sub(origin, grid.center()), ahead);
        near = near.max((lo - depth) / rate);
        far = far.min((hi - depth) / rate);
    }
    let step = 0.25 * grid.min_pitch();
    let count = ((far - near) / step).ceil();
    if !(1.0..1e6).contains(&count) {
        return Picked::Nothing;
    }
    // Light that ends in every step.
    let (mut clear, mut ended) = (1.0, Vec::with_capacity(count as usize));
    for i in 0..count as usize {
        let t = near + (i as f64 + 0.5) * step;
        let sigma = value(std::array::from_fn(|a| o[a] + d[a] * t)).map_or(0.0, |v| table.sigma(v));
        let kept = sigma > 0.0
            && (cuts.is_empty() || {
                let p = add(origin, mul(dir, t));
                cuts.iter().all(|c| c.shows(p))
            });
        let left = if kept {
            clear * (-sigma * step).exp()
        } else {
            clear
        };
        ended.push(clear - left);
        clear = left;
    }
    if 1.0 - clear < VISIBLE {
        return Picked::Nothing;
    }
    let width = ((LAYER_MM / step).round() as usize).clamp(1, ended.len());
    let (mut inside, mut best) = (ended[..width].iter().sum::<f64>(), (0.0, 0));
    best.0 = inside;
    for first in 1..=ended.len() - width {
        inside += ended[first + width - 1] - ended[first - 1];
        if inside > best.0 + 1e-12 {
            best = (inside, first);
        }
    }
    if best.0 < SHARE {
        return Picked::Unclear;
    }
    let layer = &ended[best.1..best.1 + width];
    let mean = layer
        .iter()
        .enumerate()
        .map(|(i, w)| w * (i as f64 + 0.5))
        .sum::<f64>()
        / best.0;
    let t = near + (best.1 as f64 + mean) * step;
    Picked::At(add(origin, mul(dir, t)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cinematic::{Light, Look, Material};
    use crate::dvr::{Camera, Clip, Screen};

    /// Air; muscle from j = 40 to 80; a bone plate from j = 50 to 56 on the left half.
    fn value(q: [f64; 3]) -> Option<f64> {
        let (x, y) = (q[0], q[1]);
        Some(if x < 50.0 && (50.0..56.0).contains(&y) {
            1100.0
        } else if (40.0..80.0).contains(&y) && x < 80.0 {
            60.0
        } else {
            -1000.0
        })
    }
    fn setup(look: Look) -> (Grid, Scene, Table) {
        let v = Vec3::new;
        let axis = [v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)];
        let grid = Grid::new(v(0.0, 0.0, 0.0), axis, [101, 101, 101]).unwrap();
        let scene = Scene {
            camera: Camera::default(),
            clip: Clip::default(),
            material: Material::of(look, (0.0, 1.0)),
            light: Light::default(),
            bounces: 1,
        };
        let table = scene.material.table((-1024.0, 3071.0));
        (grid, scene, table)
    }
    fn through(grid: &Grid, scene: &Scene, table: &Table, x: f64, cuts: &[Arc<Cut>]) -> Picked {
        let point = Vec3::new(x - 50.0, 0.0, 0.0);
        let (px, py) = scene.camera.project(grid, 400, 400, point);
        let ray = scene.camera.ray(grid, 400, 400, px, py);
        pick(grid, value, table, scene, cuts, ray)
    }

    #[test]
    fn bone_behind_muscle_is_found_and_fog_and_background_are_refused() {
        let (g, mut s, t) = setup(Look::General);
        for fov in [0.0, 20.0] {
            s.camera.fov = fov;
            let Picked::At(p) = through(&g, &s, &t, 30.0, &[]) else {
                panic!("the plate is missed at {fov}");
            };
            assert!(
                (p.x - 30.0).abs() < 1.0 && (49.5..52.0).contains(&p.y),
                "{p:?}"
            );
            assert_eq!(
                through(&g, &s, &t, 65.0, &[]),
                Picked::Unclear,
                "muscle alone"
            );
            assert_eq!(through(&g, &s, &t, 95.0, &[]), Picked::Nothing);
        }
    }

    #[test]
    fn slab_and_cuts_count() {
        let (g, mut s, t) = setup(Look::Bone);
        // Only what lies before the plate.
        s.clip.slab = Some((-40.0, -5.0));
        assert_eq!(through(&g, &s, &t, 30.0, &[]), Picked::Nothing);
        s.clip.slab = None;
        for fov in [0.0, 30.0] {
            s.camera.fov = fov;
            let screen = Screen::of(&s.camera, &g, 400, 400);
            let (x, y) = s.camera.project(&g, 400, 400, Vec3::new(-20.0, 0.0, 0.0));
            let square = |r: f64| {
                [
                    (x - r, y - r),
                    (x + r, y - r),
                    (x + r, y + r),
                    (x - r, y + r),
                ]
            };
            let cut = [Arc::new(Cut::new(&square(12.0), &screen, false).unwrap())];
            assert_eq!(through(&g, &s, &t, 30.0, &cut), Picked::Nothing, "{fov}");
            assert!(
                matches!(through(&g, &s, &t, 8.0, &cut), Picked::At(_)),
                "{fov}"
            );
        }
    }

    #[test]
    fn a_perspective_cut_removes_the_same_pixels_at_every_depth() {
        let (g, mut s, _) = setup(Look::Bone);
        s.camera.fov = 40.0;
        s.camera.rotate(40.0, 25.0);
        s.camera.pan = (7.0, -4.0);
        let (w, h) = (500, 360);
        let outline = [(100.0, 90.0), (260.0, 70.0), (300.0, 210.0), (140.0, 240.0)];
        let cut = Cut::new(&outline, &Screen::of(&s.camera, &g, w, h), false).unwrap();
        for ((x, y), inside) in [
            ((200.0, 150.0), true),
            ((112.0, 97.0), true),
            ((285.0, 205.0), true),
            ((95.0, 150.0), false),
            ((290.0, 90.0), false),
            ((400.0, 300.0), false),
        ] {
            let (o, d) = s.camera.ray(&g, w, h, x, y);
            for t in [0.6, 0.8, 1.0, 1.2, 1.5] {
                let p = add(o, mul(d, t * s.camera.eye_distance(&g).unwrap()));
                assert_eq!(cut.selects(p), inside, "{x} {y} at {t}");
            }
            assert!(!cut.selects(add(o, mul(d, -50.0))), "behind the eye");
        }
    }
}
