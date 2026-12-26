//! Workloads: main matrix, fast drag, and a 100-slice end-to-end series.
use std::time::{Duration, Instant};

use lean_decode::{FrameHandle, ViewportId};
use lean_gpu::{CacheConfig, CacheStats};
use lean_index::{IndexEngine, ScanOptions, ScanRequest};
use lean_pixel::Curve;
use lean_render::{OutputFormat, RenderCancellation, RenderOptions, WindowSource};
use lean_resources::{ResourceClass, ResourcePriority};

use crate::common::Rig;
use crate::compare::engine::{
    Engine, Path, Reference, Run, T, Tally, frames, list, spec, us, values,
};

#[derive(Clone, Copy, PartialEq)]
enum Work {
    /// Raw frame ready; new window and new LUT on every request.
    Window,
    /// Decoded but not on GPU, different slices, fixed window (raw transfer included in the time).
    Slice,
    /// `Window` + result in RAM.
    Ram,
    /// Same frame and window: output hit on GPU, recomputation on CPU (NOT COMPARED).
    Repeat,
    /// Three ready frames, same window, two output locations: warm LUT + real shader.
    WarmLut,
    /// Two views, same raw frame, different windows; sample = both ready.
    TwoViews,
    /// A frame whose statistics are never scanned in any request (AutoMinMax).
    AutoScan,
    /// AutoMinMax, statistics hit.
    AutoHit,
}

#[derive(Clone, Copy)]
struct Scenario {
    work: Work,
    side: u16,
    bits: u16,
    output: OutputFormat,
    curve: Curve,
}

impl Scenario {
    fn name(&self) -> String {
        let work = match self.work {
            Work::Window => "pencere",
            Work::Slice => "kesit",
            Work::Ram => "ram",
            Work::Repeat => "cikti-isabeti",
            Work::WarmLut => "sicak-lut",
            Work::TwoViews => "iki-gorunum",
            Work::AutoScan => "auto-tarama",
            Work::AutoHit => "auto-isabet",
        };
        let curve = if self.curve == Curve::Sigmoid {
            "-sigmoid"
        } else {
            ""
        };
        let out = if self.output == OutputFormat::Gray8 {
            "g8"
        } else {
            "g16"
        };
        format!("{work}{curve}/{}/{}bit/{out}", self.side, self.bits)
    }

    /// Frame count: `Slice` exceeds capacity, `AutoScan` exceeds the statistics cache (16).
    fn frame_count(&self) -> usize {
        match self.work {
            Work::Slice => 6,
            Work::WarmLut | Work::AutoHit => 3,
            Work::AutoScan => 20,
            _ => 1,
        }
    }

    fn config(&self) -> CacheConfig {
        let n = u64::from(self.side) * u64::from(self.side);
        let out = n * if self.output == OutputFormat::Gray8 {
            1
        } else {
            2
        };
        match self.work {
            // At most two or three raw frames fit: with cyclic access every request is a real miss.
            Work::Slice => CacheConfig {
                gpu_budget: 2 * (2 * n) + 3 * out + (1 << 20),
                ..CacheConfig::default()
            },
            // Two output locations, one held by the consumer, three-frame cycle: no ready-output
            // hit.
            Work::WarmLut | Work::AutoHit => CacheConfig {
                max_outputs: 2,
                ..CacheConfig::default()
            },
            _ => CacheConfig::default(),
        }
    }

    /// List of (frame, option) for the `i`-th request. All paths and rounds get the SAME sequence.
    fn request(&self, i: usize, frames: usize) -> Vec<(usize, RenderOptions)> {
        let options = |center: f64| RenderOptions {
            window: match self.work {
                Work::AutoScan | Work::AutoHit => WindowSource::AutoMinMax,
                _ => WindowSource::Manual {
                    center,
                    width: 1500.0,
                },
            },
            curve: Some(self.curve),
            output: self.output,
            ..RenderOptions::default()
        };
        let moving = -1000.0 + i as f64 * 7.0;
        match self.work {
            Work::Window | Work::Ram => vec![(0, options(moving))],
            Work::TwoViews => vec![(0, options(moving)), (0, options(moving + 3000.0))],
            Work::Slice | Work::WarmLut | Work::AutoScan | Work::AutoHit => {
                vec![(i % frames, options(40.0))]
            }
            Work::Repeat => vec![(0, options(40.0))],
        }
    }

    fn views(&self) -> usize {
        if self.work == Work::TwoViews { 2 } else { 1 }
    }
}

