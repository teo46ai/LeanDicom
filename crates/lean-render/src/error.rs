use std::fmt;

use lean_dicom::{CalibrationIssue, DicomError};
use lean_resources::AdmissionError;

/// /// Render error. Contains no values (no identity or patient information leaks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// /// Window center/width is not finite, or the width is invalid for the curve.
    InvalidWindow(&'static str),
    /// /// No DICOM preset and no Window Center/Width tags either.
    NoWindowAvailable,
    /// /// WC/WW tags are inconsistent (values differ, not finite, ...).
    MalformedWindowTags,
    InvalidPreset {
        index: usize,
        count: usize,
    },
    /// /// Only a VOI LUT Sequence is present; it is not applied at this stage.
    UnsupportedVoiLutSequence,
    /// /// VOI LUT Function has an unrecognized value.
    UnsupportedVoiLutFunction,
    /// /// Modality LUT Sequence: missing, non-finite, or zero slope pair, etc.
    Calibration(&'static str),
    /// /// Presentation LUT Shape has an unrecognized value.
    UnsupportedPresentationShape,
    UnsupportedPresentationLutSequence,
    /// /// The plan was derived from a different decoded frame (format, calibration, padding, or
    /// polarity may differ).
    PlanMismatch,
    /// /// Conflicting polarity information (e.g. MONOCHROME1 + explicit Presentation LUT Shape).
    AmbiguousPresentation(&'static str),
    BufferSize {
        expected: usize,
        got: usize,
    },
    /// /// Output target format does not match the options.
    FormatMismatch,
    SizeOverflow,
    /// /// Pixel outside the BitsStored range (corrupt raw frame).
    StoredOutOfRange,
    Cancelled,
    Resource(AdmissionError),
    Allocation,
    /// /// Color frame: gray window, VOI, calibration, and inversion are not applied (typed
    /// refusal).
    ColorFrame,
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "render: {self:?}")
    }
}

impl std::error::Error for RenderError {}

impl From<AdmissionError> for RenderError {
    fn from(e: AdmissionError) -> Self {
        Self::Resource(e)
    }
}

impl From<lean_resources::BufferError> for RenderError {
    fn from(e: lean_resources::BufferError) -> Self {
        match e {
            lean_resources::BufferError::Admission(a) => Self::Resource(a),
            _ => Self::Allocation,
        }
    }
}

impl From<DicomError> for RenderError {
    fn from(e: DicomError) -> Self {
        match e {
            DicomError::InvalidCalibration(i) => Self::Calibration(match i {
                CalibrationIssue::ModalityLutSequence => "modality LUT sequence unsupported",
                CalibrationIssue::Partial => "slope/intercept pair incomplete",
                CalibrationIssue::NonFinite => "non-finite slope or intercept",
                CalibrationIssue::ZeroSlope => "zero rescale slope",
                CalibrationIssue::Padding => "invalid pixel padding",
            }),
            _ => Self::Calibration("invalid calibration"),
        }
    }
}
