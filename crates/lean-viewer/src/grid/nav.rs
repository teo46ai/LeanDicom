//! Navigation checks (`--nav-smoke`) and their visible scenes (`--nav-show`). Inputs are fed to the
//! application's event handlers (NOT the operating-system mouse). The expected coordinates are
//! computed by hand from the definition of the fixture; the production geometry transform is not
//! called.
//!
//! Fixture (mm): AX1 z = 40 − i; AX5 z = 40 − 5i; SAG x = 62 − 2i; COR y = 2i. Pixels are 0.5 mm,
//! the COR row 0.8 mm. A canvas coordinate is a pixel edge: canvas = mm / spacing + 0.5.

use std::time::Instant;

use winit::event::MouseScrollDelta;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{Counters, GridCheck, capture, center, click, counters, quad_of, state};
use crate::app::{Act, App};
use crate::fixture;
use crate::input::Button;

const AX1: usize = 0;
const AX5: usize = 1;
const SAG: usize = 2;
const COR: usize = 3;
const FOR2: usize = 5;
/// Pane → series and start slice in the 2×2 scene.
const SCENE: [(usize, usize); 4] = [(AX1, 10), (SAG, 16), (COR, 12), (AX5, 2)];
/// Pane numbers: axial 1 mm, sagittal, coronal, axial 5 mm.
const P_AX: usize = 0;
const P_SAG: usize = 1;
const P_COR: usize = 2;
const P_THICK: usize = 3;

fn slices(app: &App) -> [usize; 4] {
    std::array::from_fn(|i| app.panes[i].slice)
}

fn close(a: [(f64, f64); 2], b: [(f64, f64); 2]) -> bool {
    let near = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).abs() < 1e-6 && (p.1 - q.1).abs() < 1e-6;
    (near(a[0], b[0]) && near(a[1], b[1])) || (near(a[0], b[1]) && near(a[1], b[0]))
}

fn line(app: &App, i: usize, want: [(f64, f64); 2]) -> bool {
    app.overlay_in(i).line.is_some_and(|l| close(l, want))
}

fn no_line(app: &App, i: usize) -> bool {
    app.overlay_in(i).line.is_none()
}

/// Window position of a canvas point in the pane's image (128² fixture).
fn at(app: &App, i: usize, canvas: (f64, f64)) -> (f64, f64) {
    let Some((r, _)) = quad_of(app, i) else {
        return (-1.0, -1.0);
    };
    (r.x + canvas.0 / 128.0 * r.w, r.y + canvas.1 / 128.0 * r.h)
}

/// `steps > 0`: next slice (wheel down).
fn wheel(app: &mut App, i: usize, steps: i32) {
    app.cursor = center(app, i);
    for _ in 0..steps.abs() {
        app.wheel_event(MouseScrollDelta::LineDelta(0.0, -steps.signum() as f32));
    }
}

fn tap(app: &mut App, key: NamedKey) {
    app.key(&Key::Named(key), false);
}

fn letter(app: &mut App, c: &str) {
    app.key(&Key::Character(c.into()), false);
}

fn modified_click(app: &mut App, modifiers: ModifiersState, point: (f64, f64)) {
    app.set_modifiers(modifiers);
    app.cursor = point;
    click(app, Button::Left);
    app.set_modifiers(ModifiersState::empty());
}

fn drag(app: &mut App, modifiers: ModifiersState, from: (f64, f64), to: (f64, f64)) {
    app.set_modifiers(modifiers);
    app.cursor = from;
    app.press(Button::Left);
    app.cursor = to;
    app.drag_to(to);
    app.release(Button::Left);
    app.set_modifiers(ModifiersState::empty());
}

/// Sets up the scene: 2×2, four planes, fixed slices, the axial pane active.
fn arrange(app: &mut App) {
    app.act(Act::Layout(2, 2));
    for (i, (series, _)) in SCENE.into_iter().enumerate() {
        app.assign_to(i, series);
    }
    for (i, (_, slice)) in SCENE.into_iter().enumerate() {
        app.set_slice_in(i, slice as i64);
    }
    app.activate(P_AX);
}

