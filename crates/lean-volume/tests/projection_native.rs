//! The incremental path must be available exactly when it equals the general one.
use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Builder, Mapping, Volume, projection::*};
use std::sync::Arc;

const N: usize = 16;
const NZ: usize = 40;

fn rotated() -> (Vec3, Vec3) {
    let (s, c) = 0.3f64.sin_cos();
    let (t, d) = 0.7f64.sin_cos();
    (Vec3::new(c, s * d, s * t), Vec3::new(-s, c * d, c * t))
}

/// Source plane k of a stack with axes `x`, `y`, tilted by `shear` mm per slice.
fn source(x: Vec3, y: Vec3, shear: f64, k: usize) -> ImagePlane {
    let step = x.cross(y) * 1.3 + x * shear;
    let origin = P::new(-812.3, 644.7, 1203.9) + step * k as f64;
    ImagePlane::new(origin, x, y, S::new(0.7, 0.7), N as u32, N as u32).unwrap()
}

/// Seeded noise with a padded column, so ties and empty samples both occur.
fn volume(ram: &Arc<ResourceManager>, x: Vec3, y: Vec3, shear: f64) -> Volume {
    let planes: Vec<_> = (0..NZ).map(|k| source(x, y, shear, k)).collect();
    let mut b = Builder::new(ram, &planes, &|| false).unwrap();
    let mut seed = 1u32;
    while let Some(k) = b.next_index() {
        let data: Vec<u16> = (0..N * N)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if i % N == 4 {
                    9999
                } else {
                    (seed >> 26) as u16
                }
            })
            .collect();
        let m = Mapping {
            padding: Some((9999, 9999)),
            ..Mapping::IDENTITY
        };
        b.push(k, &data, m, &|| false).unwrap();
    }
    b.finish().unwrap()
}

fn ram() -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::mib(8)))
}

fn assert_sweep_equals_general(x: Vec3, y: Vec3) {
    let ram = ram();
    let v = volume(&ram, x, y, 0.);
    let g = v.geometry();
    for mode in [Mode::Mip, Mode::MinIp] {
        for radius in [1, 7] {
            let mut sweep = NativeSweep::new(&v, mode, radius, &|| false).expect("unsheared stack");
            for k in (0..NZ).chain((0..NZ).rev()).chain([20, 3, 39, 0, 21]) {
                let fast = sweep.at(k, &|| false).unwrap();
                let settings = Settings {
                    mode,
                    depth: Depth::Millimeters(2. * radius as f64 * g.normal_spacing()),
                    ..Default::default()
                };
                let general = v.project(*fast.plane(), settings, &|| false).unwrap();
                for (i, (a, b)) in fast.values().iter().zip(general.values()).enumerate() {
                    assert!(
                        a == b || a.is_nan() && b.is_nan(),
                        "{mode:?} r={radius} k={k} pixel {i}: {a} {b}"
                    );
                }
            }
        }
    }
}

#[test]
fn rotated_unsheared_stack() {
    let (x, y) = rotated();
    assert_sweep_equals_general(x, y);
}

#[test]
fn negative_normal_stack() {
    assert_sweep_equals_general(Vec3::new(0., 1., 0.), Vec3::new(1., 0., 0.));
}

#[test]
fn real_tilt_is_still_refused() {
    let (x, y) = rotated();
    // 1e-6 mm per slice is far outside the sampler's 1e-9 voxel rule.
    for shear in [1e-6, 0.25] {
        let v = volume(&ram(), x, y, shear);
        assert!(matches!(
            NativeSweep::new(&v, Mode::Mip, 1, &|| false),
            Err(ProjectionError::UnsupportedGrid)
        ));
    }
}

#[test]
fn refused_output_keeps_the_sweep_usable() {
    let (x, y) = (Vec3::new(1., 0., 0.), Vec3::new(0., 1., 0.));
    let roomy = ram();
    let v = volume(&roomy, x, y, 0.);
    let expected: Vec<String> = [12, 9]
        .map(|k| {
            let mut fresh = NativeSweep::new(&v, Mode::Mip, 3, &|| false).unwrap();
            format!("{:?}", fresh.at(k, &|| false).unwrap().values())
        })
        .into();
    // Room for the volume, the winner indices and two results, not a third.
    let limit = roomy.snapshot().reserved.as_bytes() + (N * N * (2 + 8 * 2)) as u64;
    drop(v);
    let tight = ResourceManager::new(ResourceLimits::new(ByteCount::new(limit)));
    let v = volume(&tight, x, y, 0.);
    let mut sweep = NativeSweep::new(&v, Mode::Mip, 3, &|| false).unwrap();
    let a = sweep.at(10, &|| false).unwrap();
    let b = sweep.at(11, &|| false).unwrap();
    assert!(matches!(
        sweep.at(12, &|| false),
        Err(ProjectionError::Core(lean_volume::Error::Buffer(_)))
    ));
    drop((a, b));
    for (k, want) in [12, 9].into_iter().zip(expected) {
        let got = sweep.at(k, &|| false).unwrap();
        assert_eq!(format!("{:?}", got.values()), want);
    }
}
