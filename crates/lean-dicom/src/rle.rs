//! RLE Lossless (1.2.840.10008.1.2.5): 8/16-bit gray (single frame) and 8-bit three-component
//! (single and multi-frame, `decode_color`) decoding. Source:
//! PS3.5 2026e 8.2, A.4, A.4.2 and Annex G.
//!
//! Compressed data is not collected in memory: segments are read in order, with one buffer of at
//! most 64 KiB, and written directly to the single output of the target type. There is no
//! byte-plane copy.
//!
//! The acceptance policy is strict (this product's choice; the G.3.2 decoder algorithm tolerates
//! some of these): a fragment of odd length, a run that crosses the row boundary, output
//! beyond the frame, and any residual byte other than the one required `00` padding are rejected.
//! There is no repair and no partial output.
//!
//! A segment of odd length is accepted if its commands use every byte of it: GDCM writes 16-bit
//! frames without the padding between the segments (seen in files of real devices, 14C.1), and the
//! segment offsets leave no doubt about where each one ends.

use std::io::{Read, Seek, SeekFrom};

use crate::error::{DicomError, LimitKind, Result, RleDefect};
use crate::limits::ReadLimits;
use crate::pixel::{PixelBuffer, PixelFormat, stored_value};

/// Read buffer (same granularity as the native pixel path).
const CHUNK: usize = 64 * 1024;
/// RLE header: 16 little-endian UL values.
const HEADER: u64 = 64;
/// Absolute ceiling for a compressed fragment.
const MAX_FRAGMENT: u64 = 256 * 1024 * 1024 + HEADER;
/// At most this many control bytes (including no-ops) are processed between two cancellation
/// checks.
const CANCEL_EVERY: u32 = 1024;
const UNDEFINED: u32 = 0xFFFF_FFFF;
const ITEM: u16 = 0xE000;
const SEQUENCE_DELIMITER: u16 = 0xE0DD;

fn bad(d: RleDefect) -> DicomError {
    DicomError::InvalidRle(d)
}

/// Fragment ceiling derived from the dimensions: the worst valid stream for a single column is 2×
/// the output.
fn fragment_budget(frame_bytes: u64) -> u64 {
    frame_bytes
        .saturating_mul(2)
        .saturating_add(HEADER + 16)
        .min(MAX_FRAGMENT)
}

fn zeroed<T: Clone + Default>(n: usize) -> Result<Vec<T>> {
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

/// Bounded, buffered stream of one segment.
struct Segment<'a, R> {
    source: &'a mut R,
    buf: &'a mut [u8],
    at: usize,
    end: usize,
    /// Byte of the segment not yet loaded into the buffer.
    unread: u64,
}

impl<R: Read> Segment<'_, R> {
    fn remaining(&self) -> u64 {
        self.unread + (self.end - self.at) as u64
    }

    /// Fills the buffer if it is empty; `false` = segment ended.
    fn fill(&mut self) -> Result<bool> {
        if self.at < self.end {
            return Ok(true);
        }
        let n = self.unread.min(self.buf.len() as u64) as usize;
        if n == 0 {
            return Ok(false);
        }
        self.source.read_exact(&mut self.buf[..n])?;
        self.unread -= n as u64;
        (self.at, self.end) = (0, n);
        Ok(true)
    }

    fn byte(&mut self) -> Result<Option<u8>> {
        if !self.fill()? {
            return Ok(None);
        }
        let b = self.buf[self.at];
        self.at += 1;
        Ok(Some(b))
    }

    /// Gives `n` bytes as buffer slices (`(position within run, slice)`).
    fn literal(&mut self, n: usize, mut sink: impl FnMut(usize, &[u8])) -> Result<()> {
        if self.remaining() < n as u64 {
            return Err(bad(RleDefect::LiteralTruncated));
        }
        let mut done = 0;
        while done < n {
            if !self.fill()? {
                return Err(bad(RleDefect::LiteralTruncated));
            }
            let take = (n - done).min(self.end - self.at);
            sink(done, &self.buf[self.at..self.at + take]);
            self.at += take;
            done += take;
        }
        Ok(())
    }
}

enum Run<'a> {
    Literal(&'a [u8]),
    Repeat(u8, usize),
}

