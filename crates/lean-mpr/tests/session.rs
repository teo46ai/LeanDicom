mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::*;
use lean_mpr::labels::{direction_label, edge_labels};
use lean_mpr::session::Session;
use lean_mpr::triad::Triad;
use lean_mpr::view::{Map, Rect, ViewState};
use lean_mpr::window::Voi;
use lean_resources::{ResourceClass, ResourceManager, ResourcePriority, TrackedBuffer};

fn wake() -> Arc<dyn Fn() + Send + Sync> {
    let n = Arc::new(AtomicU64::new(0));
    Arc::new(move || {
        n.fetch_add(1, Ordering::Relaxed);
    })
}

fn open(spec: &Spec, id: u64) -> Session {
    let m = manager();
    let vol = spec.build(&m);
    Session::new(
        vol,
        m,
        id,
        spec.center(),
        Voi {
            center: 100.0,
            width: 400.0,
            invert: false,
        },
        4,
        wake(),
    )
}

fn settle(s: &mut Session) {
    assert!(
        s.wait_settled(Duration::from_secs(20)),
        "session not drained"
    );
}

#[test]
fn first_three_frames_are_published_and_consistent() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 7);
    s.set_cursor(spec.world(19.5, 14.5, 10.0));
    settle(&mut s);
    for v in 0..3 {
        let f = s.frame(v).expect("kare");
        assert_eq!(f.meta.volume_id, 7);
        assert_eq!(f.meta.view, v);
        assert_eq!(f.image.gray.as_slice().len(), f.meta.plane.pixels());
    }
    let f0 = s.frame(0).unwrap();
    assert_eq!(
        f0.meta.source_slice,
        Some((11, 20)),
        "1-based slice: middle = 11/20 (k=10)"
    );
    assert!(f0.meta.title.contains("Source"), "{}", f0.meta.title);
    assert!(s.frame(1).unwrap().meta.title.contains("MPR"));
    assert!(s.counters().resamples() >= 3);
}

/// When the cursor moves within the plane, that plane's raw image is NOT RECOMPUTED.
#[test]
fn in_plane_cursor_move_does_not_reslice_that_view() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 1);
    settle(&mut s);
    let before = s.counters().clone();
    let c = s.requested().cursor;
    // In the axial viewport only x and y change.
    s.set_cursor(c + v(3.0, 2.0, 0.0));
    settle(&mut s);
    let a = s.counters();
    assert_eq!(
        a.resample_jobs[0], before.resample_jobs[0],
        "axial must not be resampled"
    );
    assert_eq!(
        a.overlay_only[0],
        before.overlay_only[0] + 1,
        "axial overlay only"
    );
    assert_eq!(
        a.resample_jobs[1],
        before.resample_jobs[1] + 1,
        "sagittal depends on x"
    );
    assert_eq!(
        a.resample_jobs[2],
        before.resample_jobs[2] + 1,
        "coronal depends on y"
    );
}

/// Axial slice step (z only): the sagittal and coronal planes stay the same.
#[test]
fn axial_z_step_leaves_sagittal_and_coronal_untouched() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 1);
    settle(&mut s);
    let b = s.counters().clone();
    s.step(0, 1);
    settle(&mut s);
    let a = s.counters();
    assert_eq!(a.resample_jobs[0], b.resample_jobs[0] + 1);
    assert_eq!(
        a.resample_jobs[1], b.resample_jobs[1],
        "sagittal raw image was not recomputed"
    );
    assert_eq!(
        a.resample_jobs[2], b.resample_jobs[2],
        "coronal raw image was not recomputed"
    );
    assert_eq!(a.overlay_only[1], b.overlay_only[1] + 1);
    assert_eq!(a.overlay_only[2], b.overlay_only[2] + 1);
    assert_eq!(s.frame(0).unwrap().meta.source_slice, Some((12, 20)));
}

#[test]
fn window_level_change_never_resamples_or_changes_geometry() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 1);
    settle(&mut s);
    let b = s.counters().clone();
    let planes: Vec<_> = (0..3).map(|v| s.frame(v).unwrap().meta.plane).collect();
    for n in 0..100 {
        s.set_voi(100.0 + f64::from(n), 400.0 + f64::from(n));
        s.poll();
    }
    settle(&mut s);
    let a = s.counters();
    assert_eq!(
        a.resamples(),
        b.resamples(),
        "100 W/L changes: no resampling"
    );
    for (v, plane) in planes.iter().enumerate() {
        assert_eq!(&s.frame(v).unwrap().meta.plane, plane);
        assert_eq!(s.frame(v).unwrap().meta.voi.center, 199.0);
    }
    assert!(a.window_jobs.iter().sum::<u64>() >= 3, "windowing jobs ran");
}

