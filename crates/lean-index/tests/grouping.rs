//! B. Identity, C. Geometry, D. Basic grouping.
mod common;

use common::*;

fn fd(v: f64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn put(d: &TempDir, name: &str, s: &Synth) {
    d.write(name, &s.build());
}

fn cands(r: &ScanReport) -> Vec<&StackCandidate> {
    r.index.candidates().collect()
}

fn only(r: &ScanReport) -> &StackCandidate {
    let c = cands(r);
    assert_eq!(
        c.len(),
        1,
        "one candidate was expected: {:?}",
        c.iter().map(|c| c.class).collect::<Vec<_>>()
    );
    c[0]
}

fn resize(s: &mut Synth, rows: u16, cols: u16) {
    s.shape(rows, cols, 16, 16, 0);
    s.pixel_ow(vec![0; usize::from(rows) * usize::from(cols) * 2]);
}

// ---------------------------------------------------------------- B. identity

#[test]
fn multiple_studies_and_series_with_identical_numbers_and_descriptions() {
    let d = TempDir::new("ids");
    for st in 1..=2 {
        for se in 1..=2 {
            for n in 1..=3 {
                let mut s = slice(st, se, n, n as f64);
                // Same SeriesNumber and SeriesDescription: NOT an identity.
                s.is(0x0020, 0x0011, "5").lo(0x0008, 0x103E, "AXIAL T1");
                put(&d, &format!("{st}/{se}/{n}.dcm"), &s);
            }
        }
    }
    let r = scan_dir(&d, 3);
    assert_eq!(r.index.studies.len(), 2);
    for st in &r.index.studies {
        assert_eq!(
            st.series.len(),
            2,
            "same number or description does not merge series"
        );
        assert!(st.series.iter().all(|s| s.series_number == Some(5)));
    }
    assert_eq!(r.index.instance_count(), 12);
}

#[test]
fn same_series_uid_in_different_studies_is_never_merged() {
    let d = TempDir::new("sameseries");
    for st in 1..=2 {
        let mut s = slice(st, 1, 1, 0.0);
        s.ui(0x0020, 0x000E, "1.2.826.0.1.3680043.10.999.77");
        put(&d, &format!("{st}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    assert_eq!(r.index.studies.len(), 2);
    assert!(r.index.studies.iter().all(|s| s.series.len() == 1));
}

#[test]
fn duplicate_sop_with_matching_metadata_is_probable_duplicate_and_kept() {
    let d = TempDir::new("dup");
    let s = slice(1, 1, 1, 0.0);
    put(&d, "a.dcm", &s);
    put(&d, "b.dcm", &s);
    put(&d, "c.dcm", &slice(1, 1, 2, 1.0));
    let r = scan_dir(&d, 2);
    let c = only(&r);
    assert_eq!(r.index.instance_count(), 3, "no record is deleted");
    assert_eq!(c.instances.len(), 2);
    assert_eq!(c.excluded_duplicates.len(), 1);
    assert!(matches!(
        c.excluded_duplicates[0].duplicate,
        DuplicateState::ProbableDuplicate { .. }
    ));
    assert!(
        c.instances
            .iter()
            .any(|i| i.duplicate == DuplicateState::Original)
    );
    assert_eq!(r.progress.duplicate, 1);
    // No binary equality claim; the class was not broken by duplicates.
    assert_eq!(c.class, StackClass::RegularVolumeCandidate);
}

#[test]
fn conflicting_sop_uid_blocks_volume_and_overwrites_nothing() {
    let d = TempDir::new("conflict");
    put(&d, "a.dcm", &slice(1, 1, 1, 0.0));
    let mut b = slice(1, 1, 1, 0.0);
    resize(&mut b, 8, 8); // same SOP UID, different size
    put(&d, "b.dcm", &b);
    put(&d, "c.dcm", &slice(1, 1, 2, 1.0));
    put(&d, "d.dcm", &slice(1, 1, 3, 2.0));
    let r = scan_dir(&d, 2);
    assert_eq!(r.index.instance_count(), 4);
    let conflicts = cands(&r)
        .iter()
        .flat_map(|c| c.instances.iter())
        .filter(|i| i.duplicate == DuplicateState::IdentityConflict)
        .count();
    assert_eq!(
        conflicts, 2,
        "both sides are marked as conflicting; neither is chosen"
    );
    assert!(
        cands(&r)
            .iter()
            .any(|c| c.class == StackClass::IdentityConflict)
    );
    assert!(
        cands(&r)
            .iter()
            .filter(|c| c.class == StackClass::IdentityConflict)
            .all(|c| c.volume.is_none())
    );
}

#[test]
fn same_sop_uid_in_different_studies_is_conflict() {
    let d = TempDir::new("conflict2");
    for st in 1..=2 {
        let mut s = slice(st, 1, 1, 0.0);
        s.ui(0x0008, 0x0018, "1.2.826.0.1.3680043.10.999.555");
        put(&d, &format!("{st}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    assert_eq!(r.index.studies.len(), 2);
    assert!(
        cands(&r)
            .iter()
            .all(|c| c.class == StackClass::IdentityConflict)
    );
}

#[test]
fn missing_uids_stay_independent() {
    let d = TempDir::new("missinguid");
    for i in 0..3 {
        let mut s = slice(1, 1, i + 1, i as f64);
        s.remove(0x0020, 0x000D); // StudyInstanceUID yok
        put(&d, &format!("nostudy{i}.dcm"), &s);
    }
    for i in 0..3 {
        let mut s = slice(2, 1, i + 1, i as f64);
        s.remove(0x0020, 0x000E); // SeriesInstanceUID yok
        put(&d, &format!("noseries{i}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    // 3 independent unresolved studies + 1 study with 3 independent unresolved series.
    assert_eq!(r.index.studies.len(), 4);
    let known = r
        .index
        .studies
        .iter()
        .find(|s| s.key.uid().is_some())
        .unwrap();
    assert_eq!(known.series.len(), 3);
    assert!(known.series.iter().all(|s| s.key.uid().is_none()));
    assert!(
        cands(&r)
            .iter()
            .all(|c| c.instances.len() == 1 && c.class == StackClass::SingleImage)
    );
}

#[test]
fn different_frame_of_reference_is_not_one_volume() {
    let d = TempDir::new("for");
    for i in 0..4 {
        let mut s = slice(1, 1, i + 1, i as f64 * 2.0);
        s.ui(
            0x0020,
            0x0052,
            if i < 2 {
                "1.2.826.0.1.3680043.10.999.1.51"
            } else {
                "1.2.826.0.1.3680043.10.999.1.52"
            },
        );
        put(&d, &format!("{i}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    let c = cands(&r);
    assert_eq!(c.len(), 2);
    assert!(c.iter().all(|c| c.instances.len() == 2));
}

// ---------------------------------------------------------------- C. geometry

fn stack_dir(tag: &str, positions: &[f64]) -> (TempDir, ScanReport) {
    let d = TempDir::new(tag);
    for (i, z) in positions.iter().enumerate() {
        put(&d, &format!("{i:03}.dcm"), &slice(1, 1, i as i64 + 1, *z));
    }
    let r = scan_dir(&d, 2);
    (d, r)
}

#[test]
fn regular_axial_stack_is_volume_candidate_and_displays_superior_first() {
    let z: Vec<f64> = (0..10).map(|i| i as f64 * 2.5).collect();
    let (_d, r) = stack_dir("axial", &z);
    let c = only(&r);
    assert_eq!(c.class, StackClass::RegularVolumeCandidate);
    let v = c.volume.as_ref().unwrap();
    assert_eq!(v.geometry.nz(), 10);
    // Presentation: top to bottom (z decreasing) -> the first instance has the highest z.
    let heights: Vec<f64> = c
        .instances
        .iter()
        .map(|i| i.plane.as_ref().unwrap().origin().0.z)
        .collect();
    assert!(heights.windows(2).all(|w| w[0] > w[1]));
    // Volume order: z increasing.
    let vz: Vec<f64> = v
        .order
        .iter()
        .map(|&i| c.instances[i as usize].plane.as_ref().unwrap().origin().0.z)
        .collect();
    assert!(vz.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn reverse_and_random_file_order_give_identical_index() {
    let z: Vec<f64> = (0..8).map(|i| i as f64 * 3.0).collect();
    let mk = |tag: &str, order: &[usize]| {
        let d = TempDir::new(tag);
        for (k, &i) in order.iter().enumerate() {
            // Path name order: the same slice carries the same NAME; write order differs.
            let _ = k;
            put(&d, &format!("{i:03}.dcm"), &slice(1, 1, i as i64 + 1, z[i]));
        }
        let r = scan_dir(&d, 4);
        // Extract the root folder name from the summary.
        let root = d.path().to_string_lossy().into_owned();
        (
            summary::canonical_index(&r.index).replace(&root, "<root>"),
            r,
        )
    };
    let (a, ra) = mk("ord-a", &[0, 1, 2, 3, 4, 5, 6, 7]);
    let (b, _) = mk("ord-b", &[7, 6, 5, 4, 3, 2, 1, 0]);
    let (c, _) = mk("ord-c", &[3, 7, 0, 5, 2, 6, 1, 4]);
    assert_eq!(a, b);
    assert_eq!(a, c);
    assert_eq!(only(&ra).class, StackClass::RegularVolumeCandidate);
}

fn oriented(
    tag: &str,
    iop: [f64; 6],
    pos: impl Fn(f64) -> [f64; 3],
    n: usize,
    step: f64,
) -> ScanReport {
    let d = TempDir::new(tag);
    for i in 0..n {
        let mut s = slice(1, 1, i as i64 + 1, 0.0);
        set_iop(&mut s, iop);
        set_ipp(&mut s, pos(i as f64 * step));
        put(&d, &format!("{i:03}.dcm"), &s);
    }
    scan_dir(&d, 2)
}

#[test]
fn coronal_and_sagittal_stacks_are_ordered_by_their_own_normal_not_z() {
    // Coronal: the slice normal is the y axis; position changes along y, z is fixed.
    let r = oriented(
        "coronal",
        [1.0, 0.0, 0.0, 0.0, 0.0, -1.0],
        |t| [0.0, t, 0.0],
        6,
        2.0,
    );
    let c = only(&r);
    assert_eq!(c.class, StackClass::RegularVolumeCandidate);
    let ys: Vec<f64> = c
        .instances
        .iter()
        .map(|i| i.plane.as_ref().unwrap().origin().0.y)
        .collect();
    assert!(
        ys.windows(2).all(|w| w[0] < w[1]),
        "coronal physical order, not by z: {ys:?}"
    );
    // Sagittal.
    let r = oriented(
        "sagittal",
        [0.0, 1.0, 0.0, 0.0, 0.0, -1.0],
        |t| [t, 0.0, 0.0],
        6,
        2.0,
    );
    let c = only(&r);
    assert_eq!(c.class, StackClass::RegularVolumeCandidate);
    let xs: Vec<f64> = c
        .instances
        .iter()
        .map(|i| i.plane.as_ref().unwrap().origin().0.x)
        .collect();
    // Normal = row × column = (-1,0,0): physical order runs along the normal, i.e. x DECREASING.
    assert!(xs.windows(2).all(|w| w[0] > w[1]), "{xs:?}");
}

#[test]
fn oblique_and_gantry_tilt_stacks() {
    let (c30, s30) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
    // Oblique: positions along the plane normal.
    let r = oriented(
        "oblique",
        [1.0, 0.0, 0.0, 0.0, c30, s30],
        |t| [10.0, -s30 * t, c30 * t],
        6,
        2.0,
    );
    assert_eq!(only(&r).class, StackClass::RegularVolumeCandidate);
    // Gantry tilt: orientation is slanted, slices advance along the z axis (NOT along the normal).
    let r = oriented(
        "tilt",
        [1.0, 0.0, 0.0, 0.0, c30, s30],
        |t| [0.0, 0.0, t],
        6,
        2.0,
    );
    let c = only(&r);
    assert_eq!(c.class, StackClass::RegularVolumeCandidate);
    assert!(c.volume.as_ref().unwrap().geometry.tilt_degrees() > 0.0);
}

#[test]
fn missing_intermediate_slice_is_irregular() {
    let (_d, r) = stack_dir("gap", &[0.0, 1.0, 2.0, 4.0, 5.0, 6.0]);
    let c = only(&r);
    assert_eq!(c.class, StackClass::IrregularStack);
    assert!(c.volume.is_none() && c.geometry_error.is_some());
    assert_eq!(
        c.instances.len(),
        6,
        "an irregular stack is still listed and can be displayed"
    );
}

#[test]
fn duplicate_positions_are_ambiguous() {
    let (_d, r) = stack_dir("samepos", &[0.0, 1.0, 1.0, 2.0]);
    assert_eq!(only(&r).class, StackClass::AmbiguousStack);
}

#[test]
fn mixed_orientation_is_flagged() {
    let d = TempDir::new("mixed");
    for i in 0..3 {
        put(
            &d,
            &format!("ax{i}.dcm"),
            &slice(1, 1, i + 1, i as f64 * 2.0),
        );
        let mut s = slice(1, 1, i + 10, 0.0);
        set_iop(&mut s, [1.0, 0.0, 0.0, 0.0, 0.0, -1.0]);
        set_ipp(&mut s, [0.0, i as f64 * 2.0, 0.0]);
        put(&d, &format!("co{i}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    let c = only(&r);
    assert_eq!(c.class, StackClass::MixedOrientation);
    assert_eq!(c.instances.len(), 6);
}

#[test]
fn invalid_and_missing_geometry() {
    let d = TempDir::new("invalidgeo");
    for i in 0..3 {
        put(&d, &format!("{i}.dcm"), &slice(1, 1, i + 1, i as f64 * 2.0));
    }
    let mut bad = slice(1, 1, 4, 6.0);
    set_iop(&mut bad, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]); // parallel rows/columns
    put(&d, "bad.dcm", &bad);
    let r = scan_dir(&d, 2);
    let c = only(&r);
    assert_eq!(c.class, StackClass::IncompleteGeometry);
    assert!(
        c.instances
            .iter()
            .any(|i| i.plane.is_none() && i.geometry_problem.is_some())
    );

    // None has geometry: a stack displayable by InstanceNumber.
    let d = TempDir::new("nogeo");
    for i in [3i64, 1, 2] {
        let mut s = slice(1, 1, i, 0.0);
        s.remove(0x0020, 0x0032).remove(0x0020, 0x0037);
        put(&d, &format!("{i}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    let c = only(&r);
    assert_eq!(c.class, StackClass::DisplayableStack);
    assert_eq!(
        c.instances
            .iter()
            .map(|i| i.instance_number)
            .collect::<Vec<_>>(),
        [Some(1), Some(2), Some(3)]
    );
    assert!(c.volume.is_none());
}

#[test]
fn single_instance_and_unsupported_pixels() {
    let d = TempDir::new("single");
    put(&d, "a.dcm", &slice(1, 1, 1, 0.0));
    assert_eq!(only(&scan_dir(&d, 1)).class, StackClass::SingleImage);

    let d = TempDir::new("jpeg");
    for i in 0..3 {
        let mut s = slice(1, 1, i + 1, i as f64);
        s.transfer_syntax("1.2.840.10008.1.2.4.50")
            .pixel_encapsulated(vec![1, 2, 3, 4]);
        put(&d, &format!("{i}.dcm"), &s);
    }
    let r = scan_dir(&d, 1);
    let c = only(&r);
    assert_eq!(c.class, StackClass::UnsupportedPixels);
    assert!(!c.signature.decodable_pixels);
}

// ------------------------------------------------------------ D. basic grouping

#[test]
fn echoes_temporal_positions_and_b_values_split_candidates() {
    let d = TempDir::new("mr");
    for echo in 1..=2 {
        for n in 0..3 {
            let mut s = slice(1, 1, echo * 10 + n, n as f64 * 2.0);
            s.is(0x0018, 0x0086, &echo.to_string());
            put(&d, &format!("e{echo}_{n}.dcm"), &s);
        }
    }
    for t in 1..=3 {
        for n in 0..2 {
            let mut s = slice(1, 2, t * 10 + n, n as f64 * 2.0);
            s.is(0x0020, 0x0100, &t.to_string());
            put(&d, &format!("t{t}_{n}.dcm"), &s);
        }
    }
    for (bi, b) in [0.0, 500.0, 1000.0].iter().enumerate() {
        for n in 0..2 {
            let mut s = slice(1, 3, bi as i64 * 10 + n, n as f64 * 2.0);
            s.raw(0x0018, 0x9087, "FD", fd(*b));
            put(&d, &format!("b{bi}_{n}.dcm"), &s);
        }
    }
    let r = scan_dir(&d, 3);
    let st = &r.index.studies[0];
    assert_eq!(st.series.len(), 3);
    assert_eq!(st.series[0].candidates.len(), 2, "two echoes");
    assert_eq!(st.series[1].candidates.len(), 3, "three temporal positions");
    assert_eq!(st.series[2].candidates.len(), 3, "three b-values");
    let echoes: Vec<_> = st.series[0]
        .candidates
        .iter()
        .map(|c| c.signature.echo_number)
        .collect();
    assert_eq!(echoes, [Some(1), Some(2)]);
    let bs: Vec<_> = st.series[2]
        .candidates
        .iter()
        .map(|c| c.signature.diffusion_b_value)
        .collect();
    assert_eq!(bs, [Some(0.0), Some(500.0), Some(1000.0)]);
}

#[test]
fn localizer_and_diagnostic_images_coexist_and_nothing_is_hidden() {
    let d = TempDir::new("loc");
    for n in 0..3 {
        let mut s = slice(1, 1, n + 1, n as f64 * 2.0);
        s.cs(0x0008, 0x0008, "ORIGINAL\\PRIMARY\\AXIAL");
        put(&d, &format!("d{n}.dcm"), &s);
    }
    for n in 0..2 {
        let mut s = slice(1, 1, n + 10, 0.0);
        s.cs(0x0008, 0x0008, "ORIGINAL\\PRIMARY\\LOCALIZER");
        s.lo(0x0008, 0x103E, "Diagnostic head"); // description does not decide the outcome
        put(&d, &format!("l{n}.dcm"), &s);
    }
    let mut s = slice(1, 1, 20, 0.0);
    s.cs(0x0008, 0x0008, "DERIVED\\SECONDARY");
    put(&d, "derived.dcm", &s);
    // Misleading description: not hidden or classified because of a single word.
    let mut s = slice(1, 2, 1, 0.0);
    s.lo(0x0008, 0x103E, "scout of the best reference scanogram");
    put(&d, "desc.dcm", &s);
    let r = scan_dir(&d, 2);
    assert_eq!(r.index.instance_count(), 7, "no image was deleted");
    let series = &r.index.studies[0].series;
    let roles: Vec<ImageRole> = series[0].candidates.iter().map(|c| c.role).collect();
    assert!(roles.contains(&ImageRole::Localizer));
    assert!(roles.contains(&ImageRole::Derived));
    assert!(roles.contains(&ImageRole::Unspecified));
    assert_eq!(
        series[1].candidates[0].role,
        ImageRole::Unspecified,
        "description text does not decide the role"
    );
    let loc = series[0]
        .candidates
        .iter()
        .find(|c| c.role == ImageRole::Localizer)
        .unwrap();
    assert_eq!(loc.instances.len(), 2);
}

#[test]
fn different_dimensions_and_spacing_split_but_acquisition_number_does_not() {
    let d = TempDir::new("tech");
    for n in 0..3 {
        put(
            &d,
            &format!("a{n}.dcm"),
            &slice(1, 1, n + 1, n as f64 * 2.0),
        );
    }
    for n in 0..2 {
        let mut s = slice(1, 1, n + 10, n as f64 * 2.0);
        resize(&mut s, 8, 8);
        put(&d, &format!("big{n}.dcm"), &s);
    }
    for n in 0..2 {
        let mut s = slice(1, 1, n + 20, n as f64 * 2.0);
        s.ds(0x0028, 0x0030, "0.6\\0.6");
        put(&d, &format!("sp{n}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    assert_eq!(cands(&r).len(), 3);

    // A different AcquisitionNumber alone does not separate.
    let d = TempDir::new("acq");
    for n in 0..4 {
        let mut s = slice(1, 1, n + 1, n as f64 * 2.0);
        s.is(0x0020, 0x0012, &(n % 3 + 1).to_string());
        put(&d, &format!("{n}.dcm"), &s);
    }
    let r = scan_dir(&d, 2);
    let c = only(&r);
    assert_eq!(c.distinct_acquisition_numbers, 3);
    assert_eq!(c.class, StackClass::RegularVolumeCandidate);

    // A spacing difference within the threshold (1e-7) stays in the same candidate.
    let d = TempDir::new("tol");
    for n in 0..3 {
        let mut s = slice(1, 1, n + 1, n as f64 * 2.0);
        s.ds(
            0x0028,
            0x0030,
            if n == 1 { "0.5000001\\0.5" } else { "0.5\\0.5" },
        );
        put(&d, &format!("{n}.dcm"), &s);
    }
    assert_eq!(only(&scan_dir(&d, 2)).instances.len(), 3);
}

// ------------------------------------------------ renaming / path independence

#[test]
fn renaming_and_relocating_files_does_not_change_logical_grouping() {
    // Mixed data: two series, echo, localizer, close spacing, missing slice.
    let build = |d: &TempDir, name: &dyn Fn(usize) -> String| {
        let mut all: Vec<Synth> = Vec::new();
        for n in 0..6 {
            all.push(slice(1, 1, n + 1, n as f64 * 2.0));
        }
        for n in 0..4 {
            let mut s = slice(
                1,
                2,
                n + 1,
                if n > 1 {
                    n as f64 * 2.0 + 2.0
                } else {
                    n as f64 * 2.0
                },
            );
            s.is(0x0018, 0x0086, &(n % 2 + 1).to_string());
            all.push(s);
        }
        for n in 0..2 {
            let mut s = slice(1, 1, n + 30, 0.0);
            s.cs(0x0008, 0x0008, "ORIGINAL\\PRIMARY\\LOCALIZER");
            all.push(s);
        }
        for (i, s) in all.iter().enumerate() {
            put(d, &name(i), s);
        }
    };
    let a = TempDir::new("rename-a");
    build(&a, &|i| format!("{i:03}.dcm"));
    let b = TempDir::new("rename-b");
    build(&b, &|i| {
        format!("zz{}/Ünicode dosya {}.img", (i * 7) % 5, 1000 - i)
    });
    let c = TempDir::new("rename-c");
    build(&c, &|i| format!("{}", (i * 13) % 17));
    let ra = summary::canonical_logical(&scan_dir(&a, 1).index);
    assert_eq!(ra, summary::canonical_logical(&scan_dir(&b, 4).index));
    assert_eq!(ra, summary::canonical_logical(&scan_dir(&c, 8).index));
}

#[test]
fn near_equal_spacing_chain_clusters_independently_of_names() {
    // Chain: 0.5, 0.500006, 0.500012 (neighbors within threshold, ends outside).
    let vals = ["0.500012", "0.5", "0.500006", "0.5", "0.500012", "0.500006"];
    let mk = |tag: &str, rev: bool| {
        let d = TempDir::new(tag);
        for (i, v) in vals.iter().enumerate() {
            let mut s = slice(1, 1, i as i64 + 1, i as f64 * 2.0);
            s.ds(0x0028, 0x0030, &format!("{v}\\{v}"));
            let k = if rev { vals.len() - i } else { i };
            put(&d, &format!("f{k:02}.dcm"), &s);
        }
        summary::canonical_logical(&scan_dir(&d, 2).index)
    };
    assert_eq!(mk("chain-a", false), mk("chain-b", true));
}
