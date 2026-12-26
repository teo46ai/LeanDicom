//! Deterministic tests without hardware: fake `Transport`, real `ResourceManager`, strict decode,
//! and CPU render. Expected bytes are generated independently with `to_le_bytes`, NOT from
//! production code.
#[path = "../../lean-render/tests/common/mod.rs"]
mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Rig, Spec, ViewportId};
use lean_decode::FrameHandle;
use lean_gpu::*;
use lean_render::{CpuRenderer, RenderCancellation, RenderMode, RenderOptions, WindowSource};
use lean_resources::{
    ByteCount, ResourceClass, ResourceLimits, ResourceManager, ResourcePriority as P,
    ResourceRequest,
};

const T: Duration = Duration::from_secs(5);
/// Hang guard only; this time is not expected to elapse in passing tests.
const HANG: Duration = Duration::from_secs(10);

type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);

#[derive(Default)]
struct Dev {
    hold: AtomicBool,
    /// Makes the draw produce wrong pixels.
    corrupt: AtomicBool,
    lost: AtomicBool,
    panic_once: AtomicBool,
    readback_times_out: AtomicBool,
    fail: Mutex<Option<GpuError>>,
    gate: Mutex<Option<Gate>>,
    uploads: AtomicUsize,
    draws: AtomicUsize,
    drawn: Mutex<std::collections::HashMap<usize, Vec<u8>>>,
    pending: Mutex<Vec<Completion>>,
}

impl Dev {
    fn finish(&self) {
        for c in self.pending.lock().unwrap().drain(..) {
            c.complete();
        }
    }

    fn set_hold(&self, v: bool) {
        self.hold.store(v, Ordering::SeqCst);
    }

    /// Holds the next upload at a gate: (signals that it has entered, opens the gate).
    fn gate(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered) = mpsc::channel();
        let (open, open_rx) = mpsc::channel();
        *self.gate.lock().unwrap() = Some((entered_tx, open_rx));
        (entered, open)
    }
}

struct Mock(Arc<Dev>, DeviceLimits);

fn le(px: PixelView<'_>) -> Vec<u8> {
    match px {
        PixelView::U8(s) => s.to_vec(),
        PixelView::I8(s) => s.iter().flat_map(|v| v.to_le_bytes()).collect(),
        PixelView::U16(s) => s.iter().flat_map(|v| v.to_le_bytes()).collect(),
        PixelView::I16(s) => s.iter().flat_map(|v| v.to_le_bytes()).collect(),
    }
}

impl Transport for Mock {
    type Texture = Vec<u8>;
    type Staging = ();

    fn limits(&self) -> DeviceLimits {
        self.1
    }
    fn upload(&self, _: &Layout, px: PixelView<'_>) -> Result<Upload<Vec<u8>, ()>, GpuError> {
        let gate = self.0.gate.lock().unwrap().take();
        if let Some((entered, open)) = gate {
            let _ = entered.send(());
            let _ = open.recv_timeout(HANG);
        }
        assert!(
            !self.0.panic_once.swap(false, Ordering::SeqCst),
            "deliberate driver panic"
        );
        if let Some(e) = self.0.fail.lock().unwrap().clone() {
            return Err(e);
        }
        self.0.uploads.fetch_add(1, Ordering::SeqCst);
        let done = Completion::default();
        self.0.pending.lock().unwrap().push(done.clone());
        let texture = le(px);
        self.0
            .drawn
            .lock()
            .unwrap()
            .remove(&(texture.as_ptr() as usize));
        Ok(Upload {
            texture,
            staging: (),
            done,
            timing: UploadTiming::default(),
        })
    }
    fn target(&self, l: &Layout) -> Result<Vec<u8>, GpuError> {
        Ok(vec![0; l.texture_bytes() as usize])
    }
    fn draw(&self, job: &DrawJob<'_, Vec<u8>>) -> Result<Draw, GpuError> {
        let gate = self.0.gate.lock().unwrap().take();
        if let Some((entered, open)) = gate {
            let _ = entered.send(());
            let _ = open.recv_timeout(HANG);
        }
        if let Some(e) = self.0.fail.lock().unwrap().clone() {
            return Err(e);
        }
        let signed = matches!(
            job.raw_layout.format(),
            TransferFormat::R8Sint | TransferFormat::R16Sint
        );
        let out: Vec<u8> = job
            .raw
            .chunks(job.raw_layout.format().bytes_per_pixel() as usize)
            .flat_map(|p| {
                let v = match (p, signed) {
                    ([a], false) => i32::from(*a),
                    ([a], true) => i32::from(*a as i8),
                    ([a, b], false) => i32::from(u16::from_le_bytes([*a, *b])),
                    ([a, b], true) => i32::from(i16::from_le_bytes([*a, *b])),
                    _ => unreachable!(),
                };
                let n = job.target_layout.format().bytes_per_pixel() as usize;
                let i = (v - job.stored_lo) as usize * n;
                job.lut[i..i + n].to_vec()
            })
            .collect();
        let mut out: Vec<u8> = out;
        if self.0.corrupt.load(Ordering::SeqCst) {
            out[1] ^= 1;
        }
        // Because the target is `&Vec`, the fake device result is also stored separately.
        self.0
            .drawn
            .lock()
            .unwrap()
            .insert(job.target.as_ptr() as usize, out);
        self.0.draws.fetch_add(1, Ordering::SeqCst);
        let done = Completion::default();
        self.0.pending.lock().unwrap().push(done.clone());
        Ok(Draw {
            done,
            submit: Duration::ZERO,
        })
    }
    fn readback(
        &self,
        t: &Vec<u8>,
        _: &Layout,
        _: Duration,
        done: &Completion,
    ) -> Result<Vec<u8>, GpuError> {
        self.0.pending.lock().unwrap().push(done.clone());
        if self.0.readback_times_out.load(Ordering::SeqCst) {
            return Err(GpuError::Timeout);
        }
        let drawn = self.0.drawn.lock().unwrap();
        Ok(drawn.get(&(t.as_ptr() as usize)).unwrap_or(t).clone())
    }
    fn poll(&self) {
        if !self.0.hold.load(Ordering::SeqCst) {
            self.0.finish();
        }
    }
    fn wait(&self, max: Duration) {
        self.poll();
        std::thread::sleep(max.min(Duration::from_millis(1)));
    }
    fn is_lost(&self) -> bool {
        self.0.lost.load(Ordering::SeqCst)
    }
}

fn ram(bytes: u64) -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::new(bytes)))
}

struct Fx {
    m: Arc<ResourceManager>,
    c: Arc<GpuCache<Mock>>,
    d: Arc<Dev>,
}

fn fx_on(m: Arc<ResourceManager>, budget: u64, entries: usize, shared: bool) -> Fx {
    let d = Arc::new(Dev::default());
    let limits = DeviceLimits {
        max_texture_dimension_2d: 2048,
        max_buffer_size: 1 << 24,
        shared_memory: shared,
    };
    let c = GpuCache::new(
        Mock(d.clone(), limits),
        m.clone(),
        CacheConfig {
            gpu_budget: budget,
            max_in_flight: 2,
            max_entries: entries,
            ..CacheConfig::default()
        },
    );
    Fx {
        m,
        c: Arc::new(c),
        d,
    }
}

fn fx(budget: u64) -> Fx {
    fx_on(ram(1 << 30), budget, 8, false)
}

/// 8x8 U16: texture 128 bytes, staging 2048 bytes.
fn frame(v: u16) -> SyntheticFrame {
    SyntheticFrame::new(8, 8, SyntheticPixels::U16(vec![v; 64])).unwrap()
}

type Handle = Arc<GpuFrame<Vec<u8>>>;

fn get(f: &Fx, s: &SyntheticFrame) -> Result<(Handle, bool), GpuError> {
    f.c.acquire_synthetic(s, P::Interactive)
}

fn ready(f: &Fx, s: &SyntheticFrame) -> Handle {
    let (g, _) = get(f, s).unwrap();
    f.c.wait(&g, T, &|| false).unwrap();
    g
}

fn reserved(m: &ResourceManager) -> u64 {
    m.snapshot().reserved.as_bytes()
}

fn released(m: &ResourceManager) {
    let s = m.snapshot();
    assert_eq!(
        (s.reserved.as_bytes(), s.active_reservations),
        (0, 0),
        "leaked reservation"
    );
}

