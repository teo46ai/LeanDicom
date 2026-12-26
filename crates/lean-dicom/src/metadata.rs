//! Field model: conversion from `Dataset` values to our own types. User decision: as in C++,
//! patient and study information is shown on screen; `Demographics` carries the raw text. Tab
//! grouping still uses only the opaque `PatientGroup` summary.

use crate::backend::Dataset;
use crate::calibration::Calibration;
use crate::error::{DicomError, LimitKind, Result, TagId};
use crate::identity::{FreeText, Identity, Uid};
use crate::limits::ReadLimits;
use crate::scan::{Groups, PixelDataInfo};
use crate::transfer_syntax::TransferSyntax;

macro_rules! tags {
    ($($name:ident = $g:literal, $e:literal;)*) => { $(const $name: TagId = TagId($g, $e);)* };
}
tags! {
    STUDY_UID = 0x0020, 0x000D; SERIES_UID = 0x0020, 0x000E; SOP_UID = 0x0008, 0x0018;
    SOP_CLASS = 0x0008, 0x0016; FOR_UID = 0x0020, 0x0052;
    MODALITY = 0x0008, 0x0060; STUDY_DATE = 0x0008, 0x0020; STUDY_TIME = 0x0008, 0x0030;
    SERIES_NUMBER = 0x0020, 0x0011; INSTANCE_NUMBER = 0x0020, 0x0013;
    SERIES_DESC = 0x0008, 0x103E; IMAGE_TYPE = 0x0008, 0x0008; ACQ_NUMBER = 0x0020, 0x0012;
    ACQ_TIME = 0x0008, 0x0032; CHARSET = 0x0008, 0x0005;
    SAMPLES = 0x0028, 0x0002; PHOTOMETRIC = 0x0028, 0x0004; PLANAR = 0x0028, 0x0006;
    FRAMES = 0x0028, 0x0008; ROWS = 0x0028, 0x0010; COLUMNS = 0x0028, 0x0011;
    PIXEL_SPACING = 0x0028, 0x0030; BITS_ALLOCATED = 0x0028, 0x0100; BITS_STORED = 0x0028, 0x0101;
    HIGH_BIT = 0x0028, 0x0102; PIXEL_REPRESENTATION = 0x0028, 0x0103;
    PADDING_VALUE = 0x0028, 0x0120; PADDING_LIMIT = 0x0028, 0x0121;
    WINDOW_CENTER = 0x0028, 0x1050; WINDOW_WIDTH = 0x0028, 0x1051;
    INTERCEPT = 0x0028, 0x1052; SLOPE = 0x0028, 0x1053; RESCALE_TYPE = 0x0028, 0x1054;
    WINDOW_EXPLANATION = 0x0028, 0x1055; VOI_FUNCTION = 0x0028, 0x1056;
    MODALITY_LUT_SEQ = 0x0028, 0x3000; VOI_LUT_SEQ = 0x0028, 0x3010; PRESENTATION_SHAPE = 0x2050, 0x0020;
    PRESENTATION_LUT_SEQ = 0x2050, 0x0010;
    IPP = 0x0020, 0x0032; IOP = 0x0020, 0x0037; SLICE_THICKNESS = 0x0018, 0x0050;
    SPACING_BETWEEN = 0x0018, 0x0088; ANATOMICAL = 0x0010, 0x2210;
    ECHO_NUMBERS = 0x0018, 0x0086; ECHO_TIME = 0x0018, 0x0081; REPETITION_TIME = 0x0018, 0x0080;
    TEMPORAL_POSITION = 0x0020, 0x0100; TRIGGER_TIME = 0x0018, 0x1060; DIFFUSION_B = 0x0018, 0x9087;
    FRAME_INCREMENT = 0x0028, 0x0009; FRAME_TIME = 0x0018, 0x1063; FRAME_TIME_VECTOR = 0x0018, 0x1065;
    SHARED_GROUPS = 0x5200, 0x9229; PER_FRAME_GROUPS = 0x5200, 0x9230; DIMENSION_INDEX = 0x0020, 0x9222;
    MASK_SUBTRACTION = 0x0028, 0x6100; LOSSY = 0x0028, 0x2110;
    RECOMMENDED_RATE = 0x0008, 0x2144; CINE_RATE = 0x0018, 0x0040;
    ICC_PROFILE = 0x0028, 0x2000; US_REGIONS = 0x0018, 0x6011;
    MULTI_ENERGY = 0x0018, 0x9361;
    PATIENT_ID = 0x0010, 0x0020; PATIENT_ISSUER = 0x0010, 0x0021; PATIENT_BIRTH = 0x0010, 0x0030;
    PATIENT_NAME = 0x0010, 0x0010; PATIENT_SEX = 0x0010, 0x0040; STUDY_DESC = 0x0008, 0x1030;
    PROTOCOL = 0x0018, 0x1030;
    INSTITUTION = 0x0008, 0x0080; ACCESSION = 0x0008, 0x0050; BODY_PART = 0x0018, 0x0015;
    CONTENT_TIME = 0x0008, 0x0033; SERIES_TIME = 0x0008, 0x0031;
    ACQ_DATETIME = 0x0008, 0x002A; ACQ_DATE = 0x0008, 0x0022; CONTENT_DATE = 0x0008, 0x0023;
    SERIES_DATE = 0x0008, 0x0021;
    TUBE_CURRENT = 0x0018, 0x1151; KVP = 0x0018, 0x0060; EXPOSURE_TIME = 0x0018, 0x1150;
    EXPOSURE = 0x0018, 0x1152; EXPOSURE_UAS = 0x0018, 0x1153; CTDI_VOL = 0x0018, 0x9345;
    SPIRAL_PITCH = 0x0018, 0x9311; INVERSION_TIME = 0x0018, 0x0082; FLIP_ANGLE = 0x0018, 0x1314;
    FIELD_STRENGTH = 0x0018, 0x0087; AVERAGES = 0x0018, 0x0083; PIXEL_BANDWIDTH = 0x0018, 0x0095;
    ECHO_TRAIN = 0x0018, 0x0091; PIXEL_PRESENTATION = 0x0008, 0x9205;
}