/// 3×3: axial 1 mm, sagittal, coronal, axial 5 mm, oblique, another frame, sagittal, coronal,
/// axial.
const NINE: [(usize, usize); 9] = [
    (AX1, 10),
    (SAG, 16),
    (COR, 12),
    (AX5, 2),
    (4, 2),
    (FOR2, 2),
    (SAG, 20),
    (COR, 8),
    (AX1, 14),
];
/// Panes in the same family as the active axial pane (the 30° oblique series is in the axial family
/// too).
const AXIALS: [usize; 5] = [0, 3, 4, 5, 8];
const TIMED: usize = 40;

fn all(app: &App) -> [usize; 9] {
    std::array::from_fn(|i| app.panes[i].slice)
}

fn displayed(app: &App) -> bool {
    app.panes.iter().enumerate().all(|(i, p)| {
        !app.visible(i)
            || p.shown
                .as_ref()
                .is_some_and(|s| s.request.slice == p.slice && s.request.series == p.series)
    })
}

impl GridCheck {
    /// 3×3 navigation and the presentation of the last correct member of the group.
    fn nine_step(&mut self, app: &mut App) {
        match self.step {
            16 => {
                app.act(Act::Layout(3, 3));
                for (i, (series, _)) in NINE.into_iter().enumerate() {
                    app.assign_to(i, series);
                }
                for (i, (_, slice)) in NINE.into_iter().enumerate() {
                    app.set_slice_in(i, slice as i64);
                }
                app.activate(0);
                if !app.link.sync {
                    tap(app, NamedKey::Tab);
                }
                if !app.link.lines {
                    letter(app, "l");
                }
                self.wait();
                self.next();
            }
            17 => {
                self.check("3×3 start", all(app) == NINE.map(|p| p.1) && displayed(app));
                wheel(app, 0, 1);
                self.check(
                    "3×3 Tab: the same family together, the others fixed",
                    all(app) == [11, 16, 12, 3, 3, 3, 20, 8, 15],
                );
                self.wait();
                self.next();
            }
            18 => {
                self.check("3×3 sync frames on screen", displayed(app));
                for i in [0, 1, 8] {
                    let point = center(app, i);
                    modified_click(app, ModifiersState::CONTROL, point);
                }
                app.activate(0);
                wheel(app, 0, 1);
                self.check(
                    "3×3 Ctrl subgroup: only members of the same family",
                    all(app) == [12, 16, 12, 3, 3, 3, 20, 8, 16] && app.link.group.len() == 3,
                );
                self.wait();
                self.next();
            }
            19 => {
                self.check("3×3 has lines", app.overlay_in(1).line.is_some());
                letter(app, "l");
                self.check("3×3 L turns them off", app.overlay_in(1).line.is_none());
                letter(app, "l");
                let (a, b) = (at(app, 0, (20.0, 30.0)), at(app, 0, (70.0, 90.0)));
                drag(app, ModifiersState::ALT, a, b);
                let chosen = app.link.region;
                letter(app, "l");
                letter(app, "l");
                tap(app, NamedKey::Tab);
                tap(app, NamedKey::Tab);
                self.check(
                    "3×3 the Alt region survives L and Tab",
                    chosen.is_some() && app.link.region == chosen,
                );
                let point = at(app, 0, (45.0, 29.0));
                modified_click(app, ModifiersState::SHIFT, point);
                // x = 22.25 → SAG 20; y = 14.25 → COR 7; z = 28 → AX5 2, oblique 2; the other frame
                // is fixed.
                self.check(
                    "3×3 Shift patient point",
                    all(app) == [12, 20, 7, 2, 2, 3, 20, 7, 12],
                );
                self.check("3×3 Shift clears the group", app.link.group.is_empty());
                self.wait();
                self.next();
            }
            20 => {
                self.check("3×3 the point frames are on screen", displayed(app));
                let before = all(app);
                app.toggle_maximize(4);
                app.toggle_maximize(4);
                self.check(
                    "3×3 maximize / restore keeps the slices",
                    all(app) == before,
                );
                // Late response: the result of the old slice is held, the new one is requested, and
                // they are delivered in reverse order.
                app.hold = Some(Default::default());
                wheel(app, 0, 1);
                self.gap = 0.0;
                self.next();
                self.since = Instant::now();
            }
            21 => {
                if app.hold.as_ref().is_none_or(|h| h.len() < AXIALS.len()) {
                    return;
                }
                let old = app.hold.take().unwrap_or_default();
                app.hold = Some(Default::default());
                self.stale = old;
                wheel(app, 0, 1);
                self.next();
            }
            22 => {
                if app.hold.as_ref().is_none_or(|h| h.len() < AXIALS.len()) {
                    return;
                }
                let new = app.hold.take().unwrap_or_default();
                let stale = std::mem::take(&mut self.stale);
                let want = all(app);
                for result in new.into_iter().chain(stale) {
                    app.frame(result);
                }
                self.check(
                    "3×3 a late old frame is not published",
                    all(app) == want && displayed(app),
                );
                app.activate(0);
                self.n = 0;
                self.latency.clear();
                app.set_slice_in(0, 10);
                for (i, slice) in [(3, 2), (4, 2), (5, 2), (8, 14)] {
                    app.set_slice_in(i, slice);
                }
                self.wait();
                self.next();
            }
            23 => {
                // Input → the present in which the LAST correct member of the group is visible too.
                if self.n > 0 {
                    let down = self.n % 2 == 1;
                    let want = if down {
                        [11, 3, 3, 3, 15]
                    } else {
                        [10, 2, 2, 2, 14]
                    };
                    let ok = AXIALS.iter().zip(want).all(|(&i, w)| {
                        app.panes[i]
                            .shown
                            .as_ref()
                            .is_some_and(|s| s.request.slice == w)
                    });
                    if !ok {
                        self.check(format!("3×3 missing member at step {}", self.n), false);
                    }
                    self.latency
                        .push(self.started.elapsed().as_secs_f64() * 1000.0);
                }
                if self.n < TIMED {
                    let step = if self.n.is_multiple_of(2) { 1 } else { -1 };
                    let n = self.n + 1;
                    self.started = Instant::now();
                    wheel(app, 0, step);
                    self.wait();
                    self.n = n;
                    return;
                }
                let values = std::mem::take(&mut self.latency);
                self.check(
                    "3×3 last-member time: all steps were measured",
                    values.len() == TIMED,
                );
                self.number("3x3_son_uye_sunum_p50_ms", super::percentile(&values, 0.5));
                self.number("3x3_son_uye_sunum_p95_ms", super::percentile(&values, 0.95));
                self.number("3x3_son_uye_ornek", values.len() as f64);
                self.finish(app);
            }
            _ => self.finish(app),
        }
    }

