//! Reclaiming unused cache frames before a foreground resource reservation. The sizes are small
//! (real memory is not filled): a 64x64x16 frame = 8192 B of payload, and the decode working buffer
//! is 64 KiB. The total needed for one decode (payload + working buffer) is 73,728 B.
mod common;

use std::time::{Duration, Instant};

use common::*;
use lean_decode::DecodeError;
use lean_resources::ResourceClass;

const P_BYTES: u64 = 64 * 64 * 2;
const NEED: u64 = P_BYTES + 64 * 1024;

fn short_timeout() -> lean_decode::DecodeConfig {
    let mut c = cfg();
    c.reserve_timeout = Some(Duration::from_millis(600));
    c.workers = 1;
    c
}

fn img(d: &TempDir, n: u16, rows: u16) -> (std::path::PathBuf, lean_decode::SourceRevision) {
    write_img(d, &format!("i{n}.dcm"), rows, rows, 16, false, n)
}

/// Fills the cache with `n` frames; keeps no outside owner (the results are dropped).
fn fill(e: &lean_decode::Engine, d: &TempDir, n: u16) {
    let vp = e.viewport(ViewportId(900));
    for i in 0..n {
        let (p, r) = img(d, i, 64);
        let t = vp.request(fr(&p, r, 1), P::Interactive);
        drop(wait(&t).result.expect("doldurma"));
    }
}

#[test]
fn combined_payload_and_scratch_recovers_by_evicting_only_what_is_needed() {
    // Hard 100 KiB, 80 KiB in the cache (10 frames), a new demand of payload + working buffer 72
    // KiB: 7 frames are enough.
    let d = TempDir::new("rc-b");
    let m = mgr(ByteCount::mib(8));
    let e = engine_with(&m, short_timeout());
    fill(&e, &d, 10);
    m.set_hard_limit(ByteCount::new(102_400));
    assert_eq!(e.snapshot().cache.entries, 10);
    let (p, r) = img(&d, 50, 64);
    let t0 = Instant::now();
    let out = wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical));
    assert!(
        out.result.is_ok(),
        "needless timeout: {:?}",
        out.result.err()
    );
    assert!(t0.elapsed() < Duration::from_millis(400));
    let met = e.metrics();
    assert_eq!(met.evictions, 7, "only as much as needed was evicted");
    assert!(
        e.snapshot().cache.entries >= 3,
        "the cache was not emptied completely"
    );
    assert!(met.reclaim_attempts >= 1 && met.reclaimed_bytes >= 7 * P_BYTES);
}

#[test]
fn metadata_reservation_recovers_from_a_single_large_unused_frame() {
    // One large frame (256x256x16 = 128 KiB) in the cache; the room left is not enough for the
    // metadata.
    let d = TempDir::new("rc-a");
    let z = 256u64 * 256 * 2;
    let m = mgr(ByteCount::mib(8));
    let e = engine_with(&m, short_timeout());
    let (bp, br) = img(&d, 1, 256);
    drop(
        wait(
            &e.viewport(ViewportId(900))
                .request(fr(&bp, br, 1), P::Interactive),
        )
        .result
        .unwrap(),
    );
    assert_eq!(e.snapshot().cache.entries, 1);
    m.set_hard_limit(ByteCount::new(z + 4000));
    let (p, r) = img(&d, 2, 64);
    let out = wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical));
    assert!(out.result.is_ok(), "{:?}", out.result.err());
    assert_eq!(e.metrics().evictions, 1);
}

#[test]
fn request_that_exactly_fits_after_eviction() {
    let d = TempDir::new("rc-x");
    let m = mgr(ByteCount::mib(8)); // 4 frames = 32,768; free 49,152; missing 24,576 = 3 frames
    let e = engine_with(&m, short_timeout());
    fill(&e, &d, 4);
    m.set_hard_limit(ByteCount::new(NEED + P_BYTES));
    let (p, r) = img(&d, 50, 64);
    assert!(
        wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical))
            .result
            .is_ok()
    );
    assert_eq!(e.metrics().evictions, 3);
    assert_eq!(
        e.snapshot().cache.entries,
        2,
        "1 remaining + the new result"
    );
}

