//! JPEG-LS (`1.2.840.10008.1.2.4.80`, `.81`; feature `jpeg-ls`) and JPEG 2000 Part 1 (`.90`, `.91`;
//! feature `jpeg-2000`): from the joined fragments of one frame to stored values or RGB.
//!
//! PS3.5 8.2.3 and 8.2.4: what the stream states holds for decoding. It is compared with the data
//! set before anything is allocated, and a difference that would change the meaning of a value is
//! refused, not repaired:
//!
//! - Rows, Columns and the number of components must be equal.
//! - The precision may differ from Bits Stored as long as every value fits into the stored range.
//! - JPEG-LS knows no sign: with Pixel Representation 1 the codes are two's complement of Bits
//!   Stored, or of Bits Allocated if the stream has that precision. Near-lossless coding of such
//!   codes can turn the largest value into the smallest one, so it is refused (`isaretli-near`).
//! - The sign of a JPEG 2000 stream must be the one of the data set.
//! - `.80` must state NEAR = 0 and `.90` the reversible wavelet. `.81` and `.91` count as lossy
//!   whatever the stream says: a reversible stream may have been cut short by its encoder.
//!
//! Color, 8 bit. The decoder undoes the component transformation of JPEG 2000 (RCT, ICT); it is
//! never applied a second time:
//!
//! | Photometric Interpretation | JPEG-LS | JPEG 2000 without transformation | with transformation |
//! |---|---|---|---|
//! | RGB | RGB | RGB | RGB (beyond the standard, but certain) |
//! | YBR_FULL | converted | converted | refused |
//! | YBR_RCT, YBR_ICT | refused | refused | RGB |

use std::io::{Read, Seek};

use crate::color::{ColorSource, ybr_in_place};
use crate::error::{DicomError, LimitKind, Result};
use crate::frames::{self, FrameIndex, Start};
use crate::limits::ReadLimits;
use crate::pixel::{PixelBuffer, PixelFormat, stored_value};
use crate::reader::DecodeControl;
use crate::transfer_syntax::PixelCodec;

/// For tables, comments and markers.
const HEADER_ALLOWANCE: u64 = 1024 * 1024;

pub(crate) fn bad(reason: &'static str) -> DicomError {
    DicomError::InvalidCodestream(reason)
}

fn unsupported(reason: &'static str) -> DicomError {
    DicomError::UnsupportedCodestream(reason)
}

/// How a frame starts, for data without an offset table.
pub(crate) fn start(codec: PixelCodec) -> Start {
    match codec {
        PixelCodec::Jpeg2000Lossless | PixelCodec::Jpeg2000 => Start::Soc,
        _ => Start::Soi,
    }
}

/// What a stream says, independent of its kind.
struct Stated {
    size: (u32, u32),
    components: u8,
    precision: u8,
    /// Only JPEG 2000 states a sign.
    signed: Option<bool>,
    transformed: bool,
    /// Working memory of the decoder and the values it writes.
    scratch: u64,
}

fn vec_of<T: Copy + Default>(n: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            value: (n as u64).saturating_mul(size_of::<T>() as u64),
            max: 0,
        })?;
    v.resize(n, T::default());
    Ok(v)
}

/// At most one zero byte of padding behind the last marker (PS3.5 A.4).
fn without_padding(data: &[u8]) -> &[u8] {
    match data {
        [rest @ .., 0xFF, 0xD9, 0] => &data[..rest.len() + 2],
        _ => data,
    }
}

#[cfg(feature = "jpeg-ls")]
fn reject_ls(e: lean_jpeg_ls::Reject) -> DicomError {
    use lean_jpeg_ls::Reject as R;
    match e {
        R::Corrupt(r) => bad(r),
        R::Unsupported(r) => unsupported(r),
        R::Cancelled => DicomError::Cancelled,
        R::Memory => DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            value: 0,
            max: 0,
        },
    }
}

