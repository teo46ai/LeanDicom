//! Audit decode check: the application's `Engine` / `FrameRequest` path with the same resource
//! manager. One request at a time (prefetch off); for every result the requested key and the
//! expected size are verified. On a timeout the ticket is cancelled and a late result is not
//! attributed to the next frame (each frame waits for its own ticket). No pixels, digests or frame
//! content are kept; numbers only.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_decode::{
    DecodeConfig, Engine, FrameKey, FrameRequest, PrefetchPolicy, SeriesTag, ViewportId,
};
use lean_resources::{ResourceManager, ResourcePriority};

use super::classify::{self, Reason};
use super::collect::Audit;
use super::{Mode, Stop, StopKind};
use crate::catalog::Catalog;

/// Wait limit for a single frame.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct FileTally {
    pub expected: u32,
    /// A frame on a displayable card without collisions.
    pub eligible: u32,
    /// The selected target frame (on a displayable card without collisions).
    pub target: u32,
    pub attempted: u32,
    pub ok: u32,
    pub failed: u32,
}

#[derive(Default)]
pub struct DecodeTally {
    pub ran: bool,
    /// The selected (de-duplicated) target frame.
    pub targeted: u64,
    /// Not requested again because the same file revision + frame was also selected on another
    /// card.
    pub deduplicated: u64,
    pub attempted: u64,
    pub ok: u64,
    /// Decoded frames that are color (converted to RGB).
    pub ok_color: u64,
    pub failed: u64,
    pub cancelled: u64,
    /// A target not attempted because of `--max-frames`.
    pub skipped_limit: u64,
    /// Targets not attempted because of cancellation or the time limit.
    pub skipped_stop: u64,
    pub failures: BTreeMap<Reason, u64>,
    /// Decoded frames flagged with a lossy history (0028,2110 = 01), and those decoded from a lossy
    /// source.
    pub lossy_recorded: u64,
    pub lossy_source: u64,
    /// Files in the catalog; the states below are disjoint and add up to this number.
    pub files_catalog: u64,
    /// Files with at least one attempted frame.
    pub files_attempted: u64,
    /// All frames in the catalog were decoded.
    pub files_full: u64,
    /// At least one frame decoded and at least one failed.
    pub files_partial_failed: u64,
    /// No attempted frame was decoded (at least one failed).
    pub files_failed: u64,
    /// Sample: the attempted frames succeeded and some frames were not selected (NOT a full
    /// verification).
    pub files_sample_subset_ok: u64,
    /// Some target frames were not attempted or were cancelled because of a limit, cancellation or
    /// the time limit.
    pub files_scope_partial: u64,
    /// The target frames were decoded, but the file also has frames on another (blocked /
    /// colliding) card.
    pub files_blocked_partial: u64,
    /// Files without a target frame (only on blocked / colliding cards).
    pub files_not_target: u64,
    /// Files on an eligible card that were not part of the sample selection (sample).
    pub files_not_sampled: u64,
    /// Has targets, none attempted (limit / cancellation).
    pub files_untried: u64,
    pub wall: Duration,
    pub requests: u64,
    pub physical: u64,
    pub bytes_read: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub reserved_after: u64,
    pub stopped: Option<StopKind>,
}

impl DecodeTally {
    /// Whether the file states add up to the catalog files.
    pub fn files_reconcile(&self) -> bool {
        self.files_full
            + self.files_partial_failed
            + self.files_failed
            + self.files_sample_subset_ok
            + self.files_scope_partial
            + self.files_blocked_partial
            + self.files_not_target
            + self.files_not_sampled
            + self.files_untried
            == self.files_catalog
    }

    /// Target frame reconciliation: targets = attempted + at the limit + at the stop; attempted =
    /// decoded + failed + cancelled.
    pub fn frames_reconcile(&self) -> bool {
        self.targeted == self.attempted + self.skipped_limit + self.skipped_stop
            && self.attempted == self.ok + self.failed + self.cancelled
    }
}

/// Target selection (no temporary array). `Sample`: first, middle and last DISTINCT frame (no
/// repetition with 1–2 frames).
fn picks(mode: Mode, n: usize) -> impl Iterator<Item = usize> {
    let (full, sample, count) = match mode {
        Mode::Full => (n, [0; 3], 0),
        Mode::Inventory => (0, [0; 3], 0),
        Mode::Sample => {
            let v = [0, n / 2, n.saturating_sub(1)];
            let count = match n {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => 3,
            };
            let v = if n == 2 { [0, 1, 1] } else { v };
            (0, v, count)
        }
    };
    (0..full).chain(sample.into_iter().take(count))
}

