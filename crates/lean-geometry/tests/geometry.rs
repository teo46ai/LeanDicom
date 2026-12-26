//! Behavior tests: Rust counterparts of the C++ spatial/mpr/slice_order tests, plus additional
//! scenarios.
use lean_geometry::*;

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}
fn pp(x: f64, y: f64, z: f64) -> PatientPoint {
    PatientPoint::new(x, y, z)
}
fn px(col: f64, row: f64) -> PixelPoint {
    PixelPoint::new(col, row)
}
fn plane(
    o: PatientPoint,
    x: Vec3,
    y: Vec3,
    row: f64,
    col: f64,
    rows: u32,
    cols: u32,
) -> ImagePlane {
    ImagePlane::new(o, x, y, PixelSpacing::new(row, col), rows, cols).unwrap()
}
fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}
fn vclose(a: Vec3, b: Vec3, tol: f64) -> bool {
    (a - b).length() <= tol
}
const S: f64 = std::f64::consts::FRAC_1_SQRT_2;

// ---------------------------------------------------------------- A. Vector

#[test]
fn vector_dot_cross_length() {
    assert_eq!(v(1.0, 2.0, 3.0).dot(v(4.0, -5.0, 6.0)), 12.0);
    assert_eq!(Vec3::X.cross(Vec3::Y), Vec3::Z);
    assert_eq!(Vec3::Y.cross(Vec3::Z), Vec3::X);
    assert_eq!(Vec3::Z.cross(Vec3::X), Vec3::Y);
    assert_eq!(Vec3::Y.cross(Vec3::X), -Vec3::Z);
    let a = v(3.0, 4.0, 12.0);
    assert_eq!(a.length_squared(), 169.0);
    assert_eq!(a.length(), 13.0);
    assert_eq!(a.distance(Vec3::ZERO), 13.0);
    assert_eq!(a + a, a * 2.0);
    assert_eq!(2.0 * a / 2.0, a);
    assert_eq!(a - a, Vec3::ZERO);
}

#[test]
fn vector_normalize_and_nonfinite() {
    let n = v(0.0, 3.0, 4.0).try_normalize().unwrap();
    assert!(vclose(n, v(0.0, 0.6, 0.8), 1e-15));
    assert_eq!(Vec3::ZERO.try_normalize(), None);
    assert_eq!(v(1e-13, 0.0, 0.0).try_normalize(), None);
    assert!(v(1e-11, 0.0, 0.0).try_normalize().is_some());
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!v(bad, 0.0, 0.0).is_finite());
        assert_eq!(v(0.0, bad, 1.0).try_normalize(), None);
    }
    // The squared length overflows: undefined, but there is no panic or NaN leak.
    assert_eq!(v(1e200, 1e200, 0.0).try_normalize(), None);
}

#[test]
fn pixel_spacing_dicom_order_is_row_then_column() {
    let s = PixelSpacing::from_dicom([2.0, 0.5]);
    assert_eq!((s.row, s.column), (2.0, 0.5));
}

// ----------------------------------------------------------- B. Image plane

#[test]
fn axial_plane() {
    let p = plane(pp(1.0, 2.0, 20.0), Vec3::X, Vec3::Y, 1.0, 1.0, 100, 100);
    assert_eq!(p.normal(), Vec3::Z);
    assert_eq!(p.pixel_to_patient(px(10.0, 5.0)), pp(11.0, 7.0, 20.0));
    assert_eq!(p.center(), pp(50.5, 51.5, 20.0));
}

#[test]
fn sagittal_plane_anisotropic() {
    // x = +Y (posterior), y = +Z (superior); normal +X.
    let p = plane(pp(30.0, 0.0, 0.0), Vec3::Y, Vec3::Z, 2.0, 0.5, 100, 100);
    assert_eq!(p.normal(), Vec3::X);
    // col 4 * 0.5 mm -> y=2; row 3 * 2 mm -> z=6
    assert_eq!(p.pixel_to_patient(px(4.0, 3.0)), pp(30.0, 2.0, 6.0));
}

#[test]
fn coronal_plane() {
    let p = plane(pp(0.0, 5.0, 100.0), Vec3::X, -Vec3::Z, 3.0, 2.0, 50, 60);
    assert_eq!(p.normal(), Vec3::Y);
    assert_eq!(p.pixel_to_patient(px(2.0, 3.0)), pp(4.0, 5.0, 91.0));
}

#[test]
fn oblique_plane() {
    let p = plane(pp(0.0, 0.0, 0.0), Vec3::X, v(0.0, S, S), 1.0, 1.0, 10, 10);
    assert!(vclose(p.normal(), v(0.0, -S, S), 1e-15));
    let q = p.pixel_to_patient(px(0.0, 10.0));
    assert!(vclose(q.0, v(0.0, 10.0 * S, 10.0 * S), 1e-12));
}

#[test]
fn reversed_direction_flips_normal_sign_and_distance() {
    let p = plane(pp(0.0, 0.0, 20.0), -Vec3::X, Vec3::Y, 1.0, 1.0, 10, 10);
    assert_eq!(p.normal(), -Vec3::Z);
    assert_eq!(p.pixel_to_patient(px(3.0, 0.0)), pp(-3.0, 0.0, 20.0));
    assert_eq!(p.signed_distance_to_plane(pp(0.0, 0.0, 25.0)), Some(-5.0));
    assert_eq!(p.distance_to_plane(pp(0.0, 0.0, 25.0)), Some(5.0));
}

