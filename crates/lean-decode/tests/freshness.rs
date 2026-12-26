//! B. Freshness: file change, deletion, truncation, change during decoding, invalidation and known
//! limits.
mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use common::*;

fn setup() -> (TempDir, Arc<ResourceManager>, Engine) {
    let d = TempDir::new("fresh");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    (d, m, e)
}

fn get(vp: &Viewport, r: &FrameRequest) -> DecodeOutcome {
    wait(&vp.request(r.clone(), P::Interactive))
}

fn set_mtime(p: &std::path::Path, t: SystemTime) {
    let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

#[test]
fn unchanged_file_hits() {
    let (d, _m, e) = setup();
    let (p, rev) = write_img(&d, "u.dcm", 32, 32, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    get(&vp, &fr(&p, rev, 1)).result.unwrap();
    assert!(get(&vp, &fr(&p, rev, 1)).from_cache);
}

#[test]
fn replaced_file_with_old_revision_is_rejected_and_new_revision_decodes_new_pixels() {
    let (d, _m, e) = setup();
    let (p, rev1) = write_img(&d, "r.dcm", 32, 32, 16, false, 1);
    let vp = e.viewport(ViewportId(1));
    let old = get(&vp, &fr(&p, rev1, 1)).result.unwrap();
    // same path, same size, DIFFERENT timestamp
    std::fs::write(&p, dicom_bytes(32, 32, 16, false, 2)).unwrap();
    set_mtime(&p, SystemTime::now() + Duration::from_secs(3));
    let rev2 = SourceRevision::probe(&p).unwrap();
    assert_eq!(rev1.size, rev2.size);
    assert_ne!(rev1.modified_ns, rev2.modified_ns);
    // a request with the old index revision: old metadata + new pixels are NOT combined SILENTLY
    // The unverified fast path gives the old entry (an explicit, separate API; a known limit).
    assert!(wait(&vp.request_unverified(fr(&p, rev1, 1), P::Interactive)).from_cache);
    // The default strict path does NOT PRESENT the old pixels to a request with the old revision,
    // and drops the entry.
    let r = get(&vp, &fr(&p, rev1, 1)).result;
    assert_eq!(r.unwrap_err(), DecodeError::Source(SourceProblem::Changed));
    assert!(vp.lookup_unverified(&fr(&p, rev1, 1).key).is_none());
    // a re-indexed request (new revision) decodes the new pixels; the old key does not hit the
    // cache
    let new = get(&vp, &fr(&p, rev2, 1));
    assert!(!new.from_cache);
    assert_ne!(
        old.pixels().to_pixel_buffer(),
        new.result.unwrap().pixels().to_pixel_buffer()
    );
    assert_eq!(e.metrics().physical_decodes, 2);
}

#[test]
fn size_change_deletion_and_truncation() {
    let (d, _m, e) = setup();
    let vp = e.viewport(ViewportId(1));
    let (p, rev) = write_img(&d, "s.dcm", 32, 32, 16, false, 1);
    std::fs::write(&p, dicom_bytes(40, 40, 16, false, 1)).unwrap(); // the size changed
    assert_eq!(
        get(&vp, &fr(&p, rev, 1)).result.unwrap_err(),
        DecodeError::Source(SourceProblem::Changed)
    );
    let (p2, rev2) = write_img(&d, "t.dcm", 32, 32, 16, false, 2);
    let bytes = std::fs::read(&p2).unwrap();
    std::fs::write(&p2, &bytes[..bytes.len() - 100]).unwrap(); // kesildi
    assert_eq!(
        get(&vp, &fr(&p2, rev2, 1)).result.unwrap_err(),
        DecodeError::Source(SourceProblem::Changed)
    );
    let (p3, rev3) = write_img(&d, "d.dcm", 32, 32, 16, false, 3);
    get(&vp, &fr(&p3, rev3, 1)).result.unwrap(); // in the cache
    std::fs::remove_file(&p3).unwrap();
    // a cache hit (revalidation off): a known limit, explicit invalidation is needed
    assert!(vp.lookup_unverified(&fr(&p3, rev3, 1).key).is_some());
    e.invalidate_source(&p3);
    assert_eq!(
        get(&vp, &fr(&p3, rev3, 1)).result.unwrap_err(),
        DecodeError::Source(SourceProblem::NotFound)
    );
}

#[test]
fn background_revalidation_drops_stale_entries() {
    let d = TempDir::new("reval");
    let m = mgr(ByteCount::gib(1));
    let mut c = cfg();
    c.revalidate_after = Some(Duration::ZERO);
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let (p, rev) = write_img(&d, "v.dcm", 32, 32, 16, false, 1);
    let r = fr(&p, rev, 1);
    get(&vp, &r).result.unwrap();
    set_mtime(&p, SystemTime::now() + Duration::from_secs(5)); // the file changed
    let _ = get(&vp, &r); // a hit (may be stale) → revalidation is triggered on the worker
    until(|| vp.lookup_unverified(&r.key).is_none());
    assert!(e.metrics().revalidations >= 1);
    assert!(e.metrics().source_invalidations >= 1);
}

#[test]
fn source_changed_during_decode_is_not_cached() {
    let d = TempDir::new("during");
    let m = mgr(ByteCount::gib(1));
    let (p, rev) = write_img(&d, "x.dcm", 32, 32, 16, false, 1);
    let mut c = cfg();
    let p2 = p.clone();
    c.hooks.after_decode = Some(Arc::new(move |_| {
        set_mtime(&p2, SystemTime::now() + Duration::from_secs(9))
    }));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let out = get(&vp, &fr(&p, rev, 1));
    assert_eq!(
        out.result.unwrap_err(),
        DecodeError::Source(SourceProblem::Changed)
    );
    assert_eq!(e.snapshot().cache.entries, 0);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn truncated_during_decode() {
    let d = TempDir::new("trunc");
    let m = mgr(ByteCount::gib(1));
    let (p, rev) = write_img(&d, "x.dcm", 32, 32, 16, false, 1);
    let mut c = cfg();
    let p2 = p.clone();
    c.hooks.before_decode = Some(Arc::new(move |_| {
        let f = std::fs::OpenOptions::new().write(true).open(&p2).unwrap();
        f.set_len(100).unwrap();
    }));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    assert_eq!(
        get(&vp, &fr(&p, rev, 1)).result.unwrap_err(),
        DecodeError::Source(SourceProblem::Changed)
    );
    assert_eq!(e.snapshot().cache.entries, 0);
}

#[test]
fn invalidated_while_in_flight_delivers_error_and_does_not_cache() {
    let d = TempDir::new("inval");
    let m = mgr(ByteCount::gib(1));
    let (p, rev) = write_img(&d, "x.dcm", 32, 32, 16, false, 1);
    let gate = Gate::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, log));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let t = vp.request(fr(&p, rev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    e.invalidate_source(&p);
    gate.open();
    assert_eq!(wait(&t).result.unwrap_err(), DecodeError::Invalidated);
    assert_eq!(e.snapshot().cache.entries, 0);
    until(|| e.snapshot().inflight == 0); // waits for the detached job to end
    e.shutdown();
    assert_released(&m);
}

#[test]
fn documented_limitation_same_size_and_timestamp_replacement_is_not_detected() {
    // Content that changes while size and timestamp are kept CANNOT be detected (no content digest
    // is computed). The caller must report it with `invalidate_source`.
    let (d, _m, e) = setup();
    let vp = e.viewport(ViewportId(1));
    let (p, rev) = write_img(&d, "l.dcm", 32, 32, 16, false, 1);
    let t = std::fs::metadata(&p).unwrap().modified().unwrap();
    let first = get(&vp, &fr(&p, rev, 1)).result.unwrap();
    std::fs::write(&p, dicom_bytes(32, 32, 16, false, 2)).unwrap();
    set_mtime(&p, t);
    assert_eq!(
        SourceRevision::probe(&p).unwrap(),
        rev,
        "the identity stayed the same"
    );
    let stale = get(&vp, &fr(&p, rev, 1));
    assert!(stale.from_cache, "stale hit: a known limit");
    assert!(Arc::ptr_eq(&first, stale.result.as_ref().unwrap()));
    e.invalidate_source(&p); // explicit notification solves it
    let fresh = get(&vp, &fr(&p, rev, 1)).result.unwrap();
    assert_ne!(
        first.pixels().to_pixel_buffer(),
        fresh.pixels().to_pixel_buffer()
    );
}

#[test]
fn renamed_unicode_and_percent_paths() {
    let (d, _m, e) = setup();
    let vp = e.viewport(ViewportId(1));
    let (p, rev) = write_img(&d, "orijinal.dcm", 16, 16, 16, false, 4);
    let renamed = d.path().join("renamed.dcm");
    std::fs::rename(&p, &renamed).unwrap();
    assert_eq!(
        get(&vp, &fr(&p, rev, 1)).result.unwrap_err(),
        DecodeError::Source(SourceProblem::NotFound)
    );
    let rev_new = SourceRevision::probe(&renamed).unwrap();
    assert_eq!(rev_new, rev, "a rename does not change size/time");
    get(&vp, &fr(&renamed, rev_new, 1)).result.unwrap();
    for name in [
        "çalışma-ğüşıöç/İstanbul.dcm",
        "%41%20100%.dcm",
        "a b%2Fc.dcm",
    ] {
        let (q, r) = write_img(&d, name, 16, 16, 16, false, 5);
        get(&vp, &fr(&q, r, 1)).result.unwrap();
        assert!(get(&vp, &fr(&q, r, 1)).from_cache, "{name}");
    }
}
