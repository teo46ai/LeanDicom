//! F. Resource management, life cycle and shutdown.
mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use lean_resources::ResourceClass;

#[test]
fn hard_budget_rejection_leaks_nothing_and_recovers() {
    let d = TempDir::new("hard");
    let m = mgr(ByteCount::kib(256));
    let mut c = cfg();
    c.reserve_timeout = Some(Duration::from_millis(50));
    let e = engine_with(&m, c);
    let (big, brev) = write_img(&d, "big.dcm", 512, 512, 16, false, 1); // 512 KiB
    let vp = e.viewport(ViewportId(1));
    assert!(matches!(
        wait(&vp.request(fr(&big, brev, 1), P::Interactive))
            .result
            .unwrap_err(),
        DecodeError::Resource(_)
    ));
    assert!(e.metrics().resource_rejections >= 1);
    assert_released(&m);
    let (ok, orev) = write_img(&d, "ok.dcm", 32, 32, 16, false, 2);
    assert!(
        wait(&vp.request(fr(&ok, orev, 1), P::Interactive))
            .result
            .is_ok()
    );
}

#[test]
fn allocation_failure_and_decode_failure_release_everything() {
    let d = TempDir::new("fail");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let (p, rev) = write_img(&d, "a.dcm", 32, 32, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    m.inject_allocation_failures(1);
    assert_eq!(
        wait(&vp.request(fr(&p, rev, 1), P::Interactive))
            .result
            .unwrap_err(),
        DecodeError::Allocation
    );
    assert_released(&m);
    assert!(
        wait(&vp.request(fr(&p, rev, 1), P::Interactive))
            .result
            .is_ok(),
        "can be retried"
    );
    let bad = d.write("bad.dcm", &[0u8; 300]);
    let brev = SourceRevision::probe(&bad).unwrap();
    assert!(
        wait(&vp.request(fr(&bad, brev, 1), P::Interactive))
            .result
            .is_err()
    );
    e.clear_cache();
    assert_released(&m);
}

#[test]
fn repeated_cancellation_leaves_no_leaks() {
    let d = TempDir::new("cancel");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let reqs: Vec<_> = (0..20u16)
        .map(|i| {
            let (p, r) = write_img(&d, &format!("{i}.dcm"), 32, 32, 16, false, i);
            fr(&p, r, 1)
        })
        .collect();
    for round in 0..5 {
        let ts: Vec<_> = reqs
            .iter()
            .map(|r| vp.request(r.clone(), P::Visible))
            .collect();
        for (i, t) in ts.iter().enumerate() {
            if (i + round) % 2 == 0 {
                t.cancel();
            }
        }
        for t in &ts {
            let _ = wait(t);
        }
    }
    until(|| e.snapshot().inflight == 0);
    e.clear_cache();
    assert_released(&m);
}

#[test]
fn queue_full_is_a_controlled_error() {
    let d = TempDir::new("qfull");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let (blocker, brev) = write_img(&d, "blocker.dcm", 16, 16, 16, false, 1);
    let mut c = cfg();
    c.workers = 1;
    c.max_queued = 3;
    c.cancel_superseded = false;
    c.hooks.before_decode = Some(gate_hook(
        gate.clone(),
        Some(blocker.clone()),
        Arc::default(),
    ));
    let e = engine_with(&m, c);
    let hold = e
        .viewport(ViewportId(9))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let ts: Vec<_> = (0..6u16)
        .map(|i| {
            let (p, r) = write_img(&d, &format!("{i}.dcm"), 16, 16, 16, false, 10 + i);
            e.viewport(ViewportId(i as u32))
                .request(fr(&p, r, 1), P::Visible)
        })
        .collect();
    let mut full = 0;
    let mut rest = Vec::new();
    for t in &ts {
        match t.try_take() {
            Some(o) if matches!(o.result, Err(DecodeError::QueueFull)) => full += 1,
            Some(_) => {}
            None => rest.push(t),
        }
    }
    assert!(
        full >= 3,
        "requests beyond the queue limit got a controlled error: {full}"
    );
    gate.open();
    wait(&hold).result.unwrap();
    for t in rest {
        let _ = wait(t);
    }
    assert!(e.metrics().peak_queue_depth <= 3);
}

#[test]
fn shutdown_cancels_pending_closes_workers_and_keeps_shared_manager_open() {
    let d = TempDir::new("shut");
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
    let tb = e
        .viewport(ViewportId(9))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let (p, r) = write_img(&d, "q.dcm", 16, 16, 16, false, 2);
    let tq = e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Visible);
    let g2 = gate.clone();
    let opener = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        g2.open();
    });
    e.shutdown();
    opener.join().unwrap();
    assert!(matches!(
        wait(&tq).result,
        Err(DecodeError::Shutdown | DecodeError::Cancelled)
    ));
    let _ = wait(&tb);
    let s = e.snapshot();
    assert_eq!((s.inflight, s.queue_depth, s.cache.entries), (0, 0, 0));
    assert_eq!(
        wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Visible))
            .result
            .unwrap_err(),
        DecodeError::Shutdown
    );
    assert_released(&m);
    // the shared manager did NOT SHUT DOWN: another engine works with the same manager
    let e2 = engine_with(&m, cfg());
    assert!(
        wait(&e2.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Visible))
            .result
            .is_ok()
    );
}

