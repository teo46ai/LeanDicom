//! Advanced series analysis. Works on `StudyIndex`, metadata only; it does not decode pixels,
//! produce images, or modify the raw index.
//!
//! Three concepts are kept separate:
//! 1. Source series: the identity in DICOM (`SeriesRecord`/`StackCandidate`).
//! 2. Presentation group: related images that can be navigated together ([`PresentationGroup`]).
//! 3. Physical volume candidate: slices that passed strict `lean-geometry` validation
//!    ([`Eligibility`]).
//!
//! The existence of a presentation group does NOT provide volume suitability.

mod arena;
mod axis;
mod blocks;
mod cross;
mod fragments;
mod grid;
mod model;
mod radial;
mod summary;

use std::time::{Duration, Instant};

use lean_geometry::GeometryError;

use crate::cancellation::CancellationToken;
use crate::diagnostics::ScanOutcome;
use crate::model::{EchoConsistency, StackClass, StudyIndex};
use crate::scanner::ScanReport;

use arena::Cand;
pub use grid::{GRID_DIRECTION_TOLERANCE, GRID_ORIGIN_TOLERANCE_MM};
pub use model::*;

#[derive(Debug, Clone)]
pub struct AnalysisOptions {
    pub cancel: Option<CancellationToken>,
    /// Maximum members in one time/echo/b group (C++: 32).
    pub max_members: usize,
    /// Maximum candidates in one relation set (study, FoR-independent technical key).
    pub max_bucket_candidates: usize,
    /// Candidate pair check allowed over the whole run.
    pub max_pair_checks: u64,
    pub max_relationships: usize,
    pub max_groups: usize,
    /// AcquisitionTime clustering threshold for inferred phase separation, in seconds (C++: 5).
    pub acquisition_time_gap_s: f64,
}

impl Default for AnalysisOptions {
    fn default() -> Self {
        Self {
            cancel: None,
            max_members: 32,
            max_bucket_candidates: 512,
            max_pair_checks: 2_000_000,
            max_relationships: 100_000,
            max_groups: 1_000_000,
            acquisition_time_gap_s: 5.0,
        }
    }
}

/// Run measurements (no disk I/O).
#[derive(Debug, Clone, Default)]
pub struct AnalysisStats {
    pub candidates: usize,
    pub instances: usize,
    pub groups: usize,
    pub relationships: usize,
    /// Position/pair comparisons performed.
    pub comparisons: u64,
    pub derived_refs: usize,
    pub estimated_extra_bytes: usize,
    pub t_fragments: Duration,
    pub t_axis: Duration,
    pub t_blocks: Duration,
    pub t_radial: Duration,
    pub t_cross: Duration,
    pub t_total: Duration,
}

#[derive(Debug, Clone)]
pub struct AnalysisResult {
    pub groups: Vec<PresentationGroup>,
    pub relationships: Vec<Relationship>,
    pub candidates: Vec<CandidateAnalysis>,
    pub warnings: Vec<AnalysisWarning>,
    pub locators: Vec<Locator>,
    pub stats: AnalysisStats,
    /// Source index missing or cancelled, or analysis cancelled or hit a limit: results are
    /// temporary.
    pub provisional: bool,
    /// The `StudyIndex::uid` the analysis was produced from. Resolution with a different index is
    /// rejected.
    pub index_uid: u64,
}

/// A definitive volume candidate was requested, but the analysis is temporary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProvisionalAnalysis;

impl std::fmt::Display for ProvisionalAnalysis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("analysis is provisional (cancelled, limited or incomplete index)")
    }
}

impl std::error::Error for ProvisionalAnalysis {}

struct Ctx<'a> {
    cands: Vec<Cand<'a>>,
    opts: &'a AnalysisOptions,
    groups: Vec<PresentationGroup>,
    relationships: Vec<Relationship>,
    cand_evidence: Vec<Vec<Evidence>>,
    warnings: Vec<AnalysisWarning>,
    comparisons: u64,
    cancelled: bool,
}

impl Ctx<'_> {
    fn check_cancel(&mut self) -> bool {
        if !self.cancelled && self.opts.cancel.as_ref().is_some_and(|t| t.is_cancelled()) {
            self.cancelled = true;
            self.warnings.push(AnalysisWarning::Cancelled);
        }
        self.cancelled
    }

    fn push_group(&mut self, mut g: PresentationGroup) -> Option<GroupId> {
        if self.groups.len() >= self.opts.max_groups {
            if !self.warnings.contains(&AnalysisWarning::GroupLimit) {
                self.warnings.push(AnalysisWarning::GroupLimit);
            }
            return None;
        }
        let id = GroupId(self.groups.len() as u32);
        g.id = id;
        self.groups.push(g);
        Some(id)
    }
}

