//! `ResourceManager`: transactional admission under a single lock. All checks (global, class, job
//! count, priority share) are done in the same critical section; a rejected request changes no
//! counter. Because several budgets are taken in one request (`try_reserve_many`), lock-order
//! deadlocks do not occur.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::bytes::ByteCount;
use crate::error::{AdmissionError, ProviderError};
use crate::limits::ResourceLimits;
use crate::metrics::ResourceMetrics;
use crate::policy::{
    EffectiveResourceLimits, OwnUsage, ResourcePolicy, derive, fallback_limits, hard_limit_for,
};
use crate::pressure::{PressureController, PressureLevel, PressureUpdate};
use crate::priority::{ResourceClass, ResourcePriority};
use crate::provider::{MemoryProvider, MemorySnapshot};
use crate::request::ResourceRequest;
use crate::reservation::Reservation;
use crate::snapshot::ResourceSnapshot;

/// Waiters notice cancellation/timeout/limit changes at the latest within this interval.
const WAIT_SLICE: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Default)]
struct Usage {
    used: u64,
    class_used: [u64; ResourceClass::COUNT],
    class_jobs: [u32; ResourceClass::COUNT],
    jobs: u32,
    reservations: u32,
    fg_bytes: u64,
    opt_bytes: u64,
    allocated: u64,
    reclaimable: u64,
}

struct State {
    limits: ResourceLimits,
    effective: EffectiveResourceLimits,
    usage: Usage,
    /// Pending foreground requests: (priority, order). The smallest key is at the front.
    waiters: Vec<(ResourcePriority, u64)>,
    next_seq: u64,
    shutdown: bool,
    metrics: ResourceMetrics,
    controller: PressureController,
    provider: Option<Arc<dyn MemoryProvider>>,
    fail_allocations: u32,
    /// Reclaimable byte contribution per engine (owner); the total is `usage.reclaimable`.
    reclaim_owners: std::collections::HashMap<u64, u64>,
    next_owner: u64,
}

pub struct ResourceManager {
    state: Mutex<State>,
    cv: Condvar,
}

impl std::fmt::Debug for ResourceManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.lock();
        write!(
            f,
            "ResourceManager {{ reserved: {} B, hard: {} }}",
            s.usage.used, s.limits.hard_limit
        )
    }
}

fn check(
    limits: &ResourceLimits,
    eff: &EffectiveResourceLimits,
    u: &Usage,
    waiting_foreground: bool,
    req: &ResourceRequest,
) -> Result<(), AdmissionError> {
    let bytes = req.bytes.as_bytes();
    let total = u
        .used
        .checked_add(bytes)
        .ok_or(AdmissionError::ArithmeticOverflow)?;
    let ci = req.class.index();
    let class_total = u.class_used[ci]
        .checked_add(bytes)
        .ok_or(AdmissionError::ArithmeticOverflow)?;
    let hard = limits.hard_limit;
    // Requests that could never fit do not enter the wait.
    if req.bytes > hard {
        return Err(AdmissionError::RequestTooLarge {
            requested: req.bytes,
            limit: hard,
        });
    }
    if let Some(cl) = limits.class_limits[ci]
        && req.bytes > cl
    {
        return Err(AdmissionError::RequestTooLarge {
            requested: req.bytes,
            limit: cl,
        });
    }
    if req.priority.is_optional() {
        if bytes > 0 && (waiting_foreground || total > eff.background_allowance.as_bytes()) {
            return Err(AdmissionError::BackgroundRestricted);
        }
        if total > hard.as_bytes() {
            return Err(AdmissionError::GlobalLimitReached);
        }
    } else {
        let ceiling = if req.priority == ResourcePriority::Visible {
            eff.soft_target.min(hard)
        } else {
            hard
        };
        if total > ceiling.as_bytes() {
            return Err(AdmissionError::GlobalLimitReached);
        }
    }
    if let Some(cl) = limits.class_limits[ci]
        && class_total > cl.as_bytes()
    {
        return Err(AdmissionError::ClassLimitReached { class: req.class });
    }
    if req.counts_as_job {
        if limits.max_active_jobs.is_some_and(|m| u.jobs >= m) {
            return Err(AdmissionError::JobLimitReached);
        }
        if limits.class_max_jobs[ci].is_some_and(|m| u.class_jobs[ci] >= m) {
            return Err(AdmissionError::JobLimitReached);
        }
    }
    Ok(())
}

