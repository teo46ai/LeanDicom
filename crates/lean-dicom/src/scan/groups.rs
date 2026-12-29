//! Values of the functional groups (PS3.3 2026e C.7.6.16) and of the Dimension Index Sequence
//! (C.7.6.17), collected while the structure is walked.
//!
//! One [`Record`] per frame holds only the values this program uses; everything else is walked over.
//! A macro that is absent is `None`. A macro that is present without a value keeps its place with
//! empty fields, so that "shared by all frames" and "stated for this frame" can be compared.

use std::collections::HashSet;
use std::io::{Read, Seek};
use std::sync::Arc;

use dicom_core::header::VR;

use super::{Element, End, ITEM, ITEM_DELIM, SEQ_DELIM, Scanner, UNDEFINED};
use crate::error::{DicomError, InvalidReason, LimitKind, Result, TagId};
use crate::limits::ReadLimits;

const SHARED: TagId = TagId(0x5200, 0x9229);
const PER_FRAME: TagId = TagId(0x5200, 0x9230);
const DIMENSIONS: TagId = TagId(0x0020, 0x9222);
/// A longer value of a known attribute is not read; the attribute then counts as unreadable.
const MAX_VALUE: u32 = 4096;
/// More dimensions than any real object declares; bounds the memory per frame.
const MAX_DIMENSIONS: usize = 32;

macro_rules! tags {
    ($($name:ident = $g:literal, $e:literal;)*) => { $(pub(crate) const $name: TagId = TagId($g, $e);)* };
}
tags! {
    MEASURES = 0x0028, 0x9110; SPACING = 0x0028, 0x0030; THICKNESS = 0x0018, 0x0050;
    BETWEEN = 0x0018, 0x0088;
    PLANE_POSITION = 0x0020, 0x9113; POSITION = 0x0020, 0x0032;
    PLANE_ORIENTATION = 0x0020, 0x9116; ORIENTATION = 0x0020, 0x0037;
    TRANSFORM = 0x0028, 0x9145; INTERCEPT = 0x0028, 0x1052; SLOPE = 0x0028, 0x1053;
    RESCALE_TYPE = 0x0028, 0x1054;
    VOI = 0x0028, 0x9132; CENTER = 0x0028, 0x1050; WIDTH = 0x0028, 0x1051;
    EXPLANATION = 0x0028, 0x1055; VOI_FUNCTION = 0x0028, 0x1056;
    CONTENT = 0x0020, 0x9111; FRAME_ACQUISITION = 0x0020, 0x9156;
    REFERENCE_TIME = 0x0018, 0x9151; ACQUISITION_TIME = 0x0018, 0x9074;
    INDEX_VALUES = 0x0020, 0x9157; TEMPORAL_INDEX = 0x0020, 0x9128; STACK_ID = 0x0020, 0x9056;
    IN_STACK = 0x0020, 0x9057;
    CT_FRAME_TYPE = 0x0018, 0x9329; MR_FRAME_TYPE = 0x0018, 0x9226; FRAME_TYPE = 0x0008, 0x9007;
    PIXEL_PRESENTATION = 0x0008, 0x9205; VOLUMETRIC = 0x0008, 0x9206;
    COMPLEX = 0x0008, 0x9208;
    CARDIAC = 0x0018, 0x9118; CARDIAC_PERCENT = 0x0020, 0x9241; CARDIAC_DELAY = 0x0020, 0x9153;
    RESPIRATORY = 0x0020, 0x9253; RESPIRATORY_PERCENT = 0x0020, 0x9245;
    RESPIRATORY_DELAY = 0x0020, 0x9255;
    TEMPORAL = 0x0020, 0x9310; TIME_OFFSET = 0x0020, 0x930D;
    CONTRAST = 0x0018, 0x9341; CONTRAST_PHASE = 0x0018, 0x9344;
    MR_ECHO = 0x0018, 0x9114; EFFECTIVE_TE = 0x0018, 0x9082;
    MR_TIMING = 0x0018, 0x9112; TR = 0x0018, 0x0080; FLIP = 0x0018, 0x1314;
    ECHO_TRAIN = 0x0018, 0x0091;
    MR_MODIFIER = 0x0018, 0x9115; INVERSION_TIMES = 0x0018, 0x9079;
    MR_IMAGING = 0x0018, 0x9006; BANDWIDTH = 0x0018, 0x0095;
    MR_AVERAGES = 0x0018, 0x9119; AVERAGES = 0x0018, 0x0083;
    MR_DIFFUSION = 0x0018, 0x9117; B_VALUE = 0x0018, 0x9087; DIRECTIONALITY = 0x0018, 0x9075;
    DIRECTIONS = 0x0018, 0x9076; DIRECTION = 0x0018, 0x9089; B_MATRIX = 0x0018, 0x9601;
    MR_VELOCITY = 0x0018, 0x9197; VELOCITY_DIRECTION = 0x0018, 0x9090;
    VELOCITY_MAX = 0x0018, 0x9217;
    CT_EXPOSURE = 0x0018, 0x9321; EXPOSURE_MS = 0x0018, 0x9328; CURRENT_MA = 0x0018, 0x9330;
    EXPOSURE_MAS = 0x0018, 0x9332; CTDI_VOL = 0x0018, 0x9345;
    CT_XRAY = 0x0018, 0x9325; KVP = 0x0018, 0x0060;
    CT_TABLE = 0x0018, 0x9308; PITCH = 0x0018, 0x9311;
    CT_ENERGY = 0x0018, 0x9364; MONO_ENERGY = 0x0018, 0x937C;
    REAL_WORLD = 0x0040, 0x9096;
    INDEX_POINTER = 0x0020, 0x9165; GROUP_POINTER = 0x0020, 0x9167;
    ORGANIZATION = 0x0020, 0x9164; DIMENSION_LABEL = 0x0020, 0x9421;
}