#[test]
fn signed_distance_and_projection() {
    let p = plane(pp(0.0, 0.0, 20.0), Vec3::X, Vec3::Y, 1.0, 1.0, 100, 100);
    assert_eq!(p.signed_distance_to_plane(pp(5.0, 5.0, 25.0)), Some(5.0));
    assert_eq!(p.signed_distance_to_plane(pp(5.0, 5.0, 15.0)), Some(-5.0));
    let pr = p.project(pp(3.0, 4.0, 99.0)).unwrap();
    assert!(near(pr.pixel.col, 3.0, 1e-12) && near(pr.pixel.row, 4.0, 1e-12));
    assert!(near(pr.signed_distance_mm, 79.0, 1e-12));
    // Out-of-plane part is discarded, but out-of-bounds pixels are not clipped.
    let out = p.patient_to_pixel(pp(-7.0, 250.0, 0.0)).unwrap();
    assert_eq!(out, px(-7.0, 250.0));
    assert!(!p.contains_image_area(out));
}

#[test]
fn corners_center_and_bounds_distinguish_centers_from_edges() {
    let p = plane(pp(0.0, 0.0, 20.0), Vec3::X, Vec3::Y, 2.0, 1.0, 4, 10);
    assert_eq!(p.center_pixel(), px(4.5, 1.5));
    assert_eq!(p.center(), pp(4.5, 3.0, 20.0));
    assert_eq!(
        p.corners(),
        [
            pp(0.0, 0.0, 20.0),
            pp(9.0, 0.0, 20.0),
            pp(9.0, 6.0, 20.0),
            pp(0.0, 6.0, 20.0)
        ]
    );
    assert_eq!(
        p.outer_corners(),
        [
            pp(-0.5, -1.0, 20.0),
            pp(9.5, -1.0, 20.0),
            pp(9.5, 7.0, 20.0),
            pp(-0.5, 7.0, 20.0)
        ]
    );
    assert!(p.contains_pixel_center(px(9.0, 3.0)));
    assert!(!p.contains_pixel_center(px(9.0001, 3.0)));
    assert!(!p.contains_pixel_center(px(-0.25, 0.0)));
    assert!(p.contains_image_area(px(-0.5, -0.5)) && p.contains_image_area(px(9.5, 3.5)));
    assert!(!p.contains_image_area(px(9.5001, 0.0)));
}

#[test]
fn pixel_roundtrip_all_orientations() {
    let planes = [
        plane(pp(-12.5, 40.0, 7.25), Vec3::X, Vec3::Y, 0.7, 0.9, 512, 512),
        plane(pp(30.0, -4.0, 9.0), Vec3::Y, Vec3::Z, 2.0, 0.5, 100, 80),
        plane(pp(0.0, 5.0, 100.0), Vec3::X, -Vec3::Z, 3.0, 2.0, 50, 60),
        plane(pp(1.0, 1.0, 1.0), -Vec3::X, v(0.0, S, S), 1.5, 0.25, 33, 77),
    ];
    for p in planes {
        for q in [
            px(0.0, 0.0),
            px(12.3, 4.56),
            px(-3.0, 600.0),
            px(79.0, 99.0),
        ] {
            let back = p.patient_to_pixel(p.pixel_to_patient(q)).unwrap();
            assert!(
                near(back.col, q.col, 1e-9) && near(back.row, q.row, 1e-9),
                "{q:?} {back:?}"
            );
        }
    }
}

#[test]
fn plane_validation_errors() {
    let mk = |o, x, y, row, col, rows, cols| {
        ImagePlane::new(o, x, y, PixelSpacing::new(row, col), rows, cols)
    };
    let o = pp(0.0, 0.0, 0.0);
    assert!(mk(o, Vec3::X, Vec3::Y, 1.0, 1.0, 2, 2).is_ok());
    assert_eq!(
        mk(o, Vec3::X, Vec3::Y, 0.0, 1.0, 2, 2).unwrap_err(),
        PlaneError::InvalidSpacing
    );
    assert_eq!(
        mk(o, Vec3::X, Vec3::Y, 1.0, -1.0, 2, 2).unwrap_err(),
        PlaneError::InvalidSpacing
    );
    assert_eq!(
        mk(o, Vec3::X, Vec3::Y, 1.0, 1.0, 0, 2).unwrap_err(),
        PlaneError::InvalidDimensions
    );
    assert_eq!(
        mk(o, Vec3::X, Vec3::Y, 1.0, 1.0, 2, 0).unwrap_err(),
        PlaneError::InvalidDimensions
    );
    assert_eq!(
        mk(o, Vec3::X, Vec3::X, 1.0, 1.0, 2, 2).unwrap_err(),
        PlaneError::NonOrthogonalDirections
    );
    assert_eq!(
        mk(o, Vec3::X * 2.0, Vec3::Y, 1.0, 1.0, 2, 2).unwrap_err(),
        PlaneError::NonUnitDirection
    );
    assert_eq!(
        mk(o, Vec3::X, Vec3::ZERO, 1.0, 1.0, 2, 2).unwrap_err(),
        PlaneError::NonUnitDirection
    );
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            mk(pp(0.0, 0.0, bad), Vec3::X, Vec3::Y, 1.0, 1.0, 2, 2).unwrap_err(),
            PlaneError::NonFinite
        );
        assert_eq!(
            mk(o, v(bad, 0.0, 0.0), Vec3::Y, 1.0, 1.0, 2, 2).unwrap_err(),
            PlaneError::NonFinite
        );
        assert_eq!(
            mk(o, Vec3::X, Vec3::Y, bad, 1.0, 2, 2).unwrap_err(),
            PlaneError::NonFinite
        );
        assert_eq!(
            mk(o, Vec3::X, Vec3::Y, 1.0, bad, 2, 2).unwrap_err(),
            PlaneError::NonFinite
        );
    }
}