/// Whether the group fits even in an empty manager, regardless of temporary occupancy. Total bytes
/// (hard limit), class total and job count are checked with checked arithmetic. The soft target is
/// variable and is NOT used here; only permanent hard/class/job limits cause a permanent refusal.
/// `shortfall` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortfall {
    /// Fits now.
    Fits,
    /// If at least this many bytes (from the caller's class) are freed, it may fit.
    Reclaim(u64),
    /// Releasing its own class does not help (permanent, other class, job count, optional,
    /// shutdown).
    Unreclaimable,
}

fn check_group_feasible(
    limits: &ResourceLimits,
    reqs: &[ResourceRequest],
) -> Result<(), AdmissionError> {
    let mut total: u64 = 0;
    let mut class_total = [0u64; ResourceClass::COUNT];
    let mut jobs: u32 = 0;
    let mut class_jobs = [0u32; ResourceClass::COUNT];
    for r in reqs {
        let b = r.bytes.as_bytes();
        let ci = r.class.index();
        // If the single request does not fit anyway, the older, clearer error is kept.
        if r.bytes > limits.hard_limit {
            return Err(AdmissionError::RequestTooLarge {
                requested: r.bytes,
                limit: limits.hard_limit,
            });
        }
        if let Some(cl) = limits.class_limits[ci]
            && r.bytes > cl
        {
            return Err(AdmissionError::RequestTooLarge {
                requested: r.bytes,
                limit: cl,
            });
        }
        total = total
            .checked_add(b)
            .ok_or(AdmissionError::ArithmeticOverflow)?;
        class_total[ci] = class_total[ci]
            .checked_add(b)
            .ok_or(AdmissionError::ArithmeticOverflow)?;
        if r.counts_as_job {
            jobs = jobs
                .checked_add(1)
                .ok_or(AdmissionError::ArithmeticOverflow)?;
            class_jobs[ci] += 1;
        }
    }
    if total > limits.hard_limit.as_bytes() {
        return Err(AdmissionError::GroupNeverFits);
    }
    for ci in 0..ResourceClass::COUNT {
        if limits.class_limits[ci].is_some_and(|cl| class_total[ci] > cl.as_bytes()) {
            return Err(AdmissionError::GroupNeverFits);
        }
        if limits.class_max_jobs[ci].is_some_and(|m| class_jobs[ci] > m) {
            return Err(AdmissionError::GroupNeverFits);
        }
    }
    if limits.max_active_jobs.is_some_and(|m| jobs > m) {
        return Err(AdmissionError::GroupNeverFits);
    }
    Ok(())
}

fn apply(u: &mut Usage, req: &ResourceRequest) {
    let b = req.bytes.as_bytes();
    u.used += b; // `check` excluded overflow
    u.class_used[req.class.index()] += b;
    u.reservations += 1;
    if req.priority.is_foreground() {
        u.fg_bytes += b;
    } else {
        u.opt_bytes += b;
    }
    if req.counts_as_job {
        u.jobs += 1;
        u.class_jobs[req.class.index()] += 1;
    }
}