#[test]
fn layout_pads_rows_and_rejects_overflow() {
    let l = Layout::new(129, 3, TransferFormat::R16Sint).unwrap();
    assert_eq!(
        (
            l.row_bytes(),
            l.padded_row(),
            l.texture_bytes(),
            l.buffer_bytes()
        ),
        (258, 512, 774, 1536)
    );
    let l = Layout::new(256, 1, TransferFormat::R8Uint).unwrap();
    assert_eq!((l.row_bytes(), l.padded_row()), (256, 256));
    assert_eq!(
        Layout::new(u32::MAX, u32::MAX, TransferFormat::R16Uint),
        Err(GpuError::Overflow)
    );
    assert_eq!(
        Layout::new(0, 1, TransferFormat::R8Uint),
        Err(GpuError::Mismatch)
    );
}

#[test]
fn oversize_and_short_input_rejected_before_any_allocation() {
    let f = fx(1 << 30);
    let wide = SyntheticFrame::new(4096, 1, SyntheticPixels::U8(vec![0; 4096])).unwrap();
    assert!(matches!(
        get(&f, &wide),
        Err(GpuError::TooLarge { limit: 2048, .. })
    ));
    // A source that is missing or has an empty slice can never be set up; the path is the same for
    // empty and full caches.
    for len in [0usize, 1, 63, 65] {
        let r = SyntheticFrame::new(8, 8, SyntheticPixels::U16(vec![0; len]));
        assert_eq!(r.map(|_| ()), Err(GpuError::Mismatch), "{len}");
    }
    assert!(SyntheticFrame::new(0, 8, SyntheticPixels::U8(Vec::new())).is_err());
    assert_eq!(f.d.uploads.load(Ordering::SeqCst), 0);
    assert_eq!(f.c.stats().gpu_peak, 0);
    released(&f.m);
}

#[test]
fn completion_is_separate_from_submission() {
    let f = fx(1024);
    f.d.set_hold(true);
    let (g, _) = get(&f, &frame(1)).unwrap();
    assert!(!g.is_complete() && !f.c.is_publishable(&g));
    assert_eq!(f.c.readback(&g, T).map(|_| ()), Err(GpuError::NotReady));
    assert_eq!(reserved(&f.m), 2048, "staging is kept in RAM");
    assert_eq!(
        f.c.wait(&g, Duration::from_millis(5), &|| false),
        Err(GpuError::Timeout)
    );
    assert_eq!(f.c.wait(&g, T, &|| true), Err(GpuError::Cancelled));
    assert_eq!(
        f.c.stats().gpu_reserved,
        128,
        "cancel does not free the reservation"
    );
    f.d.set_hold(false);
    f.c.wait(&g, T, &|| false).unwrap();
    assert!(f.c.is_publishable(&g));
    released(&f.m);
}

#[test]
fn small_budget_evicts_lru_but_never_a_held_or_pending_frame() {
    let f = fx(256); // two frames fit
    let s: Vec<_> = (1..=6).map(frame).collect();
    let held = ready(&f, &s[0]);
    drop(ready(&f, &s[1]));
    drop(ready(&f, &s[2])); // 2 evictions, 1 externally owned
    let st = f.c.stats();
    assert_eq!((st.evictions, st.gpu_reserved, st.gpu_peak), (1, 256, 256));
    assert!(get(&f, &s[0]).unwrap().1, "externally owned frame remained");
    f.c.trim();
    assert_eq!(f.c.stats().gpu_reserved, 128);
    drop(held);
    f.c.trim();
    assert_eq!(f.c.stats().gpu_reserved, 0);

    f.d.set_hold(true);
    drop(get(&f, &s[3]).unwrap());
    drop(get(&f, &s[4]).unwrap());
    f.c.trim();
    assert_eq!(f.c.stats().gpu_reserved, 256, "pending work is not evicted");
    assert_eq!(get(&f, &s[5]).map(|_| ()), Err(GpuError::QueueFull));
    f.d.set_hold(false);
    f.c.trim();
    assert_eq!(f.c.stats().gpu_reserved, 0);
    released(&f.m);
}

#[test]
fn budget_and_entry_limits_are_distinct_errors_without_eviction() {
    let f = fx(128);
    let _a = ready(&f, &frame(1));
    assert!(matches!(
        get(&f, &frame(2)),
        Err(GpuError::GpuBudget { .. })
    ));
    let big = SyntheticFrame::new(16, 8, SyntheticPixels::U16(vec![0; 128])).unwrap();
    assert!(matches!(
        get(&f, &big),
        Err(GpuError::GpuBudget { requested: 256, .. })
    ));

    let f = fx_on(ram(1 << 30), 1 << 20, 2, false);
    let _a = ready(&f, &frame(1));
    let _b = ready(&f, &frame(2));
    assert_eq!(
        get(&f, &frame(3)).map(|_| ()),
        Err(GpuError::EntryLimit { limit: 2 })
    );
    assert_eq!(f.c.stats().evictions, 0);

    // If reclaim is not enough, cold input is kept too.
    let f = fx(384);
    drop(ready(&f, &frame(1)));
    let _b = ready(&f, &frame(2));
    let big = SyntheticFrame::new(32, 8, SyntheticPixels::U16(vec![0; 256])).unwrap();
    assert!(matches!(get(&f, &big), Err(GpuError::GpuBudget { .. })));
    assert_eq!((f.c.stats().evictions, f.c.stats().entries), (0, 2));
}

#[test]
fn host_budget_and_failed_upload_roll_back_completely() {
    let f = fx_on(ram(1000), 1 << 20, 8, false); // staging does not fit in 2048 bytes
    assert!(matches!(get(&f, &frame(1)), Err(GpuError::HostBudget(_))));
    assert_eq!(f.c.stats().gpu_reserved, 0);
    released(&f.m);

    let f = fx_on(ram(1 << 30), 1 << 20, 8, true);
    let s = frame(1);
    for e in [
        GpuError::OutOfMemory,
        GpuError::Validation("x".into()),
        GpuError::DeviceLost,
    ] {
        *f.d.fail.lock().unwrap() = Some(e.clone());
        assert_eq!(get(&f, &s).map(|_| ()), Err(e));
        assert_eq!((f.c.stats().gpu_reserved, f.c.stats().in_flight), (0, 0));
        released(&f.m);
    }
    *f.d.fail.lock().unwrap() = None;
    f.d.panic_once.store(true, Ordering::SeqCst);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| get(&f, &s)));
    assert!(panicked.is_err());
    assert_eq!((f.c.stats().gpu_reserved, f.c.stats().in_flight), (0, 0));
    released(&f.m);
    assert!(get(&f, &s).is_ok(), "preparation record did not stay stuck");
}

#[test]
fn shared_memory_charges_texture_to_ram_discrete_does_not() {
    for (shared, expect) in [(false, 0), (true, 128)] {
        let f = fx_on(ram(1 << 30), 1 << 20, 8, shared);
        let g = ready(&f, &frame(1));
        assert_eq!(reserved(&f.m), expect);
        drop(g);
        f.c.trim();
        released(&f.m);
    }
}

#[test]
fn ram_pressure_never_flushes_the_cache_for_nothing() {
    // Separate: texture eviction does not free RAM.
    let f = fx_on(ram(3000), 1 << 20, 8, false);
    drop(ready(&f, &frame(1)));
    f.d.set_hold(true);
    drop(get(&f, &frame(2)).unwrap());
    assert!(matches!(get(&f, &frame(3)), Err(GpuError::HostBudget(_))));
    assert_eq!((f.c.stats().evictions, f.c.stats().entries), (0, 2));

    // Shared, never fits together: 4096 texture + 4096 staging > 6000.
    let f = fx_on(ram(6000), 1 << 20, 8, true);
    drop(ready(&f, &frame(1)));
    drop(ready(&f, &frame(2)));
    let big = SyntheticFrame::new(128, 16, SyntheticPixels::U16(vec![0; 2048])).unwrap();
    assert!(matches!(get(&f, &big), Err(GpuError::HostBudget(_))));
    assert_eq!((f.c.stats().evictions, f.c.stats().entries), (0, 2));

    // Shared; the bytes that can be freed are not enough.
    let f = fx_on(ram(10_000), 1 << 20, 8, true);
    drop(ready(&f, &frame(1)));
    let _other =
        f.m.try_reserve(ResourceRequest::new(
            ResourceClass::DecodeWorking,
            P::Interactive,
            ByteCount::new(8000),
        ))
        .unwrap();
    assert!(matches!(get(&f, &frame(2)), Err(GpuError::HostBudget(_))));
    assert_eq!((f.c.stats().evictions, f.c.stats().entries), (0, 1));
}

