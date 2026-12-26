mod fixtures;
use fixtures::*;
use lean_geometry::{PatientPoint as P, PixelSpacing as S};
use lean_volume::{Axis, Builder, Error, Filter, Mapping, centered, projection::*};
use std::cell::Cell;
fn equal(a: &[f64], b: &[f64]) {
    assert_eq!(a.len(), b.len());
    for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
        assert!(x == y || x.is_nan() && y.is_nan(), "{i} {x} {y}")
    }
}
#[test]
fn incremental_both_directions_edges_and_jumps() {
    let v = make(&ram(), 0.);
    for mode in [Mode::Mip, Mode::MinIp] {
        for radius in [0, 1, 3, 10, 16] {
            let mut sweep = NativeSweep::new(&v, mode, radius, &|| false).unwrap();
            for k in (0..17).chain((0..17).rev()).chain([5, 5, 13, 2, 0, 16, 4]) {
                let a = sweep.at(k, &|| false).unwrap();
                let b = if radius == 0 {
                    v.reslice(plane(k as f64, 0.), Filter::Trilinear, &|| false)
                        .unwrap()
                } else {
                    v.project(
                        plane(k as f64, 0.),
                        Settings {
                            mode,
                            depth: Depth::Millimeters(4. * radius as f64),
                            ..Default::default()
                        },
                        &|| false,
                    )
                    .unwrap()
                };
                equal(a.values(), b.values());
                assert!(a.values()[0].is_nan());
            }
        }
    }
}
#[test]
fn partial_slab_both_endpoints_and_calibration() {
    let mut b = Builder::new(&ram(), &[plane(0., 0.), plane(1., 0.)], &|| false).unwrap();
    for k in 0..2 {
        b.push(
            k,
            &[10; 63],
            Mapping {
                slope: if k == 0 { -1. } else { 3. },
                ..Mapping::IDENTITY
            },
            &|| false,
        )
        .unwrap()
    }
    let v = b.finish().unwrap();
    for (mode, want) in [(Mode::Mip, 20.), (Mode::MinIp, 0.)] {
        let s = v
            .project(
                plane(0.5, 0.),
                Settings {
                    mode,
                    depth: Depth::Millimeters(1.),
                    ..Default::default()
                },
                &|| false,
            )
            .unwrap();
        assert!(s.values().iter().all(|&x| x == want));
    }
}
#[test]
fn full_depth_and_outside() {
    let v = make(&ram(), 0.);
    let full = Settings {
        depth: Depth::Full,
        ..Default::default()
    };
    let a = v.project(plane(-100., 0.), full, &|| false).unwrap();
    let b = v.project(plane(8., 0.), full, &|| false).unwrap();
    equal(a.values(), b.values());
    assert!(a.values()[1].is_finite());
    let c = v
        .project(plane(-100., 0.), Settings::default(), &|| false)
        .unwrap();
    assert!(c.values().iter().all(|x| x.is_nan()));
}
#[test]
fn patient_axes_and_tilt() {
    let v = make(&ram(), 0.25);
    assert!(matches!(
        NativeSweep::new(&v, Mode::Mip, 1, &|| false),
        Err(ProjectionError::UnsupportedGrid)
    ));
    for axis in [Axis::Axial, Axis::Coronal, Axis::Sagittal] {
        let center = P::new(6., 6., 16.);
        let p = centered(axis, center, S::new(1., 1.), 1, 1).unwrap();
        for mode in [Mode::Mip, Mode::MinIp] {
            let out = v
                .project(
                    p,
                    Settings {
                        depth: Depth::Millimeters(8.),
                        mode,
                        ..Default::default()
                    },
                    &|| false,
                )
                .unwrap();
            let step = if matches!(axis, Axis::Sagittal) { 1 } else { 2 };
            let samples = (-4..=4)
                .step_by(step)
                .filter_map(|t| v.sample(center + p.normal() * t as f64, Filter::Trilinear));
            let want = samples
                .reduce(if matches!(mode, Mode::Mip) {
                    f64::max
                } else {
                    f64::min
                })
                .unwrap();
            assert_eq!(out.values()[0], want);
        }
    }
}
#[test]
fn cancellation_and_resume() {
    let r = ram();
    let v = make(&r, 0.);
    let base = r.snapshot().reserved;
    let n = Cell::new(0);
    let stop = || {
        n.set(n.get() + 1);
        n.get() == 5
    };
    assert!(matches!(
        v.project(plane(8., 0.), Settings::default(), &stop),
        Err(ProjectionError::Core(Error::Cancelled))
    ));
    assert_eq!(base, r.snapshot().reserved);
    let mut a = NativeSweep::new(&v, Mode::Mip, 5, &|| false).unwrap();
    let held = a.at(6, &|| false).unwrap();
    let old = held.values().to_vec();
    n.set(2);
    assert!(matches!(
        a.at(7, &stop),
        Err(ProjectionError::Core(Error::Cancelled))
    ));
    equal(&old, held.values());
    let b = a.at(4, &|| false).unwrap();
    equal(
        b.values(),
        v.project(plane(4., 0.), Settings::default(), &|| false)
            .unwrap()
            .values(),
    );
    drop((a, b, held));
    assert_eq!(base, r.snapshot().reserved);
    drop(v);
    assert!(r.snapshot().reserved.is_zero());
}
#[test]
fn bad_settings_and_memory() {
    let r = ram();
    let v = make(&r, 0.);
    let before = r.snapshot().reserved;
    for step in [0.249, 4.1, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            v.project(
                plane(0., 0.),
                Settings {
                    step,
                    ..Default::default()
                },
                &|| false
            ),
            Err(ProjectionError::InvalidSettings)
        ))
    }
    for x in [0., -1., f64::NAN, f64::INFINITY] {
        assert!(matches!(
            v.project(
                plane(0., 0.),
                Settings {
                    depth: Depth::Millimeters(x),
                    ..Default::default()
                },
                &|| false
            ),
            Err(ProjectionError::InvalidSettings)
        ))
    }
    let p = centered(Axis::Axial, P::default(), S::new(1., 1.), 4096, 4096).unwrap();
    assert!(matches!(
        v.project(p, Settings::default(), &|| false),
        Err(ProjectionError::Core(Error::Buffer(_)))
    ));
    assert_eq!(before, r.snapshot().reserved);
}
#[test]
fn overlong_ray_is_explicit_error() {
    let p: Vec<_> = (0..2050)
        .map(|k| centered(Axis::Axial, P::new(0., 0., k as f64), S::new(1., 1.), 1, 1).unwrap())
        .collect();
    let mut b = Builder::new(&ram(), &p, &|| false).unwrap();
    for k in 0..p.len() {
        b.push(k, &[1], Mapping::IDENTITY, &|| false).unwrap()
    }
    let v = b.finish().unwrap();
    assert!(matches!(
        v.project(
            p[0],
            Settings {
                step: 0.25,
                depth: Depth::Full,
                ..Default::default()
            },
            &|| false
        ),
        Err(ProjectionError::SampleLimit)
    ));
}

#[test]
fn oblique_nearest_keeps_09a_half_step_rule() {
    use lean_geometry::{ImagePlane, Vec3};
    let v = make(&ram(), 0.);
    let u = Vec3::new(0.8, 0., 0.6);
    let w = Vec3::new(0., 1., 0.);
    let p = ImagePlane::new(
        P::new(5.123, 5.907, 15.137) + u * (-6.) + w * (-7.5),
        u,
        w,
        S::new(1.25, 0.75),
        13,
        17,
    )
    .unwrap();
    let s = v
        .project(
            p,
            Settings {
                mode: Mode::Mip,
                depth: Depth::Full,
                step: 0.25,
                filter: Filter::Nearest,
            },
            &|| false,
        )
        .unwrap();
    // Reference ray 53100: original lround sees 64, half-step normalization sees 79.
    assert_eq!(s.values()[60], 79.);
}
