//! Rotated sources: patient/voxel round trips carry floating point noise. Exact
//! voxel centers and half-pixel ties must not depend on the sign of that noise.
use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3, VoxelCoord as V};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{
    Builder,
    Filter::{Nearest, Trilinear},
    Mapping, Volume,
};

const N: usize = 8;
const ORIGIN: (f64, f64, f64) = (-812.3, 644.7, 1203.9);

/// Two unrelated rotations, so no axis is aligned with a patient axis.
fn frame() -> (Vec3, Vec3, Vec3) {
    let (s, c) = 0.3f64.sin_cos();
    let (t, d) = 0.7f64.sin_cos();
    let x = Vec3::new(c, s * d, s * t);
    let y = Vec3::new(-s, c * d, c * t);
    (x, y, x.cross(y))
}

/// Value equals the column index; column `hole` is padding.
fn volume(hole: Option<u16>) -> Volume {
    let (x, y, n) = frame();
    let o = P::new(ORIGIN.0, ORIGIN.1, ORIGIN.2);
    let planes: Vec<_> = (0..N)
        .map(|k| {
            let origin = o + n * (k as f64 * 1.3);
            ImagePlane::new(origin, x, y, S::new(0.7, 0.7), N as u32, N as u32).unwrap()
        })
        .collect();
    let ram = ResourceManager::new(ResourceLimits::new(ByteCount::mib(4)));
    let mut b = Builder::new(&ram, &planes, &|| false).unwrap();
    let data: Vec<u16> = (0..N * N).map(|i| (i % N) as u16).collect();
    let m = Mapping {
        padding: hole.map(|h| (i32::from(h), i32::from(h))),
        ..Mapping::IDENTITY
    };
    while let Some(k) = b.next_index() {
        b.push(k, &data, m, &|| false).unwrap();
    }
    b.finish().unwrap()
}

#[test]
fn voxel_centres_ignore_padded_neighbours() {
    let v = volume(Some(4));
    let mut lost = 0;
    for k in 0..N {
        for j in 0..N {
            for i in (0..N).filter(|&i| i != 4) {
                let p = v
                    .geometry()
                    .voxel_to_patient(V::new(i as f64, j as f64, k as f64));
                if v.sample(p, Trilinear) != Some(i as f64) {
                    lost += 1;
                }
            }
        }
    }
    assert_eq!(lost, 0, "voxel centers lost or altered");
}

#[test]
fn nearest_half_rounds_up_on_rotated_source() {
    let v = volume(None);
    let mut down = 0;
    for k in 0..N {
        for j in 0..N {
            for i in 0..N - 1 {
                let p = v
                    .geometry()
                    .voxel_to_patient(V::new(i as f64 + 0.5, j as f64, k as f64));
                if v.sample(p, Nearest) != Some((i + 1) as f64) {
                    down += 1;
                }
            }
        }
    }
    assert_eq!(down, 0, "half-pixel ties rounded down");
}

/// Same tie, reached through the incremental path of `reslice`.
#[test]
fn reslice_half_offset_rounds_up() {
    let v = volume(None);
    let (x, y, _) = frame();
    let origin = v.geometry().voxel_to_patient(V::new(0.5, 0., 3.));
    let plane = ImagePlane::new(origin, x, y, S::new(0.7, 0.7), N as u32, N as u32 - 1).unwrap();
    let s = v.reslice(plane, Nearest, &|| false).unwrap();
    let down = s
        .values()
        .iter()
        .enumerate()
        .filter(|&(i, &value)| value != (i % (N - 1) + 1) as f64)
        .count();
    assert_eq!(down, 0, "half-pixel ties rounded down");
}

/// Source stacked against +Z: order and coordinates follow the physical normal.
#[test]
fn negative_normal_source() {
    let (x, y) = (Vec3::new(0., 1., 0.), Vec3::new(1., 0., 0.));
    let planes = [0., 1., 2.]
        .map(|z| ImagePlane::new(P::new(0., 0., z), x, y, S::new(1., 1.), 2, 2).unwrap());
    let ram = ResourceManager::new(ResourceLimits::new(ByteCount::mib(1)));
    let mut b = Builder::new(&ram, &planes, &|| false).unwrap();
    for expected in [2, 1, 0] {
        assert_eq!(b.next_index(), Some(expected));
        let base = expected as u16 * 10;
        let data = [base, base + 1, base + 2, base + 3];
        b.push(expected, &data, Mapping::IDENTITY, &|| false)
            .unwrap();
    }
    let v = b.finish().unwrap();
    assert_eq!(v.geometry().normal(), Vec3::new(0., 0., -1.));
    // Column runs along +Y, row along +X.
    assert_eq!(v.sample(P::new(1., 0., 2.), Nearest), Some(22.));
    assert_eq!(v.sample(P::new(0., 1., 0.), Trilinear), Some(1.));
    assert_eq!(v.sample(P::new(0., 0., 0.5), Trilinear), Some(5.));
}
