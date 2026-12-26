//! 12F.1: handling of the one [`Camera`]: orientation as three angles, turning about a chosen
//! point, a perspective projection and the ray and the projection of a point in both.
//!
//! The camera itself stays an orthonormal pair of directions. Angles are only a way to write and to
//! read it, so nothing is lost at the poles and a rounded number on screen never feeds back.
//!
//! Angles, in degrees, from the anterior view:
//! * `azimuth`: the camera walks around the patient's long axis. Positive towards the patient's
//!   right: 90 looks from the right, -90 from the left, 180 from behind.
//! * `elevation`: the camera rises. 90 looks from above (the head), -90 from below.
//! * `roll`: the picture turns clockwise in its own plane.
//!
//! They apply in this order: azimuth, elevation, roll.

use crate::dvr::{Camera, Grid, add, cross, dot, mul, sub, unit};
use lean_geometry::Vec3;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Angles {
    pub azimuth: f64,
    pub elevation: f64,
    pub roll: f64,
}

/// Into (-180, 180].
pub fn wrapped(degrees: f64) -> f64 {
    let d = degrees.rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

/// Closer to a pole than this the azimuth cannot be read from the direction: the last one stays.
const POLE: f64 = 1e-6;
/// Largest opening angle of the perspective at zoom 1.
pub const MAX_FOV: f64 = 60.0;

/// Level right, and up, of a camera at these angles without roll.
fn level(azimuth: f64, elevation: f64) -> (Vec3, Vec3) {
    let (sa, ca) = azimuth.to_radians().sin_cos();
    let (se, ce) = elevation.to_radians().sin_cos();
    let right = Vec3::new(ca, -sa, 0.0);
    // Towards the camera.
    let out = Vec3::new(-sa * ce, -ca * ce, se);
    (right, cross(out, right))
}

impl Angles {
    pub fn new(azimuth: f64, elevation: f64, roll: f64) -> Self {
        Self {
            azimuth,
            elevation,
            roll,
        }
    }

    /// Screen right and up in the patient.
    pub fn basis(&self) -> (Vec3, Vec3) {
        let (right, up) = level(self.azimuth, self.elevation.clamp(-90.0, 90.0));
        let (s, c) = self.roll.to_radians().sin_cos();
        (
            unit(add(mul(right, c), mul(up, s))),
            unit(sub(mul(up, c), mul(right, s))),
        )
    }

    /// The angles of an orientation. At a pole `last` decides how the turn is shared between
    /// azimuth and roll; the orientation is the same either way.
    pub fn of(camera: &Camera, last: f64) -> Self {
        let f = camera.forward();
        let out = Vec3::new(-f.x, -f.y, -f.z);
        let elevation = out.z.clamp(-1.0, 1.0).asin();
        let flat = out.x.hypot(out.y);
        let azimuth = if flat > POLE {
            (-out.x).atan2(-out.y).to_degrees()
        } else {
            last
        };
        // The angle from the exact horizontal part: asin loses digits near a pole.
        let elevation =
            flat.atan2(out.z.abs()).to_degrees() * -elevation.signum() + 90.0 * elevation.signum();
        let (right, up) = level(azimuth, elevation);
        let roll = dot(camera.right, up).atan2(dot(camera.right, right));
        Self {
            azimuth: wrapped(azimuth),
            elevation,
            roll: wrapped(roll.to_degrees()),
        }
    }
}

impl Camera {
    /// Distance of the eye from the volume center; `None` for parallel rays. The volume stays in
    /// front of the eye at every zoom: zooming enlarges the picture, the eye does not move.
    pub fn eye_distance(&self, grid: &Grid) -> Option<f64> {
        (self.fov > 0.0)
            .then(|| grid.radius() / (self.fov.min(MAX_FOV).to_radians() / 2.0).tan())
            .filter(|d| d.is_finite())
    }

    /// Start and unit direction of the ray through image position (x, y) in pixels, corner (0, 0).
    pub fn ray(&self, grid: &Grid, width: u32, height: u32, x: f64, y: f64) -> (Vec3, Vec3) {
        let start = self.ray_origin(grid, width, height, x - 0.5, y - 0.5);
        let ahead = self.forward();
        let Some(far) = self.eye_distance(grid) else {
            return (start, ahead);
        };
        let eye = add(grid.center(), mul(ahead, -far));
        // `start` lies two radii before the plane of the center.
        let on_plane = add(start, mul(ahead, 2.0 * grid.radius()));
        (eye, unit(sub(on_plane, eye)))
    }

    /// How much larger than on the plane of the center a point (from the center) appears.
    fn magnification(&self, grid: &Grid, point: Vec3) -> f64 {
        self.eye_distance(grid)
            .map_or(1.0, |d| d / (d + dot(point, self.forward())))
    }

    /// Image position in pixels, corner (0, 0), of a point given from the volume center.
    pub fn project(&self, grid: &Grid, width: u32, height: u32, point: Vec3) -> (f64, f64) {
        let mm = self.mm_per_pixel(grid, width, height);
        let k = self.magnification(grid, point);
        (
            f64::from(width) / 2.0 + (dot(point, self.right) * k + self.pan.0) / mm,
            f64::from(height) / 2.0 - (dot(point, self.up) * k + self.pan.1) / mm,
        )
    }

    /// `change` alters the orientation or the projection; `pivot` (from the volume center) keeps
    /// its place in the picture.
    pub fn about(&mut self, grid: &Grid, pivot: Vec3, change: impl FnOnce(&mut Camera)) {
        let place = |c: &Camera| {
            let k = c.magnification(grid, pivot);
            (dot(pivot, c.right) * k, dot(pivot, c.up) * k)
        };
        let before = place(self);
        let pan = self.pan;
        change(self);
        let after = place(self);
        self.pan = (pan.0 + before.0 - after.0, pan.1 + before.1 - after.1);
    }

    pub fn point(&mut self, angles: Angles) {
        (self.right, self.up) = angles.basis();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvr::View;

    fn grid() -> Grid {
        Grid::new(
            Vec3::new(-40.0, 12.0, 300.0),
            [
                Vec3::new(0.7, 0.0, 0.0),
                Vec3::new(0.0, 0.7, 0.1),
                Vec3::new(0.0, 0.0, 1.5),
            ],
            [200, 180, 90],
        )
        .unwrap()
    }
    fn near(a: Vec3, b: Vec3) -> bool {
        let d = sub(a, b);
        dot(d, d).sqrt() < 1e-9
    }
    fn at(azimuth: f64, elevation: f64, roll: f64) -> Camera {
        let mut c = Camera::default();
        c.point(Angles::new(azimuth, elevation, roll));
        c
    }
    fn orthonormal(c: &Camera) -> bool {
        (dot(c.right, c.right) - 1.0).abs() < 1e-12
            && (dot(c.up, c.up) - 1.0).abs() < 1e-12
            && dot(c.right, c.up).abs() < 1e-12
    }

    #[test]
    fn angles_name_the_side_the_camera_stands_on() {
        // Towards the camera, in LPS.
        for ((a, e), out, letters) in [
            ((0.0, 0.0), (0.0, -1.0, 0.0), ["R", "L", "S", "I"]),
            ((180.0, 0.0), (0.0, 1.0, 0.0), ["L", "R", "S", "I"]),
            ((90.0, 0.0), (-1.0, 0.0, 0.0), ["P", "A", "S", "I"]),
            ((-90.0, 0.0), (1.0, 0.0, 0.0), ["A", "P", "S", "I"]),
            ((0.0, 90.0), (0.0, 0.0, 1.0), ["R", "L", "P", "A"]),
            ((0.0, -90.0), (0.0, 0.0, -1.0), ["R", "L", "A", "P"]),
        ] {
            let c = at(a, e, 0.0);
            let f = c.forward();
            assert!(near(
                Vec3::new(-f.x, -f.y, -f.z),
                Vec3::new(out.0, out.1, out.2)
            ));
            assert_eq!(c.letters(), letters, "{a} {e}");
        }
        // The zero is the existing anterior view, and the side views agree with it.
        for (view, a) in [
            (View::Anterior, 0.0),
            (View::Right, 90.0),
            (View::Left, -90.0),
            (View::Posterior, 180.0),
        ] {
            let (c, v) = (at(a, 0.0, 0.0), Camera::looking(view));
            assert!(near(c.right, v.right) && near(c.up, v.up), "{view:?}");
        }
        // Clockwise: what was up is now at the right.
        assert_eq!(at(0.0, 0.0, 90.0).letters(), ["I", "S", "R", "L"]);
    }

    #[test]
    fn angles_are_read_back_and_a_second_entry_changes_nothing() {
        for a in [-179.0, -90.0, -15.0, 0.0, 30.0, 135.0, 180.0] {
            for e in [-90.0, -89.999, -15.0, 0.0, 45.0, 89.9, 90.0] {
                for r in [-170.0, -5.0, 0.0, 5.0, 90.0, 180.0] {
                    let c = at(a, e, r);
                    assert!(orthonormal(&c));
                    let b = Angles::of(&c, a);
                    assert!((b.elevation - e).abs() < 1e-7, "{a} {e} {r}: {b:?}");
                    assert!(wrapped(b.azimuth - a).abs() < 1e-4, "{a} {e} {r}: {b:?}");
                    assert!(wrapped(b.roll - r).abs() < 1e-4, "{a} {e} {r}: {b:?}");
                    let again = at(b.azimuth, b.elevation, b.roll);
                    assert!(near(again.right, c.right) && near(again.up, c.up));
                }
            }
        }
        // After a free turn the same three numbers give the same view.
        let first = at(30.0, -15.0, 5.0);
        let mut c = first;
        c.rotate(133.0, -71.0);
        assert!(!near(c.right, first.right));
        c.point(Angles::new(30.0, -15.0, 5.0));
        assert_eq!((c.right, c.up), (first.right, first.up));
    }

    #[test]
    fn dragging_over_a_pole_is_smooth_and_keeps_the_basis() {
        let mut c = at(20.0, 60.0, 0.0);
        let mut last = 20.0;
        for _ in 0..2000 {
            let before = c;
            c.rotate(0.3, 1.0);
            assert!(orthonormal(&c));
            assert!(dot(c.right, before.right) > 0.999 && dot(c.up, before.up) > 0.999);
            let b = Angles::of(&c, last);
            assert!(b.azimuth.is_finite() && b.elevation.is_finite() && b.roll.is_finite());
            last = b.azimuth;
            let again = at(b.azimuth, b.elevation, b.roll);
            assert!(near(again.right, c.right) && near(again.up, c.up));
        }
        let start = at(10.0, 10.0, 0.0);
        let mut c = start;
        for _ in 0..4 {
            let b = Angles::of(&c, 0.0);
            c.point(Angles {
                roll: b.roll + 90.0,
                ..b
            });
        }
        assert!(near(c.right, start.right) && near(c.up, start.up));
    }

    #[test]
    fn the_pivot_keeps_its_place_in_both_projections() {
        let g = grid();
        let pivot = Vec3::new(31.0, -44.0, 52.0);
        for fov in [0.0, 10.0, 45.0] {
            let mut c = at(12.0, 7.0, 3.0);
            (c.fov, c.zoom, c.pan) = (fov, 3.4, (18.0, -9.0));
            let was = c.project(&g, 1300, 700, pivot);
            for i in 0..720 {
                c.about(&g, pivot, |c| c.rotate(7.0, f64::from(i % 13) - 6.0));
            }
            for view in [View::Posterior, View::Inferior] {
                c.about(&g, pivot, |c| {
                    let v = Camera::looking(view);
                    (c.right, c.up) = (v.right, v.up);
                });
            }
            c.about(&g, pivot, |c| c.fov = 20.0);
            let now = c.project(&g, 1300, 700, pivot);
            assert!(
                (now.0 - was.0).hypot(now.1 - was.1) < 1e-6,
                "{fov}: {was:?} {now:?}"
            );
        }
    }

    #[test]
    fn a_ray_passes_through_what_projects_onto_its_pixel() {
        let g = grid();
        for fov in [0.0, 10.0, 60.0] {
            let mut c = at(-50.0, 33.0, 20.0);
            (c.fov, c.zoom, c.pan) = (fov, 2.0, (-6.0, 11.0));
            for p in [Vec3::new(30.0, 20.0, -40.0), Vec3::new(-50.0, 5.0, 60.0)] {
                let (x, y) = c.project(&g, 900, 640, p);
                let (o, d) = c.ray(&g, 900, 640, x, y);
                assert!((dot(d, d) - 1.0).abs() < 1e-12);
                let to = sub(add(g.center(), p), o);
                let off = cross(to, d);
                assert!(dot(off, off).sqrt() < 1e-8 && dot(to, d) > 0.0, "{fov}");
            }
        }
        // The eye never enters the volume, whatever the zoom.
        let mut c = at(0.0, 0.0, 0.0);
        c.fov = MAX_FOV;
        c.zoom = 20.0;
        assert!(c.eye_distance(&g).unwrap() > g.radius());
    }
}
