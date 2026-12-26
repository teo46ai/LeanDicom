//! Experimental acceptance and direct sampling for variable slice spacing.
//!
//! The reference is INDEPENDENT: pixel values are produced by an analytic function `f` of the LPS
//! coordinate (stored with a different, negative-slope calibration per slice), and the expected
//! value is `f` evaluated at the query point. `f` is bilinear in-plane and linear along the normal:
//! correct physical-weighted sampling reproduces it only up to quantization error (|slope|/2). The
//! product's inverse transform or the same sampler is not used to produce the reference.
mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use common::*;
use lean_geometry::{PatientPoint, Vec3};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_series_volume::{
    BuildError, BuildOptions, IrregularPlan, Rejection, StepPattern, assess, assess_irregular,
    build_irregular, step_shape,
};
use lean_volume::{Filter, IrregularVolume};

const N: usize = 33;
const PAD: i32 = -30000;

/// Analytic density (LPS mm). Left-right asymmetric (`3x`), bilinear in plane, linear along the
/// normal.
fn f(p: Vec3) -> f64 {
    40.0 + 3.0 * p.x - 1.5 * p.y + 25.0 * p.z + 0.02 * p.x * p.y
}

/// Slowly varying step: `1.5 + 0.015 cos(πi/31)`; positions rounded to 1e-4 mm (DS length).
fn drift_offsets() -> Vec<f64> {
    let mut z = vec![0.0];
    for i in 0..N - 1 {
        let s = 1.5 + 0.015 * (std::f64::consts::PI * i as f64 / 31.0).cos();
        z.push(((z[i] + s) * 1e4).round() / 1e4);
    }
    z
}

/// Negative slope and a different intercept per slice.
fn calib(k: usize) -> (f64, f64) {
    if k.is_multiple_of(2) {
        (-0.5, 1000.0)
    } else {
        (-0.25, 900.0)
    }
}

fn pixel_center(spec: &Spec, k: usize, c: f64, r: f64) -> Vec3 {
    let o = spec.ipp(k);
    Vec3::new(o[0], o[1], o[2])
        + Vec3::new(1.0, 0.0, 0.0) * (c * spec.sx)
        + Vec3::new(0.0, 1.0, 0.0) * (r * spec.sy)
}

/// Stored values: `round((f - c) / s)`; column 0 is padding.
fn analytic(spec: &Spec, k: usize) -> Vec<i32> {
    let (s, c) = calib(k);
    (0..usize::from(spec.rows))
        .flat_map(|r| (0..usize::from(spec.cols)).map(move |col| (r, col)))
        .map(|(r, col)| {
            if col == 0 {
                PAD
            } else {
                ((f(pixel_center(spec, k, col as f64, r as f64)) - c) / s).round() as i32
            }
        })
        .collect()
}

fn phantom(series: u32, order: FileOrder, tag: &'static str) -> Spec {
    let mut s = Spec::ct(N);
    s.series = series;
    s.stored = 16;
    s.padding = Some((PAD, PAD));
    s.per_slice = Some(calib);
    s.offsets = Some(drift_offsets());
    s.values = Some(analytic);
    s.order = order;
    s.tag = tag;
    s
}

/// Quantization bound: largest |slope| / 2.
const Q: f64 = 0.25 + 1e-9;

fn build(plan: &IrregularPlan) -> IrregularVolume {
    let m = manager(64);
    build_irregular(
        &m,
        plan,
        &BuildOptions::default(),
        &AtomicBool::new(false),
        &|_| {},
    )
    .expect("kurulum")
}

struct Errors {
    compared: usize,
    max: f64,
}

impl Errors {
    fn new() -> Self {
        Self {
            compared: 0,
            max: 0.0,
        }
    }
    fn add(&mut self, got: f64, want: f64) {
        self.compared += 1;
        self.max = self.max.max((got - want).abs());
    }
}