#[test]
fn plane_tolerance_boundaries_are_strict() {
    let mk = |x: Vec3, y: Vec3| {
        ImagePlane::new(pp(0.0, 0.0, 0.0), x, y, PixelSpacing::new(1.0, 1.0), 2, 2)
    };
    // Norm: |n-1| < 1e-4
    assert!(mk(v(1.00009, 0.0, 0.0), Vec3::Y).is_ok());
    assert!(mk(v(0.99991, 0.0, 0.0), Vec3::Y).is_ok());
    assert_eq!(
        mk(v(1.00011, 0.0, 0.0), Vec3::Y).unwrap_err(),
        PlaneError::NonUnitDirection
    );
    assert_eq!(
        mk(v(0.99989, 0.0, 0.0), Vec3::Y).unwrap_err(),
        PlaneError::NonUnitDirection
    );
    // Perpendicular: |dot| < 1e-4
    let tilt = |e: f64| v(e, (1.0 - e * e).sqrt(), 0.0);
    assert!(mk(Vec3::X, tilt(9e-5)).is_ok());
    assert_eq!(
        mk(Vec3::X, tilt(1.1e-4)).unwrap_err(),
        PlaneError::NonOrthogonalDirections
    );
}

#[test]
fn plane_with_slightly_nonunit_directions_still_roundtrips() {
    // Norms differ from 1 by less than 1e-4; the Gram-based inverse is still the exact inverse.
    let p = plane(
        pp(1.0, 2.0, 3.0),
        v(1.00008, 0.0, 0.0),
        v(0.00004, 0.99992, 0.0),
        0.8,
        1.2,
        50,
        50,
    );
    let q = px(17.25, 31.5);
    let b = p.patient_to_pixel(p.pixel_to_patient(q)).unwrap();
    assert!(near(b.col, q.col, 1e-10) && near(b.row, q.row, 1e-10));
}

#[test]
fn plane_nonfinite_queries_return_none() {
    let p = plane(pp(0.0, 0.0, 0.0), Vec3::X, Vec3::Y, 1.0, 1.0, 2, 2);
    for bad in [f64::NAN, f64::INFINITY] {
        assert_eq!(p.patient_to_pixel(pp(bad, 0.0, 0.0)), None);
        assert_eq!(p.signed_distance_to_plane(pp(0.0, bad, 0.0)), None);
        assert_eq!(p.distance_to_plane(pp(0.0, 0.0, bad)), None);
    }
    // Finite, but the result overflows.
    assert_eq!(
        p.distance_to_plane(pp(1e308, 1e308, 1e308))
            .map(f64::is_finite),
        Some(true)
    );
    let huge = plane(pp(-1e308, 0.0, 0.0), Vec3::X, Vec3::Y, 1.0, 1.0, 2, 2);
    assert_eq!(huge.patient_to_pixel(pp(1e308, 0.0, 0.0)), None);
}

// ---------------------------------------------------------------- C. Stack

fn ref_plane(z: i32) -> ImagePlane {
    let z = f64::from(z);
    plane(
        pp(10.0 + 0.25 * z, 20.0, 30.0 + 3.0 * z),
        Vec3::X,
        Vec3::Y,
        2.0,
        0.5,
        9,
        7,
    )
}
fn ref_stack() -> Vec<ImagePlane> {
    [3, 0, 4, 1, 2].into_iter().map(ref_plane).collect()
}

#[test]
fn mandatory_reference_scenario() {
    let planes = ref_stack();
    let a = analyze_stack(&planes).unwrap();
    assert_eq!(a.order, [1, 3, 4, 0, 2]);
    let g = a.geometry;
    assert!(vclose(g.step(), v(0.25, 0.0, 3.0), 1e-12));
    assert!(near(g.normal_spacing(), 3.0, 1e-12));
    assert_eq!((g.nx(), g.ny(), g.nz()), (7, 9, 5));
    assert_eq!((g.column_spacing(), g.row_spacing()), (0.5, 2.0));
    assert_eq!(g.origin(), pp(10.0, 20.0, 30.0));
    for p in [
        (0.0, 0.0, 0.0),
        (6.0, 8.0, 4.0),
        (2.3, 4.6, 1.9),
        (-1.0, 12.0, -3.0),
    ] {
        let c = VoxelCoord::new(p.0, p.1, p.2);
        let back = g.patient_to_voxel(g.voxel_to_patient(c)).unwrap();
        let err = ((back.i - c.i).powi(2) + (back.j - c.j).powi(2) + (back.k - c.k).powi(2)).sqrt();
        assert!(err < 1e-9, "{p:?} err={err}");
    }
    // Independent calculation: 10 + 0.5*6 + 0.25*4 = 14; 20 + 2*8 = 36; 30 + 3*4 = 42.
    let w = g.voxel_to_patient(VoxelCoord::new(6.0, 8.0, 4.0));
    assert!(vclose(w.0, v(14.0, 36.0, 42.0), 1e-12));
    // An out-of-bounds sample works in the inverse transform but is not inside the volume.
    assert!(!g.contains_voxel(VoxelCoord::new(-1.0, 12.0, -3.0)));
    assert!(g.contains_voxel(VoxelCoord::new(6.0, 8.0, 4.0)));
}

