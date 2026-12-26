//! Windows-oriented projection timings on synthetic data. Limit 1 is the serial
//! `Volume::project` path. Every pooled image is checked bit for bit against it.
//!
//! `bench_pool matrix|extra`, or `bench_pool single <limit> <seconds>` for
//! measuring CPU time and private memory from outside the process.
use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{
    Builder, Mapping, Slice, Volume,
    projection::{Depth, Mode, Settings, pool::ProjectionPool},
};
use std::{
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

const NX: usize = 512;
const NZ: usize = 96;
const LIMITS: [usize; 7] = [1, 2, 4, 6, 8, 12, 16];

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    size: u32,
    shear: f64,
    view: View,
    mode: Mode,
    depth: Depth,
}

#[derive(Clone, Copy)]
enum View {
    Axial,
    Coronal,
    Oblique,
}

fn case(name: &'static str, size: u32, shear: f64, view: View) -> Case {
    Case {
        name,
        size,
        shear,
        view,
        mode: Mode::Mip,
        depth: Depth::Millimeters(20.),
    }
}

fn volume(r: &Arc<ResourceManager>, shear: f64) -> Arc<Volume> {
    let planes: Vec<_> = (0..NZ)
        .map(|k| {
            let o = P::new(shear * k as f64, 0., k as f64);
            let (x, y) = (Vec3::new(1., 0., 0.), Vec3::new(0., 1., 0.));
            ImagePlane::new(o, x, y, S::new(1., 1.), NX as u32, NX as u32).unwrap()
        })
        .collect();
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    let mut seed = 1u32;
    for k in 0..NZ {
        let data: Vec<u16> = (0..NX * NX)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 20) as u16
            })
            .collect();
        b.push(k, &data, Mapping::IDENTITY, &|| false).unwrap()
    }
    Arc::new(b.finish().unwrap())
}

/// Output covering the same field of view at `size` pixels, moving with `step`.
fn plane(c: &Case, step: usize) -> ImagePlane {
    let n = c.size;
    let shift = (step % 5) as f64;
    let centre = P::new(255.5 + c.shear * 48., 255.5, 47.5);
    let (u, v, width, height) = match c.view {
        View::Axial => (Vec3::new(1., 0., 0.), Vec3::new(0., 1., 0.), 512., 512.),
        View::Coronal => (Vec3::new(1., 0., 0.), Vec3::new(0., 0., -1.), 512., 96.),
        View::Oblique => (Vec3::new(0.96, 0., 0.28), Vec3::new(0., 1., 0.), 512., 512.),
    };
    let spacing = S::new(height / f64::from(n), width / f64::from(n));
    let origin = centre
        + u * (-(width - spacing.column) * 0.5)
        + v * (-(height - spacing.row) * 0.5)
        + u.cross(v) * shift;
    ImagePlane::new(origin, u, v, spacing, n, n).unwrap()
}

fn settings(c: &Case) -> Settings {
    Settings {
        mode: c.mode,
        depth: c.depth,
        ..Default::default()
    }
}

