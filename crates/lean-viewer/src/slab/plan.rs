//! What one slab request samples, and which engine may compute it. Pure geometry.
//!
//! The source-grid path (`Volume::slab_into` / the GPU slab shader, through the 09E.3 `Service`)
//! is used only when it produces the reference engine's values: identity directions, no shear, no
//! free rotation, and the slab's center and both ends on voxel planes. Everything else goes to the
//! reference projection (`ProjectionPool`), and a single slice to one plane of samples.

use lean_geometry::Vec3;
use lean_mpr::plane::{Geo, Sampling, fitted_plane};
use lean_mpr::triad::{Basis, anatomical};
use lean_volume::Axis;
use lean_volume::projection::{Depth, Mode, Settings};
use lean_volume::service::Spec;

use super::state::{AnatomicalAxis, SlabMode, SlabThickness};

/// Largest output side of a resampled (non source-grid) plane.
pub const MAX_SIDE: u32 = 1024;

const ON_PLANE: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kernel {
    /// Source grid, inclusive slice range.
    Source(Spec),
    /// One plane of trilinear samples.
    Single,
    /// Reference slab projection: depth in mm (`None` = the whole volume).
    Slab(Mode, Option<u64>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    /// Output pixel grid; also the slab's midplane.
    pub plane: Sampling,
    pub kernel: Kernel,
    /// What the user chose; the labels never lose it.
    pub asked: SlabThickness,
    /// The volume ends inside the chosen thickness, so fewer source slices are used.
    pub clipped: bool,
}

impl Request {
    pub fn settings(&self) -> Option<Settings> {
        let Kernel::Slab(mode, mm) = self.kernel else {
            return None;
        };
        Some(Settings {
            mode,
            depth: mm.map_or(Depth::Full, |b| Depth::Millimeters(f64::from_bits(b))),
            ..Settings::default()
        })
    }
}

pub fn axis_index(a: AnatomicalAxis) -> usize {
    match a {
        AnatomicalAxis::Sagittal => 0,
        AnatomicalAxis::Coronal => 1,
        AnatomicalAxis::Axial => 2,
    }
}

pub fn base_basis(a: AnatomicalAxis) -> Basis {
    anatomical(axis_index(a))
}

/// Unit normal oriented so that moving forward increases the dominant patient coordinate.
pub fn forward(basis: Basis) -> Vec3 {
    let n = basis.normal();
    let (x, y, z) = (n.x.abs(), n.y.abs(), n.z.abs());
    let dominant = if z >= x && z >= y {
        n.z
    } else if y >= x {
        n.y
    } else {
        n.x
    };
    if dominant < 0.0 { n * -1.0 } else { n }
}

/// Offsets (mm along `forward`, from the volume center) of the first and last voxel centers.
pub fn extent(g: &Geo, basis: Basis) -> (f64, f64) {
    let (n, c) = (forward(basis), g.center());
    g.corners()
        .iter()
        .map(|p| (*p - c).dot(n))
        .fold((f64::MAX, f64::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)))
}

/// Distance of one navigation step along the normal.
pub fn step_mm(g: &Geo, basis: Basis) -> f64 {
    g.step_along(forward(basis)).abs()
}

