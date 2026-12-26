//! The decode engine: a shared raw pixel cache, single-flight decoding, a bounded priority queue, a
//! request generation per viewport, source invalidation and memory pressure.
//!
//! Lock layout: ONE `Core` mutex (cache + jobs in flight + queue). File I/O, decoding and waiting
//! on the `ResourceManager` never happen while this lock is held. `ResourceManager` calls
//! (`effective_limits`, `snapshot`, `set_reclaimable`) are made OUTSIDE the `Core` lock; the
//! manager's cancellation check only reads an atomic flag. Evicted `Arc` frames are dropped and
//! results are delivered outside the lock.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lean_dicom::ReadLimits;
use lean_resources::{
    ByteCount, PressureLevel, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
    Shortfall,
};

use crate::cache::{CacheSnapshot, Evicted, Insert, Origin, PixelCache};
use crate::error::{DecodeError, SourceProblem};
use crate::frame::FrameHandle;
use crate::inflight::{DecodeOutcome, DecodeTicket, RawOutcome, TicketSlot, ViewportShared};
use crate::metrics::{DecodeMetrics, Meter};
use crate::navigation::NavigationOrder;
use crate::prefetch::{
    NavigationSample, PrefetchContext, PrefetchPlan, PrefetchPlanner, PrefetchPolicy,
};
use crate::request::{
    ExpectedIdentity, FrameKey, FrameRequest, RequestGeneration, SeriesTag, ViewportId,
};
use crate::source::SourceRevision;

/// A test hook function.
pub type HookFn = Arc<dyn Fn(&Path) + Send + Sync>;

/// Test hooks: controlled synchronization at critical points (instead of random sleeps).
#[derive(Clone, Default)]
pub struct DecodeHooks {
    /// After the reservations are taken, before the file is decoded (on the worker).
    pub before_decode: Option<HookFn>,
    /// After decoding ends, before the source is verified again.
    pub after_decode: Option<HookFn>,
    /// Before source verification (`stat`) starts (on the worker).
    pub before_verify: Option<HookFn>,
    /// The worker produced the result and the flight record is not closed yet (just before
    /// delivery). For test observation only.
    pub before_complete: Option<HookFn>,
}

impl std::fmt::Debug for DecodeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DecodeHooks")
    }
}

#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// The configured upper limit; the effective capacity is `min(this, the manager's cache
    /// target)`. 0 = off.
    pub max_bytes: ByteCount,
    /// Share of the protected segment (percent).
    pub protected_percent: u32,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_bytes: ByteCount::mib(64),
            protected_percent: 80,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DecodeConfig {
    pub workers: usize,
    /// The number of optional (Prefetch/Background) jobs that may run at the same time: a
    /// foreground worker always remains.
    pub max_optional_workers: usize,
    /// Limit on the total number of queued jobs.
    pub max_queued: usize,
    /// Estimated total payload of the optional jobs in the queue.
    pub max_queued_optional_bytes: ByteCount,
    pub default_estimate: ByteCount,
    pub cache: CacheConfig,
    pub read_limits: ReadLimits,
    /// Strict freshness: on a cache hit, if the last verification of the source is older than this
    /// duration, the ticket does not become ready until the worker has verified it with `stat`.
    /// `ZERO` (the default): every `request` is verified. `None`: no verification, only explicit
    /// invalidation (a trusted environment). For the fast path without I/O use
    /// `Viewport::request_unverified` / `lookup_unverified`.
    pub revalidate_after: Option<Duration>,
    /// A new foreground request of the same viewport cancels the old pending one.
    pub cancel_superseded: bool,
    /// Interval of synchronization with the manager (pressure/cache target).
    pub sync_interval: Duration,
    /// Limit on how long a foreground job waits for manager budget.
    pub reserve_timeout: Option<Duration>,
    pub prefetch: PrefetchPolicy,
    pub hooks: DecodeHooks,
}

