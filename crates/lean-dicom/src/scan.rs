//! Structural preflight.
//!
//! Before the external library parses, it walks the top-level and sequence structure of the file:
//! - verifies that every defined length stays within its container and the file (a lying length
//!   cannot turn into a huge allocation request in the library),
//! - enforces the metadata byte budget and the sequence depth,
//! - finds the position of PixelData (or Float/DoubleFloat) and stops there: value bytes are not
//!   read, they are skipped.
//!
//! The functional groups of an Enhanced object are the exception: their values are collected here
//! (`groups`), under their own budget, and the back end never sees these two sequences.
//!
//! The file body (pixels) is never read. Read cost ≈ number of element headers.

use std::io::{BufReader, Read, Seek, SeekFrom};

use dicom_core::Tag;
use dicom_core::dictionary::{DataDictionary, DataDictionaryEntry};
use dicom_core::header::VR;
use dicom_dictionary_std::StandardDataDictionary;

use crate::error::{DicomError, InvalidReason, LimitKind, Result, TagId};
use crate::limits::ReadLimits;
use crate::transfer_syntax::TransferSyntax;

const UNDEFINED: u32 = 0xFFFF_FFFF;
pub(crate) mod groups;

pub(crate) use groups::Groups;
pub use groups::{Diffusion, Dimension, Record};

const ITEM: (u16, u16) = (0xFFFE, 0xE000);
const ITEM_DELIM: (u16, u16) = (0xFFFE, 0xE00D);
const SEQ_DELIM: (u16, u16) = (0xFFFE, 0xE0DD);

/// PixelData family tags.
pub(crate) const PIXEL_DATA: TagId = TagId(0x7FE0, 0x0010);
pub(crate) const FLOAT_PIXEL_DATA: TagId = TagId(0x7FE0, 0x0008);
pub(crate) const DOUBLE_FLOAT_PIXEL_DATA: TagId = TagId(0x7FE0, 0x0009);

/// Location in the file of the pixel data element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelDataInfo {
    pub tag: TagId,
    /// File offset where the element header starts.
    pub header_offset: u64,
    /// File offset where the value starts.
    pub value_offset: u64,
    /// Declared value length; `None` = undefined (encapsulated).
    pub length: Option<u32>,
    /// Extended Offset Table (7FE0,0001) seen at the top level.
    pub extended_offsets: bool,
    /// Extended Offset Table Lengths (7FE0,0002) seen at the top level.
    pub extended_lengths: bool,
    /// The same two elements: (file offset of the value, length).
    pub offset_table: Option<(u64, u32)>,
    pub length_table: Option<(u64, u32)>,
}

#[derive(Debug)]
pub(crate) struct Layout {
    pub transfer_syntax: TransferSyntax,
    pub pixel: Option<PixelDataInfo>,
    /// Offset where the metadata bytes end: the pixel header or end of file. If the transfer syntax
    /// cannot be walked, `dataset_offset`.
    pub metadata_end: u64,
    /// Functional groups and the Dimension Index Sequence of the top level.
    pub groups: Groups,
}

#[derive(Clone, Copy)]
enum Undefined {
    Sequence,
    Unknown,
    Fragments,
}

#[derive(Clone, Copy)]
enum End {
    File,
    At(u64),
    UntilItemDelimiter,
}

struct Scanner<'a, R: Read + Seek> {
    r: &'a mut BufReader<R>,
    pos: u64,
    len: u64,
    limits: ReadLimits,
    dataset_offset: u64,
    elements_seen: u64,
    groups: Groups,
    /// Bytes and elements inside functional groups; they have their own budget.
    group_bytes: u64,
    group_elements: u64,
    /// Start of the functional group sequence being read.
    in_groups: Option<u64>,
}

