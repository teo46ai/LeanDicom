//! `--enhanced-smoke FOLDER r.json`: the samples of `tools/14c/enhanced.py` in a real window. Every
//! frame of the samples says in its own pixels which slice and which group it is; the checks read
//! that from the presented picture and do not ask the index. The inputs go to the event handlers of
//! the application (NOT the operating-system mouse).

use lean_index::AxisKind;
use winit::event::MouseScrollDelta;

use super::{Capture, GridCheck, capture, center, quad_of};
use crate::app::{Act, App, SheetAct};
use crate::fixture::{BASE, STEP};

const SIDE: usize = 256;

#[derive(Default)]
pub(super) struct State {
    case: usize,
    /// Marks seen while the phases played.
    played: Vec<(usize, usize)>,
    last: u64,
}

/// The stacks with this title, in card order.
fn stacks(app: &App, title: &str) -> Vec<usize> {
    let all = app.study.iter().flat_map(|s| s.stacks().iter().enumerate());
    all.filter(|(_, s)| s.title == title)
        .map(|(i, _)| i)
        .collect()
}

fn open(app: &mut App, pane: usize, title: &str, group: usize) {
    if let Some(&series) = stacks(app, title).get(group) {
        app.assign_to(pane, series);
    }
}

fn wheel(app: &mut App, pane: usize, steps: i32) {
    app.cursor = center(app, pane);
    for _ in 0..steps.abs() {
        app.wheel_event(MouseScrollDelta::LineDelta(0.0, -steps.signum() as f32));
    }
}

/// The choice whose text begins like this.
fn say(app: &mut App, pane: usize, kind: AxisKind, text: &str) {
    let value = (app.choices(pane).iter())
        .find(|c| c.dimension.kind == kind)
        .and_then(|c| {
            c.dimension
                .values
                .iter()
                .position(|v| v.text.contains(text))
        });
    if let Some(value) = value {
        choose(app, pane, kind, value);
    }
}

fn choose(app: &mut App, pane: usize, kind: AxisKind, value: usize) {
    let axis = (app.choices(pane).iter())
        .find(|c| c.dimension.kind == kind)
        .map(|c| c.axis);
    if let Some(axis) = axis {
        app.act(Act::Group(pane, axis, value));
    }
}

/// (slice, group) written in the pixels of the pane, which is shown 1:1 with the window 40/400.
fn mark(app: &App, shot: &Capture, pane: usize) -> Option<(usize, usize)> {
    let quad = quad_of(app, pane)?;
    let block = SIDE / 8;
    let digit = |d: usize| {
        let v = shot.pixel(app, quad, d * 2 * block + block / 2, block / 2)?;
        Some((f64::from(v) / STEP).round() as usize)
    };
    Some((digit(0)? + BASE * digit(1)?, digit(2)?))
}

struct Case {
    name: &'static str,
    act: fn(&mut App),
    /// Pane and the mark expected in it.
    seen: Option<(usize, (usize, usize))>,
    also: fn(&App) -> bool,
}

const fn case(
    name: &'static str,
    act: fn(&mut App),
    seen: Option<(usize, (usize, usize))>,
    also: fn(&App) -> bool,
) -> Case {
    Case {
        name,
        act,
        seen,
        also,
    }
}

const PHASES: &str = "CT four phases";
const TWIN: &str = "Classic twin of phase 2";

fn count_of(app: &App, title: &str) -> Option<String> {
    let study = app.study.as_ref()?;
    let first = *stacks(app, title).first()?;
    let card = study.cards(app.plan_order).of(first)?;
    Some(card.enhanced.as_ref()?.count.clone())
}

fn mpr(app: &App) -> bool {
    app.mpr_enabled()
}

fn belongs(app: &App, phase: usize, series: &lean_series_volume::SeriesRef) -> bool {
    let own = stacks(app, PHASES).get(phase).copied();
    let study = app.study.as_ref();
    study
        .zip(own)
        .is_some_and(|(s, k)| s.stacks()[k].volume.as_ref() == Some(series))
}

fn warned(app: &App, what: &str) -> bool {
    let stack = |s: &crate::app::session::Study| s.stacks()[app.panes[0].series].clone();
    app.study
        .as_ref()
        .is_some_and(|s| stack(s).warnings().iter().any(|w| w.contains(what)))
}