#[test]
fn zoom_and_pan_never_touch_the_volume_or_the_planes() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 1);
    settle(&mut s);
    let b = s.counters().clone();
    for _ in 0..50 {
        s.views[0].zoom *= 1.1;
        s.views[0].pan.0 += 3.0;
    }
    assert!(s.poll() == 0);
    assert_eq!(s.counters().resamples(), b.resamples());
    assert_eq!(s.counters().changes, b.changes);
}

/// After fast dragging (1000 cursor moves), the final state must be BIT-equal to a session built
/// from scratch.
#[test]
fn fast_drag_ends_with_the_exact_final_frames_and_bounded_work() {
    let spec = Spec::axial((48, 40, 30), (0.8, 0.8, 2.0));
    let mut s = open(&spec, 1);
    settle(&mut s);
    let c0 = s.requested().cursor;
    let mut last = c0;
    for n in 0..1000u32 {
        let t = f64::from(n);
        last = c0
            + v(
                (t * 0.013).sin() * 12.0,
                (t * 0.021).cos() * 9.0,
                (t * 0.007).sin() * 15.0,
            );
        s.set_cursor(last);
        s.set_active((n as usize / 7) % 3);
        if n % 16 == 0 {
            s.poll();
            // Each published frame is internally consistent: the cursor is on the image plane, and
            // the base is the plane's base.
            for v in 0..3 {
                if let Some(f) = s.frame(v) {
                    assert!(
                        f.meta.plane.distance(f.meta.cursor).abs() < 1e-6,
                        "viewport {v}: published cursor not on the image plane"
                    );
                    assert!((f.meta.plane.basis.u - f.meta.triad.planes[v].u).length() < 1e-9);
                    assert!((f.meta.plane.basis.v - f.meta.triad.planes[v].v).length() < 1e-9);
                }
            }
        }
    }
    settle(&mut s);
    let stats = s.engine_stats();
    assert!(stats.coalesced > 0, "pending jobs were merged");
    assert!(
        stats.completed < 3000,
        "job count limited: {}",
        stats.completed
    );
    let fresh = {
        let m = manager();
        let vol = spec.build(&m);
        let mut f = Session::new(
            vol,
            m,
            2,
            last,
            Voi {
                center: 100.0,
                width: 400.0,
                invert: false,
            },
            2,
            wake(),
        );
        settle(&mut f);
        f
    };
    for v in 0..3 {
        let (a, b) = (s.frame(v).unwrap(), fresh.frame(v).unwrap());
        assert_eq!(a.meta.plane, b.meta.plane, "viewport {v} plane");
        assert!(
            (a.meta.cursor - b.meta.cursor).length() < 1e-9,
            "viewport {v} cursor"
        );
        assert_eq!(
            a.image.gray.as_slice(),
            b.image.gray.as_slice(),
            "viewport {v} pixel"
        );
    }
}

#[test]
fn rotation_keeps_the_cursor_and_returns_exactly_after_undo() {
    let spec = Spec::axial((40, 36, 24), (0.8, 0.8, 1.5));
    let mut s = open(&spec, 1);
    settle(&mut s);
    let cursor = s.requested().cursor;
    for _ in 0..40 {
        s.rotate(0, 0.05);
    }
    for _ in 0..40 {
        s.rotate(0, -0.05);
    }
    settle(&mut s);
    assert_eq!(
        s.requested().cursor,
        cursor,
        "rotation does not move the cursor"
    );
    assert!(s.requested().triad.orthogonality_error() < 1e-12);
    let fresh = Triad::new();
    for (now, was) in s.requested().triad.planes.iter().zip(fresh.planes) {
        assert!((now.u - was.u).length() < 1e-9);
        assert!((now.v - was.v).length() < 1e-9);
    }
    s.reset_planes();
    settle(&mut s);
    assert_eq!(s.requested().triad, Triad::new(), "reset starting base");
}

#[test]
fn long_rotation_sequences_do_not_drift() {
    let mut t = Triad::new();
    for n in 0..200_000u32 {
        t.rotate_in_view(
            (n % 3) as usize,
            0.0173 * f64::from(n % 7 + 1) * if n % 2 == 0 { 1.0 } else { -0.61 },
        );
    }
    assert!(
        t.orthogonality_error() < 1e-10,
        "deviation {}",
        t.orthogonality_error()
    );
}

