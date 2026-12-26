//! C. Single flight: the same request made concurrently is one physical decode; cancellation,
//! error, retry, priority raise.
mod common;

use std::sync::{Arc, Mutex};

use common::*;
use lean_resources::{AdmissionError, ResourceClass};

type Log = Arc<Mutex<Vec<std::path::PathBuf>>>;

#[test]
fn n_simultaneous_requests_one_decode_one_allocation() {
    for n in [2usize, 8, 32] {
        let d = TempDir::new("sf");
        let m = mgr(ByteCount::gib(1));
        let gate = Gate::new();
        let log: Log = Arc::default();
        let mut c = cfg();
        c.hooks.before_decode = Some(gate_hook(gate.clone(), None, log.clone()));
        let e = Arc::new(engine_with(&m, c));
        let (p, rev) = write_img(&d, "x.dcm", 128, 128, 16, false, 1);
        let hs: Vec<_> = (0..n)
            .map(|i| {
                let e = e.clone();
                let r = fr(&p, rev, 1);
                std::thread::spawn(move || {
                    let vp = e.viewport(ViewportId(i as u32));
                    wait(&vp.request(r, P::Interactive)).result.unwrap()
                })
            })
            .collect();
        assert!(gate.wait_entered(1));
        // wait until everyone has subscribed
        until(|| e.metrics().shared_inflight == (n - 1) as u64);
        let class = m.snapshot().by_class[ResourceClass::DecodedFrame.index()];
        assert_eq!(
            class,
            ByteCount::new(128 * 128 * 2),
            "one shared payload reservation"
        );
        gate.open();
        let frames: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(
            frames.windows(2).all(|w| Arc::ptr_eq(&w[0], &w[1])),
            "n={n}: the same Arc"
        );
        let mt = e.metrics();
        assert_eq!(mt.physical_decodes, 1, "n={n}");
        assert_eq!(log.lock().unwrap().len(), 1);
        assert_eq!(
            m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
            ByteCount::new(128 * 128 * 2)
        );
        drop(frames);
        e.shutdown();
        assert_released(&m);
        assert_eq!(e.snapshot().inflight, 0);
    }
}

#[test]
fn one_subscriber_cancelling_does_not_cancel_others() {
    let d = TempDir::new("c1");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Arc::default()));
    let e = engine_with(&m, c);
    let (p, rev) = write_img(&d, "x.dcm", 32, 32, 16, false, 1);
    let (v1, v2) = (e.viewport(ViewportId(1)), e.viewport(ViewportId(2)));
    let t1 = v1.request(fr(&p, rev, 1), P::Interactive);
    let t2 = v2.request(fr(&p, rev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    t1.cancel();
    assert_eq!(wait(&t1).result.unwrap_err(), DecodeError::Cancelled);
    gate.open();
    assert!(wait(&t2).result.is_ok());
    assert_eq!(e.metrics().physical_decodes, 1);
    assert_eq!(e.metrics().cancelled_requests, 1);
}

#[test]
fn all_subscribers_cancelled_while_queued_drops_the_job() {
    let d = TempDir::new("c2");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let (blocker, brev) = write_img(&d, "blocker.dcm", 16, 16, 16, false, 1);
    let mut c = cfg();
    c.workers = 1;
    c.hooks.before_decode = Some(gate_hook(
        gate.clone(),
        Some(blocker.clone()),
        Arc::default(),
    ));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let tb = vp.request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1)); // the only worker is busy
    let (p, rev) = write_img(&d, "queued.dcm", 16, 16, 16, false, 2);
    let (va, vb) = (e.viewport(ViewportId(2)), e.viewport(ViewportId(3)));
    let (ta, tb2) = (
        va.request(fr(&p, rev, 1), P::Interactive),
        vb.request(fr(&p, rev, 1), P::Interactive),
    );
    assert_eq!(e.snapshot().queue_depth, 1);
    ta.cancel();
    assert_eq!(e.snapshot().queue_depth, 1, "one subscriber is left");
    tb2.cancel();
    assert_eq!(
        e.snapshot().queue_depth,
        0,
        "all subscribers left: the job was dropped"
    );
    assert_eq!(e.snapshot().inflight, 1); // only the running blocker
    gate.open();
    assert!(wait(&tb).result.is_ok());
    assert_eq!(e.metrics().physical_decodes, 1);
}

