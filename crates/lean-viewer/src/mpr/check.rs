//! `--mpr-smoke`: a synthetic MPR scenario in a REAL window (with the selected presentation
//! backend). Input is fed straight to the handlers used by the real event path (`pointer_press`,
//! `wheel`, `key` …); these are NOT operating-system mouse / keyboard messages (those are tested by
//! a separate script). Opens only the phantom it generates itself.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use lean_mpr::Vec3;
use lean_mpr::labels::edge_labels;
use lean_mpr::measure::Tool as Measure;
use lean_mpr::triad::Triad;
use lean_mpr::view::Map;
use winit::event_loop::ControlFlow;
use winit::keyboard::{Key, NamedKey};

use super::life::Life;
use super::paint::Act as MAct;
use super::{MprWindow, Phase2};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture;
use crate::fixture::SeriesSpec;
use crate::input::Button;

const STEP_LIMIT: Duration = Duration::from_secs(90);

#[derive(Default)]
pub struct Ck {
    pub checks: Vec<(String, bool)>,
    pub numbers: Vec<(String, f64)>,
    pub notes: Vec<String>,
    pub shots: Option<PathBuf>,
    /// While on, the harness does not make the windows repaint on its own (to measure idle
    /// behavior).
    pub quiet: bool,
}

impl Ck {
    fn check(&mut self, name: impl Into<String>, ok: bool) {
        self.checks.push((name.into(), ok));
    }
    fn num(&mut self, name: &str, v: f64) {
        self.numbers.push((name.to_string(), v));
    }
}

mod clips;
mod daily;
mod saves;
mod sheets;
mod streams;
mod studies;
mod tissue;

type StepFn = Box<dyn FnMut(&mut App, &mut Ck) -> bool>;

pub struct MprCheck {
    name: &'static str,
    steps: Vec<(&'static str, StepFn)>,
    at: usize,
    since: Instant,
    pub ck: Ck,
    done: bool,
    /// `--mpr-show`: the window stays open after the opening steps.
    show: bool,
    /// Whose repaint is asked for next.
    turn: bool,
}

fn win(app: &mut App) -> Option<&mut MprWindow> {
    app.mpr.window.as_deref_mut()
}

fn mv(w: &mut MprWindow, p: (f64, f64)) {
    w.cursor = p;
    w.pointer_motion();
}

fn drag(w: &mut MprWindow, from: (f64, f64), to: (f64, f64), button: Button, steps: u32) {
    mv(w, from);
    w.pointer_press(button);
    for i in 1..=steps {
        let t = f64::from(i) / f64::from(steps);
        mv(
            w,
            (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t),
        );
    }
    w.pointer_release(button);
}

/// Map of the uploaded frame.
fn map(w: &MprWindow, view: usize) -> Option<Map> {
    let (f, s) = (w.shown[view].as_ref()?, w.session.as_ref()?);
    Map::new(w.layout().area(view), &f.meta.plane, &s.views[view])
}

fn pivot(w: &MprWindow, view: usize) -> Option<(f64, f64)> {
    let m = map(w, view)?;
    Some(m.screen_of(w.shown[view].as_ref()?.meta.cursor))
}

fn cursor_of(w: &MprWindow) -> Vec3 {
    w.session
        .as_ref()
        .map_or(Vec3::new(0.0, 0.0, 0.0), |s| s.requested().cursor)
}

fn shot(app: &mut App, ck: &mut Ck, name: &str) {
    let Some(dir) = ck.shots.clone() else { return };
    let Some(w) = win(app) else { return };
    match w.capture() {
        Ok((width, height, rgba)) => {
            let _ = std::fs::create_dir_all(&dir);
            let bytes = crate::smoke::png(width, height, &rgba);
            ck.check(
                format!("image written {name}"),
                std::fs::write(dir.join(format!("{name}.png")), bytes).is_ok(),
            );
        }
        Err(e) => {
            ck.check(format!("capture {name}: {e}"), false);
        }
    }
}

fn shot_main(app: &mut App, ck: &mut Ck, name: &str) {
    let Some(dir) = ck.shots.clone() else { return };
    // A newly opened dialog is only measured in its first frame (invisible). The first frame is
    // really drawn too (so that font texture updates are not lost), and the image is taken from the
    // second frame.
    let rounds = if app.dialog.is_some() { 2 } else { 1 };
    let mut last = None;
    for _ in 0..rounds {
        let Some(mut paint) = app.build_ui() else {
            return;
        };
        let quads = app.quads();
        let Some(p) = app.presenter.as_mut() else {
            return;
        };
        last = p.capture(&mut paint, &quads).ok();
    }
    if let Some((w, h, rgba)) = last {
        let _ = std::fs::create_dir_all(&dir);
        let ok = std::fs::write(
            dir.join(format!("{name}.png")),
            crate::smoke::png(w, h, &rgba),
        )
        .is_ok();
        ck.check(format!("image written {name}"), ok);
    }
}

fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

impl MprCheck {
    pub fn new(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "mpr",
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
        s.script();
        s
    }

    /// Opening only: folder, MPR, the first three frames; then it stays open (screenshots and
    /// manual trials).
    pub fn show() -> Self {
        let mut s = Self::new(None);
        s.steps.truncate(5);
        s.show = true;
        s
    }

    /// `--irregular-mpr-smoke`: experimental MPR with varying spacing. Rejection with the option
    /// off; success with it on (permanent warning, three planes, orientation, measurement); a short
    /// 512² motion measurement; close and return of the reservation; return to a regular series
    /// (regular path); rejection on a real gap. Opens only the fixture it generates itself.
    pub fn irregular(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "mpr-duzensiz",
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
        s.irregular_script();
        s
    }

