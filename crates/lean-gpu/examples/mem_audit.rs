//! 09E.3 long-use memory audit. `mem_audit <dx12|vulkan|cpu> <WxHxD> <mode a..h> <requests> [--every N] [--out file]`
//! Modes (what is measured, what is kept):
//!   a  old 09E.2 method: every latency kept in a growing Vec<f64> (the suspected cause of ~94 MiB)
//!   b  no sample vector at all
//!   c  fixed-size log histogram (bounded)
//!   d  streaming to a file only (one line per request, nothing kept)
//!   e  minimal infrastructure: submit/take only, no timing
//!   f  same scheduler with CpuOnly (no GPU)
//!   g  frequent volume changes (two volumes swapped every 50 requests; a third built and dropped every 1000)
//!   h  same volume, long scroll (reference: like b, with the time series)
//! Each `--every` requests one TSV line: requests, seconds, private MiB, working set MiB, manager reserved /
//! allocated MiB, GPU reserved MiB, GPU entries, resident sessions, queued, inflight, threads, retained
//! samples. After the run it also prints the state after the work ended and after the results were released.
//! Process memory comes from PowerShell `Get-Process` (no FFI). Synthetic data only.
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, connect, slab::GpuAccelerator};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::engine::Policy;
use lean_volume::projection::Mode;
use lean_volume::service::{Accelerator, Config, Event, Service, Spec, ViewId, Wake};
use lean_volume::{Axis, Builder, Mapping, Volume, centered};
use std::io::Write;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn volume(r: &Arc<ResourceManager>, d: (u32, u32, u32), seed: u32) -> Arc<Volume> {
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
            .map(|i| {
                ((i.wrapping_mul(2654435761) ^ z.wrapping_mul(40503) ^ seed) % 2400) as i32 - 800
            })
            .collect();
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn proc_mem() -> (f64, f64, u32) {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "$p=Get-Process -Id {}; \"$($p.PrivateMemorySize64) $($p.WorkingSet64) $($p.Threads.Count)\"",
                std::process::id()
            ),
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let v: Vec<f64> = out
        .split_whitespace()
        .filter_map(|x| x.parse().ok())
        .collect();
    if v.len() == 3 {
        (v[0] / 1048576., v[1] / 1048576., v[2] as u32)
    } else {
        (f64::NAN, f64::NAN, 0)
    }
}
fn mib(b: ByteCount) -> f64 {
    b.as_bytes() as f64 / 1048576.
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let kind = a.get(1).cloned().unwrap_or_else(|| "dx12".into());
    let dims: Vec<u32> = a
        .get(2)
        .map_or("512x512x260", |s| s.as_str())
        .split('x')
        .map(|x| x.parse().unwrap())
        .collect();
    let d = (dims[0], dims[1], dims[2]);
    let mode = a.get(3).cloned().unwrap_or_else(|| "c".into());
    let total: usize = a.get(4).and_then(|x| x.parse().ok()).unwrap_or(20_000);
    let every: usize = a
        .iter()
        .position(|x| x == "--every")
        .and_then(|i| a.get(i + 1))
        .and_then(|x| x.parse().ok())
        .unwrap_or(total / 40)
        .max(1);
    let out_path = a
        .iter()
        .position(|x| x == "--out")
        .and_then(|i| a.get(i + 1))
        .cloned();
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(4096)));
    let mut cache = None;
    let mut accel_arc = None;
    let use_gpu = kind != "cpu" && mode != "f";
    let accel: Option<Arc<dyn Accelerator>> = if use_gpu {
        let b = if kind == "dx12" {
            Backend::Dx12
        } else {
            Backend::Vulkan
        };
        let t = connect(b, &ConnectOptions::default()).expect("GPU");
        let c = Arc::new(GpuCache::new(t, r.clone(), CacheConfig::default()));
        cache = Some(c.clone());
        let g = Arc::new(GpuAccelerator::new(c));
        accel_arc = Some(g.clone());
        Some(g)
    } else {
        None
    };
    let (tx, rx) = channel::<ViewId>();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    let svc = Service::new(
        Config {
            policy: if use_gpu {
                Policy::AcceleratorFirst
            } else {
                Policy::CpuOnly
            },
            ..Config::default()
        },
        accel,
        Some(wake),
    );
    let mut vols = vec![volume(&r, d, 1), volume(&r, d, 2)];
    let view = svc.open_view().unwrap();
    let mut cur = 0usize;
    let mut h = svc.register(vols[cur].clone());
    svc.set_volume(view, Some(h.clone()));
    let nz = d.2;
    let thick = 20.min(nz - 1);
    let mut keep: Vec<f64> = Vec::new(); // mode a
    let mut hist = [0u64; 64]; // mode c: log2 buckets of microseconds
    let mut file = if mode == "d" {
        Some(std::io::BufWriter::new(
            std::fs::File::create(out_path.clone().unwrap_or_else(|| "mem_lat.txt".into()))
                .unwrap(),
        ))
    } else {
        None
    };
    let t0 = Instant::now();
    let (p0, w0, _) = proc_mem();
    println!(
        "# mode={mode} kind={kind} dims={d:?} requests={total} start private={p0:.1}MiB ws={w0:.1}MiB"
    );
    println!(
        "req\tsec\tprivMiB\twsMiB\tmgrResMiB\tmgrAllocMiB\tgpuResMiB\tgpuEntries\tsessions\tqueued\tinflight\tthreads\tretained"
    );
    let (mut max_us, mut over20, mut over100) = (0f64, 0u64, 0u64);
    let mut pos = 0u32;
    let mut dir = 1i64;
    for i in 0..total {
        if mode == "g" && i % 50 == 49 {
            cur = 1 - cur;
            h = svc.register(vols[cur].clone());
            svc.set_volume(view, Some(h.clone()));
        }
        if mode == "g" && i % 1000 == 999 {
            // a third volume is built, shown for a moment, and dropped: generations must be released.
            let extra = volume(&r, d, 3 + i as u32);
            let hx = svc.register(extra);
            svc.set_volume(view, Some(hx));
            vols[cur] = volume(&r, d, 100 + i as u32);
            h = svc.register(vols[cur].clone());
            svc.set_volume(view, Some(h.clone()));
        }
        let np = i64::from(pos) + dir;
        if np < 0 || np >= i64::from(nz - thick) {
            dir = -dir;
        }
        pos = (i64::from(pos) + dir).clamp(0, i64::from(nz - thick - 1)) as u32;
        let s = Spec {
            axis: Axis::Axial,
            first: pos,
            last: pos + thick,
            mode: if i % 7 == 0 { Mode::MinIp } else { Mode::Mip },
        };
        let t = Instant::now();
        let seq = svc.submit(view, s).unwrap();
        loop {
            match svc.take(view) {
                Some(Event::Frame(f)) if f.seq == seq => break,
                Some(Event::Frame(_)) => {}
                Some(Event::Failed { error, .. }) => panic!("failed: {error:?}"),
                None => {
                    let _ = rx.recv_timeout(Duration::from_millis(50));
                }
            }
        }
        let us = t.elapsed().as_secs_f64() * 1e6;
        max_us = max_us.max(us);
        over20 += u64::from(us > 20_000.);
        over100 += u64::from(us > 100_000.);
        match mode.as_str() {
            "a" => keep.push(us / 1000.),
            "c" => hist[(us.max(1.).log2() as usize).min(63)] += 1,
            "d" => {
                let _ = writeln!(file.as_mut().unwrap(), "{us:.0}");
            }
            _ => {}
        }
        if (i + 1) % every == 0 || i + 1 == total {
            let (p, w, th) = proc_mem();
            let m = r.snapshot();
            let (gres, gent) = cache.as_ref().map_or((0., 0), |c| {
                let s = c.stats();
                (s.gpu_reserved as f64 / 1048576., s.entries)
            });
            let st = svc.stats();
            println!(
                "{}\t{:.1}\t{p:.1}\t{w:.1}\t{:.1}\t{:.1}\t{gres:.1}\t{gent}\t{}\t{}\t{}\t{th}\t{}",
                i + 1,
                t0.elapsed().as_secs_f64(),
                mib(m.reserved),
                mib(m.allocated),
                accel_arc.as_ref().map_or(0, |g| g.resident()),
                st.queued,
                st.inflight,
                keep.len()
            );
        }
    }
    if let Some(f) = file.as_mut() {
        let _ = f.flush();
    }
    let (p, w, th) = proc_mem();
    let m = r.snapshot();
    println!(
        "# after work: private={p:.1} ws={w:.1} threads={th} mgr_reserved={:.1} jobs={}",
        mib(m.reserved),
        m.active_jobs
    );
    // Results released, views closed, volumes dropped.
    svc.close_view(view);
    drop(h);
    vols.clear();
    std::thread::sleep(Duration::from_millis(500));
    let (p2, w2, _) = proc_mem();
    let m = r.snapshot();
    println!(
        "# after release: private={p2:.1} ws={w2:.1} mgr_reserved={:.1} mgr_alloc={:.1} gpu_reserved={:.1} sessions={}",
        mib(m.reserved),
        mib(m.allocated),
        cache
            .as_ref()
            .map_or(0., |c| c.stats().gpu_reserved as f64 / 1048576.),
        accel_arc.as_ref().map_or(0, |g| g.resident())
    );
    svc.shutdown(Duration::from_secs(10)).unwrap();
    let (p3, w3, _) = proc_mem();
    println!(
        "# after shutdown: private={p3:.1} ws={w3:.1} gpu_reserved={:.1}",
        cache
            .as_ref()
            .map_or(0., |c| c.stats().gpu_reserved as f64 / 1048576.)
    );
    let st = svc.stats();
    println!(
        "# latency: max={:.1}ms over20ms={over20} over100ms={over100}; engine gpu={} cpu={} rescues={}/{}/{} late={} health={}",
        max_us / 1000.,
        st.computed_accelerator,
        st.computed_cpu,
        st.rescues_started,
        st.rescues_won,
        st.rescues_wasted,
        st.late_accelerator_results,
        st.health
    );
    println!("# stats: {st:?}");
    println!(
        "# retained samples: {} (a), histogram buckets used: {}",
        keep.len(),
        hist.iter().filter(|&&x| x > 0).count()
    );
}
