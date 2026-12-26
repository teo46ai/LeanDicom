//! Observation-only diagnostics for volume rejections. `assess` does NOT change its decision or
//! reclassify anything; it only returns fixed categories. It carries no coordinates, position
//! vector, slice index, UID or path.
//! - `inconsistent`: the changed field categories, if the subcode ([`Rejection::subcode`]) and
//!   geometry differ.
//! - `irregular_spacing`: `analyze_stack` compares the 3D difference between the expected position
//!   `origin + step * i` (linear, from the first and last slice) and the actual position. A single
//!   linear shift (gantry tilt) lies on this line already and is not a rejection cause. Here the
//!   difference is split into a projection on the normal axis (change in normal distance between
//!   slices) and an in-plane component (non-linear shift); the ratio of the largest 3D deviation to
//!   the current tolerance is placed in a coarse range.
//! - `missing_slices`: the median spacing and whole-multiple approach is an assumption. With few
//!   spacings the median is uncertain: e.g. positions `[0, 1, 3]` and `[0, 2, 3]` have the same
//!   spacing set ({1, 2}); the median 2 is chosen, and since 1 mm is not a whole multiple both
//!   become `irregular_spacing`, while `[0, 1, 2, 4]` is read as "one gap" with median 1. The
//!   result means "spacing pattern consistent with a possible gap"; file loss is not claimed (see
//!   audit `LOST_AFTER_INDEX`, a separate concept).

use lean_geometry::volume::regular_stack_tolerance_mm;
use lean_geometry::{ImagePlane, VolumeGeometry, analyze_stack, volume_order};
use lean_index::StudyIndex;

use crate::report::{Rejection, SeriesRef, resolve};

/// Changed field category for `inconsistent_geometry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GeometryField {
    /// In-plane orientation or normal.
    Orientation,
    /// Step vector between slices or normal spacing.
    Step,
    PixelSpacing,
    /// Row, column or slice count.
    Dimensions,
    Origin,
    /// The catalog has no volume geometry, or re-analysis failed.
    Unavailable,
}

impl GeometryField {
    pub const ALL: [Self; 6] = [
        Self::Orientation,
        Self::Step,
        Self::PixelSpacing,
        Self::Dimensions,
        Self::Origin,
        Self::Unavailable,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::Orientation => "field_orientation",
            Self::Step => "field_step",
            Self::PixelSpacing => "field_pixel_spacing",
            Self::Dimensions => "field_dimensions",
            Self::Origin => "field_origin",
            Self::Unavailable => "field_unavailable",
        }
    }
}

/// Deviation component of `irregular_spacing`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpacingPattern {
    /// Spacing along the normal axis varies; the in-plane component is within tolerance.
    NormalSpacingVaries,
    /// Normal spacing is regular; the in-plane shift is not linear.
    NonlinearInPlaneShift,
    /// Both components exceed tolerance.
    Both,
    /// Each component is within tolerance separately; the combined 3D deviation exceeds it.
    CombinedOnly,
    /// Could not be computed (geometry missing, order could not be built, not finite).
    Undetermined,
}

impl SpacingPattern {
    pub const ALL: [Self; 5] = [
        Self::NormalSpacingVaries,
        Self::NonlinearInPlaneShift,
        Self::Both,
        Self::CombinedOnly,
        Self::Undetermined,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::NormalSpacingVaries => "spacing_normal_varies",
            Self::NonlinearInPlaneShift => "spacing_inplane_nonlinear",
            Self::Both => "spacing_normal_and_inplane",
            Self::CombinedOnly => "spacing_combined_only",
            Self::Undetermined => "spacing_undetermined",
        }
    }
}

/// Largest 3D deviation / current regular stack tolerance, coarse range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviationBand {
    UpTo2,
    UpTo5,
    UpTo20,
    Over20,
}

impl DeviationBand {
    pub const ALL: [Self; 4] = [Self::UpTo2, Self::UpTo5, Self::UpTo20, Self::Over20];
    pub fn code(self) -> &'static str {
        match self {
            Self::UpTo2 => "deviation_tol_1_2x",
            Self::UpTo5 => "deviation_tol_2_5x",
            Self::UpTo20 => "deviation_tol_5_20x",
            Self::Over20 => "deviation_tol_over_20x",
        }
    }
    fn of(ratio: f64) -> Self {
        if ratio <= 2.0 {
            Self::UpTo2
        } else if ratio <= 5.0 {
            Self::UpTo5
        } else if ratio <= 20.0 {
            Self::UpTo20
        } else {
            Self::Over20
        }
    }
}