#[test]
fn drift_phantom_is_sampled_at_true_physical_positions() {
    let dir = TempDir::new("irr-drift");
    let spec = phantom(1, FileOrder::Forward, "drift");
    spec.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    // Old path: irregular spacing rejection; the real diagnostic class is cumulative drift.
    assert!(matches!(
        assess(&index, &key),
        Err(Rejection::IrregularSpacing { .. })
    ));
    let plan = assess_irregular(&index, &key).expect("experimental acceptance");
    assert_eq!(
        step_shape(&plan.planes()).pattern,
        StepPattern::AccumulatedDrift
    );
    let g = plan.geometry.clone();
    // Geometry: positions are the source IPPs themselves (in physical order, relative to the first
    // slice).
    let zs = drift_offsets();
    let geo_err = g
        .positions()
        .iter()
        .zip(&zs)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!(geo_err < 1e-9, "position error {geo_err}");
    let v = build(&plan);

    // 1. Source centers (both filters); the padding column has no data.
    let mut centers = Errors::new();
    for k in 0..N {
        for r in 0..usize::from(spec.rows) {
            for c in 0..usize::from(spec.cols) {
                let p = PatientPoint(pixel_center(&spec, k, c as f64, r as f64));
                for filter in [Filter::Trilinear, Filter::Nearest] {
                    let got = v.sample(p, filter);
                    if c == 0 {
                        assert_eq!(got, None, "dolgu ({k},{r},{c})");
                    } else {
                        centers.add(got.expect("merkez"), f(p.0));
                    }
                }
            }
        }
    }
    assert!(centers.max <= Q, "center error {}", centers.max);

    // 2. Intermediate physical points: between two source planes, fractional row/column.
    let mut between = Errors::new();
    let mut mean_step = Errors::new();
    let mean = zs[N - 1] / (N - 1) as f64;
    for k in 0..N - 1 {
        for t in [0.25, 0.5, 0.73] {
            for (c, r) in [(1.3, 2.6), (7.5, 0.0), (19.9, 15.2), (10.0, 8.0)] {
                let z = zs[k] + t * (zs[k + 1] - zs[k]);
                let mut p = pixel_center(&spec, 0, c, r);
                p.z += z;
                let got = v.sample(PatientPoint(p), Filter::Trilinear).expect("ara");
                between.add(got, f(p));
                // Negative control: the average-step grid assumption samples the same point at
                // index `k = z / average`; the true position is `z(k)`.
                let km = z / mean;
                let s = (km as usize).min(N - 2);
                let zm = zs[s] + (km - s as f64) * (zs[s + 1] - zs[s]);
                let mut q = p;
                q.z += zm - z;
                mean_step.add(f(q), f(p));
            }
        }
    }
    assert!(between.max <= Q, "intermediate point error {}", between.max);
    assert!(
        mean_step.max > 10.0 * Q,
        "negative control must catch average step error: {}",
        mean_step.max
    );

    // 3. Padding neighborhood: a zero-weight padding neighbor does not corrupt the center; weighted
    //    padding has no data.
    let p = pixel_center(&spec, 5, 1.0, 3.0);
    assert!(v.sample(PatientPoint(p), Filter::Trilinear).is_some());
    let mut mid = p;
    mid.z += 0.5 * (zs[6] - zs[5]);
    let got = v
        .sample(PatientPoint(mid), Filter::Trilinear)
        .expect("intermediate, column 1");
    assert!((got - f(mid)).abs() <= Q);
    let near_pad = pixel_center(&spec, 5, 0.4, 3.0);
    assert_eq!(v.sample(PatientPoint(near_pad), Filter::Trilinear), None);

    // 4. First/last slice and out of scope: no extension.
    let first = pixel_center(&spec, 0, 4.0, 4.0);
    let last = pixel_center(&spec, N - 1, 4.0, 4.0);
    assert!(v.sample(PatientPoint(first), Filter::Trilinear).is_some());
    assert!(v.sample(PatientPoint(last), Filter::Trilinear).is_some());
    let below = first - Vec3::new(0.0, 0.0, 0.01);
    let above = last + Vec3::new(0.0, 0.0, 0.01);
    assert_eq!(v.sample(PatientPoint(below), Filter::Trilinear), None);
    assert_eq!(v.sample(PatientPoint(above), Filter::Nearest), None);
    let outside = pixel_center(&spec, 3, 20.6, 4.0);
    assert_eq!(v.sample(PatientPoint(outside), Filter::Trilinear), None);

    // 5. Nearest: slice by physical distance; at the exact midpoint, the upper slice.
    for k in [0, 10, 31] {
        let gap = zs[k + 1] - zs[k];
        let base = pixel_center(&spec, k, 6.0, 6.0);
        let lower = base + Vec3::new(0.0, 0.0, 0.49 * gap);
        let upper = base + Vec3::new(0.0, 0.0, 0.51 * gap);
        let half = base + Vec3::new(0.0, 0.0, 0.5 * gap);
        let want_lo = f(base);
        let want_hi = f(pixel_center(&spec, k + 1, 6.0, 6.0));
        let at = |p: Vec3| v.sample(PatientPoint(p), Filter::Nearest).unwrap();
        assert!((at(lower) - want_lo).abs() <= Q);
        assert!((at(upper) - want_hi).abs() <= Q);
        assert!((at(half) - want_hi).abs() <= Q);
    }

    // 6. Oblique plane: rotated grid through the volume center.
    let center = pixel_center(&spec, 16, 10.0, 8.0);
    let (a, b) = (0.5f64, 0.35f64);
    let u = Vec3::new(a.cos(), 0.0, a.sin());
    let w = Vec3::new(-a.sin() * b.sin(), b.cos(), a.cos() * b.sin());
    let mut oblique = Errors::new();
    let mut missing = 0;
    for i in -40..=40 {
        for j in -40..=40 {
            let p = center + u * (f64::from(i) * 0.37) + w * (f64::from(j) * 0.41);
            match v.sample(PatientPoint(p), Filter::Trilinear) {
                Some(got) => oblique.add(got, f(p)),
                None => missing += 1,
            }
        }
    }
    assert!(
        oblique.compared > 1000,
        "oblique sample {}",
        oblique.compared
    );
    assert!(missing > 0, "oblique plane must extend outside the volume");
    assert!(oblique.max <= Q, "oblique error {}", oblique.max);

    eprintln!(
        "11D_EVIDENCE konum_hata_mm={geo_err:.3e} merkez(n={},max={:.4}) ara(n={},max={:.4}) \
         egik(n={},max={:.4},veri_yok={missing}) ortalama_adim_olumsuz(max={:.3}) kuanta_siniri={Q:.3}",
        centers.compared,
        centers.max,
        between.compared,
        between.max,
        oblique.compared,
        oblique.max,
        mean_step.max
    );
}