/// The macros a record can hold; the bit number in `Record::present`.
const MACROS: [TagId; 24] = [
    MEASURES,
    PLANE_POSITION,
    PLANE_ORIENTATION,
    TRANSFORM,
    VOI,
    CONTENT,
    CT_FRAME_TYPE,
    MR_FRAME_TYPE,
    CARDIAC,
    RESPIRATORY,
    TEMPORAL,
    CONTRAST,
    MR_ECHO,
    MR_TIMING,
    MR_MODIFIER,
    MR_IMAGING,
    MR_AVERAGES,
    MR_DIFFUSION,
    MR_VELOCITY,
    CT_EXPOSURE,
    CT_XRAY,
    CT_TABLE,
    CT_ENERGY,
    REAL_WORLD,
];
/// Several Items are normal here (several agents, X-ray sources, mappings).
const REPEATABLE: [TagId; 5] = [CONTRAST, CT_EXPOSURE, CT_XRAY, CT_ENERGY, REAL_WORLD];

/// Diffusion values of a frame. A b-value of 0 has no direction; that is not an error.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Diffusion {
    pub b: Option<f64>,
    /// DIRECTIONAL, BMATRIX, ISOTROPIC or NONE.
    pub directionality: Option<Arc<str>>,
    pub direction: Option<[f64; 3]>,
    /// XX, XY, XZ, YY, YZ, ZZ.
    pub matrix: Option<[f64; 6]>,
}

/// The values one Item of a functional group sequence states.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Record {
    /// Macros present in the Item (bit number: place in `MACROS`).
    pub(crate) present: u32,
    /// Macros with a value that cannot be read, or with more Items than allowed.
    pub(crate) broken: u32,
    pub spacing: Option<[f64; 2]>,
    pub thickness: Option<f64>,
    pub between: Option<f64>,
    pub position: Option<[f64; 3]>,
    pub orientation: Option<[f64; 6]>,
    pub slope: Option<f64>,
    pub intercept: Option<f64>,
    pub rescale_type: Option<Arc<str>>,
    pub centers: Box<[f64]>,
    pub widths: Box<[f64]>,
    pub explanations: Option<Arc<str>>,
    pub voi_function: Option<Arc<str>>,
    pub acquisition_number: Option<u32>,
    pub reference_time: Option<Arc<str>>,
    pub acquisition_time: Option<Arc<str>>,
    pub index_values: Box<[u32]>,
    pub temporal_index: Option<u32>,
    pub stack_id: Option<Arc<str>>,
    pub in_stack: Option<u32>,
    pub frame_type: Option<Arc<str>>,
    pub complex: Option<Arc<str>>,
    pub presentation: Option<Arc<str>>,
    pub volumetric: Option<Arc<str>>,
    pub cardiac_percent: Option<f64>,
    pub cardiac_delay: Option<f64>,
    pub respiratory_percent: Option<f64>,
    pub respiratory_delay: Option<f64>,
    pub time_offset: Option<f64>,
    pub contrast_phase: Option<Arc<str>>,
    pub echo_time: Option<f64>,
    pub tr: Option<f64>,
    pub flip: Option<f64>,
    pub echo_train: Option<f64>,
    pub inversion: Box<[f64]>,
    pub bandwidth: Option<f64>,
    pub averages: Option<f64>,
    pub diffusion: Option<Box<Diffusion>>,
    pub velocity: Option<Box<([f64; 3], Option<f64>)>>,
    pub exposure_ms: Option<f64>,
    pub current_ma: Option<f64>,
    pub exposure_mas: Option<f64>,
    pub ctdi_vol: Option<f64>,
    pub kvp: Option<f64>,
    pub pitch: Option<f64>,
    pub energy: Option<f64>,
}