#[test]
fn shared_ram_shortfall_evicts_only_what_is_needed() {
    let f = fx_on(ram(3000), 1 << 20, 8, true);
    for v in 1..=4 {
        drop(ready(&f, &frame(v)));
    }
    let _other =
        f.m.try_reserve(ResourceRequest::new(
            ResourceClass::DecodeWorking,
            P::Interactive,
            ByteCount::new(3000 - 4 * 128 - 2048 - 128 + 100),
        ))
        .unwrap();
    // 2176 bytes needed, 100 short: a single entry (128) is enough.
    drop(get(&f, &frame(9)).unwrap());
    assert_eq!((f.c.stats().evictions, f.c.stats().entries), (1, 4));
}

#[test]
fn drop_with_pending_work_keeps_reservations_until_completion() {
    let f = fx_on(ram(1 << 30), 1 << 20, 8, true);
    f.d.set_hold(true);
    let (g, _) = get(&f, &frame(1)).unwrap();
    let Fx { m, c, d } = f;
    drop(g);
    drop(c); // no infinite wait
    assert_eq!(reserved(&m), 2048 + 128, "submitted work still running");
    d.finish();
    released(&m);

    // An external owner outlives the cache; the texture reservation returns with it.
    let f = fx_on(ram(1 << 30), 1 << 20, 8, true);
    let g = ready(&f, &frame(1));
    let Fx { m, c, .. } = f;
    drop(c);
    assert_eq!(reserved(&m), 128);
    drop(g);
    released(&m);
}

#[test]
fn readback_copies_stay_accounted_while_alive() {
    let f = fx_on(ram(4096 + 512), 1 << 20, 8, false);
    let g = ready(&f, &frame(0x0102));
    let a = f.c.readback(&g, T).unwrap();
    let b = f.c.readback(&g, T).unwrap();
    assert_eq!(&a[..2], &0x0102u16.to_le_bytes());
    assert_eq!(reserved(&f.m), 256, "two live outputs, buffer returned");
    let full =
        f.m.try_reserve(ResourceRequest::new(
            ResourceClass::DecodeWorking,
            P::Interactive,
            ByteCount::new(4096 + 512 - 256),
        ))
        .unwrap();
    assert!(matches!(f.c.readback(&g, T), Err(GpuError::HostBudget(_))));
    drop((a, b, full));
    released(&f.m);

    // Timeout: the buffer reservation is kept until the work finishes; the copy reservation
    // returns.
    f.d.set_hold(true);
    f.d.readback_times_out.store(true, Ordering::SeqCst);
    assert_eq!(f.c.readback(&g, T).map(|_| ()), Err(GpuError::Timeout));
    assert_eq!((reserved(&f.m), f.c.stats().in_flight), (2048, 1));
    f.d.set_hold(false);
    f.c.progress();
    released(&f.m);
}

/// Can `probe` return on its own thread while the upload is held at the gate?
fn returns_while_gated(
    c: &Arc<GpuCache<Mock>>,
    probe: impl FnOnce(&GpuCache<Mock>) + Send,
) -> bool {
    std::thread::scope(|s| {
        let (tx, rx) = mpsc::channel();
        s.spawn(move || {
            probe(c);
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(2)).is_ok()
    })
}

/// Holds an upload at the gate and runs `body`; even on panic the gate is opened and the thread is
/// joined.
fn while_uploading(f: &Fx, s: &SyntheticFrame, body: impl FnOnce()) -> Result<bool, GpuError> {
    let (entered, open) = f.d.gate();
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| get(f, s).map(|(_, hit)| hit));
        entered.recv_timeout(HANG).expect("upload did not start");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
        let _ = open.send(());
        let out = slow.join().expect("upload thread");
        if let Err(p) = result {
            std::panic::resume_unwind(p);
        }
        out
    })
}

#[test]
fn state_lock_is_free_while_an_upload_is_in_the_driver() {
    let f = fx(1 << 20);
    let hot = frame(1);
    drop(ready(&f, &hot));
    let slow = frame(2);
    let out = while_uploading(&f, &slow, || {
        assert!(
            returns_while_gated(&f.c, |c| {
                let _ = c.stats();
            }),
            "stats"
        );
        assert!(returns_while_gated(&f.c, |c| c.progress()), "progress");
        assert!(
            returns_while_gated(&f.c, |c| assert!(
                c.acquire_synthetic(&hot, P::Interactive).unwrap().1
            )),
            "ready-frame hit"
        );
        // Same key: no second physical upload; a retryable result.
        assert_eq!(get(&f, &slow).map(|_| ()), Err(GpuError::InProgress));
        assert_eq!(f.c.stats().in_flight, 1, "prepared work counts");
        assert!(
            returns_while_gated(&f.c, |c| assert_eq!(
                c.shutdown(Duration::from_millis(5)),
                Err(GpuError::Timeout)
            )),
            "shutdown request"
        );
    });
    // Shutdown raced with preparation: a late record does not enter the cache.
    assert_eq!(out, Err(GpuError::ShuttingDown));
    f.c.shutdown(T).unwrap();
    let st = f.c.stats();
    assert_eq!((st.entries, st.in_flight, st.gpu_reserved), (0, 0, 0));
    released(&f.m);
}

#[test]
fn preparing_work_counts_against_every_limit() {
    let other = frame(9);
    for (budget, entries, expect) in [(128, 8, "GpuBudget"), (1 << 20, 1, "EntryLimit")] {
        let f = fx_on(ram(1 << 30), budget, entries, false);
        while_uploading(&f, &frame(1), || {
            let e = get(&f, &other).map(|_| ()).unwrap_err();
            assert!(format!("{e:?}").starts_with(expect), "{e:?}");
        })
        .unwrap();
    }
    let f = fx(1 << 20); // max_in_flight = 2
    f.d.set_hold(true);
    drop(get(&f, &frame(1)).unwrap());
    while_uploading(&f, &frame(2), || {
        assert_eq!(get(&f, &other).map(|_| ()), Err(GpuError::QueueFull));
    })
    .unwrap();
}

#[test]
fn concurrent_requests_for_one_key_upload_once() {
    let f = fx(1 << 20);
    let s = frame(1);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let r = get(&f, &s).map(|_| ());
                assert!(matches!(r, Ok(()) | Err(GpuError::InProgress)), "{r:?}");
            });
        }
    });
    assert_eq!(f.d.uploads.load(Ordering::SeqCst), 1);
    assert_eq!(f.c.stats().gpu_reserved, 128);
}

#[test]
fn device_loss_stops_work_and_returns_reservations_once() {
    let f = fx_on(ram(1 << 30), 1 << 20, 8, true);
    let done = ready(&f, &frame(1));
    f.d.set_hold(true);
    let (pending, _) = get(&f, &frame(2)).unwrap();
    f.d.lost.store(true, Ordering::SeqCst); // simulation
    assert_eq!(get(&f, &frame(3)).map(|_| ()), Err(GpuError::DeviceLost));
    assert_eq!(f.c.wait(&pending, T, &|| false), Err(GpuError::DeviceLost));
    assert!(!f.c.is_publishable(&done));
    f.d.finish(); // a late completion revives nothing
    assert!(!f.c.is_publishable(&pending));
    assert_eq!(f.c.stats().entries, 0);
    drop((done, pending));
    assert_eq!(f.c.stats().gpu_reserved, 0);
    released(&f.m);

    // If loss races with preparation, the record also does not enter.
    let f = fx(1 << 20);
    let out = while_uploading(&f, &frame(1), || f.d.lost.store(true, Ordering::SeqCst));
    assert_eq!(out, Err(GpuError::DeviceLost));
    assert_eq!((f.c.stats().entries, f.c.stats().gpu_reserved), (0, 0));
    released(&f.m);
}

#[test]
fn shutdown_waits_for_pending_work() {
    let f = fx(1 << 20);
    f.d.set_hold(true);
    drop(get(&f, &frame(1)).unwrap());
    assert_eq!(
        f.c.shutdown(Duration::from_millis(5)),
        Err(GpuError::Timeout)
    );
    assert_eq!(f.c.stats().gpu_reserved, 128);
    assert_eq!(get(&f, &frame(2)).map(|_| ()), Err(GpuError::ShuttingDown));
    f.d.set_hold(false);
    f.c.shutdown(T).unwrap();
    assert_eq!(f.c.stats().gpu_reserved, 0);
    released(&f.m);
}

