//! `--color-smoke` and `--color-bench`: native RGB / YBR color images and color cine in a real
//! window (DX12 by default). Inputs are fed to the application's event handlers (NOT physical keys
//! or mouse). Screen values are read back from the final target in the presentation format (the
//! surface format); the expected colors come from the fixture's independent generator and a
//! separate f64 YBR reference (the production conversion is not used). Equality of CPU buffers does
//! not count as screen evidence: the comparison is made only against the screen that was read back.

use std::time::{Duration, Instant};

use winit::keyboard::{Key, NamedKey};

use super::measure::{draw, tool};
use super::rle::one_to_one;
use super::{Capture, GridCheck, capture, counters, quad_of};
use crate::app::{Act, App, COLOR_GRAY};
use crate::fixture::{
    self, CARD_SIZE, COLOR_CARD, COLOR_CLIP, US_CLIP, card_rgb, clip_rgb, color_stack as cs,
    rgb_of_ybr, us_pair, ybr_of,
};
use crate::input::Tool;
use crate::measure::{Kind, RoiState};
use crate::presets::PresetRef;
use crate::roi_job::COLOR_STATS;

/// The window of the gray series in the file (fixture `SeriesSpec`).
const GRAY_WINDOW: (f64, f64) = (40.0, 400.0);
/// Measurement clip: 512² RGB, 60 frames (47 MB of pixels), 30 fps target, 3 s.
const BENCH_SIDE: usize = 512;
const BENCH_FRAMES: u32 = 60;
const BENCH_RUN_MS: u64 = 3000;

pub(super) fn put(app: &mut App, list: &[(usize, usize, usize)]) {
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

fn space(app: &mut App) {
    app.key(&Key::Named(NamedKey::Space), false);
}

fn shown_color(app: &App, i: usize) -> Option<Option<&'static str>> {
    app.panes[i].shown.as_ref().map(|s| s.color)
}

/// Largest channel difference between the on-screen RGB of source pixel (x, y) in a 1:1 pane and
/// the expected value; (compared, largest difference, differing pixels). Pixels under text and
/// clipped pixels are skipped.
fn compare(
    app: &App,
    shot: &Capture,
    i: usize,
    (w, h): (usize, usize),
    want: impl Fn(usize, usize) -> [u8; 3],
) -> (u64, u8, u64) {
    let Some(quad) = quad_of(app, i) else {
        return (0, 255, 1);
    };
    let (mut n, mut worst, mut wrong) = (0u64, 0u8, 0u64);
    for y in 0..h {
        for x in 0..w {
            if let Some(seen) = shot.rgb(app, quad, x, y) {
                n += 1;
                let d = seen
                    .iter()
                    .zip(want(x, y))
                    .map(|(a, b)| a.abs_diff(b))
                    .max()
                    .unwrap_or(0);
                worst = worst.max(d);
                wrong += u64::from(d != 0);
            }
        }
    }
    (n, worst, wrong)
}

/// On-screen RGB of the center of canvas (x, y) at any zoom.
fn sample(app: &App, shot: &Capture, i: usize, (x, y): (usize, usize)) -> Option<[u8; 3]> {
    let (r, v) = quad_of(app, i)?;
    let (w, h) = app.panes[i]
        .shown
        .as_ref()
        .map(|s| (f64::from(s.columns), f64::from(s.rows)))?;
    let at = (
        r.x + (x as f64 + 0.5) / w * r.w,
        r.y + (y as f64 + 0.5) / h * r.h,
    );
    if !v.contains(at) {
        return None;
    }
    shot.at(at)
}

fn block_centers() -> impl Iterator<Item = (usize, usize)> {
    (0..12).map(|k| (8 + 16 * (k % 4), 8 + 16 * (k / 4)))
}

fn ybr_card(x: usize, y: usize) -> [u8; 3] {
    rgb_of_ybr(ybr_of(card_rgb(x, y)))
}

fn us_ref(f: u32, x: usize, y: usize) -> [u8; 3] {
    let q = us_pair(f, x - x % 2, y);
    rgb_of_ybr([q[x % 2], q[2], q[3]])
}