fn run(
    pool: &mut ProjectionPool,
    v: &Arc<Volume>,
    c: &Case,
    step: usize,
    limit: usize,
    cancel: &Arc<AtomicBool>,
) -> Slice {
    let (p, s) = (plane(c, step), settings(c));
    if limit == 1 {
        v.project(p, s, &|| false).unwrap()
    } else {
        pool.project(v, p, s, cancel, limit).unwrap()
    }
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

fn quantile(values: &mut [f64], percent: usize) -> f64 {
    values.sort_by(f64::total_cmp);
    values[(values.len() * percent).div_ceil(100) - 1]
}

/// Three rounds, rotating the order of the limits between requests.
fn measure(pool: &mut ProjectionPool, v: &Arc<Volume>, c: &Case) {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut times: [Vec<f64>; LIMITS.len()] = Default::default();
    let mut workers = [0; LIMITS.len()];
    let mut finite = 0.;
    for round in 0..3 {
        for step in 0..14 {
            let mut reference: Option<Slice> = None;
            for j in 0..LIMITS.len() {
                let at = (j + step + round) % LIMITS.len();
                let start = Instant::now();
                let out = run(pool, v, c, step, LIMITS[at], &cancel);
                let t = ms(start);
                if step >= 2 {
                    times[at].push(t);
                }
                if LIMITS[at] > 1 {
                    workers[at] = pool.last_workers();
                }
                match &reference {
                    None => {
                        let n = out.values().iter().filter(|x| x.is_finite()).count();
                        finite = n as f64 / out.values().len() as f64;
                        reference = Some(out);
                    }
                    Some(r) => assert!(
                        r.values()
                            .iter()
                            .zip(out.values())
                            .all(|(a, b)| a.to_bits() == b.to_bits())
                    ),
                }
            }
        }
    }
    let depth = match c.depth {
        Depth::Full => "full".to_string(),
        Depth::Millimeters(x) => format!("{x}mm"),
    };
    for (at, t) in times.iter_mut().enumerate() {
        println!(
            "{},{},{},{:?},{depth},{finite:.3},{},{},{},{:.3},{:.3}",
            c.name,
            c.size,
            c.shear,
            c.mode,
            LIMITS[at],
            workers[at],
            t.len(),
            quantile(t, 50),
            quantile(t, 95)
        );
    }
}

fn matrix(r: &Arc<ResourceManager>) {
    println!("case,size,shear,mode,depth,finite,limit,workers,n,p50_ms,p95_ms");
    let mut pool = ProjectionPool::new(16).unwrap();
    for shear in [0., 0.17] {
        let v = volume(r, shear);
        let mut cases = Vec::new();
        for (name, view) in [
            ("axial", View::Axial),
            ("coronal", View::Coronal),
            ("oblique", View::Oblique),
        ] {
            for mode in [Mode::Mip, Mode::MinIp] {
                cases.push(Case {
                    mode,
                    ..case(name, 512, shear, view)
                });
            }
        }
        let (name, view) = if shear != 0. {
            for depth in [Depth::Millimeters(5.), Depth::Full] {
                cases.push(Case {
                    depth,
                    ..case("oblique", 512, shear, View::Oblique)
                });
            }
            ("oblique", View::Oblique)
        } else {
            ("axial", View::Axial)
        };
        for size in [256, 1024] {
            cases.push(case(name, size, shear, view));
        }
        for c in &cases {
            measure(&mut pool, &v, c);
        }
    }
}

/// Synthetic decode-like load: run expansion into a private buffer.
fn load(
    threads: usize,
    stop: &Arc<AtomicBool>,
    done: &Arc<AtomicU64>,
) -> Vec<thread::JoinHandle<()>> {
    (0..threads)
        .map(|_| {
            let (stop, done) = (stop.clone(), done.clone());
            thread::spawn(move || {
                let mut frame = vec![0u16; NX * NX];
                let mut seed = 1u32;
                while !stop.load(Relaxed) {
                    for run in frame.chunks_mut(37) {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        run.fill((seed >> 20) as u16);
                    }
                    black_box(&frame);
                    done.fetch_add(1, Relaxed);
                }
            })
        })
        .collect()
}

/// Small requests, cold start, shutdown, cancel latency and background load.
fn extra(r: &Arc<ResourceManager>) {
    let v = volume(r, 0.17);
    let cancel = Arc::new(AtomicBool::new(false));
    let base = case("oblique", 512, 0.17, View::Oblique);

    println!("small: size/depth,serial_p50,pool8_p50,workers");
    let mut pool = ProjectionPool::new(8).unwrap();
    for size in [24, 32, 48, 64, 96, 128, 192] {
        for (label, depth) in [("1mm", 1.), ("20mm", 20.)] {
            let c = Case {
                size,
                depth: Depth::Millimeters(depth),
                ..base
            };
            let mut t = [Vec::new(), Vec::new()];
            let mut used = 0;
            for step in 0..60 {
                for (i, limit) in [1, 8].into_iter().enumerate() {
                    let start = Instant::now();
                    black_box(run(&mut pool, &v, &c, step, limit, &cancel));
                    t[i].push(ms(start));
                    if limit == 8 {
                        used = pool.last_workers();
                    }
                }
            }
            println!(
                "{size}/{label},{:.4},{:.4},{used}",
                quantile(&mut t[0], 50),
                quantile(&mut t[1], 50)
            );
        }
    }
    drop(pool);

    let (mut create, mut first, mut second, mut close) = (vec![], vec![], vec![], vec![]);
    for _ in 0..30 {
        let start = Instant::now();
        let mut pool = ProjectionPool::new(8).unwrap();
        create.push(ms(start));
        for times in [&mut first, &mut second] {
            let start = Instant::now();
            black_box(run(&mut pool, &v, &base, 0, 8, &cancel));
            times.push(ms(start));
        }
        let start = Instant::now();
        drop(pool);
        close.push(ms(start));
    }
    for (name, t) in [
        ("create8", &mut create),
        ("first", &mut first),
        ("second", &mut second),
        ("shutdown", &mut close),
    ] {
        println!(
            "cold {name} p50 {:.3} p95 {:.3}",
            quantile(t, 50),
            quantile(t, 95)
        );
    }

    let mut pool = ProjectionPool::new(8).unwrap();
    let full = Case {
        size: 1024,
        depth: Depth::Full,
        ..base
    };
    for limit in [1, 8] {
        let mut latency = Vec::new();
        for i in 0..40u64 {
            let flag = Arc::new(AtomicBool::new(false));
            let set = {
                let flag = flag.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(3 + i % 11));
                    let at = Instant::now();
                    flag.store(true, Relaxed);
                    at
                })
            };
            let (p, s) = (plane(&full, 0), settings(&full));
            let finished = if limit == 1 {
                v.project(p, s, &|| flag.load(Relaxed)).is_ok()
            } else {
                pool.project(&v, p, s, &flag, limit).is_ok()
            };
            let back = Instant::now();
            let at = set.join().unwrap();
            assert!(!finished, "request finished before cancellation");
            latency.push(back.saturating_duration_since(at).as_secs_f64() * 1000.);
        }
        println!(
            "cancel limit={limit} p50 {:.3} p95 {:.3} max {:.3}",
            quantile(&mut latency, 50),
            quantile(&mut latency, 95),
            quantile(&mut latency, 100)
        );
    }

    drop(pool);
    let mut pool = ProjectionPool::new(16).unwrap();
    println!("load: decoders,limit,projection_p50,p95,decoded_frames_per_s");
    for decoders in [0, 4, 8] {
        for limit in [0, 1, 4, 8, 12, 14, 16] {
            if limit == 0 && decoders == 0 {
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let done = Arc::new(AtomicU64::new(0));
            let threads = load(decoders, &stop, &done);
            thread::sleep(Duration::from_millis(100));
            let (from, clock) = (done.load(Relaxed), Instant::now());
            let mut t = Vec::new();
            let mut step = 0;
            while clock.elapsed() < Duration::from_secs(2) {
                if limit == 0 {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let start = Instant::now();
                black_box(run(&mut pool, &v, &base, step, limit, &cancel));
                t.push(ms(start));
                step += 1;
            }
            let rate = (done.load(Relaxed) - from) as f64 / clock.elapsed().as_secs_f64();
            stop.store(true, Relaxed);
            threads.into_iter().for_each(|t| t.join().unwrap());
            let (a, b) = if t.is_empty() {
                (0., 0.)
            } else {
                (quantile(&mut t, 50), quantile(&mut t, 95))
            };
            println!("{decoders},{limit},{a:.3},{b:.3},{rate:.0}");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    match args.first().map(String::as_str) {
        Some("extra") => extra(&r),
        Some("single") => {
            let limit: usize = args[1].parse().unwrap();
            let seconds: u64 = args[2].parse().unwrap();
            let v = volume(&r, 0.17);
            let c = case("oblique", 512, 0.17, View::Oblique);
            let mut pool = (limit > 1).then(|| ProjectionPool::new(limit).unwrap());
            let cancel = Arc::new(AtomicBool::new(false));
            let clock = Instant::now();
            let mut n = 0;
            while clock.elapsed() < Duration::from_secs(seconds) {
                let (p, s) = (plane(&c, n), settings(&c));
                black_box(match &mut pool {
                    Some(pool) => pool.project(&v, p, s, &cancel, limit).unwrap(),
                    None => v.project(p, s, &|| false).unwrap(),
                });
                n += 1;
            }
            println!(
                "limit={limit} projections={n} managed_peak_bytes={}",
                r.snapshot().metrics.peak_reserved.as_bytes()
            );
        }
        _ => matrix(&r),
    }
    assert!(r.snapshot().reserved.is_zero());
}