fn scenarios(quick: bool) -> Vec<Scenario> {
    let linear = Curve::Linear;
    let (g8, g16) = (OutputFormat::Gray8, OutputFormat::Gray16);
    let s = |work, side, bits, output, curve| Scenario {
        work,
        side,
        bits,
        output,
        curve,
    };
    let sides: &[u16] = if quick {
        &[512]
    } else {
        &[512, 1024, 2048, 4096]
    };
    let ends: &[u16] = if quick { &[512] } else { &[512, 4096] };
    let mut out = Vec::new();
    for &side in sides {
        for output in [g8, g16] {
            out.push(s(Work::Window, side, 12, output, linear));
            out.push(s(Work::Slice, side, 12, output, linear));
        }
    }
    for &side in ends {
        out.push(s(Work::Window, side, 16, g16, linear));
        out.push(s(Work::Repeat, side, 12, g8, linear));
        out.push(s(Work::WarmLut, side, 12, g8, linear));
        out.push(s(Work::TwoViews, side, 12, g8, linear));
        out.push(s(Work::Ram, side, 12, g8, linear));
        out.push(s(Work::Ram, side, 12, g16, linear));
    }
    out.push(s(Work::Window, 512, 12, g8, Curve::Sigmoid));
    out.push(s(Work::AutoScan, 512, 12, g8, linear));
    out.push(s(Work::AutoHit, 512, 12, g8, linear));
    out
}

fn counters(a: CacheStats, b: CacheStats) -> String {
    format!(
        "\"shader\":{},\"raw_uploads\":{},\"raw_hits\":{},\"lut_builds\":{},\"lut_uploads\":{},\"output_hits\":{},\"recycled\":{},\"evictions\":{},\"uploaded_bytes\":{},\"rejected\":{}",
        b.draws - a.draws,
        b.uploads - a.uploads,
        b.hits - a.hits,
        b.lut_builds - a.lut_builds,
        b.lut_uploads - a.lut_uploads,
        b.output_hits - a.output_hits,
        b.recycled - a.recycled,
        b.evictions - a.evictions,
        b.uploaded_bytes - a.uploaded_bytes,
        b.rejected - a.rejected,
    )
}

/// One path, one round: separate manager/renderer/cache. If `tally` is filled, it is a verification
/// pass.
fn pass(
    run: &mut Run,
    reference: &Reference,
    scenario: Scenario,
    path: Path,
    mut tally: Option<&mut Tally>,
) -> Result<String, String> {
    let rig = Rig::new("cmp");
    let frames = frames(&rig, scenario.side, scenario.bits, scenario.frame_count());
    let base = rig.manager.snapshot().reserved.as_bytes();
    let mut engine = Engine::open(path, &rig, scenario.views(), scenario.config())?;
    let ram = scenario.work == Work::Ram;
    // Warm-up: the first pass of each frame is not measured (same on every path).
    let warm = scenario.frame_count().max(2);
    for i in 0..warm {
        for (view, (f, o)) in scenario.request(i, frames.len()).iter().enumerate() {
            engine.show(&rig.renderer, view, &frames[*f], o, ram)?;
        }
    }
    engine.clear_samples();
    let before = engine.gpu_stats();
    let mut samples = Vec::new();
    for i in warm..warm + run.samples {
        let requests = scenario.request(i, frames.len());
        let start = Instant::now();
        let mut one = Duration::ZERO;
        for (view, (f, o)) in requests.iter().enumerate() {
            one = engine.show(&rig.renderer, view, &frames[*f], o, ram)?;
        }
        samples.push(us(if requests.len() > 1 {
            start.elapsed()
        } else {
            one
        }));
        if let Some(tally) = tally.as_deref_mut() {
            for (view, (f, o)) in requests.iter().enumerate() {
                let want = reference.bytes(&frames[*f], o)?;
                let got = engine.output(view, o.output)?;
                run.compare(&want, got, &frames[*f], o.output, tally);
            }
        }
    }
    let after = engine.gpu_stats();
    let gpu = match (before, after) {
        (Some(a), Some(b)) => format!(",{},\"gpu_peak\":{}", counters(a, b), b.gpu_peak),
        _ => String::new(),
    };
    let phases = engine.phase_json();
    // The last output of the measured pass is also verified outside the timing.
    let mut last = Tally::default();
    if tally.is_none() {
        for (view, (f, o)) in scenario
            .request(warm + run.samples - 1, frames.len())
            .iter()
            .enumerate()
        {
            let want = reference.bytes(&frames[*f], o)?;
            let got = engine.output(view, o.output)?;
            run.compare(&want, got, &frames[*f], o.output, &mut last);
        }
    }
    let metrics = rig.manager.snapshot().metrics;
    let final_gpu = engine.close()?;
    rig.renderer.clear_luts();
    let leak = rig.manager.snapshot().reserved.as_bytes() as i64 - base as i64;
    if final_gpu != 0 || leak != 0 {
        return Err(format!("reservation left: gpu {final_gpu}, ram {leak}"));
    }
    Ok(format!(
        "\"samples\":{},{phases}{gpu},\"ram_peak\":{},\"gpu_class_peak\":{},\"final_gpu\":{final_gpu},\"final_ram_delta\":{leak},\"last\":{{{}}}",
        list(&samples),
        metrics.peak_reserved.as_bytes(),
        metrics.peak_by_class[ResourceClass::GpuTransfer.index()].as_bytes(),
        last.json()
    ))
}

