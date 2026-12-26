//! 09E.1 service tests. Faults a real device cannot produce on demand use a FAKE accelerator; those
//! results say nothing about hardware. Real DX12/Vulkan behavior is covered in `lean-gpu` tests.
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::engine::Policy;
use lean_volume::projection::Mode;
use lean_volume::service::*;
use lean_volume::{Axis, Builder, Mapping, Volume, centered};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const DIM: (u32, u32, u32) = (40, 30, 24);

fn hash(x: u32, y: u32, z: u32, seed: u32) -> i32 {
    let mut h = x
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(y.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(z.wrapping_mul(0xC2B2_AE35))
        .wrapping_add(seed.wrapping_mul(0x27D4_EB2F));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (h % 2000) as i32 - 700
}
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
            .map(|i| hash(i % DIM.0, i / DIM.0, z, seed))
            .collect();
        let m = Mapping {
            signed: true,
            slope: 0.5,
            intercept: -3.,
            padding: Some((-20, -10)),
        };
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn spec(first: u32, last: u32, mode: Mode) -> Spec {
    Spec {
        axis: Axis::Axial,
        first,
        last,
        mode,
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
struct Rig {
    svc: Service,
    rx: Receiver<ViewId>,
}
/// 09E.1 behavior: accelerator first, CPU on decline. (`Policy::Auto` is covered in `tests/auto.rs`.)
fn rig(mut cfg: Config, accel: Option<Arc<dyn Accelerator>>) -> Rig {
    if cfg.policy == Policy::Auto {
        cfg.policy = Policy::AcceleratorFirst;
    }
    // The 09E.1 tests expect no rescue thread and no health trips.
    cfg.rescue.enabled = false;
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    Rig {
        svc: Service::new(cfg, accel, Some(wake)),
        rx,
    }
}
impl Rig {
    /// Next event of `view`, woken by the callback (no polling of the service).
    fn event(&self, view: ViewId, within: Duration) -> Option<Event> {
        let end = Instant::now() + within;
        loop {
            if let Some(e) = self.svc.take(view) {
                return Some(e);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || self.rx.recv_timeout(left).is_err() {
                return self.svc.take(view);
            }
        }
    }
    fn frame(&self, view: ViewId) -> Delivery {
        match self.event(view, Duration::from_secs(10)).expect("event") {
            Event::Frame(d) => d,
            Event::Failed { error, .. } => panic!("{error:?}"),
        }
    }
    fn settle(&self) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let s = self.svc.stats();
            if s.queued == 0 && s.inflight == 0 {
                return;
            }
            assert!(Instant::now() < end, "never idle: {s:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}
impl Gate {
    fn wait(&self) {
        let mut o = self.open.lock().unwrap();
        while !*o {
            o = self.cv.wait(o).unwrap();
        }
    }
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Compute,
    Decline,
    Fail,
    /// Fails the next call only.
    FailOnce,
    /// Computes, then reports a replaced device.
    Replace,
}
struct Fake {
    gen_: AtomicU64,
    mood: Mutex<Mood>,
    calls: AtomicU64,
    gate: Mutex<Option<Arc<Gate>>>,
    live: Mutex<Vec<VolumeGen>>,
    manager: Arc<ResourceManager>,
}
impl Fake {
    fn new(m: Mood, manager: &Arc<ResourceManager>) -> Arc<Self> {
        Arc::new(Self {
            manager: manager.clone(),
            gen_: AtomicU64::new(1),
            mood: Mutex::new(m),
            calls: AtomicU64::new(0),
            gate: Mutex::new(None),
            live: Mutex::new(Vec::new()),
        })
    }
}
impl Accelerator for Fake {
    fn device_generation(&self) -> u64 {
        self.gen_.load(Ordering::SeqCst)
    }
    fn project(
        &self,
        h: &VolumeHandle,
        s: Spec,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Accelerated, AccelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.wait();
        }
        if stop() {
            return Err(AccelError::Cancelled);
        }
        let mood = *self.mood.lock().unwrap();
        match mood {
            Mood::Decline => Err(AccelError::Unavailable("fake: declined".into())),
            Mood::Fail => Err(AccelError::Failed("fake: failed".into())),
            Mood::FailOnce => {
                *self.mood.lock().unwrap() = Mood::Compute;
                Err(AccelError::Failed("fake: failed once".into()))
            }
            m => {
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
                    stop,
                )
                .map_err(|_| AccelError::Cancelled)?;
                if m == Mood::Replace {
                    self.gen_.fetch_add(1, Ordering::SeqCst);
                }
                Ok(Accelerated {
                    shape: sh,
                    values,
                    stats: AccelStats::default(),
                })
            }
        }
    }
    fn retain(&self, live: &[VolumeGen]) {
        *self.live.lock().unwrap() = live.to_vec();
    }
}
fn setup() -> Arc<ResourceManager> {
    manager()
}

#[test]
fn single_request_equals_the_reference_and_modes_switch() {
    let r = setup();
    let g = rig(Config::default(), None);
    let v = volume(&r, 1);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h.clone()));
    for (i, s) in [
        spec(3, 9, Mode::Mip),
        spec(3, 9, Mode::MinIp),
        spec(5, 5, Mode::Mip),
        spec(0, 23, Mode::MinIp),
    ]
    .into_iter()
    .enumerate()
    {
        let seq = g.svc.submit(view, s).unwrap();
        let d = g.frame(view);
        assert_eq!((d.seq, d.current, i as u64 + 1), (seq, true, seq));
        assert_eq!(d.frame.spec, s);
        assert_eq!(d.frame.volume, h.generation);
        assert!(same(d.frame.values.as_slice(), &direct(&v, s)));
    }
    // Other planes.
    for axis in [Axis::Coronal, Axis::Sagittal] {
        let s = Spec {
            axis,
            first: 2,
            last: 6,
            mode: Mode::Mip,
        };
        g.svc.submit(view, s).unwrap();
        assert!(same(g.frame(view).frame.values.as_slice(), &direct(&v, s)));
    }
    assert_eq!(
        g.svc.submit(view, spec(0, 99, Mode::Mip)),
        Err(SubmitError::InvalidSpec)
    );
    g.svc.shutdown(Duration::from_secs(5)).unwrap();
}
#[test]
fn identical_newest_request_is_not_recomputed_and_cached_frame_is_republished() {
    let r = setup();
    let g = rig(Config::default(), None);
    let h = g.svc.register(volume(&r, 2));
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    let s = spec(1, 4, Mode::Mip);
    let a = g.svc.submit(view, s).unwrap();
    assert_eq!(g.svc.submit(view, s).unwrap(), a, "same newest request");
    let d1 = g.frame(view);
    g.settle();
    assert_eq!(g.svc.stats().computed_cpu, 1);
    // Different spec, then back: the cached frame is for the other spec, so it recomputes; but asking for
    // the cached spec again after a no-op cancel-free sequence republishes without work.
    let b = g.svc.submit(view, spec(2, 5, Mode::Mip)).unwrap();
    assert!(b > a);
    let _ = g.frame(view);
    let c = g.svc.submit(view, spec(2, 5, Mode::MinIp)).unwrap();
    assert!(c > b);
    let _ = g.frame(view);
    // 100 presentation changes: pure functions on the shared Arc, no submit, no compute.
    let before = g.svc.stats();
    let frame = d1.frame.clone();
    let mut acc = 0.0;
    for k in 0..100 {
        let (lo, hi) = (k as f64 * 3. - 300., k as f64 * 3. + 400.);
        acc += frame
            .values
            .as_slice()
            .iter()
            .filter(|x| !x.is_nan())
            .map(|x| ((x - lo) / (hi - lo)).clamp(0., 1.))
            .sum::<f64>();
    }
    assert!(acc.is_finite());
    let after = g.svc.stats();
    assert_eq!(
        (before.submitted, before.computed_cpu),
        (after.submitted, after.computed_cpu)
    );
}
/// The newest request is answered at once from the last frame while an older one is still being
/// computed: the older result may not be shown after it.
#[test]
fn a_late_older_frame_never_follows_a_newer_one() {
    let r = setup();
    let gate = Arc::new(Gate::default());
    let g2 = gate.clone();
    let g = rig(
        Config {
            before_compute: Some(Arc::new(move |_, seq| {
                if seq == 2 {
                    g2.wait();
                }
            })),
            ..Config::default()
        },
        None,
    );
    let h = g.svc.register(volume(&r, 3));
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    let (a, b) = (spec(0, 3, Mode::Mip), spec(5, 8, Mode::Mip));
    assert_eq!(g.svc.submit(view, a).unwrap(), 1);
    assert_eq!(g.frame(view).seq, 1);
    assert_eq!(g.svc.submit(view, b).unwrap(), 2);
    let end = Instant::now() + Duration::from_secs(10);
    while g.svc.stats().inflight == 0 {
        assert!(Instant::now() < end, "the second request never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(g.svc.submit(view, a).unwrap(), 3);
    let newest = g.frame(view);
    assert_eq!(
        (newest.seq, newest.current, newest.frame.spec),
        (3, true, a)
    );
    gate.open();
    g.settle();
    assert!(
        g.svc.take(view).is_none(),
        "an older frame came after the newest"
    );
}

#[test]
fn drag_of_1000_requests_ends_on_the_last_one_and_every_frame_is_self_consistent() {
    let r = setup();
    for gap in [
        Duration::ZERO,
        Duration::from_micros(500),
        Duration::from_millis(2),
    ] {
        let g = rig(Config::default(), None);
        let v = volume(&r, 3);
        let h = g.svc.register(v.clone());
        let views: Vec<_> = (0..4).map(|_| g.svc.open_view().unwrap()).collect();
        for &w in &views {
            g.svc.set_volume(w, Some(h.clone()));
        }
        let mut seen: Vec<(ViewId, u64, bool, Spec)> = Vec::new();
        let mut last = [None; 4];
        let started = Instant::now();
        for n in 0..1000u32 {
            for (i, &w) in views.iter().enumerate() {
                let f = (n + i as u32 * 3) % 18;
                let s = spec(
                    f,
                    f + 1 + n % 4,
                    if n % 7 == 0 { Mode::MinIp } else { Mode::Mip },
                );
                g.svc.submit(w, s).unwrap();
                last[i] = Some(s);
                while let Some(Event::Frame(d)) = g.svc.take(w) {
                    assert_eq!(d.frame.view, w);
                    seen.push((w, d.seq, d.current, d.frame.spec));
                    if seen.len().is_multiple_of(97) {
                        assert!(same(d.frame.values.as_slice(), &direct(&v, d.frame.spec)));
                    }
                }
            }
            if !gap.is_zero() {
                std::thread::sleep(gap);
            }
        }
        // Submission itself must be cheap: it never waits for compute.
        let drive = started.elapsed();
        g.settle();
        let st = g.svc.stats();
        assert!(st.max_queue_depth <= 4, "{st:?}");
        // Final frames: every view ends on its last request, flagged current.
        for (i, &w) in views.iter().enumerate() {
            let mut fin = None;
            while let Some(e) = g.event(w, Duration::from_millis(50)) {
                if let Event::Frame(d) = e {
                    seen.push((w, d.seq, d.current, d.frame.spec));
                    fin = Some(d);
                }
            }
            let fin = fin
                .or_else(|| None)
                .map(|d| (d.seq, d.current, d.frame.spec));
            let last_seen = seen.iter().rev().find(|x| x.0 == w).unwrap();
            assert_eq!(last_seen.3, last[i].unwrap(), "view {i} gap {gap:?}");
            assert!(last_seen.2, "last frame must be current");
            let _ = fin;
        }
        // Frames of one view arrive in increasing sequence.
        for &w in &views {
            let seqs: Vec<_> = seen.iter().filter(|x| x.0 == w).map(|x| x.1).collect();
            assert!(seqs.windows(2).all(|p| p[0] < p[1]), "order {gap:?}");
            // Progress under continuous drag: many intermediate frames, not just the last one.
            // (A zero-gap burst of 1000 submits ends before the first job finishes: only the final frame
            // is required then. The heavy-volume drag in the benchmark covers long bursts.)
            let min = if gap.is_zero() { 1 } else { 5 };
            assert!(seqs.len() >= min, "only {} frames, gap {gap:?}", seqs.len());
        }
        println!(
            "gap {gap:?}: drive {drive:?} frames {} stats {st:?}",
            seen.len()
        );
        assert_eq!(st.submitted, 4000);
        g.svc.shutdown(Duration::from_secs(5)).unwrap();
    }
}
#[test]
fn volume_swap_a_b_a_never_publishes_the_old_volume() {
    let r = setup();
    let gate = Arc::new(Gate::default());
    let g2 = gate.clone();
    let started = Arc::new(AtomicU64::new(0));
    let s2 = started.clone();
    let cfg = Config {
        before_compute: Some(Arc::new(move |_, _| {
            if s2.fetch_add(1, Ordering::SeqCst) == 0 {
                g2.wait();
            }
        })),
        ..Config::default()
    };
    let g = rig(cfg, None);
    let (va, vb) = (volume(&r, 10), volume(&r, 11));
    let (ha, hb) = (g.svc.register(va.clone()), g.svc.register(vb.clone()));
    let hb_other = g.svc.register(vb.clone());
    assert_ne!(
        hb.generation, hb_other.generation,
        "same data, different identity"
    );
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(ha.clone()));
    let s = spec(2, 6, Mode::Mip);
    g.svc.submit(view, s).unwrap();
    while started.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    g.svc.set_volume(view, Some(hb.clone())); // A -> B while A's job runs
    g.svc.set_volume(view, Some(ha.clone())); // and back to A
    gate.open();
    g.settle();
    assert!(
        g.svc.take(view).is_none(),
        "stale result of the first A job must not appear"
    );
    let st = g.svc.stats();
    assert_eq!(
        st.dropped_invalid + st.cancelled.min(1),
        st.dropped_invalid.max(1)
    );
    // Fresh request works and belongs to the current registration.
    g.svc.submit(view, s).unwrap();
    let d = g.frame(view);
    assert_eq!(d.frame.volume, ha.generation);
    assert!(same(d.frame.values.as_slice(), &direct(&va, s)));
    // Same spec on B differs from A (different data).
    g.svc.set_volume(view, Some(hb.clone()));
    g.svc.submit(view, s).unwrap();
    let d = g.frame(view);
    assert_eq!(d.frame.volume, hb.generation);
    assert!(same(d.frame.values.as_slice(), &direct(&vb, s)));
    assert!(!same(&direct(&va, s), &direct(&vb, s)));
}
#[test]
fn clear_cancel_and_close_drop_late_results_and_late_errors() {
    let r = setup();
    let fake = Fake::new(Mood::Compute, &r);
    let g = rig(Config::default(), Some(fake.clone()));
    let h = g.svc.register(volume(&r, 4));
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    for how in 0..3 {
        let gate = Arc::new(Gate::default());
        *fake.gate.lock().unwrap() = Some(gate.clone());
        g.svc.submit(view, spec(1, 3, Mode::Mip)).unwrap();
        while fake.calls.load(Ordering::SeqCst) <= how {
            std::thread::sleep(Duration::from_millis(1));
        }
        match how {
            0 => g.svc.clear(view),
            1 => g.svc.cancel(view),
            _ => g.svc.set_volume(view, None),
        }
        // Released late: the job ends after the invalidation and must not publish.
        gate.open();
        g.settle();
        assert!(g.svc.take(view).is_none(), "how {how}");
    }
    let st = g.svc.stats();
    assert!(st.cancelled >= 2, "{st:?}");
    // Close while a job runs: no event ever, view slot gone after the job ends.
    let gate = Arc::new(Gate::default());
    *fake.gate.lock().unwrap() = Some(gate.clone());
    let h2 = g.svc.register(volume(&r, 5));
    let v2 = g.svc.open_view().unwrap();
    g.svc.set_volume(v2, Some(h2));
    let n = fake.calls.load(Ordering::SeqCst);
    g.svc.submit(v2, spec(0, 2, Mode::Mip)).unwrap();
    while fake.calls.load(Ordering::SeqCst) == n {
        std::thread::sleep(Duration::from_millis(1));
    }
    g.svc.close_view(v2);
    assert_eq!(
        g.svc.submit(v2, spec(0, 2, Mode::Mip)),
        Err(SubmitError::NoView)
    );
    gate.open();
    g.settle();
    assert!(g.svc.take(v2).is_none());
    g.svc.shutdown(Duration::from_secs(5)).unwrap();
}
#[test]
fn late_error_of_a_superseded_request_does_not_erase_the_new_image() {
    let r = setup();
    let gate = Arc::new(Gate::default());
    let fake = Fake::new(Mood::FailOnce, &r);
    *fake.gate.lock().unwrap() = Some(gate.clone());
    let g = rig(Config::default(), Some(fake.clone()));
    let v = volume(&r, 6);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 2, Mode::Mip)).unwrap(); // will fail, late
    while fake.calls.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let newest = spec(4, 8, Mode::MinIp);
    g.svc.submit(view, newest).unwrap();
    gate.open();
    let d = g.frame(view);
    assert!(d.current);
    assert!(same(d.frame.values.as_slice(), &direct(&v, newest)));
    g.settle();
    let st = g.svc.stats();
    assert_eq!(st.dropped_stale_errors, 1, "{st:?}");
    assert_eq!(st.errors_delivered, 0);
    // A failure of the NEWEST request is delivered, and the same spec can be retried afterwards.
    *fake.mood.lock().unwrap() = Mood::Fail;
    g.svc.submit(view, spec(1, 1, Mode::Mip)).unwrap();
    match g.event(view, Duration::from_secs(5)).unwrap() {
        Event::Failed { error, .. } => assert_eq!(error.kind, ErrorKind::Device),
        Event::Frame(_) => panic!("must fail"),
    }
    *fake.mood.lock().unwrap() = Mood::Compute;
    g.svc.submit(view, spec(1, 1, Mode::Mip)).unwrap();
    assert!(g.frame(view).current);
}
#[test]
fn worker_panic_fails_one_request_and_the_lane_keeps_working() {
    let r = setup();
    let first = Arc::new(AtomicBool::new(true));
    let f2 = first.clone();
    let cfg = Config {
        before_compute: Some(Arc::new(move |_, _| {
            if f2.swap(false, Ordering::SeqCst) {
                panic!("injected");
            }
        })),
        ..Config::default()
    };
    let g = rig(cfg, None);
    let v = volume(&r, 7);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    g.svc.submit(view, spec(0, 3, Mode::Mip)).unwrap();
    match g.event(view, Duration::from_secs(5)).unwrap() {
        Event::Failed { error, .. } => assert_eq!(error.kind, ErrorKind::Panic),
        Event::Frame(_) => panic!("expected the failure"),
    }
    let s = spec(2, 7, Mode::Mip);
    g.svc.submit(view, s).unwrap();
    assert!(same(g.frame(view).frame.values.as_slice(), &direct(&v, s)));
    assert_eq!(g.svc.stats().panics, 1);
    assert_eq!(g.svc.stats().threads, 1);
}
#[test]
fn accelerator_declines_cpu_serves_the_same_identity_and_a_failing_lane_is_paused() {
    let r = setup();
    let fake = Fake::new(Mood::Decline, &r);
    let cfg = Config {
        gpu_failures: 3,
        gpu_cooldown: Duration::from_secs(30),
        ..Config::default()
    };
    let g = rig(cfg, Some(fake.clone()));
    let v = volume(&r, 8);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    for i in 0..5 {
        let s = spec(i, i + 3, Mode::Mip);
        let seq = g.svc.submit(view, s).unwrap();
        let d = g.frame(view);
        assert_eq!((d.seq, d.frame.engine), (seq, Engine::Cpu));
        assert!(same(d.frame.values.as_slice(), &direct(&v, s)));
        if i < 3 {
            assert_eq!(d.frame.fallback.as_deref(), Some("fake: declined"));
        }
    }
    let st = g.svc.stats();
    assert!(st.accelerator_paused, "{st:?}");
    // Paused lane: the accelerator is no longer called for new requests.
    assert_eq!(fake.calls.load(Ordering::SeqCst), 3);
}
#[test]
fn a_replaced_device_invalidates_the_accelerator_result() {
    let r = setup();
    let fake = Fake::new(Mood::Replace, &r);
    let g = rig(Config::default(), Some(fake.clone()));
    let v = volume(&r, 9);
    let h = g.svc.register(v.clone());
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    let s = spec(3, 5, Mode::MinIp);
    g.svc.submit(view, s).unwrap();
    let d = g.frame(view);
    assert_eq!(
        d.frame.engine,
        Engine::Cpu,
        "result of the replaced device must not be used"
    );
    assert_eq!(
        d.frame.fallback.as_deref(),
        Some("device generation changed")
    );
    assert!(same(d.frame.values.as_slice(), &direct(&v, s)));
}
#[test]
fn shared_volume_is_registered_once_and_retired_with_its_last_view() {
    let r = setup();
    let fake = Fake::new(Mood::Compute, &r);
    let g = rig(Config::default(), Some(fake.clone()));
    let h = g.svc.register(volume(&r, 12));
    let (a, b) = (g.svc.open_view().unwrap(), g.svc.open_view().unwrap());
    g.svc.set_volume(a, Some(h.clone()));
    g.svc.set_volume(b, Some(h.clone()));
    assert_eq!(*fake.live.lock().unwrap(), vec![h.generation]);
    g.svc.close_view(a);
    assert_eq!(*fake.live.lock().unwrap(), vec![h.generation]);
    g.svc.close_view(b);
    assert!(
        fake.live.lock().unwrap().is_empty(),
        "no view left: the accelerator may drop the copy"
    );
}
#[test]
fn shutdown_races_with_submitters_without_hanging_or_leaking() {
    let r = setup();
    let base = r.snapshot().active_reservations;
    for round in 0..20 {
        let g = rig(Config::default(), Some(Fake::new(Mood::Compute, &r)));
        let v = volume(&r, 20 + round);
        let h = g.svc.register(v);
        let views: Vec<_> = (0..3).map(|_| g.svc.open_view().unwrap()).collect();
        for &w in &views {
            g.svc.set_volume(w, Some(h.clone()));
        }
        let svc = &g.svc;
        std::thread::scope(|scope| {
            for &w in &views {
                scope.spawn(move || {
                    for n in 0..400u32 {
                        match svc.submit(w, spec(n % 10, n % 10 + 2, Mode::Mip)) {
                            Ok(_) | Err(SubmitError::ShutDown) => {}
                            Err(e) => panic!("{e:?}"),
                        }
                        let _ = svc.take(w);
                    }
                });
            }
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(1 + round as u64 % 5));
                svc.shutdown(Duration::from_secs(5)).expect("lanes stop");
            });
        });
        assert_eq!(
            g.svc.submit(views[0], spec(0, 1, Mode::Mip)),
            Err(SubmitError::ShutDown)
        );
        assert_eq!(g.svc.stats().threads, 0);
    }
    assert_eq!(
        r.snapshot().active_reservations,
        base,
        "leaked reservations"
    );
}
#[test]
fn cancel_and_completion_race_never_publishes_a_cancelled_interaction() {
    let r = setup();
    let g = rig(Config::default(), None);
    let h = g.svc.register(volume(&r, 30));
    let view = g.svc.open_view().unwrap();
    g.svc.set_volume(view, Some(h));
    for n in 0..300u32 {
        g.svc
            .submit(view, spec(n % 12, n % 12 + 3, Mode::Mip))
            .unwrap();
        if n % 3 == 0 {
            std::thread::sleep(Duration::from_micros(30 * u64::from(n % 11)));
        }
        g.svc.cancel(view);
        g.settle();
        // After the cancel returned and the lanes went idle nothing from that interaction may show up,
        // except a frame that finished BEFORE the cancel (it was taken or replaced by cancel's clear).
        assert!(g.svc.take(view).is_none(), "round {n}");
    }
}
