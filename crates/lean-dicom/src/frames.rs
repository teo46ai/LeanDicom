//! Where the frames of encapsulated Pixel Data lie: random access to one frame without reading the
//! others. Source: PS3.5 2026e 8.2, A.4, A.4.2 and PS3.3 C.7.6.3.1.8.
//!
//! Only the 8-byte Item headers and the offset tables are read. The way from fragments to frames is
//! taken from, in this order:
//! 1. an Extended Offset Table with its lengths (empty Basic Offset Table, one fragment per frame);
//! 2. a Basic Offset Table with one entry per frame, the first one 0, ascending, each entry pointing
//!    at the start of an Item;
//! 3. without a table: one frame owns everything; or there are as many fragments as frames; or, for
//!    the JPEG family, exactly as many fragments start like a stream (SOI, or SOC and SIZ for JPEG
//!    2000) as there are frames, and the fragment before each of them ends with EOI (EOC).
//!
//! Anything else is refused: a boundary is never guessed. The decoder then checks every frame on
//! its own (SOI, size, entropy, EOI), so a table that points into the wrong place cannot deliver a
//! picture.

use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use crate::error::{DicomError, LimitKind, Result};
#[cfg(any(
    feature = "jpeg-color",
    feature = "jpeg-lossless",
    feature = "jpeg-ls",
    feature = "jpeg-2000"
))]
use crate::limits::ReadLimits;
use crate::reader::DecodeControl;
#[cfg(any(
    feature = "jpeg-color",
    feature = "jpeg-lossless",
    feature = "jpeg-ls",
    feature = "jpeg-2000"
))]
use crate::reader::ScratchGuard;
use crate::scan::PixelDataInfo;

const ITEM: u16 = 0xE000;
const SEQUENCE_DELIMITER: u16 = 0xE0DD;
const UNDEFINED: u32 = 0xFFFF_FFFF;
/// The most fragments (bounds the memory of the index and the number of seeks).
pub(crate) const MAX_FRAGMENTS: u32 = 65_536;
const CANCEL_EVERY: u32 = 256;
#[cfg(any(
    feature = "jpeg-color",
    feature = "jpeg-lossless",
    feature = "jpeg-ls",
    feature = "jpeg-2000"
))]
const READ_SLICE: u64 = 1024 * 1024;

type Bad = fn(&'static str) -> DicomError;

/// How a frame starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Start {
    /// RLE: nothing marks a start; one fragment per frame.
    Fragment,
    /// JPEG and JPEG-LS.
    #[allow(dead_code, reason = "only with one of the JPEG features")]
    Soi,
    /// JPEG 2000: SOC and SIZ. SOC alone may occur inside packet data.
    #[allow(dead_code, reason = "only with the jpeg-2000 feature")]
    Soc,
}

/// The fragments of every frame of one object.
#[derive(Debug, PartialEq, Eq)]
pub struct FrameIndex {
    /// (file offset of the value, length).
    fragments: Vec<(u64, u32)>,
    /// First fragment of every frame, then the number of fragments.
    starts: Vec<u32>,
}

impl FrameIndex {
    /// Memory the index occupies.
    pub fn bytes(&self) -> u64 {
        (self.fragments.capacity() * size_of::<(u64, u32)>() + self.starts.capacity() * 4) as u64
    }
    pub fn frames(&self) -> usize {
        self.starts.len() - 1
    }
    fn of(&self, frame: u32) -> Option<&[(u64, u32)]> {
        let i = frame as usize;
        let (a, b) = (*self.starts.get(i)?, *self.starts.get(i + 1)?);
        self.fragments.get(a as usize..b as usize)
    }
}

/// Keeps the index of the object being read between two calls. The caller must tie it to one
/// revision of the file.
pub trait FrameIndexStore {
    fn get(&self) -> Option<Arc<FrameIndex>>;
    fn put(&self, index: &Arc<FrameIndex>);
}

