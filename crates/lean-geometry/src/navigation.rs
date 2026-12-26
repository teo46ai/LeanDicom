//! Cross-pane navigation geometry (C++ `cross_plane_math.h`, `cross_plane_navigation.h`).
//!
//! "Canvas coordinate" is the pixel EDGE coordinate (`0..columns`, `0..rows`); DICOM and
//! [`ImagePlane`] use the pixel CENTER coordinate. The half pixel is applied here only, once.

use crate::intersection::{PixelLine, intersect_planes};
use crate::plane::{ImagePlane, planes_parallel};
use crate::vector::{PatientPoint, PixelPoint, Vec3};

/// Lower bound of the dominant normal component for counting in the anatomical family.
pub const FAMILY_THRESHOLD: f64 = 0.8;
/// Difference counted as equal at the nearest slice, mm².
pub const NEAREST_TIE_MM2: f64 = 1e-8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Sagittal,
    Coronal,
    Axial,
    Oblique,
}

pub fn family(plane: &ImagePlane) -> Family {
    let n = plane.normal();
    let (x, y, z) = (n.x.abs(), n.y.abs(), n.z.abs());
    if x >= FAMILY_THRESHOLD && x > y && x > z {
        Family::Sagittal
    } else if y >= FAMILY_THRESHOLD && y > x && y > z {
        Family::Coronal
    } else if z >= FAMILY_THRESHOLD && z > x && z > y {
        Family::Axial
    } else {
        Family::Oblique
    }
}

/// Same anatomical family; oblique planes only if they are parallel.
pub fn same_family(a: &ImagePlane, b: &ImagePlane) -> bool {
    let (fa, fb) = (family(a), family(b));
    if fa == Family::Oblique || fb == Family::Oblique {
        planes_parallel(a, b)
    } else {
        fa == fb
    }
}

/// Physical coordinate identity of a slice.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    /// `FrameOfReferenceUID`; an empty value is ignored.
    pub reference: Option<&'a str>,
    /// Original `SeriesInstanceUID`.
    pub series: Option<&'a str>,
}

fn filled(v: Option<&str>) -> Option<&str> {
    v.filter(|v| !v.is_empty())
}

/// Reference line condition: both sides filled and equal FoR.
pub fn registered(a: Frame, b: Frame) -> bool {
    filled(a.reference).is_some() && a.reference == b.reference
}

/// Patient point condition: if both FoRs are filled they must be equal; if one is missing, only the
/// same original series.
pub fn share_coordinates(a: Frame, b: Frame) -> bool {
    match (filled(a.reference), filled(b.reference)) {
        (Some(x), Some(y)) => x == y,
        _ => filled(a.series).is_some() && a.series == b.series,
    }
}

/// Patient coordinate of a canvas point; outside the image (including `x >= columns`): `None`.
pub fn patient_point(plane: &ImagePlane, canvas: (f64, f64)) -> Option<PatientPoint> {
    let inside = canvas.0 >= 0.0
        && canvas.1 >= 0.0
        && canvas.0 < f64::from(plane.columns())
        && canvas.1 < f64::from(plane.rows());
    inside.then(|| plane.pixel_to_patient(PixelPoint::new(canvas.0 - 0.5, canvas.1 - 0.5)))
}

/// Smallest squared distance from a point to the finite image rectangle (outer edges included),
/// mm².
pub fn slice_distance_squared(point: PatientPoint, plane: &ImagePlane) -> Option<f64> {
    if !point.is_finite() {
        return None;
    }
    let (x, y, s) = (plane.x_direction(), plane.y_direction(), plane.spacing());
    let delta = point - plane.origin();
    let (xx, yy, xy) = (x.dot(x), y.dot(y), x.dot(y));
    let (dx, dy, det) = (delta.dot(x), delta.dot(y), xx * yy - xy * xy);
    let (u, v) = ((dx * yy - dy * xy) / det, (dy * xx - dx * xy) / det);
    let (x0, x1) = (
        -0.5 * s.column,
        (f64::from(plane.columns()) - 0.5) * s.column,
    );
    let (y0, y1) = (-0.5 * s.row, (f64::from(plane.rows()) - 0.5) * s.row);
    let at = |u: f64, v: f64| (delta - x * u - y * v).length_squared();
    let d = if u >= x0 && u <= x1 && v >= y0 && v <= y1 {
        at(u, v)
    } else {
        // Perpendicular projection outside the image: the four edges (corners are covered by
        // clipping).
        at(x0, ((dy - x0 * xy) / yy).clamp(y0, y1))
            .min(at(x1, ((dy - x1 * xy) / yy).clamp(y0, y1)))
            .min(at(((dx - y0 * xy) / xx).clamp(x0, x1), y0))
            .min(at(((dx - y1 * xy) / xx).clamp(x0, x1), y1))
    };
    d.is_finite().then_some(d)
}

