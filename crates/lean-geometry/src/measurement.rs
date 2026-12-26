//! Measurement math. Takes pixel-center coordinates and [`PixelSpacing`]; distance in mm, area in
//! mm², angle in degrees. `Option` is used instead of C++ sentinel values (`-1`). Anisotropic
//! spacing is applied correctly: the column difference is multiplied by `column`, the row
//! difference by `row`.

use crate::vector::{PixelPoint, PixelSpacing};

/// If the product of the angle arm lengths is below this, the angle is undefined (C++ 1e-12, mm²).
pub const MIN_ANGLE_ARM_PRODUCT: f64 = 1e-12;
/// Lower bound for the neighboring vertex distance of a simple polygon, pixels (C++ 1e-8).
pub const MIN_EDGE_LENGTH: f64 = 1e-8;
/// Lower bound for the area of a simple polygon, pixels² (C++ 1e-8).
pub const MIN_POLYGON_AREA: f64 = 1e-8;

fn ok(spacing: PixelSpacing, pts: &[PixelPoint]) -> bool {
    spacing.is_valid() && pts.iter().all(|p| p.is_finite())
}

/// Physical distance between two pixels, mm. Invalid spacing or non-finite point: `None`.
pub fn distance_mm(a: PixelPoint, b: PixelPoint, spacing: PixelSpacing) -> Option<f64> {
    if !ok(spacing, &[a, b]) {
        return None;
    }
    let d = ((a.col - b.col) * spacing.column).hypot((a.row - b.row) * spacing.row);
    d.is_finite().then_some(d)
}

/// Angle `a`–`vertex`–`b` at corner `vertex`, in degrees, `[0, 180]`. If one of the arms has zero
/// length (product < 1e-12), `None`.
pub fn angle_degrees(
    a: PixelPoint,
    vertex: PixelPoint,
    b: PixelPoint,
    spacing: PixelSpacing,
) -> Option<f64> {
    if !ok(spacing, &[a, vertex, b]) {
        return None;
    }
    let (ax, ay) = (
        (a.col - vertex.col) * spacing.column,
        (a.row - vertex.row) * spacing.row,
    );
    let (bx, by) = (
        (b.col - vertex.col) * spacing.column,
        (b.row - vertex.row) * spacing.row,
    );
    let d = ax.hypot(ay) * bx.hypot(by);
    if !d.is_finite() || d < MIN_ANGLE_ARM_PRODUCT {
        return None;
    }
    Some(
        ((ax * bx + ay * by) / d)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees(),
    )
}

/// Polygon area, mm² (shoelace formula, absolute value). Fewer than 3 vertices or invalid input:
/// `None`. Collinear vertices give `Some(0.0)`. For a self-intersecting polygon, the sum of the
/// signed areas is returned; for an ROI, use [`is_simple_polygon`] first.
pub fn polygon_area_mm2(points: &[PixelPoint], spacing: PixelSpacing) -> Option<f64> {
    if points.len() < 3 || !ok(spacing, points) {
        return None;
    }
    let area = signed_area_px(points).abs() * 0.5 * spacing.row * spacing.column;
    area.is_finite().then_some(area)
}

fn signed_area_px(p: &[PixelPoint]) -> f64 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let b = p[(i + 1) % p.len()];
        a += p[i].col * b.row - b.col * p[i].row;
    }
    a
}

/// Is the polygon simple (no self-intersection, no zero-length edge, area > 1e-8 px²)? In pixel
/// units, independent of spacing. Non-finite vertex: `false`. O(n²).
pub fn is_simple_polygon(p: &[PixelPoint]) -> bool {
    if p.len() < 3 || !p.iter().all(|q| q.is_finite()) {
        return false;
    }
    let side = |a: PixelPoint, b: PixelPoint, c: PixelPoint| {
        (b.col - a.col) * (c.row - a.row) - (b.row - a.row) * (c.col - a.col)
    };
    let n = p.len();
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        if (a.col - b.col).hypot(a.row - b.row) < MIN_EDGE_LENGTH {
            return false;
        }
        for j in i + 1..n {
            if j == i + 1 || (i == 0 && j == n - 1) {
                continue;
            }
            let (c, d) = (p[j], p[(j + 1) % n]);
            if a.col.max(b.col) < c.col.min(d.col)
                || c.col.max(d.col) < a.col.min(b.col)
                || a.row.max(b.row) < c.row.min(d.row)
                || c.row.max(d.row) < a.row.min(b.row)
            {
                continue;
            }
            if side(a, b, c) * side(a, b, d) <= 0.0 && side(c, d, a) * side(c, d, b) <= 0.0 {
                return false;
            }
        }
    }
    signed_area_px(p).abs() * 0.5 > MIN_POLYGON_AREA
}
