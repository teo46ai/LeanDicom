//! The timing of a foreground subscriber joining a speculative job (in the queue, while running,
//! during the refusal, after the refusal before the record closes, after everything has ended).
//! Deterministic with a gate.
mod common;

use common::*;
use lean_decode::DecodeError;

fn rejecting_setup(
    tag: &str,
) -> (
    TempDir,
    std::sync::Arc<ResourceManager>,
    lean_decode::Engine,
    Gate,
) {
    let d = TempDir::new(tag);
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_complete = Some(gate_hook(gate.clone(), None, Default::default()));
    let e = engine_with(&m, c);
    (d, m, e, gate)
}

#[test]
fn foreground_joining_after_speculative_rejection_is_readmitted_once() {
    // C/D: the refusal was produced, and a foreground subscriber joins before the flight record
    // closes.
    let (d, m, e, gate) = rejecting_setup("ra-cd");
    let (p, r) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    m.update_soft_target(ByteCount::new(1)); // optional jobs are refused
    assert_eq!(e.viewport(ViewportId(1)).prefetch(&[fr(&p, r, 1)]), 1);
    assert!(
        gate.wait_entered(1),
        "the refusal was produced and waits for delivery"
    );
    m.update_soft_target(ByteCount::gib(1));
    let t = e.viewport(ViewportId(2)).request(fr(&p, r, 1), P::Critical);
    gate.open();
    let out = wait(&t);
    assert!(
        out.result.is_ok(),
        "the foreground was lost: {:?}",
        out.result.err()
    );
    let mt = e.metrics();
    assert_eq!(mt.foreground_readmissions, 1);
    assert_eq!(mt.physical_decodes, 1, "no double decode");
    assert!(t.try_take().is_none(), "no second terminal result");
    until(|| e.snapshot().inflight == 0);
    drop(out);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn finished_rejected_prefetch_leaves_no_state_for_a_new_foreground_request() {
    // E: the refusal has ended completely; a new foreground request is a normal new job.
    let (d, m, e, gate) = rejecting_setup("ra-e");
    gate.open();
    let (p, r) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    m.update_soft_target(ByteCount::new(1));
    e.viewport(ViewportId(1)).prefetch(&[fr(&p, r, 1)]);
    until(|| e.metrics().prefetch_rejected >= 1 && e.snapshot().inflight == 0);
    m.update_soft_target(ByteCount::gib(1));
    let out = wait(&e.viewport(ViewportId(2)).request(fr(&p, r, 1), P::Critical));
    assert!(out.result.is_ok());
    assert_eq!(
        e.metrics().foreground_readmissions,
        0,
        "a new job, not a re-admission"
    );
    assert_eq!(e.metrics().physical_decodes, 1);
}

#[test]
fn foreground_joining_a_running_prefetch_shares_the_single_decode() {
    // B: the prefetch is running (the reservation is taken, it stands before decoding).
    let d = TempDir::new("ra-b");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Default::default()));
    let e = engine_with(&m, c);
    let (p, r) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    e.viewport(ViewportId(1)).prefetch(&[fr(&p, r, 1)]);
    assert!(gate.wait_entered(1));
    let t = e.viewport(ViewportId(2)).request(fr(&p, r, 1), P::Critical);
    gate.open();
    assert!(wait(&t).result.is_ok());
    let mt = e.metrics();
    assert_eq!(mt.physical_decodes, 1);
    assert_eq!(mt.shared_inflight, 1);
    assert_eq!(mt.foreground_readmissions, 0);
}

#[test]
fn foreground_joining_a_queued_prefetch_promotes_it() {
    // A: the prefetch is in the queue (the only worker is busy with another job).
    let d = TempDir::new("ra-a");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let (blocker, brev) = write_img(&d, "blocker.dcm", 16, 16, 16, false, 9);
    let mut c = cfg();
    c.workers = 1;
    c.hooks.before_decode = Some(gate_hook(
        gate.clone(),
        Some(blocker.clone()),
        Default::default(),
    ));
    let e = engine_with(&m, c);
    let hold = e
        .viewport(ViewportId(1))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let (p, r) = write_img(&d, "x.dcm", 16, 16, 16, false, 1);
    e.viewport(ViewportId(1)).prefetch(&[fr(&p, r, 1)]);
    let t = e.viewport(ViewportId(2)).request(fr(&p, r, 1), P::Critical);
    gate.open();
    assert!(wait(&hold).result.is_ok() && wait(&t).result.is_ok());
    let mt = e.metrics();
    assert_eq!(mt.physical_decodes, 2);
    assert_eq!(mt.foreground_promotions, 1);
}

#[test]
fn corrupt_source_is_not_retried_after_foreground_joins() {
    let (d, m, e, gate) = rejecting_setup("ra-bad");
    let p = d.write(
        "bad.dcm",
        b"this is not a dicom file at all, just text padding.....",
    );
    let r = lean_decode::SourceRevision::probe(&p).unwrap();
    e.viewport(ViewportId(1)).prefetch(&[fr(&p, r, 1)]);
    assert!(gate.wait_entered(1));
    let t = e.viewport(ViewportId(2)).request(fr(&p, r, 1), P::Critical);
    gate.open();
    let out = wait(&t);
    assert!(
        matches!(
            out.result,
            Err(DecodeError::Dicom(_)) | Err(DecodeError::Unsupported(_))
        ),
        "{:?}",
        out.result.err()
    );
    assert_eq!(e.metrics().foreground_readmissions, 0);
    assert!(t.try_take().is_none());
    e.shutdown();
    assert_released(&m);
}
