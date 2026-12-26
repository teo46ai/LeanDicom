//! JPEG Baseline (`1.2.840.10008.1.2.4.50`) encapsulation layer. EXPERIMENTAL; compiled only with
//! the `jpeg-baseline` feature (independent of `jpeg-lossless`). The decoder is in the
//! `lean-jpeg-baseline` crate. This layer checks the DICOM metadata against the narrow profile,
//! collects the fragments into one buffer with the shared `encapsulated` layer, and decodes them
//! into the caller's bytes in one pass.
//!
//! Profile: single frame, SamplesPerPixel 1, MONOCHROME1/2, BitsAllocated 8, BitsStored 8, HighBit
//! 7, PixelRepresentation 0; in the stream SOF0, one component, 1×1, one sequential Huffman scan,
//! no restart. The stream size is compared with the DICOM `Columns`/`Rows` before entropy decoding.
//! The output is raw gray codes. MONOCHROME1 inversion, calibration and the W/L display chain are
//! applied later.
//!
//! Trailing padding: DICOM fragments have even length. After the stream ends with EOI, at most ONE
//! `00` byte counts as DICOM padding and is removed only at the very end of the combined stream
//! (same rule as `.70`; a single non-zero byte `dolgu-bayti` is not supported). Bytes at the end of
//! the intermediate fragments are not touched. Entropy-coded `FF 00`, the trailing 1 bits and the
//! EOI check are in the decoder.

use std::io::{Read, Seek};

use lean_jpeg_baseline::Reject;

use crate::encapsulated::{Collected, collect};
use crate::error::{DicomError, LimitKind, Result};
use crate::limits::ReadLimits;
use crate::pixel::{PixelBuffer, PixelFormat};
use crate::reader::DecodeControl;

/// Header/segment allowance: for tables, APPn/COM and marker bytes.
const HEADER_ALLOWANCE: u64 = 1024 * 1024;

fn bad(reason: &'static str) -> DicomError {
    DicomError::InvalidJpegBaseline(reason)
}

/// Ceiling for the compressed total. Worst valid entropy per block: DC 16-bit code + 11-bit
/// magnitude, 63 AC × (16 + 10) bits ≈ 1665 bits ≈ 209 bytes; with `FF 00` stuffing at most 2× (<
/// 512 bytes = 64 samples × 8). Edge blocks are counted including padding. Plus header allowance.
fn budget(columns: u32, rows: u32, limits: &ReadLimits) -> u64 {
    let blocks = u64::from(columns.div_ceil(8)) * u64::from(rows.div_ceil(8));
    blocks
        .saturating_mul(64 * 8)
        .saturating_add(HEADER_ALLOWANCE)
        .min(limits.max_file_bytes)
}

fn map(e: Reject) -> DicomError {
    match e {
        Reject::Corrupt(r) => DicomError::InvalidJpegBaseline(r),
        Reject::Unsupported(r) => DicomError::UnsupportedJpegBaseline(r),
        Reject::Cancelled => DicomError::Cancelled,
        Reject::Limit(r) => DicomError::ResourceLimitExceeded {
            limit: if r == "sikistirilmis-tavan" {
                LimitKind::CompressedPixelBytes
            } else {
                LimitKind::DecodedPixelBytes
            },
            value: 0,
            max: 0,
        },
    }
}

/// Checks that the DICOM metadata matches the narrow profile (out of scope →
/// `UnsupportedJpegBaseline`).
pub(crate) fn check_format(format: &PixelFormat) -> Result<()> {
    if format.bits_allocated() != 8 || format.bits_stored() != 8 {
        return Err(DicomError::UnsupportedJpegBaseline("8-bit-disi"));
    }
    if format.signed() {
        return Err(DicomError::UnsupportedJpegBaseline("isaretli"));
    }
    Ok(())
}

/// At most one DICOM padding byte after EOI (only at the end of the combined stream).
fn without_padding(data: &[u8]) -> Result<&[u8]> {
    match data {
        [rest @ .., 0xFF, 0xD9, 0] => Ok(&data[..rest.len() + 2]),
        [.., 0xFF, 0xD9, b] if *b != 0 && data.len().is_multiple_of(2) => {
            Err(DicomError::UnsupportedJpegBaseline("dolgu-bayti"))
        }
        _ => Ok(data),
    }
}

/// Decodes the encapsulated Pixel Data. The second returned value is the number of bytes parsed
/// from the Pixel Data header up to the sequence delimiter. On error or cancellation, no pixels are
/// returned.
pub(crate) fn decode_encapsulated<R: Read + Seek>(
    source: &mut R,
    header_offset: u64,
    file: u64,
    format: &PixelFormat,
    limits: &ReadLimits,
    control: &DecodeControl<'_>,
) -> Result<(PixelBuffer, u64)> {
    check_format(format)?;
    let columns = u16::try_from(format.columns()).map_err(|_| DicomError::ArithmeticOverflow)?;
    let rows = u16::try_from(format.rows()).map_err(|_| DicomError::ArithmeticOverflow)?;
    let cap = budget(format.columns(), format.rows(), limits);
    let Collected {
        data,
        guard,
        parsed,
    } = collect(source, header_offset, file, cap, limits, control, bad)?;
    let stream = without_padding(&data)?;
    // Output: the engine's `DecodedFrame` reservation covers this buffer (it is taken by the caller
    // before allocation).
    let n = usize::from(columns) * usize::from(rows);
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(n)
        .map_err(|_| DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            value: n as u64,
            max: limits.max_decoded_pixel_bytes,
        })?;
    out.resize(n, 0);
    lean_jpeg_baseline::decode_frame(stream, columns, rows, &mut out, control.cancelled)
        .map_err(map)?;
    drop(data);
    drop(guard);
    Ok((PixelBuffer::U8(out), parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_trailing_zero_after_eoi_is_dicom_padding() {
        assert_eq!(
            without_padding(&[1, 0xFF, 0xD9, 0]).unwrap(),
            &[1, 0xFF, 0xD9]
        );
        assert_eq!(without_padding(&[0xFF, 0xD9]).unwrap(), &[0xFF, 0xD9]);
        // The second zero byte goes to the decoder, where it becomes `eoi-sonrasi`; it is not
        // trimmed here.
        assert_eq!(
            without_padding(&[0xFF, 0xD9, 0, 0]).unwrap(),
            &[0xFF, 0xD9, 0, 0]
        );
        assert_eq!(
            without_padding(&[1, 0xFF, 0xD9, 7]),
            Err(DicomError::UnsupportedJpegBaseline("dolgu-bayti"))
        );
        // Data that ends with zero within the entropy stream (not EOI) is not trimmed.
        assert_eq!(without_padding(&[0xFF, 0x00]).unwrap(), &[0xFF, 0x00]);
    }
}
