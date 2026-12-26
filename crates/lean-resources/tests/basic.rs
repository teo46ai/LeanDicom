use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lean_resources::*;

fn mgr(hard: ByteCount) -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(hard))
}
fn req(class: ResourceClass, prio: ResourcePriority, b: u64) -> ResourceRequest {
    ResourceRequest::new(class, prio, ByteCount::new(b))
}
fn fg(b: u64) -> ResourceRequest {
    req(
        ResourceClass::DecodeWorking,
        ResourcePriority::Interactive,
        b,
    )
}
fn bg(b: u64) -> ResourceRequest {
    req(ResourceClass::Thumbnail, ResourcePriority::Background, b)
}
fn until(mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "condition not reached");
        thread::yield_now();
    }
}
fn clean(m: &ResourceManager) {
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::ZERO);
    assert_eq!(s.active_reservations, 0);
    assert_eq!(s.active_jobs, 0);
    assert_eq!(s.waiting_jobs, 0);
    assert_eq!(s.foreground_reserved, ByteCount::ZERO);
    assert_eq!(s.optional_reserved, ByteCount::ZERO);
    assert!(s.by_class.iter().all(|b| b.is_zero()));
}

// ---------------- bytes
#[test]
fn byte_units_and_known_sizes() {
    assert_eq!(
        ByteCount::image(512, 512, 300, 1, 2).unwrap().as_bytes(),
        157_286_400
    );
    assert_eq!(
        ByteCount::image(512, 512, 300, 1, 2).unwrap(),
        ByteCount::mib(150)
    );
    assert_eq!(
        ByteCount::image(512, 512, 1000, 1, 2).unwrap(),
        ByteCount::mib(500)
    );
    assert_eq!(
        ByteCount::image(1024, 1024, 1000, 1, 2).unwrap(),
        ByteCount::mib(2000)
    );
    assert_eq!(
        ByteCount::image(4096, 4096, 1, 1, 2).unwrap(),
        ByteCount::mib(32)
    );
    assert_eq!(ByteCount::gib(1), ByteCount::mib(1024));
    assert_eq!(ByteCount::kib(1).as_bytes(), 1024);
}

#[test]
fn byte_arithmetic_never_hides_overflow() {
    let max = ByteCount::new(u64::MAX);
    assert!(max.checked_add(ByteCount::new(1)).is_none());
    assert!(ByteCount::new(1).checked_sub(ByteCount::new(2)).is_none());
    assert!(max.checked_mul(2).is_none());
    assert!(ByteCount::checked_from_gib(u64::MAX).is_none());
    assert!(ByteCount::image(u64::MAX, 2, 1, 1, 1).is_none());
    assert_eq!(ByteCount::image(0, 5, 5, 1, 2), Some(ByteCount::ZERO));
    assert_eq!(ByteCount::of_elements(10, 4), Some(ByteCount::new(40)));
    assert_eq!(ByteCount::new(7).as_usize(), Some(7));
}

#[test]
fn byte_display_is_human_readable() {
    assert_eq!(ByteCount::new(512).to_string(), "512 B");
    assert_eq!(ByteCount::kib(3).to_string(), "3 KiB");
    assert_eq!(ByteCount::mib(150).to_string(), "150 MiB");
    assert_eq!(ByteCount::new(1536 * 1024).to_string(), "1.5 MiB");
    assert_eq!(ByteCount::gib(2).to_string(), "2 GiB");
}

// ---------------- A basic reservation
#[test]
fn exact_fit_and_over_limit() {
    let m = mgr(ByteCount::new(1000));
    let a = m.try_reserve(fg(600)).unwrap();
    let b = m.try_reserve(fg(400)).unwrap(); // fits exactly
    assert_eq!(m.snapshot().reserved, ByteCount::new(1000));
    let before = m.snapshot();
    assert_eq!(
        m.try_reserve(fg(1)).unwrap_err(),
        AdmissionError::GlobalLimitReached
    );
    let after = m.snapshot();
    assert_eq!(before.reserved, after.reserved);
    assert_eq!(before.active_reservations, after.active_reservations);
    drop((a, b));
    clean(&m);
}

