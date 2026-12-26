//! Transfer representation and checked byte calculations.
use lean_decode::FramePixels;

use crate::GpuError;

/// Lossless integer texture format: the stored value itself (signed values arrive sign-extended).
///
/// Contract: the shader reads integer `v` with `textureLoad`; the CPU LUT index is `v - stored_lo`
/// (`stored_lo = -2^(BitsStored-1)` for signed, `0` for unsigned). 12 BitsStored fits in a 16-bit
/// texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransferFormat {
    R8Uint,
    R8Sint,
    R16Uint,
    R16Sint,
}

impl TransferFormat {
    pub const ALL: [Self; 4] = [Self::R8Uint, Self::R8Sint, Self::R16Uint, Self::R16Sint];

    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::R8Uint | Self::R8Sint => 1,
            Self::R16Uint | Self::R16Sint => 2,
        }
    }
}

/// Borrowed view of the stored pixels.
#[derive(Debug, Clone, Copy)]
pub enum PixelView<'a> {
    U8(&'a [u8]),
    I8(&'a [i8]),
    U16(&'a [u16]),
    I16(&'a [i16]),
}

/// Gray (windowed) processing of a color frame does not enter the GPU path; typed refusal.
impl<'a> TryFrom<&'a FramePixels> for PixelView<'a> {
    type Error = GpuError;
    fn try_from(p: &'a FramePixels) -> Result<Self, GpuError> {
        Ok(match p {
            FramePixels::U8(b) => Self::U8(b.as_slice()),
            FramePixels::I8(b) => Self::I8(b.as_slice()),
            FramePixels::U16(b) => Self::U16(b.as_slice()),
            FramePixels::I16(b) => Self::I16(b.as_slice()),
            FramePixels::Rgb8(_) => {
                return Err(GpuError::UnsupportedFormat(
                    "Color frame is not processed on the gray GPU path.".into(),
                ));
            }
        })
    }
}

impl PixelView<'_> {
    pub fn len(&self) -> usize {
        match self {
            Self::U8(s) => s.len(),
            Self::I8(s) => s.len(),
            Self::U16(s) => s.len(),
            Self::I16(s) => s.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn format(&self) -> TransferFormat {
        match self {
            Self::U8(_) => TransferFormat::R8Uint,
            Self::I8(_) => TransferFormat::R8Sint,
            Self::U16(_) => TransferFormat::R16Uint,
            Self::I16(_) => TransferFormat::R16Sint,
        }
    }

    /// Whether the length and type match the layout (no per-pixel work).
    pub fn matches(&self, l: &Layout) -> bool {
        self.format() == l.format && self.len() as u64 == l.pixel_count()
    }

    /// Writes the pixels in `[start, start+n)` to bytes in little-endian order. The caller has
    /// verified them with `matches`.
    #[cfg(feature = "gpu")]
    pub(crate) fn write_le(&self, start: usize, out: &mut [u8]) {
        match self {
            Self::U8(s) => out.copy_from_slice(&s[start..start + out.len()]),
            Self::I8(s) => {
                for (o, v) in out.iter_mut().zip(&s[start..]) {
                    *o = v.to_le_bytes()[0];
                }
            }
            Self::U16(s) => {
                for (o, v) in out.as_chunks_mut::<2>().0.iter_mut().zip(&s[start..]) {
                    *o = v.to_le_bytes();
                }
            }
            Self::I16(s) => {
                for (o, v) in out.as_chunks_mut::<2>().0.iter_mut().zip(&s[start..]) {
                    *o = v.to_le_bytes();
                }
            }
        }
    }
}

/// Row alignment (WebGPU `COPY_BYTES_PER_ROW_ALIGNMENT`).
pub const ROW_ALIGNMENT: u64 = 256;

/// A frame's transfer layout. `padded_row` exists only in the buffers; the padding bytes are NOT
/// pixels. Only `Layout::new` builds it; the fields cannot be changed from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    width: u32,
    height: u32,
    format: TransferFormat,
    row_bytes: u64,
    padded_row: u64,
    texture_bytes: u64,
    buffer_bytes: u64,
}

impl Layout {
    pub fn new(width: u32, height: u32, format: TransferFormat) -> Result<Self, GpuError> {
        if width == 0 || height == 0 {
            return Err(GpuError::Mismatch);
        }
        let row_bytes = u64::from(width)
            .checked_mul(u64::from(format.bytes_per_pixel()))
            .ok_or(GpuError::Overflow)?;
        let padded_row = row_bytes
            .checked_next_multiple_of(ROW_ALIGNMENT)
            .ok_or(GpuError::Overflow)?;
        let h = u64::from(height);
        Ok(Self {
            width,
            height,
            format,
            row_bytes,
            padded_row,
            texture_bytes: row_bytes.checked_mul(h).ok_or(GpuError::Overflow)?,
            buffer_bytes: padded_row.checked_mul(h).ok_or(GpuError::Overflow)?,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn format(&self) -> TransferFormat {
        self.format
    }
    pub fn row_bytes(&self) -> u64 {
        self.row_bytes
    }
    /// A row rounded up to 256; the padding bytes are not pixels.
    pub fn padded_row(&self) -> u64 {
        self.padded_row
    }
    /// Logical texture byte (not the driver's physical usage).
    pub fn texture_bytes(&self) -> u64 {
        self.texture_bytes
    }
    /// Each of the upload (staging) and readback buffers.
    pub fn buffer_bytes(&self) -> u64 {
        self.buffer_bytes
    }

    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}
