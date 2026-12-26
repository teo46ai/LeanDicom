//! Volume integrity (EchoTime), protection of temporary results, and binding of index to result.
mod common;

use common::*;
use lean_index::series::*;

fn p4(v: f64) -> String {
    format!("{v:.4}")
}

fn mr(st: u32, se: u32, n: i64, z: f64) -> Synth {
    let mut s = slice(st, se, n, z);
    s.cs(0x0008, 0x0060, "MR");
    s.ds(0x0020, 0x0032, &format!("0\\0\\{}", p4(z)));
    s
}

fn analyze(r: &ScanReport) -> AnalysisResult {
    SeriesAnalyzer::new(AnalysisOptions::default()).analyze_report(r)
}

/// z = 0..n-1, the TE of each slice is `te[i]` (None: no label); if `echo_number` is given, it is
/// the same for all slices.
fn te_stack(tag: &str, te: &[Option<&str>], echo_number: Option<i64>) -> (TempDir, ScanReport) {
    let d = TempDir::new(tag);
    for (i, t) in te.iter().enumerate() {
        let mut s = mr(1, 1, i as i64 + 1, i as f64);
        if let Some(t) = t {
            s.ds(0x0018, 0x0081, t);
        }
        if let Some(n) = echo_number {
            s.is(0x0018, 0x0086, &n.to_string());
        }
        d.write(&format!("{i:03}.dcm"), &s.build());
    }
    let r = scan_dir(&d, 2);
    (d, r)
}

fn assert_no_whole_volume(r: &ScanReport, a: &AnalysisResult, why: &str) {
    let cand = r.index.candidates().next().expect("aday");
    assert_eq!(
        cand.instances.len(),
        r.index.instance_count(),
        "2D access preserved: {why}"
    );
    assert_ne!(
        cand.class,
        StackClass::RegularVolumeCandidate,
        "base candidate treated as homogeneous volume: {why}"
    );
    assert!(!a.candidates[0].volume.is_volume(), "{why}");
    assert!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .is_empty(),
        "physical volume candidate produced: {why}"
    );
}

#[test]
fn interleaved_te_without_echo_numbers_is_not_one_volume() {
    let (_d, r) = te_stack(
        "e1",
        &[Some("10"), Some("20"), Some("10"), Some("20")],
        None,
    );
    let a = analyze(&r);
    assert_no_whole_volume(&r, &a, "TE 10,20,10,20");
}

#[test]
fn same_echo_number_with_conflicting_te_is_not_one_volume() {
    let (_d, r) = te_stack(
        "e2",
        &[Some("10"), Some("20"), Some("10"), Some("20")],
        Some(1),
    );
    let a = analyze(&r);
    assert_no_whole_volume(&r, &a, "same EchoNumber, conflicting TE");
}

#[test]
fn partially_missing_te_is_not_decided_as_volume() {
    let (_d, r) = te_stack("e3", &[Some("10"), Some("10"), None, Some("10")], None);
    let a = analyze(&r);
    assert_no_whole_volume(&r, &a, "partially missing TE");
}

#[test]
fn equivalent_decimal_spellings_and_rounding_noise_stay_one_volume() {
    let (_d, r) = te_stack(
        "e4",
        &[Some("10"), Some("10.0"), Some("10.00"), Some("10.004")],
        None,
    );
    let a = analyze(&r);
    let cand = r.index.candidates().next().unwrap();
    assert_eq!(cand.class, StackClass::RegularVolumeCandidate);
    assert_eq!(
        a.physical_volume_candidates()
            .expect("exact analysis")
            .len(),
        1
    );
}

#[test]
fn uniform_or_absent_te_is_a_volume() {
    for (tag, te) in [
        ("e5a", [Some("7.5"), Some("7.5"), Some("7.5"), Some("7.5")]),
        ("e5b", [None, None, None, None]),
    ] {
        let (_d, r) = te_stack(tag, &te, None);
        let a = analyze(&r);
        assert_eq!(
            a.physical_volume_candidates()
                .expect("exact analysis")
                .len(),
            1,
            "{tag}"
        );
    }
}

#[test]
fn cancelled_or_limited_scans_do_not_yield_definitive_volume_candidates() {
    let d = TempDir::new("prov");
    write_stack(&d, "a", 1, 1, 6, 2.0);
    let mut r = scan_dir(&d, 2);
    r.outcome = ScanOutcome::Cancelled;
    let a = analyze(&r);
    assert!(a.provisional);
    assert_eq!(a.physical_volume_candidates(), Err(ProvisionalAnalysis));
    assert_eq!(
        a.preview_volume_candidates().len(),
        1,
        "temporary preview is reachable under a separate name"
    );
    let ok = analyze(&scan_dir(&d, 2));
    assert!(!ok.provisional && ok.physical_volume_candidates().is_ok());
}

#[test]
fn analysis_refuses_a_different_index_of_the_same_shape() {
    let (da, db) = (TempDir::new("ixa"), TempDir::new("ixb"));
    write_stack(&da, "a", 1, 1, 5, 2.0);
    write_stack(&db, "a", 2, 2, 5, 2.0); // same dimensions, different run
    let (ra, rb) = (scan_dir(&da, 1), scan_dir(&db, 1));
    let a = analyze(&ra);
    let id = a.candidates[0].id;
    assert!(a.candidate_record(&ra.index, id).is_some());
    assert!(
        a.candidate_record(&rb.index, id).is_none(),
        "analysis A silently returned a record from index B"
    );
    let r0 = InstanceRef {
        candidate: id,
        index: 0,
    };
    assert!(a.instance(&ra.index, r0).is_some());
    assert!(a.instance(&rb.index, r0).is_none());
}
