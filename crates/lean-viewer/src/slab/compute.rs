//! Asynchronous execution of slab requests: the source grid through the 09E.3 `Service` (Auto:
//! CPU or GPU), resampled planes on one worker thread over the reference projection. Latest wins;
//! nothing here blocks the caller.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lean_mpr::plane::Sampling;
use lean_resources::{ResourceManager, TrackedBuffer};
use lean_volume::engine::Policy;
use lean_volume::projection::pool::ProjectionPool;
use lean_volume::service::{
    Accelerator, Config, Engine, Event, Frame, Service, ViewId, VolumeHandle,
};
use lean_volume::{Slice, Volume};

use super::plan::{Kernel, Request};

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

pub enum Values {
    Source(Arc<Frame>),
    Plane(Slice),
    Single(TrackedBuffer<f64>),
}

impl Values {
    pub fn as_slice(&self) -> &[f64] {
        match self {
            Self::Source(f) => f.values.as_slice(),
            Self::Plane(s) => s.values(),
            Self::Single(v) => v.as_slice(),
        }
    }
}

/// One finished request. It carries its own geometry, so it can never be shown under another
/// request's labels.
pub struct Done {
    pub seq: u64,
    pub request: Request,
    pub result: Result<Values, String>,
    /// Engine that really computed it.
    pub lane: String,
    pub compute: Duration,
}

impl Done {
    pub fn size(&self) -> (u32, u32) {
        match &self.result {
            Ok(Values::Source(f)) => (f.shape.width, f.shape.height),
            _ => (self.request.plane.width, self.request.plane.height),
        }
    }
    pub fn plane(&self) -> Sampling {
        self.request.plane
    }
}

#[derive(Default)]
struct Slot {
    pending: Option<(u64, Request, Arc<Volume>, Arc<AtomicBool>)>,
    done: Option<Done>,
    running: Option<Arc<AtomicBool>>,
    closed: bool,
}

struct Shared {
    slot: Mutex<Slot>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|p| p.into_inner())
    }
}

type Hook = Arc<dyn Fn(u64) + Send + Sync>;

pub struct Compute {
    service: Service,
    view: ViewId,
    handle: Option<VolumeHandle>,
    /// Source requests in flight: (service sequence, own sequence, request).
    sent: Vec<(u64, u64, Request)>,
    /// The last source frame delivered. The service does not publish an identical newest spec
    /// again, so a request that differs only in how it describes the plane is answered from here.
    delivered: Option<(u64, Arc<Frame>)>,
    replay: Option<Done>,
    wake: WakeFn,
    shared: Arc<Shared>,
}

/// Lane of an answer that needed no new computation.
pub const REUSED: &str = "reuse";

impl Compute {
    pub fn new(
        accelerator: Option<Arc<dyn Accelerator>>,
        manager: Arc<ResourceManager>,
        wake: WakeFn,
        policy: Policy,
    ) -> Result<Self, String> {
        let config = Config {
            policy,
            ..Config::default()
        };
        Self::with_config(accelerator, manager, wake, config, None)
    }

