//! Per-viewport "newest request wins" work queue. Single dispatch thread, parallelism inside the
//! job.
//!
//! - Each viewport has at most ONE job in flight and ONE pending job; a new request replaces only
//!   the pending one (`coalesced`). The job in flight is not cancelled (a long drag does not starve
//!   intermediate frames); it is cancelled only on close.
//! - Selection: the active viewport has priority; but after it has been selected `ACTIVE_BURST`
//!   times in a row, a pending other viewport becomes the next job (other planes do not starve).
//! - Results are put in a queue and `wake` is called; the UI takes the result on its own thread.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::source::Source;
use lean_resources::{ResourceClass, ResourceManager, ResourcePriority, TrackedBuffer};

use crate::plane::Sampling;
use crate::reslice::{ResliceError, Sampled, reslice_source};
use crate::triad::VIEW_COUNT;
use crate::window::{Voi, to_gray8};

pub const ACTIVE_BURST: u32 = 2;

pub enum Task {
    /// Resample the plane, then window it.
    Resample {
        plane: Sampling,
        linear: bool,
        voi: Voi,
    },
    /// Re-window the existing sampled values (no resampling).
    Window { sampled: Arc<Sampled>, voi: Voi },
}

pub struct Job {
    pub view: usize,
    pub seq: u64,
    pub volume_id: u64,
    pub task: Task,
}

/// The windowed image and the sampled values it is based on. Diagnostics: the stage timings of the
/// image (measurement only; does not affect behavior).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub enqueued: Instant,
    pub started: Instant,
    /// Reslice finished (`started` is set only in a windowing job).
    pub resliced: Instant,
    pub windowed: Instant,
    /// The UI thread received the result.
    pub received: Instant,
}

impl Timing {
    fn at(t: Instant) -> Self {
        Self {
            enqueued: t,
            started: t,
            resliced: t,
            windowed: t,
            received: t,
        }
    }
}

pub struct Image {
    pub timing: Timing,
    pub sampled: Arc<Sampled>,
    pub gray: TrackedBuffer<u8>,
    pub voi: Voi,
}