/// Patient/study text shown on screen and in the DICOM info window (C++ `StudyRecord` fields).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Demographics {
    pub patient_name: Option<FreeText>,
    pub patient_id: Option<FreeText>,
    pub patient_issuer: Option<FreeText>,
    pub birth_date: Option<FreeText>,
    pub sex: Option<FreeText>,
    pub study_description: Option<FreeText>,
    pub institution: Option<FreeText>,
    pub accession: Option<FreeText>,
    pub body_part: Option<FreeText>,
}

/// C++ `AcquisitionInfo`: 16 numeric acquisition parameters per slice (64 bytes); NaN if absent.
#[derive(Debug, Clone, Copy)]
pub struct Acquisition(pub [f32; Acquisition::COUNT]);

impl Default for Acquisition {
    fn default() -> Self {
        Self([f32::NAN; Self::COUNT])
    }
}

impl PartialEq for Acquisition {
    fn eq(&self, other: &Self) -> bool {
        self.0
            .iter()
            .zip(&other.0)
            .all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

impl Acquisition {
    pub const COUNT: usize = 16;
    pub const THICKNESS: usize = 0;
    pub const CURRENT_MA: usize = 1;
    pub const KVP: usize = 2;
    pub const EXPOSURE_MS: usize = 3;
    pub const EXPOSURE_MAS: usize = 4;
    pub const CTDI_VOL: usize = 5;
    pub const PITCH: usize = 6;
    pub const TR: usize = 7;
    pub const TE: usize = 8;
    pub const TI: usize = 9;
    pub const FLIP: usize = 10;
    pub const FIELD_TESLA: usize = 11;
    pub const AVERAGES: usize = 12;
    pub const BANDWIDTH: usize = 13;
    pub const B_VALUE: usize = 14;
    pub const ECHO_TRAIN: usize = 15;
    const LABELS: [&'static str; 16] = [
        "Thickness",
        "Current",
        "kVp",
        "Exposure time",
        "Exposure",
        "CTDIvol",
        "Pitch",
        "TR",
        "TE",
        "TI",
        "Flip",
        "Field",
        "NEX",
        "BW",
        "b",
        "ETL",
    ];
    const UNITS: [&'static str; 16] = [
        " mm",
        " mA",
        "",
        " ms",
        " mAs",
        " mGy",
        "",
        " ms",
        " ms",
        " ms",
        "°",
        " T",
        "",
        " Hz/pixel",
        " s/mm²",
        "",
    ];

    /// C++ `AcquisitionInfo::set`: NaN if the value is not finite or is outside the f32 range.
    pub fn set(&mut self, field: usize, value: f64) {
        self.0[field] = if value.is_finite() && value.abs() <= f64::from(f32::MAX) {
            value as f32
        } else {
            f32::NAN
        };
    }

    pub fn get(&self, field: usize) -> Option<f64> {
        let v = self.0[field];
        v.is_finite().then(|| f64::from(v))
    }

    /// C++ `AcquisitionInfo::text`: each found value is one line, in `QString::number(v, 'g', 6)`
    /// format.
    pub fn text(&self) -> String {
        let mut lines = Vec::new();
        for i in 0..Self::COUNT {
            if let Some(v) = self.get(i) {
                lines.push(format!("{}: {}{}", Self::LABELS[i], g6(v), Self::UNITS[i]));
            }
        }
        lines.join("\n")
    }
}

/// Qt `QString::number(v, 'g', 6)`: 6 significant digits, no trailing zeros, exponent form if
/// needed.
pub fn g6(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let e = v.abs().log10().floor() as i32;
    // Rounding can skip a digit (999999.5 → 1e+06): the exponent comes from the rounded value.
    let rounded: f64 = format!("{v:.5e}").parse().unwrap_or(v);
    let e = if rounded.abs() >= 10f64.powi(e + 1) {
        e + 1
    } else {
        e
    };
    if !(-4..6).contains(&e) {
        let s = format!("{rounded:.5e}");
        let (m, x) = s.split_once('e').unwrap_or((&s, "0"));
        let m = trim_zeros(m);
        let x: i32 = x.parse().unwrap_or(0);
        return format!("{m}e{}{:02}", if x < 0 { '-' } else { '+' }, x.abs());
    }
    let decimals = (5 - e).max(0) as usize;
    trim_zeros(&format!("{rounded:.decimals$}")).to_string()
}

fn trim_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Photometric {
    Monochrome1,
    Monochrome2,
    PaletteColor,
    Rgb,
    YbrFull,
    YbrFull422,
    YbrPartial422,
    YbrPartial420,
    YbrIct,
    YbrRct,
    Other,
}

impl Photometric {
    fn parse(s: &str) -> Self {
        match s {
            "MONOCHROME1" => Self::Monochrome1,
            "MONOCHROME2" => Self::Monochrome2,
            "PALETTE COLOR" => Self::PaletteColor,
            "RGB" => Self::Rgb,
            "YBR_FULL" => Self::YbrFull,
            "YBR_FULL_422" => Self::YbrFull422,
            "YBR_PARTIAL_422" => Self::YbrPartial422,
            "YBR_PARTIAL_420" => Self::YbrPartial420,
            "YBR_ICT" => Self::YbrIct,
            "YBR_RCT" => Self::YbrRct,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiLutFunction {
    Linear,
    LinearExact,
    Sigmoid,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationLutShape {
    Identity,
    Inverse,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnatomicalOrientation {
    Biped,
    Other,
}

/// Raw image descriptor (not validated). For a supported format, use
/// `PixelFormat::from_descriptor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDescriptor {
    pub rows: u16,
    pub columns: u16,
    pub samples_per_pixel: u16,
    pub photometric: Photometric,
    pub bits_allocated: u16,
    pub bits_stored: u16,
    pub high_bit: u16,
    pub pixel_representation: u16,
    pub number_of_frames: u32,
    pub planar_configuration: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct General {
    pub modality: Option<Box<str>>,
    pub study_date: Option<FreeText>,
    pub study_time: Option<FreeText>,
    pub series_number: Option<i64>,
    pub instance_number: Option<i64>,
    pub series_description: Option<FreeText>,
    /// ProtocolName (0018,1030); the title is the fallback if the series name is empty.
    pub protocol_name: Option<FreeText>,
    pub image_type: Vec<Box<str>>,
    pub acquisition_number: Option<i64>,
    pub acquisition_time: Option<FreeText>,
    pub specific_character_set: Vec<Box<str>>,
    /// Opaque summary for local patient grouping; the raw identity value is not kept.
    pub patient: PatientGroup,
    /// 11E: MultienergyCTAcquisition (0018,9361) = YES.
    pub multi_energy: bool,
    /// ContentTime and SeriesTime (acquisition time fallbacks, in C++ order).
    pub content_time: Option<FreeText>,
    pub series_time: Option<FreeText>,
    /// Raw DA/DT values for ordering by acquisition time (AcquisitionDateTime, AcquisitionDate,
    /// ContentDate, SeriesDate). ASCII format only; interpretation is on the `lean-index` side.
    pub acquisition_datetime: Option<Box<str>>,
    pub acquisition_date: Option<Box<str>>,
    pub content_date: Option<Box<str>>,
    pub series_date: Option<Box<str>>,
    pub demographics: Demographics,
    pub acquisition: Acquisition,
}

/// Local patient tab grouping. PatientID + IssuerOfPatientID + PatientBirthDate are concatenated
/// with length prefixes and summarized with 64-bit FNV-1a; raw values do not leave this module. If
/// PatientID is missing, the result is `Missing`: merging with name or birth date is NOT done (kept
/// separate instead of merged wrongly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PatientGroup {
    #[default]
    Missing,
    Key(u64),
}

impl PatientGroup {
    pub fn from_fields(id: Option<&str>, issuer: Option<&str>, birth: Option<&str>) -> Self {
        let id = id.map(str::trim).unwrap_or("");
        if id.is_empty() {
            return Self::Missing;
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |bytes: &[u8]| {
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        for part in [Some(id), issuer, birth] {
            let v = part.map(str::trim).unwrap_or("");
            feed(&(v.len() as u64).to_le_bytes());
            feed(v.as_bytes());
        }
        Self::Key(h)
    }
}

/// Geometry tags. Invalid or missing values are not filled with defaults.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GeometryTags {
    pub image_position_patient: Option<[f64; 3]>,
    pub image_orientation_patient: Option<[f64; 6]>,
    /// DICOM order: `[0]` row spacing, `[1]` column spacing.
    pub pixel_spacing: Option<[f64; 2]>,
    pub slice_thickness: Option<f64>,
    pub spacing_between_slices: Option<f64>,
    pub anatomical_orientation: Option<AnatomicalOrientation>,
    /// A geometry tag is present, but the value count is wrong or the value is not a number.
    pub malformed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowPreset {
    pub center: f64,
    pub width: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DisplayInfo {
    /// All window presets (the first value is not lost).
    pub windows: Vec<WindowPreset>,
    /// Description for `windows[i]`, if present.
    pub window_explanations: Vec<Option<FreeText>>,
    /// Window tags are inconsistent (numbers differ, not finite, etc.); `windows` is empty.
    pub window_malformed: bool,
    pub voi_lut_function: Option<VoiLutFunction>,
    pub presentation_lut_shape: Option<PresentationLutShape>,
    pub voi_lut_sequence: bool,
    /// (2050,0010) Presentation LUT Sequence is present; it is not supported, and rendering returns
    /// a controlled error.
    pub presentation_lut_sequence: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MrInfo {
    pub echo_numbers: Option<i64>,
    pub echo_time: Option<f64>,
    pub repetition_time: Option<f64>,
    pub temporal_position_identifier: Option<i64>,
    pub trigger_time: Option<f64>,
    pub diffusion_b_value: Option<f64>,
}

/// Multi-frame and timing tags. Presence and value only; interpretation is in the `multiframe`
/// module. The source timing is NOT USED FOR PLAYBACK (manual speed); it is read here only for
/// profile checks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MultiFrameInfo {
    /// (0028,0008) is present in the file (including an empty value).
    /// `ImageDescriptor::number_of_frames` is 1 if missing.
    pub frames_tag_present: bool,
    /// (0028,0009) Frame Increment Pointer values; `None` if missing.
    pub frame_increment_pointer: Option<Vec<TagId>>,
    /// (0028,0009) is present but could not be decoded as AT.
    pub frame_increment_malformed: bool,
    /// (0018,1063) Frame Time (ms); `None` and `frame_time_malformed` if not finite and positive.
    pub frame_time_ms: Option<f64>,
    pub frame_time_malformed: bool,
    /// (0018,1065) Frame Time Vector value count; `None` if missing.
    pub frame_time_vector_len: Option<usize>,
    /// Shared/Per-frame Functional Groups Sequence (5200,9229 / 5200,9230) var.
    pub functional_groups: bool,
    /// (0020,9222) Dimension Index Sequence is present (multi-dimensional layout).
    pub dimension_index: bool,
    /// (0028,6100) Mask Subtraction Sequence var.
    pub mask_subtraction: bool,
    /// (0008,2144) Recommended Display Frame Rate; information only.
    pub recommended_display_fps: Option<i64>,
    /// (0018,0040) Cine Rate; information only.
    pub cine_rate: Option<i64>,
}

/// (0028,2110) Lossy Image Compression. A missing field is NOT a guarantee of losslessness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LossyHistory {
    #[default]
    Absent,
    /// "00": declared that lossy compression was not applied.
    DeclaredNone,
    /// "01": image was lossy-compressed once (method may be unknown; not named JPEG).
    Lossy,
    /// Any other value.
    Malformed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileInfo {
    pub transfer_syntax: TransferSyntax,
    pub file_size: u64,
    pub pixel_data: Option<PixelDataInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DicomMetadata {
    pub identity: Identity,
    pub general: General,
    /// `None`: the data set has no image pixel module.
    pub image: Option<ImageDescriptor>,
    pub geometry: GeometryTags,
    pub calibration: Calibration,
    pub display: DisplayInfo,
    pub mr: MrInfo,
    /// Multi-frame/timing tags.
    pub multiframe: MultiFrameInfo,
    /// 10E: (0028,2110).
    pub lossy_history: LossyHistory,
    /// Presence of color management and US calibration tags (these do not apply).
    pub color: ColorTags,
    /// Functional groups of an Enhanced CT or MR object; values per frame through `frame_view`.
    pub enhanced: Option<std::sync::Arc<crate::enhanced::Enhanced>>,
    /// Result of `frame_view` for one frame of several: it describes the frame, but its pixels are
    /// read through the metadata of the object.
    pub part_of_object: bool,
    pub file: FileInfo,
}

/// Presence of color-image tags that are NOT APPLIED in this version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColorTags {
    /// (0028,2000) ICC Profile is present: color management is not applied, so the color object is
    /// out of scope.
    pub icc_profile: bool,
    /// (0018,6011) Sequence of Ultrasound Regions is present: region calibration does not apply (no
    /// mm values are set).
    pub us_regions: bool,
}

fn uid<D: Dataset>(d: &D, t: TagId) -> Result<Option<Uid>> {
    Ok(d.text(t)?.map(Uid::new))
}
fn free<D: Dataset>(d: &D, t: TagId) -> Result<Option<FreeText>> {
    let latin5 = d.texts(CHARSET).ok().flatten().is_some_and(|v| {
        v.iter()
            .any(|c| matches!(c.trim(), "ISO_IR 148" | "ISO 2022 IR 148"))
    });
    Ok(d.text(t)?.map(|s| {
        if latin5 {
            FreeText::new(latin5_from_latin1(&s))
        } else {
            FreeText::new(s)
        }
    }))
}

/// dicom-rs 0.10.1 does not recognize the name "ISO_IR 148" and decodes the bytes as Latin-1.
/// ISO-8859-9 differs from ISO-8859-1 at only six code points; these code points are mapped to
/// Turkish letters.
fn latin5_from_latin1(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{D0}' => 'Ğ',
            '\u{DD}' => 'İ',
            '\u{DE}' => 'Ş',
            '\u{F0}' => 'ğ',
            '\u{FD}' => 'ı',
            '\u{FE}' => 'ş',
            c => c,
        })
        .collect()
}
/// Descriptive optional numbers: `None` if corrupt. Short ASCII value (DA/DT/TM); `None` if it
/// cannot be read or is empty.
fn ascii<D: Dataset>(d: &D, t: TagId) -> Option<Box<str>> {
    d.text(t)
        .ok()
        .flatten()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && v.len() <= 32 && v.is_ascii())
        .map(String::into_boxed_str)
}

fn lenient_int<D: Dataset>(d: &D, t: TagId) -> Option<i64> {
    d.int(t).ok().flatten()
}
fn lenient_float<D: Dataset>(d: &D, t: TagId) -> Option<f64> {
    d.floats(t)
        .ok()
        .flatten()
        .and_then(|v| v.first().copied())
        .filter(|v| v.is_finite())
}
fn required_u16<D: Dataset>(d: &D, t: TagId) -> Result<u16> {
    let v = d.int(t)?.ok_or(DicomError::MissingRequiredTag(t))?;
    u16::try_from(v).map_err(|_| DicomError::InvalidTagValue(t))
}

fn fixed<const N: usize, D: Dataset>(d: &D, t: TagId, malformed: &mut bool) -> Option<[f64; N]> {
    match d.floats(t) {
        Ok(None) => None,
        Ok(Some(v)) => match <[f64; N]>::try_from(v) {
            Ok(a) if a.iter().all(|x| x.is_finite()) => Some(a),
            _ => {
                *malformed = true;
                None
            }
        },
        Err(_) => {
            *malformed = true;
            None
        }
    }
}

fn image<D: Dataset>(
    d: &D,
    has_pixels: bool,
    limits: &ReadLimits,
) -> Result<Option<ImageDescriptor>> {
    if !has_pixels && !d.has(ROWS) && !d.has(COLUMNS) && !d.has(BITS_ALLOCATED) {
        return Ok(None);
    }
    let frames = match d.int(FRAMES)? {
        None => 1,
        Some(n) if n >= 1 => {
            let n = u32::try_from(n).map_err(|_| DicomError::InvalidTagValue(FRAMES))?;
            ReadLimits::check(
                LimitKind::Frames,
                u64::from(n),
                u64::from(limits.max_frames),
            )?;
            n
        }
        Some(_) => return Err(DicomError::InvalidTagValue(FRAMES)),
    };
    let photometric = d
        .text(PHOTOMETRIC)?
        .map(|s| Photometric::parse(&s))
        .ok_or(DicomError::MissingRequiredTag(PHOTOMETRIC))?;
    Ok(Some(ImageDescriptor {
        rows: required_u16(d, ROWS)?,
        columns: required_u16(d, COLUMNS)?,
        samples_per_pixel: required_u16(d, SAMPLES)?,
        photometric,
        bits_allocated: required_u16(d, BITS_ALLOCATED)?,
        bits_stored: required_u16(d, BITS_STORED)?,
        high_bit: required_u16(d, HIGH_BIT)?,
        pixel_representation: required_u16(d, PIXEL_REPRESENTATION)?,
        number_of_frames: frames,
        planar_configuration: d.int(PLANAR)?.and_then(|v| u16::try_from(v).ok()),
    }))
}

fn display<D: Dataset>(d: &D) -> DisplayInfo {
    let mut info = DisplayInfo::default();
    let centers = d.floats(WINDOW_CENTER);
    let widths = d.floats(WINDOW_WIDTH);
    match (centers, widths) {
        (Ok(None), Ok(None)) => {}
        (Ok(Some(c)), Ok(Some(w)))
            if c.len() == w.len() && c.iter().chain(&w).all(|x| x.is_finite()) =>
        {
            let expl = d
                .texts(WINDOW_EXPLANATION)
                .ok()
                .flatten()
                .unwrap_or_default();
            for (i, (&center, &width)) in c.iter().zip(&w).enumerate() {
                info.windows.push(WindowPreset { center, width });
                info.window_explanations.push(
                    expl.get(i)
                        .filter(|s| !s.is_empty())
                        .map(|s| FreeText::new(s.as_str())),
                );
            }
        }
        _ => info.window_malformed = true,
    }
    info.voi_lut_function = d
        .text(VOI_FUNCTION)
        .ok()
        .flatten()
        .map(|s| match s.as_str() {
            "LINEAR" => VoiLutFunction::Linear,
            "LINEAR_EXACT" => VoiLutFunction::LinearExact,
            "SIGMOID" => VoiLutFunction::Sigmoid,
            _ => VoiLutFunction::Unknown,
        });
    info.presentation_lut_shape =
        d.text(PRESENTATION_SHAPE)
            .ok()
            .flatten()
            .map(|s| match s.as_str() {
                "IDENTITY" => PresentationLutShape::Identity,
                "INVERSE" => PresentationLutShape::Inverse,
                _ => PresentationLutShape::Unknown,
            });
    info.voi_lut_sequence = d.has_sequence_items(VOI_LUT_SEQ);
    info.presentation_lut_sequence = d.has_sequence_items(PRESENTATION_LUT_SEQ);
    info
}

/// C++ `acquisition(DcmItem*)`: only single-valued (VM = 1) numbers are valid; if Exposure is
/// absent, ExposureInuAs / 1000. The values of an Enhanced frame come from its functional groups
/// (`enhanced`).
fn acquisition<D: Dataset>(d: &D) -> Acquisition {
    let mut out = Acquisition::default();
    let one = |t| match d.floats(t) {
        Ok(Some(v)) if v.len() == 1 => Some(v[0]),
        _ => None,
    };
    let tags = [
        (Acquisition::THICKNESS, SLICE_THICKNESS),
        (Acquisition::CURRENT_MA, TUBE_CURRENT),
        (Acquisition::KVP, KVP),
        (Acquisition::EXPOSURE_MS, EXPOSURE_TIME),
        (Acquisition::EXPOSURE_MAS, EXPOSURE),
        (Acquisition::CTDI_VOL, CTDI_VOL),
        (Acquisition::PITCH, SPIRAL_PITCH),
        (Acquisition::TR, REPETITION_TIME),
        (Acquisition::TE, ECHO_TIME),
        (Acquisition::TI, INVERSION_TIME),
        (Acquisition::FLIP, FLIP_ANGLE),
        (Acquisition::FIELD_TESLA, FIELD_STRENGTH),
        (Acquisition::AVERAGES, AVERAGES),
        (Acquisition::BANDWIDTH, PIXEL_BANDWIDTH),
        (Acquisition::B_VALUE, DIFFUSION_B),
        (Acquisition::ECHO_TRAIN, ECHO_TRAIN),
    ];
    for (field, tag) in tags {
        if let Some(v) = one(tag) {
            out.set(field, v);
        }
    }
    if out.get(Acquisition::EXPOSURE_MAS).is_none()
        && let Some(v) = one(EXPOSURE_UAS)
    {
        out.set(Acquisition::EXPOSURE_MAS, v * 0.001);
    }
    out
}

/// Builds the field model from the data set. `has_pixels`: whether a PixelData family element was
/// found.
pub(crate) fn build<D: Dataset>(
    d: &D,
    file: FileInfo,
    groups: Groups,
    limits: &ReadLimits,
) -> Result<DicomMetadata> {
    let grouped = !groups.ranges.is_empty();
    let identity = Identity {
        study_instance_uid: uid(d, STUDY_UID)?,
        series_instance_uid: uid(d, SERIES_UID)?,
        sop_instance_uid: uid(d, SOP_UID)?,
        sop_class_uid: uid(d, SOP_CLASS)?,
        frame_of_reference_uid: uid(d, FOR_UID)?,
    };
    let boxed = |v: Option<Vec<String>>| -> Vec<Box<str>> {
        v.unwrap_or_default()
            .into_iter()
            .map(String::into_boxed_str)
            .collect()
    };
    let general = General {
        modality: d.text(MODALITY)?.map(String::into_boxed_str),
        study_date: free(d, STUDY_DATE)?,
        study_time: free(d, STUDY_TIME)?,
        series_number: lenient_int(d, SERIES_NUMBER),
        instance_number: lenient_int(d, INSTANCE_NUMBER),
        series_description: free(d, SERIES_DESC)?,
        protocol_name: free(d, PROTOCOL).ok().flatten(),
        image_type: boxed(d.texts(IMAGE_TYPE).ok().flatten()),
        acquisition_number: lenient_int(d, ACQ_NUMBER),
        acquisition_time: free(d, ACQ_TIME)?,
        specific_character_set: boxed(d.texts(CHARSET).ok().flatten()),
        patient: {
            let t = |tag| d.text(tag).ok().flatten();
            let (id, issuer, birth) = (t(PATIENT_ID), t(PATIENT_ISSUER), t(PATIENT_BIRTH));
            PatientGroup::from_fields(id.as_deref(), issuer.as_deref(), birth.as_deref())
        },
        multi_energy: d
            .text(MULTI_ENERGY)
            .ok()
            .flatten()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("YES")),
        content_time: free(d, CONTENT_TIME).ok().flatten(),
        series_time: free(d, SERIES_TIME).ok().flatten(),
        acquisition_datetime: ascii(d, ACQ_DATETIME),
        acquisition_date: ascii(d, ACQ_DATE),
        content_date: ascii(d, CONTENT_DATE),
        series_date: ascii(d, SERIES_DATE),
        demographics: {
            let f = |t| {
                free(d, t)
                    .ok()
                    .flatten()
                    .filter(|v| !v.as_str().trim().is_empty())
            };
            Demographics {
                patient_name: f(PATIENT_NAME),
                patient_id: f(PATIENT_ID),
                patient_issuer: f(PATIENT_ISSUER),
                birth_date: f(PATIENT_BIRTH),
                sex: f(PATIENT_SEX),
                study_description: f(STUDY_DESC),
                institution: f(INSTITUTION),
                accession: f(ACCESSION),
                body_part: f(BODY_PART),
            }
        },
        acquisition: acquisition(d),
    };
    let mut malformed = false;
    let anatomical = d.text(ANATOMICAL).ok().flatten().map(|s| {
        if s == "BIPED" {
            AnatomicalOrientation::Biped
        } else {
            AnatomicalOrientation::Other
        }
    });
    let geometry = GeometryTags {
        image_position_patient: fixed::<3, _>(d, IPP, &mut malformed),
        image_orientation_patient: fixed::<6, _>(d, IOP, &mut malformed),
        pixel_spacing: fixed::<2, _>(d, PIXEL_SPACING, &mut malformed),
        slice_thickness: lenient_float(d, SLICE_THICKNESS),
        spacing_between_slices: lenient_float(d, SPACING_BETWEEN),
        anatomical_orientation: anatomical,
        malformed,
    };
    // A corrupt DS value is not silently ignored: it is marked with NaN (rescale() returns
    // NonFinite).
    let number = |t| match d.floats(t) {
        Ok(v) => v.and_then(|v| v.first().copied()),
        Err(_) => Some(f64::NAN),
    };
    let calibration = Calibration {
        slope: number(SLOPE),
        intercept: number(INTERCEPT),
        rescale_type: d.text(RESCALE_TYPE)?.map(String::into_boxed_str),
        padding_value: d
            .int(PADDING_VALUE)
            .map_err(|_| DicomError::InvalidTagValue(PADDING_VALUE))?,
        padding_range_limit: d
            .int(PADDING_LIMIT)
            .map_err(|_| DicomError::InvalidTagValue(PADDING_LIMIT))?,
        modality_lut_sequence: d.has_sequence_items(MODALITY_LUT_SEQ),
    };
    let mr = MrInfo {
        echo_numbers: lenient_int(d, ECHO_NUMBERS),
        echo_time: lenient_float(d, ECHO_TIME),
        repetition_time: lenient_float(d, REPETITION_TIME),
        temporal_position_identifier: lenient_int(d, TEMPORAL_POSITION),
        trigger_time: lenient_float(d, TRIGGER_TIME),
        diffusion_b_value: lenient_float(d, DIFFUSION_B),
    };
    let mut multiframe = multiframe_info(d);
    multiframe.functional_groups |= grouped;
    let image = image(d, file.pixel_data.is_some(), limits)?;
    let enhanced = crate::enhanced::Enhanced::new(
        identity.sop_class_uid.as_ref(),
        groups,
        image.map_or(0, |i| i.number_of_frames),
        crate::enhanced::ObjectTags {
            concatenation: crate::enhanced::concatenation(d)?,
            presentation: d.text(PIXEL_PRESENTATION).ok().flatten(),
        },
    )
    .map(std::sync::Arc::new);
    let lossy_history = match d.text(LOSSY).ok().flatten().as_deref() {
        None => LossyHistory::Absent,
        Some("00") => LossyHistory::DeclaredNone,
        Some("01") => LossyHistory::Lossy,
        Some(_) => LossyHistory::Malformed,
    };
    Ok(DicomMetadata {
        identity,
        general,
        image,
        geometry,
        calibration,
        display: display(d),
        mr,
        multiframe,
        lossy_history,
        color: ColorTags {
            icc_profile: d.has(ICC_PROFILE),
            us_regions: d.has(US_REGIONS),
        },
        enhanced,
        part_of_object: false,
        file,
    })
}

fn multiframe_info<D: Dataset>(d: &D) -> MultiFrameInfo {
    let (frame_increment_pointer, frame_increment_malformed) = match d.tags(FRAME_INCREMENT) {
        Ok(v) => (v, false),
        Err(_) => (None, true),
    };
    let (frame_time_ms, frame_time_malformed) = match d.floats(FRAME_TIME) {
        Ok(None) => (None, false),
        Ok(Some(v)) => match v.as_slice() {
            [t] if t.is_finite() && *t > 0.0 => (Some(*t), false),
            _ => (None, true),
        },
        Err(_) => (None, true),
    };
    MultiFrameInfo {
        frames_tag_present: d.has(FRAMES),
        frame_increment_pointer,
        frame_increment_malformed,
        frame_time_ms,
        frame_time_malformed,
        frame_time_vector_len: d.floats(FRAME_TIME_VECTOR).ok().flatten().map(|v| v.len()),
        functional_groups: d.has(SHARED_GROUPS) || d.has(PER_FRAME_GROUPS),
        dimension_index: d.has(DIMENSION_INDEX),
        mask_subtraction: d.has(MASK_SUBTRACTION),
        recommended_display_fps: lenient_int(d, RECOMMENDED_RATE),
        cine_rate: lenient_int(d, CINE_RATE),
    }
}
