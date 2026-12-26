//! RLE checks (`--rle-smoke`, `--rle-show`). Uncompressed and RLE series with the same pixels are
//! compared side by side in a real window. Inputs are fed to the application's event handlers (NOT
//! the operating-system mouse).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_decode::{
    DecodeConfig, Engine, FrameKey, FrameRequest, SeriesTag, SourceRevision, ViewportId,
};
use lean_render::{
    CpuRenderer, OutputFormat, RenderCancellation, RenderOptions, RenderedPixels, WindowSource,
};
use lean_resources::{ResourceLimits, ResourceManager, ResourcePriority};
use winit::event_loop::ControlFlow;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{GridCheck, capture, center, counters, quad_of};
use crate::app::{Act, App};
use crate::fixture::{self, RLE_SIDE, RLE_SLICES};
use crate::input::{Button, Tool};
use crate::measure::{Kind, RoiState};

const NATIVE: usize = 0;
const RLE: usize = 1;
const BROKEN: usize = 2;
const JPEG: usize = 3;
/// Only in the `--jpegll-*` fixture: a `.57` series (predictors 2–7) with the same pixels.
const P57: usize = 4;
const WINDOW_B: (f64, f64) = (-400.0, 1500.0);
const WINDOWS: usize = 100;

/// (pane, series, window).
type Pane = super::Assign;

/// Fixture files, in physical slice order.
pub(super) fn files(app: &App, number: u32) -> Vec<PathBuf> {
    let prefix = format!("s1-{number}-");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&app.path_text)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
        })
        .collect();
    v.sort();
    v
}

/// With the production decode engine and the CPU renderer: are the stored codes, Gray8 and Gray16
/// the same? Returns: (frames compared, frames that differ).
pub(super) fn buffers(native: &[PathBuf], rle: &[PathBuf]) -> Option<(usize, usize)> {
    let manager = ResourceManager::new(ResourceLimits::new(lean_resources::ByteCount::gib(1)));
    let engine = Engine::new(DecodeConfig::default(), manager.clone()).ok()?;
    let renderer = CpuRenderer::new(manager, 16, 4 << 20);
    let view = engine.viewport(ViewportId(0));
    let load = |path: &PathBuf| {
        let revision = SourceRevision::probe(path).ok()?;
        let key = FrameKey::new(Arc::from(path.as_path()), 0, revision);
        view.request(
            FrameRequest::new(key, SeriesTag(1)),
            ResourcePriority::Interactive,
        )
        .wait(Duration::from_secs(30))?
        .result
        .ok()
    };
    let cancel = RenderCancellation::new();
    let render = |frame: &lean_decode::DecodedFrame, output| {
        let options = RenderOptions {
            window: WindowSource::DicomFirst,
            output,
            priority: ResourcePriority::Background,
            ..RenderOptions::default()
        };
        let (image, _) = renderer.render(frame, &options, &cancel).ok()?;
        Some(match image.pixels {
            RenderedPixels::Gray8(b) => b.as_slice().iter().map(|&v| u16::from(v)).collect(),
            RenderedPixels::Gray16(b) => b.as_slice().to_vec(),
        })
    };
    let (mut compared, mut wrong) = (0, 0);
    for (a, b) in native.iter().zip(rle) {
        let (a, b) = (load(a)?, load(b)?);
        let mut same = a.pixels().to_pixel_buffer() == b.pixels().to_pixel_buffer();
        for output in [OutputFormat::Gray8, OutputFormat::Gray16] {
            let x: Option<Vec<u16>> = render(&a, output);
            let y = render(&b, output);
            same &= x.is_some() && x == y;
        }
        compared += 1;
        wrong += usize::from(!same);
    }
    Some((compared, wrong))
}

/// Image pixels of two panes on screen: (compared, different).
fn screen(app: &mut App, a: usize, b: usize) -> (u64, u64) {
    let Some(shot) = capture(app) else {
        return (0, 1);
    };
    let (Some(qa), Some(qb)) = (quad_of(app, a), quad_of(app, b)) else {
        return (0, 1);
    };
    let (mut compared, mut wrong) = (0, 0);
    for y in 0..RLE_SIDE {
        for x in 0..RLE_SIDE {
            if let (Some(p), Some(q)) = (shot.pixel(app, qa, x, y), shot.pixel(app, qb, x, y)) {
                compared += 1;
                wrong += u64::from(p != q);
            }
        }
    }
    (compared, wrong)
}

