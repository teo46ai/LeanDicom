//! Engine: discovery thread → bounded job queue → N workers → bounded result queue → single merger
//! (coordinator thread) → deterministic finalization.
//!
//! Lock policy: queue and admission locks are for short updates only; file reading and metadata
//! conversion are lock-free and run in parallel in the workers. A single merger is the only writer
//! of the index (no index per worker).

use std::ffi::OsString;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lean_dicom::DicomReader;

use crate::cancellation::CancellationToken;
use crate::diagnostics::{
    Issue, IssueClass, IssueKind, IssueSummary, LimitReason, ScanOutcome, classify,
};
use crate::discovery::{self, Event, WalkOptions};
use crate::error::IndexError;
use crate::grouping::finalize;
use crate::identity::{Collected, Interner, Parsed, extract};
use crate::limits::ScanLimits;
use crate::model::SourceId;
use crate::model::StudyIndex;
use crate::progress::{
    Counters, EventReceiver, EventSink, RuntimeId, ScanEvent, ScanId, ScanProgress,
};
use crate::statistics::ScanStats;
use lean_resources::{
    AdmissionError, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
};

use crate::worker::{Admission, BoundedQueue, Pop, ProducerGuard};

/// Hook called with the file path.
pub type PathHook = Arc<dyn Fn(&Path) + Send + Sync>;

/// Test hooks: controlled synchronization at critical points (instead of random sleeps).
#[derive(Clone, Default)]
pub struct TestHooks {
    /// Called by the worker after it receives permission, BEFORE reading the file.
    pub before_read: Option<PathHook>,
    /// Called by discovery before it queues each file.
    pub before_enqueue: Option<PathHook>,
}

impl std::fmt::Debug for TestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestHooks")
    }
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// 0 = automatic: `min(available_parallelism, DEFAULT_WORKERS, limits.max_workers)`.
    pub workers: usize,
    pub follow_links: bool,
    /// Case-insensitive, without dot (e.g. `"jpg"`). Default empty: no extension is skipped.
    pub skip_extensions: Vec<OsString>,
    /// Minimum interval between `Progress` events.
    pub progress_interval: Duration,
    /// Event queue capacity.
    pub event_capacity: usize,
    pub limits: ScanLimits,
    pub hooks: TestHooks,
    /// Shared central resource manager. `None` (default): only the local `ScanLimits` budget.
    /// `Some`: concurrent scans share the `MetadataWorking` budget; local limits also apply.
    pub resources: Option<Arc<ResourceManager>>,
}

/// Ceiling for the automatic worker count. Rationale: `docs/INDEX_BENCHMARK.md`.
pub const DEFAULT_WORKERS: usize = 4;

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            workers: 0,
            follow_links: false,
            skip_extensions: Vec::new(),
            progress_interval: Duration::from_millis(100),
            event_capacity: 256,
            limits: ScanLimits::default(),
            hooks: TestHooks::default(),
            resources: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanRequest {
    pub inputs: Vec<PathBuf>,
    /// Scan subfolders for folder entries.
    pub recursive: bool,
}

impl ScanRequest {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            inputs: vec![path.into()],
            recursive: false,
        }
    }
    pub fn files<P: Into<PathBuf>>(paths: impl IntoIterator<Item = P>) -> Self {
        Self {
            inputs: paths.into_iter().map(Into::into).collect(),
            recursive: false,
        }
    }
    pub fn directory(path: impl Into<PathBuf>, recursive: bool) -> Self {
        Self {
            inputs: vec![path.into()],
            recursive,
        }
    }
    pub fn inputs<P: Into<PathBuf>>(paths: impl IntoIterator<Item = P>, recursive: bool) -> Self {
        Self {
            inputs: paths.into_iter().map(Into::into).collect(),
            recursive,
        }
    }
}

pub struct ScanReport {
    pub scan: ScanId,
    pub outcome: ScanOutcome,
    /// Partial but consistent on cancel, limit or error.
    pub index: StudyIndex,
    pub progress: ScanProgress,
    pub issues: Vec<Issue>,
    pub issue_summary: IssueSummary,
    pub stats: ScanStats,
}

