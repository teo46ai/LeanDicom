//! Reused tracked target (`RenderSurface`).
mod common;
use std::sync::Arc;

use common::*;
use lean_pixel::Curve;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};

fn frame(rig: &Rig, name: &str, rows: u16, cols: u16, f: impl Fn(usize) -> i32) -> FrameHandle {
    let mut sp = Spec::new(rows, cols, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let v: Vec<i32> = (0..usize::from(rows) * usize::from(cols)).map(f).collect();
    rig.decode(name, &sp.build(&v))
}

fn opts(out: OutputFormat, c: f64, w: f64, mode: RenderMode) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: c,
            width: w,
        },
        curve: Some(Curve::Linear),
        output: out,
        mode,
        ..Default::default()
    }
}

fn bytes(f: &RenderedFrame) -> Vec<u16> {
    match f.format() {
        OutputFormat::Gray8 => f
            .as_gray8()
            .unwrap()
            .iter()
            .map(|&v| u16::from(v))
            .collect(),
        OutputFormat::Gray16 => f.as_gray16().unwrap().to_vec(),
    }
}

#[test]
fn one_hundred_windows_allocate_no_new_output_after_warmup() {
    for out in [OutputFormat::Gray8, OutputFormat::Gray16] {
        let rig = Rig::new("surf-100");
        let c = RenderCancellation::new();
        let f = frame(&rig, "a.dcm", 128, 128, |i| (i * 37 % 4000) as i32);
        let mut s = RenderSurface::new();
        let base = rig.manager.snapshot().reserved.as_bytes();
        let lut_before = rig.renderer.lut_metrics();
        for i in 0..100u32 {
            let o = opts(
                out,
                1000.0 + f64::from(i) * 7.0,
                800.0 + f64::from(i) * 5.0,
                RenderMode::Auto,
            );
            let (r, st) = s.render(&rig.renderer, &f, &o, &c).unwrap();
            // correctness: same as a fresh render
            let (fresh, _) = rig.renderer.render(&f, &o, &c).unwrap();
            assert_eq!(bytes(&r), bytes(&fresh), "window {i}");
            assert!(st.pixels > 0);
            drop(r); // UI dropped the frame
            if i == 1 {
                assert!(s.allocations() <= 2, "warm-up: front + back");
            }
        }
        assert_eq!(
            s.allocations(),
            2,
            "{out:?}: after warm-up, new output allocations across 100 windows is 0"
        );
        let lut_after = rig.renderer.lut_metrics();
        assert!(
            lut_after.misses >= lut_before.misses,
            "LUT counters are separate"
        );
        s.release_all();
        rig.renderer.clear_luts();
        assert_eq!(rig.manager.snapshot().reserved.as_bytes(), base);
    }
}

#[test]
fn externally_held_front_is_never_modified_and_no_pixel_leaks_between_frames() {
    let rig = Rig::new("surf-held");
    let c = RenderCancellation::new();
    // Opposing patterns: A all black, B all white.
    let dark = frame(&rig, "d.dcm", 64, 64, |_| 0);
    let bright = frame(&rig, "b.dcm", 64, 64, |_| 4000);
    let o = opts(OutputFormat::Gray8, 2000.0, 2000.0, RenderMode::Scalar);
    let mut s = RenderSurface::new();
    let (first, _) = s.render(&rig.renderer, &dark, &o, &c).unwrap();
    let first_copy = bytes(&first);
    assert!(first_copy.iter().all(|&v| v == 0));
    // `first` is held outside: a new render cannot use its buffer.
    let (second, _) = s.render(&rig.renderer, &bright, &o, &c).unwrap();
    assert_eq!(bytes(&first), first_copy, "external owner's buffer changed");
    assert!(bytes(&second).iter().all(|&v| v == 255));
    assert_eq!(s.allocations(), 2);
    // Third render before both owners release: two Arcs alive → new allocation.
    let (third, _) = s.render(&rig.renderer, &dark, &o, &c).unwrap();
    assert!(
        bytes(&third).iter().all(|&v| v == 0),
        "pixel of the previous bright frame leaked"
    );
    assert_eq!(bytes(&first), first_copy);
    assert!(bytes(&second).iter().all(|&v| v == 255));
}