/// One data element header; the position of the scanner is at its value.
/// Sequences of the top level that the metadata model asks for.
pub(crate) const ASKED: [TagId; 8] = [
    TagId(0x0018, 0x6011), // Sequence of Ultrasound Regions
    TagId(0x0020, 0x9222), // Dimension Index
    TagId(0x0028, 0x3000), // Modality LUT
    TagId(0x0028, 0x3010), // VOI LUT
    TagId(0x0028, 0x6100), // Mask Subtraction
    TagId(0x2050, 0x0010), // Presentation LUT
    TagId(0x5200, 0x9229), // Shared Functional Groups
    TagId(0x5200, 0x9230), // Per-Frame Functional Groups
];

/// Private elements and the other sequences are walked and checked here, but the back end does not
/// get them: they are most of a real header and nothing asks for them. With implicit VR a sequence
/// is not recognised and stays.
fn unread(id: TagId, vr: Option<[u8; 2]>) -> bool {
    id.0 & 1 == 1 || (vr == Some(*b"SQ") && !ASKED.contains(&id))
}

#[derive(Clone, Copy)]
struct Element {
    id: TagId,
    vr: Option<[u8; 2]>,
    length: u32,
    implicit: bool,
}

/// DICOM Part 5 VRs. For an unknown VR the width of the length field is ambiguous: if the preflight
/// and the back end interpret it differently, the stream shifts and the back end may read an
/// arbitrary "length". Therefore an unknown VR is rejected.
fn known_vr(vr: [u8; 2]) -> bool {
    matches!(
        &vr,
        b"AE"
            | b"AS"
            | b"AT"
            | b"CS"
            | b"DA"
            | b"DS"
            | b"DT"
            | b"FL"
            | b"FD"
            | b"IS"
            | b"LO"
            | b"LT"
            | b"OB"
            | b"OD"
            | b"OF"
            | b"OL"
            | b"OV"
            | b"OW"
            | b"PN"
            | b"SH"
            | b"SL"
            | b"SQ"
            | b"SS"
            | b"ST"
            | b"SV"
            | b"TM"
            | b"UC"
            | b"UI"
            | b"UL"
            | b"UN"
            | b"UR"
            | b"US"
            | b"UT"
            | b"UV"
    )
}

fn long_vr(vr: [u8; 2]) -> bool {
    matches!(
        &vr,
        b"OB"
            | b"OD"
            | b"OF"
            | b"OL"
            | b"OV"
            | b"OW"
            | b"SQ"
            | b"UC"
            | b"UR"
            | b"UT"
            | b"UN"
            | b"SV"
            | b"UV"
    )
}

