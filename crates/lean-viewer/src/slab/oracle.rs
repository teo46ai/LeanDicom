//! Independent reference for the product pipeline (`plan::request` then `Compute`). Nothing here
//! reads the product's plane, slice range or labels to decide what is expected: the focus is a known
//! patient point, the screen orientation is written out by hand, and the values come from the
//! phantom's own formula.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_geometry::Vec3;
use lean_mpr::plane::Geo;
use lean_volume::Volume;

use super::compare::compare;
use super::compute::{Compute, Values};
use super::plan::common::{Spec as Phantom, manager, v};
use super::plan::{self, Request};
use super::state::{AnatomicalAxis as Axis, SlabMode, SlabThickness as Thick};

const TOLERANCE: f64 = 1e-6;

fn run(volume: &Arc<Volume>, request: Request) -> (Vec<f64>, (u32, u32)) {
    let mut compute = Compute::new(None, manager(), Arc::new(|| {}), Default::default()).unwrap();
    compute.set_volume(Some(volume.clone()));
    compute.submit(1, request).unwrap();
    let limit = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(done) = compute.take().pop() {
            let size = done.size();
            return match done.result.expect("hesap") {
                Values::Source(f) => (f.values.as_slice().to_vec(), size),
                Values::Plane(s) => (s.values().to_vec(), size),
                Values::Single(b) => (b.as_slice().to_vec(), size),
            };
        }
        assert!(Instant::now() < limit, "no result arrived");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Screen right and down in patient LPS for the three anatomical views.
fn screen(axis: Axis) -> (Vec3, Vec3) {
    match axis {
        Axis::Axial => (v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0)),
        Axis::Coronal => (v(1.0, 0.0, 0.0), v(0.0, 0.0, -1.0)),
        Axis::Sagittal => (v(0.0, 1.0, 0.0), v(0.0, 0.0, -1.0)),
    }
}

/// Asymmetric in every direction, so a swap, a mirror or a shift changes some pixel.
fn lumpy(i: u32, j: u32, k: u32) -> i32 {
    ((i * 131 + j * 71 + k * 29 + i * j * 3 + k * k) % 997) as i32 - 400
}

/// Source-grid views: the expectation is a brute-force scan of the voxels named by the view.
fn scan(p: &Phantom, axis: Axis, at: (u32, u32, u32), thick: Thick, mode: SlabMode) {
    let m = manager();
    let volume = p.build(&m);
    let g = Geo(volume.geometry());
    let focus = p.world(f64::from(at.0), f64::from(at.1), f64::from(at.2));
    let request = plan::request(&g, axis, plan::base_basis(axis), focus, thick, mode);
    let (got, size) = run(&volume, request);
    let (nx, ny, nz) = p.n;
    let (width, height, count, mm, centre) = match axis {
        Axis::Axial => (nx, ny, nz, p.sp.2, at.2),
        Axis::Coronal => (nx, nz, ny, p.sp.1, at.1),
        Axis::Sagittal => (ny, nz, nx, p.sp.0, at.0),
    };
    assert_eq!(size, (width, height), "{axis:?}");
    // Every output pixel names the patient point of its voxel column (orientation labels follow).
    for (x, y) in [
        (0, 0),
        (width - 1, 0),
        (0, height - 1),
        (width / 2, height / 3),
    ] {
        let (i, j, k) = match axis {
            Axis::Axial => (x, y, centre),
            Axis::Coronal => (x, centre, nz - 1 - y),
            Axis::Sagittal => (centre, x, nz - 1 - y),
        };
        let want = p.world(f64::from(i), f64::from(j), f64::from(k));
        let got = request.plane.at(f64::from(x), f64::from(y));
        assert!(
            (got - want).length() < 1e-6,
            "{axis:?} ({x},{y}): {got:?} {want:?}"
        );
        let (u, down) = screen(axis);
        assert!((request.plane.basis.u - u).length() < 1e-12);
        assert!((request.plane.basis.v - down).length() < 1e-12);
    }
    let inside = |n: u32| match thick {
        Thick::Full => true,
        Thick::OneSlice => n == centre,
        Thick::Millimeters(t) => (f64::from(n) - f64::from(centre)).abs() * mm <= t / 2.0 + 1e-9,
    };
    let mut want = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let values = (0..count).filter(|n| inside(*n)).filter_map(|n| {
                let (i, j, k) = match axis {
                    Axis::Axial => (x, y, n),
                    Axis::Coronal => (x, n, nz - 1 - y),
                    Axis::Sagittal => (n, x, nz - 1 - y),
                };
                let raw = (p.raw)(i, j, k);
                let blank = p.padding.is_some_and(|(a, b)| raw >= a && raw <= b);
                (!blank).then(|| p.value_at(i, j, k))
            });
            want.push(
                values
                    .reduce(|a, b| match mode {
                        SlabMode::Mip => a.max(b),
                        SlabMode::MinIp => a.min(b),
                    })
                    .unwrap_or(f64::NAN),
            );
        }
    }
    let diff = compare(&got, &want, width as usize, TOLERANCE);
    assert!(
        diff.matches(TOLERANCE),
        "{axis:?} {thick:?} {mode:?} {at:?}: {diff:?}"
    );
}

