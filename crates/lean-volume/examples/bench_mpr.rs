use lean_geometry::{PatientPoint, PixelSpacing};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Filter, Mapping, centered};
use std::{hint::black_box, time::Instant};
fn main() {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(128)));
    let sp = PixelSpacing::new(1., 1.);
    let planes: Vec<_> = (0..128)
        .map(|z| {
            centered(
                Axis::Axial,
                PatientPoint::new(0., 0., z as f64 * 2.),
                sp,
                512,
                512,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(&r, &planes, &|| false).unwrap();
    let data: Vec<u16> = (0..512 * 512).map(|i| (i % 4096) as u16).collect();
    for k in 0..128 {
        b.push(
            k,
            &data,
            Mapping {
                intercept: k as f64 - 1024.,
                ..Mapping::IDENTITY
            },
            &|| false,
        )
        .unwrap()
    }
    let v = b.finish().unwrap();
    for (name, axis) in [
        ("axial", Axis::Axial),
        ("coronal", Axis::Coronal),
        ("sagittal", Axis::Sagittal),
    ] {
        let sp = if name == "axial" {
            sp
        } else {
            PixelSpacing::new(0.49, 1.)
        };
        let plane = centered(axis, v.geometry().volume_center(), sp, 512, 512).unwrap();
        for (mode, f) in [("nearest", Filter::Nearest), ("linear", Filter::Trilinear)] {
            let mut times = Vec::new();
            for i in 0..55 {
                let start = Instant::now();
                let s = v.reslice(black_box(plane), f, &|| false).unwrap();
                black_box(s.values());
                let t = start.elapsed().as_secs_f64() * 1000.;
                if i >= 5 {
                    times.push(t)
                }
            }
            times.sort_by(f64::total_cmp);
            println!("{name} {mode} p50 {:.3} p95 {:.3} ms", times[24], times[47]);
        }
    }
    drop(v);
    assert!(r.snapshot().reserved.is_zero());
}