impl<R: Read + Seek> Scanner<'_, R> {
    fn need(&self, n: u64) -> Result<()> {
        if self.pos.checked_add(n).is_none_or(|e| e > self.len) {
            Err(DicomError::TruncatedData)
        } else {
            Ok(())
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<()> {
        self.need(buf.len() as u64)?;
        self.r.read_exact(buf)?;
        self.pos += buf.len() as u64;
        Ok(())
    }

    fn u16(&mut self) -> Result<u16> {
        let mut b = [0u8; 2];
        self.read(&mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn u32(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        self.read(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn tag(&mut self) -> Result<(u16, u16)> {
        Ok((self.u16()?, self.u16()?))
    }

    fn skip(&mut self, n: u64) -> Result<()> {
        self.need(n)?;
        if n > 0 {
            let delta = i64::try_from(n).map_err(|_| DicomError::ArithmeticOverflow)?;
            self.r.seek_relative(delta)?;
            self.pos += n;
        }
        Ok(())
    }

    fn rewind(&mut self, n: u64) -> Result<()> {
        let delta = i64::try_from(n).map_err(|_| DicomError::ArithmeticOverflow)?;
        self.r.seek_relative(-delta)?;
        self.pos -= n;
        Ok(())
    }

    fn budget(&self) -> Result<()> {
        if let Some(start) = self.in_groups {
            return ReadLimits::check(
                LimitKind::MetadataBytes,
                self.group_bytes + self.pos.saturating_sub(start),
                self.limits.max_functional_group_bytes,
            );
        }
        ReadLimits::check(
            LimitKind::MetadataBytes,
            self.pos
                .saturating_sub(self.dataset_offset + self.group_bytes),
            self.limits.max_metadata_bytes,
        )
    }

    fn count_element(&mut self) -> Result<()> {
        let (seen, max) = if self.in_groups.is_some() {
            (
                &mut self.group_elements,
                self.limits.max_functional_group_elements,
            )
        } else {
            (&mut self.elements_seen, self.limits.max_data_elements)
        };
        *seen += 1;
        ReadLimits::check(LimitKind::DataElements, *seen, u64::from(max))
    }

    fn explicit_vr(&mut self) -> Result<[u8; 2]> {
        let mut vr = [0u8; 2];
        self.read(&mut vr)?;
        if !known_vr(vr) {
            return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
        }
        Ok(vr)
    }

    /// File meta information (group 0002, always Explicit VR Little Endian).
    fn file_meta(&mut self) -> Result<TransferSyntax> {
        let mut ts = None;
        let mut group_end: Option<u64> = None;
        loop {
            if group_end.is_some_and(|e| self.pos >= e) || self.pos + 8 > self.len {
                break;
            }
            let (g, e) = self.tag()?;
            if g != 0x0002 {
                self.rewind(4)?;
                break;
            }
            let vr = self
                .explicit_vr()
                .map_err(|_| DicomError::InvalidMetaHeader)?;
            let length = if long_vr(vr) {
                self.skip(2)?;
                self.u32()?
            } else {
                u32::from(self.u16()?)
            };
            if length == UNDEFINED {
                return Err(DicomError::InvalidMetaHeader);
            }
            self.budget()?;
            self.need(u64::from(length))?;
            match (e, &vr) {
                (0x0000, b"UL") if length == 4 && group_end.is_none() => {
                    let l = self.u32()?;
                    group_end = Some(self.pos + u64::from(l));
                }
                (0x0010, _) => {
                    if length == 0 || length > 128 {
                        return Err(DicomError::InvalidMetaHeader);
                    }
                    let mut buf = [0u8; 128];
                    let n = length as usize;
                    self.read(&mut buf[..n])?;
                    let uid = core::str::from_utf8(&buf[..n])
                        .map_err(|_| DicomError::InvalidMetaHeader)?;
                    ts = Some(TransferSyntax::from_uid(uid));
                }
                _ => self.skip(u64::from(length))?,
            }
        }
        ts.ok_or(DicomError::InvalidMetaHeader)
    }

    /// The same dictionary lookup the back end uses for Implicit VR (same crate version).
    fn dictionary_vr(&self, tag: (u16, u16)) -> Option<VR> {
        StandardDataDictionary
            .by_tag(Tag(tag.0, tag.1))
            .map(|e| e.vr().relaxed())
    }

    fn is_sequence_implicit(&mut self, tag: (u16, u16), length: u32) -> Result<bool> {
        let vr = self.dictionary_vr(tag);
        match vr {
            Some(VR::SQ) => Ok(true),
            Some(_) => Ok(false),
            // Unknown/private tag: if the first 4 bytes are an Item tag, count it as a sequence.
            None if length >= 8 => {
                self.need(4)?;
                let mut peek = [0u8; 4];
                self.r.read_exact(&mut peek)?;
                self.r.seek_relative(-4)?;
                Ok(peek == [0xFE, 0xFF, 0x00, 0xE0])
            }
            None => Ok(false),
        }
    }

    fn vr_length(&mut self, implicit: bool) -> Result<(Option<[u8; 2]>, u32)> {
        if implicit {
            return Ok((None, self.u32()?));
        }
        let vr = self.explicit_vr()?;
        let length = if long_vr(vr) {
            self.skip(2)?;
            self.u32()?
        } else {
            u32::from(self.u16()?)
        };
        Ok((Some(vr), length))
    }

    /// Checks the length of the value against its container and walks over it.
    fn skip_value(&mut self, element: Element, container_end: u64, depth: u32) -> Result<()> {
        let Element {
            id,
            vr,
            length,
            implicit,
        } = element;
        if length == UNDEFINED {
            // Undefined length: sequence (SQ/UN) or nested encapsulated OB/OW fragments. For
            // any other VR, how the back end will interpret it is ambiguous: it is rejected.
            let kind = match vr {
                Some(v) if &v == b"SQ" => Undefined::Sequence,
                Some(v) if &v == b"UN" => Undefined::Unknown,
                Some(v) if &v == b"OB" || &v == b"OW" => Undefined::Fragments,
                Some(_) => {
                    return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
                }
                None => match self.dictionary_vr((id.0, id.1)) {
                    Some(VR::SQ) => Undefined::Sequence,
                    None => Undefined::Unknown,
                    Some(VR::OB | VR::OW) => Undefined::Fragments,
                    Some(_) => {
                        return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
                    }
                },
            };
            match kind {
                // A sequence inside UN is encoded as Implicit VR LE (Part 5).
                Undefined::Unknown => self.sequence(End::File, true, depth + 1, true)?,
                Undefined::Sequence => self.sequence(End::File, implicit, depth + 1, true)?,
                Undefined::Fragments => self.fragments()?,
            }
        } else {
            let value_end = self
                .pos
                .checked_add(u64::from(length))
                .ok_or(DicomError::ArithmeticOverflow)?;
            if value_end > self.len {
                return Err(DicomError::TruncatedData);
            }
            if value_end > container_end {
                return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
            }
            let is_seq = match vr {
                Some(v) => &v == b"SQ",
                None => self.is_sequence_implicit((id.0, id.1), length)?,
            };
            if is_seq {
                self.sequence(End::At(value_end), implicit, depth + 1, false)?;
            } else {
                self.skip(u64::from(length))?;
            }
        }
        Ok(())
    }

    /// Walks the element sequence. At the top level it stops at the PixelData family.
    fn elements(
        &mut self,
        end: End,
        implicit: bool,
        depth: u32,
        top: bool,
    ) -> Result<Option<PixelDataInfo>> {
        let (mut offset_table, mut length_table) = (None, None);
        loop {
            match end {
                End::File | End::At(_) => {
                    let limit = if let End::At(e) = end { e } else { self.len };
                    if self.pos == limit {
                        return Ok(None);
                    }
                    if self.pos > limit {
                        return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
                    }
                }
                End::UntilItemDelimiter => {}
            }
            self.budget()?;
            let header_offset = self.pos;
            let (g, e) = self.tag()?;
            if end_is_delim(end) && (g, e) == ITEM_DELIM {
                self.skip(4)?;
                return Ok(None);
            }
            if g == 0xFFFE {
                return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
            }
            let (vr, length) = self.vr_length(implicit)?;
            let id = TagId(g, e);
            if top && matches!(id, PIXEL_DATA | FLOAT_PIXEL_DATA | DOUBLE_FLOAT_PIXEL_DATA) {
                return Ok(Some(PixelDataInfo {
                    tag: id,
                    header_offset,
                    value_offset: self.pos,
                    length: (length != UNDEFINED).then_some(length),
                    extended_offsets: offset_table.is_some(),
                    extended_lengths: length_table.is_some(),
                    offset_table,
                    length_table,
                }));
            }
            // An undefined length is kept as such: it cannot match any frame count.
            if top && id == TagId(0x7FE0, 0x0001) {
                offset_table = Some((self.pos, length));
            }
            if top && id == TagId(0x7FE0, 0x0002) {
                length_table = Some((self.pos, length));
            }
            self.count_element()?;
            let container_end = if let End::At(e) = end { e } else { self.len };
            let element = Element {
                id,
                vr,
                length,
                implicit,
            };
            if !(top && self.capture(element, container_end, depth, header_offset)?) {
                self.skip_value(element, container_end, depth)?;
                if top && unread(id, vr) {
                    self.groups.leave_out(header_offset, self.pos);
                }
            }
            // Once the value is consumed: the budget is also applied at the end of the file or
            // container (otherwise the last element could carry a value exceeding the budget).
            self.budget()?;
        }
    }

    /// Nested encapsulated (undefined-length OB/OW) value: fragments with defined lengths.
    fn fragments(&mut self) -> Result<()> {
        loop {
            self.budget()?;
            let tag = self.tag()?;
            let length = self.u32()?;
            if tag == SEQ_DELIM {
                return if length == 0 {
                    Ok(())
                } else {
                    Err(DicomError::InvalidDicom(InvalidReason::MalformedElement))
                };
            }
            if tag != ITEM || length == UNDEFINED {
                return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
            }
            self.skip(u64::from(length))?;
        }
    }

    /// Sequence body: Items and, if undefined, the sequence delimiter.
    fn sequence(&mut self, end: End, implicit: bool, depth: u32, undefined: bool) -> Result<()> {
        ReadLimits::check(
            LimitKind::SequenceDepth,
            u64::from(depth),
            u64::from(self.limits.max_sequence_depth),
        )?;
        loop {
            if let End::At(e) = end {
                if self.pos == e {
                    return Ok(());
                }
                if self.pos > e {
                    return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
                }
            }
            self.budget()?;
            let tag = self.tag()?;
            let length = self.u32()?;
            if tag == SEQ_DELIM {
                return if undefined && length == 0 {
                    Ok(())
                } else {
                    Err(DicomError::InvalidDicom(InvalidReason::MalformedElement))
                };
            }
            if tag != ITEM {
                return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
            }
            if length == UNDEFINED {
                self.elements(End::UntilItemDelimiter, implicit, depth, false)?;
            } else {
                let item_end = self
                    .pos
                    .checked_add(u64::from(length))
                    .ok_or(DicomError::ArithmeticOverflow)?;
                if item_end > self.len {
                    return Err(DicomError::TruncatedData);
                }
                if let End::At(e) = end
                    && item_end > e
                {
                    return Err(DicomError::InvalidDicom(InvalidReason::MalformedElement));
                }
                self.elements(End::At(item_end), implicit, depth, false)?;
            }
        }
    }
}

fn end_is_delim(end: End) -> bool {
    matches!(end, End::UntilItemDelimiter)
}

/// Validates the file structure and finds the PixelData position. `len` is the file length; the
/// caller must have already checked `limits.max_file_bytes`.
pub(crate) fn scan<R: Read + Seek>(
    r: &mut BufReader<R>,
    len: u64,
    limits: &ReadLimits,
) -> Result<Layout> {
    if len == 0 {
        return Err(DicomError::InvalidDicom(InvalidReason::EmptyFile));
    }
    r.seek(SeekFrom::Start(0))?;
    let mut s = Scanner {
        r,
        pos: 0,
        len,
        limits: *limits,
        dataset_offset: 0,
        elements_seen: 0,
        groups: Groups::default(),
        group_bytes: 0,
        group_elements: 0,
        in_groups: None,
    };
    if len < 132 {
        return Err(DicomError::InvalidDicom(InvalidReason::NotPart10));
    }
    let mut head = [0u8; 132];
    s.read(&mut head)?;
    if &head[128..] != b"DICM" {
        return Err(DicomError::InvalidDicom(InvalidReason::NotPart10));
    }
    s.dataset_offset = s.pos;
    let transfer_syntax = s.file_meta()?;
    s.dataset_offset = s.pos;
    if !transfer_syntax.walkable() {
        return Ok(Layout {
            transfer_syntax,
            pixel: None,
            metadata_end: s.pos,
            groups: Groups::default(),
        });
    }
    let implicit = transfer_syntax.implicit();
    let pixel = s.elements(End::File, implicit, 0, true)?;
    Ok(Layout {
        transfer_syntax,
        pixel,
        metadata_end: pixel.map_or(s.pos, |p| p.header_offset),
        groups: s.groups,
    })
}