pub struct Done {
    pub view: usize,
    pub seq: u64,
    pub volume_id: u64,
    pub resampled: bool,
    pub result: Result<Image, EngineError>,
    /// Queue wait and pure compute times.
    pub queued: Duration,
    pub compute: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineError {
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EngineStats {
    pub submitted: u64,
    pub coalesced: u64,
    pub completed: u64,
    pub failed: u64,
    pub resampled: u64,
    pub windowed: u64,
    pub max_pending: usize,
}

struct Pending {
    job: Job,
    at: Instant,
}

struct State {
    pending: [Option<Pending>; VIEW_COUNT],
    results: VecDeque<Done>,
    active: usize,
    burst: u32,
    /// The viewport served most recently among the inactive ones (round-robin selection).
    last_other: usize,
    inflight: usize,
    closing: bool,
    stats: EngineStats,
    /// Test: the worker takes no new jobs.
    hold: bool,
    /// Test: the next job counts as failed.
    fail_next: bool,
}

struct Shared {
    state: Mutex<State>,
    wake_thread: Condvar,
    idle: Condvar,
    closing: AtomicBool,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
}

pub struct Engine {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

thread_local! {
    static FAIL_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test: the worker of the next engine to be set up on this thread must fail to start.
#[doc(hidden)]
pub fn test_fail_next_spawn() {
    FAIL_SPAWN.set(true);
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Engine {
    pub fn new(
        volume: Source,
        manager: Arc<ResourceManager>,
        workers: usize,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                pending: [None, None, None],
                results: VecDeque::new(),
                active: 0,
                burst: 0,
                last_other: 0,
                inflight: 0,
                closing: false,
                stats: EngineStats::default(),
                hold: false,
                fail_next: false,
            }),
            wake_thread: Condvar::new(),
            idle: Condvar::new(),
            closing: AtomicBool::new(false),
            wake_ui,
        });
        let s = shared.clone();
        let thread = if FAIL_SPAWN.take() {
            None
        } else {
            std::thread::Builder::new()
                .name("mpr-engine".into())
                .spawn(move || run(&s, &volume, &manager, workers.clamp(1, 32)))
                .ok()
        };
        Self { shared, thread }
    }

    /// Test barrier: while open, the worker takes no new jobs.
    #[doc(hidden)]
    pub fn test_hold(&self, on: bool) {
        lock(&self.shared.state).hold = on;
        self.shared.wake_thread.notify_all();
    }

    /// Test: the next job taken ends in failure.
    #[doc(hidden)]
    pub fn test_fail_next(&self) {
        lock(&self.shared.state).fail_next = true;
    }

    /// The active viewport (priority) decides.
    pub fn set_active(&self, view: usize) {
        lock(&self.shared.state).active = view.min(VIEW_COUNT - 1);
    }

    /// Return value: the sequence number of the job it replaces in the queue (which will now never
    /// run).
    pub fn submit(&self, job: Job) -> Option<u64> {
        let mut st = lock(&self.shared.state);
        if st.closing {
            return None;
        }
        if self.thread.is_none() {
            // Worker could not start: the job must not wait forever; the real error must be
            // returned.
            st.results.push_back(Done {
                view: job.view,
                seq: job.seq,
                volume_id: job.volume_id,
                resampled: false,
                result: Err(EngineError::Failed(
                    "MPR worker could not be started".into(),
                )),
                queued: Duration::ZERO,
                compute: Duration::ZERO,
            });
            drop(st);
            (self.shared.wake_ui)();
            return None;
        }
        let view = job.view.min(VIEW_COUNT - 1);
        st.stats.submitted += 1;
        if st.pending[view].is_some() {
            st.stats.coalesced += 1;
        }
        let replaced = st.pending[view]
            .replace(Pending {
                job,
                at: Instant::now(),
            })
            .map(|p| p.job.seq);
        let n = st.pending.iter().flatten().count() + st.inflight;
        st.stats.max_pending = st.stats.max_pending.max(n);
        drop(st);
        self.shared.wake_thread.notify_one();
        replaced
    }

    pub fn take(&self) -> Option<Done> {
        lock(&self.shared.state).results.pop_front()
    }

    pub fn stats(&self) -> EngineStats {
        lock(&self.shared.state).stats
    }

    pub fn pending_jobs(&self) -> usize {
        let st = lock(&self.shared.state);
        st.pending.iter().flatten().count() + st.inflight
    }

    /// Test: waits until all pending and in-flight jobs finish.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        let mut st = lock(&self.shared.state);
        while st.pending.iter().any(Option::is_some) || st.inflight > 0 {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            st = self
                .shared
                .idle
                .wait_timeout(st, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        true
    }

    /// Discards the pending ones and cancels the one in flight. Does NOT wait for the thread; the
    /// join happens in `Drop`.
    pub fn close(&self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        let mut st = lock(&self.shared.state);
        st.closing = true;
        st.pending = [None, None, None];
        drop(st);
        self.shared.wake_thread.notify_all();
        self.shared.idle.notify_all();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.close();
        // The join (at most one job's duration) is not done on the UI thread.
        if let Some(t) = self.thread.take() {
            let _ = std::thread::Builder::new()
                .name("mpr-engine-join".into())
                .spawn(move || {
                    let _ = t.join();
                });
        }
    }
}

fn pick(st: &mut State) -> Option<Pending> {
    let others = (1..=VIEW_COUNT)
        .map(|i| (st.last_other + i) % VIEW_COUNT)
        .find(|&v| v != st.active && st.pending[v].is_some());
    let active_ready = st.pending[st.active].is_some();
    let view = match (active_ready, others) {
        (true, Some(o)) if st.burst >= ACTIVE_BURST => {
            st.burst = 0;
            o
        }
        (true, _) => {
            st.burst += 1;
            st.active
        }
        (false, Some(o)) => {
            st.burst = 0;
            o
        }
        (false, None) => return None,
    };
    if view != st.active {
        st.last_other = view;
    }
    st.pending[view].take()
}

fn run(shared: &Arc<Shared>, volume: &Source, manager: &Arc<ResourceManager>, workers: usize) {
    loop {
        let (job, enqueued) = {
            let mut st = lock(&shared.state);
            loop {
                if st.closing {
                    return;
                }
                if !st.hold
                    && let Some(p) = pick(&mut st)
                {
                    st.inflight += 1;
                    break (p.job, p.at);
                }
                st = shared
                    .wake_thread
                    .wait(st)
                    .unwrap_or_else(|p| p.into_inner());
            }
        };
        let started = Instant::now();
        let cancel = || shared.closing.load(Ordering::Relaxed);
        let (resampled, mut result) = compute(&job.task, volume, manager, workers, &cancel);
        if std::mem::take(&mut lock(&shared.state).fail_next) {
            result = Err(EngineError::Failed("test failure".into()));
        }
        if let Ok(i) = &mut result {
            i.timing.enqueued = enqueued;
            i.timing.started = started;
            if !resampled {
                i.timing.resliced = started;
            }
            i.timing.windowed = Instant::now();
        }
        let compute_time = started.elapsed();
        let queued = started.saturating_duration_since(enqueued);
        let mut st = lock(&shared.state);
        st.inflight -= 1;
        match &result {
            Ok(_) => {
                st.stats.completed += 1;
                if resampled {
                    st.stats.resampled += 1;
                } else {
                    st.stats.windowed += 1;
                }
            }
            Err(_) => st.stats.failed += 1,
        }
        if !st.closing {
            st.results.push_back(Done {
                view: job.view,
                seq: job.seq,
                volume_id: job.volume_id,
                resampled,
                result,
                queued,
                compute: compute_time,
            });
        }
        let busy = st.pending.iter().any(Option::is_some) || st.inflight > 0;
        drop(st);
        if !busy {
            shared.idle.notify_all();
        }
        (shared.wake_ui)();
    }
}

fn map_err(e: ResliceError) -> EngineError {
    match e {
        ResliceError::Cancelled => EngineError::Cancelled,
        other => EngineError::Failed(format!("{other:?}")),
    }
}

fn gray_for(
    sampled: &Sampled,
    manager: &Arc<ResourceManager>,
    voi: Voi,
    workers: usize,
) -> Result<TrackedBuffer<u8>, EngineError> {
    let mut gray = TrackedBuffer::new_filled(
        manager,
        ResourceClass::RenderedFrame,
        ResourcePriority::Interactive,
        sampled.values.as_slice().len(),
        0u8,
    )
    .map_err(|e| EngineError::Failed(format!("{e:?}")))?;
    to_gray8(sampled.values.as_slice(), voi, gray.as_mut_slice(), workers);
    Ok(gray)
}

fn compute(
    task: &Task,
    volume: &Source,
    manager: &Arc<ResourceManager>,
    workers: usize,
    cancel: &(dyn Fn() -> bool + Sync),
) -> (bool, Result<Image, EngineError>) {
    match task {
        Task::Resample { plane, linear, voi } => {
            let r = reslice_source(volume, manager, *plane, *linear, workers, cancel)
                .map_err(map_err)
                .and_then(|s| {
                    let resliced = Instant::now();
                    let gray = gray_for(&s, manager, *voi, workers)?;
                    Ok(Image {
                        timing: Timing::at(resliced),
                        sampled: Arc::new(s),
                        gray,
                        voi: *voi,
                    })
                });
            (true, r)
        }
        Task::Window { sampled, voi } => {
            let r = gray_for(sampled, manager, *voi, workers).map(|gray| Image {
                timing: Timing::at(Instant::now()),
                sampled: sampled.clone(),
                gray,
                voi: *voi,
            });
            (false, r)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triad::anatomical;

    fn job(view: usize) -> Pending {
        let plane = Sampling {
            origin: lean_geometry::Vec3::new(0.0, 0.0, 0.0),
            basis: anatomical(crate::triad::VIEW_AXES[view]),
            dx: 1.0,
            dy: 1.0,
            width: 1,
            height: 1,
        };
        Pending {
            job: Job {
                view,
                seq: 0,
                volume_id: 1,
                task: Task::Resample {
                    plane,
                    linear: true,
                    voi: Voi {
                        center: 0.0,
                        width: 1.0,
                        invert: false,
                    },
                },
            },
            at: Instant::now(),
        }
    }

    #[test]
    fn every_view_is_served_while_all_three_queues_stay_full() {
        for active in 0..VIEW_COUNT {
            let mut st = State {
                pending: [None, None, None],
                results: VecDeque::new(),
                active,
                burst: 0,
                last_other: 0,
                inflight: 0,
                closing: false,
                stats: EngineStats::default(),
                hold: false,
                fail_next: false,
            };
            let mut served = [0u32; VIEW_COUNT];
            let mut last = [0usize; VIEW_COUNT];
            let mut gap = [0usize; VIEW_COUNT];
            for n in 1..=300 {
                for (v, slot) in st.pending.iter_mut().enumerate() {
                    *slot = Some(job(v));
                }
                let v = pick(&mut st).unwrap().job.view;
                served[v] += 1;
                gap[v] = gap[v].max(n - last[v]);
                last[v] = n;
            }
            eprintln!("active {active}: served {served:?}, longest gap {gap:?}");
            assert!(served.iter().all(|c| *c >= 40), "{active}: {served:?}");
            assert!(served[active] >= served.iter().copied().max().unwrap());
        }
    }
}
