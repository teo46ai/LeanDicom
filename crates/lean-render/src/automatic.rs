//! //! Automatic window: valid modality min/max, excluding padding. Deterministic; no histogram or
//! percentile.
//!
//! For LINEAR (w = hi - lo + 1, c = (lo + hi + 1) / 2): `lo` → 0, `hi` → 1 (including the half-unit
//! difference). For LINEAR_EXACT (w = hi - lo, c = (lo + hi) / 2). SIGMOID is asymptotic; the same
//! c/w is used and the ends never reach exactly 0/1 (docs/CPU_RENDERER.md). Constant image (lo ==
//! hi): LINEAR_EXACT, c = lo, w = 1 → all valid pixels MID GRAY (y = 0.5). All padding (no valid
//! pixels): fixed policy LINEAR_EXACT c = 0, w = 1; the pixels are already padding.

use lean_decode::{DecodedFrame, FramePixels};
use lean_dicom::PixelPadding;
use lean_pixel::Curve;

use crate::calibration::CalibrationPlan;
use crate::cancellation::RenderCancellation;
use crate::error::RenderError;
use crate::padding::is_padding;
use crate::window::WindowSpec;

/// /// Type-independent dispatch to walk the pixel buffer over its elements (as i32).
macro_rules! with_pixels {
    ($px:expr, $s:ident => $body:expr) => {
        match $px {
            FramePixels::U8(b) => {
                let $s = b.as_slice();
                $body
            }
            FramePixels::I8(b) => {
                let $s = b.as_slice();
                $body
            }
            FramePixels::U16(b) => {
                let $s = b.as_slice();
                $body
            }
            FramePixels::I16(b) => {
                let $s = b.as_slice();
                $body
            }
            // A color frame in gray does not enter this path.
            FramePixels::Rgb8(_) => return Err(RenderError::ColorFrame),
        }
    };
}
pub(crate) use with_pixels;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameStats {
    /// /// Stored min/max value of the counted pixels (excluding or including padding); `None` if
    /// there are none.
    pub min_max: Option<(i32, i32)>,
    pub counted: u64,
    pub padding_pixels: u64,
}

pub fn scan_stats(
    frame: &DecodedFrame,
    padding: Option<PixelPadding>,
    include_padding: bool,
    cancel: &RenderCancellation,
) -> Result<FrameStats, RenderError> {
    let cols = frame.columns().max(1) as usize;
    let block = (65_536 / cols).max(1) * cols;
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    let (mut counted, mut pads) = (0u64, 0u64);
    with_pixels!(&frame.pixels(), s => {
        for chunk in s.chunks(block) {
            if cancel.is_cancelled() {
                return Err(RenderError::Cancelled);
            }
            for &v in chunk {
                let v = i32::from(v);
                if is_padding(&padding, v) {
                    pads += 1;
                    if !include_padding {
                        continue;
                    }
                }
                lo = lo.min(v);
                hi = hi.max(v);
                counted += 1;
            }
        }
    });
    Ok(FrameStats {
        min_max: (counted > 0).then_some((lo, hi)),
        counted,
        padding_pixels: pads,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoWindow {
    pub spec: WindowSpec,
    pub constant: bool,
    pub all_padding: bool,
}

pub fn auto_window(
    stats: &FrameStats,
    calibration: &CalibrationPlan,
    curve: Curve,
) -> Result<AutoWindow, RenderError> {
    let fixed = |c: f64, constant: bool, all_padding: bool| -> Result<AutoWindow, RenderError> {
        Ok(AutoWindow {
            spec: WindowSpec::new(Curve::LinearExact, c, 1.0)?,
            constant,
            all_padding,
        })
    };
    let Some((smin, smax)) = stats.min_max else {
        return fixed(0.0, false, true);
    };
    // With a negative slope the order reverses: sort the modality ends.
    let (a, b) = (calibration.modality(smin), calibration.modality(smax));
    let (lo, hi) = (a.min(b), a.max(b));
    if !(hi - lo).is_finite() {
        return Err(RenderError::InvalidWindow("modality range overflows f64"));
    }
    if hi == lo {
        return fixed(lo, true, false);
    }
    let spec = match curve {
        Curve::Linear => WindowSpec::new(Curve::Linear, (lo + hi + 1.0) / 2.0, hi - lo + 1.0)?,
        c => WindowSpec::new(c, (lo + hi) / 2.0, hi - lo)?,
    };
    Ok(AutoWindow {
        spec,
        constant: false,
        all_padding: false,
    })
}