    /// `before_sample` runs on the sampling thread before each job (deterministic ordering tests).
    fn with_config(
        accelerator: Option<Arc<dyn Accelerator>>,
        manager: Arc<ResourceManager>,
        wake: WakeFn,
        config: Config,
        before_sample: Option<Hook>,
    ) -> Result<Self, String> {
        let service_wake = {
            let wake = wake.clone();
            Arc::new(move |_: ViewId| wake()) as lean_volume::service::Wake
        };
        let service = Service::new(config, accelerator, Some(service_wake));
        let view = service
            .open_view()
            .map_err(|e| format!("the projection view could not be opened: {e:?}"))?;
        let shared = Arc::new(Shared {
            slot: Mutex::new(Slot::default()),
            ready: Condvar::new(),
        });
        let worker = shared.clone();
        let own_wake = wake.clone();
        std::thread::Builder::new()
            .name("slab-sampled".into())
            .spawn(move || sample(&worker, &manager, &wake, before_sample.as_ref()))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            service,
            view,
            handle: None,
            sent: Vec::new(),
            delivered: None,
            replay: None,
            wake: own_wake,
            shared,
        })
    }

    /// Binds the volume of one session, or releases it. Earlier results are discarded.
    pub fn set_volume(&mut self, volume: Option<Arc<Volume>>) {
        let old = self.handle.take();
        self.handle = volume.map(|v| self.service.register(v));
        self.sent.clear();
        self.delivered = None;
        self.replay = None;
        // The last reference of a large volume must not be freed on this thread.
        if let Some(h) = &old {
            lean_mpr::reaper::dispose(h.volume.clone());
        }
        self.service.set_volume(self.view, self.handle.clone());
        let mut slot = self.shared.lock();
        if let Some((_, _, v, _)) = slot.pending.take() {
            lean_mpr::reaper::dispose(v);
        }
        if let Some(c) = &slot.running {
            c.store(true, Ordering::Release);
        }
        slot.done = None;
    }

    /// Queues `request` under the caller's sequence number (increasing).
    pub fn submit(&mut self, seq: u64, request: Request) -> Result<(), String> {
        let Some(handle) = &self.handle else {
            return Err("no volume".into());
        };
        match request.kernel {
            Kernel::Source(spec) => {
                self.shared.lock().pending = None;
                let id = self
                    .service
                    .submit(self.view, spec)
                    .map_err(|e| format!("the projection request was rejected: {e:?}"))?;
                self.replay = None;
                // The same id as before means the same spec: nothing new will be published for it.
                if let Some(waiting) = self.sent.iter_mut().find(|s| s.0 == id) {
                    *waiting = (id, seq, request);
                } else if let Some((_, frame)) = self.delivered.as_ref().filter(|d| d.0 == id) {
                    self.replay = Some(Done {
                        seq,
                        request,
                        compute: Duration::ZERO,
                        lane: REUSED.into(),
                        result: Ok(Values::Source(frame.clone())),
                    });
                    (self.wake)();
                } else {
                    self.sent.push((id, seq, request));
                    // Coalesced requests never complete; the newest few are enough to label results.
                    if self.sent.len() > 64 {
                        self.sent.remove(0);
                    }
                }
            }
            Kernel::Single | Kernel::Slab(..) => {
                self.service.cancel(self.view);
                self.sent.clear();
                self.delivered = None;
                self.replay = None;
                let mut slot = self.shared.lock();
                slot.pending = Some((
                    seq,
                    request,
                    handle.volume.clone(),
                    Arc::new(AtomicBool::new(false)),
                ));
                self.shared.ready.notify_one();
            }
        }
        Ok(())
    }

    /// Finished results, oldest first.
    pub fn take(&mut self) -> Vec<Done> {
        let mut out = Vec::new();
        if let Some(event) = self.service.take(self.view) {
            let id = event.seq();
            if let Some(i) = self.sent.iter().position(|s| s.0 == id) {
                let (_, seq, request) = self.sent[i];
                self.sent.drain(..=i);
                out.push(match event {
                    Event::Frame(d) => {
                        let lane = match d.frame.engine {
                            Engine::Accelerator => "GPU".to_string(),
                            Engine::Cpu => match &d.frame.fallback {
                                Some(why) => format!("CPU ({why})"),
                                None => "CPU".to_string(),
                            },
                        };
                        self.delivered = Some((id, d.frame.clone()));
                        Done {
                            seq,
                            request,
                            compute: d.frame.compute,
                            lane,
                            result: Ok(Values::Source(d.frame)),
                        }
                    }
                    Event::Failed { error, .. } => Done {
                        seq,
                        request,
                        compute: Duration::ZERO,
                        lane: String::new(),
                        result: Err(error.message),
                    },
                });
            }
        }
        out.extend(self.replay.take());
        out.extend(self.shared.lock().done.take());
        out.sort_by_key(|d| d.seq);
        out
    }
}

impl Drop for Compute {
    fn drop(&mut self) {
        self.set_volume(None);
        self.shared.lock().closed = true;
        self.shared.ready.notify_all();
    }
}

