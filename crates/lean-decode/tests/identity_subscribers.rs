//! The expected identity is applied to EVERY subscriber (cache hit, verification waiters,
//! single-flight subscribers).
mod common;

use std::sync::Arc;

use common::*;
use lean_decode::{DecodeError, ExpectedIdentity, ViewportId};

// write_img: SOP = 1.2.826.0.1.3680043.10.999.1.{seed}.{rows}.{cols}; study/series/position are the
// Synth::ct defaults.
const STUDY: &str = "1.2.826.0.1.3680043.10.999.1";
const SERIES: &str = "1.2.826.0.1.3680043.10.999.1.2";

fn sop(seed: u16) -> String {
    format!("1.2.826.0.1.3680043.10.999.1.{seed}.16.16")
}

fn good(seed: u16) -> ExpectedIdentity {
    ExpectedIdentity {
        study_instance_uid: Some(STUDY.into()),
        series_instance_uid: Some(SERIES.into()),
        sop_instance_uid: Some(sop(seed).into()),
        rows: Some(16),
        columns: Some(16),
        image_position: Some([-100.5, 20.0, 30.0]),
    }
}

/// (field name, broken expectation)
fn wrongs(seed: u16) -> Vec<(&'static str, ExpectedIdentity)> {
    let g = good(seed);
    vec![
        (
            "sop_instance_uid",
            ExpectedIdentity {
                sop_instance_uid: Some("9.9".into()),
                ..g.clone()
            },
        ),
        (
            "series_instance_uid",
            ExpectedIdentity {
                series_instance_uid: Some("9.9".into()),
                ..g.clone()
            },
        ),
        (
            "study_instance_uid",
            ExpectedIdentity {
                study_instance_uid: Some("9.9".into()),
                ..g.clone()
            },
        ),
        (
            "rows",
            ExpectedIdentity {
                rows: Some(17),
                ..g.clone()
            },
        ),
        (
            "columns",
            ExpectedIdentity {
                columns: Some(17),
                ..g.clone()
            },
        ),
        (
            "image_position",
            ExpectedIdentity {
                image_position: Some([-100.5, 20.0, 31.0]),
                ..g.clone()
            },
        ),
    ]
}

fn mismatch(f: &'static str) -> DecodeError {
    DecodeError::MetadataMismatch(f)
}

#[test]
fn cache_hit_checks_each_requests_expectation() {
    for unverified in [false, true] {
        let d = TempDir::new("is-hit");
        let m = mgr(ByteCount::gib(1));
        let e = engine_with(&m, cfg());
        let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
        let va = e.viewport(ViewportId(1));
        let vb = e.viewport(ViewportId(2));
        // A fills the cache with the right expectation.
        let a = wait(&va.request(fr(&p, rev, 1).expect(good(1)), P::Interactive));
        assert!(a.result.is_ok());
        let a_frame = a.result.unwrap();
        for (field, bad) in wrongs(1) {
            let req = fr(&p, rev, 1).expect(bad);
            let t = if unverified {
                vb.request_unverified(req, P::Interactive)
            } else {
                vb.request(req, P::Interactive)
            };
            let out = wait(&t);
            assert_eq!(
                out.result.map(|f| f.payload_bytes()).unwrap_err(),
                mismatch(field),
                "hit, unverified={unverified}"
            );
        }
        // A's valid record is kept: a new request hits, the same Arc, one physical decode.
        let again = wait(&va.request(fr(&p, rev, 1).expect(good(1)), P::Interactive));
        assert!(again.from_cache);
        assert!(Arc::ptr_eq(&a_frame, &again.result.unwrap()));
        assert_eq!(e.metrics().physical_decodes, 1);
        drop(a_frame);
        e.shutdown();
        assert_released(&m);
    }
}

enum Who {
    Good,
    Wrong,
    None,
}

fn expect_for(w: &Who) -> Option<ExpectedIdentity> {
    match w {
        Who::Good => Some(good(1)),
        Who::Wrong => Some(wrongs(1).remove(0).1),
        Who::None => None,
    }
}

