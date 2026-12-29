//! `--daily-smoke`: everyday behaviors of the C++ program that were added to the Rust one, in real
//! windows: manual W/L, the scope of area zoom and free rotation, storing the view when the grid
//! shrinks, what Esc closes, the shared measurement preferences and shortcuts of MPR, and the
//! custom window of the MIP window.

use super::*;
use crate::app::Dialog;
use crate::input::Tool;
use crate::presets::PresetRef;
use crate::saving::Origin;
use crate::slab::{SlabWindow, paint::Act as SAct, state};
use lean_mpr::measure::Tool as Measure;

fn main_idle(app: &mut App) -> bool {
    app.redraw();
    app.scanning.is_none()
        && app.study.is_some()
        && app.panes.iter().all(|p| {
            !p.assigned
                || matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        })
}

/// A drag in the active pane, in pane fractions.
fn drag_pane(app: &mut App, from: (f64, f64), to: (f64, f64)) {
    let v = app.panes[app.active].viewport;
    let at = |p: (f64, f64)| (v.x + v.w * p.0, v.y + v.h * p.1);
    app.cursor = at(from);
    app.press(Button::Left);
    app.drag_to(at(to));
    app.release(Button::Left);
}

fn slab(app: &mut App) -> Option<&mut SlabWindow> {
    app.slab.window.as_deref_mut()
}

fn near(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
}

/// The smoothing preview does not override the panes' own choice; once saved, it also applies to
/// the other tabs.
fn smoothing_preview(app: &mut App, ck: &mut Ck) {
    let on = crate::pane::smooth();
    let here = app.tab;
    app.pane_mut().look.sharp = on;
    let toggle = |app: &mut App, on: bool| {
        app.act(Act::Settings);
        if let Some(e) = app.settings.as_mut() {
            e.s_mut().smooth = on;
        }
        app.preview_settings();
    };
    toggle(app, !on);
    app.pane_mut().look.sharp = !on;
    app.act(Act::Confirm(false));
    ck.check(
        "Cancel: the pane's own smoothing choice comes back",
        app.pane().look.sharp == on && crate::pane::smooth() == on,
    );
    app.pane_mut().look.sharp = !on;
    toggle(app, !on);
    app.act(Act::SaveSettings);
    let other = (0..app.tabs.len()).find(|&i| Some(i) != here);
    if let (Some(i), Some(here)) = (other, here) {
        app.activate_tab(i);
        app.activate_tab(here);
    }
    ck.check(
        "the saved smoothing is applied to the pane",
        app.pane().look.sharp == on && crate::pane::smooth() != on,
    );
    if let (Some(i), Some(here)) = (other, here) {
        toggle(app, on);
        app.act(Act::SaveSettings);
        app.activate_tab(i);
        ck.check(
            "the saved smoothing is also applied to the stored panes of the other tab",
            app.panes.iter().all(|p| p.look.sharp != on),
        );
        app.activate_tab(here);
    }
}

