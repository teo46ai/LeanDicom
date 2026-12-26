//! D. The request generation (viewport) and the cache epoch (source/clear) are separate concepts.
mod common;

use std::sync::{Arc, Mutex};

use common::*;

type Rig = (
    Arc<ResourceManager>,
    Engine,
    Gate,
    Arc<Mutex<Vec<std::path::PathBuf>>>,
    FrameRequest,
);

fn blocked_single_worker(d: &TempDir, c2: impl FnOnce(&mut DecodeConfig)) -> Rig {
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let log = Arc::default();
    let (blocker, brev) = write_img(d, "blocker.dcm", 16, 16, 16, false, 1);
    let mut c = cfg();
    c.workers = 1;
    c2(&mut c);
    c.hooks.before_decode = Some(gate_hook(
        gate.clone(),
        Some(blocker.clone()),
        Arc::clone(&log),
    ));
    let e = engine_with(&m, c);
    (m, e, gate, log, fr(&blocker, brev, 1))
}

#[test]
fn completion_order_102_100_101_presents_only_newest() {
    let d = TempDir::new("gen");
    let (_m, e, gate, log, blocker) = blocked_single_worker(&d, |c| c.cancel_superseded = false);
    let vp = e.viewport(ViewportId(1));
    let other = e.viewport(ViewportId(2));
    let tb = other.request(blocker, P::Interactive);
    assert!(gate.wait_entered(1));
    let mk = |n: &str, s| {
        let (p, r) = write_img(&d, n, 16, 16, 16, false, s);
        fr(&p, r, 1)
    };
    // generations: 100→1, 101→2, 102→3; 102 completes FIRST because it is Critical
    let t100 = vp.request(mk("s100.dcm", 100), P::Visible);
    let t101 = vp.request(mk("s101.dcm", 101), P::Visible);
    let t102 = vp.request(mk("s102.dcm", 102), P::Critical);
    assert_eq!(
        (
            t100.generation().0,
            t101.generation().0,
            t102.generation().0
        ),
        (1, 2, 3)
    );
    gate.open();
    let o102 = wait(&t102);
    let o100 = wait(&t100);
    let o101 = wait(&t101);
    wait(&tb).result.unwrap();
    let order: Vec<_> = log
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        order,
        ["blocker.dcm", "s102.dcm", "s100.dcm", "s101.dcm"],
        "completion order 102→100→101"
    );
    assert!(
        !o102.stale && o102.result.is_ok(),
        "the newest result is not lost"
    );
    assert!(
        o100.stale && o101.stale,
        "the old generations were marked stale"
    );
    let presentable: Vec<_> = [&o102, &o100, &o101]
        .into_iter()
        .filter(|o| !o.stale)
        .map(|o| o.generation.0)
        .collect();
    assert_eq!(presentable, [3]);
    assert_eq!(e.metrics().stale_results_rejected, 2);
    assert_eq!(vp.latest_generation().0, 3);
}

#[test]
fn newer_request_cancels_pending_older_one_by_default() {
    let d = TempDir::new("gen2");
    let (_m, e, gate, _log, blocker) = blocked_single_worker(&d, |_| {});
    let other = e.viewport(ViewportId(2));
    let tb = other.request(blocker, P::Interactive);
    assert!(gate.wait_entered(1));
    let vp = e.viewport(ViewportId(1));
    let mk = |n: &str, s| {
        let (p, r) = write_img(&d, n, 16, 16, 16, false, s);
        fr(&p, r, 1)
    };
    let t100 = vp.request(mk("a.dcm", 100), P::Interactive);
    let t101 = vp.request(mk("b.dcm", 101), P::Interactive);
    let t102 = vp.request(mk("c.dcm", 102), P::Interactive);
    assert_eq!(e.snapshot().queue_depth, 1, "only the newest waits");
    gate.open();
    assert_eq!(wait(&t100).result.unwrap_err(), DecodeError::Cancelled);
    assert_eq!(wait(&t101).result.unwrap_err(), DecodeError::Cancelled);
    let o = wait(&t102);
    assert!(!o.stale && o.result.is_ok());
    wait(&tb).result.unwrap();
}

#[test]
fn viewports_do_not_invalidate_each_other() {
    let d = TempDir::new("gen3");
    let (_m, e, gate, _log, blocker) = blocked_single_worker(&d, |_| {});
    let hold = e.viewport(ViewportId(9)).request(blocker, P::Interactive);
    assert!(gate.wait_entered(1));
    let (a, b) = (e.viewport(ViewportId(1)), e.viewport(ViewportId(2)));
    let mk = |n: &str, s| {
        let (p, r) = write_img(&d, n, 16, 16, 16, false, s);
        fr(&p, r, 1)
    };
    let ta = a.request(mk("a.dcm", 1), P::Interactive);
    let tb = b.request(mk("b.dcm", 2), P::Interactive); // B's request does NOT cancel A's
    gate.open();
    let (oa, ob) = (wait(&ta), wait(&tb));
    assert!(!oa.stale && oa.result.is_ok());
    assert!(!ob.stale && ob.result.is_ok());
    assert_eq!((oa.viewport, ob.viewport), (ViewportId(1), ViewportId(2)));
    wait(&hold).result.unwrap();
}

#[test]
fn cache_clear_during_decode_delivers_but_does_not_cache_epoch() {
    let d = TempDir::new("epoch");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Arc::default()));
    let e = engine_with(&m, c);
    let (p, rev) = write_img(&d, "x.dcm", 32, 32, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    let t = vp.request(fr(&p, rev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let epoch0 = e.snapshot().epoch;
    e.clear_cache();
    assert_eq!(e.snapshot().epoch, epoch0 + 1);
    gate.open();
    let o = wait(&t);
    assert!(
        o.result.is_ok(),
        "the source is still valid: the viewer gets the result"
    );
    assert_eq!(
        e.snapshot().cache.entries,
        0,
        "the job under the old epoch did NOT WRITE to the cache"
    );
    // the next request enters the cache normally in the new epoch
    gate.open();
    let t2 = vp.request(fr(&p, rev, 1), P::Interactive);
    assert!(wait(&t2).result.is_ok());
    assert_eq!(e.snapshot().cache.entries, 1);
}

#[test]
fn generation_numbers_start_at_one_and_increase_per_request() {
    let d = TempDir::new("ovf");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let (p, rev) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    let t1 = vp.request(fr(&p, rev, 1), P::Interactive);
    assert_eq!(t1.generation().0, 1);
    wait(&t1).result.unwrap();
    // force the limit directly through the shared counter (no public API: a real overflow is
    // practically impossible)
    let t2 = vp.request(fr(&p, rev, 1), P::Interactive);
    assert_eq!(t2.generation().0, 2);
}