fn bit(id: TagId) -> Option<u32> {
    MACROS.iter().position(|m| *m == id).map(|i| 1 << i)
}

impl Record {
    pub(crate) fn has(&self, id: TagId) -> bool {
        bit(id).is_some_and(|b| self.present & b != 0)
    }
    pub(crate) fn is_broken(&self, id: TagId) -> bool {
        bit(id).is_some_and(|b| self.broken & b != 0)
    }
}

/// One Item of the Dimension Index Sequence.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dimension {
    pub pointer: Option<TagId>,
    pub group: Option<TagId>,
    pub organization: Option<Arc<str>>,
    pub label: Option<Arc<str>>,
}

/// What the scanner collected at the top level.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Groups {
    /// Items of the Shared Functional Groups Sequence (one in a valid object).
    pub shared: Vec<Record>,
    /// Items of the Per-Frame Functional Groups Sequence, in frame order.
    pub frames: Vec<Record>,
    pub dimensions: Vec<Dimension>,
    /// Ascending file ranges (element header to end of value) the back end does not get: the two
    /// sequences and what nothing asks for.
    pub(crate) ranges: Vec<(u64, u64)>,
    /// One of the two sequences was read.
    pub(crate) found: bool,
    /// The Dimension Index Sequence cannot be read as such.
    pub(crate) bad_dimensions: bool,
}

impl Groups {
    /// Neighbouring elements become one range.
    pub(super) fn leave_out(&mut self, from: u64, to: u64) {
        match self.ranges.last_mut() {
            Some(last) if last.1 == from => last.1 = to,
            _ => self.ranges.push((from, to)),
        }
    }
}

macro_rules! fields {
    ($($($id:ident)|+: $($field:ident)+;)*) => {
        fn differs(a: &Record, b: &Record, id: TagId) -> bool {
            match id {
                $($($id)|+ => $(a.$field != b.$field)||+,)*
                _ => false,
            }
        }
        fn adopt(own: &mut Record, shared: &Record, id: TagId) {
            match id {
                $($($id)|+ => { $(own.$field.clone_from(&shared.$field);)+ })*
                _ => {}
            }
        }
    };
}
fields! {
    MEASURES: spacing thickness between;
    PLANE_POSITION: position;
    PLANE_ORIENTATION: orientation;
    TRANSFORM: slope intercept rescale_type;
    VOI: centers widths explanations voi_function;
    CONTENT: acquisition_number reference_time acquisition_time index_values temporal_index
        stack_id in_stack;
    CT_FRAME_TYPE | MR_FRAME_TYPE: frame_type complex presentation volumetric;
    CARDIAC: cardiac_percent cardiac_delay;
    RESPIRATORY: respiratory_percent respiratory_delay;
    TEMPORAL: time_offset;
    CONTRAST: contrast_phase;
    MR_ECHO: echo_time;
    MR_TIMING: tr flip echo_train;
    MR_MODIFIER: inversion;
    MR_IMAGING: bandwidth;
    MR_AVERAGES: averages;
    MR_DIFFUSION: diffusion;
    MR_VELOCITY: velocity;
    CT_EXPOSURE: exposure_ms current_ma exposure_mas ctdi_vol;
    CT_XRAY: kvp;
    CT_TABLE: pitch;
    CT_ENERGY: energy;
}

impl Record {
    /// The values of one frame: its own macros, and the shared ones it does not state itself.
    /// C.7.6.16.1.1 allows a macro in one place only. Stated twice with the same content is
    /// harmless; with different content neither one is believed: the macro counts as broken.
    pub(crate) fn resolve(&self, shared: &Record) -> Record {
        let mut out = self.clone();
        out.broken |= shared.broken;
        for (i, id) in MACROS.into_iter().enumerate() {
            let bit = 1 << i;
            if shared.present & bit == 0 {
                continue;
            }
            if out.present & bit == 0 {
                adopt(&mut out, shared, id);
                out.present |= bit;
            } else if differs(self, shared, id) {
                out.broken |= bit;
            }
        }
        out
    }
}

