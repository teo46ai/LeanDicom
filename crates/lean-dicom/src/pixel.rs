//! Pixel format, stored-value resolution, and decoded frame.
//!
//! Stored value = the value masked to the BitsStored field, sign-extended through BitsStored when
//! needed. The modality (physical) value is a separate concept (`calibration.rs`); no rescale is
//! applied here.

use crate::color::{ColorLayout, ColorSource};
use crate::error::{DicomError, LimitKind, PixelFormatIssue, Result};
use crate::limits::{ReadLimits, checked_payload_bytes};
use crate::metadata::{ImageDescriptor, Photometric};

/// Supported pixel format. Created only from validated values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    rows: u32,
    columns: u32,
    bits_allocated: u8,
    bits_stored: u8,
    signed: bool,
    photometric: Photometric,
    /// Color (3 samples, 8 bit) frame; `None` for monochrome. Gray operations do not accept a color
    /// frame.
    color: Option<ColorLayout>,
}

impl PixelFormat {
    /// Validates: Rows/Columns > 0 and within limits, SamplesPerPixel = 1, BitsAllocated 8|16, 0 <
    /// BitsStored <= BitsAllocated, HighBit = BitsStored-1, PixelRepresentation 0|1, Monochrome1|2.
    /// Old encodings (shifted HighBit) are not silently corrected; they are rejected.
    pub fn from_descriptor(d: &ImageDescriptor, limits: &ReadLimits) -> Result<Self> {
        use PixelFormatIssue as I;
        let bad = |i| Err(DicomError::UnsupportedPixelFormat(i));
        if d.rows == 0 || d.columns == 0 {
            return bad(I::ZeroDimension);
        }
        ReadLimits::check(
            LimitKind::Rows,
            u64::from(d.rows),
            u64::from(limits.max_rows),
        )?;
        ReadLimits::check(
            LimitKind::Columns,
            u64::from(d.columns),
            u64::from(limits.max_columns),
        )?;
        match d.photometric {
            Photometric::Monochrome1 | Photometric::Monochrome2 => {}
            _ => return bad(I::Photometric),
        }
        if d.samples_per_pixel != 1 {
            return bad(I::SamplesPerPixel(d.samples_per_pixel));
        }
        if d.bits_allocated != 8 && d.bits_allocated != 16 {
            return bad(I::BitsAllocated(d.bits_allocated));
        }
        if d.bits_stored == 0 {
            return bad(I::BitsStoredZero);
        }
        if d.bits_stored > d.bits_allocated {
            return bad(I::BitsStoredExceedsAllocated);
        }
        if d.high_bit != d.bits_stored - 1 {
            return bad(I::HighBit);
        }
        if d.pixel_representation > 1 {
            return bad(I::PixelRepresentation(d.pixel_representation));
        }
        Ok(Self {
            rows: u32::from(d.rows),
            columns: u32::from(d.columns),
            // Ranges were validated above (<= 16).
            bits_allocated: u8::try_from(d.bits_allocated)
                .map_err(|_| DicomError::ArithmeticOverflow)?,
            bits_stored: u8::try_from(d.bits_stored).map_err(|_| DicomError::ArithmeticOverflow)?,
            signed: d.pixel_representation == 1,
            photometric: d.photometric,
            color: None,
        })
    }

    /// Color format from the validated color layout (after `DicomMetadata::color_support`). 8-bit
    /// unsigned.
    pub fn color(
        rows: u16,
        columns: u16,
        layout: ColorLayout,
        limits: &ReadLimits,
    ) -> Result<Self> {
        if rows == 0 || columns == 0 {
            return Err(DicomError::UnsupportedPixelFormat(
                PixelFormatIssue::ZeroDimension,
            ));
        }
        ReadLimits::check(LimitKind::Rows, u64::from(rows), u64::from(limits.max_rows))?;
        ReadLimits::check(
            LimitKind::Columns,
            u64::from(columns),
            u64::from(limits.max_columns),
        )?;
        Ok(Self {
            rows: u32::from(rows),
            columns: u32::from(columns),
            bits_allocated: 8,
            bits_stored: 8,
            signed: false,
            photometric: match layout.source {
                ColorSource::Rgb => Photometric::Rgb,
                ColorSource::YbrFull => Photometric::YbrFull,
                ColorSource::YbrFull422 => Photometric::YbrFull422,
                ColorSource::YbrRct => Photometric::YbrRct,
                ColorSource::YbrIct => Photometric::YbrIct,
            },
            color: Some(layout),
        })
    }

