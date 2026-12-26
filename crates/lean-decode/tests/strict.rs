//! Source freshness (strict by default), verification/invalidation races, queue limits, series tag.
mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use common::*;

fn set_mtime(p: &std::path::Path, t: SystemTime) {
    let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

fn log() -> Arc<Mutex<Vec<std::path::PathBuf>>> {
    Arc::default()
}

/// The default configuration (strict verification included); only the worker count is fixed.
fn default_cfg() -> DecodeConfig {
    DecodeConfig {
        workers: 2,
        ..DecodeConfig::default()
    }
}

#[test]
fn default_request_rejects_old_revision_after_same_size_new_mtime() {
    let d = TempDir::new("s1");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, default_cfg());
    let vp = e.viewport(ViewportId(1));
    let (p, rev1) = write_img(&d, "a.dcm", 32, 32, 16, false, 1);
    assert!(
        wait(&vp.request(fr(&p, rev1, 1), P::Interactive))
            .result
            .is_ok()
    );
    std::fs::write(&p, dicom_bytes(32, 32, 16, false, 2)).unwrap();
    set_mtime(&p, SystemTime::now() + Duration::from_secs(5));
    let o = wait(&vp.request(fr(&p, rev1, 1), P::Interactive));
    assert_eq!(
        o.result.map(|f| f.payload_bytes()).unwrap_err(),
        DecodeError::Source(SourceProblem::Changed),
        "the first demand with the old key returned the old pixels"
    );
}

#[test]
fn default_request_reports_deleted_source() {
    let d = TempDir::new("s2");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, default_cfg());
    let vp = e.viewport(ViewportId(1));
    let (p, rev) = write_img(&d, "a.dcm", 32, 32, 16, false, 1);
    assert!(
        wait(&vp.request(fr(&p, rev, 1), P::Interactive))
            .result
            .is_ok()
    );
    std::fs::remove_file(&p).unwrap();
    let o = wait(&vp.request(fr(&p, rev, 1), P::Interactive));
    assert_eq!(
        o.result.map(|f| f.payload_bytes()).unwrap_err(),
        DecodeError::Source(SourceProblem::NotFound)
    );
}

