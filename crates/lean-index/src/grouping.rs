//! Deterministic grouping at the end of the run. Input is independent of arrival order: everything
//! is sorted by path first, keys are compared as strings (symbol numbers that depend on arrival
//! order do NOT enter the sort), and HashMap iteration does not define an order.
//!
//! Candidate separation (within the same SeriesInstanceUID) is by technical signature only: SOP
//! class, Modality, FrameOfReference, dimensions, pixel format, PixelSpacing, ImageType,
//! EchoNumbers, TemporalPositionIdentifier, DiffusionBValue, local pixel support.
//! AcquisitionNumber, SeriesNumber and SeriesDescription are NOT separators. Orientation (IOP) is
//! NOT a separator: different orientations are marked as `MixedOrientation`; merging/repair is left
//! to a later step.
//!
//! Frames of Enhanced CT and MR objects have their own rules (`enhanced`).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use lean_geometry::PIXEL_SPACING_TOLERANCE;

use crate::identity::{Collected, Interner, classify_duplicates};
use crate::model::*;
use crate::ordering::analyze;
use crate::progress::ScanId;

static NEXT_INDEX_UID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// b-value clustering tolerance (s/mm²).
const B_VALUE_TOLERANCE: f64 = 1e-3;

#[derive(Debug, Clone, Copy, Default)]
pub struct FinalizeTimes {
    pub grouping: Duration,
    pub sorting: Duration,
}

fn role(image_type: &str, modality: Option<&str>) -> ImageRole {
    let tokens: Vec<&str> = image_type.split('\\').map(str::trim).collect();
    let has = |t: &str| tokens.contains(&t);
    let mr = modality == Some("MR");
    if has("LOCALIZER") || has("SCOUT") || (mr && has("LOC")) {
        ImageRole::Localizer
    } else if has("SCANOGRAM") {
        ImageRole::Scanogram
    } else if has("REFERENCE") {
        ImageRole::Reference
    } else if tokens.first() == Some(&"DERIVED") {
        ImageRole::Derived
    } else {
        ImageRole::Unspecified
    }
}

fn opt_f64(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => x.total_cmp(&y),
    }
}

/// Exact (discrete) signature key; sorted by string comparison.
type DiscreteKey<'a> = (
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    u16,
    u16,
    u16,
    &'a str,
    (u16, u16, u16, u16),
    &'a str,
    Option<i64>,
    Option<i64>,
    // Resolvability and clip separation: a multi-frame clip is kept apart by its own path; it does
    // not merge with other clips or with single frames.
    (bool, Option<&'a std::path::Path>),
);

fn discrete<'a>(c: &'a Collected, names: &'a Interner) -> DiscreteKey<'a> {
    let x = &c.common;
    (
        names.get_opt(c.ids.sop_class),
        names.get_opt(c.ids.modality),
        names.get_opt(c.ids.frame_ref),
        x.rows,
        x.columns,
        x.samples,
        x.photometric,
        (
            x.bits_allocated,
            x.bits_stored,
            x.high_bit,
            x.pixel_representation,
        ),
        names.get(c.ids.image_type),
        x.echo,
        x.temporal,
        (x.decodable, (x.frames > 1).then_some(c.path.as_path())),
    )
}

fn spacing_cmp(a: &Option<[f64; 2]>, b: &Option<[f64; 2]>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => x[0].total_cmp(&y[0]).then(x[1].total_cmp(&y[1])),
    }
}

fn spacing_near(a: &Option<[f64; 2]>, b: &Option<[f64; 2]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            (a[0] - b[0]).abs() <= PIXEL_SPACING_TOLERANCE
                && (a[1] - b[1]).abs() <= PIXEL_SPACING_TOLERANCE
        }
        _ => false,
    }
}

fn b_near(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => (a - b).abs() <= B_VALUE_TOLERANCE,
        _ => false,
    }
}

/// Path-independent logical order: InstanceNumber (missing ones last), then SOP UID.
fn logical_cmp(a: &Collected, b: &Collected) -> Ordering {
    let (x, y) = (&a.common, &b.common);
    (
        x.instance_number.is_none(),
        x.instance_number,
        x.sop.as_deref(),
    )
        .cmp(&(
            y.instance_number.is_none(),
            y.instance_number,
            y.sop.as_deref(),
        ))
}