#[test]
fn source_views_match_a_voxel_scan() {
    let mut p = Phantom::axial((9, 7, 13), (1.0, 1.0, 2.0));
    p.raw = lumpy;
    for (slope, padding, reversed) in [
        (1.0, None, false),
        (-2.5, Some((-400, -200)), false),
        (1.0, Some((100, 596)), true),
    ] {
        (p.slope, p.intercept, p.padding, p.reversed) = (slope, 7.0, padding, reversed);
        for axis in [Axis::Axial, Axis::Coronal, Axis::Sagittal] {
            for at in [(4, 3, 6), (0, 0, 0), (8, 6, 12)] {
                // 4 mm and 20 mm end on voxel planes along every axis of this phantom.
                for thick in [
                    Thick::OneSlice,
                    Thick::Millimeters(4.0),
                    Thick::Millimeters(20.0),
                    Thick::Full,
                ] {
                    for mode in [SlabMode::Mip, SlabMode::MinIp] {
                        scan(&p, axis, at, thick, mode);
                    }
                }
            }
        }
    }
}

/// Rodrigues rotation, independent of the product's `Basis::rotated`.
fn turn(x: Vec3, axis: Vec3, angle: f64) -> Vec3 {
    let k = axis * (1.0 / axis.length());
    x * angle.cos() + k.cross(x) * angle.sin() + k * (k.dot(x) * (1.0 - angle.cos()))
}

fn linear(i: u32, j: u32, k: u32) -> i32 {
    i as i32 * 5 - j as i32 * 3 + k as i32 * 11 - 60
}

