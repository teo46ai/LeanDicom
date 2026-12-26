//! Lazy, shared, cancellable volume provider.
//!
//! * No volume is built by itself; only through `request`.
//! * Concurrent requests for the same candidate are joined into one build (`joined`); each consumer
//!   has its own ticket and its own cancellation. The build is cancelled only when the last
//!   consumer leaves.
//! * There is a single builder thread (started at the first request, joined at shutdown): at most
//!   one build runs at a time, the others wait in the queue. This bounds both memory and thread
//!   count.
//! * Lock order: `State` → (none). The consumer slot, progress cell and user callbacks are used
//!   AFTER the `State` lock is RELEASED; under the lock there is no file access, no decode, no
//!   large memory release and no callback.
//! * A stale result is not published to a new request: the build record is verified by its identity
//!   (`id`). In A→B→A the first A was removed from the record when it was cancelled; the new A gets
//!   a new id.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lean_index::StudyIndex;
use lean_resources::ByteCount;
use lean_resources::ResourceManager;
use lean_volume::Volume;

use crate::build::{
    BuildError, BuildOptions, BuildStats, Phase, Progress, build_volume_with_stats, verify_sources,
};
use crate::report::{Plan, Rejection, SeriesRef, assess};

pub type ProgressFn = Arc<dyn Fn(Progress) + Send + Sync>;
pub type DoneFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct ProviderConfig {
    pub build: BuildOptions,
    /// Number of retained volumes (0 = no cache). Default 1: the "last volume" single owner.
    pub cache_volumes: usize,
    /// Revalidation of source files (size, timestamp) on a cache hit (done on the worker thread,
    /// not the UI thread).
    pub verify_cache_hits: bool,
    /// Progress callback frequency at most at this interval (except phase change and completion).
    pub progress_interval: Duration,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            build: BuildOptions::default(),
            cache_volumes: 1,
            verify_cache_hits: true,
            progress_interval: Duration::from_millis(50),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RequestError {
    Rejected(Rejection),
    Closed,
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(r) => write!(f, "{r}"),
            Self::Closed => f.write_str("provider closed"),
        }
    }
}
impl std::error::Error for RequestError {}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ProviderStats {
    pub requests: u64,
    pub rejected: u64,
    /// Number of new build records (queued).
    pub builds_started: u64,
    /// Number of volumes whose build completed and went to at least one consumer or to the cache.
    pub volumes_built: u64,
    pub builds_failed: u64,
    pub builds_cancelled: u64,
    /// Number of requests joined to an existing build.
    pub joined: u64,
    pub cache_hits: u64,
    pub cache_stale: u64,
    /// Number of slices decoded and written to the volume (total).
    pub slices_decoded: u64,
    /// Completed result discarded because it has no owner.
    pub results_dropped: u64,
}

#[derive(Default)]
struct Counters {
    requests: AtomicU64,
    rejected: AtomicU64,
    builds_started: AtomicU64,
    volumes_built: AtomicU64,
    builds_failed: AtomicU64,
    builds_cancelled: AtomicU64,
    joined: AtomicU64,
    cache_hits: AtomicU64,
    cache_stale: AtomicU64,
    slices_decoded: AtomicU64,
    results_dropped: AtomicU64,
}

type Outcome = Result<Arc<Volume>, BuildError>;

struct Consumer {
    slot: Mutex<Option<Outcome>>,
    cv: Condvar,
    resolved: AtomicBool,
    on_progress: Option<ProgressFn>,
    on_done: Option<DoneFn>,
}

impl Consumer {
    /// Only the first call is effective. The callback runs outside the lock.
    fn resolve(&self, r: Outcome) {
        if self.resolved.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let mut g = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            *g = Some(r);
        }
        self.cv.notify_all();
        if let Some(d) = &self.on_done {
            d();
        }
    }
}

struct ProgressCell(Mutex<Progress>);

struct BuildRec {
    id: u64,
    plan: Arc<Plan>,
    cancel: Arc<AtomicBool>,
    consumers: Vec<Arc<Consumer>>,
    progress: Arc<ProgressCell>,
    /// Volume from the cache (only source validation is needed).
    prefill: Option<Arc<Volume>>,
    running: bool,
}

struct State {
    closed: bool,
    next_id: u64,
    builds: HashMap<SeriesRef, BuildRec>,
    queue: VecDeque<SeriesRef>,
    /// Most recent at the end.
    cache: VecDeque<(SeriesRef, Arc<Volume>)>,
    /// Volumes evicted from the cache that a window still uses. They are not retained; if alive,
    /// they are shared instead of rebuilt.
    lent: Vec<(SeriesRef, Weak<Volume>)>,
}

