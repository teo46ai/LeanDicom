//! Measurement checks (`--measure-smoke`), visible scenes (`--measure-show`) and the ROI
//! measurement (`--measure-bench`). Inputs are fed to the application's event handlers (NOT the
//! operating-system mouse). The expected values are found here, from the definition of the fixture,
//! without calling the production calculation.

use std::time::{Duration, Instant};

use winit::event::MouseScrollDelta;
use winit::event_loop::ControlFlow;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{GridCheck, capture, center, counters, quad_of};
use crate::app::{Act, App};
use crate::fixture;
use crate::input::{Button, Tool};
use crate::measure::{Kind, LIMIT, Measurement, RoiState};

/// Fixture series.
const A: usize = 0;
const B: usize = 1;
const C: usize = 2;
const D: usize = 3;

/// Window position of a canvas (pixel edge) point.
fn at(app: &App, i: usize, canvas: (f64, f64)) -> (f64, f64) {
    let Some((r, _)) = quad_of(app, i) else {
        return (-1.0, -1.0);
    };
    let (w, h) = app.panes[i]
        .shown
        .as_ref()
        .map_or((1.0, 1.0), |s| (f64::from(s.columns), f64::from(s.rows)));
    (r.x + canvas.0 / w * r.w, r.y + canvas.1 / h * r.h)
}

fn press(app: &mut App, button: Button, point: (f64, f64)) {
    app.cursor = point;
    app.press(button);
}

fn lift(app: &mut App, button: Button, point: (f64, f64)) {
    app.cursor = point;
    app.drag_to(point);
    app.release(button);
}

fn drag(app: &mut App, button: Button, from: (f64, f64), to: (f64, f64)) {
    press(app, button, from);
    lift(app, button, to);
}

/// A drag in canvas coordinates.
pub(crate) fn draw(app: &mut App, i: usize, from: (f64, f64), to: (f64, f64)) {
    let (a, b) = (at(app, i, from), at(app, i, to));
    drag(app, Button::Left, a, b);
}

fn chord_draw(app: &mut App, i: usize, from: (f64, f64), to: (f64, f64)) {
    app.set_modifiers(ModifiersState::CONTROL | ModifiersState::SHIFT);
    draw(app, i, from, to);
    app.set_modifiers(ModifiersState::empty());
}

fn click_at(app: &mut App, i: usize, canvas: (f64, f64)) {
    let p = at(app, i, canvas);
    drag(app, Button::Left, p, p);
}

fn hover(app: &mut App, i: usize, canvas: (f64, f64)) {
    let p = at(app, i, canvas);
    app.cursor = p;
    app.drag_to(p);
}

fn ctrl_drag(app: &mut App, from: (f64, f64), to: (f64, f64)) {
    app.set_modifiers(ModifiersState::CONTROL);
    drag(app, Button::Left, from, to);
    app.set_modifiers(ModifiersState::empty());
}

pub(crate) fn tool(app: &mut App, kind: Kind) {
    app.act(Act::Tool(Tool::Measure(kind)));
}

fn letter(app: &mut App, c: &str) {
    app.key(&Key::Character(c.into()), false);
}

fn chord(app: &mut App, c: &str) {
    app.set_modifiers(ModifiersState::CONTROL);
    letter(app, c);
    app.set_modifiers(ModifiersState::empty());
}

fn tap(app: &mut App, key: NamedKey) {
    app.key(&Key::Named(key), false);
}

pub(super) fn wheel(app: &mut App, i: usize, steps: i32) {
    app.cursor = center(app, i);
    for _ in 0..steps.abs() {
        app.wheel_event(MouseScrollDelta::LineDelta(0.0, -steps.signum() as f32));
    }
}

fn list(app: &App, i: usize) -> Vec<Measurement> {
    app.measurements_in(i).to_vec()
}

fn last_label(app: &App, i: usize) -> String {
    app.measurements_in(i)
        .last()
        .zip(app.calibration_in(i))
        .and_then(|(m, c)| m.label(c))
        .unwrap_or_default()
}

fn invariance_roi(app: &mut App) {
    tool(app, Kind::Rectangle);
    draw(app, 0, (100.0, 120.0), (240.0, 260.0));
    tool(app, Kind::Ellipse);
    draw(app, 0, (250.0, 200.0), (400.0, 330.0));
}

fn computed(app: &App) -> bool {
    (0..app.panes.len()).all(|i| {
        app.measurements_in(i)
            .iter()
            .all(|m| m.stats != RoiState::Pending)
    })
}

/// Independent expectation: statistics of the pixels whose centers are `inside` (two-pass
/// population SD).
fn expected(
    side: usize,
    inside: impl Fn(f64, f64) -> bool,
    value: impl Fn(usize, usize) -> Option<f64>,
) -> (u64, f64, f64, f64, f64) {
    let mut all = Vec::new();
    for y in 0..side {
        for x in 0..side {
            if inside(x as f64 + 0.5, y as f64 + 0.5)
                && let Some(v) = value(x, y)
            {
                all.push(v);
            }
        }
    }
    let n = all.len() as f64;
    let mean = all.iter().sum::<f64>() / n;
    let sd = (all.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt();
    let min = all.iter().copied().fold(f64::INFINITY, f64::min);
    let max = all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (all.len() as u64, mean, sd, min, max)
}

fn matches(app: &App, i: usize, want: (u64, f64, f64, f64, f64), unit: &str) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-9 * b.abs().max(1.0);
    match app.measurements_in(i).last().map(|m| m.stats.clone()) {
        Some(RoiState::Done(s, u)) => {
            u == unit
                && s.count == want.0
                && near(s.mean, want.1)
                && near(s.sd, want.2)
                && near(s.min, want.3)
                && near(s.max, want.4)
        }
        _ => false,
    }
}

/// HU value of series A.
fn hu(x: usize, y: usize, k: usize) -> Option<f64> {
    Some(f64::from(fixture::ramp(x, y, k)) - 1024.0)
}

fn reddish(app: &mut App, i: usize, canvas: (f64, f64)) -> bool {
    let p = at(app, i, canvas);
    capture(app).is_some_and(|shot| {
        (-2..=2).any(|dy| {
            let o = ((p.1 as i64 + dy) as usize * shot.w as usize + p.0 as usize) * 4;
            shot.rgba
                .get(o..o + 3)
                .is_some_and(|c| c[0] > 170 && c[1] < 120 && c[2] < 120)
        })
    })
}

impl GridCheck {
    /// A single 512² pane, series A, fitted.
    fn single(&mut self, app: &mut App, series: usize) {
        app.act(Act::Layout(1, 1));
        // The view of closed panes is stored with their series; the measurement steps start with a
        // clean view.
        app.forget_looks();
        app.assign_to(0, series);
        app.set_slice_in(0, 0);
        self.wait();
    }

