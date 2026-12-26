//! E. Concurrency, cancellation, limits. F. Integrity. Synchronization is done with `Gate` and test
//! hooks; no random sleep. Every pending wait has a timeout, so a deadlock test does not hang.
mod common;

use common::*;
use std::sync::Arc;
use std::time::Duration;

fn many(tag: &str, n: i64) -> TempDir {
    let d = TempDir::new(tag);
    for i in 0..n {
        d.write(
            &format!("{:04}.dcm", i),
            &slice(1, 1, i + 1, i as f64 * 2.0).build(),
        );
    }
    d
}

fn invariants(r: &ScanReport) {
    let p = &r.progress;
    let ext_skipped = r
        .issues
        .iter()
        .filter(|i| i.kind == IssueKind::ExtensionSkipped)
        .count() as u64;
    assert_eq!(r.stats.permits_outstanding, 0, "leaked permit");
    assert_eq!(
        p.processed,
        p.indexed + p.unsupported + p.invalid + p.failed + (p.skipped - ext_skipped),
        "counter relation: {p:?} {:?}",
        r.issue_summary
    );
    assert_eq!(
        r.index.instance_count() as u64,
        p.indexed,
        "missing or extra instance"
    );
    assert_eq!(p.queued, p.processed + r.stats.abandoned_jobs);
}

// ------------------------------------------------------ worker count and determinism

#[test]
fn worker_counts_1_2_4_8_give_identical_logical_index() {
    let d = many("workers", 40);
    for i in 0..5 {
        d.write(&format!("junk{i}.txt"), b"not dicom");
    }
    d.write("sub/dup.dcm", &slice(1, 1, 3, 4.0).build()); // duplicate SOP
    let base = canonical_report(&scan_dir(&d, 1));
    for w in [2, 4, 8] {
        let r = scan_dir(&d, w);
        invariants(&r);
        assert_eq!(base, canonical_report(&r), "worker={w}");
        assert_eq!(r.stats.workers, w);
    }
}

fn canonical_report(r: &ScanReport) -> String {
    summary::canonical_report(r)
}

#[test]
fn queue_capacity_one_completes_with_bounded_pending() {
    let d = many("cap1", 60);
    let e = IndexEngine::new(ScanOptions {
        workers: 3,
        limits: ScanLimits {
            max_pending_files: 1,
            max_pending_results: 1,
            max_open_files: 1,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let r = join_timeout(e.start(ScanRequest::directory(d.path(), true)).unwrap(), 60);
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.index.instance_count(), 60);
    assert!(r.stats.max_pending_jobs <= 1 && r.stats.max_pending_results <= 1);
    assert_eq!(r.stats.max_concurrent_jobs, 1, "open file limit 1");
    invariants(&r);
}

#[test]
fn bounded_resources_hold_under_load() {
    let d = many("bounded", 300);
    let e = IndexEngine::new(ScanOptions {
        workers: 4,
        limits: ScanLimits {
            max_pending_files: 8,
            max_pending_results: 8,
            max_open_files: 2,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let r = join_timeout(e.start(ScanRequest::directory(d.path(), true)).unwrap(), 60);
    assert!(r.stats.max_pending_jobs <= 8 && r.stats.max_pending_results <= 8);
    assert!(r.stats.max_concurrent_jobs <= 2);
    assert!(r.stats.peak_admitted_bytes <= ScanLimits::default().max_inflight_metadata_bytes);
    invariants(&r);
}

// ------------------------------------------------------ events

#[test]
fn slow_consumer_never_blocks_scan_and_terminal_event_survives() {
    let d = many("slow", 200);
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        event_capacity: 2,
        progress_interval: Duration::from_millis(1),
        ..Default::default()
    })
    .unwrap();
    let mut h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    let rx = h.take_events().unwrap(); // never read
    let r = join_timeout(h, 60);
    assert_eq!(r.outcome, ScanOutcome::Completed);
    let mut last = None;
    while let Some(ev) = rx.try_recv() {
        last = Some(ev);
    }
    assert!(
        matches!(last, Some(ScanEvent::Completed { .. })),
        "terminal event is kept: {last:?}"
    );
    assert!(
        rx.dropped() > 0 || r.stats.events_dropped > 0,
        "capacity 2: event should have been dropped"
    );
}

#[test]
fn events_arrive_in_order_for_active_consumer() {
    let d = many("events", 12);
    let e = engine(2);
    let mut h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    let rx = h.take_events().unwrap();
    let r = join_timeout(h, 30);
    let mut evs = Vec::new();
    while let Some(ev) = rx.try_recv() {
        evs.push(ev);
    }
    assert!(matches!(evs.first(), Some(ScanEvent::Started { .. })));
    assert!(matches!(evs.last(), Some(ScanEvent::Completed { .. })));
    let first = evs
        .iter()
        .position(|e| matches!(e, ScanEvent::FirstDisplayCandidate { .. }));
    let study = evs
        .iter()
        .position(|e| matches!(e, ScanEvent::StudyDiscovered { .. }));
    assert!(first.is_some() && study.is_some());
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, ScanEvent::StudyDiscovered { .. }))
            .count(),
        1
    );
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, ScanEvent::SeriesDiscovered { .. }))
            .count(),
        1
    );
    assert!(r.stats.first_candidate.is_some());
}

