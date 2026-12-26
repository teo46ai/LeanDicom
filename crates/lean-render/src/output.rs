//! //! Output formats, target buffers, and quantization (the ONLY rounding point).

use lean_resources::{ResourceClass, ResourceManager, ResourcePriority, TrackedBuffer};
use std::sync::Arc;

use crate::error::RenderError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputFormat {
    Gray8,
    Gray16,
}

impl OutputFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::Gray16 => 2,
        }
    }
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Gray8 => 8,
            Self::Gray16 => 16,
        }
    }
}

/// /// Normalized gray (0..=1) → 16-bit level. TRUNCATION TOWARD ZERO (same as C++ `WindowLut`);
/// the difference from the C++ `Mpr::window` (`lround`), which rounds to nearest, is documented in
/// docs/RENDER_PARITY.md.
#[inline]
pub fn quantize16(y: f64) -> u16 {
    (y * 65535.0) as u16
}

/// /// 16-bit level → 8 bit: `>> 8` (same as the Qt Grayscale16→Grayscale8 conversion; 0→0,
/// 65535→255).
#[inline]
pub const fn level16_to_8(v: u16) -> u8 {
    (v >> 8) as u8
}

/// /// Render target into the caller's buffer.
#[derive(Debug)]
pub enum RenderTarget<'a> {
    Gray8(&'a mut [u8]),
    Gray16(&'a mut [u16]),
}

impl RenderTarget<'_> {
    pub fn format(&self) -> OutputFormat {
        match self {
            Self::Gray8(_) => OutputFormat::Gray8,
            Self::Gray16(_) => OutputFormat::Gray16,
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Gray8(b) => b.len(),
            Self::Gray16(b) => b.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// /// Output buffer with source tracking.
#[derive(Debug)]
pub enum RenderedPixels {
    Gray8(TrackedBuffer<u8>),
    Gray16(TrackedBuffer<u16>),
}

#[derive(Debug)]
pub struct RenderedFrame {
    pub rows: u32,
    pub columns: u32,
    pub pixels: RenderedPixels,
}

impl RenderedFrame {
    /// /// Element count.
    pub fn pixel_len(&self) -> usize {
        match &self.pixels {
            RenderedPixels::Gray8(b) => b.len(),
            RenderedPixels::Gray16(b) => b.len(),
        }
    }
    pub fn format(&self) -> OutputFormat {
        match self.pixels {
            RenderedPixels::Gray8(_) => OutputFormat::Gray8,
            RenderedPixels::Gray16(_) => OutputFormat::Gray16,
        }
    }
    pub fn as_gray8(&self) -> Option<&[u8]> {
        match &self.pixels {
            RenderedPixels::Gray8(b) => Some(b.as_slice()),
            _ => None,
        }
    }
    pub fn as_gray16(&self) -> Option<&[u16]> {
        match &self.pixels {
            RenderedPixels::Gray16(b) => Some(b.as_slice()),
            _ => None,
        }
    }
}

/// /// `rows * columns` without overflow.
pub fn pixel_count(rows: u32, columns: u32) -> Result<usize, RenderError> {
    usize::try_from(u64::from(rows) * u64::from(columns)).map_err(|_| RenderError::SizeOverflow)
}

pub(crate) fn alloc_output(
    manager: &Arc<ResourceManager>,
    priority: ResourcePriority,
    format: OutputFormat,
    len: usize,
    rows: u32,
    columns: u32,
) -> Result<RenderedFrame, RenderError> {
    let class = ResourceClass::RenderedFrame;
    let pixels = match format {
        OutputFormat::Gray8 => RenderedPixels::Gray8(TrackedBuffer::new_filled(
            manager, class, priority, len, 0u8,
        )?),
        OutputFormat::Gray16 => RenderedPixels::Gray16(TrackedBuffer::new_filled(
            manager, class, priority, len, 0u16,
        )?),
    };
    Ok(RenderedFrame {
        rows,
        columns,
        pixels,
    })
}