/// Reads exactly `N` bytes at `at`.
fn bytes_at<const N: usize, R: Read + Seek>(
    source: &mut R,
    at: u64,
    file: u64,
    bad: Bad,
) -> Result<[u8; N]> {
    if at.checked_add(N as u64).is_none_or(|e| e > file) {
        return Err(bad("kesik"));
    }
    source.seek(SeekFrom::Start(at))?;
    let mut b = [0u8; N];
    source.read_exact(&mut b)?;
    Ok(b)
}

/// The Item or delimiter header at `at`: (element, length).
fn item<R: Read + Seek>(source: &mut R, at: u64, file: u64, bad: Bad) -> Result<(u16, u32)> {
    let b: [u8; 8] = bytes_at(source, at, file, bad)?;
    if u16::from_le_bytes([b[0], b[1]]) != 0xFFFE {
        return Err(bad("item-yapisi"));
    }
    Ok((
        u16::from_le_bytes([b[2], b[3]]),
        u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
    ))
}

fn no_memory(limit: LimitKind, value: u64) -> DicomError {
    DicomError::ResourceLimitExceeded {
        limit,
        value,
        max: 0,
    }
}

/// Reads a table of `N`-byte little-endian numbers.
fn table<const N: usize, R: Read + Seek>(
    source: &mut R,
    at: u64,
    entries: u32,
    file: u64,
    bad: Bad,
) -> Result<Vec<u64>> {
    let len = u64::from(entries) * N as u64;
    if at.checked_add(len).is_none_or(|e| e > file) {
        return Err(bad("kesik"));
    }
    source.seek(SeekFrom::Start(at))?;
    let mut raw = Vec::new();
    raw.try_reserve_exact(len as usize)
        .map_err(|_| no_memory(LimitKind::CompressedPixelBytes, len))?;
    if source.take(len).read_to_end(&mut raw)? as u64 != len {
        return Err(DicomError::TruncatedData);
    }
    Ok(raw
        .as_chunks::<N>()
        .0
        .iter()
        .map(|b| {
            let mut wide = [0u8; 8];
            wide[..N].copy_from_slice(b);
            u64::from_le_bytes(wide)
        })
        .collect())
}

