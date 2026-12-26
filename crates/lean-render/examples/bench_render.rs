//! Release-mode measurement. Command (raw output is saved in docs/RENDER_BENCHMARK_06B_RAW.md):
//!   cargo run -p lean-render --release --locked --example bench_render [--
//!   main|targeted|scenarios|all]
//!
//! Method: each configuration has 3 rounds; each round is a warm-up plus `per_round` samples. Very
//! short jobs are measured in batches (sample ≥ ~50 µs), and the reported value is per operation.
//! Input and output are consumed with `black_box`; the correctness comparison and counter checks
//! are done OUTSIDE timing. Cache clearing and fixture generation are not timed. Percentiles of
//! separate experiments are not subtracted from each other.
#[path = "../tests/common/mod.rs"]
mod common;

use std::hint::black_box;
use std::time::Instant;

use common::*;
use lean_pixel::Curve;
use lean_resources::{ResourceClass, ResourcePriority, TrackedBuffer};

/// /// Measurement result: µs per operation.
struct M {
    p50: f64,
    p95: f64,
    n: usize,
    /// /// (min, max) of the round medians
    spread: (f64, f64),
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// /// `f` is one operation. Short jobs are repeated `batch` times (calibration in the first
/// round).
fn measure(per_round: usize, mut f: impl FnMut()) -> M {
    // calibration: single operation time
    f();
    let t = Instant::now();
    f();
    let one = t.elapsed().as_secs_f64() * 1e6;
    let batch = if one < 50.0 {
        (50.0 / one.max(0.05)).ceil() as usize
    } else {
        1
    };
    let (mut all, mut meds) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        for _ in 0..2 {
            f();
        }
        let mut round = Vec::with_capacity(per_round);
        for _ in 0..per_round {
            let t = Instant::now();
            for _ in 0..batch {
                f();
            }
            round.push(t.elapsed().as_secs_f64() * 1e6 / batch as f64);
        }
        all.extend_from_slice(&round);
        meds.push(pct(&mut round, 0.5));
    }
    let n = all.len();
    let (p50, p95) = (pct(&mut all.clone(), 0.5), pct(&mut all, 0.95));
    let spread = (
        meds.iter().cloned().fold(f64::MAX, f64::min),
        meds.iter().cloned().fold(0.0, f64::max),
    );
    M {
        p50,
        p95,
        n,
        spread,
    }
}

fn gradient(side: usize, stored: u16, signed: bool, pad: Option<i32>) -> (Spec, Vec<i32>) {
    let mut sp = Spec::new(side as u16, side as u16, 16, stored, signed);
    sp.slope = Some(1.0);
    sp.intercept = Some(-1024.0);
    sp.padding = pad.map(|p| (p, None));
    let n = 1i64 << stored;
    let lo = if signed { -(n / 2) } else { 0 };
    let v = (0..side * side)
        .map(|i| (lo + ((i as i64 * 7919) % n)) as i32)
        .collect();
    (sp, v)
}

fn mk(
    rig: &Rig,
    name: &str,
    side: usize,
    stored: u16,
    signed: bool,
    pad: Option<i32>,
) -> FrameHandle {
    let (sp, vals) = gradient(side, stored, signed, pad);
    rig.decode(name, &sp.build(&vals))
}

fn opts(curve: Curve, out: OutputFormat, c: f64, w: f64, mode: RenderMode) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: c,
            width: w,
        },
        curve: Some(curve),
        output: out,
        mode,
        ..Default::default()
    }
}

fn tgt<'a>(out: OutputFormat, b8: &'a mut [u8], b16: &'a mut [u16]) -> RenderTarget<'a> {
    match out {
        OutputFormat::Gray8 => RenderTarget::Gray8(b8),
        OutputFormat::Gray16 => RenderTarget::Gray16(b16),
    }
}

fn reserved(rig: &Rig) -> u64 {
    rig.manager.snapshot().reserved.as_bytes()
}

fn fmt(m: &M, px: usize) -> String {
    format!(
        "{:.1} | {:.1} | {} | {:.0}–{:.0} | {:.0}",
        m.p50,
        m.p95,
        m.n,
        m.spread.0,
        m.spread.1,
        px as f64 / m.p50
    )
}

fn tag(o: OutputFormat) -> &'static str {
    if o == OutputFormat::Gray8 {
        "Gray8"
    } else {
        "Gray16"
    }
}

const HDR: &str = "| config | p50 µs | p95 µs | samples | round median range µs | MP/s \
                   |\n|---|---:|---:|---|---:|";

