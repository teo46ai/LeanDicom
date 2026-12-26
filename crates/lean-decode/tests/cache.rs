//! A. Cache behavior + the raw pixel correctness of G.
mod common;

use std::sync::Arc;

use common::*;
use lean_dicom::DicomReader;

fn setup(cap: ByteCount) -> (TempDir, Arc<ResourceManager>, Engine) {
    let d = TempDir::new("cache");
    let m = mgr(ByteCount::gib(1));
    let mut c = cfg();
    c.cache.max_bytes = cap;
    let e = engine_with(&m, c);
    (d, m, e)
}

fn get(vp: &Viewport, r: &FrameRequest) -> DecodeOutcome {
    wait(&vp.request(r.clone(), P::Interactive))
}

#[test]
fn first_miss_then_hit_shares_one_arc() {
    let (d, m, e) = setup(ByteCount::mib(8));
    let (p, rev) = write_img(&d, "a.dcm", 64, 64, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    let r = fr(&p, rev, 1);
    let a = get(&vp, &r);
    assert!(!a.from_cache);
    let b = get(&vp, &r);
    assert!(b.from_cache);
    assert!(Arc::ptr_eq(
        a.result.as_ref().unwrap(),
        b.result.as_ref().unwrap()
    ));
    let mt = e.metrics();
    assert_eq!(
        (
            mt.cache_misses,
            mt.cache_hits,
            mt.physical_decodes,
            mt.requests
        ),
        (1, 1, 1, 2)
    );
    assert!(vp.lookup_unverified(&r.key).is_some());
    drop((a, b));
    e.shutdown();
    assert_released(&m);
}

#[test]
fn raw_pixels_equal_lean_dicom_for_all_formats() {
    let (d, _m, e) = setup(ByteCount::mib(8));
    let vp = e.viewport(ViewportId(1));
    for (i, (bits, signed)) in [(8u16, false), (8, true), (16, false), (16, true)]
        .into_iter()
        .enumerate()
    {
        let (p, rev) = write_img(&d, &format!("f{i}.dcm"), 33, 17, bits, signed, 5 + i as u16);
        let out = get(&vp, &fr(&p, rev, 1));
        let f = out.result.unwrap();
        let (meta, direct) = DicomReader::default().read_frame(&p).unwrap();
        assert_eq!(
            f.pixels().to_pixel_buffer(),
            direct.pixels,
            "bits={bits} signed={signed}"
        );
        assert_eq!(*f.format(), direct.format);
        assert_eq!(f.format().signed(), signed);
        // calibration was NOT applied EARLY; the raw tags were kept
        assert_eq!(*f.calibration(), meta.calibration);
        assert_eq!(f.rescale().unwrap().unwrap().intercept, -1024.0);
        assert_eq!(f.rows(), 33);
        assert_eq!(f.columns(), 17);
        assert_eq!(f.payload_bytes().as_bytes(), 33 * 17 * u64::from(bits / 8));
    }
}

#[test]
fn repeating_the_same_request_100_times_decodes_once() {
    // This test measures ONLY that the same FrameRequest sent 100 times makes one raw decode. That
    // 100 DIFFERENT window settings are produced end to end (render included) from one decode is to
    // be tested separately with the renderer, and does not count as passed here.
    let (d, _m, e) = setup(ByteCount::mib(8));
    let (p, rev) = write_img(&d, "w.dcm", 64, 64, 16, false, 2);
    let vp = e.viewport(ViewportId(1));
    for _ in 0..100 {
        get(&vp, &fr(&p, rev, 1)).result.unwrap();
    }
    assert_eq!(e.metrics().physical_decodes, 1);
    assert_eq!(e.metrics().cache_hits, 99);
}

#[test]
fn byte_based_eviction_respects_capacity() {
    let frame = 64 * 64 * 2 + ENTRY_OVERHEAD;
    let (d, m, e) = setup(ByteCount::new(frame * 3));
    let vp = e.viewport(ViewportId(1));
    let reqs: Vec<_> = (0..8u16)
        .map(|i| {
            let (p, rev) = write_img(&d, &format!("e{i}.dcm"), 64, 64, 16, false, i);
            fr(&p, rev, 1)
        })
        .collect();
    for r in &reqs {
        get(&vp, r).result.unwrap();
        let s = e.snapshot().cache;
        assert!(s.cached_bytes <= frame * 3, "{s:?}");
    }
    let s = e.snapshot().cache;
    assert_eq!(s.entries, 3);
    assert_eq!(e.metrics().evictions, 5);
    // The evicted frames have no outside owner: the payload is really freed, as soon as the worker
    // that delivered the last one lets go of it.
    let held =
        || m.snapshot().by_class[lean_resources::ResourceClass::DecodedFrame.index()].as_bytes();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while held() != s.payload_bytes && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(held(), s.payload_bytes);
}

#[test]
fn entry_larger_than_cache_is_delivered_uncached_without_purging() {
    let (d, _m, e) = setup(ByteCount::new(16 * 1024));
    let vp = e.viewport(ViewportId(1));
    let (sp, srev) = write_img(&d, "small.dcm", 8, 8, 16, false, 1);
    get(&vp, &fr(&sp, srev, 1)).result.unwrap();
    let (bp, brev) = write_img(&d, "big.dcm", 128, 128, 16, false, 2); // 32 KiB > 16 KiB
    let out = get(&vp, &fr(&bp, brev, 1));
    assert!(out.result.is_ok());
    let s = e.snapshot().cache;
    assert_eq!(s.entries, 1, "the large frame did not evict the small one");
    assert_eq!(e.metrics().uncached_deliveries, 1);
    assert!(vp.lookup_unverified(&fr(&sp, srev, 1).key).is_some());
}

#[test]
fn disabled_cache_decodes_every_time() {
    let (d, m, e) = setup(ByteCount::ZERO);
    let (p, rev) = write_img(&d, "n.dcm", 32, 32, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    for _ in 0..3 {
        get(&vp, &fr(&p, rev, 1)).result.unwrap();
    }
    assert_eq!(e.metrics().physical_decodes, 3);
    assert_eq!(e.snapshot().cache.entries, 0);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn clear_series_and_source_invalidation() {
    let (d, m, e) = setup(ByteCount::mib(8));
    let vp = e.viewport(ViewportId(1));
    let mk = |n: &str, s: u16, series: u64| {
        let (p, rev) = write_img(&d, n, 32, 32, 16, false, s);
        fr(&p, rev, series)
    };
    let (a, b, c) = (mk("a.dcm", 1, 10), mk("b.dcm", 2, 10), mk("c.dcm", 3, 20));
    for r in [&a, &b, &c] {
        get(&vp, r).result.unwrap();
    }
    assert_eq!(e.snapshot().cache.entries, 3);
    e.invalidate_series(SeriesTag(10));
    assert_eq!(e.snapshot().cache.entries, 1);
    assert!(vp.lookup_unverified(&c.key).is_some() && vp.lookup_unverified(&a.key).is_none());
    e.invalidate_source(&c.key.path);
    assert_eq!(e.snapshot().cache.entries, 0);
    get(&vp, &a).result.unwrap();
    e.clear_cache();
    assert_eq!(e.snapshot().cache.entries, 0);
    assert!(e.metrics().source_invalidations >= 2);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn external_owner_keeps_reservation_after_eviction() {
    // A 10 MiB frame; cache → two outside owners → evicted from the cache → one is dropped → the
    // last is dropped.
    let d = TempDir::new("ext");
    let m = mgr(ByteCount::gib(1));
    let mut c = cfg();
    c.cache.max_bytes = ByteCount::mib(64);
    let e = engine_with(&m, c);
    let (p, rev) = write_img(&d, "big.dcm", 2560, 2048, 16, false, 3); // 10 MiB
    let vp = e.viewport(ViewportId(1));
    let f1 = get(&vp, &fr(&p, rev, 1)).result.unwrap();
    let f2 = e.lookup_unverified(&fr(&p, rev, 1).key).unwrap();
    let ten = ByteCount::mib(10);
    assert_eq!(f1.payload_bytes(), ten);
    let class = |m: &ResourceManager| {
        m.snapshot().by_class[lean_resources::ResourceClass::DecodedFrame.index()]
    };
    assert_eq!(class(&m), ten); // single physical allocation
    e.clear_cache(); // cache ownership has ended
    let s = e.snapshot();
    assert_eq!(s.cache.entries, 0);
    assert_eq!(
        class(&m),
        ten,
        "the payload was not released early while outside owners existed"
    );
    assert_eq!(s.outside_cache_bytes, ten);
    drop(f1);
    assert_eq!(class(&m), ten);
    drop(f2);
    assert_eq!(class(&m), ByteCount::ZERO);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn scan_does_not_evict_reused_entries() {
    let frame = 32 * 32 * 2 + ENTRY_OVERHEAD;
    let (d, _m, e) = setup(ByteCount::new(frame * 6));
    let vp = e.viewport(ViewportId(1));
    let mk = |i: u16| {
        let (p, rev) = write_img(&d, &format!("s{i}.dcm"), 32, 32, 16, false, i);
        fr(&p, rev, 1)
    };
    let (hot1, hot2) = (mk(1000), mk(1001));
    for _ in 0..2 {
        get(&vp, &hot1).result.unwrap();
        get(&vp, &hot2).result.unwrap();
    }
    for i in 0..40 {
        get(&vp, &mk(i)).result.unwrap(); // a single-pass scan
    }
    assert!(
        vp.lookup_unverified(&hot1.key).is_some() && vp.lookup_unverified(&hot2.key).is_some(),
        "the ones used again were kept"
    );
    assert!(e.snapshot().cache.protected_entries >= 2);
}

/// In the past `frame != 0` was always `Unsupported("multi-frame objects")`. Now the frame index is
/// passed to the reader; in a single-frame file, frame 1 is still refused (frame 0 is NOT given
/// SILENTLY), with the reason `FrameIndexOutOfRange`. Real multi-frame acceptance is in
/// `tests/multiframe.rs`.
#[test]
fn different_frames_are_different_keys_and_a_missing_frame_is_rejected() {
    let (d, _m, e) = setup(ByteCount::mib(8));
    let (p, rev) = write_img(&d, "m.dcm", 16, 16, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    let mut r = fr(&p, rev, 1);
    get(&vp, &r).result.unwrap();
    r.key.frame = 1;
    assert_eq!(
        get(&vp, &r).result.unwrap_err(),
        DecodeError::Dicom(lean_decode::DicomFailure::new(
            &lean_dicom::DicomError::FrameIndexOutOfRange {
                frame: 1,
                frames: 1
            }
        ))
    );
}

#[test]
fn consecutive_prefetches_do_not_evict_each_other_in_a_full_cache() {
    let frame = 32 * 32 * 2 + ENTRY_OVERHEAD;
    let (d, _m, e) = setup(ByteCount::new(frame * 8));
    let vp = e.viewport(ViewportId(1));
    let mk = |i: u16| {
        let (p, rev) = write_img(&d, &format!("p{i}.dcm"), 32, 32, 16, false, i);
        fr(&p, rev, 1)
    };
    for i in 0..8 {
        get(&vp, &mk(i)).result.unwrap(); // cache full (demand)
    }
    let ahead: Vec<_> = (100..104).map(mk).collect();
    vp.prefetch(&ahead);
    until(|| e.metrics().prefetch_completed >= 4);
    assert!(
        ahead.iter().all(|r| vp.lookup_unverified(&r.key).is_some()),
        "all four prefetches are alive"
    );
}

#[test]
fn a_clip_that_plays_in_a_full_cache_uses_every_frame_decoded_ahead() {
    let frame = 32 * 32 * 2 + ENTRY_OVERHEAD;
    let (d, _m, e) = setup(ByteCount::new(frame * 20));
    let vp = e.viewport(ViewportId(1));
    let mk = |i: u16| {
        let (p, rev) = write_img(&d, &format!("c{i}.dcm"), 32, 32, 16, false, i);
        fr(&p, rev, 1)
    };
    // Used twice: these fill the protected segment and are moved back one by one while playing.
    for i in 0..20 {
        let r = mk(i);
        get(&vp, &r).result.unwrap();
        assert!(get(&vp, &r).from_cache);
    }
    let clip: Vec<_> = (100..130).map(mk).collect();
    let before = e.metrics();
    for at in 0..clip.len() {
        get(&vp, &clip[at]).result.unwrap();
        let ahead: std::collections::HashSet<_> = clip[at + 1..]
            .iter()
            .take(4)
            .map(|r| r.key.clone())
            .collect();
        vp.cancel_prefetch_except(&ahead);
        vp.prefetch(&clip[at + 1..clip.len().min(at + 5)]);
        until(|| {
            let m = e.metrics();
            m.prefetch_completed - before.prefetch_completed
                == m.prefetch_submitted - before.prefetch_submitted
        });
    }
    let after = e.metrics();
    assert_eq!(after.prefetch_wasted - before.prefetch_wasted, 0);
    assert_eq!(
        after.physical_decodes - before.physical_decodes,
        clip.len() as u64,
        "every frame is decoded once"
    );
}