pub struct IndexEngine {
    options: ScanOptions,
    workers: usize,
}

struct Job {
    seq: u64,
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

struct Outcome {
    seq: u64,
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
    bytes_read: u64,
    result: Result<Box<Parsed>, IssueKind>,
}

struct Shared {
    scan: ScanId,
    token: CancellationToken,
    hard_stop: AtomicBool,
    limit: Mutex<Option<LimitReason>>,
    counters: Counters,
    jobs: BoundedQueue<Job>,
    results: BoundedQueue<Outcome>,
    admission: Admission,
    sink: Arc<EventSink>,
    abandoned: AtomicU64,
    discovery_nanos: AtomicU64,
}

impl Shared {
    fn should_stop(&self) -> bool {
        self.hard_stop.load(Ordering::Acquire) || self.token.is_cancelled()
    }
    fn wake_all(&self) {
        self.jobs.wake_all();
        self.results.wake_all();
        self.admission.wake_all();
    }
    fn set_limit(&self, l: LimitReason) {
        let mut g = self.limit.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert(l);
    }
}

pub struct ScanHandle {
    scan: ScanId,
    token: CancellationToken,
    shared: Arc<Shared>,
    events: Option<EventReceiver>,
    thread: Option<JoinHandle<ScanReport>>,
}

impl IndexEngine {
    pub fn new(options: ScanOptions) -> Result<Self, IndexError> {
        options.limits.validate()?;
        let auto = thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(DEFAULT_WORKERS);
        let workers = if options.workers == 0 {
            auto
        } else {
            options.workers
        };
        let workers = workers.min(options.limits.max_workers).max(1);
        Ok(Self { options, workers })
    }

    pub fn options(&self) -> &ScanOptions {
        &self.options
    }

    pub fn workers(&self) -> usize {
        self.workers
    }

    /// Synchronous scan: the calling thread waits until it completes.
    pub fn scan(&self, request: ScanRequest) -> Result<ScanReport, IndexError> {
        self.start(request)?.join()
    }

    /// Background scan. The caller's event loop is not required: it can poll `events()` or just
    /// `join()`.
    pub fn start(&self, request: ScanRequest) -> Result<ScanHandle, IndexError> {
        self.start_with_token(request, CancellationToken::new())
    }

    pub fn start_with_token(
        &self,
        request: ScanRequest,
        token: CancellationToken,
    ) -> Result<ScanHandle, IndexError> {
        if request.inputs.is_empty() {
            return Err(IndexError::NoInputs);
        }
        let l = &self.options.limits;
        let scan = ScanId::next();
        let sink = EventSink::new(self.options.event_capacity);
        let shared = Arc::new(Shared {
            scan,
            token: token.clone(),
            hard_stop: AtomicBool::new(false),
            limit: Mutex::new(None),
            counters: Counters::default(),
            jobs: BoundedQueue::new(l.max_pending_files, 1),
            results: BoundedQueue::new(l.max_pending_results, self.workers),
            admission: Admission::new(l.max_inflight_metadata_bytes, l.max_open_files),
            sink: Arc::clone(&sink),
            abandoned: AtomicU64::new(0),
            discovery_nanos: AtomicU64::new(0),
        });
        let events = EventReceiver::new(sink);
        let (opts, workers, sh) = (self.options.clone(), self.workers, Arc::clone(&shared));
        let thread = thread::Builder::new()
            .name("lean-index-coordinator".into())
            .spawn(move || run(&sh, &opts, workers, &request))
            .map_err(|e| IndexError::ThreadSpawn(e.kind()))?;
        Ok(ScanHandle {
            scan,
            token,
            shared,
            events: Some(events),
            thread: Some(thread),
        })
    }
}

impl ScanHandle {
    pub fn scan_id(&self) -> ScanId {
        self.scan
    }

    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    /// Thread-safe, idempotent, non-blocking.
    pub fn cancel(&self) {
        self.token.cancel();
        self.shared.wake_all();
    }

    /// Instant counters (lock-free atomic read).
    pub fn progress(&self) -> ScanProgress {
        self.shared.counters.snapshot()
    }

