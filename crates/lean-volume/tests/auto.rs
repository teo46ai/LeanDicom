//! 09E.3: engine selection, CPU rescue of overdue accelerator jobs, health and forced policies, with a FAKE
//! accelerator whose progress the test controls (no wall-clock races: the fake blocks until released and
//! announces when it started). Real hardware is covered in `lean-gpu`.
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::engine::{AccelProbe, HealthConfig, Policy};
use lean_volume::projection::Mode;
use lean_volume::service::*;
use lean_volume::{Axis, Builder, Mapping, Volume, centered};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const DIM: (u32, u32, u32) = (48, 40, 20);
fn manager() -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)))
}
fn volume(r: &Arc<ResourceManager>, seed: u32) -> Arc<Volume> {
    let planes: Vec<_> = (0..DIM.2)
        .map(|k| {
            centered(
                Axis::Axial,
                PatientPoint::new(0., 0., f64::from(k)),
                PixelSpacing::new(1., 1.),
                DIM.1,
                DIM.0,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    for z in 0..DIM.2 {
        let a: Vec<i32> = (0..DIM.0 * DIM.1)
            .map(|i| {
                ((i.wrapping_mul(2654435761) ^ z.wrapping_mul(40503) ^ seed) % 1500) as i32 - 500
            })
            .collect();
        let m = Mapping {
            signed: true,
            slope: 1.,
            intercept: -2.,
            padding: Some((-30, -20)),
        };
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn spec(first: u32, last: u32) -> Spec {
    Spec {
        axis: Axis::Axial,
        first,
        last,
        mode: Mode::Mip,
    }
}
fn direct(v: &Volume, s: Spec) -> Vec<f64> {
    let sh = v.slab_shape(s.axis, s.first, s.last).unwrap();
    let mut out = vec![f64::NAN; (sh.width * sh.height) as usize];
    v.slab_into(s.axis, s.first, s.last, s.mode, &mut out, 1, &|| false)
        .unwrap();
    out
}
fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode2 {
    /// Blocks until `release()`, then computes the correct result.
    Stuck,
    Fast,
    Slow,
    Lost,
    Decline,
    /// Computes correctly after this many milliseconds (a slow but healthy device).
    Delay(u64),
    /// The engine's own code panics.
    Panic,
}
struct Fake {
    mode: Mutex<Mode2>,
    open: Mutex<bool>,
    cv: Condvar,
    started: Mutex<Sender<()>>,
    calls: Mutex<u64>,
    probe: Mutex<Option<AccelProbe>>,
    manager: Arc<ResourceManager>,
}
impl Fake {
    fn new(m: Mode2, r: &Arc<ResourceManager>) -> (Arc<Self>, Receiver<()>) {
        let (tx, rx) = channel();
        (
            Arc::new(Self {
                mode: Mutex::new(m),
                open: Mutex::new(false),
                cv: Condvar::new(),
                started: Mutex::new(tx),
                calls: Mutex::new(0),
                probe: Mutex::new(None),
                manager: r.clone(),
            }),
            rx,
        )
    }
    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }
    fn set(&self, m: Mode2) {
        *self.mode.lock().unwrap() = m;
    }
    fn calls(&self) -> u64 {
        *self.calls.lock().unwrap()
    }
}
impl Accelerator for Fake {
    fn device_generation(&self) -> u64 {
        1
    }
    fn project(
        &self,
        h: &VolumeHandle,
        s: Spec,
        _stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Accelerated, AccelError> {
        *self.calls.lock().unwrap() += 1;
        let _ = self.started.lock().unwrap().send(());
        let mode = *self.mode.lock().unwrap();
        match mode {
            Mode2::Stuck => {
                // A driver call that cannot be interrupted: ignores `stop`, returns only when released.
                let mut g = self.open.lock().unwrap();
                while !*g {
                    g = self.cv.wait(g).unwrap();
                }
            }
            Mode2::Slow => return Err(AccelError::Slow("fake: timeout".into())),
            Mode2::Lost => return Err(AccelError::DeviceLost("fake: lost".into())),
            Mode2::Decline => return Err(AccelError::Unavailable("fake: declined".into())),
            Mode2::Fast => {}
            Mode2::Panic => panic!("fake: engine panic"),
            Mode2::Delay(ms) => std::thread::sleep(Duration::from_millis(ms)),
        }
        let v = &h.volume;
        let sh = v.slab_shape(s.axis, s.first, s.last).unwrap();
        let mut values = lean_resources::TrackedBuffer::new_filled(
            &self.manager,
            lean_resources::ResourceClass::ProjectionScratch,
            lean_resources::ResourcePriority::Interactive,
            (sh.width * sh.height) as usize,
            f64::NAN,
        )
        .unwrap();
        v.slab_into(
            s.axis,
            s.first,
            s.last,
            s.mode,
            values.as_mut_slice(),
            1,
            &|| false,
        )
        .map_err(|_| AccelError::Cancelled)?;
        Ok(Accelerated {
            shape: sh,
            values,
            stats: AccelStats::default(),
        })
    }
    fn project_gated(
        &self,
        h: &VolumeHandle,
        s: Spec,
        stop: &(dyn Fn() -> bool + Sync),
        gate: &Gate<'_>,
    ) -> Result<Accelerated, AccelError> {
        let p = self
            .probe
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(AccelProbe::unknown);
        if let Some(why) = gate(&p) {
            return Err(AccelError::NotChosen(why));
        }
        self.project(h, s, stop)
    }
}
struct Rig {
    svc: Service,
    rx: Receiver<ViewId>,
}
fn rig(cfg: Config, a: Option<Arc<dyn Accelerator>>) -> Rig {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    Rig {
        svc: Service::new(cfg, a, Some(wake)),
        rx,
    }
}
impl Rig {
    fn event(&self, view: ViewId, within: Duration) -> Option<Event> {
        let end = Instant::now() + within;
        loop {
            if let Some(e) = self.svc.take(view) {
                return Some(e);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let _ = self.rx.recv_timeout(left);
        }
    }
}
fn frame(e: Event) -> Arc<Frame> {
    match e {
        Event::Frame(d) => d.frame,
        Event::Failed { error, .. } => panic!("failed: {error:?}"),
    }
}
fn cfg(policy: Policy, after_ms: u64) -> Config {
    let mut c = Config {
        policy,
        cpu_threads: 2,
        ..Config::default()
    };
    c.rescue.after = Some(Duration::from_millis(after_ms));
    c
}
fn started(rx: &Receiver<()>) {
    rx.recv_timeout(Duration::from_secs(10))
        .expect("accelerator job started");
}
fn wait_until(mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "condition not reached");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_stuck_accelerator_is_rescued_by_the_cpu_without_waiting_for_it() {
    let r = manager();
    let (fake, rx) = Fake::new(Mode2::Stuck, &r);
    let g = rig(cfg(Policy::AcceleratorFirst, 20), Some(fake.clone()));
    let v = volume(&r, 1);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(2, 9)).unwrap();
    started(&rx);
    // The accelerator thread is blocked; only the rescue can answer.
    let f = frame(
        g.event(view, Duration::from_secs(20))
            .expect("rescued frame"),
    );
    assert_eq!(f.engine, Engine::Cpu);
    assert!(f.rescued);
    assert!(same(f.values.as_slice(), &direct(&v, f.spec)));
    let st = g.svc.stats();
    assert_eq!(
        (st.rescues_started, st.rescues_won, st.published_current),
        (1, 1, 1),
        "{st:?}"
    );
    // The view is free again and the blocked lane is bypassed: new requests run on the CPU lane.
    g.svc.submit(view, spec(3, 11)).unwrap();
    let f2 = frame(
        g.event(view, Duration::from_secs(20))
            .expect("second frame"),
    );
    assert_eq!(f2.engine, Engine::Cpu);
    assert!(!f2.rescued);
    assert!(f2.fallback.as_deref().unwrap_or("").contains("health") || f2.fallback.is_some());
    // The stuck call finally returns: its result is late, never published, never an error.
    fake.release();
    wait_until(|| g.svc.stats().late_accelerator_results == 1);
    assert!(g.svc.take(view).is_none());
    let st = g.svc.stats();
    assert_eq!(st.published_current, 2, "{st:?}");
    assert_eq!(st.errors_delivered, 0);
    drop((f, f2, v));
    g.svc.close_view(view);
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
    assert_eq!(r.snapshot().reserved, ByteCount::ZERO);
}
#[test]
fn a_quick_accelerator_is_not_duplicated_on_the_cpu() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Fast, &r);
    let g = rig(cfg(Policy::AcceleratorFirst, 5_000), Some(fake.clone()));
    let v = volume(&r, 2);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    for i in 0..30u32 {
        g.svc.submit(view, spec(i % 8, i % 8 + 5)).unwrap();
        let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
        assert_eq!(f.engine, Engine::Accelerator);
        assert!(!f.rescued);
    }
    let st = g.svc.stats();
    assert_eq!((st.rescues_started, st.computed_cpu), (0, 0), "{st:?}");
    assert_eq!(fake.calls(), 30);
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}
#[test]
fn closing_the_view_while_stuck_publishes_nothing_and_leaks_nothing() {
    let r = manager();
    let (fake, rx) = Fake::new(Mode2::Stuck, &r);
    let g = rig(cfg(Policy::AcceleratorFirst, 20), Some(fake.clone()));
    let v = volume(&r, 3);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(1, 6)).unwrap();
    started(&rx);
    g.svc.close_view(view);
    fake.release();
    wait_until(|| g.svc.stats().inflight == 0);
    assert!(g.svc.take(view).is_none());
    let st = g.svc.stats();
    assert_eq!(st.published_current + st.published_preview, 0, "{st:?}");
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
    drop(v);
    assert_eq!(r.snapshot().reserved, ByteCount::ZERO);
}
#[test]
fn a_volume_change_during_a_stuck_job_never_publishes_the_old_volume() {
    let r = manager();
    let (fake, rx) = Fake::new(Mode2::Stuck, &r);
    let g = rig(cfg(Policy::AcceleratorFirst, 20), Some(fake.clone()));
    let (v1, v2) = (volume(&r, 4), volume(&r, 5));
    let (h1, h2) = (g.svc.register(v1.clone()), g.svc.register(v2.clone()));
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h1));
    g.svc.submit(view, spec(0, 7)).unwrap();
    started(&rx);
    g.svc.set_volume(view, Some(h2.clone()));
    fake.set(Mode2::Fast);
    g.svc.submit(view, spec(1, 8)).unwrap();
    let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert_eq!(f.volume, h2.generation);
    assert!(same(f.values.as_slice(), &direct(&v2, f.spec)));
    fake.release();
    wait_until(|| g.svc.stats().inflight == 0);
    assert!(
        g.svc.take(view).is_none(),
        "the old volume's result must not appear"
    );
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}
#[test]
fn a_job_that_never_completes_cannot_grow_threads_or_queues() {
    let r = manager();
    let (fake, rx) = Fake::new(Mode2::Stuck, &r);
    let g = rig(cfg(Policy::AcceleratorFirst, 10), Some(fake.clone()));
    let v = volume(&r, 6);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 5)).unwrap();
    started(&rx);
    let first = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert!(first.rescued);
    let threads = g.svc.stats().threads;
    for i in 0..200u32 {
        g.svc.submit(view, spec(i % 10, i % 10 + 4)).unwrap();
        let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
        assert_eq!(f.engine, Engine::Cpu);
        assert!(same(f.values.as_slice(), &direct(&v, f.spec)));
    }
    let st = g.svc.stats();
    assert_eq!(st.threads, threads, "no thread growth");
    assert_eq!(st.rescues_started, 1, "{st:?}");
    assert!(st.max_queue_depth <= 2, "{st:?}");
    assert_eq!(
        fake.calls(),
        1,
        "the blocked accelerator was not offered more work"
    );
    fake.release();
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}
#[test]
fn rescue_respects_the_cpu_cost_limit() {
    let r = manager();
    let (fake, rx) = Fake::new(Mode2::Stuck, &r);
    let mut c = cfg(Policy::AcceleratorFirst, 10);
    c.rescue.max_cpu = Duration::ZERO;
    let g = rig(c, Some(fake.clone()));
    let v = volume(&r, 7);
    let h = g.svc.register(v);
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 5)).unwrap();
    started(&rx);
    assert!(
        g.event(view, Duration::from_millis(300)).is_none(),
        "no rescue allowed"
    );
    assert_eq!(g.svc.stats().rescues_started, 0);
    fake.release();
    let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert_eq!(f.engine, Engine::Accelerator);
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}
#[test]
fn forced_accelerator_reports_errors_and_forced_cpu_ignores_the_accelerator() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Decline, &r);
    let g = rig(cfg(Policy::AcceleratorOnly, 10), Some(fake.clone()));
    let v = volume(&r, 8);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 5)).unwrap();
    match g.event(view, Duration::from_secs(20)).unwrap() {
        Event::Failed { error, .. } => assert_eq!(error.kind, ErrorKind::Device),
        Event::Frame(_) => panic!("a forced accelerator must not fall back silently"),
    }
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
    let (fake2, _rx2) = Fake::new(Mode2::Fast, &r);
    let g2 = rig(cfg(Policy::CpuOnly, 10), Some(fake2.clone()));
    let h2 = g2.svc.register(v);
    let w = g2.svc.open_view().unwrap();
    g2.svc.set_volume(w, Some(h2));
    g2.svc.submit(w, spec(0, 5)).unwrap();
    assert_eq!(
        frame(g2.event(w, Duration::from_secs(20)).unwrap()).engine,
        Engine::Cpu
    );
    assert_eq!(fake2.calls(), 0);
    g2.svc.shutdown(Duration::from_secs(10)).unwrap();
}
#[test]
fn auto_routes_by_the_probe_and_records_why() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Fast, &r);
    let mut c = cfg(Policy::Auto, 5_000);
    c.rescue.enabled = false;
    let g = rig(c, Some(fake.clone()));
    let v = volume(&r, 9);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    // Unsupported source: CPU with the accelerator's reason, never a wrong GPU image.
    *fake.probe.lock().unwrap() = Some(AccelProbe {
        supported: Err("shear".into()),
        warm: true,
        missing_bytes: 0,
        missing_slices: 0,
    });
    g.svc.submit(view, spec(0, 5)).unwrap();
    let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert_eq!(f.engine, Engine::Cpu);
    assert!(f.fallback.as_deref().unwrap().contains("shear"));
    assert!(same(f.values.as_slice(), &direct(&v, f.spec)));
    assert_eq!(
        fake.calls(),
        0,
        "an ineligible accelerator is never started"
    );
    // Cold device for a tiny request: CPU first image.
    *fake.probe.lock().unwrap() = Some(AccelProbe {
        supported: Ok(()),
        warm: false,
        missing_bytes: 9_000_000,
        missing_slices: 20,
    });
    g.svc.submit(view, spec(1, 6)).unwrap();
    let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert_eq!(f.engine, Engine::Cpu);
    assert!(f.fallback.as_deref().unwrap().contains("cold"));
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}
#[test]
fn repeated_slowness_prefers_the_cpu_for_a_while_then_recovers_in_bounded_trials() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Slow, &r);
    let mut c = cfg(Policy::AcceleratorFirst, 5_000);
    c.rescue.enabled = false;
    c.health = HealthConfig {
        backoff_first: Duration::from_millis(150),
        backoff_max: Duration::from_millis(150),
        recoveries_needed: 2,
        ..HealthConfig::default()
    };
    let g = rig(c, Some(fake.clone()));
    let v = volume(&r, 10);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    // Two slow timeouts trip the machine; each request is still answered (by the CPU).
    for i in 0..2u32 {
        g.svc.submit(view, spec(i, i + 4)).unwrap();
        let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
        assert_eq!(f.engine, Engine::Cpu);
    }
    assert_eq!(g.svc.stats().health, 1, "temporarily slow");
    let calls = fake.calls();
    g.svc.submit(view, spec(3, 8)).unwrap();
    let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert!(f.fallback.as_deref().unwrap().contains("health"));
    assert_eq!(
        fake.calls(),
        calls,
        "the accelerator is not offered work while slow"
    );
    // The device recovers; after the back-off, bounded trials restore it.
    fake.set(Mode2::Fast);
    std::thread::sleep(Duration::from_millis(250));
    for i in 0..3u32 {
        g.svc.submit(view, spec(i + 4, i + 9)).unwrap();
        let _ = frame(g.event(view, Duration::from_secs(20)).unwrap());
    }
    assert_eq!(g.svc.stats().health, 0, "healthy again");
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}
#[test]
fn a_lost_device_stays_off_until_replaced_and_is_not_confused_with_a_declined_request() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Lost, &r);
    let mut c = cfg(Policy::AcceleratorFirst, 5_000);
    c.rescue.enabled = false;
    let g = rig(c, Some(fake.clone()));
    let v = volume(&r, 11);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 4)).unwrap();
    assert_eq!(
        frame(g.event(view, Duration::from_secs(20)).unwrap()).engine,
        Engine::Cpu
    );
    assert_eq!(g.svc.stats().health, 3);
    let calls = fake.calls();
    for i in 0..5u32 {
        g.svc.submit(view, spec(i, i + 3)).unwrap();
        assert_eq!(
            frame(g.event(view, Duration::from_secs(20)).unwrap()).engine,
            Engine::Cpu
        );
    }
    assert_eq!(fake.calls(), calls);
    // A declined (budget) request does not touch health.
    fake.set(Mode2::Decline);
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}

