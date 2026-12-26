//! A–O synthetic sets, losslessness invariants, determinism and cancellation.
mod common;

use common::*;
use lean_index::series::*;

fn fd(v: f64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn put(d: &TempDir, name: &str, s: &Synth) {
    d.write(name, &s.build());
}

fn p4(v: f64) -> String {
    format!("{v:.4}")
}

fn ipp(s: &mut Synth, p: [f64; 3]) {
    s.ds(
        0x0020,
        0x0032,
        &format!("{}\\{}\\{}", p4(p[0]), p4(p[1]), p4(p[2])),
    );
}

fn iop(s: &mut Synth, o: [f64; 6]) {
    s.ds(0x0020, 0x0037, &o.map(|v| format!("{v:.6}")).join("\\"));
}

fn mr(st: u32, se: u32, n: i64, z: f64) -> Synth {
    let mut s = slice(st, se, n, z);
    s.cs(0x0008, 0x0060, "MR");
    ipp(&mut s, [0.0, 0.0, z]);
    s
}

fn tag_is(s: &mut Synth, g: u16, e: u16, v: i64) {
    s.is(g, e, &v.to_string());
}
fn temporal(s: &mut Synth, t: i64) {
    tag_is(s, 0x0020, 0x0100, t);
}
fn acq(s: &mut Synth, a: i64) {
    tag_is(s, 0x0020, 0x0012, a);
}
fn echo(s: &mut Synth, n: i64, ms: f64) {
    tag_is(s, 0x0018, 0x0086, n);
    s.ds(0x0018, 0x0081, &p4(ms));
}
fn bval(s: &mut Synth, b: f64) {
    s.raw(0x0018, 0x9087, "FD", fd(b));
}
fn itype(s: &mut Synth, t: &str) {
    s.cs(0x0008, 0x0008, t);
}

fn analyze(r: &ScanReport) -> AnalysisResult {
    SeriesAnalyzer::new(AnalysisOptions::default()).analyze_report(r)
}

fn groups(a: &AnalysisResult, k: GroupKind) -> Vec<&PresentationGroup> {
    a.groups_of_kind(k).collect()
}

/// Losslessness and consistency invariants (for each result).
fn invariants(r: &ScanReport, a: &AnalysisResult) {
    assert_eq!(a.candidates.len(), r.index.candidates().count());
    for g in &a.groups {
        let mut seen = std::collections::HashSet::new();
        for &i in &g.sequence {
            assert!(
                a.instance(&r.index, i).is_some(),
                "reference must be resolved"
            );
            assert!(seen.insert(i), "same image twice in one group");
            assert!(
                a.groups_of(i).contains(&g.id),
                "must be able to go from the source record back to the group"
            );
        }
        let mut total = 0usize;
        for m in &g.members {
            assert!(
                !a.candidates[m.candidate.0 as usize].technical,
                "technical image in group"
            );
            total += m
                .subset
                .as_ref()
                .map_or(a.locators[m.candidate.0 as usize].len as usize, Vec::len);
        }
        assert_eq!(total, g.sequence.len());
        if let Some(grid) = &g.grid {
            for row in &grid.slots {
                assert_eq!(row.len(), g.members.len());
                for (k, cell) in row.iter().enumerate() {
                    if let Some(c) = cell {
                        assert!(g.sequence.contains(c));
                        // A phase's or echo's slice is not moved to another member.
                        assert_eq!(c.candidate, g.members[k].candidate);
                    }
                }
            }
        }
        if let Some(v) = &g.volume {
            assert_eq!(v.order.len(), g.sequence.len());
        }
    }
    // The same instance is not found in two independent volume candidates.
    let mut vol_inst = std::collections::HashSet::new();
    for v in a.physical_volume_candidates().expect("exact analysis") {
        let insts: Vec<InstanceRef> = match v {
            VolumeRef::Candidate(c) => (0..a.locators[c.0 as usize].len)
                .map(|index| InstanceRef {
                    candidate: c,
                    index,
                })
                .collect(),
            VolumeRef::Group(g) => a.groups[g.0 as usize].sequence.clone(),
            VolumeRef::Member { group, ordinal } => {
                let g = &a.groups[group.0 as usize];
                let m = &g.members[ordinal as usize - 1];
                m.subset
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|index| InstanceRef {
                        candidate: m.candidate,
                        index,
                    })
                    .collect()
            }
        };
        for i in insts {
            assert!(vol_inst.insert(i), "same image in two volume candidates");
        }
    }
}

fn run(d: &TempDir) -> (ScanReport, AnalysisResult) {
    let r = scan_dir(d, 4);
    assert!(matches!(r.outcome, ScanOutcome::Completed));
    let before = summary::canonical_index(&r.index);
    let a = analyze(&r);
    invariants(&r, &a);
    assert_eq!(
        before,
        summary::canonical_index(&r.index),
        "source index must not change"
    );
    (r, a)
}

// -------------------------------------------------------------------------- A

#[test]
fn a_regular_ct_500_is_one_volume_candidate() {
    let d = TempDir::new("s-a");
    for k in 0..500 {
        let mut s = slice(1, 1, k + 1, k as f64 * 0.625);
        ipp(&mut s, [0.0, 0.0, k as f64 * 0.625]);
        put(&d, &format!("{k:04}"), &s);
    }
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 1);
    let v = a.physical_volume_candidates().expect("exact analysis");
    assert_eq!(v.len(), 1);
    assert!(matches!(v[0], VolumeRef::Candidate(_)));
    assert!(a.groups.is_empty());
    assert_eq!(r.index.candidates().next().unwrap().instances.len(), 500);
    assert!(!a.provisional);
}

// -------------------------------------------------------------------------- B