    pub fn events(&self) -> Option<&EventReceiver> {
        self.events.as_ref()
    }

    /// Hands the receiver to the caller; if it is dropped, event production stops and the scan
    /// continues.
    pub fn take_events(&mut self) -> Option<EventReceiver> {
        self.events.take()
    }

    /// Non-blocking drop for the GUI: cancels, and hands the waiting for threads to a helper
    /// thread; the caller returns immediately. The returned `JoinHandle` is waited on optionally
    /// (it must be waited on when the application closes, to avoid orphan threads).
    pub fn cancel_detached(self) -> Result<JoinHandle<()>, IndexError> {
        self.cancel();
        thread::Builder::new()
            .name("lean-index-reaper".into())
            .spawn(move || drop(self))
            .map_err(|e| IndexError::ThreadSpawn(e.kind()))
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits until it finishes. If cancelled, returns the partial index.
    pub fn join(mut self) -> Result<ScanReport, IndexError> {
        let t = self.thread.take().ok_or(IndexError::CoordinatorPanicked)?;
        t.join().map_err(|_| IndexError::CoordinatorPanicked)
    }
}

impl Drop for ScanHandle {
    /// A dropped (not joined) scan is cancelled and its threads are waited for: the background
    /// thread is not orphaned. At most the running reads and one wait slice last (OS-level blocked
    /// disk I/O may not be interruptible).
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            self.cancel();
            let _ = t.join();
        }
    }
}