#[test]
fn late_verification_of_old_revision_does_not_touch_new_revision() {
    let d = TempDir::new("s4");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = default_cfg();
    c.revalidate_after = Some(Duration::ZERO);
    let g = gate.clone();
    c.hooks.before_verify = Some(Arc::new(move |_| g.enter_and_wait()));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let (p, rev_a) = write_img(&d, "a.dcm", 32, 32, 16, false, 1);
    // Decode A and cache it (the first decode needs no verification).
    let first = vp.request(fr(&p, rev_a, 1), P::Interactive);
    let _ = first.wait(Duration::from_secs(30));
    // A is requested again: the verification waits at the gate.
    let ta = e
        .viewport(ViewportId(2))
        .request(fr(&p, rev_a, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    // The file is updated to revision B, and B is decoded and enters the cache (the gate holds only
    // the verification).
    std::fs::write(&p, dicom_bytes(32, 32, 16, false, 2)).unwrap();
    set_mtime(&p, SystemTime::now() + Duration::from_secs(5));
    let rev_b = SourceRevision::probe(&p).unwrap();
    assert_ne!(rev_a, rev_b);
    let tb = vp.request(fr(&p, rev_b, 1), P::Interactive);
    let _ = tb
        .wait(Duration::from_secs(30))
        .expect("B was decoded")
        .result
        .expect("B ok");
    gate.open(); // A's delayed verification runs now: the file is not A → it fails
    let _ = ta.wait(Duration::from_secs(30));
    // the delayed verification and its result were applied
    until(|| e.metrics().revalidations >= 1 && e.metrics().source_invalidations >= 1);
    until(|| e.snapshot().inflight == 0);
    assert!(
        vp.lookup_unverified(&fr(&p, rev_b, 1).key).is_some(),
        "A's delayed verification deleted the B entry"
    );
}

#[test]
fn invalidated_running_flight_is_not_joined_and_cannot_remove_the_new_flight() {
    let d = TempDir::new("s5");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = default_cfg();
    c.workers = 2;
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, log()));
    let e = engine_with(&m, c);
    let (p, rev) = write_img(&d, "a.dcm", 32, 32, 16, false, 1);
    let v1 = e.viewport(ViewportId(1));
    let t_old = v1.request(fr(&p, rev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    e.invalidate_source(&p);
    // A demand made AFTER the invalidation must not attach to the old (invalid) flight: a new
    // flight starts.
    let v2 = e.viewport(ViewportId(2));
    let t_new = v2.request(fr(&p, rev, 1), P::Interactive);
    assert!(
        gate.wait_entered(2),
        "the new demand must start a separate decode"
    );
    gate.open();
    assert_eq!(
        wait(&t_old).result.map(|f| f.payload_bytes()).unwrap_err(),
        DecodeError::Invalidated
    );
    let o = wait(&t_new);
    assert!(
        o.result.is_ok(),
        "the new demand attached to the invalid job and got an error: {:?}",
        o.result.as_ref().err()
    );
    until(|| e.snapshot().inflight == 0);
    assert_eq!(e.metrics().physical_decodes, 2);
    assert!(
        v2.lookup_unverified(&fr(&p, rev, 1).key).is_some(),
        "the new result is in the cache"
    );
}

#[test]
fn clear_cache_drops_queued_speculative_work_but_keeps_demand() {
    let d = TempDir::new("s8");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let (blocker, brev) = write_img(&d, "blocker.dcm", 16, 16, 16, false, 1);
    let mut c = default_cfg();
    c.workers = 1;
    c.max_optional_workers = 1;
    c.hooks.before_decode = Some(gate_hook(gate.clone(), Some(blocker.clone()), log()));
    let e = engine_with(&m, c);
    let hold = e
        .viewport(ViewportId(9))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let vp = e.viewport(ViewportId(1));
    let spec: Vec<_> = (0..3u16)
        .map(|i| {
            let (p, r) = write_img(&d, &format!("s{i}.dcm"), 16, 16, 16, false, 10 + i);
            fr(&p, r, 1)
        })
        .collect();
    assert_eq!(vp.prefetch(&spec), 3);
    let (dp, dr) = write_img(&d, "demand.dcm", 16, 16, 16, false, 30);
    let td = vp.request(fr(&dp, dr, 1), P::Interactive);
    e.clear_cache();
    gate.open();
    assert!(
        wait(&td).result.is_ok(),
        "a requested job completes after clear_cache too"
    );
    let _ = wait(&hold);
    until(|| e.snapshot().inflight == 0);
    assert_eq!(
        e.snapshot().cache.entries,
        1,
        "only the requested frame entered the cache; the speculative ones were dropped"
    );
    assert!(vp.lookup_unverified(&spec[0].key).is_none());
}

#[test]
fn same_frame_with_two_series_keeps_each_series_context() {
    let d = TempDir::new("s9");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    wait(&vp.request(fr(&p, rev, 1), P::Interactive))
        .result
        .unwrap();
    wait(&vp.request(fr(&p, rev, 2), P::Interactive))
        .result
        .unwrap(); // the same frame, a second series
    let key = fr(&p, rev, 1).key;
    e.invalidate_series(SeriesTag(1));
    assert!(
        vp.lookup_unverified(&key).is_some(),
        "the second series still uses it: invalidating the first series must not drop the frame"
    );
    e.invalidate_series(SeriesTag(2));
    assert!(vp.lookup_unverified(&key).is_none());
}

fn verify_gate_cfg(gate: &Gate) -> DecodeConfig {
    let mut c = default_cfg();
    let g = gate.clone();
    c.hooks.before_verify = Some(Arc::new(move |_| g.enter_and_wait()));
    c
}

#[test]
fn strict_hits_wait_for_worker_verification_and_coalesce() {
    let d = TempDir::new("v1");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let e = engine_with(&m, verify_gate_cfg(&gate));
    let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let v0 = e.viewport(ViewportId(0));
    // The first decode does not pass through the verification gate (the miss path).
    wait(&v0.request(fr(&p, rev, 1), P::Interactive))
        .result
        .unwrap();
    let tickets: Vec<_> = (1..=8)
        .map(|i| {
            e.viewport(ViewportId(i))
                .request(fr(&p, rev, 1), P::Interactive)
        })
        .collect();
    assert!(gate.wait_entered(1));
    assert!(
        tickets.iter().all(|t| !t.is_ready()),
        "it must not look ready before the verification ends"
    );
    // The unverified fast path is not blocked at the same time.
    let fast = e
        .viewport(ViewportId(20))
        .request_unverified(fr(&p, rev, 1), P::Interactive);
    assert!(fast.is_ready());
    gate.open();
    for t in &tickets {
        let o = wait(t);
        assert!(o.from_cache && o.result.is_ok());
    }
    assert_eq!(
        e.metrics().revalidations,
        1,
        "8 requests were merged into one verification"
    );
    assert_eq!(e.metrics().physical_decodes, 1);
}

#[test]
fn cancelling_a_verification_waiter_leaves_the_others() {
    let d = TempDir::new("v2");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let e = engine_with(&m, verify_gate_cfg(&gate));
    let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    wait(
        &e.viewport(ViewportId(0))
            .request(fr(&p, rev, 1), P::Interactive),
    )
    .result
    .unwrap();
    let t1 = e
        .viewport(ViewportId(1))
        .request(fr(&p, rev, 1), P::Interactive);
    let t2 = e
        .viewport(ViewportId(2))
        .request(fr(&p, rev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    t1.cancel();
    assert_eq!(
        wait(&t1).result.map(|f| f.payload_bytes()).unwrap_err(),
        DecodeError::Cancelled
    );
    gate.open();
    assert!(wait(&t2).result.is_ok());
}

#[test]
fn verification_respects_queue_limit_and_is_never_starved_by_optional_limit() {
    let d = TempDir::new("v3");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let (blocker, brev) = write_img(&d, "blocker.dcm", 16, 16, 16, false, 1);
    let mut c = default_cfg();
    c.workers = 1;
    c.max_queued = 1;
    // the optional job never runs; the foreground verification must still make progress
    c.max_optional_workers = 0;
    c.hooks.before_decode = Some(gate_hook(gate.clone(), Some(blocker.clone()), log()));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let imgs: Vec<_> = (0..3u16)
        .map(|i| {
            let (p, r) = write_img(&d, &format!("c{i}.dcm"), 16, 16, 16, false, 10 + i);
            fr(&p, r, 1)
        })
        .collect();
    for r in &imgs {
        wait(&vp.request(r.clone(), P::Interactive)).result.unwrap(); // cache it
    }
    let hold = e
        .viewport(ViewportId(9))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1)); // the only worker is busy
    let t0 = e
        .viewport(ViewportId(2))
        .request(imgs[0].clone(), P::Interactive); // the verification is queued (1/1)
    let t1 = e
        .viewport(ViewportId(3))
        .request(imgs[1].clone(), P::Interactive); // queue full
    assert!(matches!(
        t1.try_take().map(|o| o.result),
        Some(Err(DecodeError::QueueFull))
    ));
    let t0b = e
        .viewport(ViewportId(4))
        .request(imgs[0].clone(), P::Interactive); // joins the same verification
    assert!(!t0b.is_ready());
    gate.open();
    wait(&hold).result.unwrap();
    assert!(wait(&t0).result.is_ok() && wait(&t0b).result.is_ok());
    assert!(e.metrics().peak_queue_depth <= 1);
}

#[test]
fn invalidating_one_series_keeps_the_shared_flight_for_the_other() {
    let d = TempDir::new("v4");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = default_cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, log()));
    let e = engine_with(&m, c);
    let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let t1 = e
        .viewport(ViewportId(1))
        .request(fr(&p, rev, 1), P::Interactive);
    let t2 = e
        .viewport(ViewportId(2))
        .request(fr(&p, rev, 2), P::Interactive); // the same frame, a second series
    assert!(gate.wait_entered(1));
    e.invalidate_series(SeriesTag(1));
    gate.open();
    assert_eq!(
        wait(&t1).result.map(|f| f.payload_bytes()).unwrap_err(),
        DecodeError::Invalidated
    );
    assert!(
        wait(&t2).result.is_ok(),
        "the subscription of the second series continued"
    );
    assert_eq!(e.metrics().physical_decodes, 1);
    assert!(
        e.viewport(ViewportId(3))
            .lookup_unverified(&fr(&p, rev, 2).key)
            .is_some()
    );
}