fn unapply(u: &mut Usage, req: &ResourceRequest) {
    let b = req.bytes.as_bytes();
    debug_assert!(
        u.used >= b && u.reservations > 0,
        "reservation accounting underflow"
    );
    u.used = u.used.saturating_sub(b);
    let c = &mut u.class_used[req.class.index()];
    *c = c.saturating_sub(b);
    u.reservations = u.reservations.saturating_sub(1);
    let g = if req.priority.is_foreground() {
        &mut u.fg_bytes
    } else {
        &mut u.opt_bytes
    };
    *g = g.saturating_sub(b);
    if req.counts_as_job {
        u.jobs = u.jobs.saturating_sub(1);
        let j = &mut u.class_jobs[req.class.index()];
        *j = j.saturating_sub(1);
    }
}

impl ResourceManager {
    /// Simple setup: default policy, no provider, soft target = hard limit.
    pub fn new(limits: ResourceLimits) -> Arc<Self> {
        Self::with_policy(limits, ResourcePolicy::default(), None)
    }

    pub fn with_policy(
        limits: ResourceLimits,
        policy: ResourcePolicy,
        provider: Option<Arc<dyn MemoryProvider>>,
    ) -> Arc<Self> {
        let hard = limits.hard_limit;
        let effective = derive(&policy, PressureLevel::Normal, hard, hard, hard, false);
        Arc::new(Self {
            state: Mutex::new(State {
                limits,
                effective,
                usage: Usage::default(),
                waiters: Vec::new(),
                next_seq: 0,
                shutdown: false,
                metrics: ResourceMetrics::default(),
                controller: PressureController::new(policy),
                provider,
                fail_allocations: 0,
                reclaim_owners: std::collections::HashMap::new(),
                next_owner: 0,
            }),
            cv: Condvar::new(),
        })
    }

