//! Measurement tool (development only; synthetic data, not part of the product package).
//!
//! Usage:
//!   bench_series gen  <dir> <ROWSxCOLSxN> <native|rle|jpegll> [seed]
//!   bench_series run  <dir> [--workers W] [--window K] [--series-out file] [--no-verify]
//!                     [--fg <dir2> --fg-interval-ms M] [--cancel-at-pct P]
//!
//! `run` is for a single volume: scan, eligibility, setup breakdown, first MPR/MIP/MinIP, second
//! request, release, private memory and working-set peak. With `--fg`, the foreground 2B decode
//! latency (Critical priority, separate engine) is measured idle / during setup / after setup. The
//! memory sample vector is bounded (`MAX_POINTS`) so that the measurement tool does not produce its
//! own growth.
#![allow(clippy::type_complexity)]

#[path = "../../lean-dicom/tests/support/mod.rs"]
mod synth;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lean_decode::{
    DecodeConfig, Engine, FrameKey, FrameRequest, SeriesTag, SourceRevision, ViewportId,
};
use lean_geometry::{ImagePlane, PixelSpacing, Vec3, VolumeGeometry, VoxelCoord};
use lean_index::{IndexEngine, ScanOptions, ScanRequest};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};
use lean_series_volume::{BuildOptions, Phase, ProviderConfig, VolumeProvider, assess, candidates};
use lean_volume::{
    Axis, Filter,
    projection::{Depth, Mode, Settings},
};
use synth::Synth;

const BASE: &str = "1.2.826.0.1.3680043.10.997";
const MAX_POINTS: usize = 4000;

fn hash(x: u32, y: u32, z: u32) -> u32 {
    (x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663) ^ z.wrapping_mul(83492791))
        .wrapping_mul(2654435761)
        >> 8
}

fn file(rows: u16, cols: u16, k: u32, fmt: &str, series: u32) -> Vec<u8> {
    let mut s = Synth::ct();
    s.shape(rows, cols, 16, 12, 1);
    s.ui(0x0020, 0x000D, &format!("{BASE}.{series}"))
        .ui(0x0020, 0x000E, &format!("{BASE}.{series}.1"))
        .ui(0x0020, 0x0052, &format!("{BASE}.{series}.F"))
        .ui(0x0008, 0x0018, &format!("{BASE}.{series}.1.{k}"))
        .ds(
            0x0020,
            0x0032,
            &format!("-100.5\\20.25\\{}", f64::from(k) * 1.0),
        )
        .ds(0x0020, 0x0037, "1\\0\\0\\0\\1\\0")
        .is(0x0020, 0x0013, &(k + 1).to_string())
        .ds(0x0028, 0x0030, "0.7\\0.7")
        .ds(0x0028, 0x1052, "-1024")
        .ds(0x0028, 0x1053, "1")
        .cs(0x0028, 0x0004, "MONOCHROME2")
        .ss(0x0028, 0x0120, -2048);
    let mut bytes = Vec::with_capacity(usize::from(rows) * usize::from(cols) * 2);
    for y in 0..u32::from(rows) {
        for x in 0..u32::from(cols) {
            // Soft gradient + small noise: a realistic compression ratio for lossless encoders.
            let v = ((x * 3 + y * 2 + k * 5) % 900) as i32 + (hash(x, y, k) & 15) as i32 - 800;
            bytes.extend_from_slice(&(v as i16 as u16 & 0x0FFF).to_le_bytes());
        }
    }
    s.pixel_ow(bytes);
    match fmt {
        "rle" => {
            s.rle(false);
        }
        "jpegll" => {
            s.jpeg_lossless_native(false);
        }
        _ => {}
    }
    s.build()
}

fn generate(dir: &Path, rows: u16, cols: u16, n: u32, fmt: &str, series: u32) {
    std::fs::create_dir_all(dir).expect("mkdir");
    let threads = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    std::thread::scope(|sc| {
        for t in 0..threads as u32 {
            sc.spawn(move || {
                let mut k = t;
                while k < n {
                    let bytes = file(rows, cols, k, fmt, series);
                    std::fs::write(dir.join(format!("{k:05}.dcm")), bytes).expect("write");
                    k += threads as u32;
                }
            });
        }
    });
}