/// `items` sorted by path → deterministic index.
pub(crate) fn finalize(
    scan: ScanId,
    items: Vec<Collected>,
    names: &Interner,
) -> (StudyIndex, FinalizeTimes) {
    let mut times = FinalizeTimes::default();
    let t_sort = Instant::now();
    let mut items = items;
    let frame = |c: &Collected| c.common.enhanced.as_ref().map(|e| e.frame);
    items.sort_by(|a, b| {
        let within = || (a.source, frame(a)).cmp(&(b.source, frame(b)));
        a.path.cmp(&b.path).then_with(within)
    });
    let mut sources: Vec<SourceEntry> = Vec::new();
    for file in items.chunk_by_mut(|a, b| a.source == b.source) {
        let id = SourceId(sources.len() as u32);
        sources.push(SourceEntry {
            path: file[0].path.clone(),
            file_size: file[0].file_size,
            modified: file[0].modified,
        });
        file.iter_mut().for_each(|c| c.source = id);
    }
    times.sorting += t_sort.elapsed();

    let t_group = Instant::now();
    let states = classify_duplicates(&items);

    // (Study key, Series key) → member indexes (ascending = by path).
    let uid = |sym: Option<u32>, id: SourceId| match sym {
        Some(s) => UidKey::Uid(Box::from(names.get(s))),
        None => UidKey::Unresolved(id),
    };
    let mut groups: BTreeMap<(UidKey, UidKey), Vec<usize>> = BTreeMap::new();
    for (i, it) in items.iter().enumerate() {
        // If the Study is missing, the series key also stays record-specific: different files
        // cannot merge.
        let study = uid(it.ids.study, it.source);
        let series = if it.ids.study.is_none() {
            UidKey::Unresolved(it.source)
        } else {
            uid(it.ids.series, it.source)
        };
        groups.entry((study, series)).or_default().push(i);
    }
    times.grouping += t_group.elapsed();

    let mut studies: Vec<StudyRecord> = Vec::new();
    let mut objects = 0u32;
    for ((study_key, series_key), members) in groups {
        let is_frame = |&i: &usize| items[i].common.enhanced.is_some();
        let (frames, single): (Vec<usize>, Vec<usize>) = members.iter().partition(|i| is_frame(i));
        let mut candidates = build_candidates(&items, &states, names, single, &mut times);
        let t = Instant::now();
        let grouped = crate::enhanced::groups(&items, &states, names, frames, &mut objects);
        candidates.extend(
            grouped
                .into_iter()
                .map(|(idx, info)| candidate(&items, &states, names, &idx, Some(info))),
        );
        times.grouping += t.elapsed();
        // Display fields are selected by DICOM key, not by file path (independent of renaming).
        let first = &items[*members
            .iter()
            .min_by(|&&a, &&b| logical_cmp(&items[a], &items[b]).then(a.cmp(&b)))
            .unwrap_or(&members[0])];
        let mut patient = None;
        let mut date = None;
        let mut time = None;
        let mut info = lean_dicom::Demographics::default();
        for &m in &members {
            let c = &items[m].common;
            patient = Some(StudyPatient::combine(patient, c.patient));
            if date.is_none() {
                date = c.study_date.clone();
            }
            if time.is_none() {
                time = c.study_time.clone();
            }
            merge(&mut info, &c.demographics);
        }
        let modality = first.ids.modality.map(|s| Box::<str>::from(names.get(s)));
        let series = SeriesRecord {
            key: series_key,
            series_number: first.common.series_number,
            description: first.common.description.clone(),
            protocol: first.common.protocol.clone(),
            modality: modality.clone(),
            body_part: first.common.demographics.body_part.clone(),
            candidates,
        };
        let patient = patient.unwrap_or(StudyPatient::Missing);
        match studies.last_mut() {
            Some(s) if s.key == study_key => {
                s.series.push(series);
                if s.patient != patient {
                    s.patient = StudyPatient::Conflict;
                }
                if s.date.is_none() {
                    s.date = date;
                }
                if s.time.is_none() {
                    s.time = time;
                }
                merge(&mut s.demographics, &info);
                if let Some(m) = modality.filter(|m| !s.modalities.contains(m)) {
                    s.modalities.push(m);
                }
            }
            _ => studies.push(StudyRecord {
                key: study_key,
                series: vec![series],
                patient,
                date,
                modalities: modality.into_iter().collect(),
                demographics: info,
                time,
            }),
        }
    }

    (
        StudyIndex {
            uid: NEXT_INDEX_UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            scan,
            sources,
            studies,
        },
        times,
    )
}

