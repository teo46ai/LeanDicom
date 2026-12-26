//! //! Pixel padding. Classification is done in the STORED value domain and BEFORE rescale.

use lean_decode::DecodedFrame;
use lean_dicom::{PixelPadding, PixelState};

use crate::error::RenderError;

/// /// Presentation of padding pixels. Normal black pixels and padding are conceptually separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaddingPolicy {
    /// /// Always the lowest value (0) in the output, INDEPENDENT of inversion. Default.
    #[default]
    BackgroundBlack,
    /// /// Always the highest value in the output, INDEPENDENT of inversion.
    BackgroundWhite,
    /// /// The padding value goes through windowing like a normal pixel (including inversion) and
    /// is INCLUDED in the automatic window statistics.
    WindowAsPixel,
}

pub fn padding_of(frame: &DecodedFrame) -> Result<Option<PixelPadding>, RenderError> {
    Ok(frame.padding()?)
}

#[inline]
pub fn is_padding(p: &Option<PixelPadding>, stored: i32) -> bool {
    p.is_some_and(|p| p.classify(stored) == PixelState::Padding)
}
