//! JPEG Lossless SV1 (`1.2.840.10008.1.2.4.70`) and Process 14 (`1.2.840.10008.1.2.4.57`, predictor
//! 1–7) encapsulation layer. EXPERIMENTAL; compiled only with the `jpeg-lossless` feature. The
//! decoder is in the `lean-jpeg-ll` crate. This layer only validates the container structure,
//! collects the fragments into one compressed buffer, and converts the result into a `PixelBuffer`.
//! Source: PS3.5 2026e 8.2.1, A.4 and A.4.2.
//!
//! Container rules and fragment collection are in the `encapsulated` module (shared with `.50`;
//! behavior and failure reasons are unchanged). There is no repair and no partial output.

use std::io::{Read, Seek};

pub(crate) use lean_jpeg_ll::Syntax;
use lean_jpeg_ll::{Control, Error, Limits, Options, Params, Photometric, Pixels};

use crate::encapsulated::{Collected, collect};
use crate::error::{DicomError, LimitKind, Result};
use crate::limits::ReadLimits;
use crate::pixel::{PixelBuffer, PixelFormat};
use crate::reader::DecodeControl;

/// Header/segment allowance: for marker and table bytes.
const HEADER_ALLOWANCE: u64 = 1024 * 1024;

fn bad(reason: &'static str) -> DicomError {
    DicomError::InvalidJpegLossless(reason)
}

/// Ceiling for the compressed total: the worst valid stream per sample is a 31-bit code +
/// magnitude, at most 2× with `FF` stuffing (< 8 bytes), plus header allowance.
fn budget(pixels: u64, limits: &ReadLimits) -> u64 {
    pixels
        .saturating_mul(8)
        .saturating_add(HEADER_ALLOWANCE)
        .min(limits.max_file_bytes)
}

fn map(e: Error) -> DicomError {
    match e {
        Error::Corrupt(r) => DicomError::InvalidJpegLossless(r),
        Error::Unsupported(r) => DicomError::UnsupportedJpegLossless(r),
        Error::Cancelled => DicomError::Cancelled,
        Error::Buffer(_) => DicomError::InvalidJpegLossless("ornek-turu"),
        Error::Memory => DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            value: 0,
            max: 0,
        },
    }
}

/// Decodes the encapsulated Pixel Data (top level, undefined length, OB) from the same handle. The
/// second returned value is the number of bytes parsed from the Pixel Data header up to the
/// sequence delimiter. `syntax`: `.70` → `Sv1` (predictor 1 only), `.57` → `Process14` (predictor
/// 1–7); the container rules are the same.
pub(crate) fn decode_encapsulated<R: Read + Seek>(
    syntax: Syntax,
    source: &mut R,
    header_offset: u64,
    file: u64,
    format: &PixelFormat,
    limits: &ReadLimits,
    control: &DecodeControl<'_>,
) -> Result<(PixelBuffer, u64)> {
    let pixels = u64::from(format.rows()) * u64::from(format.columns());
    let cap = budget(pixels, limits);
    let Collected {
        data,
        guard,
        parsed,
    } = collect(source, header_offset, file, cap, limits, control, bad)?;
    let params = Params {
        syntax,
        rows: format.rows(),
        columns: format.columns(),
        samples_per_pixel: 1,
        photometric: if format.needs_inversion() {
            Photometric::Monochrome1
        } else {
            Photometric::Monochrome2
        },
        bits_allocated: u16::from(format.bits_allocated()),
        bits_stored: u16::from(format.bits_stored()),
        high_bit: u16::from(format.bits_stored()) - 1,
        signed: format.signed(),
    };
    let decoder_limits = Limits {
        max_side: limits.max_rows.max(limits.max_columns),
        max_pixels: limits.max_decoded_pixel_bytes / u64::from(format.bytes_per_sample()),
        max_compressed: usize::try_from(cap).map_err(|_| DicomError::ArithmeticOverflow)?,
    };
    let mut ctl = Control {
        cancel: Some(control.cancelled),
        hook: None,
    };
    let decoded = lean_jpeg_ll::decode(
        &data,
        &params,
        &decoder_limits,
        Options::default(),
        &mut ctl,
    )
    .map_err(map)?;
    drop(data);
    drop(guard);
    let out = match decoded {
        Pixels::U8(v) => PixelBuffer::U8(v),
        Pixels::I8(v) => PixelBuffer::I8(v),
        Pixels::U16(v) => PixelBuffer::U16(v),
        Pixels::I16(v) => PixelBuffer::I16(v),
    };
    Ok((out, parsed))
}