fn record(items: &[Collected], states: &[DuplicateState], i: usize) -> InstanceRecord {
    let c = &items[i].common;
    InstanceRecord {
        source: items[i].source,
        frame: c.enhanced.as_ref().map_or(0, |e| e.frame),
        sop_uid: c.sop.clone(),
        instance_number: c.instance_number,
        acquisition_number: c.acquisition_number,
        echo_time: c.echo_time,
        trigger_time: c.trigger_time,
        acquisition_time_s: c.acquisition_time_s,
        acquired: c.acquired,
        plane: c.plane,
        geometry_problem: c.geometry_problem,
        frames: c.frames,
        calibration: c.calibration.clone(),
        duplicate: states[i],
        hu_units: c.hu_units,
        acquisition: c.acquisition,
    }
}

/// Fills an empty field with the value of the next instance (C++ first non-empty value).
fn merge(into: &mut lean_dicom::Demographics, from: &lean_dicom::Demographics) {
    let fill = |a: &mut Option<lean_dicom::FreeText>, b: &Option<lean_dicom::FreeText>| {
        if a.is_none() {
            a.clone_from(b);
        }
    };
    fill(&mut into.patient_name, &from.patient_name);
    fill(&mut into.patient_id, &from.patient_id);
    fill(&mut into.patient_issuer, &from.patient_issuer);
    fill(&mut into.birth_date, &from.birth_date);
    fill(&mut into.sex, &from.sex);
    fill(&mut into.study_description, &from.study_description);
    fill(&mut into.institution, &from.institution);
    fill(&mut into.accession, &from.accession);
    fill(&mut into.body_part, &from.body_part);
}

fn build_candidates(
    items: &[Collected],
    states: &[DuplicateState],
    names: &Interner,
    members: Vec<usize>,
    times: &mut FinalizeTimes,
) -> Vec<StackCandidate> {
    let t = Instant::now();
    let mut sorted = members;
    sorted.sort_by(|&a, &b| {
        let (x, y) = (&items[a], &items[b]);
        discrete(x, names)
            .cmp(&discrete(y, names))
            .then_with(|| spacing_cmp(&x.common.spacing, &y.common.spacing))
            .then_with(|| opt_f64(x.common.b_value, y.common.b_value))
            .then(a.cmp(&b))
    });

    // Anchor-based clustering: since approximate equality is not transitive, each cluster is
    // compared to its first member (in sorted order); the result depends only on the sorted input.
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for i in sorted {
        let joins = |c: &Vec<usize>| {
            let (a, b) = (&items[c[0]], &items[i]);
            discrete(a, names) == discrete(b, names)
                && spacing_near(&a.common.spacing, &b.common.spacing)
                && b_near(a.common.b_value, b.common.b_value)
        };
        match clusters.last_mut() {
            Some(c) if joins(c) => c.push(i),
            _ => clusters.push(vec![i]),
        }
    }
    times.grouping += t.elapsed();

    let t = Instant::now();
    let out = clusters
        .into_iter()
        .map(|mut idx| {
            // Logical order (InstanceNumber, SOP UID); the file path is only the final tie-breaker.
            idx.sort_by(|&a, &b| logical_cmp(&items[a], &items[b]).then(a.cmp(&b)));
            candidate(items, states, names, &idx, None)
        })
        .collect();
    times.sorting += t.elapsed();
    out
}