    pub(super) fn measure_step(&mut self, app: &mut App) {
        match self.step {
            0 => self.open(app, fixture::measure()),
            1 => {
                self.single(app, A);
                self.next();
            }
            // Distance: drag and drop; dx 12 px × 0.5 mm, dy 4 px × 2 mm → 10 mm.
            2 => {
                letter(app, "m");
                self.check(
                    "M selects the length tool",
                    app.tool == Tool::Measure(Kind::Length),
                );
                draw(app, 0, (100.0, 100.0), (112.0, 104.0));
                self.check("distance 10.00 mm", last_label(app, 0) == "10.00 mm");
                self.check(
                    "Scroll Slices after a measurement",
                    app.tool == Tool::Scroll,
                );
                tool(app, Kind::Length);
                draw(app, 0, (100.0, 120.0), (100.1, 120.0));
                self.check(
                    "shorter than 0.2 pixels is discarded",
                    list(app, 0).len() == 1,
                );
                self.check(
                    "a discarded drag does not change the tool",
                    app.tool != Tool::Scroll,
                );
                self.check("the line is on screen", reddish(app, 0, (106.0, 102.0)));
                app.act(Act::ReturnToScroll);
                draw(app, 0, (200.0, 100.0), (212.0, 100.0));
                draw(app, 0, (200.0, 140.0), (212.0, 140.0));
                self.check(
                    "consecutive measurements with the setting off",
                    list(app, 0).len() == 3 && app.tool == Tool::Measure(Kind::Length),
                );
                app.act(Act::ReturnToScroll);
                app.act(Act::ClearStudy);
                self.next();
            }
            // Two-click distance and the fast second click: it is the second point, not a maximize.
            3 => {
                app.act(Act::Layout(1, 2));
                app.assign_to(0, A);
                app.assign_to(1, A);
                self.wait();
                self.next();
            }
            4 => {
                app.act(Act::ClickLength);
                app.activate(0);
                tool(app, Kind::Length);
                click_at(app, 0, (100.0, 100.0));
                self.check(
                    "click mode: the first click starts the drawing",
                    app.draft_in(0).is_some(),
                );
                hover(app, 0, (150.0, 100.0));
                let preview = app.draft_in(0).map(|d| d.points[1].col);
                self.check(
                    "click mode: pointer preview",
                    preview.is_some_and(|c| (c - 150.0).abs() < 1e-6),
                );
                click_at(app, 0, (100.5, 100.0));
                self.check(
                    "a fast second click becomes the second point",
                    list(app, 0).len() == 1 && app.draft_in(0).is_none(),
                );
                self.check(
                    "a fast second click does not maximize",
                    app.maximized.is_none(),
                );
                click_at(app, 0, (100.5, 100.0));
                self.check(
                    "a click right after finishing does not maximize",
                    app.maximized.is_none(),
                );
                app.act(Act::ClickLength);
                app.act(Act::Tool(Tool::Scroll));
                app.act(Act::ClearStudy);
                self.next();
                self.pause = Some(Instant::now() + Duration::from_millis(600));
            }
            // With a measurement tool, a real double-click on an empty spot still maximizes.
            5 => {
                tool(app, Kind::Length);
                click_at(app, 0, (300.0, 300.0));
                click_at(app, 0, (300.0, 300.0));
                self.check(
                    "a double-click maximizes with a measurement tool",
                    app.maximized == Some(0) && app.measures.total() == 0,
                );
                self.wait();
                self.next();
                self.pause = Some(Instant::now() + Duration::from_millis(600));
            }
            6 => {
                app.toggle_maximize(0);
                self.wait();
                self.next();
            }
            // Angle and Cobb.
            7 => {
                self.single(app, A);
                self.next();
            }
            8 => {
                tool(app, Kind::Angle);
                // The vertex is the second point: (20 mm, 0) and (0, 20 mm).
                click_at(app, 0, (240.0, 200.0));
                click_at(app, 0, (200.0, 200.0));
                click_at(app, 0, (200.0, 210.0));
                self.check("angle 90°", last_label(app, 0) == "90.00°");
                tool(app, Kind::Cobb);
                for p in [(100.0, 300.0), (140.0, 300.0), (300.0, 300.0)] {
                    click_at(app, 0, p);
                }
                self.check(
                    "Cobb does not finish at three points",
                    app.draft_in(0).is_some(),
                );
                // The second line is physically in the 120° direction: (−10 mm, 17.3205 mm).
                click_at(app, 0, (280.0, 300.0 + 75.0_f64.sqrt()));
                self.check("Cobb 120° → 60°", last_label(app, 0) == "60.00°");
                self.check("two angle measurements", list(app, 0).len() == 2);
                app.act(Act::ClearStudy);
                self.next();
            }
            // Rectangle and ellipse ROI.
            9 => {
                tool(app, Kind::Rectangle);
                draw(app, 0, (10.0, 10.0), (42.0, 26.0));
                self.check("the ROI is being calculated first", !computed(app));
                self.next();
            }
            10 => {
                if !computed(app) {
                    return;
                }
                self.check(
                    "rectangle area 512 mm²",
                    last_label(app, 0).starts_with("512.00 mm²\n"),
                );
                let want = expected(
                    512,
                    |x, y| (10.0..=42.0).contains(&x) && (10.0..=26.0).contains(&y),
                    |x, y| hu(x, y, 0),
                );
                self.check(
                    format!("rectangle statistics n={}", want.0),
                    want.0 == 512 && matches(app, 0, want, "HU"),
                );
                tool(app, Kind::Ellipse);
                draw(app, 0, (100.0, 100.0), (164.0, 132.0));
                self.next();
            }
            11 => {
                if !computed(app) {
                    return;
                }
                let want = expected(
                    512,
                    |x, y| ((x - 132.0) / 32.0).powi(2) + ((y - 116.0) / 16.0).powi(2) <= 1.0,
                    |x, y| hu(x, y, 0),
                );
                self.check(
                    format!("ellipse statistics n={}", want.0),
                    matches(app, 0, want, "HU"),
                );
                // π/4 × 32 mm × 64 mm.
                self.check(
                    "ellipse area",
                    last_label(app, 0).starts_with("1608.50 mm²\n"),
                );
                self.next();
            }
            // Polygon: Enter and double-click; the last point is not added twice.
            12 => {
                tool(app, Kind::Polygon);
                for p in [(20.25, 220.25), (60.25, 220.25), (20.25, 250.25)] {
                    click_at(app, 0, p);
                }
                tap(app, NamedKey::Enter);
                self.check(
                    "Enter finishes the polygon",
                    list(app, 0).last().is_some_and(|m| m.points.len() == 3),
                );
                self.next();
            }
            13 => {
                if !computed(app) {
                    return;
                }
                self.check(
                    "triangle area 600 mm²",
                    last_label(app, 0).starts_with("600.00 mm²\n"),
                );
                let want = expected(
                    512,
                    |x, y| {
                        x >= 20.25 && y >= 220.25 && (x - 20.25) / 40.0 + (y - 220.25) / 30.0 < 1.0
                    },
                    |x, y| hu(x, y, 0),
                );
                self.check(
                    format!("polygon statistics n={}", want.0),
                    matches(app, 0, want, "HU"),
                );
                tool(app, Kind::Polygon);
                for p in [(300.0, 100.0), (340.0, 100.0), (340.0, 140.0)] {
                    click_at(app, 0, p);
                }
                click_at(app, 0, (340.0, 140.0));
                self.check(
                    "a double-click finishes the polygon and the point is not duplicated",
                    list(app, 0).len() == 4
                        && list(app, 0).last().is_some_and(|m| m.points.len() == 3)
                        && app.maximized.is_none(),
                );
                let count = list(app, 0).len();
                tool(app, Kind::Polygon);
                for p in [(10.0, 400.0), (50.0, 440.0), (50.0, 400.0), (10.0, 440.0)] {
                    click_at(app, 0, p);
                }
                tap(app, NamedKey::Enter);
                self.check(
                    "a self-intersecting polygon is rejected",
                    list(app, 0).len() == count,
                );
                self.check(
                    "the reason for the rejection is visible",
                    app.status == crate::measure::BAD_POLYGON,
                );
                app.act(Act::ClearStudy);
                self.next();
            }
            // Rectangle and oval markers.
            14 => {
                chord(app, "x");
                self.check(
                    "Ctrl+X rectangle marker",
                    app.tool == Tool::Measure(Kind::RectMark),
                );
                // Width and height are independent; the opposite corner is the pointer (anisotropic
                // 0.5 × 2 mm pixels).
                let corner = |app: &App| {
                    list(app, 0).last().map(|m| {
                        (
                            m.points[0].col,
                            m.points[0].row,
                            m.points[1].col,
                            m.points[1].row,
                        )
                    })
                };
                let near = |a: Option<(f64, f64, f64, f64)>, b: (f64, f64, f64, f64)| {
                    a.is_some_and(|a| {
                        (a.0 - b.0).abs() < 0.6
                            && (a.1 - b.1).abs() < 0.6
                            && (a.2 - b.2).abs() < 0.6
                            && (a.3 - b.3).abs() < 0.6
                    })
                };
                draw(app, 0, (100.0, 100.0), (160.0, 105.0));
                self.check(
                    "wide rectangle marker: the start is fixed, the opposite corner is the pointer",
                    near(corner(app), (100.0, 100.0, 160.0, 105.0)),
                );
                // Returning to Scroll Slices after a measurement is on: the tool is selected again
                // before every drawing.
                chord(app, "x");
                draw(app, 0, (200.0, 160.0), (180.0, 60.0));
                self.check(
                    "tall rectangle marker (up and to the left)",
                    near(corner(app), (200.0, 160.0, 180.0, 60.0)),
                );
                chord(app, "x");
                draw(app, 0, (100.0, 300.0), (60.0, 340.0));
                self.check(
                    "rectangle marker down and to the left",
                    near(corner(app), (100.0, 300.0, 60.0, 340.0)),
                );
                self.check("marker count 3", list(app, 0).len() == 3);
                self.shot(app, "12a_dikdortgen_isaret_genis_uzun");
                for _ in 0..2 {
                    app.act(Act::Undo);
                }
                self.check("a marker has no label", last_label(app, 0).is_empty());
                chord(app, "c");
                self.check(
                    "Ctrl+C oval marker",
                    app.tool == Tool::Measure(Kind::OvalMark),
                );
                draw(app, 0, (200.0, 100.0), (240.0, 130.0));
                chord(app, "c");
                draw(app, 0, (300.0, 100.0), (300.5, 100.5));
                self.check(
                    "a marker too small to see is discarded",
                    list(app, 0).len() == 2,
                );
                app.act(Act::Tool(Tool::Scroll));
                app.act(Act::ClearStudy);
                self.next();
            }
            // Right-button assignment: one-shot, then Window/Level.
            15 => {
                app.act(Act::AssignRight(Tool::Measure(Kind::Rectangle)));
                app.act(Act::AssignRight(Tool::Measure(Kind::OvalMark)));
                self.check(
                    "a marker is not assigned to the right button",
                    app.right_tool == Tool::Measure(Kind::Rectangle),
                );
                let (a, b) = (at(app, 0, (10.0, 10.0)), at(app, 0, (60.0, 60.0)));
                let window = app.panes[0].look.window_level;
                drag(app, Button::Right, a, b);
                self.check(
                    "the right button measures once",
                    list(app, 0).len() == 1 && app.panes[0].look.window_level == window,
                );
                drag(app, Button::Right, a, b);
                self.check(
                    "the next right-drag is Window/Level",
                    list(app, 0).len() == 1 && app.panes[0].look.window_level != window,
                );
                // Right-button assignment from the toolbar (an egui right-click; not
                // operating-system input) and the single-type right-button model. The left
                // measurement tool stays where it is.
                app.panes[0].look = Default::default();
                tool(app, Kind::Length);
                app.draw();
                let saved = app.prefs.saved.s().right_tool;
                self.check(
                    "a right-click on the Pan button assigns Pan to the right button, and the \
                     left tool stays Distance",
                    app.right_click("Pan")
                        && app.right_tool == Tool::Pan
                        && app.tool == Tool::Measure(Kind::Length),
                );
                self.check(
                    "the assignment is not silently written to the settings file",
                    app.prefs.saved.s().right_tool == saved,
                );
                self.shot(app, "12a_sag_tus_pan_sol_mesafe");
                let count = list(app, 0).len();
                let window = app.panes[0].look.window_level;
                let mut pans = 0;
                for _ in 0..2 {
                    let before = app.panes[0].look.view.pan;
                    drag(app, Button::Right, a, b);
                    if app.panes[0].look.view.pan != before {
                        pans += 1;
                    }
                }
                self.check(
                    "a right-drag pans twice (a continuous tool is not used up), with no \
                     measurement and no W/L",
                    pans == 2
                        && list(app, 0).len() == count
                        && app.panes[0].look.window_level == window
                        && app.tool == Tool::Measure(Kind::Length),
                );
                // Esc undoes a right-drag in progress; focus loss ends it (the next move does not
                // pan). The assignment stays in both cases.
                let before = app.panes[0].look.view.pan;
                press(app, Button::Right, a);
                app.cursor = b;
                app.drag_to(b);
                app.escape(false);
                app.release(Button::Right);
                let esc = app.panes[0].look.view.pan == before;
                press(app, Button::Right, a);
                app.cursor = b;
                app.drag_to(b);
                app.focus_lost();
                let after = app.panes[0].look.view.pan;
                app.cursor = a;
                app.drag_to(a);
                app.release(Button::Right);
                self.check(
                    "Esc undoes the right-drag; focus loss ends it; the right button stays Pan",
                    esc && after != before
                        && app.panes[0].look.view.pan == after
                        && app.right_tool == Tool::Pan,
                );
                app.draw();
                self.check(
                    "a right-click on the save button assigns nothing",
                    app.right_click("Save as PNG") && app.right_tool == Tool::Pan,
                );
                if app.dialog.is_some() {
                    app.act(Act::Confirm(false));
                    app.draw();
                }
                self.check(
                    "a right-click on the W/L button returns to the default",
                    app.right_click("Window/Level (W/L)") && app.right_tool == Tool::Window,
                );
                app.panes[0].look = Default::default();
                app.act(Act::ClearStudy);
                app.act(Act::Tool(Tool::Scroll));
                app.right_tool = Tool::Window;
                self.wait();
                self.next();
            }
            // Moving: body, label, Esc; Ctrl+click priority.
            16 => {
                tool(app, Kind::Rectangle);
                draw(app, 0, (100.0, 100.0), (140.0, 130.0));
                self.next();
            }
            17 => {
                if !computed(app) {
                    return;
                }
                let before = list(app, 0)[0].clone();
                let edge = at(app, 0, (120.0, 100.0));
                let group = app.link.group.len();
                ctrl_drag(app, edge, edge);
                self.check(
                    "Ctrl+click on a measurement triggers neither a group nor a maximize",
                    app.link.group.len() == group && app.maximized.is_none(),
                );
                let empty = at(app, 0, (400.0, 400.0));
                ctrl_drag(app, empty, empty);
                self.check(
                    "Ctrl+click on an empty spot makes a temporary group",
                    app.link.group.len() == 1,
                );
                let far = at(app, 0, (450.0, 450.0));
                ctrl_drag(app, empty, far);
                self.check(
                    "Ctrl+drag over an empty spot has no effect",
                    list(app, 0)[0] == before && app.panes[0].slice == 0,
                );
                let jobs = app.roi_submitted;
                let Some(label) = app.label_center(0, before.id) else {
                    self.check("the label is found", false);
                    return self.finish(app);
                };
                ctrl_drag(app, label, (label.0 + 40.0, label.1 + 20.0));
                let after = list(app, 0)[0].clone();
                self.check(
                    "moving a label changes neither the geometry nor the job",
                    after.points == before.points
                        && after.label_offset != before.label_offset
                        && after.stats == before.stats
                        && app.roi_submitted == jobs,
                );
                let edge = at(app, 0, (120.0, 100.0));
                let to = at(app, 0, (130.0, 110.0));
                app.set_modifiers(ModifiersState::CONTROL);
                press(app, Button::Left, edge);
                app.cursor = to;
                app.drag_to(to);
                let during = list(app, 0)[0].clone();
                tap(app, NamedKey::Escape);
                app.set_modifiers(ModifiersState::empty());
                app.release(Button::Left);
                self.check(
                    "the old statistics are invalid as soon as the body is moved",
                    during.stats == RoiState::None && during.points != before.points,
                );
                let back = list(app, 0)[0].clone();
                self.check(
                    "Esc undoes the move and opens no question",
                    back.points == before.points
                        && back.stats == after.stats
                        && app.dialog.is_none(),
                );
                ctrl_drag(app, edge, to);
                self.check(
                    "moving the body requests one job",
                    app.roi_submitted == jobs + 1,
                );
                self.next();
            }
            18 => {
                if !computed(app) {
                    return;
                }
                let want = expected(
                    512,
                    |x, y| (110.0..=150.0).contains(&x) && (110.0..=140.0).contains(&y),
                    |x, y| hu(x, y, 0),
                );
                self.check(
                    "new statistics for the moved ROI",
                    matches(app, 0, want, "HU"),
                );
                self.states.clear();
                self.before = Some(counters(app));
                let jobs = app.roi_submitted;
                let id = list(app, 0)[0].id;
                for n in 0..100 {
                    let Some(label) = app.label_center(0, id) else {
                        break;
                    };
                    let d = if n % 2 == 0 { 3.0 } else { -3.0 };
                    ctrl_drag(app, label, (label.0 + d, label.1));
                }
                for n in 0..100 {
                    let c = center(app, 0);
                    let d = if n % 2 == 0 { 9.0 } else { -9.0 };
                    drag(app, Button::Right, c, (c.0 + d, c.1));
                    drag(app, Button::Middle, c, (c.0 + d, c.1));
                    hover(app, 0, (200.0 + d, 200.0));
                }
                self.check(
                    "label, W/L, pan and hover produce no ROI job",
                    app.roi_submitted == jobs,
                );
                self.wait();
                self.next();
            }
            19 => {
                let now = counters(app);
                let same = self
                    .before
                    .is_some_and(|b| b.decodes == now.decodes && b.uploads == now.uploads);
                self.check("no new decode and no raw upload", same);
                app.panes[0].look = Default::default();
                app.act(Act::ClearStudy);
                self.wait();
                self.next();
            }
            // Late result: it is not applied to a measurement that was deleted and created again.
            20 => {
                app.hold_roi = Some(Vec::new());
                tool(app, Kind::Rectangle);
                draw(app, 0, (10.0, 10.0), (500.0, 500.0));
                self.next();
            }
            21 => {
                if app.hold_roi.as_ref().is_none_or(Vec::is_empty) {
                    return;
                }
                chord(app, "z");
                tool(app, Kind::Rectangle);
                draw(app, 0, (10.0, 10.0), (20.0, 20.0));
                let held = app.hold_roi.replace(Vec::new()).unwrap_or_default();
                held.into_iter().for_each(|d| app.roi_done(d));
                self.check(
                    "an old result is not written to a new measurement",
                    list(app, 0).len() == 1 && list(app, 0)[0].stats == RoiState::Pending,
                );
                self.next();
            }
            22 => {
                if app.hold_roi.as_ref().is_none_or(Vec::is_empty) {
                    return;
                }
                let held = app.hold_roi.take().unwrap_or_default();
                held.into_iter().for_each(|d| app.roi_done(d));
                let want = expected(
                    512,
                    |x, y| (10.0..=20.0).contains(&x) && (10.0..=20.0).contains(&y),
                    |x, y| hu(x, y, 0),
                );
                self.check("the current result is applied", matches(app, 0, want, "HU"));
                app.act(Act::ClearStudy);
                self.next();
            }
            // Ownership: the same frame in two panes, another series, slice, layout.
            23 => {
                app.act(Act::Layout(2, 2));
                for (i, series) in [A, A, B, A].into_iter().enumerate() {
                    app.assign_to(i, series);
                    app.set_slice_in(i, if i == 3 { 1 } else { 0 });
                }
                self.wait();
                self.next();
            }
            24 => {
                app.activate(0);
                app.panes[1].look.view.zoom = 1.7;
                app.panes[1].look.window_level = Some((0.0, 100.0));
                tool(app, Kind::Length);
                draw(app, 0, (200.0, 200.0), (260.0, 200.0));
                self.check(
                    "the same frame in two panes has the same set",
                    list(app, 0) == list(app, 1) && list(app, 0).len() == 1,
                );
                self.check(
                    "another series and slice are not affected",
                    list(app, 2).is_empty() && list(app, 3).is_empty(),
                );
                self.check(
                    "in the right place in a zoomed pane too",
                    reddish(app, 1, (230.0, 200.0)),
                );
                app.activate(1);
                chord(app, "z");
                self.check(
                    "Ctrl+Z deletes from the shared set",
                    list(app, 0).is_empty(),
                );
                app.activate(0);
                tool(app, Kind::Length);
                draw(app, 0, (200.0, 200.0), (260.0, 200.0));
                wheel(app, 0, 1);
                self.wait();
                self.next();
            }
            25 => {
                self.check(
                    "not visible on another slice",
                    list(app, 0).is_empty() && list(app, 1).len() == 1,
                );
                wheel(app, 0, -1);
                self.wait();
                self.next();
            }
            26 => {
                self.check("still there on return", list(app, 0).len() == 1);
                app.toggle_maximize(0);
                app.toggle_maximize(0);
                app.act(Act::Layout(1, 1));
                app.act(Act::Layout(2, 2));
                app.assign_to(1, B);
                app.assign_to(1, A);
                self.wait();
                self.next();
            }
            27 => {
                self.check(
                    "layout and series changes preserve it",
                    list(app, 0).len() == 1 && app.measures.total() == 1,
                );
                // Delete affects only the active image; the one on the other slice stays.
                app.activate(3);
                tool(app, Kind::Length);
                draw(app, 3, (100.0, 100.0), (150.0, 100.0));
                tap(app, NamedKey::Delete);
                self.check(
                    "Delete affects only the active image",
                    list(app, 3).is_empty() && app.measures.total() == 1,
                );
                // No measurement starts while the requested slice is not on screen; a half-finished
                // drawing does not move to another frame.
                app.activate(0);
                tool(app, Kind::Angle);
                click_at(app, 0, (100.0, 100.0));
                self.check("half-finished angle", app.draft_in(0).is_some());
                wheel(app, 0, 1);
                self.check(
                    "a slice request cancels the half-finished drawing",
                    app.draft_in(0).is_none(),
                );
                click_at(app, 0, (260.0, 100.0));
                self.check(
                    "no measurement starts on a pending frame",
                    app.draft_in(0).is_none(),
                );
                wheel(app, 0, -1);
                self.wait();
                self.next();
            }
            28 => {
                tool(app, Kind::Angle);
                click_at(app, 0, (100.0, 260.0));
                tap(app, NamedKey::Escape);
                self.check(
                    "Esc cancels the half-finished drawing and opens no question",
                    app.draft_in(0).is_none() && app.dialog.is_none(),
                );
                click_at(app, 0, (260.0, 260.0));
                let count = app.measures.total();
                chord(app, "z");
                self.check(
                    "Ctrl+Z takes the half-finished drawing first",
                    app.draft_in(0).is_none() && app.measures.total() == count,
                );
                click_at(app, 0, (420.0, 100.0));
                app.focus_lost();
                self.check(
                    "focus loss drops the half-finished drawing",
                    app.draft_in(0).is_none(),
                );
                click_at(app, 0, (420.0, 260.0));
                app.ask_close_app();
                self.check(
                    "a dialog drops the half-finished drawing",
                    app.draft_in(0).is_none(),
                );
                app.act(Act::Confirm(false));
                self.wait();
                self.next();
            }
            29 => {
                tool(app, Kind::Angle);
                click_at(app, 0, (100.0, 100.0));
                app.assign_to(0, B);
                app.set_slice_in(0, 0);
                self.check(
                    "a series change drops the half-finished drawing",
                    app.draft_in(0).is_none(),
                );
                app.act(Act::Tool(Tool::Scroll));
                app.act(Act::ClearStudy);
                self.single(app, B);
                self.next();
            }
            // Reference B: no spacing, slope 2, intercept −1, padding 0.
            30 => {
                tool(app, Kind::Rectangle);
                draw(app, 0, (0.0, 0.0), (8.0, 8.0));
                self.next();
            }
            31 => {
                if !computed(app) {
                    return;
                }
                let value = |x: usize, y: usize| {
                    let stored = (x % 2 + 2 * (y % 2)) as f64;
                    (stored != 0.0).then_some(stored * 2.0 - 1.0)
                };
                let want = expected(64, |x, y| x <= 8.0 && y <= 8.0, value);
                self.check(
                    "series without spacing: px²",
                    last_label(app, 0).starts_with("64.00 px²\n"),
                );
                self.check(
                    "padding is excluded: mean 3, SD √(8/3)",
                    (want.1 - 3.0).abs() < 1e-12
                        && (want.2 - (8.0_f64 / 3.0).sqrt()).abs() < 1e-12
                        && matches(app, 0, want, "value"),
                );
                tool(app, Kind::Length);
                draw(app, 0, (10.0, 10.0), (13.0, 14.0));
                self.check(
                    "distance without spacing: px",
                    last_label(app, 0) == "5.00 px",
                );
                app.act(Act::ClearStudy);
                self.single(app, C);
                self.next();
            }
            32 => {
                tool(app, Kind::Rectangle);
                draw(app, 0, (0.0, 0.0), (4.0, 4.0));
                self.next();
            }
            33 => {
                if !computed(app) {
                    return;
                }
                self.check(
                    "signed 12-bit raw value",
                    matches(app, 0, (16, -0.5, 2047.5, -2048.0, 2047.0), "raw value"),
                );
                app.act(Act::ClearStudy);
                self.single(app, D);
                self.next();
            }
            34 => {
                tool(app, Kind::Rectangle);
                draw(app, 0, (0.0, 0.0), (4.0, 4.0));
                self.next();
            }
            35 => {
                if !computed(app) {
                    return;
                }
                // 0 → 10, 65535 → −32757,5.
                self.check(
                    "16-bit and negative slope",
                    matches(app, 0, (16, -16373.75, 16383.75, -32757.5, 10.0), "value"),
                );
                app.act(Act::ClearStudy);
                self.single(app, A);
                self.next();
            }
            // The limit of 256: per image; the 257th does not overwrite existing ones.
            36 => {
                for n in 0..LIMIT + 1 {
                    tool(app, Kind::Length);
                    let y = 10.0 + n as f64;
                    draw(app, 0, (10.0, y), (60.0, y));
                }
                let all = list(app, 0);
                self.check(
                    "the 257th measurement is not added",
                    all.len() == LIMIT && (all[0].points[0].row - 10.0).abs() < 1e-6,
                );
                self.check("the limit is reported", app.status.contains("256"));
                wheel(app, 0, 1);
                self.wait();
                self.next();
            }
            37 => {
                app.act(Act::ClearStudy);
                // A press outside the image starts no measurement.
                for outside in [(-30.0, 100.0), (100.0, -30.0)] {
                    tool(app, Kind::Length);
                    let (a, b) = (at(app, 0, outside), at(app, 0, (200.0, 200.0)));
                    drag(app, Button::Left, a, b);
                }
                self.check(
                    "a press outside the image starts no measurement",
                    app.measures.total() == 0 && app.draft_in(0).is_none(),
                );
                app.act(Act::Layout(3, 3));
                for i in 0..9 {
                    app.assign_to(i, A);
                    app.set_slice_in(i, i as i64 % 3);
                }
                self.wait();
                self.next();
            }
            38 => {
                // A small 3×3 pane: the label of a measurement in the corner is clamped to its own
                // image and can be grabbed.
                tool(app, Kind::Rectangle);
                draw(app, 4, (380.0, 380.0), (505.0, 505.0));
                let m = list(app, 4).first().cloned();
                let inside = m.as_ref().and_then(|m| {
                    let label = app.label_center(4, m.id)?;
                    // C++ `measurementLabelRect`: clamped to the view (pane) area with a 2 px
                    // margin.
                    let r = app.panes[4].viewport;
                    let ok = label.0 > r.x
                        && label.0 < r.x + r.w
                        && label.1 > r.y
                        && label.1 < r.y + r.h;
                    Some((label, ok))
                });
                self.check(
                    "the label is inside the pane in a small pane",
                    inside.is_some_and(|v| v.1),
                );
                if let (Some(m), Some((label, _))) = (m, inside) {
                    ctrl_drag(app, label, (label.0 - 25.0, label.1 - 25.0));
                    let after = list(app, 4)[0].clone();
                    self.check(
                        "the label can be grabbed in a small pane",
                        after.points == m.points && after.label_offset != m.label_offset,
                    );
                }
                self.check(
                    "neighboring panes are not affected",
                    (0..9).all(|i| list(app, i).len() == usize::from(i % 3 == 1)),
                );
                // The pane of a half-finished drawing closes when the layout shrinks.
                app.act(Act::ClearStudy);
                tool(app, Kind::Angle);
                click_at(app, 8, (100.0, 100.0));
                self.check(
                    "half-finished drawing in the eighth pane",
                    app.draft_in(8).is_some(),
                );
                app.act(Act::Layout(1, 1));
                app.act(Act::Layout(3, 3));
                self.wait();
                self.next();
            }
            39 => {
                self.check(
                    "no half-finished drawing remains for the closed pane",
                    (0..9).all(|i| app.draft_in(i).is_none()) && app.measures.total() == 0,
                );
                self.single(app, A);
                self.next();
            }
            // Temporary pen (Ctrl+Shift+left).
            40 => {
                app.act(Act::ClearStudy);
                app.act(Act::Layout(2, 2));
                for i in 0..4 {
                    app.assign_to(i, A);
                    app.set_slice_in(i, 0);
                }
                self.wait();
                self.next();
            }
            41 => {
                app.activate(0);
                tool(app, Kind::Length);
                draw(app, 0, (100.0, 100.0), (300.0, 100.0));
                let before = list(app, 0);
                let jobs = app.roi_submitted;
                let groups = app.link.group.len();
                // A pen stroke that starts on a measurement does not move the measurement.
                chord_draw(app, 0, (200.0, 100.0), (200.0, 300.0));
                self.check(
                    "Ctrl+Shift draws with the pen; measurement, ROI job and group are unchanged",
                    app.ink_in(0).len() == 1
                        && app.ink_in(0)[0].len() > 1
                        && list(app, 0) == before
                        && app.roi_submitted == jobs
                        && app.link.group.len() == groups
                        && app.ink_in(1).is_empty(),
                );
                let slices: Vec<usize> = app.panes.iter().map(|p| p.slice).collect();
                chord_draw(app, 0, (50.0, 50.0), (50.0, 50.0));
                chord_draw(app, 0, (50.0, 50.0), (50.0, 50.0));
                self.check(
                    "a fast second pen press does not maximize and does not go to the patient point",
                    app.maximized.is_none()
                        && app.panes.iter().map(|p| p.slice).collect::<Vec<_>>() == slices
                        && app.ink_in(0).len() == 3,
                );
                chord_draw(app, 0, (-30.0, 100.0), (200.0, 200.0));
                self.check(
                    "a pen stroke that starts outside the image opens no stroke",
                    app.ink_in(0).len() == 3,
                );
                // Drawing stops when the modifier is released.
                app.set_modifiers(ModifiersState::CONTROL | ModifiersState::SHIFT);
                let start = at(app, 0, (100.0, 200.0));
                press(app, Button::Left, start);
                app.set_modifiers(ModifiersState::CONTROL);
                let to = at(app, 0, (300.0, 300.0));
                app.cursor = to;
                app.drag_to(to);
                self.check(
                    "the pen stops when Shift is released",
                    !app.inking() && app.ink_in(0).last().is_some_and(|s| s.len() == 1),
                );
                app.release(Button::Left);
                app.set_modifiers(ModifiersState::CONTROL | ModifiersState::SHIFT);
                press(app, Button::Left, start);
                app.focus_lost();
                app.cursor = to;
                app.drag_to(to);
                self.check(
                    "focus loss stops the pen",
                    !app.inking() && app.ink_in(0).last().is_some_and(|s| s.len() == 1),
                );
                app.release(Button::Left);
                chord(app, "z");
                self.check(
                    "Ctrl+Z undoes the measurement and leaves the stroke alone",
                    list(app, 0).is_empty() && app.ink_in(0).len() == 5,
                );
                for n in 0..140 {
                    let y = 10.0 + f64::from(n) * 2.0;
                    chord_draw(app, 0, (20.0, y), (40.0, y));
                }
                self.check("at most 128 strokes", app.ink_in(0).len() == 128);
                app.toggle_maximize(0);
                app.toggle_maximize(0);
                app.act(Act::ClearStudy);
                self.check(
                    "maximize / restore and clear all keep the stroke",
                    app.ink_in(0).len() == 128,
                );
                tap(app, NamedKey::Delete);
                self.check("Delete removes the stroke", app.ink_in(0).is_empty());
                chord_draw(app, 0, (100.0, 100.0), (200.0, 200.0));
                chord_draw(app, 1, (100.0, 100.0), (200.0, 200.0));
                wheel(app, 0, 1);
                self.check(
                    "a slice request deletes the stroke of that pane only",
                    app.ink_in(0).is_empty(),
                );
                wheel(app, 0, -1);
                self.wait();
                self.next();
            }
            42 => {
                self.check(
                    "the stroke does not come back on return; it stays in the other pane",
                    app.ink_in(0).is_empty() && app.ink_in(1).len() == 1,
                );
                app.assign_to(1, B);
                self.check(
                    "a series change deletes the stroke",
                    app.ink_in(1).is_empty(),
                );
                app.activate(0);
                self.wait();
                self.next();
            }
            // Label placement: 1, 4, 12 nearby measurements; 1×1, 2×2, 3×3; zoom.
            43 => {
                let (rows, cols) = [(1, 1), (2, 2), (3, 3)][self.variant / 3];
                app.act(Act::ClearStudy);
                app.act(Act::Layout(rows, cols));
                for i in 0..rows * cols {
                    app.assign_to(i, A);
                    app.set_slice_in(i, 0);
                }
                app.activate(0);
                self.wait();
                self.next();
            }
            44 => {
                let count = [1, 4, 12][self.variant % 3];
                for n in 0..count {
                    tool(app, Kind::Length);
                    let y = 200.0 + f64::from(n) * 3.0;
                    draw(app, 0, (150.0, y), (260.0, y));
                }
                self.wait();
                self.next();
            }
            45 => {
                let count = [1, 4, 12][self.variant % 3];
                let size = [1, 4, 9][self.variant / 3];
                let labels = app.labels_in(0);
                let pane = app.panes[0].id;
                let blocked = app.label_obstacles.get(&pane).cloned().unwrap_or_default();
                let full: Vec<egui::Rect> =
                    labels.iter().filter(|l| l.full).map(|l| l.rect).collect();
                let mut overlaps = 0;
                for (i, a) in full.iter().enumerate() {
                    overlaps += full[i + 1..]
                        .iter()
                        .chain(&blocked)
                        .filter(|b| crate::label::overlaps(*a, **b))
                        .count();
                }
                self.number(
                    format!("etiket_{size}bolme_{count}_yer_yok"),
                    (labels.len() - full.len()) as f64,
                );
                self.check(
                    format!("{size} pane {count} labels: 0 overlaps of corner text and labels"),
                    labels.len() == count && overlaps == 0 && !blocked.is_empty(),
                );
                self.variant += 1;
                if self.variant < 9 {
                    self.goto(43);
                } else {
                    self.variant = 0;
                    self.single(app, A);
                    self.next();
                }
            }
            46 => {
                app.act(Act::ClearStudy);
                for n in 0..3 {
                    tool(app, Kind::Length);
                    let y = 200.0 + f64::from(n) * 3.0;
                    draw(app, 0, (150.0, y), (260.0, y));
                }
                self.wait();
                self.next();
            }
            47 => {
                let before = list(app, 0);
                let laid = app.label_layouts.get();
                let now = counters(app);
                for _ in 0..50 {
                    let _ = app.labels_in(0);
                }
                self.check(
                    "the placement is not recomputed in the same state",
                    app.label_layouts.get() == laid,
                );
                let id = before[1].id;
                let from = app.label_center(0, id).unwrap_or((-1.0, -1.0));
                let shown = app
                    .labels_in(0)
                    .into_iter()
                    .find(|l| l.id == id)
                    .map(|l| l.rect);
                app.set_modifiers(ModifiersState::CONTROL);
                press(app, Button::Left, from);
                let to = (from.0 + 30.0, from.1 + 30.0);
                app.cursor = to;
                app.drag_to(to);
                let moved = app
                    .labels_in(0)
                    .into_iter()
                    .find(|l| l.id == id)
                    .map(|l| l.rect);
                let ppp = app.pixels_per_point();
                self.check(
                    "an automatically placed label is dragged from where it appears",
                    shown.zip(moved).is_some_and(|(a, b)| {
                        let want = (30.0 / ppp) as f32;
                        (b.min.x - a.min.x - want).abs() < 1.0
                            && (b.min.y - a.min.y - want).abs() < 1.0
                    }),
                );
                tap(app, NamedKey::Escape);
                app.set_modifiers(ModifiersState::empty());
                app.release(Button::Left);
                let after: Vec<Measurement> = list(app, 0);
                self.check(
                    "Esc puts the label back, and the body is unchanged",
                    after
                        .iter()
                        .zip(&before)
                        .all(|(a, b)| a.points == b.points && a.label_offset == b.label_offset),
                );
                ctrl_drag(app, from, to);
                let manual = app
                    .labels_in(0)
                    .into_iter()
                    .find(|l| l.id == id)
                    .map(|l| l.rect);
                tool(app, Kind::Length);
                draw(app, 0, (150.0, 215.0), (260.0, 215.0));
                self.check(
                    "a manually placed label does not move with a new measurement",
                    app.labels_in(0)
                        .into_iter()
                        .find(|l| l.id == id)
                        .map(|l| l.rect)
                        == manual,
                );
                self.check(
                    "label placement requests no decode, upload or ROI job",
                    counters(app).decodes == now.decodes && counters(app).uploads == now.uploads,
                );
                app.act(Act::ClearStudy);
                self.next();
            }
            // ROI membership is independent of the view: the same image points with a different
            // window, inversion, zoom, pan and 175% scale.
            48 => {
                app.act(Act::ClearStudy);
                self.single(app, A);
                self.next();
            }
            49 => {
                invariance_roi(app);
                self.wait();
                self.next();
            }
            50 => {
                let look = &mut app.panes[0].look;
                look.window_level = Some((-200.0, 900.0));
                look.view.zoom = 1.6;
                look.view.pan = (23.0, -17.0);
                app.act(Act::Invert);
                app.ctx.set_zoom_factor(1.75);
                self.wait();
                self.next();
            }
            51 => {
                invariance_roi(app);
                self.wait();
                self.next();
            }
            52 => {
                let all = list(app, 0);
                for m in &all {
                    println!("unchanged {:?} {:?}", m.points, m.stats);
                }
                let same = all.len() == 4
                    && all[..2]
                        .iter()
                        .zip(&all[2..])
                        .all(|(a, b)| matches!(a.stats, RoiState::Done(..)) && a.stats == b.stats);
                self.check(
                    "ROI membership is the same with window, inversion, zoom, pan and 175% scale",
                    same && app.pixels_per_point() > 1.5,
                );
                let labels = app.labels_in(0);
                let blocked = app
                    .label_obstacles
                    .get(&app.panes[0].id)
                    .cloned()
                    .unwrap_or_default();
                let overlaps = labels
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.full)
                    .map(|(i, a)| {
                        labels[i + 1..]
                            .iter()
                            .filter(|b| b.full)
                            .map(|b| b.rect)
                            .chain(blocked.iter().copied())
                            .filter(|b| crate::label::overlaps(a.rect, *b))
                            .count()
                    })
                    .sum::<usize>();
                self.check("0 label overlaps at 175% scale", overlaps == 0);
                app.ctx.set_zoom_factor(1.0);
                app.panes[0].look = Default::default();
                app.act(Act::ClearStudy);
                self.next();
            }
            53 => {
                tool(app, Kind::Length);
                draw(app, 0, (10.0, 10.0), (60.0, 10.0));
                self.check("the limit is per image", list(app, 0).len() == 1);
                app.act(Act::ClearStudy);
                self.check("the whole study is cleared", app.measures.total() == 0);
                tool(app, Kind::Rectangle);
                draw(app, 0, (10.0, 10.0), (60.0, 60.0));
                app.close_study();
                self.check(
                    "closing the study releases the measurements",
                    app.measures.total() == 0,
                );
                self.next();
            }
            _ => {
                self.check("measurement checks finished", true);
                self.finish(app);
            }
        }
    }

    /// Screenshot scenes.
    pub(super) fn measure_show(&mut self, app: &mut App) -> ControlFlow {
        let name = self.show.clone().unwrap_or_default();
        if name == "ui" {
            return self.ui_shots(app);
        }
        if let Some(phase) = name.strip_prefix("settings:") {
            return self.settings_shots(app, phase);
        }
        let planes = name == "3x3";
        match self.step {
            0 => self.open(
                app,
                if planes {
                    fixture::planes()
                } else {
                    fixture::measure()
                },
            ),
            1 => {
                if planes {
                    app.act(Act::Layout(3, 3));
                    for (i, series) in [0, 2, 3, 1, 4, 5, 2, 3, 0].into_iter().enumerate() {
                        app.assign_to(i, series);
                        app.set_slice_in(i, [10, 16, 12, 2, 2, 2, 20, 8, 10][i]);
                    }
                    app.activate(0);
                } else if name == "shared" {
                    app.act(Act::Layout(2, 2));
                    for i in 0..4 {
                        app.assign_to(i, A);
                        app.set_slice_in(i, 0);
                    }
                } else {
                    self.single(app, A);
                }
                self.wait();
                self.next();
            }
            2 => {
                app.act(Act::ReturnToScroll);
                match name.as_str() {
                    // Nearby and near-corner measurements: the same scene before and after label
                    // overlap handling.
                    "dense" => {
                        for n in 0..4 {
                            tool(app, Kind::Length);
                            let y = 200.0 + f64::from(n) * 6.0;
                            draw(app, 0, (150.0, y), (260.0, y));
                        }
                        for (a, b) in [
                            ((300.0, 180.0), (360.0, 240.0)),
                            ((370.0, 190.0), (430.0, 250.0)),
                            ((390.0, 420.0), (505.0, 500.0)),
                        ] {
                            tool(app, Kind::Rectangle);
                            draw(app, 0, a, b);
                        }
                        tool(app, Kind::Length);
                        draw(app, 0, (10.0, 10.0), (60.0, 14.0));
                    }
                    "ellipse" => {
                        tool(app, Kind::Ellipse);
                        draw(app, 0, (150.0, 120.0), (380.0, 300.0));
                    }
                    "polygon" => {
                        tool(app, Kind::Polygon);
                        for p in [
                            (150.0, 140.0),
                            (370.0, 130.0),
                            (330.0, 260.0),
                            (390.0, 360.0),
                            (170.0, 380.0),
                            (250.0, 260.0),
                        ] {
                            click_at(app, 0, p);
                        }
                        tap(app, NamedKey::Enter);
                    }
                    "ink" => {
                        tool(app, Kind::Length);
                        draw(app, 0, (150.0, 300.0), (350.0, 300.0));
                        app.set_modifiers(ModifiersState::CONTROL | ModifiersState::SHIFT);
                        for stroke in [(170.0, 170.0, 70.0), (320.0, 190.0, 45.0)] {
                            let (cx, cy, r) = stroke;
                            let point = |i: i32| {
                                let a = f64::from(i) * std::f64::consts::TAU / 48.0;
                                (cx + r * a.cos(), cy + r * 0.7 * a.sin())
                            };
                            let start = at(app, 0, point(0));
                            press(app, Button::Left, start);
                            for i in 1..=46 {
                                let to = at(app, 0, point(i));
                                app.cursor = to;
                                app.drag_to(to);
                            }
                            app.release(Button::Left);
                        }
                        app.set_modifiers(ModifiersState::empty());
                    }
                    "length" => {
                        tool(app, Kind::Length);
                        draw(app, 0, (150.0, 150.0), (310.0, 210.0));
                        draw(app, 0, (150.0, 300.0), (350.0, 300.0));
                    }
                    "angle" => {
                        tool(app, Kind::Angle);
                        for p in [(330.0, 180.0), (180.0, 260.0), (330.0, 340.0)] {
                            click_at(app, 0, p);
                        }
                    }
                    "cobb" => {
                        tool(app, Kind::Cobb);
                        for p in [
                            (140.0, 160.0),
                            (370.0, 190.0),
                            (150.0, 350.0),
                            (360.0, 300.0),
                        ] {
                            click_at(app, 0, p);
                        }
                    }
                    "roi" => {
                        tool(app, Kind::Ellipse);
                        draw(app, 0, (60.0, 80.0), (220.0, 160.0));
                        tool(app, Kind::Rectangle);
                        draw(app, 0, (300.0, 80.0), (440.0, 160.0));
                        tool(app, Kind::Polygon);
                        for p in [
                            (100.0, 300.0),
                            (220.0, 280.0),
                            (250.0, 380.0),
                            (130.0, 400.0),
                        ] {
                            click_at(app, 0, p);
                        }
                        tap(app, NamedKey::Enter);
                        tool(app, Kind::RectMark);
                        draw(app, 0, (320.0, 300.0), (400.0, 340.0));
                        tool(app, Kind::OvalMark);
                        draw(app, 0, (300.0, 390.0), (440.0, 440.0));
                    }
                    _ => {
                        app.activate(0);
                        tool(app, Kind::Length);
                        let (w, _) = app.panes[0].shown.as_ref().map_or((128.0, 128.0), |s| {
                            (f64::from(s.columns), f64::from(s.rows))
                        });
                        draw(app, 0, (w * 0.25, w * 0.3), (w * 0.7, w * 0.45));
                        tool(app, Kind::Ellipse);
                        draw(app, 0, (w * 0.3, w * 0.55), (w * 0.65, w * 0.8));
                    }
                }
                app.act(Act::Tool(Tool::Scroll));
                app.act(Act::ReturnToScroll);
                self.wait();
                self.next();
            }
            3 => {
                if computed(app) {
                    app.redraw();
                    println!("ready");
                    self.next();
                }
            }
            _ => return ControlFlow::Wait,
        }
        ControlFlow::wait_duration(Duration::from_millis(1))
    }
}