    /// Is it a color frame? (gray window, VOI, HU, inversion and gray statistics do not apply).
    pub fn is_color(&self) -> bool {
        self.color.is_some()
    }
    pub fn color_layout(&self) -> Option<ColorLayout> {
        self.color
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }
    pub fn columns(&self) -> u32 {
        self.columns
    }
    pub fn bits_allocated(&self) -> u8 {
        self.bits_allocated
    }
    pub fn bits_stored(&self) -> u8 {
        self.bits_stored
    }
    pub fn signed(&self) -> bool {
        self.signed
    }
    /// MONOCHROME1: raw values are not inverted; the display layer inverts them.
    pub fn needs_inversion(&self) -> bool {
        self.photometric == Photometric::Monochrome1
    }
    pub fn bytes_per_sample(&self) -> u8 {
        self.bits_allocated / 8
    }

    /// Raw byte count of a frame in the file (excluding even-length padding), with overflow checks.
    /// Color: RGB/YBR_FULL × 3, YBR_FULL_422 × 2.
    pub fn frame_bytes(&self) -> Result<u64> {
        let samples = self.color.map_or(1, |c| c.raw_bytes_per_pixel());
        checked_payload_bytes(self.rows, self.columns, 1, samples, self.bytes_per_sample())
    }

    /// Byte count of the decoded frame in memory: same as raw for monochrome; Rows × Columns × 3
    /// for color.
    pub fn decoded_bytes(&self) -> Result<u64> {
        let samples = if self.color.is_some() { 3 } else { 1 };
        checked_payload_bytes(self.rows, self.columns, 1, samples, self.bytes_per_sample())
    }

    /// Stored value range (inclusive).
    pub fn stored_range(&self) -> (i32, i32) {
        let bs = u32::from(self.bits_stored);
        if self.signed {
            (-(1i32 << (bs - 1)), (1i32 << (bs - 1)) - 1)
        } else {
            (0, ((1i64 << bs) - 1) as i32)
        }
    }
}

/// Extracts the stored value from the raw value (BitsAllocated width): first masks to the low
/// `bits_stored` bits, and if signed, sign-extends from that width. `bits_stored` 1..=16. At 16
/// there is no shift overflow.
pub fn stored_value(raw: u16, bits_stored: u8, signed: bool) -> i32 {
    debug_assert!((1..=16).contains(&bits_stored));
    let bs = u32::from(bits_stored.clamp(1, 16));
    let mask = (1u32 << bs) - 1;
    let v = u32::from(raw) & mask;
    if signed && v & (1 << (bs - 1)) != 0 {
        v as i32 - (1i32 << bs)
    } else {
        v as i32
    }
}

/// Compact decoded pixel buffer: the source width is kept; values are stored values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PixelBuffer {
    U8(Vec<u8>),
    I8(Vec<i8>),
    U16(Vec<u16>),
    I16(Vec<i16>),
    /// Color: 3 bytes RGB per pixel (conversion applied, clipped to 0–255). `len` is the pixel
    /// count.
    Rgb8(Vec<u8>),
}

impl PixelBuffer {
    /// Pixel count.
    pub fn len(&self) -> usize {
        match self {
            Self::U8(v) => v.len(),
            Self::Rgb8(v) => v.len() / 3,
            Self::I8(v) => v.len(),
            Self::U16(v) => v.len(),
            Self::I16(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Bytes the buffer occupies in memory.
    pub fn byte_len(&self) -> usize {
        match self {
            Self::U8(v) => v.len(),
            Self::I8(v) => v.len(),
            Self::U16(v) => v.len() * 2,
            Self::I16(v) => v.len() * 2,
            Self::Rgb8(v) => v.len(),
        }
    }
    /// Stored value at the index; `None` if out of bounds or color (no single gray value).
    pub fn get(&self, i: usize) -> Option<i32> {
        match self {
            Self::U8(v) => v.get(i).map(|&x| i32::from(x)),
            Self::I8(v) => v.get(i).map(|&x| i32::from(x)),
            Self::U16(v) => v.get(i).map(|&x| i32::from(x)),
            Self::I16(v) => v.get(i).map(|&x| i32::from(x)),
            Self::Rgb8(_) => None,
        }
    }
}

/// Decoded single frame: stored values (modality transform NOT APPLIED).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub format: PixelFormat,
    pub pixels: PixelBuffer,
}
