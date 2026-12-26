//! `--study-smoke`: different studies of one patient in a single tab. The real drop path, real
//! reading and drawing; "different image" claims are read from the presented pixels (not from the
//! label). Its own fixture: `fixture::compare`. Input is at the level of egui or the event
//! handlers, not the operating-system mouse.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use super::*;
use crate::app::{Dialog, ExportKind};
use crate::measure::Kind;
use crate::theme;

type Root = Rc<RefCell<Option<DemoDir>>>;

fn idle(app: &mut App) -> bool {
    app.redraw();
    app.scanning.is_none()
        && app.study.is_some()
        && (0..app.panes.len()).all(|i| {
            let p = &app.panes[i];
            !p.assigned
                || matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        })
}

fn sub(root: &Root, name: &str) -> PathBuf {
    root.borrow()
        .as_ref()
        .map(|d| d.path().join(name))
        .unwrap_or_default()
}

/// Study `n` of the active patient (end of the StudyInstanceUID).
fn part(app: &App, n: u32) -> Option<crate::app::Part> {
    app.tabs[app.tab?].part_ending(&format!(".{n}")).cloned()
}

fn tab_of(app: &App, n: u32) -> Option<usize> {
    let end = format!(".{n}");
    app.tabs.iter().position(|t| t.part_ending(&end).is_some())
}

/// Session slot of the first stack of study `n` whose SeriesNumber is `s`.
fn slot(app: &App, n: u32, s: i64) -> Option<usize> {
    let p = part(app, n)?;
    let study = app.study.as_ref()?;
    p.slots().find(|&i| study.stacks()[i].number == Some(s))
}

/// The study of the pane.
fn owner(app: &App, i: usize) -> Option<u32> {
    let uid = app.pane_part(i)?.study().key.uid()?.to_string();
    uid.rsplit('.').next()?.parse().ok()
}

/// Side of the lesion in the presented image: `Some(false)` left (old CT), `Some(true)` right (new
/// CT), `None` none. The neighborhoods of (0.36, 0.5) and (0.64, 0.5) of the pane's drawn rectangle
/// are read.
fn lesion(app: &mut App, i: usize) -> Option<bool> {
    let mut paint = app.build_ui()?;
    let quads = app.quads();
    let id = app.panes[i].id;
    let q = quads.iter().find(|q| q.0 == id)?.1;
    let (w, _, rgba) = app.presenter.as_mut()?.capture(&mut paint, &quads).ok()?;
    let mean = |fx: f64| {
        let (cx, cy) = (q.rect.x + q.rect.w * fx, q.rect.y + q.rect.h * 0.5);
        let (mut sum, mut n) = (0u64, 0u64);
        for y in (cy - 3.0) as usize..(cy + 3.0) as usize {
            for x in (cx - 3.0) as usize..(cx + 3.0) as usize {
                sum += u64::from(*rgba.get((y * w as usize + x) * 4).unwrap_or(&0));
                n += 1;
            }
        }
        sum as f64 / n.max(1) as f64
    };
    let (l, r) = (mean(0.36), mean(0.64));
    match (l > 200.0, r > 200.0) {
        (true, false) => Some(false),
        (false, true) => Some(true),
        _ => None,
    }
}

fn ask(app: &App) -> Option<theme::AskView> {
    theme::ask_view(&app.ctx)
}

fn frames(app: &mut App, n: usize) {
    for _ in 0..n {
        app.draw();
    }
}

impl MprCheck {
    pub fn studies(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "tetkikler",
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
        s.studies_script();
        s
    }

    fn studies_script(&mut self) {
        let root: Root = Rc::new(RefCell::new(None));
        self.combined_root(root.clone());
        self.late_and_scope(root.clone());
        self.patient_switch(root.clone());
        self.add_later(root.clone());
        self.identity_limits(root.clone());
        self.close_one(root.clone());
        self.yes_and_no(root);
    }

