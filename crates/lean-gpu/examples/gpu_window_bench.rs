//! Short measurement: GPU windowing. Synthetic data only. Times are CPU wall clock ("request → GPU
//! completed"); they are NOT GPU kernel time or screen FPS. There is NO read-back between
//! measurement sequences; verification and read-back time are separate. Usage: `gpu_window_bench
//! [dx12|vulkan]...`

#[path = "../../lean-render/tests/common/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Rig, Spec};
use lean_decode::FrameHandle;
use lean_gpu::{
    Backend, CacheConfig, CacheStats, ConnectOptions, GpuCache, GpuFrame, Pump, View,
    WgpuTransport, WindowView, connect, self_test,
};
use lean_render::{OutputFormat, RenderCancellation, RenderMode, RenderOptions, WindowSource};
use lean_resources::ResourcePriority as P;

const ROUNDS: usize = 3;
/// Samples per round (100 different windows in the stream and two-view scenarios).
const SAMPLES: usize = 100;
const T: Duration = Duration::from_secs(20);

type Cache = Arc<GpuCache<WgpuTransport>>;
type Front = Option<Arc<GpuFrame<<WgpuTransport as lean_gpu::Transport>::Texture>>>;

/// Sample sequences per round.
#[derive(Default)]
struct Series(Vec<Vec<f64>>);

impl Series {
    fn round(&mut self) {
        self.0.push(Vec::new());
    }
    fn add(&mut self, d: Duration) {
        if let Some(r) = self.0.last_mut() {
            r.push(d.as_secs_f64() * 1e6);
        }
    }
    /// `n | p50 | p95 | p50 difference between rounds` (µs).
    fn row(&self) -> String {
        let at = |v: &[f64], p: f64| {
            let mut v = v.to_vec();
            v.sort_by(f64::total_cmp);
            v[((v.len() - 1) as f64 * p).round() as usize]
        };
        let all: Vec<f64> = self.0.concat();
        let medians: Vec<f64> = self.0.iter().map(|r| at(r, 0.5)).collect();
        let spread = medians.iter().copied().fold(f64::MIN, f64::max)
            - medians.iter().copied().fold(f64::MAX, f64::min);
        format!(
            "{} | {:.0} | {:.0} | {:.0}",
            all.len(),
            at(&all, 0.5),
            at(&all, 0.95),
            spread
        )
    }
}

fn options(center: usize, output: OutputFormat) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: center as f64,
            width: 1500.0,
        },
        output,
        ..RenderOptions::default()
    }
}

/// From request to GPU completion; NO read-back.
fn draw(
    c: &Cache,
    rig: &Rig,
    frame: &FrameHandle,
    o: &RenderOptions,
) -> (
    Duration,
    Arc<GpuFrame<<WgpuTransport as lean_gpu::Transport>::Texture>>,
) {
    let cancel = RenderCancellation::new();
    let start = Instant::now();
    let (plan, _) = rig.renderer.plan(frame, o, &cancel).unwrap();
    let mut view = View::default();
    let ticket = view.begin_render(c, frame, &plan);
    let r = c
        .render(
            &ticket,
            frame,
            &plan,
            &rig.renderer,
            P::Interactive,
            &cancel,
        )
        .unwrap();
    c.wait(r.output(), T, &|| false).unwrap();
    (start.elapsed(), r.output().clone())
}

/// Persistent view: request → presentation. The consumer keeps the previously shown output until
/// the new presentation.
fn present(
    c: &Cache,
    rig: &Rig,
    view: &mut WindowView<<WgpuTransport as lean_gpu::Transport>::Texture>,
    held: &mut Front,
    frame: &FrameHandle,
    o: &RenderOptions,
) -> Duration {
    let start = Instant::now();
    view.request(c, &rig.renderer, frame, o).unwrap();
    while view.pump(c, &rig.renderer).unwrap() != Pump::Presented {
        assert!(start.elapsed() < T);
        std::thread::yield_now();
    }
    let elapsed = start.elapsed();
    *held = view.front(c).cloned();
    elapsed
}