#[test]
fn cancel_and_error_keep_the_last_good_frame() {
    let rig = Rig::new("surf-cancel");
    let live = RenderCancellation::new();
    let dark = frame(&rig, "d.dcm", 32, 32, |_| 0);
    let bright = frame(&rig, "b.dcm", 32, 32, |_| 4000);
    let o = opts(OutputFormat::Gray8, 2000.0, 2000.0, RenderMode::Scalar);
    let mut s = RenderSurface::new();
    drop(s.render(&rig.renderer, &dark, &o, &live).unwrap());
    let good = bytes(s.front().unwrap());
    let dead = RenderCancellation::new();
    dead.cancel();
    assert_eq!(
        s.render(&rig.renderer, &bright, &o, &dead).err(),
        Some(RenderError::Cancelled)
    );
    assert_eq!(
        bytes(s.front().unwrap()),
        good,
        "front target unchanged on cancel"
    );
    let bad = RenderOptions {
        window: WindowSource::Manual {
            center: f64::NAN,
            width: 1.0,
        },
        ..o
    };
    assert!(s.render(&rig.renderer, &bright, &bad, &live).is_err());
    assert_eq!(
        bytes(s.front().unwrap()),
        good,
        "front target unchanged on error"
    );
    // Reuse after an error: partial content does not leak into the result.
    let (r, _) = s.render(&rig.renderer, &bright, &o, &live).unwrap();
    assert!(bytes(&r).iter().all(|&v| v == 255));
}

#[test]
fn size_and_format_changes_reallocate_with_checked_geometry() {
    let rig = Rig::new("surf-shape");
    let c = RenderCancellation::new();
    let a = frame(&rig, "a.dcm", 32, 64, |i| (i % 4000) as i32);
    // same element count, different geometry
    let b = frame(&rig, "b.dcm", 64, 32, |i| (i % 4000) as i32);
    let o8 = opts(OutputFormat::Gray8, 2000.0, 3000.0, RenderMode::Scalar);
    let o16 = RenderOptions {
        output: OutputFormat::Gray16,
        ..o8
    };
    let mut s = RenderSurface::new();
    let mut seen = Vec::new();
    for (f, o) in [(&a, o8), (&a, o8), (&b, o8), (&b, o16), (&a, o16), (&a, o8)] {
        let (r, _) = s.render(&rig.renderer, f, &o, &c).unwrap();
        assert_eq!(
            (r.rows, r.columns, r.format()),
            (f.rows(), f.columns(), o.output)
        );
        seen.push(s.allocations());
    }
    // a/g8 (2 allocations warm-up), a/g8 reuse, b/g8 new geometry, ... new allocation on every
    // change.
    assert_eq!(seen[1], seen[0] + 1.min(seen[1] - seen[0]));
    assert!(seen[2] > seen[1] && seen[3] > seen[2] && seen[4] > seen[3] && seen[5] > seen[4]);
}

#[test]
fn insufficient_budget_gives_controlled_error_and_keeps_front() {
    let rig = Rig::new("surf-budget");
    let c = RenderCancellation::new();
    let f = frame(&rig, "a.dcm", 128, 128, |i| (i % 4000) as i32);
    let g = frame(&rig, "b.dcm", 128, 128, |i| (i % 3000) as i32);
    let out_bytes = 128 * 128u64; // Gray8
    // Budget for TWO outputs (scalar path without LUT): front + back.
    let small = ResourceManager::new(ResourceLimits::new(ByteCount::new(out_bytes * 5 / 2)));
    let renderer = CpuRenderer::new(small.clone(), 8, 1 << 20);
    let o = opts(OutputFormat::Gray8, 2000.0, 3000.0, RenderMode::Scalar);
    let mut s = RenderSurface::new();
    let (first, _) = s.render(&renderer, &f, &o, &c).unwrap(); // external owner holds it
    let first_copy = bytes(&first);
    let (second, _) = s.render(&renderer, &g, &o, &c).unwrap();
    let second_copy = bytes(&second);
    drop(second);
    // The third target does not fit: `first` is still outside, the front target (second) must
    // remain valid.
    let r = s.render(&renderer, &f, &o, &c);
    assert!(
        matches!(
            r,
            Err(RenderError::Resource(_)) | Err(RenderError::Allocation)
        ),
        "{r:?}"
    );
    assert_eq!(
        bytes(s.front().unwrap()),
        second_copy,
        "last successful frame is kept on error"
    );
    assert_eq!(
        bytes(&first),
        first_copy,
        "external owner's buffer does not change"
    );
    // When the external owner releases, the surface keeps working.
    drop(first);
    let (third, _) = s.render(&renderer, &f, &o, &c).unwrap();
    assert_eq!(bytes(&third), first_copy);
    drop(third);
    s.release_all();
    assert_eq!(small.snapshot().reserved.as_bytes(), 0);
}