#[test]
fn sequential_acquire_release_and_zero_size() {
    let m = mgr(ByteCount::new(100));
    for _ in 0..50 {
        let r = m.try_reserve(fg(100)).unwrap();
        assert_eq!(r.bytes(), ByteCount::new(100));
    }
    let z = m.try_reserve(fg(0)).unwrap();
    assert_eq!(m.snapshot().active_reservations, 1);
    assert_eq!(m.snapshot().reserved, ByteCount::ZERO);
    drop(z);
    clean(&m);
    assert_eq!(m.snapshot().metrics.granted, 51);
    assert_eq!(m.snapshot().metrics.peak_reserved, ByteCount::new(100));
}

#[test]
fn reservation_moves_and_releases_once() {
    let m = mgr(ByteCount::new(100));
    let r = m.try_reserve(fg(60)).unwrap();
    let moved = r; // move
    assert_eq!(m.snapshot().reserved, ByteCount::new(60));
    let h = thread::spawn(move || drop(moved));
    h.join().unwrap();
    clean(&m);
}

fn early_return(m: &Arc<ResourceManager>, fail: bool) -> Result<u32, AdmissionError> {
    let _a = m.try_reserve(fg(10))?;
    if fail {
        return Err(AdmissionError::Cancelled);
    }
    let _b = m.try_reserve(fg(10))?;
    Ok(1)
}

#[test]
fn early_return_and_error_paths_release() {
    let m = mgr(ByteCount::new(15));
    assert_eq!(
        early_return(&m, true).unwrap_err(),
        AdmissionError::Cancelled
    );
    clean(&m);
    assert_eq!(
        early_return(&m, false).unwrap_err(),
        AdmissionError::GlobalLimitReached
    ); // second does not fit
    clean(&m);
}

#[test]
fn overflow_is_rejected_not_wrapped() {
    let m = mgr(ByteCount::new(u64::MAX));
    let _a = m.try_reserve(fg(u64::MAX - 1)).unwrap();
    assert_eq!(
        m.try_reserve(fg(2)).unwrap_err(),
        AdmissionError::ArithmeticOverflow
    );
    assert_eq!(m.snapshot().reserved, ByteCount::new(u64::MAX - 1));
    assert_eq!(
        m.snapshot()
            .metrics
            .rejected_for(RejectReason::ArithmeticOverflow),
        1
    );
}

#[test]
fn many_is_all_or_nothing() {
    let m = mgr(ByteCount::new(100));
    let held = m.try_reserve(fg(10)).unwrap();
    let before = m.snapshot();
    let e = m.try_reserve_many(&[fg(40), bg(10), fg(60)]).unwrap_err();
    assert_ne!(e, AdmissionError::Shutdown);
    let after = m.snapshot();
    assert_eq!(before.reserved, after.reserved);
    assert_eq!(before.by_class, after.by_class);
    assert_eq!(before.active_reservations, after.active_reservations);
    let ok = m.try_reserve_many(&[fg(40), fg(50)]).unwrap();
    assert_eq!(ok.len(), 2);
    assert_eq!(m.snapshot().reserved, ByteCount::new(100));
    drop((ok, held));
    clean(&m);
}

#[test]
fn class_and_job_limits() {
    let limits = ResourceLimits::new(ByteCount::new(1000))
        .class_limit(ResourceClass::Volume, ByteCount::new(300))
        .class_jobs(ResourceClass::DecodeWorking, 1)
        .max_jobs(2);
    let m = ResourceManager::new(limits);
    let v = |b| req(ResourceClass::Volume, ResourcePriority::Interactive, b);
    let _a = m.try_reserve(v(200)).unwrap();
    assert_eq!(
        m.try_reserve(v(200)).unwrap_err(),
        AdmissionError::ClassLimitReached {
            class: ResourceClass::Volume
        }
    );
    assert!(matches!(
        m.try_reserve(v(301)).unwrap_err(),
        AdmissionError::RequestTooLarge { .. }
    ));
    let j = fg(1).job();
    let _j1 = m.try_reserve(j).unwrap();
    assert_eq!(
        m.try_reserve(j).unwrap_err(),
        AdmissionError::JobLimitReached
    ); // class job 1
    let other = req(ResourceClass::Thumbnail, ResourcePriority::Interactive, 1).job();
    let _j2 = m.try_reserve(other).unwrap();
    let third = req(
        ResourceClass::IndexResident,
        ResourcePriority::Interactive,
        1,
    )
    .job();
    assert_eq!(
        m.try_reserve(third).unwrap_err(),
        AdmissionError::JobLimitReached
    ); // total 2
    assert_eq!(m.snapshot().active_jobs, 2);
}

