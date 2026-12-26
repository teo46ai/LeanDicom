//! Decode engine comparison (release). Usage:
//!   cargo run -p lean-decode --release --example bench -- [a|b|c|all] [repeats]
//! Data sets: A = 100 × 512×512 16-bit, B = 500 × 512×512 16-bit (real files in a temporary folder,
//! deleted when the run ends), C = a navigation simulation over 2000 slices (planner only, NO disk
//! allocation).
//! Navigation runs at a controlled speed (a fixed wait per step); a zero-wait loop is not measured.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_decode::*;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};

#[path = "../../lean-dicom/tests/support/mod.rs"]
mod synth;

const ROWS: u16 = 512;
const COLS: u16 = 512;

struct Dataset {
    dir: PathBuf,
    reqs: Vec<FrameRequest>,
    /// The same files with a second series tag (the series change scenario).
    reqs_b: Vec<FrameRequest>,
    file_bytes: u64,
}

impl Dataset {
    fn create(n: usize, tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("lean-decode-bench-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut reqs = Vec::new();
        let mut reqs_b = Vec::new();
        let mut file_bytes = 0;
        for i in 0..n {
            let mut s = synth::Synth::ct();
            s.shape(ROWS, COLS, 16, 16, 0);
            s.ui(0x0008, 0x0018, &format!("1.2.826.0.1.3680043.10.999.9.{i}"));
            let px: Vec<u8> = (0..usize::from(ROWS) * usize::from(COLS))
                .flat_map(|k| {
                    ((k as u16).wrapping_mul(31).wrapping_add(i as u16 * 977)).to_le_bytes()
                })
                .collect();
            s.pixel_ow(px);
            let p = dir.join(format!("{i:04}.dcm"));
            std::fs::write(&p, s.build()).unwrap();
            let rev = SourceRevision::probe(&p).unwrap();
            file_bytes = rev.size;
            let key = FrameKey::new(Arc::<Path>::from(p.as_path()), 0, rev);
            reqs.push(FrameRequest::new(key.clone(), SeriesTag(1)));
            reqs_b.push(FrameRequest::new(key, SeriesTag(2)));
        }
        Self {
            dir,
            reqs,
            reqs_b,
            file_bytes,
        }
    }
}

impl Drop for Dataset {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    NoCache,
    CacheOnly,
    FixedPrefetch,
    Adaptive,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::NoCache => "1 no cache",
            Mode::CacheOnly => "2 cache",
            Mode::FixedPrefetch => "3 fixed prefetch",
            Mode::Adaptive => "4 adaptive",
        }
    }
}

/// The sequence of positions a viewer visits, and the step interval.
struct Path_ {
    name: &'static str,
    steps: Vec<usize>,
    step_ms: u64,
    /// From this step index on, the viewer changes the series (`switch_series`) and requests series
    /// B.
    switch_at: Option<usize>,
}

fn paths(n: usize) -> Vec<Path_> {
    let seq: Vec<usize> = (0..n.min(100)).collect();
    let rev: Vec<usize> = (0..n.min(100)).rev().collect();
    let mut rep = Vec::new();
    for _ in 0..3 {
        rep.extend(40..=60);
        rep.extend((40..60).rev());
    }
    let mut jump = Vec::new();
    for (a, b) in [(0usize, 100usize), (100, 250), (250, 400), (400, 10)] {
        let (a, b) = (a.min(n - 1), b.min(n - 1));
        jump.extend([a, b]);
        for k in 1..=4 {
            jump.push(if b >= a {
                (b + k).min(n - 1)
            } else {
                b.saturating_sub(k)
            });
        }
    }
    let mut fastrev: Vec<usize> = (20..60).collect();
    fastrev.extend((20..60).rev());
    vec![
        Path_ {
            name: "sequential",
            steps: seq,
            step_ms: 20,
            switch_at: None,
        },
        Path_ {
            name: "ters",
            steps: rev,
            step_ms: 20,
            switch_at: None,
        },
        Path_ {
            name: "40↔60 repeat",
            steps: rep,
            step_ms: 20,
            switch_at: None,
        },
        Path_ {
            name: "jump",
            steps: jump,
            step_ms: 60,
            switch_at: None,
        },
        Path_ {
            name: "fast return",
            steps: fastrev,
            step_ms: 5,
            switch_at: None,
        },
    ]
}

