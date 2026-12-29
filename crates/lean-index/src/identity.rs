//! Identity extraction, string interning, and classification of duplicate SOP UIDs.
//!
//! Identity rules: primary identities are StudyInstanceUID, (Study, SeriesInstanceUID),
//! SOPInstanceUID. SeriesNumber/Description/InstanceNumber/file name/folder/date/Modality are never
//! identity. A record with a missing UID stays alone with its own `Unresolved` key.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use lean_dicom::{
    Calibration, DicomError, DicomMetadata, FreeText, GeometryProblem, Photometric, ReadLimits,
    TransferSyntax, image_plane,
};
use lean_geometry::{
    DUPLICATE_SLICE_THRESHOLD_MM, ImagePlane, ORIENTATION_TOLERANCE, PIXEL_SPACING_TOLERANCE,
};

use crate::enhanced::FrameSource;
use crate::model::{DuplicateState, SourceId};

/// Fields other than string fields, carried unchanged from worker to merger.
#[derive(Debug, Clone)]
pub(crate) struct Common {
    pub sop: Option<Box<str>>,
    pub photometric: &'static str,
    pub rows: u16,
    pub columns: u16,
    pub samples: u16,
    pub bits_allocated: u16,
    pub bits_stored: u16,
    pub high_bit: u16,
    pub pixel_representation: u16,
    pub spacing: Option<[f64; 2]>,
    pub echo: Option<i64>,
    pub temporal: Option<i64>,
    pub b_value: Option<f64>,
    pub decodable: bool,
    /// Why not, if the reader says it in words.
    pub refusal: Option<&'static str>,
    /// NumberOfFrames (1 if missing). If >1, it is a classic multi-frame clip; each clip is a
    /// separate candidate.
    pub frames: u32,
    pub transfer_syntax: TransferSyntax,
    pub plane: Option<ImagePlane>,
    pub geometry_problem: Option<GeometryProblem>,
    pub calibration: Calibration,
    pub series_number: Option<i64>,
    pub description: Option<FreeText>,
    /// ProtocolName; fallback for the series header.
    pub protocol: Option<FreeText>,
    pub instance_number: Option<i64>,
    pub acquisition_number: Option<i64>,
    pub echo_time: Option<f64>,
    pub trigger_time: Option<f64>,
    /// AcquisitionTime (TM) converted to seconds; `None` if invalid.
    pub acquisition_time_s: Option<f64>,
    /// Acquisition moment, for ordering plans that have the same series number
    /// (`Moment::from_tags`).
    pub acquired: Option<crate::model::Moment>,
    /// Opaque patient group and StudyDate (tab label only).
    pub patient: lean_dicom::PatientGroup,
    pub study_date: Option<FreeText>,
    pub hu_units: bool,
    /// Patient/study text shown on screen and acquisition parameters (same fields as C++).
    pub demographics: lean_dicom::Demographics,
    pub acquisition: lean_dicom::Acquisition,
    pub study_time: Option<FreeText>,
    pub enhanced: Option<FrameSource>,
    /// Frames in the file. `frames` is 1 for a frame of an Enhanced object.
    pub object_frames: u32,
}

/// C++ `mpr_volume.cpp` HU rule (explicit HU, or the implicit HU of the CT Image module).
fn hu_units(m: &DicomMetadata, image_type: &str) -> bool {
    if m.general.modality.as_deref().map(str::trim) != Some("CT") {
        return false;
    }
    let rescale = m
        .calibration
        .rescale_type()
        .map(|t| t.trim().to_ascii_uppercase())
        .unwrap_or_default();
    if rescale == "HU" {
        return true;
    }
    let parts: Vec<&str> = image_type.split('\\').collect();
    rescale.is_empty()
        && parts.first() == Some(&"ORIGINAL")
        && parts.get(2) != Some(&"LOCALIZER")
        && !m.general.multi_energy
}

