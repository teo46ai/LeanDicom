//! Slice ordering. Two separate purposes, two separate functions:
//!
//! - [`display_order_superior_to_inferior`]: display list. Sorted by the slice CENTER's patient z
//!   height, top to bottom. Disk blocks with different angles may interleave.
//! - [`volume_order`]: regular 3D volume. `dot(normal, origin)` increasing along the common normal.
//!   Blocks with different angles cannot form one volume; `analyze_stack` rejects this.
//!
//! File name, InstanceNumber or file order is not used. The input is not changed; sorted indices
//! are returned. Stable sort: on ties, input order is kept.

use crate::error::GeometryError;
use crate::plane::{AXIAL_NORMAL_Z_THRESHOLD, ImagePlane};

/// A normal whose |z| component is `> 0.70710678` is axial (both + and − disk angles). The sign of
/// the normal does not affect the result.
pub fn is_axial(plane: &ImagePlane) -> bool {
    plane.normal().z.abs() > AXIAL_NORMAL_Z_THRESHOLD
}

/// Patient z height of the slice center, mm. Corner offsets depend on the angle, so for mixed-angle
/// blocks the center is compared, not the corner/origin.
pub fn center_height(plane: &ImagePlane) -> f64 {
    plane.center().0.z
}

/// Display order: center height decreasing (superior → inferior). O(n log n).
pub fn display_order_superior_to_inferior(planes: &[ImagePlane]) -> Vec<usize> {
    let heights: Vec<f64> = planes.iter().map(center_height).collect();
    let mut order: Vec<usize> = (0..planes.len()).collect();
    order.sort_by(|&a, &b| heights[b].total_cmp(&heights[a]));
    order
}

/// Volume order: `dot(normal, origin)` increasing along the orthogonalized normal of the first
/// slice. Does NOT check orientation/size agreement (see `analyze_stack`). Empty input gives an
/// empty result. If a position is not finite, `InvalidPlane { NonFinite }` is returned.
pub fn volume_order(planes: &[ImagePlane]) -> Result<Vec<usize>, GeometryError> {
    let Some(first) = planes.first() else {
        return Ok(Vec::new());
    };
    let (_, _, normal) = first
        .orthonormal_frame()
        .ok_or(GeometryError::DegenerateGeometry)?;
    order_along(planes, normal).map(|(order, _)| order)
}

/// Sorted indices and, for each slice (in input order), its position along the normal.
pub(crate) fn order_along(
    planes: &[ImagePlane],
    normal: crate::Vec3,
) -> Result<(Vec<usize>, Vec<f64>), GeometryError> {
    let mut pos = Vec::with_capacity(planes.len());
    for (index, p) in planes.iter().enumerate() {
        let d = normal.dot(p.origin().0);
        if !d.is_finite() {
            return Err(GeometryError::InvalidPlane {
                index,
                reason: crate::PlaneError::NonFinite,
            });
        }
        pos.push(d);
    }
    let mut order: Vec<usize> = (0..planes.len()).collect();
    order.sort_by(|&a, &b| pos[a].total_cmp(&pos[b]));
    Ok((order, pos))
}
