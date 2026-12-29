//! The list of stacks to display, built from the index result. A pure transformation: the order is
//! the presentation order of `lean-index` and is not re-sorted here. Paths, UIDs and free DICOM
//! text are not put into fields that go to the screen.

use std::collections::HashMap;
use std::sync::Arc;

use lean_decode::{ExpectedIdentity, FrameKey, SourceRevision};
use lean_geometry::ImagePlane;
use lean_index::{
    CancellationToken, DuplicateState, EchoConsistency, ImageRole, ScanOutcome, ScanReport,
    StackCandidate, StackClass,
};

/// One slice: source key, the identity expected by the index, and geometry.
#[derive(Clone)]
pub struct Slice {
    pub key: FrameKey,
    pub expected: ExpectedIdentity,
    pub plane: Option<ImagePlane>,
    /// `FrameOfReferenceUID` (not empty); for reference lines and the patient point.
    pub frame: Option<Arc<str>>,
    /// (column, row).
    pub spacing: (f64, f64),
    /// Spacing unknown; square pixels assumed.
    pub spacing_assumed: bool,
    /// Acquisition parameters and acquisition time (seconds of the day), InstanceNumber.
    pub acquisition: lean_dicom::Acquisition,
    pub time_s: Option<f64>,
    pub instance_number: Option<i64>,
    /// Acquisition moment of the slice (for the plane order only; `plan_moment`).
    pub acquired: Option<lean_index::model::Moment>,
}

/// A single `StackCandidate`; different stacks are never merged.
pub struct Stack {
    /// The visible series title (`series_title`; otherwise "Series n"); equal titles are told apart
    /// with " · k".
    pub label: String,
    /// The source title, without the " · k" separator added by the application (for the plane
    /// name).
    pub title: String,
    /// The title came from DICOM text (SeriesDescription / ProtocolName); the card shows the series
    /// number separately.
    pub named: bool,
    pub number: Option<i64>,
    /// BodyPartExamined (DICOM information).
    pub body_part: Option<String>,
    pub slices: Vec<Slice>,
    pub displayable: bool,
    /// Colliding identity: not opened automatically.
    pub conflict: bool,
    /// Stack notes (including the technical classification): for DICOM information, the scan report
    /// and the reason a series cannot be displayed. The card and the corner text show `warnings()`
    /// only.
    pub notes: Vec<&'static str>,
    /// Key of the stack in the index for MPR. The volume is built only when the user asks for it.
    pub volume: Option<lean_series_volume::SeriesRef>,
    /// A classic multi-frame clip (a single file; `slices` holds the frames in their logical order
    /// in the file). The frames are a time series: there is NO spatial slice, mm, orientation,
    /// reference line or synchronisation.
    pub clip: bool,
    /// Number of frames the candidate expects in the index that could not enter `slices` (a source
    /// lost after indexing, or the clip frame limit). Duplicates left out of the stack are not part
    /// of the expected count.
    pub missing: u64,
    /// The clip was left empty because of the catalog frame limit.
    pub clip_limited: bool,
    /// The earliest reliable acquisition moment of the plane (`plan_moment`); presentation order
    /// only.
    pub acquired: Option<lean_index::model::Moment>,
    /// A monochrome XA/RF clip. Such clips with the same number play one after another on a single
    /// card.
    pub angio: Option<Angio>,
    /// Short technical summary of the series record ("DICOM information"; contains no UID and no
    /// free text).
    pub object: Object,
    /// Place among the groups of an Enhanced CT or MR object.
    pub group: Option<lean_index::GroupInfo>,
}

/// The kind of clip that can be played together (DICOM modality). Kinds are never mixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Angio {
    Xa,
    Rf,
}

/// Non-personal technical fields of the object.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Object {
    pub kind: &'static str,
    pub frames: u32,
    pub coding: String,
    /// Decoding one frame can take longer than a clip shows it (JPEG-LS, JPEG 2000).
    pub slow: bool,
}

/// Kind of the clip: modality XA/RF and single-sample gray pixels. Without a modality the SOP class
/// decides; if the two conflict, or the modality is something else, the clip does not join a group.
fn angio_of(s: &lean_index::model::StackSignature) -> Option<Angio> {
    if s.frames < 2 || s.samples_per_pixel != 1 || !s.photometric.starts_with("MONOCHROME") {
        return None;
    }
    let class = match s.sop_class.as_deref().map(str::trim) {
        Some("1.2.840.10008.5.1.4.1.1.12.1") => Some(Angio::Xa),
        Some("1.2.840.10008.5.1.4.1.1.12.2") => Some(Angio::Rf),
        _ => None,
    };
    match s.modality.as_deref().map(str::trim) {
        Some("XA") => Some(Angio::Xa),
        Some("RF") => Some(Angio::Rf),
        None | Some("") => class,
        _ => None,
    }
}

fn object_of(s: &lean_index::model::StackSignature) -> Object {
    use lean_dicom::TransferSyntax;
    let kind = match s.sop_class.as_deref().map(str::trim) {
        Some("1.2.840.10008.5.1.4.1.1.12.1") => "X-Ray Angiographic",
        Some("1.2.840.10008.5.1.4.1.1.12.1.1") => "Enhanced XA",
        Some("1.2.840.10008.5.1.4.1.1.12.2") => "X-Ray Radiofluoroscopic",
        Some("1.2.840.10008.5.1.4.1.1.12.2.1") => "Enhanced XRF",
        Some("1.2.840.10008.5.1.4.1.1.7") => "Secondary Capture",
        Some("1.2.840.10008.5.1.4.1.1.7.2") => "Multi-frame Grayscale Byte SC",
        Some("1.2.840.10008.5.1.4.1.1.7.3") => "Multi-frame Grayscale Word SC",
        Some("1.2.840.10008.5.1.4.1.1.7.4") => "Multi-frame True Color SC",
        Some("1.2.840.10008.5.1.4.1.1.2") => "CT Image",
        Some("1.2.840.10008.5.1.4.1.1.4") => "MR Image",
        Some("1.2.840.10008.5.1.4.1.1.2.1") => "Enhanced CT",
        Some("1.2.840.10008.5.1.4.1.1.4.1") => "Enhanced MR",
        Some(lean_dicom::enhanced::ENHANCED_MR_COLOR) => "Enhanced MR Color",
        Some(_) => "other",
        None => "not specified",
    };
    Object {
        kind,
        frames: s.frames,
        coding: format!("{:?}", s.transfer_syntax),
        slow: matches!(
            s.transfer_syntax,
            TransferSyntax::JpegLsLossless
                | TransferSyntax::JpegLsNear
                | TransferSyntax::Jpeg2000Lossless
                | TransferSyntax::Jpeg2000
        ),
    }
}

/// The object says how its values become physical quantities, and this program does not do that.
pub const REAL_WORLD: &str = "real world values not applied";
/// A single image of a class whose functional groups are not read.
pub const STORED_ONLY: &str = "functional groups not applied: stored values only";

impl Stack {
    /// Why a clip is not on one card with the clips of the same number (fixed text; no personal
    /// value).
    pub fn clip_refusal(&self) -> Option<&'static str> {
        if !self.clip {
            None
        } else if self.conflict {
            Some("identity conflict")
        } else if !self.displayable {
            Some("object cannot be displayed")
        } else if self.angio.is_none() {
            Some("not a monochrome XA/RF clip")
        } else if self.number.is_none() {
            Some("no series number")
        } else if self.sop().is_none() {
            Some("no SOP Instance UID")
        } else {
            None
        }
    }

    /// SOPInstanceUID of the clip's single file.
    fn sop(&self) -> Option<&str> {
        let first = self.slices.first()?;
        first.expected.sop_instance_uid.as_deref()
    }

    /// Correctness warnings visible to the user (pixels / identity / measurement unit / load
    /// limit). Classifications such as localizer, orientation, spacing, TE or duplicate SOP are not
    /// shown on the card.
    pub fn warnings(&self) -> Vec<&'static str> {
        let refused = self.group.as_ref().and_then(|g| g.refused);
        self.notes
            .iter()
            .copied()
            .filter(|n| {
                Some(*n) == refused
                    || matches!(
                        *n,
                        "unsupported pixel format"
                            | "identity conflict"
                            | "US calibration not applied (pixels)"
                            | "frame limit exceeded"
                            | REAL_WORLD
                            | lean_index::model::COLOR_MARKED_GRAY
                            | STORED_ONLY
                    )
            })
            .collect()
    }
}

