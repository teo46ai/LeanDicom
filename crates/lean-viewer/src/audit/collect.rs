//! Audit scan and inventory: fed by the SAME scan as the application's index engine and catalog
//! (`catalog::build`). The fixed counters are taken from the `ScanReport` before it is handed to
//! the catalog; index and metadata are not copied. Series and study UIDs are used only in memory
//! for association and never reach the report.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_index::{
    CancellationToken, IndexEngine, IssueBucket, IssueSummary, LimitReason, ScanLimits,
    ScanOptions, ScanOutcome, ScanProgress, ScanRequest, StackCandidate, StackClass, StudyIndex,
    UidKey,
};
use lean_resources::ResourceManager;
use lean_series_volume::SeriesRef;

use super::Stop;
use super::classify::{self, Reason};
use crate::catalog::{self, Catalog};

/// Dimension → code → count (fixed codes only).
pub type Counter = BTreeMap<&'static str, u64>;

pub struct ScanPart {
    pub outcome: &'static str,
    pub progress: ScanProgress,
    pub issues: IssueSummary,
    pub stored_issues: usize,
    pub abandoned: u64,
    pub events_dropped: u64,
    pub workers: usize,
    pub total: Duration,
    pub discovery: Duration,
    pub metadata_bytes: u64,
}

/// In-memory state of a series (the identity is only in the mapping key).
#[derive(Default, Clone)]
pub struct SeriesState {
    pub unresolved: bool,
    /// There is a card that is not displayable or that collides.
    pub blocked: bool,
    /// A frame whose profile is suitable (can be targeted).
    pub in_profile: u64,
    /// A frame missing from the catalog (lost source or clip limit).
    pub missing: u64,
    /// The selected (de-duplicated) target frame.
    pub targeted: u64,
    pub attempted: u64,
    pub ok: u64,
    pub failed: u64,
}

#[derive(Default)]
pub struct VolumeTally {
    pub candidates: u64,
    pub eligible: u64,
    pub gpu_ready: u64,
    pub shear: u64,
    pub rejected: Counter,
    pub eligible_refs: Vec<SeriesRef>,
    /// Stacks that are statically eligible and (in decode mode) had all frames decoded / were left
    /// incomplete.
    pub decoded_all: u64,
    pub decoded_incomplete: u64,
    /// Whether the decode column was computed (not in inventory mode: no success rate is produced).
    pub decode_evaluated: bool,
    /// Unique affected series per primary reason (`rejected` counts stacks; the two are not added
    /// up).
    pub rejected_series: Counter,
    /// Unique series that have a candidate, at least one eligible stack, and at least one rejected
    /// stack.
    pub series_with_candidates: u64,
    pub series_any_eligible: u64,
    pub series_any_rejected: u64,
    /// Sub-reasons: a detail of the primary reason, not added to the primary total a second time.
    pub inconsistent_sub: Counter,
    /// `inconsistent_geometry`: stacks per field; one stack may be counted in several fields.
    pub inconsistent_fields: Counter,
    /// Stacks in which more than one field varies (the field table total may exceed the number of
    /// stacks).
    pub multi_field_stacks: u64,
    pub spacing_pattern: Counter,
    pub spacing_band: Counter,
    pub gap_pattern: Counter,
    /// Broad geometric rejection group (stacks; each stack in exactly one group).
    pub groups: Counter,
    /// Local breakdowns: [statically eligible, rejected] stacks.
    pub by_modality: BTreeMap<&'static str, [u64; 2]>,
    pub by_slices: BTreeMap<&'static str, [u64; 2]>,
    /// Neighbor step pattern (`irregular_spacing` + `missing_slices`; each stack once).
    pub step_pattern: Counter,
    pub step_deviation: Counter,
    pub step_outliers: Counter,
    /// Stacks whose outlier step is an exact multiple of the median (an observation only; separate
    /// from the pattern).
    pub step_multiple_gap: u64,
    /// Primary rejection × modality group (local report only).
    pub rejected_by_modality: BTreeMap<(&'static str, &'static str), u64>,
    /// With `--verify-volumes`: the decode result of a statically eligible stack (parallel to
    /// `eligible_refs`).
    pub eligible_decoded: Vec<bool>,
}

impl VolumeTally {
    /// Eligible + rejected (stacks) = candidates.
    pub fn reconciles(&self) -> bool {
        self.eligible + self.rejected.values().sum::<u64>() == self.candidates
            && self.groups.values().sum::<u64>() == self.candidates - self.eligible
            && self.rejected_by_modality.values().sum::<u64>() == self.candidates - self.eligible
            && self.step_pattern.values().sum::<u64>() == self.spacing_rejections()
    }

