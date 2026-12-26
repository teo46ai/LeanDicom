//! EXPERIMENTAL acceptance for stacks with variable slice spacing (CPU MPR only).
//!
//! The regular `assess` decision does not change and always takes priority. This path is evaluated
//! only when the regular analysis's actual rejection is `IrregularSpacing` and the caller
//! explicitly asks for it. `MissingSlices` and all other rejections stay closed.
//!
//! Order:
//! 1. The same pre-checks as the regular path (`precheck`).
//! 2. The `analyze_stack` rejection must be `IrregularSpacing` (the gap diagnostic is not
//!    `MissingSlices`).
//! 3. Catalog class `IrregularStack` and no regular volume in the catalog (no fake `VolumeInfo` is
//!    built).
//! 4. The same source checks as the regular path (`source_checks`): duplicate, identity, pixel,
//!    UID, calibration. A second rejection hidden behind an early geometry rejection appears here.
//! 5. Nested acquisition sign: more than one AcquisitionNumber is rejected (echo is already in the
//!    pre-checks).
//! 6. Structural analysis (`analyze_irregular`): same orientation, size and spacing, strictly
//!    increasing position, no in-plane shift.
//! 7. Pattern: only `step_accumulated_drift`; an exact integer multiple of the median is rejected
//!    as a gap sign.
//! 8. Direct numeric rules (class name not trusted): each step at most the regular step tolerance
//!    and at most 5% from the median; end-to-end linear residual at most one median step.
//!
//! `step_widespread` is NOT enabled in this phase: for a series with a high outlier-step ratio
//! there is no independent check that the positions are reliable, and no separate eligibility rule
//! (see `docs/IRREGULAR_MPR_11D.md`).

use lean_geometry::{
    GeometryError, ImagePlane, IrregularError, IrregularGeometry, analyze_irregular,
    regular_stack_tolerance_mm,
};
use lean_index::{StackClass, StudyIndex};
use lean_resources::ByteCount;

use crate::diagnose::{StepPattern, StepShape, step_shape};
use crate::report::{
    INCONSISTENT_CLASS, INCONSISTENT_GEOMETRY, Rejection, SeriesRef, SliceSource, Warning,
    common_warnings, from_geometry, precheck, source_checks,
};

/// Largest relative deviation of each step from the median.
pub const MAX_STEP_RELATIVE_DEVIATION: f64 = 0.05;
/// Largest residual against the end-to-end linear position, in median steps. A larger accumulation
/// means more than one slice of drift: it requires grouping review and is not silently opened.
pub const MAX_RESIDUAL_STEPS: f64 = 1.0;

/// Experimental irregular MPR plan. It cannot be confused with the regular [`crate::Plan`]
/// (separate type, separate constructor).
#[derive(Debug, Clone)]
pub struct IrregularPlan {
    pub key: SeriesRef,
    pub geometry: IrregularGeometry,
    /// Source slice indices in physical order (`slices` indices).
    pub order: Vec<usize>,
    pub slices: Vec<SliceSource>,
    pub warnings: Vec<Warning>,
    pub steps: StepShape,
    pub rows: u32,
    pub columns: u32,
    pub bits_allocated: u16,
    pub signed: bool,
    pub monochrome1: bool,
    pub volume_bytes: ByteCount,
}

fn structural_code(e: &IrregularError) -> &'static str {
    match e {
        IrregularError::TooFewSlices { .. } => "irregular_too_few_slices",
        IrregularError::Degenerate => "irregular_degenerate",
        IrregularError::Orientation { .. } => "irregular_orientation",
        IrregularError::Dimensions { .. } => "irregular_dimensions",
        IrregularError::PixelSpacing { .. } => "irregular_pixel_spacing",
        IrregularError::NonFinite { .. } => "irregular_non_finite",
        IrregularError::NotIncreasing { .. } => "irregular_not_increasing",
        IrregularError::InPlaneOffset { .. } => "irregular_in_plane_offset",
        IrregularError::SizeOverflow => "irregular_size_overflow",
    }
}

fn pattern_code(p: StepPattern) -> &'static str {
    match p {
        StepPattern::NormalRegular => "irregular_pattern_normal_regular",
        StepPattern::AccumulatedDrift => "irregular_pattern_accumulated_drift",
        StepPattern::SingleOutlier => "irregular_pattern_single_outlier",
        StepPattern::DisplacedSlicePair => "irregular_pattern_displaced_slice_pair",
        StepPattern::TwoPlateaus => "irregular_pattern_two_plateaus",
        StepPattern::Alternating => "irregular_pattern_alternating",
        StepPattern::Widespread => "irregular_pattern_widespread",
        StepPattern::Ambiguous => "irregular_pattern_ambiguous",
        StepPattern::Insufficient => "irregular_pattern_insufficient",
        StepPattern::Invalid => "irregular_pattern_invalid",
    }
}

