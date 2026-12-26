//! Targeted measurement: (1) in the changing window, the old Auto threshold (EMULATION) and the new
//! Auto; (2) UI ownership loops.
//! Uses only the public API; the same file also compiles on cbc666c. The timed code has no counters
//! or snapshots.
//!   cargo run -p lean-render --release --locked --example bench_06b1
#[path = "../tests/common/mod.rs"]
mod common;

use std::hint::black_box;
use std::time::Instant;

use common::*;
use lean_pixel::Curve;

const ROUNDS: usize = 3;
const SAMPLES: usize = 40; // per round; total 120

struct Out {
    p50: f64,
    p95: f64,
    lo: f64,
    hi: f64,
}

fn pct(v: &mut [f64], p: usize) -> f64 {
    v.sort_by(f64::total_cmp);
    v[(v.len() * p / 100).min(v.len() - 1)]
}

/// /// Variants are measured in a rotated order each round.
fn run(variants: &mut [&mut dyn FnMut()]) -> Vec<Out> {
    let n = variants.len();
    let batch: Vec<usize> = variants
        .iter_mut()
        .map(|f| {
            let t = Instant::now();
            for _ in 0..3 {
                f();
            }
            (50e-6 / (t.elapsed().as_secs_f64() / 3.0)).ceil().max(1.0) as usize
        })
        .collect();
    let mut all = vec![Vec::new(); n];
    let mut meds = vec![Vec::new(); n];
    for r in 0..ROUNDS {
        for k in 0..n {
            let i = (k + r) % n;
            let mut round = Vec::new();
            for s in 0..SAMPLES + 2 {
                let t = Instant::now();
                for _ in 0..batch[i] {
                    (variants[i])();
                }
                if s >= 2 {
                    round.push(t.elapsed().as_secs_f64() * 1e6 / batch[i] as f64);
                }
            }
            all[i].extend_from_slice(&round);
            meds[i].push(pct(&mut round, 50));
        }
    }
    all.iter_mut()
        .zip(&mut meds)
        .map(|(a, m)| Out {
            p50: pct(a, 50),
            p95: pct(a, 95),
            lo: pct(m, 0),
            hi: pct(m, 99),
        })
        .collect()
}

fn cell(o: &Out) -> String {
    format!("{:.1} / {:.1} ({:.0}–{:.0})", o.p50, o.p95, o.lo, o.hi)
}

fn make(rig: &Rig, side: u16, alloc: u16, bits: u16) -> FrameHandle {
    let mut sp = Spec::new(side, side, alloc, bits, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let v: Vec<i32> = (0..usize::from(side) * usize::from(side))
        .map(|i| (i * 7919 % (1usize << bits)) as i32)
        .collect();
    rig.decode(&format!("f{side}_{bits}.dcm"), &sp.build(&v))
}

fn opts(curve: Curve, c: f64, w: f64, output: OutputFormat, mode: RenderMode) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: c,
            width: w,
        },
        curve: Some(curve),
        output,
        mode,
        ..Default::default()
    }
}

fn auto_policy() {
    println!(
        "\n## Changing window (Gray8, ready target): old threshold EMULATION (pixels >= 131072 -> \
         Lut, otherwise Scalar) and new Auto"
    );
    println!(
        "p50 / p95 µs (round median range), {} samples; hidden LUT hits must be 0 on both sides.\n",
        ROUNDS * SAMPLES
    );
    println!(
        "| size | bit | curve | old path | old (emulated) | new path | new Auto \
         |\n|---|---:|---|---|---:|---|---:|"
    );
    let cancel = RenderCancellation::new();
    let rig = Rig::new("b1-auto");
    for side in [256u16, 512] {
        for (alloc, bits) in [(8u16, 8u16), (16, 12), (16, 16)] {
            let f = make(&rig, side, alloc, bits);
            let px = usize::from(side) * usize::from(side);
            let old_mode = if px >= 131_072 {
                RenderMode::Lut
            } else {
                RenderMode::Scalar
            };
            for curve in [Curve::Linear, Curve::Sigmoid] {
                let half = f64::from(1u32 << (bits - 1));
                let at = |k: u64, mode| {
                    opts(
                        curve,
                        half + k as f64 * 0.001,
                        half,
                        OutputFormat::Gray8,
                        mode,
                    )
                };
                // same output and expected path (outside timing)
                let (mut a, mut b) = (vec![0u8; px], vec![0u8; px]);
                let mut paths = (None, None);
                for k in 0..20 {
                    rig.renderer.clear_luts();
                    let s1 = rig
                        .renderer
                        .render_into(
                            &f,
                            &at(k, old_mode),
                            &mut RenderTarget::Gray8(&mut a),
                            &cancel,
                        )
                        .unwrap();
                    rig.renderer.clear_luts();
                    let s2 = rig
                        .renderer
                        .render_into(
                            &f,
                            &at(k, RenderMode::Auto),
                            &mut RenderTarget::Gray8(&mut b),
                            &cancel,
                        )
                        .unwrap();
                    assert_eq!(a, b, "same output");
                    assert!(!s1.lut_cache_hit && !s2.lut_cache_hit);
                    paths = (Some(s1.path), Some(s2.path));
                }
                rig.renderer.clear_luts();
                let hits = std::cell::Cell::new(0u64);
                let (mut k1, mut k2) = (0u64, 0u64);
                let (rig_ref, f_ref, hits_ref, cancel_ref) = (&rig, &f, &hits, &cancel);
                // Each variant produces the SAME window sequence with its own counter; the
                // sequences are in disjoint ranges (no hidden hits).
                let mut old = || {
                    k1 += 1;
                    let st = rig_ref
                        .renderer
                        .render_into(
                            f_ref,
                            &at(k1, old_mode),
                            &mut RenderTarget::Gray8(&mut a),
                            cancel_ref,
                        )
                        .unwrap();
                    hits_ref.set(hits_ref.get() + u64::from(st.lut_cache_hit));
                    black_box(&a);
                };
                let mut new = || {
                    k2 += 1;
                    // must not collide with the keys of another variant: a table left in the cache
                    // must not produce a hit.
                    let mut o = at(k2, RenderMode::Auto);
                    o.user_invert = true;
                    let st = rig_ref
                        .renderer
                        .render_into(f_ref, &o, &mut RenderTarget::Gray8(&mut b), cancel_ref)
                        .unwrap();
                    hits_ref.set(hits_ref.get() + u64::from(st.lut_cache_hit));
                    black_box(&b);
                };
                let r = run(&mut [&mut old, &mut new]);
                assert_eq!(hits.get(), 0, "hidden LUT hit");
                println!(
                    "| {side}² | {bits} | {curve:?} | {:?} | {} | {:?} | {} |",
                    paths.0.unwrap(),
                    cell(&r[0]),
                    paths.1.unwrap(),
                    cell(&r[1])
                );
            }
        }
    }
}