const SIDES: [usize; 3] = [512, 2048, 4096];
const SHAPES: [&str; 4] = [
    "kucuk-dikdortgen",
    "tam-dikdortgen",
    "tam-elips",
    "tam-poligon-64",
];
const SAMPLES: usize = 15;
const LOADS: [&str; 4] = ["64x4", "256_farkli", "256_ayni", "iptal_sonrasi"];

fn bench_draw(app: &mut App, side: usize, shape: usize) {
    let s = side as f64;
    match shape {
        0 => {
            tool(app, Kind::Rectangle);
            draw(app, 0, (s * 0.4, s * 0.4), (s * 0.4 + 64.0, s * 0.4 + 32.0));
        }
        1 => {
            tool(app, Kind::Rectangle);
            draw(app, 0, (0.5, 0.5), (s - 0.5, s - 0.5));
        }
        2 => {
            tool(app, Kind::Ellipse);
            draw(app, 0, (0.5, 0.5), (s - 0.5, s - 0.5));
        }
        _ => {
            tool(app, Kind::Polygon);
            for n in 0..64 {
                let a = f64::from(n) * std::f64::consts::TAU / 64.0;
                let r = s / 2.0 - 1.0;
                click_at(app, 0, (s / 2.0 + r * a.cos(), s / 2.0 + r * a.sin()));
            }
            tap(app, NamedKey::Enter);
        }
    }
}