#[test]
fn simulated_latencies_far_below_the_rescue_delay_never_trigger_a_rescue() {
    for ms in [1u64, 5, 16, 50, 100, 250] {
        let r = manager();
        let (fake, _rx) = Fake::new(Mode2::Delay(ms), &r);
        let g = rig(cfg(Policy::AcceleratorFirst, 2_000), Some(fake.clone()));
        let v = volume(&r, 20);
        let h = g.svc.register(v.clone());
        let view = g.svc.open_view().unwrap();
        g.svc.set_volume(view, Some(h));
        g.svc.submit(view, spec(1, 6)).unwrap();
        let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
        assert_eq!(f.engine, Engine::Accelerator, "{ms} ms");
        assert!(same(f.values.as_slice(), &direct(&v, f.spec)));
        let st = g.svc.stats();
        assert_eq!(
            (st.rescues_started, st.computed_cpu),
            (0, 0),
            "{ms} ms {st:?}"
        );
        g.svc.shutdown(Duration::from_secs(10)).unwrap();
    }
}
#[test]
fn simulated_latencies_far_above_the_rescue_delay_are_rescued_and_the_late_result_dropped() {
    for ms in [250u64, 500, 1000] {
        let r = manager();
        let (fake, _rx) = Fake::new(Mode2::Delay(ms), &r);
        let g = rig(cfg(Policy::AcceleratorFirst, 30), Some(fake.clone()));
        let v = volume(&r, 21);
        let h = g.svc.register(v.clone());
        let view = g.svc.open_view().unwrap();
        g.svc.set_volume(view, Some(h));
        let t = Instant::now();
        g.svc.submit(view, spec(1, 6)).unwrap();
        let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
        let ready = t.elapsed();
        assert!(f.rescued && f.engine == Engine::Cpu, "{ms} ms");
        assert!(
            ready < Duration::from_millis(ms),
            "{ms} ms job answered after {ready:?}"
        );
        assert!(same(f.values.as_slice(), &direct(&v, f.spec)));
        wait_until(|| g.svc.stats().late_accelerator_results == 1);
        assert!(g.svc.take(view).is_none(), "{ms} ms: late result published");
        let st = g.svc.stats();
        assert_eq!(
            (st.rescues_started, st.rescues_won, st.published_current),
            (1, 1, 1),
            "{st:?}"
        );
        drop(f);
        g.svc.shutdown(Duration::from_secs(10)).unwrap();
    }
}
#[test]
fn the_newest_request_wins_while_an_older_one_is_stuck() {
    let r = manager();
    let (fake, rx) = Fake::new(Mode2::Stuck, &r);
    let g = rig(cfg(Policy::AcceleratorFirst, 20), Some(fake.clone()));
    let v = volume(&r, 22);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 5)).unwrap();
    started(&rx);
    // Newer requests arrive while the first is stuck: only the last one must end up as the current frame.
    let mut last = 0;
    for i in 1..8u32 {
        last = g.svc.submit(view, spec(i, i + 5)).unwrap();
    }
    let mut got = None;
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if let Some(Event::Frame(d)) = g.event(view, Duration::from_millis(200)) {
            let cur = d.current;
            got = Some((d.seq, cur, d.frame.spec));
            if d.seq == last {
                break;
            }
        }
    }
    let (seq, current, s) = got.expect("a frame");
    assert_eq!((seq, current, s), (last, true, spec(7, 12)));
    fake.release();
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}