/// One copy of every repeated text.
#[derive(Default)]
struct Texts(HashSet<Arc<str>>);

impl Texts {
    fn get(&mut self, raw: &[u8]) -> Option<Arc<str>> {
        let text = core::str::from_utf8(raw).ok()?;
        let text = text.trim_matches(|c: char| c == ' ' || c == '\0');
        if text.is_empty() || text.chars().any(char::is_control) {
            return None;
        }
        if let Some(have) = self.0.get(text) {
            return Some(have.clone());
        }
        let new: Arc<str> = Arc::from(text);
        self.0.insert(new.clone());
        Some(new)
    }
}

/// A value of known type. `Err(())`: present, but not readable as that type.
type Value<T> = std::result::Result<T, ()>;

fn decimals(raw: &[u8]) -> Value<Vec<f64>> {
    let text = core::str::from_utf8(raw).map_err(|_| ())?;
    let text = text.trim_matches(|c: char| c == ' ' || c == '\0');
    if text.is_empty() {
        return Ok(Vec::new());
    }
    text.split('\\')
        .map(|v| match v.trim().parse::<f64>() {
            Ok(v) if v.is_finite() => Ok(v),
            _ => Err(()),
        })
        .collect()
}

fn doubles(raw: &[u8]) -> Value<Vec<f64>> {
    let (all, rest) = raw.as_chunks::<8>();
    let all: Vec<f64> = all.iter().map(|b| f64::from_le_bytes(*b)).collect();
    if rest.is_empty() && all.iter().all(|v| v.is_finite()) {
        Ok(all)
    } else {
        Err(())
    }
}

fn singles(raw: &[u8]) -> Value<Vec<f64>> {
    let (all, rest) = raw.as_chunks::<4>();
    let all: Vec<f64> = all
        .iter()
        .map(|b| f64::from(f32::from_le_bytes(*b)))
        .collect();
    if rest.is_empty() && all.iter().all(|v| v.is_finite()) {
        Ok(all)
    } else {
        Err(())
    }
}

fn longs(raw: &[u8]) -> Value<Vec<u32>> {
    let (all, rest) = raw.as_chunks::<4>();
    if rest.is_empty() {
        Ok(all.iter().map(|b| u32::from_le_bytes(*b)).collect())
    } else {
        Err(())
    }
}

fn shorts(raw: &[u8]) -> Value<Vec<u32>> {
    let (all, rest) = raw.as_chunks::<2>();
    if rest.is_empty() {
        let wide = all.iter().map(|b| u32::from(u16::from_le_bytes(*b)));
        Ok(wide.collect())
    } else {
        Err(())
    }
}

fn one<T: Copy>(v: Value<Vec<T>>) -> Value<Option<T>> {
    match v?.as_slice() {
        [] => Ok(None),
        [v] => Ok(Some(*v)),
        _ => Err(()),
    }
}

fn fixed<const N: usize>(v: Value<Vec<f64>>) -> Value<Option<[f64; N]>> {
    let v = v?;
    if v.is_empty() {
        return Ok(None);
    }
    <[f64; N]>::try_from(v).map(Some).map_err(|_| ())
}

fn tag_of(raw: &[u8]) -> Option<TagId> {
    let b = <[u8; 4]>::try_from(raw).ok()?;
    Some(TagId(
        u16::from_le_bytes([b[0], b[1]]),
        u16::from_le_bytes([b[2], b[3]]),
    ))
}

