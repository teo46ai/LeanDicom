use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3, VoxelCoord as V};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager as R};
use lean_volume::{
    Axis, Builder, Error,
    Filter::{Nearest, Trilinear},
    Mapping, Volume, centered,
};
use std::{cell::Cell, sync::Arc};
fn ram() -> Arc<R> {
    R::new(ResourceLimits::new(ByteCount::mib(4)))
}
fn plane(z: i32) -> ImagePlane {
    ImagePlane::new(
        P::new(10. + z as f64 * 0.25, 20., 30. + z as f64 * 2.),
        Vec3::new(1., 0., 0.),
        Vec3::new(0., 1., 0.),
        S::new(1., 0.5),
        4,
        5,
    )
    .unwrap()
}
fn inputs() -> [ImagePlane; 3] {
    [plane(2), plane(0), plane(1)]
}
fn volume(r: &Arc<R>) -> Volume {
    let mut b = Builder::new(r, &inputs(), &|| false).unwrap();
    for (k, index) in [1, 2, 0].into_iter().enumerate() {
        assert_eq!(b.next_index(), Some(index));
        let pixels: Vec<i16> = (0..20)
            .map(|i| (i % 5 + 10 * (i / 5) + 100 * k) as i16 - 125)
            .collect();
        b.push(
            index,
            &pixels,
            Mapping {
                signed: true,
                ..Mapping::IDENTITY
            },
            &|| false,
        )
        .unwrap();
    }
    b.finish().unwrap()
}
#[test]
fn sorted_shear_and_per_axis_spacing() {
    let v = volume(&ram());
    for k in 0..3 {
        for j in 0..4 {
            for i in 0..5 {
                let p = P::new(
                    10. + i as f64 * 0.5 + k as f64 * 0.25,
                    20. + j as f64,
                    30. + k as f64 * 2.,
                );
                for f in [Nearest, Trilinear] {
                    assert_eq!(v.sample(p, f), Some((i + 10 * j + 100 * k - 125) as f64))
                }
            }
        }
    }
}
#[test]
fn oblique_affine_field() {
    let v = volume(&ram());
    let a = 0.5f64.sqrt();
    let p = ImagePlane::new(
        P::new(10.75, 21., 31.),
        Vec3::new(a, 0., a),
        Vec3::new(0., 1., 0.),
        S::new(0.25, 0.125),
        5,
        9,
    )
    .unwrap();
    let s = v.reslice(p, Trilinear, &|| false).unwrap();
    for (i, &x) in s.values().iter().enumerate() {
        let t = (i % 9) as f64 * a * 0.125;
        let k = (1. + t) / 2.;
        let expected =
            (0.75 + t - 0.25 * k) * 2. + 10. * (1. + (i / 9) as f64 * 0.25) + 100. * k - 125.;
        assert!((x - expected).abs() < 1e-10);
    }
}
#[test]
fn three_views_share_patient_center() {
    let v = volume(&ram());
    for (a, dx, dy) in [
        (Axis::Axial, 1., 5.),
        (Axis::Sagittal, 5., -24.875),
        (Axis::Coronal, 1., -24.875),
    ] {
        let p = centered(a, P::new(11.25, 21., 32.), S::new(0.5, 0.5), 3, 3).unwrap();
        let s = v.reslice(p, Trilinear, &|| false).unwrap();
        assert_eq!(s.values()[4], -13.);
        assert_eq!(s.values()[5], -13. + dx);
        assert_eq!(s.values()[7], -13. + dy);
    }
}
#[test]
fn boundaries_and_ties() {
    let v = volume(&ram());
    assert_eq!(v.sample_voxel(V::new(0.5, 0.5, 0.5), Nearest), Some(-14.));
    for x in [-0.000002, 4.000002, f64::NAN, f64::INFINITY] {
        assert_eq!(v.sample_voxel(V::new(x, 0., 0.), Nearest), None)
    }
    assert_eq!(
        v.sample_voxel(V::new(-0.0000005, 0., 0.), Trilinear),
        Some(-125.)
    );
    let p = centered(Axis::Axial, P::new(10., 20., 30.), S::new(1., 1.), 1, 3).unwrap();
    let s = v.reslice(p, Nearest, &|| false).unwrap();
    assert!(s.values()[0].is_nan());
    assert_eq!(s.values()[1], -125.);
}
#[test]
fn per_slice_mapping_and_padding() {
    let mut b = Builder::new(&ram(), &[plane(0), plane(1)], &|| false).unwrap();
    let mut data = [65535u16; 20];
    data[1] = 20;
    b.push(
        0,
        &data,
        Mapping {
            padding: Some((10, 20)),
            ..Mapping::IDENTITY
        },
        &|| false,
    )
    .unwrap();
    b.push(
        1,
        &[-32768i16; 20],
        Mapping {
            signed: true,
            slope: -2.,
            intercept: 1.,
            padding: None,
        },
        &|| false,
    )
    .unwrap();
    let v = b.finish().unwrap();
    assert_eq!(v.sample_voxel(V::new(0., 0., 0.5), Trilinear), Some(65536.));
    assert_eq!(v.sample_voxel(V::new(0.1, 0., 0.5), Trilinear), None);
    assert_eq!(v.sample_voxel(V::new(1., 0., 1.), Trilinear), Some(65537.));
}
#[test]
fn incomplete_and_invalid() {
    let mut b = Builder::new(&ram(), &inputs(), &|| false).unwrap();
    for m in [
        Mapping {
            slope: 0.,
            ..Mapping::IDENTITY
        },
        Mapping {
            intercept: f64::NAN,
            ..Mapping::IDENTITY
        },
        Mapping {
            slope: f64::MAX,
            ..Mapping::IDENTITY
        },
    ] {
        assert!(matches!(
            b.push(1, &[0; 20], m, &|| false),
            Err(Error::InvalidCalibration)
        ));
    }
    for (idx, len) in [(0, 20), (1, 19), (1, 21)] {
        assert!(matches!(
            b.push(idx, &vec![0; len], Mapping::IDENTITY, &|| false),
            Err(Error::BadSlice)
        ))
    }
    assert!(matches!(
        b.push(1, &[-1; 20], Mapping::IDENTITY, &|| false),
        Err(Error::OutOfRange)
    ));
    assert!(matches!(b.finish(), Err(Error::Incomplete)));
}
#[test]
fn irregular_rejected() {
    for p in [
        [plane(0), plane(1), plane(3)],
        [plane(0), plane(1), plane(1)],
    ] {
        assert!(matches!(
            Builder::new(&ram(), &p, &|| false),
            Err(Error::Geometry(_))
        ));
    }
}
#[test]
fn abort_and_release() {
    let r = ram();
    assert!(matches!(
        Builder::new(&r, &inputs(), &|| true),
        Err(Error::Cancelled)
    ));
    let v = volume(&r);
    let before = r.snapshot().reserved;
    let count = Cell::new(0);
    assert!(matches!(
        v.reslice(plane(1), Nearest, &|| {
            count.set(count.get() + 1);
            count.get() == 3
        }),
        Err(Error::Cancelled)
    ));
    assert_eq!(r.snapshot().reserved, before);
    let s = v.reslice(plane(1), Nearest, &|| false).unwrap();
    drop(v);
    assert_eq!(r.snapshot().reserved.as_bytes(), 160);
    drop(s);
    assert!(r.snapshot().reserved.is_zero());
}
#[test]
fn allocation_refusal() {
    let r = R::new(ResourceLimits::new(ByteCount::new(100)));
    assert!(matches!(
        Builder::new(&r, &inputs(), &|| false),
        Err(Error::Buffer(_))
    ));
    assert!(r.snapshot().reserved.is_zero());
    let r = ram();
    let v = volume(&r);
    let base = r.snapshot().reserved;
    let big = centered(
        Axis::Axial,
        v.geometry().volume_center(),
        S::new(1., 1.),
        4096,
        4096,
    )
    .unwrap();
    assert!(matches!(
        v.reslice(big, Nearest, &|| false),
        Err(Error::Buffer(_))
    ));
    assert_eq!(r.snapshot().reserved, base);
}
#[test]
fn singleton_in_plane_and_cancel_retry() {
    let planes =
        [0., 1.].map(|z| centered(Axis::Axial, P::new(0., 0., z), S::new(1., 1.), 1, 1).unwrap());
    let mut b = Builder::new(&ram(), &planes, &|| false).unwrap();
    let n = Cell::new(0);
    assert!(matches!(
        b.push(0, &[12u8], Mapping::IDENTITY, &|| {
            n.set(n.get() + 1);
            n.get() == 3
        }),
        Err(Error::Cancelled)
    ));
    assert_eq!(b.next_index(), Some(0));
    for i in 0..2 {
        b.push(i, &[42u8], Mapping::IDENTITY, &|| false).unwrap()
    }
    assert_eq!(
        b.finish().unwrap().sample(P::new(0., 0., 0.8), Trilinear),
        Some(42.)
    );
}