#[test]
fn index_identity_mismatch_is_rejected_without_leaking_values() {
    let d = TempDir::new("v5");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let good = ExpectedIdentity {
        rows: Some(16),
        columns: Some(16),
        image_position: Some([-100.5, 20.0, 30.0]),
        ..Default::default()
    };
    assert!(
        wait(&vp.request(fr(&p, rev, 1).expect(good), P::Interactive))
            .result
            .is_ok()
    );
    let (p2, rev2) = write_img(&d, "b.dcm", 16, 16, 16, false, 2);
    let wrong = ExpectedIdentity {
        sop_instance_uid: Some("1.2.3.4".into()),
        ..Default::default()
    };
    let e1 = wait(&vp.request(fr(&p2, rev2, 1).expect(wrong), P::Interactive)).result;
    assert_eq!(
        e1.map(|f| f.payload_bytes()).unwrap_err(),
        DecodeError::MetadataMismatch("sop_instance_uid")
    );
    let (p3, rev3) = write_img(&d, "c.dcm", 16, 16, 16, false, 3);
    let moved = ExpectedIdentity {
        image_position: Some([-100.5, 20.0, 31.0]),
        ..Default::default()
    };
    let e2 = wait(&vp.request(fr(&p3, rev3, 1).expect(moved), P::Interactive)).result;
    assert_eq!(
        e2.map(|f| f.payload_bytes()).unwrap_err(),
        DecodeError::MetadataMismatch("image_position")
    );
    let (p4, rev4) = write_img(&d, "d.dcm", 16, 16, 16, false, 4);
    let rounded = ExpectedIdentity {
        image_position: Some([-100.5004, 20.0, 30.0]), // rounding noise is within the tolerance
        ..Default::default()
    };
    assert!(
        wait(&vp.request(fr(&p4, rev4, 1).expect(rounded), P::Interactive))
            .result
            .is_ok()
    );
    e.shutdown();
    assert_released(&m);
}

#[test]
fn metadata_and_pixels_come_from_one_open_file() {
    // After the metadata has been read, the path is pointed at other content with the same size and
    // the same (restored) mtime. One handle: pixels and metadata come from the SAME (original)
    // file; the record is consistent.
    let d = TempDir::new("v6");
    let m = mgr(ByteCount::gib(1));
    let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let original = lean_dicom::DicomReader::default()
        .read_frame(&p)
        .unwrap()
        .1
        .pixels;
    let t = std::fs::metadata(&p).unwrap().modified().unwrap();
    let mut c = cfg();
    let p2 = p.clone();
    let tmp = d.path().join("swap.dcm");
    let swap_bytes = dicom_bytes(16, 16, 16, false, 9);
    c.hooks.before_decode = Some(Arc::new(move |_| {
        std::fs::write(&tmp, &swap_bytes).unwrap();
        std::fs::rename(&tmp, &p2).unwrap(); // the path is another file now
        set_mtime(&p2, t);
    }));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let f = wait(&vp.request(fr(&p, rev, 1), P::Interactive))
        .result
        .expect("a consistent read");
    assert_eq!(
        f.pixels().to_pixel_buffer(),
        original,
        "the pixels come from the same (original) file as the metadata"
    );
}