/// Left-right: asymmetric phantom. The high-value marker is at the patient +x (Left) end; on the
/// axial screen `u = +x` is on the right, so the edge label must be "L" on the right and "R" on the
/// left, AND the marker must appear in the right half of the screen.
#[test]
fn left_right_marker_appears_on_the_side_its_label_says() {
    fn marker(i: u32, j: u32, k: u32) -> i32 {
        // A small bright block at the +x end (large i), not in the middle.
        if i >= 36 && (10..16).contains(&j) && (8..12).contains(&k) {
            3000
        } else {
            0
        }
    }
    let mut spec = Spec::axial((40, 30, 20), (1.0, 1.0, 2.0));
    spec.raw = marker;
    spec.origin = v(-20.0, -15.0, 0.0);
    let mut s = open(&spec, 1);
    s.set_cursor(spec.world(20.0, 12.0, 10.0));
    s.set_voi(1500.0, 3000.0);
    settle(&mut s);
    let f = s.frame(0).unwrap();
    let labels = edge_labels(f.meta.plane.basis.u, f.meta.plane.basis.v);
    assert_eq!(labels[0], "R", "screen left is the patient's right");
    assert_eq!(labels[1], "L");
    let (w, h) = (f.meta.plane.width as usize, f.meta.plane.height as usize);
    let g = f.image.gray.as_slice();
    let (mut right, mut left) = (0u64, 0u64);
    for y in 0..h {
        for x in 0..w {
            let val = u64::from(g[y * w + x]);
            if x >= w / 2 {
                right += val
            } else {
                left += val
            }
        }
    }
    assert!(
        right > 20 * left.max(1),
        "marker on the screen right (L side): right {right}, left {left}"
    );
}

#[test]
fn direction_labels_come_from_vectors_not_constants() {
    assert_eq!(direction_label(v(1.0, 0.0, 0.0)), "L");
    assert_eq!(direction_label(v(-1.0, 0.0, 0.0)), "R");
    assert_eq!(direction_label(v(0.0, 1.0, 0.0)), "P");
    assert_eq!(direction_label(v(0.0, -1.0, 0.0)), "A");
    assert_eq!(direction_label(v(0.0, 0.0, 1.0)), "S");
    assert_eq!(direction_label(v(0.0, 0.0, -1.0)), "I");
    assert_eq!(direction_label(v(0.8, 0.6, 0.0)), "LP");
    assert_eq!(direction_label(v(-0.6, -0.8, 0.05)), "AR");
}

#[test]
fn screen_to_patient_to_screen_round_trips_and_matches_the_independent_inverse() {
    let mut spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let (c, sn) = (25f64.to_radians().cos(), 25f64.to_radians().sin());
    spec.x = v(c, sn, 0.0);
    spec.y = v(-sn, c, 0.0);
    let mut s = open(&spec, 1);
    s.rotate(1, 0.4);
    settle(&mut s);
    let area = Rect::new(0.0, 0.0, 700.0, 500.0);
    for view in 0..3 {
        let f = s.frame(view).unwrap();
        let st = ViewState {
            zoom: 1.7,
            pan: (30.0, -12.0),
        };
        let map = Map::new(area, &f.meta.plane, &st).expect("harita");
        for at in [(100.0, 100.0), (350.0, 250.0), (600.0, 400.0)] {
            let p = map.patient_at(at);
            let back = map.screen_of(p);
            assert!((back.0 - at.0).abs() < 1e-9 && (back.1 - at.1).abs() < 1e-9);
            // On the image plane (normal distance 0).
            assert!(f.meta.plane.distance(p).abs() < 1e-9);
        }
        // Physical scale: one mm value per screen pixel (aspect ratio is kept).
        let w_mm = f.meta.plane.width_mm();
        let h_mm = f.meta.plane.height_mm();
        assert!((map.rect.width() / map.rect.height() - w_mm / h_mm).abs() < 1e-9);
    }
}

/// A result for another volume is never published under any condition (an old series result is not
/// applied to a new series).
#[test]
fn a_result_for_another_volume_is_never_published() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 7);
    settle(&mut s);
    let seqs: Vec<_> = (0..3)
        .map(|v| s.frame(v).unwrap().meta.publish_seq)
        .collect();
    s.test_inject_foreign(0, 999);
    s.test_inject_foreign(1, 999);
    assert!(s.test_wait_engine(Duration::from_secs(10)));
    s.poll();
    assert_eq!(s.counters().stale_volume, 2);
    for (v, seq) in seqs.iter().enumerate() {
        assert_eq!(
            s.frame(v).unwrap().meta.publish_seq,
            *seq,
            "viewport {v} publication must not change"
        );
        assert_eq!(s.frame(v).unwrap().meta.volume_id, 7);
    }
}

