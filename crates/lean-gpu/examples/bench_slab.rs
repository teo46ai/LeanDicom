use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, connect,
    slab::{Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Mapping, centered, projection::Mode};
use std::time::Instant;
fn main() {
    let (backend, allow_software) = match std::env::args().nth(1).as_deref() {
        Some("dx12") => (Backend::Dx12, false),
        Some("vulkan") => (Backend::Vulkan, false),
        Some("soft") => (Backend::Vulkan, true),
        _ => panic!("dx12 | vulkan | soft"),
    };
    let t = connect(
        backend,
        &ConnectOptions {
            allow_software,
            ..Default::default()
        },
    )
    .unwrap();
    println!("{:?}", t.report());
    assert!(allow_software || !t.report().software);
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let c = GpuCache::new(t, r.clone(), CacheConfig::default());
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
    let mut b = Builder::new(&r, &planes, &|| false).unwrap();
    let mut a = vec![0u16; 512 * 512];
    let mut seed = 1u32;
    for k in 0..96 {
        for x in &mut a {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *x = (seed >> 16) as u16;
        }
        b.push(k, &a, Mapping::IDENTITY, &|| false).unwrap()
    }
    let v = b.finish().unwrap();
    let mut s = Session::new(&c, &v);
    for full in [false, true] {
        for mode in [Mode::Mip, Mode::MinIp] {
            let mut ms = Vec::new();
            for i in 0..27 {
                let (first, last) = if full { (0, 95) } else { (i, i + 20) };
                let start = Instant::now();
                let im = s
                    .project(
                        Request {
                            axis: Axis::Axial,
                            first,
                            last,
                            mode,
                        },
                        false,
                        &|| false,
                    )
                    .unwrap();
                let dt = start.elapsed().as_secs_f64() * 1000.;
                if i == 0 && s.uploads() == 1 && matches!(mode, Mode::Mip) && !full {
                    println!("cold {dt:.3} ms")
                }
                if i >= 3 {
                    ms.push(dt)
                }
                for j in [0, 1, 65535, 262143] {
                    let it = (first..=last).map(|k| v.biased_codes()[k as usize * 262144 + j]);
                    let expected = match mode {
                        Mode::Mip => it.max(),
                        Mode::MinIp => it.min(),
                    }
                    .unwrap();
                    assert_eq!(im.values.as_slice()[j], expected as f64);
                }
            }
            ms.sort_by(f64::total_cmp);
            println!(
                "{mode:?} full={full} p50 {:.3} p95 {:.3} ms",
                ms[11], ms[22]
            );
        }
    }
    assert_eq!(s.uploads(), 1);
    drop(s);
    println!("108 projections, 1 upload, peak {} B", c.stats().gpu_peak);
    assert_eq!(c.stats().gpu_reserved, 0);
}
