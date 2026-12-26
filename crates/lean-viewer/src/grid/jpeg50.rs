//! `.50` checks (`--jpeg50-smoke`, `--jpeg50-show`). Only in the `jpeg-baseline` build. The `p50`
//! fixture: the native twins are the bytes of the `.50` decoded by the product reader; the
//! equalities here are INTEGRATION evidence (same codes → same thumbnail, screen gray and ROI), not
//! independent codec evidence. Inputs are fed to the application's event handlers (NOT the
//! operating-system mouse).

use std::time::{Duration, Instant};

use lean_decode::{DecodeConfig, Engine};
use lean_render::CpuRenderer;
use lean_resources::{ResourceLimits, ResourceManager};
use winit::event_loop::ControlFlow;

use super::rle::{buffers, done, draw_rois, files, one_to_one, show, stats};
use super::{GridCheck, capture, counters, quad_of};
use crate::app::{Act, App};
use crate::fixture::{self, P50_SIZE, P50_SLICES};

const TWIN2: usize = 0;
const LOSSY2: usize = 1;
const TWIN1: usize = 2;
const LOSSY1: usize = 3;
const BROKEN: usize = 4;
const WINDOWS: usize = 20;

/// Image pixels of two panes on screen: (compared, different).
fn screen(app: &mut App, a: usize, b: usize) -> (u64, u64) {
    let Some(shot) = capture(app) else {
        return (0, 1);
    };
    let (Some(qa), Some(qb)) = (quad_of(app, a), quad_of(app, b)) else {
        return (0, 1);
    };
    let (mut compared, mut wrong) = (0, 0);
    for y in 0..P50_SIZE.1 {
        for x in 0..P50_SIZE.0 {
            if let (Some(p), Some(q)) = (shot.pixel(app, qa, x, y), shot.pixel(app, qb, x, y)) {
                compared += 1;
                wrong += u64::from(p != q);
            }
        }
    }
    (compared, wrong)
}

/// The frame presented in the pane: (series, slice, lossy label).
fn shown(app: &App, i: usize) -> Option<(usize, usize, bool)> {
    app.panes[i]
        .shown
        .as_ref()
        .map(|s| (s.request.series, s.request.slice, s.lossy.is_some()))
}

/// The production thumbnail path (`engine::thumbnail`), for the first slice of two stacks.
fn thumbs_equal(app: &App, a: usize, b: usize) -> Option<bool> {
    let study = app.study.as_ref()?;
    let stacks = study.stacks();
    let manager = ResourceManager::new(ResourceLimits::new(lean_resources::ByteCount::gib(1)));
    let engine = Engine::new(DecodeConfig::default(), manager.clone()).ok()?;
    let cpu = CpuRenderer::new(manager, 16, 4 << 20);
    let make = |stack: usize| {
        crate::engine::thumbnail(
            &engine,
            &cpu,
            &crate::engine::ThumbJob {
                study: 0,
                stack,
                slice: stacks[stack].slices[0].clone(),
            },
        )
    };
    let (x, y) = (make(a)?, make(b)?);
    engine.shutdown();
    Some(x == y)
}

impl GridCheck {
    /// Visible scene: 1×2 native twin | `.50` (label) or the corrupt frame (for screenshots).
    pub(super) fn jpeg50_show(&mut self, app: &mut App) -> ControlFlow {
        let name = self.show.clone().unwrap_or_default();
        match self.step {
            0 => self.open(app, fixture::p50()),
            1 => {
                if app.thumbs_pending() {
                    return ControlFlow::wait_duration(Duration::from_millis(5));
                }
                app.set_grid(1, 2);
                if name == "hata" {
                    show(app, &[(0, BROKEN, None), (1, LOSSY2, None)], 1);
                } else {
                    show(app, &[(0, TWIN2, None), (1, LOSSY2, None)], 3);
                }
                app.activate(1);
                self.wait();
                self.next();
            }
            _ => return ControlFlow::Wait,
        }
        ControlFlow::wait_duration(Duration::from_millis(5))
    }