impl GridCheck {
    fn percentiles(&mut self, prefix: &str) {
        for (name, values) in [
            ("hesap", std::mem::take(&mut self.latency)),
            ("kuyruk_sonuc", std::mem::take(&mut self.result)),
            ("kuyruk_sunum", std::mem::take(&mut self.visible)),
        ] {
            if values.is_empty() {
                continue;
            }
            self.number(
                format!("{prefix}_{name}_p50_ms"),
                super::percentile(&values, 0.5),
            );
            self.number(
                format!("{prefix}_{name}_p95_ms"),
                super::percentile(&values, 0.95),
            );
            self.number(format!("{prefix}_{name}_ornek"), values.len() as f64);
        }
    }

    pub(super) fn measure_bench_step(&mut self, app: &mut App) {
        let side = SIDES[(self.case / SHAPES.len()).min(SIDES.len() - 1)];
        let shape = self.case % SHAPES.len();
        match self.step {
            // A new study per size.
            0 => {
                self.step = 1;
                match fixture::measure_large(side) {
                    Ok(dir) => {
                        app.path_text = dir.path().display().to_string();
                        self.files = Some(dir);
                        app.act(Act::OpenPath);
                        self.wait();
                    }
                    Err(e) => {
                        self.check(format!("the fixture could not be written: {e}"), false);
                        self.finish(app);
                    }
                }
                self.n = 0;
            }
            1 => {
                app.act(Act::Layout(1, 1));
                app.assign_to(0, A);
                self.wait();
                self.next();
            }
            2 => {
                self.before = Some(counters(app));
                self.sources = app.roi_sources;
                self.thumbs = app.thumbs_made;
                self.variant = 0;
                self.goto(3);
            }
            3 => {
                app.act(Act::ClearStudy);
                bench_draw(app, side, shape);
                (self.step, self.since) = (4, Instant::now());
            }
            4 => {
                if !computed(app) {
                    return;
                }
                self.check_quiet(
                    app.measurements_in(0)
                        .last()
                        .is_some_and(|m| matches!(m.stats, RoiState::Done(..))),
                    "bench ROI result",
                );
                self.wait();
                self.step = 5;
            }
            5 => {
                if let Some(t) = app.roi_log.last().copied() {
                    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
                    self.latency.push(ms(t.compute));
                    self.result.push(ms(t.total));
                    self.visible.push(ms(t.total + t.applied.elapsed()));
                }
                self.n += 1;
                if self.n < SAMPLES {
                    self.step = 3;
                    return;
                }
                let prefix = format!("roi_{side}_{}", SHAPES[shape]);
                self.percentiles(&prefix);
                let now = counters(app);
                let before = self.before.unwrap_or(now);
                // The ROI job's own raw frame source; the engine-wide decode count is separate (it
                // includes the main frame, prefetch and thumbnails).
                for (i, name) in ["elde", "onbellek", "decode"].into_iter().enumerate() {
                    self.number(
                        format!("{prefix}_roi_kare_{name}"),
                        (app.roi_sources[i] - self.sources[i]) as f64,
                    );
                }
                self.number(
                    format!("{prefix}_kucuk_resim"),
                    (app.thumbs_made - self.thumbs) as f64,
                );
                self.number(
                    format!("{prefix}_son_karedan_beri_motor_decode"),
                    (app.roi_decodes.saturating_sub(before.decodes)) as f64,
                );
                self.number(
                    format!("{prefix}_ek_yukleme"),
                    (now.uploads - before.uploads) as f64,
                );
                self.number(
                    format!("{prefix}_ek_gpu_cizim"),
                    (now.draws - before.draws) as f64,
                );
                self.case += 1;
                if !self.case.is_multiple_of(SHAPES.len()) {
                    self.goto(2);
                } else {
                    self.goto(6);
                }
            }
            // Large ROI loads per size, with a single small ROI newly visible among them. 0: the
            // same 64 shapes × 4; 1: all different; 2: all the same; 3: after a bulk cancel.
            6 => {
                let side = SIDES[self.case / SHAPES.len() - 1];
                app.act(Act::ClearStudy);
                let tag = format!("roi_{side}_{}", LOADS[self.variant]);
                self.number(format!("{tag}_once_rezerve"), app.reserved() as f64);
                self.started = Instant::now();
                for n in 0..LIMIT - 1 {
                    let o = match self.variant {
                        0 => (n % 64) as f64 * 0.25,
                        1 | 3 => n as f64 * 0.0625,
                        _ => 0.0,
                    };
                    tool(app, Kind::Rectangle);
                    draw(
                        app,
                        0,
                        (0.5 + o, 0.5 + o),
                        (side as f64 - 0.5, side as f64 - 0.5),
                    );
                }
                self.number(
                    format!("{tag}_kuyruga_verme_ms"),
                    self.started.elapsed().as_secs_f64() * 1000.0,
                );
                if self.variant == 3 {
                    app.act(Act::ClearStudy);
                    self.started = Instant::now();
                }
                bench_draw(app, side, 0);
                self.probe = Some(Instant::now());
                self.goto(7);
            }
            7 => {
                let side = SIDES[self.case / SHAPES.len() - 1];
                let tag = format!("roi_{side}_{}", LOADS[self.variant]);
                let all = app.measurements_in(0);
                if let Some(since) = self.probe
                    && all
                        .last()
                        .is_some_and(|m| matches!(m.stats, RoiState::Done(..)))
                {
                    self.probe = None;
                    self.number(
                        format!("{tag}_yeni_kucuk_roi_ms"),
                        since.elapsed().as_secs_f64() * 1000.0,
                    );
                }
                // Full-area 4096² scans can exceed the step limit; their own limit is 600 s.
                if (self.probe.is_some() || !computed(app))
                    && self.started.elapsed() < Duration::from_secs(600)
                {
                    self.since = Instant::now();
                    return;
                }
                let all = app.measurements_in(0);
                let want = if self.variant == 3 { 1 } else { LIMIT };
                let ok =
                    all.len() == want && all.iter().all(|m| matches!(m.stats, RoiState::Done(..)));
                self.check(format!("{side}: {} completed", LOADS[self.variant]), ok);
                self.number(
                    format!("{tag}_toplam_ms"),
                    self.started.elapsed().as_secs_f64() * 1000.0,
                );
                self.number(format!("{tag}_sonra_rezerve"), app.reserved() as f64);
                app.act(Act::ClearStudy);
                self.variant += 1;
                if self.variant < LOADS.len() {
                    self.goto(6);
                } else if self.case < SIDES.len() * SHAPES.len() {
                    self.goto(0);
                } else {
                    self.goto(8);
                }
            }
            // 4 panes with the same frame and a single active ROI in 3×3 (512²).
            8 => {
                self.case = 0;
                match fixture::measure() {
                    Ok(dir) => {
                        app.path_text = dir.path().display().to_string();
                        self.files = Some(dir);
                        app.act(Act::OpenPath);
                        self.wait();
                        self.next();
                    }
                    Err(e) => {
                        self.check(format!("the fixture could not be written: {e}"), false);
                        self.finish(app);
                    }
                }
            }
            9 | 13 => {
                let wide = if self.step == 9 { 2 } else { 3 };
                app.act(Act::Layout(wide, wide));
                for i in 0..wide * wide {
                    app.assign_to(i, A);
                    app.set_slice_in(i, 0);
                }
                app.activate(0);
                self.wait();
                self.next();
            }
            10 | 14 => {
                self.before = Some(counters(app));
                self.n = 0;
                self.goto(self.step + 1);
            }
            11 | 15 => {
                app.act(Act::ClearStudy);
                tool(app, Kind::Ellipse);
                draw(app, 0, (60.0, 60.0), (450.0, 450.0));
                (self.step, self.since) = (self.step + 1, Instant::now());
            }
            12 | 16 => {
                if !computed(app) {
                    return;
                }
                if let Some(t) = app.roi_log.last().copied() {
                    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
                    self.latency.push(ms(t.compute));
                    self.result.push(ms(t.total));
                }
                self.n += 1;
                if self.n < SAMPLES {
                    self.step -= 1;
                    return;
                }
                let prefix = if self.step == 12 { "dort_bolme" } else { "3x3" };
                self.percentiles(prefix);
                // Overlay change only: the label is moved 100 times and every frame is presented.
                self.n = 0;
                self.before = Some(counters(app));
                self.goto(if self.step == 12 { 17 } else { 18 });
            }
            17 | 18 => {
                if self.n > 0 {
                    self.latency
                        .push(self.started.elapsed().as_secs_f64() * 1000.0);
                }
                let id = app.measurements_in(0).last().map_or(0, |m| m.id);
                if self.n < 100 {
                    if let Some(label) = app.label_center(0, id) {
                        let d = if self.n.is_multiple_of(2) { 3.0 } else { -3.0 };
                        self.started = Instant::now();
                        ctrl_drag(app, label, (label.0 + d, label.1));
                    }
                    self.n += 1;
                    let n = self.n;
                    self.wait();
                    self.n = n;
                    return;
                }
                let prefix = if self.step == 17 { "dort_bolme" } else { "3x3" };
                self.percentiles(&format!("{prefix}_etiket_tasima_sunum"));
                let now = counters(app);
                let before = self.before.unwrap_or(now);
                self.check(
                    format!("{prefix}: an overlay change requests no decode, upload or pixel draw"),
                    now.decodes == before.decodes
                        && now.uploads == before.uploads
                        && now.draws == before.draws,
                );
                if self.step == 17 {
                    self.goto(13);
                } else {
                    (self.before, self.jobs) = (Some(counters(app)), app.roi_submitted);
                    self.goto(19);
                }
            }
            // W/L changes 100 times: there must be no ROI job, decode or raw upload.
            19 => {
                if self.n > 0 {
                    self.latency
                        .push(self.started.elapsed().as_secs_f64() * 1000.0);
                }
                if self.n < 100 {
                    let c = center(app, 0);
                    let d = if self.n.is_multiple_of(2) {
                        12.0
                    } else {
                        -12.0
                    };
                    self.started = Instant::now();
                    drag(app, Button::Right, c, (c.0 + d, c.1));
                    let n = self.n + 1;
                    self.wait();
                    self.n = n;
                    return;
                }
                self.percentiles("3x3_wl_sunum");
                let now = counters(app);
                let before = self.before.unwrap_or(now);
                self.number("3x3_wl_ek_decode", (now.decodes - before.decodes) as f64);
                self.number("3x3_wl_ek_yukleme", (now.uploads - before.uploads) as f64);
                self.check(
                    "W/L requests no decode, raw upload or ROI job",
                    now.decodes == before.decodes
                        && now.uploads == before.uploads
                        && app.roi_submitted == self.jobs,
                );
                self.goto(20);
            }
            _ => {
                if let Some(s) = app.gpu_stats {
                    self.number("gpu_tepe_bayt", s.gpu_peak as f64);
                    self.number("gpu_son_bayt", s.gpu_reserved as f64);
                }
                self.finish(app);
            }
        }
    }

    fn check_quiet(&mut self, ok: bool, name: &str) {
        if !ok {
            self.check(name, false);
        }
    }
}