/// Direct numeric check of the position sequence (independent of the pattern class).
pub fn check_positions(z: &[f64]) -> Result<(), &'static str> {
    if z.len() < crate::diagnose::MIN_STEPS + 1 {
        return Err("irregular_too_few_slices");
    }
    let steps: Vec<f64> = z.windows(2).map(|w| w[1] - w[0]).collect();
    if steps.iter().any(|s| !(s.is_finite() && *s > 0.0)) {
        return Err("irregular_not_increasing");
    }
    let mut sorted = steps.clone();
    sorted.sort_by(f64::total_cmp);
    let m = sorted[sorted.len() / 2];
    let tol = regular_stack_tolerance_mm(m);
    for s in &steps {
        if (s - m).abs() > tol {
            return Err("irregular_step_outlier");
        }
        if (s - m).abs() > m * MAX_STEP_RELATIVE_DEVIATION {
            return Err("irregular_step_relative");
        }
    }
    let n1 = (z.len() - 1) as f64;
    let (z0, zl) = (z[0], z[z.len() - 1]);
    let residual = z
        .iter()
        .enumerate()
        .map(|(k, &v)| (v - (z0 + (zl - z0) * k as f64 / n1)).abs())
        .fold(0.0, f64::max);
    if residual <= regular_stack_tolerance_mm((zl - z0) / n1) {
        return Err("irregular_not_drift");
    }
    if residual > m * MAX_RESIDUAL_STEPS {
        return Err("irregular_residual_large");
    }
    Ok(())
}

/// Experimental eligibility. `Err` is either the regular path's rejection reason or
/// `IrregularPolicy`.
pub fn assess_irregular(index: &StudyIndex, key: &SeriesRef) -> Result<IrregularPlan, Rejection> {
    let (cand, planes) = precheck(index, key)?;
    match lean_geometry::analyze_stack(&planes) {
        Ok(_) => return Err(Rejection::IrregularPolicy("irregular_regular_stack")),
        Err(e @ GeometryError::IrregularSpacing { .. }) => match from_geometry(e, &planes) {
            Rejection::IrregularSpacing { .. } => {}
            other => return Err(other),
        },
        Err(e) => return Err(from_geometry(e, &planes)),
    }
    if cand.class != StackClass::IrregularStack {
        return Err(Rejection::Inconsistent(INCONSISTENT_CLASS));
    }
    if cand.volume.is_some() {
        return Err(Rejection::Inconsistent(INCONSISTENT_GEOMETRY));
    }
    let slices = source_checks(index, key, cand, &planes)?;
    if cand.distinct_acquisition_numbers > 1 {
        return Err(Rejection::IrregularPolicy(
            "irregular_multiple_acquisitions",
        ));
    }
    let analysis =
        analyze_irregular(&planes).map_err(|e| Rejection::IrregularPolicy(structural_code(&e)))?;
    let steps = step_shape(&planes);
    if steps.pattern != StepPattern::AccumulatedDrift {
        return Err(Rejection::IrregularPolicy(pattern_code(steps.pattern)));
    }
    if steps.multiple_gap {
        return Err(Rejection::IrregularPolicy("irregular_multiple_gap"));
    }
    check_positions(analysis.geometry.positions()).map_err(Rejection::IrregularPolicy)?;
    let sig = &cand.signature;
    let mut warnings = common_warnings(cand);
    if cand.role == lean_index::ImageRole::Derived {
        warnings.push(Warning::Derived);
    }
    let volume_bytes = analysis
        .geometry
        .voxel_count_checked()
        .and_then(|v| ByteCount::of_elements(v as u64, 2))
        .ok_or(Rejection::Degenerate)?;
    Ok(IrregularPlan {
        key: key.clone(),
        geometry: analysis.geometry,
        order: analysis.order,
        slices,
        warnings,
        steps,
        rows: u32::from(sig.rows),
        columns: u32::from(sig.columns),
        bits_allocated: sig.bits_allocated,
        signed: sig.pixel_representation == 1,
        monochrome1: &*sig.photometric == "MONOCHROME1",
        volume_bytes,
    })
}

impl IrregularPlan {
    pub fn planes(&self) -> Vec<ImagePlane> {
        self.slices.iter().map(|s| s.plane).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::check_positions;

    #[test]
    fn positions_rules_are_checked_directly() {
        // Soft deviation: steps 2 ± 0.008, residual 0.032 > 0.02.
        let drift = [
            0.0, 2.008, 4.016, 6.024, 8.032, 10.024, 12.016, 14.008, 16.0,
        ];
        assert_eq!(check_positions(&drift), Ok(()));
        let regular: Vec<f64> = (0..9).map(|k| 2.0 * k as f64).collect();
        assert_eq!(check_positions(&regular), Err("irregular_not_drift"));
        let outlier = [0.0, 2.0, 4.0, 6.3, 8.3, 10.3, 12.3, 14.3];
        assert_eq!(check_positions(&outlier), Err("irregular_step_outlier"));
        assert_eq!(
            check_positions(&drift[..4]),
            Err("irregular_too_few_slices")
        );
        let flat = [0.0, 2.0, 2.0, 4.0, 6.0, 8.0];
        assert_eq!(check_positions(&flat), Err("irregular_not_increasing"));
        // The absolute floor (0.02 mm) is wider than the relative limit for small steps: the
        // relative rule also applies.
        let fine = [0.0, 0.3, 0.618, 0.918, 1.218, 1.518];
        assert_eq!(check_positions(&fine), Err("irregular_step_relative"));
        // Very long accumulation: 220 × 2.015 and 220 × 1.995 (median 2.015, each step within
        // tolerance), residual 2.2 mm exceeds one median step.
        let mut long = vec![0.0];
        for k in 0..440 {
            let s = if k < 220 { 2.015 } else { 1.995 };
            long.push(long[k] + s);
        }
        assert_eq!(check_positions(&long), Err("irregular_residual_large"));
    }
}