    pub(super) fn nav_show(&mut self, app: &mut App) -> winit::event_loop::ControlFlow {
        let name = self.show.clone().unwrap_or_default();
        match self.step {
            0 => self.open(app, fixture::planes()),
            1 => {
                if name == "3x3" {
                    app.act(Act::Layout(3, 3));
                    for (i, series) in [AX1, SAG, COR, AX5, 4, FOR2, SAG, COR, AX1]
                        .into_iter()
                        .enumerate()
                    {
                        app.assign_to(i, series);
                        app.set_slice_in(i, [10, 16, 12, 2, 2, 2, 20, 8, 14][i]);
                    }
                    app.activate(P_AX);
                } else {
                    arrange(app);
                }
                self.wait();
                self.next();
            }
            2 => {
                match name.as_str() {
                    "group" => {
                        tap(app, NamedKey::Tab);
                        for i in [P_AX, P_THICK] {
                            let point = center(app, i);
                            modified_click(app, ModifiersState::CONTROL, point);
                        }
                        app.activate(P_AX);
                    }
                    "region" => {
                        let (a, b) = (at(app, P_AX, (20.0, 30.0)), at(app, P_AX, (70.0, 90.0)));
                        drag(app, ModifiersState::ALT, a, b);
                    }
                    "point" => {
                        let point = at(app, P_AX, (45.0, 29.0));
                        modified_click(app, ModifiersState::SHIFT, point);
                    }
                    _ => {}
                }
                self.wait();
                self.next();
            }
            3 => {
                println!("ready");
                self.next();
            }
            _ => return winit::event_loop::ControlFlow::Wait,
        }
        winit::event_loop::ControlFlow::wait_duration(std::time::Duration::from_millis(1))
    }