/// Basis of the `missing_slices` spacing pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapPattern {
    /// More than half of the spacings equal the median: the pattern is consistent with a possible
    /// gap.
    MajorityRegular,
    /// Half or fewer of the spacings equal the median: the median choice is uncertain.
    MinorityRegular,
    /// Fewer than 4 spacings: the median choice is uncertain (see module documentation).
    FewGaps,
    Undetermined,
}

impl GapPattern {
    pub const ALL: [Self; 4] = [
        Self::MajorityRegular,
        Self::MinorityRegular,
        Self::FewGaps,
        Self::Undetermined,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::MajorityRegular => "gap_majority_regular",
            Self::MinorityRegular => "gap_minority_regular",
            Self::FewGaps => "gap_few_intervals",
            Self::Undetermined => "gap_undetermined",
        }
    }
}

/// Neighbor step pattern (`irregular_spacing` and `missing_slices`). Neighbor steps `s_i` are
/// computed from the physical order (`volume_order`, normal of the first plane) and the normal
/// projection of the positions. The center is the median `m` (the `len/2` element of the sorted
/// sequence, same as the gap diagnostic in the report), and the step tolerance is the current
/// regular stack tolerance `max(0.02 mm, m * 0.01)` (no new tolerance chosen). `|s_i - m| > tol` is
/// an outlier step.
///
/// Priority (first match): invalid → insufficient (< 4 steps: the median is set by 1–2 values,
/// example `[0,1,3]` and `[0,2,3]`) → alternating → two plateaus → if there is no outlier:
/// cumulative drift if the end-to-end linear residual exceeds tolerance, otherwise the normal axis
/// is regular (only an in-plane problem; spacing defect not counted) → single outlier → short/long
/// adjacent pair (sum `2m ± tol`: consistent with a single slice position shift) → outlier ratio ≥
/// 1/3 common → uncertain. The median and order are symmetric: reading the physical order in
/// reverse and InstanceNumber do not change the main class. Acquisition format or file loss cannot
/// be proven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPattern {
    NormalRegular,
    AccumulatedDrift,
    SingleOutlier,
    DisplacedSlicePair,
    TwoPlateaus,
    Alternating,
    Widespread,
    Ambiguous,
    Insufficient,
    Invalid,
}

impl StepPattern {
    pub const ALL: [Self; 10] = [
        Self::NormalRegular,
        Self::AccumulatedDrift,
        Self::SingleOutlier,
        Self::DisplacedSlicePair,
        Self::TwoPlateaus,
        Self::Alternating,
        Self::Widespread,
        Self::Ambiguous,
        Self::Insufficient,
        Self::Invalid,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::NormalRegular => "step_normal_regular",
            Self::AccumulatedDrift => "step_accumulated_drift",
            Self::SingleOutlier => "step_single_outlier",
            Self::DisplacedSlicePair => "step_displaced_slice_pair",
            Self::TwoPlateaus => "step_two_plateaus",
            Self::Alternating => "step_alternating",
            Self::Widespread => "step_widespread",
            Self::Ambiguous => "step_ambiguous",
            Self::Insufficient => "step_insufficient",
            Self::Invalid => "step_invalid",
        }
    }
}

/// Largest relative neighbor step deviation `max |s_i - m| / m`, coarse range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepDeviationBand {
    Below1,
    UpTo5,
    UpTo20,
    UpTo50,
    From50,
}

impl StepDeviationBand {
    pub fn code(self) -> &'static str {
        match self {
            Self::Below1 => "step_rel_dev_lt_1pct",
            Self::UpTo5 => "step_rel_dev_1_5pct",
            Self::UpTo20 => "step_rel_dev_5_20pct",
            Self::UpTo50 => "step_rel_dev_20_50pct",
            Self::From50 => "step_rel_dev_ge_50pct",
        }
    }
    fn of(r: f64) -> Self {
        if r < 0.01 {
            Self::Below1
        } else if r <= 0.05 {
            Self::UpTo5
        } else if r <= 0.20 {
            Self::UpTo20
        } else if r < 0.50 {
            Self::UpTo50
        } else {
            Self::From50
        }
    }
}

/// Outlier step ratio, coarse range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlierShareBand {
    Zero,
    UpTo10,
    UpTo25,
    UpTo50,
    Over50,
}

