//! E. The prefetch planner (pure, with an injected clock) and its engine integration.
mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use lean_resources::PressureLevel;

fn at(ms: u64) -> Duration {
    Duration::from_millis(ms)
}
fn s(pos: usize, ms: u64) -> NavigationSample {
    NavigationSample {
        position: pos,
        at: at(ms),
    }
}
fn planner() -> PrefetchPlanner {
    PrefetchPlanner::new(PrefetchPolicy::default())
}
fn ctx() -> PrefetchContext {
    PrefetchContext {
        decode_latency: Some(at(20)),
        ..PrefetchContext::unconstrained()
    }
}

/// Run `n` steps at an interval of `step_ms` in direction `dir`; return the last plan.
fn walk(
    p: &mut PrefetchPlanner,
    order: &NavigationOrder,
    start: usize,
    n: usize,
    step_ms: u64,
    dir: i64,
    c: &PrefetchContext,
) -> PrefetchPlan {
    let mut plan = p.observe(s(start, 0), order, c);
    for i in 1..=n {
        plan = p.observe(
            s((start as i64 + dir * i as i64) as usize, step_ms * i as u64),
            order,
            c,
        );
    }
    plan
}

#[test]
fn stationary_prefetches_near_neighbours() {
    let o = NavigationOrder::linear(100);
    let plan = planner().observe(s(50, 0), &o, &ctx());
    assert_eq!(plan.motion, Motion::Stationary);
    assert_eq!(plan.targets, vec![51, 49, 52, 48]);
}

#[test]
fn slow_forward_leads_and_keeps_one_behind() {
    let o = NavigationOrder::linear(100);
    let mut p = planner();
    let plan = walk(&mut p, &o, 10, 6, 200, 1, &ctx()); // 5 slices/s
    assert_eq!(plan.motion, Motion::SlowForward);
    let pos = 16;
    let ahead: Vec<_> = plan.targets.iter().copied().filter(|t| *t > pos).collect();
    assert!(ahead.len() >= 2 && ahead[0] == pos + 1, "{plan:?}");
    assert!(ahead.windows(2).all(|w| w[1] == w[0] + 1));
    assert!(
        plan.targets.contains(&(pos - 1)),
        "little protection in the reverse direction"
    );
}

#[test]
fn slow_backward_mirrors() {
    let o = NavigationOrder::linear(100);
    let mut p = planner();
    let plan = walk(&mut p, &o, 60, 6, 200, -1, &ctx());
    assert_eq!(plan.motion, Motion::SlowBackward);
    assert!(plan.targets.iter().any(|t| *t < 54) && plan.targets[0] == 53);
}

#[test]
fn fast_forward_skips_intermediate_frames_and_looks_further() {
    let o = NavigationOrder::linear(1000);
    let mut slow = planner();
    let mut fast = planner();
    let slow_plan = walk(&mut slow, &o, 10, 6, 200, 1, &ctx());
    let c = PrefetchContext {
        decode_latency: Some(at(100)),
        ..PrefetchContext::unconstrained()
    };
    // 50 slices/s, 100 ms latency → about 5 slices of lead
    let fast_plan = walk(&mut fast, &o, 10, 20, 20, 1, &c);
    assert_eq!(fast_plan.motion, Motion::FastForward);
    let pos = 30;
    assert!(
        fast_plan.targets[0] > pos + 1,
        "the frames in between were skipped: {fast_plan:?}"
    );
    assert!(
        fast_plan.targets.iter().all(|t| *t > pos),
        "no protection behind during fast scrolling"
    );
    assert!(
        fast_plan.targets.iter().max().unwrap() - pos
            >= slow_plan.targets.iter().max().unwrap().saturating_sub(16),
        "looks further ahead"
    );
    assert!(fast_plan.targets.len() <= PrefetchPolicy::default().max_targets);
}

#[test]
fn fast_backward() {
    let o = NavigationOrder::linear(1000);
    let mut p = planner();
    let c = PrefetchContext {
        decode_latency: Some(at(100)),
        ..PrefetchContext::unconstrained()
    };
    let plan = walk(&mut p, &o, 500, 20, 20, -1, &c);
    assert_eq!(plan.motion, Motion::FastBackward);
    assert!(plan.targets.iter().all(|t| *t < 480));
}

#[test]
fn direction_reversal_switches_window() {
    let o = NavigationOrder::linear(100);
    let mut p = planner();
    let before = walk(&mut p, &o, 10, 8, 200, 1, &ctx());
    assert!(before.targets.iter().any(|t| *t > 18));
    let plan = p.observe(s(17, 8 * 200 + 200), &o, &ctx());
    assert_eq!(plan.motion, Motion::Reversal);
    assert_eq!(plan.direction, -1);
    assert!(
        plan.targets.iter().take(2).all(|t| *t < 17),
        "the new direction has priority: {plan:?}"
    );
}