struct Mem {
    peak_private: AtomicU64,
    peak_ws: AtomicU64,
    stop: AtomicBool,
    points: Mutex<Vec<(f64, u64, u64)>>,
}

fn sampler(m: Arc<Mem>, t0: Instant) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut n = 0u64;
        while !m.stop.load(Ordering::Acquire) {
            if let Ok(p) = lean_platform_windows::query_process() {
                m.peak_private.fetch_max(p.private_bytes, Ordering::Relaxed);
                m.peak_ws.fetch_max(p.working_set, Ordering::Relaxed);
                if n.is_multiple_of(10) {
                    let mut pts = m.points.lock().unwrap();
                    if pts.len() < MAX_POINTS {
                        pts.push((t0.elapsed().as_secs_f64(), p.private_bytes, p.working_set));
                    }
                }
            }
            n += 1;
            std::thread::sleep(Duration::from_millis(10));
        }
    })
}

fn mib(b: u64) -> f64 {
    b as f64 / 1_048_576.0
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn pct(v: &mut [u32], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_unstable();
    f64::from(v[((v.len() - 1) as f64 * q) as usize]) / 1000.0
}

fn proc_info() -> String {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "$p=Get-Process -Id {}; \"threads=$($p.Threads.Count) handles=$($p.HandleCount)\"",
                std::process::id()
            ),
        ])
        .output();
    out.map_or_else(
        |_| "threads=? handles=?".into(),
        |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
    )
}

fn plane(g: &VolumeGeometry, axis: Axis, first: u32, last: u32) -> (ImagePlane, f64) {
    let m = f64::from(first + last) * 0.5;
    let top = (g.nz() - 1) as f64;
    let n = g.normal();
    let neg = Vec3::new(-n.x, -n.y, -n.z);
    let (o, u, v, sp, rows, cols, step) = match axis {
        Axis::Axial => (
            g.voxel_to_patient(VoxelCoord::new(0., 0., m)),
            g.x_direction(),
            g.y_direction(),
            (g.row_spacing(), g.column_spacing()),
            g.ny(),
            g.nx(),
            g.normal_spacing(),
        ),
        Axis::Coronal => (
            g.voxel_to_patient(VoxelCoord::new(0., m, top)),
            g.x_direction(),
            neg,
            (g.normal_spacing(), g.column_spacing()),
            g.nz() as u32,
            g.nx(),
            g.row_spacing(),
        ),
        Axis::Sagittal => (
            g.voxel_to_patient(VoxelCoord::new(m, 0., top)),
            g.y_direction(),
            neg,
            (g.normal_spacing(), g.row_spacing()),
            g.nz() as u32,
            g.ny(),
            g.column_spacing(),
        ),
    };
    let p = ImagePlane::new(
        o,
        u,
        v,
        PixelSpacing {
            row: sp.0,
            column: sp.1,
        },
        rows,
        cols,
    )
    .unwrap();
    (p, (f64::from(last - first) + 0.5) * step)
}

fn scan(dir: &Path) -> lean_index::StudyIndex {
    let e = IndexEngine::new(ScanOptions {
        workers: 0,
        ..Default::default()
    })
    .expect("indeks");
    e.scan(ScanRequest::directory(dir, true))
        .expect("tarama")
        .index
}