fn run(sh: &Arc<Shared>, opts: &ScanOptions, workers: usize, req: &ScanRequest) -> ScanReport {
    let start = Instant::now();
    let c = &sh.counters;
    sh.sink.push(ScanEvent::Started { scan: sh.scan });

    let issues: Mutex<(Vec<Issue>, IssueSummary)> =
        Mutex::new((Vec::new(), IssueSummary::default()));
    let record_issue = |path: PathBuf, kind: IssueKind| {
        let mut g = issues.lock().unwrap_or_else(|e| e.into_inner());
        match kind.class() {
            IssueClass::Unsupported => g.1.unsupported += 1,
            IssueClass::Invalid => g.1.invalid += 1,
            IssueClass::Skipped => g.1.skipped += 1,
            IssueClass::Failed => g.1.failed += 1,
        }
        g.1.buckets[kind.bucket() as usize] += 1;
        if g.0.len() < opts.limits.max_reported_issues {
            g.0.push(Issue { path, kind });
        } else {
            g.1.truncated += 1;
        }
    };
    let count_class = |kind: IssueKind| match kind.class() {
        IssueClass::Unsupported => Counters::add(&c.unsupported),
        IssueClass::Invalid => Counters::add(&c.invalid),
        IssueClass::Skipped => Counters::add(&c.skipped),
        IssueClass::Failed => Counters::add(&c.failed),
    };

    let mut collected: Vec<Collected> = Vec::new();
    let mut names = Interner::default();
    let mut study_syms = std::collections::HashSet::new();
    let mut series_syms = std::collections::HashSet::new();
    let mut seen_sop = std::collections::HashSet::<u64>::new();
    let mut first_candidate: Option<Duration> = None;
    let mut bytes_read = 0u64;
    let mut spawn_error: Option<IndexError> = None;
    let mut last_progress = Instant::now();

    thread::scope(|scope| {
        let jobs_guard = ProducerGuard(&sh.jobs);
        let result_guards: Vec<_> = (0..workers).map(|_| ProducerGuard(&sh.results)).collect();

        // --- discovery ---
        let disc = thread::Builder::new()
            .name("lean-index-discovery".into())
            .spawn_scoped(scope, {
                let (record_issue, count_class) = (&record_issue, &count_class);
                move || {
                    let _g = jobs_guard;
                    let l = &opts.limits;
                    let mut problems: Vec<(PathBuf, IssueKind)> = Vec::new();
                    let roots = discovery::normalize_roots(
                        &req.inputs,
                        req.recursive,
                        opts.follow_links,
                        &mut |p, k| {
                            problems.push((p, k));
                        },
                    );
                    for (p, k) in problems {
                        // Root problems do not enter the file counters (not yet a file); only the
                        // issue list.
                        record_issue(p, k);
                    }
                    let walk = WalkOptions {
                        recursive: req.recursive,
                        follow_links: opts.follow_links,
                        skip_extensions: opts.skip_extensions.clone(),
                        max_depth: l.max_directory_depth,
                    };
                    let stop = || sh.should_stop();
                    let mut seq = 0u64;
                    discovery::walk(&roots, &walk, &mut |ev| {
                        if stop() {
                            return ControlFlow::Break(());
                        }
                        match ev {
                            Event::Problem(path, kind) => {
                                // Only skipped FILES enter the counters; folder and link issues
                                // appear only in the issue list.
                                if kind == IssueKind::ExtensionSkipped {
                                    Counters::add(&c.discovered);
                                    count_class(kind);
                                }
                                record_issue(path, kind);
                                ControlFlow::Continue(())
                            }
                            Event::File(f) => {
                                if c.discovered.load(Ordering::Relaxed) >= l.max_discovered_files {
                                    sh.set_limit(LimitReason::DiscoveredFiles);
                                    return ControlFlow::Break(());
                                }
                                Counters::add(&c.discovered);
                                if let Some(h) = &opts.hooks.before_enqueue {
                                    h(&f.path);
                                }
                                let job = Job {
                                    seq,
                                    path: f.path,
                                    size: f.size,
                                    modified: f.modified,
                                };
                                seq += 1;
                                match sh.jobs.push(job, &stop) {
                                    Ok(()) => {
                                        Counters::add(&c.queued);
                                        ControlFlow::Continue(())
                                    }
                                    Err(_) => ControlFlow::Break(()),
                                }
                            }
                        }
                    });
                    sh.discovery_nanos.store(
                        u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
                        Ordering::Relaxed,
                    );
                    c.discovery_complete.store(true, Ordering::Release);
                }
            });
        if let Err(e) = disc {
            spawn_error = Some(IndexError::ThreadSpawn(e.kind()));
            sh.hard_stop.store(true, Ordering::Release);
            sh.wake_all();
        }

        // --- worker'lar ---
        let mut spawned = 0usize;
        for (i, guard) in result_guards.into_iter().enumerate() {
            let r = thread::Builder::new()
                .name(format!("lean-index-worker-{i}"))
                .spawn_scoped(scope, move || {
                    let _g = guard;
                    worker(sh, opts);
                });
            match r {
                Ok(_) => spawned += 1,
                Err(e) => {
                    spawn_error.get_or_insert(IndexError::ThreadSpawn(e.kind()));
                    // Dropped with the `guard` closure; the remaining ones are dropped in order.
                }
            }
        }
        if spawned == 0 {
            sh.hard_stop.store(true, Ordering::Release);
            sh.wake_all();
        }

        // --- merger (this thread) ---
        loop {
            match sh.results.pop(None, Some(opts.progress_interval)) {
                Pop::Done => break,
                Pop::Timeout => {}
                Pop::Item(o) => {
                    Counters::add(&c.processed);
                    bytes_read += o.bytes_read;
                    match o.result {
                        Err(kind) => {
                            count_class(kind);
                            record_issue(o.path, kind);
                        }
                        Ok(parsed) => {
                            if c.indexed.load(Ordering::Relaxed)
                                >= opts.limits.max_indexed_instances
                            {
                                sh.set_limit(LimitReason::IndexedInstances);
                                sh.hard_stop.store(true, Ordering::Release);
                                sh.wake_all();
                                count_class(IssueKind::InstanceLimitSkipped);
                                record_issue(o.path, IssueKind::InstanceLimitSkipped);
                                continue;
                            }
                            let source = SourceId(c.indexed.load(Ordering::Relaxed) as u32);
                            let mut frames = parsed.frames.into_iter();
                            // The counters and events are about files; the frames of one file share
                            // study, series and object.
                            let Some((ids, common)) = frames.next() else {
                                continue;
                            };
                            let mut sym = |s: Option<Box<str>>| s.map(|s| names.intern(s));
                            let study = sym(ids.study);
                            let series = sym(ids.series);
                            let sop_class = sym(ids.sop_class).map(|x| x.0);
                            let frame_ref = sym(ids.frame_ref).map(|x| x.0);
                            let modality = sym(ids.modality).map(|x| x.0);
                            let image_type = names.intern(ids.image_type).0;
                            if let Some((id, true)) = study {
                                study_syms.insert(id);
                                sh.sink.push(ScanEvent::StudyDiscovered {
                                    scan: sh.scan,
                                    study: RuntimeId(id),
                                });
                            }
                            if let (Some((st, _)), Some((se, _))) = (study, series)
                                && series_syms.insert((st, se))
                            {
                                sh.sink.push(ScanEvent::SeriesDiscovered {
                                    scan: sh.scan,
                                    series: RuntimeId(series_syms.len() as u32 - 1),
                                });
                            }
                            if let Some(sop) = &common.sop {
                                use std::hash::{BuildHasher, RandomState};
                                thread_local! { static H: RandomState = RandomState::new(); }
                                let h = H.with(|s| s.hash_one(sop));
                                if !seen_sop.insert(h) {
                                    Counters::add(&c.duplicate);
                                }
                            }
                            if common.decodable && first_candidate.is_none() {
                                first_candidate = Some(start.elapsed());
                                sh.sink.push(ScanEvent::FirstDisplayCandidate {
                                    scan: sh.scan,
                                    job: o.seq,
                                });
                            }
                            Counters::add(&c.indexed);
                            let of = crate::identity::Ids {
                                study: study.map(|x| x.0),
                                series: series.map(|x| x.0),
                                sop_class,
                                frame_ref,
                                modality,
                                image_type,
                            };
                            let mut keep = |ids, common| {
                                collected.push(Collected {
                                    source,
                                    path: o.path.clone(),
                                    file_size: o.size,
                                    modified: o.modified,
                                    ids,
                                    common,
                                });
                            };
                            keep(of, common);
                            for (ids, common) in frames {
                                let image_type = names.intern(ids.image_type).0;
                                keep(crate::identity::Ids { image_type, ..of }, common);
                            }
                        }
                    }
                }
            }
            if last_progress.elapsed() >= opts.progress_interval {
                last_progress = Instant::now();
                sh.sink.push(ScanEvent::Progress {
                    scan: sh.scan,
                    progress: c.snapshot(),
                });
            }
        }
    });

    // --- finalization ---
    let (index, times) = finalize(sh.scan, collected, &names);
    let abandoned = c
        .queued
        .load(Ordering::Relaxed)
        .saturating_sub(c.processed.load(Ordering::Relaxed));
    sh.abandoned.store(abandoned, Ordering::Relaxed);
    let (bytes_held, files_held, peak_bytes, peak_files) = sh.admission.snapshot();
    let limit = *sh.limit.lock().unwrap_or_else(|e| e.into_inner());
    let outcome = if let Some(e) = spawn_error {
        ScanOutcome::Failed(e)
    } else if let Some(l) = limit {
        ScanOutcome::LimitReached(l)
    } else if sh.token.is_cancelled() {
        ScanOutcome::Cancelled
    } else {
        ScanOutcome::Completed
    };
    let progress = c.snapshot();
    let mut final_progress = progress;
    // Final `duplicate` count: from the exact classification.
    final_progress.duplicate = index
        .candidates()
        .flat_map(|cd| cd.instances.iter().chain(&cd.excluded_duplicates))
        .filter(|i| {
            !matches!(
                i.duplicate,
                crate::model::DuplicateState::Unique | crate::model::DuplicateState::Original
            )
        })
        .count() as u64;

    let end_event = match &outcome {
        ScanOutcome::Completed => ScanEvent::Completed { scan: sh.scan },
        ScanOutcome::Cancelled => ScanEvent::Cancelled { scan: sh.scan },
        ScanOutcome::LimitReached(l) => ScanEvent::LimitReached {
            scan: sh.scan,
            limit: *l,
        },
        ScanOutcome::Failed(_) => ScanEvent::Failed { scan: sh.scan },
    };
    sh.sink.push(end_event);

    let (issues, issue_summary) = issues.into_inner().unwrap_or_else(|e| e.into_inner());
    ScanReport {
        scan: sh.scan,
        outcome,
        index,
        progress: final_progress,
        issues: {
            let mut v = issues;
            v.sort_by(|a, b| a.path.cmp(&b.path));
            v
        },
        issue_summary,
        stats: ScanStats {
            workers,
            total: start.elapsed(),
            discovery: Duration::from_nanos(sh.discovery_nanos.load(Ordering::Relaxed)),
            first_candidate,
            grouping: times.grouping,
            sorting: times.sorting,
            metadata_bytes_read: bytes_read,
            max_pending_jobs: sh.jobs.max_len(),
            max_pending_results: sh.results.max_len(),
            max_concurrent_jobs: peak_files,
            peak_admitted_bytes: peak_bytes,
            permits_outstanding: files_held + usize::from(bytes_held > 0),
            events_dropped: sh.sink.dropped(),
            abandoned_jobs: abandoned,
        },
    }
}