/// Puts one attribute of macro `group` into the record.
fn store(rec: &mut Record, texts: &mut Texts, group: TagId, id: TagId, raw: &[u8]) -> Value<()> {
    // A text that is present but not usable is an error of its macro.
    let mut text = |raw: &[u8]| -> Value<Option<Arc<str>>> {
        if raw.iter().all(|b| matches!(b, b' ' | 0)) {
            return Ok(None);
        }
        texts.get(raw).map(Some).ok_or(())
    };
    match (group, id) {
        (MEASURES, SPACING) => rec.spacing = fixed(decimals(raw))?,
        (MEASURES, THICKNESS) => rec.thickness = one(decimals(raw))?,
        (MEASURES, BETWEEN) => rec.between = one(decimals(raw))?,
        (PLANE_POSITION, POSITION) => rec.position = fixed(decimals(raw))?,
        (PLANE_ORIENTATION, ORIENTATION) => rec.orientation = fixed(decimals(raw))?,
        (TRANSFORM, SLOPE) => rec.slope = one(decimals(raw))?,
        (TRANSFORM, INTERCEPT) => rec.intercept = one(decimals(raw))?,
        (TRANSFORM, RESCALE_TYPE) => rec.rescale_type = text(raw)?,
        (VOI, CENTER) => rec.centers = decimals(raw)?.into(),
        (VOI, WIDTH) => rec.widths = decimals(raw)?.into(),
        // Free text in any character set: an unreadable one is only left out.
        (VOI, EXPLANATION) => rec.explanations = text(raw).ok().flatten(),
        (VOI, VOI_FUNCTION) => rec.voi_function = text(raw)?,
        (CONTENT, FRAME_ACQUISITION) => rec.acquisition_number = one(shorts(raw))?,
        (CONTENT, REFERENCE_TIME) => rec.reference_time = text(raw)?,
        (CONTENT, ACQUISITION_TIME) => rec.acquisition_time = text(raw)?,
        (CONTENT, INDEX_VALUES) => rec.index_values = longs(raw)?.into(),
        (CONTENT, TEMPORAL_INDEX) => rec.temporal_index = one(longs(raw))?,
        (CONTENT, STACK_ID) => rec.stack_id = text(raw)?,
        (CONTENT, IN_STACK) => rec.in_stack = one(longs(raw))?,
        (CT_FRAME_TYPE | MR_FRAME_TYPE, FRAME_TYPE) => rec.frame_type = text(raw)?,
        (CT_FRAME_TYPE | MR_FRAME_TYPE, PIXEL_PRESENTATION) => rec.presentation = text(raw)?,
        (CT_FRAME_TYPE | MR_FRAME_TYPE, VOLUMETRIC) => rec.volumetric = text(raw)?,
        (MR_FRAME_TYPE, COMPLEX) => rec.complex = text(raw)?,
        (CARDIAC, CARDIAC_PERCENT) => rec.cardiac_percent = one(singles(raw))?,
        (CARDIAC, CARDIAC_DELAY) => rec.cardiac_delay = one(doubles(raw))?,
        (RESPIRATORY, RESPIRATORY_PERCENT) => rec.respiratory_percent = one(singles(raw))?,
        (RESPIRATORY, RESPIRATORY_DELAY) => rec.respiratory_delay = one(doubles(raw))?,
        (TEMPORAL, TIME_OFFSET) => rec.time_offset = one(doubles(raw))?,
        (CONTRAST, CONTRAST_PHASE) => rec.contrast_phase = text(raw)?,
        (MR_ECHO, EFFECTIVE_TE) => rec.echo_time = one(doubles(raw))?,
        (MR_TIMING, TR) => rec.tr = one(decimals(raw))?,
        (MR_TIMING, FLIP) => rec.flip = one(decimals(raw))?,
        (MR_TIMING, ECHO_TRAIN) => rec.echo_train = one(decimals(raw))?,
        (MR_MODIFIER, INVERSION_TIMES) => rec.inversion = doubles(raw)?.into(),
        (MR_IMAGING, BANDWIDTH) => rec.bandwidth = one(decimals(raw))?,
        (MR_AVERAGES, AVERAGES) => rec.averages = one(decimals(raw))?,
        (MR_DIFFUSION, B_VALUE) => rec.diffusion.get_or_insert_default().b = one(doubles(raw))?,
        (MR_DIFFUSION, DIRECTIONALITY) => {
            rec.diffusion.get_or_insert_default().directionality = text(raw)?;
        }
        (DIRECTIONS, DIRECTION) => {
            rec.diffusion.get_or_insert_default().direction = fixed(doubles(raw))?;
        }
        (B_MATRIX, TagId(0x0018, e @ 0x9602..=0x9607)) => {
            let matrix = &mut rec.diffusion.get_or_insert_default().matrix;
            let at = usize::from(e - 0x9602);
            matrix.get_or_insert([f64::NAN; 6])[at] = one(doubles(raw))?.ok_or(())?;
        }
        (MR_VELOCITY, VELOCITY_DIRECTION) => {
            if let Some(d) = fixed(doubles(raw))? {
                rec.velocity.get_or_insert_default().0 = d;
            }
        }
        (MR_VELOCITY, VELOCITY_MAX) => {
            rec.velocity.get_or_insert_default().1 = one(doubles(raw))?;
        }
        (CT_EXPOSURE, EXPOSURE_MS) => rec.exposure_ms = one(doubles(raw))?,
        (CT_EXPOSURE, CURRENT_MA) => rec.current_ma = one(doubles(raw))?,
        (CT_EXPOSURE, EXPOSURE_MAS) => rec.exposure_mas = one(doubles(raw))?,
        (CT_EXPOSURE, CTDI_VOL) => rec.ctdi_vol = one(doubles(raw))?,
        (CT_XRAY, KVP) => rec.kvp = one(decimals(raw))?,
        (CT_TABLE, PITCH) => rec.pitch = one(doubles(raw))?,
        (CT_ENERGY, MONO_ENERGY) => rec.energy = one(doubles(raw))?,
        _ => {}
    }
    Ok(())
}

