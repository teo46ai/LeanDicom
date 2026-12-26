//! `--smoke`: a short automatic test in a real window. The input events are SYNTHETIC (application
//! commands are called); it does not count as a real mouse / keyboard test. Reading the
//! intermediate target is not a screen capture.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use winit::dpi::LogicalSize;
use winit::event_loop::ControlFlow;

use crate::app::{App, Shown};
use crate::input::Tool;
use crate::view::Rect;

const STEP_LIMIT: Duration = Duration::from_secs(60);
const BURST: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Start,
    Settle,
    Race(u8),
    Parity(u8),
    ParityWait(u8),
    Slice(usize),
    SliceWait(usize),
    Burst(u32),
    BurstWait,
    Large,
    LargeWait,
    Back,
    Size(usize),
    SizeWait(usize),
    Minimized,
    Restored,
    Closed,
    Reopened,
    Lost,
    Done,
}

pub struct Smoke {
    step: Step,
    since: Instant,
    /// Starting counter of the race step.
    mark: u64,
    last_present: (Option<u64>, f64),
    decode_ms: Vec<f64>,
    render_ms: Vec<f64>,
    slice_ms: Vec<f64>,
    requested_at: f64,
    burst_start: (u64, u64, u64, u64),
    burst: String,
    parity: Vec<String>,
    sizes: Vec<String>,
    checks: Vec<(String, bool)>,
}

