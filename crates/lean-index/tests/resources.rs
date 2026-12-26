//! G. Central resource manager integration. Synchronization with `Gate`; no random sleep.
mod common;

use common::*;
use lean_resources::{ByteCount, ResourceClass, ResourceLimits, ResourceManager};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn dir(tag: &str, n: i64) -> TempDir {
    let d = TempDir::new(tag);
    for i in 0..n {
        d.write(
            &format!("{i:04}.dcm"),
            &slice(1, 1, i + 1, i as f64 * 2.0).build(),
        );
    }
    d
}

fn file_size(d: &TempDir) -> u64 {
    std::fs::metadata(d.path().join("0000.dcm")).unwrap().len()
}

fn engine_with(m: Option<Arc<ResourceManager>>, gate: Option<Gate>) -> IndexEngine {
    let hooks = TestHooks {
        before_read: gate.map(|g| -> PathHook { Arc::new(move |_| g.enter_and_wait()) }),
        ..Default::default()
    };
    IndexEngine::new(ScanOptions {
        workers: 3,
        resources: m,
        hooks,
        ..Default::default()
    })
    .unwrap()
}

fn until(mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "the condition did not come true");
        std::thread::yield_now();
    }
}

fn assert_clean(m: &ResourceManager) {
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::ZERO, "leaked reservation");
    assert_eq!(s.active_reservations, 0);
    assert_eq!(s.waiting_jobs, 0);
}

fn canonical(r: &ScanReport) -> String {
    summary::canonical_report(r)
}

#[test]
fn three_concurrent_scans_share_one_metadata_budget() {
    let dirs: Vec<_> = (0..3).map(|i| dir(&format!("res-share{i}"), 30)).collect();
    let size = file_size(&dirs[0]);
    let cap = ByteCount::new(size * 2); // all scans together at most 2 files
    let m = ResourceManager::new(ResourceLimits::new(cap));
    let gate = Gate::new();
    let e = engine_with(Some(m.clone()), Some(gate.clone()));
    let handles: Vec<_> = dirs
        .iter()
        .map(|d| e.start(ScanRequest::directory(d.path(), true)).unwrap())
        .collect();
    assert!(gate.wait_entered(2));
    // 3 scans × 3 workers exist; only 2 files may pass, the others wait on the central budget.
    until(|| m.snapshot().waiting_jobs >= 1);
    let s = m.snapshot();
    assert!(
        s.reserved <= cap,
        "shared budget exceeded: {} > {}",
        s.reserved,
        cap
    );
    assert_eq!(
        s.by_class[ResourceClass::MetadataWorking.index()],
        s.reserved
    );
    gate.open();
    for h in handles {
        let r = join_timeout(h, 60);
        assert_eq!(r.outcome, ScanOutcome::Completed);
        assert_eq!(r.index.instance_count(), 30);
        assert_eq!(r.stats.permits_outstanding, 0);
    }
    let s = m.snapshot();
    assert!(s.metrics.peak_reserved <= cap);
    assert!(s.metrics.peak_by_class[ResourceClass::MetadataWorking.index()] <= cap);
    assert_clean(&m);
}

#[test]
fn cancelled_scan_releases_and_others_continue() {
    let (da, db) = (dir("res-cancel-a", 30), dir("res-cancel-b", 30));
    let size = file_size(&da);
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::new(size * 2)));
    let gate = Gate::new();
    let e = engine_with(Some(m.clone()), Some(gate.clone()));
    let a = e.start(ScanRequest::directory(da.path(), true)).unwrap();
    let b = e.start(ScanRequest::directory(db.path(), true)).unwrap();
    assert!(gate.wait_entered(2));
    until(|| m.snapshot().waiting_jobs >= 1);
    a.cancel();
    m.wake_waiters();
    gate.open();
    let ra = join_timeout(a, 60);
    let rb = join_timeout(b, 60);
    assert_eq!(ra.outcome, ScanOutcome::Cancelled);
    assert_eq!(rb.outcome, ScanOutcome::Completed);
    assert_eq!(rb.index.instance_count(), 30);
    assert_eq!(ra.stats.permits_outstanding, 0);
    assert_eq!(rb.stats.permits_outstanding, 0);
    assert_clean(&m);
}

#[test]
fn final_index_is_identical_with_and_without_shared_manager() {
    let d = dir("res-determinism", 40);
    d.write("sub/dup.dcm", &slice(1, 1, 3, 4.0).build());
    let base = canonical(
        &engine_with(None, None)
            .scan(ScanRequest::directory(d.path(), true))
            .unwrap(),
    );
    let size = file_size(&d);
    for _ in 0..3 {
        let m = ResourceManager::new(ResourceLimits::new(ByteCount::new(size * 3)));
        let e = engine_with(Some(m.clone()), None);
        let hs: Vec<_> = (0..3)
            .map(|_| e.start(ScanRequest::directory(d.path(), true)).unwrap())
            .collect();
        for h in hs {
            let r = join_timeout(h, 60);
            assert_eq!(base, canonical(&r));
        }
        assert_clean(&m);
    }
}

#[test]
fn central_cap_smaller_than_one_file_still_completes() {
    let d = dir("res-tiny", 12);
    // much smaller than the file
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::new(8)));
    let r = join_timeout(
        engine_with(Some(m.clone()), None)
            .start(ScanRequest::directory(d.path(), true))
            .unwrap(),
        60,
    );
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.index.instance_count(), 12);
    assert!(m.snapshot().metrics.peak_reserved <= ByteCount::new(8));
    assert_clean(&m);
}

#[test]
fn manager_shutdown_cancels_scan_without_leaks() {
    let d = dir("res-shutdown", 30);
    let size = file_size(&d);
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::new(size)));
    let gate = Gate::new();
    let h = engine_with(Some(m.clone()), Some(gate.clone()))
        .start(ScanRequest::directory(d.path(), true))
        .unwrap();
    assert!(gate.wait_entered(1));
    until(|| m.snapshot().waiting_jobs >= 1);
    m.shutdown();
    gate.open();
    let r = join_timeout(h, 60);
    assert_eq!(r.outcome, ScanOutcome::Cancelled);
    assert_eq!(r.stats.permits_outstanding, 0);
    assert_clean(&m);
}
