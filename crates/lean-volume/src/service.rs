//! Asynchronous slab projection for interactive views (09E.1). Nothing here runs on the caller's thread
//! except O(1) bookkeeping: `submit`, `take`, `cancel`, `clear`, `set_volume`, `close_view` and `stats` only
//! take a short lock and never compute, upload, wait for a GPU or join a thread. (`shutdown` joins, with a
//! bound, and is meant for application exit.)
//!
//! Rules (see `docs/PROJECTION_ASYNC_09E1.md`):
//! * Identity: a result belongs to (view, volume generation, request sequence, spec, device generation).
//!   A result whose view epoch, volume generation or device generation no longer matches is *invalid*: it is
//!   dropped and never published. Memory addresses are never identities.
//! * Scheduling: per view one job runs and at most ONE request waits (the newest); older waiting requests are
//!   coalesced. A running job is not cancelled by a newer request of the same valid interaction, so a long
//!   drag keeps producing frames at engine capacity; its result is delivered as a *preview* (`current ==
//!   false`) together with its own spec. The newest request always runs next and is delivered as current.
//! * Fairness: views are served round-robin; a view re-enters the queue behind the others after each job.
//! * Presentation (window/level, invert, pan, zoom, overlays) is NOT part of the key and never submits work:
//!   a [`Frame`] holds calibrated values, shared by `Arc`.
use crate::engine::{
    AccelProbe, Features, HealthConfig, Lane, Observation, Policy, Reason, Selector,
};
use crate::slab::Shape;
use crate::{Axis, Volume, projection::Mode};
use lean_resources::{
    ResourceClass::ProjectionScratch, ResourcePriority::Interactive, TrackedBuffer,
};
use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewId(pub u64);
/// Identity of one registered volume. Two registrations of equal data have different generations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VolumeGen(pub u64);
/// Source-grid slab request: inclusive voxel bounds along the projection axis. Center and thickness are
/// `first..=last`; the sampling rule is the source grid (no resampling).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Spec {
    pub axis: Axis,
    pub first: u32,
    pub last: u32,
    pub mode: Mode,
}
/// A registered volume. Clone it into every view that shows the volume: they share one GPU upload.
#[derive(Clone)]
pub struct VolumeHandle {
    pub generation: VolumeGen,
    pub volume: Arc<Volume>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Cpu,
    Accelerator,
}
/// Calibrated result. Presentation maps it to pixels without recomputing.
pub struct Frame {
    pub view: ViewId,
    pub volume: VolumeGen,
    pub spec: Spec,
    pub shape: Shape,
    pub values: TrackedBuffer<f64>,
    pub engine: Engine,
    /// Accelerator device generation the values came from.
    pub device: Option<u64>,
    /// Why the accelerator was not used, when the CPU computed a request that was routed to it.
    pub fallback: Option<String>,
    pub queued: Duration,
    pub compute: Duration,
    /// Source bytes the accelerator had to upload for this frame (0 for the CPU lane or a warm device).
    pub uploaded_bytes: u64,
    /// Computed by the CPU rescue of an overdue accelerator job.
    pub rescued: bool,
}
pub struct Delivery {
    /// Request sequence (per view, increasing).
    pub seq: u64,
    pub frame: Arc<Frame>,
    /// True when `seq` was the newest request at publication; false = a valid earlier frame ("preview").
    pub current: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Resource,
    Compute,
    Device,
    Panic,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobError {
    pub kind: ErrorKind,
    pub message: String,
}
pub enum Event {
    Frame(Delivery),
    /// Only for the newest request; errors of superseded requests are counted, not delivered.
    Failed {
        seq: u64,
        spec: Spec,
        error: JobError,
    },
}
impl Event {
    pub fn seq(&self) -> u64 {
        match self {
            Self::Frame(d) => d.seq,
            Self::Failed { seq, .. } => *seq,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum SubmitError {
    ShutDown,
    NoView,
    NoVolume,
    InvalidSpec,
}
#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    ShutDown,
    TooManyViews,
}
#[derive(Debug, PartialEq, Eq)]
pub struct ShutdownTimeout {
    pub still_running: usize,
}

pub enum AccelError {
    Cancelled,
    /// The accelerator cannot serve this request now (budget, queue full, too large): the CPU lane computes it.
    Unavailable(String),
    /// The router's gate declined before any work started (cost or eligibility). Not a failure.
    NotChosen(String),
    /// A bounded wait ran out: a slow device, not a lost one. Feeds the health state machine.
    Slow(String),
    /// The device is gone. Feeds the health state machine.
    DeviceLost(String),
    Failed(String),
}
/// What the accelerator reports about the work it did (learned by the cost model).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccelStats {
    pub uploaded_bytes: u64,
    /// The source data was not on the device before this request (pipeline/pool preparation included).
    pub cold: bool,
}
pub struct Accelerated {
    pub shape: Shape,
    pub values: TrackedBuffer<f64>,
    pub stats: AccelStats,
}
/// Called by the accelerator with its probe just before work starts. `Some(reason)`: not chosen.
pub type Gate<'a> = dyn Fn(&AccelProbe) -> Option<String> + Sync + 'a;
/// Hardware lane, e.g. the GPU slab projector. Called from ONE service thread; must bound its own waits.
pub trait Accelerator: Send + Sync {
    /// Changes when the device was replaced; results of an older generation are invalid.
    fn device_generation(&self) -> u64;
    fn project(
        &self,
        volume: &VolumeHandle,
        spec: Spec,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Accelerated, AccelError>;
    /// `project` with a pre-flight gate. The default cannot probe and shows the gate an "unknown" probe.
    fn project_gated(
        &self,
        volume: &VolumeHandle,
        spec: Spec,
        stop: &(dyn Fn() -> bool + Sync),
        gate: &Gate<'_>,
    ) -> Result<Accelerated, AccelError> {
        if let Some(why) = gate(&AccelProbe::unknown()) {
            return Err(AccelError::NotChosen(why));
        }
        self.project(volume, spec, stop)
    }
    /// Called with every generation still registered; drop resident copies of the others.
    fn retain(&self, _live: &[VolumeGen]) {}
    fn shutdown(&self, _timeout: Duration) {}
}

pub type Wake = Arc<dyn Fn(ViewId) + Send + Sync>;
/// CPU rescue of an accelerator job that has run longer than it should (09E.3).
#[derive(Clone, Copy, Debug)]
pub struct RescueConfig {
    pub enabled: bool,
    /// Fixed delay (tests, diagnostics). `None`: derived per request from the learned cost model.
    pub after: Option<Duration>,
    /// No rescue when the CPU needs longer than this.
    pub max_cpu: Duration,
}
impl Default for RescueConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            after: None,
            max_cpu: Duration::from_secs(3),
        }
    }
}
#[derive(Clone)]
pub struct Config {
    pub max_views: usize,
    /// Worker threads of the CPU lane for one job (scoped; never more than this in total).
    pub cpu_threads: usize,
    /// After this many consecutive accelerator declines (budget, queue) the lane is skipped for `gpu_cooldown`.
    pub gpu_failures: u32,
    pub gpu_cooldown: Duration,
    /// Engine choice: automatic, or forced for tests and diagnostics.
    pub policy: Policy,
    pub health: HealthConfig,
    pub rescue: RescueConfig,
    /// Called on the lane thread at the start of every compute (fault injection in tests).
    #[doc(hidden)]
    pub before_compute: Option<Arc<dyn Fn(ViewId, u64) + Send + Sync>>,
}
impl Config {
    /// Same rule as `ProjectionPool::automatic`: two cores stay free for the UI and decode, at most 12.
    pub fn automatic_threads() -> usize {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .saturating_sub(2)
            .clamp(1, 12)
    }
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_views: 16,
            cpu_threads: Self::automatic_threads(),
            gpu_failures: 3,
            gpu_cooldown: Duration::from_secs(2),
            policy: Policy::Auto,
            health: HealthConfig::default(),
            rescue: RescueConfig::default(),
            before_compute: None,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub views: usize,
    pub queued: usize,
    pub inflight: usize,
    pub max_queue_depth: usize,
    pub submitted: u64,
    pub coalesced: u64,
    pub cache_hits: u64,
    /// Running jobs cancelled by invalidation (volume change, clear, cancel, close, shutdown).
    pub cancelled: u64,
    pub computed_accelerator: u64,
    pub computed_cpu: u64,
    pub published_current: u64,
    pub published_preview: u64,
    pub dropped_invalid: u64,
    pub dropped_stale_errors: u64,
    pub errors_delivered: u64,
    pub accelerator_fallbacks: u64,
    pub panics: u64,
    pub accelerator_paused: bool,
    pub threads: usize,
    /// 09E.3: jobs the router sent from the accelerator lane to the CPU lane before any work (not failures).
    pub routed_to_cpu: u64,
    pub rescues_started: u64,
    /// The CPU rescue published first.
    pub rescues_won: u64,
    /// The accelerator finished first; the rescue was cancelled and its result dropped.
    pub rescues_wasted: u64,
    /// Accelerator results that arrived after the job was already published or discarded.
    pub late_accelerator_results: u64,
    pub engine_switches: u64,
    pub warmups: u64,
    pub health_transitions: u64,
    pub health: u8,
}