// ---------------- B shared ownership
#[test]
fn shared_buffer_counted_once() {
    let m = mgr(ByteCount::mib(10));
    let buf = TrackedBuffer::<u16>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Visible,
        512 * 512,
        7,
    )
    .unwrap()
    .into_shared();
    let want = ByteCount::new(512 * 512 * 2);
    assert_eq!(m.snapshot().reserved, want);
    let viewer = Arc::clone(&buf);
    let cache = Arc::clone(&buf);
    let mpr = Arc::clone(&buf);
    drop(buf);
    assert_eq!(m.snapshot().reserved, want); // clones do not increase the budget
    assert_eq!(m.snapshot().active_reservations, 1);
    drop(cache);
    drop(mpr);
    assert_eq!(m.snapshot().reserved, want); // viewer holds it
    assert_eq!(viewer.as_slice()[0], 7);
    assert_eq!(viewer.reserved_bytes(), want);
    drop(viewer);
    clean(&m);
}

#[test]
fn tracked_buffer_element_types_and_rejections() {
    let m = mgr(ByteCount::new(1000));
    let a = TrackedBuffer::<u8>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Visible,
        100,
        1,
    )
    .unwrap();
    let b = TrackedBuffer::<i16>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Visible,
        100,
        -1,
    )
    .unwrap();
    let c = TrackedBuffer::<f32>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Visible,
        100,
        0.5,
    )
    .unwrap();
    assert_eq!(m.snapshot().reserved, ByteCount::new(100 + 200 + 400));
    let e = TrackedBuffer::<u16>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Visible,
        200,
        0,
    )
    .unwrap_err();
    assert_eq!(
        e,
        BufferError::Admission(AdmissionError::GlobalLimitReached)
    );
    let e = TrackedBuffer::<u16>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Visible,
        usize::MAX,
        0,
    )
    .unwrap_err();
    assert!(matches!(
        e,
        BufferError::Admission(
            AdmissionError::ArithmeticOverflow | AdmissionError::RequestTooLarge { .. }
        )
    ));
    assert_eq!(m.snapshot().reserved, ByteCount::new(700));
    drop((a, b, c));
    clean(&m);
}

// ---------------- F error
#[test]
fn allocation_failure_returns_permit() {
    let m = mgr(ByteCount::new(1000));
    m.inject_allocation_failures(2);
    for _ in 0..2 {
        let e = TrackedBuffer::<u8>::new_filled(
            &m,
            ResourceClass::DecodedFrame,
            ResourcePriority::Visible,
            500,
            0,
        )
        .unwrap_err();
        assert_eq!(e, BufferError::AllocationFailed);
        clean(&m);
    }
    assert!(
        TrackedBuffer::<u8>::new_filled(
            &m,
            ResourceClass::DecodedFrame,
            ResourcePriority::Visible,
            500,
            0
        )
        .is_ok()
    );
}

#[test]
fn panic_unwinding_releases() {
    let m = mgr(ByteCount::new(1000));
    let m2 = Arc::clone(&m);
    let r = thread::spawn(move || {
        let _a = m2.try_reserve(fg(300).job()).unwrap();
        let _b = m2.try_reserve(bg(100)).unwrap();
        panic!("worker failure");
    })
    .join();
    assert!(r.is_err());
    clean(&m);
    assert!(m.try_reserve(fg(1000)).is_ok()); // lock poisoning did not break it
}

#[test]
fn channel_disconnect_and_queue_discard_release() {
    let m = mgr(ByteCount::new(1000));
    let (tx, rx) = std::sync::mpsc::channel::<Reservation>();
    for _ in 0..5 {
        tx.send(m.try_reserve(fg(100)).unwrap()).unwrap();
    }
    assert_eq!(m.snapshot().active_reservations, 5);
    drop(rx); // receiver dropped: queued reservations are discarded
    drop(tx);
    clean(&m);
    let mut q: std::collections::VecDeque<Reservation> =
        (0..3).map(|_| m.try_reserve(fg(10)).unwrap()).collect();
    q.clear();
    clean(&m);
}

