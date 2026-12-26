//! `--cine-smoke` and `--cine-bench`: multi-frame clips and cine in a real window (DX12 by
//! default). Inputs are fed to the application's event handlers; none of them, Space included, is
//! an operating-system key. The pixel expectation comes from the `fixture::mf8` / `mf16` generators
//! and the independent window rule here. Present counts are present calls, not physical display
//! refreshes.

use std::time::{Duration, Instant};

use winit::dpi::LogicalSize;
use winit::keyboard::{Key, NamedKey};

use super::measure::{draw, tool};
use super::rle::one_to_one;
use super::{GridCheck, capture, counters, gray, quad_of};
use crate::app::{Accepted, Act, App};
use crate::cine::Stop;
use crate::fixture::{
    self, MF_BROKEN_SLICE, MF_CLIP_A, MF_CLIP_WORD, MF_FRAMES, MF_SERIES, MF_SIZE, MF_WORD,
};
use crate::measure::Kind;

/// The window of clip A in the file (WC 128, WW 256).
const WINDOW8: (f64, f64) = (128.0, 256.0);
const WINDOW16: (f64, f64) = (0.0, 4000.0);
/// Measurement clip.
const BENCH_SIDE: usize = 512;
const BENCH_FRAMES: u32 = 120;
const BENCH_RUN_MS: u64 = 3000;

/// MONOCHROME1: `1 - voi` (an independent copy).
fn gray_inv(x: f64, (level, width): (f64, f64)) -> u8 {
    let y = ((x - (level - 0.5)) / (width - 1.0) + 0.5).clamp(0.0, 1.0);
    (((1.0 - y) * 65535.0) as u16 >> 8) as u8
}

/// Requests the panes at the same time with (series, frame).
fn put(app: &mut App, list: &[(usize, usize, usize)]) {
    for &(i, series, slice) in list {
        let p = &mut app.panes[i];
        (p.assigned, p.series, p.slice) = (true, series, slice);
        p.look = Default::default();
        p.shown = None;
    }
    for &(i, ..) in list {
        app.request_pane(i, false);
    }
}

/// The (series, frame) presented in the pane.
fn shown(app: &App, i: usize) -> Option<(usize, usize)> {
    app.panes[i]
        .shown
        .as_ref()
        .map(|s| (s.request.series, s.request.slice))
}

fn space(app: &mut App, repeat: bool) {
    app.key(&Key::Named(NamedKey::Space), repeat);
}

fn escape(app: &mut App) {
    app.key(&Key::Named(NamedKey::Escape), false);
}

/// Difference between a 1:1 pane on screen and the independent expectation: (compared, different).
fn screen8(app: &mut App, i: usize, clip: u32, f: u32) -> (u64, u64) {
    let (Some(shot), Some(quad)) = (capture(app), quad_of(app, i)) else {
        return (0, 1);
    };
    let (mut compared, mut wrong) = (0, 0);
    for y in 0..MF_SIZE.1 {
        for x in 0..MF_SIZE.0 {
            if let Some(seen) = shot.pixel(app, quad, x, y) {
                compared += 1;
                wrong += u64::from(seen != gray(f64::from(fixture::mf8(clip, f, x, y)), WINDOW8));
            }
        }
    }
    (compared, wrong)
}

fn screen16(app: &mut App, i: usize, f: u32) -> (u64, u64) {
    let (Some(shot), Some(quad)) = (capture(app), quad_of(app, i)) else {
        return (0, 1);
    };
    let (w, h, _) = MF_WORD;
    let (mut compared, mut wrong) = (0, 0);
    for y in 0..h {
        for x in 0..w {
            if let Some(seen) = shot.pixel(app, quad, x, y) {
                compared += 1;
                wrong += u64::from(seen != gray_inv(f64::from(fixture::mf16(f, x, y)), WINDOW16));
            }
        }
    }
    (compared, wrong)
}

fn resize(app: &App, w: f64, h: f64) {
    if let Some(window) = &app.window {
        let _ = window.request_inner_size(LogicalSize::new(w, h));
    }
}

