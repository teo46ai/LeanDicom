//! `--sheet-smoke`: tiled slices, the acquisition information at the bottom left, and the plane
//! tree. The image order is read from the presented pixels (corner markers), not from text. Input
//! is at the level of egui or the event handlers.

use std::cell::RefCell;
use std::rc::Rc;

use winit::event::MouseScrollDelta;

use super::*;
use crate::app::SheetAct;
use crate::engine::DecodeCounts;
use crate::input::Tool;
use crate::measure::Kind;

/// Names of the two separate toolbar buttons (`ui::ITEMS`).
const SHEET_BUTTON: &str = "Tile Slices · lay out the slices of the selected series in order";
const GRID_BUTTON: &str = "Split Screen · choose rows and columns in the grid";

type Root = Rc<RefCell<Option<DemoDir>>>;

pub(super) fn idle(app: &mut App) -> bool {
    app.redraw();
    app.scanning.is_none()
        && app.study.is_some()
        && (0..app.panes.len()).filter(|&i| app.visible(i)).all(|i| {
            let p = &app.panes[i];
            !p.assigned
                || !p.error.is_empty()
                || matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        })
}

/// Session slot of the stack with study `study`, SeriesNumber `number` and `len` slices.
fn slot(app: &App, study: u32, number: i64, len: usize) -> usize {
    let s = app.study.as_ref().unwrap();
    s.parts()
        .iter()
        .filter(|p| {
            p.study()
                .key
                .uid()
                .is_some_and(|u| u.ends_with(&format!(".{study}")))
        })
        .flat_map(crate::app::Part::slots)
        .find(|&i| s.stacks()[i].number == Some(number) && s.stacks()[i].slices.len() == len)
        .unwrap_or(0)
}

/// Markers read from the screen (`100 * series + slice`); `None` for an empty or black cell.
fn marks(app: &mut App) -> Vec<Option<usize>> {
    // Corner text can cover the markers: it is turned off only for the frame that is read.
    let overlay = std::mem::replace(&mut app.overlay, false);
    let paint = app.build_ui();
    app.overlay = overlay;
    let Some(mut paint) = paint else {
        return Vec::new();
    };
    let quads = app.quads();
    let ids: Vec<u64> = app.panes.iter().map(|p| p.id).collect();
    let Some((w, _, rgba)) = app
        .presenter
        .as_mut()
        .and_then(|p| p.capture(&mut paint, &quads).ok())
    else {
        return Vec::new();
    };
    ids.iter()
        .map(|id| {
            let r = quads.iter().find(|q| q.0 == *id)?.1.rect;
            Some(
                (0..3)
                    .map(|d| {
                        let x = (r.x + r.w * (f64::from(d) * 2.0 + 0.5) / 8.0) as usize;
                        let y = (r.y + r.h * 0.5 / 8.0) as usize;
                        let v = rgba.get((y * w as usize + x) * 4).copied().unwrap_or(0);
                        (f64::from(v) / fixture::STEP).round() as usize
                            * fixture::BASE.pow(d as u32)
                    })
                    .sum(),
            )
        })
        .collect()
}

fn cells(base: usize, from: usize, to: usize, n: usize) -> Vec<Option<usize>> {
    (0..n)
        .map(|i| (from + i < to).then_some(base + from + i))
        .collect()
}

/// Are the drawn acquisition rows the values of the PRESENTED frame (CT mA, MR TE; a missing field
/// is not written).
fn honest(app: &App) -> bool {
    (0..app.panes.len()).all(|i| {
        let p = &app.panes[i];
        let (Some(s), Some(lines)) = (&p.shown, app.technical_drawn.get(&p.id)) else {
            return true;
        };
        if s.request.study != app.study_gen || p.drawn != Some(s.request.seq) {
            return true;
        }
        let text = lines.join("\n");
        let stack = &app.study.as_ref().unwrap().stacks()[s.request.series];
        let k = s.request.slice;
        let find = |unit: &str, before: bool| {
            text.split(['\n', '·']).map(str::trim).find_map(|t| {
                if before {
                    t.strip_prefix(unit)?.split(' ').next()?.parse().ok()
                } else {
                    t.strip_suffix(unit)?.trim().parse::<usize>().ok()
                }
            })
        };
        match (stack.slices.len(), stack.number) {
            (20, Some(1)) => find("mA", false).is_none_or(|v| Some(v) == fixture::sheet_ma(k)),
            (10, Some(1)) => find("TE ", true).is_none_or(|v| Some(v) == fixture::sheet_te(k)),
            _ => true,
        }
    })
}

fn wheel(app: &mut App, cell: usize, notches: f32) {
    let v = app.panes[cell].viewport;
    app.cursor = (v.x + v.w * 0.5, v.y + v.h * 0.7);
    app.wheel_event(MouseScrollDelta::LineDelta(0.0, notches));
}

fn state(app: &App) -> Vec<(bool, usize, usize)> {
    app.panes
        .iter()
        // The series / slice count left in an empty cell from the old page is not visible and does
        // not count as state.
        .map(|p| {
            if p.assigned {
                (true, p.series, p.slice)
            } else {
                (false, 0, 0)
            }
        })
        .collect()
}

fn click_cell(app: &mut App, cell: usize) {
    let v = app.panes[cell].viewport;
    app.cursor = (v.x + v.w * 0.5, v.y + v.h * 0.7);
    // A click of its own: a fast build reaches the next step within the double-click time, and two
    // clicks at one place would then, rightly, maximize the cell.
    app.test_end_double_click();
    app.press(Button::Left);
    app.release(Button::Left);
}

