//! `--endoscopy-show`, `--endoscopy-smoke` and `--endoscopy-bench`: the Virtual Endoscopy window in
//! the REAL application on a synthetic chest whose airways are known by formula. The files go
//! through the product's reader and volume provider. Input goes to the handlers real window events
//! use (not OS messages); the formulas are only used to judge the result.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use lean_geometry::Vec3;
use lean_mpr::view::Rect;
use lean_volume::Volume;
use lean_volume::endo::phantom::{self, Airways};
use lean_volume::vessel::Sampler;
use lean_volume::vessel::phantom::Scene;
use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::keyboard::{Key, NamedKey};

use super::state::{Kind, State, Tip, Tool, V};
use super::{EndoWindow, Phase, panel};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::demo::support::Synth;
use crate::fixture::SeriesSpec;
use crate::saving::Size;
use crate::slab::check::{Report, SlabCheck, main_ready, mr};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Run {
    Show,
    Smoke,
    Bench,
}

const MS: f64 = 1000.0;
/// The chest of the demonstration: 0.8 mm pixels, slices 1 mm apart.
const DEMO: ([usize; 3], [f64; 3]) = ([320, 320, 280], [0.8, 0.8, 1.0]);
const CHEST: usize = 0;
const MR: usize = 1;
/// The display level of the wall at the normal sensitivity.
const WALL: f32 = -700.0;

fn chest(size: [usize; 3], spacing: [f64; 3]) -> Airways {
    phantom::thorax(size, spacing, 12.0)
}

/// The volume has to span the chest of the formula: 256 × 256 × 280 mm.
fn bench_grid(side: usize, slices: usize) -> ([usize; 3], [f64; 3]) {
    let mm = 256.0 / side as f64;
    ([side, side, slices], [mm, mm, 280.0 / slices as f64])
}

static VOXELS: OnceLock<Vec<i16>> = OnceLock::new();

fn pixels(s: &mut Synth, side: usize, k: usize) {
    let slice = &VOXELS.get().expect("rendered before the files")[k * side * side..][..side * side];
    s.cs(0x0028, 0x1054, "HU")
        .lo(0x0008, 0x103E, "Synthetic chest CT")
        .pixel_ow(
            slice
                .iter()
                .flat_map(|v| ((i32::from(*v) + 1024).clamp(0, 4095) as u16).to_le_bytes())
                .collect(),
        );
}

/// The chest as an axial CT series and a small MR series.
pub fn fixture(size: [usize; 3], spacing: [f64; 3]) -> std::io::Result<DemoDir> {
    let scene: Scene = chest(size, spacing).scene;
    VOXELS.get_or_init(|| scene.render());
    let mut dir = DemoDir::empty("lean-viewer-endo")?;
    let c = scene.world([0.0; 3]);
    SeriesSpec {
        spacing: (spacing[1], spacing[0]),
        place: Some(([c.x, c.y, c.z], [0.0, 0.0, spacing[2]])),
        shape: Some(pixels),
        ..SeriesSpec::axial(1, 1, size[2], size[0])
    }
    .write(&mut dir, "", 1)?;
    SeriesSpec {
        shape: Some(mr),
        ..SeriesSpec::axial(1, 2, 24, 64)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

/// The two points of the demonstration, when this volume shows the chest of the formula.
fn demo_points(v: &Volume) -> Vec<Vec3> {
    let s = Sampler::new(v);
    let places = phantom::thorax_places();
    if places.iter().all(|p| s.at(*p) < -900.0) {
        places.to_vec()
    } else {
        Vec::new()
    }
}

fn win(app: &mut App) -> Option<&mut EndoWindow> {
    app.endo.window.as_deref_mut()
}
fn state(app: &mut App) -> Option<&mut State> {
    win(app)?.state.as_deref_mut()
}

/// The main window with its toolbar.
fn main_shot(app: &mut App, ck: &mut Report, name: &str) {
    let Some(dir) = ck.shots.clone() else { return };
    let Some(mut paint) = app.build_ui() else {
        return;
    };
    let quads = app.quads();
    let grab = app
        .presenter
        .as_mut()
        .and_then(|p| p.capture(&mut paint, &quads).ok());
    let ok = grab.is_some_and(|(w, h, rgba)| {
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join(format!("{name}.png")),
            crate::smoke::png(w, h, &rgba),
        )
        .is_ok()
    });
    ck.check(format!("image written {name}"), ok);
}

/// Writes the window as it is; returns the mean brightness of the inner view.
fn shot(app: &mut App, ck: &mut Report, name: &str) -> f64 {
    let dir = ck.shots.clone();
    let Some(w) = win(app) else { return 0.0 };
    let k = w.scale();
    let inner = w.places.views.iter().find(|v| v.0 == V::Inner).map(|v| v.1);
    let Ok((width, height, rgba)) = w.capture() else {
        ck.check(format!("image captured {name}"), false);
        return 0.0;
    };
    let mut sum = 0u64;
    let mut n = 0u64;
    if let Some(r) = inner {
        let (x0, x1) = ((r.x0 * k) as usize + 8, (r.x1 * k) as usize - 8);
        let (y0, y1) = ((r.y0 * k) as usize + 60, (r.y1 * k) as usize - 60);
        for y in (y0..y1.min(height as usize)).step_by(4) {
            for x in (x0..x1.min(width as usize)).step_by(4) {
                let i = (y * width as usize + x) * 4;
                sum += u64::from(rgba[i]) + u64::from(rgba[i + 1]) + u64::from(rgba[i + 2]);
                n += 3;
            }
        }
    }
    if let Some(dir) = dir {
        let _ = std::fs::create_dir_all(&dir);
        let ok = std::fs::write(
            dir.join(format!("{name}.png")),
            crate::smoke::png(width, height, &rgba),
        )
        .is_ok();
        ck.check(format!("image written {name}"), ok);
    }
    sum as f64 / n.max(1) as f64
}

// --- a user at the window ---

thread_local! {
    /// The memory of the last click, as the application keeps one.
    static CLICKS: RefCell<crate::slab::DoubleClick> = RefCell::default();
}

fn send(w: &mut EndoWindow, event: WindowEvent) {
    CLICKS.with_borrow_mut(|clicks| w.on_event(event, clicks));
}
fn hover(w: &mut EndoWindow, at: (f64, f64)) {
    let k = w.scale();
    let event = WindowEvent::CursorMoved {
        device_id: DeviceId::dummy(),
        position: PhysicalPosition::new(at.0 * k, at.1 * k),
    };
    send(w, event);
}
fn button(w: &mut EndoWindow, button: MouseButton, state: ElementState) {
    send(
        w,
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button,
        },
    );
}
fn drag(w: &mut EndoWindow, b: MouseButton, points: &[(f64, f64)]) {
    hover(w, points[0]);
    send(w, WindowEvent::RedrawRequested);
    button(w, b, ElementState::Pressed);
    for p in points {
        hover(w, *p);
    }
    button(w, b, ElementState::Released);
    send(w, WindowEvent::RedrawRequested);
}
fn click(w: &mut EndoWindow, at: (f64, f64)) {
    drag(w, MouseButton::Left, &[at]);
}
fn roll(w: &mut EndoWindow, at: (f64, f64), notches: i64) {
    hover(w, at);
    for _ in 0..notches.abs() {
        send(
            w,
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                // Towards the user is negative; that is the next slice, or on along the route.
                delta: MouseScrollDelta::LineDelta(0.0, -notches.signum() as f32),
                phase: TouchPhase::Moved,
            },
        );
    }
    send(w, WindowEvent::RedrawRequested);
}