fn main() {
    let which = std::env::args().nth(1).unwrap_or_else(|| "all".into());
    let rig = Rig::new("bench06b");
    let cancel = RenderCancellation::new();
    println!(
        "# lean-render measurement (release)\n\nCommand: `cargo run -p lean-render --release \
         --locked --example bench_render -- {which}`\n"
    );
    if which == "all" || which == "main" {
        main_matrix(&rig, &cancel);
    }
    if which == "all" || which == "targeted" {
        targeted(&rig, &cancel);
    }
    if which == "all" || which == "scenarios" {
        scenarios(&rig, &cancel);
    }
    println!("\nLUT cache (last): {:?}", rig.renderer.lut_metrics());
    println!(
        "Physical decode total: {}; last reservation: {} B",
        rig.engine.metrics().physical_decodes,
        reserved(&rig)
    );
}

/// /// Main experiment: 5 sizes × Gray8/Gray16, 16-bit source, LINEAR c=1000 w=2000 (ordinary
/// window).
fn main_matrix(rig: &Rig, cancel: &RenderCancellation) {
    println!("## Main matrix (16-bit unsigned, LINEAR c=1000 w=2000)\n");
    for side in [256usize, 512, 1024, 2048, 4096] {
        let px = side * side;
        let frame = mk(rig, &format!("m{side}.dcm"), side, 16, false, None);
        let per = if side >= 2048 { 34 } else { 40 };
        for out in [OutputFormat::Gray8, OutputFormat::Gray16] {
            println!("\n### {side}² {}\n\n{HDR}", tag(out));
            let o = opts(Curve::Linear, out, 1000.0, 2000.0, RenderMode::Lut);
            let (plan, _) = rig.renderer.plan(&frame, &o, cancel).unwrap();
            let (mut b8, mut b16) = (vec![0u8; px], vec![0u16; px]);
            let lut = rig
                .renderer
                .build_lut(&plan, ResourcePriority::Interactive, cancel)
                .unwrap();
            // correctness (outside timing): scalar = LUT
            {
                let (mut s8, mut s16) = (vec![0u8; px], vec![0u16; px]);
                rig.renderer
                    .render_scalar_into(&frame, &plan, &mut tgt(out, &mut s8, &mut s16), cancel)
                    .unwrap();
                rig.renderer
                    .render_with_lut_into(
                        &frame,
                        &plan,
                        &lut,
                        &mut tgt(out, &mut b8, &mut b16),
                        cancel,
                    )
                    .unwrap();
                assert!(s8 == b8 && s16 == b16, "scalar ≠ LUT");
            }
            let m = measure(per, || {
                rig.renderer
                    .render_scalar_into(&frame, &plan, &mut tgt(out, &mut b8, &mut b16), cancel)
                    .unwrap();
                black_box(&b8);
            });
            println!("| force scalar, target ready | {} |", fmt(&m, px));
            let m = measure(per, || {
                rig.renderer
                    .render_with_lut_into(
                        &frame,
                        &plan,
                        &lut,
                        &mut tgt(out, &mut b8, &mut b16),
                        cancel,
                    )
                    .unwrap();
                black_box(&b8);
            });
            println!(
                "| LUT application only (ready table, target ready) | {} |",
                fmt(&m, px)
            );
            let m = measure(per, || {
                black_box(
                    rig.renderer
                        .build_lut(&plan, ResourcePriority::Interactive, cancel)
                        .unwrap(),
                );
            });
            println!("| LUT setup only | {} |", fmt(&m, px));
            let m = measure(per, || {
                let l = rig
                    .renderer
                    .build_lut(&plan, ResourcePriority::Interactive, cancel)
                    .unwrap();
                rig.renderer
                    .render_with_lut_into(
                        &frame,
                        &plan,
                        &l,
                        &mut tgt(out, &mut b8, &mut b16),
                        cancel,
                    )
                    .unwrap();
                black_box(&b8);
            });
            println!("| setup + application (same call) | {} |", fmt(&m, px));
            // render_into, ready table (hit proven by counter)
            rig.renderer.clear_luts();
            rig.renderer
                .render_into(&frame, &o, &mut tgt(out, &mut b8, &mut b16), cancel)
                .unwrap();
            let mut hit_all = true;
            let mut path_ok = true;
            let m = measure(per, || {
                let s = rig
                    .renderer
                    .render_into(&frame, &o, &mut tgt(out, &mut b8, &mut b16), cancel)
                    .unwrap();
                hit_all &= s.lut_cache_hit;
                path_ok &= s.path == RenderPath::Lut;
                black_box(&b8);
            });
            println!(
                "| render_into, ready LUT (hit={hit_all}, path=LUT:{path_ok}) | {} |",
                fmt(&m, px)
            );
            // render (new traced target) + peak reservation
            let start = reserved(rig);
            // peak: OUTSIDE timing, while the output is alive
            let live = rig.renderer.render(&frame, &o, cancel).unwrap();
            let peak = reserved(rig);
            drop(live);
            let m = measure(per, || {
                let (r, _) = rig.renderer.render(&frame, &o, cancel).unwrap();
                black_box(r);
            });
            println!("| render, new target, ready LUT | {} |", fmt(&m, px));
            let after_drop = reserved(rig);
            // allocation + first write + drop only
            let m = measure(per, || {
                let class = ResourceClass::RenderedFrame;
                match out {
                    OutputFormat::Gray8 => drop(black_box(
                        TrackedBuffer::new_filled(
                            &rig.manager,
                            class,
                            ResourcePriority::Interactive,
                            px,
                            0u8,
                        )
                        .unwrap(),
                    )),
                    OutputFormat::Gray16 => drop(black_box(
                        TrackedBuffer::new_filled(
                            &rig.manager,
                            class,
                            ResourcePriority::Interactive,
                            px,
                            0u16,
                        )
                        .unwrap(),
                    )),
                }
            });
            println!("| allocation + first write + drop only | {} |", fmt(&m, px));
            surface_rows(rig, cancel, &frame, &o, per, px);
            // Auto: with ready table; cold (new window in each sample)
            let auto = RenderOptions {
                mode: RenderMode::Auto,
                ..o
            };
            let m = measure(per, || {
                rig.renderer
                    .render_into(&frame, &auto, &mut tgt(out, &mut b8, &mut b16), cancel)
                    .unwrap();
                black_box(&b8);
            });
            let s = rig
                .renderer
                .render_into(&frame, &auto, &mut tgt(out, &mut b8, &mut b16), cancel)
                .unwrap();
            println!("| Auto, ready LUT (path={:?}) | {} |", s.path, fmt(&m, px));
            let mut i = 0u32;
            let mut paths = std::collections::BTreeMap::new();
            let m = measure(per, || {
                i += 1;
                let o2 = RenderOptions {
                    window: WindowSource::Manual {
                        center: 1000.0 + f64::from(i) * 0.25,
                        width: 2000.0,
                    },
                    ..auto
                };
                let s = rig
                    .renderer
                    .render_into(&frame, &o2, &mut tgt(out, &mut b8, &mut b16), cancel)
                    .unwrap();
                *paths
                    .entry(format!("{:?}/hit={}", s.path, s.lut_cache_hit))
                    .or_insert(0u32) += 1;
                black_box(&b8);
            });
            println!(
                "| Auto, cold (new window in each operation) paths={paths:?} | {} |",
                fmt(&m, px)
            );
            // full-range identity path
            let id = opts(
                Curve::LinearExact,
                out,
                32767.5 - 1024.0,
                65535.0,
                RenderMode::Lut,
            );
            let (idp, _) = rig.renderer.plan(&frame, &id, cancel).unwrap();
            let idl = rig
                .renderer
                .build_lut(&idp, ResourcePriority::Interactive, cancel)
                .unwrap();
            let m = measure(per, || {
                rig.renderer
                    .render_with_lut_into(
                        &frame,
                        &idp,
                        &idl,
                        &mut tgt(out, &mut b8, &mut b16),
                        cancel,
                    )
                    .unwrap();
                black_box(&b8);
            });
            println!(
                "| full-range identity window, LUT application | {} |",
                fmt(&m, px)
            );
            println!(
                "\nReservation: start {start} B, peak {peak} B while output is alive, \
                 {after_drop} B after drop"
            );
            rig.renderer.clear_luts();
        }
    }
}