#[test]
fn two_views_with_one_renderer_do_not_mix_targets() {
    let rig = Rig::new("surf-two");
    let c = RenderCancellation::new();
    let f = frame(&rig, "a.dcm", 64, 64, |i| (i % 4000) as i32);
    let (mut v1, mut v2) = (RenderSurface::new(), RenderSurface::new());
    let o1 = opts(OutputFormat::Gray8, 500.0, 600.0, RenderMode::Auto);
    let o2 = RenderOptions {
        user_invert: true,
        ..opts(OutputFormat::Gray16, 3000.0, 900.0, RenderMode::Auto)
    };
    for _ in 0..5 {
        let (a, _) = v1.render(&rig.renderer, &f, &o1, &c).unwrap();
        let (b, _) = v2.render(&rig.renderer, &f, &o2, &c).unwrap();
        let (fa, _) = rig.renderer.render(&f, &o1, &c).unwrap();
        let (fb, _) = rig.renderer.render(&f, &o2, &c).unwrap();
        assert_eq!(bytes(&a), bytes(&fa));
        assert_eq!(bytes(&b), bytes(&fb));
        assert!(!Arc::ptr_eq(&a, &b));
    }
}

#[test]
fn strict_decode_once_one_hundred_windows_reused_target_raw_unchanged() {
    let rig = Rig::new("surf-strict");
    let c = RenderCancellation::new();
    let f = frame(&rig, "s.dcm", 128, 128, |i| (i * 11 % 3500) as i32);
    let raw_before = f.pixels().to_pixel_buffer();
    let mut s = RenderSurface::new();
    for i in 0..100u32 {
        let (cc, ww) = (200.0 + f64::from(i) * 19.0, 300.0 + f64::from(i) * 23.0);
        let o = opts(OutputFormat::Gray16, cc, ww, RenderMode::Auto);
        let (r, _) = s.render(&rig.renderer, &f, &o, &c).unwrap();
        let g = r.as_gray16().unwrap();
        for idx in (0..128 * 128).step_by(997) {
            let x = f64::from((idx * 11 % 3500) as i32);
            let y = ((x - (cc - 0.5)) / (ww - 1.0) + 0.5).clamp(0.0, 1.0);
            assert_eq!(g[idx], (y * 65535.0) as u16, "window {i} pixel {idx}");
        }
    }
    assert_eq!(rig.engine.metrics().physical_decodes, 1);
    assert_eq!(f.pixels().to_pixel_buffer(), raw_before);
    assert_eq!(s.allocations(), 2);
}

#[test]
fn frames_with_different_calibrations_through_one_surface_stay_correct() {
    let rig = Rig::new("surf-cal");
    let c = RenderCancellation::new();
    let mk = |name: &str, slope: f64, icpt: f64| {
        let mut sp = Spec::new(64, 64, 16, 16, false);
        sp.slope = Some(slope);
        sp.intercept = Some(icpt);
        let v: Vec<i32> = (0..64 * 64).map(|i| i * 13 % 3000).collect();
        (rig.decode(name, &sp.build(&v)), v, slope, icpt)
    };
    let cases = [
        mk("c1.dcm", 1.0, -1024.0),
        mk("c2.dcm", 0.5, 10.25),
        mk("c3.dcm", -2.0, 500.0),
    ];
    let mut s = RenderSurface::new();
    for round in 0..3 {
        for (f, v, slope, icpt) in &cases {
            let o = opts(OutputFormat::Gray16, 300.0, 900.0, RenderMode::Auto);
            let (r, _) = s.render(&rig.renderer, f, &o, &c).unwrap();
            let g = r.as_gray16().unwrap();
            for idx in (0..v.len()).step_by(89) {
                let x = f64::from(v[idx]) * slope + icpt;
                let y = ((x - 299.5) / 899.0 + 0.5).clamp(0.0, 1.0);
                assert_eq!(g[idx], (y * 65535.0) as u16, "round {round} slope {slope}");
            }
        }
    }
    assert_eq!(s.allocations(), 2);
}

