//! `--codec-smoke` and `--codec-bench`: RLE Lossless and JPEG Baseline color in a real window. The
//! screen is read back from the last presented GPU image and compared with the fixture's own
//! expectation (the source pixels, or the f64 reference of the test encoder), never with the CPU
//! buffer of the product. Inputs go through the application's event handlers.

use std::time::{Duration, Instant};

use winit::keyboard::{Key, NamedKey};

use super::color::put;
use super::measure::{draw, tool};
use super::rle::one_to_one;
use super::{Capture, GridCheck, capture, quad_of};
use crate::app::{Act, App, ExportKind};
use crate::fixture::codec::{self, BROKEN, CLIP, Codec, stack as st};
use crate::measure::{Kind, RoiState};
use crate::roi_job::COLOR_STATS;

const FPS: u32 = 30;
const FRAMES: u32 = 120;
const RUN: Duration = Duration::from_millis(3000);
const CASES: [(Codec, (usize, usize)); 6] = [
    (Codec::Native, (512, 512)),
    (Codec::Rle, (512, 512)),
    (Codec::Jpeg422, (512, 512)),
    (Codec::Native, (1024, 768)),
    (Codec::Rle, (1024, 768)),
    (Codec::Jpeg422, (1024, 768)),
];
/// Jumps per case; a stride that visits distant frames and never the next one.
const JUMPS: usize = 40;

/// What one check carries from step to step.
#[derive(Default)]
pub(super) struct State {
    case: usize,
    asked: Option<Instant>,
    target: usize,
    times: Vec<f64>,
    seen: u64,
    out: Option<std::path::PathBuf>,
}

/// Compares the 1:1 pane with the expectation: (pixels, largest difference). Pixels under text are
/// skipped.
fn against(app: &App, shot: &Capture, i: usize, series: usize, f: u32) -> (u64, f64) {
    let Some(quad) = quad_of(app, i) else {
        return (0, 255.0);
    };
    let (want, _) = codec::expected(series, f);
    let (w, h) = codec::size(series);
    let (mut n, mut worst) = (0, 0.0f64);
    for y in 0..h {
        for x in 0..w {
            if let Some(seen) = shot.rgb(app, quad, x, y) {
                n += 1;
                for (s, e) in seen.iter().zip(want[y * w + x]) {
                    worst = worst.max((f64::from(*s) - e).abs());
                }
            }
        }
    }
    (n, worst)
}

fn shown(app: &App, i: usize) -> Option<(usize, usize)> {
    app.panes[i]
        .shown
        .as_ref()
        .map(|s| (s.request.series, s.request.slice))
}

fn lossy(app: &App, i: usize) -> Option<&'static str> {
    let s = app.panes[i].shown.as_ref()?;
    crate::ui::lossy_text(s, true)
}

fn percentile(times: &mut [f64], p: f64) -> f64 {
    times.sort_by(f64::total_cmp);
    times
        .get(((times.len() as f64 - 1.0) * p).round() as usize)
        .copied()
        .unwrap_or(0.0)
}

impl GridCheck {
    /// The four panes of a round: Native twin and three compressed series at the same frame.
    fn codec_round(&self) -> ([usize; 4], usize) {
        let last = CLIP.2 as usize - 1;
        // Frame 6 of the damaged clip cannot be shown; it has its own step.
        let frame = [0, last / 2 + 1, last, 3][self.codec_state.case % 4];
        let set = if self.codec_state.case < 4 {
            [st::NATIVE, st::RLE_RGB, st::RLE_YBR, st::J422]
        } else {
            [st::NATIVE, st::J420, st::J444, st::DAMAGED]
        };
        (set, frame)
    }