fn candidate(
    items: &[Collected],
    states: &[DuplicateState],
    names: &Interner,
    idx: &[usize],
    group: Option<GroupInfo>,
) -> StackCandidate {
    let first = &items[idx[0]];
    let x = &first.common;
    let excluded = |i: usize| {
        matches!(
            states[i],
            DuplicateState::ProbableDuplicate { .. } | DuplicateState::DuplicateSource { .. }
        )
    };
    let (mut dups, mut kept): (Vec<usize>, Vec<usize>) = idx.iter().partition(|&&i| excluded(i));
    if kept.is_empty() {
        // If the real record remained in another candidate, this candidate must not be left empty:
        // nothing is excluded.
        kept = std::mem::take(&mut dups);
    }

    let members: Vec<&Collected> = kept.iter().map(|&i| &items[i]).collect();
    let conflict = kept
        .iter()
        .any(|&i| states[i] == DuplicateState::IdentityConflict);
    let unresolved = kept
        .iter()
        .any(|&i| states[i] == DuplicateState::UnresolvedDuplicate);
    let echo = echo_consistency(&members);
    let doubtful = unresolved || group.as_ref().is_some_and(|g| g.refused.is_some());
    let a = analyze(
        &members,
        x.decodable,
        conflict,
        unresolved,
        doubtful || echo != EchoConsistency::Consistent,
    );

    // Layout: instances by presentation order; volume order is converted to this array's indexes.
    let mut pos_of_member = vec![0u32; members.len()];
    for (p, &m) in a.presentation.iter().enumerate() {
        pos_of_member[m] = p as u32;
    }
    let instances = a
        .presentation
        .iter()
        .map(|&m| record(items, states, kept[m]))
        .collect();
    let volume = a.volume.map(|(geometry, order)| VolumeInfo {
        geometry,
        order: order.into_iter().map(|m| pos_of_member[m]).collect(),
    });

    let mut acq: Vec<Option<i64>> = idx
        .iter()
        .map(|&i| items[i].common.acquisition_number)
        .collect();
    acq.sort_unstable();
    acq.dedup();

    let mut refusals: Vec<_> = members.iter().filter_map(|m| m.common.refusal).collect();
    refusals.sort_unstable();
    refusals.dedup();

    let image_type = names.get(first.ids.image_type);
    StackCandidate {
        signature: StackSignature {
            sop_class: names.get_opt(first.ids.sop_class).map(Box::from),
            modality: names.get_opt(first.ids.modality).map(Box::from),
            frame_of_reference: names.get_opt(first.ids.frame_ref).map(Box::from),
            rows: x.rows,
            columns: x.columns,
            samples_per_pixel: x.samples,
            photometric: Box::from(x.photometric),
            bits_allocated: x.bits_allocated,
            bits_stored: x.bits_stored,
            high_bit: x.high_bit,
            pixel_representation: x.pixel_representation,
            pixel_spacing: x.spacing,
            image_type: Box::from(image_type),
            echo_number: x.echo,
            temporal_position: x.temporal,
            diffusion_b_value: x.b_value,
            decodable_pixels: x.decodable,
            frames: x.frames,
            transfer_syntax: x.transfer_syntax,
        },
        role: role(image_type, names.get_opt(first.ids.modality)),
        class: a.class,
        instances,
        geometry_error: a.error,
        volume,
        excluded_duplicates: dups.iter().map(|&i| record(items, states, i)).collect(),
        distinct_acquisition_numbers: acq.len() as u32,
        echo,
        clip: (x.frames > 1).then(|| crate::model::ClipHead {
            series_number: x.series_number,
            description: x.description.clone(),
            protocol: x.protocol.clone(),
        }),
        group,
        refusals,
    }
}

fn echo_consistency(members: &[&Collected]) -> EchoConsistency {
    let tes: Vec<Option<f64>> = members
        .iter()
        .map(|m| m.common.echo_time.filter(|t| t.is_finite()))
        .collect();
    let present: Vec<f64> = tes.iter().flatten().copied().collect();
    if present.is_empty() {
        EchoConsistency::Consistent
    } else if present.len() != tes.len() {
        EchoConsistency::Incomplete
    } else {
        let (lo, hi) = present
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), &v| (l.min(v), h.max(v)));
        if hi - lo > ECHO_TIME_TOLERANCE_MS {
            EchoConsistency::Mixed
        } else {
            EchoConsistency::Consistent
        }
    }
}