fn sample(shared: &Shared, manager: &Arc<ResourceManager>, wake: &WakeFn, before: Option<&Hook>) {
    let mut pool = None;
    loop {
        let (seq, request, volume, cancel) = {
            let mut slot = shared.lock();
            loop {
                if slot.closed {
                    return;
                }
                if let Some(job) = slot.pending.take() {
                    slot.running = Some(job.3.clone());
                    break job;
                }
                slot = shared.ready.wait(slot).unwrap_or_else(|p| p.into_inner());
            }
        };
        let started = Instant::now();
        let stop = || cancel.load(Ordering::Acquire);
        // A panic must not end the thread: every later request would stay unanswered.
        let attempt = catch_unwind(AssertUnwindSafe(|| {
            if let Some(hook) = before {
                hook(seq);
            }
            let workers = lean_volume::service::Config::automatic_threads();
            match (request.settings(), request.plane.to_image_plane()) {
                (_, None) => ("", Err("invalid slice plane".to_string())),
                (Some(settings), Some(plane)) => {
                    if pool.is_none() {
                        pool = ProjectionPool::automatic().ok();
                    }
                    let result = match &mut pool {
                        Some(p) => p
                            .project(&volume, plane, settings, &cancel, usize::MAX)
                            .map_err(|e| format!("the projection could not be computed: {e:?}")),
                        None => volume
                            .project(plane, settings, &stop)
                            .map_err(|e| format!("the projection could not be computed: {e:?}")),
                    };
                    ("CPU (resampling)", result.map(Values::Plane))
                }
                (None, Some(_)) => (
                    "CPU (single slice)",
                    lean_mpr::reslice::reslice(
                        &volume,
                        manager,
                        request.plane,
                        true,
                        workers,
                        &stop,
                    )
                    .map(|s| Values::Single(s.values))
                    .map_err(|e| format!("the slice could not be sampled: {e:?}")),
                ),
            }
        }));
        let (lane, result) = match attempt {
            Ok(done) => done,
            Err(_) => {
                pool = None;
                (
                    "",
                    Err("the slice computation stopped unexpectedly".to_string()),
                )
            }
        };
        // Freed here, not under the lock and not on the UI thread.
        drop(volume);
        let mut slot = shared.lock();
        slot.running = None;
        if !stop() {
            slot.done = Some(Done {
                seq,
                request,
                result,
                lane: lane.to_string(),
                compute: started.elapsed(),
            });
            drop(slot);
            let _ = catch_unwind(AssertUnwindSafe(|| wake()));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};

    use lean_geometry::Vec3;
    use lean_mpr::plane::Geo;

    use super::*;
    use crate::slab::plan::common::{Spec as Phantom, manager};
    use crate::slab::plan::{self, Request};
    use crate::slab::publish::{Order, Verdict};
    use crate::slab::state::{AnatomicalAxis, SlabMode, SlabThickness};

    /// A hook that holds the first caller until released, and reports that it got there.
    fn gate() -> (Hook, Receiver<()>, Sender<()>) {
        let (entered_tx, entered) = channel();
        let (release, held) = channel::<()>();
        let held = Mutex::new(Some(held));
        let entered_tx = Mutex::new(entered_tx);
        let hook: Hook = Arc::new(move |_| {
            if let Some(held) = held.lock().unwrap().take() {
                entered_tx.lock().unwrap().send(()).unwrap();
                let _ = held.recv_timeout(Duration::from_secs(30));
            }
        });
        (hook, entered, release)
    }

    fn wait(compute: &mut Compute) -> Done {
        let limit = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(done) = compute.take().pop() {
                return done;
            }
            assert!(Instant::now() < limit, "no result arrived");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn silent(compute: &mut Compute) -> bool {
        std::thread::sleep(Duration::from_millis(200));
        compute.take().is_empty()
    }

    fn requests(volume: &Volume) -> (Request, Request) {
        let g = Geo(volume.geometry());
        let request = |z: f64| {
            plan::request(
                &g,
                AnatomicalAxis::Axial,
                plan::base_basis(AnatomicalAxis::Axial),
                g.center() + Vec3::new(0.0, 0.0, z),
                SlabThickness::Millimeters(2.0),
                SlabMode::Mip,
            )
        };
        // Off the voxel planes: the sampling thread. On them: the service.
        (request(0.3), request(0.0))
    }

    #[test]
    fn an_old_slow_sampled_result_never_covers_a_newer_service_error() {
        let m = manager();
        let volume = Phantom::axial((8, 8, 5), (1.0, 1.0, 1.0)).build(&m);
        let (slow, source) = requests(&volume);
        assert!(matches!(slow.kernel, Kernel::Slab(..)));
        assert!(matches!(source.kernel, Kernel::Source(_)));
        let (hook, entered, release) = gate();
        let config = Config {
            before_compute: Some(Arc::new(|_, _| panic!("test: computation error"))),
            ..Config::default()
        };
        let mut compute =
            Compute::with_config(None, m, Arc::new(|| {}), config, Some(hook)).unwrap();
        compute.set_volume(Some(volume));
        let mut order = Order::default();
        compute.submit(1, slow).unwrap();
        entered.recv_timeout(Duration::from_secs(30)).unwrap();
        compute.submit(2, source).unwrap();
        let failed = wait(&mut compute);
        assert_eq!((failed.seq, failed.result.is_err()), (2, true));
        assert_eq!(order.judge(2, true, Some(2)), Verdict::Fail);
        release.send(()).unwrap();
        let late = wait(&mut compute);
        assert_eq!((late.seq, late.result.is_ok()), (1, true));
        assert_eq!(order.judge(1, false, Some(2)), Verdict::Ignore);
    }

    #[test]
    fn an_abandoned_service_request_delivers_nothing_after_a_sampled_one() {
        let m = manager();
        let volume = Phantom::axial((8, 8, 5), (1.0, 1.0, 1.0)).build(&m);
        let (mut bad, source) = requests(&volume);
        bad.plane.dx = 0.0; // cannot be sampled: a final error
        let (hook, entered, release) = gate();
        let config = Config {
            before_compute: Some(Arc::new(move |_, _| hook(0))),
            ..Config::default()
        };
        let mut compute = Compute::with_config(None, m, Arc::new(|| {}), config, None).unwrap();
        compute.set_volume(Some(volume));
        compute.submit(1, source).unwrap();
        entered.recv_timeout(Duration::from_secs(30)).unwrap();
        compute.submit(2, bad).unwrap();
        let failed = wait(&mut compute);
        assert_eq!((failed.seq, failed.result.is_err()), (2, true));
        release.send(()).unwrap();
        assert!(silent(&mut compute));
    }

    #[test]
    fn going_back_to_an_earlier_request_ends_on_that_request() {
        let m = manager();
        let volume = Phantom::axial((8, 8, 5), (1.0, 1.0, 1.0)).build(&m);
        let (sampled, source) = requests(&volume);
        let (hook, entered, release) = gate();
        let mut compute =
            Compute::with_config(None, m, Arc::new(|| {}), Config::default(), Some(hook)).unwrap();
        compute.set_volume(Some(volume));
        let mut order = Order::default();
        compute.submit(1, sampled).unwrap();
        entered.recv_timeout(Duration::from_secs(30)).unwrap();
        compute.submit(2, source).unwrap();
        compute.submit(3, sampled).unwrap();
        release.send(()).unwrap();
        let mut shown = 0;
        let limit = Instant::now() + Duration::from_secs(30);
        while shown != 3 {
            assert!(
                Instant::now() < limit,
                "the last request did not arrive: {shown}"
            );
            let done = wait(&mut compute);
            if order.judge(done.seq, done.result.is_err(), Some(3)) == Verdict::Show {
                shown = done.seq;
            }
        }
        assert!(silent(&mut compute));
    }

    #[test]
    fn a_panic_on_the_sampling_thread_is_reported_and_the_next_request_still_runs() {
        let m = manager();
        let volume = Phantom::axial((8, 8, 5), (1.0, 1.0, 1.0)).build(&m);
        let (sampled, _) = requests(&volume);
        let hook: Hook = Arc::new(|seq| assert!(seq != 1, "test: sampling panic"));
        let mut compute =
            Compute::with_config(None, m, Arc::new(|| {}), Config::default(), Some(hook)).unwrap();
        compute.set_volume(Some(volume));
        compute.submit(1, sampled).unwrap();
        let failed = wait(&mut compute);
        assert_eq!((failed.seq, failed.result.is_err()), (1, true));
        compute.submit(2, sampled).unwrap();
        let done = wait(&mut compute);
        assert_eq!((done.seq, done.result.is_ok()), (2, true));
    }

    /// The plane follows the position while the source slices stay the same (a full-volume slab):
    /// the service does not compute an identical spec again, yet every request needs its answer.
    #[test]
    fn a_new_request_for_the_same_source_slices_is_answered() {
        let m = manager();
        let volume = Phantom::axial((8, 8, 5), (1.0, 1.0, 1.0)).build(&m);
        let (_, source) = requests(&volume);
        let mut moved = source;
        moved.plane.origin.z += 1.0;
        let mut compute =
            Compute::with_config(None, m, Arc::new(|| {}), Config::default(), None).unwrap();
        compute.set_volume(Some(volume));
        // After the first answer was delivered.
        compute.submit(1, source).unwrap();
        assert_eq!(wait(&mut compute).seq, 1);
        compute.submit(2, moved).unwrap();
        let done = wait(&mut compute);
        assert_eq!((done.seq, done.request), (2, moved));
        assert!(done.result.is_ok());
        // While the first may still be in flight.
        compute.set_volume(None);
        let volume = Phantom::axial((8, 8, 5), (1.0, 1.0, 1.0)).build(&manager());
        compute.set_volume(Some(volume));
        compute.submit(3, source).unwrap();
        compute.submit(4, moved).unwrap();
        let mut done = wait(&mut compute);
        if done.seq == 3 {
            done = wait(&mut compute);
        }
        assert_eq!((done.seq, done.request), (4, moved));
    }
}