pub struct SeriesAnalyzer {
    options: AnalysisOptions,
}

impl SeriesAnalyzer {
    pub fn new(options: AnalysisOptions) -> Self {
        Self { options }
    }

    /// Analyzes the index of a completed scan; for an incomplete or cancelled scan the result is
    /// marked temporary.
    pub fn analyze_report(&self, report: &ScanReport) -> AnalysisResult {
        let mut r = self.analyze(&report.index);
        if !matches!(report.outcome, ScanOutcome::Completed) {
            r.provisional = true;
            r.warnings.push(AnalysisWarning::IndexIncomplete);
        }
        r
    }

    /// Assumes the index is complete. For an incomplete index use
    /// [`SeriesAnalyzer::analyze_report`].
    pub fn analyze(&self, idx: &StudyIndex) -> AnalysisResult {
        let start = Instant::now();
        let (cands, locators) = arena::build(idx);
        let n_cands = cands.len();
        let mut cx = Ctx {
            cands,
            opts: &self.options,
            groups: Vec::new(),
            relationships: Vec::new(),
            cand_evidence: vec![Vec::new(); n_cands],
            warnings: Vec::new(),
            comparisons: 0,
            cancelled: false,
        };
        let mut stats = AnalysisStats {
            candidates: n_cands,
            instances: cx.cands.iter().map(Cand::len).sum(),
            ..Default::default()
        };
        macro_rules! phase {
            ($f:expr, $t:ident) => {{
                let t = Instant::now();
                if !cx.check_cancel() {
                    $f(&mut cx);
                }
                stats.$t = t.elapsed();
            }};
        }
        phase!(fragments::run, t_fragments);
        phase!(axis::run, t_axis);
        phase!(blocks::run, t_blocks);
        phase!(radial::run, t_radial);
        phase!(cross::run, t_cross);

        let mut candidates: Vec<CandidateAnalysis> = cx
            .cands
            .iter()
            .map(|c| CandidateAnalysis {
                id: c.id,
                class: c.rec.class,
                technical: c.technical,
                volume: candidate_eligibility(c),
                evidence: std::mem::take(&mut cx.cand_evidence[c.id.0 as usize]),
                groups: Vec::new(),
            })
            .collect();
        for g in &cx.groups {
            let mut seen: Vec<CandidateId> = g.members.iter().map(|m| m.candidate).collect();
            seen.sort();
            seen.dedup();
            for c in seen {
                candidates[c.0 as usize].groups.push(g.id);
            }
        }
        for c in &mut candidates {
            c.evidence.sort();
            c.evidence.dedup();
        }
        stats.groups = cx.groups.len();
        stats.relationships = cx.relationships.len();
        stats.comparisons = cx.comparisons;
        stats.derived_refs = cx
            .groups
            .iter()
            .map(|g| {
                g.sequence.len()
                    + g.grid
                        .as_ref()
                        .map_or(0, |gr| gr.slots.iter().map(Vec::len).sum())
            })
            .sum();
        stats.estimated_extra_bytes = stats.derived_refs * size_of::<Option<InstanceRef>>()
            + cx.groups.len() * size_of::<PresentationGroup>()
            + cx.relationships.len() * size_of::<Relationship>()
            + candidates.len() * size_of::<CandidateAnalysis>();
        stats.t_total = start.elapsed();
        let provisional = cx.cancelled || cx.warnings.contains(&AnalysisWarning::GroupLimit);
        AnalysisResult {
            groups: cx.groups,
            relationships: cx.relationships,
            candidates,
            warnings: cx.warnings,
            locators,
            stats,
            provisional,
            index_uid: idx.uid,
        }
    }
}

