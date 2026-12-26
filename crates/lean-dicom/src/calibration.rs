//! The modality transform (rescale) and pixel padding.
//!
//! `ModalityValue = StoredValue * slope + intercept` (f64, no clamping). If the calibration tags
//! are absent, an identity transform is NOT ASSUMED: [`Calibration::rescale`] gives `Ok(None)` and
//! the caller knows the data is "uncalibrated" (no HU claim). Rescale must be applied exactly once
//! before the data enters `lean-pixel`; `lean-pixel` expects input with the modality transform
//! applied.

use crate::error::{CalibrationIssue, DicomError, Result};
use crate::pixel::PixelFormat;

/// A valid linear transform: the slope is finite and non-zero (negative is valid), the intercept is
/// finite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rescale {
    pub slope: f64,
    pub intercept: f64,
}

impl Rescale {
    pub fn new(slope: f64, intercept: f64) -> Result<Self> {
        let issue = if !slope.is_finite() || !intercept.is_finite() {
            CalibrationIssue::NonFinite
        } else if slope == 0.0 {
            CalibrationIssue::ZeroSlope
        } else {
            return Ok(Self { slope, intercept });
        };
        Err(DicomError::InvalidCalibration(issue))
    }

    /// The modality value from the stored value. No clamping or rounding.
    pub fn apply(&self, stored: i32) -> f64 {
        f64::from(stored) * self.slope + self.intercept
    }
}

/// The state of a pixel. At this stage only `Image` and `Padding` are produced; `Missing` (outside
/// the volume/cannot be sampled) and `Invalid` (a non-finite result) are separate states reserved
/// for later stages (MPR/MIP) and are not to be confused with padding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelState {
    Image,
    Padding,
    Missing,
    Invalid,
}

/// The padding range, in the STORED value domain (before the modality transform), ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelPadding {
    low: i32,
    high: i32,
}

impl PixelPadding {
    pub fn low(&self) -> i32 {
        self.low
    }
    pub fn high(&self) -> i32 {
        self.high
    }
    /// `stored` is the stored value (sign-extended), not the raw bit pattern.
    pub fn classify(&self, stored: i32) -> PixelState {
        if (self.low..=self.high).contains(&stored) {
            PixelState::Padding
        } else {
            PixelState::Image
        }
    }
}

/// The calibration tags of the file (the unverified raw form).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Calibration {
    pub(crate) slope: Option<f64>,
    pub(crate) intercept: Option<f64>,
    pub(crate) rescale_type: Option<Box<str>>,
    pub(crate) padding_value: Option<i64>,
    pub(crate) padding_range_limit: Option<i64>,
    pub(crate) modality_lut_sequence: bool,
}

impl Calibration {
    pub fn rescale_type(&self) -> Option<&str> {
        self.rescale_type.as_deref()
    }
    pub fn has_modality_lut_sequence(&self) -> bool {
        self.modality_lut_sequence
    }
    pub fn raw_slope(&self) -> Option<f64> {
        self.slope
    }
    pub fn raw_intercept(&self) -> Option<f64> {
        self.intercept
    }

    /// `Ok(Some)`: a valid transform; `Ok(None)`: no tags (uncalibrated, NOT identity); `Err`:
    /// partial, non-finite, zero slope, or an unsupported Modality LUT Sequence.
    pub fn rescale(&self) -> Result<Option<Rescale>> {
        if self.modality_lut_sequence {
            return Err(DicomError::InvalidCalibration(
                CalibrationIssue::ModalityLutSequence,
            ));
        }
        match (self.slope, self.intercept) {
            (None, None) => Ok(None),
            (Some(s), Some(i)) => Rescale::new(s, i).map(Some),
            _ => Err(DicomError::InvalidCalibration(CalibrationIssue::Partial)),
        }
    }

    /// The padding definition. The values must be within the stored value range for `format`; a
    /// range limit given without a value, or one outside the range, is an error. If the limit is
    /// smaller than the value, the ends of the range are put in order. `Ok(None)` if the tag is
    /// absent.
    pub fn padding(&self, format: &PixelFormat) -> Result<Option<PixelPadding>> {
        let bad = || DicomError::InvalidCalibration(CalibrationIssue::Padding);
        let (lo_ok, hi_ok) = format.stored_range();
        let fits = |v: i64| {
            i32::try_from(v)
                .ok()
                .filter(|v| (lo_ok..=hi_ok).contains(v))
                .ok_or_else(bad)
        };
        match (self.padding_value, self.padding_range_limit) {
            (None, None) => Ok(None),
            (None, Some(_)) => Err(bad()),
            (Some(v), None) => {
                let v = fits(v)?;
                Ok(Some(PixelPadding { low: v, high: v }))
            }
            (Some(v), Some(l)) => {
                let (v, l) = (fits(v)?, fits(l)?);
                Ok(Some(PixelPadding {
                    low: v.min(l),
                    high: v.max(l),
                }))
            }
        }
    }
}