/// Walks the Item headers of the whole element and assigns the fragments to `frames` frames.
/// Except with `Start::Fragment` a frame may span fragments.
pub(crate) fn build<R: Read + Seek>(
    source: &mut R,
    px: &PixelDataInfo,
    file: u64,
    frames: u32,
    kind: Start,
    control: &DecodeControl<'_>,
    bad: Bad,
) -> Result<FrameIndex> {
    let head: [u8; 12] = bytes_at(source, px.header_offset, file, bad)?;
    // (7FE0,0010), VR=OB, reserved 00 00, undefined length.
    if head
        != [
            0xE0, 0x7F, 0x10, 0, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ]
    {
        return Err(bad("eleman-basligi"));
    }
    if frames > MAX_FRAGMENTS {
        return Err(bad("parca-sayisi"));
    }
    let mut at = px.header_offset + 12;
    let (tag, length) = item(source, at, file, bad)?;
    at += 8;
    if tag != ITEM || !(length == 0 || u64::from(length) == u64::from(frames) * 4) {
        return Err(bad("ofset-tablosu"));
    }
    // Room for the tables and the largest index this file can lead to (one entry per 10 bytes of
    // file: an Item header and two bytes).
    let most = (file / 10).min(u64::from(MAX_FRAGMENTS)).max(1);
    let _room = (control.scratch)(most * size_of::<(u64, u32)>() as u64 + u64::from(frames) * 20)?;
    let basic = if length > 0 {
        table::<4, _>(source, at, frames, file, bad)?
    } else {
        Vec::new()
    };
    at += u64::from(length);
    let first = at;
    let mut fragments: Vec<(u64, u32)> = Vec::new();
    loop {
        let (tag, length) = item(source, at, file, bad)?;
        at += 8;
        match tag {
            SEQUENCE_DELIMITER if length == 0 => break,
            ITEM => {}
            _ => return Err(bad("item-yapisi")),
        }
        if length == UNDEFINED || length == 0 || !length.is_multiple_of(2) {
            return Err(bad("parca-uzunlugu"));
        }
        if fragments.len() as u64 >= most {
            return Err(bad("parca-sayisi"));
        }
        fragments.push((at, length));
        at = at
            .checked_add(u64::from(length))
            .ok_or(DicomError::ArithmeticOverflow)?;
        if at > file {
            return Err(bad("kesik"));
        }
        if (fragments.len() as u32).is_multiple_of(CANCEL_EVERY) && (control.cancelled)() {
            return Err(DicomError::Cancelled);
        }
    }
    if fragments.is_empty() {
        return Err(bad("parca-yok"));
    }
    let count = fragments.len() as u32;
    if kind == Start::Fragment && count != frames {
        return Err(bad("parca-sayisi"));
    }
    let mut starts: Vec<u32> = Vec::with_capacity(frames as usize + 1);
    match (px.offset_table, px.length_table) {
        (None, None) if basic.is_empty() => {
            if frames == 1 {
                starts.push(0);
            } else if count == frames {
                starts.extend(0..frames);
            } else {
                by_markers(
                    source,
                    (&fragments, kind),
                    file,
                    frames,
                    &mut starts,
                    control,
                    bad,
                )?;
            }
        }
        (None, None) => {
            for &offset in &basic {
                starts.push(fragment_at(&fragments, first, offset).ok_or(bad("ofset-tablosu"))?);
            }
        }
        (Some(offsets), Some(lengths)) => {
            let size = u64::from(frames) * 8;
            if !basic.is_empty()
                || u64::from(offsets.1) != size
                || u64::from(lengths.1) != size
                || count != frames
            {
                return Err(bad("uzatilmis-ofset-celiskisi"));
            }
            let offsets = table::<8, _>(source, offsets.0, frames, file, bad)?;
            let lengths = table::<8, _>(source, lengths.0, frames, file, bad)?;
            for ((&offset, &length), &(_, have)) in offsets.iter().zip(&lengths).zip(&fragments) {
                // The length of a frame may leave out the padding byte of its fragment.
                if length != u64::from(have) && length + 1 != u64::from(have) {
                    return Err(bad("uzatilmis-ofset-celiskisi"));
                }
                starts.push(
                    fragment_at(&fragments, first, offset)
                        .ok_or(bad("uzatilmis-ofset-celiskisi"))?,
                );
            }
        }
        _ => return Err(bad("uzatilmis-ofset-celiskisi")),
    }
    if starts[0] != 0 || starts.windows(2).any(|w| w[0] >= w[1]) {
        return Err(bad("ofset-tablosu"));
    }
    starts.push(count);
    // RLE: one fragment per frame, whatever the table says.
    if kind == Start::Fragment && starts.windows(2).any(|w| w[1] - w[0] != 1) {
        return Err(bad("ofset-tablosu"));
    }
    fragments.shrink_to_fit();
    Ok(FrameIndex { fragments, starts })
}

/// The fragment whose Item tag is `offset` bytes behind the first one.
fn fragment_at(fragments: &[(u64, u32)], first: u64, offset: u64) -> Option<u32> {
    let value = first.checked_add(offset)?.checked_add(8)?;
    fragments
        .binary_search_by_key(&value, |f| f.0)
        .ok()
        .map(|i| i as u32)
}