/// Converts a DICOM TM value (`HH[MM[SS[.F]]]`) to seconds since midnight.
pub(crate) fn parse_tm(s: &str) -> Option<f64> {
    let s = s.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    if whole.len() < 2
        || whole.len() > 6
        || whole.len() % 2 != 0
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > 6
    {
        return None;
    }
    let part = |i: usize| -> f64 {
        whole
            .get(i..i + 2)
            .and_then(|t| t.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    let (h, m, sec) = (part(0), part(2), part(4));
    let f = if frac.is_empty() {
        0.0
    } else {
        format!("0.{frac}").parse::<f64>().ok()?
    };
    (h < 24.0 && m < 60.0 && sec < 61.0).then_some(h * 3600.0 + m * 60.0 + sec + f)
}

/// Low-cardinality string fields (`T` = string or mapped symbol).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ids<T> {
    pub study: Option<T>,
    pub series: Option<T>,
    pub sop_class: Option<T>,
    pub frame_ref: Option<T>,
    pub modality: Option<T>,
    pub image_type: T,
}

/// Worker output: a compact, owned record from `DicomMetadata` (metadata is discarded).
pub(crate) struct Parsed {
    /// One record for a classic image or clip, one per frame for an Enhanced object.
    pub frames: Vec<(Ids<Box<str>>, Common)>,
}

pub(crate) struct Collected {
    /// Equal for the frames of one file. The scanner sets the order of arrival; `finalize` replaces
    /// it by the place in `StudyIndex::sources`.
    pub source: SourceId,
    pub path: PathBuf,
    pub file_size: u64,
    pub modified: Option<SystemTime>,
    pub ids: Ids<u32>,
    pub common: Common,
}

fn photometric_name(p: Photometric) -> &'static str {
    match p {
        Photometric::Monochrome1 => "MONOCHROME1",
        Photometric::Monochrome2 => "MONOCHROME2",
        Photometric::PaletteColor => "PALETTE COLOR",
        Photometric::Rgb => "RGB",
        Photometric::YbrFull => "YBR_FULL",
        Photometric::YbrFull422 => "YBR_FULL_422",
        Photometric::YbrPartial422 => "YBR_PARTIAL_422",
        Photometric::YbrPartial420 => "YBR_PARTIAL_420",
        Photometric::YbrIct => "YBR_ICT",
        Photometric::YbrRct => "YBR_RCT",
        Photometric::Other => "OTHER",
    }
}

fn boxed(u: Option<&str>) -> Option<Box<str>> {
    u.filter(|s| !s.is_empty()).map(Box::from)
}

/// `DicomMetadata` → `Parsed`. An Enhanced object that can be shown gives one record per frame; any
/// other object gives one.
pub(crate) fn extract(m: DicomMetadata, limits: &ReadLimits) -> Option<Parsed> {
    let decodable = m.capabilities(limits).pixel_displayable;
    let table = m.enhanced.clone().filter(|_| decodable);
    let Some(table) = table else {
        let refusal = m.refusal(limits);
        let (ids, mut common) = record(m, decodable)?;
        common.refusal = refusal;
        let frames = vec![(ids, common)];
        return Some(Parsed { frames });
    };
    let n = m.image?.number_of_frames;
    let frame = |k| {
        let (ids, mut common) = record(m.frame_view(k), true)?;
        // An Enhanced image states its unit; the implicit rule of the classic CT module is not used.
        common.hu_units &= common.calibration.rescale_type().map(str::trim) == Some("HU")
            && matches!(common.calibration.rescale(), Ok(Some(_)));
        common.object_frames = n;
        common.enhanced = Some(FrameSource {
            table: table.clone(),
            frame: k,
        });
        Some((ids, common))
    };
    let frames = (0..n).map(frame).collect::<Option<Vec<_>>>()?;
    Some(Parsed { frames })
}