/// /// `RenderSurface` row: reused front/back target, ready LUT. Allocation counter and peak
/// reservation are separate.
fn surface_rows(
    rig: &Rig,
    cancel: &RenderCancellation,
    frame: &FrameHandle,
    o: &RenderOptions,
    per: usize,
    px: usize,
) {
    let mut surf = RenderSurface::new();
    drop(surf.render(&rig.renderer, frame, o, cancel).unwrap());
    drop(surf.render(&rig.renderer, frame, o, cancel).unwrap()); // front + back warmed up
    let a0 = surf.allocations();
    let peak = reserved(rig); // front + back live; outside timing
    let mut hit = true;
    let m = measure(per, || {
        let (r, st) = surf.render(&rig.renderer, frame, o, cancel).unwrap();
        hit &= st.lut_cache_hit;
        black_box(&r);
    });
    println!(
        "| RenderSurface.render, ready LUT (new output allocations: {}, hit={hit}; two targets \
         peak {peak} B) | {} |",
        surf.allocations() - a0,
        fmt(&m, px)
    );
    surf.release_all();
}

fn bits_label(b: u16, signed: bool) -> String {
    format!("{b}bit{}", if signed { "-signed" } else { "" })
}

/// Targeted checks.
fn targeted(rig: &Rig, cancel: &RenderCancellation) {
    println!(
        "\n## Targeted: 256²/512², BitsStored × curve, ready/new table/scalar (Gray8, p50 µs)\n"
    );
    println!(
        "| size | bits | curve | scalar | ready LUT | new table (build+apply) | table entries | \
         samples |\n|---|---|---:|---:|---:|---:|---:|---:|"
    );
    for side in [256usize, 512] {
        let px = side * side;
        for bits in [8u16, 12, 16] {
            let alloc = if bits == 8 { 8 } else { 16 };
            let mut sp = Spec::new(side as u16, side as u16, alloc, bits, false);
            sp.slope = Some(1.0);
            sp.intercept = Some(0.0);
            let n = 1i64 << bits;
            let vals: Vec<i32> = (0..px).map(|i| ((i as i64 * 7919) % n) as i32).collect();
            let frame = rig.decode(&format!("t{side}_{bits}.dcm"), &sp.build(&vals));
            for curve in [Curve::Linear, Curve::Sigmoid] {
                let (c, w) = (n as f64 / 2.0, n as f64 / 2.0);
                let (mut b8, mut b16) = (vec![0u8; px], vec![0u16; px]);
                let o = opts(curve, OutputFormat::Gray8, c, w, RenderMode::Scalar);
                let ms = measure(40, || {
                    rig.renderer
                        .render_into(
                            &frame,
                            &o,
                            &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                            cancel,
                        )
                        .unwrap();
                    black_box(&b8);
                });
                let ol = RenderOptions {
                    mode: RenderMode::Lut,
                    ..o
                };
                rig.renderer.clear_luts();
                rig.renderer
                    .render_into(
                        &frame,
                        &ol,
                        &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                        cancel,
                    )
                    .unwrap();
                let mh = measure(40, || {
                    rig.renderer
                        .render_into(
                            &frame,
                            &ol,
                            &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                            cancel,
                        )
                        .unwrap();
                    black_box(&b8);
                });
                let mut i = 0u32;
                let mut hits = 0;
                let mc = measure(40, || {
                    i += 1;
                    let o2 = RenderOptions {
                        window: WindowSource::Manual {
                            center: c + f64::from(i) * 0.125,
                            width: w,
                        },
                        ..ol
                    };
                    let s = rig
                        .renderer
                        .render_into(
                            &frame,
                            &o2,
                            &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                            cancel,
                        )
                        .unwrap();
                    hits += u32::from(s.lut_cache_hit);
                    black_box(&b8);
                });
                println!(
                    "| {side}² | {} | {curve:?} | {:.1} | {:.1} | {:.1} (hidden hit {hits}) | {} \
                     | {} |",
                    bits_label(bits, false),
                    ms.p50,
                    mh.p50,
                    mc.p50,
                    n,
                    ms.n
                );
            }
        }
    }
    println!(
        "\n## Targeted: 1024²/4096², signed 12 bit; AutoMinMax first scan with padding and \
         statistics hit (Gray8, p50 µs)\n"
    );
    println!("| size | scenario | p50 µs | p95 µs | samples |\n|---|---|---:|---:|---:|");
    for side in [1024usize, 4096] {
        let px = side * side;
        let f12 = mk(rig, &format!("s12_{side}.dcm"), side, 12, true, None);
        let (mut b8, mut b16) = (vec![0u8; px], vec![0u16; px]);
        let o = opts(
            Curve::Linear,
            OutputFormat::Gray8,
            0.0,
            1000.0,
            RenderMode::Lut,
        );
        rig.renderer.clear_luts();
        rig.renderer
            .render_into(
                &f12,
                &o,
                &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                cancel,
            )
            .unwrap();
        let m = measure(30, || {
            rig.renderer
                .render_into(
                    &f12,
                    &o,
                    &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                    cancel,
                )
                .unwrap();
            black_box(&b8);
        });
        println!(
            "| {side}² | signed 12 bit, ready LUT | {:.1} | {:.1} | {} |",
            m.p50, m.p95, m.n
        );
        let fpad = mk(rig, &format!("pad_{side}.dcm"), side, 16, false, Some(0));
        let oa = RenderOptions {
            window: WindowSource::AutoMinMax,
            ..o
        };
        // First scan: each sample needs a fresh frame; fetching the frame again from the engine
        // cache gives the same sample, so the scan cost is measured directly with scan_stats
        // (outside render), and the hit is measured with render.
        let m = measure(30, || {
            black_box(
                lean_render::automatic::scan_stats(&fpad, fpad.padding().unwrap(), false, cancel)
                    .unwrap(),
            );
        });
        println!(
            "| {side}² | AutoMinMax first scan with padding (scan_stats, 16 bit) | {:.1} | {:.1} \
             | {} |",
            m.p50, m.p95, m.n
        );
        rig.renderer
            .render_into(
                &fpad,
                &oa,
                &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                cancel,
            )
            .unwrap();
        let mut scans = 0u32;
        let m = measure(30, || {
            let s = rig
                .renderer
                .render_into(
                    &fpad,
                    &oa,
                    &mut tgt(OutputFormat::Gray8, &mut b8, &mut b16),
                    cancel,
                )
                .unwrap();
            scans += u32::from(s.auto_scan_performed);
            black_box(&b8);
        });
        println!(
            "| {side}² | AutoMinMax with padding, statistics hit, render_into (rescan: {scans}) | \
             {:.1} | {:.1} | {} |",
            m.p50, m.p95, m.n
        );
        rig.renderer.clear_luts();
    }
}