#[cfg(feature = "jpeg-2000")]
fn reject_2000(e: lean_jpeg2000::Reject) -> DicomError {
    use lean_jpeg2000::Reject as R;
    match e {
        R::Corrupt(r) => bad(r),
        R::Unsupported(r) => unsupported(r),
        R::Cancelled => DicomError::Cancelled,
    }
}

fn stated(codec: PixelCodec, data: &[u8]) -> Result<Stated> {
    match codec {
        #[cfg(feature = "jpeg-ls")]
        PixelCodec::JpegLsLossless | PixelCodec::JpegLsNear => {
            let i = lean_jpeg_ls::info(data).map_err(reject_ls)?;
            if codec == PixelCodec::JpegLsLossless && i.near != 0 {
                return Err(bad("near-kayipsiz-uid"));
            }
            Ok(Stated {
                size: (i.width, i.height),
                components: i.components,
                precision: i.precision,
                signed: None,
                transformed: false,
                scratch: lean_jpeg_ls::scratch_bytes(i.width, i.components),
            })
        }
        #[cfg(feature = "jpeg-2000")]
        PixelCodec::Jpeg2000Lossless | PixelCodec::Jpeg2000 => {
            let i = lean_jpeg2000::info(data).map_err(reject_2000)?;
            if codec == PixelCodec::Jpeg2000Lossless && !i.reversible {
                return Err(bad("kayipli-kayipsiz-uid"));
            }
            Ok(Stated {
                size: (i.width, i.height),
                components: i.components,
                precision: i.precision,
                signed: Some(i.signed),
                transformed: i.transformed,
                scratch: i.scratch,
            })
        }
        _ => Err(bad("codec")),
    }
}

/// The values of the stream, interleaved, each given to `put` with its position. `near` is the
/// largest NEAR of all scans.
fn values(
    codec: PixelCodec,
    data: &[u8],
    n: usize,
    control: &DecodeControl<'_>,
    put: &mut dyn FnMut(usize, i32) -> Result<()>,
) -> Result<()> {
    match codec {
        #[cfg(feature = "jpeg-ls")]
        PixelCodec::JpegLsLossless | PixelCodec::JpegLsNear => {
            let mut codes: Vec<u16> = vec_of(n)?;
            let i = lean_jpeg_ls::decode(data, &mut codes, control.cancelled).map_err(reject_ls)?;
            if codec == PixelCodec::JpegLsLossless && i.near != 0 {
                return Err(bad("near-kayipsiz-uid"));
            }
            codes
                .iter()
                .enumerate()
                .try_for_each(|(i, v)| put(i, i32::from(*v)))
        }
        #[cfg(feature = "jpeg-2000")]
        PixelCodec::Jpeg2000Lossless | PixelCodec::Jpeg2000 => {
            let mut out: Vec<i32> = vec_of(n)?;
            lean_jpeg2000::decode(data, &mut out, control.cancelled).map_err(reject_2000)?;
            out.iter().enumerate().try_for_each(|(i, v)| put(i, *v))
        }
        _ => {
            let _ = (data, n, control, put);
            Err(bad("codec"))
        }
    }
}

/// One frame and what its stream says, checked against the data set.
struct Frame<'a> {
    gathered: frames::Gathered<'a>,
    stated: Stated,
    samples: usize,
}

fn open<'a, R: Read + Seek>(
    source: &mut R,
    (index, frame): (&FrameIndex, u32),
    codec: PixelCodec,
    (size, components): ((u32, u32), u8),
    limits: &ReadLimits,
    control: &DecodeControl<'a>,
) -> Result<Frame<'a>> {
    let samples = u64::from(size.0) * u64::from(size.1) * u64::from(components);
    // No code spends more than 32 bits on a sample of at most 16 bits in the long run.
    let cap = (samples * 4 + HEADER_ALLOWANCE).min(limits.compressed_cap());
    let gathered = frames::gather(source, index, frame, cap, control, bad)?;
    let stated = stated(codec, without_padding(&gathered.data))?;
    if stated.size != size {
        return Err(bad("boyut"));
    }
    if stated.components != components {
        return Err(bad("bilesen-sayisi"));
    }
    Ok(Frame {
        gathered,
        stated,
        samples: usize::try_from(samples).map_err(|_| DicomError::ArithmeticOverflow)?,
    })
}

