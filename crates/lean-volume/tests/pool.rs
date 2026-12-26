mod fixtures;
use fixtures::{make, plane, ram};
use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3};
use lean_resources::ByteCount;
use lean_volume::{
    Axis, Builder, Error, Filter, Mapping, centered,
    projection::{pool::*, *},
};
use std::sync::{Arc, atomic::AtomicBool};
fn flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}
fn grid() -> ImagePlane {
    centered(
        Axis::Axial,
        P::new(5., 6., 16.),
        S::new(0.1, 0.08),
        129,
        159,
    )
    .unwrap()
}
fn same(a: &[f64], b: &[f64]) {
    assert_eq!(a.len(), b.len());
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        assert_eq!(x.to_bits(), y.to_bits(), "pixel {i}")
    }
}
#[test]
fn oblique_padding_tilt_partial_blocks_and_reverse() {
    let mut pool = ProjectionPool::new(4).unwrap();
    let v = Arc::new(make(&ram(), 0.25));
    let p = ImagePlane::new(
        P::new(1., 12., 14.),
        Vec3::new(0.8, 0., 0.6),
        Vec3::new(0., -1., 0.),
        S::new(0.1, 0.08),
        129,
        159,
    )
    .unwrap();
    for plane in [grid(), p] {
        for mode in [Mode::Mip, Mode::MinIp] {
            for filter in [Filter::Trilinear, Filter::Nearest] {
                let s = Settings {
                    mode,
                    filter,
                    depth: Depth::Millimeters(12.5),
                    step: 0.5,
                };
                let reference = v.project(plane, s, &|| false).unwrap();
                let result = pool.project(&v, plane, s, &flag(), 3).unwrap();
                assert_eq!(pool.last_workers(), 3);
                assert!(result.values().iter().any(|x| x.is_finite()));
                same(reference.values(), result.values());
            }
        }
    }
}
#[test]
fn budget_fallback_and_held_output() {
    let r = ram();
    let v = Arc::new(make(&r, 0.));
    let mut pool = ProjectionPool::new(4).unwrap();
    let s = Settings::default();
    let held = v.project(grid(), s, &|| false).unwrap();
    let base = r.snapshot().reserved.as_bytes();
    let output = 159 * 129 * 8;
    let scratch = 4 * 159 * 8;
    for (slots, workers) in [(0, 0), (1, 0), (2, 2), (4, 4)] {
        r.set_hard_limit(ByteCount::new(base + output + slots * scratch));
        let next = pool.project(&v, grid(), s, &flag(), 4).unwrap();
        same(held.values(), next.values());
        assert_eq!(pool.last_workers(), workers);
        assert_eq!(r.snapshot().reserved.as_bytes(), base + output);
        drop(next);
    }
    r.set_hard_limit(ByteCount::new(base + output - 1));
    assert!(matches!(
        pool.project(&v, grid(), s, &flag(), 4),
        Err(PoolError::Projection(ProjectionError::Core(Error::Buffer(
            _
        ))))
    ));
    assert_eq!(r.snapshot().reserved.as_bytes(), base);
    drop((held, v));
    assert!(r.snapshot().reserved.is_zero());
}
#[test]
fn tiny_serial_and_limits() {
    assert!(ProjectionPool::new(0).is_err());
    assert!(ProjectionPool::new(MAX_WORKERS + 1).is_err());
    let mut pool = ProjectionPool::automatic().unwrap();
    let v = Arc::new(make(&ram(), 0.));
    let s = Settings::default();
    assert!(pool.project(&v, grid(), s, &flag(), 0).is_err());
    assert!(matches!(
        pool.project(&v, grid(), s, &Arc::new(AtomicBool::new(true)), 4),
        Err(PoolError::Projection(ProjectionError::Core(
            Error::Cancelled
        )))
    ));
    let p = plane(8., 0.);
    let a = pool.project(&v, p, s, &flag(), 8).unwrap();
    assert_eq!(pool.last_workers(), 0);
    same(a.values(), v.project(p, s, &|| false).unwrap().values());
}
#[test]
fn ray_failure_propagates_before_fresh_job() {
    let r = ram();
    let planes: Vec<_> = (0..2050)
        .map(|k| centered(Axis::Axial, P::new(0., 0., k as f64), S::new(1., 1.), 1, 1).unwrap())
        .collect();
    let mut b = Builder::new(&r, &planes, &|| false).unwrap();
    for i in 0..planes.len() {
        b.push(i, &[1u8], Mapping::IDENTITY, &|| false).unwrap()
    }
    let v = Arc::new(b.finish().unwrap());
    let before = r.snapshot().reserved;
    let mut pool = ProjectionPool::new(3).unwrap();
    let p = centered(Axis::Axial, P::default(), S::new(1., 1.), 17, 17).unwrap();
    let s = Settings {
        step: 0.25,
        depth: Depth::Full,
        ..Default::default()
    };
    assert!(matches!(
        pool.project(&v, p, s, &flag(), 3),
        Err(PoolError::Projection(ProjectionError::SampleLimit))
    ));
    assert_eq!(pool.last_workers(), 3);
    assert_eq!(before, r.snapshot().reserved);
    let a = pool
        .project(
            &v,
            p,
            Settings {
                depth: Depth::Full,
                ..Default::default()
            },
            &flag(),
            3,
        )
        .unwrap();
    assert_eq!(a.values()[144], 1.);
}

/// Every mode, filter and thickness on tilted and oblique geometry, including
/// block counts that do not divide the height and alternating directions.
#[test]
fn matrix_is_bit_identical_to_serial() {
    let mut pool = ProjectionPool::new(5).unwrap();
    for tilt in [0., 0.25, -0.4] {
        let v = Arc::new(make(&ram(), tilt));
        for (u, w) in [
            (Vec3::new(1., 0., 0.), Vec3::new(0., 1., 0.)),
            (Vec3::new(0., 1., 0.), Vec3::new(0., 0., -1.)),
            (Vec3::new(0.6, 0., 0.8), Vec3::new(0., 1., 0.)),
        ] {
            for (rows, z) in [(201, 4.), (130, 16.), (199, 31.)] {
                let p = ImagePlane::new(P::new(1., 2., z), u, w, S::new(0.07, 0.05), rows, 163)
                    .unwrap();
                for depth in [
                    Depth::Full,
                    Depth::Millimeters(0.3),
                    Depth::Millimeters(20.),
                ] {
                    for mode in [Mode::Mip, Mode::MinIp] {
                        for filter in [Filter::Nearest, Filter::Trilinear] {
                            let s = Settings {
                                mode,
                                filter,
                                depth,
                                step: 1.,
                            };
                            let want = v.project(p, s, &|| false).unwrap();
                            for limit in [2, 5] {
                                let got = pool.project(&v, p, s, &flag(), limit).unwrap();
                                same(want.values(), got.values());
                            }
                        }
                    }
                }
            }
        }
    }
}