#[test]
fn only_the_latest_request_of_the_same_view_can_publish() {
    let f = fx(1 << 20);
    let (sa, sb) = (frame(1), frame(2));
    let (old, new) = (ready(&f, &sa), ready(&f, &sb));
    let mut a = View::default();
    let mut b = View::default();

    // `clear` drops a pending ticket even without a new request.
    let t = a.begin_synthetic(&f.c, &sa);
    a.clear();
    assert!(!a.present(&f.c, &t, &old) && a.front(&f.c).is_none());

    // Another view's ticket; the same sequence number is not enough.
    let ta = a.begin_synthetic(&f.c, &sa);
    let _tb = b.begin_synthetic(&f.c, &sa);
    assert!(!b.present(&f.c, &ta, &old));
    // A wrong frame is rejected and does NOT consume the ticket; the correct delivery happens once.
    assert!(!a.present(&f.c, &ta, &new));
    assert!(a.present(&f.c, &ta, &old));
    assert!(!a.present(&f.c, &ta, &old));

    // A new request invalidates the earlier one.
    let stale = a.begin_synthetic(&f.c, &sa);
    let fresh = a.begin_synthetic(&f.c, &sb);
    assert!(!a.present(&f.c, &stale, &old));
    assert!(a.present(&f.c, &fresh, &new));

    // Cancellation drops only the pending one; the previous frame and the other view are not
    // affected.
    let ta = a.begin_synthetic(&f.c, &sa);
    let tb = b.begin_synthetic(&f.c, &sa);
    a.cancel(&ta);
    assert!(!a.present(&f.c, &ta, &old));
    assert_eq!(a.front(&f.c).unwrap().key(), &sb.key());
    assert!(b.present(&f.c, &tb, &old));
}

#[test]
fn tickets_and_front_are_bound_to_the_device_generation() {
    let a = fx(1 << 20);
    let b = fx(1 << 20);
    assert_ne!(a.c.generation(), b.c.generation());
    let s = frame(1);
    let on_a = ready(&a, &s);
    let on_b = ready(&b, &s);
    let mut view = View::default();
    let t = view.begin_synthetic(&a.c, &s);
    assert!(!view.present(&b.c, &t, &on_b), "old device's ticket");
    assert!(!view.present(&b.c, &t, &on_a));
    assert!(view.present(&a.c, &t, &on_a));
    assert!(view.front(&b.c).is_none(), "foreign device");
    assert_eq!(b.c.wait(&on_a, T, &|| false), Err(GpuError::WrongDevice));
    assert_eq!(
        b.c.readback(&on_a, T).map(|_| ()),
        Err(GpuError::WrongDevice)
    );
    a.d.lost.store(true, Ordering::SeqCst);
    assert!(
        view.front(&a.c).is_none(),
        "frame of a lost device is not presented"
    );
}

#[test]
fn synthetic_keys_never_alias_decoded_frames() {
    let rig = Rig::new("gpu-alias");
    let spec = Spec::new(8, 8, 16, 16, false);
    let decoded = rig.decode("a.dcm", &spec.build(&[0x00AA; 64]));
    let real: Vec<u8> = [0x00AAu16; 64]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let other: Vec<u8> = [0x2222u16; 64]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let synthetic = frame(0x2222);
    for synthetic_first in [true, false] {
        let f = fx_on(rig.manager.clone(), 1 << 20, 8, false);
        let order = [synthetic_first, !synthetic_first];
        for use_synthetic in order {
            let (g, hit) = if use_synthetic {
                get(&f, &synthetic).unwrap()
            } else {
                f.c.acquire(&decoded, P::Interactive).unwrap()
            };
            assert!(!hit);
            f.c.wait(&g, T, &|| false).unwrap();
            let want = if use_synthetic { &other } else { &real };
            assert_eq!(&f.c.readback(&g, T).unwrap()[..], &want[..]);
        }
    }
}

/// Real DICOM → strict decode → two views, 100 requests: one decode, one upload (NOT render); a
/// source change is a new upload; after device loss, the CPU render path.
#[test]
fn hundred_requests_source_change_then_cpu_fallback_after_loss() {
    let rig = Rig::new("gpu-logic");
    let spec = Spec::new(16, 17, 16, 12, true);
    let values: Vec<i32> = (0..16 * 17).map(|i| i * 15 - 2048).collect();
    let path = rig.dir.write("a.dcm", &spec.build(&values));
    let f = fx_on(rig.manager.clone(), 1 << 20, 8, false);
    let vp = rig.engine.viewport(ViewportId(7));
    let request = rig.request_for(&path);
    let mut views = [View::default(), View::default()];
    let mut decodes = 0;
    let mut last = None;
    for i in 0..100 {
        let out = vp.request(request.clone(), P::Interactive).wait(T).unwrap();
        decodes += usize::from(!out.from_cache);
        let decoded = out.result.unwrap();
        let view = &mut views[i % 2];
        let ticket = view.begin(&f.c, &decoded);
        let (g, hit) = f.c.acquire(&decoded, P::Interactive).unwrap();
        assert_eq!(hit, i > 0);
        f.c.wait(&g, T, &|| false).unwrap();
        assert!(view.present(&f.c, &ticket, &g));
        last = Some((decoded, g));
    }
    let (decoded, g) = last.unwrap();
    assert_eq!((decodes, f.d.uploads.load(Ordering::SeqCst)), (1, 1));
    assert_eq!(f.c.stats().hits, 99);
    assert!(Arc::ptr_eq(
        views[0].front(&f.c).unwrap(),
        views[1].front(&f.c).unwrap()
    ));
    let expect: Vec<u8> = values
        .iter()
        .flat_map(|&v| (v as i16).to_le_bytes())
        .collect();
    assert_eq!(&f.c.readback(&g, T).unwrap()[..], &expect[..]);

    let old_ticket = views[0].begin(&f.c, &decoded);
    let shifted: Vec<i32> = values.iter().map(|v| v + 1).collect();
    std::fs::write(&path, spec.build(&shifted)).unwrap();
    rig.engine.invalidate_source(&path);
    let fresh = rig.decode_path(&path);
    assert_ne!(fresh.instance(), decoded.instance());
    let new_ticket = views[0].begin(&f.c, &fresh);
    let (g2, hit) = f.c.acquire(&fresh, P::Interactive).unwrap();
    assert!(!hit);
    f.c.wait(&g2, T, &|| false).unwrap();
    assert!(!views[0].present(&f.c, &old_ticket, &g));
    assert!(
        !views[0].present(&f.c, &new_ticket, &g),
        "new ticket, old frame"
    );
    assert!(views[0].present(&f.c, &new_ticket, &g2));
    assert_eq!(f.d.uploads.load(Ordering::SeqCst), 2);

    f.d.lost.store(true, Ordering::SeqCst);
    assert_eq!(
        f.c.acquire(&fresh, P::Interactive).map(|_| ()),
        Err(GpuError::DeviceLost)
    );
    assert!(views[0].front(&f.c).is_none());
    let render = |mode| {
        let o = RenderOptions {
            mode,
            ..RenderOptions::default()
        };
        let (out, _) = rig
            .renderer
            .render(&fresh, &o, &RenderCancellation::new())
            .unwrap();
        out.as_gray8().unwrap().to_vec()
    };
    let auto = render(RenderMode::Auto);
    assert_eq!(auto, render(RenderMode::Scalar));
    // Automatic window ends: the smallest value is black, the largest is white; rising input does
    // not decrease.
    assert_eq!((auto.len(), auto[0], auto[271]), (272, 0, 255));
    assert!(auto.is_sorted());
}

#[test]
fn backend_selection_order_and_forced_failure() {
    let fail = |_| Err::<(), _>(GpuError::NoAdapter("yok".into()));
    let s = select(BackendChoice::Auto, fail);
    assert!(s.device.is_none() && s.attempts.len() == 2);
    let s = select(BackendChoice::Auto, |b| match b {
        Backend::Dx12 => Err(GpuError::DeviceRequest("x".into())),
        Backend::Vulkan => Ok(5),
    });
    assert_eq!(s.device, Some((Backend::Vulkan, 5)));
    assert!(s.attempts[0].error.is_some());
    let only = BackendChoice::Only(Backend::Dx12);
    let s = select(only, |b| match b {
        Backend::Dx12 => Err(GpuError::NoAdapter("yok".into())),
        Backend::Vulkan => Ok(()),
    });
    assert!(s.forced_failed(only) && s.attempts.len() == 1);
    let s = select(BackendChoice::Cpu, |_| -> Result<(), _> {
        panic!("denenmemeli")
    });
    assert!(s.device.is_none() && s.attempts.is_empty() && !s.forced_failed(BackendChoice::Cpu));
}

