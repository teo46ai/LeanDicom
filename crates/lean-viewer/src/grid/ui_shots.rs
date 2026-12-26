//! `--ui-shots FOLDER`: interface images. Taken with the same synthetic scene, size and zoom, for
//! before / after comparison. Inputs are application commands (not the operating-system mouse). The
//! images are in-application captures (an intermediate target), not screenshots.

use std::fmt::Write as _;
use std::time::Duration;

use winit::dpi::LogicalSize;
use winit::event_loop::ControlFlow;

use super::measure::{draw, tool};
use super::{GridCheck, capture, counters};
use crate::app::{Act, App};
use crate::fixture;
use crate::measure::Kind;

/// The 3×3 plane scene: series and slice (the same as `--measure-show 3x3`).
const NINE: [(usize, i64); 9] = [
    (0, 10),
    (2, 16),
    (3, 12),
    (1, 2),
    (4, 2),
    (5, 2),
    (2, 20),
    (3, 8),
    (0, 10),
];

/// Pane overlays. `(inside the cell, not overlapping each other, not on a handle)`. Corner text and
/// measurement labels are evaluated together.
fn overlay_layout(app: &App) -> (bool, bool, bool) {
    let ppp = app.pixels_per_point() as f32;
    let (mut inside, mut apart, mut clear) = (true, true, true);
    for (i, pane) in app.panes.iter().enumerate() {
        let c = pane.cell;
        let cell = egui::Rect::from_min_size(
            egui::pos2(c.x as f32 / ppp, c.y as f32 / ppp),
            egui::vec2(c.w as f32 / ppp, c.h as f32 / ppp),
        )
        .expand(1.0);
        let mut rects: Vec<egui::Rect> = app
            .label_obstacles
            .get(&pane.id)
            .map(|v| v.iter().map(|r| r.shrink(2.0)).collect())
            .unwrap_or_default();
        let corner = rects.len();
        rects.extend(
            app.labels_in(i)
                .into_iter()
                .filter(|l| l.full)
                .map(|l| l.rect),
        );
        inside &= rects.iter().all(|r| cell.contains_rect(*r));
        for (k, a) in rects.iter().enumerate() {
            for b in &rects[k + 1..] {
                apart &= !a.shrink(0.5).intersects(b.shrink(0.5));
            }
        }
        let points = app.measure_points_on_screen(i);
        clear &= rects[..corner]
            .iter()
            .all(|r| points.iter().all(|p| !r.contains(*p)));
    }
    (inside, apart, clear)
}

/// Measurement points: image coordinates (column, row) and screen coordinates.
type Points = (Vec<(f64, f64)>, Vec<egui::Pos2>);

fn measure_points(app: &App) -> Points {
    let mut image = Vec::new();
    let mut screen = Vec::new();
    for i in 0..app.panes.len() {
        for m in app.measurements_in(i) {
            image.extend(m.points.iter().map(|p| (p.col, p.row)));
        }
        screen.extend(app.measure_points_on_screen(i));
    }
    (image, screen)
}

impl GridCheck {
    fn overlay_checks(&mut self, app: &App, tag: &str) {
        let (inside, apart, clear) = overlay_layout(app);
        self.check(
            format!("{tag}: pane overlays do not leave the cell"),
            inside,
        );
        self.check(
            format!("{tag}: pane overlays and measurement labels do not overlap"),
            apart,
        );
        self.check(
            format!("{tag}: corner text does not cover a measurement handle"),
            clear,
        );
    }
}

fn resize(app: &App, w: f64, h: f64) {
    if let Some(window) = &app.window {
        let _ = window.request_inner_size(LogicalSize::new(w, h));
    }
}

impl GridCheck {
    pub(super) fn shot(&mut self, app: &mut App, name: &str) {
        let Some(dir) = app.options.ui_shots.clone() else {
            return;
        };
        let Some(c) = capture(app) else {
            self.check(format!("{name}: captured"), false);
            return;
        };
        let h = c.rgba.len() as u32 / 4 / c.w.max(1);
        let ok = std::fs::create_dir_all(&dir).is_ok()
            && std::fs::write(
                dir.join(format!("{name}.png")),
                crate::smoke::png(c.w, h, &c.rgba),
            )
            .is_ok();
        self.check(format!("{name}: written"), ok);
        self.number(format!("{name}_genislik"), f64::from(c.w));
        self.number(format!("{name}_yukseklik"), f64::from(h));
    }

    /// Wait: let the window size and the loads settle.
    pub(super) fn rest(&mut self, ms: u64) -> bool {
        self.since.elapsed() >= Duration::from_millis(ms)
    }

    fn write_report(&mut self, app: &App) {
        self.write_named(app, "ui_shots.json");
    }