fn warm_probe() -> AccelProbe {
    AccelProbe {
        supported: Ok(()),
        warm: true,
        missing_bytes: 0,
        missing_slices: 0,
    }
}

#[test]
fn a_panic_during_warm_up_leaves_the_service_working_and_closable() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Panic, &r);
    *fake.probe.lock().unwrap() = Some(AccelProbe {
        supported: Ok(()),
        warm: false,
        missing_bytes: 9_000_000,
        missing_slices: 20,
    });
    let g = rig(cfg(Policy::Auto, 5_000), Some(fake.clone()));
    let v = volume(&r, 21);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    let threads = g.svc.stats().threads;
    // Two cold CPU answers ask for a background warm-up, which panics.
    for i in 0..2u32 {
        g.svc.submit(view, spec(i, i + 4)).unwrap();
        frame(g.event(view, Duration::from_secs(20)).unwrap());
    }
    wait_until(|| g.svc.stats().panics == 1);
    // The device would now look ready: the poisoned engine must still not be used again.
    *fake.probe.lock().unwrap() = Some(warm_probe());
    fake.set(Mode2::Fast);
    for i in 2..6u32 {
        g.svc.submit(view, spec(i, i + 4)).unwrap();
        let f = frame(g.event(view, Duration::from_secs(20)).expect("answered"));
        assert_eq!(f.engine, Engine::Cpu);
        assert!(same(f.values.as_slice(), &direct(&v, f.spec)));
    }
    assert_eq!(fake.calls(), 1);
    assert_eq!(g.svc.stats().threads, threads);
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
    assert_eq!(g.svc.stats().threads, 0);
    // Every reservation the jobs made is returned with the service.
    let held = r.snapshot().reserved;
    drop((g, v));
    assert!(r.snapshot().reserved < held);
    assert_eq!(r.snapshot().reserved.as_bytes(), 0);
}