    /// The hard limit is derived from the first measurement (total RAM); if there is no provider, a
    /// fallback constant is used.
    pub fn from_provider(policy: ResourcePolicy, provider: Arc<dyn MemoryProvider>) -> Arc<Self> {
        let hard = match provider.sample() {
            Ok(s) if s.validate().is_ok() => hard_limit_for(s.total_physical, &policy),
            _ => policy.fallback_hard,
        };
        Self::with_policy(ResourceLimits::new(hard), policy, Some(provider))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note_peaks(s: &mut State) {
        let u = s.usage;
        let m = &mut s.metrics;
        m.peak_reserved = m.peak_reserved.max(ByteCount::new(u.used));
        for i in 0..ResourceClass::COUNT {
            m.peak_by_class[i] = m.peak_by_class[i].max(ByteCount::new(u.class_used[i]));
        }
        m.peak_active_jobs = m.peak_active_jobs.max(u.jobs);
        m.peak_reservations = m.peak_reservations.max(u.reservations);
    }

    fn reject(s: &mut State, e: AdmissionError) -> AdmissionError {
        s.metrics.reject(e.reason());
        e
    }

    fn grant(self: &Arc<Self>, s: &mut State, req: ResourceRequest) -> Reservation {
        apply(&mut s.usage, &req);
        s.metrics.granted = s.metrics.granted.saturating_add(1);
        Self::note_peaks(s);
        Reservation::new(Arc::clone(self), req)
    }

    /// Does not block. Does not wait even in the foreground; if a higher-priority request is
    /// waiting for priority/FIFO, it turns the request away.
    pub fn try_reserve(
        self: &Arc<Self>,
        req: ResourceRequest,
    ) -> Result<Reservation, AdmissionError> {
        let mut s = self.lock();
        if s.shutdown {
            return Err(Self::reject(&mut s, AdmissionError::Shutdown));
        }
        let waiting_fg = !s.waiters.is_empty();
        let blocked = waiting_fg && s.waiters.iter().any(|w| w.0 <= req.priority);
        let r = if blocked && req.priority.is_foreground() && !req.bytes.is_zero() {
            Err(AdmissionError::GlobalLimitReached)
        } else {
            check(&s.limits, &s.effective, &s.usage, waiting_fg, &req)
        };
        match r {
            Ok(()) => Ok(self.grant(&mut s, req)),
            Err(e) => Err(Self::reject(&mut s, e)),
        }
    }

    /// All or nothing: the total is checked in the same operation; a failure changes no counter.
    pub fn try_reserve_many(
        self: &Arc<Self>,
        reqs: &[ResourceRequest],
    ) -> Result<Vec<Reservation>, AdmissionError> {
        let mut s = self.lock();
        if s.shutdown {
            return Err(Self::reject(&mut s, AdmissionError::Shutdown));
        }
        if let Err(e) = check_group_feasible(&s.limits, reqs) {
            return Err(Self::reject(&mut s, e));
        }
        let waiting_fg = !s.waiters.is_empty();
        let mut trial = s.usage;
        for r in reqs {
            let blocked = waiting_fg
                && r.priority.is_foreground()
                && !r.bytes.is_zero()
                && s.waiters.iter().any(|w| w.0 <= r.priority);
            let res = if blocked {
                Err(AdmissionError::GlobalLimitReached)
            } else {
                check(&s.limits, &s.effective, &trial, waiting_fg, r)
            };
            if let Err(e) = res {
                return Err(Self::reject(&mut s, e));
            }
            apply(&mut trial, r);
        }
        let mut out = Vec::with_capacity(reqs.len());
        for r in reqs {
            out.push(self.grant(&mut s, *r));
        }
        Ok(out)
    }

    /// Classifies why the group does not fit with current usage (for the reclaim decision).
    /// `reclaim_class`: the class the caller can free (e.g. `DecodedFrame` in the cache).
    pub fn shortfall(&self, reqs: &[ResourceRequest], reclaim_class: ResourceClass) -> Shortfall {
        let s = self.lock();
        if s.shutdown
            || check_group_feasible(&s.limits, reqs).is_err()
            || reqs.iter().any(|r| r.priority.is_optional())
        {
            return Shortfall::Unreclaimable;
        }
        let hard = s.limits.hard_limit;
        let ceiling = reqs
            .iter()
            .map(|r| {
                if r.priority == ResourcePriority::Visible {
                    s.effective.soft_target.min(hard)
                } else {
                    hard
                }
            })
            .min()
            .unwrap_or(hard)
            .as_bytes();
        let u = &s.usage;
        let mut sum = 0u64;
        let mut class_sum = [0u64; ResourceClass::COUNT];
        let (mut jobs, mut class_jobs) = (0u32, [0u32; ResourceClass::COUNT]);
        for r in reqs {
            let ci = r.class.index();
            sum = sum.saturating_add(r.bytes.as_bytes());
            class_sum[ci] = class_sum[ci].saturating_add(r.bytes.as_bytes());
            if r.counts_as_job {
                jobs += 1;
                class_jobs[ci] += 1;
            }
        }
        if s.limits.max_active_jobs.is_some_and(|m| u.jobs + jobs > m) {
            return Shortfall::Unreclaimable;
        }
        let mut need = u.used.saturating_add(sum).saturating_sub(ceiling);
        for ci in 0..ResourceClass::COUNT {
            if class_jobs[ci] > 0
                && s.limits.class_max_jobs[ci]
                    .is_some_and(|m| u.class_jobs[ci] + class_jobs[ci] > m)
            {
                return Shortfall::Unreclaimable;
            }
            if let Some(cl) = s.limits.class_limits[ci] {
                let excess = u.class_used[ci]
                    .saturating_add(class_sum[ci])
                    .saturating_sub(cl.as_bytes());
                if excess > 0 {
                    if ci == reclaim_class.index() {
                        need = need.max(excess);
                    } else {
                        return Shortfall::Unreclaimable;
                    }
                }
            }
        }
        if need == 0 {
            Shortfall::Fits
        } else {
            Shortfall::Reclaim(need)
        }
    }

    /// Only foreground priorities wait (the caller must be a worker thread; the UI thread uses
    /// `try_reserve`). Optional jobs are refused without waiting. Cancellation, shutdown, timeout
    /// and limit changes end or re-evaluate the wait.
    pub fn reserve_interruptible(
        self: &Arc<Self>,
        req: ResourceRequest,
        timeout: Option<Duration>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reservation, AdmissionError> {
        let mut v = self.reserve_many_interruptible(&[req], timeout, cancelled)?;
        Ok(v.remove(0))
    }

    /// Acquires several resources in ONE operation by waiting (no hold-and-wait): when all fit, all
    /// are given at once. The wait priority is the highest of the requests.
    pub fn reserve_many_interruptible(
        self: &Arc<Self>,
        reqs: &[ResourceRequest],
        timeout: Option<Duration>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<Reservation>, AdmissionError> {
        self.reserve_many_with_stall_hook(reqs, timeout, cancelled, &|| {})
    }

    /// `reserve_many_interruptible` + a pre-wait reclaim hook. The hook is called at most ONCE per
    /// wait round, and while the manager lock is RELEASED (the hook may enter the cache; the lock
    /// order does not reverse). If the hook freed memory, the request is re-evaluated immediately;
    /// if not, normal waiting follows (timeout-bounded, order-preserving). The wait order and the
    /// timeout budget are not affected by the hook.
    pub fn reserve_many_with_stall_hook(
        self: &Arc<Self>,
        reqs: &[ResourceRequest],
        timeout: Option<Duration>,
        cancelled: &dyn Fn() -> bool,
        on_stall: &dyn Fn(),
    ) -> Result<Vec<Reservation>, AdmissionError> {
        let mut hooked = false;
        let deadline = timeout.map(|t| Instant::now() + t);
        let prio = reqs
            .iter()
            .map(|r| r.priority)
            .min()
            .unwrap_or(ResourcePriority::Background);
        let all_zero = reqs.iter().all(|r| r.bytes.is_zero());
        let mut s = self.lock();
        if let Err(e) = check_group_feasible(&s.limits, reqs) {
            return Err(Self::reject(&mut s, e));
        }
        let mut queued: Option<(ResourcePriority, u64)> = None;
        let leave = |s: &mut State,
                     me: Option<(ResourcePriority, u64)>,
                     e: AdmissionError,
                     cv: &Condvar| {
            if let Some(m) = me {
                s.waiters.retain(|w| *w != m);
                cv.notify_all();
            }
            Self::reject(s, e)
        };
        loop {
            if s.shutdown {
                return Err(leave(&mut s, queued, AdmissionError::Shutdown, &self.cv));
            }
            if cancelled() {
                return Err(leave(&mut s, queued, AdmissionError::Cancelled, &self.cv));
            }
            let my_turn = match queued {
                Some(m) => s.waiters.iter().min().is_some_and(|h| *h == m),
                None => !s.waiters.iter().any(|w| w.0 <= prio),
            };
            let waiting_fg = !s.waiters.is_empty() && queued.is_none();
            let mut trial = s.usage;
            let mut res = Ok(());
            for r in reqs {
                res = check(&s.limits, &s.effective, &trial, waiting_fg, r);
                if res.is_err() {
                    break;
                }
                apply(&mut trial, r);
            }
            match res {
                Ok(()) if my_turn || all_zero => {
                    if let Some(m) = queued {
                        s.waiters.retain(|w| *w != m);
                    }
                    let out: Vec<_> = reqs.iter().map(|r| self.grant(&mut s, *r)).collect();
                    if queued.is_some() {
                        self.cv.notify_all();
                    }
                    return Ok(out);
                }
                Ok(()) => {}
                Err(e) if !e.is_retriable() => return Err(leave(&mut s, queued, e, &self.cv)),
                Err(e) if prio.is_optional() => return Err(leave(&mut s, queued, e, &self.cv)),
                Err(_) => {}
            }
            if queued.is_none() {
                if s.waiters.len() >= s.limits.max_waiting_jobs as usize {
                    return Err(Self::reject(&mut s, AdmissionError::JobLimitReached));
                }
                let key = (prio, s.next_seq);
                s.next_seq = s.next_seq.wrapping_add(1);
                s.waiters.push(key);
                queued = Some(key);
                s.metrics.peak_waiting_jobs =
                    s.metrics.peak_waiting_jobs.max(s.waiters.len() as u32);
                continue;
            }
            if !hooked && !prio.is_optional() {
                hooked = true;
                drop(s);
                on_stall();
                s = self.lock();
                continue;
            }
            hooked = false;
            let slice = match deadline {
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return Err(leave(&mut s, queued, AdmissionError::TimedOut, &self.cv));
                    }
                    (d - now).min(WAIT_SLICE)
                }
                None => WAIT_SLICE,
            };
            s = self
                .cv
                .wait_timeout(s, slice)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub(crate) fn release(&self, req: &ResourceRequest) {
        let mut s = self.lock();
        unapply(&mut s.usage, req);
        drop(s);
        self.cv.notify_all();
    }

    /// Wakes the waiters (for a fast response when the external cancel flag changes).
    pub fn wake_waiters(&self) {
        self.cv.notify_all();
    }

    /// Refuses new requests and wakes the waiters with `Shutdown`. Existing reservations stay valid
    /// and are returned when dropped.
    pub fn shutdown(&self) {
        self.lock().shutdown = true;
        self.cv.notify_all();
    }

    pub fn is_shut_down(&self) -> bool {
        self.lock().shutdown
    }

    /// Configured ceiling. Existing reservations are not invalidated; any excess becomes
    /// `over_hard_limit`.
    pub fn set_hard_limit(&self, hard: ByteCount) {
        let mut s = self.lock();
        s.limits.hard_limit = hard;
        let e = s.effective;
        s.effective = derive(
            s.controller.policy(),
            e.pressure,
            hard,
            e.soft_target.min(hard),
            e.capacity,
            e.provider_available,
        );
        drop(s);
        self.cv.notify_all();
    }

    /// Manual soft target (cannot exceed hard). A decrease does not affect existing reservations;
    /// it cuts new optional work.
    pub fn update_soft_target(&self, soft: ByteCount) {
        let mut s = self.lock();
        let hard = s.limits.hard_limit;
        let e = s.effective;
        s.effective = derive(
            s.controller.policy(),
            e.pressure,
            hard,
            soft.min(hard),
            e.capacity,
            e.provider_available,
        );
        drop(s);
        self.cv.notify_all();
    }

    /// Samples the provider (or fallback limits if there is none) and applies them with hysteresis.
    /// `now`: injected clock.
    pub fn update_pressure(&self, now: Duration) -> PressureUpdate {
        let provider = self.lock().provider.clone();
        // The system call is made outside the lock.
        let sample = match provider {
            Some(p) => p.sample(),
            None => Err(ProviderError::Unavailable),
        };
        self.update_pressure_with(sample, now)
    }

    pub fn update_pressure_with(
        &self,
        sample: Result<MemorySnapshot, ProviderError>,
        now: Duration,
    ) -> PressureUpdate {
        let mut s = self.lock();
        let own = OwnUsage {
            reserved: ByteCount::new(s.usage.used),
            allocated: ByteCount::new(s.usage.allocated),
            reclaimable: ByteCount::new(s.usage.reclaimable),
        };
        let before = s.effective.pressure;
        let hard_cfg = s.limits.hard_limit;
        let mut up = s.controller.update(sample, own, hard_cfg, now);
        let hard = s.limits.hard_limit;
        let l = up.limits;
        let l = derive(
            s.controller.policy(),
            l.pressure,
            hard,
            l.soft_target.min(hard),
            l.capacity,
            l.provider_available,
        );
        up.limits = l;
        s.effective = l;
        up.transition = (l.pressure != before).then_some((before, l.pressure));
        if up.transition.is_some() {
            s.metrics.pressure_transitions = s.metrics.pressure_transitions.saturating_add(1);
        }
        drop(s);
        self.cv.notify_all();
        up
    }

    pub fn effective_limits(&self) -> EffectiveResourceLimits {
        self.lock().effective
    }

    pub fn fallback_limits(&self) -> EffectiveResourceLimits {
        fallback_limits(self.lock().controller.policy())
    }

    pub fn snapshot(&self) -> ResourceSnapshot {
        let s = self.lock();
        let u = s.usage;
        let reserved = ByteCount::new(u.used);
        let soft = s.effective.soft_target;
        let mut by_class = [ByteCount::ZERO; ResourceClass::COUNT];
        for (o, v) in by_class.iter_mut().zip(u.class_used) {
            *o = ByteCount::new(v);
        }
        ResourceSnapshot {
            effective: s.effective,
            hard_limit: s.limits.hard_limit,
            reserved,
            allocated: ByteCount::new(u.allocated),
            reclaimable: ByteCount::new(u.reclaimable),
            foreground_reserved: ByteCount::new(u.fg_bytes),
            optional_reserved: ByteCount::new(u.opt_bytes),
            by_class,
            active_reservations: u.reservations,
            active_jobs: u.jobs,
            waiting_jobs: s.waiters.len() as u32,
            headroom: soft.saturating_sub(reserved),
            over_soft_target: reserved.saturating_sub(soft),
            unreclaimable_over_soft: reserved
                .saturating_sub(soft)
                .saturating_sub(ByteCount::new(u.reclaimable)),
            over_hard_limit: reserved.saturating_sub(s.limits.hard_limit),
            shut_down: s.shutdown,
            metrics: s.metrics.clone(),
        }
    }

    /// `TrackedBuffer` reports the real allocation (a concept separate from the reservation).
    pub(crate) fn note_allocated(&self, bytes: ByteCount) {
        let mut s = self.lock();
        s.usage.allocated = s.usage.allocated.saturating_add(bytes.as_bytes());
    }

    pub(crate) fn note_freed(&self, bytes: ByteCount) {
        let mut s = self.lock();
        s.usage.allocated = s.usage.allocated.saturating_sub(bytes.as_bytes());
    }

    /// The cache reports its bytes that have no external owner (reclaimable). This is a
    /// declaration, not a measurement; it does not enter the capacity calculation and only affects
    /// the `unreclaimable_over_soft` report.
    pub fn set_reclaimable(&self, bytes: ByteCount) {
        self.set_reclaimable_for(0, bytes);
    }

    /// Registers a new reclaimable-byte owner (e.g. an engine). Owner `0` is reserved for the old
    /// single-owner API.
    pub fn register_reclaim_owner(&self) -> u64 {
        let mut s = self.lock();
        s.next_owner += 1;
        s.next_owner
    }

    /// Updates only this owner's contribution; the total is the sum of all owners (it does not
    /// overwrite the others).
    pub fn set_reclaimable_for(&self, owner: u64, bytes: ByteCount) {
        let mut s = self.lock();
        s.reclaim_owners.insert(owner, bytes.as_bytes());
        s.usage.reclaimable = s
            .reclaim_owners
            .values()
            .fold(0u64, |a, b| a.saturating_add(*b));
    }

    /// Removes the owner's contribution at shutdown.
    pub fn remove_reclaim_owner(&self, owner: u64) {
        let mut s = self.lock();
        s.reclaim_owners.remove(&owner);
        s.usage.reclaimable = s
            .reclaim_owners
            .values()
            .fold(0u64, |a, b| a.saturating_add(*b));
    }

    /// Test hook: the next `n` allocation attempts simulate a failure (`TrackedBuffer`).
    pub fn inject_allocation_failures(&self, n: u32) {
        self.lock().fail_allocations = n;
    }

    pub fn take_injected_failure(&self) -> bool {
        let mut s = self.lock();
        if s.fail_allocations > 0 {
            s.fail_allocations -= 1;
            true
        } else {
            false
        }
    }
}
