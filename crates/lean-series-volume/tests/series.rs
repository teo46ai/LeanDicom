//! Accuracy tests: real reader → catalog → eligibility → decode → volume → reslice/MIP/MinIP.
#![allow(clippy::field_reassign_with_default, clippy::type_complexity)]
//! Expectations are computed independently of the generator parameters. Synthetic data only.
mod common;

use std::sync::atomic::AtomicBool;

use common::*;
use lean_geometry::{ImagePlane, PixelSpacing, Vec3, VolumeGeometry, VoxelCoord};
use lean_series_volume::{
    BuildError, BuildOptions, Eligibility, Plan, Rejection, Warning, assess, build_volume,
};
use lean_volume::{
    Axis, Filter, Volume,
    projection::{Depth, Mode, NativeSweep, Settings, pool::ProjectionPool},
};

fn built(spec: &Spec) -> (Plan, Volume, TempDir) {
    let dir = TempDir::new(spec.tag);
    spec.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, spec.study, spec.series);
    let plan = assess(&index, &key).unwrap_or_else(|r| panic!("{}: refusal {r}", spec.tag));
    let m = manager(256);
    let v = build_volume(
        &m,
        &plan,
        &BuildOptions::default(),
        &AtomicBool::new(false),
        &|_| {},
    )
    .unwrap_or_else(|e| panic!("{}: setup {e}", spec.tag));
    (plan, v, dir)
}