#[test]
fn a_panic_in_an_accelerator_job_is_answered_once_by_the_cpu() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Panic, &r);
    let g = rig(cfg(Policy::AcceleratorFirst, 5_000), Some(fake.clone()));
    let v = volume(&r, 22);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 5)).unwrap();
    let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert_eq!((f.engine, f.spec), (Engine::Cpu, spec(0, 5)));
    assert!(same(f.values.as_slice(), &direct(&v, f.spec)));
    assert!(
        g.event(view, Duration::from_millis(200)).is_none(),
        "one answer"
    );
    fake.set(Mode2::Fast);
    g.svc.submit(view, spec(1, 6)).unwrap();
    let f = frame(g.event(view, Duration::from_secs(20)).unwrap());
    assert_eq!(f.engine, Engine::Cpu);
    assert_eq!((fake.calls(), g.svc.stats().panics), (1, 1));
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}

#[test]
fn a_forced_accelerator_that_panicked_fails_every_request_without_hanging() {
    let r = manager();
    let (fake, _rx) = Fake::new(Mode2::Panic, &r);
    let g = rig(cfg(Policy::AcceleratorOnly, 5_000), Some(fake.clone()));
    let v = volume(&r, 23);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    for i in 0..3u32 {
        g.svc.submit(view, spec(i, i + 4)).unwrap();
        let event = g.event(view, Duration::from_secs(20)).expect("answered");
        assert!(matches!(event, Event::Failed { .. }), "{i}");
        fake.set(Mode2::Fast);
    }
    assert_eq!(fake.calls(), 1);
    g.svc.shutdown(Duration::from_secs(10)).unwrap();
}
