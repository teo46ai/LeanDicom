//! Three-dimensional position grid matching. Presentation tolerances (C++ `matchingGrids`
//! equivalent); physical volume suitability is NEVER granted by these tolerances.

use lean_geometry::{DUPLICATE_SLICE_THRESHOLD_MM, ImagePlane, center_height, is_axial};

use super::model::{GridReject, InstanceRef};

/// Largest 3D start point difference between matching positions (mm). C++: 0.02.
pub const GRID_ORIGIN_TOLERANCE_MM: f64 = 0.02;
/// Direction vector and pixel spacing comparison tolerance. C++: 1e-3.
pub const GRID_DIRECTION_TOLERANCE: f64 = 1e-3;

pub(super) type Slot<'a> = (InstanceRef, &'a ImagePlane);

pub(super) struct GridOutcome {
    pub complete: bool,
    pub slots: Vec<Vec<Option<InstanceRef>>>,
}

pub(super) fn compatible(a: &ImagePlane, b: &ImagePlane) -> Result<(), GridReject> {
    if a.rows() != b.rows() || a.columns() != b.columns() {
        return Err(GridReject::DimensionMismatch);
    }
    let (sa, sb) = (a.spacing(), b.spacing());
    if (sa.row - sb.row).abs() > GRID_DIRECTION_TOLERANCE
        || (sa.column - sb.column).abs() > GRID_DIRECTION_TOLERANCE
    {
        return Err(GridReject::SpacingMismatch);
    }
    if (a.x_direction() - b.x_direction()).length() > GRID_DIRECTION_TOLERANCE
        || (a.y_direction() - b.y_direction()).length() > GRID_DIRECTION_TOLERANCE
    {
        return Err(GridReject::OrientationMismatch);
    }
    Ok(())
}

/// `members[k]` slices of the k-th member (phase/echo/b). Metadata only; `cmp` is a comparison
/// counter.
pub(super) fn match_grids(
    members: &[Vec<Slot<'_>>],
    cmp: &mut u64,
) -> Result<GridOutcome, GridReject> {
    let Some(reference) = members.iter().find_map(|m| m.first()).map(|s| s.1) else {
        return Err(GridReject::RepeatedPosition);
    };
    let normal = reference.normal();
    // (position, member, reference, plane)
    let mut all: Vec<(f64, usize, InstanceRef, &ImagePlane)> = Vec::new();
    for (k, m) in members.iter().enumerate() {
        let mut mine: Vec<f64> = Vec::with_capacity(m.len());
        for (r, p) in m {
            *cmp += 1;
            compatible(reference, p)?;
            let pos = p.origin().0.dot(normal);
            mine.push(pos);
            all.push((pos, k, *r, p));
        }
        mine.sort_by(f64::total_cmp);
        if mine
            .windows(2)
            .any(|w| w[1] - w[0] <= DUPLICATE_SLICE_THRESHOLD_MM)
        {
            return Err(GridReject::RepeatedPosition);
        }
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut slots: Vec<(Vec<Option<InstanceRef>>, &ImagePlane)> = Vec::new();
    let mut anchor: Option<(f64, &ImagePlane)> = None;
    for (pos, k, r, p) in all {
        *cmp += 1;
        let same = anchor.is_some_and(|(ap, _)| pos - ap <= GRID_ORIGIN_TOLERANCE_MM);
        if same {
            let (_, ap) = anchor.expect("anchor");
            if (p.origin().0 - ap.origin().0).length() > GRID_ORIGIN_TOLERANCE_MM {
                return Err(GridReject::OriginMismatch);
            }
            let slot = slots.last_mut().expect("slot");
            if slot.0[k].is_some() {
                return Err(GridReject::RepeatedPosition);
            }
            slot.0[k] = Some(r);
        } else {
            let mut v = vec![None; members.len()];
            v[k] = Some(r);
            slots.push((v, p));
            anchor = Some((pos, p));
        }
    }
    // Navigation order: axial: top→bottom (center height); otherwise ascending along the normal.
    if is_axial(reference) {
        slots.sort_by(|a, b| center_height(b.1).total_cmp(&center_height(a.1)));
    }
    let complete = slots.iter().all(|(v, _)| v.iter().all(Option::is_some));
    Ok(GridOutcome {
        complete,
        slots: slots.into_iter().map(|s| s.0).collect(),
    })
}