/// /// Scenarios: 100 different windows on the same frame; a rotating source set on a fixed window.
fn scenarios(rig: &Rig, cancel: &RenderCancellation) {
    println!("\n## Scenarios (Gray8, p50 µs/render)\n");
    println!(
        "| size | scenario | rotating set | scalar | LUT (Auto path) | samples \
         |\n|---|---|---:|---:|---:|---:|"
    );
    for side in [512usize, 1024] {
        let px = side * side;
        let (mut b8, mut b16) = (vec![0u8; px], vec![0u16; px]);
        let frame = mk(rig, &format!("sc{side}.dcm"), side, 16, false, None);
        // 100 different windows (new in each operation, 100-item loop)
        let run = |mode: RenderMode, b8: &mut [u8], b16: &mut [u16]| {
            rig.renderer.clear_luts();
            let mut i = 0usize;
            measure(34, || {
                let k = (i % 100) as f64;
                i += 1;
                let o = opts(
                    Curve::Linear,
                    OutputFormat::Gray8,
                    800.0 + 13.0 * k,
                    1500.0 + 31.0 * k,
                    mode,
                );
                rig.renderer
                    .render_into(&frame, &o, &mut tgt(OutputFormat::Gray8, b8, b16), cancel)
                    .unwrap();
                black_box(&*b8);
            })
        };
        let (s, l) = (
            run(RenderMode::Scalar, &mut b8, &mut b16),
            run(RenderMode::Auto, &mut b8, &mut b16),
        );
        println!(
            "| {side}² | same frame, 100 different windows | 1 frame | {:.1} | {:.1} | {} |",
            s.p50, l.p50, l.n
        );
        // fixed window, rotating K frames (K frames of raw memory ≈ K × side² × 2 B)
        for k in [4usize, 16] {
            let frames: Vec<FrameHandle> = (0..k)
                .map(|j| mk(rig, &format!("sr{side}_{j}.dcm"), side, 16, false, None))
                .collect();
            let run = |mode: RenderMode, b8: &mut [u8], b16: &mut [u16]| {
                rig.renderer.clear_luts();
                let mut i = 0usize;
                let o = opts(Curve::Linear, OutputFormat::Gray8, 1000.0, 2000.0, mode);
                measure(34, || {
                    let f = &frames[i % k];
                    i += 1;
                    rig.renderer
                        .render_into(f, &o, &mut tgt(OutputFormat::Gray8, b8, b16), cancel)
                        .unwrap();
                    black_box(&*b8);
                })
            };
            let (s, l) = (
                run(RenderMode::Scalar, &mut b8, &mut b16),
                run(RenderMode::Auto, &mut b8, &mut b16),
            );
            let mb = (k * px * 2) as f64 / 1048576.0;
            println!(
                "| {side}² | fixed window, scrolling (separate frame per frame) | {k} frames \
                 ({mb:.0} MiB raw) | {:.1} | {:.1} | {} |",
                s.p50, l.p50, l.n
            );
        }
    }
    println!(
        "\nNote: the small rotating set (4 frames) stays in warm memory; it does not represent \
         real disk scrolling."
    );
}