/// Forward, backward and mixed file order (InstanceNumber is file order, unrelated to physical
/// order) give the same position sequence and bit-equal samples.
#[test]
fn file_order_and_instance_numbers_do_not_change_the_result() {
    let dir = TempDir::new("irr-order");
    let orders = [
        (1, FileOrder::Forward, "fwd"),
        (2, FileOrder::Reverse, "rev"),
        (3, FileOrder::Shuffled, "mix"),
    ];
    for (series, order, tag) in orders {
        phantom(series, order, tag).write(dir.path());
    }
    let index = scan(dir.path());
    let spec = phantom(1, FileOrder::Forward, "ref");
    let points: Vec<Vec3> = (0..200)
        .map(|i| {
            let i = f64::from(i);
            pixel_center(&spec, 0, 1.0 + (i * 0.37) % 19.0, (i * 0.53) % 16.0)
                + Vec3::new(0.0, 0.0, (i * 0.241) % 47.0)
        })
        .collect();
    let mut seen: Option<(Vec<f64>, Vec<Option<u64>>)> = None;
    for (series, _, _) in orders {
        let plan = assess_irregular(&index, &only_key(&index, 1, series)).expect("kabul");
        let v = build(&plan);
        let values: Vec<Option<u64>> = points
            .iter()
            .map(|&p| {
                v.sample(PatientPoint(p), Filter::Trilinear)
                    .map(f64::to_bits)
            })
            .collect();
        let pos = plan.geometry.positions().to_vec();
        match &seen {
            None => seen = Some((pos, values)),
            Some((p0, v0)) => {
                assert_eq!(&pos, p0, "positions series {series}");
                assert_eq!(&values, v0, "samples series {series}");
            }
        }
    }
}

fn with_offsets(series: u32, tag: &'static str, offsets: Vec<f64>) -> Spec {
    let mut s = Spec::ct(offsets.len());
    s.series = series;
    s.offsets = Some(offsets);
    s.tag = tag;
    s
}