#[test]
fn cancellation_racing_a_large_render_never_publishes_a_partial_frame() {
    // No certainty, but deterministic and unchanging: the result is either a fully correct frame,
    // or Cancelled + the front target unchanged.
    let rig = Rig::new("surf-race");
    let live = RenderCancellation::new();
    let n = 2048usize;
    let f = frame(&rig, "big.dcm", n as u16, n as u16, |i| (i % 4000) as i32);
    let o = opts(OutputFormat::Gray8, 2000.0, 3000.0, RenderMode::Lut);
    let mut s = RenderSurface::new();
    let (first, _) = s.render(&rig.renderer, &f, &o, &live).unwrap();
    let base = bytes(&first);
    drop(first);
    let o2 = opts(OutputFormat::Gray8, 1500.0, 2000.0, RenderMode::Lut);
    let (fresh2, _) = rig.renderer.render(&f, &o2, &live).unwrap();
    let want2 = bytes(&fresh2);
    drop(fresh2);
    let (mut cancelled, mut completed) = (0, 0);
    for delay_us in [0u64, 50, 200, 500, 1000, 2000, 4000, 100] {
        let cc = RenderCancellation::new();
        let r = std::thread::scope(|sc| {
            let c2 = cc.clone();
            sc.spawn(move || {
                std::thread::sleep(std::time::Duration::from_micros(delay_us));
                c2.cancel();
            });
            s.render(&rig.renderer, &f, &o2, &cc)
        });
        match r {
            Ok((r, _)) => {
                assert_eq!(bytes(&r), want2);
                completed += 1;
                // go back: set the front target to the base image
                drop(r);
                drop(s.render(&rig.renderer, &f, &o, &live).unwrap());
            }
            Err(e) => {
                assert_eq!(e, RenderError::Cancelled);
                assert_eq!(
                    bytes(s.front().unwrap()),
                    base,
                    "front target changed on cancel (delay {delay_us} µs)"
                );
                cancelled += 1;
            }
        }
    }
    println!("RACE cancelled={cancelled} completed={completed}");
}

fn reserved(m: &ResourceManager) -> u64 {
    m.snapshot().reserved.as_bytes()
}

/// UI ownership cycles: A drops the result immediately, B changes the last frame AFTER the render
/// RETURNS, C keeps one old frame longer. Each delivered frame must stay the same as its first
/// digest for as long as it is held.
#[test]
fn ui_ownership_cycles_allocate_as_documented_and_never_touch_held_frames() {
    let rig = Rig::new("surf-own");
    let c = RenderCancellation::new();
    let f = frame(&rig, "a.dcm", 64, 64, |i| (i % 1000) as i32);
    for out in [OutputFormat::Gray8, OutputFormat::Gray16] {
        let one = 64 * 64 * if out == OutputFormat::Gray8 { 1 } else { 2 };
        for (scenario, want_allocs, want_peak) in [("A", 2, 2), ("B", 2, 2), ("C", 100, 3)] {
            let base = reserved(&rig.manager);
            let mut s = RenderSurface::new();
            type Held = Option<(std::sync::Arc<RenderedFrame>, Vec<u16>)>;
            let (mut ui, mut older, mut peak): (Held, Held, u64) = (None, None, 0);
            for i in 0..100u32 {
                let o = opts(out, 100.0 + f64::from(i) * 9.0, 700.0, RenderMode::Scalar);
                let (next, _) = s.render(&rig.renderer, &f, &o, &c).unwrap();
                peak = peak.max(reserved(&rig.manager) - base);
                for (held, copy) in ui.iter().chain(older.iter()) {
                    assert_eq!(&bytes(held), copy, "{scenario} {out:?} window {i}");
                }
                let delivered = (next.clone(), bytes(&next));
                drop(next);
                match scenario {
                    "A" => drop(delivered),
                    "B" => ui = Some(delivered),
                    _ => older = ui.replace(delivered),
                }
            }
            assert_eq!(s.allocations(), want_allocs, "{scenario} {out:?}");
            assert_eq!(peak, want_peak * one, "{scenario} {out:?} peak");
            s.release_all();
            drop((ui, older));
            assert_eq!(reserved(&rig.manager), base);
        }
    }
}