impl OutlierShareBand {
    pub fn code(self) -> &'static str {
        match self {
            Self::Zero => "step_outliers_0pct",
            Self::UpTo10 => "step_outliers_le_10pct",
            Self::UpTo25 => "step_outliers_10_25pct",
            Self::UpTo50 => "step_outliers_25_50pct",
            Self::Over50 => "step_outliers_gt_50pct",
        }
    }
    fn of(outliers: usize, steps: usize) -> Self {
        let r = outliers as f64 / steps as f64;
        if outliers == 0 {
            Self::Zero
        } else if r <= 0.10 {
            Self::UpTo10
        } else if r <= 0.25 {
            Self::UpTo25
        } else if r <= 0.50 {
            Self::UpTo50
        } else {
            Self::Over50
        }
    }
}

/// Neighbor step diagnostic. Bands are filled only with sufficient and valid observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepShape {
    pub pattern: StepPattern,
    pub deviation: Option<StepDeviationBand>,
    pub outliers: Option<OutlierShareBand>,
    /// One outlier step equals an integer multiple (≥ 2) of the median within tolerance:
    /// observation only, separate sign.
    pub multiple_gap: bool,
}

/// Minimum step count: with fewer, the median is set by one or two values.
pub const MIN_STEPS: usize = 4;

/// Diagnostic for one stack. Only the fields relevant to the rejection reason are filled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnosis {
    /// Sub-code of `inconsistent_*`.
    pub subcode: Option<&'static str>,
    /// `inconsistent_geometry`: changed fields (fixed order, no duplicates). There may be more than
    /// one.
    pub fields: Vec<GeometryField>,
    pub spacing: Option<SpacingPattern>,
    pub band: Option<DeviationBand>,
    pub gap: Option<GapPattern>,
    /// Neighbor step pattern for `irregular_spacing` and `missing_slices`.
    pub steps: Option<StepShape>,
}

/// Observation-only diagnostic after rejection. `rejection` is the `assess` result for the same
/// key.
pub fn diagnose(index: &StudyIndex, key: &SeriesRef, rejection: &Rejection) -> Diagnosis {
    let mut d = Diagnosis {
        subcode: rejection.subcode(),
        ..Diagnosis::default()
    };
    let planes = || -> Option<Vec<ImagePlane>> {
        resolve(index, key)?
            .instances
            .iter()
            .map(|i| i.plane)
            .collect()
    };
    match rejection {
        Rejection::Inconsistent(_) if d.subcode == Some("inconsistent_geometry") => {
            let catalog = resolve(index, key).and_then(|c| c.volume.as_ref().map(|v| v.geometry));
            let fresh = planes().and_then(|p| analyze_stack(&p).ok().map(|a| a.geometry));
            d.fields = match (catalog, fresh) {
                (Some(a), Some(b)) => changed_fields(&a, &b),
                _ => vec![GeometryField::Unavailable],
            };
        }
        Rejection::IrregularSpacing { .. } => {
            let (pattern, band) = planes()
                .and_then(|p| spacing_shape(&p))
                .map_or((SpacingPattern::Undetermined, None), |(p, b)| (p, Some(b)));
            d.spacing = Some(pattern);
            d.band = band;
            d.steps = Some(planes().map_or(INVALID_STEPS, |p| step_shape(&p)));
        }
        Rejection::MissingSlices { .. } => {
            d.gap = Some(
                planes()
                    .and_then(|p| gap_pattern(&p))
                    .unwrap_or(GapPattern::Undetermined),
            );
            d.steps = Some(planes().map_or(INVALID_STEPS, |p| step_shape(&p)));
        }
        _ => {}
    }
    d
}

const INVALID_STEPS: StepShape = StepShape {
    pattern: StepPattern::Invalid,
    deviation: None,
    outliers: None,
    multiple_gap: false,
};