fn same(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

const MM_TOL: f64 = 1e-9;

fn near(a: Vec3, b: [f64; 3], tol: f64, what: &str) {
    let d = ((a.x - b[0]).powi(2) + (a.y - b[1]).powi(2) + (a.z - b[2]).powi(2)).sqrt();
    assert!(d <= tol, "{what}: deviation {d}");
}

/// The volume must match exactly the expectation, computed independently of the generator
/// parameters.
fn verify(spec: &Spec, plan: &Plan, v: &Volume) {
    let g = v.geometry();
    assert_eq!(
        (g.nx(), g.ny(), g.nz()),
        (u32::from(spec.cols), u32::from(spec.rows), spec.n),
        "{}: size",
        spec.tag
    );
    assert_eq!(g.column_spacing().to_bits(), spec.sx.to_bits(), "sx");
    assert_eq!(g.row_spacing().to_bits(), spec.sy.to_bits(), "sy");
    near(g.x_direction(), spec.xdir, 1e-12, "x direction");
    near(g.y_direction(), spec.ydir, 1e-12, "y direction");
    // Physical coordinate: IPP + i*sx*x + j*sy*y, MM_TOL (f64 eps * 1e3 mm << 1e-9).
    for k in [0, spec.n / 2, spec.n - 1] {
        for (i, j) in [
            (0u32, 0u32),
            (u32::from(spec.cols) - 1, u32::from(spec.rows) - 1),
            (3, 5),
        ] {
            let p = g.voxel_to_patient(VoxelCoord::new(f64::from(i), f64::from(j), k as f64));
            let ipp = spec.ipp(k);
            let want = [
                ipp[0]
                    + f64::from(i) * spec.sx * spec.xdir[0]
                    + f64::from(j) * spec.sy * spec.ydir[0],
                ipp[1]
                    + f64::from(i) * spec.sx * spec.xdir[1]
                    + f64::from(j) * spec.sy * spec.ydir[1],
                ipp[2]
                    + f64::from(i) * spec.sx * spec.xdir[2]
                    + f64::from(j) * spec.sy * spec.ydir[2],
            ];
            near(
                p.0,
                want,
                MM_TOL,
                &format!("{} patient k={k} ({i},{j})", spec.tag),
            );
        }
    }
    // Slice mapping: plan.order[k] gives the source file index; that file must belong to physical
    // slice k.
    for k in 0..spec.n {
        let src = &plan.slices[plan.order[k]];
        let name = src.path.file_name().unwrap().to_string_lossy().into_owned();
        let f: usize = name
            .trim_end_matches(".dcm")
            .rsplit('-')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(spec.phys_of_file(f), k, "{}: slice mapping k={k}", spec.tag);
    }
    let per = usize::from(spec.cols) * usize::from(spec.rows);
    let bias = if spec.signed { 32768 } else { 0 };
    let maps = v.slice_mappings();
    for (k, &m) in maps.iter().enumerate() {
        let stored = spec.stored_values(k);
        let codes = &v.biased_codes()[k * per..(k + 1) * per];
        for (i, (&s, &c)) in stored.iter().zip(codes).enumerate() {
            assert_eq!(i32::from(c), s + bias, "{}: code k={k} i={i}", spec.tag);
        }
        let (sl, ic) = if spec.rescale {
            spec.calibration(k)
        } else {
            (1.0, 0.0)
        };
        assert_eq!(m.signed, spec.signed);
        assert_eq!(m.slope.to_bits(), sl.to_bits(), "{}: slope k={k}", spec.tag);
        assert_eq!(
            m.intercept.to_bits(),
            ic.to_bits(),
            "{}: intercept k={k}",
            spec.tag
        );
        assert_eq!(m.padding, spec.padding, "{}: padding k={k}", spec.tag);
        for j in 0..usize::from(spec.rows) {
            for i in 0..usize::from(spec.cols) {
                let got = v
                    .sample_voxel(
                        VoxelCoord::new(i as f64, j as f64, k as f64),
                        Filter::Nearest,
                    )
                    .unwrap_or(f64::NAN);
                let want = spec.expected(k, j * usize::from(spec.cols) + i);
                assert!(
                    same(got, want),
                    "{}: voxel {i},{j},{k}: {got} != {want}",
                    spec.tag
                );
            }
        }
    }
}

fn rot_z(deg: f64) -> ([f64; 3], [f64; 3]) {
    let (s, c) = deg.to_radians().sin_cos();
    ([c, s, 0.0], [-s, c, 0.0])
}

/// General rotation: first around the x axis, then around the y axis.
fn oblique(rx: f64, ry: f64) -> ([f64; 3], [f64; 3]) {
    let (sx, cx) = rx.to_radians().sin_cos();
    let (sy, cy) = ry.to_radians().sin_cos();
    let rot = |v: [f64; 3]| {
        let v1 = [v[0], cx * v[1] - sx * v[2], sx * v[1] + cx * v[2]];
        [cy * v1[0] + sy * v1[2], v1[1], -sy * v1[0] + cy * v1[2]]
    };
    (rot([1.0, 0.0, 0.0]), rot([0.0, 1.0, 0.0]))
}

fn orientations() -> Vec<(&'static str, [f64; 3], [f64; 3])> {
    let (x30, y30) = rot_z(30.0);
    let (x90, y90) = rot_z(90.0);
    let (xo, yo) = oblique(20.0, 35.0);
    vec![
        ("axial", [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ("coronal", [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ("sagittal", [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
        ("rot30", x30, y30),
        ("rot90", x90, y90),
        ("oblique", xo, yo),
    ]
}

#[test]
fn geometry_matrix_all_orientations_orders_counts_and_codecs() {
    let mut cases = 0;
    for (name, xd, yd) in orientations() {
        for n in [8usize, 9] {
            for order in [FileOrder::Forward, FileOrder::Reverse, FileOrder::Shuffled] {
                for format in Format::all() {
                    let mut s = Spec::ct(n);
                    s.tag = "geo";
                    s.xdir = xd;
                    s.ydir = yd;
                    s.order = order;
                    s.format = format;
                    s.sx = 0.7;
                    s.sy = 1.3; // anisotropic
                    s.spacing = 3.1;
                    let (plan, v, _d) = built(&s);
                    verify(&s, &plan, &v);
                    assert!(
                        plan.eligibility.gpu,
                        "{name}: unshifted volume is suitable for the GPU"
                    );
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 6 * 2 * 3 * Format::all().len());
}

#[test]
fn reverse_and_forward_files_make_the_same_physical_volume() {
    let mut a = Spec::ct(9);
    a.tag = "fwd";
    let mut b = a.clone();
    b.tag = "rev";
    b.order = FileOrder::Reverse;
    b.study = 2;
    let (pa, va, _da) = built(&a);
    let (pb, vb, _db) = built(&b);
    assert_eq!(va.biased_codes(), vb.biased_codes());
    assert_eq!(va.geometry(), vb.geometry());
    // Same physical volume; the mapping between source slice indices and volume indices differs.
    let names = |p: &Plan| -> Vec<String> {
        p.order
            .iter()
            .map(|&i| {
                p.slices[i]
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    };
    let (na, nb) = (names(&pa), names(&pb));
    assert!(
        na.windows(2).all(|w| w[0] < w[1]),
        "forward files in ascending file order"
    );
    assert!(
        nb.windows(2).all(|w| w[0] > w[1]),
        "reverse files in descending file order"
    );
}

#[test]
fn instance_number_never_decides_geometry() {
    // InstanceNumber is the file order (Spec::write) and differs from the physical order
    // (reversed/mixed).
    for order in [FileOrder::Reverse, FileOrder::Shuffled] {
        let mut s = Spec::ct(9);
        s.tag = "inst";
        s.order = order;
        let (plan, v, _d) = built(&s);
        verify(&s, &plan, &v);
        let numbers: Vec<_> = plan
            .order
            .iter()
            .map(|&i| plan.slices[i].instance_number)
            .collect();
        let mut sorted = numbers.clone();
        sorted.sort();
        assert_ne!(
            numbers, sorted,
            "in this order, InstanceNumber must differ from the physical order"
        );
    }
}

#[test]
fn pixel_matrix_bit_depths_signedness_calibration_padding_and_photometric() {
    struct C {
        tag: &'static str,
        alloc: u16,
        stored: u16,
        signed: bool,
        slope: f64,
        intercept: f64,
        padding: Option<(i32, i32)>,
        mono1: bool,
        deg: f64,
        spacing: f64,
        rescale: bool,
    }
    let cases = [
        C {
            tag: "ct12s",
            alloc: 16,
            stored: 12,
            signed: true,
            slope: 1.0,
            intercept: -1024.0,
            padding: Some((-2048, -2000)),
            mono1: false,
            deg: 0.0,
            spacing: 2.5,
            rescale: true,
        },
        C {
            tag: "s16neg",
            alloc: 16,
            stored: 16,
            signed: true,
            slope: -0.75,
            intercept: 300.5,
            padding: Some((-32768, -32768)),
            mono1: false,
            deg: 30.0,
            spacing: 1.0,
            rescale: true,
        },
        C {
            tag: "u16frac",
            alloc: 16,
            stored: 16,
            signed: false,
            slope: 0.015625,
            intercept: -17.5,
            padding: Some((0, 0)),
            mono1: false,
            deg: 0.0,
            spacing: 3.2,
            rescale: true,
        },
        C {
            tag: "u12mono1",
            alloc: 16,
            stored: 12,
            signed: false,
            slope: 2.0,
            intercept: 11.0,
            padding: Some((4000, 4095)),
            mono1: true,
            deg: 90.0,
            spacing: 0.8,
            rescale: true,
        },
        C {
            tag: "u8",
            alloc: 8,
            stored: 8,
            signed: false,
            slope: 1.0,
            intercept: 0.0,
            padding: Some((250, 255)),
            mono1: false,
            deg: 0.0,
            spacing: 1.5,
            rescale: true,
        },
        C {
            tag: "s8",
            alloc: 8,
            stored: 8,
            signed: true,
            slope: 0.5,
            intercept: -3.0,
            padding: Some((-128, -120)),
            mono1: true,
            deg: 0.0,
            spacing: 1.5,
            rescale: true,
        },
        C {
            tag: "norescale",
            alloc: 16,
            stored: 12,
            signed: false,
            slope: 1.0,
            intercept: 0.0,
            padding: None,
            mono1: false,
            deg: 0.0,
            spacing: 2.0,
            rescale: false,
        },
        C {
            tag: "u16wide",
            alloc: 16,
            stored: 16,
            signed: false,
            slope: 1.0,
            intercept: -32768.0,
            padding: None,
            mono1: false,
            deg: 0.0,
            spacing: 2.0,
            rescale: true,
        },
    ];
    for c in cases {
        let mut reference: Option<(Vec<u16>, Vec<(u64, u64)>)> = None;
        for format in Format::all() {
            let mut s = Spec::ct(7);
            s.tag = c.tag;
            s.alloc = c.alloc;
            s.stored = c.stored;
            s.signed = c.signed;
            s.slope = c.slope;
            s.intercept = c.intercept;
            s.padding = c.padding;
            s.mono1 = c.mono1;
            s.spacing = c.spacing;
            s.rescale = c.rescale;
            let (x, y) = rot_z(c.deg);
            s.xdir = x;
            s.ydir = y;
            s.format = format;
            s.order = FileOrder::Shuffled;
            let (plan, v, _d) = built(&s);
            verify(&s, &plan, &v);
            if !c.rescale {
                assert!(
                    plan.warnings.contains(&Warning::NoRescale),
                    "{}: unit warning",
                    c.tag
                );
            }
            let sig = (
                v.biased_codes().to_vec(),
                v.slice_mappings()
                    .iter()
                    .map(|m| (m.slope.to_bits(), m.intercept.to_bits()))
                    .collect::<Vec<_>>(),
            );
            match &reference {
                None => reference = Some(sig),
                Some(r) => assert_eq!(r, &sig, "{}: {format:?} differs from Native", c.tag),
            }
        }
    }
}

#[test]
fn monochrome1_presentation_does_not_change_physical_extrema() {
    let mut a = Spec::ct(9);
    a.tag = "m2";
    let mut b = a.clone();
    b.tag = "m1";
    b.mono1 = true;
    b.study = 2;
    let (_pa, va, _da) = built(&a);
    let (_pb, vb, _db) = built(&b);
    assert_eq!(va.biased_codes(), vb.biased_codes());
    let g = va.geometry();
    for axis in [Axis::Axial, Axis::Coronal, Axis::Sagittal] {
        for mode in [Mode::Mip, Mode::MinIp] {
            let (p, depth) = plane(g, axis, 0, axis_len(g, axis) - 1);
            let st = Settings {
                mode,
                depth: Depth::Millimeters(depth),
                step: 1.,
                filter: Filter::Nearest,
            };
            let ra = va.project(p, st, &|| false).unwrap();
            let rb = vb.project(p, st, &|| false).unwrap();
            assert!(
                ra.values()
                    .iter()
                    .zip(rb.values())
                    .all(|(x, y)| same(*x, *y)),
                "{axis:?} {mode:?}"
            );
        }
    }
}

fn plane(g: &VolumeGeometry, axis: Axis, first: u32, last: u32) -> (ImagePlane, f64) {
    let m = f64::from(first + last) * 0.5;
    let top = (g.nz() - 1) as f64;
    let n = g.normal();
    let neg = Vec3::new(-n.x, -n.y, -n.z);
    let (o, u, v, sp, rows, cols, step) = match axis {
        Axis::Axial => (
            g.voxel_to_patient(VoxelCoord::new(0., 0., m)),
            g.x_direction(),
            g.y_direction(),
            (g.row_spacing(), g.column_spacing()),
            g.ny(),
            g.nx(),
            g.normal_spacing(),
        ),
        Axis::Sagittal => (
            g.voxel_to_patient(VoxelCoord::new(m, 0., top)),
            g.y_direction(),
            neg,
            (g.normal_spacing(), g.row_spacing()),
            g.nz() as u32,
            g.ny(),
            g.column_spacing(),
        ),
        Axis::Coronal => (
            g.voxel_to_patient(VoxelCoord::new(0., m, top)),
            g.x_direction(),
            neg,
            (g.normal_spacing(), g.column_spacing()),
            g.nz() as u32,
            g.nx(),
            g.row_spacing(),
        ),
    };
    let p = ImagePlane::new(
        o,
        u,
        v,
        PixelSpacing {
            row: sp.0,
            column: sp.1,
        },
        rows,
        cols,
    )
    .unwrap();
    (p, (f64::from(last - first) + 0.5) * step)
}

fn axis_len(g: &VolumeGeometry, axis: Axis) -> u32 {
    match axis {
        Axis::Axial => g.nz() as u32,
        Axis::Sagittal => g.nx(),
        Axis::Coronal => g.ny(),
    }
}

#[test]
fn axial_mip_minip_match_analytic_extrema_and_all_engines_agree() {
    // Axis-aligned expectation: max/min over the slice of calibrated values (padding excluded).
    // Negative-slope series: calibrated order is the reverse of the stored order (the physical
    // extremum is at the calibrated value).
    for (slope, intercept) in [(1.0, -1024.0), (-0.75, 300.5)] {
        let mut s = Spec::ct(9);
        s.tag = "proj";
        s.slope = slope;
        s.intercept = intercept;
        s.order = FileOrder::Shuffled;
        let (_plan, v0, _d) = built(&s);
        let v = std::sync::Arc::new(v0);
        let per = usize::from(s.cols) * usize::from(s.rows);
        let g = v.geometry();
        let mut pool = ProjectionPool::new(4).unwrap();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        for (first, last) in [(0u32, 8u32), (0, 0), (8, 8), (2, 5), (3, 4)] {
            for mode in [Mode::Mip, Mode::MinIp] {
                let (p, depth) = plane(g, Axis::Axial, first, last);
                let st = Settings {
                    mode,
                    depth: Depth::Millimeters(depth),
                    step: 1.,
                    filter: Filter::Nearest,
                };
                let serial = v.project(p, st, &|| false).unwrap();
                let pooled = pool.project(&v, p, st, &cancel, 4).unwrap();
                for i in 0..per {
                    let mut best = f64::NAN;
                    for k in first..=last {
                        let e = s.expected(k as usize, i);
                        if e.is_nan() {
                            continue;
                        }
                        best = if best.is_nan() {
                            e
                        } else if mode == Mode::Mip {
                            best.max(e)
                        } else {
                            best.min(e)
                        };
                    }
                    assert!(
                        same(serial.values()[i], best),
                        "slope {slope} {mode:?} {first}..={last} px {i}: {} != {best}",
                        serial.values()[i]
                    );
                    assert!(same(pooled.values()[i], best), "pool {mode:?} px {i}");
                }
            }
        }
        for mode in [Mode::Mip, Mode::MinIp] {
            let mut sweep = NativeSweep::new(&v, mode, 2, &|| false).unwrap();
            for k in 2..s.n - 2 {
                let swept = sweep.at(k, &|| false).unwrap();
                let (p, depth) = plane(g, Axis::Axial, (k - 2) as u32, (k + 2) as u32);
                let st = Settings {
                    mode,
                    depth: Depth::Millimeters(depth),
                    step: 1.,
                    filter: Filter::Nearest,
                };
                let serial = v.project(p, st, &|| false).unwrap();
                assert!(
                    swept
                        .values()
                        .iter()
                        .zip(serial.values())
                        .all(|(a, b)| same(*a, *b)),
                    "sweep {mode:?} k={k}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------- refusals and warnings

fn scan_spec(spec: &Spec) -> (std::sync::Arc<lean_index::StudyIndex>, TempDir) {
    let dir = TempDir::new(spec.tag);
    spec.write(dir.path());
    (scan(dir.path()), dir)
}

fn codes(spec: &Spec) -> Vec<String> {
    let (index, _d) = scan_spec(spec);
    keys_of(&index, spec.study, spec.series)
        .iter()
        .map(|k| match assess(&index, k) {
            Ok(_) => "ok".to_string(),
            Err(r) => r.code().to_string(),
        })
        .collect()
}

fn one_code(spec: &Spec) -> String {
    let c = codes(spec);
    assert_eq!(
        c.len(),
        1,
        "{}: a single candidate was expected: {c:?}",
        spec.tag
    );
    c.into_iter().next().unwrap()
}

#[test]
fn rejections_are_classified_and_never_silently_repaired() {
    let mut single = Spec::ct(1);
    single.tag = "single";
    assert_eq!(one_code(&single), "too_few_slices");

    let mut gap = Spec::ct(8);
    gap.tag = "gap";
    let mut o: Vec<f64> = (0..9).map(|k| k as f64 * 2.5).collect();
    o.remove(4);
    gap.offsets = Some(o);
    let (index, _d) = scan_spec(&gap);
    let key = only_key(&index, 1, 1);
    match assess(&index, &key) {
        Err(Rejection::MissingSlices {
            missing: 1,
            gaps: 1,
        }) => {}
        other => panic!("Missing slice expected: {other:?}"),
    }
    let mut two_gaps = Spec::ct(7);
    two_gaps.tag = "gap2";
    two_gaps.offsets = Some(vec![0.0, 2.5, 7.5, 10.0, 12.5, 20.0, 22.5]);
    let (index, _d2) = scan_spec(&two_gaps);
    match assess(&index, &only_key(&index, 1, 1)) {
        Err(Rejection::MissingSlices {
            missing: 3,
            gaps: 2,
        }) => {}
        other => panic!("Two gaps expected: {other:?}"),
    }

    let mut uneven = Spec::ct(8);
    uneven.tag = "uneven";
    uneven.offsets = Some(vec![0.0, 2.5, 5.0, 7.6, 10.0, 12.5, 15.0, 17.5]);
    assert_eq!(one_code(&uneven), "irregular_spacing");

    let mut dup = Spec::ct(8);
    dup.tag = "dup";
    dup.offsets = Some(vec![0.0, 2.5, 5.0, 5.0, 7.5, 10.0, 12.5, 15.0]);
    assert_eq!(one_code(&dup), "duplicate_position");

    let mut noipp = Spec::ct(6);
    noipp.tag = "noipp";
    noipp.tweak = Some(|k, s| {
        if k == 2 {
            s.remove(0x0020, 0x0032);
        }
    });
    assert_eq!(one_code(&noipp), "missing_geometry");

    let mut loc = Spec::ct(6);
    loc.tag = "loc";
    loc.tweak = Some(|_, s| {
        s.cs(0x0008, 0x0008, "ORIGINAL\\PRIMARY\\LOCALIZER");
    });
    assert_eq!(one_code(&loc), "non_volumetric");

    let mut orient = Spec::ct(8);
    orient.tag = "orient";
    orient.tweak = Some(|k, s| {
        if k >= 5 {
            s.ds(0x0020, 0x0037, "0\\1\\0\\0\\0\\-1");
        }
    });
    assert_eq!(one_code(&orient), "mixed_orientation");

    let mut echo = Spec::ct(6);
    echo.tag = "echo";
    echo.tweak = Some(|k, s| {
        s.ds(0x0018, 0x0081, if k % 2 == 0 { "10" } else { "30" });
    });
    assert_eq!(one_code(&echo), "mixed_echo");

    let mut nosop = Spec::ct(6);
    nosop.tag = "nosop";
    nosop.tweak = Some(|k, s| {
        if k == 3 {
            s.remove(0x0008, 0x0018);
        }
    });
    let c = codes(&nosop);
    assert_eq!(
        c,
        vec!["missing_uid"],
        "A candidate with slices and no SOP UID cannot be a volume."
    );
}

#[test]
fn different_sizes_frames_of_reference_and_phases_never_merge() {
    // Size difference: last slice has 19 rows; two candidates of 5 + 1 slices.
    let mut size = Spec::ct(6);
    size.tag = "size";
    size.tweak = Some(|k, s| {
        if k == 5 {
            s.shape(19, 21, 16, 12, 1);
            s.pixel_ow(vec![0; 19 * 21 * 2]);
        }
    });
    let mut c = codes(&size);
    c.sort();
    assert_eq!(c, vec!["ok", "too_few_slices"]);

    let mut frame = Spec::ct(6);
    frame.tag = "for";
    frame.tweak = Some(|k, s| {
        if k >= 4 {
            s.ui(0x0020, 0x0052, "1.2.826.0.1.3680043.10.998.1.F99");
        }
    });
    let (index, _d) = scan_spec(&frame);
    let ks = keys_of(&index, 1, 1);
    assert_eq!(ks.len(), 2, "Different FoR must give two candidates.");
    let mut counts: Vec<usize> = ks
        .iter()
        .map(|k| assess(&index, k).map_or(0, |p| p.slice_count()))
        .collect();
    counts.sort();
    assert_eq!(counts, vec![2, 4], "No candidate may merge the 6 slices.");

    let mut phase = Spec::ct(6);
    phase.tag = "phase";
    phase.tweak = Some(|k, s| {
        s.is(0x0020, 0x0100, if k < 3 { "1" } else { "2" });
    });
    let (index, _d) = scan_spec(&phase);
    let ks = keys_of(&index, 1, 1);
    assert_eq!(
        ks.len(),
        2,
        "Different temporal phase must give two candidates."
    );
    for k in &ks {
        assert_eq!(assess(&index, k).map(|p| p.slice_count()), Ok(3));
    }
}

#[test]
fn same_sop_with_different_pixels_is_refused_not_guessed() {
    let mut s = Spec::ct(6);
    s.tag = "dupsop";
    let dir = TempDir::new("dupsop");
    let paths = s.write(dir.path());
    // Same SOP UID, same metadata and size, different pixels: content equality cannot be proven.
    let mut bytes = std::fs::read(&paths[3]).unwrap();
    let n = bytes.len();
    bytes[n - 5] ^= 0x55;
    std::fs::write(dir.path().join("copy.dcm"), bytes).unwrap();
    let index = scan(dir.path());
    let ks = keys_of(&index, 1, 1);
    assert_eq!(ks.len(), 1);
    match assess(&index, &ks[0]) {
        Err(r) => assert!(
            matches!(r.code(), "unverified_duplicates" | "identity_conflict"),
            "unexpected refusal {r}"
        ),
        Ok(_) => panic!("A series with conflicting copies cannot be a volume."),
    }
}

#[test]
fn tilt_is_accepted_with_exact_geometry_and_gpu_off() {
    let mut s = Spec::ct(9);
    s.tag = "tilt";
    s.shear = [0.0, 1.7, 0.0];
    let (plan, v, _d) = built(&s);
    verify(&s, &plan, &v);
    assert!(plan.warnings.contains(&Warning::Shear));
    assert!(!plan.eligibility.gpu);
    assert_eq!(plan.eligibility.gpu_reasons, vec!["shear"]);
    assert!(plan.eligibility.projection && plan.eligibility.mpr);
}

#[test]
fn mixed_calibration_is_kept_per_slice_and_turns_gpu_off() {
    fn per(k: usize) -> (f64, f64) {
        if k.is_multiple_of(2) {
            (1.0, -1024.0)
        } else {
            (2.0, -500.5)
        }
    }
    let mut s = Spec::ct(8);
    s.tag = "mixcal";
    s.per_slice = Some(per);
    s.order = FileOrder::Shuffled;
    let (plan, v, _d) = built(&s);
    verify(&s, &plan, &v);
    let e = Eligibility::of_volume(&v);
    assert!(!e.gpu);
    assert!(e.gpu_reasons.contains(&"mixed_mapping"));
    assert!(
        plan.eligibility.gpu,
        "Calibration difference is not known during planning."
    );
}

#[test]
fn missing_frame_of_reference_builds_with_a_warning() {
    let mut s = Spec::ct(6);
    s.tag = "nofor";
    s.frame_of_ref = None;
    let (plan, v, _d) = built(&s);
    verify(&s, &plan, &v);
    assert!(plan.warnings.contains(&Warning::NoFrameOfReference));
}

#[test]
fn unsupported_pixel_formats_are_refused_before_decode() {
    let mut rgb = Spec::ct(6);
    rgb.tag = "rgb";
    rgb.tweak = Some(|_, s| {
        s.us(0x0028, 0x0002, 3);
        s.cs(0x0028, 0x0004, "RGB");
    });
    let c = codes(&rgb);
    assert_eq!(c, vec!["unsupported_pixels"]);
}

#[test]
fn removing_a_file_after_indexing_fails_the_build_without_a_volume() {
    let mut s = Spec::ct(8);
    s.tag = "lost";
    let dir = TempDir::new("lost");
    let paths = s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    let plan = assess(&index, &key).unwrap();
    std::fs::remove_file(&paths[4]).unwrap();
    let m = manager(256);
    let r = build_volume(
        &m,
        &plan,
        &BuildOptions::default(),
        &AtomicBool::new(false),
        &|_| {},
    );
    assert!(
        matches!(r, Err(BuildError::Source { .. })),
        "A missing file must be a source error: {:?}",
        r.err()
    );
    assert_eq!(
        reserved(&m),
        0,
        "A failed setup must not leave a reservation."
    );
}

#[test]
fn modifying_a_file_after_indexing_fails_the_build() {
    let mut s = Spec::ct(8);
    s.tag = "modified";
    let dir = TempDir::new("modified");
    let paths = s.write(dir.path());
    let index = scan(dir.path());
    let plan = assess(&index, &only_key(&index, 1, 1)).unwrap();
    let mut bytes = std::fs::read(&paths[2]).unwrap();
    bytes.extend_from_slice(&[0, 0]); // size changes
    std::fs::write(&paths[2], bytes).unwrap();
    let m = manager(256);
    let r = build_volume(
        &m,
        &plan,
        &BuildOptions::default(),
        &AtomicBool::new(false),
        &|_| {},
    );
    assert!(matches!(r, Err(BuildError::Source { .. })), "{:?}", r.err());
    assert_eq!(reserved(&m), 0);
}

#[test]
fn budget_refusal_happens_before_any_slice_is_decoded() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let s = Spec::ct(8);
    let (index, _d) = scan_spec(&s);
    let plan = assess(&index, &only_key(&index, 1, 1)).unwrap();
    // Volume 21*17*8*2 = 5712 bytes; the budget is smaller than this.
    let m = lean_resources::ResourceManager::new(lean_resources::ResourceLimits::new(
        lean_resources::ByteCount::new(4096),
    ));
    let seen = std::sync::Arc::new(AtomicUsize::new(0));
    let s2 = seen.clone();
    let mut opts = BuildOptions::default();
    opts.decode_hooks.before_decode = Some(std::sync::Arc::new(move |_| {
        s2.fetch_add(1, Ordering::SeqCst);
    }));
    let r = build_volume(&m, &plan, &opts, &AtomicBool::new(false), &|_| {});
    assert!(matches!(r, Err(BuildError::Budget(_))), "{:?}", r.err());
    assert_eq!(seen.load(Ordering::SeqCst), 0, "No slice may be decoded.");
    assert_eq!(reserved(&m), 0);
}
