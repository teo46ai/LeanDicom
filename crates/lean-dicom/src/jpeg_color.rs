//! Three-component JPEG Baseline (`1.2.840.10008.1.2.4.50`), compiled with the `jpeg-color` feature.
//! Independent of `jpeg-baseline`, which stands for the gray profile only.
//!
//! What the components mean. PS3.5 8.2.1: what the stream states explicitly (size, sampling) holds
//! over the data set; the color space is not part of the JPEG format and comes from Photometric
//! Interpretation. Sampling therefore follows the stream alone (PS3.3 C.7.6.3.1.2 calls
//! YBR_FULL_422 for a 4:2:0 stream inaccurate but harmless). The color space must not be
//! contradicted by a hint in the stream:
//!
//! | Data set | Accepted | Refused (`jpeg-renk-celiskisi`) |
//! |---|---|---|
//! | YBR_FULL_422, YBR_FULL | no hint, JFIF, Adobe transform 1 | Adobe transform 0 or 2, components named R G B |
//! | RGB | Adobe transform 0, or components named R G B; full size | JFIF, Adobe 1 or 2, no hint at all, subsampling |
//!
//! RGB without any hint is refused on purpose: such files often hold YCbCr, and either choice would
//! be a guess.
//!
//! YBR_FULL with this syntax is not in PS3.5 Table 8.2.1-1; it is accepted because it names the same
//! color space (a deviation in favor of existing files). An ICC profile in the stream is refused
//! like one in the data set.

use std::io::{Read, Seek};

use lean_jpeg_baseline::{ColorInfo, color_header, decode_color};

use crate::color::{ColorLayout, ColorSource, ybr_in_place};
use crate::error::{DicomError, LimitKind, Result};
use crate::frames::{self, FrameIndex};
use crate::jpeg_common::{HEADER_ALLOWANCE, map, without_padding};
use crate::limits::ReadLimits;
use crate::reader::DecodeControl;

pub(crate) fn bad(reason: &'static str) -> DicomError {
    DicomError::InvalidJpegBaseline(reason)
}

fn unsupported(reason: &'static str) -> DicomError {
    DicomError::UnsupportedColorProfile(reason)
}

/// Largest compressed frame that can be valid: 512 bytes per block (see `jpeg_baseline::budget`),
/// three full components, sizes rounded up to whole MCUs of 16 × 16.
fn cap(columns: u16, rows: u16, limits: &ReadLimits) -> u64 {
    let blocks = u64::from(columns.div_ceil(16)) * u64::from(rows.div_ceil(16)) * 4 * 3;
    (blocks * 512 + HEADER_ALLOWANCE).min(limits.compressed_cap())
}

/// Whether the components are Y Cb Cr (`true`) or R G B, or why neither is certain.
fn is_ybr(source: ColorSource, info: &ColorInfo) -> Result<bool> {
    let conflict = Err(unsupported("jpeg-renk-celiskisi"));
    let named_rgb = info.ids == *b"RGB";
    if info.icc {
        return Err(unsupported("icc-profili"));
    }
    if source == ColorSource::Rgb {
        let says_rgb = match info.adobe {
            Some(0) => true,
            Some(_) => false,
            None => named_rgb,
        };
        let full = info.sampling.iter().all(|s| *s == info.sampling[0]);
        return if says_rgb && !info.jfif && full {
            Ok(false)
        } else {
            conflict
        };
    }
    if named_rgb || !matches!(info.adobe, None | Some(1)) {
        return conflict;
    }
    Ok(true)
}

/// Decodes one frame to RGB. The second value is the number of compressed bytes read.
pub(crate) fn decode<R: Read + Seek>(
    source: &mut R,
    index: &FrameIndex,
    frame: u32,
    (columns, rows): (u16, u16),
    layout: ColorLayout,
    limits: &ReadLimits,
    control: &DecodeControl<'_>,
) -> Result<(Vec<u8>, u64)> {
    let gathered = frames::gather(
        source,
        index,
        frame,
        cap(columns, rows, limits),
        control,
        bad,
    )?;
    let map = |e| match map(e) {
        DicomError::UnsupportedJpegBaseline(r) => unsupported(r),
        e => e,
    };
    let stream = without_padding(&gathered.data)?;
    let info = color_header(stream, control.cancelled).map_err(map)?;
    let ybr = is_ybr(layout.source, &info)?;
    let n = usize::from(columns) * usize::from(rows) * 3;
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(n)
        .map_err(|_| DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            value: n as u64,
            max: limits.max_decoded_pixel_bytes,
        })?;
    out.resize(n, 0);
    decode_color(stream, columns, rows, &mut out, control.cancelled).map_err(map)?;
    if ybr {
        ybr_in_place(&mut out, control.cancelled)?;
    }
    Ok((out, gathered.data.len() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(ids: [u8; 3], jfif: bool, adobe: Option<u8>, h: u8) -> ColorInfo {
        ColorInfo {
            width: 8,
            height: 8,
            ids,
            sampling: [(h, 1), (1, 1), (1, 1)],
            jfif,
            adobe,
            icc: false,
        }
    }

    #[test]
    fn the_color_space_is_taken_only_without_a_contradiction() {
        let ycc = [1, 2, 3];
        for source in [ColorSource::YbrFull422, ColorSource::YbrFull] {
            for (i, want) in [
                (info(ycc, false, None, 2), Some(true)),
                (info(ycc, true, None, 2), Some(true)),
                (info(ycc, true, Some(1), 1), Some(true)),
                (info([0, 1, 2], false, None, 1), Some(true)),
                (info(ycc, false, Some(0), 1), None),
                (info(ycc, false, Some(2), 1), None),
                (info(*b"RGB", false, None, 1), None),
            ] {
                assert_eq!(is_ybr(source, &i).ok(), want, "{source:?} {i:?}");
            }
        }
        for (i, want) in [
            (info(*b"RGB", false, None, 1), Some(false)),
            (info(ycc, false, Some(0), 1), Some(false)),
            (info(ycc, false, None, 1), None),
            (info(ycc, true, None, 1), None),
            (info(ycc, true, Some(0), 1), None),
            (info(ycc, false, Some(1), 1), None),
            (info(*b"RGB", false, Some(1), 1), None),
            (info(*b"RGB", false, None, 2), None),
        ] {
            assert_eq!(is_ybr(ColorSource::Rgb, &i).ok(), want, "{i:?}");
        }
        let mut i = info(ycc, true, None, 1);
        i.icc = true;
        assert_eq!(
            is_ybr(ColorSource::YbrFull422, &i),
            Err(unsupported("icc-profili"))
        );
    }
}