#[test]
fn volume_geometry_queries() {
    let g = analyze_stack(&ref_stack()).unwrap().geometry;
    assert_eq!(g.voxel_count_checked(), Some(7 * 9 * 5));
    assert!(vclose(
        g.volume_center().0,
        v(10.0 + 1.5 + 0.5, 20.0 + 8.0, 30.0 + 6.0),
        1e-12
    ));
    let c = g.volume_corners();
    assert!(vclose(c[0].0, v(10.0, 20.0, 30.0), 1e-12)); // (0,0,0)
    assert!(vclose(c[1].0, v(13.0, 20.0, 30.0), 1e-12)); // (6,0,0)
    assert!(vclose(c[2].0, v(10.0, 36.0, 30.0), 1e-12)); // (0,8,0)
    assert!(vclose(c[7].0, v(14.0, 36.0, 42.0), 1e-12)); // (6,8,4)
    assert!(vclose(g.extent_mm(), v(3.5, 18.0, 15.0), 1e-12));
    // Voxel center / outer boundary distinction.
    assert!(g.contains_volume_extent(VoxelCoord::new(-0.5, -0.5, -0.5)));
    assert!(!g.contains_voxel(VoxelCoord::new(-0.5, 0.0, 0.0)));
    assert!(!g.contains_volume_extent(VoxelCoord::new(6.6, 0.0, 0.0)));
    assert_eq!(g.patient_to_voxel(pp(f64::NAN, 0.0, 0.0)), None);
    assert!(near(
        g.tilt_degrees(),
        (0.25f64).atan2(3.0).to_degrees(),
        1e-9
    ));
    assert!(vclose(
        g.in_plane_shear_per_slice(),
        v(0.25, 0.0, 0.0),
        1e-12
    ));
}

fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn rec(cur: &mut Vec<usize>, rest: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if rest.is_empty() {
            out.push(cur.clone());
            return;
        }
        for i in 0..rest.len() {
            let x = rest.remove(i);
            cur.push(x);
            rec(cur, rest, out);
            cur.pop();
            rest.insert(i, x);
        }
    }
    let mut out = Vec::new();
    rec(&mut Vec::new(), &mut (0..n).collect(), &mut out);
    out
}

#[test]
fn every_input_order_gives_same_geometry() {
    let reference = analyze_stack(&(0..5).map(ref_plane).collect::<Vec<_>>()).unwrap();
    assert_eq!(reference.order, [0, 1, 2, 3, 4]);
    for perm in permutations(5) {
        let planes: Vec<_> = perm.iter().map(|&z| ref_plane(z as i32)).collect();
        let a = analyze_stack(&planes).unwrap();
        assert_eq!(a.geometry, reference.geometry, "{perm:?}");
        let sorted: Vec<usize> = a.order.iter().map(|&i| perm[i]).collect();
        assert_eq!(sorted, [0, 1, 2, 3, 4], "{perm:?}");
    }
    // Reverse order.
    let rev = analyze_stack(&(0..5).rev().map(ref_plane).collect::<Vec<_>>()).unwrap();
    assert_eq!(rev.order, [4, 3, 2, 1, 0]);
}

#[test]
fn input_is_not_modified_and_volume_order_matches() {
    let planes = ref_stack();
    let copy = planes.clone();
    assert_eq!(volume_order(&planes).unwrap(), [1, 3, 4, 0, 2]);
    assert_eq!(planes, copy);
    assert_eq!(volume_order(&[]).unwrap(), Vec::<usize>::new());
}

#[test]
fn too_few_slices() {
    assert_eq!(
        analyze_stack(&[]).unwrap_err(),
        GeometryError::TooFewSlices { count: 0 }
    );
    assert_eq!(
        analyze_stack(&[ref_plane(0)]).unwrap_err(),
        GeometryError::TooFewSlices { count: 1 }
    );
}

#[test]
fn duplicate_positions() {
    let mut planes = ref_stack();
    planes[0] = planes[1];
    match analyze_stack(&planes).unwrap_err() {
        GeometryError::DuplicateSlice {
            first,
            second,
            distance_mm,
        } => {
            assert_eq!(
                {
                    let mut s = [first, second];
                    s.sort();
                    s
                },
                [0, 1]
            );
            assert_eq!(distance_mm, 0.0);
        }
        e => panic!("{e:?}"),
    }
}

fn two(z1: f64) -> Result<StackAnalysis, GeometryError> {
    analyze_stack(&[
        plane(pp(0.0, 0.0, 0.0), Vec3::X, Vec3::Y, 1.0, 1.0, 4, 4),
        plane(pp(0.0, 0.0, z1), Vec3::X, Vec3::Y, 1.0, 1.0, 4, 4),
    ])
}