/// Physical volume suitability of a single candidate (of the source series itself). A technical
/// image is not a volume.
fn candidate_eligibility(c: &Cand<'_>) -> Eligibility {
    use VolumeBlock as B;
    if c.technical {
        return Eligibility::NotPhysicalVolume(B::TechnicalImage);
    }
    Eligibility::NotPhysicalVolume(match c.rec.class {
        StackClass::RegularVolumeCandidate => return Eligibility::PhysicalVolumeCandidate,
        StackClass::SingleImage => B::SingleImage,
        StackClass::DisplayableStack => B::NoGeometry,
        StackClass::IrregularStack => c
            .rec
            .geometry_error
            .map_or(B::IrregularSpacing, B::Geometry),
        StackClass::MixedOrientation => B::MixedOrientation,
        StackClass::IncompleteGeometry => B::IncompleteGeometry,
        StackClass::AmbiguousStack => match c.rec.geometry_error {
            Some(e @ GeometryError::DuplicateSlice { .. }) => {
                let _ = e;
                B::RepeatedPositions
            }
            Some(e) => B::Geometry(e),
            None => match c.rec.echo {
                EchoConsistency::Mixed => B::MultipleEchoes,
                EchoConsistency::Incomplete => B::EchoTimeIncomplete,
                EchoConsistency::Consistent => B::UnresolvedDuplicate,
            },
        },
        StackClass::UnsupportedPixels => B::UnsupportedPixels,
        StackClass::IdentityConflict => B::IdentityConflict,
    })
}

impl AnalysisResult {
    pub fn candidate_record<'a>(
        &self,
        idx: &'a StudyIndex,
        id: CandidateId,
    ) -> Option<&'a crate::model::StackCandidate> {
        if idx.uid != self.index_uid {
            return None; // another index: numeric positions meaningless
        }
        let l = self.locators.get(id.0 as usize)?;
        idx.studies
            .get(l.study as usize)?
            .series
            .get(l.series as usize)?
            .candidates
            .get(l.candidate as usize)
    }

    /// Return from presentation order to the raw record.
    pub fn instance<'a>(
        &self,
        idx: &'a StudyIndex,
        r: InstanceRef,
    ) -> Option<&'a crate::model::InstanceRecord> {
        self.candidate_record(idx, r.candidate)?
            .instances
            .get(r.index as usize)
    }

    /// Groups containing the source instance (filtered from candidate groups; an instance may enter
    /// more than one group).
    pub fn groups_of(&self, r: InstanceRef) -> Vec<GroupId> {
        let Some(c) = self.candidates.get(r.candidate.0 as usize) else {
            return Vec::new();
        };
        c.groups
            .iter()
            .copied()
            .filter(|g| {
                self.groups[g.0 as usize].members.iter().any(|m| {
                    m.candidate == r.candidate
                        && m.subset.as_ref().is_none_or(|s| s.contains(&r.index))
                })
            })
            .collect()
    }

    /// Independent physical volume candidates (determined, no duplicates). This is the exact API
    /// that may be given to a 3D loader: in a cancelled, limit-hit or incomplete-index derived
    /// temporary analysis, it returns an error.
    pub fn physical_volume_candidates(&self) -> Result<Vec<VolumeRef>, ProvisionalAnalysis> {
        if self.provisional {
            return Err(ProvisionalAnalysis);
        }
        Ok(self.preview_volume_candidates())
    }

    /// TEMPORARY preview candidates: also returned in a partial or cancelled analysis; NOT used for
    /// the load decision.
    pub fn preview_volume_candidates(&self) -> Vec<VolumeRef> {
        let mut absorbed = vec![false; self.candidates.len()];
        let mut out = Vec::new();
        for g in &self.groups {
            if g.kind == GroupKind::FragmentedStack && g.eligibility.is_volume() {
                for m in &g.members {
                    absorbed[m.candidate.0 as usize] = true;
                }
                out.push(VolumeRef::Group(g.id));
            }
        }
        for c in &self.candidates {
            if c.volume.is_volume() && !absorbed[c.id.0 as usize] {
                out.push(VolumeRef::Candidate(c.id));
            }
        }
        for g in &self.groups {
            for m in &g.members {
                if m.subset.is_some()
                    && m.volume_eligible
                    && matches!(g.kind, GroupKind::TemporalGroup | GroupKind::EchoGroup)
                {
                    out.push(VolumeRef::Member {
                        group: g.id,
                        ordinal: m.ordinal,
                    });
                }
            }
        }
        out
    }

    pub fn groups_of_kind(&self, k: GroupKind) -> impl Iterator<Item = &PresentationGroup> {
        self.groups.iter().filter(move |g| g.kind == k)
    }

    /// Path-free, deterministic summary (with SOP UID and index order).
    pub fn canonical(&self, idx: &StudyIndex) -> String {
        summary::canonical(self, idx)
    }
}