/// PackBits decoding (G.3.1/G.3.2). The segment must produce exactly `total` bytes.
fn unpack<R: Read>(
    segment: &mut Segment<'_, R>,
    length: u64,
    last: bool,
    total: usize,
    columns: usize,
    cancelled: &dyn Fn() -> bool,
    mut sink: impl FnMut(usize, Run<'_>),
) -> Result<()> {
    let mut done = 0usize;
    // Since a run always stays within a row, the row position is tracked without splitting.
    let mut column = 0usize;
    let mut until_check = 0u32;
    while done < total {
        if until_check == 0 {
            if cancelled() {
                return Err(DicomError::Cancelled);
            }
            until_check = CANCEL_EVERY;
        }
        until_check -= 1;
        let control = segment.byte()?.ok_or(bad(RleDefect::OutputShort))?;
        // -128: empty command that consumes no data.
        if control == 128 {
            continue;
        }
        let len = if control < 128 {
            usize::from(control) + 1
        } else {
            257 - usize::from(control)
        };
        if len > total - done {
            return Err(bad(RleDefect::OutputExcess));
        }
        if len > columns - column {
            return Err(bad(RleDefect::RowCrossing));
        }
        if control < 128 {
            segment.literal(len, |at, s| sink(done + at, Run::Literal(s)))?;
        } else {
            let byte = segment.byte()?.ok_or(bad(RleDefect::RepeatTruncated))?;
            sink(done, Run::Repeat(byte, len));
        }
        done += len;
        column += len;
        if column == columns {
            column = 0;
        }
    }
    // One `00` of padding may remain: after an odd number of bytes in the segment, or, in the last
    // segment, for the (always even) length of the fragment. Any other residue is excess data.
    match segment.remaining() {
        0 => Ok(()),
        1 if (last || !(length - 1).is_multiple_of(2)) && segment.byte()? == Some(0) => Ok(()),
        _ => Err(bad(RleDefect::TrailingData)),
    }
}

/// Validates the RLE header; gives the segment lengths.
fn segment_lengths(header: &[u8; 64], fragment: u64, expected: u32) -> Result<[u64; 3]> {
    let (words, _) = header.as_chunks::<4>();
    let word = |i: usize| u64::from(u32::from_le_bytes(words[i]));
    let count = word(0);
    if count != u64::from(expected) {
        return Err(bad(RleDefect::SegmentCount));
    }
    let count = expected as usize;
    if (count + 1..16).any(|i| word(i) != 0) {
        return Err(bad(RleDefect::Header));
    }
    let mut lengths = [0u64; 3];
    for (i, slot) in lengths.iter_mut().take(count).enumerate() {
        let start = word(i + 1);
        let end = if i + 1 < count { word(i + 2) } else { fragment };
        if (i == 0 && start != HEADER) || start >= end || end > fragment {
            return Err(bad(RleDefect::SegmentOffset));
        }
        *slot = end - start;
    }
    Ok(lengths)
}

/// Stays at the start of the source fragment; `length` is the fragment length.
fn decode_fragment<R: Read>(
    source: &mut R,
    length: u64,
    format: &PixelFormat,
    cancelled: &dyn Fn() -> bool,
) -> Result<PixelBuffer> {
    let pixels = usize::try_from(u64::from(format.rows()) * u64::from(format.columns()))
        .map_err(|_| DicomError::ArithmeticOverflow)?;
    let columns = format.columns() as usize;
    let (bits, signed) = (format.bits_stored(), format.signed());
    let bytes = u32::from(format.bits_allocated() / 8);
    if length < HEADER {
        return Err(bad(RleDefect::Header));
    }
    let mut header = [0u8; 64];
    source.read_exact(&mut header)?;
    let lengths = segment_lengths(&header, length, bytes)?;
    let mut buf = zeroed::<u8>((length - HEADER).min(CHUNK as u64) as usize)?;
    let mut segment = |index: usize, sink: &mut dyn FnMut(usize, Run<'_>)| {
        let mut s = Segment {
            source: &mut *source,
            buf: &mut buf,
            at: 0,
            end: 0,
            unread: lengths[index],
        };
        let last = index as u32 + 1 == bytes;
        unpack(
            &mut s,
            lengths[index],
            last,
            pixels,
            columns,
            cancelled,
            sink,
        )
    };

    let out = if bytes == 1 {
        let mut out: Vec<u8> = zeroed(pixels)?;
        segment(0, &mut |at, run| match run {
            Run::Literal(s) => out[at..at + s.len()].copy_from_slice(s),
            Run::Repeat(v, n) => out[at..at + n].fill(v),
        })?;
        if signed {
            // In-place conversion at the same width: no extra allocation.
            PixelBuffer::I8(
                out.into_iter()
                    .map(|v| stored_value(u16::from(v), bits, true) as i8)
                    .collect(),
            )
        } else {
            out.iter_mut()
                .for_each(|v| *v = stored_value(u16::from(*v), bits, false) as u8);
            PixelBuffer::U8(out)
        }
    } else {
        let mut out: Vec<u16> = zeroed(pixels)?;
        // Segment 0 is the most significant byte (G.2).
        segment(0, &mut |at, run| match run {
            Run::Literal(s) => {
                for (o, &v) in out[at..at + s.len()].iter_mut().zip(s) {
                    *o = u16::from(v) << 8;
                }
            }
            Run::Repeat(v, n) => out[at..at + n].fill(u16::from(v) << 8),
        })?;
        segment(1, &mut |at, run| match run {
            Run::Literal(s) => {
                for (o, &v) in out[at..at + s.len()].iter_mut().zip(s) {
                    *o |= u16::from(v);
                }
            }
            Run::Repeat(v, n) => out[at..at + n].iter_mut().for_each(|o| *o |= u16::from(v)),
        })?;
        if signed {
            PixelBuffer::I16(
                out.into_iter()
                    .map(|v| stored_value(v, bits, true) as i16)
                    .collect(),
            )
        } else {
            out.iter_mut()
                .for_each(|v| *v = stored_value(*v, bits, false) as u16);
            PixelBuffer::U16(out)
        }
    };
    if cancelled() {
        return Err(DicomError::Cancelled);
    }
    Ok(out)
}

/// The reasons of the frame index in the terms of this codec.
pub(crate) fn index_defect(reason: &'static str) -> DicomError {
    bad(match reason {
        "kesik" => RleDefect::Truncated,
        "item-yapisi" => RleDefect::ItemStructure,
        "eleman-basligi" => RleDefect::ElementHeader,
        "parca-uzunlugu" => RleDefect::FragmentLength,
        "parca-sayisi" | "parca-yok" => RleDefect::FragmentCount,
        "uzatilmis-ofset-celiskisi" => RleDefect::OffsetTableConflict,
        _ => RleDefect::OffsetTable,
    })
}

/// Decodes one gray frame of an object with several: `length` bytes at `at`.
pub(crate) fn decode_frame<R: Read + Seek>(
    source: &mut R,
    (at, length): (u64, u64),
    format: &PixelFormat,
    cancelled: &dyn Fn() -> bool,
) -> Result<PixelBuffer> {
    ReadLimits::check(
        LimitKind::CompressedPixelBytes,
        length,
        fragment_budget(format.frame_bytes()?),
    )?;
    source.seek(SeekFrom::Start(at))?;
    decode_fragment(source, length, format, cancelled)
}

/// Decodes one color frame: `length` bytes at `at` hold three segments, all of the first component,
/// then the second, then the third (G.2). The result is interleaved and not converted.
pub(crate) fn decode_color<R: Read + Seek>(
    source: &mut R,
    (at, length): (u64, u64),
    columns: usize,
    pixels: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<u8>> {
    let n = pixels
        .checked_mul(3)
        .ok_or(DicomError::ArithmeticOverflow)?;
    ReadLimits::check(
        LimitKind::CompressedPixelBytes,
        length,
        fragment_budget(n as u64),
    )?;
    if length < HEADER {
        return Err(bad(RleDefect::Header));
    }
    source.seek(SeekFrom::Start(at))?;
    let mut header = [0u8; 64];
    source.read_exact(&mut header)?;
    let lengths = segment_lengths(&header, length, 3)?;
    let mut out: Vec<u8> = zeroed(n)?;
    let mut buf = zeroed::<u8>((length - HEADER).min(CHUNK as u64) as usize)?;
    for (index, &unread) in lengths.iter().enumerate() {
        let mut segment = Segment {
            source: &mut *source,
            buf: &mut buf,
            at: 0,
            end: 0,
            unread,
        };
        unpack(
            &mut segment,
            unread,
            index == 2,
            pixels,
            columns,
            cancelled,
            |at, run| {
                let to = out[at * 3..].as_chunks_mut::<3>().0.iter_mut();
                match run {
                    Run::Literal(s) => to.zip(s).for_each(|(p, &v)| p[index] = v),
                    Run::Repeat(v, n) => to.take(n).for_each(|p| p[index] = v),
                }
            },
        )?;
    }
    if cancelled() {
        return Err(DicomError::Cancelled);
    }
    Ok(out)
}

/// The 8-byte Item/delimiter header: (element, length).
fn item<R: Read>(source: &mut R, at: u64, file: u64) -> Result<(u16, u32)> {
    if at.checked_add(8).is_none_or(|e| e > file) {
        return Err(bad(RleDefect::Truncated));
    }
    let mut b = [0u8; 8];
    source.read_exact(&mut b)?;
    if u16::from_le_bytes([b[0], b[1]]) != 0xFFFE {
        return Err(bad(RleDefect::ItemStructure));
    }
    Ok((
        u16::from_le_bytes([b[2], b[3]]),
        u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
    ))
}

/// Decodes the encapsulated Pixel Data (top level, undefined length, OB) from the same handle. The
/// second returned value is the number of bytes parsed from the Pixel Data header up to the
/// sequence delimiter.
pub(crate) fn decode_encapsulated<R: Read + Seek>(
    source: &mut R,
    header_offset: u64,
    file: u64,
    format: &PixelFormat,
    limits: &ReadLimits,
    cancelled: &dyn Fn() -> bool,
) -> Result<(PixelBuffer, u64)> {
    source.seek(SeekFrom::Start(header_offset))?;
    let mut head = [0u8; 12];
    if header_offset.checked_add(12).is_none_or(|e| e > file) {
        return Err(bad(RleDefect::Truncated));
    }
    source.read_exact(&mut head)?;
    // (7FE0,0010), VR=OB, reserved 00 00, undefined length.
    if head
        != [
            0xE0, 0x7F, 0x10, 0, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ]
    {
        return Err(bad(RleDefect::ElementHeader));
    }
    // Basic Offset Table: empty or a single zero offset.
    let mut at = header_offset + 12;
    let (tag, table) = item(source, at, file)?;
    at += 8;
    if tag != ITEM || !(table == 0 || table == 4) {
        return Err(bad(RleDefect::OffsetTable));
    }
    if table == 4 {
        let mut offset = [0u8; 4];
        if at.checked_add(4).is_none_or(|e| e > file) {
            return Err(bad(RleDefect::Truncated));
        }
        source.read_exact(&mut offset)?;
        if offset != [0; 4] {
            return Err(bad(RleDefect::OffsetTable));
        }
        at += 4;
    }
    // One Fragment per frame (A.4.2). The length is checked against the file and the budget before
    // allocation.
    let (tag, length) = item(source, at, file)?;
    at += 8;
    if tag != ITEM {
        return Err(bad(RleDefect::FragmentCount));
    }
    if length == UNDEFINED || !length.is_multiple_of(2) {
        return Err(bad(RleDefect::FragmentLength));
    }
    let length = u64::from(length);
    let end = at
        .checked_add(length)
        .ok_or(DicomError::ArithmeticOverflow)?;
    if end > file {
        return Err(bad(RleDefect::Truncated));
    }
    ReadLimits::check(
        LimitKind::CompressedPixelBytes,
        length,
        fragment_budget(format.frame_bytes()?),
    )?;
    ReadLimits::check(LimitKind::FileBytes, end, limits.max_file_bytes)?;
    source.seek(SeekFrom::Start(end))?;
    match item(source, end, file)? {
        (SEQUENCE_DELIMITER, 0) => {}
        (ITEM, _) => return Err(bad(RleDefect::FragmentCount)),
        _ => return Err(bad(RleDefect::ItemStructure)),
    }
    source.seek(SeekFrom::Start(at))?;
    let pixels = decode_fragment(source, length, format, cancelled)?;
    Ok((pixels, end + 8 - header_offset))
}