fn run_pair(a: Who, b: Who) -> (Result<(), DecodeError>, Result<(), DecodeError>, usize) {
    let d = TempDir::new("is-flight");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_complete = Some(gate_hook(gate.clone(), None, Default::default()));
    let e = engine_with(&m, c);
    let (p, rev) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    let mk = |w: &Who| {
        let r = fr(&p, rev, 1);
        match expect_for(w) {
            Some(x) => r.expect(x),
            None => r,
        }
    };
    let ta = e.viewport(ViewportId(1)).request(mk(&a), P::Interactive);
    assert!(
        gate.wait_entered(1),
        "the job is running and waits for delivery"
    );
    let tb = e.viewport(ViewportId(2)).request(mk(&b), P::Interactive);
    gate.open();
    let (oa, ob) = (wait(&ta), wait(&tb));
    let decodes = e.metrics().physical_decodes as usize;
    let shared = match (&oa.result, &ob.result) {
        (Ok(x), Ok(y)) => usize::from(Arc::ptr_eq(x, y)),
        _ => 0,
    };
    let ra = oa.result.map(|_| ());
    let rb = ob.result.map(|_| ());
    e.shutdown();
    assert_released(&m);
    (ra, rb, decodes * 10 + shared)
}

#[test]
fn single_flight_subscribers_each_get_their_own_verdict() {
    let (a, b, n) = run_pair(Who::Good, Who::Wrong);
    assert_eq!(
        (a, b),
        (Ok(()), Err(mismatch("sop_instance_uid"))),
        "A right, B wrong"
    );
    assert_eq!(n / 10, 1);
    let (a, b, _) = run_pair(Who::Wrong, Who::Good);
    assert_eq!(
        (a, b),
        (Err(mismatch("sop_instance_uid")), Ok(())),
        "A wrong, B right"
    );
    let (a, b, _) = run_pair(Who::None, Who::Wrong);
    assert_eq!(
        (a, b),
        (Ok(()), Err(mismatch("sop_instance_uid"))),
        "A without expectation, B wrong"
    );
    let (a, b, n) = run_pair(Who::Good, Who::Good);
    assert_eq!((a, b), (Ok(()), Ok(())));
    assert_eq!(n, 11, "one physical decode and the same Arc");
}

#[test]
fn prefetch_without_expectation_then_wrong_subscriber() {
    let d = TempDir::new("is-pf");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_complete = Some(gate_hook(gate.clone(), None, Default::default()));
    let e = engine_with(&m, c);
    let (p, rev) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    assert_eq!(e.viewport(ViewportId(1)).prefetch(&[fr(&p, rev, 1)]), 1);
    assert!(gate.wait_entered(1));
    let t = e
        .viewport(ViewportId(2))
        .request(fr(&p, rev, 1).expect(wrongs(1).remove(0).1), P::Interactive);
    gate.open();
    let out = wait(&t);
    assert_eq!(
        out.result.map(|f| f.payload_bytes()).unwrap_err(),
        mismatch("sop_instance_uid")
    );
    // The file is the same: the valid record is in the cache, and the right subscriber gets a hit.
    let ok = wait(
        &e.viewport(ViewportId(3))
            .request(fr(&p, rev, 1).expect(good(1)), P::Interactive),
    );
    assert!(ok.result.is_ok());
    assert_eq!(e.metrics().physical_decodes, 1);
    drop(ok);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn expected_identity_debug_does_not_print_uids_or_position() {
    let s = format!("{:?}", good(1));
    for secret in [STUDY, SERIES, "-100.5", "30"] {
        assert!(!s.contains(secret), "Debug leaked: {s}");
    }
}

#[test]
fn decoded_frame_debug_does_not_print_identity() {
    let d = TempDir::new("is-dbg");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let (p, rev) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let f = wait(
        &e.viewport(ViewportId(1))
            .request(fr(&p, rev, 1), P::Interactive),
    )
    .result
    .unwrap();
    let s = format!("{f:?}");
    assert!(!s.contains("1.2.826.0.1.3680043"), "the UID leaked");
    assert!(!s.contains("-100.5"), "the position leaked");
    drop(f);
    e.shutdown();
}