fn record(m: DicomMetadata, decodable: bool) -> Option<(Ids<Box<str>>, Common)> {
    let d = m.image?;
    let (plane, geometry_problem) = match image_plane(&m) {
        Ok(p) => (Some(p), None),
        Err(DicomError::InvalidGeometry(g)) => (None, Some(g)),
        Err(_) => (None, Some(GeometryProblem::Malformed)),
    };
    let image_type = m
        .general
        .image_type
        .iter()
        .map(|t| t.trim().to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join("\\")
        .into_boxed_str();
    let hu_units = hu_units(&m, &image_type);
    let ids = Ids {
        study: boxed(m.identity.study_instance_uid.as_ref().map(|u| u.as_str())),
        series: boxed(m.identity.series_instance_uid.as_ref().map(|u| u.as_str())),
        sop_class: boxed(m.identity.sop_class_uid.as_ref().map(|u| u.as_str())),
        frame_ref: boxed(
            m.identity
                .frame_of_reference_uid
                .as_ref()
                .map(|u| u.as_str()),
        ),
        modality: boxed(m.general.modality.as_deref()),
        image_type,
    };
    let acquired = crate::model::Moment::from_tags(&m.general);
    let common = Common {
        sop: boxed(m.identity.sop_instance_uid.as_ref().map(|u| u.as_str())),
        photometric: photometric_name(d.photometric),
        rows: d.rows,
        columns: d.columns,
        samples: d.samples_per_pixel,
        bits_allocated: d.bits_allocated,
        bits_stored: d.bits_stored,
        high_bit: d.high_bit,
        pixel_representation: d.pixel_representation,
        // Pixel Spacing/region calibration is not applied to US (pixel unit; mm is not invented).
        spacing: if m.is_ultrasound() {
            None
        } else {
            m.geometry.pixel_spacing
        },
        echo: m.mr.echo_numbers,
        temporal: m.mr.temporal_position_identifier,
        b_value: m.mr.diffusion_b_value,
        decodable,
        refusal: None,
        frames: d.number_of_frames,
        transfer_syntax: m.file.transfer_syntax,
        plane,
        geometry_problem,
        calibration: m.calibration,
        series_number: m.general.series_number,
        description: m.general.series_description,
        protocol: m.general.protocol_name,
        instance_number: m.general.instance_number,
        acquisition_number: m.general.acquisition_number,
        echo_time: m.mr.echo_time,
        trigger_time: m.mr.trigger_time,
        // C++ order AcquisitionTime → ContentTime → SeriesTime.
        acquisition_time_s: [
            &m.general.acquisition_time,
            &m.general.content_time,
            &m.general.series_time,
        ]
        .into_iter()
        .find_map(|t| t.as_ref().and_then(|t| parse_tm(t.as_str()))),
        acquired,
        patient: m.general.patient,
        study_date: m.general.study_date,
        hu_units,
        demographics: m.general.demographics,
        acquisition: m.general.acquisition,
        study_time: m.general.study_time,
        enhanced: None,
        object_frames: d.number_of_frames,
    };
    Some((ids, common))
}

#[derive(Default)]
pub(crate) struct Interner {
    map: HashMap<Box<str>, u32>,
    table: Vec<Box<str>>,
}

impl Interner {
    /// (symbol, is new?)
    pub fn intern(&mut self, s: Box<str>) -> (u32, bool) {
        if let Some(&id) = self.map.get(&s) {
            return (id, false);
        }
        let id = self.table.len() as u32;
        self.table.push(s.clone());
        self.map.insert(s, id);
        (id, true)
    }

    pub fn get(&self, id: u32) -> &str {
        &self.table[id as usize]
    }

    pub fn get_opt(&self, id: Option<u32>) -> Option<&str> {
        id.map(|i| self.get(i))
    }
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

pub(crate) fn plane_close(a: &Option<ImagePlane>, b: &Option<ImagePlane>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            (a.origin() - b.origin()).length() <= DUPLICATE_SLICE_THRESHOLD_MM
                && (a.x_direction() - b.x_direction()).length() <= ORIENTATION_TOLERANCE
                && (a.y_direction() - b.y_direction()).length() <= ORIENTATION_TOLERANCE
        }
        _ => false,
    }
}

fn spacing_close(a: &Option<[f64; 2]>, b: &Option<[f64; 2]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            close(a[0], b[0], PIXEL_SPACING_TOLERANCE) && close(a[1], b[1], PIXEL_SPACING_TOLERANCE)
        }
        _ => false,
    }
}

/// Whether the primary identity fields that support the same SOP UID claim are equal.
fn same_identity(a: &Collected, b: &Collected) -> bool {
    let (x, y) = (&a.common, &b.common);
    a.ids.study == b.ids.study
        && a.ids.series == b.ids.series
        && a.ids.frame_ref == b.ids.frame_ref
        && a.ids.sop_class == b.ids.sop_class
        && (x.rows, x.columns, x.samples) == (y.rows, y.columns, y.samples)
        && x.photometric == y.photometric
        && (
            x.bits_allocated,
            x.bits_stored,
            x.high_bit,
            x.pixel_representation,
        ) == (
            y.bits_allocated,
            y.bits_stored,
            y.high_bit,
            y.pixel_representation,
        )
        && spacing_close(&x.spacing, &y.spacing)
        && plane_close(&x.plane, &y.plane)
}

fn same_secondary(a: &Collected, b: &Collected) -> bool {
    a.file_size == b.file_size
        && a.common.instance_number == b.common.instance_number
        && a.common.calibration == b.common.calibration
        && match (&a.common.enhanced, &b.common.enhanced) {
            (Some(a), Some(b)) => a.frame != 0 || a.table == b.table,
            (a, b) => a.is_none() && b.is_none(),
        }
}

/// Every frame of the two files, one by one.
fn all_frames(a: &[Collected], b: &[Collected], f: fn(&Collected, &Collected) -> bool) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| f(a, b))
}