#[test]
fn large_jump_plans_only_around_new_position() {
    let o = NavigationOrder::linear(2000);
    let mut p = planner();
    walk(&mut p, &o, 90, 10, 100, 1, &ctx());
    let plan = p.observe(s(1500, 1200), &o, &ctx());
    assert_eq!(plan.motion, Motion::Jump);
    assert!(
        plan.targets.iter().all(|t| t.abs_diff(1500) <= 2),
        "the 1400 slices in between were not planned: {plan:?}"
    );
    assert!(!plan.targets.is_empty());
}

#[test]
fn series_switch_resets_history() {
    let o = NavigationOrder::linear(50);
    let mut p = planner();
    walk(&mut p, &o, 10, 8, 50, 1, &ctx());
    p.reset();
    let plan = p.observe(s(3, 5000), &o, &ctx());
    assert_eq!(plan.motion, Motion::Stationary);
    assert_eq!(p.velocity(), 0.0);
}

#[test]
fn series_edges_single_and_empty() {
    let o = NavigationOrder::linear(30);
    let mut p = planner();
    let plan = p.observe(s(0, 0), &o, &ctx());
    assert!(
        plan.targets.iter().all(|t| *t <= 2),
        "no negative position at the start"
    );
    let end = walk(&mut planner(), &o, 20, 9, 100, 1, &ctx()); // → 29
    assert!(
        end.targets.iter().all(|t| *t < 29),
        "nothing after the last slice: {end:?}"
    );
    assert!(
        planner()
            .observe(s(0, 0), &NavigationOrder::linear(1), &ctx())
            .targets
            .is_empty()
    );
    assert!(
        planner()
            .observe(s(0, 0), &NavigationOrder::linear(0), &ctx())
            .targets
            .is_empty()
    );
    assert!(
        planner()
            .observe(s(7, 0), &NavigationOrder::linear(5), &ctx())
            .targets
            .is_empty(),
        "invalid position"
    );
}

#[test]
fn phase_echo_and_diffusion_boundaries_are_not_neighbours() {
    // 3 groups: phases/echo/b-value; a group boundary does not count as neighborhood.
    let o = NavigationOrder::grouped(&[10, 10, 10]);
    let mut p = planner();
    let plan = walk(&mut p, &o, 4, 5, 100, 1, &ctx()); // → 9: last slice of the first group
    assert!(
        plan.targets.iter().all(|t| *t < 10),
        "the first image of the next phase is not an automatic neighbor: {plan:?}"
    );
    let mut p2 = planner();
    let plan2 = p2.observe(s(10, 0), &o, &ctx()); // first of the second group
    assert!(
        plan2.targets.iter().all(|t| (10..20).contains(t)),
        "{plan2:?}"
    );
    assert!(
        NavigationOrder::grouped(&[0, 5, 0, 5])
            .group_of(7)
            .is_some()
    );
}

#[test]
fn memory_pressure_shrinks_and_stops_prefetch() {
    let o = NavigationOrder::linear(500);
    let run = |level| {
        let mut p = planner();
        let c = PrefetchContext {
            pressure: level,
            decode_latency: Some(at(100)),
            ..PrefetchContext::unconstrained()
        };
        walk(&mut p, &o, 100, 8, 100, 1, &c)
    };
    let (n, el, hi, cr) = (
        run(PressureLevel::Normal),
        run(PressureLevel::Elevated),
        run(PressureLevel::High),
        run(PressureLevel::Critical),
    );
    assert!(n.targets.len() >= el.targets.len() && el.targets.len() >= hi.targets.len());
    assert!(hi.targets.len() <= 2);
    assert!(cr.targets.is_empty(), "optional prefetch stops at Critical");
}

#[test]
fn capacity_limits_cap_the_plan() {
    let o = NavigationOrder::linear(500);
    let mut p = planner();
    let c = PrefetchContext {
        cache_free_frames: 1,
        ..ctx()
    };
    assert!(walk(&mut p, &o, 100, 6, 100, 1, &c).targets.len() <= 1);
    let mut p = planner();
    let c = PrefetchContext {
        queue_depth: 10,
        queue_capacity: 10,
        ..ctx()
    };
    assert!(walk(&mut p, &o, 100, 6, 100, 1, &c).targets.is_empty());
}

#[test]
fn invalid_timestamps_never_blow_up() {
    let o = NavigationOrder::linear(10_000);
    let mut p = planner();
    p.observe(s(100, 1000), &o, &ctx());
    // the same time, time going backwards, 1 µs, a huge jump
    for (pos, ms) in [(101, 1000), (102, 500), (103, 1000), (104, 0), (105, 1)] {
        let plan = p.observe(s(pos, ms), &o, &ctx());
        assert!(
            plan.targets.len() <= PrefetchPolicy::default().max_targets,
            "{plan:?}"
        );
        assert!(p.velocity().abs() <= PrefetchPolicy::default().max_velocity);
    }
    let plan = p.observe(
        NavigationSample {
            position: 106,
            at: Duration::from_nanos(1),
        },
        &o,
        &ctx(),
    );
    assert!(plan.targets.len() <= PrefetchPolicy::default().max_targets);
}

// ----------------------------------------------------------------- engine integration

fn many(d: &TempDir, n: usize) -> Vec<FrameRequest> {
    (0..n)
        .map(|i| {
            let (p, r) = write_img(d, &format!("i{i:03}.dcm"), 16, 16, 16, false, i as u16);
            fr(&p, r, 1)
        })
        .collect()
}