pub fn matrix(run: &mut Run) {
    let reference = Reference::new();
    for scenario in scenarios(run.quick) {
        let name = scenario.name();
        if !run.wants(&name) {
            continue;
        }
        eprintln!("{name}");
        for round in 0..run.rounds {
            for (slot, path) in run.order(round).into_iter().enumerate() {
                match pass(run, &reference, scenario, path, None) {
                    Ok(body) => run.write(&format!(
                        "\"type\":\"sample\",\"scenario\":\"{name}\",\"path\":\"{}\",\"round\":{round},\"slot\":{slot},{body}",
                        path.name()
                    )),
                    Err(e) => run.fail(&name, path, &e),
                }
            }
        }
        for path in run.paths.clone() {
            let mut tally = Tally::default();
            match pass(run, &reference, scenario, path, Some(&mut tally)) {
                Ok(_) => run.write(&format!(
                    "\"type\":\"verify\",\"scenario\":\"{name}\",\"path\":\"{}\",{}",
                    path.name(),
                    tally.json()
                )),
                Err(e) => run.fail(&name, path, &e),
            }
        }
        lut_build(run, scenario);
    }
}

/// CPU LUT generation alone (12 and 16 bit differences).
fn lut_build(run: &mut Run, scenario: Scenario) {
    if scenario.work != Work::Window || scenario.side != 512 {
        return;
    }
    let rig = Rig::new("cmp-lut");
    let frame = frames(&rig, scenario.side, scenario.bits, 1).remove(0);
    let cancel = RenderCancellation::new();
    let mut samples = Vec::new();
    for i in 0..run.samples {
        let o = scenario.request(i, 1)[0].1;
        let Ok((plan, _)) = rig.renderer.plan(&frame, &o, &cancel) else {
            return;
        };
        let start = Instant::now();
        let lut = rig
            .renderer
            .build_lut(&plan, ResourcePriority::Interactive, &cancel);
        samples.push(us(start.elapsed()));
        std::hint::black_box(lut.map(|l| l.len()).ok());
    }
    run.write(&format!(
        "\"type\":\"lut\",\"scenario\":\"{}\",\"samples\":{}",
        scenario.name(),
        list(&samples)
    ));
}

/// Same-request timeline: request `i` arrives at `i * interval`.
struct Drag {
    side: u16,
    views: usize,
    interval: Duration,
}

struct Dragged {
    latency: f64,
    completed: usize,
    depth: usize,
    stale: usize,
    last: usize,
}

const REQUESTS: usize = 100;

fn drag_options(i: usize, view: usize) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: -1000.0 + i as f64 * 17.0 + view as f64 * 2500.0,
            width: 1500.0,
        },
        ..RenderOptions::default()
    }
}