enum Halt {
    Limit,
    Stop,
}

pub fn run(
    audit: &mut Audit,
    catalog: &Catalog,
    mode: Mode,
    manager: &Arc<ResourceManager>,
    stop: &Stop,
    max_frames: Option<u64>,
) -> Result<DecodeTally, &'static str> {
    let mut t = DecodeTally {
        ran: mode != Mode::Inventory,
        ..Default::default()
    };
    if mode == Mode::Inventory {
        return Ok(t);
    }
    // Expected frames per file (all cards in the catalog).
    let mut files: HashMap<Arc<Path>, FileTally> = HashMap::new();
    for study in &catalog.studies {
        for stack in &study.stacks {
            for s in &stack.slices {
                let f = files.entry(s.key.path.clone()).or_default();
                f.expected += 1;
                f.eligible += u32::from(stack.displayable && !stack.conflict);
            }
        }
    }
    let engine = Engine::new(
        DecodeConfig {
            prefetch: PrefetchPolicy {
                enabled: false,
                ..PrefetchPolicy::default()
            },
            ..DecodeConfig::default()
        },
        manager.clone(),
    )
    .map_err(|_| "the decode engine could not be started")?;
    let view = engine.viewport(ViewportId(0));
    let start = Instant::now();
    let mut shown = Instant::now();
    let limit = max_frames.unwrap_or(u64::MAX);
    let mut seen: HashSet<FrameKey> = HashSet::new();
    let mut halt: Option<Halt> = None;
    // Targets are visited in place in catalog order; after a stop the remaining targets are only
    // counted.
    for (si, study) in catalog.studies.iter().enumerate() {
        for (ki, stack) in study.stacks.iter().enumerate() {
            if !stack.displayable || stack.conflict {
                continue;
            }
            let series = audit.stack_series.get(si).and_then(|r| r.get(ki)).copied();
            let series = series.filter(|&s| s != usize::MAX);
            for i in picks(mode, stack.slices.len()) {
                let slice = &stack.slices[i];
                if seen.contains(&slice.key) {
                    t.deduplicated += 1;
                    continue;
                }
                seen.insert(slice.key.clone());
                t.targeted += 1;
                files.entry(slice.key.path.clone()).or_default().target += 1;
                if let Some(s) = series {
                    audit.series[s].targeted += 1;
                }
                if halt.is_none() && t.attempted >= limit {
                    halt = Some(Halt::Limit);
                }
                if halt.is_none()
                    && let Some(k) = stop.poll()
                {
                    t.stopped = Some(k);
                    halt = Some(Halt::Stop);
                }
                match halt {
                    Some(Halt::Limit) => {
                        t.skipped_limit += 1;
                        continue;
                    }
                    Some(Halt::Stop) => {
                        t.skipped_stop += 1;
                        continue;
                    }
                    None => {}
                }
                if shown.elapsed() >= Duration::from_secs(1) {
                    eprintln!("progress: decode attempted={}", t.attempted);
                    shown = Instant::now();
                }
                let mut req = FrameRequest::new(slice.key.clone(), SeriesTag(ki as u64 + 1));
                req.expected = Some(slice.expected.clone());
                let ticket = view.request(req, ResourcePriority::Interactive);
                t.attempted += 1;
                files.entry(slice.key.path.clone()).or_default().attempted += 1;
                if let Some(s) = series {
                    audit.series[s].attempted += 1;
                }
                let begun = Instant::now();
                let outcome = loop {
                    if let Some(o) = ticket.wait(POLL) {
                        break Ok(o);
                    }
                    audit.sample_memory(manager);
                    if let Some(k) = stop.poll() {
                        ticket.cancel();
                        break Err(Some(k));
                    }
                    if begun.elapsed() >= FRAME_TIMEOUT {
                        ticket.cancel();
                        break Err(None);
                    }
                };
                let result = match outcome {
                    Ok(o) => match o.result {
                        Ok(frame) => {
                            let format = frame.format();
                            let same = frame.key() == &slice.key
                                && slice
                                    .expected
                                    .rows
                                    .is_none_or(|r| u32::from(r) == format.rows())
                                && slice
                                    .expected
                                    .columns
                                    .is_none_or(|c| u32::from(c) == format.columns());
                            if same && !o.stale {
                                t.lossy_recorded += u64::from(frame.lossy_recorded());
                                t.lossy_source += u64::from(frame.lossy());
                                t.ok_color += u64::from(format.is_color());
                                Ok(())
                            } else {
                                Err(Reason::Internal)
                            }
                        }
                        Err(e) => Err(classify::decode_reason(&e)),
                    },
                    Err(Some(k)) => {
                        t.stopped = Some(k);
                        Err(Reason::Cancelled)
                    }
                    Err(None) => Err(Reason::Timeout),
                };
                match result {
                    Ok(()) => {
                        t.ok += 1;
                        files.entry(slice.key.path.clone()).or_default().ok += 1;
                        if let Some(s) = series {
                            audit.series[s].ok += 1;
                        }
                    }
                    Err(Reason::Cancelled) => {
                        t.cancelled += 1;
                        halt = Some(Halt::Stop);
                    }
                    Err(r) => {
                        t.failed += 1;
                        *t.failures.entry(r).or_default() += 1;
                        files.entry(slice.key.path.clone()).or_default().failed += 1;
                        if let Some(s) = series {
                            audit.series[s].failed += 1;
                        }
                        audit.note(r, series);
                    }
                }
                audit.sample_memory(manager);
            }
        }
    }
    drop(seen);
    t.wall = start.elapsed();
    let m = engine.metrics();
    t.requests = m.requests;
    t.physical = m.physical_decodes;
    t.bytes_read = m.bytes_read;
    t.p50_ms = m.decode_latency.p50.as_secs_f64() * 1000.0;
    t.p95_ms = m.decode_latency.p95.as_secs_f64() * 1000.0;
    drop(view);
    engine.shutdown();
    drop(engine);
    audit.sample_memory(manager);
    t.reserved_after = manager.snapshot().reserved.as_bytes();
    finish_files(&mut t, &files, mode);
    // Volume: decode result of a statically eligible stack (separate column). Expected frames = in
    // the catalog + missing; an empty or incomplete denominator is not a success.
    let mut by_ref: HashMap<&lean_series_volume::SeriesRef, (u64, u64)> = HashMap::new();
    for study in &catalog.studies {
        for stack in &study.stacks {
            if let Some(key) = &stack.volume {
                let e = by_ref.entry(key).or_default();
                e.0 += stack.slices.len() as u64 + stack.missing;
                for s in &stack.slices {
                    if files
                        .get(&s.key.path)
                        .is_some_and(|f| f.expected > 0 && f.ok == f.expected)
                    {
                        e.1 += 1;
                    }
                }
            }
        }
    }
    let vol = &mut audit.inventory.volume;
    vol.eligible_decoded.clear();
    for key in &vol.eligible_refs {
        let all = matches!(by_ref.get(key), Some(&(n, ok)) if n > 0 && ok == n);
        vol.decoded_all += u64::from(all);
        vol.decoded_incomplete += u64::from(!all);
        vol.eligible_decoded.push(all);
    }
    vol.decode_evaluated = true;
    Ok(t)
}

