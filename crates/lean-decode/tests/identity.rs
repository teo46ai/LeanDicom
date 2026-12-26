//! Viewport identity, series switch, ticket slot states.
mod common;

use std::sync::{Arc, Mutex};

use common::*;

fn gated(d: &TempDir, only: &std::path::Path) -> (Arc<ResourceManager>, Engine, Gate) {
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(
        gate.clone(),
        Some(only.to_path_buf()),
        Arc::new(Mutex::new(Vec::new())),
    ));
    let _ = d;
    (m.clone(), engine_with(&m, c), gate)
}

#[test]
fn switch_series_makes_in_flight_ticket_unpresentable() {
    let d = TempDir::new("sw");
    let (pa, ra) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let (_m, e, gate) = gated(&d, &pa);
    let vp = e.viewport(ViewportId(1));
    let ta = vp.request(fr(&pa, ra, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    vp.switch_series(); // switch to B; no request for B yet
    gate.open();
    let o = wait(&ta);
    assert!(
        o.stale || o.result.is_err(),
        "the result of series A can be presented as the current image: {:?}",
        o.result.is_ok()
    );
}

#[test]
fn switch_series_does_not_starve_other_viewport_wanting_same_frame() {
    let d = TempDir::new("sw2");
    let (pa, ra) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let (_m, e, gate) = gated(&d, &pa);
    let (v1, v2) = (e.viewport(ViewportId(1)), e.viewport(ViewportId(2)));
    let t1 = v1.request(fr(&pa, ra, 1), P::Interactive);
    let t2 = v2.request(fr(&pa, ra, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    v1.switch_series();
    gate.open();
    let o1 = wait(&t1);
    assert!(o1.stale || o1.result.is_err());
    let o2 = wait(&t2);
    assert!(
        !o2.stale && o2.result.is_ok(),
        "the other viewport must get the result"
    );
    assert_eq!(e.metrics().physical_decodes, 1);
}

#[test]
fn ready_but_unconsumed_ticket_becomes_stale_after_switch() {
    let d = TempDir::new("sw3");
    let (pa, ra) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let t = vp.request(fr(&pa, ra, 1), P::Interactive);
    until(|| t.is_ready());
    vp.switch_series();
    let o = t.try_take().expect("ready");
    assert!(
        o.stale,
        "an unconsumed ticket of A cannot be presented as current after a series switch"
    );
}

#[test]
fn same_viewport_id_shares_one_live_state() {
    let d = TempDir::new("id");
    let (pa, ra) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let v1 = e.viewport(ViewportId(7));
    let v2 = e.viewport(ViewportId(7));
    let t1 = v1.request(fr(&pa, ra, 1), P::Interactive);
    let t2 = v2.request(fr(&pa, ra, 1), P::Interactive);
    assert_eq!(
        t2.generation().0,
        t1.generation().0 + 1,
        "one live generation counter"
    );
    assert!(t1.is_stale());
    assert_eq!(v1.latest_generation(), v2.latest_generation());
    let _ = wait(&t1);
    let _ = wait(&t2);
}

#[test]
fn reopening_a_viewport_does_not_revive_old_tickets() {
    let d = TempDir::new("reopen");
    let (pa, ra) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let v1 = e.viewport(ViewportId(3));
    let old = v1.request(fr(&pa, ra, 1), P::Interactive);
    drop(v1);
    let v2 = e.viewport(ViewportId(3));
    let new = v2.request(fr(&pa, ra, 1), P::Interactive);
    assert!(
        old.is_stale(),
        "an old ticket must not look current in the new session"
    );
    assert!(!new.is_stale());
    let _ = wait(&old);
    assert!(!wait(&new).stale);
}

#[test]
fn cancel_after_take_does_not_create_a_second_terminal_result() {
    let d = TempDir::new("slot");
    let (pa, ra) = write_img(&d, "a.dcm", 16, 16, 16, false, 1);
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let t = vp.request(fr(&pa, ra, 1), P::Interactive);
    until(|| t.is_ready());
    assert!(t.try_take().expect("ilk").result.is_ok());
    t.cancel();
    assert!(
        t.try_take().is_none(),
        "no second terminal result may arise"
    );
    assert!(!t.is_ready(), "a consumed ticket must not look 'ready'");
}

#[test]
fn concurrent_requests_newest_generation_is_never_cancelled() {
    // If the generation is allocated outside the lock, an older generation can enter the lock later
    // and cancel the newest subscriber.
    let d = TempDir::new("race");
    let m = mgr(ByteCount::gib(1));
    let mut c = cfg();
    c.workers = 1;
    let e = Arc::new(engine_with(&m, c));
    let reqs: Arc<Vec<_>> = Arc::new(
        (0..64u16)
            .map(|i| {
                let (p, r) = write_img(&d, &format!("{i}.dcm"), 8, 8, 16, false, i);
                fr(&p, r, 1)
            })
            .collect(),
    );
    for round in 0..40 {
        let vp = Arc::new(e.viewport(ViewportId(100 + round)));
        let tickets = Arc::new(Mutex::new(Vec::new()));
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let hs: Vec<_> = (0..8usize)
            .map(|t| {
                let (vp, reqs, tickets, barrier) =
                    (vp.clone(), reqs.clone(), tickets.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let tk = vp.request(
                        reqs[(round as usize * 8 + t) % reqs.len()].clone(),
                        P::Visible,
                    );
                    tickets.lock().unwrap().push(tk);
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let tickets = std::mem::take(&mut *tickets.lock().unwrap());
        let newest = tickets.iter().max_by_key(|t| t.generation().0).unwrap();
        let o = wait(newest);
        assert!(!o.stale, "the newest generation is not stale");
        assert!(
            !matches!(o.result, Err(DecodeError::Cancelled)),
            "the newest generation was cancelled (round {round})"
        );
        for t in tickets
            .iter()
            .filter(|t| t.generation() != newest.generation())
        {
            let _ = wait(t);
        }
    }
}