/// `check`: every presented output is read back and verified to belong to the right request.
fn drag_once(
    run: &mut Run,
    reference: &Reference,
    drag: &Drag,
    path: Path,
    check: Option<&mut Tally>,
) -> Result<Dragged, String> {
    let rig = Rig::new("cmp-drag");
    let frame = frames(&rig, drag.side, 12, 1).remove(0);
    let mut engine = Engine::open(path, &rig, drag.views, CacheConfig::default())?;
    for v in 0..drag.views {
        engine.show(&rig.renderer, v, &frame, &drag_options(0, v), false)?;
    }
    let mut tally = check;
    let mut result = Dragged {
        latency: 0.0,
        completed: 0,
        depth: 0,
        stale: 0,
        last: 0,
    };
    // Per view: the latest arrived request and the latest presented request.
    let mut wanted = vec![0usize; drag.views];
    let mut shown = vec![0usize; drag.views];
    let mut issued = 0;
    let start = Instant::now();
    let last_due = drag.interval * (REQUESTS as u32 - 1);
    while shown.iter().any(|&s| s < REQUESTS) {
        if start.elapsed() > T {
            return Err("drag timeout".into());
        }
        // Requests whose time has come are accepted; those in between are replaced by newer ones.
        let mut fresh = false;
        while issued < REQUESTS && start.elapsed() >= drag.interval * issued as u32 {
            issued += 1;
            fresh = true;
        }
        for v in 0..drag.views {
            let presented = match &mut engine {
                Engine::Cpu { .. } => {
                    if issued == 0 || shown[v] >= issued {
                        continue;
                    }
                    wanted[v] = issued;
                    result.depth = result.depth.max(1);
                    engine.show(&rig.renderer, v, &frame, &drag_options(issued, v), false)?;
                    Some(wanted[v])
                }
                Engine::Gpu {
                    cache, views, held, ..
                } => {
                    let view = &mut views[v];
                    if fresh {
                        view.request(cache, &rig.renderer, &frame, &drag_options(issued, v))
                            .map_err(|e| e.to_string())?;
                        wanted[v] = issued;
                    }
                    let state = view.pump(cache, &rig.renderer).map_err(|e| e.to_string())?;
                    // At most one job in flight + at most one pending request.
                    let waiting = usize::from(view.is_busy());
                    result.depth = result.depth.max(cache.stats().in_flight.min(1) + waiting);
                    if state == lean_gpu::Pump::Presented {
                        held[v] = view.front(cache).cloned();
                        // The presented one is the LATEST request valid at the moment of
                        // presentation.
                        Some(wanted[v])
                    } else {
                        None
                    }
                }
            };
            let Some(id) = presented else { continue };
            result.completed += 1;
            if id <= shown[v] {
                result.stale += 1;
            }
            shown[v] = id;
            if let Some(tally) = tally.as_deref_mut() {
                let o = drag_options(id, v);
                let want = reference.bytes(&frame, &o)?;
                let got = engine.output(v, o.output)?;
                run.compare(&want, got, &frame, o.output, tally);
            }
        }
        std::thread::yield_now();
    }
    result.latency = us(start.elapsed().saturating_sub(last_due));
    result.last = shown.iter().copied().min().unwrap_or(0);
    engine.close()?;
    Ok(result)
}

pub fn drag(run: &mut Run) {
    let reference = Reference::new();
    let sides: &[u16] = if run.quick { &[512] } else { &[512, 4096] };
    for &side in sides {
        for views in [1, 2] {
            for micros in [500, 8000] {
                let name = format!("surukleme-{}us/{side}/{views}gorunum", micros);
                if !run.wants(&name) {
                    continue;
                }
                eprintln!("{name}");
                let drag = Drag {
                    side,
                    views,
                    interval: Duration::from_micros(micros),
                };
                for round in 0..run.rounds {
                    for path in run.order(round) {
                        match drag_once(run, &reference, &drag, path, None) {
                            Ok(r) => run.write(&format!(
                                "\"type\":\"drag\",\"scenario\":\"{name}\",\"path\":\"{}\",\"round\":{round},\"requests\":{},\"latency\":{:.1},\"completed\":{},\"dropped\":{},\"depth\":{},\"stale\":{},\"last\":{}",
                                path.name(),
                                REQUESTS * views,
                                r.latency,
                                r.completed,
                                (REQUESTS * views).saturating_sub(r.completed),
                                r.depth,
                                r.stale,
                                r.last
                            )),
                            Err(e) => run.fail(&name, path, &e),
                        }
                    }
                }
                for path in run.paths.clone() {
                    let mut tally = Tally::default();
                    match drag_once(run, &reference, &drag, path, Some(&mut tally)) {
                        Ok(r) if r.stale == 0 && r.last == REQUESTS => run.write(&format!(
                            "\"type\":\"verify\",\"scenario\":\"{name}\",\"path\":\"{}\",{}",
                            path.name(),
                            tally.json()
                        )),
                        Ok(r) => {
                            run.fail(&name, path, &format!("stale {} last {}", r.stale, r.last))
                        }
                        Err(e) => run.fail(&name, path, &e),
                    }
                }
            }
        }
    }
}