    /// Denominator of the step diagnosis: the `irregular_spacing` + `missing_slices` stacks.
    pub fn spacing_rejections(&self) -> u64 {
        ["irregular_spacing", "missing_slices"]
            .iter()
            .map(|c| self.rejected.get(c).copied().unwrap_or(0))
            .sum()
    }
}

/// Primary rejection code → broad group (one-dimensional and masked in the shareable summary).
pub fn volume_group(detail: &str) -> &'static str {
    match detail {
        "non_volumetric" | "pixels_multiframe_clip" | "too_few_slices" => "role_or_single",
        "irregular_spacing" | "missing_slices" | "duplicate_position" => "geometry_spacing",
        "mixed_orientation" | "dimension_mismatch" | "pixel_spacing_mismatch" | "degenerate" => {
            "geometry_orientation_or_shape"
        }
        "missing_geometry" => "geometry_missing",
        "inconsistent" => "consistency",
        d if d.starts_with("pixels_") || d == "unsupported_pixels" => "pixel_support",
        "identity_conflict" | "unverified_duplicates" | "missing_uid" => "identity_or_duplicates",
        _ => "other",
    }
}

fn modality_group(m: Option<&str>) -> &'static str {
    match m {
        Some("CT") => "CT",
        Some("MR") => "MR",
        _ => "other",
    }
}

fn slice_band(n: usize) -> &'static str {
    match n {
        0..=1 => "slices_1",
        2..=9 => "slices_2_9",
        10..=49 => "slices_10_49",
        50..=199 => "slices_50_199",
        _ => "slices_200_plus",
    }
}

fn find_candidate<'a>(index: &'a StudyIndex, key: &SeriesRef) -> Option<&'a StackCandidate> {
    index
        .studies
        .iter()
        .find(|s| s.key == key.study)?
        .series
        .iter()
        .find(|s| s.key == key.series)?
        .candidates
        .get(key.candidate)
}

#[derive(Default)]
pub struct Inventory {
    pub studies: u64,
    pub studies_unresolved: u64,
    pub series: u64,
    pub series_unresolved: u64,
    pub candidates: u64,
    /// Indexed image objects (in a stack + duplicates left out of stacks).
    pub instances: u64,
    pub excluded_duplicates: u64,
    /// Sum of NumberOfFrames over the indexed objects (duplicates included).
    pub frames_indexed: u64,
    /// dimension → code → object count.
    pub dims: BTreeMap<&'static str, Counter>,
    pub cards: u64,
    pub clips: u64,
    pub cards_displayable: u64,
    pub cards_conflict: u64,
    /// Primary reason of a non-displayable card → card count.
    pub cards_blocked: BTreeMap<Reason, u64>,
    pub frames_catalog: u64,
    pub frames_in_profile: u64,
    /// Frames expected by the candidates (in the catalog + missing).
    pub frames_expected: u64,
    /// Frames that are in the index but could not enter the catalog, and the cards affected by
    /// this.
    pub frames_missing: u64,
    pub cards_incomplete: u64,
    pub clips_frame_limited: u64,
    /// A source (file) that disappeared.
    pub lost: u64,
    /// The inventory loop was interrupted by a stop.
    pub interrupted: bool,
    pub volume: VolumeTally,
}

/// All report data.
pub struct Audit {
    pub scan: ScanPart,
    pub catalog_built: bool,
    pub inventory: Inventory,
    pub series: Vec<SeriesState>,
    /// Reason → (distinct affected series, event count). Objects outside a series (not indexed) are
    /// separate.
    pub reasons: BTreeMap<Reason, (HashSet<usize>, u64)>,
    /// The stack that built the catalog → series index.
    pub stack_series: Vec<Vec<usize>>,
    pub peak_reserved: u64,
    pub peak_private: u64,
}

impl Audit {
    pub fn note(&mut self, reason: Reason, series: Option<usize>) {
        let e = self.reasons.entry(reason).or_default();
        e.1 += 1;
        if let Some(s) = series {
            e.0.insert(s);
        }
    }

    pub fn sample_memory(&mut self, manager: &ResourceManager) {
        self.peak_reserved = self
            .peak_reserved
            .max(manager.snapshot().reserved.as_bytes());
        if let Ok(p) = lean_platform_windows::query_process() {
            self.peak_private = self.peak_private.max(p.private_bytes);
        }
    }
}

