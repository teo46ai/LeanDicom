//! 09E.2 large-volume and stall-audit benchmark (direct `Session`, no service).
//! `bench_window <cpu|dx12|vulkan> <WxHxD> <thickness> <scenario>... [--policy auto|window|resident] [--slots N] [--n N]`
//! Scenarios: cold, forward, backward, jump, thick, toggle, full, audit.
//! `audit` repeats one fixed request `n` times and prints every sample slower than 10 ms with its phases, plus
//! a summary; extra load for the audit is chosen with `--load none|cpupool|decode|newvol|release`
//! (`decode` is a synthetic CPU busy loop, not a codec). Synthetic data only. Times are wall clock ms.
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, connect,
    slab::{Policy, Request, Session, Timing},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::projection::Mode;
use lean_volume::{Axis, Builder, Mapping, Volume, centered};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn volume(r: &Arc<ResourceManager>, d: (u32, u32, u32)) -> Arc<Volume> {
    let planes: Vec<_> = (0..d.2)
        .map(|k| {
            centered(
                Axis::Axial,
                PatientPoint::new(0., 0., f64::from(k)),
                PixelSpacing::new(1., 1.),
                d.1,
                d.0,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    let m = Mapping {
        signed: true,
        slope: 1.,
        intercept: -1024.,
        padding: Some((-3000, -2900)),
    };
    for z in 0..d.2 {
        let a: Vec<i32> = (0..d.0 * d.1)
            .map(|i| ((i.wrapping_mul(2654435761) ^ z.wrapping_mul(40503)) % 2400) as i32 - 800)
            .collect();
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn pct(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s[((s.len() - 1) as f64 * p).round() as usize]
}
fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}
fn mem() -> (f64, f64) {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "$p=Get-Process -Id {}; [string]($p.WorkingSet64/1MB) + ' ' + [string]($p.PrivateMemorySize64/1MB)",
                std::process::id()
            ),
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let mut it = out
        .split_whitespace()
        .map(|x| x.replace(',', ".").parse().unwrap_or(f64::NAN));
    (it.next().unwrap_or(f64::NAN), it.next().unwrap_or(f64::NAN))
}
struct Sample {
    total: f64,
    t: Timing,
    wall: Instant,
}
fn summary(label: &str, v: &[Sample]) {
    let t: Vec<f64> = v.iter().map(|s| s.total).collect();
    let n = |x: f64| t.iter().filter(|&&y| y > x).count();
    let up: u64 = v.iter().map(|s| s.t.uploaded_bytes).sum();
    let sl: u64 = v.iter().map(|s| u64::from(s.t.uploaded_slices)).sum();
    let re: u64 = v.iter().map(|s| u64::from(s.t.reused_slices)).sum();
    println!(
        "{label}\tn={}\tp50={:.2}\tp95={:.2}\tp99={:.2}\tmax={:.2}\t>10={}\t>16.67={}\t>33.33={}\t>50={}\t>100={}\t>500={}\tbytes/move={}\tslices/move={:.2}\treused/move={:.2}\tupload_ms/move={:.3}\tsubmit_ms/move={:.3}\twait_ms/move={:.3}",
        t.len(),
        pct(&t, 0.5),
        pct(&t, 0.95),
        pct(&t, 0.99),
        pct(&t, 1.0),
        n(10.),
        n(16.67),
        n(33.33),
        n(50.),
        n(100.),
        n(500.),
        up / t.len().max(1) as u64,
        sl as f64 / t.len().max(1) as f64,
        re as f64 / t.len().max(1) as f64,
        v.iter().map(|s| ms(s.t.upload)).sum::<f64>() / t.len().max(1) as f64,
        v.iter().map(|s| ms(s.t.submit)).sum::<f64>() / t.len().max(1) as f64,
        v.iter().map(|s| ms(s.t.wait)).sum::<f64>() / t.len().max(1) as f64
    );
}
fn phases(t: &Timing) -> String {
    format!(
        "prep={:.3} alloc={:.3} upload={:.3} encode={:.3} submit={:.3} register={:.3} wait={:.3} convert={:.3} polls={} maxpoll={:.3} chunks={} up_slices={} strat={:?}",
        ms(t.prepare),
        ms(t.alloc),
        ms(t.upload),
        ms(t.encode),
        ms(t.submit),
        ms(t.register),
        ms(t.wait),
        ms(t.convert),
        t.polls,
        ms(t.max_poll),
        t.chunks,
        t.uploaded_slices,
        t.strategy
    )
}
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let backend = a.first().map(String::as_str).unwrap_or("cpu").to_string();
    let dims: Vec<u32> = a[1].split('x').map(|x| x.parse().unwrap()).collect();
    let d = (dims[0], dims[1], dims[2]);
    let thick: u32 = a[2].parse().unwrap();
    let flag = |k: &str| a.iter().position(|x| x == k).map(|i| a[i + 1].clone());
    let n: usize = flag("--n").map_or(200, |x| x.parse().unwrap());
    let policy = match flag("--policy").as_deref() {
        Some("window") => Policy::Window {
            slots: flag("--slots").map(|x| x.parse().unwrap()),
        },
        Some("resident") => Policy::Resident,
        _ => Policy::Auto,
    };
    let load = flag("--load").unwrap_or_else(|| "none".into());
    let scenarios: Vec<&String> = a[3..].iter().take_while(|x| !x.starts_with("--")).collect();
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(24 * 1024)));
    let built = Instant::now();
    let v = volume(&r, d);
    println!(
        "# {backend} {}x{}x{} thick={thick} built in {:.1}s",
        d.0,
        d.1,
        d.2,
        built.elapsed().as_secs_f64()
    );
    let mode_of = |i: usize| {
        if i.is_multiple_of(2) {
            Mode::Mip
        } else {
            Mode::MinIp
        }
    };
    let rq = |f: u32, t: u32, m: Mode| Request {
        axis: Axis::Axial,
        first: f,
        last: (f + t - 1).min(d.2 - 1),
        mode: m,
    };
    let max_first = d.2.saturating_sub(thick);
    if backend == "cpu" {
        for threads in [1usize, 12] {
            let mut s = Vec::new();
            let mut out = vec![f64::NAN; (d.0 * d.1) as usize];
            for i in 0..n {
                let f = (i as u32 * 3) % (max_first + 1);
                let q = rq(f, thick, Mode::Mip);
                let t0 = Instant::now();
                v.slab_into(q.axis, q.first, q.last, q.mode, &mut out, threads, &|| {
                    false
                })
                .unwrap();
                s.push(Sample {
                    total: ms(t0.elapsed()),
                    t: Timing::default(),
                    wall: t0,
                });
            }
            summary(&format!("CPU threads={threads} thick={thick}"), &s);
        }
        return;
    }
    if let Some(m) = flag("--limit-mib") {
        lean_gpu::request_storage_limit(m.parse::<u64>().unwrap() << 20);
    }
    let be = if backend == "vulkan" {
        Backend::Vulkan
    } else {
        Backend::Dx12
    };
    let c = GpuCache::new(
        connect(be, &ConnectOptions::default()).expect("GPU"),
        r.clone(),
        CacheConfig {
            gpu_budget: 2048 << 20,
            ..CacheConfig::default()
        },
    );
    let mut sess = Session::with_policy(&c, &v, policy);
    let run = |s: &mut Session<'_>, q: Request| -> Sample {
        let t0 = Instant::now();
        let img = s.project(q, false, &|| false);
        let total = ms(t0.elapsed());
        match img {
            Ok(i) => Sample {
                total,
                t: i.timing,
                wall: t0,
            },
            Err(e) => {
                println!("ERR\t{e:?}");
                Sample {
                    total,
                    t: Timing::default(),
                    wall: t0,
                }
            }
        }
    };
    for sc in scenarios {
        match sc.as_str() {
            "cold" => {
                let mut s = Session::with_policy(&c, &v, policy);
                let x = run(&mut s, rq(max_first / 2, thick, Mode::Mip));
                println!("COLD\ttotal={:.2}\t{}", x.total, phases(&x.t));
                let y = run(&mut s, rq(max_first / 2, thick, Mode::Mip));
                println!("FIRST-WARM\ttotal={:.2}\t{}", y.total, phases(&y.t));
            }
            "forward" | "backward" | "jump" | "thick" | "toggle" | "full" => {
                run(&mut sess, rq(max_first / 2, thick, Mode::Mip)); // prime
                let mut v2 = Vec::new();
                let before = c.stats();
                for i in 0..n {
                    let q = match sc.as_str() {
                        "forward" => rq(
                            (max_first / 4 + i as u32) % (max_first + 1),
                            thick,
                            Mode::Mip,
                        ),
                        "backward" => rq(
                            max_first.saturating_sub(i as u32 % (max_first + 1)),
                            thick,
                            Mode::Mip,
                        ),
                        "jump" => rq((i as u32 * 97) % (max_first + 1), thick, Mode::Mip),
                        "thick" => rq(
                            max_first / 3,
                            (thick / 2 + (i as u32 % thick)).min(d.2 - max_first / 3),
                            Mode::Mip,
                        ),
                        "toggle" => rq(max_first / 2, thick, mode_of(i)),
                        _ => rq(0, d.2, Mode::Mip),
                    };
                    v2.push(run(&mut sess, q));
                }
                let end = c.stats();
                summary(&format!("{sc} thick={thick}"), &v2);
                println!(
                    "  gpu_peak={} MiB  in_flight={}  strategy={:?}  window={:?}",
                    end.gpu_peak >> 20,
                    end.in_flight,
                    v2.last().map(|s| s.t.strategy),
                    sess.window_stats()
                );
                let _ = before;
            }
            "soak" => {
                // Long continuous browsing: time series of memory and cache counters every `--every` moves.
                let every: usize = flag("--every").map_or(2000, |x| x.parse().unwrap());
                let mut seed = 7u32;
                let mut all = Vec::new();
                let nokeep = a.iter().any(|x| x == "--nokeep");
                println!("SAMPLE_BYTES\t{}", std::mem::size_of::<Sample>());
                let t0 = Instant::now();
                for i in 0..n {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let f = match (i / 3000) % 3 {
                        0 => (i as u32) % (max_first + 1),
                        1 => max_first - (i as u32) % (max_first + 1),
                        _ => (seed >> 8) % (max_first + 1),
                    };
                    all.push(run(&mut sess, rq(f, thick, mode_of(i / 7))));
                    // 09E.3 memory audit: `--nokeep` bounds the sample vector (the 09E.2 growth was this vector).
                    if nokeep && all.len() >= 4096 {
                        all.clear();
                    }
                    if (i + 1) % every == 0 {
                        let (ws, pr) = mem();
                        let st = c.stats();
                        println!(
                            "SOAK\t{}\tt={:.0}s\tws_mib={ws:.0}\tprivate_mib={pr:.0}\tgpu_reserved_mib={}\tgpu_peak_mib={}\tin_flight={}",
                            i + 1,
                            t0.elapsed().as_secs_f64(),
                            st.gpu_reserved >> 20,
                            st.gpu_peak >> 20,
                            st.in_flight
                        );
                    }
                }
                summary(&format!("soak thick={thick}"), &all);
            }
            "audit" => {
                run(&mut sess, rq(max_first / 2, thick, Mode::Mip));
                let stop = Arc::new(AtomicBool::new(false));
                let mut workers = Vec::new();
                let churn = Arc::new(Mutex::new(0u64));
                match load.as_str() {
                    "cpupool" | "decode" => {
                        let threads = if load == "cpupool" { 8 } else { 4 };
                        for _ in 0..threads {
                            let stop = stop.clone();
                            let v = v.clone();
                            let l = load.clone();
                            workers.push(std::thread::spawn(move || {
                                let mut out = vec![f64::NAN; (d.0 * d.1) as usize];
                                let mut x = 1u64;
                                while !stop.load(Ordering::Relaxed) {
                                    if l == "cpupool" {
                                        v.slab_into(
                                            Axis::Axial,
                                            0,
                                            thick.min(d.2) - 1,
                                            Mode::Mip,
                                            &mut out,
                                            1,
                                            &|| false,
                                        )
                                        .unwrap();
                                    } else {
                                        for _ in 0..2_000_000 {
                                            x = x
                                                .wrapping_mul(6364136223846793005)
                                                .wrapping_add(1442695040888963407);
                                        }
                                        std::hint::black_box(x);
                                    }
                                }
                            }));
                        }
                    }
                    "newvol" | "release" => {
                        let stop = stop.clone();
                        let r = r.clone();
                        let churn = churn.clone();
                        let l = load.clone();
                        workers.push(std::thread::spawn(move || {
                            while !stop.load(Ordering::Relaxed) {
                                let small = volume(&r, (256, 256, 24));
                                if l == "release" {
                                    drop(small);
                                } else {
                                    std::hint::black_box(&small);
                                }
                                *churn.lock().unwrap() += 1;
                            }
                        }));
                    }
                    _ => {}
                }
                let mut all = Vec::new();
                for i in 0..n {
                    let f = if a.iter().any(|x| x == "--moving") {
                        (i as u32) % (max_first + 1)
                    } else {
                        max_first / 2
                    };
                    all.push(run(&mut sess, rq(f, thick, Mode::Mip)));
                    if let Some(g) = flag("--gap") {
                        std::thread::sleep(Duration::from_millis(g.parse().unwrap()));
                    }
                }
                stop.store(true, Ordering::Relaxed);
                for w in workers {
                    let _ = w.join();
                }
                summary(
                    &format!("audit load={load} thick={thick} backend={backend}"),
                    &all,
                );
                let t0 = all.first().map(|s| s.wall);
                for (i, s) in all.iter().enumerate().filter(|(_, s)| s.total > 10.) {
                    println!(
                        "SLOW\t#{i}\t+{:.1}ms\ttotal={:.2}\t{}",
                        t0.map_or(0., |t| ms(s.wall.duration_since(t))),
                        s.total,
                        phases(&s.t)
                    );
                }
                println!("  churn_volumes={}", churn.lock().unwrap());
            }
            other => println!("unknown scenario {other}"),
        }
    }
    let (ws, private) = mem();
    let st = c.stats();
    println!(
        "END\tws_mib={ws:.0}\tprivate_mib={private:.0}\tgpu_peak_mib={}\tgpu_reserved={}",
        st.gpu_peak >> 20,
        st.gpu_reserved
    );
}