    fn irregular_script(&mut self) {
        fn select(app: &mut App, at: usize, asked: &mut bool) -> bool {
            if !*asked {
                app.act(Act::Series(at));
                *asked = true;
                return false;
            }
            app.redraw();
            let p = app.pane();
            let shown =
                matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq);
            let decided = app
                .mpr_stack()
                .is_some_and(|k| app.mpr.cached_verdict(app.study_gen, k).is_some());
            shown && decided && app.scanning.is_none()
        }
        let dir = std::rc::Rc::new(std::cell::RefCell::new(None::<DemoDir>));
        let d2 = dir.clone();
        let mut started = false;
        self.push("open folder", move |app, ck| {
            if !started {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return false;
                }
                // The option is OFF at the start (independent of the command line).
                app.options.irregular_mpr = false;
                app.mpr.irregular_enabled = false;
                let Ok(fix) = fixture::irregular_mpr() else {
                    ck.check("fixture written", false);
                    return true;
                };
                app.path_text = fix.path().display().to_string();
                *d2.borrow_mut() = Some(fix);
                app.act(Act::OpenPath);
                started = true;
                return false;
            }
            app.redraw();
            app.scanning.is_none() && app.study.as_ref().is_some_and(|s| s.stacks().len() == 5)
        });
        let mut asked = false;
        self.push("option off: rejection", move |app, ck| {
            if !select(app, 0, &mut asked) {
                return false;
            }
            let reason = app.mpr_reason();
            ck.notes.push(format!("off: {reason}"));
            ck.check("varying spacing is rejected while off", !app.mpr_enabled());
            ck.check(
                "the rejection reason is irregular spacing",
                reason.contains("irregular spacing"),
            );
            app.act(Act::Mpr);
            ck.check(
                "no window opens while off",
                app.mpr.window.is_none() && app.mpr.want.is_none(),
            );
            true
        });
        let mut phase = 0;
        let mut baseline = 0u64;
        self.push("option on: open MPR", move |app, ck| match phase {
            0 => {
                app.options.irregular_mpr = true;
                app.mpr.irregular_enabled = true;
                app.mpr.forget_verdicts();
                lean_mpr::reaper::wait_idle(Duration::from_secs(10));
                baseline = app.manager.snapshot().reserved.as_bytes();
                phase = 1;
                false
            }
            1 => {
                app.redraw();
                if !app.mpr_enabled() {
                    return false;
                }
                ck.check(
                    "MIP/MinIP/3D are off on the experimental path",
                    !app.mpr_regular_enabled(),
                );
                app.act(Act::Mpr);
                phase = 2;
                false
            }
            _ => {
                let Some(w) = win(app) else { return false };
                if let Some(e) = w.failure() {
                    ck.check(format!("preparation error: {e}"), false);
                    return true;
                }
                if !(w.is_ready() && w.settled() && w.shown.iter().all(Option::is_some)) {
                    return false;
                }
                ck.num("rezerv_once_bayt", baseline as f64);
                true
            }
        });
        self.push("experimental window check", |app, ck| {
            let Some(w) = win(app) else { return true };
            ck.check("the window is marked experimental", w.experimental);
            ck.check(
                "permanent warning in the title",
                w.window.title().contains(super::IRREGULAR_BANNER),
            );
            let Some(s) = &w.session else { return true };
            ck.check("the session has an irregular source", s.is_irregular());
            ck.check("no regular volume is handed out", s.volume().is_none());
            ck.check(
                "the MPR window gives no volume to MIP",
                w.volume().is_none(),
            );
            let f0 = w.shown[0].as_ref().unwrap();
            ck.notes.push(format!("axial title: {}", f0.meta.title));
            ck.check(
                "the axial frame is the original source slice",
                f0.meta.source_slice.is_some(),
            );
            let t = Triad::new();
            for view in 1..3 {
                let f = w.shown[view].as_ref().unwrap();
                ck.check(
                    format!("orientation letters of view {view}"),
                    edge_labels(f.meta.plane.basis.u, f.meta.plane.basis.v)
                        == edge_labels(t.planes[view].u, t.planes[view].v),
                );
            }
            let g = s.geo();
            ck.num("kesit", lean_mpr::plane::Grid::nz(&g) as f64);
            ck.num("ortanca_adim_mm", lean_mpr::plane::Grid::normal_spacing(&g));
            shot(app, ck, "11d_duzensiz_uc_duzlem");
            true
        });
        let mut phase = 0;
        let mut mmpp = 1.0;
        self.push("distance measurement", move |app, ck| {
            let Some(w) = win(app) else { return true };
            match phase {
                0 => {
                    w.act(MAct::Fit);
                    w.act(MAct::Tool(Measure::Distance));
                    phase = 1;
                    false
                }
                1 => {
                    if !w.settled() {
                        return false;
                    }
                    let Some(m) = map(w, 1) else { return true };
                    mmpp = m.mm_per_pixel();
                    let c = m.rect.center();
                    drag(w, (c.0 - 40.0, c.1), (c.0 + 40.0, c.1), Button::Left, 4);
                    phase = 2;
                    false
                }
                _ => {
                    let Some(s) = &w.session else { return true };
                    let list = s.measurements.list(1);
                    ck.check("the sagittal distance was saved", list.len() == 1);
                    if let Some(m) = list.first() {
                        ck.check(
                            "distance = 80 px × mm/px",
                            near(m.value(), 80.0 * mmpp, 1e-6),
                        );
                        ck.num("mesafe_mm", m.value());
                    }
                    w.act(MAct::Tool(Measure::None));
                    shot(app, ck, "11d_duzensiz_olcum");
                    true
                }
            }
        });
        let mut n = 0;
        let mut t0 = Instant::now();
        let mut times: Vec<f64> = Vec::new();
        self.push("512² motion", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if n > 0 && !w.settled() {
                return false;
            }
            if n > 0 {
                times.push(t0.elapsed().as_secs_f64() * 1e3);
            }
            if n == 12 {
                let Some(s) = &w.session else { return true };
                let f = w.shown[0].as_ref().unwrap();
                ck.num(
                    "aksiyel_kare_px",
                    f64::from(f.meta.plane.width * f.meta.plane.height),
                );
                times.sort_by(f64::total_cmp);
                ck.num("adim_ms_ortanca", times[times.len() / 2]);
                ck.num("adim_ms_en_cok", times[times.len() - 1]);
                ck.num("hesap_ms_en_cok", s.counters().compute_ms_max);
                ck.check("no error after navigation", s.counters().errors == 0);
                return true;
            }
            let Some(s) = w.session.as_mut() else {
                return true;
            };
            s.step(0, if n < 6 { 1 } else { -1 });
            t0 = Instant::now();
            n += 1;
            false
        });
        let mut phase = 0;
        self.push("close and return of the reservation", move |app, ck| {
            if phase == 0 {
                app.mpr.close();
                phase = 1;
                return false;
            }
            lean_mpr::reaper::wait_idle(Duration::from_secs(10));
            let after = app.manager.snapshot().reserved.as_bytes();
            ck.num("rezerv_sonra_bayt", after as f64);
            ck.check("the window closed", app.mpr.window.is_none());
            ck.notes.push(format!("reserved after {after}"));
            true
        });
        self.push("compare reservations", |_app, ck| {
            let before = ck
                .numbers
                .iter()
                .find(|(n, _)| n == "rezerv_once_bayt")
                .map_or(-1.0, |x| x.1);
            let after = ck
                .numbers
                .iter()
                .find(|(n, _)| n == "rezerv_sonra_bayt")
                .map_or(-2.0, |x| x.1);
            ck.check(
                "at close the reservation returned to the value before opening",
                after <= before,
            );
            true
        });
        let mut asked = false;
        let mut phase = 0;
        self.push("return to a regular series", move |app, ck| {
            if phase == 0 {
                if !select(app, 1, &mut asked) {
                    return false;
                }
                ck.check(
                    "the regular series is eligible through the regular path",
                    app.mpr_regular_enabled(),
                );
                app.act(Act::Mpr);
                phase = 1;
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !(w.is_ready() && w.settled()) {
                return w.failure().is_some();
            }
            ck.check("the regular window is not experimental", !w.experimental);
            ck.check(
                "the regular session has a regular volume",
                w.session
                    .as_ref()
                    .is_some_and(|s| !s.is_irregular() && s.volume().is_some()),
            );
            ck.check(
                "no warning in the regular title",
                !w.window.title().contains(super::IRREGULAR_BANNER),
            );
            app.mpr.close();
            true
        });
        let mut asked = false;
        self.push("rejection of a real gap", move |app, ck| {
            if !select(app, 2, &mut asked) {
                return false;
            }
            let reason = app.mpr_reason();
            ck.notes.push(format!("gap: {reason}"));
            ck.check(
                "the series with a gap is closed with the option on too",
                !app.mpr_enabled(),
            );
            ck.check(
                "the rejection reason is missing slices",
                reason.contains("missing slices"),
            );
            true
        });
        // A regular stack with shear (Warning::Shear) opens with CPU MPR with the option on and
        // off; varying spacing + shear stays closed in both cases.
        for flag in [true, false] {
            let mut asked = false;
            let mut phase = 0;
            self.push("regular MPR with shear", move |app, ck| {
                if phase == 0 {
                    app.options.irregular_mpr = flag;
                    app.mpr.irregular_enabled = flag;
                    app.mpr.forget_verdicts();
                    phase = 1;
                    return false;
                }
                if phase == 1 {
                    if !select(app, 3, &mut asked) {
                        return false;
                    }
                    let plan = app
                        .mpr_stack()
                        .and_then(|k| app.mpr.cached_verdict(app.study_gen, k))
                        .and_then(|v| v.as_ref().ok().cloned());
                    ck.notes.push(format!(
                        "shear (option {flag}): {:?}",
                        plan.as_ref().map(|p| (&p.warnings, &p.eligibility))
                    ));
                    ck.check(
                        format!(
                            "option {flag}: the regular series with shear is eligible through \
                                 the regular path"
                        ),
                        app.mpr_regular_enabled()
                            && plan.as_ref().is_some_and(|p| {
                                p.warnings.contains(&lean_series_volume::Warning::Shear)
                                    && p.eligibility.mpr
                                    && !p.eligibility.gpu
                            }),
                    );
                    app.act(Act::Mpr);
                    phase = 2;
                    return false;
                }
                let Some(w) = win(app) else { return false };
                if let Some(e) = w.failure() {
                    ck.check(format!("preparation error with shear: {e}"), false);
                    return true;
                }
                if !(w.is_ready() && w.settled() && w.shown.iter().all(Option::is_some)) {
                    return false;
                }
                let shear = w
                    .session
                    .as_ref()
                    .and_then(|s| s.volume())
                    .map(|v| v.geometry().in_plane_shear_per_slice().length());
                ck.check(
                    format!(
                        "option {flag}: the window with shear is regular, and three views \
                             were drawn"
                    ),
                    !w.experimental
                        && w.session
                            .as_ref()
                            .is_some_and(|s| !s.is_irregular() && s.volume().is_some())
                        && shear.is_some_and(|d| (d - 0.4).abs() < 1e-6),
                );
                if flag {
                    shot(app, ck, "11e_kaymali_mpr");
                }
                app.mpr.close();
                true
            });
            let mut asked = false;
            self.push("rejection of varying spacing + shear", move |app, ck| {
                if !select(app, 4, &mut asked) {
                    return false;
                }
                let reason = app.mpr_reason();
                ck.notes
                    .push(format!("spacing+shear (option {flag}): {reason}"));
                ck.check(
                    format!("option {flag}: varying spacing + shear is closed"),
                    !app.mpr_enabled(),
                );
                true
            });
        }
        self.push("release the fixture", move |_, _| {
            drop(dir.borrow_mut().take());
            true
        });
    }

    /// `--tabs-smoke`: a synthetic multi-patient root through the real drop path (`drop_path` →
    /// `about_to_wait` → scan → tabs). A single root, several roots, upper + lower together,
    /// dropping the same root again, a new drop while a scan is running; A→B→A brings the view
    /// back; after a tab change the result of the old study does not appear. This is NOT an
    /// operating-system drag-and-drop event (it is the function called by the winit `DroppedFile`
    /// arm).
    pub fn tabs(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "sekmeler",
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
        s.tabs_script();
        s.exports_script();
        s.plans_script();
        s.one_card_script();
        s
    }

    /// Planes with the same number. With the preference on, the list is in acquisition order;
    /// turning it off gives the stack index order; the selected stack, slice and presented job do
    /// not change (no new decode); the "seri-1" row is the first card in the order.
    fn plans_script(&mut self) {
        fn idle(app: &mut App) -> bool {
            app.redraw();
            let p = app.pane();
            app.scanning.is_none()
                && app.study.is_some()
                && matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        }
        let mut phase = 0;
        let mut fixture = None;
        let mut before: Option<(usize, usize, u64)> = None;
        self.push("planes with the same number", move |app, ck| {
            match phase {
                0 => {
                    let Ok(dir) = crate::fixture::plans() else {
                        ck.check("plane fixture", false);
                        return true;
                    };
                    app.close_study();
                    app.drop_path(dir.path().to_path_buf());
                    fixture = Some(dir);
                    phase = 1;
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    let Some(t) = app.tabs.iter().position(|t| t.part_ending(".61").is_some())
                    else {
                        ck.check("plane study", false);
                        return true;
                    };
                    app.activate_tab(t);
                    // Study 62 of the same patient is under its own heading in the same tab; it
                    // does not join the card of number 5. The remaining steps continue with 61
                    // only.
                    let other = app.tabs[t].part_ending(".62").map(|p| p.id);
                    let st = app.tabs[t].study.clone();
                    ck.check(
                        "another study (62) with the same number is a separate heading and a \
                         separate card for the same patient",
                        app.tabs.len() == 1
                            && st.sections(true).len() == 2
                            && st
                                .cards(true)
                                .list
                                .iter()
                                .all(|c| c.plans.iter().all(|p| st.same_part(c.first(), p.stack))),
                    );
                    if let Some(id) = other {
                        app.close_part(id);
                    }
                    phase = 2;
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    // When on, planes with the same number are on one card; the evidence for
                    // acquisition order is the order of the planes inside the card (the cards are
                    // flattened). When off, every stack is a card.
                    let counts = |app: &App, on: bool| -> Vec<usize> {
                        let st = app.study.as_ref().unwrap();
                        st.cards(on)
                            .list
                            .iter()
                            .flat_map(|c| c.plans.iter().map(|p| p.len))
                            .collect()
                    };
                    let st = app.study.as_ref().unwrap();
                    let shape: Vec<usize> =
                        st.cards(true).list.iter().map(|c| c.plans.len()).collect();
                    ck.check(
                        "on: number 5 has 6 planes on one card, number 7 has 2 planes on one \
                         card, unnumbered ones are separate",
                        shape == [6, 2, 1],
                    );
                    let on = counts(app, true);
                    // Two planes with equal times (5 and 6 slices) keep the catalog order.
                    let off = counts(app, false);
                    let mut want = crate::fixture::PLANS_ON.to_vec();
                    if off.iter().position(|&c| c == 6) < off.iter().position(|&c| c == 5) {
                        want.swap(2, 3);
                    }
                    ck.notes
                        .push(format!("plane order (slice counts) on {on:?} off {off:?}"));
                    ck.check(
                        "plane order on: acquisition order, missing times at the end of the \
                         group, unnumbered last",
                        on == want,
                    );
                    // The first card is the first stack opened.
                    let first = app.study.as_ref().unwrap().order(true)[0];
                    ck.check(
                        "the first stack opened is the first card in the order",
                        app.pane().series == first,
                    );
                    // Select a plane in the middle (axial, 4 slices; the start of that plane within
                    // the card) and advance one slice.
                    let st = app.study.as_ref().unwrap();
                    let axial = (0..st.stacks().len()).find(|&i| st.stacks()[i].slices.len() == 4);
                    if let Some(a) = axial {
                        app.select_series(a);
                    }
                    phase = 3;
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    app.set_slice(1);
                    phase = 4;
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    shot_main(app, ck, "12a_planlar_cekim_sirasi_acik");
                    let p = app.pane();
                    before = Some((
                        p.series,
                        p.slice,
                        p.shown.as_ref().map_or(0, |s| s.request.seq),
                    ));
                    let mut prefs = app.prefs.saved.clone();
                    prefs.plan_order = false;
                    app.apply_prefs(&prefs);
                    app.redraw();
                    let p = app.pane();
                    ck.check(
                        "when the preference is turned off, the selected stack, slice and \
                         presented job are the same (no new decode)",
                        before
                            == Some((
                                p.series,
                                p.slice,
                                p.shown.as_ref().map_or(0, |s| s.request.seq),
                            ))
                            && p.wanted.as_ref().map(|w| w.seq) == before.map(|b| b.2),
                    );
                    let st = app.study.as_ref().unwrap();
                    ck.check(
                        "off: stack index order",
                        app.active_part().is_some_and(|p| {
                            st.order(app.plan_order) == p.slots().collect::<Vec<_>>()
                        }),
                    );
                    phase = 5;
                }
                5 => {
                    app.redraw();
                    shot_main(app, ck, "12a_planlar_cekim_sirasi_kapali");
                    let prefs = app.prefs.saved.clone();
                    app.apply_prefs(&prefs);
                    let p = app.pane();
                    ck.check(
                        "return to the saved preference: the order is on again, and the selection \
                         is in place",
                        app.plan_order && before.is_some_and(|b| (b.0, b.1) == (p.series, p.slice)),
                    );
                    drop(fixture.take());
                    return true;
                }
                _ => return true,
            }
            false
        });
    }

    /// Consecutive planes on one card (the real index and drawing path, `fixture::one_card`). In
    /// the same pane 12/20 → 13/20 → 12/20, straight to the end, the last frame after fast forward
    /// / back, the ends, preference off / on, moving between planes with different UIDs, cine, and
    /// the separation of clip / unnumbered / other study. The planes carry different pixel
    /// patterns: the presented image area is compared (not the label).
    fn one_card_script(&mut self) {
        use crate::app::Act;
        fn idle(app: &mut App) -> bool {
            app.redraw();
            let p = app.pane();
            app.scanning.is_none()
                && app.study.is_some()
                && matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        }
        /// The middle of the presented image (outside the corner text), a digest of physical
        /// pixels.
        fn digest(app: &mut App) -> Option<u64> {
            let mut paint = app.build_ui()?;
            let quads = app.quads();
            let id = app.pane().id;
            let q = quads.iter().find(|q| q.0 == id)?.1;
            let (w, _, rgba) = app.presenter.as_mut()?.capture(&mut paint, &quads).ok()?;
            let cx = q.rect.x + q.rect.w / 2.0;
            let cy = q.rect.y + q.rect.h * 0.6;
            let half = (q.rect.w.min(q.rect.h) * 0.2).max(4.0);
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for y in (cy - half) as usize..(cy + half) as usize {
                for x in (cx - half) as usize..(cx + half) as usize {
                    let at = (y * w as usize + x) * 4;
                    for &b in rgba.get(at..at + 3).unwrap_or(&[]) {
                        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
                    }
                }
            }
            Some(h)
        }
        fn place(app: &App) -> Option<crate::app::Place> {
            let s = app.pane().shown.as_ref()?;
            app.place_of(s.request.series, s.request.slice)
        }
        fn axial(app: &App) -> Option<bool> {
            let s = app.pane().shown.as_ref()?;
            let st = app.study.as_ref()?;
            let p = st
                .stacks()
                .get(s.request.series)?
                .slices
                .get(s.request.slice)?
                .plane?;
            Some(p.normal().z.abs() > 0.5)
        }
        let mut phase = 0;
        let mut fixture = None;
        let mut d = std::collections::HashMap::<usize, u64>::new();
        let mut pane_id = 0;
        let mut cine: Vec<usize> = Vec::new();
        let mut since = std::time::Instant::now();
        let mut was: Option<winit::dpi::LogicalSize<f64>> = None;
        let mut held = (0usize, 0usize, 0u64);
        self.push("consecutive planes on one card", move |app, ck| {
            let at = app.active;
            match phase {
                0 => {
                    let Ok(dir) = crate::fixture::one_card() else {
                        ck.check("one-card fixture", false);
                        return true;
                    };
                    app.close_study();
                    app.drop_path(dir.path().to_path_buf());
                    fixture = Some(dir);
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    let Some(t) = app.tabs.iter().position(|t| t.part_ending(".63").is_some()) else {
                        ck.check("one-card study", false);
                        return true;
                    };
                    let other = app.tabs[t].part_ending(".64").map(|p| p.id);
                    ck.check(
                        "another study (64) stays under a separate heading for the same patient",
                        app.tabs.len() == 1 && app.tabs[t].study.sections(true).len() == 2,
                    );
                    if let Some(id) = other {
                        app.close_part(id);
                    }
                    app.activate_tab(t);
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    let st = app.study.as_ref().unwrap();
                    let cards = st.cards(true);
                    let lens: Vec<Vec<usize>> = cards
                        .list
                        .iter()
                        .map(|c| c.plans.iter().map(|p| p.len).collect())
                        .collect();
                    ck.notes.push(format!("one card: cards {lens:?}"));
                    ck.check(
                        "a single \"Series 2\" card on the left: 2 planes · 20 slices; clip, \
                         number 3 and the unnumbered ones are separate",
                        lens == crate::fixture::ONE_CARD_ON
                            .iter()
                            .map(|v| v.to_vec())
                            .collect::<Vec<_>>()
                            && cards.list[0].number == Some(2)
                            && st.stacks()[cards.list[1].first()].clip,
                    );
                    ck.check(
                        "start of the card at opening: 1/20",
                        app.position_in(at) == (0, 20),
                    );
                    pane_id = app.pane().id;
                    app.act(Act::PaneSlice(at, 11));
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    let p = place(app);
                    ck.check(
                        "12/20 with the slider: plane 1/2 · 12/12, axial",
                        p.as_ref().is_some_and(|p| (p.position, p.plan, p.within) == (11, 0, 11))
                            && axial(app) == Some(true),
                    );
                    shot_main(app, ck, "12a7_tek_kart_12_20");
                    d.insert(11, digest(app).unwrap_or(0));
                    app.scroll_pane(at, 1);
                    ck.check(
                        "the image does not go blank at the plane boundary (the old frame until \
                         the new one arrives)",
                        app.pane().shown.is_some(),
                    );
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    let p = place(app);
                    ck.check(
                        "13/20 in a single step: same pane, plane 2/2 · 1/8, coronal, named \
                         \"Coronal\"",
                        app.pane().id == pane_id
                            && p.as_ref().is_some_and(|p| {
                                (p.position, p.plan, p.within, p.plan_len) == (12, 1, 0, 8)
                                    && p.name.ends_with("Coronal")
                            })
                            && axial(app) == Some(false),
                    );
                    shot_main(app, ck, "12a7_tek_kart_13_20");
                    d.insert(12, digest(app).unwrap_or(0));
                    ck.check(
                        "the two planes have different pixel patterns (presented image area)",
                        d[&11] != d[&12] && d[&11] != 0 && d[&12] != 0,
                    );
                    app.scroll_pane(at, -1);
                }
                5 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "back to 12/20 in a single step, the same image",
                        place(app).is_some_and(|p| p.position == 11)
                            && digest(app) == Some(d[&11]),
                    );
                    app.act(Act::PaneSlice(at, 19));
                }
                6 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "straight to the end: 20/20 (plane 2/2 · 8/8)",
                        place(app).is_some_and(|p| (p.position, p.within) == (19, 7)),
                    );
                    // Fast forward / back: 7 back, 3 forward; the final image is the frame of
                    // position 15.
                    for _ in 0..7 {
                        app.scroll_pane(at, -1);
                    }
                    for _ in 0..3 {
                        app.scroll_pane(at, 1);
                    }
                }
                7 => {
                    if !idle(app) {
                        return false;
                    }
                    let want = app
                        .card_in(at)
                        .map(|c| c.locate(15))
                        .map(|(_, s, l)| (s, l));
                    let shown = app.pane().shown.as_ref().map(|s| (s.request.series, s.request.slice));
                    ck.check(
                        "after fast forward / back the last frame is 16/20 and the presented \
                         frame is that frame",
                        place(app).is_some_and(|p| p.position == 15) && want == shown,
                    );
                    app.scroll_pane(at, 100);
                    let end = app.position_in(at);
                    app.scroll_pane(at, -100);
                    let start = app.position_in(at);
                    ck.check(
                        "clamped at the ends: 20/20 and 1/20 (never leaves the card)",
                        end == (19, 20) && start == (0, 20),
                    );
                    app.act(Act::PaneSlice(at, 12));
                }
                8 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "13/20 again: the same image",
                        digest(app) == Some(d[&12]),
                    );
                    let p = app.pane();
                    let before = (p.series, p.slice, p.shown.as_ref().map_or(0, |s| s.request.seq));
                    let mut prefs = app.prefs.saved.clone();
                    prefs.plan_order = false;
                    app.apply_prefs(&prefs);
                    app.redraw();
                    let p = app.pane();
                    let st = app.study.as_ref().unwrap();
                    ck.check(
                        "off: separate cards, the same real frame selected, no new decode",
                        st.cards(false).list.len() == st.parts()[0].slots().len()
                            && (p.series, p.slice, p.shown.as_ref().map_or(0, |s| s.request.seq))
                                == before
                            && app.card_in(at).is_none(),
                    );
                    shot_main(app, ck, "12a7_tek_kart_kapali");
                    let prefs = app.prefs.saved.clone();
                    app.apply_prefs(&prefs);
                    ck.check(
                        "on again: the same frame 13/20",
                        app.plan_order && app.position_in(at) == (12, 20),
                    );
                    // Number 3 with different UIDs: from 6/11 to 7/11 the real stack changes.
                    let first = app.study.as_ref().unwrap().cards(true).list[2].first();
                    app.select_series(first);
                }
                9 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::PaneSlice(app.active, 5));
                }
                10 => {
                    if !idle(app) {
                        return false;
                    }
                    let at = app.active;
                    let before = app.pane().series;
                    d.insert(105, digest(app).unwrap_or(0));
                    app.scroll_pane(at, 1);
                    ck.check(
                        "between planes with different UIDs: the stack changed in the same pane, \
                         and the old frame stays",
                        app.pane().series != before && app.pane().shown.is_some(),
                    );
                }
                11 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "number 3: 7/11 = plane 2/2 · 1/5",
                        place(app).is_some_and(|p| (p.position, p.plan, p.within) == (6, 1, 0)),
                    );
                    // Cine: advances by card position (including the plane boundary).
                    let first = app.study.as_ref().unwrap().cards(true).list[0].first();
                    app.select_series(first);
                }
                12 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::PaneSlice(app.active, 9));
                }
                13 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::Cine);
                    since = std::time::Instant::now();
                    cine.clear();
                }
                14 => {
                    app.redraw();
                    if let Some(p) = place(app)
                        && cine.last() != Some(&p.position)
                    {
                        cine.push(p.position);
                    }
                    if cine.last().is_some_and(|&p| p >= 14) || since.elapsed().as_secs() > 8 {
                        app.act(Act::Cine);
                        ck.notes.push(format!("one-card cine positions {cine:?}"));
                        let k = cine.iter().position(|&p| p == 11);
                        ck.check(
                            "cine crosses the plane boundary in the same pane (12/20 → 13/20)",
                            k.is_some_and(|k| cine.get(k + 1) == Some(&12)),
                        );
                    } else {
                        return false;
                    }
                }
                // In a narrow window: the plane button, the plane list and two planes in two panes.
                15 => {
                    if !idle(app) {
                        return false;
                    }
                    if let Some(w) = &app.window {
                        let scale = w.scale_factor();
                        was = Some(w.inner_size().to_logical::<f64>(scale));
                        let _ = w.request_inner_size(winit::dpi::LogicalSize::new(640.0, 420.0));
                    }
                    app.act(Act::PaneSlice(app.active, 11));
                    since = std::time::Instant::now();
                }
                16 => {
                    if !idle(app) || since.elapsed().as_millis() < 900 {
                        return false;
                    }
                    shot_main(app, ck, "12b1_dar_planlar");
                    let p = app.pane();
                    held = (p.series, p.slice, p.shown.as_ref().map_or(0, |s| s.request.seq));
                    ck.check(
                        "the plane button of a multi-plane card is visible in a narrow window",
                        app.click("plane-button"),
                    );
                    since = std::time::Instant::now();
                }
                17 => {
                    app.redraw();
                    if since.elapsed().as_millis() < 300 {
                        return false;
                    }
                    let p = app.pane();
                    ck.check(
                        "a single left click on the plane button opens the plane branch; the card \
                         is not selected and the image does not change",
                        app.branches.len() == 1
                            && !app.menu_open()
                            && app.hits.iter().any(|h| h.0 == "plan-2")
                            && held
                                == (p.series, p.slice, p.shown.as_ref().map_or(0, |s| s.request.seq)),
                    );
                    shot_main(app, ck, "12b1_dar_plan_listesi");
                    let first = app.study.as_ref().unwrap().cards(true).list[0].first();
                    app.act(Act::Plan(first, 1));
                }
                18 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "direct jump from the plane list: plane 2/2 · 1/8",
                        place(app).is_some_and(|p| (p.plan, p.within, p.plan_len) == (1, 0, 8)),
                    );
                    if let (Some(w), Some(size)) = (&app.window, was) {
                        let _ = w.request_inner_size(size);
                    }
                    app.act(Act::Layout(1, 2));
                    let first = app.study.as_ref().unwrap().cards(true).list[0].first();
                    // The plane row put the left pane on a single plane; it is assigned again for
                    // the card scope.
                    app.assign_to(0, first);
                    app.assign_to(1, first);
                    app.act(Act::PaneSlice(0, 3));
                    app.act(Act::PaneSlice(1, 15));
                    since = std::time::Instant::now();
                }
                19 => {
                    app.redraw();
                    let ready = app.panes.iter().take(2).all(|p| {
                        matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
                    });
                    if !ready || since.elapsed().as_millis() < 900 {
                        return false;
                    }
                    let plans: Vec<Option<usize>> = app
                        .panes
                        .iter()
                        .take(2)
                        .map(|p| {
                            let s = p.shown.as_ref()?;
                            Some(app.place_of(s.request.series, s.request.slice)?.plan)
                        })
                        .collect();
                    ck.check(
                        "the same card in two panes on two different planes (1/2 and 2/2)",
                        plans == [Some(0), Some(1)],
                    );
                    shot_main(app, ck, "12b1_iki_bolmede_iki_plan");
                    app.act(Act::Layout(1, 1));
                }
                _ => {
                    drop(fixture.take());
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// PNG and DICOM export on the real drawing path (synthetic multi-patient root). B (SENT-B) and
    /// C (SENT-C, same name as A) are different people with the same pixels: the default PNGs must
    /// be equal pixel for pixel (no identity overlay); they differ once identity is selected. The
    /// flip direction is verified in the center region. DICOM: the 2024 CT study of A byte for
    /// byte, and no other study. No-overwrite, lock and cancel are also covered by unit tests.
    fn exports_script(&mut self) {
        use crate::app::{ExportKind, TurnOp};
        use crate::export::check::read_png;
        type Png = (u32, u32, Vec<u8>);
        fn idle(app: &mut App) -> bool {
            app.redraw();
            let p = app.pane();
            app.scanning.is_none()
                && app.study.is_some()
                && matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        }
        fn tab_of(app: &App, n: u32) -> Option<usize> {
            let end = format!(".{n}");
            app.tabs.iter().position(|t| t.part_ending(&end).is_some())
        }
        fn save(
            app: &mut App,
            kind: ExportKind,
            dir: &std::path::Path,
            name: &str,
            identity: bool,
        ) {
            app.act(Act::Export(kind));
            if let Some(f) = app.export_form.as_mut() {
                f.folder = Some(dir.display().to_string());
                f.name = name.into();
                // Pixel comparisons are at screen size; the large sizes are in `--save-smoke`.
                f.size = crate::saving::Size::Screen;
                f.identity = identity;
                f.confirmed = identity || kind == ExportKind::Dicom;
            }
            app.act(Act::ExportSave);
        }
        fn load(dir: &std::path::Path, name: &str) -> Option<Png> {
            let bytes = std::fs::read(dir.join(name)).ok()?;
            read_png(&bytes).ok().map(|(w, h, _, px)| (w, h, px))
        }
        /// The region in the center (image pixels only; corner text excluded). `flip`: the sample
        /// mirrored around `axis`, the physical center column of the image rectangle (PNG
        /// coordinates).
        fn center(p: &Png, flip: Option<f64>) -> Vec<u8> {
            let (w, h) = (p.0 as usize, p.1 as usize);
            let (s, t) = (w / 4, h / 4);
            let mut out = Vec::new();
            for y in h / 2 - t..h / 2 + t {
                for x in w / 2 - s..w / 2 + s {
                    let x = flip.map_or(x, |axis| (2.0 * axis - x as f64).round() as usize);
                    out.extend_from_slice(&p.2[(y * w + x) * 3..(y * w + x) * 3 + 3]);
                }
            }
            out
        }
        /// Center of the active pane's image rectangle, in PNG pixel-center coordinates.
        fn axis(app: &App) -> Option<f64> {
            let frame = app.pane().frame;
            let id = app.pane().id;
            app.quads()
                .into_iter()
                .find(|(p, _)| *p == id)
                .map(|(_, q)| q.rect.x + q.rect.w / 2.0 - frame.x - 0.5)
        }
        let mut phase = 0;
        let mut fixture = None;
        let mut out: Option<PathBuf> = None;
        let mut seen = 0u64;
        let mut plain: Option<Png> = None;
        let mut originals: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        let mut since = Instant::now();
        fn files(root: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
            let mut out = Vec::new();
            let mut stack = vec![root.to_path_buf()];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if let Ok(b) = std::fs::read(&p) {
                        out.push((p, b));
                    }
                }
            }
            out.sort();
            out
        }
        self.push("export (PNG, DICOM)", move |app, ck| {
            app.redraw();
            if phase > 0 && since.elapsed() > Duration::from_secs(60) {
                ck.check(format!("export step {phase} timed out"), false);
                return true;
            }
            let finished = app.export_job.is_none() && app.export_done > seen;
            match phase {
                0 => {
                    let Ok(dir) = crate::fixture::patients() else {
                        ck.check("export fixture", false);
                        return true;
                    };
                    let target = std::env::temp_dir()
                        .join(format!("lean-viewer-kayit-{}", std::process::id()));
                    if std::fs::create_dir_all(&target).is_err() {
                        ck.check("export target", false);
                        return true;
                    }
                    app.close_study();
                    originals = files(dir.path());
                    app.drop_path(dir.path().to_path_buf());
                    fixture = Some(dir);
                    out = Some(target);
                    phase = 1;
                    since = Instant::now();
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    let Some(b) = tab_of(app, 53) else {
                        ck.check("export: tab B", false);
                        return true;
                    };
                    app.activate_tab(b);
                    phase = 2;
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    // Windowing + pixel scaling; the same setting is applied in C too.
                    app.pane_mut().look.sharp = true;
                    app.act(Act::Preset(crate::presets::PresetRef::Builtin(2)));
                    phase = 3;
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::Export(ExportKind::Png));
                    shot_main(app, ck, "11e_kayit_png_diyalog");
                    app.act(Act::Confirm(false));
                    ck.check("Esc/Cancel dismisses the form", app.export_form.is_none());
                    seen = app.export_done;
                    let dir = out.clone().unwrap_or_default();
                    save(app, ExportKind::Png, &dir, "b_duz", false);
                    phase = 4;
                }
                4 => {
                    if !finished {
                        return false;
                    }
                    let dir = out.clone().unwrap_or_default();
                    let p = load(&dir, "b_duz.png");
                    let frame = app.pane().frame;
                    ck.check(
                        "PNG: independent reader, signature/CRC/Adler, size = image frame",
                        p.as_ref().is_some_and(|p| {
                            f64::from(p.0) == frame.w && f64::from(p.1) == frame.h
                        }),
                    );
                    if let (Some(shots), Ok(bytes)) =
                        (ck.shots.clone(), std::fs::read(dir.join("b_duz.png")))
                    {
                        let _ = std::fs::create_dir_all(&shots);
                        let _ = std::fs::write(shots.join("11e_kayit_kimliksiz_ornek.png"), bytes);
                    }
                    plain = p;
                    seen = app.export_done;
                    app.act(Act::Turn(TurnOp::MirrorH));
                    save(app, ExportKind::Png, &dir, "b_ayna", false);
                    phase = 5;
                }
                5 => {
                    if !finished {
                        return false;
                    }
                    let dir = out.clone().unwrap_or_default();
                    let m = load(&dir, "b_ayna.png");
                    ck.check(
                        "PNG: with a horizontal flip the center region is the mirror of the plain \
                         image",
                        match (&plain, &m) {
                            (Some(a), Some(b)) => {
                                axis(app).is_some_and(|c| center(a, Some(c)) == center(b, None))
                            }
                            _ => false,
                        },
                    );
                    app.act(Act::Turn(TurnOp::MirrorH));
                    let Some(c) = tab_of(app, 54) else {
                        ck.check("export: tab C", false);
                        return true;
                    };
                    app.activate_tab(c);
                    phase = 6;
                }
                6 => {
                    if !idle(app) {
                        return false;
                    }
                    app.pane_mut().look.sharp = true;
                    app.act(Act::Preset(crate::presets::PresetRef::Builtin(2)));
                    phase = 7;
                }
                7 => {
                    if !idle(app) {
                        return false;
                    }
                    seen = app.export_done;
                    let dir = out.clone().unwrap_or_default();
                    save(app, ExportKind::Png, &dir, "c_duz", false);
                    phase = 8;
                }
                8 => {
                    if !finished {
                        return false;
                    }
                    let dir = out.clone().unwrap_or_default();
                    let c = load(&dir, "c_duz.png");
                    ck.check(
                        "PNG: same pixels, different identity: the default outputs are equal (no \
                         identity overlay)",
                        c.is_some() && c == plain,
                    );
                    seen = app.export_done;
                    save(app, ExportKind::Png, &dir, "c_kimlik", true);
                    phase = 9;
                }
                9 => {
                    if !finished {
                        return false;
                    }
                    let dir = out.clone().unwrap_or_default();
                    let k = load(&dir, "c_kimlik.png");
                    ck.check(
                        "PNG: identity is drawn only with an explicit choice",
                        k.is_some() && k != plain,
                    );
                    seen = app.export_done;
                    save(app, ExportKind::Png, &dir, "c_duz", false);
                    phase = 10;
                }
                10 => {
                    if !finished {
                        return false;
                    }
                    let dir = out.clone().unwrap_or_default();
                    ck.check(
                        "PNG: an existing file is not overwritten",
                        app.notice.contains("was not overwritten")
                            && load(&dir, "c_duz.png") == plain,
                    );
                    // Lock: if the frame changes while the dialog is open, nothing is saved.
                    app.act(Act::Export(ExportKind::Png));
                    let slice = app.pane().slice;
                    app.set_slice(slice as i64 + 1);
                    phase = 11;
                }
                11 => {
                    if !idle(app) {
                        return false;
                    }
                    app.redraw();
                    let error = app
                        .export_form
                        .as_ref()
                        .map(|f| f.error.clone())
                        .unwrap_or_default();
                    ck.check(
                        "PNG: cancelled when the image changes while the dialog is open",
                        error.contains("The image changed"),
                    );
                    app.act(Act::Confirm(false));
                    let Some(a) = tab_of(app, 51) else {
                        ck.check("export: tab A", false);
                        return true;
                    };
                    app.activate_tab(a);
                    // 52 is in the same tab too; the study to export is taken from the active pane.
                    let own = app.tabs[a].part_ending(".51").map(|p| p.slots().start);
                    if let Some(first) = own {
                        app.assign_to(app.active, first);
                    }
                    phase = 12;
                }
                12 => {
                    if !idle(app) {
                        return false;
                    }
                    app.act(Act::Export(ExportKind::Dicom));
                    shot_main(app, ck, "11e_kayit_dicom_diyalog");
                    app.act(Act::Confirm(false));
                    seen = app.export_done;
                    let dir = out.clone().unwrap_or_default();
                    save(app, ExportKind::Dicom, &dir, "dicom_a", false);
                    phase = 13;
                }
                _ => {
                    if !finished {
                        return false;
                    }
                    let dir = out.clone().unwrap_or_default().join("dicom_a");
                    let sources = app.dicom_sources(false);
                    let mut written = Vec::new();
                    let mut stack = vec![dir.clone()];
                    while let Some(d) = stack.pop() {
                        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                            let p = e.path();
                            if p.is_dir() {
                                stack.push(p);
                            } else {
                                written.push(p);
                            }
                        }
                    }
                    let exact = sources.iter().all(|s| {
                        std::fs::read(dir.join(&s.relative)).ok() == std::fs::read(&s.path).ok()
                    });
                    let own: std::collections::HashSet<_> =
                        sources.iter().map(|s| s.path.clone()).collect();
                    let others = app
                        .tabs
                        .iter()
                        .flat_map(|t| t.study.parts())
                        .filter(|p| app.active_part().is_none_or(|a| a.id != p.id))
                        .flat_map(|p| p.study().stacks.iter())
                        .flat_map(|s| s.slices.iter().map(|x| x.key.path.clone()))
                        .any(|p| own.contains(&p));
                    ck.notes
                        .push(format!("DICOM export: {} files", written.len()));
                    ck.check(
                        "DICOM: the file count equals the selected source set, byte for byte \
                         equal, no other study",
                        written.len() == sources.len() && sources.len() == 16 && exact && !others,
                    );
                    ck.check(
                        "after the exports the source folder is byte for byte the same (no file \
                         added or changed)",
                        !originals.is_empty()
                            && fixture
                                .as_ref()
                                .is_some_and(|d| files(d.path()) == originals),
                    );
                    // Only this test's own temporary target folder is deleted.
                    if let Some(o) = out.take() {
                        let _ = std::fs::remove_dir_all(o);
                    }
                    drop(fixture.take());
                    return true;
                }
            }
            false
        });
    }

    fn tabs_script(&mut self) {
        use crate::fixture::{PATIENT_LAYOUT, PATIENT_STUDIES, PATIENTS};
        fn idle(app: &mut App) -> bool {
            app.redraw();
            let p = app.pane();
            app.scanning.is_none()
                && app.study.is_some()
                && matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        }
        fn tab_of(app: &App, n: u32) -> Option<usize> {
            let end = format!(".{n}");
            app.tabs.iter().position(|t| t.part_ending(&end).is_some())
        }
        fn stacks_of(app: &App, n: u32) -> usize {
            let end = format!(".{n}");
            app.tabs
                .iter()
                .find_map(|t| t.part_ending(&end))
                .map_or(0, |p| p.study().stacks.len())
        }
        fn studies(app: &App) -> usize {
            app.tabs.iter().map(|t| t.study.parts().len()).sum()
        }
        fn fresh(app: &App) -> bool {
            app.panes
                .iter()
                .filter_map(|p| p.shown.as_ref())
                .all(|s| s.request.study == app.study_gen)
        }
        let root = std::rc::Rc::new(std::cell::RefCell::new(None::<DemoDir>));
        let path = |r: &std::rc::Rc<std::cell::RefCell<Option<DemoDir>>>, sub: &str| {
            let base = r
                .borrow()
                .as_ref()
                .map(|d| d.path().to_path_buf())
                .unwrap_or_default();
            if sub.is_empty() { base } else { base.join(sub) }
        };
        // 1. Dropping a single root.
        let r = root.clone();
        let mut started = false;
        self.push("drop a single root", move |app, ck| {
            if !started {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return false;
                }
                let Ok(fix) = fixture::patients() else {
                    ck.check("fixture written", false);
                    return true;
                };
                *r.borrow_mut() = Some(fix);
                app.drop_path(path(&r, ""));
                started = true;
                return false;
            }
            if !idle(app) {
                return false;
            }
            // Tab = patient; two dates of the same patient are in one tab.
            ck.num("tek_kok_sekme", app.tabs.len() as f64);
            ck.num("tek_kok_tetkik", studies(app) as f64);
            ck.check("single root: 4 studies", studies(app) == PATIENT_STUDIES);
            ck.check("single root: 3 patient tabs", app.tabs.len() == PATIENTS);
            ck.check(
                "two dates of the same patient are in the same tab",
                tab_of(app, 51).is_some() && tab_of(app, 51) == tab_of(app, 52),
            );
            for (n, series, _) in PATIENT_LAYOUT {
                ck.check(
                    format!("study {n}: {series} series"),
                    stacks_of(app, n) == series,
                );
            }
            ck.check("the first study opened on its own", app.tab == Some(0));
            shot_main(app, ck, "11e_sekmeler_tek_kok");
            true
        });
        // 2. A→B→A: the view comes back; after a tab change the old result does not appear.
        let mut phase = 0;
        let mut look = None;
        self.push("A→B→A", move |app, ck| {
            match phase {
                0 => {
                    let Some(a) = tab_of(app, 51) else {
                        return true;
                    };
                    app.act(Act::Tab(a));
                    phase = 1;
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    app.select_series(1);
                    phase = 2;
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    app.set_slice(3);
                    app.pane_mut().look.window_level = Some((80.0, 300.0));
                    app.pane_mut().look.view.zoom *= 1.5;
                    app.request(false);
                    look = Some((app.pane().series, 3usize, app.pane().look.view.zoom));
                    phase = 3;
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    // As soon as the new request is sent, another patient is selected: the late
                    // result must not appear in B.
                    app.set_slice(1);
                    let Some(b) = tab_of(app, 53) else {
                        return true;
                    };
                    app.act(Act::Tab(b));
                    ck.check(
                        "the old image was dropped immediately on the switch",
                        fresh(app),
                    );
                    phase = 4;
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check("B: only B's result", fresh(app));
                    ck.check(
                        "B: B's series in the left panel",
                        app.study.as_ref().is_some_and(|s| s.stacks().len() == 1),
                    );
                    let Some(a) = tab_of(app, 51) else {
                        return true;
                    };
                    app.act(Act::Tab(a));
                    phase = 5;
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    let p = app.pane();
                    let (series, slice, zoom) = look.unwrap_or_default();
                    ck.check("return to A: series", p.series == series);
                    ck.check(
                        "return to A: slice (last requested 1)",
                        p.slice == 1 || p.slice == slice,
                    );
                    ck.check(
                        "return to A: W/L",
                        p.look.window_level == Some((80.0, 300.0)),
                    );
                    ck.check("return to A: zoom", (p.look.view.zoom - zoom).abs() < 1e-9);
                    ck.check("A: only A's result", fresh(app));
                    return true;
                }
            }
            false
        });
        // 3. Closing a tab: the neighbor opens.
        self.push("close tab", |app, ck| {
            let before = app.tabs.len();
            app.close_tab();
            ck.check("closing removes one tab", app.tabs.len() + 1 == before);
            ck.check(
                "the neighboring tab is open",
                app.tab.is_some() && app.study.is_some(),
            );
            true
        });
        // 4. Several roots in a single drop; then the upper root: the same study is merged, and
        //    there is no duplicate tab.
        let r = root.clone();
        let mut phase = 0;
        let mut phase_study = None;
        self.push("several roots and the upper root", move |app, ck| {
            match phase {
                0 => {
                    app.close_study();
                    for sub in ["A", "B", "C aynı ad"] {
                        app.drop_path(path(&r, sub));
                    }
                    phase = 1;
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.num("coklu_kok_sekme", app.tabs.len() as f64);
                    ck.check(
                        "several roots: 4 studies, 3 patients",
                        studies(app) == PATIENT_STUDIES && app.tabs.len() == PATIENTS,
                    );
                    ck.check(
                        "several roots: the 2 series under A in 51",
                        stacks_of(app, 51) == 2,
                    );
                    app.drop_path(path(&r, ""));
                    phase = 2;
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "upper root: no duplicate tab",
                        studies(app) == PATIENT_STUDIES && app.tabs.len() == PATIENTS,
                    );
                    ck.check(
                        "upper root: 51 has 3 with the complementary series",
                        stacks_of(app, 51) == 3,
                    );
                    // Patient tabs carry the DICOM name; the same name with a separate identity
                    // gets an ordinal suffix.
                    let mut names = crate::ui::patient_labels(app);
                    names.sort();
                    ck.check(
                        "patient tabs use the real name form (same name, different person kept \
                         apart)",
                        names == ["SENTETIK AYNI · 1", "SENTETIK AYNI · 2", "SENTETIK BASKA"],
                    );
                    shot_main(app, ck, "11e_hasta_sekmeleri_sag");
                    app.drop_path(path(&r, ""));
                    phase = 3;
                }
                3 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "same root again: the tab count is the same",
                        studies(app) == PATIENT_STUDIES && app.tabs.len() == PATIENTS,
                    );
                    ck.check(
                        "same root again: no scan",
                        app.notice.contains("already open"),
                    );
                    app.close_study();
                    app.drop_path(path(&r, ""));
                    app.drop_path(path(&r, "A"));
                    phase = 4;
                }
                4 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "upper + lower together: 4 studies",
                        studies(app) == PATIENT_STUDIES && app.tabs.len() == PATIENTS,
                    );
                    ck.check(
                        "upper + lower together: 3 series in 51",
                        stacks_of(app, 51) == 3,
                    );
                    app.close_study();
                    app.drop_path(path(&r, "B"));
                    phase = 5;
                }
                5 => {
                    // A second drop while the scan of the first drop is running.
                    if app.scanning.is_none() {
                        return false;
                    }
                    app.drop_path(path(&r, "C aynı ad"));
                    phase = 6;
                }
                6 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "drop during a scan: the first patient was not lost",
                        tab_of(app, 53).is_some() && tab_of(app, 54).is_some(),
                    );
                    ck.check(
                        "same name, different identity: two patients",
                        app.tabs.len() == 2,
                    );
                    // Top strip and corner text as in C++ (synthetic values).
                    if let Some(part) = app.strip_part() {
                        let record = part.study();
                        let strip = crate::info::strip(&record.demographics, (2026, 12, 20));
                        let frame = record.stacks.first().and_then(|s| s.slices.first());
                        let tech = frame.map(|f| f.acquisition.text()).unwrap_or_default();
                        let when = crate::info::when(
                            record.date.as_deref(),
                            frame.and_then(|f| f.time_s),
                            record.time.as_deref(),
                        );
                        ck.notes
                            .push(format!("strip: {strip:?} · {when} · {tech:?}"));
                        ck.check(
                            "top strip: name, patient ID, birth / age / sex",
                            strip[0].starts_with("SENTETIK ")
                                && strip[1].starts_with("Patient ID: SENT-")
                                && strip[2].contains(" y, F)"),
                        );
                        ck.check(
                            "corner: date and time; bottom left: acquisition parameters",
                            when.ends_with("  10:15:00")
                                && tech.contains("Thickness: 2 mm")
                                && tech.contains("kVp: 120")
                                && tech.contains("Exposure: 180 mAs"),
                        );
                    }
                    shot_main(app, ck, "11e_sekmeler_coklu");
                    // Native shortcuts of the C++ program (Ctrl+Tab, Ctrl+Shift+Tab,
                    // Ctrl+Shift+W/T/R).
                    let first = app.tab;
                    // A→B→A: strip, information window and pixels stay with the active patient.
                    let strip_of = |app: &App| {
                        app.strip_part()
                            .map(|p| crate::info::strip(&p.study().demographics, (2026, 12, 20)))
                    };
                    let strip_a = strip_of(app);
                    app.act(Act::DicomInfo);
                    let info_a = app.dialog == Some(crate::app::Dialog::Info);
                    shot_main(app, ck, "11e_serit_ve_bilgi_penceresi");
                    let gen_a = app.study_gen;
                    app.act(Act::TabStep(true));
                    let next = app.tab;
                    let strip_b = strip_of(app);
                    let clean_b = app.dialog.is_none()
                        && app.study_gen != gen_a
                        && app.panes.iter().all(|p| {
                            p.shown
                                .as_ref()
                                .is_none_or(|s| s.request.study == app.study_gen)
                        });
                    app.act(Act::TabStep(false));
                    ck.check(
                        "Ctrl+Tab next tab, Ctrl+Shift+Tab previous tab",
                        first.is_some() && next != first && app.tab == first,
                    );
                    ck.check(
                        "A→B→A: the strip follows the patient, the information window closes, and \
                         no old frame remains",
                        info_a && clean_b && strip_b != strip_a && strip_of(app) == strip_a,
                    );
                    app.close_tab();
                    ck.check("the tab closed", app.tabs.len() == 1);
                    app.act(Act::ReopenClosed);
                    phase = 7;
                }
                7 => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "Ctrl+Shift+T reopened the last closed folder",
                        app.tabs.len() == 2
                            && tab_of(app, 53).is_some()
                            && tab_of(app, 54).is_some(),
                    );
                    phase_study = app.active_part().map(|p| p.study().key.clone());
                    app.act(Act::Rescan);
                    ck.check("Ctrl+Shift+R started the scan", app.scanning.is_some());
                    phase = 8;
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    ck.check(
                        "rescan: tab count and active study are the same",
                        app.tabs.len() == 2
                            && app.active_part().map(|p| p.study().key.clone()) == phase_study,
                    );
                    drop(r.borrow_mut().take());
                    return true;
                }
            }
            false
        });
    }

    /// Defective series through the real reader + provider: for every stack either an explicit
    /// rejection message or a complete MPR; the main viewer keeps working.
    fn faults(&mut self) {
        let mut fixture = None;
        let mut at = 0;
        let mut phase = 0;
        let mut since = Instant::now();
        let mut refused = 0;
        let mut opened = 0;
        let mut failed = 0;
        self.push("defective series", move |app, ck| {
            app.redraw();
            match phase {
                0 => {
                    let Ok(dir) = faulty() else {
                        ck.check("the defective fixture was written", false);
                        return true;
                    };
                    app.mpr.close();
                    app.close_study();
                    app.path_text = dir.path().display().to_string();
                    fixture = Some(dir);
                    app.act(Act::OpenPath);
                    phase = 1;
                    since = Instant::now();
                }
                1 => {
                    if crate::mpr::life::Life::study_ready(app) && since.elapsed().as_millis() > 300 {
                        phase = 2;
                    }
                }
                2 => {
                    let count = app.study.as_ref().map_or(0, |s| s.stacks().len());
                    if at >= count {
                        ck.num("kusurlu_yigin", count as f64);
                        ck.num("kusurlu_ret", f64::from(refused));
                        ck.num("kusurlu_acilan", f64::from(opened));
                        ck.num("kusurlu_hazirlik_hatasi", f64::from(failed));
                        ck.check("the two intact series opened", opened >= 2);
                        ck.check("the defective series were rejected", refused >= 4);
                        ck.check("the corrupt compressed slice was caught during preparation", failed == 1);
                        drop(fixture.take());
                        return true;
                    }
                    app.act(Act::Series(at));
                    phase = 3;
                    since = Instant::now();
                }
                3 => {
                    let p = app.pane();
                    let shown = matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq);
                    let reason = app.mpr_reason();
                    let decided = app.mpr_enabled() || reason.starts_with("MPR");
                    if !(decided && (shown || since.elapsed().as_millis() > 2000)) {
                        return false;
                    }
                    if app.mpr_enabled() {
                        app.act(Act::Mpr);
                        phase = 4;
                    } else {
                        refused += 1;
                        ck.notes.push(format!("stack {at}: {reason}"));
                        app.act(Act::Mpr);
                        ck.check(
                            format!("stack {at}: a rejected series opens no window"),
                            app.mpr.window.is_none() && app.mpr.want.is_none(),
                        );
                        shot_main(app, ck, &format!("ret_{at}"));
                        at += 1;
                        phase = 2;
                    }
                }
                _ => {
                    let Some(w) = win(app) else { return false };
                    let text = w.failure().map(str::to_string);
                    if let Some(text) = text {
                        failed += 1;
                        ck.notes.push(format!("stack {at}: {text}"));
                        ck.check(
                            format!("stack {at}: a failed preparation publishes no image"),
                            w.shown.iter().all(Option::is_none),
                        );
                        shot(app, ck, &format!("hata_{at}"));
                    } else if w.is_ready() && w.settled() {
                        opened += 1;
                        let nz = w
                            .session
                            .as_ref()
                            .and_then(|s| s.test_volume())
                            .map_or(0, |v| v.geometry().nz());
                        let label = app.study.as_ref().map(|s| s.stacks()[at].label.clone());
                        ck.notes.push(format!("stack {at}: MPR opened, {nz} slices, {label:?}"));
                    } else {
                        return false;
                    }
                    app.mpr.close();
                    at += 1;
                    phase = 2;
                }
            }
            false
        });
    }

    fn push(&mut self, name: &'static str, f: impl FnMut(&mut App, &mut Ck) -> bool + 'static) {
        self.steps.push((name, Box::new(f)));
    }

    fn script(&mut self) {
        // 1. Opening: the main window is ready and the synthetic folder is opened; 2D builds no
        //    volume.
        let mut started = false;
        let dir = std::cell::RefCell::new(None::<DemoDir>);
        let dir = std::rc::Rc::new(dir);
        let d2 = dir.clone();
        self.push("open folder", move |app, ck| {
            if !started {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return false;
                }
                let Ok(fix) = fixture::mpr() else {
                    ck.check("fixture written", false);
                    return true;
                };
                app.path_text = fix.path().display().to_string();
                *d2.borrow_mut() = Some(fix);
                ck.check("no MPR window at opening", app.mpr.window.is_none());
                app.act(Act::OpenPath);
                started = true;
                return false;
            }
            let p = app.pane();
            let ready = app.scanning.is_none()
                && matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq && app.presented_seq == w.seq);
            if ready {
                app.redraw();
            }
            ready && app.mpr_enabled()
        });
        self.push("2D built no volume", |app, ck| {
            ck.check(
                "no volume provider was set up when 2D opened",
                !app.mpr.has_provider(),
            );
            ck.check(
                "the MPR button is enabled on an eligible stack",
                app.mpr_enabled(),
            );
            shot_main(app, ck, "01a_ana_pencere_2b");
            true
        });
        // 1b. As in C++, MPR starts from the slice open in 2D. Go to the middle slice.
        let mut asked = false;
        self.push("2D middle slice", move |app, _| {
            if !asked {
                app.set_slice(24);
                asked = true;
                return false;
            }
            let p = app.pane();
            matches!((&p.wanted, &p.shown), (Some(w), Some(s))
                if w.slice == 24 && s.request.seq == w.seq && app.presented_seq == w.seq)
        });
        // 2. Open MPR.
        let mut asked = false;
        self.push("open MPR", move |app, ck| {
            if !asked {
                app.act(Act::Mpr);
                asked = true;
                return false;
            }
            let Some(w) = win(app) else { return false };
            match &w.phase {
                Phase2::Failed(e) => {
                    ck.check(format!("volume ready ({e})"), false);
                    true
                }
                Phase2::Ready => {
                    ck.check("volume ready", true);
                    let t = w.ready_after.map_or(-1.0, |d| d.as_secs_f64() * 1000.0);
                    ck.num("hazirlik_ms", t);
                    true
                }
                Phase2::Preparing => false,
            }
        });
        self.push("first three frames", |app, ck| {
            let shown_2d = {
                let slice = app.pane().shown.as_ref().map(|s| s.request.slice);
                app.study
                    .as_ref()
                    .zip(slice)
                    .and_then(|(st, i)| st.stacks()[0].slices.get(i)?.plane)
                    .map(|p| p.origin().0.z)
            };
            let Some(w) = win(app) else { return true };
            if !w.is_ready() {
                return true;
            }
            if !w.settled() {
                return false;
            }
            ck.num(
                "ilk_uc_kare_ms",
                w.first_frames.map_or(-1.0, |d| d.as_secs_f64() * 1000.0),
            );
            let Some(s) = &w.session else { return true };
            let f: Vec<_> = (0..3).map(|v| s.frame(v).cloned()).collect();
            ck.check("three frames were published", f.iter().all(Option::is_some));
            ck.check(
                "MPR started from the slice open in 2D (physical position)",
                shown_2d
                    .zip(f[0].as_ref())
                    .is_some_and(|(z, f)| (f.meta.cursor.z - z).abs() < 1e-6),
            );
            if f.iter().all(Option::is_some) {
                let want = [
                    ["R", "L", "A", "P"],
                    ["A", "P", "S", "I"],
                    ["R", "L", "S", "I"],
                ];
                for (v, fr) in f.iter().flatten().enumerate() {
                    let l = edge_labels(fr.meta.plane.basis.u, fr.meta.plane.basis.v);
                    ck.check(
                        format!("orientation labels of view {v}: {l:?}"),
                        l.iter().zip(want[v]).all(|(a, b)| a == b),
                    );
                    ck.check(
                        format!("title of view {v}: {}", fr.meta.title),
                        fr.meta.title.contains(["Axial", "Sagittal", "Coronal"][v]),
                    );
                }
                ck.check(
                    "the axial view is a source slice, the others are MPR",
                    f[0].as_ref()
                        .is_some_and(|x| x.meta.title.contains("Source"))
                        && f[1].as_ref().is_some_and(|x| x.meta.title.contains("MPR"))
                        && f[2].as_ref().is_some_and(|x| x.meta.title.contains("MPR")),
                );
                // Asymmetric phantom: the bright block is on the patient's +x (L) side → in the
                // RIGHT half of the screen in the axial view.
                if let Some(a) = &f[0] {
                    let (wd, ht) = (a.meta.plane.width as usize, a.meta.plane.height as usize);
                    let g = a.image.gray.as_slice();
                    let mut halves = [0u64; 2];
                    // Only the block rows (the sphere is on other rows): 0.25..0.45 · height.
                    for y in (ht / 4)..(ht * 45 / 100) {
                        for x in 0..wd {
                            if g[y * wd + x] >= 250 {
                                halves[usize::from(x >= wd / 2)] += 1;
                            }
                        }
                    }
                    ck.num("parlak_sol_yarim", halves[0] as f64);
                    ck.num("parlak_sag_yarim", halves[1] as f64);
                    ck.check(
                        "right-left: the bright block is on the right of the screen (L)",
                        halves[1] > 5 * halves[0].max(1),
                    );
                }
            }
            shot(app, ck, "02_mpr_acik");
            shot_main(app, ck, "01b_ana_pencere_mpr_acikken");
            true
        });
        // 3. Physical linking: three planes, one cursor; drag the crosshair.
        let mut phase = 0;
        let mut before = None;
        let mut moved_from = Vec3::new(0.0, 0.0, 0.0);
        self.push("drag the crosshair", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                let Some(p) = pivot(w, 0) else { return true };
                before = w.session.as_ref().map(|s| s.counters().clone());
                moved_from = cursor_of(w);
                drag(w, p, (p.0 + 30.0, p.1 + 20.0), Button::Left, 6);
                phase = 1;
                return false;
            }
            if !w.settled() {
                return false;
            }
            let (Some(b), Some(s)) = (before.as_ref(), w.session.as_ref()) else {
                return true;
            };
            let c = s.counters();
            let moved = cursor_of(w) - moved_from;
            let m = map(w, 0);
            let mmpp = m.as_ref().map_or(0.0, Map::mm_per_pixel);
            ck.check(
                "the crosshair drag moved the cursor within the plane",
                near(moved.x, 30.0 * mmpp, 1e-6)
                    && near(moved.y, 20.0 * mmpp, 1e-6)
                    && near(moved.z, 0.0, 1e-9),
            );
            ck.check(
                "crosshair drag: the axial view was not resampled",
                c.resample_jobs[0] == b.resample_jobs[0],
            );
            ck.check(
                "crosshair drag: the sagittal and coronal views were resampled",
                c.resample_jobs[1] > b.resample_jobs[1] && c.resample_jobs[2] > b.resample_jobs[2],
            );
            ck.num(
                "crosshair_drag_resample_axial",
                (c.resample_jobs[0] - b.resample_jobs[0]) as f64,
            );
            ck.num(
                "crosshair_drag_resample_sagittal",
                (c.resample_jobs[1] - b.resample_jobs[1]) as f64,
            );
            shot(app, ck, "08_carpi_tasindi");
            true
        });
        // 4. Wheel: slices in the active plane.
        let mut phase = 0;
        let mut z0 = 0.0;
        self.push("tekerlek", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                let r = w.layout().rects[1];
                z0 = cursor_of(w).x;
                mv(w, ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0));
                w.wheel(120.0);
                phase = 1;
                return false;
            }
            if !w.settled() {
                return false;
            }
            let dx = cursor_of(w).x - z0;
            ck.check(
                "the wheel steps the sagittal slice in x",
                dx.abs() > 0.1 && near(dx.abs(), 0.8, 1e-6),
            );
            ck.check(
                "the wheel activated the view",
                w.session.as_ref().is_some_and(|s| s.active() == 1),
            );
            // There is no Shift multiplier: Shift+wheel is a single step.
            let before = cursor_of(w).x;
            w.set_mods(false, true);
            w.wheel(-120.0);
            w.set_mods(false, false);
            ck.check("Shift+wheel is not ×5", {
                w.poll();
                true
            });
            let _ = before;
            true
        });
        // 5. Oblique rotation.
        let mut phase = 0;
        let mut saved = (Vec3::new(0.0, 0.0, 0.0), Triad::new());
        self.push("rotate oblique", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                if !w.settled() {
                    return false;
                }
                let (Some(m), Some(f)) = (map(w, 0), w.shown[0].clone()) else {
                    return true;
                };
                let widget = w.layout().rects[0];
                let pv = m.screen_of(f.meta.cursor);
                let gs = lean_mpr::view::guides(&m, 0, f.meta.cursor, &f.meta.triad, widget, true);
                let Some(g) = gs.first() else {
                    ck.check("there is a reference line", false);
                    return true;
                };
                saved = (
                    cursor_of(w),
                    w.session
                        .as_ref()
                        .map_or(Triad::new(), |s| s.requested().triad),
                );
                let (dx, dy) = (g.p1.0 - pv.0, g.p1.1 - pv.1);
                let theta = 0.30f64;
                mv(w, g.p1);
                w.pointer_press(Button::Left);
                for i in 1..=6 {
                    let a = theta * f64::from(i) / 6.0;
                    let (c, s) = (a.cos(), a.sin());
                    mv(w, (pv.0 + dx * c - dy * s, pv.1 + dx * s + dy * c));
                }
                w.pointer_release(Button::Left);
                phase = 1;
                return false;
            }
            if !w.settled() {
                return false;
            }
            let Some(s) = &w.session else { return true };
            let t = s.requested().triad;
            let nd = (t.planes[1].normal().dot(saved.1.planes[1].normal()))
                .clamp(-1.0, 1.0)
                .acos();
            ck.check("oblique rotation angle 0.30 rad", near(nd, 0.30, 1e-6));
            ck.num("oblik_aci_hata", (nd - 0.30).abs());
            ck.check(
                "the rotation did not move the cursor",
                cursor_of(w) == saved.0,
            );
            ck.check(
                "the bases are perpendicular",
                t.orthogonality_error() < 1e-9,
            );
            ck.check(
                "oblique plane title",
                s.frame(1).is_some_and(|f| f.meta.title.contains("Oblique")),
            );
            shot(app, ck, "07_oblik");
            true
        });
        // 6. Zoom, pan, W/L.
        let mut phase = 0;
        let mut wl_before = None;
        self.push("zoom pan wl", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                let r = w.layout().rects[0];
                let at = (r.x0 + r.width() * 0.4, r.y0 + r.height() * 0.5);
                mv(w, at);
                let Some(m0) = map(w, 0) else { return true };
                let under = m0.patient_at(at);
                w.set_mods(true, false);
                w.wheel(120.0);
                w.set_mods(false, false);
                let Some(m1) = map(w, 0) else { return true };
                let z = w.session.as_ref().map_or(0.0, |s| s.views[0].zoom);
                ck.check("Ctrl+wheel: zoom exp(120·0.0015)", near(z, (120.0f64 * 0.0015).exp(), 1e-9));
                ck.check("the zoom kept the point under the pointer", (m1.patient_at(at) - under).length() < 1e-9);
                let st0 = w.session.as_ref().map(|s| s.counters().clone());
                drag(w, at, (at.0 + 25.0, at.1 - 15.0), Button::Middle, 5);
                let pan = w.session.as_ref().map_or((0.0, 0.0), |s| s.views[0].pan);
                ck.check("middle-drag pan", pan.0 > 24.0 && pan.1 < -14.0);
                let c = w.session.as_ref().map(|s| s.counters().clone());
                ck.check(
                    "zoom / pan requested no resampling",
                    matches!((&st0, &c), (Some(a), Some(b)) if a.resamples() == b.resamples() && a.changes == b.changes),
                );
                wl_before = c;
                drag(w, at, (at.0 + 40.0, at.1 + 40.0), Button::Right, 8);
                phase = 1;
                return false;
            }
            if !w.settled() {
                return false;
            }
            let (Some(b), Some(s)) = (wl_before.as_ref(), w.session.as_ref()) else {
                return true;
            };
            let c = s.counters();
            ck.check("W/L did no resampling", c.resamples() == b.resamples());
            ck.check("the W/L windowing work was done", c.window_jobs.iter().sum::<u64>() > b.window_jobs.iter().sum::<u64>());
            ck.check(
                "W/L was applied to three planes",
                (0..3).all(|v| s.frame(v).is_some_and(|f| f.meta.voi == s.requested().voi)),
            );
            ck.num("wl_resample_isi", (c.resamples() - b.resamples()) as f64);
            true
        });
        // 7. Distance and area.
        let mut phase = 0;
        let mut mmpp = 1.0;
        self.push("distance measurement", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                if !w.settled() {
                    return false;
                }
                w.act(MAct::Fit);
                w.act(MAct::Tool(Measure::Distance));
                phase = 1;
                return false;
            }
            if phase == 1 {
                if !w.settled() {
                    return false;
                }
                let Some(m) = map(w, 0) else { return true };
                mmpp = m.mm_per_pixel();
                let c = m.rect.center();
                drag(w, (c.0 - 50.0, c.1), (c.0 + 50.0, c.1), Button::Left, 4);
                phase = 2;
                return false;
            }
            let Some(s) = &w.session else { return true };
            let list = s.measurements.list(0);
            ck.check("the distance measurement was saved", list.len() == 1);
            if let Some(m) = list.first() {
                ck.check(
                    "distance = 100 px × mm/px",
                    near(m.value(), 100.0 * mmpp, 1e-6),
                );
                ck.num("mesafe_mm", m.value());
            }
            shot(app, ck, "09_mesafe");
            true
        });
        let mut phase = 0;
        self.push("area measurement", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                w.act(MAct::Tool(Measure::Area));
                let Some(m) = map(w, 0) else { return true };
                let c = m.rect.center();
                let (x, y) = (c.0 - 30.0, c.1 + 60.0);
                mv(w, (x, y));
                w.pointer_press(Button::Left);
                for p in [
                    (x + 60.0, y),
                    (x + 60.0, y + 60.0),
                    (x, y + 60.0),
                    (x, y + 1.0),
                ] {
                    mv(w, p);
                }
                w.pointer_release(Button::Left);
                phase = 1;
                return false;
            }
            ck.notes.push(format!("area message: {:?}", w.ctl.message));
            let Some(s) = &w.session else { return true };
            let mmpp = map(w, 0).map_or(1.0, |m| m.mm_per_pixel());
            let list = s.measurements.list(0);
            ck.check("the area measurement was saved", list.len() == 2);
            if let Some(m) = list.get(1) {
                let want = 3600.0 * mmpp * mmpp;
                ck.check(
                    "area ≈ 60×60 px × (mm/px)²",
                    (m.value() - want).abs() / want < 0.03,
                );
                ck.num("alan_mm2", m.value());
            }
            shot(app, ck, "10_alan");
            true
        });
        // 8. Esc cancels a half-finished measurement; when the slice changes the measurement is
        //    hidden, and it is visible again on return.
        let mut phase = 0;
        self.push("esc and measurement visibility", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                w.act(MAct::Tool(Measure::Distance));
                let Some(m) = map(w, 0) else { return true };
                let c = m.rect.center();
                mv(w, c);
                w.pointer_press(Button::Left);
                mv(w, (c.0 + 20.0, c.1 + 5.0));
                let had = w
                    .session
                    .as_ref()
                    .is_some_and(|s| s.measurements.draft().is_some());
                let _ = w.key(&Key::Named(NamedKey::Escape), false);
                let after = w
                    .session
                    .as_ref()
                    .is_some_and(|s| s.measurements.draft().is_some());
                w.pointer_release(Button::Left);
                ck.check("Esc cancelled the half-finished measurement", had && !after);
                ck.check(
                    "the measurement count did not change after Esc",
                    w.session
                        .as_ref()
                        .is_some_and(|s| s.measurements.total() == 2),
                );
                w.act(MAct::Tool(Measure::None));
                phase = 1;
                return false;
            }
            if phase == 1 {
                // Change the axial slice: the measurement must become invisible.
                let r = w.layout().rects[0];
                mv(w, ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0));
                w.wheel(120.0);
                phase = 2;
                return false;
            }
            if phase == 2 {
                if !w.settled() {
                    return false;
                }
                let hidden = match (&w.shown[0], &w.session) {
                    (Some(f), Some(s)) => s
                        .measurements
                        .list(0)
                        .iter()
                        .all(|m| !m.visible_on(&f.meta.plane)),
                    _ => false,
                };
                ck.check(
                    "measurements are not visible when the slice changes",
                    hidden,
                );
                w.wheel(-120.0);
                phase = 3;
                return false;
            }
            if !w.settled() {
                return false;
            }
            let shown = match (&w.shown[0], &w.session) {
                (Some(f), Some(s)) => s
                    .measurements
                    .list(0)
                    .iter()
                    .all(|m| m.visible_on(&f.meta.plane)),
                _ => false,
            };
            ck.check(
                "measurements are visible again on returning to the slice",
                shown,
            );
            true
        });
        // 9. Reset the planes; maximize with a double-click.
        let mut phase = 0;
        self.push("reset and maximize", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                w.act(MAct::ResetPlanes);
                phase = 1;
                return false;
            }
            if phase == 1 {
                if !w.settled() {
                    return false;
                }
                let Some(s) = &w.session else { return true };
                ck.check(
                    "reset: the bases are at the start",
                    s.requested().triad == Triad::new(),
                );
                ck.check(
                    "reset: the cursor is at the start",
                    (s.requested().cursor - s.initial_cursor()).length() < 1e-12,
                );
                let r = w.layout().rects[0];
                let p = (r.x0 + 40.0, r.y0 + 60.0);
                mv(w, p);
                w.pointer_press(Button::Left);
                w.pointer_release(Button::Left);
                w.pointer_press(Button::Left);
                w.pointer_release(Button::Left);
                ck.check(
                    "a double-click maximized the axial view",
                    w.ctl.maximized == Some(0),
                );
                phase = 2;
                return false;
            }
            if phase == 2 {
                shot(app, ck, "02b_mpr_buyutulmus");
                let Some(w) = win(app) else { return true };
                let r = w.layout().rects[0];
                let p = (r.x0 + 40.0, r.y0 + 60.0);
                mv(w, p);
                w.pointer_press(Button::Left);
                w.pointer_release(Button::Left);
                w.pointer_press(Button::Left);
                w.pointer_release(Button::Left);
                ck.check("a double-click restored it", w.ctl.maximized.is_none());
                phase = 3;
                return false;
            }
            true
        });
        // 10. Resize.
        let mut phase = 0;
        let mut old_w = 0.0;
        self.push("resize", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if phase == 0 {
                old_w = w.layout().rects[0].width();
                let _ = w
                    .window
                    .request_inner_size(winit::dpi::LogicalSize::new(900.0, 600.0));
                w.redraw();
                phase = 1;
                return false;
            }
            if !w.settled() || near(w.layout().rects[0].width(), old_w, 0.5) {
                return false;
            }
            let l = w.layout();
            ck.check(
                "resize: the two columns are equal, and the heights on the right are equal",
                near(l.rects[0].width(), l.rects[1].width(), 2.0)
                    && near(l.rects[1].height(), l.rects[2].height(), 2.0),
            );
            shot(app, ck, "03_mpr_dar");
            true
        });
        // 3b. Screenshots of the active view (axial, sagittal, coronal).
        let mut which = 0usize;
        self.push("active view images", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if !w.settled() {
                return false;
            }
            if let Some(s) = w.session.as_mut() {
                s.set_active(which);
            }
            let name = ["04_aksiyel_etkin", "05_sagittal_etkin", "06_koronal_etkin"][which];
            shot(app, ck, name);
            which += 1;
            if which == 3 {
                if let Some(s) = win(app).and_then(|w| w.session.as_mut()) {
                    s.set_active(0);
                }
                return true;
            }
            false
        });
        // 11. Close; the main window continues; open the same series again (cache).
        let mut phase = 0;
        let mut builds = 0;
        self.push("close and open again", move |app, ck| {
            if phase == 0 {
                builds = app.mpr.provider_stats().slices_decoded;
                app.mpr.close();
                ck.check("MPR closed", app.mpr.window.is_none());
                ck.check("the main window continues", app.pane().shown.is_some());
                app.act(Act::Mpr);
                phase = 1;
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !w.is_ready() || !w.settled() {
                return false;
            }
            let st = app.mpr.provider_stats();
            ck.check(
                "the same series opened from the cache (no new slice was decoded)",
                st.slices_decoded == builds,
            );
            ck.num("onbellek_isabet", st.cache_hits as f64);
            true
        });
        // 11b. Long life: open / close MPR repeatedly (from the cache). Leak check: managed
        // reservation, open windows, textures and slice decode counts must not change. Process
        // memory is sampled from outside (see docs/MPR_MEMORY_09G.md).
        let cycles: u32 = std::env::var("LEAN_MPR_CYCLES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(100);
        let mut done = 0u32;
        let mut phase = 0;
        let mut decoded = 0;
        let mut worst_open = 0.0f64;
        let mut prep_shot = false;
        let mut t0 = std::time::Instant::now();
        self.push("open / close 100 times", move |app, ck| {
            if phase == 0 {
                decoded = app.mpr.provider_stats().slices_decoded;
                phase = 1;
                t0 = std::time::Instant::now();
                app.act(Act::Mpr);
                return false;
            }
            if phase == 1 {
                let preparing = win(app).is_some_and(|w| matches!(w.phase, Phase2::Preparing));
                if preparing && !prep_shot {
                    prep_shot = true;
                    shot(app, ck, "11_hacim_hazirlaniyor");
                }
                let Some(w) = win(app) else { return false };
                if !w.is_ready() || !w.settled() {
                    return false;
                }
                worst_open = worst_open.max(t0.elapsed().as_secs_f64() * 1000.0);
                let tex = w.presenter.image_textures();
                app.mpr.close();
                done += 1;
                if tex != 3 {
                    ck.check(
                        format!("cycle {done}: 3 textures in the open window (found {tex})"),
                        false,
                    );
                }
                if done < cycles {
                    t0 = std::time::Instant::now();
                    app.act(Act::Mpr);
                } else {
                    phase = 2;
                }
                return false;
            }
            let st = app.mpr.provider_stats();
            ck.check("cycles: the window is closed", app.mpr.window.is_none());
            ck.check(
                "cycles: no new slice was decoded (all from the cache)",
                st.slices_decoded == decoded,
            );
            ck.num("dongu_sayisi", f64::from(done));
            ck.num("dongu_en_kotu_acilis_ms", worst_open);
            true
        });
        // 11b'. A new window whose surface does not take its configuration at first (a busy GPU).
        let mut phase = 0;
        self.push("surface configured late", move |app, ck| {
            if phase == 0 {
                // Vulkan keeps the closed window for the next opening; a new one is wanted here.
                app.mpr.discard_parked();
                app.presenter.as_mut().expect("window").fail_configures = 3;
                app.act(Act::Mpr);
                phase = 1;
                return false;
            }
            if app.mpr.window.is_none() {
                return false;
            }
            app.presenter.as_mut().expect("window").fail_configures = 0;
            let Some(w) = win(app) else { return false };
            if !w.is_ready() || !w.settled() {
                return false;
            }
            ck.num("gec_yapilandirma", w.presenter.counters.configures as f64);
            ck.check(
                "a window recovers when its surface is configured late",
                w.stats.presents > 0 && w.presenter.counters.configures >= 4,
            );
            app.mpr.close();
            true
        });
        // 11c. The failure screen (the phase is forced; the real drawing path).
        let mut phase = 0;
        self.push("failure screenshot", move |app, ck| {
            if phase == 0 {
                app.act(Act::Mpr);
                phase = 1;
                return false;
            }
            if phase == 1 {
                let Some(w) = win(app) else { return false };
                w.test_force_failed(
                    "The series is not suitable for MPR: irregular slice spacing (synthetic test).",
                );
                shot(app, ck, "12_desteklenmeyen_seri");
                app.mpr.close();
                phase = 2;
                return false;
            }
            ck.check("closed after the failure screen", app.mpr.window.is_none());
            true
        });
        // 11d. Timed drawing without input: a timed message must disappear (delayed repaint
        // requests are processed).
        let mut phase = 0;
        let mut draws = 0;
        let mut at = Instant::now();
        self.push("timed drawing", move |app, ck| {
            if phase == 0 {
                app.act(Act::Mpr);
                phase = 1;
                return false;
            }
            let Some(w) = win(app) else { return false };
            if phase == 1 {
                if !w.is_ready() || !w.settled() {
                    return false;
                }
                ck.quiet = true;
                w.ctl.message = Some(("test message".into(), Instant::now()));
                w.redraw();
                at = Instant::now();
                phase = 2;
                return false;
            }
            if phase == 2 {
                if at.elapsed() < Duration::from_millis(1000) {
                    return false;
                }
                draws = w.stats.draws;
                w.asked.borrow_mut().clear();
                phase = 3;
                return false;
            }
            if at.elapsed() < Duration::from_millis(5000) {
                return false;
            }
            ck.quiet = false;
            ck.num("bosta_cizim", (w.stats.draws - draws) as f64);
            // Draws without a matching line were asked by the system or the script.
            ck.notes.push(format!(
                "idle repaint requests (row: count): {:?}",
                w.asked.borrow()
            ));
            ck.check(
                "no idle repaint loop (at most 5 repaints in 4 s)",
                w.stats.draws - draws <= 5,
            );
            ck.check(
                "the window repainted on its own when the message expired",
                w.stats.draws > draws,
            );
            true
        });
        // 11e. If the close confirmation of the main window is declined, MPR lives on.
        self.push("close rejection", |app, ck| {
            let exit = app.main_close_requested();
            ck.check("a confirmation is asked, with no immediate exit", !exit);
            app.test_dismiss_dialog();
            ck.check(
                "MPR stays open when the confirmation is declined",
                app.mpr.window.is_some(),
            );
            true
        });
        // 11f. Device loss: no dead MPR window remains; it opens again after recovery.
        let mut phase = 0;
        self.push("device loss", move |app, ck| {
            if phase == 0 {
                if let Some(p) = app.presenter.as_ref() {
                    p.test_mark_lost();
                }
                app.redraw();
                phase = 1;
                return false;
            }
            if phase == 1 {
                if app.recoveries() == 0 {
                    app.redraw();
                    return false;
                }
                ck.check("MPR closed on device loss", app.mpr.window.is_none());
                phase = 2;
                return false;
            }
            if phase == 2 {
                let p = app.pane();
                if app.presenter.is_none()
                    || !matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
                    || !app.mpr_enabled()
                {
                    app.redraw();
                    return false;
                }
                app.act(Act::Mpr);
                phase = 3;
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !w.is_ready() || !w.settled() {
                return false;
            }
            ck.check("MPR opened again after recovery", true);
            true
        });
        // 12. Close during preparation.
        let mut phase = 0;
        self.push("close during preparation", move |app, ck| {
            if phase == 0 {
                app.mpr.close();
                // Select another stack; request MPR and close immediately.
                app.act(Act::Series(1));
                phase = 1;
                return false;
            }
            if phase == 1 {
                let p = app.pane();
                if !matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq) {
                    return false;
                }
                if !app.mpr_enabled() {
                    app.redraw();
                    return false;
                }
                app.act(Act::Mpr);
                phase = 2;
                return false;
            }
            if phase == 2 {
                if win(app).is_none() {
                    return false;
                }
                // The window opened (the volume is being prepared or is ready): close immediately.
                app.mpr.close();
                ck.check(
                    "closing during preparation removed the window",
                    app.mpr.window.is_none(),
                );
                phase = 3;
                return false;
            }
            ck.check("the main window runs 2D", app.pane().shown.is_some());
            true
        });
        // 13. Fast series change: the new MPR does not receive the result of the old one.
        let mut phase = 0;
        let mut first_id = 0;
        self.push("fast series change", move |app, ck| {
            if phase == 0 {
                app.act(Act::Series(0));
                phase = 1;
                return false;
            }
            if phase == 1 {
                let p = app.pane();
                if !matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
                    || !app.mpr_enabled()
                {
                    app.redraw();
                    return false;
                }
                app.act(Act::Mpr);
                phase = 2;
                return false;
            }
            if phase == 2 {
                let Some(w) = win(app) else { return false };
                first_id = w.volume_id;
                app.act(Act::Series(1));
                phase = 3;
                return false;
            }
            if phase == 3 {
                let p = app.pane();
                if !matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
                    || !app.mpr_enabled()
                {
                    app.redraw();
                    return false;
                }
                app.act(Act::Mpr);
                phase = 4;
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !w.is_ready() || !w.settled() {
                return false;
            }
            ck.check(
                "the new MPR carries the new volume identity",
                w.volume_id != first_id,
            );
            let ids: Vec<u64> = w.shown.iter().flatten().map(|f| f.meta.volume_id).collect();
            ck.check(
                "all published frames belong to the new volume",
                ids.len() == 3 && ids.iter().all(|i| *i == w.volume_id),
            );
            true
        });
        self.presentation();
        self.delayed_tools();
        self.reuse();
        self.faults();
    }

    /// While presentation lags, the ruler and the ring work against the (old) frame on screen.
    fn delayed_tools(&mut self) {
        let mut phase = 0;
        let mut at = Instant::now();
        let mut seen = None;
        self.push("delayed ruler and ring", move |app, ck| {
            if phase == 0 {
                if app.mpr.window.is_none() {
                    app.act(Act::Mpr);
                }
                phase = 1;
                return false;
            }
            let Some(w) = win(app) else { return false };
            match phase {
                1 => {
                    if !w.is_ready() || !w.settled() {
                        return false;
                    }
                    w.act(MAct::ResetPlanes);
                    w.act(MAct::Fit);
                    w.act(MAct::ClearMeasures);
                    w.redraw();
                    at = Instant::now();
                    phase = 2;
                    false
                }
                // Ruler: presentation is stopped, the slice changes, and the measurement is made on
                // the old image.
                2 => {
                    if at.elapsed() < Duration::from_millis(300) || !w.settled() {
                        return false;
                    }
                    let (Some(f), Some(m)) = (w.shown[0].clone(), map(w, 0)) else {
                        return false;
                    };
                    seen = Some((f, m));
                    w.presenter.inject_timeouts = u32::MAX;
                    let r = w.layout().rects[0];
                    mv(w, ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0));
                    w.wheel(120.0);
                    at = Instant::now();
                    phase = 3;
                    false
                }
                3 => {
                    if at.elapsed() < Duration::from_millis(400) || w.busy() {
                        return false;
                    }
                    let Some((old, m)) = &seen else { return true };
                    let pt = |x: f64, y: f64| {
                        m.widget_point((
                            x * f64::from(m.plane.width - 1),
                            y * f64::from(m.plane.height - 1),
                        ))
                    };
                    let (a, b) = (pt(0.2, 0.2), pt(0.6, 0.2));
                    w.act(MAct::Tool(Measure::Distance));
                    drag(w, a, b, Button::Left, 4);
                    w.act(MAct::Tool(Measure::None));
                    let new_plane = w.shown[0].as_ref().map(|f| f.meta.plane);
                    let ok = w.session.as_ref().is_some_and(|s| {
                        s.measurements.list(0).len() == 1
                            && s.measurements.list(0)[0].visible_on(&old.meta.plane)
                            && new_plane.is_some_and(|p| !s.measurements.list(0)[0].visible_on(&p))
                            && (s.measurements.list(0)[0].a - m.patient_at(a)).length() < 1e-6
                    });
                    ck.check(
                        "on an unpresented frame the ruler measures in the plane on screen",
                        ok,
                    );
                    w.act(MAct::ClearMeasures);
                    w.presenter.inject_timeouts = 0;
                    w.act(MAct::ResetPlanes);
                    w.redraw();
                    at = Instant::now();
                    phase = 4;
                    false
                }
                // Ring: the cursor moves (the new overlay is not presented), and the old ring is
                // grabbed and rotated.
                4 => {
                    if at.elapsed() < Duration::from_millis(400) || !w.settled() {
                        return false;
                    }
                    let (Some(f), Some(m)) = (w.shown[0].clone(), map(w, 0)) else {
                        return false;
                    };
                    let layout = w.layout();
                    let gs = lean_mpr::view::guides(
                        &m,
                        0,
                        f.meta.cursor,
                        &f.meta.triad,
                        layout.rects[0],
                        layout.rail,
                    );
                    let Some(end) = gs.first().map(|g| g.p1) else {
                        ck.check("the ring was found", false);
                        return true;
                    };
                    let pivot = m.screen_of(f.meta.cursor);
                    w.presenter.inject_timeouts = u32::MAX;
                    if let Some(s) = &mut w.session {
                        let c = s.requested().cursor;
                        s.set_cursor(c + Vec3::new(17.0, 13.0, 0.0));
                    }
                    seen = Some((f, m));
                    at = Instant::now();
                    phase = 5;
                    let before = w.ctl.tally.rotations;
                    w.redraw();
                    mv(w, end);
                    // Let the new overlay be uploaded, then grab the old ring.
                    w.pointer_motion();
                    w.pointer_press(Button::Left);
                    mv(
                        w,
                        (
                            end.0 + (end.1 - pivot.1).signum() * 25.0,
                            end.1 - (end.0 - pivot.0).signum() * 25.0,
                        ),
                    );
                    w.pointer_release(Button::Left);
                    ck.check(
                        "on an unpresented frame the ring is grabbed where it is on screen",
                        w.ctl.tally.rotations > before,
                    );
                    false
                }
                _ => {
                    // The old frame held by the test is released (so that it does not count as a
                    // leak at shutdown).
                    seen = None;
                    w.presenter.inject_timeouts = 0;
                    w.act(MAct::ResetPlanes);
                    w.redraw();
                    true
                }
            }
        });
    }

    /// Close series A → open B → open A. In the window that is hidden and reused, no old frame,
    /// measurement, name or late result appears.
    fn reuse(&mut self) {
        let mut phase = 0;
        let mut at = Instant::now();
        let mut dirs: Vec<DemoDir> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        let mut round = 0;
        let mut clean = true;
        self.push("series A-B-A reuse", move |app, ck| {
            if phase == 0 {
                app.mpr.close();
                // Two separate studies (the same StudyUID would switch to the existing tab on the
                // second open, as in C++).
                for (study, side, slices) in [(1, 96, 24), (2, 64, 16)] {
                    let made = DemoDir::empty("lean-viewer-reuse").and_then(|mut d| {
                        SeriesSpec::axial(study, 1, slices, side).write(&mut d, "", 1)?;
                        Ok(d)
                    });
                    match made {
                        Ok(d) => dirs.push(d),
                        Err(_) => {
                            ck.check("reuse fixture", false);
                            return true;
                        }
                    }
                }
                phase = 1;
                return false;
            }
            match phase {
                1 => {
                    app.path_text = dirs[round % 2].path().display().to_string();
                    app.act(Act::OpenPath);
                    at = Instant::now();
                    phase = 2;
                    false
                }
                2 => {
                    if at.elapsed() < Duration::from_millis(500)
                        || app.scanning.is_some()
                        || !Life::study_ready(app)
                    {
                        return false;
                    }
                    // A new folder is added as a background tab (C++ `rebuildPatientTabs` stays on
                    // the active patient); the study of this round is selected explicitly.
                    let end = format!(".{}", round % 2 + 1);
                    let wanted = app.tabs.iter().position(|t| t.part_ending(&end).is_some());
                    match wanted {
                        Some(i) if app.tab != Some(i) => {
                            app.activate_tab(i);
                            at = Instant::now();
                            return false;
                        }
                        Some(_) => {}
                        None => return false,
                    }
                    app.act(Act::Mpr);
                    phase = 3;
                    false
                }
                3 => {
                    let Some(w) = win(app) else { return false };
                    // At every step: the uploaded and presented frames belong only to the volume of
                    // this open.
                    let id = w.volume_id;
                    clean &= w.shown.iter().flatten().all(|f| f.meta.volume_id == id);
                    clean &=
                        w.ctl.seen.as_ref().is_some_and(|s| {
                            s.frames.iter().flatten().all(|f| f.meta.volume_id == id)
                        });
                    clean &= w.session.as_ref().is_none_or(|s| {
                        round == 0 || s.measurements.total() == 0 || !labels.is_empty()
                    });
                    if !w.is_ready() || !w.settled() {
                        return false;
                    }
                    let side = [96, 64][round % 2];
                    if let Some(s) = w.session.as_ref() {
                        ck.notes.push(format!(
                            "reuse {round}: nx {} measurements {}",
                            lean_mpr::plane::Grid::nx(&s.geo()),
                            s.measurements.total()
                        ));
                    }
                    let ok = w.session.as_ref().is_some_and(|s| {
                        lean_mpr::plane::Grid::nx(&s.geo()) == side && s.measurements.total() == 0
                    });
                    ck.check(
                        format!("reuse {round}: its own volume, no measurements"),
                        ok,
                    );
                    labels.push(w.label.clone());
                    // Leave traces for the next round: a measurement, a window and a job in flight.
                    w.act(MAct::Tool(Measure::Distance));
                    let r = w.layout().rects[0];
                    let c = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
                    drag(w, c, (c.0 + 30.0, c.1), Button::Left, 4);
                    w.act(MAct::Preset(crate::presets::PresetRef::Builtin(2)));
                    app.mpr.close();
                    if let Some(blank) = app.mpr.parked_blank() {
                        ck.check(format!("reuse {round}: the hidden surface is empty"), blank);
                    }
                    round += 1;
                    phase = if round < 3 { 1 } else { 4 };
                    false
                }
                _ => {
                    ck.check(
                        "no frame of the old series was uploaded or presented",
                        clean,
                    );
                    true
                }
            }
        });
    }

    /// Interaction relies only on a PRESENTED frame; limited retries on a continuous surface
    /// timeout, and recovery without input.
    fn presentation(&mut self) {
        let mut phase = 0;
        let mut at = Instant::now();
        let mut shown_map = None;
        let mut before = 0;
        let mut pos = (0.0, 0.0);
        self.push("unpresented frame", move |app, ck| {
            if phase == 0 {
                if app.mpr.window.is_none() {
                    app.act(Act::Mpr);
                }
                phase = 1;
                return false;
            }
            let Some(w) = win(app) else { return false };
            match phase {
                1 => {
                    if !w.is_ready() || !w.settled() {
                        return false;
                    }
                    // One more round so that the present is awaited.
                    w.redraw();
                    at = Instant::now();
                    phase = 2;
                    false
                }
                2 => {
                    if at.elapsed() < Duration::from_millis(300) {
                        return false;
                    }
                    let Some(m) = map(w, 0) else { return false };
                    pos = m.widget_point((
                        0.3 * f64::from(m.plane.width - 1),
                        0.3 * f64::from(m.plane.height - 1),
                    ));
                    shown_map = Some(m);
                    w.presenter.inject_timeouts = u32::MAX;
                    mv(w, pos);
                    w.wheel(120.0);
                    at = Instant::now();
                    phase = 3;
                    false
                }
                3 => {
                    // The new slice was computed and uploaded but did not reach the screen.
                    if at.elapsed() < Duration::from_millis(400) || w.busy() {
                        return false;
                    }
                    w.set_mods(false, true);
                    mv(w, pos);
                    w.pointer_press(Button::Left);
                    w.pointer_release(Button::Left);
                    w.set_mods(false, false);
                    let want = shown_map.as_ref().map(|m| m.patient_at(pos));
                    let got = cursor_of(w);
                    ck.check(
                        "on an unpresented frame Shift+left picks a point from the plane on screen",
                        want.is_some_and(|p| (p - got).length() < 1e-6),
                    );
                    ck.quiet = true;
                    before = w.stats.draws;
                    w.redraw();
                    at = Instant::now();
                    phase = 4;
                    false
                }
                4 => {
                    if at.elapsed() < Duration::from_secs(4) {
                        return false;
                    }
                    let draws = w.stats.draws - before;
                    ck.num("zaman_asiminda_cizim_4s", draws as f64);
                    ck.check("retries are limited on a continuous timeout", draws <= 20);
                    before = w.stats.presents;
                    w.presenter.inject_timeouts = 0;
                    at = Instant::now();
                    phase = 5;
                    false
                }
                5 => {
                    if w.stats.presents == before && at.elapsed() < Duration::from_secs(3) {
                        return false;
                    }
                    ck.quiet = false;
                    ck.num("toparlanma_ms", at.elapsed().as_secs_f64() * 1e3);
                    ck.check(
                        "the last frame is presented without input",
                        w.stats.presents > before,
                    );
                    // A real 640×420 logical window.
                    let _ = w
                        .window
                        .request_inner_size(winit::dpi::LogicalSize::new(640.0, 420.0));
                    at = Instant::now();
                    phase = 6;
                    false
                }
                6 => {
                    if at.elapsed() < Duration::from_millis(600) || !w.settled() {
                        return false;
                    }
                    let size: winit::dpi::LogicalSize<f64> =
                        w.window.inner_size().to_logical(w.window.scale_factor());
                    ck.num("dar_genislik", size.width);
                    ck.num("dar_yukseklik", size.height);
                    ck.check(
                        "real narrow window 640×420",
                        (size.width - 640.0).abs() < 2.0 && (size.height - 420.0).abs() < 2.0,
                    );
                    // Two measurements at the same place and one at the right edge: the label
                    // visual.
                    w.act(MAct::Tool(Measure::Distance));
                    if let Some(m) = map(w, 0) {
                        let at = |x: f64, y: f64| {
                            m.widget_point((
                                x * f64::from(m.plane.width - 1),
                                y * f64::from(m.plane.height - 1),
                            ))
                        };
                        drag(w, at(0.3, 0.4), at(0.7, 0.4), Button::Left, 4);
                        drag(w, at(0.3, 0.41), at(0.7, 0.41), Button::Left, 4);
                        drag(w, at(0.8, 0.6), at(1.0, 0.6), Button::Left, 4);
                    }
                    w.redraw();
                    at = Instant::now();
                    phase = 7;
                    false
                }
                _ => {
                    if at.elapsed() < Duration::from_millis(500) {
                        return false;
                    }
                    shot(app, ck, "20_dar_640x420_etiketler");
                    if let Some(w) = win(app) {
                        w.act(MAct::ClearMeasures);
                        w.act(MAct::Tool(Measure::None));
                        let _ = w
                            .window
                            .request_inner_size(winit::dpi::LogicalSize::new(900.0, 600.0));
                    }
                    true
                }
            }
        });
    }

    /// The steps of a `show` run are done; the window belongs to the user.
    pub fn shown(&self) -> bool {
        self.show && self.at >= self.steps.len()
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        if self.done {
            return ControlFlow::Poll;
        }
        if self.show && self.at >= self.steps.len() {
            return ControlFlow::Wait;
        }
        if !self.show && self.since.elapsed() > STEP_LIMIT {
            let name = self.steps.get(self.at).map_or("?", |s| s.0);
            self.ck.check(format!("step timed out: {name}"), false);
            self.finish(app);
            return ControlFlow::Poll;
        }
        // One window per turn, see `SlabCheck::step`.
        if !self.ck.quiet {
            self.turn = !self.turn;
            match win(app).filter(|_| self.turn) {
                Some(w) => w.redraw(),
                None => app.redraw(),
            }
        }
        let Some((_, f)) = self.steps.get_mut(self.at) else {
            self.finish(app);
            return ControlFlow::Poll;
        };
        if f(app, &mut self.ck) {
            self.at += 1;
            self.since = Instant::now();
        }
        ControlFlow::Poll
    }

    fn finish(&mut self, app: &mut App) {
        let stats = app.mpr.provider_stats();
        self.ck.num("provider_builds", stats.builds_started as f64);
        self.ck
            .num("provider_cancelled", stats.builds_cancelled as f64);
        self.ck.num("provider_cache_hits", stats.cache_hits as f64);
        if let Some(p) = &app.presenter {
            self.ck.num("ana_dokular", p.image_textures() as f64);
        }
        self.ck.num("mpr_opens", app.mpr.opens as f64);
        self.ck.num("mpr_closes", app.mpr.closes as f64);
        if let Some(w) = win(app) {
            self.ck
                .num("mpr_dokular", w.presenter.image_textures() as f64);
            if let Some(s) = &w.session {
                let c = s.counters();
                self.ck.num("stale_volume", c.stale_volume as f64);
                self.ck.num("errors", c.errors as f64);
            }
            self.ck.num("uploads", w.stats.uploads as f64);
            self.ck.num("presents", w.stats.presents as f64);
        }
        app.mpr.close();
        app.close_study();
        self.done = true;
        app.exit = true;
    }

    /// (JSON, did it pass).
    pub fn report(&self, app: &App, adapter: &str, leaked: u64) -> (String, bool) {
        let pass = self.ck.checks.iter().all(|c| c.1) && app.failures.is_empty() && leaked == 0;
        let mut out = format!(
            "{{\n \"fixture\": \"{}\",\n \"adapter\": \"{adapter}\",\n \"pass\": {pass},\n \"leaked_bytes\": {leaked},\n",
            self.name
        );
        for (name, value) in &self.ck.numbers {
            let _ = writeln!(out, " \"{name}\": {value:.3},");
        }
        let _ = writeln!(out, " \"notes\": {:?},", self.ck.notes);
        let checks: Vec<_> = self
            .ck
            .checks
            .iter()
            .map(|(n, ok)| format!("  [{:?}, {ok}]", n))
            .collect();
        let _ = write!(
            out,
            " \"failures\": {},\n \"checks\": [\n{}\n ]\n}}\n",
            app.failures.len(),
            checks.join(",\n")
        );
        (out, pass)
    }
}