// ---- windowing requests (fake device applies the table) ----

/// 16x16, 12-bit signed single frame and its fake device.
fn windowed(tag: &str, budget: u64) -> (Rig, Fx, FrameHandle, std::path::PathBuf) {
    let rig = Rig::new(tag);
    let spec = Spec::new(16, 16, 16, 12, true);
    let values: Vec<i32> = (0..256).map(|i| i * 16 - 2048).collect();
    let path = rig.dir.write("w.dcm", &spec.build(&values));
    let decoded = rig.decode_path(&path);
    let f = fx_on(rig.manager.clone(), budget, 64, false);
    (rig, f, decoded, path)
}

fn window(center: f64) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center,
            width: 700.0,
        },
        ..RenderOptions::default()
    }
}

fn scalar(rig: &Rig, frame: &FrameHandle, center: f64) -> Vec<u8> {
    let o = RenderOptions {
        mode: RenderMode::Scalar,
        ..window(center)
    };
    let (out, _) = rig
        .renderer
        .render(frame, &o, &RenderCancellation::new())
        .unwrap();
    out.as_gray8().unwrap().to_vec()
}

fn drain(f: &Fx, cpu: &CpuRenderer, v: &mut WindowView<Vec<u8>>) {
    for _ in 0..8 {
        if v.pump(&f.c, cpu).unwrap() == Pump::Idle {
            return;
        }
    }
    panic!("queue did not drain");
}

fn front_bytes(f: &Fx, v: &WindowView<Vec<u8>>) -> Vec<u8> {
    f.c.readback(v.front(&f.c).expect("front frame"), T)
        .unwrap()
        .to_vec()
}

fn render_now(
    f: &Fx,
    rig: &Rig,
    view: &mut View<Vec<u8>>,
    frame: &FrameHandle,
    center: f64,
) -> Rendered<Vec<u8>> {
    let cancel = RenderCancellation::new();
    let (plan, _) = rig.renderer.plan(frame, &window(center), &cancel).unwrap();
    let ticket = view.begin_render(&f.c, frame, &plan);
    let r =
        f.c.render(
            &ticket,
            frame,
            &plan,
            &rig.renderer,
            P::Interactive,
            &cancel,
        )
        .unwrap();
    f.c.wait(r.output(), T, &|| false).unwrap();
    r
}

#[test]
fn a_result_can_only_publish_for_the_request_that_produced_it() {
    let (rig, f, frame, _) = windowed("gpu-aba", 1 << 20);
    let mut view = View::default();
    let a1 = render_now(&f, &rig, &mut view, &frame, -500.0);
    let b = render_now(&f, &rig, &mut view, &frame, 500.0);
    let a2 = render_now(&f, &rig, &mut view, &frame, -500.0);
    // Same transform: output is shared, ticket is different.
    assert!(a2.timing().output_hit);
    assert!(Arc::ptr_eq(a1.output(), a2.output()));
    assert_ne!(a1.ticket(), a2.ticket());
    assert!(
        !view.present_rendered(&f.c, &a1),
        "old A, not with new A's ticket"
    );
    assert!(!view.present_rendered(&f.c, &b));
    // A windowed output cannot be attached to a new ticket by a raw `present`.
    assert!(!view.present(&f.c, a2.ticket(), a1.output()));
    assert!(view.present_rendered(&f.c, &a2));
    assert!(!view.present_rendered(&f.c, &a2), "single delivery");
    // If the same preset is selected again, a new ticket.
    let again = render_now(&f, &rig, &mut view, &frame, -500.0);
    assert!(view.present_rendered(&f.c, &again));
    let s = f.c.stats();
    assert_eq!(
        (s.uploads, s.draws, s.lut_uploads, s.output_hits),
        (1, 2, 2, 2)
    );
}

#[test]
fn two_views_keep_their_own_windows_over_one_raw_frame() {
    let (rig, f, frame, _) = windowed("gpu-two", 1 << 20);
    let mut a = WindowView::default();
    let mut b = WindowView::default();
    a.request(&f.c, &rig.renderer, &frame, &window(-500.0))
        .unwrap();
    b.request(&f.c, &rig.renderer, &frame, &window(500.0))
        .unwrap();
    drain(&f, &rig.renderer, &mut a);
    drain(&f, &rig.renderer, &mut b);
    assert_eq!(front_bytes(&f, &a), scalar(&rig, &frame, -500.0));
    assert_eq!(front_bytes(&f, &b), scalar(&rig, &frame, 500.0));
    let s = f.c.stats();
    assert_eq!((s.uploads, s.draws), (1, 2));
}

#[test]
fn rapid_requests_coalesce_and_only_the_hundredth_is_shown() {
    let (rig, f, frame, _) = windowed("gpu-drag", 1 << 20);
    let mut v = WindowView::default();
    v.request(&f.c, &rig.renderer, &frame, &window(0.0))
        .unwrap();
    drain(&f, &rig.renderer, &mut v);
    let first = front_bytes(&f, &v);
    f.d.set_hold(true); // completion order is under test control
    for i in 1..=100 {
        v.request(&f.c, &rig.renderer, &frame, &window(f64::from(i) * 7.0))
            .unwrap();
        assert_eq!(v.pump(&f.c, &rig.renderer), Ok(Pump::Busy));
    }
    assert_eq!(
        f.c.stats().draws,
        2,
        "one job in flight, one request pending"
    );
    f.d.set_hold(false);
    assert_eq!(f.d.pending.lock().unwrap().len(), 3, "frame, table, draw");
    // Not presented when it finishes in flight (1st request); only the 100th request is submitted.
    assert_eq!(v.pump(&f.c, &rig.renderer), Ok(Pump::Busy));
    assert_eq!(
        &f.c.readback(v.front(&f.c).unwrap(), T).unwrap()[..],
        &first[..]
    );
    drain(&f, &rig.renderer, &mut v);
    assert_eq!(front_bytes(&f, &v), scalar(&rig, &frame, 700.0));
    assert_eq!(f.c.stats().draws, 3);
}