/// 100 different synthetic DICOM files: index, strict decode, forward and backward navigation.
pub fn series(run: &mut Run) {
    let name = "seri/512/100kesit";
    if !run.wants(name) {
        return;
    }
    eprintln!("{name}");
    let slices = if run.quick { 10 } else { 100 };
    let reference = Reference::new();
    for round in 0..run.rounds {
        for path in run.order(round) {
            if let Err(e) = series_once(run, &reference, path, round, slices, false) {
                run.fail(name, path, &e);
            }
        }
    }
    for path in run.paths.clone() {
        if let Err(e) = series_once(run, &reference, path, 0, slices, true) {
            run.fail(name, path, &e);
        }
    }
}

fn series_once(
    run: &mut Run,
    reference: &Reference,
    path: Path,
    round: usize,
    slices: usize,
    check: bool,
) -> Result<(), String> {
    let rig = Rig::new("cmp-series");
    let spec = spec(512, 12);
    for i in 0..slices {
        rig.dir
            .write(&format!("s{i:03}.dcm"), &spec.build(&values(512, 12, i)));
    }
    let folder = rig.dir.write("index.marker", b"");
    let folder = folder.parent().ok_or("folder does not exist")?;
    let start = Instant::now();
    let indexer = IndexEngine::new(ScanOptions::default()).map_err(|e| e.to_string())?;
    let report = indexer
        .scan(ScanRequest::directory(folder, true))
        .map_err(|e| e.to_string())?;
    let index_time = us(start.elapsed());
    let mut paths: Vec<_> = report
        .index
        .candidates()
        .flat_map(|c| c.instances.iter().chain(&c.excluded_duplicates))
        .filter_map(|i| report.index.source(i.source))
        .map(|s| s.path.clone())
        .collect();
    paths.sort();
    paths.dedup();
    if paths.len() != slices {
        return Err(format!(
            "the index found {} slices, {slices} expected",
            paths.len()
        ));
    }
    let order: Vec<usize> = (0..slices).chain((0..slices).rev()).collect();
    let mut engine = Engine::open(path, &rig, 1, CacheConfig::default())?;
    let o = RenderOptions {
        window: WindowSource::Manual {
            center: -500.0,
            width: 1500.0,
        },
        ..RenderOptions::default()
    };
    let before = rig.engine.metrics();
    let viewport = rig.engine.viewport(ViewportId(1));
    let (mut forward, mut back) = (Vec::new(), Vec::new());
    let mut tally = Tally::default();
    let mut current: Option<FrameHandle> = None;
    for (step, &i) in order.iter().enumerate() {
        let start = Instant::now();
        let frame = viewport
            .request(rig.request_for(&paths[i]), ResourcePriority::Interactive)
            .wait(T)
            .ok_or("decode timeout")?
            .result
            .map_err(|e| format!("{e:?}"))?;
        engine.show(&rig.renderer, 0, &frame, &o, false)?;
        let t = us(start.elapsed());
        if step < slices {
            forward.push(t);
        } else {
            back.push(t);
        }
        if check {
            let want = reference.bytes(&frame, &o)?;
            let got = engine.output(0, o.output)?;
            run.compare(&want, got, &frame, o.output, &mut tally);
        }
        // The previous frame is kept until the new one is ready.
        current = Some(frame);
    }
    drop(current);
    let m = rig.engine.metrics();
    let gpu = engine.gpu_stats().map_or(String::new(), |s| {
        format!(
            ",{},\"gpu_peak\":{}",
            counters(CacheStats::default(), s),
            s.gpu_peak
        )
    });
    let ram_peak = rig.manager.snapshot().metrics.peak_reserved.as_bytes();
    let final_gpu = engine.close()?;
    if check {
        run.write(&format!(
            "\"type\":\"verify\",\"scenario\":\"seri/512/100kesit\",\"path\":\"{}\",{}",
            path.name(),
            tally.json()
        ));
    } else {
        run.write(&format!(
            "\"type\":\"series\",\"scenario\":\"seri/512/100kesit\",\"path\":\"{}\",\"round\":{round},\"os_cache\":\"sicak\",\"index_us\":{index_time:.1},\"forward\":{},\"back\":{},\"physical_decodes\":{},\"cache_hits\":{},\"prefetch_submitted\":{},\"revalidations\":{},\"bytes_read\":{},\"ram_peak\":{ram_peak},\"final_gpu\":{final_gpu}{gpu}",
            path.name(),
            list(&forward),
            list(&back),
            m.physical_decodes - before.physical_decodes,
            m.cache_hits - before.cache_hits,
            m.prefetch_submitted - before.prefetch_submitted,
            m.revalidations - before.revalidations,
            m.bytes_read - before.bytes_read,
        ));
    }
    Ok(())
}