#[test]
fn two_target_budget_refuses_third_buffer_then_recovers() {
    let rig = Rig::new("surf-c-budget");
    let c = RenderCancellation::new();
    let f = frame(&rig, "a.dcm", 64, 64, |i| (i % 1000) as i32);
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::new(2 * 4096)));
    let r = CpuRenderer::new(m.clone(), 0, 0);
    let o = |c: f64| opts(OutputFormat::Gray8, c, 700.0, RenderMode::Scalar);
    let mut s = RenderSurface::new();
    let (older, _) = s.render(&r, &f, &o(100.0), &c).unwrap();
    let (ui, _) = s.render(&r, &f, &o(300.0), &c).unwrap();
    let (a, b) = (bytes(&older), bytes(&ui));
    assert_eq!(reserved(&m), 2 * 4096);
    let e = s.render(&r, &f, &o(500.0), &c);
    assert!(matches!(e, Err(RenderError::Resource(_))), "{e:?}");
    assert!(std::sync::Arc::ptr_eq(s.front().unwrap(), &ui));
    assert_eq!((bytes(&older), bytes(&ui)), (a, b));
    // the surface had released its reference to the held frame: the budget is freed immediately
    drop(older);
    assert_eq!(reserved(&m), 4096);
    assert!(s.render(&r, &f, &o(500.0), &c).is_ok());
    assert_eq!(s.allocations(), 3);
}

#[test]
fn a_surface_never_reuses_a_buffer_across_resource_managers() {
    let rig = Rig::new("surf-mgr");
    let c = RenderCancellation::new();
    let f = frame(&rig, "a.dcm", 64, 64, |i| (i % 1000) as i32);
    let o = opts(OutputFormat::Gray8, 500.0, 700.0, RenderMode::Scalar);
    let m1 = ResourceManager::new(ResourceLimits::new(ByteCount::mib(1)));
    let r1 = CpuRenderer::new(m1.clone(), 0, 0);
    let r1b = CpuRenderer::new(m1.clone(), 0, 0);
    let tiny = ResourceManager::new(ResourceLimits::new(ByteCount::new(100)));
    let r2 = CpuRenderer::new(tiny.clone(), 0, 0);

    let mut s = RenderSurface::new();
    drop(s.render(&r1, &f, &o, &c).unwrap());
    drop(s.render(&r1, &f, &o, &c).unwrap());
    // second renderer sharing the same manager: the back buffer is used
    drop(s.render(&r1b, &f, &o, &c).unwrap());
    assert_eq!((s.allocations(), reserved(&m1)), (2, 2 * 4096));

    let front = s.front().unwrap().clone();
    let copy = bytes(&front);
    let e = s.render(&r2, &f, &o, &c);
    assert!(matches!(e, Err(RenderError::Resource(_))), "{e:?}");
    assert!(std::sync::Arc::ptr_eq(s.front().unwrap(), &front));
    assert_eq!(bytes(&front), copy);
    assert_eq!(
        reserved(&m1),
        4096,
        "old manager's back buffer released, front frame remains"
    );
    assert_eq!(reserved(&tiny), 0);

    // enough second manager: each reservation in its own manager
    drop(front);
    let m3 = ResourceManager::new(ResourceLimits::new(ByteCount::mib(1)));
    let r3 = CpuRenderer::new(m3.clone(), 0, 0);
    drop(s.render(&r3, &f, &o, &c).unwrap());
    assert_eq!(
        (reserved(&m1), reserved(&m3)),
        (0, 4096),
        "m1 front frame is not kept as back buffer"
    );
    drop(s.render(&r3, &f, &o, &c).unwrap());
    assert_eq!(reserved(&m3), 2 * 4096);
    s.release_all();
    assert_eq!((reserved(&m1), reserved(&m3)), (0, 0));
}