fn worker(sh: &Shared, opts: &ScanOptions) {
    let reader = DicomReader::new(opts.limits.read);
    let stop = || sh.should_stop();
    loop {
        let job = match sh.jobs.pop(Some(&stop), None) {
            Pop::Item(j) => j,
            Pop::Done | Pop::Timeout => return,
        };
        // Admission: byte estimate + open-file permit. RAII: returned on every exit path.
        let Some(permit) = sh
            .admission
            .acquire(opts.limits.reservation(job.size), &stop)
        else {
            return; // stopped; job counted as `abandoned`
        };
        // Central budget: acquired AFTER the local permit. The local permit holder waits only for
        // the central budget; the central holder waits for nothing, so there is no circular wait.
        let central = match &opts.resources {
            None => None,
            Some(m) => match reserve_central(m, opts.limits.reservation(job.size), &stop) {
                Ok(r) => Some(r),
                Err(AdmissionError::Shutdown) => {
                    // manager closed: scan counts as cancelled, result stays consistent
                    sh.token.cancel();
                    sh.wake_all();
                    return;
                }
                Err(_) => return, // cancelled; job counted as `abandoned`
            },
        };
        if let Some(h) = &opts.hooks.before_read {
            h(&job.path);
        }
        let r = catch_unwind(AssertUnwindSafe(|| {
            reader.read_metadata_with_stats(&job.path)
        }));
        let (result, bytes_read) = match r {
            Err(_) => (Err(IssueKind::WorkerPanic), 0),
            Ok(Err(e)) => (Err(classify(&e)), 0),
            Ok(Ok((meta, st))) => {
                let n = st.scan_bytes + st.parse_bytes;
                match extract(meta, &opts.limits.read) {
                    Some(p) => (Ok(Box::new(p)), n),
                    None => (Err(IssueKind::NonImageObject), n),
                }
            }
        };
        drop(central);
        drop(permit);
        let out = Outcome {
            seq: job.seq,
            path: job.path,
            size: job.size,
            modified: job.modified,
            bytes_read,
            result,
        };
        // The merger always consumes (it drains even on cancel), so this push does not deadlock.
        // `stop` is not given: no result is dropped (the partial index stays consistent and
        // lossless).
        let _ = sh.results.push(out, &|| false);
    }
}

/// Central `MetadataWorking` reservation. Waits from the foreground (`Visible`); if the request
/// exceeds the central ceiling, it is capped to the ceiling (same behavior as local `Admission`:
/// the job still proceeds).
fn reserve_central(
    m: &Arc<ResourceManager>,
    bytes: u64,
    stop: &dyn Fn() -> bool,
) -> Result<lean_resources::Reservation, AdmissionError> {
    let mut bytes = lean_resources::ByteCount::new(bytes);
    loop {
        let req = ResourceRequest::new(
            ResourceClass::MetadataWorking,
            ResourcePriority::Visible,
            bytes,
        );
        match m.reserve_interruptible(req, None, stop) {
            Err(AdmissionError::RequestTooLarge { limit, .. }) if limit < bytes => bytes = limit,
            other => return other,
        }
    }
}