impl MprCheck {
    pub fn daily(shots: Option<std::path::PathBuf>) -> Self {
        let mut s = Self {
            name: "daily",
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
        let mut fixture = None;
        s.push("synthetic CT", move |app, ck| {
            if fixture.is_some() {
                return main_idle(app);
            }
            match crate::fixture::anatomy(192, 128) {
                Ok(dir) => {
                    app.drop_path(dir.path().to_path_buf());
                    fixture = Some(dir);
                    false
                }
                Err(_) => {
                    ck.check("fixture", false);
                    true
                }
            }
        });
        s.manual_window();
        s.view_tools();
        s.mpr_habits();
        s.mip_habits();
        s.cards_and_picks();
        s.tabs_and_files();
        s.close_over_settings();
        s.signal_presets();
        s.push("finish", |app, _| {
            app.close_study();
            true
        });
        s
    }

    fn manual_window(&mut self) {
        let mut drawn = 0;
        self.push("manual W/L", move |app, ck| {
            if drawn == 0 {
                app.act(Act::ManualWindow);
            }
            drawn += 1;
            if drawn < 5 {
                app.redraw();
                return false;
            }
            ck.check(
                "the manual W/L dialog opens with the pane's current value and is ready for typing",
                app.dialog == Some(Dialog::Manual)
                    && crate::presets::parse_window(&app.manual.level, &app.manual.width).is_ok()
                    && app.ctx.egui_wants_keyboard_input(),
            );
            shot_main(app, ck, "12d_elle_wl");
            let before = format!("{:?}", app.pane().look);
            app.manual.width = "0".into();
            app.act(Act::ManualApply);
            ck.check(
                "invalid width: an explicit reason, the dialog stays open, the image is the same",
                app.dialog == Some(Dialog::Manual)
                    && app.manual.error.contains("Width")
                    && format!("{:?}", app.pane().look) == before,
            );
            app.manual.width = "850,5".into();
            app.manual.level = "-120".into();
            app.act(Act::ManualApply);
            let look = app.pane().look;
            ck.check(
                "a valid value is applied exactly to the active pane, and the name becomes Custom",
                app.dialog.is_none()
                    && look.window_level == Some((-120.0, 850.5))
                    && look.preset == PresetRef::Manual,
            );
            true
        });
    }

    fn view_tools(&mut self) {
        self.push("view tools", |app, ck| {
            if !main_idle(app) {
                return false;
            }
            // Reset: inversion stays, zoom and W/L return.
            app.act(Act::Invert);
            app.pane_mut().look.view.zoom = 3.0;
            app.act(Act::Reset);
            let look = app.pane().look;
            ck.check(
                "Reset restores zoom and W/L and keeps the inversion",
                look.invert && look.view.zoom == 1.0 && look.window_level.is_none(),
            );
            app.act(Act::Invert);

            for (name, act) in [
                ("tool", Act::Tool(Tool::Pan)),
                ("Fit to Window", Act::Fit),
                ("Reset View", Act::Reset),
                ("Area Zoom", Act::BoxZoom),
            ] {
                app.act(Act::FineRotate);
                let armed = app.fine_armed;
                app.act(act);
                ck.check(
                    format!("free rotation is dropped when {name} is selected"),
                    armed && !app.fine_armed,
                );
            }
            // Area Zoom was just armed; with the preference on it finishes and returns to Scroll
            // Slices.
            app.return_to_scroll = true;
            drag_pane(app, (0.3, 0.3), (0.6, 0.6));
            ck.check(
                "Scroll Slices after area zoom (preference on)",
                app.pane().look.view.zoom > 1.5 && !app.box_armed && app.tool == Tool::Scroll,
            );
            app.act(Act::Fit);
            app.return_to_scroll = false;
            app.act(Act::Tool(Tool::Pan));
            app.act(Act::BoxZoom);
            drag_pane(app, (0.3, 0.3), (0.6, 0.6));
            ck.check(
                "with the preference off the tool stays and the next area is awaited",
                app.box_armed && app.tool == Tool::Pan,
            );
            let zoom = app.pane().look.view;
            let v = app.pane().viewport;
            drag_pane(app, (0.5, 0.5), (0.5 + 2.0 / v.w, 0.5));
            ck.check(
                "very small area: a warning is shown, the view does not change, and the tool is \
                 dropped",
                app.status.contains("too small") && app.pane().look.view == zoom && !app.box_armed,
            );
            app.return_to_scroll = true;
            app.act(Act::Tool(Tool::Scroll));
            app.act(Act::Fit);
            true
        });
        let mut stage = 0;
        self.push("the grid shrinks", move |app, ck| {
            if !main_idle(app) {
                return false;
            }
            stage += 1;
            match stage {
                1 => {
                    app.set_grid(1, 2);
                    app.assign_to(0, 0);
                    app.assign_to(1, 1);
                    false
                }
                2 => {
                    app.panes[1].look.view.zoom = 2.5;
                    app.panes[1].look.window_level = Some((10.0, 200.0));
                    app.set_grid(1, 1);
                    app.assign_to(0, 1);
                    let look = app.panes[0].look;
                    ck.check(
                        "the zoom and W/L of the closed pane are stored with its series",
                        look.view.zoom == 2.5 && look.window_level == Some((10.0, 200.0)),
                    );
                    app.assign_to(0, 0);
                    false
                }
                _ => {
                    // Esc: for a patient with a single study the active study is asked about; No
                    // closes nothing.
                    app.key(&Key::Named(NamedKey::Escape), false);
                    let asked = app.dialog;
                    app.act(Act::Confirm(false));
                    ck.check(
                        "Esc asks without closing anything",
                        matches!(asked, Some(Dialog::ClosePatient | Dialog::ClosePart(_)))
                            && app.study.is_some(),
                    );
                    true
                }
            }
        });
    }

    fn mpr_habits(&mut self) {
        let mut asked = false;
        self.push("open MPR", move |app, _| {
            if !asked {
                if !main_idle(app) {
                    return false;
                }
                asked = true;
                app.act(Act::Mpr);
                return false;
            }
            app.redraw();
            win(app).is_some_and(|w| {
                w.window.request_redraw();
                w.settled()
            })
        });
        self.push("shared MPR shortcuts and preferences", |app, ck| {
            let saved = crate::mpr::paint::hand();
            let count = |w: &MprWindow| w.ctl.tally.measures_done;
            let done = |app: &mut App, act| app.aux_command(Origin::Mpr, &act);
            let tool = done(app, Act::Tool(Tool::Measure(crate::measure::Kind::Length)));
            let brain = done(app, Act::Preset(PresetRef::Builtin(1)));
            let other = done(app, Act::DicomInfo);
            let Some(w) = win(app) else {
                ck.check("MPR window", false);
                return true;
            };
            let voi = w.session.as_ref().map(|s| s.requested().voi);
            let want = crate::presets::window(PresetRef::Builtin(1)).flatten();
            ck.check(
                "assigned keys do the same job in MPR (Distance, Brain); a command without a \
                 counterpart passes through",
                tool && brain
                    && !other
                    && w.ctl.tool == Measure::Distance
                    && voi.map(|v| (v.center, v.width)) == want,
            );
            let Some(at) = map(w, 0).map(|m| m.rect) else {
                ck.check("MPR frame", false);
                return true;
            };
            let p = |x: f64, y: f64| (at.x0 + at.width() * x, at.y0 + at.height() * y);
            // By dragging; preference on: returns to navigation after the measurement.
            crate::mpr::paint::set_hand(crate::mpr::paint::Hand {
                click_length: false,
                back: true,
                ..saved
            });
            let n = count(w);
            drag(w, p(0.3, 0.3), p(0.5, 0.4), Button::Left, 4);
            ck.check(
                "MPR: returns to navigation when the measurement is finished (preference on)",
                count(w) == n + 1 && w.ctl.tool == Measure::None,
            );
            // Two clicks; preference off: the tool stays.
            crate::mpr::paint::set_hand(crate::mpr::paint::Hand {
                click_length: true,
                back: false,
                ..saved
            });
            w.act(MAct::Tool(Measure::Distance));
            let click = |w: &mut MprWindow, at| {
                mv(w, at);
                w.pointer_press(Button::Left);
                w.pointer_release(Button::Left);
            };
            click(w, p(0.3, 0.6));
            let waiting = count(w) == n + 1 && w.ctl.dragging();
            click(w, p(0.3, 0.6));
            let still = count(w) == n + 1 && w.ctl.dragging();
            mv(w, p(0.5, 0.65));
            click(w, p(0.6, 0.7));
            ck.check(
                "MPR: two-click distance; a second click at the same place does not finish, and \
                 the tool stays",
                waiting && still && count(w) == n + 2 && w.ctl.tool == Measure::Distance,
            );
            click(w, p(0.4, 0.4));
            let _ = w.key(&Key::Named(NamedKey::Escape), false);
            ck.check(
                "MPR: Esc drops the pending distance, and the window stays open",
                count(w) == n + 2 && !w.ctl.dragging(),
            );
            w.act(MAct::Tool(Measure::None));
            crate::mpr::paint::set_hand(saved);
            true
        });
        let mut frames = 0;
        self.push("MPR measurement view", move |app, ck| {
            if let Some(w) = win(app) {
                w.window.request_redraw();
            }
            frames += 1;
            if frames < 4 {
                return false;
            }
            shot(app, ck, "12d_mpr_olcum");
            true
        });
        self.mpr_upload_errors();
        self.push("close MPR", |app, _| {
            app.mpr.close();
            true
        });
    }

    /// Sync and the Shift point on a multi-plane card; multiple selection in the list; the list
    /// view.
    fn cards_and_picks(&mut self) {
        let mut stage = 0;
        let mut fixture = None;
        self.push("multi-plane card and selection", move |app, ck| {
            if fixture.is_none() {
                let Ok(dir) = crate::fixture::one_card() else {
                    ck.check("one-card fixture", false);
                    return true;
                };
                app.close_study();
                app.drop_path(dir.path().to_path_buf());
                fixture = Some(dir);
                return false;
            }
            if !main_idle(app) {
                return false;
            }
            stage += 1;
            // The cards of study 63: Series 2 (12 axial + 8 coronal), clip, Series 3 (6 + 5 axial),
            // …
            let Some(study) = app.study.clone() else {
                return true;
            };
            let cards = &study.cards(true).list;
            let of = |lens: &[usize]| {
                cards
                    .iter()
                    .find(|c| c.plans.iter().map(|p| p.len).eq(lens.iter().copied()))
                    .map(crate::catalog::Card::first)
            };
            let (Some(two), Some(three)) = (of(&[12, 8]), of(&[6, 5])) else {
                ck.check("kartlar", false);
                return true;
            };
            match stage {
                1 => {
                    app.set_grid(1, 2);
                    app.assign_to(0, two);
                    app.assign_to(1, three);
                    app.go_to(1, 4);
                    return false;
                }
                2 => {
                    app.act(Act::Sync);
                    app.act(Act::PaneSlice(0, 3));
                    ck.check(
                        "sync moves on to the next plane on a multi-plane card (4 + 3 = 7)",
                        app.position_in(1) == (7, 11),
                    );
                    // Sync does not move from an axial to a coronal plane: the family differs.
                    app.go_to(0, 10);
                    app.go_to(1, 4);
                    app.act(Act::PaneSlice(1, 7));
                    let stayed = app.position_in(0).0;
                    app.go_to(0, 14);
                    app.act(Act::Sync);
                    ck.check(
                        "sync does not carry over to a plane with another orientation",
                        stayed == 10,
                    );
                    return false;
                }
                3 => {
                    // Source: Series 3 axial; the target card is on the coronal plane.
                    let from = app.panes[1].series;
                    let z = study.stacks()[from].slices[app.panes[1].slice].plane;
                    app.navigate(1, (16.0, 16.0));
                    let p = &app.panes[0];
                    let to = study.stacks()[p.series].slices[p.slice].plane;
                    let near = match (z, to) {
                        (Some(a), Some(b)) => (a.origin().0.z - b.origin().0.z).abs() < 1.01,
                        _ => false,
                    };
                    ck.check(
                        "the Shift point is searched for in all planes of the card",
                        near && app.position_in(0).0 != 14,
                    );
                    app.go_to(0, 11);
                    app.go_to(1, 4);
                    return false;
                }
                4 => {
                    // During the drag both panes switch to the other plane of their card.
                    app.act(Act::Tool(Tool::Scroll));
                    let v = app.panes[0].viewport;
                    app.cursor = (v.x + v.w * 0.5, v.y + v.h * 0.5);
                    app.press(Button::Left);
                    app.go_to(0, 14);
                    app.go_to(1, 8);
                    let crossed = (app.position_in(0).0, app.position_in(1).0) == (14, 8);
                    app.key(&Key::Named(NamedKey::Escape), false);
                    app.release(Button::Left);
                    ck.check(
                        "Esc returns the drag to the plane and slice where it started, and the \
                         other pane too",
                        crossed
                            && (app.position_in(0).0, app.position_in(1).0) == (11, 4)
                            && app.dialog.is_none(),
                    );
                    // The plane of a hidden pane changes while another is maximized.
                    app.toggle_maximize(0);
                    app.go_to(1, 8);
                    app.toggle_maximize(0);
                    let p = &app.panes[1];
                    ck.check(
                        "a pane that switched to another plane while hidden requests its own \
                         image when it comes back",
                        p.wanted.map(|w| (w.series, w.slice)) == Some((p.series, p.slice)),
                    );
                    return false;
                }
                5 => {
                    app.set_grid(1, 1);
                    app.assign_to(0, two);
                    return false;
                }
                _ => {}
            }
            app.act(Act::SeriesView(0));
            app.draw();
            let ctrl = app.click_held("seri-2", egui::Modifiers::CTRL);
            ck.check(
                "Ctrl+click: two series are selected together with the active one, and the image \
                 does not change",
                ctrl && app.picks.len() == 2
                    && app.picks.contains(&two)
                    && app.pane().series == two
                    && app.status.contains("2 series"),
            );
            shot_main(app, ck, "12d_seri_secimi");
            app.key(&Key::Named(NamedKey::Escape), false);
            ck.check(
                "Esc drops only the selection",
                app.picks.is_empty() && app.dialog.is_none(),
            );
            let first: Vec<usize> = cards
                .iter()
                .map(crate::catalog::Card::first)
                .take(4)
                .collect();
            app.picks = vec![first[2], first[0], first[1]];
            app.act(Act::OpenPicks(None));
            let got: Vec<usize> = app.panes.iter().map(|p| p.series).collect();
            ck.check(
                "three selected series open in a 1×3 grid in list order",
                app.grid == (1, 3) && got.len() == 3 && app.picks.is_empty() && {
                    let mut a = got.clone();
                    let mut b = first[..3].to_vec();
                    a.sort_unstable();
                    b.sort_unstable();
                    a == b
                },
            );
            app.picks = vec![first[3], first[0]];
            app.act(Act::OpenPicks(Some(1)));
            ck.check(
                "two series are placed starting from the pane they were dropped on, and the grid \
                 stays the same",
                app.grid == (1, 3)
                    && app.panes[0].series == got[0]
                    && [first[3], first[0]].contains(&app.panes[1].series)
                    && [first[3], first[0]].contains(&app.panes[2].series),
            );
            for (view, name) in [(2, "12d_liste_metin"), (1, "12d_liste_kompakt"), (0, "")] {
                app.act(Act::SeriesView(view));
                app.draw();
                app.draw();
                if view > 0 {
                    shot_main(app, ck, name);
                }
            }
            true
        });
    }

    /// Tab ordering and the close question on a middle click; a single file opens on its own image.
    fn tabs_and_files(&mut self) {
        let mut stage = 0;
        let mut fixture = None;
        let mut file = std::path::PathBuf::new();
        self.push("tabs and a single file", move |app, ck| {
            if fixture.is_none() {
                let Ok(dir) = crate::fixture::compare() else {
                    ck.check("comparison fixture", false);
                    return true;
                };
                app.close_study();
                app.drop_path(dir.path().to_path_buf());
                fixture = Some(dir);
                return false;
            }
            if !main_idle(app) {
                return false;
            }
            stage += 1;
            if stage == 1 {
                let names = |app: &App| -> Vec<Option<String>> {
                    app.tabs
                        .iter()
                        .map(|t| {
                            let p = &t.study.parts()[0];
                            crate::info::patient_name(&p.study().demographics)
                                .map(|n| crate::presets::fold(&n))
                        })
                        .collect()
                };
                app.activate_tab(app.tabs.len() - 1);
                let active = app.study.clone();
                app.tabs.reverse();
                app.tab = app.tabs.iter().position(|t| {
                    active
                        .as_ref()
                        .is_some_and(|a| std::sync::Arc::ptr_eq(a, &t.study))
                });
                app.act(Act::TabSort);
                let now = names(app);
                let named: Vec<_> = now.iter().flatten().cloned().collect();
                let mut sorted = named.clone();
                sorted.sort();
                let same = app.study.as_ref().map(std::sync::Arc::as_ptr)
                    == active.as_ref().map(std::sync::Arc::as_ptr)
                    && app.tab.map(|t| std::sync::Arc::as_ptr(&app.tabs[t].study))
                        == active.as_ref().map(std::sync::Arc::as_ptr);
                ck.check(
                    "tabs are ordered by name, unnamed last, and the active patient is the same",
                    named == sorted && now.iter().take(named.len()).all(Option::is_some) && same,
                );
                let n = app.tabs.len();
                app.act(Act::TabClose(0));
                ck.check(
                    "middle click / menu brings that patient to the front and asks",
                    app.tab == Some(0)
                        && app.dialog == Some(Dialog::ClosePatient)
                        && app.tabs.len() == n,
                );
                shot_main(app, ck, "12d_hasta_kapat");
                app.activate_tab(n - 1);
                app.act(Act::Confirm(true));
                ck.check(
                    "when another patient comes to the front the close question is dropped, and \
                     Yes cannot close that one",
                    n > 1 && app.dialog.is_none() && app.tabs.len() == n,
                );
                app.activate_tab(0);
                smoothing_preview(app, ck);
                // Single file: the middle slice of the patient's second series.
                let Some(study) = app.study.clone() else {
                    return true;
                };
                let last = study.stacks().len() - 1;
                file = study.stacks()[last].slices[2].key.path.to_path_buf();
                while !app.tabs.is_empty() {
                    app.close_study();
                }
                app.drop_path(file.clone());
                return false;
            }
            let shown = app.pane().shown.as_ref().and_then(|s| {
                let k = app.study.as_ref()?.stacks().get(s.request.series)?;
                Some(k.slices.get(s.request.slice)?.key.path.to_path_buf())
            });
            if stage == 2 {
                ck.check(
                    "single file: that image opens",
                    shown.is_some_and(|p| p == file),
                );
                // A file placed later into an open folder: it is not skipped as "already open".
                let new = file.with_file_name("sonradan.dcm");
                let _ = std::fs::write(&new, b"dicom degil");
                app.drop_path(new);
                return false;
            }
            ck.check(
                "a file placed later is scanned; if it is not an image the reason is shown, and \
                 the open image stays",
                app.notice.contains("displayable DICOM") && shown.is_some_and(|p| p == file),
            );
            true
        });
    }

    /// The × of the window while Settings is open and unsaved: No returns to the draft.
    fn close_over_settings(&mut self) {
        self.push("close question while Settings is open", |app, ck| {
            app.act(Act::Settings);
            let Some(e) = app.settings.as_mut() else {
                ck.check("Settings opened", false);
                return true;
            };
            e.s_mut().mouse.window = 150;
            app.draw();
            app.ask_close_app();
            app.draw();
            shot_main(app, ck, "12d_kapat_ayar");
            app.act(Act::Confirm(false));
            let kept = app
                .settings
                .as_ref()
                .is_some_and(|e| e.dirty() && e.s().mouse.window == 150);
            ck.check(
                "No: the settings window and the draft come back",
                app.dialog == Some(Dialog::Settings) && kept && !app.exit,
            );
            app.ask_close_app();
            app.key(&Key::Named(NamedKey::Escape), false);
            ck.check(
                "Esc also means No, and the draft stays",
                app.dialog == Some(Dialog::Settings) && app.settings.is_some(),
            );
            app.act(Act::Confirm(false));
            ck.check(
                "Cancel discards the draft",
                app.dialog.is_none() && app.settings.is_none(),
            );
            true
        });
    }

    /// If graphics card memory is temporarily not enough, MPR recovers on its own; on a permanent
    /// error the message stays, nothing is tried any more, and the command rebuilds. Three times,
    /// because the second window must not inherit the error of the first.
    fn mpr_upload_errors(&mut self) {
        let (mut stage, mut round) = (0, 0);
        let mut at = Instant::now();
        let mut left = 0;
        self.push("MPR texture error", move |app, ck| {
            app.redraw();
            let Some(w) = win(app) else {
                return false;
            };
            w.window.request_redraw();
            match stage {
                0 | 2 if w.settled() => {
                    w.presenter.fail_uploads = if stage == 0 { 3 } else { u32::MAX };
                    if let Some(s) = &mut w.session {
                        let v = s.active();
                        s.step(v, -3);
                    }
                    stage += 1;
                }
                1 if w.presenter.fail_uploads == 0 && w.settled() => {
                    ck.check(
                        "the image comes back on its own after a temporary texture error",
                        w.failure().is_none() && w.shown.iter().all(Option::is_some),
                    );
                    stage = 2;
                }
                3 if w.failure().is_some() => {
                    left = w.presenter.fail_uploads;
                    at = Instant::now();
                    stage = 4;
                }
                4 if at.elapsed() > Duration::from_millis(400) => {
                    ck.check(
                        "after a permanent texture error no upload is tried any more",
                        w.presenter.fail_uploads == left && u32::MAX - left <= 12,
                    );
                    ck.check(
                        "a permanent texture error: the text is shown, the old image is not",
                        w.failure()
                            .is_some_and(|t| t.contains("could not be uploaded"))
                            && w.shown.iter().any(Option::is_none),
                    );
                    let opens = app.mpr.opens;
                    app.act(Act::Mpr);
                    ck.check(
                        "on a permanent error the MPR command rebuilds the window",
                        app.mpr.want.is_some() || app.mpr.opens > opens,
                    );
                    stage = 9;
                }
                9 if w.failure().is_none() && w.settled() => {
                    ck.check(
                        "the rebuilt MPR shows its three planes",
                        w.shown.iter().all(Option::is_some) && main_idle(app),
                    );
                    round += 1;
                    stage = 2;
                    return round == 3;
                }
                _ => {}
            }
            false
        });
        self.failed_surfaces();
    }

    /// Every window that keeps its surface on Vulkan: a healthy one is used again, one with a
    /// failed upload is not, and the next window shows its picture.
    fn failed_surfaces(&mut self) {
        macro_rules! surface {
            ($name:literal, $hub:ident, $act:expr, $settled:expr) => {
                let (mut round, mut asked) = (0, false);
                self.push(concat!($name, " after a failed upload"), move |app, ck| {
                    app.redraw();
                    let vulkan = app
                        .presenter
                        .as_ref()
                        .is_some_and(|p| p.info.backend == "Vulkan");
                    let Some(w) = app.$hub.window.as_deref_mut() else {
                        if !asked {
                            asked = true;
                            app.act($act);
                        }
                        return false;
                    };
                    w.window.request_redraw();
                    if !$settled(w) {
                        return false;
                    }
                    let broken = round == 1;
                    if broken {
                        w.presenter.fail_uploads = u32::MAX;
                        ck.check(
                            concat!($name, ": the injected upload error is reported"),
                            w.presenter.set_gray8(99, &[0], 1, 1).is_err(),
                        );
                    }
                    app.$hub.close();
                    ck.check(
                        concat!($name, ": only a healthy surface is kept"),
                        app.$hub.keeps_window() == (vulkan && !broken),
                    );
                    asked = false;
                    round += 1;
                    round == 3
                });
            };
        }
        surface!("MPR", mpr, Act::Mpr, |w: &mut MprWindow| w.settled());
        surface!("MIP", slab, Act::Mip, |w: &mut SlabWindow| w.settled()
            || w.settled_3d());
        surface!(
            "Cinematic Render",
            cinematic,
            Act::Cinematic,
            |w: &mut crate::cinematic::CineWindow| w.settled()
        );
        surface!(
            "Volumetry",
            volumetry,
            Act::Volumetry,
            |w: &mut crate::volumetry::VolumetryWindow| w.settled()
        );
        surface!(
            "Vessel Analysis",
            vessel,
            Act::Vessel,
            |w: &mut crate::vessel::VesselWindow| w.settled()
        );
        surface!(
            "Virtual Endoscopy",
            endo,
            Act::Endo,
            |w: &mut crate::endo::EndoWindow| w.settled()
        );
    }

    /// Signal presets on an MR series (HU not verified), relative to the current window.
    fn signal_presets(&mut self) {
        let mut stage = 0;
        let mut frames = 0;
        self.push("MR 3D preset", move |app, ck| {
            app.redraw();
            if stage == 0 {
                if !main_idle(app) {
                    return false;
                }
                stage = 1;
                app.act(Act::Mip);
                return false;
            }
            let Some(w) = slab(app) else { return false };
            w.window.request_redraw();
            if !w.settled_3d() {
                return false;
            }
            if stage == 1 {
                stage = 2;
                let window = w.display_window();
                ck.check(
                    "MR: the series window is known on the 3D page",
                    window.is_some(),
                );
                let Some(v) = w.volume3d.as_mut() else {
                    return true;
                };
                let mut next = v.settings;
                next.transfer.preset = lean_volume::dvr::Preset::Bright;
                next.transfer.window = window;
                v.set(next);
                return false;
            }
            frames += 1;
            if frames < 4 {
                return false;
            }
            shot_slab_window(app, ck, "12d_mr_parlak");
            app.slab.close();
            true
        });
    }

    fn mip_habits(&mut self) {
        let mut asked = 0;
        self.push("open MIP", move |app, _| {
            app.redraw();
            if asked == 0 {
                if !main_idle(app) {
                    return false;
                }
                asked = 1;
                app.act(Act::Mip);
                return false;
            }
            let Some(w) = slab(app) else { return false };
            w.window.request_redraw();
            if asked == 1 {
                if !w.settled_3d() {
                    return false;
                }
                asked = 2;
                w.act(SAct::Page3d(false));
                return false;
            }
            !w.page3d && w.settled()
        });
        self.push("MIP daily", |app, ck| {
            let Some(w) = slab(app) else {
                ck.check("MIP window", false);
                return true;
            };
            // Zoom with the wheel: the point under the pointer stays in place.
            let r = w.image_area;
            let centre = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
            let at = (centre.0 + 90.0, centre.1 - 40.0);
            w.pointer_motion(at);
            let under = |w: &SlabWindow| {
                (
                    (at.0 - centre.0 - w.view.pan.0) / w.view.zoom,
                    (at.1 - centre.1 - w.view.pan.1) / w.view.zoom,
                )
            };
            let before = under(w);
            w.set_modifiers(true, false, false);
            w.wheel(240.0);
            w.set_modifiers(false, false, false);
            ck.check(
                "MIP: the wheel zooms toward the point under the pointer",
                w.view.zoom > 1.2 && near(before, under(w)),
            );
            w.fit();
            ck.check(
                "MIP: Fit to Window",
                w.view.zoom == 1.0 && near(w.view.pan, (0.0, 0.0)),
            );
            w.apply(state::SlabEvent::SetCustomWindow {
                level: 321.0,
                width: 654.0,
            });
            ck.check(
                "MIP: a window entered as numbers is applied exactly",
                w.window_of_shown()
                    .is_some_and(|v| (v.level(), v.width()) == (321.0, 654.0)),
            );
            // Slider: slice 10; inversion: presentation only.
            let requests = w.stats.requests;
            let inverted = w.inverted();
            w.act(SAct::Invert);
            ck.check(
                "MIP: Invert starts no new calculation",
                w.inverted() != inverted && w.stats.requests == requests,
            );
            w.act(SAct::Slice(10));
            ck.check(
                "MIP: the position slider goes to the requested slice",
                w.position_now().is_some_and(|p| p.0 == 10 && p.1 > 10),
            );
            true
        });
        let mut frames = 0;
        self.push("MIP view", move |app, ck| {
            let Some(w) = slab(app) else { return true };
            w.window.request_redraw();
            frames += 1;
            if frames < 4 || !w.settled() {
                return false;
            }
            shot_slab_window(app, ck, "12d_mip_panel");
            // 3D: zoom toward the pointer.
            if let Some(w) = slab(app) {
                w.act(SAct::Page3d(true));
            }
            true
        });
        self.push("3D zoom toward the pointer", |app, ck| {
            let Some(w) = slab(app) else { return true };
            w.window.request_redraw();
            if !w.settled_3d() {
                return false;
            }
            let r = w.image_area;
            let off = (120.0, 60.0);
            w.pointer_motion(((r.x0 + r.x1) / 2.0 + off.0, (r.y0 + r.y1) / 2.0 + off.1));
            // The image is in physical pixels (screen scale).
            let k = w.physical_image_area().width() / r.width();
            let off = (off.0 * k, off.1 * k);
            let spot = |w: &SlabWindow| w.volume3d.as_ref().and_then(|v| v.point_under(off));
            let before = spot(w);
            w.wheel(240.0);
            let after = spot(w);
            ck.check(
                "3D: the wheel zooms toward the point under the pointer",
                matches!((before, after), (Some(a), Some(b)) if near(a, b))
                    && w.volume3d
                        .as_ref()
                        .is_some_and(|v| v.settings.camera.zoom > 1.2),
            );
            app.slab.close();
            true
        });
    }
}

fn shot_slab_window(app: &mut App, ck: &mut Ck, name: &str) {
    super::saves::shot_slab(app, ck, name);
}