fn ownership() {
    println!(
        "\n## Ownership loops (16-bit source, fixed window, ready LUT), p50 / p95 µs (round \
         median range)\n"
    );
    println!(
        "| size | output | render_into | Surface A (release immediately) | Surface B (keep last \
         frame) | allocations A/B (100 draws) | peak reservation difference A/B (B) \
         |\n|---|---|---:|---:|---|---|"
    );
    let cancel = RenderCancellation::new();
    for side in [512u16, 4096] {
        for out in [OutputFormat::Gray8, OutputFormat::Gray16] {
            let rig = Rig::new("b1-own");
            let f = make(&rig, side, 16, 16);
            let px = usize::from(side) * usize::from(side);
            let o = opts(Curve::Linear, 32768.0, 65000.0, out, RenderMode::Auto);
            // verification round: allocation and reservation (outside timing)
            let count = |hold: bool| {
                drop(rig.renderer.render(&f, &o, &cancel).unwrap()); // let LUT warm up
                let base = rig.manager.snapshot().reserved.as_bytes();
                let mut s = RenderSurface::new();
                let (mut ui, mut peak) = (None, 0);
                for _ in 0..100 {
                    let (next, _) = s.render(&rig.renderer, &f, &o, &cancel).unwrap();
                    peak = peak.max(rig.manager.snapshot().reserved.as_bytes() - base);
                    if hold {
                        ui = Some(next);
                    }
                }
                black_box(&ui);
                (s.allocations(), peak)
            };
            let (a, b) = (count(false), count(true));
            let mut b8 = vec![0u8; if out == OutputFormat::Gray8 { px } else { 0 }];
            let mut b16 = vec![0u16; if out == OutputFormat::Gray16 { px } else { 0 }];
            let (mut sa, mut sb) = (RenderSurface::new(), RenderSurface::new());
            let mut ui = None;
            let (rig_ref, f_ref, o_ref, c_ref) = (&rig, &f, &o, &cancel);
            let mut into = || {
                let mut t = match out {
                    OutputFormat::Gray8 => RenderTarget::Gray8(&mut b8),
                    OutputFormat::Gray16 => RenderTarget::Gray16(&mut b16),
                };
                black_box(
                    rig_ref
                        .renderer
                        .render_into(f_ref, o_ref, &mut t, c_ref)
                        .unwrap(),
                );
                black_box((&b8, &b16));
            };
            let mut va = || {
                black_box(sa.render(&rig_ref.renderer, f_ref, o_ref, c_ref).unwrap());
            };
            let mut vb = || {
                let (next, _) = sb.render(&rig_ref.renderer, f_ref, o_ref, c_ref).unwrap();
                ui = Some(next);
                black_box(&ui);
            };
            let r = run(&mut [&mut into, &mut va, &mut vb]);
            println!(
                "| {side}² | {out:?} | {} | {} | {} | {} / {} | {} / {} |",
                cell(&r[0]),
                cell(&r[1]),
                cell(&r[2]),
                a.0,
                b.0,
                a.1,
                b.1
            );
        }
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() != Some("own") {
        auto_policy();
    }
    ownership();
}
