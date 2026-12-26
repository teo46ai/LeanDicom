//! Deterministic stress test: fixed-seed LCG, no external crate.
//! Each run produces the same geometries and the same error statistics.
use lean_geometry::*;

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next()
    }
}

/// First two columns of the Z(a) Y(b) X(c) transform: perpendicular and unit.
fn rotation_axes(a: f64, b: f64, c: f64) -> (Vec3, Vec3) {
    let (sa, ca, sb, cb, sc, cc) = (a.sin(), a.cos(), b.sin(), b.cos(), c.sin(), c.cos());
    let x = Vec3::new(ca * cb, sa * cb, -sb);
    let y = Vec3::new(ca * sb * sc - sa * cc, sa * sb * sc + ca * cc, cb * sc);
    (x, y)
}

#[test]
fn voxel_roundtrip_stress() {
    let mut rng = Lcg(0x5EED_1234_ABCD_0001);
    let (mut max_err, mut sum_err, mut count) = (0.0f64, 0.0f64, 0usize);
    let (mut max_pix, mut sum_pix, mut pix_count) = (0.0f64, 0.0f64, 0usize);
    for _ in 0..1000 {
        let tau = std::f64::consts::TAU;
        let (x, y) = rotation_axes(
            rng.range(0.0, tau),
            rng.range(-1.5, 1.5),
            rng.range(0.0, tau),
        );
        let normal = x.cross(y);
        let (sx, sy, sz) = (
            rng.range(0.3, 3.0),
            rng.range(0.3, 3.0),
            rng.range(0.5, 5.0),
        );
        // Gantry shear: in-plane component of the step vector, as multiples of the spacing.
        let step = normal * sz + x * rng.range(-5.0, 5.0) + y * rng.range(-5.0, 5.0);
        let origin = PatientPoint::new(
            rng.range(-300.0, 300.0),
            rng.range(-300.0, 300.0),
            rng.range(-300.0, 300.0),
        );
        let (rows, cols) = (
            64 + (rng.next() * 448.0) as u32,
            64 + (rng.next() * 448.0) as u32,
        );
        let nz = 3 + (rng.next() * 40.0) as usize;
        let planes: Vec<ImagePlane> = (0..nz)
            .map(|k| {
                ImagePlane::new(
                    origin + step * k as f64,
                    x,
                    y,
                    PixelSpacing::new(sy, sx),
                    rows,
                    cols,
                )
                .unwrap()
            })
            .collect();
        let g = analyze_stack(&planes)
            .expect("a well-conditioned stack must be valid")
            .geometry;
        for _ in 0..20 {
            let v = VoxelCoord::new(
                rng.range(-5.0, f64::from(cols) + 5.0),
                rng.range(-5.0, f64::from(rows) + 5.0),
                rng.range(-2.0, nz as f64 + 2.0),
            );
            let b = g.patient_to_voxel(g.voxel_to_patient(v)).unwrap();
            let e = ((b.i - v.i).powi(2) + (b.j - v.j).powi(2) + (b.k - v.k).powi(2)).sqrt();
            max_err = max_err.max(e);
            sum_err += e;
            count += 1;
        }
        // Pixel path: every 7th slice.
        for p in planes.iter().step_by(7) {
            for _ in 0..20 {
                let q = PixelPoint::new(
                    rng.range(-10.0, f64::from(cols) + 10.0),
                    rng.range(-10.0, f64::from(rows) + 10.0),
                );
                let b = p.patient_to_pixel(p.pixel_to_patient(q)).unwrap();
                let e = (b.col - q.col).hypot(b.row - q.row);
                max_pix = max_pix.max(e);
                sum_pix += e;
                pix_count += 1;
            }
        }
    }
    eprintln!(
        "voxel round-trip: n={count} max={max_err:e} mean={:e} (voxel unit)",
        sum_err / count as f64
    );
    eprintln!(
        "pixel round-trip: n={pix_count} max={max_pix:e} mean={:e} (pixel unit)",
        sum_pix / pix_count as f64
    );
    assert!(count >= 10_000 && pix_count >= 10_000);
    assert!(max_err < 1e-9, "max={max_err}");
    assert!(max_pix < 1e-9, "max={max_pix}");
}

#[test]
fn ill_conditioned_and_invalid_geometries_are_rejected() {
    let mut rng = Lcg(42);
    let sp = PixelSpacing::new(1.0, 1.0);
    let o = PatientPoint::default();
    let mut rejected = 0;
    for _ in 0..1000 {
        let (x, y) = rotation_axes(
            rng.range(0.0, 6.0),
            rng.range(-1.5, 1.5),
            rng.range(0.0, 6.0),
        );
        // y whose perpendicularity is broken by 2e-4.
        let skew = (y + x * 2e-4).try_normalize().unwrap();
        assert_eq!(
            ImagePlane::new(o, x, skew, sp, 8, 8).unwrap_err(),
            PlaneError::NonOrthogonalDirections
        );
        // Norm 1.001.
        assert_eq!(
            ImagePlane::new(o, x * 1.001, y, sp, 8, 8).unwrap_err(),
            PlaneError::NonUnitDirection
        );
        assert_eq!(
            ImagePlane::new(o, x, y, PixelSpacing::new(0.0, 1.0), 8, 8).unwrap_err(),
            PlaneError::InvalidSpacing
        );
        rejected += 3;
    }
    assert_eq!(rejected, 3000);

    // Almost in-plane step: normal spacing below the duplicate threshold.
    let mk = |k: f64, sz: f64| {
        ImagePlane::new(
            PatientPoint::new(100.0 * k, 0.0, sz * k),
            Vec3::X,
            Vec3::Y,
            sp,
            8,
            8,
        )
        .unwrap()
    };
    assert!(matches!(
        analyze_stack(&[mk(0.0, 0.0005), mk(1.0, 0.0005)]),
        Err(GeometryError::DuplicateSlice { .. })
    ));
    // Unaligned slice stack (step in the plane): normal spacing is zero.
    let flat = |k: f64| {
        ImagePlane::new(
            PatientPoint::new(10.0 * k, 0.0, 0.0),
            Vec3::X,
            Vec3::Y,
            sp,
            8,
            8,
        )
        .unwrap()
    };
    assert!(matches!(
        analyze_stack(&[flat(0.0), flat(1.0), flat(2.0)]),
        Err(GeometryError::DuplicateSlice { .. })
    ));
}

#[test]
fn stress_is_deterministic() {
    let run = || {
        let mut rng = Lcg(7);
        (0..100).map(|_| rng.next()).sum::<f64>()
    };
    assert_eq!(run().to_bits(), run().to_bits());
}