#[test]
fn two_engines_share_one_manager_and_budget() {
    let d = TempDir::new("two");
    let m = mgr(ByteCount::mib(1));
    let (e1, e2) = (engine_with(&m, cfg()), engine_with(&m, cfg()));
    let (p, r) = write_img(&d, "a.dcm", 128, 128, 16, false, 1);
    let f1 = wait(
        &e1.viewport(ViewportId(1))
            .request(fr(&p, r, 1), P::Interactive),
    )
    .result
    .unwrap();
    let f2 = wait(
        &e2.viewport(ViewportId(1))
            .request(fr(&p, r, 1), P::Interactive),
    )
    .result
    .unwrap();
    assert!(
        !Arc::ptr_eq(&f1, &f2),
        "the engines have independent caches"
    );
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::new(2 * 128 * 128 * 2)
    );
    drop(e1);
    drop(f1);
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::new(128 * 128 * 2)
    );
    drop((e2, f2));
    assert_released(&m);
}

#[test]
fn pressure_shrinks_cache_and_external_owners_keep_over_target_visible() {
    let d = TempDir::new("press");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let mut held = Vec::new();
    for i in 0..10u16 {
        let (p, r) = write_img(&d, &format!("{i}.dcm"), 512, 1024, 16, false, i); // 1 MiB
        let f = wait(&vp.request(fr(&p, r, 1), P::Interactive))
            .result
            .unwrap();
        if i < 4 {
            held.push(f); // outside owners
        }
    }
    let before = e.snapshot();
    assert_eq!(before.cache.entries, 10);
    let mut snap = lean_resources::MemorySnapshot::new(ByteCount::gib(16), ByteCount::mib(100));
    snap.load_percent = Some(97);
    m.update_pressure_with(Ok(snap), Duration::ZERO);
    e.sync_with_manager();
    let after = e.snapshot();
    assert_eq!(after.pressure, lean_resources::PressureLevel::Critical);
    assert!(
        after.cache.entries < before.cache.entries,
        "the cache shrank"
    );
    // Target 8 MiB: the 3 oldest entries (7 fit instead of 8 because of the fixed cost per entry;
    // all three have outside owners) left the cache, but their payloads stay reserved until their
    // owners are dropped: physical usage appears above the target.
    assert_eq!(after.cache.entries, 7);
    assert_eq!(after.outside_cache_bytes, ByteCount::mib(3));
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::mib(10)
    );
    held.drain(..3); // the outside owners of the three frames that left the cache are dropped
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::mib(7)
    );
    // a second sync creates no busy loop: no further eviction
    let ev = e.metrics().evictions;
    e.sync_with_manager();
    assert_eq!(e.metrics().evictions, ev);
    drop(held);
    e.clear_cache();
    assert_released(&m);
}

#[test]
fn concurrent_stress_mixed_operations_no_leak_or_deadlock() {
    let d = TempDir::new("stress");
    let m = mgr(ByteCount::mib(64));
    let mut c = cfg();
    c.workers = 4;
    c.cache.max_bytes = ByteCount::kib(300);
    let e = Arc::new(engine_with(&m, c));
    let reqs: Arc<Vec<_>> = Arc::new(
        (0..24u16)
            .map(|i| {
                let (p, r) = write_img(&d, &format!("{i}.dcm"), 64, 64, 16, false, i);
                fr(&p, r, 1)
            })
            .collect(),
    );
    let errors = Arc::new(Mutex::new(Vec::new()));
    let hs: Vec<_> = (0..8u32)
        .map(|t| {
            let (e, reqs, errors) = (e.clone(), reqs.clone(), errors.clone());
            std::thread::spawn(move || {
                let vp = e.viewport(ViewportId(t));
                for k in 0..150usize {
                    let r = &reqs[(k * 7 + t as usize * 3) % reqs.len()];
                    let tk = vp.request(
                        r.clone(),
                        if k % 3 == 0 {
                            P::Prefetch
                        } else {
                            P::Interactive
                        },
                    );
                    match k % 11 {
                        0 => tk.cancel(),
                        5 => e.invalidate_series(SeriesTag(1)),
                        9 => e.clear_cache(),
                        _ => {}
                    }
                    if let Err(x) = wait(&tk).result
                        && !matches!(
                            x,
                            DecodeError::Cancelled
                                | DecodeError::Invalidated
                                | DecodeError::QueueFull
                        )
                    {
                        errors.lock().unwrap().push(format!("{x:?}"));
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert!(
        errors.lock().unwrap().is_empty(),
        "{:?}",
        errors.lock().unwrap()
    );
    until(|| e.snapshot().inflight == 0);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn engines_on_one_manager_keep_separate_reclaimable_contributions() {
    let d = TempDir::new("two-eng");
    let m = mgr(ByteCount::gib(1));
    let e1 = engine_with(&m, cfg());
    let e2 = engine_with(&m, cfg());
    let (p1, r1) = write_img(&d, "a.dcm", 64, 64, 16, false, 1);
    let (p2, r2) = write_img(&d, "b.dcm", 32, 32, 16, false, 2);
    wait(
        &e1.viewport(ViewportId(1))
            .request(fr(&p1, r1, 1), P::Interactive),
    )
    .result
    .unwrap();
    wait(
        &e2.viewport(ViewportId(1))
            .request(fr(&p2, r2, 1), P::Interactive),
    )
    .result
    .unwrap();
    e1.sync_with_manager();
    e2.sync_with_manager();
    // Each reported only its own frame; the total is the sum of both (one did not overwrite the
    // other).
    let both = m.snapshot().reclaimable.as_bytes();
    assert!(both >= (64 * 64 * 2 + 32 * 32 * 2) as u64, "total: {both}");
    e1.shutdown();
    let after = m.snapshot().reclaimable.as_bytes();
    assert!(
        after < both && after >= (32 * 32 * 2) as u64,
        "{after} < {both}"
    );
    e2.shutdown();
    assert_eq!(m.snapshot().reclaimable.as_bytes(), 0);
    assert_released(&m);
}