fn drift_spec(series: u32, tag: &'static str) -> Spec {
    with_offsets(series, tag, drift_offsets())
}

/// Rejection table. None is opened; the real rejection is either the same as the regular path or
/// the `IrregularPolicy` subcode.
#[test]
fn only_smooth_drift_opens_and_every_other_pattern_is_rejected() {
    let dir = TempDir::new("irr-reject");
    let steps = |s: &[f64]| {
        let mut z = vec![0.0];
        for (i, x) in s.iter().enumerate() {
            z.push(z[i] + x);
        }
        z
    };
    // 1 acceptance check (cumulative drift).
    drift_spec(1, "drift").write(dir.path());
    // 2 true gap: 1.5 × 6, 3.0, 1.5 × 6 → MissingSlices (experimental path closed).
    with_offsets(
        2,
        "gap",
        steps(&[
            1.5, 1.5, 1.5, 1.5, 1.5, 1.5, 3.0, 1.5, 1.5, 1.5, 1.5, 1.5, 1.5,
        ]),
    )
    .write(dir.path());
    // 3 alternating 1.5 / 2.0.
    with_offsets(3, "alt", steps(&[1.5, 2.0, 1.5, 2.0, 1.5, 2.0, 1.5, 2.0])).write(dir.path());
    // 4 iki plato 1.5 × 5, 2.0 × 5.
    with_offsets(
        4,
        "plateau",
        steps(&[1.5, 1.5, 1.5, 1.5, 1.5, 2.0, 2.0, 2.0, 2.0, 2.0]),
    )
    .write(dir.path());
    // 5 common change.
    with_offsets(
        5,
        "wide",
        steps(&[1.5, 1.6, 1.5, 1.43, 1.5, 1.58, 1.5, 1.44, 1.5]),
    )
    .write(dir.path());
    // 6 irregular + gantry tilt.
    let mut tilt = drift_spec(6, "tilt");
    tilt.shear = [0.0, 0.4, 0.0];
    tilt.write(dir.path());
    // 7 mixed orientation: one slice rotated 3°.
    let mut mixed = drift_spec(7, "mixed");
    mixed.tweak = Some(|k, s: &mut Synth| {
        if k == 4 {
            let (c, si) = (3f64.to_radians().cos(), 3f64.to_radians().sin());
            s.ds(0x0020, 0x0037, &format!("{c}\\{si}\\0\\{}\\{c}\\0", -si));
        }
    });
    mixed.write(dir.path());
    // 8 duplicate positions.
    let mut dup = drift_offsets();
    dup[9] = dup[8];
    with_offsets(8, "dup", dup).write(dir.path());
    // 9 hidden second rejection behind the early IrregularSpacing rejection: slope 0 in one slice.
    let mut cal = drift_spec(9, "calib");
    cal.per_slice = Some(|k| {
        if k == 11 {
            (0.0, -1024.0)
        } else {
            (1.0, -1024.0)
        }
    });
    cal.write(dir.path());
    // 10 unsuitable pixels (photometric interpretation): the catalog rejects early; same rejection
    // on both paths.
    let mut palette = drift_spec(10, "palette");
    palette.tweak = Some(|_, s: &mut Synth| {
        s.cs(0x0028, 0x0004, "PALETTE COLOR");
    });
    palette.write(dir.path());
    // 12 same SOP UID, different content: the catalog sees two slices at the same position;
    // rejection on both paths.
    let copy = drift_spec(12, "dupsop");
    copy.write(dir.path());
    let other = Spec {
        intercept: -1000.0,
        ..drift_spec(12, "dupsop")
    };
    std::fs::write(
        dir.path().join("s1-12").join("dupsop-extra.dcm"),
        other.file_bytes(3, 99),
    )
    .unwrap();
    // 13 hidden second rejection: one slice has no SOP Instance UID.
    let mut nosop = drift_spec(13, "nosop");
    nosop.tweak = Some(|k, s: &mut Synth| {
        if k == 6 {
            s.remove(0x0008, 0x0018);
        }
    });
    nosop.write(dir.path());
    // 11 regular check: the old path opens, the experimental path does not evaluate.
    Spec {
        series: 11,
        tag: "regular",
        ..Spec::ct(12)
    }
    .write(dir.path());

    let index = scan(dir.path());
    let key = |s| only_key(&index, 1, s);
    let policy = |s: u32| match assess_irregular(&index, &key(s)) {
        Err(Rejection::IrregularPolicy(c)) => c,
        other => panic!("series {s}: {other:?}"),
    };
    assert!(assess_irregular(&index, &key(1)).is_ok());
    assert!(matches!(
        assess_irregular(&index, &key(2)),
        Err(Rejection::MissingSlices { .. })
    ));
    assert_eq!(policy(3), "irregular_pattern_alternating");
    assert_eq!(policy(4), "irregular_pattern_two_plateaus");
    assert_eq!(policy(5), "irregular_pattern_widespread");
    assert_eq!(policy(6), "irregular_in_plane_offset");
    assert!(matches!(
        assess_irregular(&index, &key(7)),
        Err(Rejection::MixedOrientation { .. })
    ));
    assert!(matches!(
        assess_irregular(&index, &key(8)),
        Err(Rejection::DuplicatePosition { .. })
    ));
    assert_eq!(
        assess(&index, &key(10)).unwrap_err().code(),
        "unsupported_pixels"
    );
    assert_eq!(
        assess_irregular(&index, &key(10)).unwrap_err().code(),
        "unsupported_pixels"
    );
    {
        let s = 12;
        assert_eq!(
            assess(&index, &key(s)).unwrap_err().code(),
            "duplicate_position"
        );
        assert_eq!(
            assess_irregular(&index, &key(s)).unwrap_err().code(),
            "duplicate_position"
        );
    }
    for (s, hidden) in [(9, "invalid_calibration"), (13, "missing_uid")] {
        assert!(
            matches!(
                assess(&index, &key(s)),
                Err(Rejection::IrregularSpacing { .. })
            ),
            "series {s}: old path first rejection irregular spacing: {:?}",
            assess(&index, &key(s)).err()
        );
        let r = assess_irregular(&index, &key(s)).unwrap_err();
        assert_eq!(r.code(), hidden, "series {s}: hidden second rejection");
    }
    assert!(assess(&index, &key(11)).is_ok());
    assert_eq!(policy(11), "irregular_regular_stack");
}