const CASES: &[Case] = &[
    case(
        "an object with four phases is one card of 30 slices x 4 phases",
        |app| open(app, 0, PHASES, 0),
        Some((0, (0, 0))),
        |app| {
            count_of(app, PHASES).as_deref() == Some("30 slices × 4 phases")
                && app.position_in(0) == (0, 30)
                && app.choices(0).len() == 1
                && mpr(app)
        },
    ),
    case(
        "the wheel changes the slice of the phase",
        |app| wheel(app, 0, 16),
        Some((0, (16, 0))),
        |app| app.position_in(0) == (16, 30),
    ),
    case(
        "the third phase is shown at the same slice",
        |app| {
            app.panes[0].look.window_level = Some((40.0, 400.0));
            choose(app, 0, AxisKind::Phase, 2);
        },
        Some((0, (16, 2))),
        |app| {
            app.place_note(0).is_none()
                && app.panes[0].look.window_level == Some((40.0, 400.0))
                && mpr(app)
        },
    ),
    case(
        "the wheel never leaves the phase",
        |app| wheel(app, 0, 60),
        Some((0, (29, 2))),
        |app| app.position_in(0) == (29, 30),
    ),
    case(
        "fast phase changes end at the last choice",
        |app| {
            wheel(app, 0, -20);
            for p in [0, 1, 2, 3, 0, 3, 1] {
                choose(app, 0, AxisKind::Phase, p);
            }
        },
        Some((0, (9, 1))),
        |_| true,
    ),
    case(
        "the classic twin shows the same pixels",
        |app| {
            app.set_grid(1, 2);
            open(app, 1, TWIN, 0);
            app.panes[1].look.window_level = Some((40.0, 400.0));
            app.set_slice_in(1, 9);
        },
        Some((1, (9, 1))),
        |app| app.choices(1).is_empty(),
    ),
    case(
        "Shift goes to the slice of the other stack in the group shown",
        |app| {
            open(app, 1, "MR two stacks", 1);
            app.activate(0);
            // x = -160 + 1.25 * 128 = 0 mm: the sagittal slices are at -60 + 10 k.
            app.navigate(0, (128.5, 100.0));
        },
        Some((1, (6, 1))),
        |app| app.overlay_in(1).line.is_some() && app.position_in(1).1 == 12,
    ),
    case(
        "the second echo is shown at the same slice",
        |app| {
            app.set_grid(1, 1);
            open(app, 0, "MR two echoes", 0);
            app.go_to(0, 5);
            choose(app, 0, AxisKind::Echo, 1);
        },
        Some((0, (5, 1))),
        |app| count_of(app, "MR two echoes").as_deref() == Some("20 slices × 2 echoes"),
    ),
    case(
        "diffusion opens at b = 0",
        |app| {
            open(app, 0, "MR diffusion", 0);
            app.go_to(0, 7);
        },
        Some((0, (7, 0))),
        |app| stacks(app, "MR diffusion").len() == 5,
    ),
    case(
        "b = 1000 at the same slice",
        |app| say(app, 0, AxisKind::BValue, "1000"),
        Some((0, (7, 3))),
        |app| app.place_note(0).is_none(),
    ),
    case(
        "a direction without this slice shows its nearest one and says so",
        |app| say(app, 0, AxisKind::Direction, "0.00, 1.00, 0.00"),
        Some((0, (6, 2))),
        |app| app.place_note(0).is_some_and(|n| n.contains("2.5 mm")) && !mpr(app),
    ),
    case(
        "the next direction returns to the place where the change began",
        |app| say(app, 0, AxisKind::Direction, "0.00, 0.00, 1.00"),
        Some((0, (7, 3))),
        |app| app.place_note(0).is_none() && mpr(app),
    ),
    case(
        "the ADC map is a group of its own with its own window",
        |app| {
            app.panes[0].look.window_level = Some((700.0, 90.0));
            choose(app, 0, AxisKind::FrameType, 1);
        },
        Some((0, (7, 4))),
        |app| app.panes[0].look.window_level.is_none(),
    ),
    case(
        "single-frame objects are one stack",
        |app| {
            open(app, 0, "CT one frame per file", 0);
            app.go_to(0, 13);
        },
        Some((0, (13, 0))),
        |app| app.position_in(0) == (13, 20) && app.choices(0).is_empty() && mpr(app),
    ),
    case(
        "JPEG 2000 frames",
        |app| {
            open(app, 0, "CT phases JPEG 2000", 0);
            app.go_to(0, 11);
            choose(app, 0, AxisKind::Phase, 2);
        },
        Some((0, (11, 2))),
        |_| true,
    ),
    case(
        "RLE frames",
        |app| {
            open(app, 0, "CT phases RLE", 0);
            app.go_to(0, 12);
            choose(app, 0, AxisKind::Phase, 1);
        },
        Some((0, (12, 1))),
        mpr,
    ),
    case(
        "an unknown dimension separates its frames and gives no volume",
        |app| {
            open(app, 0, "CT unknown dimension", 1);
            app.go_to(0, 4);
        },
        Some((0, (4, 1))),
        |app| !mpr(app) && warned(app, "not supported") && app.position_in(0).1 == 12,
    ),
    case(
        "contradicting positions: the frames stay, the volume does not",
        |app| open(app, 0, "CT conflicting position", 0),
        None,
        |app| app.panes[0].shown.is_some() && app.mpr_reason().contains("geometry missing"),
    ),
    case(
        "three parts are one object",
        |app| {
            open(app, 0, "CT three parts", 0);
            app.go_to(0, 17);
        },
        Some((0, (17, 0))),
        |app| app.position_in(0) == (17, 18) && mpr(app),
    ),
    case(
        "with a part missing there is no volume",
        |app| open(app, 0, "CT part missing", 0),
        None,
        |app| !mpr(app) && app.panes[0].shown.is_some(),
    ),
    case(
        "a class out of scope says so",
        |_| (),
        None,
        |app| {
            let k = stacks(app, "Enhanced MR Color")[0];
            app.study.as_ref().is_some_and(|s| {
                !s.stacks()[k].displayable
                    && s.stacks()[k]
                        .notes
                        .contains(&"Enhanced MR Color is not supported")
            })
        },
    ),
    case(
        "the tiled view holds one phase",
        |app| {
            open(app, 0, PHASES, 0);
            app.act(Act::Sheet(SheetAct::Toggle));
        },
        None,
        |app| app.sheet_range().is_some_and(|r| r.2 == 30),
    ),
    case(
        "a phase change in the tiled view keeps the page",
        |app| {
            let last = app.panes.len() - 1;
            choose(app, last, AxisKind::Phase, 3);
        },
        None,
        |app| {
            let own = stacks(app, PHASES)[3];
            app.sheet_range().is_some_and(|r| r.2 == 30)
                && app.panes.iter().all(|p| !p.assigned || p.series == own)
        },
    ),
    case(
        "back in the normal view",
        |app| {
            app.act(Act::Sheet(SheetAct::Toggle));
            app.act(Act::Layout(1, 1));
            open(app, 0, TWIN, 0);
            open(app, 0, PHASES, 1);
            app.go_to(0, 12);
        },
        Some((0, (12, 1))),
        |_| true,
    ),
];