/// Several X-ray sources or agents: no single value describes the frame.
fn forget_repeated(rec: &mut Record, group: TagId) {
    match group {
        CT_EXPOSURE => {
            rec.exposure_ms = None;
            rec.current_ma = None;
            rec.exposure_mas = None;
            rec.ctdi_vol = None;
        }
        CT_XRAY => rec.kvp = None,
        CT_ENERGY => rec.energy = None,
        CONTRAST => rec.contrast_phase = None,
        _ => {}
    }
}

fn wanted(group: TagId, id: TagId) -> bool {
    matches!(
        (group, id),
        (MEASURES, SPACING | THICKNESS | BETWEEN)
            | (PLANE_POSITION, POSITION)
            | (PLANE_ORIENTATION, ORIENTATION)
            | (TRANSFORM, SLOPE | INTERCEPT | RESCALE_TYPE)
            | (VOI, CENTER | WIDTH | EXPLANATION | VOI_FUNCTION)
            | (
                CONTENT,
                FRAME_ACQUISITION
                    | REFERENCE_TIME
                    | ACQUISITION_TIME
                    | INDEX_VALUES
                    | TEMPORAL_INDEX
                    | STACK_ID
                    | IN_STACK
            )
            | (
                CT_FRAME_TYPE | MR_FRAME_TYPE,
                FRAME_TYPE | PIXEL_PRESENTATION | VOLUMETRIC | COMPLEX
            )
            | (CARDIAC, CARDIAC_PERCENT | CARDIAC_DELAY)
            | (RESPIRATORY, RESPIRATORY_PERCENT | RESPIRATORY_DELAY)
            | (TEMPORAL, TIME_OFFSET)
            | (CONTRAST, CONTRAST_PHASE)
            | (MR_ECHO, EFFECTIVE_TE)
            | (MR_TIMING, TR | FLIP | ECHO_TRAIN)
            | (MR_MODIFIER, INVERSION_TIMES)
            | (MR_IMAGING, BANDWIDTH)
            | (MR_AVERAGES, AVERAGES)
            | (MR_DIFFUSION, B_VALUE | DIRECTIONALITY)
            | (DIRECTIONS, DIRECTION)
            | (B_MATRIX, TagId(0x0018, 0x9602..=0x9607))
            | (MR_VELOCITY, VELOCITY_DIRECTION | VELOCITY_MAX)
            | (
                CT_EXPOSURE,
                EXPOSURE_MS | CURRENT_MA | EXPOSURE_MAS | CTDI_VOL
            )
            | (CT_XRAY, KVP)
            | (CT_TABLE, PITCH)
            | (CT_ENERGY, MONO_ENERGY)
    )
}

/// Where the body of a sequence ends, and how its Items are encoded.
#[derive(Clone, Copy)]
struct Body {
    end: End,
    undefined: bool,
    implicit: bool,
}

/// One Item: its end, its encoding and its nesting depth.
#[derive(Clone, Copy)]
struct Item {
    end: End,
    implicit: bool,
    depth: u32,
}

fn malformed() -> DicomError {
    DicomError::InvalidDicom(InvalidReason::MalformedElement)
}