impl Default for DecodeConfig {
    fn default() -> Self {
        Self {
            workers: 2,
            max_optional_workers: 1,
            max_queued: 256,
            max_queued_optional_bytes: ByteCount::mib(64),
            default_estimate: ByteCount::new(512 * 512 * 2),
            cache: CacheConfig::default(),
            read_limits: ReadLimits::default(),
            revalidate_after: Some(Duration::ZERO),
            cancel_superseded: true,
            sync_interval: Duration::from_millis(100),
            reserve_timeout: Some(Duration::from_secs(10)),
            prefetch: PrefetchPolicy::default(),
            hooks: DecodeHooks::default(),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Job {
    Decode(FrameKey),
    /// Source verification: (path, expected revision, verification id).
    Verify(Arc<Path>, SourceRevision, u64),
}

pub(crate) struct Sub {
    pub id: u64,
    pub slot: Arc<TicketSlot>,
    pub submitted: Instant,
    /// The series context of a subscription: it is not embedded in the shared frame data.
    pub series: SeriesTag,
    /// This subscriber's own expectation (the first subscriber's expectation is not applied to
    /// everyone).
    pub expected: Option<ExpectedIdentity>,
}

/// The live priority of a running job (the worker reads it on every admission attempt). It only
/// rises (numerically it falls).
pub(crate) fn prio_code(p: ResourcePriority) -> u8 {
    match p {
        ResourcePriority::Critical => 0,
        ResourcePriority::Interactive => 1,
        ResourcePriority::Visible => 2,
        ResourcePriority::Prefetch => 3,
        ResourcePriority::Background => 4,
    }
}

pub(crate) fn prio_from_code(c: u8) -> ResourcePriority {
    match c {
        0 => ResourcePriority::Critical,
        1 => ResourcePriority::Interactive,
        2 => ResourcePriority::Visible,
        3 => ResourcePriority::Prefetch,
        _ => ResourcePriority::Background,
    }
}

pub(crate) struct Flight {
    pub id: u64,
    /// The shared priority the worker reads (the same value as `priority`; both are updated on
    /// promotion).
    pub prio_cell: Arc<std::sync::atomic::AtomicU8>,
    /// Whether ONE re-admission has been made for the foreground after a speculative admission was
    /// refused (no endless retries).
    pub readmitted: bool,
    /// The series that requested this flight (the same frame can be requested by several series).
    pub series: Vec<SeriesTag>,
    pub priority: ResourcePriority,
    pub qkey: Option<(ResourcePriority, u64)>,
    pub running: bool,
    pub subs: Vec<Sub>,
    pub owners: Vec<ViewportId>,
    pub no_cache: bool,
    pub abandon: Arc<AtomicBool>,
    pub origin_prefetch: bool,
    pub consumed: bool,
    pub est: u64,
    /// It was counted in `running_optional` while running (so the count stays consistent even if
    /// the priority rises later).
    pub opt_slot: bool,
}

/// A ready frame taken from the cache that waits for verification.
pub(crate) struct Waiter {
    pub id: u64,
    pub slot: Arc<TicketSlot>,
    pub frame: FrameHandle,
    pub series: SeriesTag,
    pub submitted: Instant,
    pub expected: Option<ExpectedIdentity>,
}

/// ONE verification per (path, revision): identical verification requests are merged. Other
/// revisions are not affected.
pub(crate) struct Verif {
    pub id: u64,
    pub priority: ResourcePriority,
    pub qkey: Option<(ResourcePriority, u64)>,
    pub running: bool,
    pub opt_slot: bool,
    pub waiters: Vec<Waiter>,
}

pub(crate) type VerifKey = (Arc<Path>, SourceRevision);

pub(crate) struct Core {
    pub cache: PixelCache,
    pub flights: HashMap<FrameKey, Flight>,
    pub verifs: HashMap<VerifKey, Verif>,
    /// Jobs detached from the flight record by an invalidation but still running: id → `opt_slot`.
    /// These jobs cannot be attached to new flights and cannot delete a new flight when they
    /// complete.
    pub detached: HashMap<u64, bool>,
    pub queue: BTreeMap<(ResourcePriority, u64), Job>,
    pub queued_optional_bytes: u64,
    pub running_optional: usize,
    pub verified: HashMap<VerifKey, Instant>,
    /// Invalidation counter per source (for the presentation check).
    pub src_gen: HashMap<Arc<Path>, u64>,
    pub next_seq: u64,
    pub next_flight: u64,
    pub next_sub: u64,
    pub epoch: u64,
    pub shutdown: bool,
    pub meter: Meter,
    pub pressure: PressureLevel,
    pub budget_headroom: u64,
}

/// Result of `next_job`: the job's identity is captured under the lock (so it is not confused with
/// a new flight opened later with the same key).
pub(crate) enum Picked {
    Decode {
        key: FrameKey,
        fid: u64,
        abandon: Arc<AtomicBool>,
        prio_cell: Arc<std::sync::atomic::AtomicU8>,
    },
    Verify(Arc<Path>, SourceRevision, u64),
}

pub(crate) struct Inner {
    pub core: Mutex<Core>,
    pub cv: Condvar,
    pub manager: Arc<ResourceManager>,
    /// This engine's owner id for reclaimable bytes in the manager (it does not overwrite other
    /// engines).
    pub reclaim_owner: u64,
    pub cfg: DecodeConfig,
    pub stale_rejected: AtomicU64,
    /// Open viewports (same id = one live state). Weak: if nobody holds it, the state dies. Lock
    /// order: NOT `core` → `viewports`; this lock is a leaf and is not taken while `core` is held.
    pub viewports: Mutex<HashMap<ViewportId, Weak<ViewportShared>>>,
    start: Instant,
    last_sync_ns: AtomicU64,
    /// Serializes reclaim (no needless mass eviction by concurrent workers). Held only during cache
    /// eviction; NEVER while waiting on the manager or during I/O. Lock order: `reclaim_gate` →
    /// `core` (→ short counter calls into the manager, no waiting).
    reclaim_gate: Mutex<()>,
    /// Frame tables of encapsulated clips.
    pub indexes: crate::clip_index::ClipIndexes,
}

type Deliveries = Vec<(Arc<TicketSlot>, RawOutcome)>;

/// Compares the subscriber's expectation with the real identity of the frame; on a conflict the
/// frame is not given to this subscriber.
fn check_expected(
    expected: Option<&ExpectedIdentity>,
    frame: FrameHandle,
) -> Result<FrameHandle, DecodeError> {
    match expected.and_then(|x| x.mismatch_frame(&frame.identity)) {
        Some(field) => Err(DecodeError::MetadataMismatch(field)),
        None => Ok(frame),
    }
}

fn deliver(d: Deliveries) {
    for (slot, o) in d {
        slot.resolve(o);
    }
}

impl Inner {
    pub(crate) fn lock(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// If a foreground reservation does not fit, computes the missing bytes from the manager's real
    /// counters and evicts ONLY that much of unused cache entries (coldest first). Entries with an
    /// outside owner are skipped. Evicted `Arc`s are dropped outside the `core` lock. Bounded: at
    /// most 4 passes, and it stops when there is no progress. Real success is confirmed by
    /// reserving again (the caller's wait loop). Nothing is evicted for optional jobs, for
    /// impossible/permanent requests, or for those that do not fit because of another class's
    /// limit.
    pub(crate) fn reclaim_for(&self, reqs: &[ResourceRequest], cancelled: &dyn Fn() -> bool) {
        let _gate = self.reclaim_gate.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..4 {
            if cancelled() {
                return;
            }
            let Shortfall::Reclaim(need) =
                self.manager.shortfall(reqs, ResourceClass::DecodedFrame)
            else {
                return;
            };
            // Cheap to rebuild and only a few KB: they never stand in the way of a frame.
            self.indexes.clear();
            let mut evicted = Vec::new();
            let (freed, reclaimable) = {
                let mut c = self.lock();
                if c.cache.snapshot().reclaimable_bytes == 0 {
                    return; // a cache with only outside owners (or empty): nothing to evict
                }
                let freed = c.cache.evict_reclaimable(need, &mut evicted);
                Self::account_evicted(&mut c, &evicted);
                c.meter.m.reclaim_attempts += 1;
                c.meter.m.reclaimed_bytes += freed;
                (freed, c.cache.snapshot().reclaimable_bytes)
            };
            drop(evicted); // the heavy drop and the manager counter refund happen outside the lock
            self.manager
                .set_reclaimable_for(self.reclaim_owner, ByteCount::new(reclaimable));
            if freed == 0 {
                return; // outside owners: nothing would be freed, no loop
            }
        }
    }

    /// A memory return requested from outside (for example by the volume builder): evicts at most
    /// `need` bytes from the coldest cache entries without an outside owner and returns the number
    /// of bytes really released. It does not touch running jobs or foreground reservations; only
    /// ready frames in the cache go.
    pub(crate) fn reclaim_bytes(&self, need: ByteCount) -> ByteCount {
        let _gate = self.reclaim_gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut evicted = Vec::new();
        let (freed, reclaimable) = {
            let mut c = self.lock();
            let freed = c.cache.evict_reclaimable(need.as_bytes(), &mut evicted);
            Self::account_evicted(&mut c, &evicted);
            c.meter.m.reclaim_attempts += 1;
            c.meter.m.reclaimed_bytes += freed;
            (freed, c.cache.snapshot().reclaimable_bytes)
        };
        drop(evicted); // the heavy drop and the manager counter refund happen outside the lock
        self.manager
            .set_reclaimable_for(self.reclaim_owner, ByteCount::new(reclaimable));
        ByteCount::new(freed)
    }

    fn effective_cache_cap(&self, target: ByteCount) -> ByteCount {
        self.cfg.cache.max_bytes.min(target)
    }

    fn account_evicted(core: &mut Core, ev: &[Evicted]) {
        for e in ev {
            core.meter.m.evictions += 1;
            if e.prefetched_unused {
                core.meter.m.prefetch_wasted += 1;
            }
        }
    }

    // ---------------------------------------------------------------- pressure sync
    pub(crate) fn sync(&self, force: bool) {
        let now = self.start.elapsed().as_nanos() as u64;
        let last = self.last_sync_ns.load(Ordering::Relaxed);
        if !force
            && now.saturating_sub(last) < self.cfg.sync_interval.as_nanos() as u64
            && last != 0
        {
            return;
        }
        self.last_sync_ns.store(now.max(1), Ordering::Relaxed);
        // Manager calls are made outside the Core lock.
        let eff = self.manager.effective_limits();
        let snap = self.manager.snapshot();
        let cap = self.effective_cache_cap(eff.cache_target);
        let mut evicted = Vec::new();
        let mut dropped_prefetch: Deliveries = Vec::new();
        let reclaimable;
        {
            let mut c = self.lock();
            c.pressure = eff.pressure;
            c.budget_headroom = snap.headroom.as_bytes();
            if c.cache.capacity() != cap.as_bytes() {
                c.cache.set_capacity(cap, &mut evicted);
            }
            // If usage is above the soft target: release only entries without an outside owner, in
            // ONE pass. (Evicting an entry with an outside owner does not free payload memory; no
            // loop.)
            let over = snap.over_soft_target.as_bytes();
            if over > 0 {
                c.cache.evict_reclaimable(over, &mut evicted);
            }
            if eff.pressure == PressureLevel::Critical {
                self.drop_queued_optional(&mut c, &mut dropped_prefetch);
            }
            Self::account_evicted(&mut c, &evicted);
            reclaimable = c.cache.snapshot().reclaimable_bytes;
        }
        self.manager
            .set_reclaimable_for(self.reclaim_owner, ByteCount::new(reclaimable));
        deliver(dropped_prefetch);
        drop(evicted); // the heavy drop happens outside the lock
    }

    fn drop_queued_optional(&self, c: &mut Core, out: &mut Deliveries) {
        let keys: Vec<FrameKey> = c
            .flights
            .iter()
            .filter(|(_, f)| !f.running && f.subs.is_empty() && f.priority.is_optional())
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            self.remove_queued(c, &k, None, out);
        }
    }

    /// Removes a queued flight; delivers `err` (if any) to its subscribers.
    fn remove_queued(
        &self,
        c: &mut Core,
        key: &FrameKey,
        err: Option<DecodeError>,
        out: &mut Deliveries,
    ) {
        let Some(f) = c.flights.remove(key) else {
            return;
        };
        if let Some(q) = f.qkey {
            c.queue.remove(&q);
        }
        if f.priority.is_optional() {
            c.queued_optional_bytes = c.queued_optional_bytes.saturating_sub(f.est);
        }
        if f.origin_prefetch && !f.consumed {
            c.meter.m.prefetch_wasted += 1;
        }
        if let Some(e) = err {
            for s in f.subs {
                out.push((
                    s.slot,
                    RawOutcome {
                        result: Err(e.clone()),
                        from_cache: false,
                        at: Instant::now(),
                    },
                ));
            }
        }
        c.meter.m.queue_depth = c.queue.len();
    }

    // ---------------------------------------------------------------- request
    /// `verify`: on a cache hit the ticket does not become ready until the worker has verified the
    /// freshness of the source (it is ready at once if it was verified within the
    /// `revalidate_after` window). `false`: unverified, at once.
    pub(crate) fn request(
        self: &Arc<Self>,
        vp: &Arc<ViewportShared>,
        req: FrameRequest,
        prio: ResourcePriority,
        verify: bool,
    ) -> DecodeTicket {
        self.sync(false);
        let submitted = Instant::now();
        let stamp;
        let src_gen;
        let slot = TicketSlot::new();
        let mut deliveries: Deliveries = Vec::new();
        let mut sub_id = 0u64;
        let mut notify = false;
        {
            let mut c = self.lock();
            // The generation, the series change and the subscriber change are processed under ONE
            // lock, in one order.
            stamp = vp.next_generation();
            src_gen = c.src_gen.get(&*req.key.path).copied().unwrap_or(0);
            c.meter.m.requests += 1;
            // Cancel the old pending foreground request of the same viewport (the new generation
            // wins).
            if self.cfg.cancel_superseded {
                let old = vp.current.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some((k, id)) = old {
                    self.cancel_locked(&mut c, &k, id, &mut deliveries);
                }
            }
            let key = req.key.clone();
            if c.shutdown {
                deliveries.push((
                    slot.clone(),
                    RawOutcome {
                        result: Err(DecodeError::Shutdown),
                        from_cache: false,
                        at: Instant::now(),
                    },
                ));
            } else if let Some(hit) = c.cache.get(&key) {
                c.meter.m.cache_hits += 1;
                if hit.first_use_of_prefetch {
                    c.meter.m.prefetch_useful += 1;
                }
                c.cache.add_series(&key, req.series);
                let vk: VerifKey = (key.path.clone(), key.revision);
                let need_verify = verify
                    && self.cfg.revalidate_after.is_some_and(|window| {
                        let last = c
                            .verified
                            .get(&vk)
                            .copied()
                            .map_or(hit.verified_at, |v| v.max(hit.verified_at));
                        last.elapsed() >= window
                    });
                if need_verify {
                    c.next_sub += 1;
                    let id = c.next_sub;
                    let w = Waiter {
                        id,
                        slot: slot.clone(),
                        frame: hit.frame,
                        series: req.series,
                        submitted,
                        expected: req.expected.clone(),
                    };
                    if self.enqueue_verify(&mut c, vk, prio, w, &mut deliveries) {
                        sub_id = id;
                        notify = true;
                    }
                } else {
                    let now = Instant::now();
                    c.meter.ready_all.record(now - submitted);
                    deliveries.push((
                        slot.clone(),
                        RawOutcome {
                            result: check_expected(req.expected.as_ref(), hit.frame),
                            from_cache: true,
                            at: now,
                        },
                    ));
                }
                if sub_id != 0 && self.cfg.cancel_superseded {
                    *vp.current.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((key.clone(), sub_id));
                }
            } else {
                c.meter.m.cache_misses += 1;
                let est = req
                    .estimated_bytes
                    .unwrap_or(self.cfg.default_estimate)
                    .as_bytes();
                sub_id = {
                    c.next_sub += 1;
                    c.next_sub
                };
                let sub = Sub {
                    id: sub_id,
                    slot: slot.clone(),
                    submitted,
                    series: req.series,
                    expected: req.expected.clone(),
                };
                if let Some(f) = c.flights.get_mut(&key) {
                    // Single-flight: subscribe to the existing job.
                    let promoted = prio < f.priority;
                    let was_spec = f.origin_prefetch && !f.consumed && f.subs.is_empty();
                    f.subs.push(sub);
                    if !f.series.contains(&req.series) {
                        f.series.push(req.series);
                    }
                    f.consumed = true;
                    f.abandon.store(false, Ordering::Release);
                    let (old_q, running) = (f.qkey, f.running);
                    let old_prio = f.priority;
                    if promoted {
                        f.priority = prio;
                        f.prio_cell.store(prio_code(prio), Ordering::Release);
                    }
                    let est_f = f.est;
                    c.meter.m.shared_inflight += 1;
                    if was_spec {
                        c.meter.m.prefetch_useful += 1;
                        c.meter.m.foreground_promotions += 1;
                    } else if promoted && old_prio.is_optional() {
                        c.meter.m.foreground_promotions += 1;
                    }
                    if promoted
                        && !running
                        && let Some(q) = old_q
                    {
                        let job = c.queue.remove(&q);
                        if old_prio.is_optional() && prio.is_foreground() {
                            c.queued_optional_bytes = c.queued_optional_bytes.saturating_sub(est_f);
                        }
                        let seq = c.next_seq;
                        c.next_seq += 1;
                        let nq = (prio, seq);
                        if let Some(j) = job {
                            c.queue.insert(nq, j);
                        }
                        if let Some(f) = c.flights.get_mut(&key) {
                            f.qkey = Some(nq);
                        }
                        notify = true;
                    }
                } else if c.queue.len() >= self.cfg.max_queued
                    && !self.make_room(&mut c, &mut deliveries)
                {
                    sub_id = 0;
                    deliveries.push((
                        slot.clone(),
                        RawOutcome {
                            result: Err(DecodeError::QueueFull),
                            from_cache: false,
                            at: Instant::now(),
                        },
                    ));
                } else {
                    let fid = {
                        c.next_flight += 1;
                        c.next_flight
                    };
                    let seq = c.next_seq;
                    c.next_seq += 1;
                    let qk = (prio, seq);
                    c.queue.insert(qk, Job::Decode(key.clone()));
                    c.flights.insert(
                        key.clone(),
                        Flight {
                            id: fid,
                            prio_cell: Arc::new(std::sync::atomic::AtomicU8::new(prio_code(prio))),
                            readmitted: false,
                            series: vec![req.series],
                            priority: prio,
                            qkey: Some(qk),
                            running: false,
                            subs: vec![sub],
                            owners: Vec::new(),
                            no_cache: false,
                            abandon: Arc::new(AtomicBool::new(false)),
                            origin_prefetch: false,
                            consumed: true,
                            est,
                            opt_slot: false,
                        },
                    );
                    c.meter.m.queue_depth = c.queue.len();
                    c.meter.m.peak_queue_depth = c.meter.m.peak_queue_depth.max(c.queue.len());
                    notify = true;
                }
                if sub_id != 0 && self.cfg.cancel_superseded {
                    *vp.current.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((key.clone(), sub_id));
                }
            }
        }
        if notify {
            self.cv.notify_one();
        }
        deliver(deliveries);
        DecodeTicket {
            slot,
            vp: vp.clone(),
            generation: RequestGeneration(stamp.generation),
            stamp,
            src_gen,
            key: req.key,
            sub_id,
            submitted,
            inner: Arc::downgrade(self),
            done: AtomicBool::new(false),
        }
    }

    /// Adds a pending verification: one job per (path, revision); waiters are merged, and a waiter
    /// with a higher priority moves the queued job forward. Subject to the queue limit. `false`:
    /// refused (`QueueFull` was delivered).
    fn enqueue_verify(
        &self,
        c: &mut Core,
        vk: VerifKey,
        prio: ResourcePriority,
        w: Waiter,
        out: &mut Deliveries,
    ) -> bool {
        if let Some(v) = c.verifs.get_mut(&vk) {
            v.waiters.push(w);
            if prio < v.priority {
                v.priority = prio;
                if !v.running
                    && let Some(q) = v.qkey
                {
                    let job = c.queue.remove(&q);
                    let seq = c.next_seq;
                    c.next_seq += 1;
                    let nq = (prio, seq);
                    if let Some(j) = job {
                        c.queue.insert(nq, j);
                    }
                    if let Some(v) = c.verifs.get_mut(&vk) {
                        v.qkey = Some(nq);
                    }
                }
            }
            return true;
        }
        if c.queue.len() >= self.cfg.max_queued && !self.make_room(c, out) {
            out.push((
                w.slot.clone(),
                RawOutcome {
                    result: Err(DecodeError::QueueFull),
                    from_cache: false,
                    at: Instant::now(),
                },
            ));
            return false;
        }
        let id = {
            c.next_flight += 1;
            c.next_flight
        };
        let seq = c.next_seq;
        c.next_seq += 1;
        let qk = (prio, seq);
        c.queue.insert(qk, Job::Verify(vk.0.clone(), vk.1, id));
        c.verifs.insert(
            vk,
            Verif {
                id,
                priority: prio,
                qkey: Some(qk),
                running: false,
                opt_slot: false,
                waiters: vec![w],
            },
        );
        c.meter.m.queue_depth = c.queue.len();
        c.meter.m.peak_queue_depth = c.meter.m.peak_queue_depth.max(c.queue.len());
        true
    }

    /// Makes room for the foreground when the queue is full: drops the lowest-priority queued job
    /// that has no subscriber.
    fn make_room(&self, c: &mut Core, out: &mut Deliveries) -> bool {
        let victim = c.queue.iter().rev().find_map(|(_, j)| match j {
            Job::Decode(k) => c
                .flights
                .get(k)
                .filter(|f| f.subs.is_empty() && f.priority.is_optional())
                .map(|_| k.clone()),
            Job::Verify(..) => None,
        });
        match victim {
            Some(k) => {
                self.remove_queued(c, &k, None, out);
                true
            }
            None => false,
        }
    }

    pub(crate) fn cancel_sub(&self, key: &FrameKey, sub_id: u64, slot: &Arc<TicketSlot>) {
        let mut d = Vec::new();
        {
            let mut c = self.lock();
            self.cancel_locked(&mut c, key, sub_id, &mut d);
        }
        if d.is_empty() {
            // The flight was not found (already completed, or there never was a subscription): only
            // resolve the slot.
            slot.resolve(RawOutcome {
                result: Err(DecodeError::Cancelled),
                from_cache: false,
                at: Instant::now(),
            });
        }
        deliver(d);
    }

    fn cancel_locked(&self, c: &mut Core, key: &FrameKey, sub_id: u64, out: &mut Deliveries) {
        // Is it a verification waiter?
        let vk: VerifKey = (key.path.clone(), key.revision);
        if let Some(v) = c.verifs.get_mut(&vk)
            && let Some(i) = v.waiters.iter().position(|w| w.id == sub_id)
        {
            let w = v.waiters.remove(i);
            out.push((
                w.slot,
                RawOutcome {
                    result: Err(DecodeError::Cancelled),
                    from_cache: false,
                    at: Instant::now(),
                },
            ));
            c.meter.m.cancelled_requests += 1;
            if v.waiters.is_empty()
                && !v.running
                && let Some(q) = v.qkey
            {
                c.queue.remove(&q);
                c.verifs.remove(&vk);
                c.meter.m.queue_depth = c.queue.len();
            }
            return;
        }
        let Some(f) = c.flights.get_mut(key) else {
            return;
        };
        let Some(i) = f.subs.iter().position(|s| s.id == sub_id) else {
            return;
        };
        let s = f.subs.remove(i);
        out.push((
            s.slot,
            RawOutcome {
                result: Err(DecodeError::Cancelled),
                from_cache: false,
                at: Instant::now(),
            },
        ));
        c.meter.m.cancelled_requests += 1;
        let f = c.flights.get_mut(key).expect("flight");
        if f.subs.is_empty() && f.owners.is_empty() {
            if f.running {
                // It is released at the source wait/pre-check points; a decode that has started
                // finishes and enters the cache.
                f.abandon.store(true, Ordering::Release);
            } else {
                let k = key.clone();
                self.remove_queued(c, &k, None, out);
            }
        }
    }

    /// Series change: advances the generation (old tickets become stale), cancels the current
    /// foreground subscriber of this viewport and resets the planner. Subscriptions of other
    /// viewports are not affected.
    pub(crate) fn switch_series(&self, vp: &Arc<ViewportShared>) {
        let mut d = Vec::new();
        {
            let mut c = self.lock();
            let _ = vp.next_generation();
            let old = vp.current.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((k, id)) = old {
                self.cancel_locked(&mut c, &k, id, &mut d);
            }
        }
        deliver(d);
        vp.planner.lock().unwrap_or_else(|e| e.into_inner()).reset();
    }

    // ---------------------------------------------------------------- prefetch
    pub(crate) fn prefetch(self: &Arc<Self>, vp: ViewportId, reqs: &[FrameRequest]) -> usize {
        self.sync(false);
        let mut submitted = 0;
        let mut notify = false;
        {
            let mut c = self.lock();
            for r in reqs {
                if c.shutdown || c.pressure == PressureLevel::Critical || !self.cfg.prefetch.enabled
                {
                    c.meter.m.prefetch_rejected += 1;
                    continue;
                }
                if c.cache.contains(&r.key) {
                    c.cache.add_series(&r.key, r.series);
                    continue;
                }
                if let Some(f) = c.flights.get_mut(&r.key) {
                    if !f.owners.contains(&vp) {
                        f.owners.push(vp);
                    }
                    if !f.series.contains(&r.series) {
                        f.series.push(r.series);
                    }
                    continue;
                }
                let est = r
                    .estimated_bytes
                    .unwrap_or(self.cfg.default_estimate)
                    .as_bytes();
                if c.queue.len() >= self.cfg.max_queued
                    || c.queued_optional_bytes.saturating_add(est)
                        > self.cfg.max_queued_optional_bytes.as_bytes()
                {
                    c.meter.m.prefetch_rejected += 1;
                    continue;
                }
                let fid = {
                    c.next_flight += 1;
                    c.next_flight
                };
                let seq = c.next_seq;
                c.next_seq += 1;
                let qk = (ResourcePriority::Prefetch, seq);
                c.queue.insert(qk, Job::Decode(r.key.clone()));
                c.queued_optional_bytes += est;
                c.flights.insert(
                    r.key.clone(),
                    Flight {
                        readmitted: false,
                        prio_cell: Arc::new(std::sync::atomic::AtomicU8::new(prio_code(
                            ResourcePriority::Prefetch,
                        ))),
                        id: fid,
                        series: vec![r.series],
                        priority: ResourcePriority::Prefetch,
                        qkey: Some(qk),
                        running: false,
                        subs: Vec::new(),
                        owners: vec![vp],
                        no_cache: false,
                        abandon: Arc::new(AtomicBool::new(false)),
                        origin_prefetch: true,
                        consumed: false,
                        est,
                        opt_slot: false,
                    },
                );
                c.meter.m.prefetch_submitted += 1;
                c.meter.m.queue_depth = c.queue.len();
                c.meter.m.peak_queue_depth = c.meter.m.peak_queue_depth.max(c.queue.len());
                submitted += 1;
                notify = true;
            }
        }
        if notify {
            self.cv.notify_all();
        }
        submitted
    }

    /// Releases the prefetches owned by this viewport that are not in `keep` (queued ones are
    /// dropped).
    pub(crate) fn cancel_prefetch_except(&self, vp: ViewportId, keep: &HashSet<FrameKey>) -> usize {
        let mut d = Vec::new();
        let mut n = 0;
        {
            let mut c = self.lock();
            let keys: Vec<FrameKey> = c
                .flights
                .iter()
                .filter(|(k, f)| f.owners.contains(&vp) && !keep.contains(*k))
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                let Some(f) = c.flights.get_mut(&k) else {
                    continue;
                };
                f.owners.retain(|o| *o != vp);
                if f.owners.is_empty() && f.subs.is_empty() {
                    if f.running {
                        f.abandon.store(true, Ordering::Release);
                    } else {
                        self.remove_queued(&mut c, &k, None, &mut d);
                        n += 1;
                    }
                }
            }
        }
        deliver(d);
        n
    }

    // ---------------------------------------------------------------- invalidation
    /// DETACHES a running flight from the registry: its subscribers get an error and the job's
    /// result is discarded; new requests open a new flight, and the old completion cannot delete
    /// the new flight (`detached`, matched by flight id).
    fn detach_flight(&self, c: &mut Core, key: &FrameKey, err: &DecodeError, out: &mut Deliveries) {
        let Some(mut f) = c.flights.remove(key) else {
            return;
        };
        f.abandon.store(true, Ordering::Release);
        for s in f.subs.drain(..) {
            out.push((
                s.slot,
                RawOutcome {
                    result: Err(err.clone()),
                    from_cache: false,
                    at: Instant::now(),
                },
            ));
        }
        c.detached.insert(f.id, f.opt_slot);
    }

    /// Ends the verification waiters (those that match the condition) with `err`; drops a queued
    /// job that becomes empty and moves a running one to `detached`.
    fn fail_verifs(
        &self,
        c: &mut Core,
        pred: impl Fn(&VerifKey, &Waiter) -> bool,
        err: &DecodeError,
        out: &mut Deliveries,
    ) {
        let keys: Vec<VerifKey> = c.verifs.keys().cloned().collect();
        for vk in keys {
            let Some(v) = c.verifs.get_mut(&vk) else {
                continue;
            };
            let mut keep = Vec::new();
            for w in v.waiters.drain(..) {
                if pred(&vk, &w) {
                    out.push((
                        w.slot,
                        RawOutcome {
                            result: Err(err.clone()),
                            from_cache: false,
                            at: Instant::now(),
                        },
                    ));
                } else {
                    keep.push(w);
                }
            }
            v.waiters = keep;
            if v.waiters.is_empty() {
                let v = c.verifs.remove(&vk).expect("verif");
                if let Some(q) = v.qkey {
                    c.queue.remove(&q);
                } else if v.running {
                    c.detached.insert(v.id, v.opt_slot);
                }
            }
        }
        c.meter.m.queue_depth = c.queue.len();
    }

    pub(crate) fn invalidate_source(&self, path: &Path) {
        self.indexes.forget(path);
        let mut evicted = Vec::new();
        let mut d = Vec::new();
        {
            let mut c = self.lock();
            c.epoch += 1;
            c.meter.m.source_invalidations += 1;
            *c.src_gen.entry(Arc::from(path)).or_insert(0) += 1;
            c.verified.retain(|(p, _), _| &**p != path);
            c.cache.remove_where(|k| &*k.path == path, &mut evicted);
            let keys: Vec<(FrameKey, bool)> = c
                .flights
                .iter()
                .filter(|(k, _)| &*k.path == path)
                .map(|(k, f)| (k.clone(), f.running))
                .collect();
            for (k, running) in keys {
                if running {
                    self.detach_flight(&mut c, &k, &DecodeError::Invalidated, &mut d);
                } else {
                    self.remove_queued(&mut c, &k, Some(DecodeError::Invalidated), &mut d);
                }
            }
            self.fail_verifs(
                &mut c,
                |vk, _| &*vk.0 == path,
                &DecodeError::Invalidated,
                &mut d,
            );
            Self::account_evicted(&mut c, &evicted);
        }
        deliver(d);
        drop(evicted);
    }

    /// Releases the series: a frame that is also used by another series is NOT dropped. Only this
    /// series' subscriptions get `Invalidated`; if another series also wants the flight, the flight
    /// continues.
    pub(crate) fn invalidate_series(&self, tag: SeriesTag) {
        let mut evicted = Vec::new();
        let mut d = Vec::new();
        {
            let mut c = self.lock();
            c.epoch += 1;
            c.meter.m.source_invalidations += 1;
            c.cache.remove_series(tag, &mut evicted);
            let keys: Vec<FrameKey> = c
                .flights
                .iter()
                .filter(|(_, f)| f.series.contains(&tag))
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                let Some(f) = c.flights.get_mut(&k) else {
                    continue;
                };
                let mut keep = Vec::new();
                for s in f.subs.drain(..) {
                    if s.series == tag {
                        d.push((
                            s.slot,
                            RawOutcome {
                                result: Err(DecodeError::Invalidated),
                                from_cache: false,
                                at: Instant::now(),
                            },
                        ));
                    } else {
                        keep.push(s);
                    }
                }
                f.subs = keep;
                f.series.retain(|s| *s != tag);
                if f.series.is_empty() {
                    if f.running {
                        self.detach_flight(&mut c, &k, &DecodeError::Invalidated, &mut d);
                    } else {
                        self.remove_queued(&mut c, &k, Some(DecodeError::Invalidated), &mut d);
                    }
                }
            }
            self.fail_verifs(
                &mut c,
                |_, w| w.series == tag,
                &DecodeError::Invalidated,
                &mut d,
            );
            Self::account_evicted(&mut c, &evicted);
        }
        deliver(d);
        drop(evicted);
    }

    /// Empties the cache. Running jobs give their result to subscribers but do NOT write to the
    /// cache under the old epoch; queued SPECULATIVE jobs (without subscribers) are dropped (so
    /// that they do not refill the emptied cache by themselves); queued requested jobs continue and
    /// enter the cache normally in the new epoch.
    pub(crate) fn clear_cache(&self) {
        self.indexes.clear();
        let mut evicted = Vec::new();
        let mut d = Vec::new();
        {
            let mut c = self.lock();
            c.epoch += 1;
            c.cache.clear(&mut evicted);
            for f in c.flights.values_mut().filter(|f| f.running) {
                f.no_cache = true;
            }
            let spec: Vec<FrameKey> = c
                .flights
                .iter()
                .filter(|(_, f)| !f.running && f.subs.is_empty())
                .map(|(k, _)| k.clone())
                .collect();
            for k in spec {
                self.remove_queued(&mut c, &k, None, &mut d);
            }
            c.verified.clear();
            Self::account_evicted(&mut c, &evicted);
        }
        deliver(d);
        drop(evicted);
    }

    // ---------------------------------------------------------------- worker
    fn next_job(&self) -> Option<Picked> {
        let mut c = self.lock();
        loop {
            let max_opt = self.cfg.max_optional_workers;
            let pick = c
                .queue
                .iter()
                .find(|((p, _), _)| p.is_foreground() || c.running_optional < max_opt)
                .map(|(k, _)| *k);
            if let Some(qk) = pick {
                let job = c.queue.remove(&qk).expect("queued");
                c.meter.m.queue_depth = c.queue.len();
                let opt = qk.0.is_optional();
                match job {
                    Job::Decode(k) => {
                        let Some(f) = c.flights.get_mut(&k) else {
                            continue;
                        };
                        f.running = true;
                        f.qkey = None;
                        f.opt_slot = opt;
                        let (est, fid, abandon, prio_cell) =
                            (f.est, f.id, f.abandon.clone(), f.prio_cell.clone());
                        if opt {
                            c.queued_optional_bytes = c.queued_optional_bytes.saturating_sub(est);
                            c.running_optional += 1;
                        }
                        return Some(Picked::Decode {
                            key: k,
                            fid,
                            abandon,
                            prio_cell,
                        });
                    }
                    Job::Verify(path, rev, id) => {
                        let vk: VerifKey = (path.clone(), rev);
                        let Some(v) = c.verifs.get_mut(&vk).filter(|v| v.id == id) else {
                            continue;
                        };
                        v.running = true;
                        v.qkey = None;
                        v.opt_slot = opt;
                        if opt {
                            c.running_optional += 1;
                        }
                        return Some(Picked::Verify(path, rev, id));
                    }
                }
            }
            if c.shutdown && c.queue.is_empty() {
                return None;
            }
            c = self.cv.wait(c).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn worker_loop(self: &Arc<Self>) {
        let reader = lean_dicom::DicomReader::new(self.cfg.read_limits);
        while let Some(job) = self.next_job() {
            match job {
                Picked::Decode {
                    key,
                    fid,
                    abandon,
                    prio_cell,
                } => self.run_decode(&reader, key, fid, &abandon, &prio_cell),
                Picked::Verify(path, rev, id) => self.run_verify(path, rev, id),
            }
        }
    }

    /// Source verification (worker). The result is applied only to its own (path, revision, id)
    /// record: it does not touch the entries or verification records of other revisions; the result
    /// of a verification detached during an invalidation is discarded.
    fn run_verify(&self, path: Arc<Path>, rev: SourceRevision, id: u64) {
        if let Some(h) = &self.cfg.hooks.before_verify {
            h(&path);
        }
        let probed = SourceRevision::probe(&path);
        let ok = probed.as_ref().is_ok_and(|now| rev.matches(now));
        let mut d: Deliveries = Vec::new();
        let mut evicted = Vec::new();
        {
            let mut c = self.lock();
            let vk: VerifKey = (path.clone(), rev);
            let live = c.verifs.get(&vk).is_some_and(|v| v.id == id);
            if !live {
                if let Some(opt) = c.detached.remove(&id)
                    && opt
                {
                    c.running_optional = c.running_optional.saturating_sub(1);
                }
                c.meter.m.revalidations += 1;
                return;
            }
            let v = c.verifs.remove(&vk).expect("verif");
            if v.opt_slot {
                c.running_optional = c.running_optional.saturating_sub(1);
            }
            let now = Instant::now();
            if ok {
                if c.verified.len() > c.cache.len() * 4 + 1024 {
                    c.verified.clear();
                }
                c.verified.insert(vk, now);
                for w in v.waiters {
                    c.meter.ready_all.record(now - w.submitted);
                    d.push((
                        w.slot,
                        RawOutcome {
                            result: check_expected(w.expected.as_ref(), w.frame),
                            from_cache: true,
                            at: now,
                        },
                    ));
                }
            } else {
                // Only the entries of this revision are dropped; the new revision (B) is not
                // affected.
                c.cache
                    .remove_where(|k| k.path == path && k.revision == rev, &mut evicted);
                c.verified.remove(&vk);
                c.meter.m.source_invalidations += 1;
                let err = match &probed {
                    Err(p) => DecodeError::Source(*p),
                    Ok(_) => DecodeError::Source(SourceProblem::Changed),
                };
                for w in v.waiters {
                    d.push((
                        w.slot,
                        RawOutcome {
                            result: Err(err.clone()),
                            from_cache: false,
                            at: now,
                        },
                    ));
                }
            }
            c.meter.m.revalidations += 1;
            Self::account_evicted(&mut c, &evicted);
        }
        deliver(d);
        drop(evicted);
    }

    fn run_decode(
        &self,
        reader: &lean_dicom::DicomReader,
        key: FrameKey,
        fid: u64,
        abandon: &Arc<AtomicBool>,
        prio_cell: &std::sync::atomic::AtomicU8,
    ) {
        let started = Instant::now();
        let out = crate::worker::decode(self, reader, &key, prio_cell, abandon);
        if let Some(h) = &self.cfg.hooks.before_complete {
            h(&key.path);
        }
        // Read when the decode ends: a job promoted on the way was awaited by somebody.
        let awaited = prio_from_code(prio_cell.load(Ordering::Acquire)).is_foreground();
        self.complete(key, fid, out, started.elapsed(), awaited);
    }

    fn complete(
        &self,
        key: FrameKey,
        fid: u64,
        out: crate::worker::Decoded,
        took: Duration,
        awaited: bool,
    ) {
        let mut d: Deliveries = Vec::new();
        let mut evicted = Vec::new();
        let mut notify = false;
        {
            let mut c = self.lock();
            c.meter.m.bytes_read += out.bytes_read;
            if out.physical {
                c.meter.m.physical_decodes += 1;
                c.meter.m.background_decodes += u64::from(!awaited);
                c.meter.note_decode(took);
            }
            // A detached (invalidated) job: the result is discarded and the new flight is not
            // touched.
            if c.flights.get(&key).is_none_or(|f| f.id != fid) {
                if let Some(opt) = c.detached.remove(&fid)
                    && opt
                {
                    c.running_optional = c.running_optional.saturating_sub(1);
                }
                drop(c);
                drop(out);
                self.sync(false);
                return;
            }
            let mut f = c.flights.remove(&key).expect("flight");
            if f.opt_slot {
                c.running_optional = c.running_optional.saturating_sub(1);
                f.opt_slot = false;
            }
            let now = Instant::now();
            let result = out.result;
            // A job that ends with the "release" mark when a new subscriber has arrived is queued
            // again (the subscriber is not lost). A refused admission of a speculative job does not
            // lose a foreground subscriber that joined between the refusal and the delivery: only
            // for a retryable resource refusal and only once (not for
            // corrupt/unsupported/cancelled/shutdown).
            let readmit = matches!(&result, Err(DecodeError::Resource(e)) if e.is_retriable())
                && f.priority.is_foreground()
                && !f.readmitted;
            if (matches!(result, Err(DecodeError::Cancelled)) || readmit)
                && !f.subs.is_empty()
                && !c.shutdown
            {
                if readmit {
                    f.readmitted = true;
                    c.meter.m.foreground_readmissions += 1;
                }
                f.running = false;
                f.abandon = Arc::new(AtomicBool::new(false));
                let seq = c.next_seq;
                c.next_seq += 1;
                let qk = (f.priority, seq);
                f.qkey = Some(qk);
                if f.priority.is_optional() {
                    c.queued_optional_bytes += f.est;
                }
                c.queue.insert(qk, Job::Decode(key.clone()));
                c.flights.insert(key, f);
                notify = true;
            } else {
                let unconsumed_prefetch = f.origin_prefetch && !f.consumed;
                match &result {
                    Ok(frame) => {
                        c.meter.last_payload = frame.payload_bytes().as_bytes();
                        if f.origin_prefetch {
                            c.meter.m.prefetch_completed += 1;
                        }
                        let cacheable = !f.no_cache && !c.shutdown && c.cache.capacity() > 0;
                        let origin = if unconsumed_prefetch {
                            Origin::Prefetch
                        } else {
                            Origin::Demand
                        };
                        let cached = cacheable
                            && matches!(
                                c.cache.insert(
                                    key.clone(),
                                    frame.clone(),
                                    &f.series,
                                    origin,
                                    Instant::now(),
                                    &mut evicted
                                ),
                                Insert::Cached
                            );
                        if !cached {
                            c.meter.m.uncached_deliveries += 1;
                            if unconsumed_prefetch {
                                c.meter.m.prefetch_wasted += 1;
                            }
                        }
                    }
                    Err(e) => {
                        match e {
                            DecodeError::Resource(_) => {
                                c.meter.m.resource_rejections += 1;
                                if f.origin_prefetch {
                                    c.meter.m.prefetch_rejected += 1;
                                }
                            }
                            DecodeError::Cancelled
                            | DecodeError::Invalidated
                            | DecodeError::Shutdown => {}
                            DecodeError::Rle(d) => {
                                c.meter.m.failures += 1;
                                c.meter.m.rle_rejected[*d as usize] += 1;
                            }
                            DecodeError::Jpeg(_) => {
                                c.meter.m.failures += 1;
                                c.meter.m.jpeg_rejected += 1;
                            }
                            _ => c.meter.m.failures += 1,
                        }
                        if unconsumed_prefetch && !matches!(e, DecodeError::Resource(_)) {
                            c.meter.m.prefetch_wasted += 1;
                        }
                    }
                }
                for s in f.subs.drain(..) {
                    c.meter.ready_all.record(now - s.submitted);
                    c.meter.ready_miss.record(now - s.submitted);
                    // Every subscriber is checked against its own expectation; one subscriber's
                    // refusal does not affect another.
                    let per_sub = match &result {
                        Ok(frame) => check_expected(s.expected.as_ref(), frame.clone()),
                        Err(e) => Err(e.clone()),
                    };
                    d.push((
                        s.slot,
                        RawOutcome {
                            result: per_sub,
                            from_cache: false,
                            at: now,
                        },
                    ));
                }
                Self::account_evicted(&mut c, &evicted);
            }
        }
        if notify {
            self.cv.notify_one();
        }
        deliver(d);
        drop(evicted);
        self.sync(false);
    }

    // ---------------------------------------------------------------- shutdown
    pub(crate) fn begin_shutdown(&self) {
        let mut d = Vec::new();
        {
            let mut c = self.lock();
            if c.shutdown {
                return;
            }
            c.shutdown = true;
            let keys: Vec<FrameKey> = c
                .flights
                .iter()
                .filter(|(_, f)| !f.running)
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                self.remove_queued(&mut c, &k, Some(DecodeError::Shutdown), &mut d);
            }
            self.fail_verifs(&mut c, |_, _| true, &DecodeError::Shutdown, &mut d);
            c.queue.clear();
            for f in c.flights.values() {
                f.abandon.store(true, Ordering::Release);
            }
        }
        deliver(d);
        self.cv.notify_all();
    }
}

pub struct Engine {
    pub(crate) inner: Arc<Inner>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

/// The engine as seen from outside (cache + accounting).
#[derive(Debug, Clone, Copy)]
pub struct EngineSnapshot {
    pub cache: CacheSnapshot,
    /// Total payload reserved in the manager's `DecodedFrame` class.
    pub decoded_class_reserved: ByteCount,
    /// `decoded_class_reserved − cache payload`: payload held by owners outside the cache
    /// (viewer/MPR/MIP) or being decoded. Physical allocation, cache ownership and outside
    /// ownership are separate concepts.
    pub outside_cache_bytes: ByteCount,
    pub epoch: u64,
    pub pressure: PressureLevel,
    pub queue_depth: usize,
    pub inflight: usize,
}

impl Engine {
    pub fn new(cfg: DecodeConfig, manager: Arc<ResourceManager>) -> Result<Self, DecodeError> {
        let eff = manager.effective_limits();
        let cap = cfg.cache.max_bytes.min(eff.cache_target);
        let core = Core {
            cache: PixelCache::new(cap, cfg.cache.protected_percent),
            flights: HashMap::new(),
            queue: BTreeMap::new(),
            queued_optional_bytes: 0,
            running_optional: 0,
            verifs: HashMap::new(),
            detached: HashMap::new(),
            verified: HashMap::new(),
            src_gen: HashMap::new(),
            next_seq: 0,
            next_flight: 0,
            next_sub: 0,
            epoch: 0,
            shutdown: false,
            meter: Meter::default(),
            pressure: eff.pressure,
            budget_headroom: u64::MAX,
        };
        let workers_n = cfg.workers.max(1);
        let reclaim_owner = manager.register_reclaim_owner();
        let inner = Arc::new(Inner {
            reclaim_owner,
            reclaim_gate: Mutex::new(()),
            core: Mutex::new(core),
            cv: Condvar::new(),
            manager,
            cfg,
            stale_rejected: AtomicU64::new(0),
            viewports: Mutex::new(HashMap::new()),
            start: Instant::now(),
            last_sync_ns: AtomicU64::new(0),
            indexes: Default::default(),
        });
        let mut handles = Vec::new();
        for i in 0..workers_n {
            let w = inner.clone();
            match std::thread::Builder::new()
                .name(format!("lean-decode-{i}"))
                .spawn(move || w.worker_loop())
            {
                Ok(h) => handles.push(h),
                Err(_) => {
                    inner.begin_shutdown();
                    for h in handles {
                        let _ = h.join();
                    }
                    return Err(DecodeError::Unsupported("worker thread spawn failed"));
                }
            }
        }
        Ok(Self {
            inner,
            workers: Mutex::new(handles),
        })
    }

    /// ONE live state per id: all handles opened in this engine with the same `ViewportId` share
    /// the generation counter, the planner and the current request. When no handle or ticket
    /// remains, the id can be used again and a new state is opened (old tickets keep their own
    /// state anyway).
    pub fn viewport(&self, id: ViewportId) -> Viewport {
        let mut reg = self
            .inner
            .viewports
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reg.retain(|_, w| w.strong_count() > 0);
        let shared = match reg.get(&id).and_then(Weak::upgrade) {
            Some(s) => s,
            None => {
                let s = Arc::new(ViewportShared::new(
                    id,
                    PrefetchPlanner::new(self.inner.cfg.prefetch.clone()),
                ));
                reg.insert(id, Arc::downgrade(&s));
                s
            }
        };
        Viewport {
            shared,
            inner: self.inner.clone(),
        }
    }

    /// A fast, non-blocking cache lookup without I/O (safe for the UI thread). It is NOT VERIFIED
    /// that the source is still the same: only for sources verified earlier or for preview use.
    pub fn lookup_unverified(&self, key: &FrameKey) -> Option<FrameHandle> {
        let mut c = self.inner.lock();
        let hit = c.cache.get(key)?;
        if hit.first_use_of_prefetch {
            c.meter.m.prefetch_useful += 1;
        }
        Some(hit.frame)
    }

    pub fn invalidate_source(&self, path: &Path) {
        self.inner.invalidate_source(path);
    }
    pub fn invalidate_series(&self, tag: SeriesTag) {
        self.inner.invalidate_series(tag);
    }
    pub fn clear_cache(&self) {
        self.inner.clear_cache();
    }
    /// Returns at most `need` bytes from the cache (see `Inner::reclaim_bytes`). Used as the
    /// "controlled reclaim" hook of large outside reservation owners such as the volume builder.
    pub fn reclaim_bytes(&self, need: ByteCount) -> ByteCount {
        self.inner.reclaim_bytes(need)
    }
    /// The form of `reclaim_bytes` that does not keep the engine alive: it is given to a large
    /// reservation owner on another thread. Returns 0 after the engine has shut down.
    pub fn reclaimer(&self) -> impl Fn(ByteCount) -> ByteCount + Send + Sync + 'static {
        let inner = Arc::downgrade(&self.inner);
        move |need| {
            inner
                .upgrade()
                .map_or(ByteCount::new(0), |i| i.reclaim_bytes(need))
        }
    }
    /// Synchronize with the manager's pressure/cache target now (normally automatic at intervals).
    pub fn sync_with_manager(&self) {
        self.inner.sync(true);
    }

    pub fn metrics(&self) -> DecodeMetrics {
        let mut m = {
            let c = self.inner.lock();
            c.meter.snapshot(c.queue.len())
        };
        m.stale_results_rejected = self.inner.stale_rejected.load(Ordering::Relaxed);
        m
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let decoded = self.inner.manager.snapshot().by_class[ResourceClass::DecodedFrame.index()];
        let c = self.inner.lock();
        let cache = c.cache.snapshot();
        EngineSnapshot {
            cache,
            decoded_class_reserved: decoded,
            outside_cache_bytes: decoded.saturating_sub(ByteCount::new(cache.payload_bytes)),
            epoch: c.epoch,
            pressure: c.pressure,
            queue_depth: c.queue.len(),
            inflight: c.flights.len() + c.verifs.len() + c.detached.len(),
        }
    }

    /// Completes or cancels the waiters, shuts down the workers and releases the cache. The shared
    /// `ResourceManager` is NOT shut down. May be called again.
    pub fn shutdown(&self) {
        self.inner.begin_shutdown();
        let hs: Vec<_> =
            std::mem::take(&mut *self.workers.lock().unwrap_or_else(|e| e.into_inner()));
        for h in hs {
            let _ = h.join();
        }
        let mut evicted = Vec::new();
        {
            let mut c = self.inner.lock();
            c.cache.clear(&mut evicted);
            debug_assert!(
                c.flights.is_empty() && c.verifs.is_empty() && c.detached.is_empty(),
                "the flight registry must be empty"
            );
        }
        drop(evicted);
        self.inner.indexes.clear();
        self.inner
            .manager
            .remove_reclaim_owner(self.inner.reclaim_owner);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The request and navigation handle of a viewport. It cannot be cloned cheaply; get it with
/// `Engine::viewport`.
pub struct Viewport {
    pub(crate) shared: Arc<ViewportShared>,
    pub(crate) inner: Arc<Inner>,
}

/// Result of `Viewport::check_presentable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presentable {
    Yes,
    /// The viewport made a new request or changed the series after this request.
    StaleGeneration,
    /// The source revision of the frame differs from what the caller expected.
    RevisionMismatch,
    /// The source was invalidated after the request.
    SourceInvalidated,
    /// The result is an error.
    Failed,
}

#[derive(Debug, Clone)]
pub struct PrefetchReport {
    pub plan: PrefetchPlan,
    pub submitted: usize,
    pub cancelled: usize,
}

impl Viewport {
    pub fn id(&self) -> ViewportId {
        self.shared.id
    }

    /// The main request. It is fast and does not block: if the frame is in the cache, the ticket is
    /// ready at once.
    pub fn request(&self, req: FrameRequest, priority: ResourcePriority) -> DecodeTicket {
        self.inner.request(&self.shared, req, priority, true)
    }

    /// The unverified fast path: a cache hit is ready at once WITHOUT CHECKING the freshness of the
    /// source. Only for sources verified earlier or for previews; the default `request` verifies
    /// strictly.
    pub fn request_unverified(
        &self,
        req: FrameRequest,
        priority: ResourcePriority,
    ) -> DecodeTicket {
        self.inner.request(&self.shared, req, priority, false)
    }

    /// Raw preview access: gives the frame at once if it is in the cache (no I/O). The freshness of
    /// the source is NOT VERIFIED and there is NO `ExpectedIdentity` check (it takes no
    /// expectation); use `request` for presentation. A preview caller compares with
    /// `DecodedFrame::identity` itself if needed.
    pub fn lookup_unverified(&self, key: &FrameKey) -> Option<FrameHandle> {
        let mut c = self.inner.lock();
        let hit = c.cache.get(key)?;
        if hit.first_use_of_prefetch {
            c.meter.m.prefetch_useful += 1;
        }
        Some(hit.frame)
    }

    pub fn latest_generation(&self) -> RequestGeneration {
        self.shared.latest()
    }

    pub fn prefetch(&self, reqs: &[FrameRequest]) -> usize {
        self.inner.prefetch(self.shared.id, reqs)
    }

    pub fn cancel_prefetch_except(&self, keep: &HashSet<FrameKey>) -> usize {
        self.inner.cancel_prefetch_except(self.shared.id, keep)
    }

    /// The series changed: the speculative jobs of this viewport are released and the planner is
    /// reset. Frames held by outside owners are not invalidated.
    pub fn switch_series(&self) {
        self.inner.switch_series(&self.shared);
        self.inner
            .cancel_prefetch_except(self.shared.id, &HashSet::new());
        self.shared
            .planner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset();
    }

    /// The ONE currency check the display stage uses. No I/O. The request generation and the source
    /// revision are checked separately; `expected` is the revision the caller (index/presentation
    /// model) expects.
    pub fn check_presentable(&self, o: &DecodeOutcome, expected: &SourceRevision) -> Presentable {
        if o.viewport != self.shared.id || !self.shared.is_current(o.stamp) {
            return Presentable::StaleGeneration;
        }
        let Ok(frame) = &o.result else {
            return Presentable::Failed;
        };
        if frame.key.revision != *expected {
            return Presentable::RevisionMismatch;
        }
        let c = self.inner.lock();
        if c.src_gen.get(&*frame.key.path).copied().unwrap_or(0) != o.src_gen {
            return Presentable::SourceInvalidated;
        }
        Presentable::Yes
    }

    /// Processes a navigation sample: plans, releases prefetches that are no longer needed and adds
    /// new ones. `resolve(position)`: position → request (the file/revision of the position belongs
    /// to the caller).
    pub fn navigate(
        &self,
        sample: NavigationSample,
        order: &NavigationOrder,
        resolve: &dyn Fn(usize) -> Option<FrameRequest>,
    ) -> PrefetchReport {
        self.inner.sync(false);
        let ctx = {
            let c = self.inner.lock();
            let avg = if c.meter.last_payload > 0 {
                c.meter.last_payload
            } else {
                self.inner.cfg.default_estimate.as_bytes()
            }
            .max(1);
            // Free room + the probation bytes a prefetch may evict (so that planning continues with
            // a full cache too).
            let free_cache = c
                .cache
                .capacity()
                .saturating_sub(c.cache.bytes())
                .saturating_add(c.cache.probation_bytes());
            PrefetchContext {
                decode_latency: c.meter.decode_ema_s.map(Duration::from_secs_f64),
                pressure: c.pressure,
                cache_free_frames: usize::try_from(free_cache / avg).unwrap_or(usize::MAX),
                budget_free_frames: usize::try_from(c.budget_headroom / avg).unwrap_or(usize::MAX),
                queue_depth: c.queue.len(),
                queue_capacity: self.inner.cfg.max_queued,
            }
        };
        let plan = self
            .shared
            .planner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .observe(sample, order, &ctx);
        let reqs: Vec<FrameRequest> = plan.targets.iter().filter_map(|&p| resolve(p)).collect();
        let keep: HashSet<FrameKey> = reqs.iter().map(|r| r.key.clone()).collect();
        let cancelled = self.inner.cancel_prefetch_except(self.shared.id, &keep);
        let submitted = self.inner.prefetch(self.shared.id, &reqs);
        PrefetchReport {
            plan,
            submitted,
            cancelled,
        }
    }
}