/// Foreground 2B decode loop: Critical priority, separate engine (default 64 MiB cache), shared
/// manager.
struct Foreground {
    engine: Arc<Engine>,
    stop: Arc<AtomicBool>,
    phase: Arc<AtomicU64>,
    samples: Arc<Mutex<[Vec<u32>; 3]>>,
    errors: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

fn foreground(m: &Arc<ResourceManager>, dir: &Path, interval_ms: u64) -> Foreground {
    let index = scan(dir);
    let cand = index.candidates().next().expect("aday").clone();
    let reqs: Vec<FrameRequest> = cand
        .instances
        .iter()
        .map(|i| {
            let src = index.source(i.source).unwrap();
            FrameRequest::new(
                FrameKey::new(
                    Arc::<Path>::from(src.path.as_path()),
                    0,
                    SourceRevision::probe(&src.path).unwrap(),
                ),
                SeriesTag(7),
            )
        })
        .collect();
    let engine = Arc::new(Engine::new(DecodeConfig::default(), m.clone()).expect("2B engine"));
    let engine2 = engine.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let phase = Arc::new(AtomicU64::new(0));
    let samples: Arc<Mutex<[Vec<u32>; 3]>> = Arc::default();
    let errors = Arc::new(AtomicU64::new(0));
    let (s2, p2, sm2, e2) = (stop.clone(), phase.clone(), samples.clone(), errors.clone());
    let handle = std::thread::spawn(move || {
        let vp = engine2.viewport(ViewportId(5));
        let mut i = 0usize;
        while !s2.load(Ordering::Acquire) {
            let t = Instant::now();
            let r = vp.request(reqs[i % reqs.len()].clone(), ResourcePriority::Critical);
            let ok = r
                .wait(Duration::from_secs(30))
                .is_some_and(|o| o.result.is_ok());
            let us = t.elapsed().as_micros().min(u128::from(u32::MAX)) as u32;
            if !ok {
                e2.fetch_add(1, Ordering::Relaxed);
            }
            if ok {
                let ph = p2.load(Ordering::Acquire).min(2) as usize;
                let mut g = sm2.lock().unwrap();
                if g[ph].len() < 200_000 {
                    g[ph].push(us);
                }
            }
            i += 1;
            if interval_ms > 0 {
                std::thread::sleep(Duration::from_millis(interval_ms));
            }
        }
        drop(vp);
        engine2.shutdown();
    });
    Foreground {
        engine,
        stop,
        phase,
        samples,
        errors,
        handle: Some(handle),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("usage: bench_series gen|run <dir> ...");
        std::process::exit(2);
    }
    let dir = PathBuf::from(&a[2]);
    let flag = |name: &str| {
        a.iter()
            .position(|x| x == name)
            .and_then(|i| a.get(i + 1))
            .cloned()
    };
    if a[1] == "gen" {
        let d: Vec<u32> = a[3].split('x').map(|v| v.parse().unwrap()).collect();
        let seed: u32 = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(1);
        let t = Instant::now();
        generate(
            &dir,
            d[0] as u16,
            d[1] as u16,
            d[2],
            a.get(4).map_or("native", |s| s.as_str()),
            seed,
        );
        println!(
            "gen {} {} file {:.1} s",
            a[3],
            d[2],
            t.elapsed().as_secs_f64()
        );
        return;
    }
    let workers: usize = flag("--workers").and_then(|v| v.parse().ok()).unwrap_or(0);
    let window: usize = flag("--window").and_then(|v| v.parse().ok()).unwrap_or(0);
    let cancel_pct: Option<usize> = flag("--cancel-at-pct").and_then(|v| v.parse().ok());
    let interval: u64 = flag("--fg-interval-ms")
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let verify = !a.iter().any(|x| x == "--no-verify");
    let limit_mib: u32 = flag("--limit-mib")
        .and_then(|v| v.parse().ok())
        .unwrap_or(8192);
    let repeat: usize = flag("--repeat").and_then(|v| v.parse().ok()).unwrap_or(1);
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(limit_mib)));
    let t0 = Instant::now();
    let mem = Arc::new(Mem {
        peak_private: AtomicU64::new(0),
        peak_ws: AtomicU64::new(0),
        stop: AtomicBool::new(false),
        points: Mutex::new(Vec::new()),
    });
    let sampler_h = sampler(mem.clone(), t0);
    let p0 = lean_platform_windows::query_process().unwrap();
    println!(
        "# start private={:.1}MiB ws={:.1}MiB {}",
        mib(p0.private_bytes),
        mib(p0.working_set),
        proc_info()
    );

    let fg = flag("--fg").map(|d| foreground(&manager, Path::new(&d), interval));
    if fg.is_some() {
        std::thread::sleep(Duration::from_secs(3)); // idle foreground
    }
    let t = Instant::now();
    let index = scan(&dir);
    let scan_ms = ms(t.elapsed());
    let key = candidates(&index).into_iter().next().expect("aday");
    let t = Instant::now();
    let plan = assess(&index, &key).expect("uygunluk");
    let assess_ms = ms(t.elapsed());
    let n = plan.slice_count();
    println!(
        "# {}x{}x{} volume={:.1}MiB scan={scan_ms:.1}ms eligibility={assess_ms:.3}ms",
        plan.columns,
        plan.rows,
        n,
        mib(plan.volume_bytes.as_bytes())
    );
    let reclaim: Option<lean_series_volume::ReclaimFn> =
        match (&fg, a.iter().any(|x| x == "--no-reclaim")) {
            (Some(f), false) => {
                let e = f.engine.clone();
                Some(Arc::new(move |need| e.reclaim_bytes(need)))
            }
            _ => None,
        };
    let cfg = ProviderConfig {
        build: BuildOptions {
            workers,
            window,
            reclaim,
            ..Default::default()
        },
        verify_cache_hits: verify,
        ..Default::default()
    };
    let provider = VolumeProvider::new(manager.clone(), cfg);
    if let Some(f) = &fg {
        f.phase.store(1, Ordering::Release);
    }
    // Extra repeats: extend the setup phase for foreground measurement (each round releases the
    // volume).
    for _ in 1..repeat {
        let v = provider
            .request(&index, &key, None, None)
            .unwrap()
            .wait(Duration::from_secs(900))
            .unwrap();
        match v {
            Ok(_) => {}
            Err(e) => println!("repeat build error: {e}"),
        }
        provider.release(&key);
    }
    let first_dec: Arc<Mutex<Option<Instant>>> = Arc::default();
    let fd = first_dec.clone();
    let t_req = Instant::now();
    let ticket = provider
        .request(
            &index,
            &key,
            Some(Arc::new(move |p| {
                if p.phase == Phase::Decoding {
                    fd.lock().unwrap().get_or_insert_with(Instant::now);
                }
            })),
            None,
        )
        .expect("istek");
    if let Some(pc) = cancel_pct {
        while ticket.progress().done * 100 < n * pc && ticket.try_take().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let t_c = Instant::now();
        ticket.cancel();
        let t_ticket = t_c.elapsed();
        while manager.snapshot().reserved.as_bytes() > 4 << 20 {
            std::thread::sleep(Duration::from_millis(1));
        }
        println!(
            "cancel pct={pc} done_at_cancel>={} ticket_ms={:.3} reserved_released_ms={:.1} stats={:?}",
            n * pc / 100,
            ms(t_ticket),
            ms(t_c.elapsed()),
            provider.stats()
        );
    } else {
        let v = match ticket.wait(Duration::from_secs(900)).expect("timeout") {
            Ok(v) => v,
            Err(e) => {
                println!("build error: {e}");
                if let Some(f) = &fg {
                    f.phase.store(2, Ordering::Release);
                }
                finish(
                    fg,
                    &provider,
                    &mem,
                    sampler_h,
                    &manager,
                    flag("--series-out"),
                );
                return;
            }
        };
        let build_ms = ms(t_req.elapsed());
        let st = provider.last_build().unwrap();
        println!(
            "build total_ms={build_ms:.1} alloc_ms={:.1} wait_decode_ms={:.1} place_ms={:.1} finish_ms={:.1} workers={} window={} slices={}",
            ms(st.allocate),
            ms(st.wait_decode),
            ms(st.place),
            ms(st.finish),
            st.workers,
            st.window,
            st.slices
        );
        let _ = first_dec;
        if let Some(f) = &fg {
            f.phase.store(2, Ordering::Release);
        }
        let g = v.geometry();
        let mid = (n / 2) as u32;
        let (cp, _) = plane(g, Axis::Coronal, g.ny() / 2, g.ny() / 2);
        for round in 0..2 {
            let t = Instant::now();
            if let Err(e) = v.reslice(cp, Filter::Nearest, &|| false) {
                println!("first_use round={round} MPR error: {e:?}");
            }
            let t_mpr = ms(t.elapsed());
            let (ap, depth) = plane(
                g,
                Axis::Axial,
                mid.saturating_sub(10),
                (mid + 10).min(n as u32 - 1),
            );
            let mut times = [0.0f64; 2];
            for (i, mode) in [Mode::Mip, Mode::MinIp].into_iter().enumerate() {
                let st = Settings {
                    mode,
                    depth: Depth::Millimeters(depth),
                    step: 1.,
                    filter: Filter::Nearest,
                };
                let t = Instant::now();
                if let Err(e) = v.project(ap, st, &|| false) {
                    println!("first_use round={round} {mode:?} error: {e:?}");
                }
                times[i] = ms(t.elapsed());
            }
            println!(
                "first_use round={round} mpr_ms={t_mpr:.2} mip_ms={:.2} minip_ms={:.2}",
                times[0], times[1]
            );
        }
        let p1 = lean_platform_windows::query_process().unwrap();
        let snap = manager.snapshot();
        println!(
            "after_build private={:.1}MiB ws={:.1}MiB mgr_reserved={:.1}MiB peak_private={:.1}MiB peak_ws={:.1}MiB {}",
            mib(p1.private_bytes),
            mib(p1.working_set),
            mib(snap.reserved.as_bytes()),
            mib(mem.peak_private.load(Ordering::Relaxed)),
            mib(mem.peak_ws.load(Ordering::Relaxed)),
            proc_info()
        );
        let t = Instant::now();
        let v2 = provider
            .request(&index, &key, None, None)
            .unwrap()
            .wait(Duration::from_secs(60))
            .unwrap()
            .unwrap();
        println!(
            "second_request ms={:.2} same_arc={} verify={verify} stats={:?}",
            ms(t.elapsed()),
            Arc::ptr_eq(&v, &v2),
            provider.stats()
        );
        drop(v2);
        let t = Instant::now();
        provider.release(&key);
        drop(v);
        let released = ms(t.elapsed());
        let snap = manager.snapshot();
        println!(
            "release ms={released:.1} mgr_reserved_after={:.1}MiB active_builds={}",
            mib(snap.reserved.as_bytes()),
            provider.active_builds()
        );
    }
    finish(
        fg,
        &provider,
        &mem,
        sampler_h,
        &manager,
        flag("--series-out"),
    );
}

