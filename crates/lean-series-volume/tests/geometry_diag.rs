//! Observation-only diagnostics for volume rejections. Full product path: synthetic DICOM → real
//! index → `assess` → `diagnose`. The expected category and ratio range are computed by hand from
//! the generator parameters (e.g. normal deviation 0.9 mm / tolerance max(0.02, 2.5 * 0.01) = 0.025
//! mm = 36 times).
mod common;

use common::*;
use lean_series_volume::{
    DeviationBand, GapPattern, INCONSISTENT_CLASS, INCONSISTENT_GEOMETRY, INCONSISTENT_SOURCE,
    Rejection, SpacingPattern, assess, diagnose,
};

/// Shared generator: Spec::ct, n slices, optional offsets. Position `[-100.5, 20.25, 7 + offset]`.
fn stack(tag: &'static str, n: usize, offsets: Option<Vec<f64>>) -> Spec {
    let mut s = Spec::ct(n);
    s.tag = tag;
    s.offsets = offsets;
    s
}

fn outcome(spec: &Spec) -> (Result<(), &'static str>, lean_series_volume::Diagnosis) {
    let dir = TempDir::new(spec.tag);
    spec.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, spec.study, spec.series);
    match assess(&index, &key) {
        Ok(_) => (Ok(()), Default::default()),
        Err(r) => {
            let d = diagnose(&index, &key, &r);
            (Err(r.detail()), d)
        }
    }
}