/// Series title: a valid SeriesDescription, otherwise ProtocolName. Control characters are removed
/// and runs of spaces collapsed; numbers, contrast markers, orientation and abbreviations stay as
/// they are. Nothing is invented.
pub fn series_title(description: Option<&str>, protocol: Option<&str>) -> Option<String> {
    let clean = |v: &str| {
        v.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    [description, protocol]
        .into_iter()
        .flatten()
        .map(clean)
        .find(|v| !v.is_empty())
}

/// An index separator for stacks that carry the same title in the same study (no card is dropped).
fn distinguish(stacks: &mut [Stack]) {
    let labels: Vec<String> = stacks.iter().map(|s| s.label.clone()).collect();
    for (i, s) in stacks.iter_mut().enumerate() {
        if labels.iter().filter(|l| **l == labels[i]).count() > 1 {
            let k = labels[..=i].iter().filter(|l| **l == labels[i]).count();
            s.label = format!("{} · {k}", labels[i]);
        }
    }
}

/// Upper limit for the total number of clip frames in the catalog. Only the key and the expected
/// identity are kept per frame (no copy of the metadata); a clip beyond the limit is not displayed
/// and gets an explicit note.
pub const MAX_CATALOG_CLIP_FRAMES: u64 = 50_000;

/// Physical coordinate identity of a slice (validated DICOM UIDs only).
pub fn frame_of(slice: &Slice) -> lean_geometry::navigation::Frame<'_> {
    lean_geometry::navigation::Frame {
        reference: slice.frame.as_deref(),
        series: slice.expected.series_instance_uid.as_deref(),
    }
}

pub struct Study {
    /// Shared; the patient session (`app::session`) lists the stack without copying it.
    pub stacks: Vec<Arc<Stack>>,
    /// Study identity (StudyInstanceUID, or an unresolvable key specific to the record).
    pub key: lean_index::UidKey,
    /// Patient tab group (opaque digest).
    pub patient: lean_index::StudyPatient,
    /// For the tab label only: StudyDate (DA) and the modalities.
    pub date: Option<String>,
    pub modalities: Vec<Box<str>>,
    /// Patient / study text shown on screen as in the C++ program (the owner's decision), and
    /// StudyTime.
    pub demographics: lean_dicom::Demographics,
    pub time: Option<String>,
}

impl Study {
    pub fn images(&self) -> usize {
        self.stacks.iter().map(|s| s.slices.len()).sum()
    }