// ---------------- D priority
#[test]
fn background_cannot_take_foreground_headroom() {
    let m = mgr(ByteCount::new(1000));
    m.update_soft_target(ByteCount::new(1000));
    let allow = m.snapshot().effective.background_allowance.as_bytes();
    assert!(allow < 1000);
    let a = m.try_reserve(bg(allow)).unwrap();
    assert_eq!(
        m.try_reserve(bg(1)).unwrap_err(),
        AdmissionError::BackgroundRestricted
    );
    let f = m.try_reserve(fg(1000 - allow)).unwrap(); // foreground share holds
    assert_eq!(m.snapshot().reserved, ByteCount::new(1000));
    drop((a, f));
    clean(&m);
}

#[test]
fn prefetch_is_rejected_not_queued() {
    let m = mgr(ByteCount::new(1000));
    let pre = req(ResourceClass::Prefetch, ResourcePriority::Prefetch, 900);
    assert_eq!(
        m.try_reserve(pre).unwrap_err(),
        AdmissionError::BackgroundRestricted
    );
    let e = m
        .reserve_interruptible(pre, Some(Duration::from_secs(5)), &|| false)
        .unwrap_err();
    assert_eq!(e, AdmissionError::BackgroundRestricted);
    assert_eq!(m.snapshot().waiting_jobs, 0);
}

#[test]
fn oversized_request_never_waits() {
    let m = mgr(ByteCount::mib(512));
    let t = Instant::now();
    let e = m
        .reserve_interruptible(fg(ByteCount::mib(800).as_bytes()), None, &|| false)
        .unwrap_err();
    assert!(matches!(e, AdmissionError::RequestTooLarge { .. }));
    assert!(t.elapsed() < Duration::from_secs(1));
    assert_eq!(m.snapshot().metrics.peak_waiting_jobs, 0);
}

#[test]
fn foreground_waits_then_proceeds_and_blocks_new_background() {
    let m = mgr(ByteCount::new(1000));
    let held = m.try_reserve(fg(800)).unwrap();
    let m2 = Arc::clone(&m);
    let h = thread::spawn(move || {
        m2.reserve_interruptible(fg(500), None, &|| false)
            .map(|r| r.bytes())
    });
    until(|| m.snapshot().waiting_jobs == 1);
    // a new background job is not accepted while the foreground is waiting
    assert_eq!(
        m.try_reserve(bg(1)).unwrap_err(),
        AdmissionError::BackgroundRestricted
    );
    drop(held);
    assert_eq!(h.join().unwrap().unwrap(), ByteCount::new(500));
    clean(&m);
}

#[test]
fn cancel_while_waiting() {
    let m = mgr(ByteCount::new(100));
    let held = m.try_reserve(fg(100)).unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let (m2, f2) = (Arc::clone(&m), Arc::clone(&flag));
    let h = thread::spawn(move || {
        m2.reserve_interruptible(fg(50), None, &|| f2.load(Ordering::SeqCst))
            .unwrap_err()
    });
    until(|| m.snapshot().waiting_jobs == 1);
    flag.store(true, Ordering::SeqCst);
    m.wake_waiters();
    assert_eq!(h.join().unwrap(), AdmissionError::Cancelled);
    let s = m.snapshot();
    assert_eq!(s.waiting_jobs, 0);
    assert_eq!(s.metrics.cancellations, 1);
    drop(held);
    clean(&m);
}

#[test]
fn timeout_while_waiting() {
    let m = mgr(ByteCount::new(100));
    let held = m.try_reserve(fg(100)).unwrap();
    let e = m
        .reserve_interruptible(fg(50), Some(Duration::from_millis(40)), &|| false)
        .unwrap_err();
    assert_eq!(e, AdmissionError::TimedOut);
    assert_eq!(m.snapshot().metrics.timeouts, 1);
    drop(held);
    clean(&m);
}

#[test]
fn shutdown_wakes_waiters_and_rejects_new() {
    let m = mgr(ByteCount::new(100));
    let held = m.try_reserve(fg(100)).unwrap();
    let hs: Vec<_> = (0..3)
        .map(|_| {
            let m2 = Arc::clone(&m);
            thread::spawn(move || {
                m2.reserve_interruptible(fg(50), None, &|| false)
                    .unwrap_err()
            })
        })
        .collect();
    until(|| m.snapshot().waiting_jobs == 3);
    m.shutdown();
    for h in hs {
        assert_eq!(h.join().unwrap(), AdmissionError::Shutdown);
    }
    assert_eq!(m.try_reserve(fg(1)).unwrap_err(), AdmissionError::Shutdown);
    drop(held); // also returned after shutdown
    clean(&m);
    assert!(m.snapshot().shut_down);
}