/// A new W/L request does NOT discard an earlier one that was computed but not yet received
/// (otherwise no intermediate frame would be visible during fast dragging).
#[test]
fn a_newer_window_request_does_not_starve_the_previous_result() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 1);
    settle(&mut s);
    let first = s.requested().voi.center;
    s.set_voi(first + 10.0, 400.0);
    assert!(s.test_wait_engine(Duration::from_secs(10)));
    s.set_voi(first + 20.0, 400.0);
    s.poll();
    assert_eq!(
        s.counters().superseded,
        0,
        "intermediate W/L frame must not be dropped"
    );
    settle(&mut s);
    for v in 0..3 {
        assert_eq!(s.frame(v).unwrap().meta.voi.center, first + 20.0);
    }
}

/// A→B→A. If we return to A before B is published, B is never visible.
#[test]
fn returning_to_the_shown_plane_discards_the_abandoned_request() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let mut s = open(&spec, 1);
    settle(&mut s);
    // Start from a full slice (the center is between two slices).
    s.step(0, 1);
    settle(&mut s);
    let slice = s.frame(0).unwrap().meta.source_slice;
    s.step(0, 1);
    assert!(s.test_wait_engine(Duration::from_secs(10)));
    s.step(0, -1);
    s.poll();
    assert_eq!(
        s.frame(0).unwrap().meta.source_slice,
        slice,
        "abandoned slice must not be published"
    );
    settle(&mut s);
    assert_eq!(s.frame(0).unwrap().meta.source_slice, slice);
}

/// If the computation fails, it is visible to the user; the session does not stay stuck on
/// "updating".
#[test]
fn a_failed_reslice_is_reported_and_changes_the_redraw_count() {
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let m = manager();
    let vol = spec.build(&m);
    let mut s = Session::new(
        vol,
        m.clone(),
        1,
        spec.center(),
        Voi {
            center: 100.0,
            width: 400.0,
            invert: false,
        },
        4,
        wake(),
    );
    settle(&mut s);
    // Hold the entire remaining budget: the next sampling buffer cannot be allocated.
    let hog = exhaust(&m);
    s.step(0, 1);
    assert!(s.test_wait_engine(Duration::from_secs(10)));
    assert!(s.poll() > 0, "error must request a redraw");
    assert!(s.view_error(0).is_some(), "viewport error must be reported");
    drop(hog);
    s.step(0, 1);
    settle(&mut s);
    assert!(s.view_error(0).is_none());
}

/// Buffers that hold the remainder of the managed budget (up to 1 KiB).
fn exhaust(m: &Arc<ResourceManager>) -> Vec<TrackedBuffer<u8>> {
    let mut held = Vec::new();
    let mut n = 1usize << 30;
    while n >= 1024 {
        match TrackedBuffer::new_filled(
            m,
            ResourceClass::ProjectionScratch,
            ResourcePriority::Interactive,
            n,
            0u8,
        ) {
            Ok(b) => held.push(b),
            Err(_) => n /= 2,
        }
    }
    held
}

