//! One method, one case, one process: `bench_compare <method> <case>`.
//! methods: sweep serial pool dx12 vulkan. cases: center21 full.
//! Same 512x512x96 grid, nearest samples at 1 voxel steps for every method.
//! Output is one `key=value` line; `sum` is a bit hash of every projected value and must
//! agree between methods. Wall time includes the transfer of the result into host RAM.
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, connect,
    slab::{Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{
    Axis, Builder, Filter, Mapping, Volume, centered,
    projection::{Depth, Mode, NativeSweep, Settings, pool::ProjectionPool},
};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Instant;

#[cfg(windows)]
mod os {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime(u32, u32);
    #[repr(C)]
    struct Counters {
        cb: u32,
        faults: u32,
        peak_ws: usize,
        ws: usize,
        peak_paged: usize,
        paged: usize,
        peak_nonpaged: usize,
        nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(
            h: isize,
            a: *mut FileTime,
            b: *mut FileTime,
            k: *mut FileTime,
            u: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(h: isize, c: *mut Counters, cb: u32) -> i32;
    }
    /// Process CPU time (kernel + user) in milliseconds.
    pub fn cpu_ms() -> f64 {
        let (mut c, mut e, mut k, mut u) = (
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
        );
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        let t = |f: &FileTime| ((u64::from(f.1) << 32) | u64::from(f.0)) as f64 / 1e4;
        t(&k) + t(&u)
    }
    /// (peak working set, peak commit) in MiB.
    pub fn peaks() -> (f64, f64) {
        let mut c = Counters {
            cb: size_of::<Counters>() as u32,
            faults: 0,
            peak_ws: 0,
            ws: 0,
            peak_paged: 0,
            paged: 0,
            peak_nonpaged: 0,
            nonpaged: 0,
            pagefile: 0,
            peak_pagefile: 0,
        };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        (
            c.peak_ws as f64 / 1048576.,
            c.peak_pagefile as f64 / 1048576.,
        )
    }
}
#[cfg(not(windows))]
mod os {
    pub fn cpu_ms() -> f64 {
        0.
    }
    pub fn peaks() -> (f64, f64) {
        (0., 0.)
    }
}

fn build(r: &Arc<ResourceManager>) -> Volume {
    let planes: Vec<_> = (0..96)
        .map(|z| {
            centered(
                Axis::Axial,
                PatientPoint::new(0., 0., z as f64),
                PixelSpacing::new(1., 1.),
                512,
                512,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    let mut a = vec![0u16; 512 * 512];
    let mut seed = 1u32;
    for k in 0..96 {
        for x in &mut a {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *x = (seed >> 16) as u16;
        }
        b.push(k, &a, Mapping::IDENTITY, &|| false).unwrap()
    }
    b.finish().unwrap()
}
fn hash(values: &[f64]) -> u64 {
    values
        .iter()
        .fold(0u64, |h, v| h.rotate_left(5) ^ v.to_bits())
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
}
fn pct(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}
fn main() {
    let mut args = std::env::args().skip(1);
    let (method, case) = (
        args.next().unwrap_or_default(),
        args.next().unwrap_or_default(),
    );
    let full = match case.as_str() {
        "center21" => false,
        "full" => true,
        _ => panic!("case: center21 | full"),
    };
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let v = Arc::new(build(&r));
    let (ws_built, _) = os::peaks();
    let range = |i: u32| if full { (0u32, 95u32) } else { (i, i + 20) };
    let flag = Arc::new(AtomicBool::new(false));
    let mut pool = ProjectionPool::automatic().unwrap();
    let mut gpu: Option<(Backend, GpuCache<_>)> = None;
    let mut adapter = String::new();
    if matches!(method.as_str(), "dx12" | "vulkan") {
        let backend = if method == "dx12" {
            Backend::Dx12
        } else {
            Backend::Vulkan
        };
        let t = connect(backend, &ConnectOptions::default()).unwrap();
        assert!(!t.report().software);
        adapter = format!("{} {}", t.report().name, t.report().driver.trim());
        gpu = Some((backend, GpuCache::new(t, r.clone(), CacheConfig::default())));
    }
    let mut session = gpu.as_ref().map(|(_, c)| Session::new(c, &v));
    let mut sweep = None;
    let mut run = |i: u32| -> (f64, u64) {
        let (first, last) = range(i);
        let mode = Mode::Mip;
        let start = Instant::now();
        match method.as_str() {
            "sweep" => {
                let (centre, radius) =
                    ((first + last) as usize / 2, (last - first + 1) as usize / 2);
                if full || sweep.is_none() {
                    sweep = Some(NativeSweep::new(&v, mode, radius, &|| false).unwrap());
                }
                let out = sweep.as_mut().unwrap().at(centre, &|| false).unwrap();
                (start.elapsed().as_secs_f64() * 1e3, hash(out.values()))
            }
            "serial" | "pool" => {
                let plane = centered(
                    Axis::Axial,
                    PatientPoint::new(0., 0., (first + last) as f64 * 0.5),
                    PixelSpacing::new(1., 1.),
                    512,
                    512,
                )
                .unwrap();
                let settings = Settings {
                    mode,
                    depth: if full {
                        Depth::Full
                    } else {
                        Depth::Millimeters((last - first) as f64 + 0.5)
                    },
                    step: 1.,
                    filter: Filter::Nearest,
                };
                if method == "serial" {
                    let out = v.project(plane, settings, &|| false).unwrap();
                    (start.elapsed().as_secs_f64() * 1e3, hash(out.values()))
                } else {
                    let out = pool
                        .project(&v, plane, settings, &flag, pool.capacity())
                        .unwrap();
                    (start.elapsed().as_secs_f64() * 1e3, hash(out.values()))
                }
            }
            _ => {
                let q = Request {
                    axis: Axis::Axial,
                    first,
                    last,
                    mode,
                };
                let out = session
                    .as_mut()
                    .unwrap()
                    .project(q, false, &|| false)
                    .unwrap();
                (
                    start.elapsed().as_secs_f64() * 1e3,
                    hash(out.values.as_slice()),
                )
            }
        }
    };
    let mut times = Vec::new();
    let mut sum = 0u64;
    let (cold, h) = run(0);
    sum ^= h;
    let cpu0 = os::cpu_ms();
    let wall0 = Instant::now();
    // Sub-millisecond GPU calls need more samples for the 15 ms CPU-time tick.
    let iters: u32 = if matches!(method.as_str(), "dx12" | "vulkan") {
        400
    } else {
        27
    };
    for n in 1..iters {
        let i = n % 27;
        let (ms, h) = run(i);
        sum ^= h;
        if n >= 3 {
            times.push(ms);
        }
    }
    let wall = wall0.elapsed().as_secs_f64() * 1e3; // includes the checksum pass
    let cpu = os::cpu_ms() - cpu0;
    // Checksum pass inside the loop: measure it alone and subtract.
    let dummy = vec![1.5f64; 512 * 512];
    let h0 = os::cpu_ms();
    let w0 = Instant::now();
    for _ in 1..iters {
        std::hint::black_box(hash(std::hint::black_box(&dummy)));
    }
    let hash_cpu = os::cpu_ms() - h0;
    let hash_wall = w0.elapsed().as_secs_f64() * 1e3;
    times.sort_by(f64::total_cmp);
    let (peak_ws, peak_commit) = os::peaks();
    let gpu_peak = gpu.as_ref().map_or(0, |(_, c)| c.stats().gpu_peak);
    println!(
        "method={method} case={case} cold_ms={cold:.3} p50_ms={:.3} p95_ms={:.3} cpu_ms_per_call={:.3} wall_ms_per_call={:.3} (both net of the checksum pass) ws_built_mib={ws_built:.0} peak_ws_mib={peak_ws:.0} peak_commit_mib={peak_commit:.0} gpu_logical_peak_b={gpu_peak} sum={sum:016x} adapter=\"{adapter}\"",
        pct(&times, 0.5),
        pct(&times, 0.95),
        (cpu - hash_cpu).max(0.) / f64::from(iters - 1),
        (wall - hash_wall).max(0.) / f64::from(iters - 1),
    );
}
