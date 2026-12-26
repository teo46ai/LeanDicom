//! 09E.3 engine-selection benchmark through the real `Service`.
//! `bench_auto <dx12|vulkan> <WxHxD> <scenario> <policy: cpu|gpu|first|auto> [--n N] [--views V] [--load N]
//!  [--thick T] [--verify] [--axis axial|coronal|sagittal]`
//! Scenarios: first (one request on a fresh service), seq (N one-slice moves, cold start included), warm
//! (5 warm-up moves, then N), back (N moves backwards after a forward warm-up), jump (N random jumps after
//! warm-up), toggle (MIP/MinIP flip every request), thick (thickness changes every request), full (the whole
//! volume, N repeats). `--gap ms` pauses between requests (idle-gap latency); `--norescue` / `--rescue-ms N`
//! switch the CPU rescue off or fix its delay.
//! Closed loop: every request waits for its result ("ready" = mailbox, no screen). Synthetic data only.
//! `--load N` runs N busy threads (decode stand-in). `--verify` compares every frame with the serial CPU
//! reference bit for bit and fails loudly.
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, connect, slab::GpuAccelerator};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::engine::Policy;
use lean_volume::projection::Mode;
use lean_volume::service::{Accelerator, Config, Engine, Event, Service, Spec, ViewId, Wake};
use lean_volume::{Axis, Builder, Mapping, Volume, centered};
use std::sync::atomic::{AtomicBool, Ordering};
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
fn pct(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s[((s.len() - 1) as f64 * p).round() as usize]
}
fn opt<T: std::str::FromStr>(a: &[String], k: &str, d: T) -> T {
    a.iter()
        .position(|x| x == k)
        .and_then(|i| a.get(i + 1))
        .and_then(|x| x.parse().ok())
        .unwrap_or(d)
}
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % u64::from(n.max(1))) as u32
    }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let kind = a.get(1).cloned().unwrap_or_else(|| "dx12".into());
    let dims: Vec<u32> = a
        .get(2)
        .map_or("512x512x96", |s| s.as_str())
        .split('x')
        .map(|x| x.parse().unwrap())
        .collect();
    let d = (dims[0], dims[1], dims[2]);
    let scenario = a.get(3).cloned().unwrap_or_else(|| "seq".into());
    let pol = a.get(4).cloned().unwrap_or_else(|| "auto".into());
    let n: usize = opt(&a, "--n", 200);
    let views: usize = opt(&a, "--views", 1);
    let load: usize = opt(&a, "--load", 0);
    let thick: u32 = opt::<u32>(&a, "--thick", 20).min(d.2 - 1);
    let gap: u64 = opt(&a, "--gap", 0);
    let verify = a.iter().any(|x| x == "--verify");
    let axis = match opt::<String>(&a, "--axis", "axial".into()).as_str() {
        "coronal" => Axis::Coronal,
        "sagittal" => Axis::Sagittal,
        _ => Axis::Axial,
    };
    let policy = match pol.as_str() {
        "cpu" => Policy::CpuOnly,
        "gpu" => Policy::AcceleratorOnly,
        "first" => Policy::AcceleratorFirst,
        _ => Policy::Auto,
    };
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(6144)));
    let mut cache = None;
    let accel: Option<Arc<dyn Accelerator>> = if kind == "cpu" {
        None
    } else {
        let b = if kind == "dx12" {
            Backend::Dx12
        } else {
            Backend::Vulkan
        };
        let t = connect(b, &ConnectOptions::default()).expect("GPU");
        let c = Arc::new(GpuCache::new(t, r.clone(), CacheConfig::default()));
        cache = Some(c.clone());
        Some(Arc::new(GpuAccelerator::new(c)))
    };
    let v = volume(&r, d);
    let stop_load = Arc::new(AtomicBool::new(false));
    let workers: Vec<_> = (0..load)
        .map(|i| {
            let s = stop_load.clone();
            std::thread::spawn(move || {
                let mut x = i as u64 + 1;
                while !s.load(Ordering::Relaxed) {
                    for _ in 0..200_000 {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                    }
                    std::hint::black_box(x);
                }
            })
        })
        .collect();
    let (tx, rx) = channel::<ViewId>();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    let mut config = Config {
        policy,
        ..Config::default()
    };
    if a.iter().any(|x| x == "--norescue") {
        config.rescue.enabled = false;
    }
    let fixed: u64 = opt(&a, "--rescue-ms", 0);
    if fixed > 0 {
        config.rescue.after = Some(Duration::from_millis(fixed));
    }
    let svc = Service::new(config, accel, Some(wake));
    let h = svc.register(v.clone());
    let ids: Vec<ViewId> = (0..views)
        .map(|_| {
            let id = svc.open_view().unwrap();
            svc.set_volume(id, Some(h.clone()));
            id
        })
        .collect();
    let nax = match axis {
        Axis::Axial => d.2,
        Axis::Coronal => d.1,
        Axis::Sagittal => d.0,
    };
    let thick = thick.min(nax - 1);
    let mut rng = Lcg(12345);
    let mut pos = [0u32; 16];
    let mut mode = Mode::Mip;
    let mut th = thick;
    let mut dir = 1i64;
    let mut lat = Vec::new();
    let mut first_ms = f64::NAN;
    let (mut gpu_n, mut cpu_n, mut bad) = (0u64, 0u64, 0u64);
    let mut uploaded = 0u64;
    let mut reasons: std::collections::BTreeMap<String, u64> = Default::default();
    let total = match scenario.as_str() {
        "first" => 1,
        "full" => n.min(20),
        _ => n,
    };
    let warm = matches!(
        scenario.as_str(),
        "warm" | "back" | "jump" | "toggle" | "thick"
    );
    let mut step = |i: usize, record: bool, lat: &mut Vec<f64>, first_ms: &mut f64| {
        let t = Instant::now();
        let mut want = Vec::new();
        let mut done_at = t;
        for (vi, id) in ids.iter().enumerate() {
            let p = &mut pos[vi];
            match scenario.as_str() {
                "jump" if record => {
                    // An identical request is deduplicated by the service (same seq): never repeat one.
                    let mut q = rng.next(nax - th);
                    if q == *p {
                        q = (q + 1) % (nax - th);
                    }
                    *p = q;
                }
                "back" if record => {
                    if *p == 0 {
                        *p = nax - th - 1;
                    } else {
                        *p -= 1;
                    }
                }
                "full" => {}
                _ => {
                    let np = i64::from(*p) + dir;
                    if np < 0 || np >= i64::from(nax - th) {
                        dir = -dir;
                    }
                    *p = (i64::from(*p) + dir).clamp(0, i64::from(nax - th - 1)) as u32;
                }
            }
            if scenario == "full" {
                mode = if i.is_multiple_of(2) {
                    Mode::Mip
                } else {
                    Mode::MinIp
                };
            }
            if scenario == "toggle" && record {
                mode = if i.is_multiple_of(2) {
                    Mode::Mip
                } else {
                    Mode::MinIp
                };
            }
            if scenario == "thick" && record {
                th = 1 + (i as u32 * 7) % thick.max(1);
            }
            *p = (*p).min(nax - 1 - th);
            let (f, l) = if scenario == "full" {
                (0, nax - 1)
            } else {
                (*p, *p + th)
            };
            let s = Spec {
                axis,
                first: f,
                last: l,
                mode,
            };
            let seq = svc.submit(*id, s).unwrap();
            want.push((*id, seq, s));
        }
        for (id, seq, s) in want {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                match svc.take(id) {
                    Some(Event::Frame(df)) if df.seq == seq => {
                        done_at = done_at.max(Instant::now());
                        let fr = &df.frame;
                        if verify {
                            let sh = v.slab_shape(s.axis, s.first, s.last).unwrap();
                            let mut out = vec![f64::NAN; (sh.width * sh.height) as usize];
                            v.slab_into(s.axis, s.first, s.last, s.mode, &mut out, 4, &|| false)
                                .unwrap();
                            let same = out.len() == fr.values.as_slice().len()
                                && out
                                    .iter()
                                    .zip(fr.values.as_slice())
                                    .all(|(x, y)| x.to_bits() == y.to_bits());
                            if !same {
                                bad += 1;
                            }
                        }
                        if record {
                            match fr.engine {
                                Engine::Accelerator => gpu_n += 1,
                                Engine::Cpu => cpu_n += 1,
                            }
                            uploaded += fr.uploaded_bytes;
                            if let Some(w) = &fr.fallback {
                                *reasons.entry(w.chars().take(40).collect()).or_default() += 1;
                            }
                        }
                        break;
                    }
                    Some(Event::Frame(_)) => {}
                    Some(Event::Failed { error, .. }) => panic!("failed: {error:?}"),
                    None => {
                        assert!(
                            Instant::now() < end,
                            "timeout seq={seq} spec={s:?} stats={:?}",
                            svc.stats()
                        );
                        let _ = rx.recv_timeout(Duration::from_millis(50));
                    }
                }
            }
        }
        let ms = done_at.duration_since(t).as_secs_f64() * 1e3;
        if record {
            lat.push(ms);
        }
        if first_ms.is_nan() {
            *first_ms = ms;
        }
        if gap > 0 {
            std::thread::sleep(Duration::from_millis(gap));
        }
    };
    if warm {
        for i in 0..5 {
            step(i, false, &mut Vec::new(), &mut f64::NAN.clone());
        }
        // let background warm-up of the accelerator finish before measuring "warm"
        std::thread::sleep(Duration::from_millis(500));
        for i in 0..3 {
            step(i, false, &mut Vec::new(), &mut f64::NAN.clone());
        }
    }
    let wall = Instant::now();
    for i in 0..total {
        step(i, true, &mut lat, &mut first_ms);
    }
    let wall = wall.elapsed();
    let st = svc.stats();
    let (gp, gr) = cache
        .as_ref()
        .map_or((0, 0), |c| (c.stats().gpu_peak, c.stats().uploaded_bytes));
    println!(
        "RESULT\t{kind}\t{}x{}x{}\t{:?}\t{scenario}\t{pol}\tn={}\tviews={views}\tload={load}\tfirst={:.2}\tp50={:.3}\tp95={:.3}\tp99={:.3}\tmax={:.3}\tover20={}\tover100={}\tsum={:.1}\tgpu={gpu_n}\tcpu={cpu_n}\tswitches={}\trescue={}/{}/{}\tlate={}\troute={}\thealth={}\tuploadedMiB={:.1}\tgpuPeakMiB={:.1}\tbad={bad}\treasons={:?}",
        d.0,
        d.1,
        d.2,
        axis,
        lat.len(),
        first_ms,
        pct(&lat, 0.5),
        pct(&lat, 0.95),
        pct(&lat, 0.99),
        pct(&lat, 1.0),
        lat.iter().filter(|&&x| x > 20.).count(),
        lat.iter().filter(|&&x| x > 100.).count(),
        wall.as_secs_f64() * 1e3,
        st.engine_switches,
        st.rescues_started,
        st.rescues_won,
        st.rescues_wasted,
        st.late_accelerator_results,
        st.routed_to_cpu,
        st.health,
        gr.max(uploaded) as f64 / 1048576.0,
        gp as f64 / 1048576.0,
        reasons
    );
    stop_load.store(true, Ordering::Relaxed);
    for w in workers {
        let _ = w.join();
    }
    assert_eq!(bad, 0, "frames differ from the serial reference");
    svc.shutdown(Duration::from_secs(10)).unwrap();
}