#[derive(Default, Clone)]
struct Run {
    first_ms: f64,
    lat_ms: Vec<f64>,
    hit_lat_ms: Vec<f64>,
    miss_lat_ms: Vec<f64>,
    hit_ratio: f64,
    physical: u64,
    useful_ratio: f64,
    prefetch_submitted: u64,
    bytes_read: u64,
    peak_reserved: u64,
    peak_cache: u64,
    final_reserved: u64,
    m: Option<DecodeMetrics>,
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn drive(e: &Engine, vp: &Viewport, ds: &Dataset, path: &Path_, mode: Mode, run: &mut Run) {
    let order = NavigationOrder::linear(ds.reqs.len());
    let switched = std::cell::Cell::new(false);
    let pick = |p: usize| {
        if switched.get() {
            ds.reqs_b.get(p).cloned()
        } else {
            ds.reqs.get(p).cloned()
        }
    };
    let resolve = |p: usize| pick(p);
    let t0 = Instant::now();
    for (i, &pos) in path.steps.iter().enumerate() {
        if path.switch_at == Some(i) {
            vp.switch_series();
            switched.set(true);
        }
        let tick = Instant::now();
        let started = t0 + Duration::from_millis(path.step_ms * i as u64);
        let _ = started;
        let t = vp.request(pick(pos).expect("konum"), ResourcePriority::Interactive);
        let o = t.wait(Duration::from_secs(30)).expect("timeout");
        let ms = o.latency.as_secs_f64() * 1e3;
        o.result.as_ref().expect("decode error");
        if i == 0 && run.first_ms == 0.0 {
            run.first_ms = ms;
        }
        run.lat_ms.push(ms);
        if o.from_cache {
            &mut run.hit_lat_ms
        } else {
            &mut run.miss_lat_ms
        }
        .push(ms);
        match mode {
            Mode::Adaptive => {
                vp.navigate(
                    NavigationSample {
                        position: pos,
                        at: t0.elapsed(),
                    },
                    &order,
                    &resolve,
                );
            }
            Mode::FixedPrefetch => {
                let dir: i64 = if i > 0 && path.steps[i - 1] > pos {
                    -1
                } else {
                    1
                };
                let next: Vec<_> = (1..=4)
                    .filter_map(|k| pick((pos as i64 + dir * k).max(0) as usize))
                    .collect();
                vp.prefetch(&next);
            }
            _ => {}
        }
        let s = e.snapshot();
        run.peak_cache = run.peak_cache.max(s.cache.cached_bytes);
        let spent = tick.elapsed();
        let step = Duration::from_millis(path.step_ms);
        if spent < step {
            std::thread::sleep(step - spent);
        }
    }
}

fn one(
    ds: &Dataset,
    path: &Path_,
    mode: Mode,
    cache_mib: u64,
    two_viewports: bool,
    strict: bool,
) -> Run {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::gib(2)));
    let cfg = DecodeConfig {
        cache: CacheConfig {
            max_bytes: if mode == Mode::NoCache {
                ByteCount::ZERO
            } else {
                ByteCount::new(cache_mib * 1048576)
            },
            ..Default::default()
        },
        revalidate_after: if strict { Some(Duration::ZERO) } else { None },
        workers: 2,
        ..Default::default()
    };
    let e = Engine::new(cfg, m.clone()).unwrap();
    let mut run = Run::default();
    if two_viewports {
        let vp2 = e.viewport(ViewportId(2));
        let p2 = Path_ {
            name: "",
            steps: path
                .steps
                .iter()
                .map(|s| (s + 150).min(ds.reqs.len() - 1))
                .collect(),
            step_ms: path.step_ms,
            switch_at: None,
        };
        let mut run2 = Run::default();
        let vp1 = e.viewport(ViewportId(1));
        std::thread::scope(|sc| {
            sc.spawn(|| drive(&e, &vp2, ds, &p2, mode, &mut run2));
            drive(&e, &vp1, ds, path, mode, &mut run);
        });
        run.lat_ms.extend(run2.lat_ms);
        run.hit_lat_ms.extend(run2.hit_lat_ms);
        run.miss_lat_ms.extend(run2.miss_lat_ms);
        run.peak_cache = run.peak_cache.max(run2.peak_cache);
    } else {
        let vp = e.viewport(ViewportId(1));
        drive(&e, &vp, ds, path, mode, &mut run);
    }
    // wait for unfinished prefetches to end: needed for the ratios
    let end = Instant::now() + Duration::from_secs(10);
    while e.snapshot().inflight > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(2));
    }
    let mt = e.metrics();
    run.hit_ratio = mt.hit_ratio();
    run.physical = mt.physical_decodes;
    run.useful_ratio = mt.useful_prefetch_ratio();
    run.prefetch_submitted = mt.prefetch_submitted;
    run.bytes_read = mt.bytes_read;
    run.m = Some(mt.clone());
    run.peak_reserved = m.snapshot().metrics.peak_reserved.as_bytes();
    e.shutdown();
    run.final_reserved = m.snapshot().reserved.as_bytes();
    run
}