impl<R: Read + Seek> Scanner<'_, R> {
    /// Reads the element if it is one of the three known sequences. `false`: nothing was consumed.
    pub(super) fn capture(
        &mut self,
        element: Element,
        container_end: u64,
        depth: u32,
        header: u64,
    ) -> Result<bool> {
        if !matches!(element.id, SHARED | PER_FRAME | DIMENSIONS) {
            return Ok(false);
        }
        let Some(body) = self.body_of(element, container_end)? else {
            // Not encoded as a sequence: the structure is walked as before and stays unread.
            if element.id == DIMENSIONS {
                self.groups.bad_dimensions = true;
            }
            return Ok(false);
        };
        if element.id == DIMENSIONS {
            self.dimensions(body, depth)?;
            return Ok(true);
        }
        let again = match element.id {
            SHARED => !self.groups.shared.is_empty(),
            _ => !self.groups.frames.is_empty(),
        };
        if again {
            return Err(malformed());
        }
        self.in_groups = Some(self.pos);
        let start = self.pos;
        let records = self.records(body, depth)?;
        self.budget()?;
        self.group_bytes += self.pos - start;
        self.in_groups = None;
        self.groups.leave_out(header, self.pos);
        self.groups.found = true;
        if element.id == SHARED {
            self.groups.shared = records;
        } else {
            self.groups.frames = records;
        }
        Ok(true)
    }

    /// `None`: the element is not a sequence. The length is checked against the container.
    fn body_of(&mut self, e: Element, container_end: u64) -> Result<Option<Body>> {
        let known = || self.dictionary_vr((e.id.0, e.id.1)) == Some(VR::SQ);
        // A sequence inside UN is encoded as Implicit VR LE (PS3.5 6.2.2).
        let implicit = match e.vr {
            Some(v) if &v == b"SQ" => e.implicit,
            Some(v) if &v == b"UN" && known() => true,
            None if known() => e.implicit,
            _ => return Ok(None),
        };
        if e.length == UNDEFINED {
            return Ok(Some(Body {
                end: End::File,
                undefined: true,
                implicit,
            }));
        }
        let end = self.value_end(e.length, container_end)?;
        Ok(Some(Body {
            end: End::At(end),
            undefined: false,
            implicit,
        }))
    }

    fn value_end(&self, length: u32, container_end: u64) -> Result<u64> {
        let end = self
            .pos
            .checked_add(u64::from(length))
            .ok_or(DicomError::ArithmeticOverflow)?;
        if end > self.len {
            return Err(DicomError::TruncatedData);
        }
        if end > container_end {
            return Err(malformed());
        }
        Ok(end)
    }

    /// Calls `f` for every Item; `f` must consume the Item.
    fn each_item(
        &mut self,
        body: Body,
        depth: u32,
        f: &mut dyn FnMut(&mut Self, Item) -> Result<()>,
    ) -> Result<()> {
        ReadLimits::check(
            LimitKind::SequenceDepth,
            u64::from(depth),
            u64::from(self.limits.max_sequence_depth),
        )?;
        loop {
            if let End::At(e) = body.end {
                if self.pos == e {
                    return Ok(());
                }
                if self.pos > e {
                    return Err(malformed());
                }
            }
            self.budget()?;
            let tag = self.tag()?;
            let length = self.u32()?;
            if tag == SEQ_DELIM {
                return if body.undefined && length == 0 {
                    Ok(())
                } else {
                    Err(malformed())
                };
            }
            if tag != ITEM {
                return Err(malformed());
            }
            let end = if length == UNDEFINED {
                End::UntilItemDelimiter
            } else {
                let limit = if let End::At(e) = body.end {
                    e
                } else {
                    self.len
                };
                End::At(self.value_end(length, limit)?)
            };
            f(
                self,
                Item {
                    end,
                    implicit: body.implicit,
                    depth,
                },
            )?;
        }
    }

    /// Calls `f` for every element of the Item; if `f` returns `false`, the value is walked over.
    fn each_element(
        &mut self,
        item: Item,
        f: &mut dyn FnMut(&mut Self, Element, u64) -> Result<bool>,
    ) -> Result<()> {
        loop {
            if let End::At(e) = item.end {
                if self.pos == e {
                    return Ok(());
                }
                if self.pos > e {
                    return Err(malformed());
                }
            }
            self.budget()?;
            let (g, e) = self.tag()?;
            if matches!(item.end, End::UntilItemDelimiter) && (g, e) == ITEM_DELIM {
                return self.skip(4);
            }
            if g == 0xFFFE {
                return Err(malformed());
            }
            let (vr, length) = self.vr_length(item.implicit)?;
            self.count_element()?;
            let container = if let End::At(e) = item.end {
                e
            } else {
                self.len
            };
            let element = Element {
                id: TagId(g, e),
                vr,
                length,
                implicit: item.implicit,
            };
            if !f(self, element, container)? {
                self.skip_value(element, container, item.depth)?;
            }
        }
    }

    /// The bytes of a short value. `None`: too long to be the expected attribute (nothing consumed).
    fn short_value(&mut self, e: Element, container_end: u64) -> Result<Option<Vec<u8>>> {
        if e.length == UNDEFINED || e.length > MAX_VALUE {
            return Ok(None);
        }
        self.value_end(e.length, container_end)?;
        let mut raw = vec![0u8; e.length as usize];
        self.read(&mut raw)?;
        Ok(Some(raw))
    }

    fn records(&mut self, body: Body, depth: u32) -> Result<Vec<Record>> {
        let max = self.limits.max_frames;
        let mut out: Vec<Record> = Vec::new();
        let mut texts = Texts::default();
        self.each_item(body, depth + 1, &mut |s, item| {
            ReadLimits::check(LimitKind::Frames, out.len() as u64 + 1, u64::from(max))?;
            let mut rec = Record::default();
            s.each_element(item, &mut |s, e, container| {
                let Some(b) = bit(e.id) else {
                    return Ok(false);
                };
                // The same macro twice in one Item: no rule says which one counts.
                if rec.present & b != 0 {
                    rec.broken |= b;
                    return Ok(false);
                }
                rec.present |= b;
                let Some(inner) = s.body_of(e, container)? else {
                    rec.broken |= b;
                    return Ok(false);
                };
                s.macro_items(inner, item.depth + 1, e.id, b, &mut rec, &mut texts)?;
                Ok(true)
            })?;
            out.push(rec);
            Ok(())
        })?;
        out.shrink_to_fit();
        Ok(out)
    }

    fn macro_items(
        &mut self,
        body: Body,
        depth: u32,
        group: TagId,
        mark: u32,
        rec: &mut Record,
        texts: &mut Texts,
    ) -> Result<()> {
        let mut items = 0u32;
        self.each_item(body, depth, &mut |s, item| {
            items += 1;
            if items == 2 && !REPEATABLE.contains(&group) {
                rec.broken |= mark;
            }
            let first = items == 1;
            s.each_element(item, &mut |s, e, container| {
                if group == MR_DIFFUSION && matches!(e.id, DIRECTIONS | B_MATRIX) {
                    let Some(inner) = s.body_of(e, container)? else {
                        rec.broken |= mark;
                        return Ok(false);
                    };
                    s.macro_items(inner, item.depth + 1, e.id, mark, rec, texts)?;
                    return Ok(true);
                }
                if !first || !wanted(group, e.id) {
                    return Ok(false);
                }
                let Some(raw) = s.short_value(e, container)? else {
                    rec.broken |= mark;
                    return Ok(false);
                };
                if store(rec, texts, group, e.id, &raw).is_err() {
                    rec.broken |= mark;
                }
                Ok(true)
            })
        })?;
        if items > 1 {
            forget_repeated(rec, group);
        }
        Ok(())
    }

    fn dimensions(&mut self, body: Body, depth: u32) -> Result<()> {
        let mut out: Vec<Dimension> = Vec::new();
        let mut bad = false;
        let mut texts = Texts::default();
        self.each_item(body, depth + 1, &mut |s, item| {
            let mut d = Dimension::default();
            s.each_element(item, &mut |s, e, container| {
                if !matches!(
                    e.id,
                    INDEX_POINTER | GROUP_POINTER | ORGANIZATION | DIMENSION_LABEL
                ) {
                    return Ok(false);
                }
                let Some(raw) = s.short_value(e, container)? else {
                    bad = true;
                    return Ok(false);
                };
                match e.id {
                    INDEX_POINTER => d.pointer = tag_of(&raw),
                    GROUP_POINTER => d.group = tag_of(&raw),
                    ORGANIZATION => d.organization = texts.get(&raw),
                    _ => d.label = texts.get(&raw),
                }
                Ok(true)
            })?;
            bad |= d.pointer.is_none() || out.len() >= MAX_DIMENSIONS;
            if out.len() < MAX_DIMENSIONS {
                out.push(d);
            }
            Ok(())
        })?;
        self.groups.dimensions = out;
        self.groups.bad_dimensions |= bad;
        Ok(())
    }
}
