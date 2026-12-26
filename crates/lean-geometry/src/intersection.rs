//! Intersection line of two image planes, clipped to the target image bounds (C++
//! `Spatial::intersection`).

use crate::plane::{ImagePlane, planes_parallel};
use crate::vector::PixelPoint;

/// Edge boundary margin, pixels (C++ 1e-7).
pub const EDGE_TOLERANCE: f64 = 1e-7;
/// Same-point counting distance, pixels (C++ 1e-7).
pub const POINT_MERGE_DISTANCE: f64 = 1e-7;
/// Lower bound of the edge intersection coefficient (C++ 1e-9); below it, the edge counts as
/// parallel.
pub const COEFFICIENT_EPSILON: f64 = 1e-9;

/// Line segment in the pixel-center coordinates of the target image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelLine {
    pub a: PixelPoint,
    pub b: PixelPoint,
}

/// Gives the trace of the `source` plane on the `target` image; the endpoints lie on the outer
/// boundary of the target (`-0.5 ..= boyut-0.5`). `None` cases: the planes are parallel (including
/// coincident, within ~1 degree), the trace does not cut the image, it reduces to a single point,
/// or the numeric result is not finite.
///
/// Boundary order is the same as C++: left, right, top, bottom; the first two distinct points are
/// taken.
pub fn intersect_planes(source: &ImagePlane, target: &ImagePlane) -> Option<PixelLine> {
    if planes_parallel(source, target) {
        return None;
    }
    let n = source.normal();
    let (spacing, (cols, rows)) = (target.spacing(), target.dims_f64());
    // Target point P = T0 + i*cs*tx + j*rs*ty; source plane: n·(P - S0) = 0
    //   a*i + b*j + c = 0
    let a = n.dot(target.x_direction()) * spacing.column;
    let b = n.dot(target.y_direction()) * spacing.row;
    let c = n.dot(target.origin() - source.origin());
    if !(a.is_finite() && b.is_finite() && c.is_finite()) {
        return None;
    }

    let mut points = [PixelPoint::default(); 2];
    let mut count = 0usize;
    let mut add = |col: f64, row: f64| {
        if count >= 2
            || !(col.is_finite() && row.is_finite())
            || col < -0.5 - EDGE_TOLERANCE
            || col > cols - 0.5 + EDGE_TOLERANCE
            || row < -0.5 - EDGE_TOLERANCE
            || row > rows - 0.5 + EDGE_TOLERANCE
        {
            return;
        }
        if points[..count]
            .iter()
            .any(|p| (col - p.col).hypot(row - p.row) < POINT_MERGE_DISTANCE)
        {
            return;
        }
        points[count] = PixelPoint::new(col, row);
        count += 1;
    };
    if b.abs() > COEFFICIENT_EPSILON {
        add(-0.5, (-c + 0.5 * a) / b);
        add(cols - 0.5, (-c - a * (cols - 0.5)) / b);
    }
    if a.abs() > COEFFICIENT_EPSILON {
        add((-c + 0.5 * b) / a, -0.5);
        add((-c - b * (rows - 0.5)) / a, rows - 0.5);
    }
    (count == 2).then_some(PixelLine {
        a: points[0],
        b: points[1],
    })
}