fn median(v: &mut [f64]) -> f64 {
    pct(v, 0.5)
}

fn report(label: &str, path: &str, mode: Mode, cache: u64, runs: &mut [Run]) {
    let mut f = |g: &dyn Fn(&mut Run) -> f64| {
        let mut x: Vec<f64> = runs.iter_mut().map(g).collect();
        median(&mut x)
    };
    let first = f(&|r| r.first_ms);
    let p50 = f(&|r| pct(&mut r.lat_ms.clone(), 0.5));
    let p95 = f(&|r| pct(&mut r.lat_ms.clone(), 0.95));
    let p99 = f(&|r| pct(&mut r.lat_ms.clone(), 0.99));
    let hit = f(&|r| pct(&mut r.hit_lat_ms.clone(), 0.5));
    let miss = f(&|r| pct(&mut r.miss_lat_ms.clone(), 0.5));
    let hr = f(&|r| r.hit_ratio * 100.0);
    let ph = f(&|r| r.physical as f64);
    let sub = f(&|r| r.prefetch_submitted as f64);
    let useful = f(&|r| r.useful_ratio * 100.0);
    let br = f(&|r| r.bytes_read as f64 / 1048576.0);
    let pr = f(&|r| r.peak_reserved as f64 / 1048576.0);
    let pc = f(&|r| r.peak_cache as f64 / 1048576.0);
    let fr = f(&|r| r.final_reserved as f64);
    println!(
        "| {label} | {path} | {} | {} | {first:.2} | {p50:.3} | {p95:.2} | {p99:.2} | {hit:.3} | {miss:.2} | {hr:.0} | {ph:.0} | {sub:.0} | {useful:.0} | {br:.1} | {pr:.1} | {pc:.1} | {fr:.0} |",
        mode.name(),
        if mode == Mode::NoCache {
            "-".to_string()
        } else {
            cache.to_string()
        },
    );
}