/// Neighbor step pattern; O(n log n) (sorting), temporary array of size `n` per stack.
pub fn step_shape(planes: &[ImagePlane]) -> StepShape {
    let shape = |pattern| StepShape {
        pattern,
        ..INVALID_STEPS
    };
    let Some(first) = planes.first() else {
        return INVALID_STEPS;
    };
    let normal = first.normal();
    let Ok(order) = volume_order(planes) else {
        return INVALID_STEPS;
    };
    let pos: Vec<f64> = order
        .iter()
        .map(|&i| normal.dot(planes[i].origin().0))
        .collect();
    let steps: Vec<f64> = pos.windows(2).map(|w| w[1] - w[0]).collect();
    if steps.is_empty() || steps.iter().any(|s| !(s.is_finite() && *s > 0.0)) {
        return INVALID_STEPS;
    }
    if steps.len() < MIN_STEPS {
        return shape(StepPattern::Insufficient);
    }
    let mut sorted = steps.clone();
    sorted.sort_by(f64::total_cmp);
    let m = sorted[sorted.len() / 2];
    let tol = regular_stack_tolerance_mm(m);
    let off = |s: f64| (s - m).abs() > tol;
    let outliers = steps.iter().filter(|&&s| off(s)).count();
    let max_rel = steps.iter().map(|s| (s - m).abs() / m).fold(0.0, f64::max);
    let multiple_gap = steps.iter().any(|&s| {
        let q = (s / m).round();
        q >= 2.0 && (s - q * m).abs() <= tol * q
    });
    let len = steps.len();
    let near = |a: f64, b: f64| (a - b).abs() <= tol;
    let alternating = (1..len).all(|i| !near(steps[i], steps[i - 1]))
        && (2..len).all(|i| near(steps[i], steps[i - 2]));
    let change: Vec<usize> = (1..len)
        .filter(|&i| !near(steps[i], steps[i - 1]))
        .collect();
    let plateau = |seg: &[f64]| {
        seg.len() >= 2 && {
            let (lo, hi) = seg
                .iter()
                .fold((f64::MAX, f64::MIN), |(a, b), &s| (a.min(s), b.max(s)));
            hi - lo <= tol
        }
    };
    let two_plateaus =
        change.len() == 1 && plateau(&steps[..change[0]]) && plateau(&steps[change[0]..]);
    let pattern = if alternating {
        StepPattern::Alternating
    } else if two_plateaus {
        StepPattern::TwoPlateaus
    } else if outliers == 0 {
        // Individual steps are close to the median; is the residual accumulated against the
        // end-to-end linear position?
        let n = pos.len();
        let lin = (pos[n - 1] - pos[0]) / (n - 1) as f64;
        let resid = pos
            .iter()
            .enumerate()
            .map(|(i, p)| (p - (pos[0] + lin * i as f64)).abs())
            .fold(0.0, f64::max);
        if resid > regular_stack_tolerance_mm(lin) {
            StepPattern::AccumulatedDrift
        } else {
            StepPattern::NormalRegular
        }
    } else if outliers == 1 {
        StepPattern::SingleOutlier
    } else if outliers == 2
        && (1..len)
            .any(|i| off(steps[i - 1]) && off(steps[i]) && near(steps[i - 1] + steps[i], 2.0 * m))
    {
        StepPattern::DisplacedSlicePair
    } else if outliers * 3 >= len {
        StepPattern::Widespread
    } else {
        StepPattern::Ambiguous
    };
    StepShape {
        pattern,
        deviation: Some(StepDeviationBand::of(max_rel)),
        outliers: Some(OutlierShareBand::of(outliers, len)),
        multiple_gap,
    }
}

fn changed_fields(a: &VolumeGeometry, b: &VolumeGeometry) -> Vec<GeometryField> {
    let mut out = Vec::new();
    if a.x_direction() != b.x_direction()
        || a.y_direction() != b.y_direction()
        || a.normal() != b.normal()
    {
        out.push(GeometryField::Orientation);
    }
    if a.step() != b.step() || a.normal_spacing() != b.normal_spacing() {
        out.push(GeometryField::Step);
    }
    if a.column_spacing() != b.column_spacing() || a.row_spacing() != b.row_spacing() {
        out.push(GeometryField::PixelSpacing);
    }
    if (a.nx(), a.ny(), a.nz()) != (b.nx(), b.ny(), b.nz()) {
        out.push(GeometryField::Dimensions);
    }
    if a.origin() != b.origin() {
        out.push(GeometryField::Origin);
    }
    out
}