fn fragments(d: &TempDir, parts: &[(usize, f64)], tails: &[&str]) {
    let mut n = 0;
    for (b, &(count, start)) in parts.iter().enumerate() {
        for k in 0..count {
            n += 1;
            let z = start + k as f64 * 0.625;
            let mut s = slice(1, 1, n, z);
            ipp(&mut s, [0.0, 0.0, z]);
            acq(&mut s, b as i64 + 1);
            itype(&mut s, &format!("ORIGINAL\\PRIMARY\\AXIAL{}", tails[b]));
            put(d, &format!("{n:04}"), &s);
        }
    }
}

#[test]
fn b_fragmented_ct_merges_to_one_derived_candidate_and_keeps_sources() {
    let d = TempDir::new("s-b");
    fragments(
        &d,
        &[(200, 0.0), (150, 125.0), (150, 218.75)],
        &["\\A", "\\B", "\\C"],
    );
    let (r, a) = run(&d);
    assert_eq!(
        r.index.candidates().count(),
        3,
        "source candidates kept separate"
    );
    let g = groups(&a, GroupKind::FragmentedStack);
    assert_eq!(g.len(), 1);
    let g = g[0];
    assert_eq!(g.sequence.len(), 500);
    assert_eq!(
        g.members
            .iter()
            .map(|m| a.locators[m.candidate.0 as usize].len)
            .collect::<Vec<_>>(),
        [200, 150, 150]
    );
    assert!(g.eligibility.is_volume());
    assert_eq!(g.level, EvidenceLevel::GeometryValidated);
    assert!(g.volume.is_some());
    assert_eq!(
        a.physical_volume_candidates().expect("exact analysis"),
        vec![VolumeRef::Group(g.id)]
    );
}

#[test]
fn b_gap_between_fragments_is_not_filled_and_not_a_volume() {
    let d = TempDir::new("s-b-gap");
    fragments(&d, &[(20, 0.0), (20, 40.0)], &["\\A", "\\B"]);
    let (_, a) = run(&d);
    let g = &groups(&a, GroupKind::FragmentedStack)[0];
    assert_eq!(g.sequence.len(), 40, "no missing slice is produced");
    assert!(matches!(
        g.eligibility,
        Eligibility::NotPhysicalVolume(VolumeBlock::Geometry(_))
    ));
    assert!(g.evidence.contains(&Evidence::GeometryRejected));
    assert!(g.volume.is_none());
    // Source parts remain volume candidates on their own.
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        2
    );
}

#[test]
fn b_overlapping_fragments_are_rejected() {
    let d = TempDir::new("s-b-ovl");
    fragments(&d, &[(20, 0.0), (20, 6.25)], &["\\A", "\\B"]);
    let (_, a) = run(&d);
    let g = &groups(&a, GroupKind::FragmentedStack)[0];
    assert!(!g.eligibility.is_volume());
    assert!(g.evidence.contains(&Evidence::RepeatedPosition));
}

// -------------------------------------------------------------------------- C, D, E

fn phases(
    d: &TempDir,
    st: u32,
    n_phase: i64,
    n_slice: i64,
    skip: Option<(i64, i64)>,
    modality_mr: bool,
) {
    for p in 1..=n_phase {
        for k in 0..n_slice {
            if skip == Some((p, k)) {
                continue;
            }
            let z = k as f64 * 2.0;
            let mut s = if modality_mr {
                mr(st, 1, p * 1000 + k, z)
            } else {
                slice(st, 1, p * 1000 + k, z)
            };
            ipp(&mut s, [0.0, 0.0, z]);
            temporal(&mut s, p);
            acq(&mut s, p);
            tag_is(&mut s, 0x0020, 0x0013, k + 1); // InstanceNumber resets in each phase
            put(d, &format!("p{p}_{k:03}"), &s);
        }
    }
}

#[test]
fn c_two_ct_phases_are_two_candidates_one_temporal_group() {
    let d = TempDir::new("s-c");
    phases(&d, 1, 2, 100, None, false);
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 2);
    let g = groups(&a, GroupKind::TemporalGroup);
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].grid.as_ref().unwrap().slots.len(), 100);
    assert!(g[0].grid.as_ref().unwrap().complete);
    assert_eq!(g[0].level, EvidenceLevel::Explicit);
    assert_eq!(
        g[0].eligibility,
        Eligibility::NotPhysicalVolume(VolumeBlock::MultipleTemporalPhases)
    );
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        2
    );
    assert!(
        a.groups.iter().all(|g| g.volume.is_none()),
        "no 200-slice volume"
    );
    // No clinical phase name: members carry only an order number and a label.
    assert!(matches!(
        g[0].members[0].key,
        MemberKey::TemporalPosition(1)
    ));
}

#[test]
fn d_dynamic_mr_6x40_is_lossless() {
    let d = TempDir::new("s-d");
    phases(&d, 1, 6, 40, None, true);
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 6);
    let g = &groups(&a, GroupKind::TemporalGroup)[0];
    assert_eq!(g.members.len(), 6);
    assert_eq!(g.grid.as_ref().unwrap().slots.len(), 40);
    assert_eq!(g.sequence.len(), 240);
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        6
    );
    assert_eq!(r.index.instance_count(), 240);
}

#[test]
fn e_incomplete_phase_is_flagged_and_nothing_is_invented() {
    let d = TempDir::new("s-e");
    phases(&d, 1, 6, 40, Some((3, 20)), true);
    let (_, a) = run(&d);
    let g = &groups(&a, GroupKind::TemporalGroup)[0];
    let grid = g.grid.as_ref().unwrap();
    assert!(!grid.complete);
    assert!(g.evidence.contains(&Evidence::IncompletePhase));
    assert_eq!(g.sequence.len(), 239);
    assert_eq!(grid.slots.len(), 40);
    let holes: Vec<_> = grid
        .slots
        .iter()
        .enumerate()
        .filter(|(_, r)| r.iter().any(Option::is_none))
        .collect();
    assert_eq!(holes.len(), 1);
    assert!(holes[0].1[2].is_none(), "gap only in phase 3");
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        5,
        "the missing phase itself is not a volume candidate"
    );
}