#[test]
fn pre_cancelled_call_neither_allocates_nor_drops_anything() {
    let rig = Rig::new("surf-pre");
    let live = RenderCancellation::new();
    let dead = RenderCancellation::new();
    dead.cancel();
    let big = frame(&rig, "a.dcm", 64, 64, |i| (i % 1000) as i32);
    let small = frame(&rig, "b.dcm", 32, 32, |i| (i % 1000) as i32);
    let o = opts(OutputFormat::Gray8, 500.0, 700.0, RenderMode::Scalar);
    let mut s = RenderSurface::new();
    let base = reserved(&rig.manager);
    let e = s.render(&rig.renderer, &big, &o, &dead).err();
    assert_eq!(e, Some(RenderError::Cancelled));
    assert_eq!((s.allocations(), reserved(&rig.manager)), (0, base));
    drop(s.render(&rig.renderer, &big, &o, &live).unwrap());
    drop(s.render(&rig.renderer, &big, &o, &live).unwrap());
    let before = (s.allocations(), reserved(&rig.manager));
    assert!(s.render(&rig.renderer, &small, &o, &dead).is_err());
    assert_eq!((s.allocations(), reserved(&rig.manager)), before);
    drop(s.render(&rig.renderer, &big, &o, &live).unwrap());
    assert_eq!(s.allocations(), 2, "back buffer not lost");
}

#[test]
fn release_error_drop_and_two_surfaces_keep_exact_counters() {
    let rig = Rig::new("surf-counters");
    let c = RenderCancellation::new();
    let f = frame(&rig, "a.dcm", 64, 64, |i| (i % 1000) as i32);
    let o = opts(OutputFormat::Gray8, 500.0, 700.0, RenderMode::Scalar);
    let base = reserved(&rig.manager);
    let (mut a, mut b) = (RenderSurface::new(), RenderSurface::new());
    for _ in 0..3 {
        drop(a.render(&rig.renderer, &f, &o, &c).unwrap());
        drop(b.render(&rig.renderer, &f, &o, &c).unwrap());
    }
    assert_eq!((a.allocations(), b.allocations()), (2, 2));
    assert_eq!(reserved(&rig.manager) - base, 4 * 4096);
    let bad = opts(OutputFormat::Gray8, f64::NAN, 1.0, RenderMode::Scalar);
    assert!(a.render(&rig.renderer, &f, &bad, &c).is_err());
    assert_eq!(
        (a.allocations(), reserved(&rig.manager) - base),
        (2, 4 * 4096)
    );
    a.release_spare();
    assert_eq!(reserved(&rig.manager) - base, 3 * 4096);
    drop(a.render(&rig.renderer, &f, &o, &c).unwrap());
    assert_eq!(a.allocations(), 3);
    a.release_all();
    assert!(a.front().is_none());
    assert_eq!(reserved(&rig.manager) - base, 2 * 4096);
    let kept = b.front().unwrap().clone();
    drop(b);
    assert_eq!(
        reserved(&rig.manager) - base,
        4096,
        "external owner keeps its own frame"
    );
    drop(kept);
    assert_eq!(reserved(&rig.manager), base);
}

#[test]
fn different_frames_with_the_same_transform_share_one_lut() {
    let rig = Rig::new("surf-lutshare");
    let c = RenderCancellation::new();
    let a = frame(&rig, "a.dcm", 64, 64, |i| (i % 1000) as i32);
    let b = frame(&rig, "b.dcm", 64, 64, |i| (i % 500) as i32);
    let o = opts(OutputFormat::Gray8, 500.0, 700.0, RenderMode::Lut);
    let (_, s1) = rig.renderer.render(&a, &o, &c).unwrap();
    let (_, s2) = rig.renderer.render(&b, &o, &c).unwrap();
    assert!(!s1.lut_cache_hit && s2.lut_cache_hit);
}