#[test]
fn duplicate_threshold_is_less_or_equal() {
    assert!(matches!(
        two(0.0009),
        Err(GeometryError::DuplicateSlice { .. })
    ));
    assert!(matches!(
        two(0.001),
        Err(GeometryError::DuplicateSlice { .. })
    ));
    assert!(two(0.0011).is_ok());
    // With reversed input, negative distances are sorted; the real position difference is what
    // matters.
    assert!(matches!(
        two(-0.0005),
        Err(GeometryError::DuplicateSlice { .. })
    ));
    assert!(two(-5.0).is_ok());
}

#[test]
fn missing_and_irregular_slices() {
    let missing: Vec<_> = [0, 1, 3, 4].into_iter().map(ref_plane).collect();
    assert!(matches!(
        analyze_stack(&missing).unwrap_err(),
        GeometryError::IrregularSpacing { .. }
    ));
    let mut bad = ref_stack();
    let mut o = bad[0].origin();
    o.0.z += 1.0;
    bad[0] = plane(o, Vec3::X, Vec3::Y, 2.0, 0.5, 9, 7);
    match analyze_stack(&bad).unwrap_err() {
        GeometryError::IrregularSpacing {
            index,
            deviation_mm,
            tolerance_mm,
        } => {
            assert_eq!(index, 0);
            assert!(deviation_mm > 0.5 && near(tolerance_mm, 0.03, 1e-12));
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn regular_stack_tolerance_boundaries() {
    let three = |spacing: f64, shift: f64| {
        analyze_stack(&[
            plane(pp(0.0, 0.0, 0.0), Vec3::X, Vec3::Y, 1.0, 1.0, 4, 4),
            plane(
                pp(0.0, 0.0, spacing + shift),
                Vec3::X,
                Vec3::Y,
                1.0,
                1.0,
                4,
                4,
            ),
            plane(
                pp(0.0, 0.0, 2.0 * spacing),
                Vec3::X,
                Vec3::Y,
                1.0,
                1.0,
                4,
                4,
            ),
        ])
    };
    // spacing 1: tol = max(0.02, 0.01) = 0.02
    assert!(three(1.0, 0.019).is_ok());
    assert!(three(1.0, 0.021).is_err());
    // spacing 3: tol = max(0.02, 0.03) = 0.03
    assert!(three(3.0, 0.029).is_ok());
    assert!(three(3.0, 0.031).is_err());
    assert!(near(regular_stack_tolerance_mm(1.0), 0.02, 0.0));
    assert!(near(regular_stack_tolerance_mm(3.0), 0.03, 1e-15));
}

#[test]
fn orientation_mismatch() {
    let mut planes = ref_stack();
    planes[0] = plane(planes[0].origin(), Vec3::Y, -Vec3::X, 2.0, 0.5, 9, 7);
    // The first slice (index 0) is the reference; the first different slice is reported as index 1.
    match analyze_stack(&planes).unwrap_err() {
        GeometryError::OrientationMismatch { index, deviation } => {
            assert_eq!(index, 1);
            assert!(near(deviation, 2f64.sqrt(), 1e-12));
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn orientation_tolerance_boundary() {
    let rot = |e: f64| {
        let n = (1.0 + e * e).sqrt();
        (v(1.0 / n, e / n, 0.0), v(-e / n, 1.0 / n, 0.0))
    };
    let run = |e: f64| {
        let (x, y) = rot(e);
        analyze_stack(&[
            plane(pp(0.0, 0.0, 0.0), Vec3::X, Vec3::Y, 1.0, 1.0, 4, 4),
            plane(pp(0.0, 0.0, 3.0), x, y, 1.0, 1.0, 4, 4),
        ])
    };
    assert!(run(9e-5).is_ok());
    assert!(matches!(
        run(1.1e-4),
        Err(GeometryError::OrientationMismatch { index: 1, .. })
    ));
}

#[test]
fn dimension_and_pixel_spacing_mismatch() {
    let base =
        |rows, cols, row, col| plane(pp(0.0, 0.0, 3.0), Vec3::X, Vec3::Y, row, col, rows, cols);
    let first = plane(pp(0.0, 0.0, 0.0), Vec3::X, Vec3::Y, 2.0, 0.5, 9, 7);
    assert!(matches!(
        analyze_stack(&[first, base(9, 8, 2.0, 0.5)]).unwrap_err(),
        GeometryError::DimensionMismatch {
            index: 1,
            expected: (9, 7),
            found: (9, 8)
        }
    ));
    assert!(matches!(
        analyze_stack(&[first, base(10, 7, 2.0, 0.5)]).unwrap_err(),
        GeometryError::DimensionMismatch { index: 1, .. }
    ));
    assert!(matches!(
        analyze_stack(&[first, base(9, 7, 3.0, 0.5)]).unwrap_err(),
        GeometryError::PixelSpacingMismatch { index: 1, .. }
    ));
    // Tolerance 1e-5: 0.9e-5 passes, 1.1e-5 does not.
    assert!(analyze_stack(&[first, base(9, 7, 2.0 + 0.9e-5, 0.5)]).is_ok());
    assert!(analyze_stack(&[first, base(9, 7, 2.0, 0.5 + 1.1e-5)]).is_err());
}

#[test]
fn gantry_tilt_preserves_shear_and_inverts() {
    let t = 20f64.to_radians();
    let y = v(0.0, t.cos(), t.sin());
    // Oblique planes, in 3 mm steps along the table axis (z).
    let planes: Vec<_> = (0..6)
        .map(|k| {
            plane(
                pp(-50.0, -60.0, 10.0 + 3.0 * f64::from(k)),
                Vec3::X,
                y,
                0.7,
                0.8,
                64,
                80,
            )
        })
        .collect();
    let g = analyze_stack(&planes).unwrap().geometry;
    assert!(vclose(g.step(), v(0.0, 0.0, 3.0), 1e-12));
    assert!(near(g.normal_spacing(), 3.0 * t.cos(), 1e-12));
    assert!(near(g.tilt_degrees(), 20.0, 1e-9));
    assert!(near(
        g.in_plane_shear_per_slice().length(),
        3.0 * t.sin(),
        1e-12
    ));
    // k = 2: patient z is exactly +6 mm; it would not hold if normal*spacing were rebuilt.
    let w = g.voxel_to_patient(VoxelCoord::new(0.0, 0.0, 2.0));
    assert!(vclose(w.0, v(-50.0, -60.0, 16.0), 1e-12));
    // Inverse: the index of this point is (0,0,2); no leak into k.
    let b = g.patient_to_voxel(w).unwrap();
    assert!(near(b.i, 0.0, 1e-12) && near(b.j, 0.0, 1e-12) && near(b.k, 2.0, 1e-12));
    // Each slice has its own pixel: the volume point (10, 20, k) lies in the slice plane.
    for (k, p) in planes.iter().enumerate() {
        let pt = g.voxel_to_patient(VoxelCoord::new(10.0, 20.0, k as f64));
        assert!(near(p.signed_distance_to_plane(pt).unwrap(), 0.0, 1e-9));
        let pix = p.patient_to_pixel(pt).unwrap();
        assert!(near(pix.col, 10.0, 1e-9) && near(pix.row, 20.0, 1e-9));
    }
}

#[test]
fn size_overflow_and_extreme_values() {
    let big = |z: f64| {
        plane(
            pp(0.0, 0.0, z),
            Vec3::X,
            Vec3::Y,
            1.0,
            1.0,
            u32::MAX,
            u32::MAX,
        )
    };
    assert_eq!(
        analyze_stack(&[big(0.0), big(3.0)]).unwrap_err(),
        GeometryError::SizeOverflow
    );
    // Extremely large finite coordinates: the difference overflows to infinity -> degenerate, no
    // panic.
    let far = |z: f64| plane(pp(0.0, 0.0, z), Vec3::X, Vec3::Y, 1.0, 1.0, 4, 4);
    assert_eq!(
        analyze_stack(&[far(-1e308), far(1e308)]).unwrap_err(),
        GeometryError::DegenerateGeometry
    );
    // Geometry valid, point extreme: None if the result is not finite.
    let g = two(3.0).unwrap().geometry;
    assert!(
        g.patient_to_voxel(pp(1e308, -1e308, 0.0))
            .is_none_or(|v| v.is_finite())
    );
}

#[test]
fn error_messages_have_no_paths_or_patient_data() {
    let e = format!("{}", two(0.0).unwrap_err());
    assert!(e.contains("slice"));
    assert!(!e.contains('\\') && !e.contains('/'));
}

// ------------------------------------------------- slice ordering (display)

fn disc(height: f64, degrees: f64) -> ImagePlane {
    let a = degrees.to_radians();
    let y = v(0.0, a.cos(), a.sin());
    let (rows, row_sp) = (256u32, 0.8);
    let oz = height - y.z * (f64::from(rows - 1) * row_sp * 0.5);
    plane(pp(0.0, 0.0, oz), Vec3::X, y, row_sp, 0.6, rows, 256)
}

#[test]
fn mixed_angulated_blocks_display_order_but_not_volume() {
    let planes = [
        disc(0.0, 20.0),
        disc(20.0, 20.0),
        disc(40.0, 20.0),
        disc(10.0, -20.0),
        disc(30.0, -20.0),
        disc(50.0, -20.0),
    ];
    assert!(
        planes[0].origin().0.z < planes[3].origin().0.z,
        "corner offsets differ"
    );
    let order = display_order_superior_to_inferior(&planes);
    assert_eq!(order, [5, 2, 4, 1, 3, 0]);
    for (rank, &i) in order.iter().enumerate() {
        assert!(is_axial(&planes[i]));
        assert!(near(
            center_height(&planes[i]),
            50.0 - 10.0 * rank as f64,
            1e-9
        ));
    }
    assert!(matches!(
        analyze_stack(&planes).unwrap_err(),
        GeometryError::OrientationMismatch { .. }
    ));
    // A single-angle block is by itself a regular volume (20 mm step between 10 mm blocks).
    let block: Vec<_> = [0.0, 20.0, 40.0]
        .into_iter()
        .map(|h| disc(h, 20.0))
        .collect();
    assert!(analyze_stack(&block).is_ok());
}

#[test]
fn axial_classification() {
    let p = disc(20.0, 0.0);
    let reversed = plane(p.origin(), -Vec3::X, Vec3::Y, 0.8, 0.6, 256, 256);
    assert!(is_axial(&reversed));
    assert_eq!(center_height(&reversed), center_height(&p));
    let sagittal = plane(p.origin(), Vec3::Y, Vec3::Z, 1.0, 1.0, 10, 10);
    assert!(!is_axial(&sagittal));
    let coronal = plane(p.origin(), Vec3::X, -Vec3::Z, 1.0, 1.0, 10, 10);
    assert!(!is_axial(&coronal));
    // 45 degree limit: 44 degrees is axial, 46 degrees is not.
    assert!(is_axial(&disc(0.0, 44.0)) && !is_axial(&disc(0.0, 46.0)));
}

#[test]
fn display_order_is_stable_for_equal_heights() {
    let a = disc(10.0, 0.0);
    assert_eq!(display_order_superior_to_inferior(&[a, a, a]), [0, 1, 2]);
}

// -------------------------------------------------------------- E. Measure

fn unit_sp() -> PixelSpacing {
    PixelSpacing::new(1.0, 1.0)
}

#[test]
fn distance_is_anisotropic() {
    let d = distance_mm(px(0.0, 0.0), px(3.0, 4.0), PixelSpacing::new(2.0, 0.5)).unwrap();
    assert!(near(d, 66.25f64.sqrt(), 1e-9));
    assert_eq!(
        distance_mm(px(1.0, 1.0), px(1.0, 1.0), unit_sp()),
        Some(0.0)
    );
    assert_eq!(
        distance_mm(px(0.0, 0.0), px(1.0, 0.0), PixelSpacing::new(0.0, 1.0)),
        None
    );
    assert_eq!(
        distance_mm(px(0.0, 0.0), px(f64::NAN, 0.0), unit_sp()),
        None
    );
    assert_eq!(
        distance_mm(px(0.0, 0.0), px(f64::INFINITY, 0.0), unit_sp()),
        None
    );
    assert_eq!(
        distance_mm(
            px(0.0, 0.0),
            px(1e300, 1e300),
            PixelSpacing::new(1e10, 1e10)
        ),
        None
    );
}

#[test]
fn angles() {
    let a = |p, vtx, q, sp| angle_degrees(p, vtx, q, sp).unwrap();
    assert!(near(
        a(
            px(1.0, 0.0),
            px(0.0, 0.0),
            px(1.0, 1.0),
            PixelSpacing::new(2.0, 1.0)
        ),
        63.434948822922,
        1e-9
    ));
    assert!(near(
        a(px(1.0, 0.0), px(0.0, 0.0), px(0.0, 1.0), unit_sp()),
        90.0,
        1e-9
    ));
    assert!(near(
        a(px(1.0, 0.0), px(0.0, 0.0), px(1.0, 1.0), unit_sp()),
        45.0,
        1e-9
    ));
    assert!(near(
        a(px(1.0, 0.0), px(0.0, 0.0), px(-1.0, 1.0), unit_sp()),
        135.0,
        1e-9
    ));
    assert!(near(
        a(px(1.0, 0.0), px(0.0, 0.0), px(-1.0, 0.0), unit_sp()),
        180.0,
        1e-9
    ));
    assert!(near(
        a(px(1.0, 0.0), px(0.0, 0.0), px(2.0, 0.0), unit_sp()),
        0.0,
        1e-6
    ));
    // With anisotropic pixels the pixel angle differs from the physical angle: pixel (1,1) is
    // diagonal, row=2 col=1.
    assert!(near(
        a(
            px(1.0, 0.0),
            px(0.0, 0.0),
            px(0.0, 1.0),
            PixelSpacing::new(2.0, 1.0)
        ),
        90.0,
        1e-9
    ));
    assert_eq!(
        angle_degrees(px(0.0, 0.0), px(0.0, 0.0), px(1.0, 1.0), unit_sp()),
        None
    );
    assert_eq!(
        angle_degrees(px(1.0, 0.0), px(0.0, 0.0), px(0.0, 0.0), unit_sp()),
        None
    );
    assert_eq!(
        angle_degrees(
            px(1.0, 0.0),
            px(0.0, 0.0),
            px(0.0, 1.0),
            PixelSpacing::new(1.0, -1.0)
        ),
        None
    );
    assert_eq!(
        angle_degrees(px(f64::NAN, 0.0), px(0.0, 0.0), px(0.0, 1.0), unit_sp()),
        None
    );
}

fn rect() -> [PixelPoint; 4] {
    [px(0.0, 0.0), px(3.0, 0.0), px(3.0, 4.0), px(0.0, 4.0)]
}

#[test]
fn polygon_area_and_simplicity() {
    let sp = PixelSpacing::new(2.0, 0.5);
    assert!(near(polygon_area_mm2(&rect(), sp).unwrap(), 12.0, 1e-9));
    let mut rev = rect();
    rev.reverse();
    assert!(near(polygon_area_mm2(&rev, sp).unwrap(), 12.0, 1e-9));
    assert!(near(
        polygon_area_mm2(&[px(0.0, 0.0), px(4.0, 0.0), px(0.0, 3.0)], unit_sp()).unwrap(),
        6.0,
        1e-12
    ));
    assert_eq!(
        polygon_area_mm2(&[px(0.0, 0.0), px(1.0, 1.0), px(2.0, 2.0)], unit_sp()),
        Some(0.0)
    );
    assert_eq!(polygon_area_mm2(&rect()[..2], sp), None);
    assert_eq!(polygon_area_mm2(&rect(), PixelSpacing::new(0.0, 1.0)), None);
    assert_eq!(
        polygon_area_mm2(&[px(0.0, 0.0), px(f64::NAN, 0.0), px(1.0, 1.0)], sp),
        None
    );
    assert!(is_simple_polygon(&rect()));
    assert!(!is_simple_polygon(&[
        px(0.0, 0.0),
        px(3.0, 4.0),
        px(3.0, 0.0),
        px(0.0, 4.0)
    ]));
    assert!(!is_simple_polygon(&rect()[..2]));
    assert!(!is_simple_polygon(&[
        px(0.0, 0.0),
        px(0.0, 0.0),
        px(1.0, 1.0),
        px(0.0, 1.0)
    ]));
    assert!(!is_simple_polygon(&[
        px(0.0, 0.0),
        px(1.0, 1.0),
        px(2.0, 2.0)
    ]));
    assert!(!is_simple_polygon(&[
        px(0.0, 0.0),
        px(f64::INFINITY, 0.0),
        px(1.0, 1.0)
    ]));
}

// ----------------------------------------------------------- Intersections

fn axial100() -> ImagePlane {
    plane(pp(0.0, 0.0, 20.0), Vec3::X, Vec3::Y, 1.0, 1.0, 100, 100)
}
fn sagittal100() -> ImagePlane {
    plane(pp(30.0, 0.0, 0.0), Vec3::Y, Vec3::Z, 2.0, 0.5, 100, 100)
}

#[test]
fn axial_appears_at_z_over_row_spacing_on_sagittal() {
    let l = intersect_planes(&axial100(), &sagittal100()).unwrap();
    assert!(near(l.a.row, 10.0, 1e-9) && near(l.b.row, 10.0, 1e-9));
    // The ends are at the outer boundary of the target: col -0.5 and 99.5.
    assert!(near(l.a.col, -0.5, 1e-9) && near(l.b.col, 99.5, 1e-9));
}

#[test]
fn oblique_intersection_uses_world_coordinates() {
    let obl = plane(
        pp(0.0, 0.0, 20.0),
        Vec3::X,
        v(0.0, S, S),
        1.0,
        1.0,
        100,
        100,
    );
    let l = intersect_planes(&obl, &sagittal100()).unwrap();
    assert!(near(l.a.row, (20.0 + 0.5 * l.a.col) / 2.0, 1e-9));
    assert!(near(l.b.row, (20.0 + 0.5 * l.b.col) / 2.0, 1e-9));
}

#[test]
fn intersection_rejections() {
    let ax = axial100();
    assert!(intersect_planes(&ax, &ax).is_none(), "overlapping");
    let rev = plane(ax.origin(), -Vec3::X, Vec3::Y, 1.0, 1.0, 100, 100);
    assert!(planes_parallel(&ax, &rev));
    assert!(intersect_planes(&ax, &rev).is_none());
    let above = plane(pp(0.0, 0.0, 1000.0), Vec3::X, Vec3::Y, 1.0, 1.0, 100, 100);
    assert!(planes_parallel(&ax, &above));
    let outside = plane(pp(0.0, 0.0, 1000.0), Vec3::X, Vec3::Y, 1.0, 1.0, 100, 100);
    assert!(
        intersect_planes(&outside, &sagittal100()).is_none(),
        "out-of-image trace is clipped"
    );
}

#[test]
fn parallel_threshold_is_about_one_degree() {
    let tilted = |deg: f64| {
        let a = deg.to_radians();
        plane(
            pp(0.0, 0.0, 0.0),
            Vec3::X,
            v(0.0, a.cos(), a.sin()),
            1.0,
            1.0,
            10,
            10,
        )
    };
    let flat = tilted(0.0);
    assert!(planes_parallel(&flat, &tilted(0.9)));
    assert!(!planes_parallel(&flat, &tilted(1.1)));
}

#[test]
fn intersection_is_symmetric_in_world_space() {
    let (a, b) = (axial100(), sagittal100());
    let la = intersect_planes(&a, &b).unwrap();
    // Points must lie in plane b and in plane a.
    for p in [la.a, la.b] {
        let w = b.pixel_to_patient(p);
        assert!(near(a.signed_distance_to_plane(w).unwrap(), 0.0, 1e-9));
    }
}

#[test]
fn trace_through_a_corner_gives_two_distinct_points() {
    // Diagonal trace: the source plane passes through the corners of the target.
    let target = plane(pp(0.0, 0.0, 0.0), Vec3::X, Vec3::Y, 1.0, 1.0, 10, 10);
    let src = plane(pp(0.0, 0.0, 0.0), v(S, S, 0.0), Vec3::Z, 1.0, 1.0, 10, 10);
    let l = intersect_planes(&src, &target).unwrap();
    assert!(near(l.a.col, l.a.row, 1e-9) && near(l.b.col, l.b.row, 1e-9));
    assert!(near(l.a.col, -0.5, 1e-9) && near(l.b.col, 9.5, 1e-9));
    assert!(near((l.a.col - l.b.col).abs(), 10.0, 1e-9));
}
