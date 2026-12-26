//! A. File discovery.
mod common;

use common::*;
use std::ffi::OsString;

fn one(st: u32, n: i64) -> Vec<u8> {
    slice(st, 1, n, n as f64).build()
}

#[test]
fn empty_directory() {
    let d = TempDir::new("empty");
    let r = scan_dir(&d, 2);
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.index.instance_count(), 0);
    assert_eq!(r.progress.discovered, 0);
    assert!(r.progress.discovery_complete);
}

#[test]
fn single_file_and_multiple_files() {
    let d = TempDir::new("single");
    let p = d.write("a.dcm", &one(1, 1));
    let q = d.write("b.dcm", &one(1, 2));
    let e = engine(2);
    let r = e.scan(ScanRequest::file(&p)).unwrap();
    assert_eq!(
        (r.outcome.clone(), r.index.instance_count()),
        (ScanOutcome::Completed, 1)
    );
    let r = e.scan(ScanRequest::files([&p, &q])).unwrap();
    assert_eq!(r.index.instance_count(), 2);
    assert_eq!(r.progress.indexed, 2);
}

#[test]
fn nested_multiple_directories_and_recursion_flag() {
    let d = TempDir::new("nested");
    d.write("top.dcm", &one(1, 1));
    d.write("a/b/c/deep.dcm", &one(1, 2));
    d.write("a/mid.dcm", &one(1, 3));
    let e = engine(2);
    let r = e.scan(ScanRequest::directory(d.path(), true)).unwrap();
    assert_eq!(r.index.instance_count(), 3);
    let r = e.scan(ScanRequest::directory(d.path(), false)).unwrap();
    assert_eq!(
        r.index.instance_count(),
        1,
        "with recursion off, only the top folder"
    );
    assert_eq!(index_paths(&r), ["top.dcm"]);
    let r = e
        .scan(ScanRequest::inputs(
            [d.path().join("a/b"), d.path().join("a")],
            true,
        ))
        .unwrap();
    assert_eq!(
        r.index.instance_count(),
        2,
        "subfolder once when the containing folder is present"
    );
}

#[test]
fn extension_is_priority_only_never_a_filter() {
    let d = TempDir::new("ext");
    d.write("nodot", &one(1, 1));
    d.write("UPPER.DCM", &one(1, 2));
    d.write("12345", &one(1, 3));
    d.write("odd.xyz", &one(1, 4)); // DICOM content, misleading extension
    d.write("note.txt", b"merhaba dunya");
    d.write("empty.dcm", b"");
    let r = scan_dir(&d, 2);
    assert_eq!(
        r.index.instance_count(),
        4,
        "all are read regardless of extension"
    );
    assert_eq!(r.progress.discovered, 6);
    assert_eq!(
        r.issue_summary.skipped, 2,
        "txt and empty file: no DICM signature"
    );
    assert!(r.issues.iter().all(|i| i.kind == IssueKind::NotPart10));
    // Explicit skipping is optional.
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        skip_extensions: vec![OsString::from("XYZ"), OsString::from("txt")],
        ..Default::default()
    })
    .unwrap();
    let r = e.scan(ScanRequest::directory(d.path(), true)).unwrap();
    assert_eq!(r.index.instance_count(), 3);
    assert!(
        r.issues
            .iter()
            .any(|i| i.kind == IssueKind::ExtensionSkipped)
    );
}

#[test]
fn unicode_spaced_paths() {
    let d = TempDir::new("uni");
    d.write("Türkçe Klasör/ğüşiöç İĞÜŞ/hasta dosyası.dcm", &one(1, 1));
    d.write("日本語/файл.dcm", &one(1, 2));
    let r = scan_dir(&d, 2);
    assert_eq!(r.index.instance_count(), 2);
    assert!(r.index.sources.iter().all(|s| s.path.exists()));
}

#[test]
fn duplicate_and_overlapping_inputs_are_indexed_once() {
    let d = TempDir::new("dupin");
    let p = d.write("sub/a.dcm", &one(1, 1));
    let r = engine(2)
        .scan(ScanRequest::inputs(
            [p.clone(), p.clone(), d.path().join("sub")],
            false,
        ))
        .unwrap();
    assert_eq!(r.index.instance_count(), 1);
    assert_eq!(
        r.progress.duplicate, 0,
        "selecting the same file twice does not count as a SOP duplicate"
    );
    let r = engine(2)
        .scan(ScanRequest::inputs([p.clone(), p.clone()], false))
        .unwrap();
    assert_eq!(r.index.instance_count(), 1);
    // The same file under a different spelling (path containing `..`) is still counted once.
    let alias = d.path().join("sub").join("..").join("sub").join("a.dcm");
    let r = engine(2)
        .scan(ScanRequest::inputs([p, alias], false))
        .unwrap();
    assert_eq!(r.index.instance_count(), 1);
}

#[test]
fn missing_input_is_reported_not_fatal() {
    let d = TempDir::new("missing");
    let p = d.write("a.dcm", &one(1, 1));
    let r = engine(1)
        .scan(ScanRequest::files([p, d.path().join("yok.dcm")]))
        .unwrap();
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.index.instance_count(), 1);
    assert_eq!(r.issue_summary.failed, 1);
    assert!(matches!(
        r.issues[0].kind,
        IssueKind::Io(std::io::ErrorKind::NotFound)
    ));
}

#[test]
fn file_deleted_during_scan() {
    let d = TempDir::new("deleted");
    for i in 0..6 {
        d.write(&format!("{i}.dcm"), &one(1, i + 1));
    }
    let victim = d.path().join("3.dcm");
    let v = victim.clone();
    let e = IndexEngine::new(ScanOptions {
        workers: 1,
        hooks: TestHooks {
            // Delete right before reading: controlled, not timing-dependent.
            before_read: Some(std::sync::Arc::new(move |p| {
                if p == v {
                    let _ = std::fs::remove_file(p);
                }
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let r = e.scan(ScanRequest::directory(d.path(), true)).unwrap();
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.index.instance_count(), 5);
    assert_eq!(r.issue_summary.failed, 1);
    assert_eq!(r.progress.failed, 1);
    assert_eq!(r.progress.processed, 6);
}

fn junction(link: &std::path::Path, target: &std::path::Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn junction_is_not_followed_by_default_and_loops_terminate_when_followed() {
    let d = TempDir::new("junction");
    let outside = TempDir::new("junction-target");
    outside.write("ext.dcm", &one(2, 1));
    d.write("real.dcm", &one(1, 1));
    if !junction(&d.path().join("link"), outside.path()) {
        eprintln!("SKIPPED: could not create junction (platform/permission)");
        return;
    }
    // Loop: a junction from a folder inside back to the parent folder.
    let _ = junction(&d.path().join("link").join("loop"), d.path());
    let r = scan_dir(&d, 2);
    assert_eq!(r.index.instance_count(), 1, "junction not followed");
    assert!(r.issues.iter().any(|i| i.kind == IssueKind::LinkSkipped));

    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        follow_links: true,
        ..Default::default()
    })
    .unwrap();
    let r = common::join_timeout(e.start(ScanRequest::directory(d.path(), true)).unwrap(), 30);
    assert_eq!(
        r.outcome,
        ScanOutcome::Completed,
        "loop does not run forever"
    );
    assert!(
        r.index.instance_count() >= 2,
        "the target file is also found"
    );
    // TempDir cleanup must not delete the target without deleting the junction first.
    let _ = std::fs::remove_dir(d.path().join("link").join("loop"));
    let _ = std::fs::remove_dir(d.path().join("link"));
}