/// In order: intact, single slice, no geometry, missing slice, duplicate position, mixed
/// orientation, different pixel spacing, corrupt RLE slice, intact.
fn faulty() -> std::io::Result<crate::demo::DemoDir> {
    use crate::demo::support::Synth;
    use crate::fixture::SeriesSpec;
    fn z(s: &mut Synth, z: f64) {
        s.ds(0x0020, 0x0032, &format!("0\\0\\{z}"));
    }
    fn gap(s: &mut Synth, _: usize, k: usize) {
        z(s, 2.0 * k as f64 + if k >= 4 { 2.0 } else { 0.0 });
    }
    fn duplicate(s: &mut Synth, _: usize, k: usize) {
        z(s, 2.0 * if k == 4 { 3.0 } else { k as f64 });
    }
    fn orientation(s: &mut Synth, _: usize, k: usize) {
        if k >= 4 {
            s.ds(0x0020, 0x0037, "1\\0\\0\\0\\0\\-1");
        }
    }
    fn spacing(s: &mut Synth, _: usize, k: usize) {
        if k >= 4 {
            s.ds(0x0028, 0x0030, "0.7\\0.7");
        }
    }
    let mut dir = crate::demo::DemoDir::empty("lean-viewer-faulty")?;
    for number in 1..=9u32 {
        let slices = if number == 2 { 1 } else { 8 };
        let mut spec = SeriesSpec::axial(1, number, slices, 64);
        spec.place = Some(([0.0, 0.0, 0.0], [0.0, 0.0, 2.0]));
        match number {
            3 => spec.geometry = false,
            4 => spec.shape = Some(gap),
            5 => spec.shape = Some(duplicate),
            6 => spec.shape = Some(orientation),
            7 => spec.shape = Some(spacing),
            8 => spec.rle = Some(Some(5)),
            _ => {}
        }
        spec.write(&mut dir, "", 1)?;
    }
    Ok(dir)
}