#[test]
fn inferred_phases_from_acquisition_number_only() {
    // No temporal label, InstanceNumber resets in each phase; the only evidence is
    // AcquisitionNumber.
    let d = TempDir::new("s-inf-acq");
    for p in 1..=4 {
        for k in 0..10 {
            let mut s = mr(1, 1, p * 100 + k, k as f64 * 3.0);
            acq(&mut s, p);
            tag_is(&mut s, 0x0020, 0x0013, k + 1);
            put(&d, &format!("{p}_{k}"), &s);
        }
    }
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 1);
    assert_eq!(
        r.index.candidates().next().unwrap().class,
        StackClass::AmbiguousStack
    );
    let g = &groups(&a, GroupKind::TemporalGroup)[0];
    assert_eq!(g.level, EvidenceLevel::Inferred);
    assert_eq!(g.members.len(), 4);
    assert_eq!(g.grid.as_ref().unwrap().slots.len(), 10);
    assert!(g.evidence.contains(&Evidence::ExplicitAcquisitionNumber));
    assert!(g.members.iter().all(|m| m.volume_eligible));
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        4
    );
}

#[test]
fn inferred_phases_from_instance_chunks_with_shuffled_files() {
    let d = TempDir::new("s-inf-inst");
    let mut all = Vec::new();
    for p in 0..3i64 {
        for k in 0..8i64 {
            let mut s = mr(1, 1, p * 8 + k + 1, k as f64 * 3.0);
            tag_is(&mut s, 0x0020, 0x0013, p * 8 + k + 1);
            all.push(s);
        }
    }
    for (i, s) in all.iter().enumerate().rev() {
        put(&d, &format!("{:03}", (i * 7) % 24), s);
    }
    let (_, a) = run(&d);
    let g = &groups(&a, GroupKind::TemporalGroup)[0];
    assert_eq!(g.members.len(), 3);
    assert!(g.evidence.contains(&Evidence::InstanceNumberChunks));
}

#[test]
fn conflicting_interpretations_stay_ambiguous() {
    // Two valid but DIFFERENT splits: InstanceNumber halves (phase-major) and AcquisitionNumber
    // (p+k pairing). Both contain every position once; neither may be selected.
    let d = TempDir::new("s-inf-amb");
    for p in 0..2i64 {
        for k in 0..8i64 {
            let mut s = mr(1, 1, p * 8 + k + 1, k as f64 * 3.0);
            tag_is(&mut s, 0x0020, 0x0013, p * 8 + k + 1);
            acq(&mut s, (p + k) % 2 + 1);
            put(&d, &format!("{p}_{k}"), &s);
        }
    }
    let (_, a) = run(&d);
    assert!(groups(&a, GroupKind::TemporalGroup).is_empty());
    assert!(a.warnings.iter().any(|w| matches!(
        w,
        AnalysisWarning::AmbiguousPartition {
            interpretations: 2,
            ..
        }
    )));
    assert!(
        a.candidates[0]
            .evidence
            .contains(&Evidence::AmbiguousMetadata)
    );
}

// -------------------------------------------------------------------------- F

#[test]
fn f_dual_echo_two_candidates_30_matches_no_volume_of_60() {
    let d = TempDir::new("s-f");
    for e in 1..=2 {
        for k in 0..30 {
            let mut s = mr(1, 1, e * 100 + k, k as f64 * 5.0);
            echo(&mut s, e, e as f64 * 4.6);
            put(&d, &format!("e{e}_{k:02}"), &s);
        }
    }
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 2);
    let g = &groups(&a, GroupKind::EchoGroup)[0];
    let grid = g.grid.as_ref().unwrap();
    assert!(grid.complete);
    assert_eq!(grid.slots.len(), 30);
    assert!(g.evidence.contains(&Evidence::EchoTimesDiffer));
    assert_eq!(
        g.eligibility,
        Eligibility::NotPhysicalVolume(VolumeBlock::MultipleEchoes)
    );
    assert!(
        groups(&a, GroupKind::TemporalGroup).is_empty(),
        "echo is not counted as a dynamic phase"
    );
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        2
    );
    for row in &grid.slots {
        let (p0, p1) = (
            a.instance(&r.index, row[0].unwrap()).unwrap(),
            a.instance(&r.index, row[1].unwrap()).unwrap(),
        );
        assert_eq!(p0.plane.unwrap().origin(), p1.plane.unwrap().origin());
    }
}

#[test]
fn echo_without_echo_numbers_is_inferred_from_echo_time() {
    let d = TempDir::new("s-f2");
    for e in 0..2i64 {
        for k in 0..12i64 {
            let mut s = mr(1, 1, e * 100 + k, k as f64 * 5.0);
            s.ds(0x0018, 0x0081, if e == 0 { "2.3" } else { "4.6" });
            put(&d, &format!("{e}_{k}"), &s);
        }
    }
    let (_, a) = run(&d);
    let g = &groups(&a, GroupKind::EchoGroup)[0];
    assert_eq!(g.level, EvidenceLevel::Inferred);
    assert_eq!(g.members.len(), 2);
    assert!(groups(&a, GroupKind::TemporalGroup).is_empty());
}

// -------------------------------------------------------------------------- G, H

fn dwi(d: &TempDir, b: f64, adc: bool, base: i64) {
    for k in 0..25 {
        let mut s = mr(1, 1, base + k, k as f64 * 5.0);
        if adc {
            itype(&mut s, "DERIVED\\PRIMARY\\DIFFUSION\\ADC");
        } else {
            itype(&mut s, "ORIGINAL\\PRIMARY\\DIFFUSION\\NONE");
            bval(&mut s, b);
        }
        put(d, &format!("b{base}_{k:02}"), &s);
    }
}

