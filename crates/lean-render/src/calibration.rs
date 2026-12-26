//! //! Modality transform: `ModalityValue = StoredValue * slope + intercept`, f64, with no clipping
//! and no early rounding. If the tag is missing, identity is applied but the result is marked
//! "uncalibrated"; no physical unit (HU) is claimed.

use lean_decode::DecodedFrame;

use crate::error::RenderError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CalibrationPlan {
    /// /// No Rescale tag: the stored value is shown as is (NOT HU or a physical unit).
    Uncalibrated,
    Rescale {
        slope: f64,
        intercept: f64,
    },
}

impl CalibrationPlan {
    /// /// A missing pair, a zero or non-finite slope, and Modality LUT Sequence give a controlled
    /// error. A finite result is verified at both ends of the stored value range (overflow is
    /// caught early).
    pub fn from_frame(frame: &DecodedFrame) -> Result<Self, RenderError> {
        let plan = match frame.rescale()? {
            None => Self::Uncalibrated,
            Some(r) => Self::Rescale {
                slope: r.slope,
                intercept: r.intercept,
            },
        };
        let (lo, hi) = frame.format().stored_range();
        for s in [lo, hi] {
            if !plan.modality(s).is_finite() {
                return Err(RenderError::Calibration("rescale overflows f64"));
            }
        }
        Ok(plan)
    }

    #[inline]
    pub fn modality(&self, stored: i32) -> f64 {
        match *self {
            Self::Uncalibrated => f64::from(stored),
            Self::Rescale { slope, intercept } => f64::from(stored) * slope + intercept,
        }
    }

    pub fn is_calibrated(&self) -> bool {
        matches!(self, Self::Rescale { .. })
    }
}