/// Presses a button by its name with the pointer.
fn press(app: &mut App, ck: &mut Report, name: &str) {
    let Some(w) = win(app) else { return };
    // A panel that is still changing moves its buttons: a user waits for it too.
    for _ in 0..300 {
        send(w, WindowEvent::RedrawRequested);
        if w.settled() || w.state.as_ref().is_none_or(|s| s.playing) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        w.poll();
    }
    send(w, WindowEvent::RedrawRequested);
    let place = w
        .ctx
        .data(|d| d.get_temp::<egui::Pos2>(panel::place_id(name)));
    let Some(mut at) = place else {
        return ck.check(format!("no button: {name}"), false);
    };
    // Below the fold of the panel: the wheel over the panel brings it up, as for a user.
    let height = f64::from(w.window.inner_size().height) / w.scale();
    for _ in 0..12 {
        if f64::from(at.y) < height - 130.0 || f64::from(at.x) > 330.0 {
            break;
        }
        hover(w, (f64::from(at.x), 300.0));
        send(
            w,
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                delta: MouseScrollDelta::LineDelta(0.0, -1.0),
                phase: TouchPhase::Moved,
            },
        );
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(30));
            send(w, WindowEvent::RedrawRequested);
        }
        at = w
            .ctx
            .data(|d| d.get_temp::<egui::Pos2>(panel::place_id(name)))
            .unwrap_or(at);
    }
    hover(w, (f64::from(at.x), f64::from(at.y)));
    send(w, WindowEvent::RedrawRequested);
    button(w, MouseButton::Left, ElementState::Pressed);
    send(w, WindowEvent::RedrawRequested);
    button(w, MouseButton::Left, ElementState::Released);
    send(w, WindowEvent::RedrawRequested);
}

fn place_of(w: &EndoWindow, v: V) -> Option<Rect> {
    w.places.views.iter().find(|x| x.0 == v).map(|x| x.1)
}

/// Scrolls the source view to the slice of `p`, brings `p` into the picture and clicks there, as
/// a user would.
fn click_at(w: &mut EndoWindow, v: V, p: Vec3) -> bool {
    let Some(r) = place_of(w, v) else {
        return false;
    };
    for _ in 0..4 {
        let Some(s) = &w.state else { return false };
        let Some(plane) = s.plane(v, r) else {
            return false;
        };
        let n = (plane.depth(p) / s.slice_step(v)).round() as i64;
        if n == 0 {
            break;
        }
        roll(w, r.center(), n);
    }
    // Out of the picture: dragged into it with the middle button.
    for _ in 0..6 {
        let Some(plane) = w.state.as_ref().and_then(|s| s.plane(v, r)) else {
            return false;
        };
        let at = plane.screen(r, p);
        if r.adjusted(12.0, 12.0, -12.0, -12.0).contains(at) {
            break;
        }
        let c = r.center();
        let by = (
            (c.0 - at.0).clamp(-r.width() / 3.0, r.width() / 3.0),
            (c.1 - at.1).clamp(-r.height() / 3.0, r.height() / 3.0),
        );
        drag(
            w,
            MouseButton::Middle,
            &[
                c,
                (c.0 + by.0 / 2.0, c.1 + by.1 / 2.0),
                (c.0 + by.0, c.1 + by.1),
            ],
        );
    }
    let Some(plane) = w.state.as_ref().and_then(|s| s.plane(v, r)) else {
        return false;
    };
    send(w, WindowEvent::RedrawRequested);
    click(w, plane.screen(r, p));
    true
}

fn key(w: &mut EndoWindow, k: Key) {
    w.key(&k);
    w.redraw();
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    let at = ((v.len() as f64 - 1.0) * p).round() as usize;
    v.get(at).copied().unwrap_or(-1.0)
}

/// Distance of `p` from the nearest of these airways of the formula.
fn off(w: &Airways, lines: &[usize], p: Vec3) -> f64 {
    lines
        .iter()
        .map(|n| w.line(*n).nearest(p).1)
        .fold(f64::MAX, f64::min)
}

fn eye(s: &State) -> Vec3 {
    s.pose().map_or(Vec3::ZERO, |p| p.eye)
}

/// The camera stands in air by the values of the volume.
fn in_air(s: &State) -> bool {
    s.pose().is_some_and(|p| s.sampler().at(p.eye) < WALL)
}

impl SlabCheck {
    pub fn endo(run: Run, size: (usize, usize), shots: Option<PathBuf>) -> Self {
        let mut check = Self::empty(run == Run::Show);
        check.report.shots = shots;
        let began = Instant::now();
        let (grid, spacing) = if run == Run::Bench {
            bench_grid(size.0, size.1)
        } else {
            DEMO
        };
        let fix = fixture(grid, spacing)
            .map_err(|e| eprintln!("chest fixture: {e}"))
            .ok();
        check
            .report
            .num("fikstur_ms", began.elapsed().as_secs_f64() * MS);
        check.open_chest(fix);
        match run {
            Run::Show => check.push("open", |app, _| {
                app.endo.demo = Some(demo_points);
                app.act(Act::Endo);
                true
            }),
            Run::Smoke => check.endo_smoke(),
            Run::Bench => check.endo_bench(grid, spacing),
        }
        check
    }

    /// Acts once, waits until nothing is computed and the newest state is on screen, then checks.
    fn endo_step(
        &mut self,
        name: &'static str,
        mut act: impl FnMut(&mut App, &mut Report) + 'static,
        mut verify: impl FnMut(&mut App, &mut Report) + 'static,
    ) {
        let mut acted = false;
        self.push(name, move |app, ck| {
            ck.quiet = true;
            if !acted {
                acted = true;
                act(app, ck);
                if let Some(w) = win(app) {
                    w.redraw();
                }
                return false;
            }
            if !win(app).is_some_and(|w| w.settled()) {
                return false;
            }
            // A missing state is a failed check with its place in the log, and the run goes on.
            let run = std::panic::AssertUnwindSafe(|| verify(app, ck));
            if std::panic::catch_unwind(run).is_err() {
                ck.check(format!("{name}: the check could not be completed"), false);
            }
            true
        });
    }

    fn endo_series(&mut self, which: usize) {
        let mut asked = false;
        self.push("seri", move |app, _| {
            if !asked {
                asked = true;
                app.act(Act::Series(which));
                return false;
            }
            app.redraw();
            main_ready(app)
        });
    }

    /// Goes on along whatever the exploration finds; at a fork takes the way nearest to `goal`.
    /// Ends at `goal` (within `near` mm), at an end, or where there is no way to choose.
    fn endo_explore(
        &mut self,
        name: &'static str,
        goal: Vec3,
        near: f64,
        mut verify: impl FnMut(&mut App, &mut Report, [usize; 3]) + 'static,
    ) {
        // Rounds, places of the camera that were no air, forks met.
        let mut seen = [0usize; 3];
        self.push(name, move |app, ck| {
            ck.quiet = true;
            let Some(w) = win(app) else { return true };
            if !w.settled() {
                w.redraw();
                return false;
            }
            let Some(s) = w.state.as_mut() else {
                return true;
            };
            if s.pose().is_some() && !in_air(s) {
                seen[1] += 1;
            }
            seen[0] += 1;
            let at_end = s.limit() - s.s < 0.3;
            // No goal: the first fork ends the walk.
            let done = eye(s).distance(goal) <= near
                || (near < 0.0 && at_end && matches!(s.tip, Tip::Fork(_)))
                || seen[0] > 80
                || (at_end
                    && matches!(
                        s.tip,
                        Tip::End | Tip::Edge | Tip::Target | Tip::Proposal | Tip::Blocked
                    ));
            if done {
                verify(app, ck, seen);
                return true;
            }
            match s.tip {
                Tip::Fork(i) if at_end => {
                    seen[2] += 1;
                    let best = s.doc.forks[i]
                        .ways
                        .iter()
                        .enumerate()
                        .min_by(|a, b| {
                            a.1.target
                                .distance(goal)
                                .total_cmp(&b.1.target.distance(goal))
                        })
                        .map(|x| x.0);
                    match best {
                        // The digit keys choose, as for a user.
                        Some(k) => key(w, Key::Character((k + 1).to_string().into())),
                        None => {
                            verify(app, ck, seen);
                            return true;
                        }
                    }
                }
                _ => key(w, Key::Named(NamedKey::End)),
            }
            false
        });
    }