#[test]
fn g_diffusion_groups_b_values_and_keeps_adc_separate() {
    let d = TempDir::new("s-g");
    dwi(&d, 0.0, false, 100);
    dwi(&d, 500.0, false, 200);
    dwi(&d, 1000.0, false, 300);
    dwi(&d, 0.0, true, 400);
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 4);
    let g = &groups(&a, GroupKind::DiffusionGroup)[0];
    assert_eq!(g.members.len(), 3, "ADC does not belong to group b");
    let bs: Vec<f64> = g
        .members
        .iter()
        .map(|m| match m.key {
            MemberKey::BValue(b) => b,
            _ => f64::NAN,
        })
        .collect();
    assert_eq!(bs, [0.0, 500.0, 1000.0]);
    assert_eq!(g.grid.as_ref().unwrap().slots.len(), 25);
    assert!(
        g.evidence
            .contains(&Evidence::GradientDirectionNotAvailable)
    );
    assert_eq!(
        g.eligibility,
        Eligibility::NotPhysicalVolume(VolumeBlock::MultipleBValues)
    );
    let rel: Vec<_> = a
        .relationships
        .iter()
        .filter(|x| x.kind == RelationshipKind::DiffusionRelationship)
        .collect();
    assert_eq!(rel.len(), 1);
    assert!(
        a.candidates
            .iter()
            .any(|c| c.evidence.contains(&Evidence::AdcImage))
    );
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        4
    );
    for m in &g.members {
        assert!(
            !a.candidates[m.candidate.0 as usize]
                .evidence
                .contains(&Evidence::AdcImage)
        );
    }
}

#[test]
fn h_same_b_value_repeated_positions_stay_ambiguous_not_duplicates() {
    let d = TempDir::new("s-h");
    for dir in 0..3i64 {
        for k in 0..10i64 {
            let mut s = mr(1, 1, dir * 100 + k, k as f64 * 5.0);
            bval(&mut s, 1000.0);
            // no gradient direction label; only the acquisition number differs
            acq(&mut s, dir + 1);
            put(&d, &format!("{dir}_{k}"), &s);
        }
    }
    let (r, a) = run(&d);
    let c = r.index.candidates().next().unwrap();
    assert_eq!(c.class, StackClass::AmbiguousStack);
    assert_eq!(c.instances.len(), 30);
    assert!(
        c.instances
            .iter()
            .all(|i| i.duplicate == DuplicateState::Unique),
        "no duplicate SOP decision"
    );
    assert!(a.groups.is_empty(), "no time group is invented");
    let ev = &a.candidates[0].evidence;
    assert!(
        ev.contains(&Evidence::AmbiguousMetadata)
            && ev.contains(&Evidence::GradientDirectionNotAvailable)
    );
    assert!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .is_empty()
    );
}

// -------------------------------------------------------------------------- I

fn rot_x(deg: f64) -> ([f64; 6], [f64; 3]) {
    let t = deg.to_radians();
    (
        [1.0, 0.0, 0.0, 0.0, t.cos(), t.sin()],
        [0.0, -t.sin(), t.cos()],
    )
}

fn lumbar(d: &TempDir, series: u32, angles: &[f64], zstep: f64) {
    let mut n = 0;
    for (b, &ang) in angles.iter().enumerate() {
        let (o, nrm) = rot_x(ang);
        for j in 0..4 {
            n += 1;
            let off = (j as f64 - 1.5) * 4.0;
            let zc = -(b as f64) * zstep;
            let mut s = mr(1, series, n, 0.0);
            iop(&mut s, o);
            ipp(&mut s, [0.0, nrm[1] * off, zc + nrm[2] * off]);
            put(d, &format!("l{series}_{b}_{j}"), &s);
        }
    }
}

#[test]
fn i_five_angulated_lumbar_blocks_are_a_presentation_group_not_a_volume() {
    let d = TempDir::new("s-i");
    lumbar(&d, 1, &[20.0, -20.0, 20.0, -20.0, 20.0], 30.0);
    let (r, a) = run(&d);
    assert_eq!(
        r.index.candidates().next().unwrap().class,
        StackClass::MixedOrientation
    );
    let g = &groups(&a, GroupKind::AngulatedBlocks)[0];
    assert_eq!(g.members.len(), 5);
    assert!(
        g.members
            .iter()
            .all(|m| m.subset.as_ref().unwrap().len() == 4)
    );
    assert_eq!(g.sequence.len(), 20);
    assert_eq!(
        g.eligibility,
        Eligibility::NotPhysicalVolume(VolumeBlock::MixedAngulatedBlocks)
    );
    assert!(g.evidence.contains(&Evidence::AngulatedAxialBlocks));
    assert!(g.volume.is_none());
    assert!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .is_empty()
    );
    let heights: Vec<f64> = g
        .sequence
        .iter()
        .map(|&i| lean_geometry::center_height(&a.instance(&r.index, i).unwrap().plane.unwrap()))
        .collect();
    for b in 0..5 {
        let blk = &heights[b * 4..b * 4 + 4];
        assert!(blk.windows(2).all(|w| w[0] > w[1]), "order within block");
    }
    let firsts: Vec<f64> = (0..5).map(|b| heights[b * 4]).collect();
    assert!(
        firsts.windows(2).all(|w| w[0] > w[1]),
        "block order top→bottom"
    );
    for (k, m) in g.members.iter().enumerate() {
        assert_eq!(m.ordinal as usize, k + 1);
        assert_eq!(m.key, MemberKey::None);
    }
}

