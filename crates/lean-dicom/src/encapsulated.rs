//! The shared layer that gathers encapsulated single-frame Pixel Data into one compressed buffer.
//! JPEG Lossless (`.70`/`.57`) and JPEG Baseline (`.50`) use the same code. Built only when one of
//! these features is on.
//! Source: PS3.5 2026e 8.2.1, A.4 and A.4.2.
//!
//! The acceptance policy is strict: the Basic Offset Table is empty or one zero offset; every
//! fragment has an even length that is greater than zero, not undefined and inside the file; the
//! fragment count and the total length are bounded; the sequence ends with `FFFE,E0DD` of length 0.
//! The total length is checked BEFORE THE ALLOCATION against the budget, the file and the caller's
//! temporary memory admission (`DecodeControl::scratch`). Fragments are appended to one buffer
//! without any marker handling between them and without trimming any byte (a marker or an entropy
//! sequence may be split across two fragments; a `00` at the end of an inner fragment is real
//! data). Interpreting the final padding byte belongs to the codec layer. There is no repair and no
//! partial output.

use std::io::{Read, Seek, SeekFrom};

use crate::error::{DicomError, LimitKind, Result};
use crate::limits::ReadLimits;
use crate::reader::{DecodeControl, ScratchGuard};

const ITEM: u16 = 0xE000;
const SEQUENCE_DELIMITER: u16 = 0xE0DD;
const UNDEFINED: u32 = 0xFFFF_FFFF;
/// The most fragments (bounds the number of loops and seeks).
const MAX_FRAGMENTS: u32 = 65_536;
/// The file read checks for cancellation once per this many bytes.
const READ_SLICE: u64 = 1024 * 1024;

/// The gathered stream. `guard` must be held until `data` is released (temporary memory admission).
pub(crate) struct Collected<'a> {
    pub data: Vec<u8>,
    pub guard: Box<dyn ScratchGuard + 'a>,
    /// The bytes parsed from the Pixel Data header to the end of the sequence delimiter.
    pub parsed: u64,
}

/// The 8-byte Item/delimiter header: (element, length).
fn item<R: Read>(
    source: &mut R,
    at: u64,
    file: u64,
    bad: fn(&'static str) -> DicomError,
) -> Result<(u16, u32)> {
    if at.checked_add(8).is_none_or(|e| e > file) {
        return Err(bad("kesik"));
    }
    let mut b = [0u8; 8];
    source.read_exact(&mut b)?;
    if u16::from_le_bytes([b[0], b[1]]) != 0xFFFE {
        return Err(bad("item-yapisi"));
    }
    Ok((
        u16::from_le_bytes([b[2], b[3]]),
        u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
    ))
}

/// Reads encapsulated Pixel Data (top level, undefined length, OB) from the same handle. `cap` is
/// the codec-specific ceiling for the compressed total; `bad` is the codec's "corrupt" error kind.
pub(crate) fn collect<'a, R: Read + Seek>(
    source: &mut R,
    header_offset: u64,
    file: u64,
    cap: u64,
    limits: &ReadLimits,
    control: &DecodeControl<'a>,
    bad: fn(&'static str) -> DicomError,
) -> Result<Collected<'a>> {
    source.seek(SeekFrom::Start(header_offset))?;
    if header_offset.checked_add(12).is_none_or(|e| e > file) {
        return Err(bad("kesik"));
    }
    let mut head = [0u8; 12];
    source.read_exact(&mut head)?;
    // (7FE0,0010), VR=OB, reserved 00 00, undefined length.
    if head
        != [
            0xE0, 0x7F, 0x10, 0, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ]
    {
        return Err(bad("eleman-basligi"));
    }
    // Basic Offset Table: empty or one zero offset (single frame).
    let mut at = header_offset + 12;
    let (tag, table) = item(source, at, file, bad)?;
    at += 8;
    if tag != ITEM || !(table == 0 || table == 4) {
        return Err(bad("ofset-tablosu"));
    }
    if table == 4 {
        if at.checked_add(4).is_none_or(|e| e > file) {
            return Err(bad("kesik"));
        }
        let mut offset = [0u8; 4];
        source.read_exact(&mut offset)?;
        if offset != [0; 4] {
            return Err(bad("ofset-tablosu"));
        }
        at += 4;
    }
    let first = at;
    // Pass 1: headers only. Count, lengths, limits and total; no allocation at all.
    let (mut count, mut total) = (0u32, 0u64);
    let end = loop {
        let (tag, length) = item(source, at, file, bad)?;
        at += 8;
        match tag {
            SEQUENCE_DELIMITER if length == 0 => break at,
            ITEM => {}
            _ => return Err(bad("item-yapisi")),
        }
        if length == UNDEFINED || length == 0 || !length.is_multiple_of(2) {
            return Err(bad("parca-uzunlugu"));
        }
        count += 1;
        if count > MAX_FRAGMENTS {
            return Err(bad("parca-sayisi"));
        }
        let length = u64::from(length);
        let next = at
            .checked_add(length)
            .ok_or(DicomError::ArithmeticOverflow)?;
        if next > file {
            return Err(bad("kesik"));
        }
        total = total
            .checked_add(length)
            .ok_or(DicomError::ArithmeticOverflow)?;
        ReadLimits::check(LimitKind::CompressedPixelBytes, total, cap)?;
        // Worst case 65536 headers (about 0.24 s in the file): the cancellation delay is bounded by
        // 1024 headers.
        if count % 1024 == 0 && (control.cancelled)() {
            return Err(DicomError::Cancelled);
        }
        source.seek(SeekFrom::Start(next))?;
        at = next;
    };
    if count == 0 {
        return Err(bad("parca-yok"));
    }
    ReadLimits::check(LimitKind::FileBytes, end, limits.max_file_bytes)?;
    if (control.cancelled)() {
        return Err(DicomError::Cancelled);
    }
    // Temporary memory admission BEFORE THE ALLOCATION; the guard lives until the compressed buffer
    // is released.
    let guard = (control.scratch)(total)?;
    let mut data: Vec<u8> = Vec::new();
    data.try_reserve_exact(usize::try_from(total).map_err(|_| DicomError::ArithmeticOverflow)?)
        .map_err(|_| DicomError::ResourceLimitExceeded {
            limit: LimitKind::CompressedPixelBytes,
            value: total,
            max: cap,
        })?;
    // Pass 2: read the fragments in order, directly into the target, checking for cancellation
    // between slices.
    at = first;
    source.seek(SeekFrom::Start(first))?;
    for _ in 0..count {
        let (_, length) = item(source, at, file, bad)?;
        at += 8;
        let mut left = u64::from(length);
        while left > 0 {
            if (control.cancelled)() {
                return Err(DicomError::Cancelled);
            }
            let slice = left.min(READ_SLICE);
            let before = data.len();
            (&mut *source).take(slice).read_to_end(&mut data)?;
            if (data.len() - before) as u64 != slice {
                return Err(DicomError::TruncatedData);
            }
            left -= slice;
        }
        at += u64::from(length);
    }
    Ok(Collected {
        data,
        guard,
        parsed: end - header_offset,
    })
}