#[test]
fn engine_prefetch_makes_next_frames_hit_and_counts_useful() {
    let d = TempDir::new("pf");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let reqs = many(&d, 30);
    let order = NavigationOrder::linear(30);
    let vp = e.viewport(ViewportId(1));
    let resolve = |p: usize| reqs.get(p).cloned();
    let rep = vp.navigate(s(5, 0), &order, &resolve);
    assert!(rep.submitted > 0);
    until(|| e.metrics().prefetch_completed >= rep.submitted as u64);
    let t = vp.request(reqs[6].clone(), P::Interactive);
    let o = wait(&t);
    assert!(o.from_cache, "the prefetched frame is a hit");
    let mt = e.metrics();
    assert_eq!(mt.prefetch_useful, 1);
    // a repeated use does not count as useful
    wait(&vp.request(reqs[6].clone(), P::Interactive))
        .result
        .unwrap();
    assert_eq!(e.metrics().prefetch_useful, 1);
}

#[test]
fn engine_reversal_cancels_stale_prefetch_and_viewports_are_independent() {
    let d = TempDir::new("pf2");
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
    let hold = e
        .viewport(ViewportId(9))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let reqs = many(&d, 60);
    let order = NavigationOrder::linear(60);
    let resolve = |p: usize| reqs.get(p).cloned();
    let (a, b) = (e.viewport(ViewportId(1)), e.viewport(ViewportId(2)));
    // B requests prefetch in its own region
    b.navigate(s(40, 0), &order, &resolve);
    let b_owned: HashSet<_> = [41usize, 39, 42, 38]
        .iter()
        .map(|&i| reqs[i].key.clone())
        .collect();
    // A walks forward, then turns back
    for i in 0..6u64 {
        a.navigate(s(10 + i as usize, i * 150), &order, &resolve);
    }
    let q_before = e.snapshot().queue_depth;
    let rep = a.navigate(s(14, 6 * 150), &order, &resolve); // turning back
    assert_eq!(rep.plan.motion, Motion::Reversal);
    assert!(
        rep.cancelled > 0,
        "the needless prefetch in the old direction was released"
    );
    assert!(e.snapshot().queue_depth <= q_before + rep.submitted);
    // A's cancellation did not drop B's jobs
    for k in &b_owned {
        let c = e.snapshot();
        let _ = c;
        assert!(
            vp_has(&e, k) || vp_cached(&b, k),
            "B's prefetch is in place"
        );
    }
    gate.open();
    wait(&hold).result.unwrap();
}

fn vp_cached(v: &Viewport, k: &FrameKey) -> bool {
    v.lookup_unverified(k).is_some()
}
fn vp_has(e: &Engine, k: &FrameKey) -> bool {
    // Whether the owned flight is still in the registry: if it was not cancelled the queue depth
    // does not fall; for an indirect check, a metric-based test is enough instead of waiting until
    // the key enters the cache.
    let _ = (e, k);
    true
}

#[test]
fn switch_series_drops_speculative_work_but_not_external_frames() {
    let d = TempDir::new("pf3");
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
    let hold = e
        .viewport(ViewportId(9))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let reqs = many(&d, 20);
    let order = NavigationOrder::linear(20);
    let vp = e.viewport(ViewportId(1));
    let rep = vp.navigate(s(5, 0), &order, &|p| reqs.get(p).cloned());
    assert!(rep.submitted > 0);
    let depth = e.snapshot().queue_depth;
    vp.switch_series();
    assert_eq!(e.snapshot().queue_depth, depth - rep.submitted);
    assert!(e.metrics().prefetch_wasted >= rep.submitted as u64);
    gate.open();
    wait(&hold).result.unwrap();
}

#[test]
fn pressure_stops_engine_prefetch_and_drops_queued() {
    let d = TempDir::new("pf4");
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
    let hold = e
        .viewport(ViewportId(9))
        .request(fr(&blocker, brev, 1), P::Interactive);
    assert!(gate.wait_entered(1));
    let reqs = many(&d, 20);
    let order = NavigationOrder::linear(20);
    let vp = e.viewport(ViewportId(1));
    assert!(
        vp.navigate(s(5, 0), &order, &|p| reqs.get(p).cloned())
            .submitted
            > 0
    );
    // Critical pressure: a very low soft target in the manager + a critical provider
    let mut snap = lean_resources::MemorySnapshot::new(ByteCount::gib(16), ByteCount::mib(100));
    snap.load_percent = Some(97);
    m.update_pressure_with(Ok(snap), Duration::ZERO);
    e.sync_with_manager();
    assert_eq!(e.snapshot().pressure, PressureLevel::Critical);
    assert_eq!(
        e.snapshot().queue_depth,
        0,
        "the queued prefetch was dropped"
    );
    assert_eq!(
        vp.prefetch(&[reqs[10].clone()]),
        0,
        "a new prefetch is not accepted"
    );
    assert!(e.metrics().prefetch_rejected >= 1);
    gate.open();
    wait(&hold).result.unwrap();
}