#[test]
fn blocks_are_ordered_by_image_center_not_by_corner_origin() {
    let d = TempDir::new("s-i2");
    lumbar(&d, 1, &[22.0, -22.0, 22.0], 22.0);
    let (r, a) = run(&d);
    let g = &groups(&a, GroupKind::AngulatedBlocks)[0];
    let c = r.index.candidates().next().unwrap();
    let mean = |m: &Member| -> f64 {
        let v: Vec<f64> = m
            .subset
            .as_ref()
            .unwrap()
            .iter()
            .map(|&j| lean_geometry::center_height(&c.instances[j as usize].plane.unwrap()))
            .collect();
        v.iter().sum::<f64>() / v.len() as f64
    };
    let means: Vec<f64> = g.members.iter().map(mean).collect();
    assert!(means.windows(2).all(|w| w[0] > w[1]), "{means:?}");
}

#[test]
fn irregular_single_orientation_with_one_missing_slice_is_not_blocks() {
    let d = TempDir::new("s-i3");
    for k in (0..20).filter(|&k| k != 9) {
        let mut s = mr(1, 1, k + 1, k as f64 * 3.0);
        ipp(&mut s, [0.0, 0.0, k as f64 * 3.0]);
        put(&d, &format!("{k}"), &s);
    }
    let (r, a) = run(&d);
    assert_eq!(
        r.index.candidates().next().unwrap().class,
        StackClass::IrregularStack
    );
    assert!(groups(&a, GroupKind::AngulatedBlocks).is_empty());
}

// -------------------------------------------------------------------------- J, K

fn upright_plane(s: &mut Synth, phi_deg: f64, center: [f64; 3], flip: bool) {
    let f = phi_deg.to_radians();
    let (mut x, y) = ([f.cos(), f.sin(), 0.0], [0.0, 0.0, -1.0]);
    if flip {
        x = [-x[0], -x[1], 0.0];
    }
    iop(s, [x[0], x[1], x[2], y[0], y[1], y[2]]);
    // 3 columns × 4 rows, 0.5 mm: center = origin + x*0.5 + y*0.75
    ipp(
        s,
        [
            center[0] - x[0] * 0.5 - y[0] * 0.75,
            center[1] - x[1] * 0.5 - y[1] * 0.75,
            center[2] - x[2] * 0.5 - y[2] * 0.75,
        ],
    );
}

fn fan(d: &TempDir, series: u32, phis: &[f64], flips: &[usize]) {
    for (i, &phi) in phis.iter().enumerate() {
        let mut s = mr(1, series, i as i64 + 1, 0.0);
        upright_plane(&mut s, phi, [10.0, -5.0, 40.0], flips.contains(&i));
        put(d, &format!("f{series}_{i}"), &s);
    }
}

#[test]
fn j_radial_fan_of_12_planes() {
    let d = TempDir::new("s-j");
    let phis: Vec<f64> = (0..12).map(|i| i as f64 * 15.0).collect();
    fan(&d, 1, &phis, &[]);
    let (r, a) = run(&d);
    assert_eq!(
        r.index.candidates().next().unwrap().class,
        StackClass::MixedOrientation
    );
    let g = &groups(&a, GroupKind::RadialFan)[0];
    assert_eq!(g.sequence.len(), 12);
    assert!(g.volume.is_none() && !g.eligibility.is_volume());
    assert!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .is_empty()
    );
    assert!(g.evidence.contains(&Evidence::CommonRadialCenter));
    for w in g.angles_deg.windows(2) {
        assert!(((w[1] - w[0]) - 15.0).abs() < 1e-3, "{:?}", g.angles_deg);
    }
    assert!(groups(&a, GroupKind::AngulatedBlocks).is_empty());
}

#[test]
fn radial_reverse_normals_and_angle_wraparound() {
    let d = TempDir::new("s-j2");
    // θ = φ + 90: φ=75..105 → 165..180|0..15; three planes with reversed normals (the same
    // geometric plane).
    let phis = [75.0, 80.0, 85.0, 90.0, 95.0, 100.0, 105.0];
    fan(&d, 1, &phis, &[1, 4, 5]);
    let (_, a) = run(&d);
    let g = &groups(&a, GroupKind::RadialFan)[0];
    assert_eq!(g.sequence.len(), 7);
    for w in g.angles_deg.windows(2) {
        let diff = (w[1] - w[0]).rem_euclid(180.0);
        assert!(
            (diff - 5.0).abs() < 1e-3,
            "clean order after wrap-around: {:?}",
            g.angles_deg
        );
    }
}

#[test]
fn radial_repeated_plane_is_rejected() {
    let d = TempDir::new("s-j3");
    fan(&d, 1, &[0.0, 30.0, 60.0, 60.0, 90.0], &[]);
    let (_, a) = run(&d);
    assert!(groups(&a, GroupKind::RadialFan).is_empty());
}

#[test]
fn k_false_radial_with_scattered_centers_is_rejected() {
    let d = TempDir::new("s-k");
    let cases = [
        (0.0, [0.0, 0.0, 0.0]),
        (40.0, [150.0, 0.0, 30.0]),
        (75.0, [-120.0, 90.0, -40.0]),
        (110.0, [60.0, -200.0, 10.0]),
        (150.0, [-300.0, 20.0, 90.0]),
    ];
    for (i, (phi, c)) in cases.iter().enumerate() {
        let mut s = mr(1, 1, i as i64 + 1, 0.0);
        upright_plane(&mut s, *phi, *c, false);
        put(&d, &format!("{i}"), &s);
    }
    let (_, a) = run(&d);
    assert!(groups(&a, GroupKind::RadialFan).is_empty());
    assert!(a.warnings.iter().any(|w| matches!(
        w,
        AnalysisWarning::RadialRejected {
            reason: RadialReject::CenterTooFar,
            ..
        }
    )));
}