fn outcome_code(o: &ScanOutcome) -> &'static str {
    match o {
        ScanOutcome::Completed => "COMPLETED",
        ScanOutcome::Cancelled => "CANCELLED",
        ScanOutcome::LimitReached(LimitReason::DiscoveredFiles) => "LIMIT_DISCOVERED_FILES",
        ScanOutcome::LimitReached(LimitReason::IndexedInstances) => "LIMIT_INDEXED_INSTANCES",
        ScanOutcome::Failed(_) => "FAILED",
    }
}

fn resolve<'a>(index: &'a StudyIndex, key: &SeriesRef) -> Option<&'a StackCandidate> {
    let study = index.studies.iter().find(|s| s.key == key.study)?;
    let series = study.series.iter().find(|s| s.key == key.series)?;
    series.candidates.get(key.candidate)
}

#[cfg(test)]
type IndexHook = Box<dyn Fn(&mut StudyIndex)>;

#[cfg(test)]
thread_local! {
    /// Test hook: after indexing has finished and before the catalog is built (only the in-memory
    /// index changes; files on disk are not touched).
    pub static BEFORE_CATALOG: std::cell::RefCell<Option<IndexHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Runs the scan; progress at most once a second, numbers only. Cancellation and the time limit go
/// through `Stop`.
pub fn scan(
    dir: &Path,
    recursive: bool,
    max_files: Option<u64>,
    manager: &Arc<ResourceManager>,
    stop: &Stop,
) -> Result<(Audit, Option<Catalog>), &'static str> {
    let mut limits = ScanLimits::default();
    if let Some(n) = max_files {
        limits.max_discovered_files = limits.max_discovered_files.min(n);
    }
    let engine = IndexEngine::new(ScanOptions {
        resources: Some(manager.clone()),
        limits,
        ..ScanOptions::default()
    })
    .map_err(|_| "the scan could not be started")?;
    let token = CancellationToken::new();
    let handle = engine
        .start_with_token(ScanRequest::directory(dir, recursive), token.clone())
        .map_err(|_| "the scan could not be started")?;
    let mut audit = Audit {
        scan: ScanPart {
            outcome: "COMPLETED",
            progress: ScanProgress::default(),
            issues: IssueSummary::default(),
            stored_issues: 0,
            abandoned: 0,
            events_dropped: 0,
            workers: engine.workers(),
            total: Duration::ZERO,
            discovery: Duration::ZERO,
            metadata_bytes: 0,
        },
        catalog_built: false,
        inventory: Inventory::default(),
        series: Vec::new(),
        reasons: BTreeMap::new(),
        stack_series: Vec::new(),
        peak_reserved: 0,
        peak_private: 0,
    };
    let mut shown = Instant::now();
    while !handle.is_finished() {
        if stop.poll().is_some() {
            token.cancel();
        }
        audit.sample_memory(manager);
        if shown.elapsed() >= Duration::from_secs(1) {
            let p = handle.progress();
            eprintln!(
                "progress: discovery found={} processed={} indexed={}",
                p.discovered, p.processed, p.indexed
            );
            shown = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    #[allow(unused_mut)]
    let mut report = handle
        .join()
        .map_err(|_| "the scan could not be completed")?;
    #[cfg(test)]
    BEFORE_CATALOG.with(|h| {
        if let Some(hook) = h.borrow().as_ref() {
            hook(&mut report.index);
        }
    });
    audit.scan = ScanPart {
        outcome: outcome_code(&report.outcome),
        progress: report.progress,
        issues: report.issue_summary,
        stored_issues: report.issues.len(),
        abandoned: report.stats.abandoned_jobs,
        events_dropped: report.stats.events_dropped,
        workers: report.stats.workers,
        total: report.stats.total,
        discovery: report.stats.discovery,
        metadata_bytes: report.stats.metadata_bytes_read,
    };
    // Objects that were not indexed: from the exact bucket counters (outside any series).
    for b in IssueBucket::ALL {
        if let Some(r) = classify::issue_reason(b) {
            for _ in 0..audit.scan.issues.bucket(b) {
                audit.note(r, None);
            }
        }
    }
    // If the class total is larger than the bucket total, the difference counts as "no details" (it
    // is not guessed).
    let classes = {
        let i = &audit.scan.issues;
        i.unsupported + i.invalid + i.skipped + i.failed
    };
    let buckets: u64 = audit.scan.issues.buckets.iter().sum();
    for _ in buckets..classes {
        audit.note(Reason::Unknown, None);
    }
    if matches!(report.outcome, ScanOutcome::Cancelled) {
        return Ok((audit, None));
    }
    // The catalog is built synchronously (no extra thread); the stop is checked before and after.
    if stop.poll().is_some() {
        return Ok((audit, None));
    }
    let catalog = catalog::build(report, false, &CancellationToken::new());
    if let Some(c) = &catalog {
        audit.catalog_built = true;
        inventory(&mut audit, c, stop);
    }
    audit.sample_memory(manager);
    Ok((audit, catalog))
}

fn count(
    dims: &mut BTreeMap<&'static str, Counter>,
    dim: &'static str,
    code: &'static str,
    n: u64,
) {
    *dims.entry(dim).or_default().entry(code).or_default() += n;
}

fn inventory(audit: &mut Audit, catalog: &Catalog, stop: &Stop) {
    let index = &catalog.index;
    let inv = &mut audit.inventory;
    inv.lost = catalog.counts.lost;
    let mut series_ids: HashMap<(UidKey, UidKey), usize> = HashMap::new();
    for study in &index.studies {
        inv.studies += 1;
        inv.studies_unresolved += u64::from(study.key.uid().is_none());
        for s in &study.series {
            inv.series += 1;
            let unresolved = s.key.uid().is_none() || study.key.uid().is_none();
            inv.series_unresolved += u64::from(unresolved);
            series_ids.insert((study.key.clone(), s.key.clone()), audit.series.len());
            audit.series.push(SeriesState {
                unresolved,
                ..Default::default()
            });
            for c in &s.candidates {
                inv.candidates += 1;
                let objects = (c.instances.len() + c.excluded_duplicates.len()) as u64;
                inv.instances += objects;
                inv.excluded_duplicates += c.excluded_duplicates.len() as u64;
                for i in c.instances.iter().chain(&c.excluded_duplicates) {
                    inv.frames_indexed += u64::from(i.frames.max(1));
                    count(&mut inv.dims, "frames", classify::frames_group(i.frames), 1);
                }
                let sig = &c.signature;
                count(
                    &mut inv.dims,
                    "modality",
                    classify::modality(sig.modality.as_deref()),
                    objects,
                );
                count(
                    &mut inv.dims,
                    "sop_family",
                    classify::sop_family(sig.sop_class.as_deref()),
                    objects,
                );
                count(
                    &mut inv.dims,
                    "transfer_syntax",
                    classify::TsFamily::of(sig.transfer_syntax).code(),
                    objects,
                );
                count(&mut inv.dims, "color", classify::color_group(sig), objects);
                count(&mut inv.dims, "bits", classify::bits_group(sig), objects);
            }
        }
    }
    // Cards (catalog stacks) and static eligibility. Expected frames = in the catalog + missing
    // (`Stack::missing`); a card with missing frames may stay displayable, but its series is never
    // counted as complete.
    let mut stack_series = Vec::new();
    'studies: for study in &catalog.studies {
        let mut row = Vec::new();
        for stack in &study.stacks {
            if stop.poll().is_some() {
                inv.interrupted = true;
                stack_series.push(row);
                break 'studies;
            }
            let Some(key) = &stack.volume else {
                row.push(usize::MAX);
                continue;
            };
            let sid = series_ids
                .get(&(key.study.clone(), key.series.clone()))
                .copied()
                .unwrap_or(usize::MAX);
            row.push(sid);
            inv.cards += 1;
            inv.clips += u64::from(stack.clip);
            inv.frames_catalog += stack.slices.len() as u64;
            inv.frames_expected += stack.slices.len() as u64 + stack.missing;
            let series = (sid != usize::MAX).then_some(sid);
            let lost_reason = if stack.clip_limited {
                Reason::ClipFrameLimit
            } else {
                Reason::LostAfterIndex
            };
            if stack.missing > 0 {
                inv.frames_missing += stack.missing;
                inv.cards_incomplete += 1;
                inv.clips_frame_limited += u64::from(stack.clip_limited);
                if let Some(s) = series {
                    audit.series[s].missing += stack.missing;
                }
            }
            let reason = if stack.conflict {
                Some(Reason::IdentityConflict)
            } else if stack.displayable {
                None
            } else {
                Some(match resolve(index, key) {
                    Some(c) if c.class == StackClass::UnsupportedPixels => {
                        classify::static_reason(&c.signature)
                    }
                    // A displayable class, but empty: all frames are missing.
                    Some(_) if stack.slices.is_empty() && stack.missing > 0 => lost_reason,
                    Some(_) => Reason::Internal,
                    None => Reason::Internal,
                })
            };
            // A missing frame is an event tied to its series (once) even if the card is not
            // blocked.
            if stack.missing > 0 && reason != Some(lost_reason) {
                let e = audit.reasons.entry(lost_reason).or_default();
                e.1 += 1;
                if let Some(s) = series {
                    e.0.insert(s);
                }
            }
            match reason {
                None => {
                    inv.cards_displayable += 1;
                    inv.frames_in_profile += stack.slices.len() as u64;
                    if let Some(s) = series {
                        audit.series[s].in_profile += stack.slices.len() as u64;
                    }
                }
                Some(r) => {
                    inv.cards_conflict += u64::from(r == Reason::IdentityConflict);
                    *inv.cards_blocked.entry(r).or_default() += 1;
                    if let Some(s) = series {
                        audit.series[s].blocked = true;
                    }
                    let e = audit.reasons.entry(r).or_default();
                    e.1 += 1;
                    if let Some(s) = series {
                        e.0.insert(s);
                    }
                }
            }
        }
        stack_series.push(row);
    }
    audit.stack_series = stack_series;
    // Volume: the real static plan (no full volume is built).
    let vol = &mut audit.inventory.volume;
    // Series keys are only for unique counting in memory; they never reach the report.
    let mut series_seen: HashMap<(UidKey, UidKey), [bool; 2]> = HashMap::new();
    let mut reason_series: HashSet<(&'static str, (UidKey, UidKey))> = HashSet::new();
    for key in lean_series_volume::candidates(index) {
        if stop.poll().is_some() {
            audit.inventory.interrupted = true;
            break;
        }
        vol.candidates += 1;
        let cand = find_candidate(index, &key);
        let modality = modality_group(cand.and_then(|c| c.signature.modality.as_deref()));
        let slices = slice_band(cand.map_or(0, |c| c.instances.len()));
        let series = (key.study.clone(), key.series.clone());
        let entry = series_seen.entry(series.clone()).or_insert([false; 2]);
        let ok = match lean_series_volume::assess(index, &key) {
            Ok(plan) => {
                vol.eligible += 1;
                vol.gpu_ready += u64::from(plan.eligibility.gpu);
                vol.shear += u64::from(plan.eligibility.gpu_reasons.contains(&"shear"));
                vol.eligible_refs.push(key);
                entry[0] = true;
                true
            }
            Err(r) => {
                let code = r.detail();
                entry[1] = true;
                *vol.rejected.entry(code).or_default() += 1;
                *vol.groups.entry(volume_group(code)).or_default() += 1;
                if reason_series.insert((code, series)) {
                    *vol.rejected_series.entry(code).or_default() += 1;
                }
                let d = lean_series_volume::diagnose(index, &key, &r);
                if let Some(sub) = d.subcode {
                    *vol.inconsistent_sub.entry(sub).or_default() += 1;
                }
                for f in &d.fields {
                    *vol.inconsistent_fields.entry(f.code()).or_default() += 1;
                }
                vol.multi_field_stacks += u64::from(d.fields.len() > 1);
                if let Some(p) = d.spacing {
                    *vol.spacing_pattern.entry(p.code()).or_default() += 1;
                }
                if let Some(b) = d.band {
                    *vol.spacing_band.entry(b.code()).or_default() += 1;
                }
                if let Some(g) = d.gap {
                    *vol.gap_pattern.entry(g.code()).or_default() += 1;
                }
                *vol.rejected_by_modality
                    .entry((code, modality))
                    .or_default() += 1;
                if let Some(st) = d.steps {
                    *vol.step_pattern.entry(st.pattern.code()).or_default() += 1;
                    if let Some(b) = st.deviation {
                        *vol.step_deviation.entry(b.code()).or_default() += 1;
                    }
                    if let Some(b) = st.outliers {
                        *vol.step_outliers.entry(b.code()).or_default() += 1;
                    }
                    vol.step_multiple_gap += u64::from(st.multiple_gap);
                }
                false
            }
        };
        let col = usize::from(!ok);
        vol.by_modality.entry(modality).or_default()[col] += 1;
        vol.by_slices.entry(slices).or_default()[col] += 1;
    }
    vol.series_with_candidates = series_seen.len() as u64;
    vol.series_any_eligible = series_seen.values().filter(|e| e[0]).count() as u64;
    vol.series_any_rejected = series_seen.values().filter(|e| e[1]).count() as u64;
}