    fn same_work(&mut self, app: &App, before: Counters, name: &str) {
        let now = counters(app);
        self.check(
            format!("{name}: no new decode / upload / draw"),
            (now.decodes, now.uploads, now.draws, now.presenter_uploads)
                == (
                    before.decodes,
                    before.uploads,
                    before.draws,
                    before.presenter_uploads,
                ),
        );
    }

    pub(super) fn nav_step(&mut self, app: &mut App) {
        match self.step {
            0 => self.open(app, fixture::planes()),
            1 => {
                arrange(app);
                self.wait();
                self.next();
            }
            2 => {
                let stacks = app.study.as_ref().map(|s| s.stacks());
                let x = |series: usize, i: usize| {
                    stacks
                        .and_then(|s| s.get(series))
                        .and_then(|s| s.slices.get(i))
                        .and_then(|s| s.plane)
                        .map(|p| p.origin().0)
                };
                let sorted = x(SAG, 0).is_some_and(|o| o.x == 62.0)
                    && x(COR, 0).is_some_and(|o| o.y == 0.0)
                    && x(AX1, 0).is_some_and(|o| o.z == 40.0);
                self.check("the fixture order is as expected", sorted);
                self.check("start slices", slices(app) == [10, 16, 12, 2]);
                self.check(
                    "starts with sync off and lines on",
                    !app.link.sync && app.link.lines,
                );

                // Active axial z = 30: row 10/0.5+0.5 in the sagittal pane, 10/0.8+0.5 in the
                // coronal pane.
                self.check(
                    "P1 line in the sagittal pane",
                    line(app, P_SAG, [(0.0, 20.5), (128.0, 20.5)]),
                );
                self.check(
                    "P1 line in the coronal pane",
                    line(app, P_COR, [(0.0, 13.0), (128.0, 13.0)]),
                );
                self.check(
                    "no line on the source and the same family",
                    no_line(app, P_AX) && no_line(app, P_THICK),
                );
                // Is the turquoise pixel on the expected row on screen.
                let drawn = capture(app).is_some_and(|shot| {
                    let p = at(app, P_SAG, (100.0, 20.5));
                    (-2..=2).any(|dy| {
                        let o = ((p.1 as i64 + dy) as usize * shot.w as usize + p.0 as usize) * 4;
                        shot.rgba.get(o..o + 3).is_some_and(|c| {
                            let (hi, lo) = (c[1], c[0].min(c[2]));
                            hi > 120 && i32::from(hi) - i32::from(lo) > 60
                        })
                    })
                });
                self.check("the line is on the expected row on screen", drawn);
                app.activate(P_SAG);
                // SAG x = 30: column 60.5 in the axial pane; vertical too in the panes that are its
                // own family.
                self.check(
                    "sagittal source: vertical in the axial and coronal panes",
                    line(app, P_AX, [(60.5, 0.0), (60.5, 128.0)])
                        && line(app, P_COR, [(60.5, 0.0), (60.5, 128.0)])
                        && no_line(app, P_SAG),
                );
                app.activate(P_AX);

                let before = counters(app);
                self.before = Some(before);
                for _ in 0..100 {
                    letter(app, "l");
                    let _ = app.overlay_in(P_SAG);
                }
                self.check("L a hundred times: stays on", app.link.lines);
                letter(app, "l");
                self.check(
                    "no line while L is off",
                    no_line(app, P_SAG) && no_line(app, P_COR),
                );
                letter(app, "l");
                self.wait();
                self.next();
            }
            3 => {
                let before = self.before.take().unwrap_or_else(|| counters(app));
                self.same_work(app, before, "L on / off");

                // Alt region: x 9.75..34.75, y 14.75..44.75 mm.
                let before = counters(app);
                let (a, b) = (at(app, P_AX, (70.0, 90.0)), at(app, P_AX, (20.0, 30.0)));
                drag(app, ModifiersState::ALT, a, b);
                let near = |v: f64, w: f64| (v - w).abs() < 1.0;
                let outline = app.overlay_in(P_AX).outline;
                self.check(
                    "Alt: a normalized frame on the source in the reverse direction too",
                    outline.is_some_and(|q| {
                        near(q[0].0, 20.0)
                            && near(q[0].1, 30.0)
                            && near(q[2].0, 70.0)
                            && near(q[2].1, 90.0)
                    }),
                );
                let seg = |i: usize| app.overlay_in(i).highlight;
                let sag = seg(P_SAG).is_some_and(|l| {
                    near(l[0].0.min(l[1].0), 30.0)
                        && near(l[0].0.max(l[1].0), 90.0)
                        && near(l[0].1, 20.5)
                });
                let cor = seg(P_COR).is_some_and(|l| {
                    near(l[0].0.min(l[1].0), 20.0)
                        && near(l[0].0.max(l[1].0), 70.0)
                        && near(l[0].1, 13.0)
                });
                self.check(
                    "Alt: only the selected part in intersecting panes",
                    sag && cor,
                );
                let thick = app.overlay_in(P_THICK).outline;
                self.check(
                    "Alt: the projection in a coplanar pane",
                    thick.is_some_and(|q| near(q[0].0, 20.0) && near(q[2].1, 90.0)),
                );
                app.set_slice_in(P_THICK, 4);
                self.wait();
                self.before = Some(before);
                self.next();
            }
            4 => {
                self.check("Alt: nothing is drawn on a parallel but separate plane", {
                    let o = app.overlay_in(P_THICK);
                    o.outline.is_none() && o.highlight.is_none() && o.line.is_none()
                });
                app.set_slice_in(P_THICK, 2);
                letter(app, "l");
                self.check(
                    "the region is independent while L is off",
                    app.link.region.is_none() || app.overlay_in(P_SAG).highlight.is_some(),
                );
                letter(app, "l");
                wheel(app, P_AX, 1);
                self.check("the wheel clears the region", app.link.region.is_none());
                wheel(app, P_AX, -1);
                let (a, b) = (at(app, P_AX, (20.0, 30.0)), at(app, P_AX, (70.0, 90.0)));
                drag(app, ModifiersState::ALT, a, b);
                tap(app, NamedKey::Escape);
                self.check(
                    "Esc clears the region, and the study stays open",
                    app.link.region.is_none() && app.dialog.is_none(),
                );
                drag(app, ModifiersState::ALT, a, b);
                app.activate(P_SAG);
                self.check("a pane change clears the region", app.link.region.is_none());
                app.activate(P_AX);
                drag(app, ModifiersState::ALT, a, (a.0 + 3.0, a.1 + 40.0));
                self.check(
                    "a selection narrower than 4 points is ignored",
                    app.link.region.is_none(),
                );
                app.set_modifiers(ModifiersState::ALT);
                app.cursor = a;
                app.press(Button::Left);
                app.drag_to(b);
                app.focus_lost();
                self.check(
                    "focus loss drops a selection in progress",
                    app.link.selecting.is_none() && app.link.region.is_none(),
                );
                self.wait();
                self.next();
            }
            5 => {
                // Shift point: canvas (45, 29) → x 22.25, y 14.25, z 30.
                app.set_slice_in(P_SAG, 3);
                app.set_slice_in(P_COR, 20);
                app.set_slice_in(P_THICK, 6);
                self.wait();
                self.next();
            }
            6 => {
                let point = at(app, P_AX, (45.0, 29.0));
                modified_click(app, ModifiersState::SHIFT, point);
                modified_click(app, ModifiersState::SHIFT, point);
                self.check(
                    "Shift: sagittal 20, coronal 7, 5 mm axial 2",
                    slices(app) == [10, 20, 7, 2],
                );
                self.check(
                    "a Shift double-click does not maximize",
                    app.maximized.is_none(),
                );
                let view = app.panes[P_AX].look;
                drag(
                    app,
                    ModifiersState::SHIFT,
                    point,
                    (point.0 + 60.0, point.1 + 40.0),
                );
                let after = app.panes[P_AX].look;
                self.check(
                    "a Shift drag does no pan / WL",
                    view.view == after.view && view.window_level == after.window_level,
                );
                app.set_slice_in(P_SAG, 3);
                app.panes[P_AX].look.view.zoom = 0.5;
                let corner = app.panes[P_AX].viewport;
                modified_click(app, ModifiersState::SHIFT, (corner.x + 3.0, corner.y + 3.0));
                self.check(
                    "Shift: the margin produces no point",
                    app.panes[P_SAG].slice == 3,
                );
                app.panes[P_AX].look.view = Default::default();
                app.set_modifiers(ModifiersState::SHIFT);
                wheel(app, P_AX, 1);
                app.set_modifiers(ModifiersState::empty());
                self.check("Shift+wheel ×5", app.panes[P_AX].slice == 15);
                app.set_slice_in(P_AX, 10);
                app.set_slice_in(P_SAG, 16);
                app.set_slice_in(P_COR, 12);
                self.wait();
                self.next();
            }
            7 => {
                // Pending scroll: z = 30 on screen, z = 25 requested.
                app.hold_results();
                wheel(app, P_AX, 5);
                let stale = line(app, P_SAG, [(0.0, 20.5), (128.0, 20.5)]);
                self.check(
                    "the line stays on the old frame until the new frame arrives",
                    stale,
                );
                app.set_slice_in(P_THICK, 6);
                let point = at(app, P_AX, (45.0, 29.0));
                modified_click(app, ModifiersState::SHIFT, point);
                self.check(
                    "with a pending scroll, Shift uses the frame shown (2; it would be 3 for the \
                     requested one)",
                    app.panes[P_THICK].slice == 2,
                );
                app.stop_holding();
                self.wait();
                self.next();
            }
            8 => {
                // z = 25 → sagittal row 15/0.5+0.5.
                self.check(
                    "the line moves with the new frame",
                    line(app, P_SAG, [(0.0, 30.5), (128.0, 30.5)]),
                );
                arrange(app);
                self.wait();
                self.next();
            }
            9 => {
                wheel(app, P_AX, 2);
                self.check(
                    "a single pane while Tab is off",
                    slices(app) == [12, 16, 12, 2],
                );
                wheel(app, P_AX, -2);
                tap(app, NamedKey::Tab);
                app.key(&Key::Named(NamedKey::Tab), true);
                self.check("Tab: one press, one toggle", app.link.sync);
                wheel(app, P_AX, 2);
                self.check(
                    "Tab: the raw step goes only to the same family (different mm, same index)",
                    slices(app) == [12, 16, 12, 4],
                );
                app.set_slice_in(P_AX, 0);
                wheel(app, P_AX, -1);
                self.check(
                    "the other one advances while the source is at the limit",
                    slices(app) == [0, 16, 12, 3],
                );
                tap(app, NamedKey::ArrowDown);
                self.check(
                    "the arrow key is synchronized",
                    slices(app) == [1, 16, 12, 4],
                );
                app.act(Act::PaneSlice(P_AX, 11));
                self.check(
                    "the slider difference is clamped at the receiver's own limit",
                    slices(app) == [11, 16, 12, 8],
                );
                app.act(Act::PaneSlice(P_AX, 10));
                self.check("slider back", slices(app) == [10, 16, 12, 7]);
                wheel(app, P_SAG, 3);
                self.check(
                    "nobody moves when there is no other family",
                    slices(app) == [10, 19, 12, 7],
                );
                wheel(app, P_SAG, -3);
                app.activate(P_AX);
                self.wait();
                self.next();
            }
            10 => {
                let from = center(app, P_AX);
                app.cursor = from;
                app.press(Button::Left);
                app.drag_to((from.0, from.1 + 16.0));
                let moved = slices(app);
                tap(app, NamedKey::Escape);
                app.release(Button::Left);
                self.check(
                    "the drag is synchronized, and Esc undoes both",
                    moved == [12, 16, 12, 8] && slices(app) == [10, 16, 12, 7],
                );
                // Temporary group.
                for i in [P_AX, P_SAG] {
                    let point = center(app, i);
                    modified_click(app, ModifiersState::CONTROL, point);
                }
                self.check("Ctrl click: two members", app.link.group.len() == 2);
                wheel(app, P_AX, 1);
                self.check(
                    "a pane outside the group does not move",
                    slices(app) == [11, 16, 12, 7],
                );
                app.set_modifiers(ModifiersState::CONTROL);
                wheel(app, P_AX, 1);
                app.set_modifiers(ModifiersState::empty());
                self.check(
                    "Ctrl+wheel zooms, and the group stays",
                    app.panes[P_AX].look.view.zoom < 1.0
                        && app.panes[P_AX].slice == 11
                        && app.link.group.len() == 2,
                );
                app.panes[P_AX].look.view = Default::default();
                let p = center(app, P_AX);
                click(app, Button::Left);
                self.check("a normal click clears the group", app.link.group.is_empty());
                for i in [P_SAG, P_THICK] {
                    let point = center(app, i);
                    modified_click(app, ModifiersState::CONTROL, point);
                }
                wheel(app, P_AX, 1);
                self.check(
                    "nobody moves if the source is outside the group",
                    slices(app) == [12, 16, 12, 7],
                );
                app.cursor = p;
                click(app, Button::Right);
                self.check(
                    "a right press clears the group too",
                    app.link.group.is_empty(),
                );

                let ppp = f64::from(app.ctx.pixels_per_point());
                drag(app, ModifiersState::CONTROL, p, (p.0 + 5.0 * ppp, p.1));
                self.check(
                    "a movement of 5 points counts as a click",
                    app.link.group.len() == 1,
                );
                drag(app, ModifiersState::CONTROL, p, (p.0 + 5.5 * ppp, p.1));
                self.check(
                    "more than 5 points is not a click",
                    app.link.group.len() == 1,
                );
                drag(app, ModifiersState::CONTROL, p, (p.0 + 80.0, p.1 + 80.0));
                self.check(
                    "a Ctrl drag has no effect",
                    app.link.group.len() == 1
                        && app.panes[P_AX].look.view == Default::default()
                        && app.panes[P_AX].slice == 12,
                );
                self.pause = Some(Instant::now() + std::time::Duration::from_millis(600));
                self.next();
            }
            11 => {
                let p = center(app, P_AX);
                modified_click(app, ModifiersState::CONTROL, p);
                modified_click(app, ModifiersState::CONTROL, p);
                self.check(
                    "a Ctrl double-click does not maximize",
                    app.maximized.is_none(),
                );
                app.assign_to(P_COR, COR);
                self.check(
                    "selecting a series clears the group",
                    app.link.group.is_empty(),
                );
                modified_click(app, ModifiersState::CONTROL, p);
                app.act(Act::Layout(2, 2));
                self.check(
                    "selecting a layout clears the group",
                    app.link.group.is_empty(),
                );
                app.set_slice_in(P_AX, 10);
                app.set_slice_in(P_COR, 12);
                app.set_slice_in(P_THICK, 2);
                app.toggle_maximize(P_AX);
                self.wait();
                self.next();
            }
            12 => {
                let before = state(app, P_THICK);
                wheel(app, P_AX, 2);
                self.check(
                    "while maximized, a hidden pane advances but is not requested",
                    app.panes[P_THICK].slice == 4
                        && state(app, P_THICK).5 == before.5
                        && app.panes[P_THICK].wanted.is_some_and(|w| w.slice == 2),
                );
                app.toggle_maximize(P_AX);
                self.wait();
                self.next();
            }
            13 => {
                self.check(
                    "on return the hidden pane shows the new slice",
                    app.panes[P_THICK]
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.request.slice == 4),
                );
                tap(app, NamedKey::Tab);
                // 100 slices in one active pane: no work for the others.
                let others: Vec<_> = [P_SAG, P_COR, P_THICK].map(|i| state(app, i)).into();
                self.states = others;
                app.set_slice_in(P_AX, 0);
                self.n = 0;
                self.wait();
                self.next();
            }
            14 => {
                if self.n < 100 {
                    let step = if self.n < 40 {
                        1
                    } else if self.n < 70 {
                        -1
                    } else {
                        1
                    };
                    wheel(app, P_AX, step);
                    let _ = app.overlay_in(P_SAG);
                    self.n += 1;
                    self.wait();
                    return;
                }
                let same = [P_SAG, P_COR, P_THICK]
                    .iter()
                    .zip(&self.states)
                    .all(|(&i, s)| state(app, i) == *s);
                self.check(
                    "100 slices: no requests and no results for the other three panes",
                    same,
                );
                // Another frame of reference.
                app.assign_to(P_THICK, FOR2);
                app.activate(P_AX);
                app.set_slice_in(P_AX, 10);
                self.wait();
                self.next();
            }
            15 => {
                self.check("no line to a different FoR", no_line(app, P_THICK));
                app.set_slice_in(P_THICK, 7);
                let point = at(app, P_AX, (45.0, 29.0));
                modified_click(app, ModifiersState::SHIFT, point);
                self.check(
                    "no point is carried to a different FoR",
                    app.panes[P_THICK].slice == 7 && app.panes[P_SAG].slice == 20,
                );
                self.measure_nearest();
                self.check("no fixture file was lost", app.study.is_some());
                self.next();
            }
            _ => self.nine_step(app),
        }
    }

    /// Linear search time for 1000 and 5000 slices (microseconds, 8 target panes).
    fn measure_nearest(&mut self) {
        use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3, navigation};
        for count in [1000usize, 5000] {
            let planes: Vec<ImagePlane> = (0..count)
                .filter_map(|i| {
                    ImagePlane::new(
                        PatientPoint(Vec3::new(0.0, 0.0, i as f64 * 0.625)),
                        Vec3::new(1.0, 0.0, 0.0),
                        Vec3::new(0.0, 1.0, 0.0),
                        PixelSpacing {
                            column: 0.7,
                            row: 0.7,
                        },
                        512,
                        512,
                    )
                    .ok()
                })
                .collect();
            for panes in [1usize, 4, 9] {
                let mut times = Vec::new();
                let mut found = true;
                for round in 0..50usize {
                    let want = round * (count / 50);
                    let point = PatientPoint(Vec3::new(10.0, 10.0, want as f64 * 0.625));
                    let started = Instant::now();
                    for _ in 1..panes.max(2) {
                        let got = navigation::nearest_slice(point, planes.iter().map(Some), 0);
                        found &= std::hint::black_box(got) == Some(want);
                    }
                    times.push(started.elapsed().as_secs_f64() * 1e6);
                }
                self.number(
                    format!("nearest_us_{count}_{panes}pane_p95"),
                    super::percentile(&times, 0.95),
                );
                self.check(
                    format!("the nearest slice is right: {count}/{panes}"),
                    found,
                );
            }
        }
    }
}