    pub(super) fn codec_step(&mut self, app: &mut App) {
        match self.step {
            0 => self.open(app, codec::codec()),
            1 => {
                if app.thumbs_pending() {
                    return;
                }
                let Some(study) = app.study.as_ref() else {
                    return;
                };
                let view: Vec<_> = study.stacks().iter().map(|s| s.displayable).collect();
                self.check(
                    format!("every series but the RGB-tagged ultrasound JPEG is offered: {view:?}"),
                    view.len() == st::COUNT
                        && view
                            .iter()
                            .enumerate()
                            .all(|(i, d)| *d == (i != st::US_RGB)),
                );
                let drawn = |k: &usize| app.thumbs.get(k).is_some_and(|t| t.texture.is_some());
                let good: Vec<_> = (0..=st::DAMAGED).filter(|k| !drawn(k)).collect();
                self.check(
                    format!("every readable series has a thumbnail; missing: {good:?}"),
                    good.is_empty(),
                );
                self.check(
                    "no thumbnail for the unclear and the refused series",
                    !drawn(&st::UNCLEAR) && !drawn(&st::US_RGB),
                );
                app.set_grid(2, 2);
                self.codec_state.case = 0;
                self.next();
            }
            // Rounds of four panes: ask, 1:1, compare.
            2 => {
                let (set, frame) = self.codec_round();
                put(app, &std::array::from_fn::<_, 4, _>(|i| (i, set[i], frame)));
                self.wait();
                self.next();
            }
            3 => {
                one_to_one(app, 4);
                self.wait();
                self.next();
            }
            4 => {
                let (set, frame) = self.codec_round();
                let Some(shot) = capture(app) else {
                    self.check("the screen was captured", false);
                    return self.finish(app);
                };
                for (i, &series) in set.iter().enumerate() {
                    let most = codec::expected(series, 0).1;
                    let (n, worst) = against(app, &shot, i, series, frame as u32);
                    self.check(
                        format!(
                            "series {series} frame {}: {n} screen pixels, largest difference \
                             {worst:.2} (limit {most})",
                            frame + 1
                        ),
                        n > 10_000 && worst <= most && shown(app, i) == Some((series, frame)),
                    );
                    let want = (series >= st::J422).then_some("Lossy JPEG");
                    self.check(
                        format!("series {series}: lossy label {:?}", lossy(app, i)),
                        lossy(app, i) == want,
                    );
                }
                if self.codec_state.case == 1 {
                    self.shot(app, "01_native_rle_jpeg");
                }
                self.codec_state.case += 1;
                self.goto(if self.codec_state.case < 8 { 2 } else { 5 });
            }
            5 => {
                put(
                    app,
                    &[
                        (0, st::SC_RLE, 0),
                        (1, st::SC_420, 0),
                        (2, st::SC_RGB, 0),
                        (3, st::UNCLEAR, 0),
                    ],
                );
                self.wait();
                self.next();
            }
            6 => {
                one_to_one(app, 3);
                self.wait();
                self.next();
            }
            7 => {
                let Some(shot) = capture(app) else {
                    self.check("the screen was captured", false);
                    return self.finish(app);
                };
                for (i, series) in [st::SC_RLE, st::SC_420, st::SC_RGB].into_iter().enumerate() {
                    let most = codec::expected(series, 0).1;
                    let (n, worst) = against(app, &shot, i, series, 0);
                    self.check(
                        format!(
                            "odd-sized image {series}: {n} pixels, largest difference {worst:.2}"
                        ),
                        n > 2000 && worst <= most,
                    );
                }
                self.check(
                    format!(
                        "RGB without a sign in the stream: no picture, a reason: {:?}",
                        app.panes[3].error
                    ),
                    app.panes[3].shown.is_none() && !app.panes[3].error.is_empty(),
                );
                // The damaged frame alone fails; its neighbors open.
                put(
                    app,
                    &[
                        (0, st::DAMAGED, BROKEN - 1),
                        (1, st::DAMAGED, BROKEN),
                        (2, st::DAMAGED, BROKEN + 1),
                        (3, st::J422, 2),
                    ],
                );
                self.wait();
                self.next();
            }
            8 => {
                one_to_one(app, 4);
                self.wait();
                self.next();
            }
            9 => {
                let Some(shot) = capture(app) else {
                    self.check("the screen was captured", false);
                    return self.finish(app);
                };
                for (i, f) in [(0, BROKEN - 1), (2, BROKEN + 1)] {
                    let (n, worst) = against(app, &shot, i, st::DAMAGED, f as u32);
                    self.check(
                        format!("neighbor {} of the damaged frame: {n}, {worst:.2}", f + 1),
                        n > 10_000 && worst <= 1.9,
                    );
                }
                self.check(
                    format!("the damaged frame gives a reason: {:?}", app.panes[1].error),
                    app.panes[1].shown.is_none() && !app.panes[1].error.is_empty(),
                );
                // Measurements: pixels only, no gray statistics.
                let before = app.tool;
                app.activate(3);
                tool(app, Kind::Length);
                draw(app, 3, (20.0, 60.0), (120.0, 60.0));
                tool(app, Kind::Rectangle);
                draw(app, 3, (40.0, 40.0), (90.0, 70.0));
                app.tool = before;
                self.wait();
                self.next();
            }
            10 => {
                let found = app.measurements_in(3);
                let stats = found
                    .iter()
                    .find(|m| m.kind == Kind::Rectangle)
                    .map(|m| m.stats.clone());
                if matches!(stats, Some(RoiState::Pending | RoiState::None)) {
                    return;
                }
                let label = found
                    .iter()
                    .find(|m| m.kind == Kind::Length)
                    .zip(app.calibration_in(3))
                    .and_then(|(m, c)| m.label(c));
                self.check(
                    format!("length on color JPEG in pixels: {label:?}"),
                    label
                        .as_deref()
                        .is_some_and(|l| l.contains("px") && !l.contains("mm")),
                );
                self.check(
                    "no gray statistics on color JPEG",
                    stats == Some(RoiState::Failed(COLOR_STATS)),
                );
                // Fast change without waiting: only the last request may appear.
                app.set_grid(1, 1);
                for (series, f) in [
                    (st::J420, 9),
                    (st::RLE_RGB, 1),
                    (st::DAMAGED, BROKEN),
                    (st::J444, 8),
                    (st::RLE_YBR, 7),
                ] {
                    put(app, &[(0, series, f)]);
                }
                self.wait();
                self.next();
            }
            11 => {
                one_to_one(app, 1);
                self.wait();
                self.next();
            }
            12 => {
                let Some(shot) = capture(app) else {
                    self.check("the screen was captured", false);
                    return self.finish(app);
                };
                let (n, worst) = against(app, &shot, 0, st::RLE_YBR, 7);
                self.check(
                    format!(
                        "after a fast change only the last request: {:?}, {n} pixels, {worst:.2}",
                        shown(app, 0)
                    ),
                    shown(app, 0) == Some((st::RLE_YBR, 7)) && n > 10_000 && worst <= 1.0,
                );
                put(app, &[(0, st::J420, 0)]);
                self.wait();
                self.next();
            }
            13 => {
                one_to_one(app, 1);
                app.act(Act::CineSpeed(FPS));
                app.accept_log = Some(Vec::new());
                app.key(&Key::Named(NamedKey::Space), false);
                self.since = Instant::now();
                self.next();
            }
            14 if self.since.elapsed() < Duration::from_millis(1500) => {}
            14 => {
                app.key(&Key::Named(NamedKey::Space), false);
                let log = app.accept_log.take().unwrap_or_default();
                let skips = log
                    .iter()
                    .filter(|a| {
                        a.previous
                            .is_some_and(|p| (p + 1) % CLIP.2 as usize != a.slice)
                    })
                    .count();
                self.check(
                    format!(
                        "4:2:0 clip at 30 fps for 1.5 s: {} frames, {skips} skipped",
                        log.len()
                    ),
                    log.len() >= 20 && skips == 0,
                );
                self.wait();
                self.next();
            }
            15 => {
                let Some(shot) = capture(app) else {
                    self.check("the screen was captured", false);
                    return self.finish(app);
                };
                let f = shown(app, 0).map_or(0, |s| s.1);
                let (n, worst) = against(app, &shot, 0, st::J420, f as u32);
                self.check(
                    format!("paused at frame {}: {n} pixels, {worst:.2}", f + 1),
                    n > 10_000 && worst <= 1.9,
                );
                // Save what is on screen, then the original file.
                let out = std::env::temp_dir().join(format!("lean-codec-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&out);
                self.codec_state.seen = app.export_done;
                app.act(Act::Export(ExportKind::Png));
                if let Some(form) = app.export_form.as_mut() {
                    form.folder = Some(out.display().to_string());
                    form.name = "frame".into();
                    form.wide = false;
                    form.size = crate::saving::Size::Screen;
                }
                self.codec_state.out = Some(out);
                app.act(Act::ExportSave);
                self.next();
            }
            16 if app.export_done == self.codec_state.seen => app.redraw(),
            16 => {
                let out = self.codec_state.out.clone().unwrap_or_default();
                let picture = std::fs::read(out.join("frame.png"))
                    .ok()
                    .and_then(|b| crate::export::check::read_png(&b).ok());
                let f = shown(app, 0).map_or(0, |s| s.1);
                let (want, _) = codec::expected(st::J420, f as u32);
                // The picture sits 1:1 somewhere in the PNG: find its top bar, compare the rest.
                let found = picture.and_then(|(w, h, _, rgb)| {
                    let (w, h) = (w as usize, h as usize);
                    let at = |x: usize, y: usize| &rgb[(y * w + x) * 3..][..3];
                    let near = |x: usize, y: usize, i: usize| {
                        at(x, y)
                            .iter()
                            .zip(want[i])
                            .all(|(a, b)| (f64::from(*a) - b).abs() <= 1.9)
                    };
                    let probes = |x0: usize, y0: usize| {
                        (0..CLIP.1)
                            .step_by(7)
                            .flat_map(|y| (0..CLIP.0).step_by(5).map(move |x| (x, y)))
                            .filter(|&(x, y)| near(x0 + x, y0 + y, y * CLIP.0 + x))
                            .count()
                    };
                    let (px, py) = (w.checked_sub(CLIP.0)?, h.checked_sub(CLIP.1)?);
                    let (cx, cy) = (px / 2, py / 2);
                    (cy.saturating_sub(40)..=(cy + 40).min(py))
                        .flat_map(|y| {
                            (cx.saturating_sub(4)..=(cx + 4).min(px)).map(move |x| (x, y))
                        })
                        .map(|(x, y)| probes(x, y))
                        .max()
                });
                let all = CLIP.1.div_ceil(7) * CLIP.0.div_ceil(5);
                self.check(
                    format!("PNG holds the frame on screen: {found:?} of {all} samples"),
                    // Labels may cover a few.
                    found.is_some_and(|n| n * 100 >= all * 97),
                );
                self.codec_state.seen = app.export_done;
                app.act(Act::Export(ExportKind::Dicom));
                if let Some(form) = app.export_form.as_mut() {
                    form.folder = Some(out.display().to_string());
                    form.name = "original".into();
                    form.wide = true;
                    form.confirmed = true;
                }
                app.act(Act::ExportSave);
                self.next();
            }
            17 if app.export_done == self.codec_state.seen => app.redraw(),
            17 => {
                let out = self.codec_state.out.take().unwrap_or_default();
                let source = app
                    .study
                    .as_ref()
                    .map(|s| s.stacks()[st::J420].slices[0].key.path.clone())
                    .and_then(|p| std::fs::read(p).ok());
                let mut stack = vec![out.clone()];
                let mut same = 0;
                while let Some(d) = stack.pop() {
                    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                        let p = e.path();
                        if p.is_dir() {
                            stack.push(p);
                        } else if source.is_some() && std::fs::read(&p).ok() == source {
                            same += 1;
                        }
                    }
                }
                self.check(
                    format!("the exported DICOM file is the original byte for byte: {same}"),
                    same == 1,
                );
                // Only the folder this check created.
                let _ = std::fs::remove_dir_all(&out);
                app.close_study();
                self.finish(app);
            }
            _ => self.finish(app),
        }
    }

    pub(super) fn codec_bench_step(&mut self, app: &mut App) {
        let case = self.codec_state.case;
        // Own clips, or series after series of a folder. The study is closed after every case, so
        // the memory of one does not count for the next.
        let (name, series, count, clip) = if self.stream.is_some() {
            if self.step == 0 {
                self.codec_state.asked = Some(Instant::now());
                self.codec_state.times.clear();
                app.accept_log = Some(Vec::new());
                return self.open_folder(app);
            }
            let Some(study) = app.study.as_ref() else {
                return;
            };
            let Some(s) = study.stacks().get(case) else {
                return self.finish(app);
            };
            let name = format!("{case:02}_{}", s.title);
            (name, case, s.slices.len(), s.clip)
        } else {
            let Some(&(kind, (w, h))) = CASES.get(case) else {
                return self.finish(app);
            };
            if self.step == 0 {
                return self.open(app, codec::bench(kind, (w, h), FRAMES));
            }
            let kind = format!("{kind:?}").to_lowercase();
            (format!("{w}x{h}_{kind}"), 0, FRAMES as usize, true)
        };
        match self.step {
            1 => {
                // 14C: from the drop of the folder to the list and to the first picture.
                if let Some(asked) = self.codec_state.asked.filter(|_| self.stream.is_some()) {
                    if self.codec_state.times.is_empty() {
                        let listed = asked.elapsed().as_secs_f64() * 1000.0;
                        self.number(format!("{name}_open_to_list_ms"), listed);
                        self.codec_state.times.push(listed);
                    }
                    let first = app
                        .accept_log
                        .as_ref()
                        .and_then(|l| l.first().map(|a| a.at));
                    let Some(at) = first else {
                        return;
                    };
                    let ms = at.duration_since(asked).as_secs_f64() * 1000.0;
                    self.number(format!("{name}_open_to_picture_ms"), ms);
                    self.codec_state.asked = None;
                }
                if app.thumbs_pending() {
                    return;
                }
                app.set_grid(1, 1);
                self.mark = app.bytes_read;
                self.play_peak = 0;
                self.codec_state.times.clear();
                self.codec_state.target = 0;
                self.next();
            }
            // Jumps: 0 is the first frame, the others are far from each other; the second half goes
            // over the same frames again.
            2 => {
                let jump = self.codec_state.target;
                let frame = jump % (JUMPS / 2) * 47 % count;
                app.accept_log = Some(Vec::new());
                self.codec_state.asked = Some(Instant::now());
                put(app, &[(0, series, frame)]);
                self.next();
            }
            3 => {
                let accepted = app.accept_log.as_ref().and_then(|l| l.last().map(|a| a.at));
                let (Some(at), Some(asked)) = (accepted, self.codec_state.asked) else {
                    return;
                };
                let ms = at.duration_since(asked).as_secs_f64() * 1000.0;
                self.play_peak = self.play_peak.max(app.reserved());
                if self.codec_state.target == 0 {
                    self.number(format!("{name}_first_frame_ms"), ms);
                    self.number(
                        format!("{name}_first_frame_bytes_read"),
                        (app.bytes_read - self.mark) as f64,
                    );
                }
                self.codec_state.times.push(ms);
                self.codec_state.target += 1;
                if self.codec_state.target < JUMPS {
                    return self.goto(2);
                }
                let (cold, warm) = self.codec_state.times.split_at_mut(JUMPS / 2);
                let values = [
                    ("cold_p50_ms", percentile(&mut cold[1..], 0.5)),
                    ("cold_p95_ms", percentile(&mut cold[1..], 0.95)),
                    ("warm_p50_ms", percentile(warm, 0.5)),
                    ("warm_p95_ms", percentile(warm, 0.95)),
                ];
                for (k, v) in values {
                    self.number(format!("{name}_{k}"), v);
                }
                // A burst of requests without waiting: how long until the last one is there.
                app.accept_log = Some(Vec::new());
                self.codec_state.asked = Some(Instant::now());
                for k in 0..20 {
                    put(app, &[(0, series, (k * 31 + 5) % count)]);
                }
                self.codec_state.target = (19 * 31 + 5) % count;
                self.next();
            }
            4 => {
                let target = self.codec_state.target;
                let hit = app
                    .accept_log
                    .as_ref()
                    .and_then(|l| l.iter().find(|a| a.slice == target).map(|a| a.at));
                let (Some(at), Some(asked)) = (hit, self.codec_state.asked) else {
                    return;
                };
                let ms = at.duration_since(asked).as_secs_f64() * 1000.0;
                let others = app.accept_log.as_ref().map_or(0, Vec::len) - 1;
                self.number(format!("{name}_burst20_last_ms"), ms);
                self.number(format!("{name}_burst20_other_frames_shown"), others as f64);
                if !clip {
                    self.codec_state.times.clear();
                    self.codec_state.target = 0;
                    return self.goto(7);
                }
                put(app, &[(0, series, 0)]);
                self.wait();
                self.next();
            }
            5 => {
                app.act(Act::CineSpeed(FPS));
                app.cine.stats = Default::default();
                app.accept_log = Some(Vec::new());
                self.mark = app.presents();
                app.key(&Key::Named(NamedKey::Space), false);
                self.since = Instant::now();
                self.next();
            }
            6 if self.since.elapsed() < RUN => {
                self.play_peak = self.play_peak.max(app.reserved());
            }
            6 => {
                let stats = app.cine.stats.clone();
                app.key(&Key::Named(NamedKey::Space), false);
                let log = app.accept_log.take().unwrap_or_default();
                let skips = log
                    .iter()
                    .filter(|a| a.previous.is_some_and(|p| (p + 1) % count != a.slice))
                    .count();
                let mut gaps: Vec<f64> = log
                    .windows(2)
                    .map(|w| w[1].at.duration_since(w[0].at).as_secs_f64() * 1000.0)
                    .collect();
                let fps = stats.presented as f64 / RUN.as_secs_f64();
                self.number(format!("{name}_play_fps"), fps);
                self.number(
                    format!("{name}_play_presents"),
                    (app.presents() - self.mark) as f64,
                );
                self.number(
                    format!("{name}_play_gap_p50_ms"),
                    percentile(&mut gaps, 0.5),
                );
                self.number(
                    format!("{name}_play_gap_p95_ms"),
                    percentile(&mut gaps, 0.95),
                );
                self.number(format!("{name}_play_skipped"), skips as f64);
                self.number(format!("{name}_peak_reserved_bytes"), self.play_peak as f64);
                let private = lean_platform_windows::query_process().map_or(0, |p| p.private_bytes);
                self.number(format!("{name}_private_bytes"), private as f64);
                self.check(
                    format!("{name}: {fps:.1} fps, {skips} skipped, one request at a time"),
                    skips == 0 && stats.max_waiting <= 1 && stats.presented > 0,
                );
                app.close_study();
                self.codec_state.case += 1;
                self.goto(0);
            }
            // 14C: phase after phase at one slice; the second half goes over the same frames again.
            7 => {
                let phases = phases_of(app, series);
                if phases.len() < 2 {
                    return self.goto(10);
                }
                let k = self.codec_state.target;
                app.accept_log = Some(Vec::new());
                self.codec_state.asked = Some(Instant::now());
                put(app, &[(0, phases[k % phases.len()], count / 3)]);
                self.next();
            }
            8 => {
                let accepted = app.accept_log.as_ref().and_then(|l| l.last().map(|a| a.at));
                let (Some(at), Some(asked)) = (accepted, self.codec_state.asked) else {
                    return;
                };
                let ms = at.duration_since(asked).as_secs_f64() * 1000.0;
                self.codec_state.times.push(ms);
                self.codec_state.target += 1;
                let phases = phases_of(app, series).len();
                if self.codec_state.target < phases * 4 {
                    return self.goto(7);
                }
                let (cold, warm) = self.codec_state.times.split_at_mut(phases);
                let values = [
                    ("phase_cold_p50_ms", percentile(cold, 0.5)),
                    ("phase_cold_p95_ms", percentile(cold, 0.95)),
                    ("phase_warm_p50_ms", percentile(warm, 0.5)),
                    ("phase_warm_p95_ms", percentile(warm, 0.95)),
                ];
                for (k, v) in values {
                    self.number(format!("{name}_{k}"), v);
                }
                app.act(Act::CineSpeed(FPS));
                app.cine.stats = Default::default();
                app.toggle_phase_cine(0);
                self.since = Instant::now();
                self.next();
            }
            9 if self.since.elapsed() < RUN => (),
            9 => {
                let fps = app.cine.stats.presented as f64 / RUN.as_secs_f64();
                self.number(format!("{name}_phase_play_fps"), fps);
                app.toggle_phase_cine(0);
                self.next();
            }
            // Slices played at the same rate; frames that were not seen before come from the disk.
            10 => {
                put(app, &[(0, series, 0)]);
                self.wait();
                self.next();
            }
            11 => {
                app.act(Act::CineSpeed(FPS));
                app.cine.stats = Default::default();
                app.key(&Key::Named(NamedKey::Space), false);
                self.since = Instant::now();
                self.next();
            }
            12 if self.since.elapsed() < RUN => {
                self.play_peak = self.play_peak.max(app.reserved());
            }
            12 => {
                let fps = app.cine.stats.presented as f64 / RUN.as_secs_f64();
                app.key(&Key::Named(NamedKey::Space), false);
                self.number(format!("{name}_slice_play_fps"), fps);
                self.number(format!("{name}_peak_reserved_bytes"), self.play_peak as f64);
                let private = lean_platform_windows::query_process().map_or(0, |p| p.private_bytes);
                self.number(format!("{name}_private_bytes"), private as f64);
                app.close_study();
                self.codec_state.case += 1;
                self.goto(0);
            }
            _ => self.finish(app),
        }
    }
}

/// The stacks of one Enhanced object that differ in the phase, or nothing.
fn phases_of(app: &App, series: usize) -> Vec<usize> {
    let has = (app.choices(0).iter()).any(|c| c.dimension.kind == lean_index::AxisKind::Phase);
    let Some(study) = app.study.as_ref().filter(|_| has) else {
        return Vec::new();
    };
    let own = &study.stacks()[series].title;
    let all = study.stacks().iter().enumerate();
    all.filter(|(_, s)| s.title == *own)
        .map(|(i, _)| i)
        .collect()
}
