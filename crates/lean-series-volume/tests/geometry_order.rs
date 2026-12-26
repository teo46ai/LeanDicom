//! Independence of volume eligibility from input order. Full product path: synthetic DICOM file →
//! real index scan (`lean-index`) → `assess`. The same physical stack, file name order and
//! InstanceNumber order are written forward, backward and mixed, independently; geometry determines
//! the presentation order.
//!
//! Expectations are not taken from production code: corner LPS coordinates are computed
//! independently from the generator parameters (`Spec::ipp`, direction and spacing).
mod common;

use common::*;
use lean_geometry::VoxelCoord;
use lean_index::{StackCandidate, StackClass, StudyIndex};
use lean_series_volume::assess;

const N: usize = 7;
/// Physical slice k → order position. Forward, backward and fixed mixed permutations.
const PERMS: [(&str, [usize; N]); 3] = [
    ("ileri", [0, 1, 2, 3, 4, 5, 6]),
    ("geri", [6, 5, 4, 3, 2, 1, 0]),
    ("karisik", [3, 0, 6, 2, 5, 1, 4]),
];

/// File name order and InstanceNumber are selected independently of the physical slice.
fn write_perm(spec: &Spec, dir: &std::path::Path, name: &[usize; N], inst: &[usize; N]) {
    let sub = dir.join("s");
    std::fs::create_dir_all(&sub).expect("mkdir");
    for k in 0..N {
        let p = sub.join(format!("{}-{:04}.dcm", spec.tag, name[k]));
        std::fs::write(&p, spec.file_bytes(k, inst[k] as i64 + 1)).expect("write");
    }
}

fn candidates(index: &StudyIndex) -> Vec<&StackCandidate> {
    index
        .studies
        .iter()
        .flat_map(|s| s.series.iter())
        .flat_map(|s| s.candidates.iter())
        .collect()
}

/// Physical slice number at the end of the SOP UID (generator `uid(k)` format).
fn phys(c: &StackCandidate, pos: usize) -> usize {
    let uid = c.instances[pos].sop_uid.as_deref().expect("uid");
    uid.rsplit('.').next().unwrap().parse().unwrap()
}

#[derive(Debug, PartialEq)]
struct Outcome {
    candidates: usize,
    class: StackClass,
    assess: Result<(), &'static str>,
}

struct Run {
    outcome: Outcome,
    /// Geometry of the accepted plan; must be bit-equal across orders.
    geometry: Option<lean_geometry::VolumeGeometry>,
    /// Catalog analysis reference (smallest InstanceNumber) and assess reference (first presented
    /// slice), as physical slice numbers.
    catalog_ref: usize,
    assess_ref: usize,
}

fn run(spec: &Spec, name: &[usize; N], inst: &[usize; N]) -> Run {
    let dir = TempDir::new(spec.tag);
    write_perm(spec, dir.path(), name, inst);
    let index = scan(dir.path());
    let cands = candidates(&index);
    let c = cands[0];
    let key = only_key_any(&index);
    let result = assess(&index, &key);
    if let Ok(plan) = &result {
        check_lps(spec, plan);
    }
    Run {
        geometry: result.as_ref().ok().map(|p| p.geometry),
        outcome: Outcome {
            candidates: cands.len(),
            class: c.class,
            assess: result.map(|_| ()).map_err(|e| e.detail()),
        },
        catalog_ref: (0..N).find(|&k| inst[k] == 0).unwrap(),
        assess_ref: phys(c, 0),
    }
}

fn only_key_any(index: &StudyIndex) -> lean_series_volume::SeriesRef {
    let v = keys(index);
    assert!(!v.is_empty());
    v.into_iter().next().unwrap()
}

/// Accepted plan: four corners and first/last slice LPS against an independent expectation;
/// left-right (x) direction.
fn check_lps(spec: &Spec, plan: &lean_series_volume::Plan) {
    let g = &plan.geometry;
    let (cols, rows) = (f64::from(spec.cols), f64::from(spec.rows));
    for k in [0, N - 1] {
        for (i, j) in [
            (0.0, 0.0),
            (cols - 1.0, 0.0),
            (0.0, rows - 1.0),
            (cols - 1.0, rows - 1.0),
        ] {
            let o = spec.ipp(k);
            let want = [
                o[0] + spec.xdir[0] * spec.sx * i + spec.ydir[0] * spec.sy * j,
                o[1] + spec.xdir[1] * spec.sx * i + spec.ydir[1] * spec.sy * j,
                o[2] + spec.xdir[2] * spec.sx * i + spec.ydir[2] * spec.sy * j,
            ];
            let got = g.voxel_to_patient(VoxelCoord { i, j, k: k as f64 }).0;
            let err =
                ((got.x - want[0]).powi(2) + (got.y - want[1]).powi(2) + (got.z - want[2]).powi(2))
                    .sqrt();
            assert!(err < 1e-3, "corner LPS k={k} ({i},{j}): deviation {err} mm");
        }
    }
    let x = g.x_direction();
    assert!(
        (x.x - spec.xdir[0]).abs() < 1e-4 && (x.y - spec.xdir[1]).abs() < 1e-4,
        "left-right direction"
    );
    // Voxel order: the k-th slice of the volume is the k-th physical slice (first = k0, last = k6),
    // against the independent expected IPP.
    for (k, &src) in plan.order.iter().enumerate() {
        let o = plan.slices[src].plane.origin().0;
        let want = spec.ipp(k);
        assert!(
            (o.x - want[0]).abs() + (o.y - want[1]).abs() + (o.z - want[2]).abs() < 1e-6,
            "voxel order k={k}"
        );
    }
}