/// The consecutive cine frames in the acceptance record: is each one the previous + 1 (with wrap);
/// (frames, skips).
fn sequence(log: &[Accepted], pane: u64, count: usize) -> (usize, usize) {
    let mine: Vec<&Accepted> = log.iter().filter(|a| a.pane == pane).collect();
    let skips = mine
        .iter()
        .filter(|a| a.previous.is_some_and(|p| (p + 1) % count != a.slice))
        .count();
    (mine.len(), skips)
}

impl GridCheck {
    pub(super) fn cine_step(&mut self, app: &mut App) {
        if self.cine_bench {
            return self.cine_bench_step(app);
        }
        let a_frames = MF_FRAMES.0 as usize;
        match self.step {
            0 => self.open(app, fixture::mf()),
            1 => {
                if app.thumbs_pending() {
                    return;
                }
                let Some(study) = app.study.as_ref() else {
                    return;
                };
                let view: Vec<_> = study
                    .stacks()
                    .iter()
                    .map(|s| (s.clip, s.displayable, s.slices.len()))
                    .collect();
                self.check(
                    format!(
                        "6 cards: single frames, two clips, the 16-bit clip, out of profile, \
                         series: {view:?}"
                    ),
                    view == [
                        (false, true, 3),
                        (true, true, a_frames),
                        (true, true, MF_FRAMES.1 as usize),
                        (true, true, MF_WORD.2 as usize),
                        (true, false, 4),
                        (false, true, fixture::MF_SERIES_SLICES),
                    ],
                );
                self.check(
                    "clip thumbnails were produced (middle frame)",
                    [MF_CLIP_A, fixture::MF_CLIP_B, MF_CLIP_WORD]
                        .iter()
                        .all(|k| app.thumbs.get(k).is_some_and(|t| t.texture.is_some())),
                );
                // Thumbnail decodes must not get mixed into the counter baseline: let one frame be
                // published first.
                app.set_grid(2, 2);
                app.request_pane(0, false);
                self.wait();
                self.next();
            }
            2 if self.case == 0 => {
                self.case = 1;
                self.before = Some(counters(app));
                // Different frames of the same file; pane 3 has the same frame as pane 1 (a single
                // physical decode).
                put(
                    app,
                    &[
                        (0, MF_CLIP_A, 0),
                        (1, MF_CLIP_A, 4),
                        (2, MF_CLIP_A, a_frames - 1),
                        (3, MF_CLIP_A, 4),
                    ],
                );
                self.wait();
            }
            2 => {
                self.case = 0;
                one_to_one(app, 4);
                self.wait();
                self.next();
            }
            3 => {
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                let frames: Vec<_> = (0..4).map(|i| shown(app, i)).collect();
                self.check(
                    format!("2×2 same file, different frames: {frames:?}"),
                    frames
                        == [
                            Some((MF_CLIP_A, 0)),
                            Some((MF_CLIP_A, 4)),
                            Some((MF_CLIP_A, a_frames - 1)),
                            Some((MF_CLIP_A, 4)),
                        ],
                );
                // Frame 5 (the middle frame) was already decoded for the thumbnail and is in the
                // engine cache; pane 3 shares the frame of pane 1. New physical decodes are frames
                // 1 and 9 only.
                self.check(
                    format!(
                        "only the new frames were decoded (frame 5 from the thumbnail, pane 3 \
                         shares): {}",
                        b.decodes - a.decodes
                    ),
                    b.decodes - a.decodes == 2,
                );
                for (i, f) in [(0, 0u32), (1, 4), (2, MF_FRAMES.0 - 1)] {
                    let (compared, wrong) = screen8(app, i, 0, f);
                    self.check(
                        format!(
                            "pane {i} frame {}: the screen gray equals the independent value \
                                 ({compared}, {wrong} different)",
                            f + 1
                        ),
                        compared > 2000 && wrong == 0,
                    );
                }
                self.shot(app, "02_iki_bolme_farkli_kare");
                // Spatial actions are off for a clip, with an explicit reason; MPR / MIP are
                // disabled.
                app.activate(0);
                self.wait();
                self.next();
            }
            4 => {
                let reason = app.mpr_reason();
                self.check(
                    format!("MPR/MIP disabled on a clip, reason: {reason}"),
                    !app.mpr_enabled() && reason.contains("multi-frame clip"),
                );
                app.act(Act::Lines);
                let lines = app.status.clone();
                app.act(Act::Lines);
                app.act(Act::Sync);
                let sync = app.status.clone();
                app.act(Act::Sync);
                let c = center(app, 0);
                app.navigate(0, c);
                let point = app.status.clone();
                self.check(
                    format!(
                        "reference lines / sync / Shift point state the reason for a clip: \
                             {lines} | {sync} | {point}"
                    ),
                    lines.contains("off for clips")
                        && sync.contains("off for clips")
                        && point.contains("The Shift point is off for clips"),
                );
                // A measurement is bound to a frame: it is drawn on frame 1.
                tool(app, Kind::Length);
                draw(app, 0, (8.0, 20.0), (50.0, 30.0));
                self.wait();
                self.next();
            }
            5 => {
                self.check(
                    format!("measurement on frame 1: {}", app.measurements_in(0).len()),
                    app.measurements_in(0).len() == 1 && shown(app, 0) == Some((MF_CLIP_A, 0)),
                );
                app.scroll_pane(0, 1);
                self.wait();
                self.next();
            }
            6 => {
                self.check(
                    format!(
                        "no measurement on frame 2: {:?} {}",
                        shown(app, 0),
                        app.measurements_in(0).len()
                    ),
                    shown(app, 0) == Some((MF_CLIP_A, 1)) && app.measurements_in(0).is_empty(),
                );
                app.scroll_pane(0, -1);
                self.wait();
                self.next();
            }
            7 => {
                self.check(
                    "the measurement came back on returning to frame 1",
                    shown(app, 0) == Some((MF_CLIP_A, 0)) && app.measurements_in(0).len() == 1,
                );
                app.act(Act::Tool(crate::input::Tool::Scroll));
                // Fast A→B→A: the last requested frame is shown, and text and pixels belong to the
                // same frame.
                app.scroll_pane(0, 3);
                app.scroll_pane(0, 2);
                app.scroll_pane(0, -5);
                self.wait();
                self.next();
            }
            8 => {
                let (compared, wrong) = screen8(app, 0, 0, 0);
                self.check(
                    format!("A→B→A: frame 1, same pixels ({compared}, {wrong} different)"),
                    shown(app, 0) == Some((MF_CLIP_A, 0)) && compared > 2000 && wrong == 0,
                );
                // Cine: Space (a key fed to the event handler); a repeated press is ignored.
                app.accept_log = Some(Vec::new());
                self.mark = app.presents();
                space(app, false);
                space(app, true);
                self.check(
                    "Space started cine, and the repeat did not trigger it",
                    app.cine.playing() == Some(app.panes[0].id),
                );
                app.cine.stats = Default::default();
                self.since = Instant::now();
                self.pause_for(1500);
                self.next();
            }
            9 => {
                let stats = app.cine.stats.clone();
                let log = app.accept_log.take().unwrap_or_default();
                let (n, skips) = sequence(&log, app.panes[0].id, a_frames);
                let others = (1..4)
                    .all(|i| shown(app, i).is_some_and(|s| s.1 == [4, a_frames - 1, 4][i - 1]));
                self.number("sine12_sunulan_kare_1500ms", stats.presented as f64);
                self.number("sine12_bekletilen_uyanma", stats.held as f64);
                self.check(
                    format!(
                        "12 fps: {n} frames in order, {skips} skipped, at most {} pending",
                        stats.max_waiting
                    ),
                    (14..=19).contains(&n) && skips == 0 && stats.max_waiting == 1,
                );
                self.check("the other panes did not play", others);
                app.act(Act::CineSpeed(30));
                app.accept_log = Some(Vec::new());
                app.cine.stats = Default::default();
                self.pause_for(1500);
                self.next();
            }
            10 => {
                let stats = app.cine.stats.clone();
                let actual = app.cine.actual_fps(Instant::now());
                let log = app.accept_log.take().unwrap_or_default();
                let (n, skips) = sequence(&log, app.panes[0].id, a_frames);
                self.number("sine30_sunulan_kare_1500ms", stats.presented as f64);
                self.number("sine30_gercek_kare_sn", actual.unwrap_or(0.0));
                self.check(
                    format!("30 fps: {n} frames in order, {skips} skipped, actual {actual:?}"),
                    n >= 20 && skips == 0 && actual.is_some_and(|f| f <= 31.0),
                );
                self.shot(app, "01_sine_acik");
                // Pane change: cine stops and stays on the visible frame.
                app.activate(1);
                let stopped = (app.cine.playing(), app.cine.last_stop);
                let p = &app.panes[0];
                let stays = p.shown.as_ref().map(|s| s.request.slice) == Some(p.slice);
                self.check(
                    format!(
                        "cine stopped when the pane changed and stayed on the visible frame: \
                             {stopped:?}"
                    ),
                    stopped == (None, Some(Stop::Pane)) && stays,
                );
                self.held_slice = shown(app, 0);
                self.pause_for(400);
                self.next();
            }
            11 => {
                self.check(
                    format!(
                        "a late result did not start playback: {:?} = {:?}",
                        shown(app, 0),
                        self.held_slice
                    ),
                    shown(app, 0) == self.held_slice && app.cine.playing().is_none(),
                );
                self.check("no timer while paused", app.cine.wake().is_none());
                self.mark = app.presents();
                self.pause_for(600);
                self.next();
            }
            12 => {
                let idle = app.presents() - self.mark;
                self.number("duraklatma_sonrasi_bos_sunum_600ms", idle as f64);
                self.check(format!("no idle repaint while paused: {idle}"), idle == 0);
                // Stop conditions: Esc (with no gesture), wheel, measurement, series, focus.
                let mut reasons = Vec::new();
                space(app, false);
                escape(app);
                reasons.push((app.cine.last_stop, app.dialog.is_none()));
                space(app, false);
                app.scroll_pane(1, 1);
                reasons.push((app.cine.last_stop, true));
                space(app, false);
                app.focus_lost();
                reasons.push((app.cine.last_stop, true));
                space(app, false);
                app.act(Act::PaneSlice(1, 2));
                reasons.push((app.cine.last_stop, true));
                // Without cine, Esc opens the existing close question (which is then declined).
                escape(app);
                let asked = app.dialog.is_some();
                if asked {
                    app.act(Act::Confirm(false));
                }
                self.check(
                    format!(
                        "Esc first stopped cine (no question: {}), then the close question: {asked}",
                        reasons[0].1
                    ),
                    reasons[0].1 && asked && app.study.is_some(),
                );
                self.check(
                    format!("Esc, wheel, focus and slider stopped cine: {reasons:?}"),
                    reasons.iter().map(|r| r.0).collect::<Vec<_>>()
                        == [
                            Some(Stop::Escape),
                            Some(Stop::Navigate),
                            Some(Stop::Focus),
                            Some(Stop::Navigate),
                        ],
                );
                space(app, false);
                tool(app, Kind::Length);
                draw(app, 1, (8.0, 8.0), (30.0, 30.0));
                let measured = app.cine.last_stop;
                app.act(Act::Tool(crate::input::Tool::Scroll));
                space(app, false);
                app.act(Act::Series(fixture::MF_CLIP_B));
                let series = app.cine.last_stop;
                self.check(
                    format!(
                        "a measurement and a series change stopped cine: {measured:?} \
                             {series:?}"
                    ),
                    measured == Some(Stop::Measure)
                        && series.is_some()
                        && app.cine.playing().is_none(),
                );
                // Error: a classic series with slice 3 corrupt. Cine starts at 2 and stops at 3.
                app.set_grid(1, 1);
                put(app, &[(0, MF_SERIES, MF_BROKEN_SLICE - 1)]);
                self.wait();
                self.next();
            }
            13 => {
                space(app, false);
                self.since = Instant::now();
                self.next();
            }
            14 => {
                if app.cine.playing().is_some() && self.since.elapsed() < Duration::from_secs(5) {
                    return;
                }
                self.check(
                    format!(
                        "cine stopped at the corrupt slice and the reason was shown: {}",
                        app.status
                    ),
                    app.cine.last_stop == Some(Stop::Failed)
                        && app.status.contains("the frame could not be decoded")
                        && !app.panes[0].error.is_empty(),
                );
                app.set_slice_in(0, MF_BROKEN_SLICE as i64 + 1);
                self.wait();
                self.next();
            }
            15 => {
                self.check(
                    format!("returned manually to a valid slice: {:?}", shown(app, 0)),
                    shown(app, 0) == Some((MF_SERIES, MF_BROKEN_SLICE + 1))
                        && app.panes[0].error.is_empty(),
                );
                // 2×2 so that the small image can be 1:1 (in a single large pane the lower zoom
                // limit of 0.05 does not allow 1:1).
                app.set_grid(2, 2);
                put(app, &[(0, MF_CLIP_WORD, 0)]);
                self.wait();
                self.next();
            }
            16 => {
                one_to_one(app, 1);
                self.wait();
                self.next();
            }
            17 => {
                let (compared, wrong) = screen16(app, 0, 0);
                self.check(
                    format!(
                        "16-bit MONOCHROME1 frame 1 equals the independent value ({compared}, \
                         {wrong} different)"
                    ),
                    compared > 2000 && wrong == 0,
                );
                app.set_slice_in(0, MF_WORD.2 as i64 - 1);
                self.wait();
                self.next();
            }
            18 => {
                let (compared, wrong) = screen16(app, 0, MF_WORD.2 - 1);
                self.check(
                    format!(
                        "16-bit MONOCHROME1 last frame is the same ({compared}, {wrong} \
                             different)"
                    ),
                    compared > 2000 && wrong == 0,
                );
                // The lossy history label (never "Native" or "JPEG") on clip B.
                put(app, &[(0, fixture::MF_CLIP_B, 3)]);
                self.wait();
                self.next();
            }
            19 => {
                let text = app.panes[0]
                    .shown
                    .as_ref()
                    .and_then(|s| crate::ui::lossy_text(s, false));
                self.check(
                    format!("lossy history label of clip B: {text:?}"),
                    text == Some("Lossy compression history"),
                );
                // Narrow window: the toolbar overflows, Space works.
                resize(app, 640.0, 420.0);
                put(app, &[(0, MF_CLIP_A, 2)]);
                self.since = Instant::now();
                self.next();
            }
            20 => {
                if !self.rest(900) {
                    return;
                }
                app.redraw();
                space(app, false);
                self.check(
                    "640×420: cine started with Space",
                    app.cine.playing().is_some(),
                );
                self.pause_for(500);
                self.next();
            }
            21 => {
                let size = app.window.as_ref().map(|w| w.inner_size());
                self.shot(app, "03_dar_pencere_640x420");
                self.number(
                    "dar_pencere_genislik",
                    size.map_or(0.0, |s| f64::from(s.width)),
                );
                space(app, false);
                self.check("640×420: stopped with Space", app.cine.playing().is_none());
                // Shutdown: cine stops; reservations are in the report (the leak must be 0).
                space(app, false);
                app.close_study();
                self.check(
                    format!(
                        "cine stopped when the study closed: {:?}",
                        app.cine.last_stop
                    ),
                    app.cine.playing().is_none() && app.cine.last_stop == Some(Stop::Content),
                );
                self.finish(app);
            }
            _ => self.finish(app),
        }
    }