#[test]
fn all_entries_externally_owned_times_out_without_useless_eviction() {
    let d = TempDir::new("rc-own");
    let m = mgr(ByteCount::mib(8));
    let e = engine_with(&m, short_timeout());
    let vp = e.viewport(ViewportId(900));
    let mut held = Vec::new();
    for i in 0..10 {
        let (p, r) = img(&d, i, 64);
        held.push(
            wait(&vp.request(fr(&p, r, 1), P::Interactive))
                .result
                .unwrap(),
        );
    }
    m.set_hard_limit(ByteCount::new(102_400));
    let (p, r) = img(&d, 50, 64);
    let out = wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical));
    assert!(matches!(out.result, Err(DecodeError::Resource(_))));
    let met = e.metrics();
    assert_eq!(
        met.evictions, 0,
        "evicting a frame with an outside owner frees no memory"
    );
    assert!(
        met.reclaim_attempts <= 4,
        "no busy loop: {}",
        met.reclaim_attempts
    );
    drop(held);
    // When the outside owners are released, the same request (a new demand) completes through
    // reclaim.
    let (p2, r2) = img(&d, 51, 64);
    assert!(
        wait(
            &e.viewport(ViewportId(1))
                .request(fr(&p2, r2, 1), P::Critical)
        )
        .result
        .is_ok()
    );
}

#[test]
fn partially_reclaimable_cache_evicts_only_unowned_entries() {
    let d = TempDir::new("rc-part");
    let m = mgr(ByteCount::mib(8));
    let e = engine_with(&m, short_timeout());
    let vp = e.viewport(ViewportId(900));
    let mut held = Vec::new();
    for i in 0..10 {
        let (p, r) = img(&d, i, 64);
        let f = wait(&vp.request(fr(&p, r, 1), P::Interactive))
            .result
            .unwrap();
        if i % 3 == 0 {
            held.push(f); // 0, 3, 6, 9 are held outside; 6 frames can be released (49,152)
        }
    }
    // free 20,480 + 6*8192 = 69,632 < 73,728: not enough → timeout, but were the 6 releasable
    // frames evicted?
    m.set_hard_limit(ByteCount::new(102_400));
    let (p, r) = img(&d, 50, 64);
    let out = wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical));
    assert!(
        matches!(out.result, Err(DecodeError::Resource(_))),
        "does not fit physically"
    );
    assert!(
        e.snapshot().cache.entries >= 4,
        "the 4 frames with outside owners are in place"
    );
    drop(held);
}

#[test]
fn impossible_request_does_not_evict_anything() {
    let d = TempDir::new("rc-imp");
    let m = mgr(ByteCount::mib(8));
    let e = engine_with(&m, short_timeout());
    fill(&e, &d, 3);
    m.set_hard_limit(ByteCount::new(60_000)); // the decode (73,728) never fits any more
    let before = e.snapshot().cache.entries;
    let (p, r) = img(&d, 50, 64);
    let t0 = Instant::now();
    let out = wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical));
    assert!(out.result.is_err());
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "a permanent refusal does not wait"
    );
    assert_eq!(e.metrics().evictions, 0);
    assert_eq!(e.snapshot().cache.entries, before);
}

#[test]
fn frame_class_limit_is_recovered_by_evicting_frames_only() {
    let d = TempDir::new("rc-cls");
    let lim = ResourceLimits::new(ByteCount::mib(4))
        .class_limit(ResourceClass::DecodedFrame, ByteCount::new(10 * P_BYTES));
    let m = ResourceManager::new(lim);
    let e = engine_with(&m, short_timeout());
    fill(&e, &d, 10);
    m.set_hard_limit(ByteCount::new(4 * 1024 * 1024));
    let (p, r) = img(&d, 50, 64);
    assert!(
        wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical))
            .result
            .is_ok()
    );
    assert_eq!(
        e.metrics().evictions,
        1,
        "only one frame for the class share"
    );
}

#[test]
fn background_request_is_rejected_and_never_reclaims_foreground_entries() {
    let d = TempDir::new("rc-bg");
    let m = mgr(ByteCount::mib(8));
    let e = engine_with(&m, short_timeout());
    fill(&e, &d, 10);
    m.set_hard_limit(ByteCount::new(102_400));
    let (p, r) = img(&d, 50, 64);
    let out = wait(
        &e.viewport(ViewportId(1))
            .request(fr(&p, r, 1), P::Background),
    );
    assert!(out.result.is_err());
    assert_eq!(e.metrics().evictions, 0);
    assert_eq!(e.snapshot().cache.entries, 10);
}

#[test]
fn shutdown_during_recovery_wait_ends_the_request_without_hanging() {
    let d = TempDir::new("rc-sd");
    let m = mgr(ByteCount::mib(8));
    let mut c = short_timeout();
    c.reserve_timeout = Some(Duration::from_secs(30));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(900));
    let mut held = Vec::new();
    for i in 0..10 {
        let (p, r) = img(&d, i, 64);
        held.push(
            wait(&vp.request(fr(&p, r, 1), P::Interactive))
                .result
                .unwrap(),
        );
    }
    m.set_hard_limit(ByteCount::new(102_400));
    let (p, r) = img(&d, 50, 64);
    let t = e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical);
    std::thread::sleep(Duration::from_millis(100));
    let t0 = Instant::now();
    e.shutdown();
    assert!(wait(&t).result.is_err());
    assert!(t0.elapsed() < Duration::from_secs(5));
    drop(held);
    assert_released(&m);
}