    /// Planes with the same number are gathered on one card only with a resolved StudyInstanceUID
    /// and a known patient context (no new matching by patient name or ID is done).
    pub fn trusted(&self) -> bool {
        self.key.uid().is_some() && matches!(self.patient, lean_index::StudyPatient::Known(_))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub discovered: u64,
    pub unsupported: u64,
    pub invalid: u64,
    pub skipped: u64,
    pub failed: u64,
    pub duplicate: u64,
    /// A source that became unreadable between indexing and opening.
    pub lost: u64,
}

impl Counts {
    /// The non-zero ones, as visible text.
    pub fn summary(&self) -> String {
        [
            (self.unsupported, "unsupported"),
            (self.invalid, "corrupt"),
            (self.failed, "unreadable"),
            (self.skipped, "skipped"),
            (self.duplicate, "duplicate"),
            (self.lost, "lost after indexing"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

pub struct Catalog {
    /// The index for the MPR eligibility analysis and volume build (an in-memory summary only, not
    /// file content).
    pub index: Arc<lean_index::StudyIndex>,
    pub studies: Vec<Study>,
    pub counts: Counts,
    /// The reason if the scan did not complete: the list is not final.
    pub partial: Option<&'static str>,
}

/// Every fixed reason why pixels are not shown, the most frequent first and with its number of files
/// if there are several. Only for `file`, or for the whole index.
pub fn refusals(index: &lean_index::StudyIndex, file: Option<&std::path::Path>) -> Option<String> {
    let mut files: std::collections::BTreeMap<&str, std::collections::BTreeSet<u32>> =
        Default::default();
    for c in index.candidates() {
        if c.class != lean_index::StackClass::UnsupportedPixels {
            continue;
        }
        for i in &c.instances {
            let hit = file.is_none_or(|f| index.source(i.source).is_some_and(|s| *s.path == *f));
            if hit {
                let known = !c.refusals.is_empty();
                for why in c.refusals.iter().copied().chain(
                    (!known).then_some("the pixel format or the compression is not supported"),
                ) {
                    files.entry(why).or_default().insert(i.source.0);
                }
            }
        }
    }
    let mut all: Vec<_> = files.into_iter().map(|(why, n)| (n.len(), why)).collect();
    all.sort_by_key(|&(n, why)| (std::cmp::Reverse(n), why));
    let several = file.is_none() && all.iter().map(|a| a.0).sum::<usize>() > 1;
    let text = |&(n, why): &(usize, &str)| match several {
        true => format!("{why} ({n} {})", if n == 1 { "file" } else { "files" }),
        false => why.to_string(),
    };
    (!all.is_empty()).then(|| all.iter().map(text).collect::<Vec<_>>().join("; "))
}

#[cfg(test)]
impl Catalog {
    /// Test only: a catalog with an empty index.
    pub fn of(studies: Vec<Study>) -> Self {
        Self {
            index: Arc::new(lean_index::StudyIndex {
                uid: 0,
                scan: lean_index::ScanId(0),
                sources: Vec::new(),
                studies: Vec::new(),
            }),
            studies,
            counts: Counts::default(),
            partial: None,
        }
    }
}

/// `None`: cancelled.
pub fn build(report: ScanReport, synthetic: bool, token: &CancellationToken) -> Option<Catalog> {
    let partial = match report.outcome {
        ScanOutcome::Completed => None,
        ScanOutcome::Cancelled => return None,
        ScanOutcome::LimitReached(_) => Some("the scan limit was reached"),
        ScanOutcome::Failed(_) => Some("the scan stopped with an error"),
    };
    let p = report.progress;
    let mut counts = Counts {
        discovered: p.discovered,
        unsupported: p.unsupported,
        invalid: p.invalid,
        skipped: p.skipped,
        failed: p.failed,
        duplicate: p.duplicate,
        lost: 0,
    };
    let index = Arc::new(report.index);
    let mut studies = Vec::new();
    let mut clip_frames = 0u64;
    // The frames of one file share its path and revision; the file is asked once.
    type Probed = Option<(Arc<std::path::Path>, SourceRevision)>;
    let mut files: HashMap<lean_index::SourceId, Probed> = HashMap::new();
    for study in &index.studies {
        // By series number; if equal or missing, the deterministic order of the index is kept.
        let mut series: Vec<_> = study.series.iter().collect();
        series.sort_by_key(|s| (s.series_number.is_none(), s.series_number));
        let mut stacks = Vec::new();
        for (n, s) in series.iter().enumerate() {
            let number = s.series_number.map_or_else(
                || format!("Series (unnumbered {})", n + 1),
                |v| {
                    if synthetic {
                        format!("Synthetic series {v}")
                    } else {
                        format!("Series {v}")
                    }
                },
            );
            let title = series_title(
                s.description.as_ref().map(|v| v.as_str()),
                s.protocol.as_ref().map(|v| v.as_str()),
            );
            let named = title.is_some();
            let label = title.unwrap_or_else(|| number.clone());
            for (part, candidate) in s.candidates.iter().enumerate() {
                if token.is_cancelled() {
                    return None;
                }
                let frames = candidate.signature.frames;
                if frames > 1 {
                    // The candidate is a single clip (the index separates clips by path); frames
                    // are 0-based, in file order.
                    let within = clip_frames + u64::from(frames) <= MAX_CATALOG_CLIP_FRAMES;
                    let clip = candidate
                        .instances
                        .first()
                        .filter(|_| candidate.instances.len() == 1 && within)
                        .and_then(|i| {
                            let source = index.source(i.source)?;
                            let revision = SourceRevision::probe(&source.path).ok()?;
                            let path = Arc::<std::path::Path>::from(source.path.as_path());
                            Some(
                                (0..frames)
                                    .map(|k| {
                                        clip_slice(
                                            &study.key,
                                            &s.key,
                                            candidate,
                                            i,
                                            FrameKey::new(path.clone(), k, revision),
                                        )
                                    })
                                    .collect::<Vec<_>>(),
                            )
                        });
                    let mut notes = notes(study, s, candidate);
                    notes.push("multi-frame clip");
                    if !within {
                        notes.push("frame limit exceeded");
                    }
                    let slices = clip.unwrap_or_default();
                    // The clip's own name and number, not those of the other clip under the same
                    // series UID.
                    let head = candidate.clip.as_ref();
                    let own = head.and_then(|h| {
                        series_title(
                            h.description.as_ref().map(|v| v.as_str()),
                            h.protocol.as_ref().map(|v| v.as_str()),
                        )
                    });
                    let own_number = head.map_or(s.series_number, |h| h.series_number);
                    let named = own.is_some();
                    let label = own.unwrap_or_else(|| number.clone());
                    if slices.is_empty() && within {
                        counts.lost += 1;
                    }
                    clip_frames += slices.len() as u64;
                    stacks.push(Stack {
                        body_part: s.body_part.as_ref().map(|v| v.as_str().trim().to_string()),
                        volume: Some(lean_series_volume::SeriesRef {
                            index: index.uid,
                            study: study.key.clone(),
                            series: s.key.clone(),
                            candidate: part,
                        }),
                        title: label.clone(),
                        label,
                        named,
                        number: own_number,
                        displayable: candidate.class != StackClass::UnsupportedPixels
                            && !slices.is_empty(),
                        conflict: candidate.class == StackClass::IdentityConflict,
                        notes,
                        missing: if slices.is_empty() {
                            u64::from(frames)
                        } else {
                            0
                        },
                        clip_limited: !within,
                        slices,
                        clip: true,
                        acquired: plan_moment(&candidate.instances),
                        angio: angio_of(&candidate.signature),
                        object: object_of(&candidate.signature),
                        group: None,
                    });
                    continue;
                }
                let mut slices = Vec::with_capacity(candidate.instances.len());
                let mut missing = 0u64;
                for i in &candidate.instances {
                    let file = files.entry(i.source).or_insert_with(|| {
                        let source = index.source(i.source)?;
                        let revision = SourceRevision::probe(&source.path).ok()?;
                        Some((source.path.as_path().into(), revision))
                    });
                    let slice = file.as_ref().map(|(path, revision)| {
                        let key = FrameKey::new(path.clone(), i.frame, *revision);
                        slice_of(&study.key, &s.key, candidate, i, key)
                    });
                    match slice {
                        Some(slice) => slices.push(slice),
                        None => {
                            counts.lost += 1;
                            missing += 1;
                        }
                    }
                }
                // An Enhanced object brings its own name and number, and each of its groups the
                // values that set it apart ("Phase 2"): windows opened from it carry them too.
                let group = candidate.group.clone();
                let (label, title, named, own_number) = match &group {
                    Some(g) => {
                        let own = series_title(
                            g.head.description.as_ref().map(|v| v.as_str()),
                            g.head.protocol.as_ref().map(|v| v.as_str()),
                        );
                        let named = own.is_some();
                        let title = own.unwrap_or_else(|| number.clone());
                        let name = crate::dims::group_name(g);
                        let label = if name.is_empty() {
                            title.clone()
                        } else {
                            format!("{title} · {name}")
                        };
                        (label, title, named, g.head.series_number)
                    }
                    None => (label.clone(), label.clone(), named, s.series_number),
                };
                stacks.push(Stack {
                    body_part: s.body_part.as_ref().map(|v| v.as_str().trim().to_string()),
                    volume: Some(lean_series_volume::SeriesRef {
                        index: index.uid,
                        study: study.key.clone(),
                        series: s.key.clone(),
                        candidate: part,
                    }),
                    label,
                    title,
                    named,
                    number: own_number,
                    displayable: candidate.class != StackClass::UnsupportedPixels
                        && !slices.is_empty(),
                    conflict: candidate.class == StackClass::IdentityConflict,
                    notes: notes(study, s, candidate),
                    slices,
                    clip: false,
                    missing,
                    clip_limited: false,
                    acquired: plan_moment(&candidate.instances),
                    angio: None,
                    object: Object {
                        frames: (group.as_ref())
                            .map_or(candidate.signature.frames, |g| g.object_frames),
                        ..object_of(&candidate.signature)
                    },
                    group,
                });
            }
        }
        distinguish(&mut stacks);
        studies.push(Study {
            stacks: stacks.into_iter().map(Arc::new).collect(),
            key: study.key.clone(),
            patient: study.patient,
            date: study.date.as_ref().map(|d| d.as_str().trim().to_string()),
            modalities: study.modalities.clone(),
            demographics: study.demographics.clone(),
            time: study.time.as_ref().map(|t| t.as_str().trim().to_string()),
        });
    }
    Some(Catalog {
        index,
        studies,
        counts,
        partial,
    })
}

/// Start of the plane: the earliest among the moments from the best source (Acquisition > Content >
/// Series); if that source has dated moments, only dated ones are compared. It is not the first
/// slice in display order.
fn plan_moment(instances: &[lean_index::InstanceRecord]) -> Option<lean_index::model::Moment> {
    earliest(instances.iter().filter_map(|i| i.acquired))
}

/// The `plan_moment` rule applied to the moments themselves (planes split from a stack follow the
/// same rule).
fn earliest(
    moments: impl Iterator<Item = lean_index::model::Moment> + Clone,
) -> Option<lean_index::model::Moment> {
    let best = moments.clone().map(|m| m.source).min()?;
    let of_best = || moments.clone().filter(move |m| m.source == best);
    let dated = of_best().any(|m| m.date.is_some());
    of_best()
        .filter(|m| !dated || m.date.is_some())
        .min_by(|a, b| {
            (a.date.unwrap_or(0), a.seconds)
                .partial_cmp(&(b.date.unwrap_or(0), b.seconds))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// Presentation order of the cards (a permutation of the stack indices). When off, the identity
/// order. When on, only consecutive cards with the same numeric SeriesNumber are re-ordered by
/// acquisition moment (oldest to newest): by (date, time) if the whole group is dated, otherwise by
/// time only; cards without a moment go to the end of the group; ties keep the catalog order.
/// Unnumbered cards and other studies do not join a group.
pub fn plan_order(stacks: &[Arc<Stack>], on: bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..stacks.len()).collect();
    if !on {
        return order;
    }
    let mut start = 0;
    while start < order.len() {
        let number = stacks[order[start]].number;
        let mut end = start + 1;
        while number.is_some() && end < order.len() && stacks[order[end]].number == number {
            end += 1;
        }
        if end - start > 1 {
            let moments: Vec<_> = order[start..end]
                .iter()
                .map(|&i| stacks[i].acquired)
                .collect();
            let run: Vec<usize> = order[start..end].to_vec();
            for (k, at) in by_moment(&moments).into_iter().enumerate() {
                order[start + k] = run[at];
            }
        }
        start = end;
    }
    order
}

/// Stable order by moments (oldest to newest): by (date, time) if all moments are dated, otherwise
/// by time only (no date is invented); those without a moment last; ties keep the input order.
fn by_moment(moments: &[Option<lean_index::model::Moment>]) -> Vec<usize> {
    let all_dated = moments.iter().flatten().all(|m| m.date.is_some());
    let key = |i: usize| {
        moments[i].map(|m| {
            let day = if all_dated { m.date.unwrap_or(0) } else { 0 };
            (day, m.seconds)
        })
    };
    let mut order: Vec<usize> = (0..moments.len()).collect();
    order.sort_by(|&a, &b| match (key(a), key(b)) {
        (Some(x), Some(y)) => x.0.cmp(&y.0).then(x.1.total_cmp(&y.1)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    order
}

/// One plane on a card: the actual stack and its local slices, in the plane's own physical order.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub stack: usize,
    /// `None`: the whole stack in its own order; `Some`: one orientation of a mixed-orientation
    /// stack.
    pub slices: Option<Vec<u32>>,
    pub len: usize,
    /// The name shown on the card: the stack title or (for an orientation of the same stack) "title
    /// · Coronal".
    pub name: String,
    /// The source title (SeriesDescription / ProtocolName or "Series n"), unchanged.
    pub title: String,
    /// The orientation the application derived from geometry; only for a part of a
    /// mixed-orientation stack.
    pub side: Option<&'static str>,
    acquired: Option<lean_index::model::Moment>,
}

/// Whether the title already states this orientation (as a word; case and the Turkish i/ı
/// distinction are ignored). Ambiguous abbreviations do not count as an orientation: known
/// spellings only.
fn says_side(title: &str, side: &str) -> bool {
    let fold = |s: &str| -> String {
        s.chars()
            .flat_map(|c| match c {
                'İ' | 'I' | 'ı' => vec!['i'],
                c => c.to_lowercase().collect(),
            })
            .collect()
    };
    let words: &[&str] = match side {
        "Axial" => &[
            "aksiyel",
            "aksiyal",
            "axial",
            "ax",
            "aks",
            "transvers",
            "transverse",
            "tra",
        ],
        "Coronal" => &["koronal", "coronal", "cor", "kor"],
        _ => &["sagital", "sagittal", "sag"],
    };
    fold(title)
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| words.contains(&w))
}

/// Short orientation of the plane from the geometry of its middle slice; "Oblique" if more than 20°
/// from a main axis.
pub fn plan_side(stack: &Stack, plan: &Plan) -> Option<&'static str> {
    let n = stack
        .slices
        .get(plan.local(plan.len / 2))?
        .plane
        .as_ref()?
        .normal();
    let (x, y, z) = (n.x.abs(), n.y.abs(), n.z.abs());
    let most = x.max(y).max(z);
    Some(if most < 0.94 {
        "Oblique"
    } else if most == z {
        "Axial"
    } else if most == y {
        "Coronal"
    } else {
        "Sagittal"
    })
}

impl Plan {
    /// The orientation that is not written because the name already states it.
    pub fn extra_side(&self, side: Option<&'static str>) -> Option<&'static str> {
        side.filter(|s| self.side.is_none() && !says_side(&self.title, s))
    }

    pub fn local(&self, k: usize) -> usize {
        self.slices.as_ref().map_or(k, |v| v[k] as usize)
    }

    /// The name shown on the card, in the plane list and over the image. The source title stays as
    /// it is; the orientation derived by the application is added only if the title does not state
    /// it (the orientation is not written twice), and the " · k" suffix that separates equal titles
    /// is not used (a plane is already numbered as "Plane k/n").
    pub fn shown(&self) -> String {
        match self.side {
            Some(side) if !says_side(&self.title, side) => format!("{} · {side}", self.title),
            _ => self.title.clone(),
        }
    }
}

/// A card in the list. A single-plane card is a stack itself; a multi-plane card shows the planes
/// with the same SeriesNumber in the same study one after another in acquisition order.
/// Presentation only: no frame, pixel or stack is copied; the mapping position ↔ (actual stack,
/// local slice) is a small table.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub plans: Vec<Plan>,
    /// First position of each plane within the card.
    starts: Vec<usize>,
    pub total: usize,
    pub number: Option<i64>,
    /// (stack, local slice → card position), for split stacks only.
    back: Vec<(usize, Vec<u32>)>,
    /// The planes are temporal clips (frames are counted, not slices).
    pub clip: bool,
    /// The planes are the groups of one Enhanced object ("30 slices × 4 phases"): navigation stays
    /// within a group.
    pub enhanced: Option<Groups>,
}

/// How the groups of an Enhanced object are written on its card.
#[derive(Debug, Clone, PartialEq)]
pub struct Groups {
    pub count: String,
    /// One group and several.
    pub part: (&'static str, &'static str),
}

impl Card {
    fn new(plans: Vec<Plan>, number: Option<i64>) -> Self {
        let mut starts = Vec::with_capacity(plans.len());
        let mut total = 0;
        let mut back: Vec<(usize, Vec<u32>)> = Vec::new();
        for p in &plans {
            starts.push(total);
            if let Some(v) = &p.slices {
                let at = match back.iter().position(|b| b.0 == p.stack) {
                    Some(i) => i,
                    None => {
                        let n = v.iter().map(|&x| x as usize + 1).max().unwrap_or(0);
                        back.push((p.stack, vec![u32::MAX; n]));
                        back.len() - 1
                    }
                };
                for (k, &local) in v.iter().enumerate() {
                    let table = &mut back[at].1;
                    if table.len() <= local as usize {
                        table.resize(local as usize + 1, u32::MAX);
                    }
                    table[local as usize] = (total + k) as u32;
                }
            }
            total += p.len;
        }
        Self {
            plans,
            starts,
            total,
            number,
            back,
            clip: false,
            enhanced: None,
        }
    }
    /// More than one plane: a card navigated plane after plane.
    pub fn grouped(&self) -> bool {
        self.plans.len() > 1
    }
    /// Stack of the first plane (the identity of the card; for clicks and the thumbnail).
    pub fn first(&self) -> usize {
        self.plans[0].stack
    }
    pub fn holds(&self, stack: usize) -> bool {
        self.plans.iter().any(|p| p.stack == stack)
    }
    /// Card position → (plane, actual stack, local slice). The position is clamped.
    pub fn locate(&self, position: usize) -> (usize, usize, usize) {
        let position = position.min(self.total.saturating_sub(1));
        let k = self
            .starts
            .partition_point(|&s| s <= position)
            .saturating_sub(1);
        let plan = &self.plans[k];
        (k, plan.stack, plan.local(position - self.starts[k]))
    }
    /// (actual stack, local slice) → card position.
    pub fn position(&self, stack: usize, local: usize) -> Option<usize> {
        if let Some((_, table)) = self.back.iter().find(|b| b.0 == stack) {
            return table
                .get(local)
                .filter(|&&p| p != u32::MAX)
                .map(|&p| p as usize);
        }
        let k = self.plans.iter().position(|p| p.stack == stack)?;
        (local < self.plans[k].len).then(|| self.starts[k] + local)
    }
    /// First position of the plane within the card.
    pub fn start(&self, plan: usize) -> usize {
        self.starts[plan]
    }
}

/// Card list and the stack → card mapping.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cards {
    pub list: Vec<Card>,
    of: Vec<usize>,
}

impl Cards {
    /// An empty list with `slots` positions (filled study by study with `append`).
    pub fn empty(slots: usize) -> Self {
        Self {
            list: Vec::new(),
            of: vec![usize::MAX; slots],
        }
    }

    /// Moves the cards of one study to the session positions (offset `base`) and appends them.
    /// Cards hold only stacks of their own study.
    pub fn append(&mut self, other: Cards, base: usize) {
        let from = self.list.len();
        for (i, k) in other.of.iter().enumerate() {
            if *k != usize::MAX
                && let Some(at) = self.of.get_mut(base + i)
            {
                *at = from + k;
            }
        }
        self.list.extend(other.list.into_iter().map(|mut c| {
            c.plans.iter_mut().for_each(|p| p.stack += base);
            c.back.iter_mut().for_each(|b| b.0 += base);
            c
        }));
    }

    pub fn of(&self, stack: usize) -> Option<&Card> {
        self.list.get(*self.of.get(stack)?)
    }
}

/// Whether a stack may join a card group of the same number: a reliable study (resolved StudyUID
/// and known patient), a valid SeriesNumber, displayable, no identity conflict. Monochrome XA/RF
/// clips may join too, but only with their own kind (the `cards` key): a time series and an
/// anatomical slice series are never mixed on one card. A different SeriesInstanceUID or name is
/// not an obstacle.
fn joins(stack: &Stack) -> bool {
    if stack.clip {
        return stack.clip_refusal().is_none();
    }
    stack.number.is_some() && stack.displayable && !stack.conflict
}

/// The card of an Enhanced object: its groups in the order of their values. Not a matter of the
/// series number or of the preference: the groups are parts of one object.
fn group_card(stacks: &[Arc<Stack>], own: &[usize]) -> Card {
    let groups: Vec<_> = (own.iter())
        .filter_map(|&i| Some((stacks[i].group.as_ref()?, stacks[i].slices.len())))
        .collect();
    let plans = (own.iter().zip(&groups))
        .map(|(&i, (g, len))| {
            let name = crate::dims::group_name(g);
            Plan {
                stack: i,
                slices: None,
                len: *len,
                name: name.clone(),
                title: name,
                side: None,
                acquired: stacks[i].acquired,
            }
        })
        .collect();
    let mut card = Card::new(plans, stacks[own[0]].number);
    card.enhanced = Some(Groups {
        count: crate::dims::count_text(&groups),
        part: match &groups[0].0.axes[..] {
            [axis] => crate::dims::nouns(axis.kind),
            _ => ("group", "groups"),
        },
    });
    card
}

/// Splits a mixed-orientation stack into orientations; each orientation is put into its own
/// physical order by the rule of the index (top to bottom for axial, volume order for the others;
/// failing that, the relative order in the stack).
fn split(i: usize, stack: &Stack) -> Option<Vec<Plan>> {
    const SAME: f64 = 0.999_847_695_156_391_3;
    if !stack.notes.contains(&"mixed orientation") {
        return None;
    }
    let planes: Vec<ImagePlane> = stack
        .slices
        .iter()
        .map(|s| s.plane)
        .collect::<Option<_>>()?;
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (k, p) in planes.iter().enumerate() {
        let n = p.normal();
        match groups.iter_mut().find(|g| {
            let m = planes[g[0]].normal();
            (n.x * m.x + n.y * m.y + n.z * m.z).abs() >= SAME
        }) {
            Some(g) => g.push(k),
            None => groups.push(vec![k]),
        }
    }
    if groups.len() < 2 {
        return None;
    }
    Some(
        groups
            .into_iter()
            .map(|g| {
                let own: Vec<ImagePlane> = g.iter().map(|&k| planes[k]).collect();
                let order = if lean_geometry::is_axial(&own[0]) {
                    Some(lean_geometry::display_order_superior_to_inferior(&own))
                } else {
                    lean_geometry::volume_order(&own).ok()
                };
                let slices: Vec<u32> = match order {
                    Some(o) => o.into_iter().map(|j| g[j] as u32).collect(),
                    None => g.iter().map(|&k| k as u32).collect(),
                };
                let n = own[0].normal();
                let side = if n.z.abs() >= n.x.abs().max(n.y.abs()) {
                    "Axial"
                } else if n.y.abs() >= n.x.abs() {
                    "Coronal"
                } else {
                    "Sagittal"
                };
                Plan {
                    stack: i,
                    len: slices.len(),
                    acquired: earliest(
                        slices
                            .iter()
                            .filter_map(|&k| stack.slices[k as usize].acquired),
                    ),
                    slices: Some(slices),
                    name: format!("{} · {side}", stack.label),
                    title: stack.title.clone(),
                    side: Some(side),
                }
            })
            .collect(),
    )
}

/// Key for gathering on one card: series number and (for clips) the angiography kind.
type Joint = (i64, Option<Angio>);

/// Cards. When off, each stack is its own card, in identity order. When on (in `plan_order` order),
/// stacks of a reliable study that may join and share a SeriesNumber are gathered on one card at
/// the place of the first, even if they are not neighbors in the list; planes as blocks in
/// acquisition order (`by_moment`), each plane in its own physical order. Monochrome angiography
/// clips with the same number are gathered among themselves and never mixed with static planes.
/// Other clips, conflicts, non-displayable and unnumbered stacks stay on their own cards.
pub fn cards(stacks: &[Arc<Stack>], trusted: bool, on: bool) -> Cards {
    let order = plan_order(stacks, on);
    let mut list: Vec<Card> = Vec::new();
    let mut of = vec![usize::MAX; stacks.len()];
    let mut groups: Vec<(Joint, usize, Vec<Plan>)> = Vec::new();
    let whole = |i: usize| Plan {
        stack: i,
        slices: None,
        len: stacks[i].slices.len(),
        name: stacks[i].label.clone(),
        title: stacks[i].title.clone(),
        side: None,
        acquired: stacks[i].acquired,
    };
    for &i in &order {
        let stack = &stacks[i];
        if let Some(g) = &stack.group {
            if of[i] != usize::MAX {
                continue;
            }
            let same = |s: &Stack| s.group.as_ref().is_some_and(|o| o.object == g.object);
            let own: Vec<usize> = (0..stacks.len()).filter(|&k| same(&stacks[k])).collect();
            own.iter().for_each(|&k| of[k] = list.len());
            list.push(if own.len() > 1 {
                group_card(stacks, &own)
            } else {
                Card::new(vec![whole(i)], stack.number)
            });
            continue;
        }
        if on && trusted && joins(stack) {
            let number = (stack.number.unwrap_or_default(), stack.angio);
            // A second copy of the same SOP does not join the group (it does not play twice); it
            // stays visible on its own card.
            let twin = |g: &((i64, Option<Angio>), usize, Vec<Plan>)| {
                stack.clip
                    && g.0 == number
                    && g.2.iter().any(|p| stacks[p.stack].sop() == stack.sop())
            };
            if groups.iter().any(twin) {
                of[i] = list.len();
                list.push(Card::new(vec![whole(i)], stack.number));
                continue;
            }
            let plans = split(i, stack).unwrap_or_else(|| vec![whole(i)]);
            match groups.iter_mut().find(|g| g.0 == number) {
                Some(g) => g.2.extend(plans),
                None => {
                    groups.push((number, list.len(), plans));
                    // Placeholder; replaced by the group card below.
                    list.push(Card::new(vec![whole(i)], stack.number));
                }
            }
            continue;
        }
        of[i] = list.len();
        list.push(Card::new(vec![whole(i)], stack.number));
    }
    for (number, at, plans) in groups {
        let moments: Vec<_> = plans.iter().map(|p| p.acquired).collect();
        let mut plans: Vec<Plan> = by_moment(&moments)
            .into_iter()
            .map(|k| plans[k].clone())
            .collect();
        // An unnamed clip is referred to by its index in the group; no distinction is invented that
        // the source does not state.
        if number.1.is_some() && plans.len() > 1 {
            for (k, p) in plans.iter_mut().enumerate() {
                if !stacks[p.stack].named {
                    p.name = format!("Clip {}", k + 1);
                    p.title.clone_from(&p.name);
                }
            }
        }
        for p in &plans {
            of[p.stack] = at;
        }
        list[at] = Card::new(plans, Some(number.0));
    }
    for card in &mut list {
        card.clip = stacks[card.first()].clip;
    }
    Cards { list, of }
}

fn slice_of(
    study: &lean_index::UidKey,
    series: &lean_index::UidKey,
    candidate: &StackCandidate,
    i: &lean_index::InstanceRecord,
    key: FrameKey,
) -> Slice {
    let spacing = match (&i.plane, candidate.signature.pixel_spacing) {
        (Some(p), _) => Some((p.spacing().column, p.spacing().row)),
        (None, Some([row, column])) if row > 0.0 && column > 0.0 => Some((column, row)),
        _ => None,
    };
    Slice {
        key,
        frame: candidate
            .signature
            .frame_of_reference
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(Arc::from),
        expected: ExpectedIdentity {
            study_instance_uid: study.uid().map(Into::into),
            series_instance_uid: series.uid().map(Into::into),
            sop_instance_uid: i.sop_uid.clone(),
            rows: Some(candidate.signature.rows),
            columns: Some(candidate.signature.columns),
            image_position: i.plane.as_ref().map(|p| {
                let o = p.origin();
                [o.0.x, o.0.y, o.0.z]
            }),
        },
        plane: i.plane,
        spacing: spacing.unwrap_or((1.0, 1.0)),
        spacing_assumed: spacing.is_none(),
        acquisition: i.acquisition,
        time_s: i.acquisition_time_s,
        instance_number: i.instance_number,
        acquired: i.acquired,
    }
}

/// A clip frame. The position / spacing in the file is not applied to the frame: no plane,
/// FrameOfReference or position expectation, and the spacing is "square pixels assumed" (no mm is
/// invented).
fn clip_slice(
    study: &lean_index::UidKey,
    series: &lean_index::UidKey,
    candidate: &StackCandidate,
    i: &lean_index::InstanceRecord,
    key: FrameKey,
) -> Slice {
    Slice {
        key,
        frame: None,
        expected: ExpectedIdentity {
            study_instance_uid: study.uid().map(Into::into),
            series_instance_uid: series.uid().map(Into::into),
            sop_instance_uid: i.sop_uid.clone(),
            rows: Some(candidate.signature.rows),
            columns: Some(candidate.signature.columns),
            image_position: None,
        },
        plane: None,
        spacing: (1.0, 1.0),
        spacing_assumed: true,
        acquisition: i.acquisition,
        time_s: i.acquisition_time_s,
        instance_number: i.instance_number,
        acquired: i.acquired,
    }
}

/// The feature that is off in this build and would read this kind of file. Whether the file then
/// fits the profile of that feature is not known here.
fn build_hint(sig: &lean_index::StackSignature) -> Option<&'static str> {
    use lean_dicom::TransferSyntax as T;
    match (sig.transfer_syntax, sig.samples_per_pixel) {
        (T::JpegBaseline, 3) if !cfg!(feature = "jpeg-color") => {
            Some("needs a build with jpeg-color")
        }
        (T::JpegBaseline, 1) if !cfg!(feature = "jpeg-baseline") => {
            Some("needs a build with jpeg-baseline")
        }
        (T::JpegLossless | T::JpegLosslessSv1, 1) if !cfg!(feature = "jpeg-lossless") => {
            Some("needs a build with jpeg-lossless")
        }
        (T::JpegLsLossless | T::JpegLsNear, _) if !cfg!(feature = "jpeg-ls") => {
            Some("needs a build with jpeg-ls")
        }
        (T::Jpeg2000Lossless | T::Jpeg2000, _) if !cfg!(feature = "jpeg-2000") => {
            Some("needs a build with jpeg-2000")
        }
        _ => None,
    }
}

fn notes(
    study: &lean_index::StudyRecord,
    series: &lean_index::SeriesRecord,
    c: &StackCandidate,
) -> Vec<&'static str> {
    let mut out = Vec::new();
    match c.class {
        StackClass::UnsupportedPixels => {
            // A class with functional groups says itself why it is not shown.
            let class = c.signature.sop_class.as_deref();
            if c.refusals.is_empty() {
                out.extend(lean_dicom::enhanced::unsupported_class(class));
            }
            out.extend(&c.refusals);
            out.push("unsupported pixel format");
            out.extend(build_hint(&c.signature));
        }
        StackClass::IdentityConflict => out.push("identity conflict"),
        StackClass::AmbiguousStack => out.push("ambiguous stack"),
        StackClass::IncompleteGeometry => out.push("missing geometry"),
        StackClass::MixedOrientation => out.push("mixed orientation"),
        StackClass::IrregularStack => out.push("irregular spacing"),
        StackClass::SingleImage
        | StackClass::DisplayableStack
        | StackClass::RegularVolumeCandidate => {}
    }
    if study.key.uid().is_none() || series.key.uid().is_none() {
        out.push("missing UID");
    }
    // A color card and US calibration (not applied) as permanent notes.
    if c.signature.samples_per_pixel == 3 {
        out.push("color");
    }
    if c.signature
        .sop_class
        .as_deref()
        .is_some_and(|u| lean_dicom::color::ULTRASOUND_SOP_CLASSES.contains(&u))
    {
        out.push("US calibration not applied (pixels)");
    }
    if let Some(g) = &c.group {
        out.extend(g.refused);
        out.extend(g.note);
        if g.real_world_mapping {
            out.push(REAL_WORLD);
        }
    } else if c.class != StackClass::UnsupportedPixels
        && lean_dicom::enhanced::unsupported_class(c.signature.sop_class.as_deref()).is_some()
    {
        out.push(STORED_ONLY);
    }
    if c.role == ImageRole::Localizer {
        out.push("localizer");
    }
    if c.echo == EchoConsistency::Mixed {
        out.push("different TE");
    }
    if !c.excluded_duplicates.is_empty()
        || c.instances
            .iter()
            .any(|i| i.duplicate == DuplicateState::UnresolvedDuplicate)
    {
        out.push("duplicate SOP");
    }
    out
}

/// Patient direction at the right edge of the screen; the rule of C++ `display_orientation.h`
/// (without rotation / mirroring): only if both axes are within 1° of a main axis and
/// perpendicular, and the screen's right lies on the patient x axis.
pub fn right_label(plane: &ImagePlane) -> Option<char> {
    right_label_turned(
        plane.x_direction(),
        plane.y_direction(),
        crate::gpu::IDENTITY,
    )
}

/// Patient direction at the right of the screen for a rotated / mirrored image (C++ `rightLabel`,
/// `display_orientation.h:30-35`): right = `x·a + y·b`.
pub fn right_label_turned(
    x: lean_geometry::Vec3,
    y: lean_geometry::Vec3,
    m: [f64; 4],
) -> Option<char> {
    const COSINE: f64 = 0.999_847_695_156_391_3;
    let cardinal = |v: lean_geometry::Vec3| {
        let norm = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
        (norm - 1.0).abs() < 1e-4 && v.x.abs().max(v.y.abs()).max(v.z.abs()) >= COSINE
    };
    if !cardinal(x) || !cardinal(y) || (x.x * y.x + x.y * y.y + x.z * y.z).abs() > 1e-4 {
        return None;
    }
    // DICOM LPS: +x is the patient's left.
    let right = x.x * m[0] + y.x * m[1];
    (right >= COSINE)
        .then_some('L')
        .or_else(|| (right <= -COSINE).then_some('R'))
}

#[cfg(test)]
mod tests {
    /// Planes with the same number are put into acquisition order in presentation only; stacks,
    /// identities and slice counts do not change; unnumbered stacks and other studies do not join
    /// the group; when off, the identity order.
    #[test]
    fn same_number_plans_follow_acquisition_order() {
        let dir = crate::fixture::plans().expect("fixture");
        let token = CancellationToken::new();
        let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        let study = c
            .studies
            .iter()
            .find(|s| s.key.uid().is_some_and(|u| u.ends_with(".61")))
            .expect("study 61");
        let other = c
            .studies
            .iter()
            .find(|s| s.key.uid().is_some_and(|u| u.ends_with(".62")))
            .expect("study 62");
        assert_eq!(other.stacks.len(), 1, "another study stays separate");
        let counts = |order: &[usize]| -> Vec<usize> {
            order
                .iter()
                .map(|&i| study.stacks[i].slices.len())
                .collect()
        };
        let off = plan_order(&study.stacks, false);
        assert_eq!(off, (0..study.stacks.len()).collect::<Vec<_>>());
        let on = plan_order(&study.stacks, true);
        // A permutation: every stack exactly once.
        let mut sorted = on.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, off);
        // Two planes with equal times (5 and 6 slices) keep the catalog order.
        let pos = |n: usize, o: &[usize]| counts(o).iter().position(|&c| c == n).unwrap();
        let mut want = crate::fixture::PLANS_ON.to_vec();
        if pos(6, &off) < pos(5, &off) {
            want.swap(2, 3);
        }
        assert_eq!(counts(&on), want);
        // Two planes under the same UID (coronal 3, axial 4) stay as separate cards.
        let uid = |n: usize| {
            let i = on[pos(n, &on)];
            study.stacks[i]
                .volume
                .as_ref()
                .and_then(|v| v.series.uid().map(str::to_string))
        };
        assert_eq!(uid(3), uid(4));
        assert_ne!(uid(3), uid(5));
        // An unnumbered card is last and stays in place.
        assert_eq!(study.stacks[*on.last().unwrap()].number, None);
        // Not the first slice in display order but the earliest of the plane: coronal 09:00:00.25.
        let first = &study.stacks[on[0]];
        assert!(
            first
                .acquired
                .is_some_and(|m| (m.seconds - 32_400.25).abs() < 1e-6)
        );
    }

    fn one_card_study(c: &Catalog, suffix: &str) -> usize {
        c.studies
            .iter()
            .position(|s| s.key.uid().is_some_and(|u| u.ends_with(suffix)))
            .expect("tetkik")
    }

    /// The real index path. Two orientations under the same UID and FrameOfReference become a
    /// single "mixed orientation" stack in the index, with their slices interleaved along one axis
    /// (where the problem comes from); the card layer splits it into planes and shows each plane in
    /// its own physical order, one after another in acquisition order. The same number with
    /// different UIDs is grouped too; clips, unnumbered stacks and other studies stay separate.
    /// When off, the cards are the stacks themselves (identity order).
    #[test]
    fn same_number_plans_are_one_card_with_a_seamless_map() {
        let dir = crate::fixture::one_card().expect("fixture");
        let token = CancellationToken::new();
        let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        let study = &c.studies[one_card_study(&c, ".63")];
        assert!(study.trusted());
        // Index: the two planes of number 2 are in one mixed stack and interleaved.
        let mixed = &study.stacks[0];
        assert!(mixed.notes.contains(&"mixed orientation"));
        assert_eq!(mixed.slices.len(), 20);
        let axial = |s: &Slice| s.plane.is_some_and(|p| p.normal().z.abs() > 0.5);
        let runs = mixed
            .slices
            .windows(2)
            .filter(|w| axial(&w[0]) != axial(&w[1]))
            .count();
        assert!(runs > 1, "the index interleaves the planes (discovery)");

        let on = cards(&study.stacks, true, true);
        let lens: Vec<Vec<usize>> = on
            .list
            .iter()
            .map(|k| k.plans.iter().map(|p| p.len).collect())
            .collect();
        let want: Vec<Vec<usize>> = crate::fixture::ONE_CARD_ON
            .iter()
            .map(|v| v.to_vec())
            .collect();
        assert_eq!(lens, want);
        let two = &on.list[0];
        assert_eq!(two.total, 20);
        assert_eq!(two.number, Some(2));
        assert!(two.plans[0].name.ends_with("Axial"));
        assert!(two.plans[1].name.ends_with("Coronal"));
        // The displayed name is the source title; the derived orientation is added at most once.
        for p in &two.plans {
            let side = p.side.expect("orientation part");
            let shown = p.shown();
            assert!(shown == p.title || shown == format!("{} · {side}", p.title));
        }
        // Mapping: every position is one actual frame and every actual frame one position; physical
        // order within a plane.
        let mut seen = std::collections::HashSet::new();
        for pos in 0..two.total {
            let (k, stack, local) = two.locate(pos);
            assert!(seen.insert((stack, local)), "no repetition: {pos}");
            assert_eq!(two.position(stack, local), Some(pos));
            assert_eq!(k, usize::from(pos >= 12));
        }
        let at = |pos: usize| {
            let (_, s, l) = two.locate(pos);
            study.stacks[s].slices[l].plane.unwrap()
        };
        // The axial plane runs top to bottom, the coronal plane in its own volume order, and the
        // orientation changes at the boundary.
        for pos in 1..12 {
            assert!(at(pos).origin().0.z < at(pos - 1).origin().0.z);
        }
        assert!(at(11).normal().z.abs() > 0.5 && at(12).normal().z.abs() < 0.5);
        let ys: Vec<f64> = (12..20).map(|p| at(p).origin().0.y).collect();
        assert!(
            ys.windows(2).all(|w| w[1] > w[0]) || ys.windows(2).all(|w| w[1] < w[0]),
            "the coronal plane runs in one direction: {ys:?}"
        );
        // Number 3 with different UIDs: early (6) then late (5).
        let three = &on.list[2];
        assert_eq!(three.number, Some(3));
        assert_ne!(
            study.stacks[three.plans[0].stack]
                .volume
                .as_ref()
                .map(|v| &v.series),
            study.stacks[three.plans[1].stack]
                .volume
                .as_ref()
                .map(|v| &v.series)
        );
        // The clip is a separate card, and so are the unnumbered ones.
        assert!(study.stacks[on.list[1].first()].clip);
        assert!(on.list[3..].iter().all(|k| !k.grouped()));
        // Another study does not join the group.
        let other = &c.studies[one_card_study(&c, ".64")];
        assert_eq!(cards(&other.stacks, other.trusted(), true).list.len(), 1);
        // Off: the plain cards.
        let off = cards(&study.stacks, true, false);
        assert_eq!(off.list.len(), study.stacks.len());
        assert!(
            off.list
                .iter()
                .enumerate()
                .all(|(i, k)| !k.grouped() && k.first() == i)
        );
        // Unreliable context (unresolved study or unknown patient): no grouping.
        assert!(
            cards(&study.stacks, false, true)
                .list
                .iter()
                .all(|k| !k.grouped())
        );
    }

    /// Monochrome XA clips with the same number in the same study sit one after another on a single
    /// card; a different name or series UID is not an obstacle, static slices and other studies are
    /// not mixed in, and frames are not interleaved.
    /// (series number, is it a clip card, names and lengths of the planes).
    type Shape = (Option<i64>, bool, Vec<(String, usize)>);

    #[test]
    fn same_number_angio_clips_share_one_card_in_time_order() {
        let dir = crate::fixture::angio().expect("fixture");
        let token = CancellationToken::new();
        let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        let study = &c.studies[one_card_study(&c, ".91")];
        let shape = |on: bool| -> Vec<Shape> {
            cards(&study.stacks, study.trusted(), on)
                .list
                .iter()
                .map(|k| {
                    let plans = k.plans.iter().map(|p| (p.shown(), p.len)).collect();
                    (k.number, k.clip, plans)
                })
                .collect()
        };
        let own = |v: &[(&str, usize)]| -> Vec<(String, usize)> {
            v.iter().map(|(n, l)| (n.to_string(), *l)).collect()
        };
        let on = shape(true);
        assert_eq!(
            on,
            [
                (Some(5), false, own(&[("DURAGAN KESITLER", 4)])),
                (
                    Some(5),
                    true,
                    own(&[("AORTA ARKI HAM", 25), ("AORTA ARKI KEMIK BASKILI", 25)])
                ),
                (
                    Some(6),
                    true,
                    own(&[("SAG KAROTIS HAM", 25), ("SAG KAROTIS KISA", 12)])
                ),
                (Some(7), true, own(&[("TEK KLIP", 10)])),
                (
                    Some(8),
                    true,
                    own(&[("Clip 1", 8), ("Clip 2", 8), ("Clip 3", 8)])
                ),
                (Some(9), false, own(&[("TORAKS AKSIYEL", 20)])),
            ]
        );
        // Preference off or unreliable identity: each clip on its own card.
        assert_eq!(shape(false).len(), study.stacks.len());
        assert!(
            cards(&study.stacks, false, true)
                .list
                .iter()
                .all(|k| !k.grouped())
        );
        // Position mapping: A1…A25, B1…B25; every frame is the frame of its own actual file.
        let all = cards(&study.stacks, true, true);
        let five = &all.list[1];
        let uid = |s: usize| {
            study.stacks[s].slices[0]
                .expected
                .series_instance_uid
                .clone()
        };
        assert_ne!(uid(five.plans[0].stack), uid(five.plans[1].stack));
        for pos in 0..five.total {
            let (k, stack, local) = five.locate(pos);
            assert_eq!((k, local), (pos / 25, pos % 25));
            assert_eq!(study.stacks[stack].slices[local].key.frame, local as u32);
        }
        let six = &all.list[2];
        assert_eq!(uid(six.plans[0].stack), uid(six.plans[1].stack));
        // The clip with the same number in other studies is on its own card.
        for other in [".92", ".93"] {
            let s = &c.studies[one_card_study(&c, other)];
            let k = cards(&s.stacks, s.trusted(), true);
            assert_eq!((k.list.len(), k.list[0].total), (1, 25));
        }
        // A second entry of the same SOP does not join the group, but its card is not dropped.
        let mut twice = study.stacks.clone();
        twice.push(study.stacks[five.plans[0].stack].clone());
        let k = cards(&twice, true, true);
        assert_eq!(k.list.len(), all.list.len() + 1);
        assert!(k.list.iter().all(|c| c.total <= 50));
    }

    /// Discovery: which stacks the single-card fixture produces from the real index.
    #[test]
    #[ignore = "discovery output"]
    fn one_card_fixture_as_indexed() {
        let dir = crate::fixture::one_card().expect("fixture");
        let token = CancellationToken::new();
        let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        for st in &c.studies {
            println!("study {:?} patient {:?}", st.key.uid(), st.patient);
            for (i, s) in st.stacks.iter().enumerate() {
                println!(
                    "  {i}: {:?} no {:?} slices {} displayable {} conflict {} clip {} uid {:?} \
                     moment {:?} notes {:?}",
                    s.label,
                    s.number,
                    s.slices.len(),
                    s.displayable,
                    s.conflict,
                    s.clip,
                    s.volume
                        .as_ref()
                        .and_then(|v| v.series.uid().map(str::to_string)),
                    s.acquired.map(|m| m.seconds),
                    s.notes
                );
            }
            println!("  order on {:?}", plan_order(&st.stacks, true));
            if let Some(s) = st.stacks.first() {
                let row: Vec<String> = s
                    .slices
                    .iter()
                    .map(|x| {
                        format!(
                            "{}{}@{:?}",
                            x.plane.map_or('?', |p| if p.normal().z.abs() > 0.5 {
                                'A'
                            } else {
                                'K'
                            }),
                            x.instance_number.unwrap_or(-1),
                            x.time_s
                        )
                    })
                    .collect();
                println!("  first stack: {}", row.join(" "));
            }
        }
    }

    use super::*;
    use lean_geometry::{PatientPoint, PixelSpacing, Vec3};

    fn plane(x: [f64; 3], y: [f64; 3]) -> ImagePlane {
        ImagePlane::new(
            PatientPoint::new(0.0, 0.0, 0.0),
            Vec3::new(x[0], x[1], x[2]),
            Vec3::new(y[0], y[1], y[2]),
            PixelSpacing::from_dicom([0.7, 0.4]),
            8,
            8,
        )
        .expect("plane")
    }

    #[test]
    fn side_labels_follow_the_original_rule() {
        let axial = [0.0, 1.0, 0.0];
        assert_eq!(right_label(&plane([1.0, 0.0, 0.0], axial)), Some('L'));
        assert_eq!(right_label(&plane([-1.0, 0.0, 0.0], axial)), Some('R'));
        // Coronal: x is patient x, y points down.
        assert_eq!(
            right_label(&plane([1.0, 0.0, 0.0], [0.0, 0.0, -1.0])),
            Some('L')
        );
        // Sagittal: the screen horizontal is anterior-posterior; no right / left is written.
        assert_eq!(right_label(&plane(axial, [0.0, 0.0, -1.0])), None);
        // 5° oblique: the marker is hidden.
        let (s, c) = 5.0_f64.to_radians().sin_cos();
        assert_eq!(right_label(&plane([c, s, 0.0], [-s, c, 0.0])), None);
        // Rotation and mirroring (C++ `rightLabel`).
        let (x, y) = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));
        let t = crate::view::Turn::default();
        assert_eq!(right_label_turned(x, y, t.matrix()), Some('L'));
        assert_eq!(
            right_label_turned(x, y, t.mirror_horizontal().matrix()),
            Some('R')
        );
        let r = t.rotate_right();
        assert_eq!(
            right_label_turned(x, y, r.rotate_right().matrix()),
            Some('R')
        );
        assert_eq!(
            right_label_turned(x, y, r.matrix()),
            None,
            "right = posterior"
        );
        let coronal = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(right_label_turned(coronal.0, coronal.1, r.matrix()), None);
        assert_eq!(
            right_label_turned(
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                r.matrix()
            ),
            Some('R')
        );
    }