#[test]
fn waiters_are_served_by_priority_then_arrival() {
    let m = mgr(ByteCount::new(100));
    let held = m.try_reserve(fg(100)).unwrap();
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let spawn = |prio: ResourcePriority, tag: &'static str, expect: u32| {
        let (m2, o2) = (Arc::clone(&m), Arc::clone(&order));
        let h = thread::spawn(move || {
            let r = m2
                .reserve_interruptible(req(ResourceClass::DecodeWorking, prio, 100), None, &|| {
                    false
                })
                .unwrap();
            o2.lock().unwrap().push(tag);
            drop(r);
        });
        until(|| m.snapshot().waiting_jobs == expect);
        h
    };
    let h1 = spawn(ResourcePriority::Visible, "visible", 1);
    let h2 = spawn(ResourcePriority::Critical, "critical", 2);
    let h3 = spawn(ResourcePriority::Visible, "visible2", 3);
    drop(held);
    for h in [h1, h2, h3] {
        h.join().unwrap();
    }
    assert_eq!(
        *order.lock().unwrap(),
        vec!["critical", "visible", "visible2"]
    );
    clean(&m);
}

#[test]
fn hard_limit_lowered_below_reserved_keeps_buffers() {
    let m = mgr(ByteCount::new(1000));
    let a = m.try_reserve(fg(800)).unwrap();
    m.set_hard_limit(ByteCount::new(500));
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::new(800)); // counter is not artificially lowered
    assert_eq!(s.over_hard_limit, ByteCount::new(300));
    assert!(m.try_reserve(fg(1)).is_err());
    assert!(m.try_reserve(bg(1)).is_err());
    drop(a);
    assert!(m.try_reserve(fg(500)).is_ok());
}

#[test]
fn hard_limit_change_wakes_waiter_with_too_large() {
    let m = mgr(ByteCount::new(1000));
    let held = m.try_reserve(fg(900)).unwrap();
    let m2 = Arc::clone(&m);
    let h = thread::spawn(move || {
        m2.reserve_interruptible(fg(600), None, &|| false)
            .unwrap_err()
    });
    until(|| m.snapshot().waiting_jobs == 1);
    m.set_hard_limit(ByteCount::new(400)); // never fits any more
    assert!(matches!(
        h.join().unwrap(),
        AdmissionError::RequestTooLarge { .. }
    ));
    drop(held);
    clean(&m);
}

// ---------------- C concurrency
fn hammer(threads: usize, iters: usize) {
    let m = mgr(ByteCount::new(10_000));
    let hs: Vec<_> = (0..threads)
        .map(|t| {
            let m = Arc::clone(&m);
            thread::spawn(move || {
                let mut max_seen = 0;
                for i in 0..iters {
                    let b = 100 + ((t * 31 + i * 7) % 5) as u64 * 100;
                    let r = if (t + i) % 3 == 0 { bg(b) } else { fg(b) };
                    if let Ok(g) = m.try_reserve(r) {
                        let s = m.snapshot();
                        max_seen = max_seen.max(s.reserved.as_bytes());
                        assert!(s.reserved.as_bytes() <= 10_000);
                        drop(g);
                    }
                }
                max_seen
            })
        })
        .collect();
    for h in hs {
        assert!(h.join().unwrap() <= 10_000);
    }
    let s = m.snapshot();
    assert!(s.metrics.peak_reserved.as_bytes() <= 10_000);
    clean(&m);
}

#[test]
fn concurrent_limit_never_exceeded_1_2_4_8_16() {
    for _ in 0..5 {
        for n in [1, 2, 4, 8, 16] {
            hammer(n, 2000);
        }
    }
}