impl GridCheck {
    pub(super) fn enhanced_step(&mut self, app: &mut App) {
        let at = self.enhanced_state.case;
        match self.step {
            0 => self.open_folder(app),
            1 => {
                if !app.thumbs_pending() {
                    self.next();
                }
            }
            2 => {
                let Some(c) = CASES.get(at) else {
                    return self.goto(6);
                };
                (c.act)(app);
                self.wait();
                self.next();
            }
            3 => {
                for i in 0..app.panes.len() {
                    if app.sheet.is_none() {
                        Self::native(app, i);
                    }
                }
                app.redraw();
                self.wait();
                self.next();
            }
            4 => {
                let Some(shot) = capture(app) else {
                    self.check("the screen was captured", false);
                    return self.finish(app);
                };
                let c = &CASES[at];
                let seen = c.seen.map(|(pane, want)| (mark(app, &shot, pane), want));
                let ok = seen.is_none_or(|(got, want)| got == Some(want));
                let also = (c.also)(app);
                self.check(
                    format!("{}: {seen:?}, state {also}, {}", c.name, app.mpr_reason()),
                    ok && also,
                );
                if c.name.starts_with("the classic twin") {
                    let (a, b) = (quad_of(app, 0), quad_of(app, 1));
                    let (mut n, mut differ) = (0u64, 0u64);
                    for (x, y) in (0..SIDE * SIDE).map(|i| (i % SIDE, i / SIDE)) {
                        if let (Some(a), Some(b)) = (a, b)
                            && let (Some(p), Some(q)) =
                                (shot.pixel(app, a, x, y), shot.pixel(app, b, x, y))
                        {
                            n += 1;
                            differ += u64::from(p != q);
                        }
                    }
                    self.check(
                        format!("twin: {n} screen pixels, {differ} differ"),
                        n > 50_000 && differ == 0,
                    );
                }
                if let 0 | 2 | 6 | 10 | 12 | 16 | 22 = at {
                    self.shot(app, &format!("enhanced_{at:02}"));
                }
                self.enhanced_state.case += 1;
                self.goto(2);
            }
            // The phases of slice 13 play: the slice does not change, all four phases appear.
            6 => {
                app.toggle_phase_cine(0);
                let ok = app.phases_playing(0);
                self.check(format!("phases play ({})", app.status), ok);
                self.next();
            }
            7 => {
                let shown = app.panes[0].shown.as_ref().map_or(0, |s| s.request.seq);
                if shown != self.enhanced_state.last {
                    self.enhanced_state.last = shown;
                    if let Some(shot) = capture(app)
                        && let Some(m) = mark(app, &shot, 0)
                    {
                        self.enhanced_state.played.push(m);
                    }
                }
                if self.enhanced_state.played.len() < 13 {
                    return;
                }
                app.toggle_phase_cine(0);
                let seen = std::mem::take(&mut self.enhanced_state.played);
                let order = seen.windows(2).all(|w| w[1].1 == (w[0].1 + 1) % 4);
                self.check(
                    format!("phase cine: one slice, the phases in order: {seen:?}"),
                    order && seen.iter().all(|m| m.0 == 12) && app.cine.playing().is_none(),
                );
                self.wait();
                self.next();
            }
            // Space plays the slices of the phase.
            8 => {
                let before = app.panes[0].series;
                self.held_slice = Some((before, app.panes[0].slice));
                app.key(&winit::keyboard::Key::Character(" ".into()), false);
                app.key(
                    &winit::keyboard::Key::Named(winit::keyboard::NamedKey::Space),
                    false,
                );
                self.n = 0;
                self.next();
            }
            9 => {
                let (series, slice) = self.held_slice.unwrap_or_default();
                if app.cine.playing().is_none() {
                    self.check("slice cine plays", false);
                    return self.finish(app);
                }
                if app.panes[0].slice < slice + 5 {
                    return;
                }
                self.check(
                    "slice cine stays in the phase",
                    app.panes[0].series == series && !app.phases_playing(0),
                );
                app.stop_cine(crate::cine::Stop::User);
                self.wait();
                self.next();
            }
            // A volume window belongs to the phase it was opened from.
            10 => {
                choose(app, 0, AxisKind::Phase, 1);
                app.act(Act::Mpr);
                self.next();
            }
            11 | 13 => {
                let want = if self.step == 11 { 1 } else { 2 };
                let Some(w) = app.mpr.window.as_ref() else {
                    return;
                };
                if w.volume().is_none() && w.failure().is_none() {
                    return;
                }
                let title = w.window.title();
                let slices = w.volume().map(|v| v.geometry().nz());
                let own = belongs(app, want, &w.series);
                self.check(
                    format!("MPR of one phase: {title:?}, {slices:?} slices, own {own}"),
                    own && slices == Some(30) && title.ends_with(&format!("Phase {}", want + 1)),
                );
                self.next();
            }
            12 => {
                choose(app, 0, AxisKind::Phase, 2);
                let kept = (app.mpr.window.as_ref()).is_some_and(|w| {
                    belongs(app, 1, &w.series) && w.window.title().ends_with("Phase 2")
                });
                self.check("the open window stays with its phase and says so", kept);
                app.act(Act::Mpr);
                self.next();
            }
            14 => {
                app.mpr.close();
                app.act(Act::Mip);
                self.next();
            }
            15 => {
                let Some(w) = app.slab.window.as_ref().filter(|w| w.volume.is_some()) else {
                    return;
                };
                let (own, title) = (belongs(app, 2, &w.series), w.window.title());
                self.check(
                    format!("MIP of one phase: {title:?}"),
                    own && title.ends_with("Phase 3"),
                );
                app.slab.close();
                self.next();
            }
            // The same region in a phase and in its classic twin, in the physical units of each.
            16 => {
                app.set_grid(1, 2);
                open(app, 0, PHASES, 1);
                open(app, 1, TWIN, 0);
                app.set_slice_in(0, 9);
                app.set_slice_in(1, 9);
                self.wait();
                self.next();
            }
            17 => {
                for pane in 0..2 {
                    app.activate(pane);
                    super::measure::tool(app, crate::measure::Kind::Ellipse);
                    super::measure::draw(app, pane, (70.0, 80.0), (190.0, 180.0));
                }
                self.next();
            }
            18 => {
                use crate::measure::RoiState;
                let stats = |i: usize| app.measurements_in(i).last().map(|m| m.stats.clone());
                let slow = self.since.elapsed().as_secs() > 5;
                if !slow && (0..2).any(|i| stats(i).is_none_or(|s| s == RoiState::Pending)) {
                    return;
                }
                let (a, b) = (stats(0), stats(1));
                let hu = matches!(&a, Some(RoiState::Done(s, u)) if s.count > 5000 && *u == "HU");
                self.check(
                    format!("region of a phase and of its twin: {a:?}"),
                    hu && a == b,
                );
                choose(app, 0, AxisKind::Phase, 2);
                self.wait();
                self.next();
            }
            19 => {
                let none = app.measurements_in(0).is_empty();
                self.check("a region is not shown on another phase", none);
                choose(app, 0, AxisKind::Phase, 1);
                self.wait();
                self.next();
            }
            20 => {
                let back = app.measurements_in(0).len() == 1;
                self.check("the region is there again on its own phase", back);
                self.next();
            }
            // The volume is released on a thread of its own.
            21 => {
                if self.since.elapsed().as_millis() > 400 {
                    // As in the checks of the volume windows: the study goes before the report.
                    app.close_study();
                    self.finish(app);
                }
            }
            _ => self.finish(app),
        }
    }
}