/// Outside timing: read back and compare with CPU Scalar; return the read-back time.
fn verify(
    c: &Cache,
    rig: &Rig,
    frame: &FrameHandle,
    o: &RenderOptions,
    out: &GpuFrame<<WgpuTransport as lean_gpu::Transport>::Texture>,
) -> Duration {
    let start = Instant::now();
    let bytes = c.readback(out, T).unwrap();
    let elapsed = start.elapsed();
    let scalar = RenderOptions {
        mode: RenderMode::Scalar,
        ..*o
    };
    let (cpu, _) = rig
        .renderer
        .render(frame, &scalar, &RenderCancellation::new())
        .unwrap();
    let want: Vec<u8> = match o.output {
        OutputFormat::Gray8 => cpu.as_gray8().unwrap().to_vec(),
        OutputFormat::Gray16 => cpu
            .as_gray16()
            .unwrap()
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
    };
    assert_eq!(&bytes[..], &want[..], "GPU output differs from CPU");
    elapsed
}

fn counts(before: CacheStats, after: CacheStats) -> String {
    format!(
        "shader={} raw={} lut={} output-hit={} reuse={} eviction={}",
        after.draws - before.draws,
        after.uploads - before.uploads,
        after.lut_builds - before.lut_builds,
        after.output_hits - before.output_hits,
        after.recycled - before.recycled,
        after.evictions - before.evictions,
    )
}

fn open(backend: Backend, rig: &Rig, max_outputs: usize) -> Cache {
    let gpu = connect(backend, &ConnectOptions::default()).expect("hardware adapter");
    Arc::new(GpuCache::new(
        gpu,
        rig.manager.clone(),
        CacheConfig {
            max_outputs,
            ..CacheConfig::default()
        },
    ))
}

fn startup(backend: Backend) {
    let rig = Rig::new("gw-bench-start");
    let mut open = Series::default();
    let mut test = Series::default();
    let mut pipeline = Series::default();
    let mut name = String::new();
    for _ in 0..ROUNDS {
        for s in [&mut open, &mut test, &mut pipeline] {
            s.round();
        }
        let start = Instant::now();
        let gpu = connect(backend, &ConnectOptions::default()).expect("hardware adapter");
        open.add(start.elapsed());
        pipeline.add(gpu.pipeline_time());
        let start = Instant::now();
        self_test(&gpu, &rig.manager, T).unwrap();
        test.add(start.elapsed());
        name = format!(
            "{} (driver {})",
            gpu.report().name,
            gpu.report().driver.trim()
        );
    }
    println!("\n## {backend:?}: {name}\n");
    println!("| startup stage (same process) | n | p50 µs | p95 µs | round difference |");
    println!("|---|---|---|---|---|");
    println!("| device open (including pipeline) | {} |", open.row());
    println!("| pipeline only | {} |", pipeline.row());
    println!("| open draw check | {} |", test.row());
}

struct Case {
    side: u16,
    bits: u16,
    output: OutputFormat,
}