    /// The limit is triggered in the real scan engine: an incomplete list does not look complete.
    #[test]
    fn a_scan_limit_marks_the_list_as_partial() {
        let dir = crate::fixture::bulk(1, 6).expect("fixture");
        let token = CancellationToken::new();
        let mut options = lean_index::ScanOptions::default();
        options.limits.max_discovered_files = 3;
        let report = lean_index::IndexEngine::new(options)
            .expect("motor")
            .start_with_token(
                lean_index::ScanRequest::directory(dir.path(), false),
                token.clone(),
            )
            .expect("tarama")
            .join()
            .expect("rapor");
        let catalog = build(report, true, &token).expect("no cancellation");
        assert_eq!(catalog.partial, Some("the scan limit was reached"));
        let images: usize = catalog.studies.iter().map(Study::images).sum();
        assert!(images < 6, "{images}");
    }

    /// If another process has locked the file (a real operating-system condition), it is counted
    /// and not dropped silently.
    #[cfg(windows)]
    #[test]
    fn a_locked_file_is_counted_and_an_empty_folder_has_no_images() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = crate::fixture::bulk(1, 3).expect("fixture");
        let name = std::fs::read_dir(dir.path())
            .expect("liste")
            .next()
            .expect("dosya")
            .expect("girdi")
            .path();
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(name)
            .expect("kilit");
        let token = CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        assert!(
            catalog.counts.summary().contains("1 unreadable"),
            "{}",
            catalog.counts.summary()
        );
        assert_eq!(catalog.studies.iter().map(Study::images).sum::<usize>(), 2);