    #[allow(clippy::too_many_lines)]
    fn endo_smoke(&mut self) {
        let airways = Rc::new(chest(DEMO.0, DEMO.1));
        let [start, aim] = phantom::thorax_places();
        self.endo_series(CHEST);
        self.push("2D built no volume", |app, ck| {
            ck.check(
                "no volume was prepared during 2D use",
                app.mpr.provider_stats().builds_started == 0,
            );
            let bar = app.toolbar.render();
            ck.check(
                "toolbar: MPR, 3D, Volumetry, Cinematic, Vessel, Virtual Endoscopy side by side",
                bar.contains("mpr,mip,volumetry,cinematic,vessel,endo"),
            );
            ck.check(
                "a command can be assigned",
                crate::commands::commands().iter().any(|c| c.id == "endo"),
            );
            true
        });
        self.push("toolbar", |app, ck| {
            main_shot(app, ck, "00_arac_cubugu");
            true
        });
        let base = Rc::new(RefCell::new(0u64));
        let b = base.clone();
        self.endo_step(
            "open",
            move |app, _| {
                *b.borrow_mut() = app.reserved();
                app.act(Act::Endo);
            },
            |app, ck| {
                let Some(w) = win(app) else { return };
                let after = w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * MS);
                ck.num("hacim_ms", after);
                ck.check("window ready", matches!(w.phase, Phase::Ready));
                ck.check(
                    "endoluminal view and three source slices",
                    w.places.views.len() == 4 && w.places.views[0].0 == V::Inner,
                );
                let inner = place_of(w, V::Inner).map_or(0.0, |r| r.width());
                let share = inner / w.image_area.width().max(1.0);
                ck.num("ic_gorunum_payi", share);
                ck.check(
                    "the endoluminal view takes about two thirds",
                    (0.6..0.75).contains(&share),
                );
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "first step: Set Start, lung window",
                    s.tool == Tool::Start && s.window == super::state::LUNG,
                );
                ck.check("no camera while there is no point", s.pose().is_none());
                // Without a usable graphics card the picture is a preview and says so.
                let card = w.inner.as_ref().is_some_and(|i| i.on_card());
                ck.num("ekran_karti", f64::from(u8::from(card)));
                ck.check(
                    "render path: graphics card or labeled preview",
                    card != w.inner_preview().is_some_and(|t| t.contains("on the CPU")),
                );
                shot(app, ck, "01_acilis");
            },
        );
        // Tissue, and the air outside the body: no start, and why.
        self.endo_step(
            "click on tissue",
            |app, _| {
                if let Some(w) = win(app) {
                    click_at(w, V::Axial, Vec3::new(0.0, 40.0, 60.0));
                }
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "no start in tissue, and the reason is shown",
                    s.doc.stops.is_empty() && s.note.contains("no air"),
                );
            },
        );
        self.endo_step(
            "click outside the body",
            |app, _| {
                if let Some(w) = win(app) {
                    click_at(w, V::Axial, Vec3::new(-110.0, -110.0, 60.0));
                }
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "air outside the body cannot be a start",
                    s.doc.stops.is_empty() && s.note.contains("not enclosed by a wall"),
                );
            },
        );
        let w0 = airways.clone();
        let asked = Rc::new(RefCell::new(Instant::now()));
        let at = asked.clone();
        self.endo_step(
            "start",
            move |app, ck| {
                let Some(w) = win(app) else { return };
                *at.borrow_mut() = Instant::now();
                ck.check(
                    "start click on the axial slice",
                    click_at(w, V::Axial, start),
                );
            },
            move |app, ck| {
                ck.num(
                    "ilk_goruntu_ekranda_ms",
                    asked.borrow().elapsed().as_secs_f64() * MS,
                );
                let lit = shot(app, ck, "02_ilk_goruntu");
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                let st = s.start().copied();
                ck.check(
                    "start with a single click",
                    s.doc.stops.first().is_some_and(|x| x.kind == Kind::Start),
                );
                let Some(st) = st else {
                    ck.notes
                        .push(format!("no start: {} / {:?}", s.note, s.tool));
                    return;
                };
                ck.num("baslangic_duzeltme_mm", st.p.distance(st.clicked));
                ck.check(
                    "the clicked and the corrected position are kept apart",
                    st.clicked.distance(start) < 1.0 && st.p.distance(st.clicked) > 0.3,
                );
                let centre = off(&w0, &[phantom::TRACHEA], st.p);
                ck.num("baslangic_merkez_mm", centre);
                ck.check("the start is in the middle of the trachea", centre < 1.0);
                let pose = s.pose().unwrap();
                ck.check(
                    "the camera is inside the volume, in air",
                    in_air(s) && pose.eye.distance(st.p) < 1e-6,
                );
                ck.check(
                    "the first view looks toward the feet",
                    pose.forward.z < -0.9,
                );
                ck.check("the endoluminal view was drawn (not black)", lit > 12.0);
                ck.num("ic_gorunum_parlaklik", lit);
                ck.check(
                    "the way ahead was found automatically",
                    s.path.is_some() && s.length() > 20.0,
                );
                ck.check("tool: Navigate", s.tool == Tool::None);
            },
        );
        // The other way along the trachea, and back.
        self.endo_step(
            "reverse direction",
            |app, ck| press(app, ck, "Reverse Direction"),
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "Reverse Direction: the view looks toward the head and the path was searched \
                     again",
                    s.doc.flipped && s.pose().is_some_and(|p| p.forward.z > 0.9) && in_air(s),
                );
            },
        );
        self.endo_step(
            "reverse direction back",
            |app, ck| press(app, ck, "Reverse Direction"),
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "reverse again: toward the feet",
                    !s.doc.flipped && s.pose().is_some_and(|p| p.forward.z < -0.9),
                );
            },
        );
        // The wheel is a distance; with Shift a larger one; back at once.
        let w1 = airways.clone();
        self.endo_step(
            "tekerlek",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(r) = place_of(w, V::Inner) else {
                    return;
                };
                roll(w, r.center(), 12);
                let s = w.state.as_ref().unwrap();
                ck.check("12 notches = 12 mm", (s.s - 12.0).abs() < 1e-6);
                roll(w, r.center(), -5);
                let s = w.state.as_ref().unwrap();
                ck.check("back: 7 mm at once", (s.s - 7.0).abs() < 1e-6);
                w.set_modifiers(false, true, false);
                roll(w, r.center(), 2);
                w.set_modifiers(false, false, false);
                let s = w.state.as_ref().unwrap();
                ck.check("Shift + wheel: 5 mm steps", (s.s - 17.0).abs() < 1e-6);
                roll(w, r.center(), -40);
                let s = w.state.as_ref().unwrap();
                ck.check("no accumulation at the start", s.s == 0.0);
                roll(w, r.center(), 20);
            },
            move |app, ck| {
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "forward immediately at the end, without accumulation",
                    (s.s - 20.0).abs() < 1e-6,
                );
                let p = eye(s);
                ck.check(
                    "the camera is on the tracheal axis",
                    off(&w1, &[phantom::TRACHEA], p) < 1.0 && in_air(s),
                );
                // The three slices go through the camera.
                let through = V::SOURCE.into_iter().all(|v| {
                    place_of(w, v)
                        .and_then(|r| s.plane(v, r))
                        .is_some_and(|pl| pl.depth(p).abs() <= 0.6 * s.slice_step(v))
                });
                ck.check(
                    "the three slices pass through the camera",
                    through && s.follow,
                );
            },
        );
        self.endo_step(
            "look around",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(r) = place_of(w, V::Inner) else {
                    return;
                };
                let c = r.center();
                let before = eye(w.state.as_ref().unwrap());
                drag(
                    w,
                    MouseButton::Left,
                    &[c, (c.0 + 40.0, c.1), (c.0 + 90.0, c.1 + 30.0)],
                );
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "dragging turned the view; the camera stayed in place",
                    s.yaw.abs() > 0.05 && s.pitch.abs() > 0.01 && eye(s).distance(before) < 1e-9,
                );
                roll(w, r.center(), 3);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "a free view is kept while advancing",
                    s.yaw.abs() > 0.05 && (s.s - 23.0).abs() < 1e-6,
                );
                // The middle button: back to the direction of the route.
                drag(w, MouseButton::Middle, &[c]);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "middle button: toward the route direction",
                    s.yaw == 0.0 && s.pitch == 0.0,
                );
                w.set_modifiers(true, false, false);
                roll(w, c, 2);
                w.set_modifiers(false, false, false);
                let s = w.state.as_ref().unwrap();
                ck.check("Ctrl + wheel: field of view", s.fov != 75.0);
                key(w, Key::Character("r".into()));
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "R: default angle, the route stays",
                    s.fov == 75.0 && s.path.is_some(),
                );
                // With Shift the drag scans along the route.
                w.set_modifiers(false, true, false);
                // Not where the last press was: two presses at one place are a double click.
                let c = (c.0 + 30.0, c.1 + 30.0);
                drag(
                    w,
                    MouseButton::Left,
                    &[c, (c.0, c.1 - 20.0), (c.0, c.1 - 40.0)],
                );
                w.set_modifiers(false, false, false);
                let s = w.state.as_ref().unwrap();
                ck.check("Shift + drag: along the path", (s.s - 35.0).abs() < 1e-6);
                key(w, Key::Character("b".into()));
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "Look Back: the direction turns, the position is the same",
                    s.back && s.pose().is_some_and(|p| p.forward.z > 0.9),
                );
                key(w, Key::Character("b".into()));
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check("the view came back", !s.back);
            },
        );
        // A click on the route in a source slice takes the camera there.
        self.endo_step(
            "go from the slice",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(r) = place_of(w, V::Coronal) else {
                    return;
                };
                let s = w.state.as_ref().unwrap();
                let (Some(plane), Some(path)) = (s.plane(V::Coronal, r), &s.path) else {
                    return;
                };
                let at = plane.screen(r, path.curve.at(15.0).p);
                ck.check(
                    "the route point is visible on the coronal slice",
                    r.contains(at),
                );
                click(w, at);
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.num("kesitten_git_mm", s.s);
                ck.check(
                    "click on the route in a slice: the camera is there",
                    (s.s - 15.0).abs() < 0.8,
                );
            },
        );
        // A click in the inner view goes to that place on the way, or says why it does not; two
        // clicks on a slice make it large and small again.
        let before = Rc::new(RefCell::new(0.0));
        let b = before.clone();
        self.endo_step(
            "click in the endoluminal view",
            move |app, _| {
                let Some(w) = win(app) else { return };
                let Some(r) = place_of(w, V::Inner) else {
                    return;
                };
                *b.borrow_mut() = w.state.as_ref().map_or(0.0, |s| s.s);
                let c = r.center();
                // Beside the middle: on the wall ahead, not down the open lumen.
                click(w, (c.0 + 0.12 * r.width(), c.1 + 0.10 * r.height()));
            },
            move |app, ck| {
                let s = state(app).unwrap();
                // The camera stays; the way now leads to the place that was pointed at.
                let ahead = s.length() - *before.borrow();
                ck.num("ic_tik_hedef_mm", ahead);
                ck.check(
                    "a click in the endoluminal view sets a target to advance to, or says why not",
                    ((ahead > 3.0 && s.trouble.is_none()) || !s.note.is_empty())
                        && in_air(s)
                        && (s.s - *before.borrow()).abs() < 0.5,
                );
                ck.check("click-to-go stays on the route", s.s <= s.limit() + 1e-9);
            },
        );
        self.endo_step(
            "double-click",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(r) = place_of(w, V::Coronal) else {
                    return;
                };
                let at = (r.x0 + 30.0, r.y1 - 40.0);
                click(w, at);
                click(w, at);
                send(w, WindowEvent::RedrawRequested);
                ck.check(
                    "double-click: the slice is enlarged",
                    w.places.views.len() == 1 && w.places.views[0].0 == V::Coronal,
                );
            },
            |app, ck| {
                shot(app, ck, "06b_buyuk_kesit");
                let Some(w) = win(app) else { return };
                std::thread::sleep(Duration::from_millis(600));
                let c = w.places.views[0].1.center();
                click(w, c);
                click(w, c);
                send(w, WindowEvent::RedrawRequested);
                ck.check("double-click again: four views", w.places.views.len() == 4);
            },
        );
        // The flight keeps a speed in millimeters; the pause keeps the place.
        let flown = Rc::new(RefCell::new((Instant::now(), 0.0, 0u32)));
        let f = flown.clone();
        self.push("the fly-through starts", move |app, ck| {
            let Some(w) = win(app) else { return true };
            key(w, Key::Named(NamedKey::Space));
            let s = w.state.as_ref().unwrap();
            ck.check("Space: fly-through", s.playing && s.speed == 5.0);
            *f.borrow_mut() = (Instant::now(), s.s, w.unfocused);
            true
        });
        let f = flown.clone();
        self.push("fly-through", move |app, ck| {
            ck.quiet = true;
            let (began, from, focus) = *f.borrow();
            let Some(w) = win(app) else { return true };
            if w.unfocused != focus {
                // Another program took the keyboard on this desk: the flight stopped as it
                // should, and the measurement starts again.
                let note = "focus lost on the desktop: the fly-through measurement was restarted";
                if !ck.notes.iter().any(|n| n == note) {
                    ck.notes.push(note.into());
                }
                if !w.state.as_ref().unwrap().playing {
                    key(w, Key::Named(NamedKey::Space));
                }
                *f.borrow_mut() = (Instant::now(), w.state.as_ref().unwrap().s, w.unfocused);
                return false;
            }
            if began.elapsed() < Duration::from_millis(1600) {
                return false;
            }
            let took = began.elapsed().as_secs_f64();
            let s = w.state.as_ref().unwrap();
            let went = s.s - from;
            ck.num("ucus_mm_sn", went / took);
            ck.check(
                "fly-through speed 5 mm/s (±20%)",
                (went / took - 5.0).abs() < 1.0 && s.playing,
            );
            key(w, Key::Named(NamedKey::Space));
            let s = w.state.as_ref().unwrap();
            ck.check(
                "Space: pauses, and the position is kept",
                !s.playing && s.s > from,
            );
            true
        });
        // A window nobody looks at does not fly on.
        self.endo_step(
            "focus loss",
            |app, ck| {
                let Some(w) = win(app) else { return };
                key(w, Key::Named(NamedKey::Space));
                let flying = w.state.as_ref().is_some_and(|s| s.playing);
                let at = w.state.as_ref().map_or(0.0, |s| s.s);
                send(w, WindowEvent::Focused(false));
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "the fly-through stops on focus loss and the position is kept",
                    flying && !s.playing && (s.s - at).abs() < 0.5,
                );
                send(w, WindowEvent::Focused(true));
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "the fly-through does not start by itself when focus returns",
                    !s.playing,
                );
            },
        );
        // To the carina: the flight ends at the fork and marks the ways.
        let w2 = airways.clone();
        self.endo_explore("karinaya", Vec3::ZERO, -1.0, |_, _, _| {});
        self.endo_step(
            "branch point",
            |_, _| {},
            move |app, ck| {
                shot(app, ck, "03_catal");
                let s = state(app).unwrap();
                let Tip::Fork(i) = s.tip else {
                    return ck.check("a branch point was found at the carina", false);
                };
                let f = &s.doc.forks[i];
                ck.check("two branches at the carina", f.ways.len() == 2);
                let p = eye(s);
                ck.num("catal_kamera_karina_mm", p.distance(phantom::CARINA));
                ck.check(
                    "the camera stopped in front of the carina",
                    p.z > phantom::CARINA.z && p.distance(phantom::CARINA) < 45.0 && in_air(s),
                );
                // Each way leads into one main bronchus; right is right in the picture.
                let pose = s.pose().unwrap();
                let side = |x: f64| f.ways.iter().position(|w| w.target.x * x > 0.0);
                let (right, left) = (side(-1.0), side(1.0));
                ck.check(
                    "one branch to the right and one to the left main bronchus",
                    right.is_some() && left.is_some(),
                );
                if let (Some(r), Some(l)) = (right, left) {
                    let x = |k: usize| pose.project(f.ways[k].target, 1.0, 1.0).map(|q| q.0);
                    ck.check(
                        "the patient's right is on the right of the image",
                        matches!((x(r), x(l)), (Some(a), Some(b)) if a > b),
                    );
                    ck.check(
                        "the branch entrances are inside the main bronchi",
                        off(&w2, &[phantom::RIGHT_MAIN], f.ways[r].target) < 3.0
                            && off(&w2, &[phantom::LEFT_MAIN], f.ways[l].target) < 3.0,
                    );
                }
            },
        );
        // A click on the mark of a way in the inner view enters it.
        let w3 = airways.clone();
        self.endo_step(
            "right branch",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(r) = place_of(w, V::Inner) else {
                    return;
                };
                let s = w.state.as_ref().unwrap();
                let Tip::Fork(i) = s.tip else { return };
                let Some(way) = s.doc.forks[i].ways.iter().find(|w| w.target.x < 0.0) else {
                    return;
                };
                let (pose, look) = (s.pose().unwrap(), s.look());
                let Some((x, y, _)) = pose.project(way.target, look.tan(), r.width() / r.height())
                else {
                    return ck.check("the branch marker is visible", false);
                };
                let c = r.center();
                click(w, (c.0 + x * r.width() / 2.0, c.1 + y * r.height() / 2.0));
            },
            move |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "click on the marker: the branch was selected",
                    s.doc.forks.first().is_some_and(|f| f.taken.is_some())
                        && s.doc.stops.last().is_some_and(|x| x.p.x < 0.0),
                );
                let _ = &w3;
            },
        );
        let w4 = airways.clone();
        let right_place = Rc::new(RefCell::new(Vec3::ZERO));
        let rp = right_place.clone();
        self.endo_explore(
            "advance in the right branch",
            Vec3::ZERO,
            -1.0,
            move |app, ck, seen| {
                shot(app, ck, "04_sag_dal");
                let s = state(app).unwrap();
                let p = eye(s);
                *rp.borrow_mut() = p;
                ck.num("sag_dal_merkez_mm", off(&w4, &[phantom::RIGHT_MAIN], p));
                ck.check(
                    "the camera is in the right main bronchus",
                    p.x < -2.0 && off(&w4, &[phantom::RIGHT_MAIN, phantom::RIGHT_STEM], p) < 2.5,
                );
                ck.check("no wall crossing in the right branch", seen[1] == 0);
                // The upper branch leaves to the side: it is offered beside the way that goes on.
                let Tip::Fork(i) = s.tip else {
                    return ck.check("a side branch was found in the right main bronchus", false);
                };
                let f = &s.doc.forks[i];
                let side = f
                    .ways
                    .iter()
                    .any(|x| off(&w4, &[phantom::RIGHT_UPPER], x.target) < 3.0);
                let on = f
                    .ways
                    .iter()
                    .any(|x| off(&w4, &[phantom::RIGHT_MAIN, phantom::RIGHT_STEM], x.target) < 3.0);
                ck.check(
                    "a side branch was found in the right main bronchus",
                    s.doc.forks.len() == 2 && f.ways.len() == 2 && side && on,
                );
            },
        );
        // Back to the last fork twice: the carina again, the way that was taken is marked.
        self.endo_step(
            "back to the last branch point",
            |app, ck| {
                // The fork the camera stands at was not chosen at: the last chosen one is the carina.
                press(app, ck, "Back to Last Branch Point");
            },
            |app, ck| {
                let s = state(app).unwrap();
                let Tip::Fork(i) = s.tip else {
                    return ck.check("returned to the carina", false);
                };
                let f = &s.doc.forks[i];
                ck.check(
                    "returned to the carina; the visited branch is marked",
                    i == 0 && f.seen.iter().filter(|x| **x).count() == 1 && f.taken.is_none(),
                );
                ck.check(
                    "the camera is in front of the branch point, with no jump",
                    eye(s).z > phantom::CARINA.z && (s.limit() - s.s).abs() < 0.5,
                );
            },
        );
        self.endo_step(
            "left branch",
            |app, _| {
                let Some(w) = win(app) else { return };
                let s = w.state.as_ref().unwrap();
                let Tip::Fork(i) = s.tip else { return };
                let Some(k) = s.doc.forks[i].ways.iter().position(|w| w.target.x > 0.0) else {
                    return;
                };
                key(w, Key::Character((k + 1).to_string().into()));
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "the other branch was selected with a key",
                    s.doc.stops.last().is_some_and(|x| x.p.x > 0.0),
                );
            },
        );
        let w5 = airways.clone();
        let rp = right_place.clone();
        self.endo_explore(
            "advance in the left branch",
            Vec3::ZERO,
            -1.0,
            move |app, ck, seen| {
                shot(app, ck, "05_sol_dal");
                let s = state(app).unwrap();
                let p = eye(s);
                ck.num("sol_dal_merkez_mm", off(&w5, &[phantom::LEFT_MAIN], p));
                ck.check(
                    "the camera is in the left main bronchus",
                    p.x > 2.0 && off(&w5, &[phantom::LEFT_MAIN], p) < 2.5,
                );
                ck.check(
                    "two branches, two different places",
                    p.distance(*rp.borrow()) > 20.0 && seen[1] == 0,
                );
            },
        );
        // Into the closed branch: the walk ends before the plug, never beyond it.
        let w6 = airways.clone();
        let plug = airways.line(phantom::LEFT_UPPER).at(20.0).0;
        self.endo_explore(
            "into the blocked branch",
            plug,
            0.0,
            move |app, ck, seen| {
                shot(app, ck, "08_tikali_dal");
                let s = state(app).unwrap();
                let p = eye(s);
                let along = w6.line(phantom::LEFT_UPPER).nearest(p);
                ck.num("tikac_oncesi_mm", 20.0 - along.0);
                ck.check(
                    "stopped in front of the plug in the closed branch",
                    s.tip == Tip::End && along.1 < 2.5 && along.0 < 20.0 - 4.6 + 1.0 && in_air(s),
                );
                ck.check("no wall crossing in the closed branch", seen[1] == 0);
                // Pushing on does not move the camera.
                let before = s.s;
                s.advance(30.0);
                ck.check(
                    "pushing forward does not get the camera through",
                    s.s == before,
                );
            },
        );
        // An aim: the route is proposed, shown and flown only after approval.
        let w7 = airways.clone();
        self.endo_step(
            "clear the route",
            |app, ck| {
                press(app, ck, "Clear Route");
                press(app, ck, "Set Target");
            },
            |app, ck| {
                let s = state(app).unwrap();
                // The way ahead of the start is looked for again at once.
                let only_start = s.doc.stops.first().is_some_and(|x| x.kind == Kind::Start)
                    && s.doc.stops.iter().skip(1).all(|x| x.kind == Kind::Auto);
                ck.check(
                    "Clear Route: the start stays and the camera is at the beginning",
                    only_start && s.doc.forks.is_empty() && s.s == 0.0,
                );
                ck.check("Set Target is active", s.tool == Tool::Target);
            },
        );
        self.endo_step(
            "hedef",
            move |app, ck| {
                let Some(w) = win(app) else { return };
                ck.check(
                    "target click on the coronal slice",
                    click_at(w, V::Coronal, aim),
                );
            },
            move |app, ck| {
                shot(app, ck, "06_oneri");
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                ck.num("rota_hesabi_ms", s.route_ms);
                ck.num("rota_uzunluk_mm", s.length());
                ck.check(
                    "an A–B route was suggested",
                    s.tip == Tip::Proposal && s.trouble.is_none() && s.path.is_some(),
                );
                ck.check(
                    "an unapproved route cannot be flown",
                    s.limit() < 1.0 && s.length() > 150.0,
                );
                let lines = [
                    phantom::TRACHEA,
                    phantom::RIGHT_MAIN,
                    phantom::RIGHT_STEM,
                    phantom::RIGHT_LOWER,
                ];
                let path = s.path.as_ref().unwrap();
                let sampler = s.sampler();
                let (mut far, mut out) = (0.0f64, 0usize);
                for p in path.curve.points() {
                    far = far.max(off(&w7, &lines, p));
                    out += usize::from(sampler.at(p) >= WALL);
                }
                ck.num("rota_merkez_maks_mm", far);
                ck.check("the route is in the middle of the airway", far < 2.5);
                ck.check("no point of the route is in the wall", out == 0);
            },
        );
        self.endo_step(
            "onay",
            |app, ck| {
                // Undo and redo bring the aim back as it was.
                let w = win(app).unwrap();
                w.set_modifiers(true, false, false);
                key(w, Key::Character("z".into()));
                let aims = |w: &EndoWindow| {
                    let s = w.state.as_ref().unwrap();
                    s.doc
                        .stops
                        .iter()
                        .filter(|x| x.kind == Kind::Target)
                        .count()
                };
                let gone = aims(w) == 0;
                key(w, Key::Character("y".into()));
                w.set_modifiers(false, false, false);
                let back = aims(w) == 1;
                ck.check("undo / redo removes and restores the target", gone && back);
            },
            |app, ck| {
                press(app, ck, "Approve Route");
                let s = state(app).unwrap();
                ck.check(
                    "the route can be flown after approval",
                    s.tip == Tip::Target && (s.limit() - s.length()).abs() < 1e-6,
                );
            },
        );
        // One press flies; the flight goes through the forks of the approved route.
        self.push("fly-through with one click", |app, ck| {
            press(app, ck, "Start Fly-through");
            let Some(w) = win(app) else { return true };
            let s = w.state.as_mut().unwrap();
            ck.check("Start Fly-through: flying", s.playing);
            // The quickest speed of the bar, to keep the test short.
            s.speed = 20.0;
            true
        });
        let w8 = airways.clone();
        let mut crossings = 0usize;
        let mut frames: Vec<f64> = Vec::new();
        let mut focus: Option<u32> = None;
        self.push("fly-through to the target", move |app, ck| {
            ck.quiet = true;
            let Some(w) = win(app) else { return true };
            let lost = w.unfocused;
            if focus.replace(lost).is_some_and(|n| n != lost) && !w.state.as_ref().unwrap().playing
            {
                // Another program took the keyboard: the flight waited, and goes on from there.
                let note = "focus lost on the desktop: the fly-through was resumed from where it \
                            was";
                if !ck.notes.iter().any(|n| n == note) {
                    ck.notes.push(note.into());
                }
                key(w, Key::Named(NamedKey::Space));
                return false;
            }
            let s = w.state.as_ref().unwrap();
            crossings += usize::from(!in_air(s));
            frames.push(w.timing.iter().sum());
            if s.playing {
                return false;
            }
            let p = eye(s);
            ck.check(
                "the fly-through stopped at the target by itself and did not wrap to the start",
                (s.s - s.length()).abs() < 0.5 && s.tip == Tip::Target,
            );
            ck.check("no wall crossing during the fly-through", crossings == 0);
            if (s.s - s.length()).abs() >= 0.5 {
                ck.notes.push(format!(
                    "the fly-through stopped at {:.1}/{:.1} mm: {:?}, note {:?}",
                    s.s,
                    s.length(),
                    s.tip,
                    s.note
                ));
            }
            ck.num("ucus_kare_p95_ms", percentile(&mut frames, 0.95));
            ck.check(
                "the target is beyond the narrowing, in the lower right branch",
                off(&w8, &[phantom::RIGHT_LOWER], p) < 2.0,
            );
            true
        });
        // The narrowing: the camera at the narrowest place of the route.
        self.endo_step(
            "daralma",
            |app, _| {
                let Some(s) = state(app) else { return };
                let Some(path) = &s.path else { return };
                let n = (path.length() / 0.5) as usize;
                let narrow = (0..=n)
                    .map(|k| k as f64 * 0.5)
                    .min_by(|a, b| path.radius(*a).total_cmp(&path.radius(*b)))
                    .unwrap_or(0.0);
                s.go(narrow - 6.0);
            },
            |app, ck| {
                shot(app, ck, "07_daralma");
                let s = state(app).unwrap();
                let least = s
                    .path
                    .as_ref()
                    .map_or(0.0, |p| p.radius((s.s + 6.0).min(p.length())));
                ck.num("daralma_yaricap_mm", least);
                ck.check(
                    "the radius at the narrowing is close to the formula (1.7 mm)",
                    (least - 1.7).abs() < 0.7,
                );
            },
        );
        // A helping point in the approved route, and its removal with the right button.
        self.endo_step(
            "intermediate point",
            |app, ck| {
                press(app, ck, "Add Waypoint");
                let Some(w) = win(app) else { return };
                let p = phantom::CARINA + Vec3::new(0.3, 0.4, 30.0);
                ck.check("waypoint click", click_at(w, V::Axial, p));
            },
            |app, ck| {
                let s = state(app).unwrap();
                let guides = s.doc.stops.iter().filter(|x| x.kind == Kind::Guide).count();
                ck.check(
                    "the intermediate point entered the route and the route was found again",
                    guides == 1 && s.doc.stops.len() == 3 && s.trouble.is_none(),
                );
            },
        );
        // The helping point is moved with the pointer and taken away with the right button.
        let was = Rc::new(RefCell::new(Vec3::ZERO));
        let before = was.clone();
        self.endo_step(
            "move the waypoint",
            move |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(stop) = w
                    .state
                    .as_ref()
                    .and_then(|s| s.doc.stops.iter().find(|x| x.kind == Kind::Guide).copied())
                else {
                    return ck.check("there is a waypoint to move", false);
                };
                *before.borrow_mut() = stop.p;
                w.show_at(stop.p);
                send(w, WindowEvent::RedrawRequested);
                let Some(r) = place_of(w, V::Coronal) else {
                    return;
                };
                let Some(plane) = w.state.as_ref().and_then(|s| s.plane(V::Coronal, r)) else {
                    return;
                };
                let a = plane.screen(r, stop.p);
                // Ten millimeters up the trachea.
                let b = plane.screen(r, stop.p + Vec3::Z * 10.0);
                drag(
                    w,
                    MouseButton::Left,
                    &[a, ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), b],
                );
            },
            move |app, ck| {
                let s = state(app).unwrap();
                let now = s
                    .doc
                    .stops
                    .iter()
                    .find(|x| x.kind == Kind::Guide)
                    .map(|x| x.p);
                let moved = now.map_or(0.0, |p| p.z - was.borrow().z);
                ck.num("ara_nokta_tasima_mm", moved);
                ck.check(
                    "the waypoint was moved by dragging, and the route was found again",
                    (moved - 10.0).abs() < 2.5 && s.trouble.is_none() && s.path.is_some(),
                );
            },
        );
        self.endo_step(
            "delete the waypoint",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(stop) = w
                    .state
                    .as_ref()
                    .and_then(|s| s.doc.stops.iter().find(|x| x.kind == Kind::Guide).copied())
                else {
                    return ck.check("there is an intermediate point to delete", false);
                };
                w.show_at(stop.p);
                send(w, WindowEvent::RedrawRequested);
                let Some(r) = place_of(w, V::Coronal) else {
                    return;
                };
                let Some(plane) = w.state.as_ref().and_then(|s| s.plane(V::Coronal, r)) else {
                    return;
                };
                drag(w, MouseButton::Right, &[plane.screen(r, stop.p)]);
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "a right-click deletes the waypoint; the target stays",
                    s.doc.stops.iter().all(|x| x.kind != Kind::Guide)
                        && s.doc.stops.last().is_some_and(|x| x.kind == Kind::Target)
                        && s.path.is_some(),
                );
            },
        );
        // An aim behind the plug: no way, the place is shown, and no helping point opens it.
        let beyond = {
            let t = airways.line(phantom::LEFT_UPPER);
            t.at(t.length() - 4.0).0
        };
        self.endo_step(
            "closed target",
            move |app, ck| {
                press(app, ck, "Set Target");
                let Some(w) = win(app) else { return };
                ck.check(
                    "target click in the closed branch",
                    click_at(w, V::Axial, beyond),
                );
            },
            move |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "no path beyond the plug",
                    matches!(s.trouble, Some(super::work::Trouble::Apart(..)))
                        && s.tip == Tip::Blocked,
                );
                let at = s.trouble.as_ref().and_then(super::work::Trouble::place);
                ck.check(
                    "the place where the path breaks is next to the plug",
                    at.is_some_and(|p| p.distance(plug) < 9.0),
                );
                press(app, ck, "Show Problem");
                shot(app, ck, "09_yol_dogrulanamadi");
                let s = state(app).unwrap();
                ck.check(
                    "Show Problem: the slices are at that place",
                    at.is_some_and(|p| s.focus.distance(p) < 1.5) && !s.follow,
                );
            },
        );
        self.endo_step(
            "waypoint into the closed branch",
            move |app, ck| {
                press(app, ck, "Add Waypoint");
                let Some(w) = win(app) else { return };
                let before = plug - (beyond - plug).try_normalize().unwrap_or(Vec3::X) * 9.0;
                ck.check(
                    "waypoint in front of the plug",
                    click_at(w, V::Axial, before),
                );
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "a waypoint does not bridge an impassable gap",
                    s.trouble.is_some() && s.tip == Tip::Blocked,
                );
                // Back to the route that stood.
                let w = win(app).unwrap();
                w.set_modifiers(true, false, false);
                key(w, Key::Character("z".into()));
                key(w, Key::Character("z".into()));
                w.set_modifiers(false, false, false);
            },
        );
        self.endo_step(
            "hassasiyet",
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "undo: the previous route came back",
                    s.doc.stops.last().is_some_and(|x| x.kind == Kind::Target),
                );
                press(app, ck, "High");
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "the path was searched again when the wall sensitivity changed",
                    s.sense == lean_volume::endo::Sense::High
                        && (s.path.is_some() || s.trouble.is_some()),
                );
                press(app, ck, "Reset Sensitivity");
            },
        );
        self.endo_pictures();
        // A small window: the slices move behind tabs, the inner view keeps the room.
        self.endo_step(
            "narrow window",
            |app, _| {
                if let Some(w) = win(app) {
                    let _ = w
                        .window
                        .request_inner_size(winit::dpi::LogicalSize::new(700.0, 480.0));
                }
            },
            |app, ck| {
                let w = win(app).unwrap();
                ck.check(
                    "a single view and tabs in a narrow window",
                    w.narrow && w.places.views.len() == 1 && w.places.views[0].0 == V::Inner,
                );
                press(app, ck, "Coronal");
                let w = win(app).unwrap();
                send(w, WindowEvent::RedrawRequested);
                ck.check(
                    "tab: coronal slice",
                    w.places.views.first().is_some_and(|v| v.0 == V::Coronal),
                );
                shot(app, ck, "10_dar_pencere_kesit");
                press(app, ck, "Endoluminal View");
                shot(app, ck, "11_dar_pencere");
                if let Some(w) = win(app) {
                    let _ = w
                        .window
                        .request_inner_size(winit::dpi::LogicalSize::new(1366.0, 768.0));
                }
            },
        );
        self.endo_step(
            "1366",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "12_1366x768");
                let w = win(app).unwrap();
                ck.check("1366×768: four views", w.places.views.len() == 4);
                // Esc: the flight first, then the window; a held key never closes.
                key(w, Key::Named(NamedKey::Space));
                w.escape(false);
                let paused = w.state.as_ref().is_some_and(|s| !s.playing) && !w.close_requested;
                ck.check("Esc first pauses the fly-through", paused);
                w.escape(true);
                ck.check("a held Esc does not close", !w.close_requested);
            },
        );
        // The volume is on the graphics card once, also with Cinematic Render open beside.
        let mut stage = 0;
        self.push("sharing", move |app, ck| {
            match stage {
                0 => {
                    let card =
                        win(app).is_some_and(|w| w.inner.as_ref().is_some_and(|i| i.on_card()));
                    if !card {
                        // The preview on the processor has nothing on the card to share.
                        ck.check(
                            "no upload to the graphics card for the preview",
                            crate::slab::volume3d::uploads() == 0,
                        );
                        return true;
                    }
                    ck.check(
                        "the volume was uploaded to the graphics card once",
                        crate::slab::volume3d::uploads() == 1,
                    );
                    ck.num("paylasim_once_bayt", app.reserved() as f64);
                    app.act(Act::Cinematic);
                    stage = 1;
                }
                1 => {
                    app.redraw();
                    let Some(c) = app.cinematic.window.as_deref_mut() else {
                        return false;
                    };
                    c.redraw();
                    if !c.settled() {
                        return false;
                    }
                    ck.check(
                        "Cinematic Render used the same texture (no new upload)",
                        crate::slab::volume3d::uploads() == 1,
                    );
                    ck.check(
                        "both windows are drawn together",
                        win(app).is_some_and(|w| w.inner.as_ref().is_some_and(|i| i.has_picture())),
                    );
                    ck.num("paylasim_bayt", app.reserved() as f64);
                    let before = ck
                        .numbers
                        .iter()
                        .find(|n| n.0 == "paylasim_once_bayt")
                        .map_or(0.0, |n| n.1);
                    ck.check(
                        "Cinematic Render used the same volume (no second copy)",
                        app.reserved() as f64 - before < (8u64 << 20) as f64,
                    );
                    app.cinematic.close();
                    stage = 2;
                }
                _ => {
                    if app.cinematic.window.is_some() {
                        return false;
                    }
                    let Some(w) = win(app) else { return true };
                    w.redraw();
                    if !w.settled() {
                        return false;
                    }
                    ck.check(
                        "the endoluminal view stayed drawn after Cinematic closed",
                        w.inner
                            .as_ref()
                            .is_some_and(|i| i.on_card() && i.has_picture()),
                    );
                    return true;
                }
            }
            false
        });
        // Nothing is drawn when nothing happens.
        let mut since: Option<(Instant, u64, u32)> = None;
        self.push("idle", move |app, ck| {
            ck.quiet = true;
            let Some(w) = win(app) else { return true };
            if !w.settled() {
                return false;
            }
            match since {
                // The desk gave or took the keyboard: that draws once, and is no loop.
                Some((_, _, focus)) if focus != w.unfocused => since = None,
                None => since = Some((Instant::now(), w.presents, w.unfocused)),
                Some((t, n, _)) if t.elapsed() > Duration::from_secs(1) => {
                    ck.num("bosta_1sn_sunum", (w.presents - n) as f64);
                    ck.check("no paint loop while idle", w.presents - n <= 2);
                    return true;
                }
                _ => {}
            }
            false
        });
        self.endo_other_series();
        // Closing gives back what the window took.
        let mut closed: Option<Instant> = None;
        self.push("kapat", move |app, ck| {
            if let Some(at) = closed {
                let now = app.reserved();
                // The provider keeps the finished volume; only what the window adds counts.
                if app.endo.window.is_some() || at.elapsed() < Duration::from_millis(600) {
                    return false;
                }
                ck.num("kapanis_rezervasyon_bayt", now as f64);
                ck.num("acilis_rezervasyon_bayt", *base.borrow() as f64);
                // What stays is the volume the provider keeps for the next window.
                let volume = (DEMO.0[0] * DEMO.0[1] * DEMO.0[2] * 2) as u64;
                ck.check(
                    "the memory reserved by the window was returned on close",
                    now <= *base.borrow() + volume + (1 << 20),
                );
                ck.check("the window closed", app.endo.window.is_none());
                return true;
            }
            if let Some(w) = win(app) {
                w.close_requested = true;
                w.redraw();
            }
            closed = Some(Instant::now());
            false
        });
    }

    fn endo_pictures(&mut self) {
        for (view, wide, size, name) in [
            (V::Inner, false, Size::Screen, "ekran"),
            (V::Inner, false, Size::Edge(1024), "1024"),
            (V::Inner, false, Size::Edge(2048), "2048"),
            (V::Inner, false, Size::Edge(4096), "4096"),
            (V::Inner, true, Size::Edge(2048), "birlesik"),
        ] {
            let (mut stage, mut done) = (0, 0);
            let mut want = 0u32;
            self.push("PNG", move |app, ck| {
                let Some(dir) = ck.shots.clone() else {
                    return true;
                };
                let finished = app.export_done;
                let Some(w) = win(app) else { return true };
                match stage {
                    0 => {
                        if !w.settled() {
                            w.redraw();
                            return false;
                        }
                        done = finished;
                        if let Some(s) = &mut w.state {
                            s.active = view;
                            s.touch();
                        }
                        w.act(panel::Act::Save);
                        stage = 1;
                    }
                    1 => {
                        let Some(f) = w.save.form.as_mut() else {
                            w.redraw();
                            return false;
                        };
                        ck.check(format!("PNG {name}: identity off"), !f.identity);
                        let _ = std::fs::create_dir_all(&dir);
                        f.folder = Some(dir.display().to_string());
                        f.name = format!("png_{name}");
                        f.size = size;
                        f.wide = wide;
                        want = match size {
                            Size::Edge(e) => e,
                            Size::Screen => {
                                let k = w.scale();
                                place_of(w, V::Inner).map_or(0, |r| {
                                    ((r.width() * k).round().max((r.height() * k).round())) as u32
                                })
                            }
                        };
                        w.save.accept();
                        ck.check(format!("PNG {name}: accepted"), w.save.pending.is_some());
                        w.redraw();
                        stage = 2;
                    }
                    2 => {
                        if finished == done {
                            return false;
                        }
                        let bytes = std::fs::read(dir.join(format!("png_{name}.png")));
                        let edge = bytes.ok().filter(|b| b.len() > 24).map(|b| {
                            let n =
                                |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                            n(16).max(n(20))
                        });
                        ck.check(
                            format!("PNG {name}: long edge {want} pixels"),
                            edge.is_some_and(|e| e.abs_diff(want) <= 1),
                        );
                        stage = 3;
                    }
                    _ => return w.settled(),
                }
                false
            });
        }
    }

    /// MR without Hounsfield values: the window says why it cannot work, and prepares nothing.
    fn endo_other_series(&mut self) {
        self.endo_series(MR);
        self.endo_step(
            "series suggestion",
            |app, _| app.act(Act::Endo),
            |app, ck| {
                let w = win(app).unwrap();
                ck.check(
                    "an open window stays on its own series and a switch is suggested",
                    w.offered.is_some() && w.state.is_some(),
                );
                let builds = app.mpr.provider_stats().builds_started;
                press(app, ck, "Switch Series");
                ck.num("hacim_istegi_once", builds as f64);
            },
        );
        self.push("MR", |app, ck| {
            let Some(w) = win(app) else { return false };
            if w.offered.is_some() || w.state.is_some() {
                w.redraw();
                return false;
            }
            let why = match &w.phase {
                Phase::Failed(e) => e.clone(),
                _ => String::new(),
            };
            ck.check(
                "MR: a short reason, no black success",
                why.contains("calibrated CT"),
            );
            shot(app, ck, "13_uygun_degil");
            let before = ck
                .numbers
                .iter()
                .find(|n| n.0 == "hacim_istegi_once")
                .map_or(-1.0, |n| n.1);
            ck.check(
                "no volume was requested for an unsuitable series",
                app.mpr.provider_stats().builds_started as f64 == before,
            );
            true
        });
    }

    /// Times in a chest of the given size.
    #[allow(clippy::too_many_lines)]
    fn endo_bench(&mut self, grid: [usize; 3], spacing: [f64; 3]) {
        let [start, aim] = phantom::thorax_places();
        let base = Rc::new(RefCell::new(0u64));
        let b = base.clone();
        self.endo_step(
            "open",
            move |app, _| {
                *b.borrow_mut() = app.reserved();
                app.act(Act::Endo);
            },
            move |app, ck| {
                let w = win(app).unwrap();
                let after = w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * MS);
                ck.num("hacim_acilis_ms", after);
                ck.num("voksel_x", grid[0] as f64);
                ck.num("voksel_z", grid[2] as f64);
                ck.num("aralik_xy_mm", spacing[0]);
                ck.num("aralik_z_mm", spacing[2]);
                let k = w.scale();
                if let Some(r) = place_of(w, V::Inner) {
                    ck.num("ic_gorunum_px_x", (r.width() * k).round());
                    ck.num("ic_gorunum_px_y", (r.height() * k).round());
                }
            },
        );
        let b = base.clone();
        let asked = Rc::new(RefCell::new(Instant::now()));
        let at = asked.clone();
        let mut began = false;
        self.push("start", move |app, ck| {
            ck.quiet = true;
            let Some(w) = win(app) else { return true };
            if !began {
                // The card has to be ready: the first picture is timed from the click.
                if w.inner.as_ref().is_none_or(|i| i.loading()) {
                    w.redraw();
                    return false;
                }
                began = true;
                *at.borrow_mut() = Instant::now();
                w.state
                    .as_mut()
                    .unwrap()
                    .ask(start, super::work::Purpose::Start);
                w.redraw();
                return false;
            }
            // The first picture: the start is known and its picture is drawn.
            let Some(s) = w.state.as_ref() else {
                return true;
            };
            if s.pose().is_none() {
                w.redraw();
                return false;
            }
            send(w, WindowEvent::RedrawRequested);
            let _ = w.finish();
            ck.num(
                "ilk_goruntu_ms",
                asked.borrow().elapsed().as_secs_f64() * MS,
            );
            true
        });
        let asked = Rc::new(RefCell::new(Instant::now()));
        let at = asked.clone();
        self.endo_step(
            "rota",
            move |app, _| {
                let Some(w) = win(app) else { return };
                if !w.settled() {
                    // The first steps of the exploration end before the aim is asked for.
                    for _ in 0..400 {
                        std::thread::sleep(Duration::from_millis(10));
                        w.poll();
                        send(w, WindowEvent::RedrawRequested);
                        if w.settled() {
                            break;
                        }
                    }
                }
                *at.borrow_mut() = Instant::now();
                w.state
                    .as_mut()
                    .unwrap()
                    .ask(aim, super::work::Purpose::Target);
            },
            move |app, ck| {
                ck.num(
                    "rota_ekranda_ms",
                    asked.borrow().elapsed().as_secs_f64() * MS,
                );
                let reserved = app.reserved();
                let peak = app.peak_reserved;
                let w = win(app).unwrap();
                let s = w.state.as_mut().unwrap();
                ck.num("rota_hesabi_ms", s.route_ms);
                ck.num("rota_uzunluk_mm", s.length());
                ck.check(
                    "the route was found",
                    s.path.is_some() && s.trouble.is_none(),
                );
                s.approve();
                ck.num("ek_rezervasyon_bayt", reserved as f64 - *b.borrow() as f64);
                ck.num("tepe_rezervasyon_bayt", peak as f64);
                ck.num(
                    "pencere_gpu_bayt",
                    w.inner.as_ref().map_or(0, |i| i.own_bytes()) as f64,
                );
                ck.num(
                    "hacim_gpu_yukleme_sayisi",
                    crate::slab::volume3d::uploads() as f64,
                );
                ck.check(
                    "rendering on the graphics card",
                    w.inner.as_ref().is_some_and(|i| i.on_card()),
                );
                ck.check(
                    "full resolution (not a preview)",
                    w.inner_preview().is_none(),
                );
            },
        );
        // Steps of the wheel along the whole route: from the event to the finished frame.
        let mut times: Vec<f64> = Vec::new();
        let mut parts: Vec<[f64; 3]> = Vec::new();
        self.push("gezinme", move |app, ck| {
            ck.quiet = true;
            let Some(w) = win(app) else { return true };
            let Some(r) = place_of(w, V::Inner) else {
                return true;
            };
            hover(w, r.center());
            for _ in 0..40 {
                let before = w.state.as_ref().map_or(0.0, |s| s.s);
                let t = Instant::now();
                send(
                    w,
                    WindowEvent::MouseWheel {
                        device_id: DeviceId::dummy(),
                        delta: MouseScrollDelta::LineDelta(0.0, -1.0),
                        phase: TouchPhase::Moved,
                    },
                );
                send(w, WindowEvent::RedrawRequested);
                let _ = w.finish();
                let s = w.state.as_ref().unwrap();
                if s.s > before {
                    times.push(t.elapsed().as_secs_f64() * MS);
                    parts.push(w.timing);
                }
                if s.limit() - s.s < 0.5 {
                    let n = times.len().max(1) as f64;
                    ck.num("gezinme_adim", times.len() as f64);
                    ck.num("gezinme_ort_ms", times.iter().sum::<f64>() / n);
                    ck.num("gezinme_p50_ms", percentile(&mut times, 0.5));
                    ck.num("gezinme_p95_ms", percentile(&mut times, 0.95));
                    ck.num("gezinme_maks_ms", percentile(&mut times, 1.0));
                    for (i, name) in ["arayuz", "goruntu", "sunum"].into_iter().enumerate() {
                        let mut v: Vec<f64> = parts.iter().map(|p| p[i]).collect();
                        ck.num(&format!("gezinme_{name}_p95_ms"), percentile(&mut v, 0.95));
                    }
                    ck.num(
                        "ic_gorunum_cizim_sayisi",
                        w.inner.as_ref().map_or(0, |i| i.draws) as f64,
                    );
                    ck.num(
                        "hacim_gpu_yukleme_sayisi_son",
                        crate::slab::volume3d::uploads() as f64,
                    );
                    return true;
                }
            }
            false
        });
        // The last frame is the one of the last place.
        self.endo_step(
            "last frame",
            |_, _| {},
            |app, ck| {
                let lit = shot(app, ck, "20_son_kare");
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "the last frame is the frame of the last position",
                    (s.s - s.length()).abs() < 0.5 && w.settled() && lit > 8.0,
                );
                ck.check("the camera is in air", in_air(s));
            },
        );
        let mut closed: Option<Instant> = None;
        self.push("kapat", move |app, ck| {
            if let Some(at) = closed {
                if app.endo.window.is_some() || at.elapsed() < Duration::from_millis(800) {
                    return false;
                }
                ck.num(
                    "kapanista_kalan_bayt",
                    app.reserved() as f64 - *base.borrow() as f64,
                );
                return true;
            }
            if let Some(w) = win(app) {
                w.close_requested = true;
                w.redraw();
            }
            closed = Some(Instant::now());
            false
        });
    }
}