pub(super) fn show(app: &mut App, list: &[Pane], slice: usize) {
    for &(i, series, window) in list {
        let p = &mut app.panes[i];
        (p.assigned, p.series, p.slice) = (true, series, slice);
        p.look = Default::default();
        p.look.window_level = window;
        p.shown = None;
    }
    for &(i, ..) in list {
        app.request_pane(i, false);
    }
}

fn pairs(count: usize) -> Vec<Pane> {
    (0..count)
        .map(|i| (i, i % 2, (i / 2 % 2 == 1).then_some(WINDOW_B)))
        .collect()
}

pub(super) fn one_to_one(app: &mut App, count: usize) {
    (0..count).for_each(|i| GridCheck::native(app, i));
    app.redraw();
}

fn point(app: &App, i: usize, canvas: (f64, f64)) -> (f64, f64) {
    let Some((r, _)) = quad_of(app, i) else {
        return (-1.0, -1.0);
    };
    let side = RLE_SIDE as f64;
    (r.x + canvas.0 / side * r.w, r.y + canvas.1 / side * r.h)
}

fn drag(app: &mut App, from: (f64, f64), to: (f64, f64)) {
    app.cursor = from;
    app.press(Button::Left);
    app.cursor = to;
    app.drag_to(to);
    app.release(Button::Left);
}

/// Draws the same three regions in the given pane: ellipse, rectangle, polygon.
pub(super) fn draw_rois(app: &mut App, i: usize) {
    app.activate(i);
    for (kind, from, to) in [
        (Kind::Ellipse, (20.0, 150.0), (110.0, 230.0)),
        (Kind::Rectangle, (8.0, 4.0), (120.0, 100.0)),
    ] {
        app.act(Act::Tool(Tool::Measure(kind)));
        let (a, b) = (point(app, i, from), point(app, i, to));
        drag(app, a, b);
    }
    app.act(Act::Tool(Tool::Measure(Kind::Polygon)));
    for corner in [
        (140.0, 140.0),
        (240.0, 160.0),
        (200.0, 240.0),
        (150.0, 210.0),
    ] {
        let p = point(app, i, corner);
        drag(app, p, p);
    }
    app.key(&Key::Named(NamedKey::Enter), false);
    app.act(Act::Tool(Tool::Scroll));
}

pub(super) fn stats(app: &App, i: usize) -> Vec<RoiState> {
    app.measurements_in(i)
        .iter()
        .map(|m| m.stats.clone())
        .collect()
}

pub(super) fn done(app: &App, i: usize) -> bool {
    let s = stats(app, i);
    s.len() == 3 && s.iter().all(|s| matches!(s, RoiState::Done(..)))
}

impl GridCheck {
    pub(super) fn pause_for(&mut self, millis: u64) {
        self.pause = Some(Instant::now() + Duration::from_millis(millis));
    }