fn finish(
    fg: Option<Foreground>,
    provider: &VolumeProvider,
    mem: &Arc<Mem>,
    sampler_h: std::thread::JoinHandle<()>,
    manager: &Arc<ResourceManager>,
    series_out: Option<String>,
) {
    if let Some(mut f) = fg {
        std::thread::sleep(Duration::from_secs(3)); // idle after setup
        f.stop.store(true, Ordering::Release);
        if let Some(h) = f.handle.take() {
            let _ = h.join();
        }
        println!("fg errors={}", f.errors.load(Ordering::Relaxed));
        let mut s = f.samples.lock().unwrap();
        for (i, name) in ["idle_before", "during_build", "idle_after"]
            .iter()
            .enumerate()
        {
            let v = &mut s[i];
            let nn = v.len();
            println!(
                "fg phase={name} n={nn} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3}",
                pct(v, 0.50),
                pct(v, 0.95),
                pct(v, 0.99),
                pct(v, 1.0)
            );
        }
    }
    provider.shutdown();
    mem.stop.store(true, Ordering::Release);
    let _ = sampler_h.join();
    let p2 = lean_platform_windows::query_process().unwrap();
    println!(
        "end private={:.1}MiB ws={:.1}MiB mgr_reserved={:.1}MiB {}",
        mib(p2.private_bytes),
        mib(p2.working_set),
        mib(manager.snapshot().reserved.as_bytes()),
        proc_info()
    );
    if let Some(path) = series_out {
        let pts = mem.points.lock().unwrap();
        let mut out = String::from("t_s\tprivate_mib\tworking_set_mib\n");
        for (t, p, w) in pts.iter() {
            out.push_str(&format!("{t:.2}\t{:.1}\t{:.1}\n", mib(*p), mib(*w)));
        }
        std::fs::write(path, out).expect("write series");
    }
}