impl MprCheck {
    pub fn sheets(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "tiled",
            steps: Vec::new(),
            at: 0,
            since: Instant::now(),
            ck: Ck {
                shots,
                ..Ck::default()
            },
            done: false,
            show: false,
            turn: false,
        };
        let root: Root = Rc::new(RefCell::new(None));
        s.acquisition_text(root.clone());
        s.pages();
        s.steps_and_share();
        s.late_and_errors();
        s.other_series();
        s.scopes();
        s.tree(root.clone());
        s.patients_apart(root);
        s.page_speed();
        s.escapes();
        s
    }

    /// Bottom left: the presented frame's own values in every pane.
    fn acquisition_text(&mut self, root: Root) {
        let mut phase = 0;
        let mut fast = 0;
        let mut ok = true;
        self.push("acquisition information", move |app, ck| {
            ok &= honest(app);
            let lines = |app: &App, i: usize| {
                app.technical_drawn
                    .get(&app.panes[i].id)
                    .cloned()
                    .unwrap_or_default()
            };
            match phase {
                0 => {
                    if app.presenter.is_none() || !app.fonts_ready() {
                        return false;
                    }
                    let Ok(dir) = fixture::sheets() else {
                        ck.check("fixture", false);
                        return true;
                    };
                    app.drop_path(dir.path().join("HASTA BIR"));
                    *root.borrow_mut() = Some(dir);
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    app.set_grid(1, 2);
                    let (ct, mr) = (slot(app, 81, 1, 20), slot(app, 82, 1, 10));
                    app.assign_to(0, ct);
                    app.assign_to(1, mr);
                    app.act(Act::PaneSlice(0, 6));
                    app.act(Act::PaneSlice(1, 3));
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    let (ct, mr) = (lines(app, 0).join("|"), lines(app, 1).join("|"));
                    ck.notes.push(format!("CT: {ct}"));
                    ck.notes.push(format!("MR: {mr}"));
                    ck.check(
                        "CT 7/20: its own thickness, kVp, mA, mAs, duration, pitch and CTDIvol \
                         values",
                        ct == "Thickness 2 mm|120 kVp · 160 mA|180 mAs · 500 ms|Pitch 0.984 · \
                               CTDIvol 7.25 mGy",
                    );
                    ck.check(
                        "MR 4/10: its own TR, TE, b = 0 and field strength values",
                        mr.contains("TR 500 ms · TE 13 ms") && mr.contains("b 0 s/mm² · 1.5 T"),
                    );
                    shot_main(app, ck, "12e_cekim_iki_tarih");
                    app.act(Act::PaneSlice(0, 7));
                    app.act(Act::PaneSlice(1, 4));
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    let (ct, mr) = (lines(app, 0).join("|"), lines(app, 1).join("|"));
                    ck.check(
                        "on a neighboring slice without the field, mA and TE are not written, and \
                         the previous value does not stay",
                        ct.contains("120 kVp|180 mAs") && !ct.contains("mA|") && !mr.contains("TE"),
                    );
                    shot_main(app, ck, "12e_cekim_eksik_alan");
                    app.act(Act::PaneSlice(0, 3));
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    ck.check(
                        "a zero in the file is written (0 mAs)",
                        lines(app, 0).iter().any(|l| l.starts_with("0 mAs")),
                    );
                    app.activate(0);
                }
                // Fast forward and back: text and image match frame by frame.
                5 => {
                    fast += 1;
                    app.scroll_pane(0, if fast % 11 < 6 { 3 } else { -3 });
                    app.scroll_pane(1, if fast % 7 < 4 { 1 } else { -1 });
                    app.draw();
                    ok &= honest(app);
                    if fast < 60 {
                        return false;
                    }
                    ck.check(
                        "during fast forward and back the text belongs to its own slice in \
                              every frame",
                        ok,
                    );
                    app.set_grid(1, 1);
                }
                6 => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    shot_main(app, ck, "12e_cekim_tek_bolme");
                    app.set_grid(3, 3);
                    let ct = slot(app, 81, 1, 20);
                    for i in 0..9 {
                        app.assign_to(i, ct);
                        app.act(Act::PaneSlice(i, i * 2));
                    }
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    ck.check(
                        "3×3: a short summary in nine panes, each from its own slice",
                        honest(app)
                            && (0..9).all(|i| {
                                lines(app, i).first().is_some_and(|l| l == "2 mm · 120 kVp")
                            }),
                    );
                    shot_main(app, ck, "12e_cekim_3x3");
                    app.set_grid(1, 2);
                    let (ct, mr) = (slot(app, 81, 1, 20), slot(app, 82, 1, 10));
                    app.assign_to(0, ct);
                    app.assign_to(1, mr);
                    app.act(Act::PaneSlice(1, 3));
                    app.act(Act::PaneSlice(0, 12));
                    app.panes[1].look.view.zoom = 1.3;
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Page mode: 20 slices, 3×3.
    fn pages(&mut self) {
        let mut phase = 0;
        self.push("page by page", move |app, ck| {
            if !idle(app) {
                return false;
            }
            app.draw();
            let range = app.sheet_range();
            match phase {
                0 => {
                    ck.check(
                        "the normal view has no scroll mode choice",
                        !app.hits.iter().any(|h| h.0 == "tekerlek-kesit"),
                    );
                    ck.check(
                        "the Tile Slices button on the toolbar opens the size picker",
                        app.click(SHEET_BUTTON) && app.menu_open(),
                    );
                    let before = state(app);
                    app.wheel_event(MouseScrollDelta::LineDelta(0.0, -3.0));
                    ck.check(
                        "the wheel does not go to the image while the menu is open",
                        state(app) == before,
                    );
                    shot_main(app, ck, "12e1_boyut_secici");
                    ck.check(
                        "nine slices arrive directly when 3×3 is selected",
                        app.click("grid-3x3")
                            && app.sheet.is_some()
                            && app.grid == (3, 3)
                            && !app.menu_open(),
                    );
                }
                1 => {
                    ck.check(
                        "entering from slice 13 opens the page 10–18, and 13 stays active",
                        range == Some((10, 18, 20)) && app.active == 3 && app.pane().slice == 12,
                    );
                    ck.check(
                        "presented pixels 10…18, left to right",
                        marks(app) == cells(100, 9, 20, 9),
                    );
                    shot_main(app, ck, "12e_ardisik_10_18");
                    wheel(app, 0, -1.0);
                }
                2 => {
                    ck.check(
                        "one notch: 19, 20 and seven empty cells",
                        range == Some((19, 20, 20)) && marks(app) == cells(100, 18, 20, 9),
                    );
                    shot_main(app, ck, "12e_ardisik_son_sayfa");
                    let before = app.active;
                    click_cell(app, 5);
                    ck.check("an empty cell cannot be selected", app.active == before);
                    wheel(app, 7, -1.0);
                    ck.check("stops at the end", app.sheet_range() == range);
                    wheel(app, 7, 1.0);
                }
                3 => {
                    ck.check(
                        "back from over an empty cell: 10–18",
                        range == Some((10, 18, 20)) && marks(app) == cells(100, 9, 20, 9),
                    );
                    app.key(&Key::Named(NamedKey::PageUp), false);
                }
                4 => {
                    ck.check(
                        "PageUp: 1–9",
                        range == Some((1, 9, 20)) && marks(app) == cells(100, 0, 20, 9),
                    );
                    app.act(Act::Sheet(SheetAct::Grid(2, 3)));
                }
                5 => {
                    ck.check(
                        "2×3: the active slice is kept, and the page is built around it",
                        app.grid == (2, 3)
                            && range.is_some_and(|r| {
                                let at = app.sheet.as_ref().unwrap().at;
                                r.0 <= at + 1 && at < r.1
                            })
                            && marks(app) == cells(100, range.unwrap().0 - 1, 20, 6),
                    );
                    shot_main(app, ck, "12e_ardisik_2x3");
                    app.act(Act::Sheet(SheetAct::Grid(3, 3)));
                    app.go_to(0, 0);
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// Slice by slice, shared window, cell selection, measurement, maximize.
    fn steps_and_share(&mut self) {
        let mut phase = 0;
        let mut before = (DecodeCounts::default(), 0);
        let mut seq = 0;
        self.push("slice by slice and a shared view", move |app, ck| {
            if !idle(app) {
                return false;
            }
            app.draw();
            let range = app.sheet_range();
            // (first slice of the window, active cell, active slice), together with the presented
            // pixels.
            let at = |app: &mut App, first: usize| {
                marks(app) == cells(100, first - 1, 20, 9)
                    && app.active == 4
                    && app.pane().slice == first + 3
            };
            match phase {
                0 => {
                    click_cell(app, 4);
                    seq = app.seq;
                    ck.check(
                        "a single control at the top right: Slice by Slice; changing the mode \
                         produces no navigation",
                        app.click("tekerlek-kesit")
                            && !app.sheet_paged
                            && app.seq == seq
                            && range == Some((1, 9, 20)),
                    );
                    shot_main(app, ck, "12e1_birer_1_9");
                    before = (app.decode_counts, app.gpu_uploads);
                    seq = app.seq;
                    wheel(app, 4, -1.0);
                }
                1 => {
                    ck.check(
                        "forward 1: 2…10, the active cell stays in place, its slice 5 → 6",
                        range == Some((2, 10, 20)) && at(app, 2),
                    );
                    ck.check(
                        "one new request per step, at most one upload and decode; eight images \
                         are moved",
                        app.seq == seq + 1
                            && app.gpu_uploads - before.1 <= 1
                            && app
                                .decode_counts
                                .since(before.0)
                                .is_one_frame_per_step(1, app.stack_count() as u64),
                    );
                    shot_main(app, ck, "12e1_birer_2_10");
                    wheel(app, 0, -1.0);
                }
                2 => {
                    ck.check("forward 1 more: 3…11", at(app, 3));
                    wheel(app, 8, 1.0);
                }
                3 => {
                    ck.check("straight back: 2…10", at(app, 2));
                    for _ in 0..31 {
                        wheel(app, 4, -1.0);
                    }
                }
                4 => {
                    ck.check(
                        "at the end the window is full: 12…20 (20 extra notches)",
                        range == Some((12, 20, 20)) && at(app, 12),
                    );
                    shot_main(app, ck, "12e1_birer_12_20");
                    wheel(app, 4, 1.0);
                }
                5 => {
                    ck.check("a single notch back is immediately 11…19", at(app, 11));
                    for _ in 0..30 {
                        wheel(app, 4, 1.0);
                    }
                }
                6 => {
                    ck.check("1…9 at the start", at(app, 1));
                    wheel(app, 4, -1.0);
                }
                7 => {
                    ck.check(
                        "at the start, a single forward notch after 20 extra notches: 2…10",
                        at(app, 2),
                    );
                    wheel(app, 4, -0.5);
                    wheel(app, 4, 1.0);
                }
                8 => {
                    ck.check(
                        "when the direction changes, the remaining fraction does not swallow \
                              the reverse step: 1…9",
                        at(app, 1),
                    );
                    // Late frames: three forward, one back; old requests do not push the window
                    // back.
                    app.hold_results();
                    for n in [-1.0, -1.0, -1.0, 1.0] {
                        wheel(app, 4, n);
                        app.draw();
                    }
                    ck.check(
                        "while waiting, the text belongs to its own frame",
                        honest(app),
                    );
                    app.stop_holding();
                }
                9 => {
                    ck.check("3…11 after the fast movement", at(app, 3));
                    app.go_to(0, 0);
                }
                10 => {
                    ck.check("scroll bar start: 1…9", at(app, 1));
                    click_cell(app, 4);
                    ck.check(
                        "clicking a cell selects the active slice and does not turn the page",
                        app.active == 4
                            && app.sheet.as_ref().unwrap().at == 4
                            && app.sheet_range() == Some((1, 9, 20)),
                    );
                    app.pane_mut().look.window_level = Some((300.0, 1500.0));
                    app.pane_mut().look.view.zoom = 1.5;
                    app.request(false);
                }
                11 => {
                    ck.check(
                        "window and zoom are the same in nine cells",
                        app.panes.iter().all(|p| {
                            p.look.view.zoom == 1.5
                                && p.shown
                                    .as_ref()
                                    .is_some_and(|s| s.window == (300.0, 1500.0))
                        }),
                    );
                    app.act(Act::Reset);
                    crate::grid::measure::tool(app, Kind::Length);
                    crate::grid::measure::draw(app, 4, (30.0, 60.0), (90.0, 60.0));
                    app.act(Act::Tool(Tool::Scroll));
                    app.act(Act::Sheet(SheetAct::Page(1)));
                }
                12 => {
                    let shown = |app: &App| -> usize {
                        (0..9).map(|i| app.measure_points_on_screen(i).len()).sum()
                    };
                    let here = shown(app);
                    app.act(Act::Sheet(SheetAct::Page(-1)));
                    ck.check(
                        "a measurement stays on its own slice and is not visible on another page",
                        app.measures.total() == 1 && here == 0,
                    );
                }
                13 => {
                    let points: Vec<usize> = (0..9)
                        .map(|i| app.measure_points_on_screen(i).len())
                        .collect();
                    ck.check(
                        "on return the measurement is in cell 5",
                        points[4] > 0 && points.iter().enumerate().all(|(i, n)| i == 4 || *n == 0),
                    );
                    app.act(Act::Undo);
                    app.toggle_maximize(4);
                    app.draw();
                    wheel(app, 4, -7.0);
                }
                14 => {
                    ck.check(
                        "in a maximized cell the wheel advances slice by slice",
                        app.maximized == Some(4) && app.pane().slice == 11,
                    );
                    app.toggle_maximize(4);
                }
                15 => {
                    ck.check(
                        "after restoring, 12 is active and visible, and the window moves as far \
                         as needed",
                        app.sheet_range() == Some((4, 12, 20))
                            && app.active == 8
                            && marks(app) == cells(100, 3, 20, 9),
                    );
                    let mut files: Vec<_> = app
                        .dicom_sources(true)
                        .iter()
                        .map(|s| s.path.clone())
                        .collect();
                    let n = files.len();
                    files.sort();
                    files.dedup();
                    ck.check(
                        "DICOM export writes the source once (20 files)",
                        n == 20 && files.len() == 20,
                    );
                    app.act(Act::DicomInfo);
                    ck.check(
                        "the information window describes the active slice",
                        app.info_text.contains("Slice: 12 / 20"),
                    );
                    ck.notes.push(
                        app.info_text
                            .lines()
                            .find(|l| l.starts_with("Slice"))
                            .unwrap_or("")
                            .to_string(),
                    );
                    app.act(Act::Confirm(false));
                    ck.check(
                        "cine is off in the tiled view, and the reason is shown",
                        app.cine_blocked().is_some_and(|w| w.contains("tiled")),
                    );
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// A late job and an error on the previous page.
    fn late_and_errors(&mut self) {
        let mut phase = 0;
        self.push("late frame and error", move |app, ck| {
            match phase {
                0 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::Sheet(SheetAct::Paged(true)));
                    app.go_to(0, 0);
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    app.hold_results();
                    app.act(Act::Sheet(SheetAct::Page(1)));
                }
                2 => {
                    app.redraw();
                    if app.held() < 9 {
                        return false;
                    }
                    // While 10–18 are in flight, the view moves on to 19–20: seven cells become
                    // empty.
                    app.act(Act::Sheet(SheetAct::Page(1)));
                    app.release_held();
                    app.draw();
                    ck.check(
                        "a late page is not written into the emptied cells",
                        (2..9).all(|i| app.panes[i].shown.is_none()) && honest(app),
                    );
                    app.stop_holding();
                    app.request(false);
                    app.request_pane(1 - app.active.min(1), false);
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "the last page is built correctly",
                        marks(app) == cells(100, 18, 20, 9),
                    );
                    if let Some(w) = app.panes[0].wanted {
                        let before = app.failures.len();
                        app.inject_error(w);
                        // The one failure made here on purpose; any other fails the run.
                        ck.check(
                            "the deliberately injected error was recorded",
                            app.failures.len() == before + 1,
                        );
                        app.failures.truncate(before);
                    }
                    ck.check(
                        "the error is only in its own cell",
                        !app.panes[0].error.is_empty() && app.panes[1].error.is_empty(),
                    );
                    app.act(Act::Sheet(SheetAct::Page(-1)));
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "the error of the previous page is not carried to the new page",
                        app.panes.iter().all(|p| p.error.is_empty())
                            && marks(app) == cells(100, 9, 20, 9),
                    );
                    // Fast forward and back.
                    let mut ok = true;
                    for k in 0..40 {
                        app.act(Act::Sheet(SheetAct::Page(if k % 5 < 3 { 1 } else { -1 })));
                        app.draw();
                        ok &= honest(app);
                    }
                    ck.check(
                        "during fast page turns the text belongs to its own frame",
                        ok,
                    );
                    // In page mode the scroll bar is the page index: the second page.
                    app.go_to(0, 1);
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    click_cell(app, 5);
                    ck.check(
                        "the right page after fast turns",
                        marks(app) == cells(100, 9, 20, 9) && app.active == 5,
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Another series, an unsuitable series and the return to normal.
    fn other_series(&mut self) {
        let mut phase = 0;
        self.push("another series and return", move |app, ck| {
            if !idle(app) {
                return false;
            }
            app.draw();
            match phase {
                0 => {
                    let mr = slot(app, 82, 1, 10);
                    app.act(Act::Series(mr));
                }
                1 => {
                    ck.check(
                        "when a series is selected, only its slices (MR 1–9 / 10)",
                        app.sheet_range() == Some((1, 9, 10)) && marks(app) == cells(400, 0, 10, 9),
                    );
                    shot_main(app, ck, "12e_ardisik_mr");
                    app.key(&Key::Named(NamedKey::PageDown), false);
                }
                2 => {
                    ck.check(
                        "10 slices: a single slice on the second page",
                        marks(app) == cells(400, 9, 10, 9),
                    );
                    let held = state(app);
                    let study = app.study.clone().unwrap();
                    let phase_slot = (0..study.stacks().len())
                        .find(|&i| study.stacks()[i].number == Some(6))
                        .unwrap_or(0);
                    ck.notes.push(format!(
                        "phase series: {} slices, {:?}",
                        study.stacks()[phase_slot].slices.len(),
                        study.stacks()[phase_slot].notes
                    ));
                    app.act(Act::Series(phase_slot));
                    ck.check(
                        "frames at the same position do not count as consecutive, and the reason \
                         is shown",
                        state(app) == held && !app.status.is_empty(),
                    );
                    ck.notes.push(app.status.clone());
                    let ct = slot(app, 81, 1, 20);
                    app.act(Act::Series(ct));
                    app.go_to(0, 1);
                }
                3 => {
                    click_cell(app, 7);
                    ck.check(
                        "Split Screen 1×2: back to independent panes",
                        app.click(GRID_BUTTON) && app.click("grid-1x2"),
                    );
                }
                _ => {
                    ck.check(
                        "the normal grid comes back: 1×2, active slice 17 in the left pane, the \
                         right pane unchanged",
                        app.sheet.is_none()
                            && app.grid == (1, 2)
                            && app.panes[0].slice == 16
                            && app.panes[0].series == slot(app, 81, 1, 20)
                            && (app.panes[1].series, app.panes[1].slice)
                                == (slot(app, 82, 1, 10), 3)
                            && app.panes[1].look.view.zoom == 1.3
                            && marks(app)[0] == Some(116),
                    );
                    shot_main(app, ck, "12e_normale_donus");
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Card = all planes (12 + 10), plane row = that plane only; the scope belongs to the pane.
    fn scopes(&mut self) {
        let mut phase = 0;
        self.push("plane scope", move |app, ck| {
            let playing = app.cine.playing().is_some();
            if !playing && !idle(app) {
                return false;
            }
            app.redraw();
            app.draw();
            let (a, b) = (slot(app, 81, 5, 12), slot(app, 81, 5, 10));
            let key = |app: &mut App, k| app.key(&Key::Named(k), false);
            match phase {
                0 => {
                    app.activate(0);
                    app.act(Act::Tap(a, None, false));
                    app.act(Act::PaneSlice(0, 11));
                }
                1 => {
                    ck.check(
                        "card: 12/22",
                        marks(app)[0] == Some(211) && app.position_in(0) == (11, 22),
                    );
                    wheel(app, 0, -1.0);
                }
                2 => {
                    ck.check(
                        "12 → 13 on the card: moves on to the second plane",
                        marks(app)[0] == Some(300) && app.position_in(0) == (12, 22),
                    );
                    wheel(app, 0, 1.0);
                }
                3 => {
                    ck.check("back: first plane", marks(app)[0] == Some(211));
                    app.act(Act::Tap(a, Some(1), false));
                }
                4 => {
                    ck.check(
                        "plane row: B only, 1/10",
                        marks(app)[0] == Some(300) && app.position_in(0) == (0, 10),
                    );
                    shot_main(app, ck, "12e1_yalniz_plan");
                    wheel(app, 0, 1.0);
                    ck.check(
                        "the wheel back does not spill into A",
                        app.pane().series == b,
                    );
                    key(app, NamedKey::End);
                    wheel(app, 0, -3.0);
                }
                5 => {
                    ck.check(
                        "End and wheel forward: the end of B, 10/10",
                        marks(app)[0] == Some(309) && app.position_in(0) == (9, 10),
                    );
                    app.act(Act::CineSpeed(30));
                    app.act(Act::Cine);
                }
                6 => {
                    if app.pane().slice == 9 {
                        return false;
                    }
                    ck.check(
                        "cine loops inside B",
                        app.pane().series == b && app.pane().slice < 5,
                    );
                    app.act(Act::Cine);
                    key(app, NamedKey::End);
                }
                7 => {
                    app.act(Act::Branch(a));
                    ck.check(
                        "opening the branch does not change the scope",
                        app.position_in(0) == (9, 10),
                    );
                    app.act(Act::Branch(a));
                    app.act(Act::Tap(a, None, false));
                    ck.check(
                        "click on the card again: the slice is kept, counter 22/22",
                        app.position_in(0) == (21, 22)
                            && (app.pane().series, app.pane().slice) == (b, 9),
                    );
                    key(app, NamedKey::Home);
                }
                8 => {
                    app.act(Act::Tap(a, Some(0), false));
                    ck.check(
                        "the scope changes even on the same first slice: 1/12",
                        app.position_in(0) == (0, 12) && marks(app)[0] == Some(200),
                    );
                    app.activate(1);
                    app.act(Act::Tap(a, Some(1), false));
                }
                9 => {
                    ck.check(
                        "the scopes of the two panes are independent: A 12, B 10",
                        app.position_in(0).1 == 12 && app.position_in(1).1 == 10,
                    );
                    app.activate(0);
                    app.act(Act::Tap(a, None, false));
                    ck.check(
                        "the card scope in one pane does not affect the other",
                        app.position_in(0).1 == 22 && app.position_in(1).1 == 10,
                    );
                    app.act(Act::PaneSlice(0, 11));
                    app.act(Act::Rescan);
                }
                10 => {
                    ck.check(
                        "scopes are kept across a rescan",
                        app.position_in(0) == (11, 22) && app.position_in(1).1 == 10,
                    );
                    app.act(Act::Sheet(SheetAct::Grid(3, 3)));
                }
                11 => {
                    let mut want = cells(200, 9, 12, 3);
                    want.extend(cells(300, 0, 10, 6));
                    ck.check(
                        "3×3 in the card scope crosses the plane boundary: 10–18 / 22",
                        app.sheet_range() == Some((10, 18, 22)) && marks(app) == want,
                    );
                    shot_main(app, ck, "12e1_kart_siniri");
                    app.act(Act::Tap(a, Some(1), false));
                }
                12 => {
                    ck.check(
                        "plane row in the grid: B only, 1–9 / 10",
                        app.sheet_range() == Some((1, 9, 10)) && marks(app) == cells(300, 0, 10, 9),
                    );
                    app.act(Act::Tap(a, None, false));
                    ck.check(
                        "click on the card in the grid: 22, and the active slice is kept",
                        app.sheet_range().is_some_and(|r| r.2 == 22)
                            && app.sheet.as_ref().unwrap().frame() == (b, 0),
                    );
                    app.act(Act::Sheet(SheetAct::Off));
                }
                13 => {
                    ck.check(
                        "return to normal: the left pane in the card scope, the right one a \
                         single plane",
                        app.position_in(0) == (12, 22) && app.position_in(1).1 == 10,
                    );
                    // The layout that the next steps expect.
                    let (ct, mr) = (slot(app, 81, 1, 20), slot(app, 82, 1, 10));
                    app.assign_to(1, mr);
                    app.assign_to(0, ct);
                    app.act(Act::PaneSlice(1, 3));
                    app.act(Act::PaneSlice(0, 16));
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    fn tree(&mut self, _root: Root) {
        let mut phase = 0;
        let mut before = Vec::new();
        let mut since = Instant::now();
        let mut view = 0;
        self.push("plane tree", move |app, ck| {
            if !idle(app) || since.elapsed().as_millis() < 450 {
                return false;
            }
            app.draw();
            since = Instant::now();
            // Card order: MR Series 1, CT Series 1, CT Series 5 (two planes), CT Series 6.
            let a = slot(app, 81, 5, 12);
            let b = slot(app, 81, 5, 10);
            let open = |app: &App| app.hits.iter().any(|h| h.0 == "plan-2");
            match phase {
                0 => {
                    app.set_grid(1, 3);
                    before = state(app);
                }
                1 => {
                    let clicks = app.click("seri") && app.click("seri");
                    ck.check(
                        "a double-click on the card opens the planes",
                        clicks && open(app),
                    );
                    ck.check(
                        "a double-click does not change the grid and assigns nothing to the empty \
                         pane",
                        state(app) == before && app.active == 0,
                    );
                }
                2 => {
                    ck.check(
                        "after the assignment is undone the image is the old slice",
                        marks(app)[0] == Some(116) && state(app) == before,
                    );
                    app.act(Act::SeriesView(view as u8));
                    app.draw();
                    shot_main(
                        app,
                        ck,
                        ["12e_agac_buyuk", "12e_agac_kompakt", "12e_agac_metin"][view],
                    );
                    view += 1;
                    if view < 3 {
                        return false;
                    }
                    app.act(Act::SeriesView(0));
                    app.draw();
                }
                3 => {
                    ck.check("a single click on the plane row", app.click("plan-2"));
                }
                4 => {
                    ck.check(
                        "the plane opens from the start in the active pane, and the empty pane \
                         stays empty",
                        app.panes[0].series == b
                            && app.panes[0].slice == 0
                            && !app.panes[2].assigned
                            && marks(app)[0] == Some(300),
                    );
                    shot_main(app, ck, "12e_agac_plan_secili");
                    before = state(app);
                    ck.check(
                        "a double-click on the plane row closes the branch, and the pane does not \
                         change",
                        app.click("plan-1") && app.click("plan-1") && !open(app),
                    );
                }
                5 => {
                    ck.check(
                        "the panes are the same after the double-click",
                        state(app) == before,
                    );
                    ck.check(
                        "a single click on the plane button opens it",
                        app.click("seri-1") && {
                            let chip = app.branch_key(a).unwrap();
                            app.act(Act::Branch(a));
                            app.draw();
                            app.branches.contains(&chip) && open(app)
                        },
                    );
                }
                6 => {
                    before = state(app);
                    for _ in 0..4 {
                        app.click("seri");
                    }
                    ck.check(
                        "four fast clicks: close and open; the panes are the same",
                        open(app) && state(app) == before,
                    );
                    app.click_held("seri", egui::Modifiers::CTRL);
                    ck.check(
                        "Ctrl+click is multiple selection and does not change the branch",
                        !app.picks.is_empty() && open(app),
                    );
                    app.act(Act::ClearPicks);
                }
                7 => {
                    // Drag the plane row to the third pane.
                    let from = app
                        .hits
                        .iter()
                        .find(|h| h.0 == "plan-1")
                        .unwrap()
                        .1
                        .center();
                    let v = app.panes[2].viewport;
                    let ppp = f64::from(app.ctx.pixels_per_point());
                    let to = egui::pos2(
                        ((v.x + v.w / 2.0) / ppp) as f32,
                        ((v.y + v.h / 2.0) / ppp) as f32,
                    );
                    app.egui_drag(from, to);
                    ck.check(
                        "when the plane row is dragged, only that plane opens in that pane",
                        app.panes[2].assigned
                            && app.panes[2].series == a
                            && app.panes[2].slice == 0
                            && state(app)[..2] == before[..2],
                    );
                }
                8 => {
                    app.activate(0);
                    app.act(Act::Sheet(SheetAct::On));
                    app.draw();
                    app.click("plan-1");
                }
                9 => {
                    ck.check(
                        "plane row in the tiled view: only the slices of that plane (1–9 / 12)",
                        app.sheet_range() == Some((1, 9, 12)) && marks(app) == cells(200, 0, 12, 9),
                    );
                    shot_main(app, ck, "12e_agac_ardisik");
                    app.act(Act::Sheet(SheetAct::Page(1)));
                    app.act(Act::Sheet(SheetAct::Page(1)));
                }
                10 => {
                    ck.check(
                        "at the end of the plane it does not move on to the next plane",
                        app.sheet_range() == Some((10, 12, 12))
                            && marks(app) == cells(200, 9, 12, 9),
                    );
                    before = state(app);
                    app.click("seri");
                    app.click("seri");
                }
                _ => {
                    ck.check(
                        "in the tiled view a double-click only closes the branch",
                        !open(app) && state(app) == before && marks(app) == cells(200, 9, 12, 9),
                    );
                    app.act(Act::Branch(a));
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Second patient: the same series number, its own grid.
    fn patients_apart(&mut self, root: Root) {
        let mut phase = 0;
        let mut held = (Vec::new(), None);
        self.push("two patients", move |app, ck| {
            if !idle(app) {
                return false;
            }
            app.draw();
            match phase {
                0 => {
                    held = (state(app), app.sheet_range());
                    let two = root
                        .borrow()
                        .as_ref()
                        .map(|d| d.path().join("HASTA IKI"))
                        .unwrap_or_default();
                    app.drop_path(two);
                }
                1 => {
                    if app.tabs.len() < 2 {
                        return false;
                    }
                    // A new patient does not come in front of the open one: its tab is selected.
                    app.act(Act::Tab(1));
                }
                2 => {
                    ck.check(
                        "the second patient opens with the normal grid and the plane branch closed",
                        app.sheet.is_none()
                            && !app.hits.iter().any(|h| h.0 == "plan-1")
                            && app.panes.len() == 1,
                    );
                    app.act(Act::Tab(0));
                }
                3 => {
                    ck.check(
                        "on returning to the first patient its tiled view and page are in place",
                        (state(app), app.sheet_range()) == held
                            && marks(app) == cells(200, 9, 12, 9)
                            && app.hits.iter().any(|h| h.0 == "plan-1"),
                    );
                    app.act(Act::Rescan);
                }
                4 => {
                    ck.check(
                        "a rescan with the same content does not disturb the view",
                        (state(app), app.sheet_range()) == held,
                    );
                    app.act(Act::Sheet(SheetAct::Off));
                }
                5 => {
                    ck.check(
                        "the stored normal grid comes back as 1×3",
                        app.grid == (1, 3) && app.panes[1].series == slot(app, 82, 1, 10),
                    );
                    app.act(Act::Tab(1));
                }
                6 => {
                    app.act(Act::Sheet(SheetAct::On));
                }
                7 => {
                    ck.check(
                        "9 slices on a single page for the second patient",
                        app.sheet_range() == Some((1, 9, 9)) && marks(app) == cells(500, 0, 9, 9),
                    );
                    wheel(app, 0, -1.0);
                    ck.check("on a single page the wheel stays in place", app.active == 0);
                }
                _ => {
                    app.close_study();
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Page turn time on 512² slices: from the wheel to the new frames of nine cells.
    fn page_speed(&mut self) {
        let mut phase = 0;
        let mut _dir = None;
        let mut at = Instant::now();
        let mut times: Vec<f64> = Vec::new();
        let mut base = 0;
        let mut from = DecodeCounts::default();
        let mut uploads = 0;
        self.push("page speed", move |app, ck| {
            match phase {
                0 => {
                    match fixture::anatomy(512, 120) {
                        Ok(d) => {
                            app.drop_path(d.path().to_path_buf());
                            _dir = Some(d);
                        }
                        Err(_) => {
                            ck.check("anatomy fixture", false);
                            return true;
                        }
                    }
                    phase = 1;
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::Sheet(SheetAct::On));
                    app.act(Act::Sheet(SheetAct::Paged(false)));
                    phase = 10;
                }
                // Slice by slice: from the wheel to nine cells being ready.
                10 => {
                    if !idle(app) {
                        return false;
                    }
                    from = app.decode_counts;
                    uploads = app.gpu_uploads;
                    wheel(app, 0, -1.0);
                    at = Instant::now();
                    phase = 11;
                }
                11 => {
                    if !idle(app) {
                        return false;
                    }
                    times.push(at.elapsed().as_secs_f64() * 1000.0);
                    if times.len() < 24 {
                        wheel(app, 0, -1.0);
                        at = Instant::now();
                        return false;
                    }
                    times.sort_by(f64::total_cmp);
                    ck.num("birer_adim_p50_ms", times[12]);
                    ck.num("birer_adim_en_cok_ms", times[23]);
                    // The thumbnail of the series is made when the window has nothing else to do;
                    // on a slow build that moment lies between two steps. It is counted, but apart.
                    let work = app.decode_counts.since(from);
                    ck.num("birer_24_adim_cozum", work.physical as f64);
                    ck.num("single_24_foreground_decodes", work.foreground() as f64);
                    ck.num("single_24_background_decodes", work.background as f64);
                    ck.num("single_24_cache_hits", work.hits as f64);
                    ck.num("single_24_joined", work.joined as f64);
                    ck.num("single_24_cancelled", work.cancelled as f64);
                    ck.num("single_24_late", work.stale as f64);
                    ck.num("birer_24_adim_yukleme", (app.gpu_uploads - uploads) as f64);
                    ck.check(
                        "at most 24 decodes and uploads in 24 single steps (eight images are \
                         reused)",
                        work.is_one_frame_per_step(24, app.stack_count() as u64)
                            && app.gpu_uploads - uploads <= 24,
                    );
                    times.clear();
                    app.act(Act::Sheet(SheetAct::Paged(true)));
                    app.go_to(0, 0);
                    phase = 2;
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    base = app.physical_decodes;
                    wheel(app, 0, -1.0);
                    at = Instant::now();
                    phase = 3;
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    times.push(at.elapsed().as_secs_f64() * 1000.0);
                    if times.len() < 24 {
                        // The first 12 forward (new frames), then back (cache).
                        let n = if times.len() < 12 { -1.0 } else { 1.0 };
                        wheel(app, 0, n);
                        at = Instant::now();
                        return false;
                    }
                    let mut ahead = times[..12].to_vec();
                    let mut back = times[12..].to_vec();
                    ahead.sort_by(f64::total_cmp);
                    back.sort_by(f64::total_cmp);
                    ck.num("sayfa_ileri_p50_ms", ahead[6]);
                    ck.num("sayfa_ileri_en_cok_ms", ahead[11]);
                    ck.num("sayfa_geri_p50_ms", back[6]);
                    ck.num("sayfa_geri_en_cok_ms", back[11]);
                    ck.num("cozum", (app.physical_decodes - base) as f64);
                    ck.check(
                        "only the visible frames are decoded (not the volume or the whole series)",
                        app.physical_decodes - base <= 120 && app.mpr.window.is_none(),
                    );
                    app.close_study();
                    _dir = None;
                    return true;
                }
            }
            false
        });
    }

    /// Esc: the menu, the operation in progress, then the window. At the level of the key handler
    /// (real window messages: `tools/12e/keys.ps1`).
    fn escapes(&mut self) {
        let esc = Key::Named(NamedKey::Escape);
        let mut phase = 0;
        let mut _dir = None;
        let mut before = None;
        self.push("Esc", move |app, ck| {
            // MPR closes as in `mpr_event`: the window closes on Flow::Close.
            let press = |app: &mut App, repeat: bool| -> bool {
                let Some(w) = app.mpr.window.as_mut() else {
                    return false;
                };
                let close = matches!(w.key(&esc, repeat), crate::mpr::Flow::Close);
                if close {
                    app.mpr.close();
                }
                close
            };
            match phase {
                0 => {
                    if app.presenter.is_none() || !app.fonts_ready() {
                        return false;
                    }
                    let Ok(d) = fixture::sheets() else {
                        ck.check("fixture", false);
                        return true;
                    };
                    app.drop_path(d.path().join("HASTA BIR"));
                    _dir = Some(d);
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    app.set_grid(1, 1);
                    let first = slot(app, 81, 1, 20);
                    app.act(Act::Series(first));
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::Mpr);
                }
                3 => {
                    let Some(w) = app.mpr.window.as_mut() else {
                        return false;
                    };
                    let preparing = matches!(w.phase, Phase2::Preparing);
                    w.phase = Phase2::Preparing;
                    ck.notes
                        .push(format!("MPR first Esc: preparing {preparing}"));
                    ck.check(
                        "while MPR is preparing, a held Esc does not close it, and a single Esc \
                         does",
                        !press(app, true) && press(app, false) && app.mpr.window.is_none(),
                    );
                    ck.check(
                        "the main window is open, with no close question",
                        app.study.is_some() && app.dialog.is_none(),
                    );
                    app.act(Act::Mpr);
                }
                4 => {
                    let Some(w) = app.mpr.window.as_mut() else {
                        return false;
                    };
                    w.window.request_redraw();
                    if !w.settled() {
                        return false;
                    }
                    egui::Popup::open_id(&w.ctx, egui::Id::unique("esc-check"));
                    let open = egui::Popup::is_any_open(&w.ctx);
                    ck.check(
                        "MPR: the first Esc only closes the open menu",
                        open && !press(app, false)
                            && app
                                .mpr
                                .window
                                .as_ref()
                                .is_some_and(|w| !egui::Popup::is_any_open(&w.ctx)),
                    );
                    let held = app.mpr.window.as_mut().is_some_and(|w| {
                        let r = w.center_rect;
                        let at = ((r.x0 * 3.0 + r.x1) / 4.0, (r.y0 * 3.0 + r.y1) / 4.0);
                        mv(w, at);
                        w.pointer_press(Button::Right);
                        mv(w, (at.0 + 30.0, at.1 + 20.0));
                        w.ctl.dragging()
                    });
                    ck.check(
                        "MPR: Esc cancels the drag in progress",
                        held && !press(app, false),
                    );
                    if let Some(w) = app.mpr.window.as_mut() {
                        w.pointer_release(Button::Right);
                        w.phase = Phase2::Failed("check".into());
                    }
                    ck.check("MPR: Esc closes on the error screen", press(app, false));
                    app.act(Act::Mpr);
                    app.act(Act::Mip);
                }
                5 => {
                    let (Some(m), Some(w)) =
                        (app.mpr.window.as_ref(), app.slab.window.as_deref_mut())
                    else {
                        return false;
                    };
                    m.window.request_redraw();
                    w.window.request_redraw();
                    let ready = matches!(m.phase, Phase2::Ready);
                    if !w.page3d && w.settled() {
                        w.act(crate::slab::paint::Act::Page3d(true));
                    }
                    if !ready || !w.settled_3d() {
                        return false;
                    }
                    before = Some(w.series.clone());
                    let v = w.volume3d.as_mut().unwrap();
                    v.armed = Some(false);
                    w.escape(false);
                    ck.check(
                        "3D: the first Esc drops the pending Remove tool, and the window stays open",
                        !w.close_requested
                            && w.volume3d.as_ref().is_some_and(|v| v.armed.is_none()),
                    );
                    w.escape(true);
                    ck.check("3D: a held Esc does not close", !w.close_requested);
                    w.escape(false);
                    ck.check("3D: the next separate Esc closes", w.close_requested);
                }
                6 => {
                    if app.slab.window.is_some() {
                        return false;
                    }
                    ck.check(
                        "of two windows only the focused one closed; the main window is open",
                        app.mpr.window.is_some() && app.dialog.is_none(),
                    );
                    app.mpr.close();
                    let other = slot(app, 81, 5, 12);
                    app.act(Act::Series(other));
                }
                7 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::Mip);
                }
                8 => {
                    let Some(w) = app.slab.window.as_deref_mut() else {
                        return false;
                    };
                    ck.check(
                        "opening with another series: no old frame and no old cut",
                        Some(&w.series) != before.as_ref()
                            && w.shown.is_none()
                            && w.volume3d.as_ref().is_none_or(|v| v.cuts() == 0),
                    );
                    w.phase = crate::slab::Phase::Failed("check".into());
                    w.escape(false);
                    ck.check("3D / MIP: Esc closes on the error screen", w.close_requested);
                }
                _ => {
                    if app.slab.window.is_some() {
                        return false;
                    }
                    app.close_study();
                    _dir = None;
                    return true;
                }
            }
            phase += 1;
            false
        });
    }
}