    /// Visible scene: leaves the window open (for screenshots).
    pub(super) fn rle_show(&mut self, app: &mut App) -> ControlFlow {
        let name = self.show.clone().unwrap_or_default();
        match self.step {
            0 => self.open(app, fixture::rle(self.jpeg)),
            1 => {
                if app.thumbs_pending() {
                    return ControlFlow::wait_duration(Duration::from_millis(5));
                }
                let side = if name == "3x3" { 3 } else { 2 };
                app.set_grid(side, side);
                let mut list = pairs(side * side);
                if name == "hata" {
                    list = vec![
                        (0, NATIVE, None),
                        (1, RLE, None),
                        (2, BROKEN, None),
                        (3, JPEG, None),
                    ];
                }
                show(app, &list, if name == "hata" { 0 } else { 3 });
                if name == "hata" {
                    app.panes[2].slice = 1;
                    app.request_pane(2, false);
                }
                self.wait();
                self.next();
            }
            2 if name == "roi" => {
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            3 if name == "roi" => {
                draw_rois(app, 0);
                draw_rois(app, 1);
                self.wait();
                self.next();
            }
            _ => return ControlFlow::Wait,
        }
        ControlFlow::wait_duration(Duration::from_millis(5))
    }

    /// Times from the pane request to publication and from publication to the present call. The
    /// first round is the "first visit" (including neighbor read-ahead), the next two rounds use a
    /// ready cache. This is not the time until it is visible on screen.
    pub(super) fn rle_bench(&mut self, app: &mut App, side: usize) {
        const PASSES: usize = 3;
        let slot = self.case / (PASSES * RLE_SLICES);
        match self.step {
            0 => self.open(app, fixture::rle_sized(side, self.jpeg)),
            1 => {
                if app.thumbs_pending() {
                    return;
                }
                app.set_grid(1, 1);
                app.request_pane(0, false);
                self.wait();
                self.next();
            }
            2 => {
                if slot >= 2 {
                    return self.rle_bench_report(app);
                }
                // The rounds of each kind are not measured in separate launches; order:
                // uncompressed, then RLE.
                let k = self.case % RLE_SLICES;
                self.since = Instant::now();
                show(app, &[(0, slot, None)], k);
                self.next();
            }
            3 => {
                if !Self::settled(app) {
                    return;
                }
                self.result
                    .push(self.since.elapsed().as_secs_f64() * 1000.0);
                self.presented = Some(app.presents());
                self.since = Instant::now();
                app.redraw();
                self.next();
            }
            _ => {
                if self.presented.is_some_and(|mark| app.presents() <= mark) {
                    return;
                }
                self.presented = None;
                self.latency
                    .push(self.since.elapsed().as_secs_f64() * 1000.0);
                self.case += 1;
                self.goto(2);
            }
        }
    }

    fn rle_bench_report(&mut self, app: &mut App) {
        let second = if self.jpeg { "jpegll" } else { "rle" };
        for (slot, kind) in ["native", second].iter().enumerate() {
            let base = slot * 3 * RLE_SLICES;
            for (phase, range) in [
                ("ilk", base..base + RLE_SLICES),
                ("hazir", base + RLE_SLICES..base + 3 * RLE_SLICES),
            ] {
                for (name, values) in [("yayim", &self.result), ("sunum", &self.latency)] {
                    let v = values[range.clone()].to_vec();
                    for (label, p) in [("p50", 0.5), ("p95", 0.95)] {
                        let value = super::percentile(&v, p);
                        self.numbers
                            .push((format!("{kind}_{phase}_{name}_{label}_ms"), value));
                    }
                }
            }
        }
        self.check(
            format!("{} samples", self.result.len()),
            self.result.len() == 48,
        );
        self.finish(app);
    }

    pub(super) fn rle_step(&mut self, app: &mut App) {
        match self.step {
            0 => self.open(app, fixture::rle(self.jpeg)),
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
                    .map(|s| (s.displayable, s.slices.len(), s.notes.clone()))
                    .collect();
                let count = if self.jpeg { 5 } else { 4 };
                self.check(
                    format!("{count} series listed: {stacks:?}"),
                    stacks.len() == count,
                );
                if stacks.len() != count {
                    return self.finish(app);
                }
                self.check(
                    "the uncompressed and RLE series are displayable",
                    stacks[NATIVE].0 && stacks[RLE].0 && stacks[NATIVE].1 == stacks[RLE].1,
                );
                self.check("the JPEG series is listed as unsupported", !stacks[JPEG].0);
                self.check(
                    "thumbnails: produced for uncompressed and RLE",
                    app.thumbs.contains_key(&NATIVE) && app.thumbs.contains_key(&RLE),
                );
                let (native, rle) = (files(app, 1), files(app, 2));
                let result = buffers(&native, &rle);
                self.check(
                    format!("stored code, Gray8 and Gray16 are the same: {result:?}"),
                    result == Some((RLE_SLICES, 0)),
                );
                if self.jpeg {
                    self.check(
                        "the .57 series is displayable and its thumbnail was produced",
                        stacks[P57].0
                            && stacks[P57].1 == stacks[NATIVE].1
                            && app.thumbs.contains_key(&P57),
                    );
                    let result = buffers(&native, &files(app, 5));
                    self.check(
                        format!(
                            ".57 (predictors 2–7): stored code, Gray8 and Gray16 equal the \
                                 native ones: {result:?}"
                        ),
                        result == Some((RLE_SLICES, 0)),
                    );
                }
                app.set_grid(2, 2);
                app.request_pane(0, false);
                self.wait();
                self.next();
            }
            // 2×2, two windows; every slice.
            2 => {
                show(app, &pairs(4), self.case);
                self.wait();
                self.next();
            }
            3 => {
                one_to_one(app, 4);
                self.wait();
                self.next();
            }
            4 => {
                let k = self.case;
                for (a, b) in [(0, 1), (2, 3)] {
                    let (compared, wrong) = screen(app, a, b);
                    self.check(
                        format!(
                            "slice {k} panes {a}/{b}: same screen pixels ({compared}, {wrong} \
                             different)"
                        ),
                        compared > 20_000 && wrong == 0,
                    );
                }
                let (_, differs) = screen(app, 0, 2);
                self.check(
                    format!("slice {k}: the second window changed the image"),
                    differs > 0,
                );
                self.case += 1;
                if self.case < RLE_SLICES {
                    self.goto(2);
                } else {
                    app.set_grid(3, 3);
                    show(app, &pairs(9), 2);
                    self.wait();
                    self.next();
                }
            }
            5 => {
                one_to_one(app, 9);
                self.wait();
                self.next();
            }
            6 => {
                for a in [0, 2, 4, 6] {
                    let (compared, wrong) = screen(app, a, a + 1);
                    self.check(
                        format!(
                            "3×3 panes {a}/{}: the same ({compared}, {wrong} different)",
                            a + 1
                        ),
                        compared > 500 && wrong == 0,
                    );
                }
                app.set_grid(1, 2);
                show(app, &[(0, NATIVE, None), (1, RLE, None)], 0);
                self.wait();
                self.next();
            }
            // Reference lines and navigation with Shift + click: the RLE pane is driven from the
            // native pane.
            7 => {
                app.act(Act::Lines);
                app.panes[0].slice = 5;
                app.request_pane(0, false);
                app.activate(0);
                self.wait();
                self.next();
            }
            8 => {
                app.cursor = center(app, 0);
                app.set_modifiers(ModifiersState::SHIFT);
                app.press(Button::Left);
                app.release(Button::Left);
                app.set_modifiers(ModifiersState::empty());
                self.wait();
                self.next();
            }
            9 => {
                let slices = (app.panes[0].slice, app.panes[1].slice);
                self.check(
                    format!("Shift navigation took the RLE pane to the same slice {slices:?}"),
                    slices == (5, 5),
                );
                app.act(Act::Lines);
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            10 => {
                let (compared, wrong) = screen(app, 0, 1);
                self.check(
                    format!("the same after navigation ({compared}, {wrong} different)"),
                    compared > 20_000 && wrong == 0,
                );
                draw_rois(app, 0);
                draw_rois(app, 1);
                self.wait();
                self.next();
            }
            11 => {
                let ready = done(app, 0) && done(app, 1);
                if !ready && self.since.elapsed() < Duration::from_secs(10) {
                    return;
                }
                self.check(
                    format!(
                        "three ROIs were calculated: {:?} / {:?}",
                        stats(app, 0),
                        stats(app, 1)
                    ),
                    ready,
                );
                let (a, b) = (stats(app, 0), stats(app, 1));
                self.check(
                    format!(
                        "ellipse, rectangle, polygon: n, mean, deviation, extremes and unit are \
                         the same {a:?}"
                    ),
                    a == b,
                );
                // The ROIs stay; 100 window changes.
                self.before = Some(counters(app));
                self.case = 0;
                self.next();
            }
            12 => {
                let window = (
                    40.0 - self.case as f64 * 7.0,
                    80.0 + self.case as f64 * 19.0,
                );
                for i in [0, 1] {
                    app.panes[i].look.window_level = Some(window);
                    app.request_pane(i, false);
                }
                self.wait();
                self.next();
            }
            13 => {
                if self.case % 10 == 9 {
                    let (compared, wrong) = screen(app, 0, 1);
                    self.check(
                        format!(
                            "window {}: the same ({compared}, {wrong} different)",
                            self.case + 1
                        ),
                        compared > 20_000 && wrong == 0,
                    );
                }
                self.case += 1;
                if self.case < WINDOWS {
                    self.goto(12);
                } else {
                    let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                    self.check("100 windows: no physical decode", b.decodes == a.decodes);
                    show(app, &[(0, NATIVE, None)], 2);
                    self.wait();
                    self.next();
                }
            }
            // A → B → A.
            14 => {
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            15 | 17 | 19 => {
                let Some(shot) = capture(app) else { return };
                let Some(quad) = quad_of(app, 0) else {
                    return self.finish(app);
                };
                self.digests.push(shot.digest(quad.1));
                let next = if self.step == 17 { NATIVE } else { RLE };
                if self.step < 19 {
                    show(app, &[(0, next, None)], 2);
                    self.wait();
                    self.next();
                } else {
                    let d = &self.digests[self.digests.len() - 3..];
                    // B is another series (different overlay text); the return to A must be exactly
                    // the same.
                    let ok = d[0] == d[2];
                    self.check("A→B→A: the screen digest is the same on returning to A", ok);
                    show(app, &[(0, BROKEN, None), (1, RLE, None)], 1);
                    self.since = Instant::now();
                    self.goto(20);
                    self.pause_for(400);
                }
            }
            16 | 18 => {
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            // The corrupt frame and the unsupported series.
            20 => {
                // Corrupt frame: a run that crosses the row in RLE, truncated entropy data in JPEG
                // Lossless.
                let needle = if self.jpeg {
                    "entropi-kesik"
                } else {
                    "RowCrossing"
                };
                self.check(
                    format!("the corrupt frame shows an error: {:?}", app.panes[0].error),
                    app.panes[0].error.contains(needle) && app.panes[0].shown.is_none(),
                );
                self.check(
                    "the RLE pane next to it was not affected",
                    app.panes[1].shown.is_some(),
                );
                self.before = Some(counters(app));
                self.pause_for(700);
                self.next();
            }
            21 => {
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.check(
                    "the failed frame is not retried on its own",
                    b.decodes == a.decodes,
                );
                show(app, &[(0, BROKEN, None)], 2);
                self.wait();
                self.next();
            }
            22 => {
                self.check(
                    "the intact frame of the corrupt series was shown",
                    app.panes[0].shown.is_some() && app.panes[0].error.is_empty(),
                );
                show(app, &[(0, JPEG, None)], 0);
                self.since = Instant::now();
                self.pause_for(400);
                self.next();
            }
            23 => {
                self.check(
                    format!(
                        "the unsupported series produced no image: {:?}",
                        app.panes[0].error
                    ),
                    app.panes[0].shown.is_none(),
                );
                if !self.jpeg {
                    return self.finish(app);
                }
                // Native (with the ROIs from step 10) and `.57` on the same slice; screen and ROI.
                show(app, &[(0, NATIVE, None), (1, P57, None)], 5);
                self.wait();
                self.next();
            }
            24 => {
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            25 => {
                let (compared, wrong) = screen(app, 0, 1);
                self.check(
                    format!(
                        "the .57 pane equals the native one on screen ({compared}, {wrong} \
                             different)"
                    ),
                    compared > 20_000 && wrong == 0,
                );
                draw_rois(app, 1);
                self.since = Instant::now();
                self.wait();
                self.next();
            }
            _ => {
                let ready = done(app, 0) && done(app, 1);
                if !ready && self.since.elapsed() < Duration::from_secs(10) {
                    return;
                }
                let (a, b) = (stats(app, 0), stats(app, 1));
                self.check(
                    format!("the .57 ROIs equal the native ones: {a:?} / {b:?}"),
                    ready && a == b,
                );
                self.finish(app);
            }
        }
    }
}