    pub(super) fn jpeg50_step(&mut self, app: &mut App) {
        match self.step {
            0 => self.open(app, fixture::p50()),
            1 => {
                if app.thumbs_pending() {
                    return;
                }
                let Some(study) = app.study.as_ref() else {
                    return;
                };
                let stacks: Vec<_> = study
                    .stacks()
                    .iter()
                    .map(|s| (s.displayable, s.slices.len()))
                    .collect();
                self.check(
                    format!("5 series, all displayable: {stacks:?}"),
                    stacks
                        == [
                            (true, P50_SLICES),
                            (true, P50_SLICES),
                            (true, 4),
                            (true, 4),
                            (true, 3),
                        ],
                );
                if stacks.len() != 5 {
                    return self.finish(app);
                }
                self.check(
                    "thumbnails: produced for the native twin and .50",
                    [TWIN2, LOSSY2, TWIN1, LOSSY1]
                        .iter()
                        .all(|k| app.thumbs.get(k).is_some_and(|t| t.texture.is_some())),
                );
                for (twin, lossy) in [(TWIN2, LOSSY2), (TWIN1, LOSSY1)] {
                    let same = thumbs_equal(app, twin, lossy);
                    self.check(
                        format!(
                            "the thumbnail bytes equal the twin (series {}): {same:?}",
                            lossy + 1
                        ),
                        same == Some(true),
                    );
                }
                let result = buffers(&files(app, 1), &files(app, 2));
                self.check(
                    format!(
                        "MONOCHROME2: stored code, Gray8 and Gray16 equal the twin: {result:?}"
                    ),
                    result == Some((P50_SLICES, 0)),
                );
                let result = buffers(&files(app, 3), &files(app, 4));
                self.check(
                    format!(
                        "MONOCHROME1: stored code, Gray8 and Gray16 equal the twin: {result:?}"
                    ),
                    result == Some((4, 0)),
                );
                app.set_grid(1, 2);
                show(app, &[(0, TWIN2, None), (1, LOSSY2, None)], 3);
                self.wait();
                self.next();
            }
            2 => {
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            3 => {
                let (compared, wrong) = screen(app, 0, 1);
                self.check(
                    format!(
                        "MONOCHROME2 screen gray equals the twin ({compared}, {wrong} \
                             different)"
                    ),
                    compared > 40_000 && wrong == 0,
                );
                let labels = (shown(app, 0), shown(app, 1));
                self.check(
                    format!("the label is only in the .50 pane: {labels:?}"),
                    labels == (Some((TWIN2, 3, false)), Some((LOSSY2, 3, true))),
                );
                draw_rois(app, 0);
                draw_rois(app, 1);
                self.since = Instant::now();
                self.wait();
                self.next();
            }
            4 => {
                let ready = done(app, 0) && done(app, 1);
                if !ready && self.since.elapsed() < Duration::from_secs(10) {
                    return;
                }
                let (a, b) = (stats(app, 0), stats(app, 1));
                self.check(
                    format!("three ROIs on the decoded raw samples equal the twin: {a:?} / {b:?}"),
                    ready && a == b,
                );
                self.before = Some(counters(app));
                self.case = 0;
                self.next();
            }
            // W/L: no new decode, and the label stays.
            5 => {
                let window = (
                    128.0 - self.case as f64 * 5.0,
                    60.0 + self.case as f64 * 11.0,
                );
                for i in [0, 1] {
                    app.panes[i].look.window_level = Some(window);
                    app.request_pane(i, false);
                }
                self.wait();
                self.next();
            }
            6 => {
                if self.case % 5 == 4 {
                    // The three ROIs drawn in step 3 keep the pixels under their overlay out of the
                    // comparison (the capture yields image pixels only): the lower bound is not the
                    // 47 500 of the case without ROIs.
                    let (compared, wrong) = screen(app, 0, 1);
                    self.check(
                        format!(
                            "window {}: the same ({compared}, {wrong} different), label {:?}",
                            self.case + 1,
                            shown(app, 1)
                        ),
                        compared > 30_000
                            && wrong == 0
                            && shown(app, 1).is_some_and(|s| s.2)
                            && shown(app, 0).is_some_and(|s| !s.2),
                    );
                }
                self.case += 1;
                if self.case < WINDOWS {
                    self.goto(5);
                } else {
                    let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                    self.check(
                        format!("{WINDOWS} windows: no physical decode"),
                        b.decodes == a.decodes,
                    );
                    show(app, &[(0, LOSSY2, None)], 2);
                    self.wait();
                    self.next();
                }
            }
            // .50 → native → .50 in the same pane: the label comes and goes with the frame.
            7 | 9 | 11 => {
                one_to_one(app, 1);
                self.wait();
                self.next();
            }
            8 | 10 | 12 => {
                let Some(shot) = capture(app) else { return };
                let Some(quad) = quad_of(app, 0) else {
                    return self.finish(app);
                };
                self.digests.push(shot.digest(quad.1));
                let want = if self.step == 10 { TWIN2 } else { LOSSY2 };
                let got = shown(app, 0);
                self.check(
                    format!("step {}: pane 0 {got:?}", self.step),
                    got == Some((want, 2, want == LOSSY2)),
                );
                if self.step < 12 {
                    let next = if self.step == 8 { TWIN2 } else { LOSSY2 };
                    show(app, &[(0, next, None)], 2);
                    self.wait();
                    self.next();
                } else {
                    let d = &self.digests[self.digests.len() - 3..];
                    // The pixels of the twin are the same; only the overlay text differs. On return
                    // the .50 is the same.
                    self.check(
                        ".50 → native → .50: the screen digest is the same on return",
                        d[0] == d[2],
                    );
                    app.set_grid(1, 2);
                    show(app, &[(0, TWIN1, None), (1, LOSSY1, None)], 1);
                    self.wait();
                    self.goto(13);
                }
            }
            13 => {
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            14 => {
                let (compared, wrong) = screen(app, 0, 1);
                self.check(
                    format!(
                        "MONOCHROME1 (a single inversion) equals the twin ({compared}, {wrong} \
                         different), {:?}",
                        (shown(app, 0), shown(app, 1))
                    ),
                    compared > 40_000
                        && wrong == 0
                        && shown(app, 1).is_some_and(|s| s.2)
                        && shown(app, 0).is_some_and(|s| !s.2),
                );
                // The corrupt frame (truncated entropy data + EOI) and the intact .50 pane next to
                // it.
                show(app, &[(0, BROKEN, None), (1, LOSSY2, None)], 1);
                self.since = Instant::now();
                self.pause_for(500);
                self.next();
            }
            15 => {
                self.check(
                    format!("the corrupt frame shows an error: {:?}", app.panes[0].error),
                    app.panes[0].error.contains("JpegBaseline") && app.panes[0].shown.is_none(),
                );
                self.check(
                    "the .50 pane next to it was not affected",
                    shown(app, 1) == Some((LOSSY2, 1, true)),
                );
                self.before = Some(counters(app));
                self.pause_for(700);
                self.next();
            }
            16 => {
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.check(
                    "the failed frame is not retried on its own",
                    b.decodes == a.decodes,
                );
                // Recovery: an intact slice of the same series.
                app.panes[0].slice = 2;
                app.request_pane(0, false);
                self.wait();
                self.next();
            }
            17 => {
                self.check(
                    format!(
                        "the intact slice of the corrupt series was shown: {:?}",
                        shown(app, 0)
                    ),
                    shown(app, 0) == Some((BROKEN, 2, true)) && app.panes[0].error.is_empty(),
                );
                // Late result: crossed requests to two panes and an immediately reversed second
                // request. The results of the first requests (cancelled or stale) must not be
                // written to the pane.
                show(app, &[(0, LOSSY2, None), (1, TWIN2, None)], 6);
                show(app, &[(0, TWIN2, None), (1, LOSSY2, None)], 7);
                self.wait();
                self.next();
            }
            18 => {
                let got = (shown(app, 0), shown(app, 1));
                self.check(
                    format!("fast series change: the label is in the right pane {got:?}"),
                    got == (Some((TWIN2, 7, false)), Some((LOSSY2, 7, true))),
                );
                // Volume request: the .50 series is rejected with an explicit reason; 2D is not
                // disturbed. The eligibility decision is computed during the interface pass: one
                // present is awaited.
                app.activate(1);
                self.wait();
                self.next();
            }
            19 => {
                let reason = app.mpr_reason();
                self.check(
                    format!("MPR/MIP disabled for .50, reason: {reason}"),
                    !app.mpr_enabled() && reason.contains("lossy JPEG (.50)"),
                );
                app.act(Act::Mpr);
                app.act(Act::Mip);
                self.check(
                    format!("the MPR/MIP request was rejected: {}", app.status),
                    app.status.contains("lossy JPEG (.50)")
                        && !app.mpr.is_open()
                        && app.slab.window.is_none(),
                );
                self.check(
                    "the 2D panes are the same after the rejection",
                    (shown(app, 0), shown(app, 1))
                        == (Some((TWIN2, 7, false)), Some((LOSSY2, 7, true))),
                );
                // Comparison: MPR is available on the native twin series (the rejection comes only
                // from .50).
                app.activate(0);
                self.wait();
                self.next();
            }
            _ => {
                let enabled = app.mpr_enabled();
                self.check(
                    format!(
                        "the MPR button is enabled on the native twin (the rejection comes \
                             only from .50): {enabled}"
                    ),
                    enabled,
                );
                self.finish(app);
            }
        }
    }
}