#[test]
fn radial_with_too_little_coverage_is_rejected() {
    let d = TempDir::new("s-k2");
    fan(&d, 1, &[0.0, 1.0, 2.0, 3.0], &[]);
    let (_, a) = run(&d);
    assert!(groups(&a, GroupKind::RadialFan).is_empty());
}

// -------------------------------------------------------------------------- L, M, N, O

fn stack(d: &TempDir, st: u32, se: u32, n: i64, z0: f64, step: f64, tag: &str) {
    for k in 0..n {
        let z = z0 + k as f64 * step;
        let mut s = slice(st, se, k + 1, z);
        ipp(&mut s, [0.0, 0.0, z]);
        put(d, &format!("{tag}{k:03}"), &s);
    }
}

#[test]
fn l_cross_series_continuation_is_a_relationship_not_a_volume() {
    let d = TempDir::new("s-l");
    stack(&d, 1, 1, 50, 0.0, 1.0, "a");
    stack(&d, 1, 2, 50, 50.0, 1.0, "b");
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 2);
    assert_eq!(a.relationships.len(), 1);
    assert_eq!(
        a.relationships[0].kind,
        RelationshipKind::PossibleSpatialContinuation
    );
    assert_eq!(a.relationships[0].level, EvidenceLevel::GeometryValidated);
    assert!(a.groups.is_empty(), "different series are not merged");
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        2
    );
}

#[test]
fn cross_series_matching_geometry_echo_and_diffusion_relationships() {
    let d = TempDir::new("s-l2");
    for se in 1..=2u32 {
        for k in 0..10 {
            let mut s = mr(1, se, k + 1, k as f64 * 4.0);
            echo(&mut s, se as i64, 10.0 * se as f64);
            put(&d, &format!("{se}_{k}"), &s);
        }
    }
    let (_, a) = run(&d);
    assert_eq!(a.relationships.len(), 1);
    assert_eq!(a.relationships[0].kind, RelationshipKind::EchoRelationship);
    let d = TempDir::new("s-l3");
    for se in 1..=2u32 {
        for k in 0..10 {
            put(&d, &format!("{se}_{k}"), &mr(1, se, k + 1, k as f64 * 4.0));
        }
    }
    let (_, a) = run(&d);
    assert_eq!(a.relationships[0].kind, RelationshipKind::MatchingGeometry);
}

#[test]
fn different_studies_never_relate() {
    let d = TempDir::new("s-l4");
    stack(&d, 1, 1, 20, 0.0, 1.0, "a");
    stack(&d, 2, 1, 20, 20.0, 1.0, "b");
    let (_, a) = run(&d);
    assert!(a.relationships.is_empty());
}

#[test]
fn same_description_or_number_is_not_evidence() {
    let d = TempDir::new("s-l5");
    for se in 1..=2u32 {
        for k in 0..10 {
            let z = k as f64 * 2.0 + f64::from(se) * 1000.0;
            let mut s = slice(1, se, k + 1, z);
            ipp(&mut s, [0.0, 0.0, z]);
            s.lo(0x0008, 0x103E, "AX T2");
            tag_is(&mut s, 0x0020, 0x0011, 5);
            put(&d, &format!("{se}_{k}"), &s);
        }
    }
    let (_, a) = run(&d);
    assert!(
        a.relationships
            .iter()
            .all(|r| r.kind != RelationshipKind::PossibleSpatialContinuation)
    );
}

#[test]
fn m_different_frame_of_reference_no_match() {
    let d = TempDir::new("s-m");
    for se in 1..=2u32 {
        for k in 0..20 {
            let mut s = slice(1, se, k + 1, k as f64);
            ipp(&mut s, [0.0, 0.0, k as f64]);
            s.ui(0x0020, 0x0052, &format!("1.2.3.{se}"));
            put(&d, &format!("{se}_{k}"), &s);
        }
    }
    let (_, a) = run(&d);
    assert_eq!(a.relationships.len(), 1);
    assert_eq!(
        a.relationships[0].kind,
        RelationshipKind::ConflictingRelationship
    );
    assert!(
        a.relationships[0]
            .evidence
            .contains(&Evidence::FrameOfReferenceMismatch)
    );
    assert_eq!(a.relationships[0].level, EvidenceLevel::Rejected);
    assert!(a.groups.is_empty());
}

#[test]
fn missing_frame_of_reference_is_safe() {
    let d = TempDir::new("s-m2");
    for se in 1..=2u32 {
        for k in 0..20 {
            let mut s = slice(1, se, k + 1, k as f64);
            ipp(&mut s, [0.0, 0.0, k as f64]);
            s.remove(0x0020, 0x0052);
            put(&d, &format!("{se}_{k}"), &s);
        }
    }
    let (_, a) = run(&d);
    assert!(a.relationships.is_empty());
    assert!(
        a.warnings
            .iter()
            .any(|w| matches!(w, AnalysisWarning::MissingFrameOfReference { .. }))
    );
}

#[test]
fn n_conflicting_sop_never_becomes_a_volume() {
    let d = TempDir::new("s-n");
    stack(&d, 1, 1, 10, 0.0, 1.0, "a");
    let mut s = slice(1, 1, 3, 2.0); // same SOP UID, different FoR
    ipp(&mut s, [0.0, 0.0, 2.0]);
    s.ui(0x0020, 0x0052, "1.2.3.777");
    put(&d, "dup", &s);
    let (r, a) = run(&d);
    let c = r.index.candidates().next().unwrap();
    assert_eq!(c.class, StackClass::IdentityConflict);
    assert_eq!(
        a.candidates[0].volume,
        Eligibility::NotPhysicalVolume(VolumeBlock::IdentityConflict)
    );
    assert!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .is_empty()
    );
    assert!(a.groups.is_empty() && a.relationships.is_empty());
    assert_eq!(
        r.index.instance_count(),
        11,
        "conflicting records are also kept"
    );
}