fn header() {
    println!(
        "| set | scenario | configuration | cache MiB | first frame ms | p50 ms | p95 ms | p99 ms \
         | hit p50 ms | decode p50 ms | hit % | physical decodes | prefetch sent | useful % | \
         read MiB | peak res. MiB | peak cache MiB | final res. B |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
}

fn simulate_c() {
    // Navigation simulation over 2000 slices: planner only, no disk or decoding.
    println!("\n### Set C: planner simulation over 2000 slices (no disk)\n");
    println!("| scenario | steps | avg. targets | max. targets | motion classes |");
    println!("|---|---|---|---|---|");
    let order = NavigationOrder::linear(2000);
    let ctx = PrefetchContext {
        decode_latency: Some(Duration::from_millis(20)),
        ..PrefetchContext::unconstrained()
    };
    let scen: Vec<(&str, Vec<(usize, u64)>)> = vec![
        (
            "slow forward 5/s",
            (0..200).map(|i| (i, i as u64 * 200)).collect(),
        ),
        (
            "fast forward 60/s",
            (0..1500).map(|i| (i, i as u64 * 16)).collect(),
        ),
        (
            "jump 100→1500",
            vec![(100, 0), (101, 100), (1500, 200), (1501, 300)],
        ),
        (
            "back-and-forth oscillation",
            (0..400)
                .map(|i| {
                    (
                        if (i / 20) % 2 == 0 {
                            500 + i % 20
                        } else {
                            520 - i % 20
                        },
                        i as u64 * 50,
                    )
                })
                .collect(),
        ),
    ];
    for (name, steps) in scen {
        let mut p = PrefetchPlanner::new(PrefetchPolicy::default());
        let (mut sum, mut max) = (0usize, 0usize);
        let mut kinds = std::collections::BTreeMap::new();
        for (pos, ms) in &steps {
            let pl = p.observe(
                NavigationSample {
                    position: *pos,
                    at: Duration::from_millis(*ms),
                },
                &order,
                &ctx,
            );
            sum += pl.targets.len();
            max = max.max(pl.targets.len());
            *kinds.entry(format!("{:?}", pl.motion)).or_insert(0usize) += 1;
        }
        println!(
            "| {name} | {} | {:.1} | {max} | {kinds:?} |",
            steps.len(),
            sum as f64 / steps.len() as f64
        );
    }
}

// ------------------------------------------------------------------------------------ 05C.1
fn lat_ms(o: &DecodeOutcome) -> f64 {
    o.latency.as_secs_f64() * 1e3
}

fn stats3(v: &mut [f64]) -> (f64, f64, f64) {
    (pct(v, 0.5), pct(v, 0.95), pct(v, 0.99))
}

fn med3(rows: Vec<(f64, f64, f64)>) -> (f64, f64, f64) {
    let mut a: Vec<f64> = rows.iter().map(|r| r.0).collect();
    let mut b: Vec<f64> = rows.iter().map(|r| r.1).collect();
    let mut c: Vec<f64> = rows.iter().map(|r| r.2).collect();
    (median(&mut a), median(&mut b), median(&mut c))
}

fn engine_for(cache_mib: u64, strict: bool, hard: ByteCount) -> (Arc<ResourceManager>, Engine) {
    let m = ResourceManager::new(ResourceLimits::new(hard));
    let cfg = DecodeConfig {
        cache: CacheConfig {
            max_bytes: ByteCount::new(cache_mib * 1048576),
            ..Default::default()
        },
        revalidate_after: if strict { Some(Duration::ZERO) } else { None },
        workers: 2,
        ..Default::default()
    };
    let e = Engine::new(cfg, m.clone()).unwrap();
    (m, e)
}

/// Latency of five separate paths (ms). Each path takes 100 samples, `repeats` times; the median
/// p50/p95/p99.
fn latency_paths(ds: &Dataset, repeats: usize) {
    println!("\n### Latency paths (100 samples/repeat; median of {repeats} repeats)\n");
    println!("| path | p50 ms | p95 ms | p99 ms | note |");
    println!("|---|---|---|---|---|");
    let n = ds.reqs.len();
    type Q = (f64, f64, f64);
    let mut rows: Vec<(&str, Vec<Q>, String)> = vec![
        (
            "A strict verified cache hit (`request`)",
            vec![],
            String::new(),
        ),
        (
            "B unverified lookup without I/O (`lookup_unverified`)",
            vec![],
            String::new(),
        ),
        (
            "B' unverified ticket (`request_unverified`)",
            vec![],
            String::new(),
        ),
        ("C physical decode (no cache)", vec![], String::new()),
        (
            "D frame prepared by prefetch, strict request",
            vec![],
            String::new(),
        ),
        ("E request that needs memory reclaim", vec![], String::new()),
    ];
    let mut e_note = String::new();
    for _ in 0..repeats {
        // A, B, B'
        let (_m, e) = engine_for(64, true, ByteCount::gib(2));
        let vp = e.viewport(ViewportId(1));
        for r in &ds.reqs {
            drop(
                vp.request(r.clone(), ResourcePriority::Interactive)
                    .wait(Duration::from_secs(30))
                    .unwrap()
                    .result
                    .unwrap(),
            );
        }
        let before = e.metrics().revalidations;
        let mut a = Vec::new();
        for r in &ds.reqs {
            let o = vp
                .request(r.clone(), ResourcePriority::Interactive)
                .wait(Duration::from_secs(30))
                .unwrap();
            assert!(o.from_cache);
            a.push(lat_ms(&o));
        }
        assert!(
            e.metrics().revalidations - before >= n as u64,
            "every strict hit was verified"
        );
        rows[0].1.push(stats3(&mut a));
        let mut b = Vec::new();
        for r in &ds.reqs {
            let t = Instant::now();
            let h = vp.lookup_unverified(&r.key);
            b.push(t.elapsed().as_secs_f64() * 1e3);
            assert!(h.is_some());
        }
        rows[1].1.push(stats3(&mut b));
        let mut b2 = Vec::new();
        for r in &ds.reqs {
            let o = vp
                .request_unverified(r.clone(), ResourcePriority::Interactive)
                .wait(Duration::from_secs(30))
                .unwrap();
            assert!(o.from_cache);
            b2.push(lat_ms(&o));
        }
        rows[2].1.push(stats3(&mut b2));
        e.shutdown();
        // C
        let (_m, e) = engine_for(0, true, ByteCount::gib(2));
        let vp = e.viewport(ViewportId(1));
        let mut c = Vec::new();
        for r in &ds.reqs {
            c.push(lat_ms(
                &vp.request(r.clone(), ResourcePriority::Interactive)
                    .wait(Duration::from_secs(30))
                    .unwrap(),
            ));
        }
        rows[3].1.push(stats3(&mut c));
        e.shutdown();
        // D
        let (_m, e) = engine_for(64, true, ByteCount::gib(2));
        let vp = e.viewport(ViewportId(1));
        let mut d = Vec::new();
        for chunk in ds.reqs.chunks(4) {
            vp.prefetch(chunk);
            let end = Instant::now() + Duration::from_secs(10);
            while e.snapshot().inflight > 0 && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            for r in chunk {
                let o = vp
                    .request(r.clone(), ResourcePriority::Interactive)
                    .wait(Duration::from_secs(30))
                    .unwrap();
                assert!(o.from_cache);
                d.push(lat_ms(&o));
            }
        }
        rows[4].1.push(stats3(&mut d));
        e.shutdown();
        // E: the cache is full and the hard limit is pulled just above the cache; every new frame
        // needs a reclaim.
        let (m, e) = engine_for(64, true, ByteCount::gib(2));
        let vp = e.viewport(ViewportId(1));
        for r in &ds.reqs[..40] {
            drop(
                vp.request(r.clone(), ResourcePriority::Interactive)
                    .wait(Duration::from_secs(30))
                    .unwrap()
                    .result
                    .unwrap(),
            );
        }
        let used = m.snapshot().reserved.as_bytes();
        m.set_hard_limit(ByteCount::new(used + 400 * 1024));
        let mut ev = Vec::new();
        for r in &ds.reqs[40..60] {
            let o = vp
                .request(r.clone(), ResourcePriority::Interactive)
                .wait(Duration::from_secs(30))
                .unwrap();
            ev.push(lat_ms(&o));
            drop(o.result.expect("decode after reclaim"));
        }
        let mt = e.metrics();
        e_note = format!(
            "20 requests; reclaim attempts {}, reclaimed {:.1} MiB, evictions {}; zero \
             reservation after shutdown (verified)",
            mt.reclaim_attempts,
            mt.reclaimed_bytes as f64 / 1048576.0,
            mt.evictions
        );
        rows[5].1.push(stats3(&mut ev));
        e.shutdown();
        assert_eq!(
            m.snapshot().reserved.as_bytes(),
            0,
            "zero reservation after shutdown"
        );
    }
    for (name, v, note) in rows.into_iter() {
        let (a, b, c) = med3(v);
        let note = if name.starts_with('E') {
            e_note.clone()
        } else {
            note
        };
        println!("| {name} | {a:.4} | {b:.4} | {c:.4} | {note} |");
    }
}

fn report_d(cache: u64, path: &str, pf: &str, runs: &mut [Run]) {
    let mut f = |g: &dyn Fn(&Run) -> f64| {
        let mut x: Vec<f64> = runs.iter().map(g).collect();
        median(&mut x)
    };
    let mm = |r: &Run| r.m.clone().unwrap_or_default();
    let (p50, p95, p99) = (
        f(&|r| pct(&mut r.lat_ms.clone(), 0.5)),
        f(&|r| pct(&mut r.lat_ms.clone(), 0.95)),
        f(&|r| pct(&mut r.lat_ms.clone(), 0.99)),
    );
    type Pick<'a> = &'a mut dyn FnMut(&dyn Fn(&Run) -> f64) -> f64;
    let c = |g: &dyn Fn(&DecodeMetrics) -> u64, f: Pick<'_>| f(&|r| g(&mm(r)) as f64);
    let req = c(&|m| m.requests, &mut f);
    let hit = c(&|m| m.cache_hits, &mut f);
    let miss = c(&|m| m.cache_misses, &mut f);
    let val = c(&|m| m.revalidations, &mut f);
    let phys = c(&|m| m.physical_decodes, &mut f);
    let sub = c(&|m| m.prefetch_submitted, &mut f);
    let useful = c(&|m| m.prefetch_useful, &mut f);
    let wasted = c(&|m| m.prefetch_wasted, &mut f);
    let stale = c(&|m| m.stale_results_rejected, &mut f);
    let evi = c(&|m| m.evictions, &mut f);
    let ra = c(&|m| m.reclaim_attempts, &mut f);
    let rb = c(&|m| m.reclaimed_bytes, &mut f);
    let ratio = if hit + miss > 0.0 {
        hit / (hit + miss) * 100.0
    } else {
        0.0
    };
    let pr = f(&|r| r.peak_reserved as f64 / 1048576.0);
    let fr = f(&|r| r.final_reserved as f64);
    println!(
        "| {cache} | {path} | {pf} | {req:.0} | {hit:.0} | {miss:.0} | {ratio:.0} | {val:.0} | {phys:.0} | {sub:.0} | {useful:.0} | {wasted:.0} | {stale:.0} | {evi:.0} | {ra:.0} | {rb:.0} | {p50:.3} | {p95:.2} | {p99:.2} | {pr:.1} | {fr:.0} |"
    );
}

fn grid_d(ds: &Dataset, repeats: usize) {
    println!(
        "\n### Strict (default) grid: cache × navigation × prefetch ({repeats} repeats, median)\n"
    );
    println!(
        "| cache MiB | navigation | prefetch | requests | hits | misses | hit % | verifications | \
         physical decodes | prefetch sent | useful | wasted | stale | evictions | reclaim \
         attempts | reclaimed bytes | p50 ms | p95 ms | p99 ms | peak res. MiB | final res. B |"
    );
    println!(
        "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"
    );
    let ps = paths(ds.reqs.len());
    let mut series: Vec<usize> = (0..30).collect();
    series.extend(50..80);
    let switch = Path_ {
        name: "series change",
        steps: series,
        step_ms: 20,
        switch_at: Some(30),
    };
    // sequential, reverse, fast return, jump, series change
    let nav: Vec<&Path_> = vec![&ps[0], &ps[1], &ps[4], &ps[3], &switch];
    for cache in [16u64, 64] {
        for path in &nav {
            for (mode, name) in [
                (Mode::CacheOnly, "off"),
                (Mode::FixedPrefetch, "sabit"),
                (Mode::Adaptive, "uyarlanabilir"),
            ] {
                let mut runs: Vec<Run> = (0..repeats)
                    .map(|_| one(ds, path, mode, cache, false, true))
                    .collect();
                report_d(cache, path.name, name, &mut runs);
            }
        }
        for (mode, name) in [
            (Mode::CacheOnly, "off"),
            (Mode::FixedPrefetch, "sabit"),
            (Mode::Adaptive, "uyarlanabilir"),
        ] {
            let mut runs: Vec<Run> = (0..repeats)
                .map(|_| one(ds, &ps[0], mode, cache, true, true))
                .collect();
            report_d(cache, "two viewers", name, &mut runs);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let which = args.first().map_or("all", String::as_str);
    let repeats: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(3);
    println!(
        "repeats: {repeats} (median); the step interval depends on the scenario; the OS file \
         cache is WARM (the files were just written).\n"
    );
    if which == "a" || which == "all" {
        let ds = Dataset::create(100, "a");
        println!(
            "### Set A: 100 × {ROWS}×{COLS} 16-bit ({} KiB/file)\n",
            ds.file_bytes / 1024
        );
        header();
        for path in paths(100) {
            for (mode, sizes) in [
                (Mode::NoCache, vec![0u64]),
                (Mode::CacheOnly, vec![16, 64, 256]),
                (Mode::FixedPrefetch, vec![16, 64, 256]),
                (Mode::Adaptive, vec![16, 64, 256]),
            ] {
                for c in sizes {
                    let mut runs: Vec<Run> = (0..repeats)
                        .map(|_| one(&ds, &path, mode, c, false, false))
                        .collect();
                    report("A", path.name, mode, c, &mut runs);
                }
            }
        }
        // two viewers (shared cache + single-flight)
        let path = &paths(100)[0];
        for (mode, c) in [(Mode::CacheOnly, 64u64), (Mode::Adaptive, 64)] {
            let mut runs: Vec<Run> = (0..repeats)
                .map(|_| one(&ds, path, mode, c, true, false))
                .collect();
            report("A", "two viewers", mode, c, &mut runs);
        }
        // low memory: 16 MiB cache, a scan of 100 frames × 0.5 MiB
        let low = &paths(100)[0];
        let mut runs: Vec<Run> = (0..repeats)
            .map(|_| one(&ds, low, Mode::Adaptive, 4, false, false))
            .collect();
        report("A", "low memory (4 MiB)", Mode::Adaptive, 4, &mut runs);
    }
    if which == "b" || which == "all" {
        let ds = Dataset::create(500, "b");
        println!("\n### Set B (subset): 500 × {ROWS}×{COLS} 16-bit\n");
        header();
        let ps = paths(500);
        for path in [&ps[0], &ps[3]] {
            for (mode, c) in [
                (Mode::NoCache, 0u64),
                (Mode::CacheOnly, 64),
                (Mode::Adaptive, 64),
            ] {
                let mut runs: Vec<Run> = (0..repeats)
                    .map(|_| one(&ds, path, mode, c, false, false))
                    .collect();
                report("B", path.name, mode, c, &mut runs);
            }
        }
    }
    if which == "c" || which == "all" {
        simulate_c();
    }
    if which == "d" {
        let ds = Dataset::create(100, "d");
        println!(
            "Set D: 100 × {ROWS}×{COLS} 16-bit ({} KiB/file), strict default.\n",
            ds.file_bytes / 1024
        );
        latency_paths(&ds, repeats);
        grid_d(&ds, repeats);
    }
}
