#![cfg(feature = "projection")]
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, GpuError, connect,
    slab::{Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Mapping, centered, projection::Mode};
use std::time::Duration;
fn run(backend: Backend, soft: bool) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let open = || {
        connect(
            backend,
            &ConnectOptions {
                allow_software: soft,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let t = open();
    println!("{:?}", t.report());
    assert!(soft || !t.report().software);
    let c = GpuCache::new(t, r.clone(), CacheConfig::default());
    let planes = |x, y, z| {
        (0..z)
            .map(|k| {
                centered(
                    Axis::Axial,
                    PatientPoint::new(0., 0., k as f64),
                    PixelSpacing::new(1., 1.),
                    y,
                    x,
                )
                .unwrap()
            })
            .collect::<Vec<_>>()
    };
    let mut b = Builder::new(&r, &planes(13, 9, 7), &|| false).unwrap();
    let raw = |x: u32, y: u32, z: u32| {
        if x == 0 || y == 1 {
            -9
        } else {
            ((x * 29 + y * 47 + z * 73) % 199) as i32 - 100
        }
    };
    for z in 0..7 {
        let a: Vec<_> = (0..117).map(|i| raw(i % 13, i / 13, z)).collect();
        b.push(
            z as usize,
            &a,
            Mapping {
                signed: true,
                padding: Some((-10, -8)),
                slope: -2.25,
                intercept: 19.5,
            },
            &|| false,
        )
        .unwrap();
    }
    let v = b.finish().unwrap();
    let q = Request {
        axis: Axis::Axial,
        first: 0,
        last: 6,
        mode: Mode::Mip,
    };
    {
        let mut s = Session::new(&c, &v);
        assert!(matches!(
            s.project(q, true, &|| true),
            Err(GpuError::Cancelled)
        ));
        assert!(matches!(
            s.project(Request { last: 7, ..q }, true, &|| false),
            Err(GpuError::Mismatch)
        ));
        let mut total = 0;
        for (axis, n, w, h) in [
            (Axis::Axial, 7, 13, 9),
            (Axis::Sagittal, 13, 9, 7),
            (Axis::Coronal, 9, 13, 7),
        ] {
            for first in 0..n {
                for last in first..n {
                    for mode in [Mode::Mip, Mode::MinIp] {
                        let im = s
                            .project(
                                Request {
                                    axis,
                                    first,
                                    last,
                                    mode,
                                },
                                false,
                                &|| false,
                            )
                            .unwrap();
                        assert_eq!((im.width, im.height), (w, h));
                        for j in 0..h {
                            for i in 0..w {
                                let mut expected = f64::NAN;
                                for k in first..=last {
                                    let a = match axis {
                                        Axis::Axial => raw(i, j, k),
                                        Axis::Sagittal => raw(k, i, 6 - j),
                                        Axis::Coronal => raw(i, k, 6 - j),
                                    };
                                    if !(-10..=-8).contains(&a) {
                                        let f = 19.5 - 2.25 * a as f64;
                                        expected = match mode {
                                            Mode::Mip => expected.max(f),
                                            Mode::MinIp => expected.min(f),
                                        };
                                    }
                                }
                                let actual = im.values.as_slice()[(j * w + i) as usize];
                                assert!(actual == expected || actual.is_nan() && expected.is_nan());
                            }
                        }
                        total += 1;
                    }
                }
            }
        }
        assert_eq!(total, 328);
        assert_eq!(s.uploads(), 1);
    }
    assert_eq!(c.stats().gpu_reserved, 0);
    let mut b = Builder::new(&r, &planes(256, 256, 2), &|| false).unwrap();
    let data: Vec<_> = (0..=u16::MAX).collect();
    for i in 0..2 {
        b.push(i, &data, Mapping::IDENTITY, &|| false).unwrap()
    }
    let u = b.finish().unwrap();
    for mode in [Mode::Mip, Mode::MinIp] {
        let im = Session::new(&c, &u)
            .project(Request { last: 1, mode, ..q }, false, &|| false)
            .unwrap();
        assert!(
            im.values
                .as_slice()
                .iter()
                .enumerate()
                .all(|(i, &x)| x == i as f64)
        );
    }
    let mut b = Builder::new(&r, &planes(2, 2, 2), &|| false).unwrap();
    for z in 0..2 {
        b.push(
            z,
            &[1u16; 4],
            Mapping {
                intercept: 10. * z as f64,
                ..Mapping::IDENTITY
            },
            &|| false,
        )
        .unwrap();
    }
    let mixed = b.finish().unwrap();
    let mut ms = Session::new(&c, &mixed);
    let mq = Request { last: 1, ..q };
    assert!(matches!(
        ms.project(mq, false, &|| false),
        Err(GpuError::UnsupportedFormat(_))
    ));
    assert_eq!(
        ms.project(mq, true, &|| false).unwrap().values.as_slice(),
        &[11.; 4]
    );
    assert_eq!(ms.uploads(), 0);
    let small = GpuCache::new(
        open(),
        r.clone(),
        CacheConfig {
            gpu_budget: 1640,
            ..Default::default()
        },
    );
    // 09E.2: Auto would fall back to a one-slot window here; the resident layout is asserted explicitly.
    let mut s = Session::with_policy(&small, &v, lean_gpu::slab::Policy::Resident);
    let im = s.project(q, true, &|| false).unwrap();
    assert!(matches!(im.fallback, Some(GpuError::GpuBudget { .. })));
    assert_eq!(s.uploads(), 0);
    let reference = Session::new(&c, &v).project(q, false, &|| false).unwrap();
    assert!(
        im.values
            .as_slice()
            .iter()
            .zip(reference.values.as_slice())
            .all(|(a, b)| a == b || a.is_nan() && b.is_nan())
    );
    small.shutdown(Duration::from_secs(1)).unwrap();
    assert!(matches!(
        s.project(q, true, &|| false),
        Err(GpuError::ShuttingDown)
    ));
    assert_eq!(small.stats().gpu_reserved, 0);
    assert_eq!(c.stats().gpu_reserved, 0);
}
#[test]
#[ignore]
fn native_dx12() {
    run(Backend::Dx12, false)
}
#[test]
#[ignore]
fn native_vulkan() {
    run(Backend::Vulkan, false)
}
#[test]
#[ignore]
fn allow_software() {
    run(Backend::Vulkan, true)
}