#[test]
fn o_technical_images_are_kept_but_derived_is_not_automatically_technical() {
    let d = TempDir::new("s-o");
    let mk = |se: u32, n: i64, ty: &str, tag: &str| {
        for k in 0..n {
            let z = k as f64 * 2.5;
            let mut s = slice(1, se, k + 1, z);
            ipp(&mut s, [0.0, 0.0, z]);
            itype(&mut s, ty);
            put(&d, &format!("{tag}{k}"), &s);
        }
    };
    mk(1, 12, "ORIGINAL\\PRIMARY\\AXIAL", "n");
    mk(2, 3, "ORIGINAL\\PRIMARY\\LOCALIZER", "l");
    mk(3, 3, "ORIGINAL\\PRIMARY\\SCOUT", "s");
    mk(4, 3, "DERIVED\\SECONDARY\\REFERENCE", "r");
    mk(5, 12, "DERIVED\\PRIMARY\\AXIAL", "d");
    let (r, a) = run(&d);
    assert_eq!(r.index.candidates().count(), 5);
    let tech: Vec<bool> = a.candidates.iter().map(|c| c.technical).collect();
    assert_eq!(tech, [false, true, true, true, false]);
    for c in &a.candidates {
        assert_eq!(c.volume.is_volume(), !c.technical);
        if c.technical {
            assert_eq!(
                c.volume,
                Eligibility::NotPhysicalVolume(VolumeBlock::TechnicalImage)
            );
        }
    }
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        2
    );
    assert_eq!(r.index.instance_count(), 33, "technical images are kept");
}

// ---------------------------------------------------------------- determinism / cancellation

type Namer = Box<dyn Fn(usize) -> String>;

fn mixed_dataset(d: &TempDir, order: &dyn Fn(usize) -> String) {
    let mut all: Vec<Synth> = Vec::new();
    for p in 1..=3i64 {
        for k in 0..6i64 {
            let mut s = mr(1, 1, p * 100 + k, k as f64 * 3.0);
            temporal(&mut s, p);
            all.push(s);
        }
    }
    for e in 1..=2i64 {
        for k in 0..6i64 {
            let mut s = mr(1, 2, e * 100 + k, k as f64 * 3.0);
            echo(&mut s, e, 5.0 * e as f64);
            all.push(s);
        }
    }
    let mut n = 0;
    for (b, &ang) in [20.0, -20.0, 20.0].iter().enumerate() {
        let (o, nrm) = rot_x(ang);
        for j in 0..4 {
            n += 1;
            let off = (j as f64 - 1.5) * 4.0;
            let mut s = mr(1, 3, n, 0.0);
            iop(&mut s, o);
            ipp(
                &mut s,
                [0.0, nrm[1] * off, -(b as f64) * 30.0 + nrm[2] * off],
            );
            all.push(s);
        }
    }
    for i in 0..6usize {
        let mut s = mr(1, 4, i as i64 + 1, 0.0);
        upright_plane(&mut s, i as f64 * 20.0, [0.0, 0.0, 0.0], false);
        all.push(s);
    }
    for k in 0..10i64 {
        all.push(mr(1, 5, k + 1, 200.0 + k as f64));
        all.push(mr(1, 6, k + 1, 210.0 + k as f64));
    }
    for (i, s) in all.iter().enumerate() {
        put(d, &order(i), s);
    }
}

#[test]
fn analysis_is_independent_of_workers_order_and_names() {
    let mut reference: Option<String> = None;
    for round in 0..3 {
        let orders: Vec<(&str, usize, Namer)> = vec![
            ("a", 1, Box::new(|i| format!("{i:04}"))),
            ("b", 2, Box::new(|i| format!("{:04}", 999 - i))),
            (
                "c",
                4,
                Box::new(|i| format!("z{}/{:04}.dcm", (i * 7) % 5, (i * 13) % 997)),
            ),
            ("d", 8, Box::new(|i| format!("x{}", (i * 31) % 211))),
        ];
        for (tag, workers, order) in orders {
            let d = TempDir::new(&format!("s-det-{tag}{round}"));
            mixed_dataset(&d, &*order);
            let r = scan_dir(&d, workers);
            let a = analyze(&r);
            invariants(&r, &a);
            for k in [
                GroupKind::TemporalGroup,
                GroupKind::EchoGroup,
                GroupKind::AngulatedBlocks,
                GroupKind::RadialFan,
            ] {
                assert_eq!(groups(&a, k).len(), 1, "{k:?}");
            }
            assert!(
                a.relationships
                    .iter()
                    .any(|r| r.kind == RelationshipKind::PossibleSpatialContinuation)
            );
            let text = a.canonical(&r.index);
            match &reference {
                None => reference = Some(text),
                Some(t) => assert_eq!(t, &text, "round {round} {tag}"),
            }
        }
    }
}

#[test]
fn analysis_cancellation_marks_result_provisional() {
    let d = TempDir::new("s-cancel");
    phases(&d, 1, 3, 10, None, true);
    let r = scan_dir(&d, 2);
    let token = CancellationToken::new();
    token.cancel();
    let a = SeriesAnalyzer::new(AnalysisOptions {
        cancel: Some(token),
        ..Default::default()
    })
    .analyze(&r.index);
    assert!(a.provisional);
    assert!(a.warnings.contains(&AnalysisWarning::Cancelled));
    assert_eq!(a.candidates.len(), 3, "source records are still listed");
    // A full run can be done later (re-analysis).
    assert!(!analyze(&r).provisional);
}

#[test]
fn analysis_of_partial_index_is_provisional() {
    let d = TempDir::new("s-partial");
    phases(&d, 1, 2, 10, None, true);
    let mut r = scan_dir(&d, 2);
    r.outcome = ScanOutcome::Cancelled;
    let a = analyze(&r);
    assert!(a.provisional);
    assert!(a.warnings.contains(&AnalysisWarning::IndexIncomplete));
}