fn percentile(values: &[f64], p: f64) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        return 0.0;
    }
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn stats(values: &[f64]) -> String {
    format!(
        "{{\"n\": {}, \"p50_ms\": {:.3}, \"p95_ms\": {:.3}}}",
        values.len(),
        percentile(values, 0.5),
        percentile(values, 0.95)
    )
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 32 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A small PNG writer with uncompressed (stored) deflate.
pub(crate) fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in bytes {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let c = crc(&out[start..]);
        out.extend_from_slice(&c.to_be_bytes());
    }
    let mut raw = Vec::new();
    for row in rgba.chunks_exact(width as usize * 4).take(height as usize) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let blocks = raw.chunks(65535).count();
    for (i, block) in raw.chunks(65535).enumerate() {
        z.push(u8::from(i + 1 == blocks));
        let n = block.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

const SIZES: [(&str, f64, f64); 3] = [
    ("1920x1080", 1920.0, 1080.0),
    ("1366x768", 1366.0, 768.0),
    ("dar-640x420", 640.0, 420.0),
];

/// The visible image pixels without text: `(compared, different)`. The scale must be 1:1. The
/// center of the screen pixel is carried to the canvas (including rotation / flip); with the
/// identity orientation this is the old set.
fn count(
    app: &App,
    shown: &Shown,
    reference: &[u8],
    quad: &crate::gpu::ImageQuad,
    w: u32,
    rgba: &[u8],
) -> (u64, u64) {
    let (mut compared, mut mismatched) = (0u64, 0u64);
    let (v, b) = (quad.clip, quad.bounds());
    let size = (f64::from(shown.columns), f64::from(shown.rows));
    for y in b.y.round() as i64..(b.y + b.h).round() as i64 {
        for x in b.x.round() as i64..(b.x + b.w).round() as i64 {
            let at = (x as f64, y as f64);
            if x < 0 || y < 0 || !v.contains(at) || app.overlays.iter().any(|o| o.contains(at)) {
                continue;
            }
            let Some(c) = quad.to_canvas((at.0 + 0.5, at.1 + 0.5), size) else {
                continue;
            };
            let (ix, iy) = (c.0.floor(), c.1.floor());
            if ix < 0.0 || iy < 0.0 || ix >= size.0 || iy >= size.1 {
                continue;
            }
            let (ix, iy) = (ix as u32, iy as u32);
            let o = (at.1 as usize * w as usize + at.0 as usize) * 4;
            let want = reference[(iy * shown.columns + ix) as usize];
            compared += 1;
            if rgba[o..o + 3] != [want, want, want] {
                mismatched += 1;
            }
        }
    }
    (compared, mismatched)
}

/// Sets the image to 1:1 and compares the intermediate target with the CPU reference (it waits; not
/// called during a measurement).
pub fn parity(app: &mut App) -> Option<(u64, u64)> {
    let shape = app.image_shape()?;
    app.pane_mut().look.view = crate::view::native(app.pane().viewport, shape);
    let mut paint = app.build_ui()?;
    let quad = app.quad()?;
    let quads = app.quads();
    let (w, _, rgba) = app.presenter.as_mut()?.capture(&mut paint, &quads).ok()?;
    let shown = app.pane().shown.clone()?;
    let reference = shown.reference.clone()?;
    Some(count(app, &shown, &reference, &quad, w, &rgba))
}

/// The save group closes the row of tools: "Save as PNG", then "Export DICOM" at its right, and
/// no tool of the same row to the right of them. The button of the overflow menu is not a tool:
/// it holds the tools that did not fit and stays at the end of the row, after the save group.
fn save_group_last(hits: &[(&'static str, egui::Rect)]) -> bool {
    let find = |n: &str| hits.iter().find(|h| h.0 == n).map(|h| h.1);
    let (Some(p), Some(d)) = (find("Save as PNG"), find("Export DICOM")) else {
        return false;
    };
    let band = |r: egui::Rect| (r.center().y - d.center().y).abs() < 2.0;
    let more = find(crate::ui::MORE_TEXT);
    p.right() <= d.left() + 0.5
        && more.is_none_or(|m| !band(m) || d.right() <= m.left() + 0.5)
        && hits
            .iter()
            .filter(|h| {
                band(h.1)
                    && h.0 != "Save as PNG"
                    && h.0 != "Export DICOM"
                    && h.0 != crate::ui::MORE_TEXT
            })
            .all(|h| h.1.right() <= p.left() + 0.5)
}

impl Smoke {
    pub fn new() -> Self {
        Self {
            step: Step::Start,
            since: Instant::now(),
            mark: 0,
            last_present: (None, 0.0),
            decode_ms: Vec::new(),
            render_ms: Vec::new(),
            slice_ms: Vec::new(),
            requested_at: 0.0,
            burst_start: (0, 0, 0, 0),
            burst: "null".into(),
            parity: Vec::new(),
            sizes: Vec::new(),
            checks: Vec::new(),
        }
    }

    pub fn presented(&mut self, seq: Option<u64>, now: f64) {
        self.last_present = (seq, now);
    }

    pub fn timing(&mut self, decode: Duration, render: Duration) {
        self.decode_ms.push(decode.as_secs_f64() * 1000.0);
        self.render_ms.push(render.as_secs_f64() * 1000.0);
    }

    /// The save group is at the end of the tools (PNG on the left, DICOM on the right): directly to
    /// the right of the last tool group, with the normal group gap, and not pushed to the right
    /// edge in a wide window. If the "3D / MIP / MinIP" name is visible, it fits the measured text
    /// width. The labels are the real rectangles in `App::hits`.
    fn toolbar_layout(&mut self, app: &App, size: &str) {
        let find = |n: &str| app.hits.iter().find(|h| h.0 == n).map(|h| h.1);
        let png = find("Save as PNG");
        self.check(
            &format!("{size}: the save group is at the end of the tools, PNG then DICOM"),
            save_group_last(&app.hits),
        );
        // Its distance to the nearest item on its left equals the gap to the left of the MPR group.
        let gap = |of: egui::Rect| {
            app.hits
                .iter()
                .filter(|h| (h.1.center().y - of.center().y).abs() < 2.0)
                .map(|h| of.left() - h.1.right())
                .filter(|g| *g > -0.5)
                .fold(f32::INFINITY, f32::min)
        };
        if let (Some(p), Some(m)) = (png, find("MPR — Multiplanar Reconstruction")) {
            self.check(
                &format!("{size}: the gap of the save group equals that of the other groups"),
                (gap(p) - gap(m)).abs() < 0.6,
            );
        }
        if let Some(r) = find(crate::ui::MIP_TEXT) {
            let text = app.ctx.fonts_mut(|f| {
                f.layout_no_wrap(
                    crate::ui::MIP_TEXT.to_string(),
                    egui::FontId::proportional(crate::theme::M.font_base),
                    egui::Color32::WHITE,
                )
                .size()
                .x
            });
            let full = text + crate::theme::M.icon;
            // Icon only (a narrow window or a large interface scale): then the name must have had
            // no room. The free width at the right end of the bar, up to the same margin as at the
            // left end, is smaller than what the name would add.
            let bar = |h: &&(&str, egui::Rect)| (h.1.center().y - r.center().y).abs() < 2.0;
            let left = app.hits.iter().filter(bar).map(|h| h.1.left());
            let right = app.hits.iter().filter(bar).map(|h| h.1.right());
            let left = left.fold(f32::INFINITY, f32::min);
            let right = right.fold(0.0, f32::max);
            let free = app.ctx.content_rect().width() - left - right;
            self.check(
                &format!("{size}: the \"3D / MIP / MinIP\" name fits the button"),
                r.width() >= full
                    || (r.width() <= crate::theme::M.button + 0.5 && free < full - r.width()),
            );
        }
    }

    fn check(&mut self, name: &str, ok: bool) {
        self.checks.push((name.into(), ok));
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.since = Instant::now();
    }

    /// Was the last request given to the screen.
    fn settled(&self, app: &App) -> bool {
        match (&app.pane().wanted, &app.pane().shown) {
            (Some(w), Some(s)) => s.request.seq == w.seq && self.last_present.0 == Some(w.seq),
            _ => false,
        }
    }

    fn capture(&mut self, app: &mut App, name: &str) -> Option<(u32, u32, Vec<u8>)> {
        let mut paint = app.build_ui()?;
        let quads = app.quads();
        let p = app.presenter.as_mut()?;
        match p.capture(&mut paint, &quads) {
            Ok((w, h, rgba)) => {
                if let Some(dir) = &app.options.capture {
                    let path = dir.join(format!("{name}.png"));
                    if std::fs::create_dir_all(dir).is_err()
                        || std::fs::write(&path, png(w, h, &rgba)).is_err()
                    {
                        self.check("the capture was written", false);
                    }
                }
                Some((w, h, rgba))
            }
            Err(e) => {
                app.fail(format!("capture: {e}"));
                None
            }
        }
    }

    /// Compares the image pixels without text at 1:1 scale with the CPU reference.
    fn compare(&mut self, app: &mut App, name: &str) {
        let Some((w, _, rgba)) = self.capture(app, name) else {
            self.check(name, false);
            return;
        };
        let (Some(quad), Some(shown)) = (app.quad(), app.pane().shown.clone()) else {
            self.check(name, false);
            return;
        };
        let Some(reference) = shown.reference.clone() else {
            self.check(name, false);
            return;
        };
        let (r, v): (Rect, Rect) = (quad.bounds(), quad.clip);
        let exact = quad.rect.w == f64::from(shown.columns) && quad.rect.h == f64::from(shown.rows);
        let (compared, mismatched) = count(app, &shown, &reference, &quad, w, &rgba);
        // The image area outside the image must stay black.
        let beside = (v.x + 3.0, v.y + v.h * 0.25);
        if beside.0 < r.x {
            let o = (beside.1 as usize * w as usize + beside.0 as usize) * 4;
            self.check("black outside the image", rgba[o..o + 3] == [0, 0, 0]);
        }
        self.parity.push(format!(
            "{{\"case\": {}, \"one_to_one\": {exact}, \"compared\": {compared}, \"mismatched\": {mismatched}, \"gpu_pixels\": {}}}",
            quote(name),
            shown.gpu_pixels
        ));
        self.check(name, exact && compared > 10_000 && mismatched == 0);
    }

    /// Races with delayed results. Results are held and released in a known order; waiting depends
    /// on conditions.
    fn race(&mut self, app: &mut App, n: u8) {
        const MANUAL: (f64, f64) = (300.0, 900.0);
        let dicom = (40.0, 400.0);
        let shown = |app: &App| {
            app.pane()
                .shown
                .as_ref()
                .map(|s| (s.request.series, s.window))
        };
        match n {
            // A (manual window) → B → A: the old A result must not be published in the reset view.
            0 if self.settled(app) => {
                app.hold_results();
                app.pane_mut().look.window_level = Some(MANUAL);
                app.request(false);
                self.go(Step::Race(1));
            }
            1 if app.held() == 1 => {
                app.select_series(1);
                app.select_series(0);
                self.go(Step::Race(2));
            }
            // The old result and at least one new result are held.
            2 if app.held() >= 2 => {
                app.release_held();
                self.check(
                    "A-B-A: the frame with the old window is not published",
                    shown(app).is_none_or(|s| s.1 != MANUAL),
                );
                app.stop_holding();
                self.go(Step::Race(30));
            }
            // Original behavior: returning to a series brings back that series' setting; the race
            // tests continue from scratch with R.
            30 if self.settled(app) => {
                self.check(
                    "A-B-A: the series' own window comes back",
                    shown(app) == Some((0, MANUAL)),
                );
                app.act(crate::app::Act::Reset);
                self.go(Step::Race(3));
            }
            // A W/L result cancelled with Esc must not make the window jump back.
            3 if self.settled(app) => {
                app.hold_results();
                app.start_window_drag();
                self.go(Step::Race(4));
            }
            4 if app.held() == 1 => {
                app.escape(false);
                let preset = app.pane().look.preset;
                app.release_held();
                self.check(
                    "the cancelled window is not visible after Esc",
                    shown(app) == Some((0, dicom)),
                );
                self.check(
                    "Esc also restores the preset box",
                    preset == crate::presets::PresetRef::Builtin(0),
                );
                app.stop_holding();
                self.go(Step::Race(5));
            }
            // A close request (X) ends the drag; the window does not change under the dialog.
            5 if self.settled(app) => {
                app.start_window_drag();
                app.ask_close_app();
                let before = app.pane().look.window_level;
                app.move_drag(120.0);
                self.check(
                    "the drag stops at the close confirmation",
                    app.pane().look.window_level == before,
                );
                app.act(crate::app::Act::Confirm(false));
                app.act(crate::app::Act::Reset);
                self.go(Step::Race(6));
            }
            // A slice change while a W/L request is pending: the result of the old slice is
            // rejected.
            6 if self.settled(app) => {
                app.hold_results();
                app.pane_mut().look.window_level = Some(MANUAL);
                app.request(false);
                self.go(Step::Race(7));
            }
            7 if app.held() == 1 => {
                app.set_slice(1);
                app.release_held();
                self.check(
                    "the result of the old slice is not published",
                    app.pane().shown.as_ref().is_none_or(|s| s.window != MANUAL),
                );
                app.stop_holding();
                self.go(Step::Race(8));
            }
            // Close / reopen: the same series and slice number is not the same identity.
            8 if self.settled(app) => {
                app.hold_results();
                app.pane_mut().look.window_level = Some(MANUAL);
                app.request(false);
                self.go(Step::Race(9));
            }
            9 if app.held() == 1 => {
                app.close_study();
                app.release_held();
                self.check(
                    "a frame of the closed study is not published",
                    app.pane().shown.is_none(),
                );
                app.stop_holding();
                app.open_demo();
                self.go(Step::Race(10));
            }
            // A late error of an invalid request does not touch the current image.
            10 if app.study.is_some() && self.settled(app) => {
                if let Some(mut old) = app.pane().wanted {
                    old.series = 1;
                    old.seq = 0;
                    app.inject_error(old);
                }
                self.check(
                    "a late error does not clear the current image",
                    app.pane().shown.is_some() && app.failures.is_empty(),
                );
                app.failures.clear();
                self.go(Step::Race(11));
            }
            11 => {
                if self.settled(app) {
                    app.act(crate::app::Act::Reset);
                    self.go(Step::Race(12));
                } else if app.pane().shown.is_none() {
                    // With the old behavior an error clears the image; the test must go on.
                    app.request(false);
                }
            }
            12 if self.settled(app) => {
                if let Some(p) = &mut app.presenter {
                    p.inject_timeouts = 1;
                }
                self.mark = app.presents();
                app.redraw();
                self.go(Step::Race(13));
            }
            13 if app.presents() > self.mark => {
                self.check("presentation without input after a timeout", true);
                self.go(Step::Race(14));
            }
            13 if self.since.elapsed() > Duration::from_millis(1500) => {
                self.check("presentation without input after a timeout", false);
                self.go(Step::Race(14));
            }
            // A command born during an interface pass: text and pixels must belong to the same
            // state.
            14 if self.settled(app) => {
                self.mark = u64::from(app.torn);
                app.ui_act = Some(crate::app::Act::Series(1));
                app.redraw();
                self.go(Step::Race(15));
            }
            15 if app.pane().series == 1 && self.settled(app) => {
                self.check(
                    "no frame with old text is presented on a series change",
                    u64::from(app.torn) == self.mark,
                );
                app.act(crate::app::Act::Series(0));
                self.go(Step::Race(16));
            }
            // Persistent timeout: bounded retries, a visible state, then recovery.
            16 if self.settled(app) => {
                if let Some(p) = &mut app.presenter {
                    p.inject_timeouts = 1000;
                }
                self.mark = app.presents();
                app.redraw();
                self.go(Step::Race(17));
            }
            // The delays add up to about 2 s; after 3 s the retries must have stopped.
            17 if self.since.elapsed() > Duration::from_secs(3) => {
                let left = app.presenter.as_ref().map_or(0, |p| p.inject_timeouts);
                self.check(
                    "retries are bounded under a persistent timeout",
                    1000 - left <= 12,
                );
                self.check("a persistent timeout is visible", app.stalled);
                if let Some(p) = &mut app.presenter {
                    p.inject_timeouts = 0;
                }
                app.backoff.reset();
                app.redraw();
                self.go(Step::Race(18));
            }
            18 if app.presents() > self.mark && !app.stalled => {
                self.check("recovers after the timeout", true);
                if let Some(w) = &app.window {
                    w.set_minimized(true);
                }
                self.go(Step::Race(19));
            }
            19 if self.since.elapsed() > Duration::from_millis(500) => {
                self.mark = app.presents();
                self.go(Step::Race(20));
            }
            20 if self.since.elapsed() > Duration::from_millis(700) => {
                self.check(
                    "no presentation loop in a hidden window",
                    app.presents() == self.mark,
                );
                if let Some(w) = &app.window {
                    w.set_minimized(false);
                }
                self.go(Step::Race(21));
            }
            21 if app.presents() > self.mark => {
                self.check("drawn without input when visible again", true);
                self.go(Step::Race(22));
            }
            22 if self.settled(app) => self.go(Step::Parity(0)),
            _ => {}
        }
    }

    /// Requests a new frame with a reference; when it is ready, compares at 1:1 and finishes.
    fn compare_native(&mut self, app: &mut App, name: &str) {
        if app
            .pane()
            .shown
            .as_ref()
            .is_some_and(|s| s.reference.is_some())
        {
            self.compare(app, name);
            self.finish(app);
            return;
        }
        if let Some(shape) = app.image_shape() {
            app.pane_mut().look.view = crate::view::native(app.pane().viewport, shape);
        }
        if app.pane().wanted.is_some_and(|w| !w.reference) {
            app.request(true);
        }
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        if self.since.elapsed() > STEP_LIMIT
            || (!app.failures.is_empty() && self.step != Step::Done)
        {
            let state = app.diagnose();
            self.check(
                &format!("the step did not complete: {:?} · {state}", self.step),
                false,
            );
            self.finish(app);
            return ControlFlow::Poll;
        }
        match self.step {
            Step::Start => {
                if app.pane().shown.is_some() && app.times.first_image.is_some() {
                    self.check(
                        "first series, first slice",
                        app.pane().series == 0 && app.pane().slice == 0,
                    );
                    let ok = app.click("Window/Level (W/L)") && app.tool == Tool::Window;
                    self.check("click: window tool", ok);
                    let ok = app.click("Scroll Slices") && app.tool == Tool::Scroll;
                    self.check("click: scroll tool", ok);
                    let ok = app.click("seri-2") && app.pane().series == 1;
                    self.check("click: second series", ok);
                    let ok = app.click("seri-1") && app.pane().series == 0;
                    self.check("click: first series", ok);
                    self.go(Step::Settle);
                }
            }
            Step::Settle => {
                if self.settled(app) {
                    // The save buttons on the right go to the real command (the dialog opens,
                    // Cancel closes it).
                    for (name, kind) in [
                        ("Save as PNG", crate::app::ExportKind::Png),
                        ("Export DICOM", crate::app::ExportKind::Dicom),
                    ] {
                        let ok = app.click(name)
                            && app.export_form.as_ref().is_some_and(|f| f.kind == kind);
                        app.act(crate::app::Act::Confirm(false));
                        // The layer of a modal that is closing stays in egui's hit test for one
                        // more frame.
                        app.draw();
                        self.check(
                            &format!("click: opens the {name} dialog"),
                            ok && app.export_form.is_none(),
                        );
                    }

                    for (name, ok) in app.interaction_checks() {
                        self.check(name, ok);
                    }
                    self.go(Step::Race(0));
                }
            }
            Step::Race(n) => self.race(app, n),
            Step::Parity(case) => {
                // 3 is 90° to the right (nearest), 4 is a horizontal flip + 90° to the left
                // (smooth).
                app.smooth = case != 0 && case != 3;
                app.pane_mut().look.invert = case == 2;
                app.pane_mut().look.turn = match case {
                    3 => crate::view::Turn::default().rotate_right(),
                    4 => crate::view::Turn::default()
                        .mirror_horizontal()
                        .rotate_left(),
                    _ => crate::view::Turn::default(),
                };
                app.pane_mut().look.window_level = Some((40.0, 400.0));
                if let Some(shape) = app.image_shape() {
                    app.pane_mut().look.view = crate::view::native(app.pane().viewport, shape);
                }
                app.request(true);
                app.redraw();
                self.go(Step::ParityWait(case));
            }
            Step::ParityWait(case) => {
                if self.settled(app)
                    && app
                        .pane()
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.reference.is_some())
                {
                    let name = [
                        "gri-1e1-en-yakin",
                        "gri-1e1-yumusak",
                        "gri-1e1-tersli",
                        "gri-1e1-saga-90",
                        "gri-1e1-ayna-sola-90",
                    ][case as usize];
                    self.compare(app, name);
                    if case < 4 {
                        self.go(Step::Parity(case + 1));
                    } else {
                        app.smooth = true;
                        app.act(crate::app::Act::Reset);
                        self.go(Step::Slice(1));
                    }
                }
            }
            Step::Slice(i) => {
                if self.settled(app) {
                    self.requested_at = app.ms();
                    app.set_slice(i as i64);
                    self.go(Step::SliceWait(i));
                }
            }
            Step::SliceWait(i) => {
                if self.settled(app) {
                    self.slice_ms.push(self.last_present.1 - self.requested_at);
                    let ok = app
                        .pane()
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.request.slice == i);
                    if !ok {
                        self.check("slice identity", false);
                    }
                    if i < 20 {
                        self.go(Step::Slice(i + 1));
                    } else {
                        self.check("20 slices", true);
                        let c = app
                            .presenter
                            .as_ref()
                            .map(|p| p.counters)
                            .unwrap_or_default();
                        self.burst_start = (
                            app.physical_decodes,
                            c.presents,
                            c.cpu_uploads + c.gpu_frames,
                            app.accepted,
                        );
                        self.requested_at = app.ms();
                        self.go(Step::Burst(0));
                    }
                }
            }
            Step::Burst(i) => {
                app.pane_mut().look.window_level =
                    Some((40.0 + f64::from(i), 400.0 + 2.0 * f64::from(i)));
                app.request(i + 1 == BURST);
                if i + 1 < BURST {
                    self.step = Step::Burst(i + 1);
                    // Continuous input: a short pause between events.
                    return ControlFlow::wait_duration(Duration::from_millis(2));
                }
                self.go(Step::BurstWait);
            }
            Step::BurstWait => {
                if self.settled(app)
                    && app
                        .pane()
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.reference.is_some())
                {
                    let c = app
                        .presenter
                        .as_ref()
                        .map(|p| p.counters)
                        .unwrap_or_default();
                    let (d0, p0, u0, a0) = self.burst_start;
                    let want = (
                        40.0 + f64::from(BURST - 1),
                        400.0 + 2.0 * f64::from(BURST - 1),
                    );
                    let final_ok = app.pane().shown.as_ref().is_some_and(|s| s.window == want);
                    let decodes = app.physical_decodes - d0;
                    self.burst = format!(
                        "{{\"requests\": {BURST}, \"physical_decodes\": {decodes}, \"images_published\": {}, \"uploads_or_gpu_frames\": {}, \"present_calls\": {}, \"total_ms\": {:.1}, \"final_window_ok\": {final_ok}}}",
                        app.accepted - a0,
                        c.cpu_uploads + c.gpu_frames - u0,
                        c.presents - p0,
                        self.last_present.1 - self.requested_at
                    );
                    self.check("100 W/L: no extra decode", decodes == 0);
                    self.check("100 W/L: the last window is correct", final_ok);
                    // The pixels of the last frame are checked at 1:1 too.
                    if let Some(shape) = app.image_shape() {
                        app.pane_mut().look.view = crate::view::native(app.pane().viewport, shape);
                    }
                    self.compare(app, "wl-100-son-kare");
                    app.act(crate::app::Act::Reset);
                    self.go(Step::Large);
                }
            }
            Step::Large => {
                if self.settled(app) {
                    app.select_series(1);
                    self.check(
                        "the old image is cleared when the series changes",
                        app.pane().shown.is_none(),
                    );
                    self.go(Step::LargeWait);
                }
            }
            Step::LargeWait => {
                if self.settled(app) {
                    let ok = app
                        .pane()
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.request.series == 1 && s.columns == 2048);
                    self.check("2048 frame", ok);
                    self.go(Step::Back);
                }
            }
            Step::Back => {
                app.select_series(0);
                self.go(Step::Size(0));
            }
            Step::Size(i) => {
                if let Some(w) = app.window.clone() {
                    let (_, width, height) = SIZES[i];
                    let _ = w.request_inner_size(LogicalSize::new(width, height));
                }
                app.redraw();
                self.go(Step::SizeWait(i));
            }
            Step::SizeWait(i) => {
                if self.since.elapsed() > Duration::from_millis(600) && self.settled(app) {
                    let (name, _, _) = SIZES[i];
                    self.toolbar_layout(app, name);
                    if let Some((w, h, _)) = self.capture(app, &format!("ara-hedef-{name}")) {
                        let scale = app.window.as_ref().map_or(1.0, |x| x.scale_factor());
                        self.sizes.push(format!(
                            "{{\"requested\": {}, \"physical\": [{w}, {h}], \"scale\": {scale}, \"image_area\": [{}, {}]}}",
                            quote(name),
                            app.pane().viewport.w,
                            app.pane().viewport.h
                        ));
                    }
                    if i + 1 == SIZES.len() {
                        let opened = app.click("···") && app.menu_open();
                        self.check("click: the overflow menu opens", opened);
                        self.capture(app, "ara-hedef-dar-tasma-menusu");
                        let closed = app.click("···") && !app.menu_open();
                        self.check("the overflow menu closes", closed);
                    }
                    if i + 1 < SIZES.len() {
                        self.go(Step::Size(i + 1));
                    } else {
                        if let Some(w) = &app.window {
                            w.set_minimized(true);
                        }
                        self.go(Step::Minimized);
                    }
                }
            }
            Step::Minimized => {
                if self.since.elapsed() > Duration::from_millis(700) {
                    if let Some(w) = &app.window {
                        w.set_minimized(false);
                    }
                    self.go(Step::Restored);
                }
            }
            Step::Restored => {
                if self.since.elapsed() > Duration::from_millis(700) {
                    let before = self.last_present.1;
                    app.set_slice(3);
                    app.redraw();
                    if self.settled(app) && before > 0.0 {
                        self.check("presentation after returning from minimized", true);
                        app.close_study();
                        app.redraw();
                        self.go(Step::Closed);
                    }
                }
            }
            Step::Closed => {
                if self.since.elapsed() > Duration::from_millis(500) {
                    self.check("no image after closing", app.pane().shown.is_none());
                    self.capture(app, "ara-hedef-bos-ekran");
                    app.open_demo();
                    self.go(Step::Reopened);
                }
            }
            Step::Reopened => {
                if app.study.is_some() && self.settled(app) {
                    self.check(
                        "the demo was opened again",
                        app.pane().series == 0 && app.pane().slice == 0,
                    );
                    app.destroy_device();
                    self.go(Step::Lost);
                }
            }
            Step::Lost => {
                if app.recoveries() == 1 && app.presenter.is_some() && self.settled(app) {
                    self.check("presentation again after device loss", true);
                    self.compare_native(app, "aygit-kaybi-sonrasi");
                }
            }
            Step::Done => return ControlFlow::Wait,
        }
        // Polling: so that the test advances if no events arrive.
        ControlFlow::wait_duration(Duration::from_millis(5))
    }

    fn finish(&mut self, app: &mut App) {
        self.step = Step::Done;
        app.exit = true;
        app.redraw();
    }

    /// Called AFTER closing: it is also recorded that the resources returned to the start.
    pub fn report(
        &mut self,
        app: &App,
        adapter: &str,
        counters: &str,
        leaked: u64,
    ) -> (String, bool) {
        self.check("zero reservations at close", leaked == 0);
        let pass =
            self.checks.iter().all(|c| c.1) && app.failures.is_empty() && self.step == Step::Done;
        let mut s = String::from("{\n");
        let t = app.times;
        let ms = |v: Option<f64>| v.map_or_else(|| "null".into(), |v| format!("{v:.1}"));
        let _ = writeln!(s, "  \"pass\": {pass},");
        let _ = writeln!(s, "  \"adapter\": {adapter},");
        let _ = writeln!(
            s,
            "  \"failed_candidates\": [{}],",
            app.adapter_attempts
                .iter()
                .map(|a| quote(a))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let _ = writeln!(
            s,
            "  \"startup_ms\": {{\"window\": {}, \"first_present_call\": {}, \"study_ready\": {}, \"gpu_ready\": {}, \"first_image_present_call\": {}}},",
            ms(t.window),
            ms(t.first_present),
            ms(t.study_ready),
            ms(t.gpu_ready),
            ms(t.first_image)
        );
        let _ = writeln!(s, "  \"decode\": {},", stats(&self.decode_ms));
        let _ = writeln!(s, "  \"window_render\": {},", stats(&self.render_ms));
        let _ = writeln!(
            s,
            "  \"new_slice_to_present_call\": {},",
            stats(&self.slice_ms)
        );
        let _ = writeln!(s, "  \"wl_burst\": {},", self.burst);
        let _ = writeln!(s, "  \"parity_offscreen\": [{}],", self.parity.join(", "));
        let _ = writeln!(s, "  \"sizes\": [{}],", self.sizes.join(", "));
        let _ = writeln!(s, "  \"counters\": {counters},");
        let _ = writeln!(
            s,
            "  \"published\": {}, \"rejected_stale\": {}, \"peak_reserved_bytes\": {}, \"leaked_bytes\": {leaked},",
            app.accepted, app.rejected, app.peak_reserved
        );
        let _ = writeln!(
            s,
            "  \"checks\": [{}],",
            self.checks
                .iter()
                .map(|(n, ok)| format!("[{}, {ok}]", quote(n)))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let _ = writeln!(
            s,
            "  \"failures\": [{}]\n}}",
            app.failures
                .iter()
                .map(|a| quote(a))
                .collect::<Vec<_>>()
                .join(", ")
        );
        (s, pass)
    }
}

#[cfg(test)]
mod tests {
    use super::save_group_last;
    use egui::{Rect, pos2};

    fn at(x0: f32, x1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, 3.5), pos2(x1, 39.5))
    }

    /// The row measured in the 640×420 window: the overflow button follows the save group. The
    /// check accepts that row and still refuses a tool at the right of the group, the two buttons
    /// in the wrong order, and an overflow button between the tools and the group.
    #[test]
    fn the_save_group_closes_the_tools_and_the_overflow_button_follows_it() {
        let more = Rect::from_min_max(pos2(600.0, 9.5), pos2(624.5, 33.5));
        let row = vec![
            ("Invert Grayscale", at(456.0, 488.0)),
            ("MPR — Multiplanar Reconstruction", at(492.0, 524.0)),
            ("Save as PNG", at(528.0, 560.0)),
            ("Export DICOM", at(560.0, 592.0)),
            (crate::ui::MORE_TEXT, more),
        ];
        assert!(save_group_last(&row));
        assert!(
            save_group_last(&row[..4]),
            "a wide window has no overflow button"
        );

        let mut tool_after = row.clone();
        tool_after[0].1 = at(596.0, 628.0);
        assert!(
            !save_group_last(&tool_after),
            "a tool at the right of the group"
        );

        let mut swapped = row.clone();
        (swapped[2].1, swapped[3].1) = (row[3].1, row[2].1);
        assert!(!save_group_last(&swapped), "DICOM before PNG");

        let mut more_first = row.clone();
        more_first[4].1 = Rect::from_min_max(pos2(500.0, 9.5), pos2(524.5, 33.5));
        more_first[2].1 = at(530.0, 562.0);
        more_first[3].1 = at(562.0, 594.0);
        more_first[1].1 = at(460.0, 492.0);
        more_first[0].1 = at(424.0, 456.0);
        assert!(
            !save_group_last(&more_first),
            "the overflow button before the group"
        );

        assert!(!save_group_last(&row[..3]), "a missing button");
    }
}