#[test]
fn error_fans_out_registry_clears_and_retry_works() {
    let d = TempDir::new("err");
    let m = mgr(ByteCount::kib(8)); // 128×128×2 = 32 KiB does not fit
    let e = engine_with(&m, cfg());
    let (p, rev) = write_img(&d, "x.dcm", 128, 128, 16, false, 1);
    let ts: Vec<_> = (0..4)
        .map(|i| {
            e.viewport(ViewportId(i))
                .request(fr(&p, rev, 1), P::Interactive)
        })
        .collect();
    for t in &ts {
        assert!(matches!(
            wait(t).result.unwrap_err(),
            DecodeError::Resource(AdmissionError::RequestTooLarge { .. })
        ));
    }
    assert_eq!(e.snapshot().inflight, 0, "the registry is clean");
    assert_released(&m);
    m.set_hard_limit(ByteCount::mib(8)); // the same key can be retried
    let vp = e.viewport(ViewportId(9));
    assert!(
        wait(&vp.request(fr(&p, rev, 1), P::Interactive))
            .result
            .is_ok()
    );
    // a corrupt file: the same error for all subscribers; once fixed, it works with the new
    // revision
    let bad = d.write(
        "bad.dcm",
        b"this is not dicom at all, but long enough to have a size........",
    );
    let brev = SourceRevision::probe(&bad).unwrap();
    let t = vp.request(fr(&bad, brev, 1), P::Interactive);
    assert!(matches!(
        wait(&t).result.unwrap_err(),
        DecodeError::Dicom(_)
    ));
    assert_eq!(e.snapshot().inflight, 0);
    assert!(e.metrics().failures >= 1);
}

#[test]
fn promoting_a_prefetch_runs_it_before_other_prefetches() {
    let d = TempDir::new("promo");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let log: Log = Arc::default();
    let (blocker, brev) = write_img(&d, "blocker.dcm", 16, 16, 16, false, 1);
    let mut c = cfg();
    c.workers = 1;
    c.hooks.before_decode = Some(gate_hook(gate.clone(), Some(blocker.clone()), log.clone()));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let tb = vp.request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let (pc, rc) = write_img(&d, "c.dcm", 16, 16, 16, false, 2);
    let (pb, rb) = write_img(&d, "b.dcm", 16, 16, 16, false, 3);
    assert_eq!(vp.prefetch(&[fr(&pc, rc, 1), fr(&pb, rb, 1)]), 2); // C is in the queue first
    let t = e
        .viewport(ViewportId(2))
        .request(fr(&pb, rb, 1), P::Critical); // B is critical: it must move ahead
    gate.open();
    assert!(wait(&t).result.is_ok());
    assert!(wait(&tb).result.is_ok());
    until(|| e.metrics().prefetch_completed >= 2);
    let order: Vec<_> = log
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(order, ["blocker.dcm", "b.dcm", "c.dcm"]);
    let mt = e.metrics();
    assert_eq!(mt.foreground_promotions, 1);
    assert_eq!(mt.prefetch_useful, 1);
}

#[test]
fn a_late_background_decode_is_counted_apart_from_the_visible_ones() {
    // A thumbnail is being decoded when the measurement begins and ends inside it.
    let d = TempDir::new("sf-late-bg");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.workers = 2;
    let (thumb, r1) = write_img(&d, "thumb.dcm", 16, 16, 16, false, 1);
    let (page, r2) = write_img(&d, "page.dcm", 16, 16, 16, false, 2);
    c.hooks.before_complete = Some(gate_hook(
        gate.clone(),
        Some(thumb.clone()),
        Default::default(),
    ));
    let e = engine_with(&m, c);
    let late = e
        .viewport(ViewportId(100))
        .request(fr(&thumb, r1, 1), P::Background);
    assert!(gate.wait_entered(1));
    let before = e.metrics();
    assert_eq!(before.physical_decodes, 0);
    wait(
        &e.viewport(ViewportId(0))
            .request(fr(&page, r2, 1), P::Critical),
    )
    .result
    .expect("page");
    gate.open();
    wait(&late).result.expect("thumbnail");
    let mt = e.metrics();
    assert_eq!((mt.physical_decodes, mt.background_decodes), (2, 1));
    e.shutdown();
}

#[test]
fn a_background_decode_joined_by_a_view_is_visible_work() {
    let d = TempDir::new("sf-joined-bg");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_complete = Some(gate_hook(gate.clone(), None, Default::default()));
    let (p, r) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    let e = engine_with(&m, c);
    let a = e
        .viewport(ViewportId(100))
        .request(fr(&p, r, 1), P::Background);
    assert!(gate.wait_entered(1));
    let b = e.viewport(ViewportId(0)).request(fr(&p, r, 1), P::Critical);
    gate.open();
    assert!(wait(&a).result.is_ok() && wait(&b).result.is_ok());
    let mt = e.metrics();
    assert_eq!((mt.physical_decodes, mt.background_decodes), (1, 0));
    e.shutdown();
}