impl GridCheck {
    pub(super) fn color_step(&mut self, app: &mut App) {
        if self.color_bench {
            return self.color_bench_step(app);
        }
        match self.step {
            0 => self.open(app, fixture::color()),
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
                    .map(|s| (s.displayable, s.slices.len()))
                    .collect();
                self.check(
                    format!("9 cards: gray, 4 cards, 2 clips, 2 out of scope: {view:?}"),
                    view == [
                        (true, 6),
                        (true, 1),
                        (true, 1),
                        (true, 1),
                        (true, 1),
                        (true, COLOR_CLIP.2 as usize),
                        (true, US_CLIP.2 as usize),
                        (false, 1),
                        (false, 1),
                    ],
                );
                self.check(
                    "color thumbnails were produced (RGB, YBR, 422, planar, two clips)",
                    [
                        cs::RGB,
                        cs::YBR,
                        cs::YBR422,
                        cs::RGB_PLANAR,
                        cs::CLIP,
                        cs::US,
                    ]
                    .iter()
                    .all(|k| app.thumbs.get(k).is_some_and(|t| t.texture.is_some())),
                );
                app.set_grid(2, 2);
                put(
                    app,
                    &[
                        (0, cs::GRAY, 0),
                        (1, cs::RGB, 0),
                        (2, cs::YBR, 0),
                        (3, cs::YBR422, 0),
                    ],
                );
                self.wait();
                self.next();
            }
            2 => {
                one_to_one(app, 4);
                self.wait();
                self.next();
            }
            3 => self.color_cards(app),
            4 => self.color_isolation(app),
            5 => self.color_after_isolation(app),
            6 => {
                // ROI statistics state the reason on a color frame (no gray value is produced).
                let state = app
                    .measurements_in(1)
                    .iter()
                    .find(|m| m.kind == Kind::Rectangle)
                    .map(|m| m.stats.clone());
                if matches!(state, Some(RoiState::Pending | RoiState::None)) {
                    return;
                }
                self.check(
                    format!("color ROI: a reason instead of gray statistics: {state:?}"),
                    state == Some(RoiState::Failed(COLOR_STATS)),
                );
                app.set_grid(1, 1);
                self.case = 0;
                put(app, &[(0, cs::GRAY, 0)]);
                self.wait();
                self.next();
            }
            7 => self.color_sequence(app),
            8 => {
                app.set_grid(2, 2);
                put(app, &[(0, cs::CLIP, 0), (1, cs::US, 3)]);
                self.wait();
                self.next();
            }
            9 => {
                one_to_one(app, 2);
                self.wait();
                self.next();
            }
            10 => {
                let Some(shot) = capture(app) else {
                    self.check("the clip screen was captured", false);
                    return self.finish(app);
                };
                let (cw, ch, _) = COLOR_CLIP;
                let (n, worst, _) = compare(app, &shot, 0, (cw, ch), |x, y| clip_rgb(0, x, y));
                self.check(
                    format!(
                        "color clip frame 1 exact on screen: {n} pixels, largest difference {worst}"
                    ),
                    n > 2000 && worst == 0,
                );
                let (uw, uh, _) = US_CLIP;
                let (n, worst, _) = compare(app, &shot, 1, (uw, uh), |x, y| us_ref(3, x, y));
                self.number("us422_f64_en_buyuk_fark", f64::from(worst));
                self.check(
                    format!(
                        "US 422 clip frame 4: {n} pixels, largest {worst} from the f64 \
                             reference"
                    ),
                    n > 2000 && worst <= 1,
                );
                // US: Pixel Spacing is in the file but not applied; lengths are in pixel units.
                let tool_before = app.tool;
                tool(app, Kind::Length);
                draw(app, 1, (4.0, 30.0), (54.0, 30.0));
                app.tool = tool_before;
                let label = app
                    .measurements_in(1)
                    .first()
                    .zip(app.calibration_in(1))
                    .and_then(|(m, c)| m.label(c));
                self.check(
                    format!("US length in pixel units (no invented mm): {label:?}"),
                    label
                        .as_deref()
                        .is_some_and(|l| l.contains("px") && !l.contains("mm")),
                );
                app.activate(0);
                app.act(Act::CineSpeed(30));
                app.accept_log = Some(Vec::new());
                self.mark = 0;
                space(app);
                self.check(
                    "Space started cine on the color clip",
                    app.cine.playing().is_some(),
                );
                self.since = Instant::now();
                self.next();
            }
            11 if self.since.elapsed() < Duration::from_millis(1500) => {
                if self.mark == 0 && self.since.elapsed() > Duration::from_millis(700) {
                    self.mark = 1;
                    self.shot(app, "03_renkli_klip");
                }
            }
            11 => {
                space(app);
                let log = app.accept_log.take().unwrap_or_default();
                let pane = app.panes[0].id;
                let mine: Vec<_> = log.iter().filter(|a| a.pane == pane).collect();
                let count = COLOR_CLIP.2 as usize;
                let skips = mine
                    .iter()
                    .filter(|a| a.previous.is_some_and(|p| (p + 1) % count != a.slice))
                    .count();
                self.check(
                    format!(
                        "color cine at 30 fps for 1.5 s: {} frames in order, {skips} skipped",
                        mine.len()
                    ),
                    mine.len() >= 20 && skips == 0,
                );
                self.check(
                    "the other pane did not play (US frame 4)",
                    app.panes[1].shown.as_ref().map(|s| s.request.slice) == Some(3),
                );
                self.check("stopped with Space", app.cine.playing().is_none());
                self.wait();
                self.next();
            }
            12 => {
                let Some(shot) = capture(app) else {
                    self.check("the paused screen was captured", false);
                    return self.finish(app);
                };
                let f = app.panes[0].shown.as_ref().map_or(0, |s| s.request.slice) as u32;
                let (cw, ch, _) = COLOR_CLIP;
                let (n, worst, _) = compare(app, &shot, 0, (cw, ch), |x, y| clip_rgb(f, x, y));
                self.check(
                    format!(
                        "paused frame {} exact on screen: {n} pixels, largest difference {worst}",
                        f + 1
                    ),
                    n > 2000 && worst == 0,
                );
                let text = app.panes[0]
                    .shown
                    .as_ref()
                    .and_then(|s| crate::ui::lossy_text(s, false));
                self.check(
                    format!("the lossy history label of the color clip is kept: {text:?}"),
                    text == Some("Lossy compression history"),
                );
                // Let the interface repaint caused by the capture itself settle; the measurement
                // starts afterwards.
                self.pause_for(400);
                self.next();
            }
            13 => {
                self.check("no cine timer while paused", app.cine.wake().is_none());
                self.mark = app.presents();
                self.pause_for(600);
                self.next();
            }
            14 => {
                let idle = app.presents() - self.mark;
                self.number("duraklatma_sonrasi_bos_sunum_600ms", idle as f64);
                self.check(format!("no idle present while paused: {idle}"), idle == 0);
                // Memory pressure: all but 16 KiB of the remaining budget is held; a color and a
                // gray slice are requested under the same pressure.
                let left = app.budget_left();
                self.held = app.hold_budget(left.saturating_sub(16 * 1024));
                self.check("the budget was held", self.held.is_some());
                put(app, &[(0, cs::US, 5), (1, cs::GRAY, 0)]);
                self.wait();
                self.next();
            }
            15 => {
                // Under pressure the engine may empty the decode cache: the result is a present or
                // a typed error, never a hang. The deterministic rejection is in the unit test
                // `engine::tests::low_budget_rejects_color_...`.
                let error = app.panes[0].error.clone();
                let served = shown_color(app, 0) == Some(Some("YBR_FULL_422"));
                self.number(
                    "baski_altinda_renkli_kare_sunuldu",
                    f64::from(u8::from(served)),
                );
                self.check(
                    format!("color frame with a low budget: presented {served} or error {error:?}"),
                    served != !error.is_empty(),
                );
                put(app, &[(1, cs::GRAY, 5)]);
                self.wait();
                self.next();
            }
            16 => {
                let gray = app.panes[1]
                    .shown
                    .as_ref()
                    .map(|s| (s.request.series, s.request.slice, s.color));
                self.check(
                    format!(
                        "the gray slice opened under the same pressure: {gray:?} {:?}",
                        app.panes[1].error
                    ),
                    gray == Some((cs::GRAY, 5, None)) && app.panes[1].error.is_empty(),
                );
                self.held = None;
                put(app, &[(0, cs::US, 5)]);
                self.wait();
                self.next();
            }
            _ => {
                self.check(
                    format!(
                        "the color frame opened when the pressure was gone: {:?}",
                        app.panes[0].error
                    ),
                    shown_color(app, 0) == Some(Some("YBR_FULL_422")),
                );
                app.close_study();
                self.finish(app);
            }
        }
    }

    /// Step 3: gray + three color cards in 2×2, 1:1.
    fn color_cards(&mut self, app: &mut App) {
        let Some(shot) = capture(app) else {
            self.check("the 2×2 screen was captured", false);
            return self.finish(app);
        };
        let kinds: Vec<_> = (0..4).map(|i| shown_color(app, i)).collect();
        self.check(
            format!("pane kinds gray, RGB, YBR planar, 422: {kinds:?}"),
            kinds
                == [
                    Some(None),
                    Some(Some("RGB")),
                    Some(Some("YBR_FULL planar")),
                    Some(Some("YBR_FULL_422")),
                ],
        );
        let (compared, wrong) = Self::parity(app, &shot, 0, 0, 64, GRAY_WINDOW);
        self.check(
            format!(
                "the gray pane matches the independent window: {compared} pixels, {wrong} \
                     different"
            ),
            compared > 2000 && wrong == 0,
        );
        let (n, worst, _) = compare(app, &shot, 1, CARD_SIZE, card_rgb);
        self.check(
            format!("RGB card exact on screen: {n} pixels, largest difference {worst}"),
            n > 2000 && worst == 0,
        );
        // Channel samples at block centers away from the labels.
        let samples: Vec<_> = block_centers()
            .map(|(x, y)| {
                quad_of(app, 1).and_then(|q| shot.rgb(app, q, x, y)) == Some(card_rgb(x, y))
            })
            .collect();
        self.check(
            format!(
                "channel samples at 12 block centers (pure R/G/B, black, white, gray): {samples:?}"
            ),
            samples.iter().filter(|s| **s).count() >= 10,
        );
        let red = quad_of(app, 1).and_then(|q| shot.rgb(app, q, 8, 8));
        self.check(
            format!("pure red (8,8) is [255,0,0] on screen: {red:?}"),
            red == Some(COLOR_CARD[0]),
        );
        for (i, name) in [(2, "ybr"), (3, "ybr422")] {
            let (n, worst, _) = compare(app, &shot, i, CARD_SIZE, ybr_card);
            let (_, source, _) = compare(app, &shot, i, CARD_SIZE, card_rgb);
            self.number(format!("{name}_f64_en_buyuk_fark"), f64::from(worst));
            self.number(
                format!("{name}_kaynak_rgb_en_buyuk_fark"),
                f64::from(source),
            );
            self.check(
                format!(
                    "{name} card: {n} pixels, largest {worst} from the f64 reference, {source} \
                     from the source RGB"
                ),
                n > 2000 && worst <= 1 && source <= 2,
            );
        }
        self.shot(app, "02_gri_renkli_2x2");
        self.next();
    }

    /// Step 4: W/L, presets, inversion and right-drag have no effect in a color pane; the gray pane
    /// is not affected.
    fn color_isolation(&mut self, app: &mut App) {
        let look = |app: &App, i: usize| {
            let l = &app.panes[i].look;
            (l.window_level, l.invert, l.preset)
        };
        let gray_before = look(app, 0);
        let color_before = look(app, 1);
        let tool_before = app.tool;
        app.activate(1);
        app.act(Act::Preset(PresetRef::Builtin(1)));
        let preset_status = app.status.clone();
        app.act(Act::Invert);
        app.act(Act::Tool(Tool::Window));
        let c = super::center(app, 1);
        app.cursor = c;
        app.press(super::Button::Left);
        let to = (c.0 + 40.0, c.1 + 30.0);
        app.cursor = to;
        app.drag_to(to);
        app.release(super::Button::Left);
        app.tool = tool_before;
        self.check(
            format!(
                "preset / inversion / W-L drag have no effect in the color pane: {:?}",
                look(app, 1)
            ),
            look(app, 1) == color_before,
        );
        self.check(
            "the setting of the gray pane did not change",
            look(app, 0) == gray_before,
        );
        self.check(
            format!("the reason is in the status bar: {preset_status}"),
            preset_status == COLOR_GRAY && app.status == COLOR_GRAY,
        );
        // Positive control: a preset is applied in the gray pane, and the color pane is not
        // affected.
        app.activate(0);
        app.act(Act::Preset(PresetRef::Builtin(1)));
        self.check(
            format!(
                "the preset was applied in the gray pane: {:?}",
                look(app, 0)
            ),
            look(app, 0).0.is_some() && look(app, 1) == color_before,
        );
        self.wait();
        self.next();
    }

    /// Step 5: the color pixels are the same after the W/L attempt; the gray pane matches the new
    /// window.
    fn color_after_isolation(&mut self, app: &mut App) {
        let Some(shot) = capture(app) else {
            self.check("captured again", false);
            return self.finish(app);
        };
        let (n, worst, _) = compare(app, &shot, 1, CARD_SIZE, card_rgb);
        self.check(
            format!(
                "color pixels exact after the W/L attempt: {n} pixels, largest difference {worst}"
            ),
            n > 2000 && worst == 0,
        );
        let window = app.panes[0].look.window_level;
        let (compared, wrong) = window.map_or((0, 1), |w| Self::parity(app, &shot, 0, 0, 64, w));
        self.check(
            format!("the gray pane matches the new window: {compared} pixels, {wrong} different"),
            compared > 2000 && wrong == 0,
        );
        let tool_before = app.tool;
        // Measurement: length on a color card is in pixel units; there are no ROI statistics on a
        // color frame.
        app.activate(1);
        tool(app, Kind::Length);
        draw(app, 1, (4.0, 46.0), (60.0, 46.0));
        tool(app, Kind::Rectangle);
        draw(app, 1, (33.0, 28.0), (47.0, 36.0));
        app.tool = tool_before;
        let label = app
            .measurements_in(1)
            .iter()
            .find(|m| m.kind == Kind::Length)
            .zip(app.calibration_in(1))
            .and_then(|(m, c)| m.label(c));
        self.check(
            format!("length in pixel units on a color card: {label:?}"),
            label.as_deref().is_some_and(|l| l.contains("px")),
        );
        self.next();
    }

    /// Step 7: gray → RGB → YBR → gray in a single pane, and a fast switch.
    fn color_sequence(&mut self, app: &mut App) {
        let Some(shot) = capture(app) else {
            self.check("the switch screen was captured", false);
            return self.finish(app);
        };
        let centers: Vec<_> = block_centers().map(|p| sample(app, &shot, 0, p)).collect();
        let gray = centers
            .iter()
            .all(|c| c.is_some_and(|c| c[0] == c[1] && c[1] == c[2]));
        let card = |f: fn(usize, usize) -> [u8; 3]| {
            block_centers().zip(&centers).all(|(p, c)| {
                c.is_some_and(|c| c.iter().zip(f(p.0, p.1)).all(|(a, b)| a.abs_diff(b) <= 1))
            })
        };
        match self.case {
            0 => {
                self.check(
                    format!("switch 1: gray: {:?}", shown_color(app, 0)),
                    shown_color(app, 0) == Some(None) && gray,
                );
                put(app, &[(0, cs::RGB, 0)]);
            }
            1 => {
                self.check(
                    format!(
                        "switch 2: block centers of the RGB card: {:?} {centers:?}",
                        shown_color(app, 0)
                    ),
                    shown_color(app, 0) == Some(Some("RGB")) && card(card_rgb),
                );
                self.shot(app, "01_renk_karti");
                put(app, &[(0, cs::YBR, 0)]);
            }
            2 => {
                self.check(
                    format!(
                        "switch 3: block centers of the YBR card: {:?}",
                        shown_color(app, 0)
                    ),
                    shown_color(app, 0) == Some(Some("YBR_FULL planar")) && card(ybr_card),
                );
                put(app, &[(0, cs::GRAY, 0)]);
            }
            3 => {
                self.check(
                    "switch 4: gray again, no color left",
                    shown_color(app, 0) == Some(None) && gray,
                );
                // Fast switch: RGB → 422 → planar RGB → gray without waiting.
                self.before = Some(counters(app));
                for series in [cs::RGB, cs::YBR422, cs::RGB_PLANAR, cs::GRAY] {
                    put(app, &[(0, series, 0)]);
                }
            }
            _ => {
                let shown = app.panes[0]
                    .shown
                    .as_ref()
                    .map(|s| (s.request.series, s.color));
                self.check(
                    format!(
                        "after the fast switch the last requested (gray) is visible, with no old \
                         color frame: {shown:?}"
                    ),
                    shown == Some((cs::GRAY, None)) && gray,
                );
                self.case = 0;
                return self.next();
            }
        }
        self.case += 1;
        self.wait();
    }

    /// Release measurement: a 512² RGB clip, 30 fps target.
    fn color_bench_step(&mut self, app: &mut App) {
        match self.step {
            0 => self.open(app, fixture::color_bench(BENCH_SIDE, BENCH_FRAMES)),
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
                let frame = (BENCH_SIDE * BENCH_SIDE * 3) as u64;
                self.number(
                    "dosya_piksel_bayt",
                    (frame * u64::from(BENCH_FRAMES)) as f64,
                );
                self.number("kare_ham_bayt", frame as f64);
                self.number("ilk_kare_okunan_bayt", (app.bytes_read - self.mark) as f64);
                self.number("ilk_kare_fiziksel_cozme", (b.decodes - a.decodes) as f64);
                self.check(
                    "first frame: only the target frame was read (read < 2 frames)",
                    app.bytes_read - self.mark < 2 * frame,
                );
                app.act(Act::CineSpeed(30));
                app.cine.stats = Default::default();
                app.accept_log = Some(Vec::new());
                self.mark = app.presents();
                self.play_peak = app.reserved();
                space(app);
                self.since = Instant::now();
                self.next();
            }
            3 if self.since.elapsed() < Duration::from_millis(BENCH_RUN_MS) => {
                self.play_peak = self.play_peak.max(app.reserved());
            }
            3 => {
                let stats = app.cine.stats.clone();
                let actual = app.cine.actual_fps(Instant::now());
                space(app);
                let log = app.accept_log.take().unwrap_or_default();
                let pane = app.panes[0].id;
                let mine: Vec<_> = log.iter().filter(|a| a.pane == pane).collect();
                let unique: std::collections::BTreeSet<_> = mine.iter().map(|a| a.slice).collect();
                let count = BENCH_FRAMES as usize;
                let skips = mine
                    .iter()
                    .filter(|a| a.previous.is_some_and(|p| (p + 1) % count != a.slice))
                    .count();
                self.number(
                    format!("hedef30_sunulan_sine_karesi_{BENCH_RUN_MS}ms"),
                    stats.presented as f64,
                );
                self.number("hedef30_benzersiz_kare", unique.len() as f64);
                self.number("hedef30_atlama", skips as f64);
                self.number(
                    "hedef30_ortalama_kare_sn",
                    stats.presented as f64 * 1000.0 / BENCH_RUN_MS as f64,
                );
                self.number("hedef30_son_saniye_kare_sn", actual.unwrap_or(0.0));
                self.number(
                    "hedef30_present_cagrisi",
                    (app.presents() - self.mark) as f64,
                );
                self.number("hedef30_bekleyen_tepe", f64::from(stats.max_waiting));
                self.number("hedef30_oynatma_tepe_rezerve_bayt", self.play_peak as f64);
                self.number("motor_kuyruk_tepe", app.peak_queue_depth as f64);
                self.number("oturum_tepe_rezerve_bayt", app.peak_reserved as f64);
                self.check(
                    format!("30 fps: no skips ({skips}), at most one pending"),
                    skips == 0 && stats.max_waiting == 1 && stats.presented > 0,
                );
                self.pause_for(300);
                self.next();
            }
            4 => {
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
