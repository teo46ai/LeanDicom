//! //! Window specification and DICOM presets.

use lean_dicom::{DisplayInfo, FreeText, VoiLutFunction};
use lean_pixel::{Curve, valid_window_params};

use crate::error::RenderError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSpec {
    pub curve: Curve,
    pub center: f64,
    pub width: f64,
}

impl WindowSpec {
    /// /// Invalid values are not silently corrected.
    pub fn new(curve: Curve, center: f64, width: f64) -> Result<Self, RenderError> {
        if !center.is_finite() || !width.is_finite() {
            return Err(RenderError::InvalidWindow("non-finite center or width"));
        }
        if !valid_window_params(curve, center, width) {
            return Err(RenderError::InvalidWindow(match curve {
                Curve::Linear => "LINEAR requires width >= 1",
                _ => "width must be > 0",
            }));
        }
        Ok(Self {
            curve,
            center,
            width,
        })
    }
}

/// /// Source of the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowSource {
    /// /// User values; curve `RenderOptions::curve` (otherwise DICOM VOI LUT Function, otherwise
    /// LINEAR).
    Manual { center: f64, width: f64 },
    /// /// The first valid one of the DICOM presets.
    DicomFirst,
    /// /// The position selected in the DICOM preset list.
    DicomPreset(usize),
    /// /// Modality min/max excluding padding.
    AutoMinMax,
}

/// /// Raw DICOM preset.
#[derive(Debug, Clone, PartialEq)]
pub struct DicomPreset {
    pub center: f64,
    pub width: f64,
    /// /// The description stays as `FreeText` (masked in Debug); the text is decoded explicitly
    /// only with `as_str()`.
    pub explanation: Option<FreeText>,
}

/// /// All WC/WW pairs (none is lost). If the tag is missing, inconsistent, or only a sequence is
/// present, an explicit error.
pub fn dicom_presets(display: &DisplayInfo) -> Result<Vec<DicomPreset>, RenderError> {
    if display.windows.is_empty() {
        return Err(if display.window_malformed {
            RenderError::MalformedWindowTags
        } else if display.voi_lut_sequence {
            RenderError::UnsupportedVoiLutSequence
        } else {
            RenderError::NoWindowAvailable
        });
    }
    Ok(display
        .windows
        .iter()
        .enumerate()
        .map(|(i, w)| DicomPreset {
            center: w.center,
            width: w.width,
            explanation: display.window_explanations.get(i).and_then(|e| e.clone()),
        })
        .collect())
}

/// /// The first VALID preset (for the given curve); invalid earlier ones are skipped, and if none
/// is valid, an error. An explicitly requested index (`DicomPreset(i)`) is NEVER skipped.
pub fn first_valid_preset(presets: &[DicomPreset], curve: Curve) -> Result<usize, RenderError> {
    presets
        .iter()
        .position(|p| WindowSpec::new(curve, p.center, p.width).is_ok())
        .ok_or(RenderError::InvalidWindow("no valid window preset"))
}

/// /// Default curve: VOI LUT Function (otherwise LINEAR). An unrecognized function is not silently
/// turned into LINEAR.
pub fn curve_of(display: &DisplayInfo) -> Result<Curve, RenderError> {
    match display.voi_lut_function {
        None | Some(VoiLutFunction::Linear) => Ok(Curve::Linear),
        Some(VoiLutFunction::LinearExact) => Ok(Curve::LinearExact),
        Some(VoiLutFunction::Sigmoid) => Ok(Curve::Sigmoid),
        Some(VoiLutFunction::Unknown) => Err(RenderError::UnsupportedVoiLutFunction),
    }
}