    /// A single root, three studies: side by side, one-sided scrolling and window.
    fn combined_root(&mut self, root: Root) {
        let mut phase = 0;
        let mut left = (0, 0, None, 0);
        self.push("combined root: side by side", move |app, ck| {
            match phase {
                0 => {
                    if app.presenter.is_none() || !app.fonts_ready() {
                        return false;
                    }
                    let Ok(dir) = fixture::compare() else {
                        ck.check("fixture", false);
                        return true;
                    };
                    *root.borrow_mut() = Some(dir);
                    app.drop_path(sub(&root, "HASTA BIR"));
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    let study = app.study.clone().unwrap();
                    ck.check(
                        "single root: one patient tab, three studies",
                        app.tabs.len() == 1 && study.parts().len() == 3,
                    );
                    let heads = study.headings();
                    let order: Vec<_> = study
                        .sections(true)
                        .iter()
                        .map(|s| heads[s.part].title.clone())
                        .collect();
                    ck.notes.push(format!("headings: {order:?}"));
                    ck.check(
                        "headings from newest to oldest; the CT and MR of the same day are told \
                         apart",
                        order
                            == [
                                "2025-01-10 14:30 · MR",
                                "2025-01-10 09:05 · CT",
                                "2023-03-10 10:15 · CT",
                            ],
                    );
                    ck.check(
                        "the same SeriesNumber in two studies does not become one card",
                        slot(app, 71, 2).is_some()
                            && slot(app, 72, 2).is_some()
                            && study.cards(true).list.iter().all(|c| c.plans.len() == 1),
                    );
                    let Some(new) = slot(app, 72, 1) else {
                        return true;
                    };
                    app.assign_to(0, new);
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    // The user's path: 1×2; select the left pane, click the old CT card; select the
                    // right one, the new CT.
                    app.set_grid(1, 2);
                    app.draw();
                    let p = app.panes[0].viewport;
                    app.cursor = (p.x + p.w / 2.0, p.y + p.h / 2.0);
                    app.press(Button::Left);
                    app.release(Button::Left);
                    let old = slot(app, 71, 1).unwrap_or(0);
                    app.act(Act::Series(old));
                    ck.check(
                        "selecting a pane and clicking a card changes only that pane (the right \
                         one stays empty)",
                        app.panes[0].series == old && !app.panes[1].assigned,
                    );
                    let p = app.panes[1].viewport;
                    app.cursor = (p.x + p.w / 2.0, p.y + p.h / 2.0);
                    app.press(Button::Left);
                    app.release(Button::Left);
                    let new = slot(app, 72, 1).unwrap_or(0);
                    app.act(Act::Series(new));
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::PaneSlice(0, 5));
                    app.act(Act::PaneSlice(1, 6));
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "1×2: 2023 CT on the left, 2025 CT on the right",
                        owner(app, 0) == Some(71) && owner(app, 1) == Some(72),
                    );
                    ck.check(
                        "the presented pixels are two different images (left lesion on the left, \
                         right lesion on the right)",
                        lesion(app, 0) == Some(false) && lesion(app, 1) == Some(true),
                    );
                    app.panes[0].look.window_level = Some((60.0, 500.0));
                    crate::grid::measure::tool(app, Kind::Length);
                    crate::grid::measure::draw(app, 0, (30.0, 30.0), (90.0, 60.0));
                    app.act(Act::Tool(crate::input::Tool::Scroll));
                    shot_main(app, ck, "12d_yan_yana");
                    let p = &app.panes[0];
                    left = (p.series, p.slice, p.look.window_level, app.measures.total());
                    ck.check("one measurement in the left pane", left.3 == 1);
                    // Even with synchronized scrolling on, no position is passed to another study.
                    if !app.link.sync {
                        app.act(Act::Sync);
                    }
                    app.status.clear();
                    app.activate(1);
                    app.scroll_pane(1, 3);
                    app.panes[1].look.window_level = Some((300.0, 1500.0));
                    app.panes[1].look.view.zoom *= 1.4;
                    app.request(false);
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    let p = &app.panes[0];
                    ck.check(
                        "the right one is scrolled, windowed and zoomed; series, slice, window \
                         and measurement on the left are the same",
                        app.panes[1].slice == 9
                            && left
                                == (p.series, p.slice, p.look.window_level, app.measures.total())
                            && p.look.view == crate::view::View::default(),
                    );
                    ck.check(
                        "the reason why linked scrolling does not work across studies is shown",
                        app.foreign_note() == Some(crate::app::FOREIGN_SYNC),
                    );
                    app.act(Act::Sync);
                    shot_main(app, ck, "12d_yan_yana_sag_kaydi");
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Late frame and export scope.
    fn late_and_scope(&mut self, _root: Root) {
        let mut phase = 0;
        self.push("late frame and export scope", move |app, ck| {
            match phase {
                0 => {
                    if !idle(app) {
                        return false;
                    }
                    app.hold_results();
                    app.activate(0);
                    app.act(Act::PaneSlice(0, 8));
                }
                1 => {
                    app.redraw();
                    if app.held() == 0 {
                        return false;
                    }
                    // A new study is assigned to the pane while a frame of the old study is in
                    // flight.
                    let new = slot(app, 72, 2).unwrap_or(0);
                    app.assign_to(0, new);
                    app.release_held();
                    ck.check(
                        "a late frame of the old study does not appear after the new assignment",
                        app.panes[0].shown.is_none() && owner(app, 0) == Some(72),
                    );
                    app.stop_holding();
                    let old = slot(app, 71, 1).unwrap_or(0);
                    app.assign_to(0, old);
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "return to the series: measurement and window are in place",
                        app.panes[0].look.window_level == Some((60.0, 500.0))
                            && app.measures.total() == 1,
                    );
                    for (i, n) in [(0, 71), (1, 72)] {
                        app.activate(i);
                        let own: std::collections::HashSet<_> = part(app, n)
                            .iter()
                            .flat_map(|p| p.study().stacks.iter())
                            .flat_map(|s| s.slices.iter().map(|x| x.key.path.clone()))
                            .collect();
                        let sources = app.dicom_sources(false);
                        ck.check(
                            format!("DICOM export: the active study only ({n})"),
                            sources.len() == own.len()
                                && sources.iter().all(|s| own.contains(&s.path)),
                        );
                        let series = app.dicom_sources(true);
                        let stack = &app.study.as_ref().unwrap().stacks()[app.panes[i].series];
                        ck.check(
                            format!("DICOM export: series scope ({n})"),
                            series.len() == stack.slices.len(),
                        );
                    }
                    app.act(Act::Export(ExportKind::Dicom));
                    shot_main(app, ck, "12d_kayit_kapsami");
                    app.escape(false);
                    let info = crate::info::text(app);
                    ck.check(
                        "DICOM information comes from the study of the active pane",
                        info.contains("2025") && !info.contains("2023"),
                    );
                    return true;
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// A second patient and the return.
    fn patient_switch(&mut self, root: Root) {
        let mut phase = 0;
        let mut before = None;
        self.push("change patient and return", move |app, ck| {
            let state = |app: &App| {
                (
                    app.grid,
                    app.active,
                    app.panes
                        .iter()
                        .map(|p| (p.series, p.slice, format!("{:?}", p.look)))
                        .collect::<Vec<_>>(),
                    app.measures.total(),
                )
            };
            match phase {
                0 => {
                    if !idle(app) {
                        return false;
                    }
                    before = Some(state(app));
                    app.drop_path(sub(&root, "HASTA IKI"));
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "the second patient is a separate tab; the open patient and its panes are \
                         in place",
                        app.tabs.len() == 2
                            && app.tab == Some(0)
                            && before.as_ref() == Some(&state(app)),
                    );
                    app.act(Act::Tab(1));
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "second patient: only its own study and its own measurement",
                        owner(app, app.active) == Some(74) && app.measures.total() == 0,
                    );
                    shot_main(app, ck, "12d_ikinci_hasta");
                    app.act(Act::Tab(0));
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "return: grid, active pane, series, slices, window and measurement are \
                         the same",
                        before.as_ref() == Some(&state(app)),
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// The same result when studies are opened one by one; "Compare Side by Side".
    fn add_later(&mut self, root: Root) {
        let mut phase = 0;
        let mut seq = 0;
        self.push("added later", move |app, ck| {
            match phase {
                0 => {
                    app.close_study();
                    app.set_grid(1, 1);
                    app.drop_path(sub(&root, "HASTA BIR/2023 BT"));
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::PaneSlice(0, 5));
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "single study: the heading does not collapse, a single tab",
                        app.tabs.len() == 1,
                    );
                    seq = app.panes[0].shown.as_ref().map_or(0, |s| s.request.seq);
                    app.drop_path(sub(&root, "HASTA BIR/2025 BT"));
                }
                3 => {
                    if app.scanning.is_some() || !idle(app) {
                        return false;
                    }
                    ck.check(
                        "a study added later joins the same patient; the open pane does not \
                         change and is not decoded again",
                        app.tabs.len() == 1
                            && app.study.as_ref().unwrap().parts().len() == 2
                            && app.panes.len() == 1
                            && owner(app, 0) == Some(71)
                            && app.panes[0].slice == 5
                            && app.panes[0].shown.as_ref().map(|s| s.request.seq) == Some(seq),
                    );
                    app.draw();
                    ck.check(
                        "the Side by Side button in the heading",
                        app.click("yan-yana"),
                    );
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "Side by Side: the first image stays on the left, the new study on the \
                         right",
                        app.grid == (1, 2)
                            && owner(app, 0) == Some(71)
                            && app.panes[0].slice == 5
                            && owner(app, 1) == Some(72),
                    );
                    app.act(Act::PaneSlice(1, 6));
                }
                5 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "the two presented images are different (added-later path)",
                        lesion(app, 0) == Some(false) && lesion(app, 1) == Some(true),
                    );
                    shot_main(app, ck, "12d_yan_yana_sonradan");
                    let other = slot(app, 72, 2).unwrap_or(0);
                    let was: Vec<_> = app.panes.iter().map(|p| p.series).collect();
                    app.act(Act::Compare(other));
                    ck.check(
                        "a filled pane is not silently overwritten",
                        was == app.panes.iter().map(|p| p.series).collect::<Vec<_>>()
                            && app.status.contains("No empty pane"),
                    );
                    let folded = part(app, 72).map_or(0, |p| p.id);
                    app.act(Act::Fold(folded));
                    app.draw();
                    ck.check(
                        "closing the heading does not change the image selection",
                        was == app.panes.iter().map(|p| p.series).collect::<Vec<_>>()
                            && app.panes.iter().all(|p| p.shown.is_some()),
                    );
                    app.act(Act::Fold(folded));
                    return true;
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// Studies with an uncertain or conflicting identity stay separate.
    fn identity_limits(&mut self, root: Root) {
        let mut phase = 0;
        self.push("identity boundaries", move |app, ck| match phase {
            0 => {
                if !idle(app) {
                    return false;
                }
                app.drop_path(sub(&root, "BELIRSIZ"));
                phase = 1;
                false
            }
            _ => {
                if !idle(app) {
                    return false;
                }
                let own = tab_of(app, 71);
                let mut notes = Vec::new();
                for (n, what, word) in [
                    (75, "same ID, different issuer", "issuer"),
                    (76, "same ID, different birth date", "birth date"),
                    (77, "study without identity", "ID is missing"),
                    (78, "same name, different ID", "different patient ID"),
                ] {
                    let t = tab_of(app, n);
                    let note = t.and_then(|t| app.tab_note(t)).unwrap_or("");
                    notes.push(note);
                    ck.check(
                        format!("{what}: a separate tab and a short reason"),
                        t.is_some()
                            && t != own
                            && app.tabs[t.unwrap()].study.parts().len() == 1
                            && note.contains(word),
                    );
                }
                ck.notes
                    .push(format!("reasons for the separation: {notes:?}"));
                ck.check(
                    "the studies of the active patient did not change",
                    app.tab == own && app.study.as_ref().unwrap().parts().len() == 2,
                );
                true
            }
        });
    }

    /// Closing a single study: the other study's pane, measurement and independent window stay.
    fn close_one(&mut self, _root: Root) {
        let mut phase = 0;
        let mut seq = 0;
        self.push("close a single study", move |app, ck| {
            match phase {
                0 => {
                    if !idle(app) {
                        return false;
                    }
                    for i in [0, 1] {
                        app.activate(i);
                        crate::grid::measure::tool(app, Kind::Length);
                        crate::grid::measure::draw(app, i, (30.0, 30.0), (90.0, 60.0));
                    }
                    app.act(Act::Tool(crate::input::Tool::Scroll));
                    ck.check(
                        "one measurement in each of two studies",
                        app.measures.total() == 2,
                    );
                    app.activate(1);
                    app.act(Act::Mpr);
                }
                1 => {
                    app.redraw();
                    if app.mpr.window.is_none() {
                        return false;
                    }
                    seq = app.panes[1].shown.as_ref().map_or(0, |s| s.request.seq);
                    let old = part(app, 71).map_or(0, |p| p.id);
                    app.act(Act::ClosePart(old));
                    ck.check(
                        "closing a single study is a separate question",
                        app.dialog == Some(Dialog::ClosePart(old)),
                    );
                    frames(app, 3);
                    shot_main(app, ck, "12d_tetkik_kapat");
                    app.act(Act::Confirm(true));
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "the pane of the closed study is empty; the other one's image, \
                         measurement and MPR window are in place",
                        !app.panes[0].assigned
                            && app.panes[0].shown.is_none()
                            && owner(app, 1) == Some(72)
                            && app.panes[1].shown.as_ref().map(|s| s.request.seq) == Some(seq)
                            && app.measures.total() == 1
                            && app.mpr.window.is_some(),
                    );
                    app.act(Act::ReopenClosed);
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    let parts = app.study.as_ref().unwrap().parts().len();
                    ck.check(
                        "reopen: the closed study returns to the same patient, and the panes do \
                         not change",
                        parts == 2 && !app.panes[0].assigned && owner(app, 1) == Some(72),
                    );
                    app.act(Act::Rescan);
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "rescan (same content): the image is not decoded again, and the window \
                         does not close",
                        app.panes[1].shown.as_ref().map(|s| s.request.seq) == Some(seq)
                            && app.mpr.window.is_some()
                            && app.study.as_ref().unwrap().parts().len() == 2,
                    );
                    let new = part(app, 72).map_or(0, |p| p.id);
                    app.close_part(new);
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "when a study with a window closes, its MPR closes too; the remaining \
                         study opens",
                        app.mpr.window.is_none()
                            && owner(app, 0) == Some(71)
                            && app.measures.total() == 0,
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Yes on the left and focused, No on the right; the press that opens the question does not
    /// confirm it.
    fn yes_and_no(&mut self, root: Root) {
        self.push("Yes / No", move |app, ck| {
            if !idle(app) {
                return false;
            }
            let tabs = app.tabs.len();
            // The question opens while Enter is held: repeats do not count as an answer.
            app.egui_key(egui::Key::Enter, true);
            app.act(Act::ClosePatient);
            frames(app, 3);
            app.egui_key(egui::Key::Enter, true);
            app.egui_key(egui::Key::Enter, true);
            ck.check(
                "a repeat of the press that opened the question does not confirm it",
                app.dialog == Some(Dialog::ClosePatient) && app.tabs.len() == tabs,
            );
            app.egui_key(egui::Key::Enter, false);
            let v = ask(app);
            ck.check(
                "Yes on the left with keyboard focus, No on the right",
                v.is_some_and(|v| v.yes.right() <= v.no.left() && v.focus == Some(true)),
            );
            shot_main(app, ck, "12d_evet_hayir");
            app.egui_key(egui::Key::Tab, true);
            app.egui_key(egui::Key::Tab, false);
            frames(app, 4);
            ck.check(
                "Tab moves to No, and the focus is not pulled back",
                ask(app).is_some_and(|v| v.focus == Some(false)),
            );
            shot_main(app, ck, "12d_evet_hayir_tab");
            app.egui_key(egui::Key::Enter, true);
            app.egui_key(egui::Key::Enter, false);
            ck.check(
                "Enter triggers the focused No",
                app.dialog.is_none() && app.tabs.len() == tabs,
            );
            app.act(Act::ClosePatient);
            frames(app, 2);
            app.key(&Key::Named(NamedKey::Escape), false);
            ck.check(
                "Esc means No",
                app.dialog.is_none() && app.tabs.len() == tabs,
            );
            app.ask_close_app();
            frames(app, 3);
            shot_main(app, ck, "12d_uygulamayi_kapat");
            ck.check("× (No)", app.click("onay-x") && app.dialog.is_none());
            app.act(Act::ClosePatient);
            frames(app, 3);
            app.egui_key(egui::Key::Enter, true);
            app.egui_key(egui::Key::Enter, false);
            ck.check(
                "Enter triggers the focused Yes: the patient closes",
                app.dialog.is_none() && app.tabs.len() + 1 == tabs,
            );
            drop(root.borrow_mut().take());
            true
        });
    }
}