        let empty = crate::demo::DemoDir::empty("lean-viewer-fixture").expect("folder");
        let catalog = crate::open::scan(empty.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        assert!(catalog.studies.iter().all(|s| s.images() == 0));
        assert_eq!(
            (catalog.partial, catalog.counts.summary().as_str()),
            (None, "")
        );
    }

    /// C++ rule (`series_presentation.h`): top to bottom if |normal.z| > 0.707, otherwise ascending
    /// along its own normal. In the fixture, file names and InstanceNumber run against the physical
    /// order.
    #[test]
    fn oblique_and_reversed_stacks_follow_the_original_slice_order() {
        use crate::fixture::SeriesSpec;
        let base = SeriesSpec::axial(1, 1, 5, 64);
        let (s, c) = 30.0_f64.to_radians().sin_cos();
        // (x, y): axial tilted by 30°, tilted by 60° (not axial), axial / sagittal / coronal with a
        // reversed normal.
        let cases = [
            ([1.0, 0.0, 0.0], [0.0, c, s], true),
            ([1.0, 0.0, 0.0], [0.0, s, c], false),
            ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], true),
            ([0.0, -1.0, 0.0], [0.0, 0.0, -1.0], false),
            ([-1.0, 0.0, 0.0], [0.0, 0.0, -1.0], false),
        ];
        let mut dir = crate::demo::DemoDir::empty("lean-viewer-fixture").expect("folder");
        for (n, (x, y, _)) in cases.iter().enumerate() {
            let spec = SeriesSpec {
                number: n as u32 + 1,
                x: *x,
                y: *y,
                ..base
            };
            spec.write(&mut dir, "", 1).expect("fixture");
        }
        let token = CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        let stacks = &catalog.studies[0].stacks;
        assert_eq!(stacks.len(), cases.len());
        for (stack, (x, y, axial)) in stacks.iter().zip(cases) {
            let n = [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ];
            assert_eq!(n[2].abs() > 0.707, axial, "{}", stack.label);
            let at: Vec<f64> = stack
                .slices
                .iter()
                .map(|s| {
                    let o = s.plane.as_ref().expect("geometri").origin().0;
                    if axial {
                        -o.z
                    } else {
                        n[0] * o.x + n[1] * o.y + n[2] * o.z
                    }
                })
                .collect();
            assert!(
                at.windows(2).all(|w| w[0] < w[1]),
                "{}: {at:?}",
                stack.label
            );
        }
    }
}

#[cfg(test)]
mod plan_name_tests {
    use super::says_side;

    /// The orientation is left out only if the title states it explicitly; ambiguous text does not
    /// count as an orientation.
    #[test]
    fn a_title_that_names_the_side_is_not_given_it_twice() {
        assert!(says_side("PLAN A AKSİYEL", "Axial"));
        assert!(says_side("PLAN A AKSIYEL", "Axial"));
        assert!(says_side("t2 tse ax fs", "Axial"));
        assert!(says_side("T1 COR +C", "Coronal"));
        assert!(says_side("Sagittal T2", "Sagittal"));
        // Part of another word is not an orientation.
        assert!(!says_side("THORAX 1.0 MAX", "Axial"));
        assert!(!says_side("CORONER BT", "Coronal"));
        assert!(!says_side("Series 4", "Sagittal"));
        // If the title states a different orientation, the derived orientation is still added.
        assert!(!says_side("AKSIYEL 2.0", "Coronal"));
    }
}

#[cfg(test)]
mod enhanced_tests;