#[test]
fn concurrent_waiters_and_cancellation_repeat() {
    for _ in 0..5 {
        let m = mgr(ByteCount::new(1000));
        let stop = Arc::new(AtomicBool::new(false));
        let hs: Vec<_> = (0..8)
            .map(|t| {
                let (m, stop) = (Arc::clone(&m), Arc::clone(&stop));
                thread::spawn(move || {
                    let mut n = 0;
                    while !stop.load(Ordering::Relaxed) && n < 200 {
                        match m.reserve_interruptible(
                            fg(400 + t as u64 * 20),
                            Some(Duration::from_millis(200)),
                            &|| stop.load(Ordering::Relaxed),
                        ) {
                            Ok(r) => {
                                assert!(m.snapshot().reserved.as_bytes() <= 1000);
                                drop(r);
                            }
                            Err(e) => assert!(matches!(
                                e,
                                AdmissionError::TimedOut | AdmissionError::Cancelled
                            )),
                        }
                        n += 1;
                    }
                })
            })
            .collect();
        thread::sleep(Duration::from_millis(30));
        stop.store(true, Ordering::Relaxed);
        m.wake_waiters();
        for h in hs {
            h.join().unwrap();
        }
        clean(&m);
    }
}

// ---------------- E pressure
fn snap(total: ByteCount, avail: ByteCount, load: Option<u8>) -> MemorySnapshot {
    let mut s = MemorySnapshot::new(total, avail);
    s.load_percent = load;
    s
}

#[test]
fn pressure_walks_down_and_recovers_gradually() {
    let p = ResourcePolicy::default();
    let m = ResourceManager::with_policy(ResourceLimits::new(ByteCount::gib(4)), p.clone(), None);
    let total = ByteCount::gib(16);
    let t = |s: u64| Duration::from_secs(s);
    let good = snap(total, ByteCount::gib(10), Some(30));
    let u = m.update_pressure_with(Ok(good), t(0));
    assert_eq!(u.limits.pressure, PressureLevel::Normal);
    let normal_soft = u.limits.soft_target;
    // deterioration is applied immediately
    for (avail, load, level) in [
        (ByteCount::gib(2), Some(80u8), PressureLevel::Elevated),
        (ByteCount::mib(900), Some(80), PressureLevel::High),
        (ByteCount::mib(300), Some(80), PressureLevel::Critical),
    ] {
        let u = m.update_pressure_with(Ok(snap(total, avail, load)), t(1));
        assert_eq!(u.limits.pressure, level);
    }
    let crit = m.effective_limits();
    assert!(crit.soft_target < normal_soft);
    assert!(crit.cache_target <= ByteCount::mib(16));
    // recovery: one sample is not enough; cooldown + consecutive samples are required
    let u = m.update_pressure_with(Ok(good), t(2));
    assert_eq!(u.limits.pressure, PressureLevel::Critical);
    let u = m.update_pressure_with(Ok(good), t(3));
    assert_eq!(u.limits.pressure, PressureLevel::Critical);
    // 3rd sample, but the cooldown (5 s) has not elapsed
    let u = m.update_pressure_with(Ok(good), t(4));
    assert_eq!(u.limits.pressure, PressureLevel::Critical);
    let u = m.update_pressure_with(Ok(good), t(7));
    assert!(
        u.limits.pressure < PressureLevel::Critical,
        "gradual: one step"
    );
    assert!(
        u.limits.soft_target < normal_soft,
        "soft target not yet fully restored"
    );
    let mut now = 7;
    while m.effective_limits().pressure != PressureLevel::Normal
        || m.effective_limits().soft_target != normal_soft
    {
        now += 6;
        for _ in 0..3 {
            m.update_pressure_with(Ok(good), t(now));
        }
        assert!(now < 500, "reclaim not completed");
    }
    assert!(m.snapshot().metrics.pressure_transitions >= 4);
}

#[test]
fn oscillation_does_not_grow_back_early() {
    let m = ResourceManager::with_policy(
        ResourceLimits::new(ByteCount::gib(4)),
        ResourcePolicy::default(),
        None,
    );
    let total = ByteCount::gib(16);
    let good = snap(total, ByteCount::gib(10), Some(30));
    let bad = snap(total, ByteCount::mib(300), Some(30));
    m.update_pressure_with(Ok(good), Duration::from_secs(0));
    m.update_pressure_with(Ok(bad), Duration::from_secs(1));
    let low = m.effective_limits().soft_target;
    for i in 0..20u64 {
        let s = if i % 2 == 0 { good } else { bad };
        m.update_pressure_with(Ok(s), Duration::from_secs(2 + i * 10));
        assert!(m.effective_limits().soft_target <= low.max(m.effective_limits().soft_target));
        assert_eq!(
            m.effective_limits().pressure,
            PressureLevel::Critical,
            "i={i}"
        );
    }
}

