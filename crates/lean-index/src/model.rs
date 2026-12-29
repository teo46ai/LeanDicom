//! Final index model: metadata only. It contains no PixelBuffer or decoded image.
//!
//! Memory layout: Study → Series → StackCandidate → Instance. All instances in a candidate share
//! the same `StackSignature`; therefore SOP class, FoR UID, dimensions, pixel format, range and
//! ImageType are stored once per candidate, NOT per instance. File paths are in
//! `StudyIndex::sources`; an instance carries only `SourceId`.

use std::path::PathBuf;
use std::time::SystemTime;

use lean_dicom::{Calibration, FreeText, TransferSyntax};
use lean_geometry::{GeometryError, ImagePlane, VolumeGeometry};

use crate::progress::ScanId;

/// Order in `StudyIndex::sources` (sorted by path, deterministic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEntry {
    pub path: PathBuf,
    pub file_size: u64,
    pub modified: Option<SystemTime>,
}

/// Identity key. A record with a missing UID is never merged with another record: each gets its own
/// `Unresolved(SourceId)` key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UidKey {
    Uid(Box<str>),
    Unresolved(SourceId),
}

impl UidKey {
    pub fn uid(&self) -> Option<&str> {
        match self {
            Self::Uid(u) => Some(u),
            Self::Unresolved(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageRole {
    /// No signal from ImageType.
    Unspecified,
    Localizer,
    Scanogram,
    Reference,
    /// A DERIVED image is not necessarily non-diagnostic; the label alone says only that it is
    /// derived.
    Derived,
}

/// Technical signature shared by all instances in the same candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct StackSignature {
    pub sop_class: Option<Box<str>>,
    pub modality: Option<Box<str>>,
    pub frame_of_reference: Option<Box<str>>,
    pub rows: u16,
    pub columns: u16,
    pub samples_per_pixel: u16,
    pub photometric: Box<str>,
    pub bits_allocated: u16,
    pub bits_stored: u16,
    pub high_bit: u16,
    pub pixel_representation: u16,
    /// DICOM order: `[row spacing, column spacing]`. Value of the first member of the cluster.
    pub pixel_spacing: Option<[f64; 2]>,
    /// `ImageType` values joined with `\`, upper case.
    pub image_type: Box<str>,
    pub echo_number: Option<i64>,
    pub temporal_position: Option<i64>,
    pub diffusion_b_value: Option<f64>,
    /// Local decoding (uncompressed, single frame, 8/16-bit, single sample) is possible based on
    /// metadata. Pixels are not decoded.
    pub decodable_pixels: bool,
    /// NumberOfFrames of the first member. If >1, the candidate is a single classic multi-frame
    /// clip (single member); its frames are in time order, NOT a spatial slice stack.
    pub frames: u32,
    pub transfer_syntax: TransferSyntax,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackClass {
    SingleImage,
    /// No usable geometry in any instance; can be displayed in InstanceNumber order.
    DisplayableStack,
    /// Geometry valid, regularly spaced. Pixel verification NOT performed.
    RegularVolumeCandidate,
    /// Geometry valid, but spacing is irregular (e.g. a missing intermediate slice).
    IrregularStack,
    MixedOrientation,
    /// Geometry missing or invalid in some instances.
    IncompleteGeometry,
    /// Slices at the same position, copies that cannot be resolved, etc.
    AmbiguousStack,
    UnsupportedPixels,
    IdentityConflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateState {
    Unique,
    /// Other files with the same SOP UID and matching metadata exist; this record is the original
    /// that is kept permanently selected.
    Original,
    /// Same path seen twice.
    DuplicateSource {
        of: SourceId,
    },
    /// Same SOP UID, matching metadata and file size. Binary content equality is NOT PROVEN.
    ProbableDuplicate {
        of: SourceId,
    },
    /// Same SOP UID, identity matches, but secondary metadata differs: no decision could be made.
    UnresolvedDuplicate,
    /// Same SOP UID, but different Study/Series/FoR/SOP class/size/pixel format/geometry.
    IdentityConflict,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstanceRecord {
    pub source: SourceId,
    pub sop_uid: Option<Box<str>>,
    pub instance_number: Option<i64>,
    pub acquisition_number: Option<i64>,
    pub echo_time: Option<f64>,
    pub trigger_time: Option<f64>,
    /// AcquisitionTime, seconds since midnight.
    pub acquisition_time_s: Option<f64>,
    /// Acquisition moment (acquisition order of plans with the same number). Source priority:
    /// `Moment::source`.
    pub acquired: Option<Moment>,
    /// Verified image plane. If `None`, `geometry_problem` gives the reason.
    pub plane: Option<ImagePlane>,
    pub geometry_problem: Option<lean_dicom::GeometryProblem>,
    /// NumberOfFrames (1 if missing).
    pub frames: u32,
    pub calibration: Calibration,
    pub duplicate: DuplicateState,
    /// Values are in Hounsfield units (C++ `mpr_volume.cpp` rule): CT and RescaleType = HU, or no
    /// RescaleType + ImageType ORIGINAL + not LOCALIZER + not multi-energy (in the CT Image module,
    /// RescaleType is mandatory only if it is not HU).
    pub hu_units: bool,
    /// C++ `AcquisitionInfo` (lower-left technical text).
    pub acquisition: lean_dicom::Acquisition,
    /// Frame of the source file, from 0. Always 0 for a classic image and for a clip, whose frames
    /// have no records of their own.
    pub frame: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VolumeInfo {
    pub geometry: VolumeGeometry,
    /// `StackCandidate::instances` indexes, ascending by physical position.
    pub order: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StackCandidate {
    pub signature: StackSignature,
    pub role: ImageRole,
    pub class: StackClass,
    /// In presentation order (axial: top→bottom; otherwise physical; if neither, InstanceNumber
    /// fallback).
    pub instances: Vec<InstanceRecord>,
    /// Reason if stack analysis fails.
    pub geometry_error: Option<GeometryError>,
    /// Filled only for `RegularVolumeCandidate`.
    pub volume: Option<VolumeInfo>,
    /// Records kept out of the stack as `ProbableDuplicate`/`DuplicateSource` (not deleted).
    pub excluded_duplicates: Vec<InstanceRecord>,
    /// Number of distinct AcquisitionNumber values seen in the candidate (NOT an identity or
    /// separation criterion).
    pub distinct_acquisition_numbers: u32,
    /// EchoTime consistency of members. If `Mixed`/`Incomplete`, the candidate is not counted as a
    /// single homogeneous volume (presentation-order access is kept; the volume decision is left
    /// explicitly uncertain).
    pub echo: EchoConsistency,
    /// Only for multi-frame clips: the clip's OWN header fields. Clips under the same
    /// SeriesInstanceUID may have different names; `SeriesRecord` fields come only from the first
    /// instance.
    pub clip: Option<ClipHead>,
    /// Only for frames of Enhanced CT and MR objects.
    pub group: Option<GroupInfo>,
    /// Why the pixels are not shown: every different reason of the members, sorted.
    pub refusals: Vec<&'static str>,
}

/// What separates the groups of one Enhanced object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AxisKind {
    Stack,
    Spacing,
    FrameType,
    /// Magnitude, phase, real, imaginary.
    Component,
    Echo,
    BValue,
    Direction,
    Velocity,
    Energy,
    /// Time points: temporal position, cardiac or respiratory phase.
    Phase,
    Contrast,
    Inversion,
    Flip,
    Repetition,
    Voltage,
    Acquisition,
    /// A dimension this program does not know; its groups give no volume.
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AxisValue {
    pub text: String,
    /// Only for `Phase`: (source, milliseconds). Times of different sources cannot be compared.
    pub time_ms: Option<(usize, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Axis {
    pub kind: AxisKind,
    pub values: Vec<AxisValue>,
}

/// The object states TRUE_COLOR, its frame groups MONOCHROME; the pixels are color.
pub const COLOR_MARKED_GRAY: &str = "color image whose frames are marked as monochrome";

/// Place of a candidate among the groups of its Enhanced object.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupInfo {
    /// Candidates with the same number come from the same object (unique within the index).
    pub object: u32,
    /// The object's own header fields.
    pub head: ClipHead,
    /// Shared by all groups of the object; only axes with more than one value.
    pub axes: std::sync::Arc<[Axis]>,
    /// Value index on every axis. Not every combination has to exist.
    pub at: Box<[u16]>,
    /// Why this group gives no volume although its geometry may be regular.
    pub refused: Option<&'static str>,
    /// Something the user should know about the pixels. It does not change the classification.
    pub note: Option<&'static str>,
    /// A Real World Value Mapping exists and is not applied.
    pub real_world_mapping: bool,
    /// Frames of the object, over all its groups and files.
    pub object_frames: u32,
}

/// The multi-frame clip's own SeriesNumber, SeriesDescription and ProtocolName (display and
/// same-number card only; not identity).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipHead {
    pub series_number: Option<i64>,
    pub description: Option<FreeText>,
    pub protocol: Option<FreeText>,
}

/// EchoTime comparison tolerance (ms). Equivalent decimal forms (`10`, `10.0`, `10.00`) and
/// rounding noise below this limit count as equal; real echo differences (ms order) are caught.
pub const ECHO_TIME_TOLERANCE_MS: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EchoConsistency {
    /// Either all members have the same TE (within tolerance), or none has TE.
    #[default]
    Consistent,
    /// TE values differ beyond tolerance (even under the same EchoNumber).
    Mixed,
    /// Some members have TE, others do not: no decision is possible.
    Incomplete,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeriesRecord {
    pub key: UidKey,
    /// Display only: from the first instance in canonical order. Not an identity.
    pub series_number: Option<i64>,
    pub description: Option<FreeText>,
    /// ProtocolName (same first instance); header fallback.
    pub protocol: Option<FreeText>,
    /// Modality (same first instance).
    pub modality: Option<Box<str>>,
    /// BodyPartExamined (first instance).
    pub body_part: Option<FreeText>,
    pub candidates: Vec<StackCandidate>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StudyRecord {
    pub key: UidKey,
    pub series: Vec<SeriesRecord>,
    /// Local patient tab grouping (opaque summary). Not an identity; study identity is `key`.
    pub patient: StudyPatient,
    /// Display only (tab label): StudyDate (first non-empty) and series modalities.
    pub date: Option<FreeText>,
    pub modalities: Vec<Box<str>>,
    /// Patient/study text; each field is the first non-empty value among the instances (C++
    /// `StudyRecord`).
    pub demographics: lean_dicom::Demographics,
    /// StudyTime (last fallback for the acquisition time).
    pub time: Option<FreeText>,
}

/// Patient group of the study. If instances carry different summaries, or some lack PatientID,
/// `Conflict`: the study is not placed in the same patient tab as any other study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StudyPatient {
    Known(u64),
    Missing,
    Conflict,
}

impl StudyPatient {
    pub fn combine(a: Option<Self>, b: lean_dicom::PatientGroup) -> Self {
        let b = match b {
            lean_dicom::PatientGroup::Key(k) => Self::Known(k),
            lean_dicom::PatientGroup::Missing => Self::Missing,
        };
        match a {
            None => b,
            Some(a) if a == b => a,
            Some(_) => Self::Conflict,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StudyIndex {
    /// Process-unique identity of this index object: analysis results are bound to the source index
    /// (local counters can be the same in different indexes).
    pub uid: u64,
    pub scan: ScanId,
    pub sources: Vec<SourceEntry>,
    pub studies: Vec<StudyRecord>,
}

impl StudyIndex {
    pub fn instance_count(&self) -> usize {
        self.studies
            .iter()
            .flat_map(|s| &s.series)
            .flat_map(|s| &s.candidates)
            .map(|c| c.instances.len() + c.excluded_duplicates.len())
            .sum()
    }

    pub fn source(&self, id: SourceId) -> Option<&SourceEntry> {
        self.sources.get(id.0 as usize)
    }

    pub fn candidates(&self) -> impl Iterator<Item = &StackCandidate> {
        self.studies
            .iter()
            .flat_map(|s| &s.series)
            .flat_map(|s| &s.candidates)
    }
}

/// Acquisition moment of an image. `date` is the calendar day (only if present in DICOM; not
/// invented), `seconds` is seconds since midnight (fractional). `source`: 0 AcquisitionDateTime /
/// AcquisitionDate+Time, 1 ContentDate+Time, 2 SeriesDate+Time. The time zone suffix is ignored
/// (comparison within the same study).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub date: Option<i64>,
    pub seconds: f64,
    pub source: u8,
}

impl Moment {
    /// AcquisitionDateTime first, then AcquisitionDate + AcquisitionTime, ContentDate +
    /// ContentTime, SeriesDate + SeriesTime. If there is no time, that source is skipped; the date
    /// is taken only from the same source.
    pub fn from_tags(g: &lean_dicom::metadata::General) -> Option<Moment> {
        if let Some(dt) = g.acquisition_datetime.as_deref()
            && let Some(m) = parse_dt(dt)
        {
            return Some(m);
        }
        let pairs = [
            (
                g.acquisition_date.as_deref(),
                g.acquisition_time.as_ref(),
                0,
            ),
            (g.content_date.as_deref(), g.content_time.as_ref(), 1),
            (g.series_date.as_deref(), g.series_time.as_ref(), 2),
        ];
        pairs.into_iter().find_map(|(date, time, source)| {
            let seconds = crate::identity::parse_tm(time?.as_str())?;
            Some(Moment {
                date: date.and_then(parse_da),
                seconds,
                source,
            })
        })
    }
}

/// DA `YYYYMMDD` → days since 1970-01-01 (proleptic Gregorian).
pub fn parse_da(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: i64 = s[4..6].parse().ok()?;
    let d: i64 = s[6..8].parse().ok()?;
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days_in = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&m) || d < 1 || d > days_in[(m - 1) as usize] {
        return None;
    }
    // Howard Hinnant, days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// DT `YYYYMMDDHHMMSS.FFFFFF&ZZXX`: if the time part is missing, `None` (no time is invented from
/// the date).
fn parse_dt(s: &str) -> Option<Moment> {
    let s = s.trim();
    let s = s.split(['+', '-']).next()?;
    if s.len() < 10 {
        return None;
    }
    let date = parse_da(s.get(0..8)?)?;
    let seconds = crate::identity::parse_tm(s.get(8..)?)?;
    Some(Moment {
        date: Some(date),
        seconds,
        source: 0,
    })
}

#[cfg(test)]
mod moment_tests {
    use super::*;

    #[test]
    fn dates_and_datetimes_parse_without_inventing_parts() {
        assert_eq!(parse_da("19700101"), Some(0));
        assert_eq!(parse_da("20240229"), Some(19_782));
        assert_eq!(parse_da("20230229"), None);
        assert_eq!(parse_da("2024-02-01"), None);
        let m = parse_dt("20240312235959.5+0300").expect("DT");
        assert_eq!(m.date, parse_da("20240312"));
        assert!((m.seconds - 86_399.5).abs() < 1e-9);
        // Date only: no time is invented.
        assert_eq!(parse_dt("20240312"), None);
        assert!(parse_dt("2024031209").is_some_and(|m| m.seconds == 9.0 * 3600.0));
    }
}