fn source_grid(g: &Geo) -> bool {
    let step = g.0.step();
    (g.x() - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-8
        && (g.y() - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-8
        && step.x.abs() < 1e-8
        && step.y.abs() < 1e-8
        && step.z > 0.0
}

/// The source-grid plane and slice range, when the request fits it exactly.
fn aligned(
    g: &Geo,
    axis: AnatomicalAxis,
    center: Vec3,
    thickness: SlabThickness,
    mode: Mode,
) -> Option<Request> {
    if !source_grid(g) {
        return None;
    }
    let index = g.index(center)?;
    let (sx, sy, sz) = (
        g.0.column_spacing(),
        g.0.row_spacing(),
        g.normal_spacing().abs(),
    );
    let (nx, ny, nz) = (g.nx(), g.ny(), g.nz() as u32);
    let (at, spacing, count, core) = match axis {
        AnatomicalAxis::Axial => (index.k, sz, nz, Axis::Axial),
        AnatomicalAxis::Coronal => (index.j, sy, ny, Axis::Coronal),
        AnatomicalAxis::Sagittal => (index.i, sx, nx, Axis::Sagittal),
    };
    let whole = |v: f64| (v - v.round()).abs() < ON_PLANE;
    let top = f64::from(count - 1);
    let (first, last) = match thickness {
        SlabThickness::Full => (0, count - 1),
        SlabThickness::OneSlice => {
            if !whole(at) {
                return None;
            }
            let k = at.round().clamp(0.0, top) as u32;
            (k, k)
        }
        SlabThickness::Millimeters(mm) => {
            let half = mm * 0.5 / spacing;
            if !whole(at) || !whole(half) {
                return None;
            }
            (
                (at - half).round().clamp(0.0, top) as u32,
                (at + half).round().clamp(0.0, top) as u32,
            )
        }
    };
    let clipped = match thickness {
        SlabThickness::Millimeters(mm) => {
            let half = mm * 0.5 / spacing;
            at - half < -ON_PLANE || at + half > top + ON_PLANE
        }
        _ => false,
    };
    let k = at.round().clamp(0.0, top);
    let z_top = f64::from(nz - 1);
    let (origin, dx, dy, width, height) = match axis {
        AnatomicalAxis::Axial => (g.world(0.0, 0.0, k), sx, sy, nx, ny),
        AnatomicalAxis::Coronal => (g.world(0.0, k, z_top), sx, sz, nx, nz),
        AnatomicalAxis::Sagittal => (g.world(k, 0.0, z_top), sy, sz, ny, nz),
    };
    Some(Request {
        plane: Sampling {
            origin,
            basis: base_basis(axis),
            dx,
            dy,
            width,
            height,
        },
        kernel: Kernel::Source(Spec {
            axis: core,
            first,
            last,
            mode,
        }),
        asked: thickness,
        clipped,
    })
}

/// `basis` differs from the anatomical one after a free rotation; `center` is the slab center.
pub fn request(
    g: &Geo,
    axis: AnatomicalAxis,
    basis: Basis,
    center: Vec3,
    thickness: SlabThickness,
    mode: SlabMode,
) -> Request {
    let mode = match mode {
        SlabMode::Mip => Mode::Mip,
        SlabMode::MinIp => Mode::MinIp,
    };
    if basis == base_basis(axis)
        && let Some(r) = aligned(g, axis, center, thickness, mode)
    {
        return r;
    }
    let plane = fitted_plane(g, basis, center, MAX_SIDE);
    let kernel = match thickness {
        SlabThickness::OneSlice => Kernel::Single,
        SlabThickness::Millimeters(mm) => Kernel::Slab(mode, Some(mm.to_bits())),
        SlabThickness::Full => Kernel::Slab(mode, None),
    };
    Request {
        plane,
        kernel,
        asked: thickness,
        clipped: false,
    }
}

#[cfg(test)]
#[path = "../../../lean-mpr/tests/common/mod.rs"]
pub(super) mod common;

#[cfg(test)]
mod tests {
    use super::*;

    use super::common::{self, Spec as Phantom, manager};

    fn noisy(i: u32, j: u32, k: u32) -> i32 {
        ((i * 131 + j * 71 + k * 29) % 997) as i32 - 400
    }

    fn check(phantom: &Phantom, thickness: SlabThickness, at: (f64, f64, f64)) -> Vec<bool> {
        let m = manager();
        let volume = phantom.build(&m);
        let g = Geo(volume.geometry());
        let mut source = Vec::new();
        for axis in [
            AnatomicalAxis::Axial,
            AnatomicalAxis::Coronal,
            AnatomicalAxis::Sagittal,
        ] {
            for mode in [SlabMode::Mip, SlabMode::MinIp] {
                let center = g.world(at.0, at.1, at.2);
                let r = request(&g, axis, base_basis(axis), center, thickness, mode);
                let Kernel::Source(spec) = r.kernel else {
                    source.push(false);
                    continue;
                };
                source.push(true);
                let mut fast = vec![0.0; r.plane.pixels()];
                volume
                    .slab_into(
                        spec.axis,
                        spec.first,
                        spec.last,
                        spec.mode,
                        &mut fast,
                        3,
                        &|| false,
                    )
                    .unwrap();
                let settings = Settings {
                    mode: spec.mode,
                    depth: match thickness {
                        SlabThickness::Full => Depth::Full,
                        SlabThickness::Millimeters(mm) => Depth::Millimeters(mm),
                        SlabThickness::OneSlice => Depth::Millimeters(1e-9),
                    },
                    ..Settings::default()
                };
                let plane = r.plane.to_image_plane().unwrap();
                let reference = volume.project(plane, settings, &|| false).unwrap();
                for (i, (a, b)) in fast.iter().zip(reference.values()).enumerate() {
                    assert!(
                        (a - b).abs() < 1e-6 || (a.is_nan() && b.is_nan()),
                        "{axis:?} {mode:?} {thickness:?} pixel {i}: {a} != {b}"
                    );
                }
            }
        }
        source
    }

    #[test]
    fn the_source_grid_path_equals_the_reference_projection() {
        let mut p = Phantom::axial((9, 11, 13), (1.0, 1.0, 1.0));
        p.raw = noisy;
        p.slope = -2.0;
        p.intercept = 50.0;
        p.padding = Some((-400, -350));
        for thickness in [
            SlabThickness::OneSlice,
            SlabThickness::Millimeters(4.0),
            SlabThickness::Millimeters(20.0),
            SlabThickness::Full,
        ] {
            for at in [(4.0, 5.0, 6.0), (0.0, 0.0, 0.0), (8.0, 10.0, 12.0)] {
                assert_eq!(check(&p, thickness, at), [true; 6]);
            }
        }
    }

    #[test]
    fn anything_off_the_voxel_planes_takes_the_reference_path() {
        let p = Phantom::axial((9, 11, 13), (1.0, 1.0, 1.0));
        // 3 mm: the slab ends fall half way between planes.
        assert_eq!(
            check(&p, SlabThickness::Millimeters(3.0), (4.0, 5.0, 6.0)),
            [false; 6]
        );
        assert_eq!(
            check(&p, SlabThickness::OneSlice, (4.5, 5.5, 6.5)),
            [false; 6]
        );
        let mut sheared = p.clone();
        sheared.shear = common::v(0.0, 0.5, 0.0);
        assert_eq!(
            check(&sheared, SlabThickness::Full, (4.0, 5.0, 6.0)),
            [false; 6]
        );

        let m = manager();
        let volume = p.build(&m);
        let g = Geo(volume.geometry());
        let axis = AnatomicalAxis::Axial;
        let turned = base_basis(axis).rotated(Vec3::new(1.0, 0.0, 0.0), 0.3);
        let r = request(
            &g,
            axis,
            turned,
            g.center(),
            SlabThickness::Full,
            SlabMode::Mip,
        );
        assert!(matches!(r.kernel, Kernel::Slab(Mode::Mip, None)));
        let one = request(
            &g,
            axis,
            turned,
            g.center(),
            SlabThickness::OneSlice,
            SlabMode::Mip,
        );
        assert_eq!(one.kernel, Kernel::Single);
    }

    #[test]
    fn a_volume_of_padding_only_projects_to_nothing_on_both_paths() {
        let mut p = Phantom::axial((5, 7, 9), (1.0, 1.0, 1.0));
        p.raw = |_, _, _| 0;
        p.padding = Some((0, 0));
        // `check` accepts NaN only against NaN.
        assert_eq!(
            check(&p, SlabThickness::Millimeters(4.0), (2.0, 3.0, 4.0)),
            [true; 6]
        );
        let m = manager();
        let volume = p.build(&m);
        let g = Geo(volume.geometry());
        let mut out = vec![0.0; 5 * 7];
        volume
            .slab_into(Axis::Axial, 0, 8, Mode::Mip, &mut out, 1, &|| false)
            .unwrap();
        assert_eq!(g.nz(), 9);
        assert!(out.iter().all(|v| v.is_nan()));
    }

    #[test]
    fn navigation_extent_and_step_follow_the_source_spacing() {
        let m = manager();
        let volume = Phantom::axial((9, 11, 13), (0.5, 0.75, 2.0)).build(&m);
        let g = Geo(volume.geometry());
        for (axis, step, span) in [
            (AnatomicalAxis::Sagittal, 0.5, 4.0),
            (AnatomicalAxis::Coronal, 0.75, 7.5),
            (AnatomicalAxis::Axial, 2.0, 24.0),
        ] {
            let b = base_basis(axis);
            assert!((step_mm(&g, b) - step).abs() < 1e-9, "{axis:?}");
            let (lo, hi) = extent(&g, b);
            assert!((hi - lo - span).abs() < 1e-9, "{axis:?} {lo} {hi}");
        }
    }
}