/// `items` must be sorted by path, the frames of a file next to each other. Classifies files with
/// the same SOP Instance UID; never deletes or overwrites a record. All frames of a file get the
/// same state.
pub(crate) fn classify_duplicates(items: &[Collected]) -> Vec<DuplicateState> {
    let files: Vec<&[Collected]> = items.chunk_by(|a, b| a.source == b.source).collect();
    let mut states = vec![DuplicateState::Unique; files.len()];
    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        if let Some(s) = f[0].common.sop.as_deref() {
            groups.entry(s).or_default().push(i);
        }
    }
    for g in groups.values().filter(|g| g.len() > 1) {
        // `g` ascending index (= by path) sorted: insertion order comes from the sorted input.
        let primary = g[0];
        let mut conflict = false;
        let mut unresolved = false;
        let mut per: Vec<DuplicateState> = Vec::with_capacity(g.len() - 1);
        for &i in &g[1..] {
            let of = files[primary][0].source;
            let s = if files[i][0].path == files[primary][0].path {
                DuplicateState::DuplicateSource { of }
            } else if !all_frames(files[primary], files[i], same_identity) {
                conflict = true;
                DuplicateState::IdentityConflict
            } else if all_frames(files[primary], files[i], same_secondary) {
                DuplicateState::ProbableDuplicate { of }
            } else {
                unresolved = true;
                DuplicateState::UnresolvedDuplicate
            };
            per.push(s);
        }
        if conflict {
            for &i in g {
                states[i] = DuplicateState::IdentityConflict;
            }
        } else if unresolved {
            for &i in g {
                states[i] = DuplicateState::UnresolvedDuplicate;
            }
        } else {
            states[primary] = DuplicateState::Original;
            for (&i, s) in g[1..].iter().zip(per) {
                states[i] = s;
            }
        }
    }
    let spread = files.iter().zip(states);
    spread
        .flat_map(|(f, s)| std::iter::repeat_n(s, f.len()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &str, sop: &str, size: u64) -> Collected {
        thread_local!(static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        Collected {
            source: SourceId(NEXT.replace(NEXT.get() + 1)),
            path: PathBuf::from(path),
            file_size: size,
            modified: None,
            ids: Ids {
                study: Some(0),
                series: Some(1),
                sop_class: Some(2),
                frame_ref: None,
                modality: None,
                image_type: 3,
            },
            common: Common {
                sop: Some(sop.into()),
                photometric: "MONOCHROME2",
                rows: 4,
                columns: 4,
                samples: 1,
                bits_allocated: 16,
                bits_stored: 16,
                high_bit: 15,
                pixel_representation: 0,
                spacing: Some([1.0, 1.0]),
                echo: None,
                temporal: None,
                b_value: None,
                decodable: true,
                refusal: None,
                frames: 1,
                transfer_syntax: TransferSyntax::ExplicitVrLittleEndian,
                plane: None,
                geometry_problem: None,
                calibration: Calibration::default(),
                series_number: None,
                description: None,
                protocol: None,
                instance_number: Some(1),
                acquisition_number: None,
                echo_time: None,
                trigger_time: None,
                acquisition_time_s: None,
                acquired: None,
                patient: lean_dicom::PatientGroup::Missing,
                study_date: None,
                hu_units: false,
                demographics: Default::default(),
                acquisition: Default::default(),
                study_time: None,
                enhanced: None,
                object_frames: 1,
            },
        }
    }

    #[test]
    fn same_path_twice_is_duplicate_source_and_distinct_files_are_probable() {
        let items = vec![
            rec("a", "1.2", 10),
            rec("a", "1.2", 10),
            rec("b", "1.2", 10),
            rec("c", "9.9", 5),
        ];
        let s = classify_duplicates(&items);
        assert_eq!(s[0], DuplicateState::Original);
        assert_eq!(s[1], DuplicateState::DuplicateSource { of: SourceId(0) });
        assert_eq!(s[2], DuplicateState::ProbableDuplicate { of: SourceId(0) });
        assert_eq!(s[3], DuplicateState::Unique);
    }

    #[test]
    fn size_difference_is_unresolved_and_identity_difference_is_conflict() {
        let items = vec![rec("a", "1.2", 10), rec("b", "1.2", 11)];
        let s = classify_duplicates(&items);
        assert_eq!(
            (s[0], s[1]),
            (
                DuplicateState::UnresolvedDuplicate,
                DuplicateState::UnresolvedDuplicate
            )
        );
        let mut other = rec("b", "1.2", 10);
        other.common.rows = 5;
        let s = classify_duplicates(&[rec("a", "1.2", 10), other]);
        assert_eq!(
            (s[0], s[1]),
            (
                DuplicateState::IdentityConflict,
                DuplicateState::IdentityConflict
            )
        );
    }

    #[test]
    fn interner_returns_stable_symbols() {
        let mut i = Interner::default();
        assert_eq!(i.intern("x".into()), (0, true));
        assert_eq!(i.intern("y".into()), (1, true));
        assert_eq!(i.intern("x".into()), (0, false));
        assert_eq!(i.get(1), "y");
    }
}