    /// Release measurement: a 512²×120 clip, cost of the first frame, frames presented at 12 and 30
    /// fps targets.
    fn cine_bench_step(&mut self, app: &mut App) {
        match self.step {
            0 => self.open(app, fixture::mf_bench(BENCH_SIDE, BENCH_FRAMES)),
            1 => {
                if app.thumbs_pending() {
                    return;
                }
                app.set_grid(1, 1);
                self.before = Some(counters(app));
                self.mark = app.bytes_read;
                put(app, &[(0, 0, 0)]);
                self.wait();
                self.next();
            }
            2 => {
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                let file = (BENCH_SIDE * BENCH_SIDE) as f64 * f64::from(BENCH_FRAMES);
                self.number("dosya_piksel_bayt", file);
                self.number("ilk_kare_okunan_bayt", (app.bytes_read - self.mark) as f64);
                self.number("ilk_kare_fiziksel_cozme", (b.decodes - a.decodes) as f64);
                self.check(
                    "first frame: only the target frame was read (read < 2 frames)",
                    (app.bytes_read - self.mark) < 2 * (BENCH_SIDE * BENCH_SIDE) as u64,
                );
                app.act(Act::CineSpeed(12));
                self.case = 0;
                self.next();
            }
            3 => {
                app.cine.stats = Default::default();
                self.mark = app.presents();
                self.play_peak = app.reserved();
                space(app, false);
                self.since = Instant::now();
                self.next();
            }
            // During playback the reservation is sampled at every step of the event loop.
            4 if self.since.elapsed() < Duration::from_millis(BENCH_RUN_MS) => {
                self.play_peak = self.play_peak.max(app.reserved());
            }
            4 => {
                let fps = [12, 30][self.case];
                let stats = app.cine.stats.clone();
                let actual = app.cine.actual_fps(Instant::now());
                space(app, false);
                self.number(
                    format!("hedef{fps}_sunulan_sine_karesi_{BENCH_RUN_MS}ms"),
                    stats.presented as f64,
                );
                self.number(
                    format!("hedef{fps}_ortalama_kare_sn"),
                    stats.presented as f64 * 1000.0 / BENCH_RUN_MS as f64,
                );
                self.number(
                    format!("hedef{fps}_son_saniye_kare_sn"),
                    actual.unwrap_or(0.0),
                );
                self.number(
                    format!("hedef{fps}_present_cagrisi"),
                    (app.presents() - self.mark) as f64,
                );
                self.number(format!("hedef{fps}_bekletilen_uyanma"), stats.held as f64);
                self.number(
                    format!("hedef{fps}_bekleyen_tepe"),
                    f64::from(stats.max_waiting),
                );
                self.number(
                    format!("hedef{fps}_oynatma_tepe_rezerve_bayt"),
                    self.play_peak as f64,
                );
                self.check(
                    format!("target {fps}: at most one pending cine request"),
                    stats.max_waiting == 1,
                );
                self.case += 1;
                if self.case < 2 {
                    app.act(Act::CineSpeed(30));
                    self.goto(3);
                } else {
                    self.number("motor_kuyruk_tepe", app.peak_queue_depth as f64);
                    // Session peak: includes scan admission and the played frames in the decode
                    // cache.
                    self.number("oturum_tepe_rezerve_bayt", app.peak_reserved as f64);
                    // Let the single repaint caused by the stop itself settle; the measurement
                    // starts afterwards.
                    self.pause_for(300);
                    self.next();
                }
            }
            5 => {
                self.mark = app.presents();
                self.pause_for(1000);
                self.next();
            }
            _ => {
                let idle = app.presents() - self.mark;
                self.number("duraklatma_sonrasi_bos_sunum_1000ms", idle as f64);
                self.check(format!("no idle present while paused: {idle}"), idle == 0);
                app.close_study();
                self.finish(app);
            }
        }
    }
}

fn center(app: &App, i: usize) -> (f64, f64) {
    let v = app.panes[i].viewport;
    (v.x + v.w / 2.0, v.y + v.h / 2.0)
}