struct Pending {
    seq: u64,
    spec: Spec,
    at: Instant,
    force_cpu: bool,
    /// Why the accelerator declined this request (set when it moves to the CPU lane).
    why: Option<String>,
}
struct Inflight {
    cancel: Arc<AtomicBool>,
    id: u64,
}
#[derive(Default)]
struct View {
    volume: Option<VolumeHandle>,
    /// Bumped by every invalidation; a job publishes only into the epoch it started in.
    epoch: u64,
    seq: u64,
    latest: Option<Spec>,
    pending: Option<Pending>,
    inflight: Option<Inflight>,
    queued: bool,
    mailbox: Option<Event>,
    /// Sequence of the newest frame ever published: a repeated request is answered at once, so a
    /// job that started earlier can end later.
    published: u64,
    last: Option<Arc<Frame>>,
    closed: bool,
}
/// One accelerator job that is running now (there is only one accelerator lane thread).
struct GpuRun {
    id: u64,
    rescue_at: Option<Instant>,
    job: Option<Job>,
    /// A rescue started: the lane thread is treated as blocked until it returns.
    blocked: bool,
}
struct WarmReq {
    handle: VolumeHandle,
    spec: Spec,
    cancel: Arc<AtomicBool>,
}
struct State {
    views: HashMap<u64, View>,
    next_view: u64,
    next_volume: u64,
    next_job: u64,
    gpu_q: VecDeque<u64>,
    cpu_q: VecDeque<u64>,
    closed: bool,
    gpu_streak: u32,
    gpu_off_until: Option<Instant>,
    stats: Stats,
    live_threads: usize,
    selector: Selector,
    gpu_run: Option<GpuRun>,
    warm: Option<WarmReq>,
    warm_running: Option<Arc<AtomicBool>>,
    device_seen: u64,
    /// Frames and events dropped while the lock was held; freed by the caller after unlocking (a large
    /// buffer release must never delay `submit`/`take` on the UI thread).
    trash: Vec<Box<dyn std::any::Any + Send>>,
}
struct Inner {
    cfg: Config,
    accel: Option<Arc<dyn Accelerator>>,
    wake: Option<Wake>,
    state: Mutex<State>,
    gpu_cv: Condvar,
    cpu_cv: Condvar,
    rescue_cv: Condvar,
    exited: Condvar,
    closing: AtomicBool,
    /// The accelerator panicked: its state is unknown, so it is not called again.
    poisoned: AtomicBool,
}
pub struct Service {
    inner: Arc<Inner>,
    handles: Mutex<Vec<std::thread::JoinHandle<()>>>,
}
/// State shared by the attempts (accelerator, rescue) of one job. Changed under the service lock only.
struct Shared {
    id: u64,
    claimed: AtomicBool,
    /// Set when the other attempt published first: a running rescue stops.
    rescue_cancel: AtomicBool,
    primary_live: AtomicBool,
    rescue_live: AtomicBool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attempt {
    Primary,
    Rescue,
}
#[derive(Clone)]
struct Job {
    view: u64,
    seq: u64,
    spec: Spec,
    epoch: u64,
    handle: VolumeHandle,
    queued: Duration,
    enqueued: Instant,
    cancel: Arc<AtomicBool>,
    force_cpu: bool,
    why: Option<String>,
    shared: Arc<Shared>,
}
enum Decline {
    /// Budget, queue, too large.
    Resource,
    /// Routed by the gate: not a fault.
    Routed,
    Slow,
    Lost,
}
enum Outcome {
    Done(Frame, AccelStats),
    /// Accelerator declined: requeue on the CPU lane with the same identity.
    Declined(Decline, String),
    Failed(JobError),
    Cancelled,
}
enum Work {
    Job(Job),
    Warm(Arc<AtomicBool>, VolumeHandle, Spec),
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn accel_usable(&self, s: &mut State) -> bool {
        let now = Instant::now();
        self.accel.is_some()
            && !matches!(self.cfg.policy, Policy::CpuOnly)
            && s.gpu_off_until.is_none_or(|t| now >= t)
            && !s.gpu_run.as_ref().is_some_and(|r| r.blocked)
            // A background warm-up occupies the accelerator lane: foreground work runs on the CPU meanwhile.
            && s.warm_running.is_none()
            && (matches!(self.cfg.policy, Policy::AcceleratorOnly)
                || s.selector.health.allows_accelerator(now))
    }
    /// Puts the view behind every other waiting view of its lane.
    fn enqueue(&self, s: &mut State, id: u64, force_cpu: bool) {
        let gpu = !force_cpu && self.accel_usable(s);
        let health_why = (!gpu
            && !force_cpu
            && self.accel.is_some()
            && !matches!(self.cfg.policy, Policy::CpuOnly))
        .then(|| Reason::Health(s.selector.health.state(Instant::now()).name()).text());
        let Some(v) = s.views.get_mut(&id) else {
            return;
        };
        if v.queued || v.inflight.is_some() || v.pending.is_none() {
            return;
        }
        v.queued = true;
        if gpu {
            s.gpu_q.push_back(id);
            self.gpu_cv.notify_one();
        } else {
            if let (Some(p), Some(h)) = (v.pending.as_mut(), health_why)
                && p.why.is_none()
            {
                p.why = Some(h);
            }
            s.cpu_q.push_back(id);
            self.cpu_cv.notify_one();
        }
        s.stats.max_queue_depth = s.stats.max_queue_depth.max(s.gpu_q.len() + s.cpu_q.len());
    }
    fn invalidate(&self, s: &mut State, id: u64) {
        // A speculative warm-up belongs to the old volume.
        if let Some(w) = &s.warm_running {
            w.store(true, Ordering::Release);
        }
        s.warm = None;
        let Some(v) = s.views.get_mut(&id) else {
            return;
        };
        v.epoch += 1;
        v.latest = None;
        v.pending = None;
        let old = v.mailbox.take();
        if let Some(f) = &v.inflight
            && !f.cancel.swap(true, Ordering::AcqRel)
        {
            s.stats.cancelled += 1;
        }
        if let Some(o) = old {
            s.trash.push(Box::new(o));
        }
    }
    /// Unlocks, then frees what was discarded under the lock.
    fn release(mut guard: MutexGuard<'_, State>) {
        let trash = std::mem::take(&mut guard.trash);
        drop(guard);
        drop(trash);
    }
    fn live_generations(s: &State) -> Vec<VolumeGen> {
        let mut g: Vec<_> = s
            .views
            .values()
            .filter_map(|v| v.volume.as_ref().map(|h| h.generation))
            .collect();
        g.sort();
        g.dedup();
        g
    }
    fn notify(&self, id: u64) {
        if let Some(w) = &self.wake {
            // A panicking waker must not take a lane with it.
            let _ = catch_unwind(AssertUnwindSafe(|| w(ViewId(id))));
        }
    }
    /// Takes the next job of a lane, blocking while idle (no polling).
    fn next(&self, gpu: bool) -> Option<Work> {
        let mut s = self.lock();
        loop {
            if s.closed {
                return None;
            }
            let popped = if gpu {
                s.gpu_q.pop_front()
            } else {
                s.cpu_q.pop_front()
            };
            if let Some(id) = popped {
                s.next_job += 1;
                let jid = s.next_job;
                let take = {
                    let Some(v) = s.views.get_mut(&id) else {
                        continue;
                    };
                    v.queued = false;
                    if v.closed || v.inflight.is_some() {
                        None
                    } else {
                        match (v.pending.take(), v.volume.clone()) {
                            (Some(p), Some(h)) => {
                                let cancel = Arc::new(AtomicBool::new(false));
                                v.inflight = Some(Inflight {
                                    cancel: cancel.clone(),
                                    id: jid,
                                });
                                Some(Job {
                                    view: id,
                                    seq: p.seq,
                                    spec: p.spec,
                                    epoch: v.epoch,
                                    handle: h,
                                    queued: p.at.elapsed(),
                                    enqueued: p.at,
                                    cancel,
                                    force_cpu: p.force_cpu || !gpu,
                                    why: p.why,
                                    shared: Arc::new(Shared {
                                        id: jid,
                                        claimed: AtomicBool::new(false),
                                        rescue_cancel: AtomicBool::new(false),
                                        primary_live: AtomicBool::new(true),
                                        rescue_live: AtomicBool::new(false),
                                    }),
                                })
                            }
                            _ => None,
                        }
                    }
                };
                if let Some(job) = take {
                    s.stats.inflight += 1;
                    return Some(Work::Job(job));
                }
                continue;
            }
            if gpu && s.warm.is_some() && self.accel_usable(&mut s) {
                let w = s.warm.take().expect("warm");
                s.warm_running = Some(w.cancel.clone());
                s.stats.warmups += 1;
                return Some(Work::Warm(w.cancel, w.handle, w.spec));
            }
            let cv = if gpu { &self.gpu_cv } else { &self.cpu_cv };
            s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn stop_fn<'a>(&'a self, job: &'a Job, a: Attempt) -> impl Fn() -> bool + Sync + 'a {
        move || {
            job.cancel.load(Ordering::Acquire)
                || self.closing.load(Ordering::Acquire)
                || (a == Attempt::Rescue && job.shared.rescue_cancel.load(Ordering::Acquire))
        }
    }
    fn run_cpu(&self, job: &Job, fallback: Option<String>, a: Attempt) -> Outcome {
        let started = Instant::now();
        let v = &job.handle.volume;
        let shape = match v.slab_shape(job.spec.axis, job.spec.first, job.spec.last) {
            Ok(s) => s,
            Err(e) => return fail(ErrorKind::Compute, format!("{e:?}")),
        };
        let n = shape.width as usize * shape.height as usize;
        let mut values = match TrackedBuffer::new_filled(
            &v.manager,
            ProjectionScratch,
            Interactive,
            n,
            f64::NAN,
        ) {
            Ok(b) => b,
            Err(e) => return fail(ErrorKind::Resource, format!("{e:?}")),
        };
        let stop = self.stop_fn(job, a);
        match v.slab_into(
            job.spec.axis,
            job.spec.first,
            job.spec.last,
            job.spec.mode,
            values.as_mut_slice(),
            self.cfg.cpu_threads,
            &stop,
        ) {
            Ok(()) => {}
            Err(crate::Error::Cancelled) => return Outcome::Cancelled,
            Err(e) => return fail(ErrorKind::Compute, format!("{e:?}")),
        }
        Outcome::Done(
            Frame {
                view: ViewId(job.view),
                volume: job.handle.generation,
                spec: job.spec,
                shape,
                values,
                engine: Engine::Cpu,
                device: None,
                fallback,
                queued: job.queued,
                compute: started.elapsed(),
                uploaded_bytes: 0,
                rescued: a == Attempt::Rescue,
            },
            AccelStats::default(),
        )
    }
    /// The router: runs with the accelerator's probe just before it starts working.
    fn gate(&self, a: &Arc<dyn Accelerator>, job: &Job, p: &AccelProbe) -> Option<String> {
        let now = Instant::now();
        let dg = a.device_generation();
        let mut g = self.lock();
        let s = &mut *g;
        if dg != s.device_seen {
            s.device_seen = dg;
            s.selector.health.new_device();
        }
        let shape = job
            .handle
            .volume
            .slab_shape(job.spec.axis, job.spec.first, job.spec.last)
            .ok()?;
        let out_pixels = u64::from(shape.width) * u64::from(shape.height);
        let slices = job.spec.last - job.spec.first + 1;
        let f = Features {
            axis: job.spec.axis,
            slices,
            first: job.spec.first,
            last: job.spec.last,
            out_pixels,
            cpu_threads: self.cfg.cpu_threads,
            // Jobs already waiting on a lane delay this one by about their own cost.
            cpu_wait: s
                .selector
                .model
                .estimate_cpu(
                    job.spec.axis,
                    out_pixels * u64::from(slices),
                    self.cfg.cpu_threads,
                )
                .saturating_mul(s.cpu_q.len() as u32),
            accel_wait: Duration::from_micros(500).saturating_mul(s.gpu_q.len() as u32),
            probe: Some(p.clone()),
            interactive: true,
        };
        let d = s.selector.decide(job.view, true, &f, now);
        if d.lane == Lane::Cpu && !job.force_cpu {
            s.stats.routed_to_cpu += 1;
            return Some(d.reason.text());
        }
        let voxels = out_pixels * u64::from(slices);
        let rescue_ok = self.cfg.rescue.enabled
            && !matches!(self.cfg.policy, Policy::AcceleratorOnly | Policy::CpuOnly)
            && d.est_cpu <= self.cfg.rescue.max_cpu;
        let at = rescue_ok.then(|| {
            now + self
                .cfg
                .rescue
                .after
                .unwrap_or_else(|| s.selector.model.rescue_after(out_pixels, voxels, p))
        });
        s.gpu_run = Some(GpuRun {
            id: job.shared.id,
            rescue_at: at,
            job: Some(job.clone()),
            blocked: false,
        });
        if at.is_some() {
            self.rescue_cv.notify_all();
        }
        None
    }
    fn run_accel(&self, a: &Arc<dyn Accelerator>, job: &Job) -> Outcome {
        let started = Instant::now();
        let device = a.device_generation();
        let stop = self.stop_fn(job, Attempt::Primary);
        let gate = |p: &AccelProbe| self.gate(a, job, p);
        let forced = matches!(self.cfg.policy, Policy::AcceleratorOnly);
        match a.project_gated(&job.handle, job.spec, &stop, &gate) {
            Ok(r) => {
                if a.device_generation() != device {
                    return Outcome::Declined(Decline::Lost, "device generation changed".into());
                }
                Outcome::Done(
                    Frame {
                        view: ViewId(job.view),
                        volume: job.handle.generation,
                        spec: job.spec,
                        shape: r.shape,
                        values: r.values,
                        engine: Engine::Accelerator,
                        device: Some(device),
                        fallback: None,
                        queued: job.queued,
                        compute: started.elapsed(),
                        uploaded_bytes: r.stats.uploaded_bytes,
                        rescued: false,
                    },
                    r.stats,
                )
            }
            Err(AccelError::Cancelled) => Outcome::Cancelled,
            // A forced accelerator never hides what it could not do.
            Err(
                AccelError::Unavailable(m)
                | AccelError::NotChosen(m)
                | AccelError::Slow(m)
                | AccelError::DeviceLost(m),
            ) if forced => fail(ErrorKind::Device, m),
            Err(AccelError::Unavailable(m)) => Outcome::Declined(Decline::Resource, m),
            Err(AccelError::NotChosen(m)) => Outcome::Declined(Decline::Routed, m),
            Err(AccelError::Slow(m)) => Outcome::Declined(Decline::Slow, m),
            Err(AccelError::DeviceLost(m)) => Outcome::Declined(Decline::Lost, m),
            Err(AccelError::Failed(m)) => fail(ErrorKind::Device, m),
        }
    }
    fn execute(&self, job: &Job, gpu_lane: bool, a: Attempt) -> Outcome {
        let forced = matches!(self.cfg.policy, Policy::AcceleratorOnly);
        let mut accelerating = false;
        let body = || {
            if let Some(h) = &self.cfg.before_compute {
                h(ViewId(job.view), job.seq);
            }
            if job.cancel.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire) {
                return Outcome::Cancelled;
            }
            match (
                &self.accel,
                gpu_lane && !job.force_cpu && a == Attempt::Primary,
            ) {
                (Some(acc), true) if !matches!(self.cfg.policy, Policy::CpuOnly) => {
                    if !self.poisoned.load(Ordering::Acquire) {
                        accelerating = true;
                        self.run_accel(acc, job)
                    } else if forced {
                        fail(ErrorKind::Device, DISABLED.into())
                    } else {
                        self.run_cpu(job, Some(DISABLED.into()), a)
                    }
                }
                _ => self.run_cpu(job, job.why.clone(), a),
            }
        };
        match catch_unwind(AssertUnwindSafe(body)) {
            Ok(o) => o,
            Err(_) => {
                self.lock().stats.panics += 1;
                if !accelerating {
                    return fail(ErrorKind::Panic, "worker panicked".into());
                }
                self.poisoned.store(true, Ordering::Release);
                if forced {
                    fail(ErrorKind::Panic, "accelerator panicked".into())
                } else {
                    // The same request continues on the CPU, once.
                    Outcome::Declined(Decline::Routed, DISABLED.into())
                }
            }
        }
    }
    /// Publishes, requeues or drops the outcome of one attempt. First valid result wins.
    fn finish(&self, job: Job, outcome: Outcome, attempt: Attempt) {
        let mut guard = self.lock();
        let s = &mut *guard;
        let now = Instant::now();
        let sh = job.shared.clone();
        match attempt {
            Attempt::Primary => {
                s.stats.inflight = s.stats.inflight.saturating_sub(1);
                sh.primary_live.store(false, Ordering::Release);
                if s.gpu_run.as_ref().is_some_and(|r| r.id == sh.id) {
                    s.gpu_run = None;
                    // The lane is free again: queued accelerator work may run.
                }
            }
            Attempt::Rescue => sh.rescue_live.store(false, Ordering::Release),
        }
        let other_live = match attempt {
            Attempt::Primary => sh.rescue_live.load(Ordering::Acquire),
            Attempt::Rescue => sh.primary_live.load(Ordering::Acquire),
        };
        let mut woke = false;
        let mut again = false;
        let mut lane_ok = None;
        let mut release_view = true;
        // The job was already published or abandoned by the other attempt: this result is late.
        if sh.claimed.load(Ordering::Acquire) {
            if let Outcome::Done(f, st) = outcome {
                if attempt == Attempt::Primary {
                    s.stats.late_accelerator_results += 1;
                }
                let _ = st;
                s.trash.push(Box::new(f));
            }
            let trash = std::mem::take(&mut s.trash);
            drop(guard);
            drop(trash);
            return;
        }
        let valid = s.views.get(&job.view).is_some_and(|v| {
            !v.closed
                && v.epoch == job.epoch
                && v.volume
                    .as_ref()
                    .is_some_and(|h| h.generation == job.handle.generation)
        });
        let outcome = if valid || matches!(outcome, Outcome::Cancelled) {
            outcome
        } else {
            s.stats.dropped_invalid += 1;
            s.trash.push(Box::new(outcome));
            Outcome::Cancelled
        };
        match outcome {
            Outcome::Cancelled => {
                if attempt == Attempt::Rescue && other_live {
                    // Invalidated or shut down while the accelerator is stuck: the view must not stay blocked.
                    sh.claimed.store(true, Ordering::Release);
                } else if attempt == Attempt::Primary && other_live {
                    release_view = false;
                }
            }
            Outcome::Declined(kind, why) => {
                if attempt == Attempt::Primary && other_live {
                    // The rescue computes this request; nothing to requeue.
                    release_view = false;
                } else {
                    match kind {
                        Decline::Routed => {}
                        Decline::Resource => {
                            s.stats.accelerator_fallbacks += 1;
                            lane_ok = Some(false);
                        }
                        Decline::Slow => {
                            s.stats.accelerator_fallbacks += 1;
                            s.selector.health.slow(now);
                        }
                        Decline::Lost => {
                            s.stats.accelerator_fallbacks += 1;
                            s.selector.health.device_lost();
                        }
                    }
                    if let Some(v) = s.views.get_mut(&job.view) {
                        if v.pending.is_none() {
                            v.pending = Some(Pending {
                                seq: job.seq,
                                spec: job.spec,
                                at: job.enqueued,
                                force_cpu: true,
                                why: Some(why),
                            });
                            again = true;
                        } else {
                            s.stats.coalesced += 1;
                        }
                    }
                }
            }
            Outcome::Failed(error) => {
                if attempt == Attempt::Rescue && other_live {
                    // The accelerator may still deliver; its own bounded wait ends this job in time.
                    release_view = false;
                } else if attempt == Attempt::Primary && other_live {
                    release_view = false;
                } else {
                    let latest = s.views.get(&job.view).is_some_and(|v| v.seq == job.seq);
                    if latest {
                        s.stats.errors_delivered += 1;
                        if let Some(v) = s.views.get_mut(&job.view) {
                            v.latest = None;
                            let old = v.mailbox.replace(Event::Failed {
                                seq: job.seq,
                                spec: job.spec,
                                error,
                            });
                            if let Some(o) = old {
                                s.trash.push(Box::new(o));
                            }
                        }
                        woke = true;
                    } else {
                        s.stats.dropped_stale_errors += 1;
                    }
                }
            }
            Outcome::Done(mut frame, stats) => {
                sh.claimed.store(true, Ordering::Release);
                if other_live {
                    if attempt == Attempt::Primary {
                        s.stats.rescues_wasted += 1;
                    }
                    sh.rescue_cancel.store(true, Ordering::Release);
                }
                let voxels = u64::from(frame.shape.width)
                    * u64::from(frame.shape.height)
                    * u64::from(job.spec.last - job.spec.first + 1);
                match frame.engine {
                    Engine::Accelerator => {
                        s.stats.computed_accelerator += 1;
                        lane_ok = Some(true);
                        let slow = s.selector.model.observe(&Observation {
                            lane: Lane::Accel,
                            axis: job.spec.axis,
                            voxels,
                            out_pixels: u64::from(frame.shape.width)
                                * u64::from(frame.shape.height),
                            elapsed: frame.compute,
                            uploaded_bytes: stats.uploaded_bytes,
                            was_cold: stats.cold,
                        });
                        if slow {
                            s.selector.health.slow(now);
                        } else {
                            s.selector.health.ok(now);
                        }
                    }
                    Engine::Cpu => {
                        s.stats.computed_cpu += 1;
                        if attempt == Attempt::Rescue {
                            s.stats.rescues_won += 1;
                        } else {
                            s.selector.model.observe(&Observation {
                                lane: Lane::Cpu,
                                axis: job.spec.axis,
                                voxels,
                                out_pixels: u64::from(frame.shape.width)
                                    * u64::from(frame.shape.height),
                                elapsed: frame.compute,
                                uploaded_bytes: 0,
                                was_cold: false,
                            });
                        }
                    }
                }
                frame.rescued = attempt == Attempt::Rescue;
                let cold_cpu = frame.engine == Engine::Cpu
                    && frame.fallback.as_deref() == Some(Reason::ColdStart.text().as_str());
                let frame = Arc::new(frame);
                let v = s.views.get_mut(&job.view).expect("valid view");
                let current = v.seq == job.seq;
                let seq_now = v.seq;
                if v.published <= job.seq && v.mailbox.as_ref().is_none_or(|m| m.seq() <= job.seq) {
                    v.published = job.seq;
                    let old = v.mailbox.replace(Event::Frame(Delivery {
                        seq: job.seq,
                        frame: frame.clone(),
                        current,
                    }));
                    if let Some(o) = old {
                        s.trash.push(Box::new(o));
                    }
                    woke = true;
                    if current {
                        s.stats.published_current += 1;
                    } else {
                        s.stats.published_preview += 1;
                    }
                }
                let old = s
                    .views
                    .get_mut(&job.view)
                    .expect("view")
                    .last
                    .replace(frame);
                if let Some(o) = old {
                    s.trash.push(Box::new(o));
                }
                // Sustained interaction on a cold accelerator: prepare it in the background.
                if cold_cpu
                    && !self.poisoned.load(Ordering::Acquire)
                    && seq_now >= 2
                    && matches!(self.cfg.policy, Policy::Auto)
                    && s.warm.is_none()
                {
                    s.warm = Some(WarmReq {
                        handle: job.handle.clone(),
                        spec: job.spec,
                        cancel: Arc::new(AtomicBool::new(false)),
                    });
                    self.gpu_cv.notify_one();
                }
            }
        }
        match lane_ok {
            Some(true) => s.gpu_streak = 0,
            Some(false) => {
                s.gpu_streak += 1;
                if s.gpu_streak >= self.cfg.gpu_failures {
                    s.gpu_off_until = Some(now + self.cfg.gpu_cooldown);
                    s.gpu_streak = 0;
                }
            }
            None => {}
        }
        s.stats.accelerator_paused = s.gpu_off_until.is_some_and(|t| now < t);
        s.stats.engine_switches = s.selector.switches;
        s.stats.health_transitions = s.selector.health.transitions;
        // The view is released when this attempt ends the job (published, requeued, failed, abandoned).
        if release_view {
            if let Some(v) = s.views.get_mut(&job.view)
                && v.inflight.as_ref().is_some_and(|f| f.id == sh.id)
            {
                v.inflight = None;
            }
            sh.claimed.store(true, Ordering::Release);
        }
        let force = again;
        self.enqueue(s, job.view, force);
        let closed_idle = s
            .views
            .get(&job.view)
            .is_some_and(|v| v.closed && v.inflight.is_none());
        let gone = if closed_idle {
            s.selector.forget_view(job.view);
            s.views.remove(&job.view)
        } else {
            None
        };
        let trash = std::mem::take(&mut s.trash);
        drop(guard);
        drop((gone, trash));
        if woke {
            self.notify(job.view);
        }
    }
    /// Speculative accelerator preparation: the result is discarded, only the device state remains.
    fn run_warm(
        &self,
        a: &Arc<dyn Accelerator>,
        cancel: &Arc<AtomicBool>,
        h: &VolumeHandle,
        spec: Spec,
    ) {
        let started = Instant::now();
        {
            // A hung driver call during a warm-up must not trap foreground work behind it.
            let mut s = self.lock();
            s.next_job += 1;
            let id = s.next_job;
            let at = self
                .cfg
                .rescue
                .enabled
                .then(|| started + Duration::from_millis(400));
            s.gpu_run = Some(GpuRun {
                id,
                rescue_at: at,
                job: None,
                blocked: false,
            });
            if at.is_some() {
                self.rescue_cv.notify_all();
            }
        }
        let stop = || cancel.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire);
        let pass = |_: &AccelProbe| None;
        let r = catch_unwind(AssertUnwindSafe(|| a.project_gated(h, spec, &stop, &pass)));
        let r = r.unwrap_or_else(|_| {
            self.poisoned.store(true, Ordering::Release);
            self.lock().stats.panics += 1;
            Err(AccelError::Failed("warm-up panicked".into()))
        });
        let mut g = self.lock();
        let s = &mut *g;
        s.gpu_run = None;
        s.warm_running = None;
        match r {
            Ok(acc) => {
                if acc.stats.cold {
                    let shape = acc.shape;
                    s.selector.model.observe(&Observation {
                        lane: Lane::Accel,
                        axis: spec.axis,
                        voxels: u64::from(shape.width)
                            * u64::from(shape.height)
                            * u64::from(spec.last - spec.first + 1),
                        out_pixels: u64::from(shape.width) * u64::from(shape.height),
                        elapsed: started.elapsed(),
                        uploaded_bytes: acc.stats.uploaded_bytes,
                        was_cold: true,
                    });
                }
                s.trash.push(Box::new(acc));
            }
            Err(AccelError::Slow(_)) => s.selector.health.slow(Instant::now()),
            Err(AccelError::DeviceLost(_)) => s.selector.health.device_lost(),
            Err(_) => {}
        }
        Inner::release(g);
    }
}
const DISABLED: &str = "accelerator disabled after a panic";
fn fail(kind: ErrorKind, message: String) -> Outcome {
    Outcome::Failed(JobError { kind, message })
}

fn lane(inner: Arc<Inner>, gpu: bool) {
    while let Some(work) = inner.next(gpu) {
        match work {
            Work::Job(job) => {
                let outcome = inner.execute(&job, gpu, Attempt::Primary);
                inner.finish(job, outcome, Attempt::Primary);
            }
            Work::Warm(cancel, h, spec) => {
                if let Some(a) = &inner.accel {
                    inner.run_warm(a, &cancel, &h, spec);
                }
            }
        }
    }
    let mut s = inner.lock();
    s.live_threads -= 1;
    drop(s);
    inner.exited.notify_all();
}
/// The rescue thread: sleeps until the running accelerator job is overdue, then computes it on the CPU.
/// One rescue at a time, one per job; no polling (it waits on a condition variable with a deadline).
fn rescuer(inner: Arc<Inner>) {
    let mut s = inner.lock();
    loop {
        if s.closed {
            break;
        }
        let due = s
            .gpu_run
            .as_ref()
            .and_then(|r| (!r.blocked).then_some(r.rescue_at).flatten());
        let Some(at) = due else {
            s = inner.rescue_cv.wait(s).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        let now = Instant::now();
        if now < at {
            s = inner
                .rescue_cv
                .wait_timeout(s, at - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            continue;
        }
        // Overdue. Block the accelerator lane for routing purposes and move its queue to the CPU lane.
        let (job, valid) = {
            let st = &mut *s;
            let Some(run) = st.gpu_run.as_mut() else {
                continue;
            };
            run.blocked = true;
            let job = run.job.clone();
            st.stats.rescues_started += 1;
            st.selector.health.slow(now);
            st.stats.health_transitions = st.selector.health.transitions;
            let moved: Vec<u64> = st.gpu_q.drain(..).collect();
            for id in moved {
                st.cpu_q.push_back(id);
            }
            inner.cpu_cv.notify_all();
            let valid = job.as_ref().is_some_and(|j| {
                !j.cancel.load(Ordering::Acquire)
                    && st.views.get(&j.view).is_some_and(|v| {
                        !v.closed
                            && v.epoch == j.epoch
                            && v.inflight.as_ref().is_some_and(|f| f.id == j.shared.id)
                    })
            });
            if valid && let Some(j) = &job {
                j.shared.rescue_live.store(true, Ordering::Release);
            }
            // An invalidated job stuck in the accelerator must not keep its view blocked: abandon it (its
            // late result is dropped) and let the newest request of that view run.
            if !valid
                && let Some(j) = &job
                && let Some(v) = st.views.get_mut(&j.view)
                && v.inflight.as_ref().is_some_and(|f| f.id == j.shared.id)
            {
                v.inflight = None;
                j.shared.claimed.store(true, Ordering::Release);
                let id = j.view;
                inner.enqueue(st, id, false);
            }
            (job, valid)
        };
        drop(s);
        if let (Some(mut job), true) = (job, valid) {
            job.why = Some("cpu rescue: accelerator overdue".into());
            let outcome = inner.execute(&job, false, Attempt::Rescue);
            inner.finish(job, outcome, Attempt::Rescue);
        }
        s = inner.lock();
    }
    s.live_threads -= 1;
    drop(s);
    inner.exited.notify_all();
}

impl State {
    fn new(selector: Selector) -> Self {
        Self {
            views: HashMap::new(),
            next_view: 0,
            next_volume: 0,
            next_job: 0,
            gpu_q: VecDeque::new(),
            cpu_q: VecDeque::new(),
            closed: false,
            gpu_streak: 0,
            gpu_off_until: None,
            stats: Stats::default(),
            live_threads: 0,
            selector,
            gpu_run: None,
            warm: None,
            warm_running: None,
            device_seen: 0,
            trash: Vec::new(),
        }
    }
}

impl Service {
    pub fn new(cfg: Config, accel: Option<Arc<dyn Accelerator>>, wake: Option<Wake>) -> Self {
        let (cfg_policy, cfg_health) = (cfg.policy, cfg.health);
        let inner = Arc::new(Inner {
            cfg,
            accel,
            wake,
            state: Mutex::new(State::new(Selector::new(cfg_policy, cfg_health))),
            gpu_cv: Condvar::new(),
            cpu_cv: Condvar::new(),
            rescue_cv: Condvar::new(),
            exited: Condvar::new(),
            closing: AtomicBool::new(false),
            poisoned: AtomicBool::new(false),
        });
        let rescuing = inner.accel.is_some() && inner.cfg.rescue.enabled;
        // (is accelerator lane, is rescue thread)
        let mut lanes: Vec<(bool, bool)> = vec![(false, false)];
        if inner.accel.is_some() {
            lanes.push((true, false));
        }
        if rescuing {
            lanes.push((false, true));
        }
        inner.lock().live_threads = lanes.len();
        let mut handles = Vec::new();
        for (gpu, rescue) in lanes {
            let i = inner.clone();
            let name = if rescue {
                "slab-rescue"
            } else if gpu {
                "slab-accelerator"
            } else {
                "slab-cpu"
            };
            handles.push(
                std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || if rescue { rescuer(i) } else { lane(i, gpu) })
                    .expect("spawn lane"),
            );
        }
        inner.lock().stats.threads = handles.len();
        Self {
            inner,
            handles: Mutex::new(handles),
        }
    }
    pub fn register(&self, volume: Arc<Volume>) -> VolumeHandle {
        let mut s = self.inner.lock();
        s.next_volume += 1;
        VolumeHandle {
            generation: VolumeGen(s.next_volume),
            volume,
        }
    }
    pub fn open_view(&self) -> Result<ViewId, OpenError> {
        let mut s = self.inner.lock();
        if s.closed {
            return Err(OpenError::ShutDown);
        }
        if s.views.values().filter(|v| !v.closed).count() >= self.inner.cfg.max_views {
            return Err(OpenError::TooManyViews);
        }
        s.next_view += 1;
        let id = s.next_view;
        s.views.insert(id, View::default());
        Ok(ViewId(id))
    }
    /// Replaces the view's volume. Running and waiting work for the old volume is invalidated.
    pub fn set_volume(&self, view: ViewId, volume: Option<VolumeHandle>) {
        let live = {
            let mut s = self.inner.lock();
            if !s.views.contains_key(&view.0) {
                return;
            }
            let same = s.views[&view.0]
                .volume
                .as_ref()
                .zip(volume.as_ref())
                .is_some_and(|(a, b)| a.generation == b.generation);
            if !same {
                self.inner.invalidate(&mut s, view.0);
                let v = s.views.get_mut(&view.0).expect("view");
                let old = (v.last.take(), std::mem::replace(&mut v.volume, volume));
                s.trash.push(Box::new(old));
            }
            let live = Inner::live_generations(&s);
            Inner::release(s);
            live
        };
        if let Some(a) = &self.inner.accel {
            let _ = catch_unwind(AssertUnwindSafe(|| a.retain(&live)));
        }
    }
    /// O(1). Returns the request sequence. An identical newest request is not recomputed.
    pub fn submit(&self, view: ViewId, spec: Spec) -> Result<u64, SubmitError> {
        let mut guard = self.inner.lock();
        let s = &mut *guard;
        if s.closed {
            return Err(SubmitError::ShutDown);
        }
        s.stats.submitted += 1;
        let Some(v) = s.views.get_mut(&view.0).filter(|v| !v.closed) else {
            return Err(SubmitError::NoView);
        };
        let Some(h) = v.volume.as_ref() else {
            return Err(SubmitError::NoVolume);
        };
        if h.volume
            .slab_shape(spec.axis, spec.first, spec.last)
            .is_err()
        {
            return Err(SubmitError::InvalidSpec);
        }
        if v.latest == Some(spec) {
            return Ok(v.seq);
        }
        v.seq += 1;
        let seq = v.seq;
        v.latest = Some(spec);
        let hit = v.last.clone().filter(|f| {
            f.spec == spec && Some(f.volume) == v.volume.as_ref().map(|h| h.generation)
        });
        if let Some(frame) = hit {
            // Already computed for this very volume and spec: republish, no work.
            v.pending = None;
            v.published = seq;
            let old = v.mailbox.replace(Event::Frame(Delivery {
                seq,
                frame,
                current: true,
            }));
            s.trash.push(Box::new(old));
            s.stats.cache_hits += 1;
            s.stats.published_current += 1;
            Inner::release(guard);
            self.inner.notify(view.0);
            return Ok(seq);
        }
        let coalesced = v.pending.is_some();
        v.pending = Some(Pending {
            seq,
            spec,
            at: Instant::now(),
            force_cpu: false,
            why: None,
        });
        if coalesced {
            s.stats.coalesced += 1;
        }
        self.inner.enqueue(s, view.0, false);
        Ok(seq)
    }
    /// Latest outcome since the last call, if any. Never blocks.
    pub fn take(&self, view: ViewId) -> Option<Event> {
        self.inner.lock().views.get_mut(&view.0)?.mailbox.take()
    }
    /// Drops waiting work and the undelivered result; running work is cancelled and never published.
    pub fn cancel(&self, view: ViewId) {
        let mut s = self.inner.lock();
        self.inner.invalidate(&mut s, view.0);
        Inner::release(s);
    }
    /// `cancel` plus forgetting the cached frame (the view shows nothing).
    pub fn clear(&self, view: ViewId) {
        let mut s = self.inner.lock();
        self.inner.invalidate(&mut s, view.0);
        let old = s.views.get_mut(&view.0).and_then(|v| v.last.take());
        s.trash.push(Box::new(old));
        Inner::release(s);
    }
    pub fn close_view(&self, view: ViewId) {
        let live = {
            let mut s = self.inner.lock();
            self.inner.invalidate(&mut s, view.0);
            if let Some(v) = s.views.get_mut(&view.0) {
                v.closed = true;
                let old = (v.volume.take(), v.last.take());
                s.trash.push(Box::new(old));
            }
            // A closed view without a running job leaves immediately; otherwise `finish` removes it.
            if s.views.get(&view.0).is_some_and(|v| v.inflight.is_none()) {
                let gone = s.views.remove(&view.0);
                s.trash.push(Box::new(gone));
            }
            let live = Inner::live_generations(&s);
            Inner::release(s);
            live
        };
        if let Some(a) = &self.inner.accel {
            let _ = catch_unwind(AssertUnwindSafe(|| a.retain(&live)));
        }
    }
    pub fn stats(&self) -> Stats {
        let mut s = self.inner.lock();
        let health = match s.selector.health.state(Instant::now()) {
            crate::engine::Health::Healthy => 0,
            crate::engine::Health::TemporarilySlow { .. } => 1,
            crate::engine::Health::Recovering { .. } => 2,
            crate::engine::Health::DeviceLost => 3,
            crate::engine::Health::DisabledForSession => 4,
        };
        Stats {
            health,
            engine_switches: s.selector.switches,
            health_transitions: s.selector.health.transitions,
            views: s.views.values().filter(|v| !v.closed).count(),
            queued: s.gpu_q.len() + s.cpu_q.len(),
            threads: s.live_threads,
            ..s.stats
        }
    }
    /// Cancels everything, stops the lanes and waits at most `timeout` for them. Safe to call twice.
    pub fn shutdown(&self, timeout: Duration) -> Result<(), ShutdownTimeout> {
        let started = Instant::now();
        self.inner.closing.store(true, Ordering::Release);
        {
            let mut s = self.inner.lock();
            s.closed = true;
            for v in s.views.values_mut() {
                if let Some(f) = &v.inflight {
                    f.cancel.store(true, Ordering::Release);
                }
                v.pending = None;
                v.mailbox = None;
            }
            s.gpu_q.clear();
            s.cpu_q.clear();
        }
        self.inner.gpu_cv.notify_all();
        self.inner.cpu_cv.notify_all();
        self.inner.rescue_cv.notify_all();
        let mut s = self.inner.lock();
        while s.live_threads > 0 {
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(ShutdownTimeout {
                    still_running: s.live_threads,
                });
            }
            s = self
                .inner
                .exited
                .wait_timeout(s, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        let views = std::mem::take(&mut s.views);
        drop(s);
        drop(views);
        for h in self
            .handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            let _ = h.join();
        }
        if let Some(a) = &self.inner.accel {
            let left = timeout.saturating_sub(started.elapsed());
            let _ = catch_unwind(AssertUnwindSafe(|| {
                a.retain(&[]);
                a.shutdown(left);
            }));
        }
        Ok(())
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.shutdown(Duration::from_secs(10));
    }
}