#[test]
fn bucket_limit_is_enforced_with_warning() {
    let d = TempDir::new("s-limit");
    for se in 1..=6u32 {
        stack(&d, 1, se, 3, f64::from(se) * 100.0, 1.0, &format!("s{se}_"));
    }
    let r = scan_dir(&d, 2);
    let a = SeriesAnalyzer::new(AnalysisOptions {
        max_bucket_candidates: 4,
        ..Default::default()
    })
    .analyze(&r.index);
    assert!(
        a.warnings
            .iter()
            .any(|w| matches!(w, AnalysisWarning::BucketTooLarge { candidates: 6 }))
    );
    assert!(a.relationships.is_empty());
}

// ---------------------------------------------------- fix: block threshold

/// Block b geometrically (angles[b], z=-b*zstep); instance numbers are given in `order` sequence.
fn lumbar_ordered(d: &TempDir, angles: &[f64], zstep: f64, order: &[usize]) {
    let mut n = 0;
    for &b in order {
        let (o, nrm) = rot_x(angles[b]);
        for j in 0..4 {
            n += 1;
            let off = (j as f64 - 1.5) * 4.0;
            let mut s = mr(1, 1, n, 0.0);
            iop(&mut s, o);
            ipp(
                &mut s,
                [0.0, nrm[1] * off, -(b as f64) * zstep + nrm[2] * off],
            );
            put(d, &format!("o{b}_{j}"), &s);
        }
    }
}

fn block_centers(r: &ScanReport, a: &AnalysisResult) -> Option<Vec<i64>> {
    let g = groups(a, GroupKind::AngulatedBlocks).into_iter().next()?;
    Some(
        g.sequence
            .iter()
            .map(|&i| {
                (lean_geometry::center_height(&a.instance(&r.index, i).unwrap().plane.unwrap())
                    * 1000.0)
                    .round() as i64
            })
            .collect(),
    )
}

#[test]
fn block_threshold_is_the_normal_angle_between_blocks_acos_0_65() {
    // acos(0.65) = 49.46°. The normals of the ±θ blocks are 2θ degrees apart.
    assert!((0.65_f64.acos().to_degrees() - 49.4584).abs() < 1e-3);
    for (half, accepted) in [(20.0, true), (22.0, true), (24.0, true), (25.0, false)] {
        let d = TempDir::new(&format!("s-thr-{half}"));
        lumbar(&d, 1, &[half, -half, half, -half, half], 30.0);
        let (r, a) = run(&d);
        assert_eq!(
            r.index.candidates().next().unwrap().class,
            StackClass::MixedOrientation
        );
        let found = !groups(&a, GroupKind::AngulatedBlocks).is_empty();
        assert_eq!(
            found,
            accepted,
            "±{half}° (between block normals {}°)",
            2.0 * half
        );
        let cos = (2.0 * half).to_radians().cos();
        assert_eq!(
            cos >= 0.65,
            accepted,
            "decision consistent with threshold: cos={cos:.4}"
        );
        if !accepted {
            // A rejected cluster becomes neither a volume nor a radial; raw records are kept.
            assert!(
                a.physical_volume_candidates()
                    .expect("exact analysis")
                    .is_empty()
            );
            assert!(groups(&a, GroupKind::RadialFan).is_empty());
            assert_eq!(r.index.instance_count(), 20);
        }
    }
}

#[test]
fn block_reference_does_not_depend_on_acquisition_order() {
    // {+26°, 0°, −26°}: if the first plane were the reference, +26 and −26 (52° > 49.46°) would be
    // rejected and 0 accepted. The reference is the central orientation; all instance-number orders
    // must give the same result.
    let angles = [26.0, 0.0, -26.0];
    let mut reference: Option<Vec<i64>> = None;
    for order in [
        [0, 1, 2],
        [2, 1, 0],
        [1, 0, 2],
        [1, 2, 0],
        [0, 2, 1],
        [2, 0, 1],
    ] {
        let d = TempDir::new("s-ref-order");
        lumbar_ordered(&d, &angles, 30.0, &order);
        let (r, a) = run(&d);
        let c = block_centers(&r, &a).expect("block group must be built");
        assert_eq!(c.len(), 12);
        match &reference {
            None => reference = Some(c),
            Some(x) => assert_eq!(x, &c, "order {order:?}"),
        }
    }
}

#[test]
fn block_decision_is_stable_for_forward_reverse_and_shuffled_files() {
    for angles in [[22.0, -22.0, 22.0], [26.0, 0.0, -26.0], [25.0, -25.0, 25.0]] {
        let mut outcomes = Vec::new();
        for (tag, name) in [("f", 0usize), ("r", 1), ("s", 2)] {
            let d = TempDir::new(&format!("s-ord-{tag}"));
            let mut n = 0;
            for (b, &ang) in angles.iter().enumerate() {
                let (o, nrm) = rot_x(ang);
                for j in 0..4 {
                    n += 1;
                    let off = (j as f64 - 1.5) * 4.0;
                    let mut s = mr(1, 1, n, 0.0);
                    iop(&mut s, o);
                    ipp(
                        &mut s,
                        [0.0, nrm[1] * off, -(b as f64) * 30.0 + nrm[2] * off],
                    );
                    let k = b * 4 + j;
                    let fname = match name {
                        0 => format!("{k:03}"),
                        1 => format!("{:03}", 99 - k),
                        _ => format!("{:03}", (k * 7 + 3) % 12),
                    };
                    put(&d, &fname, &s);
                }
            }
            let r = scan_dir(&d, 1 + name * 3);
            let a = analyze(&r);
            invariants(&r, &a);
            outcomes.push(a.canonical(&r.index));
        }
        assert!(outcomes.windows(2).all(|w| w[0] == w[1]), "{angles:?}");
    }
}