/// Frame starts from the JPEG markers at the ends of the fragments. SOI and EOI cannot occur inside
/// entropy-coded data (FF is stuffed there).
fn by_markers<R: Read + Seek>(
    source: &mut R,
    (fragments, kind): (&[(u64, u32)], Start),
    file: u64,
    frames: u32,
    starts: &mut Vec<u32>,
    control: &DecodeControl<'_>,
    bad: Bad,
) -> Result<()> {
    if fragments.len() < frames as usize {
        return Err(bad("kare-sinirlari"));
    }
    let mut closed = true;
    for (i, &(at, length)) in fragments.iter().enumerate() {
        if i % CANCEL_EVERY as usize == 0 && (control.cancelled)() {
            return Err(DicomError::Cancelled);
        }
        let starting = match kind {
            Start::Soc => {
                length >= 4 && bytes_at::<4, _>(source, at, file, bad)? == [0xFF, 0x4F, 0xFF, 0x51]
            }
            _ => bytes_at::<2, _>(source, at, file, bad)? == [0xFF, 0xD8],
        };
        if starting {
            if !closed || starts.len() == frames as usize {
                return Err(bad("kare-sinirlari"));
            }
            starts.push(i as u32);
        } else if closed {
            return Err(bad("kare-sinirlari"));
        }
        let end = at + u64::from(length);
        closed = bytes_at::<2, _>(source, end - 2, file, bad)? == [0xFF, 0xD9]
            || (length >= 3 && bytes_at::<3, _>(source, end - 3, file, bad)? == [0xFF, 0xD9, 0]);
    }
    if !closed || starts.len() != frames as usize {
        return Err(bad("kare-sinirlari"));
    }
    Ok(())
}

/// The index from the caller's store, or a new one.
pub(crate) fn index<R: Read + Seek>(
    source: &mut R,
    px: &PixelDataInfo,
    file: u64,
    frames: u32,
    kind: Start,
    control: &DecodeControl<'_>,
    bad: Bad,
) -> Result<Arc<FrameIndex>> {
    let kept = control.index.and_then(|s| s.get());
    if let Some(index) = kept.filter(|i| i.frames() == frames as usize) {
        return Ok(index);
    }
    let index = Arc::new(build(source, px, file, frames, kind, control, bad)?);
    if let Some(store) = control.index {
        store.put(&index);
    }
    Ok(index)
}

/// The only fragment of an RLE frame: (file offset of the value, length).
pub(crate) fn single(index: &FrameIndex, frame: u32, bad: Bad) -> Result<(u64, u64)> {
    match index.of(frame) {
        Some(&[(at, length)]) => Ok((at, length.into())),
        _ => Err(bad("parca-sayisi")),
    }
}

/// The bytes of one frame, its fragments joined. `_guard` holds the admission of `data`.
#[cfg(any(
    feature = "jpeg-color",
    feature = "jpeg-lossless",
    feature = "jpeg-ls",
    feature = "jpeg-2000"
))]
pub(crate) struct Gathered<'a> {
    pub data: Vec<u8>,
    pub _guard: Box<dyn ScratchGuard + 'a>,
}

/// Reads the fragments of `frame`. The total is checked against `cap` and admitted before the
/// allocation.
#[cfg(any(
    feature = "jpeg-color",
    feature = "jpeg-lossless",
    feature = "jpeg-ls",
    feature = "jpeg-2000"
))]
pub(crate) fn gather<'a, R: Read + Seek>(
    source: &mut R,
    index: &FrameIndex,
    frame: u32,
    cap: u64,
    control: &DecodeControl<'a>,
    bad: Bad,
) -> Result<Gathered<'a>> {
    let parts = index.of(frame).ok_or(bad("parca-sayisi"))?;
    let total: u64 = parts.iter().map(|p| u64::from(p.1)).sum();
    ReadLimits::check(LimitKind::CompressedPixelBytes, total, cap)?;
    if (control.cancelled)() {
        return Err(DicomError::Cancelled);
    }
    let guard = (control.scratch)(total)?;
    let mut data: Vec<u8> = Vec::new();
    data.try_reserve_exact(usize::try_from(total).map_err(|_| DicomError::ArithmeticOverflow)?)
        .map_err(|_| no_memory(LimitKind::CompressedPixelBytes, total))?;
    for &(at, length) in parts {
        source.seek(SeekFrom::Start(at))?;
        let mut left = u64::from(length);
        while left > 0 {
            if (control.cancelled)() {
                return Err(DicomError::Cancelled);
            }
            let slice = left.min(READ_SLICE);
            if (&mut *source).take(slice).read_to_end(&mut data)? as u64 != slice {
                return Err(DicomError::TruncatedData);
            }
            left -= slice;
        }
    }
    Ok(Gathered {
        data,
        _guard: guard,
    })
}