/// Fast, non-blocking mixed operations: at EVERY moment, the metadata of each published frame must
/// match its pixels (plane, window, crosshair and viewport direction). Not even an intermediate
/// frame may have old pixels with new coordinates.
#[test]
fn every_published_frame_stays_self_consistent_under_random_fast_input() {
    let spec = Spec::axial((96, 80, 40), (0.7, 0.7, 2.0));
    let mut s = open(&spec, 3);
    let mut seed = 11u64;
    let mut rand = move |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % n
    };
    let mut checked = 0u32;
    let mut seen = [0u64; 3];
    // At least 4000 steps; a slow machine publishes fewer frames in them and gets more.
    let end = std::time::Instant::now() + Duration::from_secs(60);
    for step in 0.. {
        if step >= 4000 && (checked > 100 || std::time::Instant::now() > end) {
            break;
        }
        let view = rand(3) as usize;
        match rand(9) {
            0 => s.step(view, rand(7) as i64 - 3),
            1 => s.rotate(view, (rand(200) as f64 - 100.0) / 400.0),
            2 => s.set_cursor(spec.world(rand(96) as f64, rand(80) as f64, rand(40) as f64)),
            3 => s.set_voi(rand(600) as f64 - 300.0, 1.0 + rand(900) as f64),
            4 => s.set_invert(rand(2) == 0),
            5 => s.set_slice_fraction(view, rand(1001) as f64 / 1000.0),
            6 => s.set_active(view),
            // A→B→A
            7 => {
                s.step(view, 2);
                s.step(view, -2);
            }
            _ => {
                if rand(40) == 0 {
                    s.reset_planes();
                }
            }
        }
        if step % 3 == 0 {
            std::thread::sleep(Duration::from_micros(rand(600)));
        }
        s.poll();
        for v in 0..3 {
            let Some(f) = s.frame(v) else { continue };
            let plane = f.meta.plane;
            assert_eq!(plane, f.image.sampled.plane, "step {step}: plane ≠ pixels");
            assert_eq!(f.meta.voi, f.image.voi, "step {step}: window ≠ pixels");
            assert!(
                plane.distance(f.meta.cursor).abs() < 1e-6,
                "step {step} viewport {v}: crosshair not on this image's plane ({})",
                plane.distance(f.meta.cursor)
            );
            assert!(
                (plane.basis.normal() - f.meta.triad.planes[v].normal()).length() < 1e-9,
                "step {step} viewport {v}: direction triple does not belong to the image"
            );
            if f.meta.publish_seq != seen[v] {
                seen[v] = f.meta.publish_seq;
                checked += 1;
                if checked.is_multiple_of(16) {
                    let mut gray = vec![0u8; plane.pixels()];
                    lean_mpr::window::to_gray8(
                        f.image.sampled.values.as_slice(),
                        f.meta.voi,
                        &mut gray,
                        1,
                    );
                    assert_eq!(gray.as_slice(), f.image.gray.as_slice(), "step {step}");
                }
            }
        }
    }
    settle(&mut s);
    let want = *s.requested();
    for v in 0..3 {
        let f = s.frame(v).expect("kare");
        assert!(
            f.meta.plane.distance(want.cursor).abs() < 1e-6,
            "last frame is not current"
        );
        assert_eq!(f.meta.voi, want.voi);
    }
    assert!(
        checked > 100,
        "not enough intermediate frames seen: {checked}"
    );
}

// ---- independent review ----

#[test]
fn returning_to_the_shown_window_never_publishes_the_abandoned_one() {
    let mut s = open(&Spec::axial((40, 30, 20), (0.7, 0.7, 5.0)), 1);
    settle(&mut s);
    let shown = s.frame(0).unwrap().meta.voi;
    s.test_hold(true);
    s.set_voi(300.0, 900.0);
    s.set_voi(shown.center, shown.width);
    s.test_hold(false);
    for _ in 0..200 {
        s.test_wait_engine(Duration::from_secs(5));
        s.poll();
        for v in 0..3 {
            assert_eq!(
                s.frame(v).unwrap().meta.voi,
                shown,
                "dropped W/L was published"
            );
        }
        if s.is_settled() {
            break;
        }
    }
    assert!(s.is_settled());
}

#[test]
fn a_stale_failure_does_not_disturb_the_newer_request() {
    let mut s = open(&Spec::axial((40, 30, 20), (0.7, 0.7, 5.0)), 1);
    settle(&mut s);
    s.test_hold(true);
    s.test_fail_next();
    s.set_active(0);
    s.step(0, 1);
    s.test_hold(false);
    assert!(s.test_wait_engine(Duration::from_secs(10)));
    s.test_hold(true);
    s.step(0, 1);
    s.poll();
    assert_eq!(
        s.view_error(0),
        None,
        "old job's error was written to the new request"
    );
    s.test_hold(false);
    settle(&mut s);
    assert_eq!(s.view_error(0), None);
}

#[test]
fn waiting_job_records_stay_bounded_while_the_worker_is_blocked() {
    let mut s = open(&Spec::axial((40, 30, 20), (0.7, 0.7, 5.0)), 1);
    settle(&mut s);
    s.test_hold(true);
    for i in 0..500 {
        s.set_voi(100.0 + f64::from(i), 400.0);
    }
    let peak = (0..3).map(|v| s.test_snapshot_len(v)).max().unwrap();
    s.test_hold(false);
    settle(&mut s);
    assert!(peak <= 2, "pending job records grew without limit: {peak}");
    assert_eq!(s.frame(0).unwrap().meta.voi.center, 599.0);
}

#[test]
fn a_worker_that_cannot_start_is_reported_instead_of_computing_forever() {
    lean_mpr::engine::test_fail_next_spawn();
    let mut s = open(&Spec::axial((40, 30, 20), (0.7, 0.7, 5.0)), 1);
    assert!(s.wait_settled(Duration::from_secs(5)), "computing forever");
    for v in 0..3 {
        assert!(
            s.view_error(v)
                .is_some_and(|e| e.contains("could not be started"))
        );
    }
}