/// If the source changes, the build is rejected; cancellation and budget rejection return the
/// reservation.
#[test]
fn changed_source_cancel_and_budget_release_everything() {
    let dir = TempDir::new("irr-life");
    let spec = drift_spec(1, "life");
    let files = spec.write(dir.path());
    let index = scan(dir.path());
    let plan = assess_irregular(&index, &only_key(&index, 1, 1)).expect("kabul");

    let m = manager(64);
    let before = reserved(&m);
    let cancel = AtomicBool::new(false);
    let r = build_irregular(&m, &plan, &BuildOptions::default(), &cancel, &|p| {
        if p.done >= 5 {
            cancel.store(true, Ordering::Release);
        }
    });
    assert!(matches!(r, Err(BuildError::Cancelled)), "{:?}", r.err());
    assert_eq!(
        reserved(&m),
        before,
        "reservation returned after cancellation"
    );

    let tiny = ResourceManager::new(ResourceLimits::new(ByteCount::new(16 * 1024)));
    let r = build_irregular(
        &tiny,
        &plan,
        &BuildOptions::default(),
        &AtomicBool::new(false),
        &|_| {},
    );
    assert!(matches!(r, Err(BuildError::Budget(_))), "{:?}", r.err());
    assert_eq!(reserved(&tiny), 0);

    let v = build(&plan);
    drop(v);
    assert_eq!(reserved(&m), before);

    // Source changed after plan: size differs.
    let mut bytes = std::fs::read(&files[7]).unwrap();
    bytes.extend_from_slice(&[0, 0]);
    std::fs::write(&files[7], bytes).unwrap();
    let r = build_irregular(
        &m,
        &plan,
        &BuildOptions::default(),
        &AtomicBool::new(false),
        &|_| {},
    );
    assert!(
        matches!(
            r,
            Err(BuildError::Source { .. } | BuildError::Decode { .. })
        ),
        "{:?}",
        r.err()
    );
    assert_eq!(reserved(&m), before);
}