/// Slice closest to the physical point; on a tie, the current slice. If there is no suitable
/// candidate: `None`. `slices`: gives `None` for a slice whose coordinate identity is unsuitable or
/// that has no geometry.
pub fn nearest_slice<'a>(
    point: PatientPoint,
    slices: impl Iterator<Item = Option<&'a ImagePlane>>,
    current: usize,
) -> Option<usize> {
    let mut best = None;
    let mut distance = f64::INFINITY;
    for (i, plane) in slices.enumerate() {
        let Some(d) = plane.and_then(|p| slice_distance_squared(point, p)) else {
            continue;
        };
        if d < distance - NEAREST_TIE_MM2
            || (i == current && (d - distance).abs() <= NEAREST_TIE_MM2)
        {
            best = Some(i);
            distance = d;
        }
    }
    best
}

fn to_canvas(plane: &ImagePlane, p: PatientPoint) -> (f64, f64) {
    let (s, d) = (plane.spacing(), p - plane.origin());
    (
        d.dot(plane.x_direction()) / s.column + 0.5,
        d.dot(plane.y_direction()) / s.row + 0.5,
    )
}

/// The four corners of the canvas rectangle on `source`, on the coplanar `target`. For a parallel
/// but separate plane (more than 0.1 mm away): `None`.
pub fn coplanar_region(
    source: &ImagePlane,
    target: &ImagePlane,
    first: (f64, f64),
    second: (f64, f64),
) -> Option<[(f64, f64); 4]> {
    if !planes_parallel(source, target) {
        return None;
    }
    let (left, right) = (first.0.min(second.0), first.0.max(second.0));
    let (top, bottom) = (first.1.min(second.1), first.1.max(second.1));
    if !(right - left > 1e-7 && bottom - top > 1e-7) {
        return None;
    }
    let mut outline = [(left, top), (right, top), (right, bottom), (left, bottom)];
    let normal: Vec3 = target.normal();
    for p in &mut outline {
        let at = source.pixel_to_patient(PixelPoint::new(p.0 - 0.5, p.1 - 0.5));
        if (at - target.origin()).dot(normal).abs() > 0.1 {
            return None;
        }
        *p = to_canvas(target, at);
    }
    Some(outline)
}