#[test]
fn normal_spacing_variation_is_separated_from_inplane_shift() {
    // k=4 along normal +0.9 mm: 0.9 / 0.025 = 36-fold.
    let s = stack(
        "normal",
        7,
        Some(vec![0.0, 2.5, 5.0, 7.5, 10.9, 12.5, 15.0]),
    );
    let (r, d) = outcome(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(d.spacing, Some(SpacingPattern::NormalSpacingVaries));
    assert_eq!(d.band, Some(DeviationBand::Over20));
}

fn shifted(tag: &'static str, tweak: fn(usize, &mut Synth)) -> Spec {
    let mut s = stack(tag, 7, None);
    s.tweak = Some(tweak);
    s
}

#[test]
fn nonlinear_inplane_shift_is_its_own_pattern() {
    // Only k=3 shifted in-plane in x by +0.3 mm: 0.3 / 0.025 = 12 times. Normal position same
    // (14.5).
    let s = shifted("duzlem", |k, syn| {
        if k == 3 {
            syn.ds(0x0020, 0x0032, "-100.2\\20.25\\14.5");
        }
    });
    let (r, d) = outcome(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(d.spacing, Some(SpacingPattern::NonlinearInPlaneShift));
    assert_eq!(d.band, Some(DeviationBand::UpTo20));
}

#[test]
fn both_components_are_reported_together() {
    // x +0.3, z +0.3: combined 0.424 / 0.025 = 17 times.
    let s = shifted("ikisi", |k, syn| {
        if k == 3 {
            syn.ds(0x0020, 0x0032, "-100.2\\20.25\\14.8");
        }
    });
    let (r, d) = outcome(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(d.spacing, Some(SpacingPattern::Both));
    assert_eq!(d.band, Some(DeviationBand::UpTo20));
}

#[test]
fn combined_only_deviation_is_not_attributed_to_one_axis() {
    // x +0.02, z +0.02: each component <= 0.025, combined 0.0283 > 0.025 (1.13 times).
    let s = shifted("birlesik", |k, syn| {
        if k == 3 {
            syn.ds(0x0020, 0x0032, "-100.48\\20.25\\14.52");
        }
    });
    let (r, d) = outcome(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(d.spacing, Some(SpacingPattern::CombinedOnly));
    assert_eq!(d.band, Some(DeviationBand::UpTo2));
}

#[test]
fn regular_linear_shear_is_not_a_spacing_defect() {
    let mut s = stack("kayma", 7, None);
    s.shear = [0.0, 0.4, 0.0];
    assert_eq!(outcome(&s).0, Ok(()));
}

#[test]
fn gap_pattern_with_many_intervals_is_majority_regular() {
    let s = stack(
        "bosluk",
        7,
        Some(vec![0.0, 2.5, 5.0, 7.5, 12.5, 15.0, 17.5]),
    );
    let (r, d) = outcome(&s);
    assert_eq!(r, Err("missing_slices"));
    assert_eq!(d.gap, Some(GapPattern::MajorityRegular));
    assert_eq!(d.spacing, None);
}

/// Documented uncertainty: [0,1,3] and [0,2,3] are the same spacing set, both irregular; [0,1,2,4]
/// with few spacings is counted as a "possible gap" and its basis is marked weak.
#[test]
fn few_slice_gap_ambiguity_is_documented() {
    for (tag, off) in [("a013", [0.0, 1.0, 3.0]), ("a023", [0.0, 2.0, 3.0])] {
        let (r, _) = outcome(&stack(tag, 3, Some(off.to_vec())));
        assert_eq!(r, Err("irregular_spacing"), "{tag}");
    }
    let (r, d) = outcome(&stack("a0124", 4, Some(vec![0.0, 1.0, 2.0, 4.0])));
    assert_eq!(r, Err("missing_slices"));
    assert_eq!(d.gap, Some(GapPattern::FewGaps));
}

#[test]
fn inconsistent_subcodes_are_stable_and_main_code_is_kept() {
    for (w, sub) in [
        (INCONSISTENT_CLASS, "inconsistent_class"),
        (INCONSISTENT_GEOMETRY, "inconsistent_geometry"),
        (INCONSISTENT_SOURCE, "inconsistent_source"),
        ("other", "inconsistent_unknown"),
    ] {
        let r = Rejection::Inconsistent(w);
        assert_eq!(r.code(), "inconsistent");
        assert_eq!(r.detail(), "inconsistent");
        assert_eq!(r.subcode(), Some(sub));
    }
    assert_eq!(Rejection::Degenerate.subcode(), None);
}

// ---- Neighbor step pattern. Median m and tolerance max(0.02, m * 0.01) computed by hand. ----

use lean_series_volume::{OutlierShareBand, StepDeviationBand, StepPattern};

fn steps_of(spec: &Spec) -> (Result<(), &'static str>, lean_series_volume::StepShape) {
    let (r, d) = outcome(spec);
    (r, d.steps.expect("step diagnostic"))
}

fn offsets_from(steps: &[f64]) -> Vec<f64> {
    let mut v = vec![0.0];
    for s in steps {
        v.push(v.last().unwrap() + s);
    }
    v
}

#[test]
fn single_outlier_step_in_every_file_order() {
    // Steps 2.5 ×4, 2.9, 2.5 ×2: m = 2.5, single outlier (0.4 > 0.025), relative 0.16, ratio 1/7.
    for (tag, order) in [
        ("tek_ileri", FileOrder::Forward),
        ("tek_geri", FileOrder::Reverse),
        ("tek_karisik", FileOrder::Shuffled),
    ] {
        let mut s = stack(
            tag,
            8,
            Some(offsets_from(&[2.5, 2.5, 2.5, 2.5, 2.9, 2.5, 2.5])),
        );
        s.order = order;
        let (r, st) = steps_of(&s);
        assert_eq!(r, Err("irregular_spacing"), "{tag}");
        assert_eq!(st.pattern, StepPattern::SingleOutlier, "{tag}");
        assert_eq!(st.deviation, Some(StepDeviationBand::UpTo20), "{tag}");
        assert_eq!(st.outliers, Some(OutlierShareBand::UpTo25), "{tag}");
        assert!(!st.multiple_gap);
    }
}

#[test]
fn displaced_single_slice_gives_short_long_pair() {
    // Slice 3, +0.4 mm: steps ... 2.9, 2.1 ...; total 5.0 = 2m. Ratio 2/7 = 28.6%.
    let s = stack(
        "kayik",
        8,
        Some(offsets_from(&[2.5, 2.5, 2.9, 2.1, 2.5, 2.5, 2.5])),
    );
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(st.pattern, StepPattern::DisplacedSlicePair);
    assert_eq!(st.outliers, Some(OutlierShareBand::UpTo50));
}

#[test]
fn two_stable_spacing_regions_are_plateaus() {
    // 2.5 ×4 then 3.0 ×4: sorted [2.5 ×4, 3.0 ×4], m = element 4 = 3.0; the 2.5s are outliers
    // (4/8).
    let s = stack(
        "plato",
        9,
        Some(offsets_from(&[2.5, 2.5, 2.5, 2.5, 3.0, 3.0, 3.0, 3.0])),
    );
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(st.pattern, StepPattern::TwoPlateaus);
    assert_eq!(st.outliers, Some(OutlierShareBand::UpTo50));
}

#[test]
fn alternating_steps_are_their_own_pattern() {
    // 2, 3, 2, 3, 2, 3: m = 3.0, relative deviation 1/3.
    let s = stack(
        "donusum",
        7,
        Some(offsets_from(&[2.0, 3.0, 2.0, 3.0, 2.0, 3.0])),
    );
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(st.pattern, StepPattern::Alternating);
    assert_eq!(st.deviation, Some(StepDeviationBand::UpTo50));
}

#[test]
fn accumulated_small_differences_are_drift_not_outliers() {
    // 2.51 ×4 then 2.49 ×4: each step within 0.02 of m = 2.51; end-line step 2.5, residual 0.04 at
    // slice 4.
    let s = stack(
        "birikim",
        9,
        Some(offsets_from(&[
            2.51, 2.51, 2.51, 2.51, 2.49, 2.49, 2.49, 2.49,
        ])),
    );
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(st.pattern, StepPattern::AccumulatedDrift);
    assert_eq!(st.outliers, Some(OutlierShareBand::Zero));
    assert_eq!(st.deviation, Some(StepDeviationBand::Below1));
}

#[test]
fn widespread_variation_is_not_forced_into_a_shape() {
    // 2.5, 2.8, 2.2, 2.9, 2.5, 2.1, 2.6: m = 2.5, 5/7 outliers; neither alternating nor plateau.
    let s = stack(
        "yaygin",
        8,
        Some(offsets_from(&[2.5, 2.8, 2.2, 2.9, 2.5, 2.1, 2.6])),
    );
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(st.pattern, StepPattern::Widespread);
    assert_eq!(st.outliers, Some(OutlierShareBand::Over50));
}

#[test]
fn few_slices_are_insufficient_without_bands() {
    // 4 slices, 3 steps (< 4).
    let s = stack("az", 4, Some(vec![0.0, 2.5, 5.0, 8.0]));
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(st.pattern, StepPattern::Insufficient);
    assert_eq!((st.deviation, st.outliers), (None, None));
}

#[test]
fn gap_pattern_flags_multiple_separately() {
    let s = stack("kat", 7, Some(vec![0.0, 2.5, 5.0, 7.5, 12.5, 15.0, 17.5]));
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("missing_slices"));
    assert_eq!(st.pattern, StepPattern::SingleOutlier);
    assert!(st.multiple_gap);
}

#[test]
fn inplane_only_problem_is_normal_regular() {
    let s = shifted("yalniz_duzlem", |k, syn| {
        if k == 3 {
            syn.ds(0x0020, 0x0032, "-100.2\\20.25\\14.5");
        }
    });
    let (r, st) = steps_of(&s);
    assert_eq!(r, Err("irregular_spacing"));
    assert_eq!(st.pattern, StepPattern::NormalRegular);
}