#[test]
fn cancel_clear_and_redecode_drop_late_results() {
    let (rig, f, frame, path) = windowed("gpu-late", 1 << 20);
    let mut v = WindowView::default();
    let mut other = WindowView::default();
    v.request(&f.c, &rig.renderer, &frame, &window(1.0))
        .unwrap();
    drain(&f, &rig.renderer, &mut v);
    let kept = front_bytes(&f, &v);

    f.d.set_hold(true);
    for w in [&mut v, &mut other] {
        w.request(&f.c, &rig.renderer, &frame, &window(600.0))
            .unwrap();
        w.pump(&f.c, &rig.renderer).unwrap();
    }
    v.cancel();
    f.d.set_hold(false);
    drain(&f, &rig.renderer, &mut v);
    drain(&f, &rig.renderer, &mut other);
    assert_eq!(
        front_bytes(&f, &v),
        kept,
        "cancellation keeps the front frame"
    );
    assert_eq!(
        front_bytes(&f, &other),
        scalar(&rig, &frame, 600.0),
        "other view is not affected"
    );

    v.request(&f.c, &rig.renderer, &frame, &window(900.0))
        .unwrap();
    v.pump(&f.c, &rig.renderer).unwrap();
    v.clear();
    drain(&f, &rig.renderer, &mut v);
    assert!(v.front(&f.c).is_none());

    // Same path, same mtime: new content is a new sample; the old plan cannot be used.
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    let values: Vec<i32> = (0..256).map(|i| 2047 - i * 16).collect();
    std::fs::write(&path, Spec::new(16, 16, 16, 12, true).build(&values)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let cancel = RenderCancellation::new();
    let (old_plan, _) = rig.renderer.plan(&frame, &window(1.0), &cancel).unwrap();
    rig.engine.invalidate_source(&path);
    let fresh = rig.decode_path(&path);
    assert_ne!(fresh.instance(), frame.instance());
    let mut view = View::default();
    let ticket = view.begin_render(&f.c, &frame, &old_plan);
    let stale = f.c.render(
        &ticket,
        &fresh,
        &old_plan,
        &rig.renderer,
        P::Interactive,
        &cancel,
    );
    assert_eq!(
        stale.map(|_| ()),
        Err(RenderFailure::Image(lean_render::RenderError::PlanMismatch))
    );
    v.request(&f.c, &rig.renderer, &fresh, &window(1.0))
        .unwrap();
    drain(&f, &rig.renderer, &mut v);
    assert_eq!(front_bytes(&f, &v), scalar(&rig, &fresh, 1.0));
    assert_eq!(f.c.stats().uploads, 2);
}

#[test]
fn tables_and_outputs_stay_bounded_and_outputs_are_recycled() {
    let (rig, f, frame, _) = windowed("gpu-bound", 1 << 20);
    let mut v = WindowView::default();
    for i in 0..100 {
        v.request(&f.c, &rig.renderer, &frame, &window(f64::from(i)))
            .unwrap();
        drain(&f, &rig.renderer, &mut v);
    }
    let s = f.c.stats();
    let cfg = CacheConfig::default();
    assert_eq!((s.draws, s.lut_uploads), (100, 100));
    assert_eq!(s.entries, 1 + cfg.max_luts + cfg.max_outputs);
    assert_eq!(s.recycled, 100 - cfg.max_outputs as u64);
    // 512-byte frame + 16 tables (256x16 bytes) + 8 outputs (256 bytes + 16 bytes parameter).
    assert_eq!(s.gpu_reserved, 512 + 16 * 4096 + 8 * (256 + 16));
    // The last table is still there: on reuse, no CPU generation.
    let mut view = View::default();
    let r = render_now(&f, &rig, &mut view, &frame, 99.0);
    assert!(r.timing().output_hit);
    drop((r, v));
    f.c.shutdown(T).unwrap();
    assert_eq!(f.c.stats().gpu_reserved, 0);
}

#[test]
fn full_queue_keeps_the_latest_request_and_held_output_is_never_overwritten() {
    let (rig, f, frame, _) = windowed("gpu-held", 1 << 20);
    let mut view = View::default();
    let held = render_now(&f, &rig, &mut view, &frame, -100.0);
    let before = f.c.readback(held.output(), T).unwrap().to_vec();
    for i in 0..20 {
        render_now(&f, &rig, &mut view, &frame, f64::from(i));
    }
    assert_eq!(&f.c.readback(held.output(), T).unwrap()[..], &before[..]);

    f.d.set_hold(true); // max_in_flight = 2
    let mut a = WindowView::default();
    let mut b = WindowView::default();
    a.request(&f.c, &rig.renderer, &frame, &window(801.0))
        .unwrap();
    a.pump(&f.c, &rig.renderer).unwrap();
    b.request(&f.c, &rig.renderer, &frame, &window(802.0))
        .unwrap();
    assert_eq!(
        b.pump(&f.c, &rig.renderer),
        Ok(Pump::Busy),
        "full: not an error"
    );
    assert!(b.is_busy() && b.front(&f.c).is_none());
    f.d.set_hold(false);
    drain(&f, &rig.renderer, &mut a);
    drain(&f, &rig.renderer, &mut b);
    assert_eq!(front_bytes(&f, &b), scalar(&rig, &frame, 802.0));
}

#[test]
fn forced_gpu_reports_errors_and_auto_falls_back_to_real_cpu_output() {
    let (rig, f, frame, _) = windowed("gpu-fallback", 1 << 20);
    let cancel = RenderCancellation::new();
    let mut view = View::default();
    let mut once = |choice, gpu, options: &RenderOptions| {
        render_once(
            choice,
            gpu,
            &mut view,
            &rig.renderer,
            &frame,
            options,
            &cancel,
            T,
        )
    };
    let gpu = Some(f.c.as_ref());
    let expect = scalar(&rig, &frame, 10.0);
    assert!(matches!(
        once(RenderChoice::Gpu, gpu, &window(10.0)),
        Ok(Produced::Gpu(_))
    ));
    assert!(matches!(
        once(RenderChoice::Cpu, gpu, &window(10.0)),
        Ok(Produced::Cpu { reason: None, .. })
    ));
    assert!(matches!(
        once(RenderChoice::Gpu, None, &window(10.0)),
        Err(RenderFailure::Gpu(GpuError::NoAdapter(_)))
    ));
    // An image error is never hidden by a fallback on any path.
    let bad = RenderOptions {
        window: WindowSource::DicomPreset(3),
        ..RenderOptions::default()
    };
    for choice in [RenderChoice::Cpu, RenderChoice::Gpu, RenderChoice::Auto] {
        assert!(
            matches!(once(choice, gpu, &bad), Err(RenderFailure::Image(_))),
            "{choice:?}"
        );
    }
    let fallback = |r: Result<Produced<Vec<u8>>, RenderFailure>, want: GpuError| match r {
        Ok(Produced::Cpu {
            frame,
            reason: Some(e),
        }) => {
            assert_eq!(e, want);
            assert_eq!(frame.as_gray8().unwrap(), &expect[..]);
        }
        other => panic!("{:?}", other.map(|_| ())),
    };
    *f.d.fail.lock().unwrap() = Some(GpuError::OutOfMemory);
    f.c.trim();
    assert!(matches!(
        once(RenderChoice::Gpu, gpu, &window(10.0)),
        Err(RenderFailure::Gpu(GpuError::OutOfMemory))
    ));
    fallback(
        once(RenderChoice::Auto, gpu, &window(10.0)),
        GpuError::OutOfMemory,
    );
    *f.d.fail.lock().unwrap() = None;
    f.d.lost.store(true, Ordering::SeqCst);
    fallback(
        once(RenderChoice::Auto, gpu, &window(10.0)),
        GpuError::DeviceLost,
    );
    assert_eq!(f.c.stats().gpu_reserved, 0);
}

#[test]
fn failed_or_lost_draw_keeps_accounting_clean_and_front_frame() {
    let (rig, f, frame, _) = windowed("gpu-fail", 1 << 20);
    let mut v = WindowView::default();
    v.request(&f.c, &rig.renderer, &frame, &window(1.0))
        .unwrap();
    drain(&f, &rig.renderer, &mut v);
    let kept = front_bytes(&f, &v);
    let held = f.c.stats().gpu_reserved;
    v.request(&f.c, &rig.renderer, &frame, &window(2.0))
        .unwrap();
    *f.d.fail.lock().unwrap() = Some(GpuError::Validation("x".into()));
    assert_eq!(
        v.pump(&f.c, &rig.renderer),
        Err(RenderFailure::Gpu(GpuError::Validation("x".into())))
    );
    assert_eq!((f.c.stats().gpu_reserved, f.c.stats().in_flight), (held, 0));
    assert_eq!(front_bytes(&f, &v), kept);
    *f.d.fail.lock().unwrap() = None;

    f.d.set_hold(true);
    v.request(&f.c, &rig.renderer, &frame, &window(3.0))
        .unwrap();
    v.pump(&f.c, &rig.renderer).unwrap();
    f.d.lost.store(true, Ordering::SeqCst);
    assert_eq!(
        v.pump(&f.c, &rig.renderer),
        Err(RenderFailure::Gpu(GpuError::DeviceLost))
    );
    assert!(v.front(&f.c).is_none() && !v.is_busy());
    drop(v);
    f.c.progress();
    assert_eq!(f.c.stats().gpu_reserved, 0);
    let s = rig.manager.snapshot();
    assert_eq!(s.by_class[ResourceClass::GpuTransfer.index()].as_bytes(), 0);
}

#[test]
fn state_lock_is_free_during_a_draw_and_shutdown_drops_the_late_output() {
    let (rig, f, frame, _) = windowed("gpu-gate", 1 << 20);
    let mut view = View::default();
    render_now(&f, &rig, &mut view, &frame, 1.0); // frame ready
    let cancel = RenderCancellation::new();
    let (plan, _) = rig.renderer.plan(&frame, &window(1.0), &cancel).unwrap();
    // Table ready, no output: the gate waits only at the draw.
    f.c.trim();
    render_now(&f, &rig, &mut view, &frame, 1.0);
    let (entered, open) = {
        f.c.trim();
        let (plan2, _) = rig.renderer.plan(&frame, &window(1.0), &cancel).unwrap();
        assert_eq!(plan, plan2);
        f.d.gate()
    };
    let out = std::thread::scope(|scope| {
        let slow = scope.spawn(|| {
            // The first gate is caught at upload or draw; both are driver calls.
            let mut view = View::default();
            let ticket = view.begin_render(&f.c, &frame, &plan);
            f.c.render(
                &ticket,
                &frame,
                &plan,
                &rig.renderer,
                P::Interactive,
                &cancel,
            )
            .map(|_| ())
        });
        entered
            .recv_timeout(HANG)
            .expect("driver call did not start");
        let probed = returns_while_gated(&f.c, |c| {
            let _ = c.stats();
            c.progress();
            assert_eq!(c.shutdown(Duration::from_millis(5)), Err(GpuError::Timeout));
        });
        let _ = open.send(());
        assert!(probed, "state lock is held during a driver call");
        slow.join().unwrap()
    });
    assert!(out.is_err(), "{out:?}");
    f.c.shutdown(T).unwrap();
    assert_eq!((f.c.stats().entries, f.c.stats().gpu_reserved), (0, 0));
}

// ---- New request, cancellation ----

/// A GPU result A held in hand cannot be presented after a newer decision B for the same view.
fn newer_decision_wins(tag: &str, choice: RenderChoice, with_gpu: bool, options: RenderOptions) {
    let (rig, f, frame, _) = windowed(tag, 1 << 20);
    let mut view = View::default();
    let first = render_now(&f, &rig, &mut view, &frame, -100.0);
    assert!(view.present_rendered(&f.c, &first));
    let kept = f.c.readback(view.front(&f.c).unwrap(), T).unwrap().to_vec();
    let a = render_now(&f, &rig, &mut view, &frame, -500.0);
    let _ = render_once(
        choice,
        with_gpu.then_some(f.c.as_ref()),
        &mut view,
        &rig.renderer,
        &frame,
        &options,
        &RenderCancellation::new(),
        T,
    );
    assert!(!view.present_rendered(&f.c, &a), "delayed GPU A presented");
    let front =
        f.c.readback(view.front(&f.c).expect("front frame is kept"), T);
    assert_eq!(&front.unwrap()[..], &kept[..]);
}

#[test]
fn cpu_choice_supersedes_a_held_gpu_result() {
    newer_decision_wins("gpu-new-cpu", RenderChoice::Cpu, true, window(500.0));
}

#[test]
fn auto_without_gpu_supersedes_a_held_gpu_result() {
    newer_decision_wins("gpu-new-auto", RenderChoice::Auto, false, window(500.0));
}

#[test]
fn a_plan_error_supersedes_a_held_gpu_result() {
    let bad = RenderOptions {
        window: WindowSource::DicomPreset(3),
        ..RenderOptions::default()
    };
    newer_decision_wins("gpu-new-bad", RenderChoice::Auto, true, bad);
}

#[test]
fn window_view_plan_error_drops_the_pending_request_and_keeps_front() {
    let (rig, f, frame, _) = windowed("gpu-wv-bad", 1 << 20);
    let mut v = WindowView::default();
    v.request(&f.c, &rig.renderer, &frame, &window(1.0))
        .unwrap();
    drain(&f, &rig.renderer, &mut v);
    let kept = front_bytes(&f, &v);
    v.request(&f.c, &rig.renderer, &frame, &window(600.0))
        .unwrap();
    let bad = RenderOptions {
        window: WindowSource::DicomPreset(3),
        ..RenderOptions::default()
    };
    assert!(v.request(&f.c, &rig.renderer, &frame, &bad).is_err());
    drain(&f, &rig.renderer, &mut v);
    assert_eq!(front_bytes(&f, &v), kept);
}

/// Previously cancelled request: no new job, no presentation. `warm`: 0 cold resource, 1 warm raw
/// frame, 2 warm output.
fn cancelled_request_does_nothing(tag: &str, warm: u8) {
    let (rig, f, frame, _) = windowed(tag, 1 << 20);
    let mut other = View::default();
    match warm {
        1 => drop(f.c.acquire(&frame, P::Interactive).unwrap()),
        2 => drop(render_now(&f, &rig, &mut other, &frame, 5.0)),
        _ => {}
    }
    let before = f.c.stats();
    let token = RenderCancellation::new();
    let (plan, _) = rig.renderer.plan(&frame, &window(5.0), &token).unwrap();
    let mut view = View::default();
    let ticket = view.begin_render(&f.c, &frame, &plan);
    token.cancel();
    let out = f.c.render(
        &ticket,
        &frame,
        &plan,
        &rig.renderer,
        P::Interactive,
        &token,
    );
    assert_eq!(
        out.map(|_| ()),
        Err(RenderFailure::Gpu(GpuError::Cancelled))
    );
    let s = f.c.stats();
    assert_eq!(
        (s.uploads, s.lut_uploads, s.draws, s.hits, s.output_hits),
        (
            before.uploads,
            before.lut_uploads,
            before.draws,
            before.hits,
            before.output_hits
        )
    );
}

#[test]
fn cancelled_request_with_cold_source_does_nothing() {
    cancelled_request_does_nothing("gpu-cx-cold", 0);
}

#[test]
fn cancelled_request_with_warm_raw_frame_does_nothing() {
    cancelled_request_does_nothing("gpu-cx-raw", 1);
}

#[test]
fn cancelled_request_with_warm_output_does_nothing() {
    cancelled_request_does_nothing("gpu-cx-out", 2);
}

// ---- Adapter selection, opening check, device loss ----

/// (backend, key, type, open result)
type Card = (Backend, &'static str, DeviceKind, Result<(), GpuError>);

struct Machine {
    cards: Vec<Card>,
    opened: Vec<String>,
}

impl AdapterSource for Machine {
    type Device = String;
    fn list(&mut self, backend: Backend) -> Result<Vec<Candidate>, GpuError> {
        Ok(self
            .cards
            .iter()
            .filter(|c| c.0 == backend)
            .map(|c| Candidate {
                id: AdapterId {
                    backend,
                    key: c.1.to_string(),
                },
                kind: c.2,
            })
            .collect())
    }
    fn open(&mut self, c: &Candidate) -> Result<String, GpuError> {
        self.opened.push(format!("{:?}:{}", c.id.backend, c.id.key));
        let card = self
            .cards
            .iter()
            .find(|k| k.0 == c.id.backend && k.1 == c.id.key)
            .unwrap();
        card.3.clone().map(|()| c.id.key.clone())
    }
}

fn pick(
    cards: Vec<Card>,
    policy: Policy,
    quarantine: &Quarantine,
) -> (Selection<String>, Vec<String>) {
    let mut m = Machine {
        cards,
        opened: Vec::new(),
    };
    let s = select_adapters(BackendChoice::Auto, &policy, quarantine, &mut m);
    (s, m.opened)
}

fn chosen(s: &Selection<String>) -> Option<(Backend, &str)> {
    s.device.as_ref().map(|(b, d)| (*b, d.as_str()))
}

#[test]
fn adapter_matrix_is_deterministic() {
    use Backend::{Dx12, Vulkan};
    use DeviceKind::{Discrete, Integrated, Software};
    let ok = || Ok(());
    let bad = || Err(GpuError::UnsupportedFormat("R8Uint".into()));
    let run = |cards| pick(cards, Policy::default(), &Quarantine::default());

    let (s, _) = run(vec![(Dx12, "igpu", Integrated, ok())]);
    assert_eq!(chosen(&s), Some((Dx12, "igpu")));
    // Vulkan only.
    let (s, _) = run(vec![(Vulkan, "v", Discrete, ok())]);
    assert_eq!(chosen(&s), Some((Vulkan, "v")));
    assert!(matches!(s.attempts[0].error, Some(GpuError::NoAdapter(_))));
    // Both failed: CPU.
    let (s, opened) = run(vec![
        (
            Dx12,
            "a",
            Discrete,
            Err(GpuError::DeviceRequest("x".into())),
        ),
        (Vulkan, "a", Discrete, Err(GpuError::DeviceLost)),
    ]);
    assert!(s.device.is_none() && s.adapter.is_none());
    assert_eq!((opened.len(), s.attempts.len()), (2, 2));
    // The first adapter is incompatible and the second suitable: stays on the same backend without
    // moving to Vulkan.
    let (s, opened) = run(vec![
        (Dx12, "old", Discrete, bad()),
        (Dx12, "igpu", Integrated, ok()),
        (Vulkan, "old", Discrete, ok()),
    ]);
    assert_eq!(chosen(&s), Some((Dx12, "igpu")));
    assert_eq!(opened, ["Dx12:old", "Dx12:igpu"]);
    // A wrong opening draw passes the next candidate.
    let (s, _) = run(vec![
        (
            Dx12,
            "a",
            Discrete,
            Err(GpuError::SelfTestFailed("x".into())),
        ),
        (Vulkan, "a", Discrete, ok()),
    ]);
    assert_eq!(chosen(&s), Some((Vulkan, "a")));
    // A software adapter is not counted as hardware and is not opened.
    let (s, opened) = run(vec![(Dx12, "warp", Software, ok())]);
    assert!(s.device.is_none() && opened.is_empty());
    assert!(matches!(
        s.attempts[0].error,
        Some(GpuError::SoftwareAdapter(_))
    ));
    // Two cards with the same name are separate keys; the same key is not opened twice.
    let (s, opened) = run(vec![
        (Dx12, "rtx#0", Discrete, bad()),
        (Dx12, "rtx#0", Discrete, bad()),
        (Dx12, "rtx#1", Discrete, ok()),
    ]);
    assert_eq!(chosen(&s), Some((Dx12, "rtx#1")));
    assert_eq!(opened, ["Dx12:rtx#0", "Dx12:rtx#1"]);
}

#[test]
fn power_preference_limits_and_quarantine_apply_to_selection() {
    use Backend::Dx12;
    use DeviceKind::{Discrete, Integrated};
    let both = || {
        vec![
            (Dx12, "igpu", Integrated, Ok(())),
            (Dx12, "dgpu", Discrete, Ok(())),
        ]
    };
    let q = Quarantine::default();
    let (s, _) = pick(both(), Policy::default(), &q);
    assert_eq!(chosen(&s), Some((Dx12, "dgpu")));
    let low = Policy {
        low_power: true,
        ..Policy::default()
    };
    assert_eq!(chosen(&pick(both(), low, &q).0), Some((Dx12, "igpu")));
    let none = Policy {
        time_budget: Duration::ZERO,
        ..Policy::default()
    };
    let (s, opened) = pick(both(), none, &q);
    assert!(s.device.is_none() && opened.is_empty());

    let id = AdapterId {
        backend: Dx12,
        key: "dgpu".into(),
    };
    let mut q = Quarantine::default();
    // Temporary/input errors do not quarantine the device.
    for e in [
        GpuError::QueueFull,
        GpuError::InProgress,
        GpuError::Cancelled,
        GpuError::Timeout,
        GpuError::OutOfMemory,
        GpuError::HostBudget("x".into()),
        GpuError::GpuBudget {
            requested: 2,
            limit: 1,
        },
    ] {
        assert!(!q.record(&id, &e), "{e:?}");
    }
    assert!(!q.contains(&id));
    assert!(q.record(&id, &GpuError::DeviceLost));
    let (s, opened) = pick(both(), Policy::default(), &q);
    assert_eq!(chosen(&s), Some((Dx12, "igpu")));
    assert_eq!(opened, ["Dx12:igpu"]);
}

#[test]
fn startup_self_test_accepts_correct_and_rejects_wrong_drawing() {
    let rig = Rig::new("gpu-selftest");
    let device = || {
        let d = Arc::new(Dev::default());
        let limits = DeviceLimits {
            max_texture_dimension_2d: 2048,
            max_buffer_size: 1 << 24,
            shared_memory: false,
        };
        (Mock(d.clone(), limits), d)
    };
    let ram = rig.manager.snapshot().reserved.as_bytes();
    let (x, d) = device();
    assert_eq!(self_test(&x, &rig.manager, T), Ok(()));
    assert_eq!(d.draws.load(Ordering::SeqCst), 4);
    let (x, d) = device();
    d.corrupt.store(true, Ordering::SeqCst);
    assert!(matches!(
        self_test(&x, &rig.manager, T),
        Err(GpuError::SelfTestFailed(_))
    ));
    let (x, d) = device();
    d.lost.store(true, Ordering::SeqCst);
    assert_eq!(self_test(&x, &rig.manager, T), Err(GpuError::DeviceLost));
    let (x, d) = device();
    d.set_hold(true);
    assert_eq!(
        self_test(&x, &rig.manager, Duration::from_millis(20)),
        Err(GpuError::Timeout)
    );
    assert_eq!(rig.manager.snapshot().reserved.as_bytes(), ram);
}

#[test]
fn device_loss_finishes_the_latest_request_on_the_cpu_and_quarantines_the_adapter() {
    // `complete`: lost after drawing, before presentation.
    for complete in [false, true] {
        let (rig, f, frame, _) = windowed("gpu-recover", 1 << 20);
        let mut v = WindowView::default();
        assert!(v.recover_on_cpu(&rig.renderer).is_none());
        v.request(&f.c, &rig.renderer, &frame, &window(1.0))
            .unwrap();
        drain(&f, &rig.renderer, &mut v);
        f.d.set_hold(!complete);
        v.request(&f.c, &rig.renderer, &frame, &window(300.0))
            .unwrap();
        v.pump(&f.c, &rig.renderer).unwrap();
        v.request(&f.c, &rig.renderer, &frame, &window(600.0))
            .unwrap();
        f.d.lost.store(true, Ordering::SeqCst);
        let error = match v.pump(&f.c, &rig.renderer) {
            Err(RenderFailure::Gpu(e)) => e,
            other => panic!("loss not reported: {other:?}"),
        };
        assert_eq!(error, GpuError::DeviceLost);
        let cpu = v.recover_on_cpu(&rig.renderer).unwrap().unwrap();
        assert_eq!(cpu.as_gray8().unwrap(), &scalar(&rig, &frame, 600.0)[..]);
        assert!(v.front(&f.c).is_none() && !v.is_busy());
        let id = AdapterId {
            backend: Backend::Dx12,
            key: "a".into(),
        };
        let mut q = Quarantine::default();
        assert!(q.record(&id, &error));
        let cards = vec![(Backend::Dx12, "a", DeviceKind::Discrete, Ok(()))];
        let (s, opened) = pick(cards, Policy::default(), &q);
        assert!(s.device.is_none() && opened.is_empty());
        assert_eq!(s.attempts[0].error, Some(GpuError::Quarantined));
        // In a new device generation, the old front frame is not used.
        let next = fx_on(rig.manager.clone(), 1 << 20, 64, false);
        assert!(v.front(&next.c).is_none());
    }
}

#[test]
fn a_table_being_prepared_is_not_built_a_second_time_on_the_cpu() {
    let (rig, f, a, path) = windowed("gpu-twice", 1 << 20);
    rig.engine.invalidate_source(&path);
    let b = rig.decode_path(&path);
    assert_ne!(a.instance(), b.instance());
    for frame in [&a, &b] {
        f.c.acquire(frame, P::Interactive).unwrap();
    }
    f.c.progress();
    let cancel = RenderCancellation::new();
    let render = |frame: &FrameHandle| {
        let (plan, _) = rig.renderer.plan(frame, &window(1.0), &cancel).unwrap();
        let mut view = View::default();
        let ticket = view.begin_render(&f.c, frame, &plan);
        f.c.render(
            &ticket,
            frame,
            &plan,
            &rig.renderer,
            P::Interactive,
            &cancel,
        )
        .map(|_| ())
    };
    let (entered, open) = f.d.gate();
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| render(&a));
        entered
            .recv_timeout(HANG)
            .expect("table upload did not start");
        let second = render(&b);
        let _ = open.send(());
        assert_eq!(second, Err(RenderFailure::Gpu(GpuError::InProgress)));
        assert_eq!(slow.join().unwrap(), Ok(()));
    });
    assert_eq!(render(&b), Ok(()));
    let s = f.c.stats();
    assert_eq!((s.lut_builds, s.lut_uploads, s.draws), (1, 1, 2));
}

#[test]
fn outputs_are_recycled_when_the_byte_budget_fills_before_the_count_limit() {
    // 512x512: outputs are much larger than tables; the budget fills at 3 outputs, so the count
    // limit (8) is never reached.
    let rig = Rig::new("gpu-recycle");
    let values: Vec<i32> = (0..512 * 512).map(|i| (i % 4096) - 2048).collect();
    let frame = rig.decode("r.dcm", &Spec::new(512, 512, 16, 12, true).build(&values));
    let out = 512 * 512 + 16;
    let budget = 2 * 512 * 512 + 3 * out + 100 * 1024;
    let f = fx_on(rig.manager.clone(), budget, 64, false);
    let mut v = WindowView::default();
    for i in 0..30 {
        v.request(&f.c, &rig.renderer, &frame, &window(f64::from(i)))
            .unwrap();
        drain(&f, &rig.renderer, &mut v);
    }
    assert_eq!(front_bytes(&f, &v), scalar(&rig, &frame, 29.0));
    let s = f.c.stats();
    assert!(s.recycled >= 25, "{s:?}");
    assert!(s.gpu_peak <= budget);
}