/// The part of the intersection line that corresponds to the canvas rectangle on the source
/// (`target` pixel center).
pub fn selected_segment(
    source: &ImagePlane,
    target: &ImagePlane,
    first: (f64, f64),
    second: (f64, f64),
) -> Option<PixelLine> {
    let line = intersect_planes(source, target)?;
    let (w, h) = (f64::from(source.columns()), f64::from(source.rows()));
    let (left, right) = (
        first.0.min(second.0).clamp(0.0, w),
        first.0.max(second.0).clamp(0.0, w),
    );
    let (top, bottom) = (
        first.1.min(second.1).clamp(0.0, h),
        first.1.max(second.1).clamp(0.0, h),
    );
    if right - left < 1e-7 || bottom - top < 1e-7 {
        return None;
    }
    let a = to_canvas(source, target.pixel_to_patient(line.a));
    let b = to_canvas(source, target.pixel_to_patient(line.b));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    let mut bound = |p: f64, q: f64| {
        if p.abs() < 1e-12 {
            return q >= -1e-9;
        }
        let t = q / p;
        if p < 0.0 {
            lo = lo.max(t);
        } else {
            hi = hi.min(t);
        }
        lo <= hi + 1e-12
    };
    if !(bound(-dx, a.0 - left)
        && bound(dx, right - a.0)
        && bound(-dy, a.1 - top)
        && bound(dy, bottom - a.1))
    {
        return None;
    }
    let at = |t: f64| {
        let t = t.clamp(0.0, 1.0);
        PixelPoint::new(
            line.a.col + (line.b.col - line.a.col) * t,
            line.a.row + (line.b.row - line.a.row) * t,
        )
    };
    let (a, b) = (at(lo), at(hi));
    ((a.col - b.col).hypot(a.row - b.row) >= 1e-7).then_some(PixelLine { a, b })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::PixelSpacing;

    fn plane(
        o: [f64; 3],
        x: [f64; 3],
        y: [f64; 3],
        spacing: (f64, f64),
        size: (u32, u32),
    ) -> ImagePlane {
        ImagePlane::new(
            PatientPoint(Vec3::new(o[0], o[1], o[2])),
            Vec3::new(x[0], x[1], x[2]),
            Vec3::new(y[0], y[1], y[2]),
            PixelSpacing {
                column: spacing.0,
                row: spacing.1,
            },
            size.1,
            size.0,
        )
        .expect("plane")
    }

    const X: [f64; 3] = [1.0, 0.0, 0.0];
    const Y: [f64; 3] = [0.0, 1.0, 0.0];
    const DOWN: [f64; 3] = [0.0, 0.0, -1.0];

    fn point(x: f64, y: f64, z: f64) -> PatientPoint {
        PatientPoint(Vec3::new(x, y, z))
    }

    fn tilted(angle_from_z: f64) -> ImagePlane {
        let (s, c) = angle_from_z.to_radians().sin_cos();
        plane([0.0; 3], X, [0.0, c, s], (1.0, 1.0), (8, 8))
    }

    #[test]
    fn families_split_at_the_point_eight_threshold() {
        let ax = plane([0.0; 3], X, Y, (1.0, 1.0), (8, 8));
        let sag = plane([0.0; 3], Y, DOWN, (1.0, 1.0), (8, 8));
        let cor = plane([0.0; 3], X, DOWN, (1.0, 1.0), (8, 8));
        assert_eq!(family(&ax), Family::Axial);
        assert_eq!(family(&sag), Family::Sagittal);
        assert_eq!(family(&cor), Family::Coronal);
        // cos 36° = 0.809 falls in the family; cos 38° = 0.788 stays oblique.
        assert_eq!(family(&tilted(36.0)), Family::Axial);
        assert_eq!(family(&tilted(38.0)), Family::Oblique);
        assert!(same_family(&ax, &tilted(36.0)));
        assert!(!same_family(&ax, &tilted(38.0)) && !same_family(&ax, &sag));
        assert!(same_family(&tilted(45.0), &tilted(45.5)));
        assert!(!same_family(&tilted(45.0), &tilted(48.0)));
    }

    #[test]
    fn frame_rules_for_lines_and_points() {
        let f = |reference, series| Frame { reference, series };
        let a = f(Some("R"), Some("S"));
        assert!(registered(a, f(Some("R"), Some("T"))));
        assert!(!registered(a, f(None, Some("S"))));
        assert!(!registered(f(Some(""), None), f(Some(""), None)));
        assert!(share_coordinates(a, f(Some("R"), Some("T"))));
        assert!(share_coordinates(a, f(None, Some("S"))));
        assert!(!share_coordinates(a, f(None, Some("T"))));
        assert!(
            !share_coordinates(a, f(Some("Q"), Some("S"))),
            "conflicting FoR"
        );
        assert!(!share_coordinates(f(None, None), f(None, None)));
    }

    #[test]
    fn canvas_edges_subtract_half_a_pixel_once() {
        // Column spacing 2, row spacing 3; first pixel center (10, 20, 30).
        let p = plane([10.0, 20.0, 30.0], X, Y, (2.0, 3.0), (4, 5));
        assert_eq!(patient_point(&p, (0.5, 0.5)), Some(point(10.0, 20.0, 30.0)));
        assert_eq!(patient_point(&p, (3.5, 4.5)), Some(point(16.0, 32.0, 30.0)));
        assert_eq!(patient_point(&p, (0.0, 0.0)), Some(point(9.0, 18.5, 30.0)));
        for outside in [(4.0, 1.0), (1.0, 5.0), (-0.01, 1.0), (f64::NAN, 1.0)] {
            assert_eq!(patient_point(&p, outside), None, "{outside:?}");
        }
    }

    #[test]
    fn finite_rectangle_beats_the_nearest_infinite_plane() {
        // A: in the plane z = 0, with x between 100..110. B: at z = 5, below the point.
        let a = plane([100.0, 0.0, 0.0], X, Y, (1.0, 1.0), (10, 10));
        let b = plane([0.0, 0.0, 5.0], X, Y, (1.0, 1.0), (10, 10));
        let p = point(4.0, 4.0, 1.0);
        // A: dx = 99.5 - 4 = 95.5; dz = 1. B: only dz = 4.
        assert_eq!(slice_distance_squared(p, &a), Some(95.5 * 95.5 + 1.0));
        assert_eq!(slice_distance_squared(p, &b), Some(16.0));
        assert_eq!(
            nearest_slice(p, [Some(&a), Some(&b)].into_iter(), 0),
            Some(1)
        );
        assert!(
            a.distance_to_plane(p) < b.distance_to_plane(p),
            "an infinite plane would say A"
        );
        // Corner: distance to the outer edge corner (-0.5).
        assert_eq!(
            slice_distance_squared(point(-3.5, -4.5, 5.0), &b),
            Some(25.0)
        );
    }

    #[test]
    fn ties_keep_the_current_slice_and_uneven_order_is_allowed() {
        let at = |z| plane([0.0, 0.0, z], X, Y, (1.0, 1.0), (10, 10));
        let (hi, lo, far) = (at(2.0), at(0.0), at(40.0));
        let p = point(3.0, 3.0, 1.0);
        let list = [Some(&far), Some(&hi), None, Some(&lo)];
        assert_eq!(nearest_slice(p, list.into_iter(), 3), Some(3));
        assert_eq!(nearest_slice(p, list.into_iter(), 1), Some(1));
        assert_eq!(
            nearest_slice(p, list.into_iter(), 0),
            Some(1),
            "first found"
        );
        assert_eq!(nearest_slice(p, [None, None].into_iter(), 0), None);
    }

    #[test]
    fn coplanar_outline_and_crossing_segment() {
        let src = plane([0.0, 0.0, 0.0], X, Y, (1.0, 1.0), (10, 10));
        let fine = plane([0.0, 0.0, 0.0], X, Y, (0.5, 0.5), (20, 20));
        let off = plane([0.0, 0.0, 1.0], X, Y, (1.0, 1.0), (10, 10));
        // Source canvas (2,4)-(6,8): patient x 1.5..5.5; target canvas = x / 0.5 + 0.5.
        let r = coplanar_region(&src, &fine, (6.0, 8.0), (2.0, 4.0)).expect("coplanar");
        assert_eq!(r[0], (3.5, 7.5));
        assert_eq!(r[2], (11.5, 15.5));
        assert_eq!(coplanar_region(&src, &off, (2.0, 4.0), (6.0, 8.0)), None);
        // Coronal y = 3 plane: column = x, row = z downward.
        let cor = plane([0.0, 3.0, 4.5], X, DOWN, (1.0, 1.0), (10, 10));
        let seg = selected_segment(&src, &cor, (2.0, 2.0), (6.0, 8.0)).expect("fragment");
        // Source x range 1.5..5.5; coronal: column the same, row z = 0 → 4.5.
        let (a, b) = (seg.a.col.min(seg.b.col), seg.a.col.max(seg.b.col));
        assert!((a - 1.5).abs() < 1e-9 && (b - 5.5).abs() < 1e-9, "{seg:?}");
        assert!((seg.a.row - 4.5).abs() < 1e-9 && (seg.b.row - 4.5).abs() < 1e-9);
        // If the rectangle does not contain y = 3, there is no fragment.
        assert_eq!(selected_segment(&src, &cor, (2.0, 5.0), (6.0, 8.0)), None);
    }
}