/// Same reference as `analyze_stack` (normal of the first plane), same physical order and same
/// linear expectation.
fn spacing_shape(planes: &[ImagePlane]) -> Option<(SpacingPattern, DeviationBand)> {
    let n = planes.len();
    if n < 3 {
        return None;
    }
    let normal = planes[0].normal();
    let order = volume_order(planes).ok()?;
    let origin = planes[order[0]].origin();
    let step = (planes[order[n - 1]].origin() - origin) / (n - 1) as f64;
    let sz = step.dot(normal);
    if !(sz.is_finite() && sz > 0.0) {
        return None;
    }
    let tolerance = regular_stack_tolerance_mm(sz);
    let (mut on_normal, mut in_plane, mut total) = (0f64, 0f64, 0f64);
    for (i, &idx) in order.iter().enumerate() {
        let r = planes[idx].origin() - (origin + step * i as f64);
        let rn = r.dot(normal);
        on_normal = on_normal.max(rn.abs());
        in_plane = in_plane.max((r - normal * rn).length());
        total = total.max(r.length());
    }
    if !(on_normal.is_finite() && in_plane.is_finite() && total.is_finite()) {
        return None;
    }
    let pattern = match (on_normal > tolerance, in_plane > tolerance) {
        (true, false) => SpacingPattern::NormalSpacingVaries,
        (false, true) => SpacingPattern::NonlinearInPlaneShift,
        (true, true) => SpacingPattern::Both,
        (false, false) if total > tolerance => SpacingPattern::CombinedOnly,
        (false, false) => return None,
    };
    Some((pattern, DeviationBand::of(total / tolerance)))
}

/// Same positions as the gap diagnostic in the report (normal of the first plane) and the same
/// median.
fn gap_pattern(planes: &[ImagePlane]) -> Option<GapPattern> {
    let normal = planes.first()?.normal();
    let mut pos: Vec<f64> = planes.iter().map(|p| normal.dot(p.origin().0)).collect();
    if pos.iter().any(|v| !v.is_finite()) {
        return None;
    }
    pos.sort_by(f64::total_cmp);
    let gaps: Vec<f64> = pos.windows(2).map(|w| w[1] - w[0]).collect();
    if gaps.len() < 4 {
        return Some(GapPattern::FewGaps);
    }
    let mut sorted = gaps.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    if median <= 0.0 {
        return None;
    }
    let tol = regular_stack_tolerance_mm(median);
    let regular = gaps.iter().filter(|g| (*g - median).abs() <= tol).count();
    Some(if regular * 2 > gaps.len() {
        GapPattern::MajorityRegular
    } else {
        GapPattern::MinorityRegular
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lean_geometry::{PatientPoint, PixelSpacing, Vec3};

    fn plane(z: f64, xy: f64, sx: f64) -> ImagePlane {
        ImagePlane::new(
            PatientPoint::new(-10.0, 5.0, z),
            Vec3::new(1.0, xy, 0.0),
            Vec3::new(-xy, 1.0, 0.0),
            PixelSpacing::new(0.9, sx),
            17,
            21,
        )
        .unwrap()
    }

    /// The geometry-level counterpart of the catalog/assess difference: same planes, but the first
    /// input (reference) differs. Which fields changed is visible through a fixed category.
    #[test]
    fn reference_choice_changes_only_the_expected_fields() {
        let wobble: Vec<ImagePlane> = (0..5)
            .map(|k| plane(2.5 * f64::from(k), if k == 0 { 1e-6 } else { 0.0 }, 0.7))
            .collect();
        let reversed: Vec<ImagePlane> = wobble.iter().rev().copied().collect();
        let a = analyze_stack(&wobble).unwrap().geometry;
        let b = analyze_stack(&reversed).unwrap().geometry;
        // When the normal reference changes, `normal_spacing = step · normal` can also change in
        // the last bits.
        let f = changed_fields(&a, &b);
        assert!(f.contains(&GeometryField::Orientation), "{f:?}");
        assert!(
            !f.iter().any(|x| matches!(
                x,
                GeometryField::PixelSpacing | GeometryField::Dimensions | GeometryField::Origin
            )),
            "{f:?}"
        );

        let spacing: Vec<ImagePlane> = (0..5)
            .map(|k| plane(2.5 * f64::from(k), 0.0, if k == 0 { 0.700004 } else { 0.7 }))
            .collect();
        let rev: Vec<ImagePlane> = spacing.iter().rev().copied().collect();
        let a = analyze_stack(&spacing).unwrap().geometry;
        let b = analyze_stack(&rev).unwrap().geometry;
        assert_eq!(changed_fields(&a, &b), vec![GeometryField::PixelSpacing]);
        assert!(changed_fields(&a, &a).is_empty());
    }

    #[test]
    fn deviation_bands_have_fixed_edges() {
        assert_eq!(DeviationBand::of(1.5), DeviationBand::UpTo2);
        assert_eq!(DeviationBand::of(2.0), DeviationBand::UpTo2);
        assert_eq!(DeviationBand::of(4.0), DeviationBand::UpTo5);
        assert_eq!(DeviationBand::of(20.0), DeviationBand::UpTo20);
        assert_eq!(DeviationBand::of(36.0), DeviationBand::Over20);
    }
}