fn axial(tag: &'static str) -> Spec {
    let mut s = Spec::ct(N);
    s.tag = tag;
    s
}

/// Runs all order combinations; results must be independent of order. Table written to stderr.
fn matrix(spec: &Spec) -> Vec<Run> {
    let mut out = Vec::new();
    for (nn, name) in &PERMS {
        for (ni, inst) in &PERMS {
            let r = run(spec, name, inst);
            eprintln!(
                "{:<14} name={nn:<8} inst={ni:<8} katalog_ref=k{} assess_ref=k{} -> {:?}",
                spec.tag, r.catalog_ref, r.assess_ref, r.outcome
            );
            out.push(r);
        }
    }
    out
}

fn assert_order_independent(spec: &Spec) -> Outcome {
    let runs = matrix(spec);
    let first = &runs[0].outcome;
    for r in &runs {
        assert_eq!(
            &r.outcome, first,
            "{}: result depends on input order (catalog_ref k{}, assess_ref k{})",
            spec.tag, r.catalog_ref, r.assess_ref
        );
        assert_eq!(
            r.geometry, runs[0].geometry,
            "{}: plan geometry depends on order",
            spec.tag
        );
    }
    runs.into_iter().next().unwrap().outcome
}

fn accepted() -> Outcome {
    Outcome {
        candidates: 1,
        class: StackClass::RegularVolumeCandidate,
        assess: Ok(()),
    }
}

#[test]
fn consistent_axial_stack_is_order_independent_and_accepted() {
    assert_eq!(assert_order_independent(&axial("tutarli")), accepted());
}

/// At one end (physical k=0) the in-plane orientation is rotated by ~1e-6 rad; normal and step are
/// the same.
#[test]
fn small_orientation_wobble_at_one_end_is_order_independent() {
    let mut s = axial("yon_k0");
    s.tweak = Some(|k, syn: &mut Synth| {
        if k == 0 {
            syn.ds(0x0020, 0x0037, "1\\0.000001\\0\\-0.000001\\1\\0");
        }
    });
    assert_eq!(assert_order_independent(&s), accepted());
}

#[test]
fn small_orientation_wobble_at_other_end_is_order_independent() {
    let mut s = axial("yon_k6");
    s.tweak = Some(|k, syn: &mut Synth| {
        if k == N - 1 {
            syn.ds(0x0020, 0x0037, "1\\0.000001\\0\\-0.000001\\1\\0");
        }
    });
    assert_eq!(assert_order_independent(&s), accepted());
}

/// In one slice PixelSpacing differs by 4e-6 mm (within grouping tolerance 1e-5, same candidate).
#[test]
fn tiny_pixel_spacing_difference_is_order_independent() {
    let mut s = axial("aralik_k0");
    s.tweak = Some(|k, syn: &mut Synth| {
        if k == 0 {
            syn.ds(0x0028, 0x0030, "0.9\\0.700004");
        }
    });
    assert_eq!(assert_order_independent(&s), accepted());
}

/// Oblique (30 degrees around the x axis), regular.
#[test]
fn oblique_stack_is_order_independent_and_accepted() {
    let mut s = axial("oblik");
    let (c, sn) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
    s.ydir = [0.0, c, sn];
    assert_eq!(assert_order_independent(&s), accepted());
}

/// Regular shift (gantry tilt-like): fixed extra in-plane offset per slice.
#[test]
fn regular_shear_stack_is_order_independent_and_accepted() {
    let mut s = axial("kayma");
    s.shear = [0.0, 0.4, 0.0];
    assert_eq!(assert_order_independent(&s), accepted());
}

/// Orientation difference clearly above tolerance (1e-3 rad): rejected in every order; no new
/// acceptance.
#[test]
fn real_orientation_mismatch_stays_rejected_in_every_order() {
    let mut s = axial("yon_buyuk");
    s.tweak = Some(|k, syn: &mut Synth| {
        if k == 3 {
            syn.ds(0x0020, 0x0037, "1\\0.001\\0\\-0.001\\1\\0");
        }
    });
    let o = assert_order_independent(&s);
    assert_ne!(o.assess, Ok(()));
}

fn rejected_everywhere(spec: &Spec, code: &str) {
    let o = assert_order_independent(spec);
    assert_eq!(o.assess, Err(code), "{}", spec.tag);
}

/// Two slices at the same position: rejected in every order.
#[test]
fn duplicate_position_stays_rejected_in_every_order() {
    let mut s = axial("yinelenen");
    s.offsets = Some(vec![0.0, 2.5, 5.0, 5.0, 7.5, 10.0, 12.5]);
    rejected_everywhere(&s, "duplicate_position");
}

/// Spacing pattern consistent with a gap: rejected in every order; slice not filled.
#[test]
fn gap_pattern_stays_rejected_in_every_order() {
    let mut s = axial("bosluk");
    s.offsets = Some(vec![0.0, 2.5, 5.0, 7.5, 12.5, 15.0, 17.5]);
    rejected_everywhere(&s, "missing_slices");
}

/// Opposite in-plane orientation (x and y reversed, normal the same): mixed orientation in every
/// order.
#[test]
fn opposite_in_plane_direction_stays_rejected_in_every_order() {
    let mut s = axial("zit_yon");
    s.tweak = Some(|k, syn: &mut Synth| {
        if k == 0 {
            syn.ds(0x0020, 0x0037, "-1\\0\\0\\0\\-1\\0");
        }
    });
    rejected_everywhere(&s, "mixed_orientation");
}