fn bench(backend: Backend, case: &Case) {
    let Case { side, bits, output } = *case;
    let rig = Rig::new("gw-bench");
    let n = usize::from(side) * usize::from(side);
    let spec = Spec::new(side, side, 16, bits, true);
    let span = 1i64 << bits;
    let kesit = if side > 1000 { 8 } else { 16 };
    let frames: Vec<FrameHandle> = (0..kesit)
        .map(|seed| {
            let values: Vec<i32> = (0..n)
                .map(|i| ((i as i64 * 31 + seed * 977) % span - span / 2) as i32)
                .collect();
            rig.decode(&format!("{seed}.dcm"), &spec.build(&values))
        })
        .collect();
    let first = &frames[0];
    let mut rows = Vec::new();

    // First frame: both frames on separate rows, empty cache in every round; read-back separate.
    let mut firsts = [Series::default(), Series::default()];
    let mut readback = Series::default();
    let c = open(backend, &rig, 8);
    for _ in 0..ROUNDS {
        c.trim();
        rig.renderer.clear_luts();
        readback.round();
        for (frame, series) in frames.iter().zip(&mut firsts) {
            series.round();
            let o = options(0, output);
            let (elapsed, out) = draw(&c, &rig, frame, &o);
            series.add(elapsed);
            readback.add(verify(&c, &rig, frame, &o, &out));
        }
    }
    rows.push(("first ready image, frame 1", firsts[0].row(), String::new()));
    rows.push(("first ready image, frame 2", firsts[1].row(), String::new()));
    rows.push(("read-back (separate)", readback.row(), String::new()));
    let mut peak = c.stats().gpu_peak;
    c.shutdown(T).unwrap();

    // Micro: single output, new View in every sample (the same setup as the earlier measurement).
    let c = open(backend, &rig, 1);
    drop(draw(&c, &rig, first, &options(0, output)));
    let mut micro = Series::default();
    let before = c.stats();
    for round in 0..ROUNDS {
        micro.round();
        for i in 0..SAMPLES {
            let o = options(1 + round * SAMPLES + i, output);
            micro.add(draw(&c, &rig, first, &o).0);
        }
    }
    rows.push((
        "micro window change",
        micro.row(),
        counts(before, c.stats()),
    ));
    peak = peak.max(c.stats().gpu_peak);
    c.shutdown(T).unwrap();

    // Stream, two views, slice navigation: default configuration, persistent WindowView.
    for (name, views) in [
        ("stream: persistent view, 100 windows", 1),
        ("two views, same raw frame", 2),
    ] {
        let c = open(backend, &rig, 8);
        let mut windows: Vec<_> = (0..views).map(|_| WindowView::default()).collect();
        let mut held: Vec<Front> = vec![None; views];
        // Warm-up is not measured.
        for (v, h) in windows.iter_mut().zip(&mut held) {
            present(&c, &rig, v, h, first, &options(5000, output));
        }
        let mut series = Series::default();
        let before = c.stats();
        let mut last = Vec::new();
        for round in 0..ROUNDS {
            series.round();
            for i in 0..SAMPLES {
                last.clear();
                for (k, (v, h)) in windows.iter_mut().zip(&mut held).enumerate() {
                    let o = options(1 + round * SAMPLES + i + k * 700, output);
                    series.add(present(&c, &rig, v, h, first, &o));
                    last.push(o);
                }
            }
        }
        let after = c.stats();
        for (h, o) in held.iter().zip(&last) {
            verify(&c, &rig, first, o, h.as_ref().unwrap());
        }
        rows.push((name, series.row(), counts(before, after)));
        peak = peak.max(c.stats().gpu_peak);
        drop((windows, held));
        c.shutdown(T).unwrap();
    }

    let c = open(backend, &rig, 8);
    let mut view = WindowView::default();
    let mut held = None;
    let o = options(0, output);
    present(&c, &rig, &mut view, &mut held, first, &o);
    let mut series = Series::default();
    let mut total = String::new();
    for _ in 0..ROUNDS {
        series.round();
        held = None;
        view.clear();
        c.trim();
        let before = c.stats();
        for frame in &frames {
            series.add(present(&c, &rig, &mut view, &mut held, frame, &o));
        }
        total = format!("per round {}", counts(before, c.stats()));
    }
    verify(&c, &rig, frames.last().unwrap(), &o, held.as_ref().unwrap());
    rows.push(("sequential navigation: new raw frame", series.row(), total));
    peak = peak.max(c.stats().gpu_peak);
    drop((view, held));
    c.shutdown(T).unwrap();

    println!("\n### {backend:?} {side}² {bits} bit source, {output:?}\n");
    println!("| scenario | n | p50 µs | p95 µs | round difference | counters |");
    println!("|---|---|---|---|---|---|");
    for (name, row, counts) in rows {
        println!("| {name} | {row} | {counts} |");
    }
    println!(
        "\nGPU logical peak {peak} B, final GPU reservation {} B, RAM logical peak {} B \
         (including {kesit} decoded frames).",
        c.stats().gpu_reserved,
        rig.manager.snapshot().metrics.peak_reserved.as_bytes()
    );
}

/// 16-bit table copy made before the LUT transfer (removed afterward).
fn removed_copy() {
    let table = vec![7u16; 65536];
    let mut series = Series::default();
    for _ in 0..ROUNDS {
        series.round();
        for _ in 0..200 {
            let start = Instant::now();
            let mut copy = std::hint::black_box(&table[..]).to_vec();
            copy.resize(65536, 0);
            std::hint::black_box(&copy);
            series.add(start.elapsed());
        }
    }
    println!("\n## Removed LUT copy (16 bit Gray16, 131072 B)\n");
    println!(
        "| n | p50 µs | p95 µs | round difference |\n|---|---|---|---|\n| {} |",
        series.row()
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    removed_copy();
    for backend in [Backend::Dx12, Backend::Vulkan] {
        let name = format!("{backend:?}").to_lowercase();
        if !args.is_empty() && !args.contains(&name) {
            continue;
        }
        startup(backend);
        for side in [512u16, 4096] {
            for (bits, output) in [
                (12, OutputFormat::Gray8),
                (12, OutputFormat::Gray16),
                (16, OutputFormat::Gray16),
            ] {
                bench(backend, &Case { side, bits, output });
            }
        }
    }
}