/// Resampled views of a linear phantom: trilinear sampling reproduces it exactly, so MIP/MinIP over
/// a ray is the larger/smaller of its two clipped ends.
fn analytic(
    p: &Phantom,
    axis: Axis,
    basis_turn: f64,
    focus: (f64, f64, f64),
    thick: Thick,
    mode: SlabMode,
) {
    let m = manager();
    let volume = p.build(&m);
    let g = Geo(volume.geometry());
    let (mut u, mut down) = screen(axis);
    let mut basis = plan::base_basis(axis);
    if basis_turn != 0.0 {
        basis = basis.rotated(basis.v, basis_turn);
        u = turn(u, down, basis_turn);
        down = turn(down, down, basis_turn);
    }
    let focus = p.world(focus.0, focus.1, focus.2);
    let request = plan::request(&g, axis, basis, focus, thick, mode);
    let (got, size) = run(&volume, request);
    // The output grid, from the phantom's own corners.
    let (nx, ny, nz) = p.n;
    let centre = p.center();
    let normal = u.cross(down);
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for c in 0..8u32 {
        let pick = |bit: u32, n: u32| f64::from(if c & bit == 0 { 0 } else { n - 1 });
        let d = p.world(pick(1, nx), pick(2, ny), pick(4, nz)) - centre;
        lo = (lo.0.min(d.dot(u)), lo.1.min(d.dot(down)));
        hi = (hi.0.max(d.dot(u)), hi.1.max(d.dot(down)));
    }
    let step = p.sp.0.min(p.sp.1).min(p.sp.2);
    let dim = |e: f64| ((e / step - 1e-9).ceil() as u32 + 1).max(1);
    assert_eq!(size, (dim(hi.0 - lo.0), dim(hi.1 - lo.1)), "boyut");
    let origin = centre + normal * (focus - centre).dot(normal) + u * lo.0 + down * lo.1;
    let value =
        |q: (f64, f64, f64)| (5.0 * q.0 - 3.0 * q.1 + 11.0 * q.2 - 60.0) * p.slope + p.intercept;
    let top = [f64::from(nx - 1), f64::from(ny - 1), f64::from(nz - 1)];
    let half = match thick {
        Thick::OneSlice => 0.0,
        Thick::Millimeters(t) => t / 2.0,
        Thick::Full => f64::INFINITY,
    };
    let mut want = Vec::new();
    for y in 0..size.1 {
        for x in 0..size.0 {
            let at = origin + u * (f64::from(x) * step) + down * (f64::from(y) * step);
            let a = p.index(at);
            let b = p.index(at + normal);
            let (a, d) = ([a.0, a.1, a.2], [b.0 - a.0, b.1 - a.1, b.2 - a.2]);
            // Clip t (mm along the normal) to the slab and to the voxel-center box.
            let (mut t0, mut t1) = (-half, half);
            let mut empty = false;
            for axis in 0..3 {
                if d[axis].abs() < 1e-12 {
                    empty |= a[axis] < -1e-7 || a[axis] > top[axis] + 1e-7;
                } else {
                    let (e, f) = (-a[axis] / d[axis], (top[axis] - a[axis]) / d[axis]);
                    t0 = t0.max(e.min(f));
                    t1 = t1.min(e.max(f));
                }
            }
            if empty || t0 > t1 + 1e-9 {
                want.push(f64::NAN);
                continue;
            }
            let end = |t: f64| value((a[0] + d[0] * t, a[1] + d[1] * t, a[2] + d[2] * t));
            let (first, last) = (end(t0), end(t1.max(t0)));
            want.push(match mode {
                SlabMode::Mip => first.max(last),
                SlabMode::MinIp => first.min(last),
            });
        }
    }
    let diff = compare(&got, &want, size.0 as usize, TOLERANCE);
    assert!(
        diff.matches(TOLERANCE),
        "{axis:?} turn {basis_turn} {thick:?} {mode:?}: {diff:?}"
    );
}

#[test]
fn resampled_views_match_the_analytic_slab() {
    // Anisotropic and sheared, so no view fits the source grid.
    let mut p = Phantom::axial((9, 8, 7), (0.9, 1.1, 2.0));
    (p.raw, p.slope, p.intercept) = (linear, -1.5, 20.0);
    p.shear = v(0.3, -0.2, 0.0);
    for axis in [Axis::Axial, Axis::Coronal, Axis::Sagittal] {
        for focus in [(4.0, 3.5, 3.0), (3.0, 3.0, 2.5), (1.0, 1.0, 0.5)] {
            for thick in [Thick::OneSlice, Thick::Millimeters(5.0), Thick::Full] {
                for mode in [SlabMode::Mip, SlabMode::MinIp] {
                    analytic(&p, axis, 0.0, focus, thick, mode);
                }
            }
        }
    }
}

#[test]
fn oblique_views_match_the_analytic_slab() {
    let mut p = Phantom::axial((9, 8, 7), (0.9, 1.1, 2.0));
    (p.raw, p.intercept) = (linear, -3.0);
    for degrees in [30.0f64, 45.0, 60.0, 90.0] {
        for axis in [Axis::Axial, Axis::Coronal] {
            for thick in [Thick::OneSlice, Thick::Millimeters(5.0), Thick::Full] {
                for mode in [SlabMode::Mip, SlabMode::MinIp] {
                    analytic(&p, axis, degrees.to_radians(), (4.0, 3.0, 3.0), thick, mode);
                }
            }
        }
    }
}

#[test]
fn a_slab_of_padding_only_is_blank_everywhere() {
    let mut p = Phantom::axial((5, 4, 3), (1.0, 1.0, 1.0));
    (p.raw, p.padding) = (|_, _, _| 0, Some((0, 0)));
    for thick in [Thick::OneSlice, Thick::Millimeters(2.0), Thick::Full] {
        scan(&p, Axis::Axial, (2, 2, 1), thick, SlabMode::Mip);
    }
}