impl State {
    fn find(&self, key: &SeriesRef) -> Option<Arc<Volume>> {
        let cached = self.cache.iter().find(|(k, _)| k == key);
        cached.map(|(_, v)| Arc::clone(v)).or_else(|| {
            let lent = self.lent.iter().find(|(k, _)| k == key);
            lent.and_then(|(_, v)| v.upgrade())
        })
    }

    fn lend(&mut self, evicted: &[(SeriesRef, Arc<Volume>)]) {
        self.lent.retain(|(_, v)| v.strong_count() > 0);
        for (k, v) in evicted {
            self.lent.retain(|(l, _)| l != k);
            self.lent.push((k.clone(), Arc::downgrade(v)));
        }
    }
}

struct Shared {
    manager: Arc<ResourceManager>,
    cfg: ProviderConfig,
    state: Mutex<State>,
    wake: Condvar,
    counters: Counters,
    last_build: Mutex<Option<BuildStats>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct VolumeProvider {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

/// A consumer's ticket. If dropped and no result was taken, it cancels the build.
pub struct Ticket {
    shared: Arc<Shared>,
    key: SeriesRef,
    build_id: u64,
    consumer: Arc<Consumer>,
    plan: Arc<Plan>,
    progress: Arc<ProgressCell>,
}

impl VolumeProvider {
    pub fn new(manager: Arc<ResourceManager>, cfg: ProviderConfig) -> Self {
        Self {
            shared: Arc::new(Shared {
                manager,
                cfg,
                state: Mutex::new(State {
                    closed: false,
                    next_id: 1,
                    builds: HashMap::new(),
                    queue: VecDeque::new(),
                    cache: VecDeque::new(),
                    lent: Vec::new(),
                }),
                wake: Condvar::new(),
                counters: Counters::default(),
                last_build: Mutex::new(None),
            }),
            worker: Mutex::new(None),
        }
    }

    /// Explicitly requested volume. Eligibility analysis runs on the caller's thread (in-memory
    /// index only, no I/O); file access and decode are on the builder thread.
    pub fn request(
        &self,
        index: &StudyIndex,
        key: &SeriesRef,
        on_progress: Option<ProgressFn>,
        on_done: Option<DoneFn>,
    ) -> Result<Ticket, RequestError> {
        let c = &self.shared.counters;
        c.requests.fetch_add(1, Ordering::Relaxed);
        let consumer = Arc::new(Consumer {
            slot: Mutex::new(None),
            cv: Condvar::new(),
            resolved: AtomicBool::new(false),
            on_progress,
            on_done,
        });
        // Joining an existing build or analyzing for the cache needs no analysis; but the key must
        // match the index. If a record exists, use its plan; otherwise compute it from the index.
        let existing = {
            let st = self.shared.lock();
            if st.closed {
                return Err(RequestError::Closed);
            }
            st.builds.get(key).map(|b| Arc::clone(&b.plan))
        };
        let plan = match existing {
            Some(p) => p,
            None => match assess(index, key) {
                Ok(p) => Arc::new(p),
                Err(r) => {
                    c.rejected.fetch_add(1, Ordering::Relaxed);
                    return Err(RequestError::Rejected(r));
                }
            },
        };
        let mut start_worker = false;
        let (build_id, progress, immediate) = {
            let mut st = self.shared.lock();
            if st.closed {
                return Err(RequestError::Closed);
            }
            if let Some(b) = st.builds.get_mut(key) {
                b.consumers.push(Arc::clone(&consumer));
                c.joined.fetch_add(1, Ordering::Relaxed);
                (b.id, Arc::clone(&b.progress), None)
            } else {
                let hit = st.find(key);
                let verify = self.shared.cfg.verify_cache_hits;
                if let Some(v) = hit.as_ref().filter(|_| !verify) {
                    c.cache_hits.fetch_add(1, Ordering::Relaxed);
                    touch(&mut st.cache, key);
                    let id = st.next_id;
                    st.next_id += 1;
                    let cell = Arc::new(ProgressCell(Mutex::new(Progress {
                        phase: Phase::Done,
                        done: plan.slice_count(),
                        total: plan.slice_count(),
                    })));
                    (id, cell, Some(Arc::clone(v)))
                } else {
                    let id = st.next_id;
                    st.next_id += 1;
                    let cell = Arc::new(ProgressCell(Mutex::new(Progress {
                        phase: Phase::Queued,
                        done: 0,
                        total: plan.slice_count(),
                    })));
                    st.builds.insert(
                        key.clone(),
                        BuildRec {
                            id,
                            plan: Arc::clone(&plan),
                            cancel: Arc::new(AtomicBool::new(false)),
                            consumers: vec![Arc::clone(&consumer)],
                            progress: Arc::clone(&cell),
                            prefill: hit,
                            running: false,
                        },
                    );
                    st.queue.push_back(key.clone());
                    c.builds_started.fetch_add(1, Ordering::Relaxed);
                    start_worker = true;
                    (id, cell, None)
                }
            }
        };
        if let Some(v) = immediate {
            consumer.resolve(Ok(v));
        } else if start_worker {
            self.ensure_worker();
            self.shared.wake.notify_all();
        }
        Ok(Ticket {
            shared: Arc::clone(&self.shared),
            key: key.clone(),
            build_id,
            consumer,
            plan,
            progress,
        })
    }

    fn ensure_worker(&self) {
        let mut w = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_none() {
            let shared = Arc::clone(&self.shared);
            *w = std::thread::Builder::new()
                .name("volume-build".into())
                .spawn(move || worker_loop(&shared))
                .ok();
        }
    }

    /// Study/index shutdown: cancels all builds for that directory and empties the cache.
    ///
    /// Returns the volumes evicted from the cache: the caller decides which thread drops the large
    /// buffers (the UI thread must not drop them).
    pub fn close_index(&self, index_uid: u64) -> Vec<Arc<Volume>> {
        let (cancelled, dropped) = {
            let mut st = self.shared.lock();
            let keys: Vec<SeriesRef> = st
                .builds
                .keys()
                .filter(|k| k.index == index_uid)
                .cloned()
                .collect();
            let mut cons = Vec::new();
            for k in keys {
                if let Some(b) = st.builds.remove(&k) {
                    b.cancel.store(true, Ordering::Release);
                    cons.extend(b.consumers);
                }
                st.queue.retain(|q| q != &k);
            }
            let (keep, gone): (VecDeque<_>, VecDeque<_>) =
                st.cache.drain(..).partition(|(k, _)| k.index != index_uid);
            st.cache = keep;
            st.lent.retain(|(k, _)| k.index != index_uid);
            (cons, gone)
        };
        self.shared
            .counters
            .builds_cancelled
            .fetch_add(u64::from(!cancelled.is_empty()), Ordering::Relaxed);
        for c in cancelled {
            c.resolve(Err(BuildError::Cancelled));
        }
        dropped.into_iter().map(|(_, v)| v).collect()
    }

    /// Drops only the volumes the cache holds (none open at any consumer); returns bytes. Drops
    /// large buffers: must not be called from the UI thread.
    pub fn trim_unused(&self) -> u64 {
        trim_unused(&self.shared)
    }

    /// Drops the volume in the cache (and only in the cache).
    pub fn release(&self, key: &SeriesRef) {
        let gone = {
            let mut st = self.shared.lock();
            st.lent.retain(|(k, _)| k != key);
            let i = st.cache.iter().position(|(k, _)| k == key);
            i.and_then(|i| st.cache.remove(i))
        };
        drop(gone);
    }

    pub fn cached(&self) -> usize {
        self.shared.lock().cache.len()
    }

    /// Diagnostic: owner count of each volume in the cache. 1: only the cache holds it (no view or
    /// thread); it can be dropped when memory is needed.
    pub fn cached_owners(&self) -> Vec<usize> {
        self.shared
            .lock()
            .cache
            .iter()
            .map(|(_, v)| Arc::strong_count(v))
            .collect()
    }

    /// Number of builds in progress or queued.
    pub fn active_builds(&self) -> usize {
        self.shared.lock().builds.len()
    }

    /// Duration breakdown of the most recent successful build.
    pub fn last_build(&self) -> Option<BuildStats> {
        *self
            .shared
            .last_build
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn stats(&self) -> ProviderStats {
        let c = &self.shared.counters;
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        ProviderStats {
            requests: g(&c.requests),
            rejected: g(&c.rejected),
            builds_started: g(&c.builds_started),
            volumes_built: g(&c.volumes_built),
            builds_failed: g(&c.builds_failed),
            builds_cancelled: g(&c.builds_cancelled),
            joined: g(&c.joined),
            cache_hits: g(&c.cache_hits),
            cache_stale: g(&c.cache_stale),
            slices_decoded: g(&c.slices_decoded),
            results_dropped: g(&c.results_dropped),
        }
    }

    /// Shuts down: all builds cancelled, cache emptied, builder thread joined.
    pub fn shutdown(&self) {
        let (cons, cache) = {
            let mut st = self.shared.lock();
            st.closed = true;
            let mut cons = Vec::new();
            for (_, b) in st.builds.drain() {
                b.cancel.store(true, Ordering::Release);
                cons.extend(b.consumers);
            }
            st.queue.clear();
            (cons, std::mem::take(&mut st.cache))
        };
        self.shared.wake.notify_all();
        for c in cons {
            c.resolve(Err(BuildError::Shutdown));
        }
        drop(cache);
        let h = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = h {
            let _ = h.join();
        }
    }
}

impl Drop for VolumeProvider {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn touch(cache: &mut VecDeque<(SeriesRef, Arc<Volume>)>, key: &SeriesRef) {
    if let Some(i) = cache.iter().position(|(k, _)| k == key)
        && let Some(e) = cache.remove(i)
    {
        cache.push_back(e);
    }
}

fn worker_loop(shared: &Arc<Shared>) {
    loop {
        let job = {
            let mut st = shared.lock();
            loop {
                if st.closed {
                    return;
                }
                if let Some(k) = st.queue.pop_front() {
                    if let Some(b) = st.builds.get_mut(&k) {
                        b.running = true;
                        break (
                            k,
                            b.id,
                            Arc::clone(&b.plan),
                            Arc::clone(&b.cancel),
                            Arc::clone(&b.progress),
                            b.prefill.clone(),
                        );
                    }
                    continue; // cancelled, removed from the record
                }
                st = shared.wake.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        run_job(shared, job);
    }
}

type Job = (
    SeriesRef,
    u64,
    Arc<Plan>,
    Arc<AtomicBool>,
    Arc<ProgressCell>,
    Option<Arc<Volume>>,
);

fn run_job(shared: &Arc<Shared>, (key, id, plan, cancel, cell, prefill): Job) {
    let c = &shared.counters;
    let mut result: Result<Arc<Volume>, BuildError> = Err(BuildError::Cancelled);
    let mut fresh = false;
    let mut served_from_cache = false;
    if let Some(v) = prefill {
        match verify_sources(&plan, &|| cancel.load(Ordering::Acquire)) {
            Ok(()) => {
                c.cache_hits.fetch_add(1, Ordering::Relaxed);
                result = Ok(v);
                served_from_cache = true;
            }
            Err(BuildError::Cancelled) => {}
            Err(_) => {
                // Source changed: cache invalid, rebuild.
                c.cache_stale.fetch_add(1, Ordering::Relaxed);
                drop_cached(shared, &key);
                drop(v);
                fresh = true;
            }
        }
    } else {
        fresh = true;
    }
    if fresh && !cancel.load(Ordering::Acquire) {
        let last = Mutex::new(Instant::now() - shared.cfg.progress_interval);
        let report = |p: Progress| {
            *cell.0.lock().unwrap_or_else(|e| e.into_inner()) = p;
            let edge = p.phase != Phase::Decoding || p.done == p.total;
            let due = {
                let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                if edge || now.duration_since(*l) >= shared.cfg.progress_interval {
                    *l = now;
                    true
                } else {
                    false
                }
            };
            if due {
                let consumers: Vec<Arc<Consumer>> = {
                    let st = shared.lock();
                    st.builds
                        .get(&key)
                        .filter(|b| b.id == id)
                        .map(|b| b.consumers.clone())
                        .unwrap_or_default()
                };
                for con in consumers {
                    if let Some(f) = &con.on_progress
                        && !con.resolved.load(Ordering::Acquire)
                    {
                        f(p);
                    }
                }
            }
        };
        // If memory is needed: first the cache volume nobody holds open, then the caller's hook.
        let mut build = shared.cfg.build.clone();
        let (cache, outer) = (Arc::clone(shared), build.reclaim.take());
        build.reclaim = Some(Arc::new(move |need: ByteCount| match trim_unused(&cache) {
            0 => outer.as_ref().map_or(ByteCount::ZERO, |f| f(need)),
            freed => ByteCount::new(freed),
        }));
        result = match build_volume_with_stats(&shared.manager, &plan, &build, &cancel, &report) {
            Ok((v, st)) => {
                *shared.last_build.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
                c.slices_decoded
                    .fetch_add(plan.slice_count() as u64, Ordering::Relaxed);
                Ok(Arc::new(v))
            }
            Err(e) => Err(e),
        };
    }
    // Closes the record: the result is valid only while this identity is still recorded.
    let (consumers, evicted) = {
        let mut st = shared.lock();
        let current = st.builds.get(&key).is_some_and(|b| b.id == id);
        let mut evicted = Vec::new();
        let consumers = if current {
            let rec = st.builds.remove(&key);
            if let (Ok(v), false) = (&result, served_from_cache)
                && shared.cfg.cache_volumes > 0
            {
                st.cache.retain(|(k, _)| k != &key);
                st.cache.push_back((key.clone(), Arc::clone(v)));
                while st.cache.len() > shared.cfg.cache_volumes {
                    evicted.extend(st.cache.pop_front());
                }
                st.lend(&evicted);
            } else if served_from_cache {
                touch(&mut st.cache, &key);
            }
            rec.map(|r| r.consumers).unwrap_or_default()
        } else {
            Vec::new()
        };
        (consumers, evicted)
    };
    drop(evicted);
    if consumers.is_empty() {
        c.results_dropped
            .fetch_add(u64::from(result.is_ok()), Ordering::Relaxed);
        return;
    }
    match &result {
        Ok(_) => {
            c.volumes_built
                .fetch_add(u64::from(!served_from_cache), Ordering::Relaxed);
            *cell.0.lock().unwrap_or_else(|e| e.into_inner()) = Progress {
                phase: Phase::Done,
                done: plan.slice_count(),
                total: plan.slice_count(),
            };
        }
        Err(BuildError::Cancelled | BuildError::Shutdown) => {
            c.builds_cancelled.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {
            c.builds_failed.fetch_add(1, Ordering::Relaxed);
        }
    }
    for con in consumers {
        con.resolve(result.clone());
    }
}

fn trim_unused(shared: &Shared) -> u64 {
    let gone: Vec<Arc<Volume>> = {
        let mut st = shared.lock();
        let (used, unused): (VecDeque<_>, VecDeque<_>) = st
            .cache
            .drain(..)
            .partition(|(_, v)| Arc::strong_count(v) > 1);
        st.cache = used;
        unused.into_iter().map(|(_, v)| v).collect()
    };
    let before = shared.manager.snapshot().reserved.as_bytes();
    drop(gone);
    before.saturating_sub(shared.manager.snapshot().reserved.as_bytes())
}

fn drop_cached(shared: &Shared, key: &SeriesRef) {
    let gone = {
        let mut st = shared.lock();
        st.lent.retain(|(k, _)| k != key);
        let i = st.cache.iter().position(|(k, _)| k == key);
        i.and_then(|i| st.cache.remove(i))
    };
    drop(gone);
}

impl Ticket {
    pub fn plan(&self) -> &Arc<Plan> {
        &self.plan
    }

    pub fn key(&self) -> &SeriesRef {
        &self.key
    }

    pub fn progress(&self) -> Progress {
        *self.progress.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes the result if it is ready (only once).
    pub fn try_take(&self) -> Option<Outcome> {
        self.consumer
            .slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Blocking wait (for worker threads and tests; not used on the UI thread).
    pub fn wait(&self, timeout: Duration) -> Option<Outcome> {
        let deadline = Instant::now() + timeout;
        let mut g = self.consumer.slot.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = g.take() {
                return Some(r);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            let (ng, to) = self
                .consumer
                .cv
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner());
            g = ng;
            if to.timed_out() && g.is_none() {
                return None;
            }
        }
    }

    pub fn is_resolved(&self) -> bool {
        self.consumer.resolved.load(Ordering::Acquire)
    }

    /// Drops this consumer; does not break other consumers' builds. Idempotent.
    pub fn cancel(&self) {
        if self.consumer.resolved.load(Ordering::Acquire) {
            return;
        }
        let mut cancelled_build = false;
        {
            let mut st = self.shared.lock();
            let mut remove = false;
            if let Some(b) = st.builds.get_mut(&self.key)
                && b.id == self.build_id
            {
                b.consumers.retain(|c| !Arc::ptr_eq(c, &self.consumer));
                if b.consumers.is_empty() {
                    b.cancel.store(true, Ordering::Release);
                    remove = true;
                    cancelled_build = true;
                }
            }
            if remove {
                st.builds.remove(&self.key);
                st.queue.retain(|q| q != &self.key);
            }
        }
        if cancelled_build {
            self.shared
                .counters
                .builds_cancelled
                .fetch_add(1, Ordering::Relaxed);
        }
        self.consumer.resolve(Err(BuildError::Cancelled));
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.cancel();
    }
}