fn finish_files(t: &mut DecodeTally, files: &HashMap<Arc<Path>, FileTally>, mode: Mode) {
    for f in files.values() {
        t.files_catalog += 1;
        t.files_attempted += u64::from(f.attempted > 0);
        let interrupted = f.target > f.attempted || f.attempted > f.ok + f.failed;
        if f.expected > 0 && f.ok == f.expected {
            t.files_full += 1;
        } else if f.failed > 0 && f.ok > 0 {
            t.files_partial_failed += 1;
        } else if f.failed > 0 {
            t.files_failed += 1;
        } else if f.attempted == 0 {
            if f.eligible == 0 {
                t.files_not_target += 1;
            } else if f.target == 0 {
                t.files_not_sampled += 1;
            } else {
                t.files_untried += 1;
            }
        } else if interrupted {
            t.files_scope_partial += 1;
        } else if mode == Mode::Sample && f.ok < f.eligible {
            t.files_sample_subset_ok += 1;
        } else {
            t.files_blocked_partial += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_picks_distinct_first_middle_last() {
        let p = |m, n| picks(m, n).collect::<Vec<_>>();
        assert_eq!(p(Mode::Sample, 0), Vec::<usize>::new());
        assert_eq!(p(Mode::Sample, 1), [0]);
        assert_eq!(p(Mode::Sample, 2), [0, 1]);
        assert_eq!(p(Mode::Sample, 3), [0, 1, 2]);
        assert_eq!(p(Mode::Sample, 4), [0, 2, 3]);
        assert_eq!(p(Mode::Sample, 7), [0, 3, 6]);
        assert_eq!(p(Mode::Full, 4), [0, 1, 2, 3]);
        assert!(p(Mode::Inventory, 9).is_empty());
    }
}