    /// An interim copy of the named report. Because the shutdown result is not known yet, `pass`
    /// here reflects the checks only; `finalize` rewrites the file with the final verdict after
    /// shutdown.
    pub(super) fn write_named(&mut self, app: &App, file: &str) {
        self.named = Some(file.to_string());
        let pass = self.checks.iter().all(|c| c.1) && self.io.is_empty();
        if let Err(e) = self.put_named(app, file, pass, None) {
            self.io.push(format!("{file}: {e}"));
        }
    }

    /// After shutdown: the named report is written with the final verdict (including the shutdown
    /// reservation and the exit). Without a named report there is nothing to do. The error text
    /// contains no paths.
    pub fn finalize(&self, app: &App, leaked: u64, pass: bool) -> Result<(), String> {
        let Some(file) = &self.named else {
            return Ok(());
        };
        self.put_named(app, file, pass, Some(leaked))
            .map_err(|e| format!("{file}: {e}"))
    }

    fn put_named(
        &self,
        app: &App,
        file: &str,
        pass: bool,
        closed: Option<u64>,
    ) -> std::io::Result<()> {
        let Some(dir) = &app.options.ui_shots else {
            return Ok(());
        };
        let mut s = String::from("{\n \"checks\": [\n");
        for (i, (name, ok)) in self.checks.iter().enumerate() {
            let comma = if i + 1 < self.checks.len() { "," } else { "" };
            let _ = writeln!(s, "  [{name:?}, {ok}]{comma}");
        }
        s.push_str(" ],\n \"numbers\": {\n");
        for (i, (name, v)) in self.numbers.iter().enumerate() {
            let comma = if i + 1 < self.numbers.len() { "," } else { "" };
            let _ = writeln!(s, "  {name:?}: {v}{comma}");
        }
        s.push_str(" },\n");
        if let Some(leaked) = closed {
            let _ = writeln!(
                s,
                " \"finished\": {},\n \"leaked_bytes\": {leaked},\n \"torn\": {},\n \"write_errors\": {},\n \"exit_code\": {},",
                self.done,
                app.torn,
                self.io.len(),
                u8::from(!pass)
            );
        }
        let _ = write!(s, " \"pass\": {pass}\n}}\n");
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(file), s)
    }

    pub(super) fn ui_shots(&mut self, app: &mut App) -> ControlFlow {
        let tick = ControlFlow::wait_duration(Duration::from_millis(1));
        match self.step {
            0 => {
                resize(app, 1920.0, 1080.0);
                self.next();
            }
            1 => {
                if self.rest(900) {
                    app.redraw();
                    self.shot(app, "01_bos_ekran_1920x1080");
                    self.open(app, fixture::planes());
                }
            }
            2 => {
                if app.thumbs_pending() {
                    return tick;
                }
                app.act(Act::Layout(2, 2));
                for (i, &(series, slice)) in NINE.iter().take(4).enumerate() {
                    app.assign_to(i, series);
                    app.set_slice_in(i, slice);
                }
                app.activate(0);
                self.wait();
                self.next();
            }
            3 => {
                if self.rest(300) {
                    self.shot(app, "02_ana_2x2_1920x1080");
                    resize(app, 1366.0, 768.0);
                    self.next();
                }
            }
            4 => {
                if self.rest(900) {
                    self.wait();
                    self.next();
                }
            }
            5 => {
                self.shot(app, "03_ana_2x2_1366x768");
                app.act(Act::Layout(3, 3));
                for (i, &(series, slice)) in NINE.iter().enumerate() {
                    app.assign_to(i, series);
                    app.set_slice_in(i, slice);
                }
                app.activate(0);
                if !app.link.lines {
                    app.act(Act::Lines);
                }
                self.wait();
                self.next();
            }
            6 => {
                // The tool stays after a measurement (the same as `--measure-show`).
                app.act(Act::ReturnToScroll);
                tool(app, Kind::Length);
                draw(app, 0, (20.0, 30.0), (100.0, 90.0));
                draw(app, 4, (10.0, 10.0), (50.0, 40.0));
                self.wait();
                self.next();
            }
            7 => {
                self.number("olcum_sayisi", app.measures.total() as f64);
                self.check(
                    "3×3: two measurements, measurement tool selected, reference lines on",
                    app.measures.total() == 2
                        && app.tool == crate::input::Tool::Measure(Kind::Length)
                        && app.link.lines,
                );
                // The first and last rows of the image area stay inside the panes.
                let ok = (0..9).all(|i| {
                    let v = app.panes[i].viewport;
                    v.w > 0.0 && v.h > 0.0
                });
                self.check("3×3: nine panes visible", ok);
                self.shot(app, "04_3x3_olcum_referans_1366x768");
                self.overlay_checks(app, "3×3 1366×768");
                self.points = Some(measure_points(app).0);
                // No idle repaint; an interface repaint starts no decode.
                let (presents, before) = (app.presents(), counters(app));
                for _ in 0..5 {
                    app.redraw();
                }
                self.number("bos_sunum_baslangic", presents as f64);
                self.before = Some(before);
                self.next();
            }
            8 => {
                if self.rest(1500) {
                    let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                    self.check(
                        "the interface repaint started no decode or upload",
                        a.decodes == b.decodes && a.uploads == b.uploads,
                    );
                    let mark = app.presents();
                    self.number("bos_sunum_sonra", mark as f64);
                    self.next();
                    self.n = mark as usize;
                }
            }
            9 => {
                if self.rest(1500) {
                    let extra = app.presents() as usize - self.n;
                    self.number("bos_1_5_saniye_sunum", extra as f64);
                    self.check("no continuous idle repaint", extra <= 2);
                    resize(app, 640.0, 420.0);
                    self.next();
                }
            }
            10 => {
                if self.rest(900) {
                    self.wait();
                    self.next();
                }
            }
            11 => {
                self.shot(app, "05_dar_640x420");
                self.overlay_checks(app, "narrow 3×3 640×420");
                let same = self.points.as_ref() == Some(&measure_points(app).0);
                self.check(
                    "narrow: the image coordinates of the measurement did not change",
                    same,
                );
                let opened = app.click("···") && app.menu_open();
                self.check("narrow: the overflow menu opens", opened);
                self.shot(app, "06_dar_640x420_menu_acik");
                let closed = app.click("···") && !app.menu_open();
                self.check("narrow: the overflow menu closes", closed);
                // The menu does not open over the button; the second click does not land on a menu
                // row.
                self.check(
                    "narrow: the click that closes the overflow menu does not delete measurements",
                    self.points.as_ref() == Some(&measure_points(app).0),
                );
                self.check(
                    "narrow: the selected tool is kept",
                    app.tool == crate::input::Tool::Measure(Kind::Length),
                );
                resize(app, 1366.0, 768.0);
                // The window is already at the Windows scale; in addition a 100% simulation.
                let scale = app.window.as_ref().map_or(1.0, |w| w.scale_factor());
                self.number("windows_olcegi", scale);
                app.ctx.set_zoom_factor((1.0 / scale) as f32);
                self.next();
            }
            12 => {
                if self.rest(900) {
                    self.wait();
                    self.next();
                }
            }
            13 => {
                self.shot(app, "07_olcek_100_benzetim_1366x768");
                app.ctx.set_zoom_factor(1.0);
                // Visual samples of the dialogs (DICOM information, open folder).
                app.act(Act::DicomInfo);
                self.next();
            }
            14 | 16 => {
                if self.rest(500) {
                    self.wait();
                    self.next();
                }
            }
            15 => {
                self.check(
                    "the DICOM information dialog is open",
                    app.dialog == Some(crate::app::Dialog::Info),
                );
                self.shot(app, "08_dicom_bilgileri_1366x768");
                app.act(Act::Confirm(false));
                self.next();
            }
            17 => {
                // Overlays are turned off and on; the measurement moves neither in the image nor on
                // screen.
                self.screen_points = Some(measure_points(app));
                app.overlay = false;
                app.redraw();
                self.next();
            }
            18 => {
                if self.rest(400) {
                    let same = self.screen_points.as_ref() == Some(&measure_points(app));
                    self.check(
                        "overlay placement does not change the image and screen coordinates of \
                         the measurement",
                        same && self.screen_points.as_ref().is_some_and(|p| p.1.len() >= 4),
                    );
                    app.overlay = true;
                    // The Compact theme on the same 3×3 scene (in memory only; no file is written).
                    let mut compact = app.prefs.saved.clone();
                    compact.s_mut().theme = crate::theme::COMPACT.name;
                    app.apply_prefs(&compact);
                    self.next();
                }
            }
            19 => {
                if self.rest(700) {
                    self.check(
                        "the Compact theme is active",
                        crate::theme::current().name == "compact",
                    );
                    self.shot(app, "10_tema_compact_3x3_1366x768");
                    self.overlay_checks(app, "Compact 3×3");
                    let saved = app.prefs.saved.clone();
                    app.apply_prefs(&saved);
                    // The update dialog with an invented version; nothing is asked or loaded.
                    app.updates.state = crate::update::State::Offered(lean_update::Offer {
                        version: lean_update::Version(99, 0, 0),
                        size: 9_800_000,
                        news: "Example text of a release.\n- First change\n- Second change".into(),
                        installable: true,
                    });
                    app.dialog = Some(crate::app::Dialog::Update);
                    app.redraw();
                    self.next();
                }
            }
            20 => {
                if self.rest(500) {
                    self.wait();
                    self.next();
                }
            }
            21 => {
                if self.rest(300) {
                    self.shot(app, "11_guncelleme_1366x768");
                    app.act(Act::Update(crate::update::Step::Later));
                    self.check("Later closes the update dialog", app.dialog.is_none());
                    self.write_report(app);
                    self.finish(app);
                }
            }
            _ => return ControlFlow::Wait,
        }
        tick
    }
}