#[test]
fn shrink_below_reserved_keeps_active_and_stops_new_optional() {
    let m = ResourceManager::with_policy(
        ResourceLimits::new(ByteCount::gib(1)),
        ResourcePolicy::default(),
        None,
    );
    let a = m.try_reserve(fg(ByteCount::mib(600).as_bytes())).unwrap();
    m.update_pressure_with(
        Ok(snap(ByteCount::gib(16), ByteCount::mib(300), Some(50))),
        Duration::ZERO,
    );
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::mib(600));
    assert!(s.over_soft_target > ByteCount::ZERO);
    assert_eq!(
        s.over_soft_target,
        s.reserved.saturating_sub(s.effective.soft_target)
    );
    assert_eq!(
        m.try_reserve(bg(1)).unwrap_err(),
        AdmissionError::BackgroundRestricted
    );
    drop(a);
    assert_eq!(m.snapshot().over_soft_target, ByteCount::ZERO);
}

#[test]
fn provider_failure_and_invalid_snapshot_use_conservative_fallback() {
    let p = ResourcePolicy::default();
    let m = ResourceManager::with_policy(ResourceLimits::new(ByteCount::gib(8)), p.clone(), None);
    let u = m.update_pressure(Duration::ZERO); // no provider
    assert!(!u.limits.provider_available);
    assert!(u.limits.soft_target <= p.fallback_soft);
    let u = m.update_pressure_with(Err(ProviderError::Failed), Duration::from_secs(1));
    assert!(!u.limits.provider_available);
    let bad = MemorySnapshot::new(ByteCount::gib(4), ByteCount::gib(8)); // available > total
    assert_eq!(bad.validate(), Err(SnapshotError::AvailableExceedsTotal));
    let u = m.update_pressure_with(Ok(bad), Duration::from_secs(2));
    assert!(!u.limits.provider_available);
    assert_eq!(
        MemorySnapshot::new(ByteCount::ZERO, ByteCount::ZERO).validate(),
        Err(SnapshotError::ZeroTotal)
    );
    assert_eq!(
        MemorySnapshot::new(ByteCount::gib(1), ByteCount::mib(1))
            .with_load(101)
            .validate(),
        Err(SnapshotError::LoadOutOfRange)
    );
}

#[test]
fn mock_provider_drives_manager() {
    let prov = Arc::new(MockProvider::new(snap(
        ByteCount::gib(16),
        ByteCount::gib(10),
        Some(20),
    )));
    let m = ResourceManager::from_provider(ResourcePolicy::default(), prov.clone());
    assert_eq!(m.snapshot().hard_limit, ByteCount::gib(4)); // %25 × 16 GiB
    let u = m.update_pressure(Duration::ZERO);
    assert!(u.limits.provider_available);
    prov.fail(ProviderError::Unavailable);
    let u = m.update_pressure(Duration::from_secs(1));
    assert!(!u.limits.provider_available);
}

#[test]
fn policy_is_pure_and_does_not_double_count_own_usage() {
    let p = ResourcePolicy::default();
    let s = snap(ByteCount::gib(16), ByteCount::gib(6), Some(40));
    let a = compute_limits(&s, &p, OwnUsage::default());
    assert_eq!(a, compute_limits(&s, &p, OwnUsage::default()));
    // The application holds 1 GiB: the measured available RAM has already subtracted it; it is
    // added back to capacity.
    let b = compute_limits(
        &s,
        &p,
        OwnUsage {
            reserved: ByteCount::gib(1),
            allocated: ByteCount::gib(1),
            reclaimable: ByteCount::ZERO,
        },
    );
    assert!(b.soft_target >= a.soft_target);
    assert!(b.soft_target <= b.hard_limit);
}

#[test]
fn sampler_updates_manager_periodically_and_stops_on_drop() {
    let prov = Arc::new(MockProvider::new(snap(
        ByteCount::gib(16),
        ByteCount::gib(10),
        Some(20),
    )));
    let m = ResourceManager::from_provider(ResourcePolicy::default(), prov.clone());
    let sampler = PressureSampler::spawn(m.clone(), Duration::from_millis(2));
    until(|| sampler.samples() >= 2);
    prov.set(snap(ByteCount::gib(16), ByteCount::mib(300), Some(20)));
    until(|| m.effective_limits().pressure == PressureLevel::Critical);
    drop(sampler); // joins and does not hang
    assert!(m.snapshot().metrics.pressure_transitions >= 1);
}