#[test]
fn cancellation_during_recovery_wait_is_prompt() {
    let d = TempDir::new("rc-cx");
    let m = mgr(ByteCount::mib(8));
    let mut c = short_timeout();
    c.reserve_timeout = Some(Duration::from_secs(30));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(900));
    let mut held = Vec::new();
    for i in 0..10 {
        let (p, r) = img(&d, i, 64);
        held.push(
            wait(&vp.request(fr(&p, r, 1), P::Interactive))
                .result
                .unwrap(),
        );
    }
    m.set_hard_limit(ByteCount::new(102_400));
    let (p, r) = img(&d, 50, 64);
    let t = e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical);
    std::thread::sleep(Duration::from_millis(100));
    t.cancel();
    let t0 = Instant::now();
    assert!(matches!(wait(&t).result, Err(DecodeError::Cancelled)));
    assert!(t0.elapsed() < Duration::from_secs(5));
    drop(held);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn concurrent_foreground_requests_all_complete_without_draining_the_whole_cache() {
    let d = TempDir::new("rc-conc");
    // Two workers may want 2 × 73,728 at the same time; hard is enough for both and for a few cache
    // frames.
    let m = mgr(ByteCount::mib(8));
    let mut c = cfg();
    c.workers = 2;
    c.reserve_timeout = Some(Duration::from_secs(5));
    let e = engine_with(&m, c);
    fill(&e, &d, 12); // full: roughly up to hard
    m.set_hard_limit(ByteCount::new(2 * NEED + 6 * P_BYTES));
    let tickets: Vec<_> = (0..4u16)
        .map(|i| {
            let (p, r) = img(&d, 60 + i, 64);
            e.viewport(ViewportId(10 + u32::from(i)))
                .request(fr(&p, r, 1), P::Critical)
        })
        .collect();
    for t in &tickets {
        assert!(wait(t).result.is_ok());
    }
    assert!(e.snapshot().cache.entries >= 1, "no mass eviction");
    drop(tickets);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn cache_disabled_never_reclaims() {
    let d = TempDir::new("rc-off");
    let m = mgr(ByteCount::new(102_400));
    let mut c = short_timeout();
    c.cache.max_bytes = ByteCount::new(0);
    let e = engine_with(&m, c);
    let (p, r) = img(&d, 1, 64);
    assert!(
        wait(&e.viewport(ViewportId(1)).request(fr(&p, r, 1), P::Critical))
            .result
            .is_ok()
    );
    let met = e.metrics();
    assert_eq!(met.reclaimed_bytes, 0);
    assert_eq!(met.evictions, 0);
}

#[test]
fn two_engines_sharing_a_manager_only_reclaim_their_own_cache() {
    let d = TempDir::new("rc-two");
    let m = mgr(ByteCount::mib(8));
    let e1 = engine_with(&m, short_timeout());
    let e2 = engine_with(&m, short_timeout());
    // 5 frames in the cache of e1 and 5 frames in the cache of e2 (80 KiB in total).
    let v1 = e1.viewport(ViewportId(900));
    let v2 = e2.viewport(ViewportId(900));
    for i in 0..8u16 {
        if i < 2 {
            let (p, r) = img(&d, i, 64);
            drop(
                wait(&v1.request(fr(&p, r, 1), P::Interactive))
                    .result
                    .unwrap(),
            );
        }
        let (p, r) = img(&d, 20 + i, 64);
        drop(
            wait(&v2.request(fr(&p, r, 1), P::Interactive))
                .result
                .unwrap(),
        );
    }
    m.set_hard_limit(ByteCount::new(102_400));
    let (p, r) = img(&d, 50, 64);
    let out = wait(
        &e2.viewport(ViewportId(1))
            .request(fr(&p, r, 1), P::Critical),
    );
    assert!(
        out.result.is_ok(),
        "{:?} e2 entries={} reclaimable={} attempts={} used={:?}",
        out.result.err(),
        e2.snapshot().cache.entries,
        e2.snapshot().cache.reclaimable_bytes,
        e2.metrics().reclaim_attempts,
        m.snapshot().reserved
    );
    assert_eq!(
        e1.metrics().evictions,
        0,
        "the cache of another engine is not cleared"
    );
    assert_eq!(e1.snapshot().cache.entries, 2);
    assert!(e2.metrics().evictions >= 1);
    drop(out);
    e1.shutdown();
    e2.shutdown();
    assert_released(&m);
}
