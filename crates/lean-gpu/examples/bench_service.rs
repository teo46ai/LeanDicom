//! 09E.1 service benchmark. `bench_service <cpu|dx12|vulkan> <WxHxD> [scenario...]`.
//! Scenarios: single, drag, cancel, idle (default: all). "Ready" is the time until the calibrated result
//! sits in the view's mailbox; nothing is presented to a screen here, so these are NOT frame rates or
//! monitor latencies. Synthetic data only.
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, connect, slab::GpuAccelerator};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::projection::Mode;
use lean_volume::service::{Accelerator, Config, Event, Service, Spec, ViewId, Wake};
use lean_volume::{Axis, Builder, Mapping, Volume, centered};
use std::sync::mpsc::channel;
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
fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}
fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}
/// Process CPU milliseconds and thread count through PowerShell (no FFI, no dependency).
fn proc_info() -> (f64, u32) {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "$p=Get-Process -Id {}; [string]$p.TotalProcessorTime.TotalMilliseconds + ' ' + $p.Threads.Count",
                std::process::id()
            ),
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let mut it = out.split_whitespace();
    (
        it.next()
            .and_then(|x| x.replace(',', ".").parse().ok())
            .unwrap_or(f64::NAN),
        it.next().and_then(|x| x.parse().ok()).unwrap_or(0),
    )
}
struct Ev {
    at: Instant,
    seq: u64,
    current: bool,
    ready: Duration,
    queued: Duration,
    compute: Duration,
    gpu: bool,
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let kind = a.get(1).map_or("cpu", |s| s.as_str()).to_string();
    let dims: Vec<u32> = a
        .get(2)
        .map_or("512x512x96", |s| s.as_str())
        .split('x')
        .map(|x| x.parse().unwrap())
        .collect();
    let d = (dims[0], dims[1], dims[2]);
    let all = ["single", "drag", "cancel", "idle"];
    let want: Vec<String> = if a.len() > 3 {
        a[3..].to_vec()
    } else {
        all.iter().map(|s| s.to_string()).collect()
    };
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(2048)));
    let mut gpu_cache = None;
    let accel: Option<Arc<dyn Accelerator>> = match kind.as_str() {
        "cpu" => None,
        k => {
            let b = if k == "dx12" {
                Backend::Dx12
            } else {
                Backend::Vulkan
            };
            let t = connect(b, &ConnectOptions::default()).expect("GPU");
            let c = Arc::new(GpuCache::new(t, r.clone(), CacheConfig::default()));
            gpu_cache = Some(c.clone());
            Some(Arc::new(GpuAccelerator::new(c)))
        }
    };
    let t0 = Instant::now();
    let v = volume(&r, d);
    println!(
        "BUILD\t{kind}\t{}x{}x{}\t{:.1} ms",
        d.0,
        d.1,
        d.2,
        ms(t0.elapsed())
    );
    let (tx, rx) = channel::<ViewId>();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    let svc = Arc::new(Service::new(
        Config {
            policy: lean_volume::engine::Policy::AcceleratorFirst,
            ..Config::default()
        },
        accel,
        Some(wake),
    ));
    let h = svc.register(v.clone());
    let view = svc.open_view().unwrap();
    svc.set_volume(view, Some(h));
    let nz = d.2;
    let thick = 20.min(nz - 1);
    let spec_at = |n: u32| {
        let f = n % (nz - thick);
        Spec {
            axis: Axis::Axial,
            first: f,
            last: f + thick,
            mode: if n.is_multiple_of(7) {
                Mode::MinIp
            } else {
                Mode::Mip
            },
        }
    };
    let submits: Arc<Mutex<Vec<Instant>>> = Arc::default();
    let log: Arc<Mutex<Vec<Ev>>> = Arc::default();
    // UI-like consumer: sleeps on the wake channel, takes the latest event, records it.
    let consumer = {
        let (svc, log, submits) = (svc.clone(), log.clone(), submits.clone());
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                while let Some(e) = svc.take(view) {
                    if let Event::Frame(f) = e {
                        let t = submits.lock().unwrap().get(f.seq as usize).copied();
                        log.lock().unwrap().push(Ev {
                            at: Instant::now(),
                            seq: f.seq,
                            current: f.current,
                            ready: t.map_or(Duration::ZERO, |t| t.elapsed()),
                            queued: f.frame.queued,
                            compute: f.frame.compute,
                            gpu: f.frame.engine == lean_volume::service::Engine::Accelerator,
                        });
                    }
                }
            }
        })
    };
    let note = |n: u64| {
        let mut s = submits.lock().unwrap();
        while s.len() <= n as usize {
            s.push(Instant::now());
        }
        s[n as usize] = Instant::now();
    };
    let wait_idle = || {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            let s = svc.stats();
            if s.queued + s.inflight == 0 {
                std::thread::sleep(Duration::from_millis(5));
                let s = svc.stats();
                if s.queued + s.inflight == 0 {
                    return;
                }
            }
            assert!(Instant::now() < end, "never idle");
            std::thread::sleep(Duration::from_micros(200));
        }
    };
    // Warm-up: upload, pipeline, caches.
    for w in 0..3 {
        let seq = svc.submit(view, spec_at(w * 5 + 100)).unwrap();
        note(seq);
        wait_idle();
    }
    log.lock().unwrap().clear();
    let mut peak_alloc = 0u64;
    if want.iter().any(|s| s == "single") {
        let (mut sub, mut ready, mut queue, mut comp) = (vec![], vec![], vec![], vec![]);
        for n in 0..40u32 {
            let s = spec_at(n * 3 + 1);
            let t = Instant::now();
            let seq = svc.submit(view, s).unwrap();
            sub.push(ms(t.elapsed()) * 1e3);
            note(seq);
            // `note` overwrote with a later instant; fix to the pre-submit time.
            submits.lock().unwrap()[seq as usize] = t;
            wait_idle();
            peak_alloc = peak_alloc.max(r.snapshot().allocated.as_bytes());
        }
        for e in log.lock().unwrap().iter() {
            ready.push(ms(e.ready));
            queue.push(ms(e.queued));
            comp.push(ms(e.compute));
        }
        println!(
            "SINGLE\t{kind}\t{}x{}x{}\tsubmit_us p50 {:.1} p95 {:.1} p99 {:.1}\tready_ms p50 {:.2} p95 {:.2} p99 {:.2}\tqueue_ms p50 {:.3}\tcompute_ms p50 {:.2} p95 {:.2}\tgpu_frames {}",
            d.0,
            d.1,
            d.2,
            pct(&mut sub.clone(), 0.5),
            pct(&mut sub.clone(), 0.95),
            pct(&mut sub, 0.99),
            pct(&mut ready.clone(), 0.5),
            pct(&mut ready.clone(), 0.95),
            pct(&mut ready, 0.99),
            pct(&mut queue, 0.5),
            pct(&mut comp.clone(), 0.5),
            pct(&mut comp, 0.95),
            log.lock().unwrap().iter().filter(|e| e.gpu).count()
        );
        log.lock().unwrap().clear();
    }
    if want.iter().any(|s| s == "drag") {
        for (count, gap_us) in [
            (100u32, 1000u64),
            (1000, 500),
            (1000, 1000),
            (1000, 4000),
            (1000, 8000),
        ] {
            let before = svc.stats();
            log.lock().unwrap().clear();
            let mut sub = Vec::with_capacity(count as usize);
            let started = Instant::now();
            let mut last_t = started;
            let mut last_seq = 0;
            for n in 0..count {
                let s = spec_at(n);
                let t = Instant::now();
                let seq = svc.submit(view, s).unwrap();
                sub.push(ms(t.elapsed()) * 1e3);
                note(seq);
                submits.lock().unwrap()[seq as usize] = t;
                last_t = t;
                last_seq = seq;
                peak_alloc = peak_alloc.max(r.snapshot().allocated.as_bytes());
                // Open-loop pacing against the schedule, not "sleep after work".
                let due = started + Duration::from_micros(gap_us * u64::from(n + 1));
                while Instant::now() < due {
                    std::thread::sleep(Duration::from_micros(50));
                }
            }
            wait_idle();
            // The consumer thread logs asynchronously: give it up to 2 s to log the final frame.
            let drain = Instant::now() + Duration::from_secs(2);
            while log.lock().unwrap().last().is_none_or(|e| e.seq != last_seq)
                && Instant::now() < drain
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            let after = svc.stats();
            let ev = log.lock().unwrap();
            let current = ev.iter().filter(|e| e.current).count();
            let fin = ev.last();
            let final_ok = fin.is_some_and(|e| e.current && e.seq == last_seq);
            let mut gaps: Vec<f64> = ev.windows(2).map(|w| ms(w[1].at - w[0].at)).collect();
            let longest = gaps.iter().cloned().fold(0., f64::max);
            let median_gap = pct(&mut gaps, 0.5);
            let max_compute = ev.iter().map(|e| ms(e.compute)).fold(0., f64::max);
            let max_queued = ev.iter().map(|e| ms(e.queued)).fold(0., f64::max);
            println!(
                "DRAG\t{kind}\t{}x{}x{}\tn {count} gap_us {gap_us}\tsubmit_us p50 {:.1} p95 {:.1} p99 {:.1}\tframes {} (current {current})\tlongest_gap_ms {:.1} median_gap_ms {:.2}\tmax_compute_ms {max_compute:.1} max_queued_ms {max_queued:.1}\tfinal_latency_ms {:.2}\tfinal_current {final_ok}\tqueue_depth_max {}\tcoalesced {}\tcancelled {}\tdropped_invalid {}",
                d.0,
                d.1,
                d.2,
                pct(&mut sub.clone(), 0.5),
                pct(&mut sub.clone(), 0.95),
                pct(&mut sub, 0.99),
                ev.len(),
                longest,
                median_gap,
                fin.map_or(f64::NAN, |e| ms(e.at.saturating_duration_since(last_t))),
                after.max_queue_depth,
                after.coalesced - before.coalesced,
                after.cancelled - before.cancelled,
                after.dropped_invalid - before.dropped_invalid,
            );
        }
    }
    if want.iter().any(|s| s == "cancel") {
        let mut lat = vec![];
        for n in 0..20u32 {
            svc.submit(view, spec_at(n * 11 + 7)).unwrap();
            std::thread::sleep(Duration::from_micros(300));
            let t = Instant::now();
            svc.cancel(view);
            while {
                let s = svc.stats();
                s.queued + s.inflight > 0
            } {
                std::thread::sleep(Duration::from_micros(20));
            }
            lat.push(ms(t.elapsed()));
            wait_idle();
        }
        println!(
            "CANCEL\t{kind}\t{}x{}x{}\tcancel_to_idle_ms p50 {:.2} p95 {:.2} max {:.2}",
            d.0,
            d.1,
            d.2,
            pct(&mut lat.clone(), 0.5),
            pct(&mut lat.clone(), 0.95),
            pct(&mut lat, 1.0)
        );
        while svc.take(view).is_some() {}
    }
    if want.iter().any(|s| s == "idle") {
        let (c0, th0) = proc_info();
        let t = Instant::now();
        std::thread::sleep(Duration::from_secs(3));
        let wall = ms(t.elapsed());
        let (c1, th1) = proc_info();
        println!(
            "IDLE\t{kind}\t{}x{}x{}\tcpu_ms_over_{wall:.0}_ms_wall {:.0}\tthreads {th0}->{th1}\tservice_threads {}",
            d.0,
            d.1,
            d.2,
            c1 - c0,
            svc.stats().threads
        );
    }
    let st = svc.stats();
    let ram_now = r.snapshot().allocated.as_bytes();
    let t = Instant::now();
    svc.shutdown(Duration::from_secs(20)).expect("shutdown");
    let sd = ms(t.elapsed());
    drop(svc);
    let _ = consumer;
    let (gpu_peak, gpu_left, inflight) = gpu_cache
        .map(|c| {
            let s = c.stats();
            (s.gpu_peak, s.gpu_reserved, s.in_flight)
        })
        .unwrap_or_default();
    println!(
        "END\t{kind}\t{}x{}x{}\tshutdown_ms {sd:.2}\tram_peak_mib {:.1}\tram_now_mib {:.1}\tgpu_peak_mib {:.1}\tgpu_left_after_shutdown {gpu_left}\tgpu_inflight_after {inflight}\tstats {:?}",
        d.0,
        d.1,
        d.2,
        peak_alloc as f64 / 1048576.,
        ram_now as f64 / 1048576.,
        gpu_peak as f64 / 1048576.,
        st
    );
}
