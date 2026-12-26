//! //! Presentation polarity: MONOCHROME1/2, Presentation LUT Shape, and user inversion.
//!
//! Standard (PS3.3 C.7.6.3.1.2, C.11.6): in MONOCHROME1 the lowest value is shown as white;
//! Presentation LUT Shape IDENTITY says the input is already a P-Value, and INVERSE says the output
//! is inverted. Product policy: polarity is resolved in ONE place, as a single boolean; inversion
//! is not done twice.

use lean_decode::DecodedFrame;
use lean_dicom::PresentationLutShape;

use crate::error::RenderError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PresentationPolicy {
    /// /// If MONOCHROME1 and an explicit Presentation LUT Shape are both present, the
    /// `AmbiguousPresentation` error is raised (default).
    #[default]
    Standard,
    /// /// An explicit Presentation LUT Shape replaces the photometric interpretation (only the
    /// shape decides).
    ShapeAuthoritative,
}

/// /// `true`: invert at the final presentation. DICOM polarity XOR user preference.
pub fn resolve_invert(
    frame: &DecodedFrame,
    policy: PresentationPolicy,
    user_invert: bool,
) -> Result<bool, RenderError> {
    if frame.display().presentation_lut_sequence {
        return Err(RenderError::UnsupportedPresentationLutSequence);
    }
    let mono1 = frame.format().needs_inversion();
    let dicom_invert = match frame.display().presentation_lut_shape {
        None => mono1,
        Some(PresentationLutShape::Unknown) => {
            return Err(RenderError::UnsupportedPresentationShape);
        }
        Some(shape) => {
            if mono1 && policy == PresentationPolicy::Standard {
                return Err(RenderError::AmbiguousPresentation(
                    "MONOCHROME1 with explicit Presentation LUT Shape",
                ));
            }
            shape == PresentationLutShape::Inverse
        }
    };
    Ok(dicom_invert ^ user_invert)
}