#[test]
fn closed_event_receiver_does_not_stop_or_hang_scan() {
    let d = many("closedrx", 50);
    let mut h = engine(2)
        .start(ScanRequest::directory(d.path(), true))
        .unwrap();
    drop(h.take_events());
    let r = join_timeout(h, 30);
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.index.instance_count(), 50);
}

// ------------------------------------------------------ cancel

#[test]
fn cancel_at_startup() {
    let d = many("cancel0", 50);
    let token = CancellationToken::new();
    token.cancel();
    let h = engine(4)
        .start_with_token(ScanRequest::directory(d.path(), true), token)
        .unwrap();
    let r = join_timeout(h, 30);
    assert_eq!(r.outcome, ScanOutcome::Cancelled);
    assert_eq!(r.progress.processed, 0);
    invariants(&r);
}

#[test]
fn cancel_during_discovery() {
    let d = many("cancel-disc", 50);
    let gate = Gate::new();
    let g = gate.clone();
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        hooks: TestHooks {
            before_enqueue: Some(Arc::new(move |_| g.enter_and_wait())),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    assert!(gate.wait_entered(1), "discovery waiting on the first file");
    h.cancel();
    h.cancel(); // idempotent
    gate.open();
    let r = join_timeout(h, 30);
    assert_eq!(r.outcome, ScanOutcome::Cancelled);
    assert!(
        r.progress.discovered < 50,
        "no new file was discovered: {}",
        r.progress.discovered
    );
    invariants(&r);
}

#[test]
fn cancel_during_worker_processing_keeps_consistent_partial_index() {
    let d = many("cancel-work", 100);
    let gate = Gate::new();
    let g = gate.clone();
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        hooks: TestHooks {
            before_read: Some(Arc::new(move |_| g.enter_and_wait())),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    assert!(gate.wait_entered(2), "two workers held before reading");
    h.cancel();
    gate.open();
    let r = join_timeout(h, 30);
    assert_eq!(r.outcome, ScanOutcome::Cancelled);
    assert!(r.progress.processed < 100);
    assert!(r.stats.abandoned_jobs > 0 || r.progress.queued < 100);
    invariants(&r);
}

#[test]
fn cancel_with_full_queues_does_not_deadlock() {
    let d = many("cancel-full", 100);
    let gate = Gate::new();
    let g = gate.clone();
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        limits: ScanLimits {
            max_pending_files: 1,
            max_pending_results: 1,
            ..Default::default()
        },
        hooks: TestHooks {
            before_read: Some(Arc::new(move |_| g.enter_and_wait())),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    assert!(gate.wait_entered(2));
    // Workers are held; the work queue is full and discovery is waiting on push. Cancellation wakes
    // them.
    h.cancel();
    gate.open();
    let r = join_timeout(h, 30);
    assert_eq!(r.outcome, ScanOutcome::Cancelled);
    invariants(&r);
}

#[test]
fn cancel_while_waiting_on_empty_queue_and_repeated_from_threads() {
    let d = many("cancel-idle", 3);
    let gate = Gate::new();
    let g = gate.clone();
    // While discovery waits on a single file, the workers wait on the empty queue.
    let e = IndexEngine::new(ScanOptions {
        workers: 4,
        hooks: TestHooks {
            before_enqueue: Some(Arc::new(move |_| g.enter_and_wait())),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    assert!(gate.wait_entered(1));
    let token = h.token();
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let t = token.clone();
            std::thread::spawn(move || t.cancel())
        })
        .collect();
    for t in hs {
        t.join().unwrap();
    }
    h.cancel();
    gate.open();
    let r = join_timeout(h, 30);
    assert_eq!(r.outcome, ScanOutcome::Cancelled);
    invariants(&r);
}

#[test]
fn cancel_racing_with_completion_is_consistent() {
    for round in 0..20 {
        let d = many(&format!("race{round}"), 5);
        let h = engine(2)
            .start(ScanRequest::directory(d.path(), true))
            .unwrap();
        let t = h.token();
        let th = std::thread::spawn(move || t.cancel());
        let r = join_timeout(h, 30);
        th.join().unwrap();
        assert!(matches!(
            r.outcome,
            ScanOutcome::Completed | ScanOutcome::Cancelled
        ));
        invariants(&r);
    }
}

#[test]
fn dropping_handle_cancels_and_joins_threads() {
    let d = many("drop", 100);
    let probe = Arc::new(());
    let p = Arc::clone(&probe);
    let gate = Gate::new();
    let g = gate.clone();
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        hooks: TestHooks {
            before_read: Some(Arc::new(move |_| {
                let _keep = &p;
                g.enter_and_wait();
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    assert!(gate.wait_entered(1));
    let g2 = gate.clone();
    let opener = std::thread::spawn(move || g2.open());
    drop(h); // cancels and waits for the threads
    opener.join().unwrap();
    drop(e); // the hook (and the probe clone inside it) is dropped together with the engine.
    assert_eq!(
        Arc::strong_count(&probe),
        1,
        "orphaned thread holds no hook copy"
    );
}

// ------------------------------------------------------ errors and limits

#[test]
fn worker_errors_are_counted_and_scan_completes() {
    let d = many("errors", 10);
    d.write("trunc.dcm", &slice(1, 1, 99, 0.0).build()[..200]);
    d.write("garbage.dcm", &[0xAB; 300]);
    d.write("nonimage.dcm", &{
        let mut s = slice(1, 1, 98, 0.0);
        s.remove(0x0028, 0x0010);
        s.build()
    });
    let mut deflated = slice(1, 1, 97, 0.0);
    deflated.transfer_syntax("1.2.840.10008.1.2.1.99");
    d.write("deflated.dcm", &deflated.build());
    let r = scan_dir(&d, 3);
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.index.instance_count(), 10);
    assert_eq!(r.progress.invalid, 1, "truncated file");
    assert_eq!(r.progress.unsupported, 2, "non-image object and Deflated");
    assert_eq!(r.issue_summary.skipped, 1, "no DICM");
    invariants(&r);
}

#[test]
fn indexed_instance_limit_keeps_partial_results_and_reports() {
    let d = many("limit-inst", 40);
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        limits: ScanLimits {
            max_indexed_instances: 5,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let r = join_timeout(e.start(ScanRequest::directory(d.path(), true)).unwrap(), 30);
    assert_eq!(
        r.outcome,
        ScanOutcome::LimitReached(LimitReason::IndexedInstances)
    );
    assert_eq!(r.index.instance_count(), 5);
    assert!(
        r.issues
            .iter()
            .any(|i| i.kind == IssueKind::InstanceLimitSkipped)
            || r.stats.abandoned_jobs > 0
    );
    invariants(&r);
}

#[test]
fn discovered_file_limit_reports_limit_but_indexes_what_was_discovered() {
    let d = many("limit-disc", 30);
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        limits: ScanLimits {
            max_discovered_files: 7,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let r = join_timeout(e.start(ScanRequest::directory(d.path(), true)).unwrap(), 30);
    assert_eq!(
        r.outcome,
        ScanOutcome::LimitReached(LimitReason::DiscoveredFiles)
    );
    assert_eq!(r.progress.discovered, 7);
    assert_eq!(r.index.instance_count(), 7, "discovered files are not lost");
    invariants(&r);
}

#[test]
fn reported_issue_cap_keeps_exact_counters() {
    let d = TempDir::new("issuecap");
    for i in 0..30 {
        d.write(&format!("{i}.txt"), b"x");
    }
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        limits: ScanLimits {
            max_reported_issues: 5,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let r = e.scan(ScanRequest::directory(d.path(), true)).unwrap();
    assert_eq!(r.issues.len(), 5);
    assert_eq!(r.issue_summary.skipped, 30);
    assert_eq!(r.issue_summary.truncated, 25);
    // Bucket counters are also complete and untrimmed, even if the sample list holds 5.
    assert_eq!(
        r.issue_summary.bucket(lean_index::IssueBucket::NotPart10),
        30
    );
    assert_eq!(r.issue_summary.buckets.iter().sum::<u64>(), 30);
}

#[test]
fn invalid_options_are_rejected() {
    let bad = |f: fn(&mut ScanLimits)| {
        let mut l = ScanLimits::default();
        f(&mut l);
        IndexEngine::new(ScanOptions {
            limits: l,
            ..Default::default()
        })
        .err()
    };
    assert!(bad(|l| l.max_workers = 0).is_some());
    assert!(bad(|l| l.max_pending_files = 0).is_some());
    assert!(bad(|l| l.max_open_files = 0).is_some());
    assert!(bad(|l| l.max_inflight_metadata_bytes = 1).is_some());
    assert_eq!(
        engine(2)
            .scan(ScanRequest::inputs(Vec::<std::path::PathBuf>::new(), true))
            .err(),
        Some(IndexError::NoInputs)
    );
}

// ------------------------------------------------------ F. integrity

#[test]
fn indexing_never_reads_or_decodes_pixel_data() {
    // The PixelData value is intentionally TRUNCATED: if the frame had been decoded, it would have
    // become TruncatedData.
    let d = TempDir::new("nopixel");
    let mut paths = Vec::new();
    for i in 0..5 {
        let mut s = slice(1, 1, i + 1, i as f64 * 2.0);
        s.shape(512, 512, 16, 16, 0);
        let mut bytes = s.pixel_ow(vec![0x5A; 512 * 512 * 2]).build();
        bytes.truncate(bytes.len() - 100_000); // payload corrupt
        paths.push(d.write(&format!("{i}.dcm"), &bytes));
    }
    let r = scan_dir(&d, 2);
    assert_eq!(
        r.index.instance_count(),
        5,
        "payload corruption does not affect metadata indexing"
    );
    let total: u64 = r.index.sources.iter().map(|s| s.file_size).sum();
    assert!(total > 2_000_000);
    assert!(
        r.stats.metadata_bytes_read < total / 20,
        "read {} bytes, file total {total}",
        r.stats.metadata_bytes_read
    );
    // Pixel decoding is independent of this index and still fails: the two layers are separate.
    let rd = lean_dicom::DicomReader::default();
    assert!(rd.read_frame(&paths[0]).is_err());
    assert!(only_candidate_native(&r));
}

fn only_candidate_native(r: &ScanReport) -> bool {
    r.index.candidates().all(|c| c.signature.decodable_pixels)
}

#[test]
fn no_orphan_threads_after_scan() {
    let d = many("orphans", 30);
    let probe = Arc::new(());
    let p = Arc::clone(&probe);
    let e = IndexEngine::new(ScanOptions {
        workers: 4,
        hooks: TestHooks {
            before_read: Some(Arc::new(move |_| {
                let _ = &p;
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    for _ in 0..3 {
        let r = e.scan(ScanRequest::directory(d.path(), true)).unwrap();
        assert_eq!(r.outcome, ScanOutcome::Completed);
    }
    // Threads borrow the hook only from e.options: if no copy remains, the count is 2 (probe + e).
    assert_eq!(Arc::strong_count(&probe), 2);
    drop(e);
    assert_eq!(Arc::strong_count(&probe), 1);
}

#[test]
fn async_start_progress_and_completed_index() {
    let d = many("async", 30);
    let h = engine(2)
        .start(ScanRequest::directory(d.path(), true))
        .unwrap();
    let id = h.scan_id();
    let _ = h.progress(); // lock-free instant read
    let r = join_timeout(h, 30);
    assert_eq!(r.scan, id);
    assert_eq!(r.index.scan, id);
    assert!(r.progress.discovery_complete);
}

#[test]
fn detached_cancel_returns_immediately_and_cleans_up() {
    let d = many("detach", 100);
    let probe = Arc::new(());
    let p = Arc::clone(&probe);
    let gate = Gate::new();
    let g = gate.clone();
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        hooks: TestHooks {
            before_read: Some(Arc::new(move |_| {
                let _keep = &p;
                g.enter_and_wait();
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let h = e.start(ScanRequest::directory(d.path(), true)).unwrap();
    assert!(gate.wait_entered(2));
    // Workers are held before reading; the caller is still not blocked.
    let reaper = h.cancel_detached().unwrap();
    assert!(
        !reaper.is_finished(),
        "threads are still held, but the caller has returned"
    );
    gate.open();
    reaper.join().unwrap();
    drop(e);
    assert_eq!(Arc::strong_count(&probe), 1);
}