/// A gray frame as stored values. The second value is the number of compressed bytes read.
pub(crate) fn decode_gray<R: Read + Seek>(
    source: &mut R,
    at: (&FrameIndex, u32),
    codec: PixelCodec,
    format: &PixelFormat,
    limits: &ReadLimits,
    control: &DecodeControl<'_>,
) -> Result<(PixelBuffer, u64)> {
    let size = (format.columns(), format.rows());
    let f = open(source, at, codec, (size, 1), limits, control)?;
    let (stored, allocated) = (format.bits_stored(), format.bits_allocated());
    let precision = f.stated.precision;
    // Width of the two's complement code that still has to be turned into a value.
    let code = match f.stated.signed {
        Some(s) if s != format.signed() => return Err(unsupported("isaret-celiskisi")),
        None if format.signed() => {
            if codec == PixelCodec::JpegLsNear {
                return Err(unsupported("isaretli-near"));
            }
            if precision != stored && precision != allocated {
                return Err(unsupported("isaretli-hassasiyet"));
            }
            Some(precision)
        }
        _ => None,
    };
    let _room = (control.scratch)(f.stated.scratch + f.samples as u64 * 4)?;
    let (low, high) = format.stored_range();
    let data = without_padding(&f.gathered.data);
    macro_rules! fill {
        ($kind:ident, $t:ty) => {{
            let mut out: Vec<$t> = vec_of(f.samples)?;
            values(codec, data, f.samples, control, &mut |i, v| {
                let v = code.map_or(v, |bits| stored_value(v as u16, bits, true));
                if v < low || v > high {
                    return Err(bad("deger-araligi"));
                }
                out[i] = v as $t;
                Ok(())
            })?;
            PixelBuffer::$kind(out)
        }};
    }
    let pixels = match (allocated, format.signed()) {
        (8, false) => fill!(U8, u8),
        (8, true) => fill!(I8, i8),
        (_, false) => fill!(U16, u16),
        (_, true) => fill!(I16, i16),
    };
    Ok((pixels, f.gathered.data.len() as u64))
}

/// A color frame as RGB. The second value is the number of compressed bytes read.
pub(crate) fn decode_color<R: Read + Seek>(
    source: &mut R,
    at: (&FrameIndex, u32),
    codec: PixelCodec,
    (size, photometric): ((u32, u32), ColorSource),
    limits: &ReadLimits,
    control: &DecodeControl<'_>,
) -> Result<(Vec<u8>, u64)> {
    let f = open(source, at, codec, (size, 3), limits, control)?;
    if f.stated.precision != 8 || f.stated.signed == Some(true) {
        return Err(unsupported("renk-hassasiyeti"));
    }
    let ybr = match (photometric, f.stated.transformed) {
        (ColorSource::Rgb, _) | (ColorSource::YbrRct | ColorSource::YbrIct, true) => false,
        (ColorSource::YbrFull, false) => true,
        _ => return Err(unsupported("renk-donusumu-celiskisi")),
    };
    let _room = (control.scratch)(f.stated.scratch + f.samples as u64 * 4)?;
    let mut rgb: Vec<u8> = vec_of(f.samples)?;
    values(
        codec,
        without_padding(&f.gathered.data),
        f.samples,
        control,
        &mut |i, v| {
            rgb[i] = v as u8;
            Ok(())
        },
    )?;
    if ybr {
        ybr_in_place(&mut rgb, control.cancelled)?;
    }
    Ok((rgb, f.gathered.data.len() as u64))
}
