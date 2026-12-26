//! What the gray and the color layer over `lean-jpeg-baseline` share.

use lean_jpeg_baseline::Reject;

use crate::error::{DicomError, LimitKind, Result};

/// Header/segment allowance: for tables, APPn/COM and marker bytes.
pub(crate) const HEADER_ALLOWANCE: u64 = 1024 * 1024;

pub(crate) fn map(e: Reject) -> DicomError {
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

/// At most one DICOM padding byte after EOI (only at the end of the combined stream).
pub(crate) fn without_padding(data: &[u8]) -> Result<&[u8]> {
    match data {
        [rest @ .., 0xFF, 0xD9, 0] => Ok(&data[..rest.len() + 2]),
        [.., 0xFF, 0xD9, b] if *b != 0 && data.len().is_multiple_of(2) => {
            Err(DicomError::UnsupportedJpegBaseline("dolgu-bayti"))
        }
        _ => Ok(data),
    }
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
