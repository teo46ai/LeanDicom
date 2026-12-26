//! `--vessel-show`, `--vessel-smoke` and `--vessel-bench`: the Vessel Analysis window in the REAL
//! application on synthetic vessels whose way and size are known by formula. Input goes to the
//! handlers real events use (not OS messages); the formulas are only used to judge the result.

use std::cell::RefCell;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use lean_geometry::Vec3;
use lean_mpr::view::Rect;
use lean_volume::Volume;
use lean_volume::vessel::phantom::{Scene, Shape, Tube};
use lean_volume::vessel::{Sampler, measure};
use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::keyboard::{Key, NamedKey};

use super::state::{Page, Standing, State, Tool};
use super::views::V;
use super::{VesselWindow, panel};
use crate::app::{Act, App, SheetAct};
use crate::demo::DemoDir;
use crate::demo::support::Synth;
use crate::fixture::{self, SeriesSpec};
use crate::saving::Size;
use crate::slab::check::{Report, SlabCheck, main_ready, mr};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Run {
    Show,
    Smoke,
    Bench,
}

const MS: f64 = 1000.0;
/// Series of the fixture, in the order of the list.
const NORMAL: usize = 0;
const NARROW: usize = 1;
const FORK: usize = 2;
const LOOP: usize = 3;
const CALC: usize = 4;
const MR: usize = 5;
const NAMES: [&str; 5] = [
    "1 Normal vessel",
    "2 Tortuous narrowing vessel",
    "3 Branching vessel",
    "4 Adjacent bend",
    "5 Calcified vessel and side branch",
];
/// Where the second vessel is narrowest and how long that is, mm along it.
const NECK: (f64, f64) = (52.0, 5.0);

fn tube(from: [f64; 3], t: Vec3, len: f64) -> Tube {
    Tube::new(Vec3::new(from[0], from[1], from[2]), t, len, Vec3::Y, 350.0)
}

/// Square slices of 0.6 mm voxels, 0.8 mm apart.
fn scene(which: usize) -> Scene {
    let bone = |x: f64, y: f64| Shape::Bone {
        from: Vec3::new(x, y, 0.0),
        t: Vec3::Z,
        r: 9.0,
        shell: 2.0,
        hard: 1100.0,
        soft: 300.0,
    };
    let shapes = match which {
        NORMAL => vec![
            bone(28.0, 22.0),
            Shape::Tube(
                tube([-22.0, -4.0, -42.0], Vec3::new(0.15, 0.0, 1.0), 14.0)
                    .arc(34.0, 1.2)
                    .line(22.0)
                    .round(3.5),
            ),
        ],
        NARROW => {
            let r = |s: f64| {
                let r = 4.0 * (1.0 - 0.5 * (-((s - NECK.0) / NECK.1).powi(4)).exp());
                [r, r]
            };
            vec![
                bone(-26.0, 24.0),
                Shape::Tube(
                    tube([-10.0, 0.0, -46.0], Vec3::Z, 14.0)
                        .arc(18.0, 1.2)
                        .arc(18.0, -1.9)
                        .line(34.0)
                        .radii(r),
                ),
            ]
        }
        FORK => vec![
            Shape::Tube(tube([0.0, 0.0, -46.0], Vec3::Z, 92.0).round(4.0)),
            Shape::Tube(
                tube([0.0; 3], Vec3::new(0.7, 0.0, 0.7), 10.0)
                    .arc(30.0, 0.5)
                    .line(20.0)
                    .round(2.5),
            ),
        ],
        // Two calcifications in the wall and a side branch whose opening has no outline.
        CALC => vec![
            Shape::Tube(tube([0.0, 0.0, -46.0], Vec3::Z, 92.0).round(3.0)),
            Shape::Tube(tube([0.0, 0.0, 24.0], Vec3::X, 16.0).round(2.2)),
            Shape::Ball {
                centre: Vec3::new(2.6, 0.0, -10.0),
                r: 1.8,
                value: 1100.0,
            },
            Shape::Ball {
                centre: Vec3::new(-1.5, 2.2, 6.0),
                r: 1.4,
                value: 900.0,
            },
        ],
        _ => vec![
            Shape::Tube(
                tube([-3.4, 0.0, -34.0], Vec3::Z, 52.0)
                    .arc(3.4, PI)
                    .line(52.0)
                    .round(3.0),
            ),
            Shape::Tube(tube([-3.4, 0.0, -14.0], Vec3::X, 6.8).round(1.6)),
        ],
    };
    let slices = if which == LOOP { 110 } else { 124 };
    Scene {
        size: [160, 160, slices],
        spacing: [0.6, 0.6, 0.8],
        background: 45.0,
        noise: 18.0,
        shapes,
    }
}

static VOXELS: [OnceLock<Vec<i16>>; 5] = [const { OnceLock::new() }; 5];

fn pixels<const N: usize>(s: &mut Synth, side: usize, k: usize) {
    let slice =
        &VOXELS[N].get().expect("rendered before the files")[k * side * side..][..side * side];
    s.cs(0x0028, 0x1054, "HU")
        .lo(0x0008, 0x103E, NAMES[N])
        .pixel_ow(
            slice
                .iter()
                .flat_map(|v| ((i32::from(*v) + 1024).clamp(0, 4095) as u16).to_le_bytes())
                .collect(),
        );
}

fn write(dir: &mut DemoDir, scene: &Scene, spec: SeriesSpec) -> std::io::Result<()> {
    let c = scene.world([0.0; 3]);
    SeriesSpec {
        spacing: (scene.spacing[1], scene.spacing[0]),
        place: Some(([c.x, c.y, c.z], [0.0, 0.0, scene.spacing[2]])),
        ..spec
    }
    .write(dir, "", 1)
    .map(|_| ())
}

/// The five vessels as axial CT series and a small MR series.
pub fn vessels() -> std::io::Result<DemoDir> {
    const SHAPES: [fn(&mut Synth, usize, usize); 5] = [
        pixels::<0>,
        pixels::<1>,
        pixels::<2>,
        pixels::<3>,
        pixels::<4>,
    ];
    let mut dir = DemoDir::empty("lean-viewer-vessel")?;
    for (i, shape) in SHAPES.into_iter().enumerate() {
        let sc = scene(i);
        VOXELS[i].get_or_init(|| sc.render());
        let spec = SeriesSpec::axial(1, i as u32 + 1, sc.size[2], sc.size[0]);
        write(
            &mut dir,
            &sc,
            SeriesSpec {
                shape: Some(shape),
                ..spec
            },
        )?;
    }
    SeriesSpec {
        shape: Some(mr),
        ..SeriesSpec::axial(1, 6, 24, 64)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

/// The vessel to follow: for the third series the side branch is the second tube.
fn vessel(which: usize) -> Scene {
    scene(which)
}

/// A place a user would click: a third of the radius off the middle.
fn beside(t: &Tube, s: f64) -> Vec3 {
    let (p, d) = t.at(s);
    let side = d
        .cross(Vec3::new(0.3, 0.5, 0.8))
        .try_normalize()
        .unwrap_or(Vec3::X);
    let [a, b] = t.half(s);
    p + side * (a.min(b) / 3.0)
}

fn ends(which: usize) -> [Vec3; 2] {
    let sc = vessel(which);
    let t = sc.tube(0);
    if which == FORK {
        let b = sc.tube(1);
        return [beside(t, 6.0), beside(b, b.length() - 6.0)];
    }
    [beside(t, 5.0), beside(t, t.length() - 5.0)]
}

/// The two points of the demonstration: those of the scene whose vessel this volume shows.
fn demo_points(v: &Volume) -> Vec<Vec3> {
    let s = Sampler::new(v);
    (0..5)
        .find(|i| {
            let sc = scene(*i);
            s.size() == sc.size
                && sc.shapes.iter().all(|x| match x {
                    Shape::Tube(t) => {
                        (1..20).all(|k| s.at(t.at(t.length() * f64::from(k) / 20.0).0) > 250.0)
                    }
                    _ => true,
                })
        })
        .map(|i| ends(i).to_vec())
        .unwrap_or_default()
}

fn win(app: &mut App) -> Option<&mut VesselWindow> {
    app.vessel.window.as_deref_mut()
}
fn state(app: &mut App) -> Option<&mut State> {
    win(app)?.state.as_deref_mut()
}

/// The window belongs to this series of the fixture.
fn shows(app: &App, which: usize) -> bool {
    let key = app
        .study
        .as_ref()
        .and_then(|s| s.stacks().get(which)?.volume.clone());
    key.is_some() && key.as_ref() == app.vessel.window.as_ref().map(|w| &w.series)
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

fn shot(app: &mut App, ck: &mut Report, name: &str) {
    let Some(dir) = ck.shots.clone() else { return };
    let Some(w) = win(app) else { return };
    let ok = w.capture().is_ok_and(|(width, height, rgba)| {
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join(format!("{name}.png")),
            crate::smoke::png(width, height, &rgba),
        )
        .is_ok()
    });
    ck.check(format!("image written {name}"), ok);
}

// --- a user at the window ---

fn send(w: &mut VesselWindow, event: WindowEvent) {
    w.on_event(event, &mut crate::slab::DoubleClick::default());
}
fn hover(w: &mut VesselWindow, at: (f64, f64)) {
    let k = w.scale();
    let event = WindowEvent::CursorMoved {
        device_id: DeviceId::dummy(),
        position: PhysicalPosition::new(at.0 * k, at.1 * k),
    };
    send(w, event);
}
fn button(w: &mut VesselWindow, button: MouseButton, state: ElementState) {
    send(
        w,
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button,
        },
    );
}
fn drag(w: &mut VesselWindow, b: MouseButton, points: &[(f64, f64)]) {
    hover(w, points[0]);
    send(w, WindowEvent::RedrawRequested);
    button(w, b, ElementState::Pressed);
    for p in points {
        hover(w, *p);
    }
    button(w, b, ElementState::Released);
    send(w, WindowEvent::RedrawRequested);
}
fn click(w: &mut VesselWindow, at: (f64, f64)) {
    drag(w, MouseButton::Left, &[at]);
}
fn roll(w: &mut VesselWindow, at: (f64, f64), notches: i64) {
    hover(w, at);
    for _ in 0..notches.abs() {
        send(
            w,
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                // Towards the user is negative; that is the next slice.
                delta: MouseScrollDelta::LineDelta(0.0, -notches.signum() as f32),
                phase: TouchPhase::Moved,
            },
        );
    }
    send(w, WindowEvent::RedrawRequested);
}

/// Presses a button of the panel by its name with the pointer.
fn press(app: &mut App, ck: &mut Report, name: &str) {
    let Some(w) = win(app) else { return };
    send(w, WindowEvent::RedrawRequested);
    let place = w
        .ctx
        .data(|d| d.get_temp::<egui::Pos2>(panel::place_id(name)));
    let Some(mut at) = place else {
        return ck.check(format!("no button: {name}"), false);
    };
    // Below the fold of the panel: the wheel over the panel brings it up, as for a user.
    let height = f64::from(w.window.inner_size().height) / w.scale();
    for _ in 0..10 {
        if f64::from(at.y) < height - 76.0 {
            break;
        }
        hover(w, (f64::from(at.x), 320.0));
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
    // The panel glides after a wheel step or when a row appears. A user clicks where the button
    // has come to rest; the place of the frame before would be another row.
    let mut still = 0;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(10));
        send(w, WindowEvent::RedrawRequested);
        let now = w
            .ctx
            .data(|d| d.get_temp::<egui::Pos2>(panel::place_id(name)))
            .unwrap_or(at);
        still = if now == at { still + 1 } else { 0 };
        at = now;
        if still == 3 {
            break;
        }
    }
    hover(w, (f64::from(at.x), f64::from(at.y)));
    send(w, WindowEvent::RedrawRequested);
    button(w, MouseButton::Left, ElementState::Pressed);
    send(w, WindowEvent::RedrawRequested);
    button(w, MouseButton::Left, ElementState::Released);
    send(w, WindowEvent::RedrawRequested);
}

fn place_of(w: &VesselWindow, v: V) -> Option<Rect> {
    w.places.views.iter().find(|x| x.0 == v).map(|x| x.1)
}

/// Scrolls the source view to the slice of `p` and clicks there, as a user would.
fn click_at(w: &mut VesselWindow, v: V, p: Vec3) -> bool {
    let Some(r) = place_of(w, v) else {
        return false;
    };
    for _ in 0..3 {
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
    let Some(plane) = w.state.as_ref().and_then(|s| s.plane(v, r)) else {
        return false;
    };
    click(w, plane.screen(r, p));
    true
}

fn named(w: &mut VesselWindow, key: NamedKey) {
    w.key(&Key::Named(key));
    w.redraw();
}

/// Largest distance of the found line from the tubes, and its length.
fn judge(s: &State, tubes: &[&Tube]) -> (f64, f64) {
    let Some(t) = s.track() else {
        return (f64::MAX, 0.0);
    };
    let far = t
        .line
        .curve
        .points()
        .map(|p| {
            tubes
                .iter()
                .map(|t| t.nearest(p).1)
                .fold(f64::MAX, f64::min)
        })
        .fold(0.0, f64::max);
    (far, t.line.curve.length())
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    let at = ((v.len() as f64 - 1.0) * p).round() as usize;
    v.get(at).copied().unwrap_or(-1.0)
}

impl SlabCheck {
    pub fn vessel(run: Run, size: (usize, usize), shots: Option<PathBuf>) -> Self {
        let mut check = Self::empty(run == Run::Show);
        check.report.shots = shots;
        let began = Instant::now();
        let fix = if run == Run::Bench {
            long(size.0, size.1)
        } else {
            vessels()
        };
        let fix = fix.map_err(|e| eprintln!("vessel fixture: {e}")).ok();
        check
            .report
            .num("fikstur_ms", began.elapsed().as_secs_f64() * MS);
        check.open_chest(fix);
        match run {
            Run::Show => check.push("open", |app, _| {
                app.vessel.demo = Some(demo_points);
                app.act(Act::Vessel);
                true
            }),
            Run::Smoke => check.vessel_smoke(),
            Run::Bench => check.vessel_bench(size),
        }
        check
    }

    /// Acts once, waits until nothing is computed and the newest state is on screen, then checks.
    fn vess(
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
                return false;
            }
            if !win(app).is_some_and(|w| w.settled()) {
                return false;
            }
            verify(app, ck);
            true
        });
    }

    fn vessel_series(&mut self, which: usize) {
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

    /// Two real clicks in two different planes, then the suggestion.
    fn two_points(&mut self, which: usize, verify: impl FnMut(&mut App, &mut Report) + 'static) {
        let [a, b] = ends(which);
        self.vess(
            "A ve B",
            move |app, ck| {
                let Some(w) = win(app) else { return };
                ck.check("A in the axial plane", click_at(w, V::Axial, a));
                let one = w.state.as_ref().is_some_and(|s| {
                    s.path().guides.len() == 1 && s.path().guides[0].p.distance(a) < 4.0
                });
                ck.check("the first click is point A", one);
                ck.check("B in the coronal plane", click_at(w, V::Coronal, b));
                let two = w.state.as_ref().is_some_and(|s| {
                    s.path().guides.len() == 2 && s.path().guides[1].p.distance(b) < 4.0
                });
                ck.check("the second click is point B", two);
            },
            verify,
        );
    }

    #[allow(clippy::too_many_lines)]
    fn vessel_smoke(&mut self) {
        self.vessel_series(NARROW);
        self.push("2D built no volume", |app, ck| {
            ck.check(
                "2D built no volume",
                app.mpr.provider_stats().builds_started == 0,
            );
            app.set_slice(30);
            true
        });
        self.push("kesit", |app, _| {
            app.redraw();
            main_ready(app)
        });
        self.push("toolbar", |app, ck| {
            main_shot(app, ck, "00_arac_cubugu");
            true
        });
        self.vess(
            "open",
            |app, _| app.act(Act::Vessel),
            |app, ck| {
                // The list of the main window begins at the head.
                let sc = scene(NARROW);
                let z = sc.world([0.0, 0.0, sc.size[2] as f64 - 31.0]).z;
                let Some(w) = win(app) else { return };
                let after = w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * MS);
                ck.num("hacim_ms", after);
                let s = w.state.as_ref().unwrap();
                ck.check("verified HU CT", s.auto);
                ck.check(
                    "opened at the selected slice",
                    (s.cursor.z - z).abs() < 0.01,
                );
                ck.check(
                    "three source planes and the overview",
                    w.places.views.len() == 4 && s.overview.is_some(),
                );
                ck.check("guide step 1", panel::step_text(s).0 == 1);
                shot(app, ck, "01_acilis");
            },
        );
        // A click beside the vessel makes no point and says why.
        self.vess(
            "click on empty space",
            |app, _| {
                if let Some(w) = win(app) {
                    click_at(w, V::Axial, Vec3::new(20.0, -30.0, -20.0));
                }
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "no point where there is no vessel, and the reason is written",
                    s.path().guides.is_empty() && s.note.contains("no bright vessel"),
                );
            },
        );
        self.two_points(NARROW, |app, ck| {
            let sc = vessel(NARROW);
            let t = sc.tube(0);
            shot(app, ck, "02_oneri");
            let s = state(app).unwrap();
            let (far, length) = judge(s, &[t]);
            ck.num("oneri_yol_ms", s.path_ms);
            ck.num("oneri_merkez_maks_mm", far);
            ck.num("oneri_uzunluk_mm", length);
            ck.check("the path is in the middle of the vessel", far < 1.2);
            let truth = t.length() - 10.0;
            ck.check(
                "length within 1.5%",
                (length - truth).abs() < 0.015 * truth + 0.6,
            );
            ck.check("at first only a suggestion", !s.path().approved);
            ck.check(
                "no measurement on an unconfirmed path",
                s.lumen(40).result.is_err() && s.lumen(40).contour.is_none(),
            );
            ck.check("guide step 2: check the path", panel::step_text(s).0 == 2);
        });
        self.vess(
            "onay",
            |app, ck| press(app, ck, "Confirm Path"),
            |app, ck| {
                shot(app, ck, "03_kesit");
                let s = state(app).unwrap();
                ck.check(
                    "after confirmation the comparison page, step 3",
                    s.path().approved && s.page == Page::Measure && panel::step_text(s).0 == 3,
                );
                ck.num("kesitler_ms", s.sections_ms);
                let (sc, track) = (vessel(NARROW), s.track().unwrap().clone());
                let t = sc.tube(0);
                let (mut worst, mut missing) = (0.0f64, 0);
                for i in 0..track.stations() {
                    let f = track.line.curve.at(track.line.curve.station_s(i));
                    match &s.lumen(i).result {
                        Ok(m) => {
                            let want = 2.0 * t.half(t.nearest(f.p).0)[0];
                            worst = worst.max((m.equivalent - want).abs());
                        }
                        Err(_) => missing += 1,
                    }
                }
                ck.num("cap_maks_hata_mm", worst);
                ck.num("olculemeyen", f64::from(missing));
                ck.check("diameter within 0.8 mm in all cross-sections", worst < 0.8);
                ck.check(
                    "at most 5% not measurable",
                    missing * 20 <= track.stations() as i32,
                );
            },
        );
        self.linked();
        self.fast_nav();
        self.compare_sections();
        self.contours();
        self.vessel_pictures();
        self.sizes_and_themes();
        self.vess(
            "Esc order",
            |app, ck| {
                let w = win(app).unwrap();
                w.act(panel::Act::Tool(Tool::Freehand));
                named(w, NamedKey::Escape);
                let s = w.state.as_mut().unwrap();
                ck.check(
                    "Esc first releases the tool",
                    s.tool == Tool::Look && !w.close_requested,
                );
                w.state.as_mut().unwrap().plan.big = Some(V::Section);
                named(w, NamedKey::Escape);
                let big = w.state.as_ref().unwrap().plan.big;
                ck.check(
                    "then the enlarged view",
                    big.is_none() && !w.close_requested,
                );
            },
            |_, _| {},
        );
        self.wrong_branch();
        self.calcium();
        self.fork_and_paths();
        self.changes_and_cycles();
        self.demonstration();
        self.other_sources();
    }

    /// The button of `--vessel-show`: two points, the real search.
    fn demonstration(&mut self) {
        for which in [NORMAL, NARROW, FORK, LOOP] {
            self.vessel_series(which);
            self.vess(
                "demonstration",
                |app, _| {
                    app.vessel.close();
                    app.vessel.demo = Some(demo_points);
                    app.act(Act::Vessel);
                },
                |_, _| {},
            );
            self.vess(
                "sample points",
                |app, ck| {
                    // An earlier path of this series comes back on the page of its sections.
                    press(app, ck, "Path");
                    press(app, ck, "Place Sample Points");
                },
                move |app, ck| {
                    let s = state(app).unwrap();
                    let ok = s.path().guides.len() == 2
                        && !s.path().approved
                        && s.length() > if which == LOOP { 30.0 } else { 60.0 };
                    ck.check(
                        format!("demonstration {}: path suggestion", NAMES[which]),
                        ok,
                    );
                    // Kept for the later check that a series gets its own paths back.
                    state(app).unwrap().approve();
                    app.vessel.close();
                    app.vessel.demo = None;
                },
            );
        }
    }

    /// Wheel, graph, straightened picture and overview all lead to the same place.
    fn linked(&mut self) {
        self.vess(
            "linked views",
            |app, ck| {
                let w = win(app).unwrap();
                let section = place_of(w, V::Section).unwrap();
                w.state.as_mut().unwrap().go(0);
                roll(w, section.center(), 5);
                let s = w.state.as_ref().unwrap();
                ck.check("wheel: 5 steps, 5 mm", (s.s() - 5.0).abs() < 1e-9);
                roll(w, section.center(), -20);
                ck.check("stops at end A", w.state.as_ref().unwrap().station == 0);
                roll(w, section.center(), 1);
                ck.check(
                    "a single step on the way back",
                    (w.state.as_ref().unwrap().s() - 1.0).abs() < 1e-9,
                );
                let graph = w.places.graph.unwrap();
                let s = w.state.as_ref().unwrap();
                let x = s.along.x(graph, s.length(), 30.0);
                click(w, (x, graph.center().1));
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "a click on the graph goes to 30 mm",
                    (s.s() - 30.0).abs() <= 0.5,
                );
                ck.check(
                    "the source plane is at the same point",
                    s.plane(s.plan.source, section)
                        .is_some_and(|p| p.centre.distance(s.frame().unwrap().p) < 1e-9),
                );
                let f = s.frame().unwrap();
                let p = s.plane(V::Section, section).unwrap();
                ck.check(
                    "the cross-section is perpendicular to the vessel and centered",
                    p.normal().dot(f.t).abs() > 0.999_999 && p.centre.distance(f.p) < 1e-9,
                );
                let cpr = place_of(w, V::CprA).unwrap();
                let s = w.state.as_ref().unwrap();
                let to = [31.0, 40.0, NECK.0 - 5.0]
                    .map(|at| (s.along.x(cpr, s.length(), at), cpr.center().1));
                drag(w, MouseButton::Left, &to);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "dragging on the CPR moves the cross-section",
                    (s.s() - (NECK.0 - 5.0)).abs() <= 0.5,
                );
            },
            |app, ck| {
                shot(app, ck, "04_daralma");
                let s = state(app).unwrap();
                let l = s.lumen(s.station);
                let d = l.result.map_or(0.0, |m| m.equivalent);
                ck.num("daralmada_cap_mm", d);
                ck.check("diameter 4 mm at the narrow place", (d - 4.0).abs() < 0.5);
                ck.check("state Suggested", l.standing == Standing::Suggested);
            },
        );
    }

    /// Every layout in a small window and in each theme; a double click enlarges and brings back.
    fn sizes_and_themes(&mut self) {
        self.vess(
            "double-click",
            |app, ck| {
                let w = win(app).unwrap();
                let at = place_of(w, V::Section).unwrap().center();
                let guides = w.state.as_ref().unwrap().path().guides.len();
                let mut double = crate::slab::DoubleClick::default();
                for state in [
                    ElementState::Pressed,
                    ElementState::Released,
                    ElementState::Pressed,
                    ElementState::Released,
                ] {
                    hover(w, at);
                    let event = WindowEvent::MouseInput {
                        device_id: DeviceId::dummy(),
                        state,
                        button: MouseButton::Left,
                    };
                    w.on_event(event, &mut double);
                }
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "a double-click enlarges the cross-section and places no point",
                    s.plan.big == Some(V::Section) && s.path().guides.len() == guides,
                );
            },
            |app, ck| {
                shot(app, ck, "13_buyutulmus_kesit");
                let w = win(app).unwrap();
                let s = w.state.as_mut().unwrap();
                s.plan.big = None;
                s.plan.dual = true;
                s.plan.neighbours = true;
                s.touch();
                w.redraw();
            },
        );
        self.vess(
            "two CPRs",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "14_iki_cpr_komsular");
                let w = win(app).unwrap();
                ck.check(
                    "two perpendicular CPRs and neighboring cross-sections",
                    [V::CprA, V::CprB, V::Before, V::After]
                        .iter()
                        .all(|v| place_of(w, *v).is_some()),
                );
                let s = w.state.as_mut().unwrap();
                s.plan.dual = false;
                s.plan.neighbours = false;
                s.touch();
                let _ = w
                    .window
                    .request_inner_size(winit::dpi::LogicalSize::new(640.0, 420.0));
                w.redraw();
            },
        );
        self.vess(
            "narrow window",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "15_dar_pencere");
                let w = win(app).unwrap();
                let least = w.places.views.iter().map(|v| v.1.width().min(v.1.height()));
                ck.num(
                    "dar_pencerede_en_kucuk_gorunum",
                    least.fold(f64::MAX, f64::min),
                );
                w.act(panel::Act::Panel);
            },
        );
        self.vess(
            "narrow, without panel",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "16_dar_panelsiz");
                let w = win(app).unwrap();
                w.act(panel::Act::Panel);
                let _ = w
                    .window
                    .request_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0));
            },
        );
        let first = crate::theme::current().name;
        for name in ["original", "professional", "compact"] {
            self.vess(
                "tema",
                move |app, _| {
                    crate::theme::select(name);
                    app.vessel.restyle();
                },
                move |app, ck| shot(app, ck, &format!("17_tema_{name}")),
            );
        }
        self.vess(
            "theme restored",
            move |app, _| {
                crate::theme::select(first);
                app.vessel.restyle();
            },
            |_, _| {},
        );
    }

    /// Shift with the wheel and Shift with a drag, as events to the handlers of the window.
    #[allow(clippy::too_many_lines)]
    fn fast_nav(&mut self) {
        self.vess(
            "fast navigation",
            |app, ck| {
                let at_s = |w: &VesselWindow| w.state.as_ref().unwrap().s();
                let w = win(app).unwrap();
                let section = place_of(w, V::Section).unwrap().center();
                let cpr = place_of(w, V::CprA).unwrap();
                w.state.as_mut().unwrap().go(0);
                roll(w, section, 4);
                let slow = at_s(w);
                w.state.as_mut().unwrap().go(0);
                w.set_modifiers(false, true, false);
                roll(w, section, 4);
                let fast = at_s(w);
                ck.num("tekerlek_4_olay_mm", slow);
                ck.num("shift_tekerlek_4_olay_mm", fast);
                ck.check(
                    "the same 4 events: wheel 4 mm, Shift + wheel 20 mm",
                    slow == 4.0 && fast == 20.0,
                );
                ck.check(
                    "step and speed are shown briefly",
                    w.flash
                        .as_ref()
                        .is_some_and(|f| f.1.contains("×5") && f.1.contains("5.0 mm")),
                );
                roll(w, section, -1);
                ck.check(
                    "Shift + wheel: a direction change takes effect at the first event",
                    at_s(w) == 15.0,
                );
                w.set_modifiers(false, false, false);
                roll(w, section, 1);
                ck.check("normal step once Shift is released", at_s(w) == 16.0);

                // A scan on the straightened picture.
                let (x, y) = cpr.center();
                let length = w.state.as_ref().unwrap().length();
                w.state.as_mut().unwrap().go_s(30.0);
                let before = {
                    let s = w.state.as_ref().unwrap();
                    (s.path().guides.len(), s.path().edits.len(), s.path().marks)
                };
                hover(w, (x, y));
                send(w, WindowEvent::RedrawRequested);
                w.set_modifiers(false, true, false);
                button(w, MouseButton::Left, ElementState::Pressed);
                ck.check(
                    "Shift + press: no jump, the gesture is taken as scrubbing",
                    at_s(w) == 30.0 && matches!(w.drag, Some(super::state::Drag::Scan { .. })),
                );
                hover(w, (x + 20.0, y));
                let near = at_s(w) - 30.0;
                hover(w, (x + 250.0, y));
                let far = at_s(w) - 30.0;
                ck.num("tarama_20px_mm", near);
                ck.num("tarama_250px_mm", far);
                ck.check(
                    "a short drag is fine, a long drag is fast",
                    (0.5..=2.0).contains(&near) && far > 12.0 * near,
                );
                hover(w, (x + 240.0, y));
                ck.check(
                    "a direction change while scrubbing is immediate",
                    at_s(w) - 30.0 < far,
                );
                hover(w, (x + 3000.0, y));
                ck.check("stops at end B", (at_s(w) - length).abs() < 0.26);
                hover(w, (x + 3200.0, y));
                hover(w, (x + 3196.0, y));
                ck.check(
                    "after 200 px of overshoot, turning back takes effect at once",
                    at_s(w) < length - 0.4,
                );
                // Shift goes first; the gesture stays a scan and ends as one.
                w.set_modifiers(false, false, false);
                hover(w, (x + 3100.0, y));
                let moved = at_s(w);
                ck.check(
                    "Shift is released first: still scrubbing",
                    moved < length - 5.0 && matches!(w.drag, Some(super::state::Drag::Scan { .. })),
                );
                button(w, MouseButton::Left, ElementState::Released);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "scrubbing leaves no point, contour or marker",
                    w.drag.is_none()
                        && before == (s.path().guides.len(), s.path().edits.len(), s.path().marks)
                        && s.tool == Tool::Look,
                );
                // Esc and a lost focus end it; Esc goes back to where it began.
                w.state.as_mut().unwrap().go_s(30.0);
                hover(w, (x, y));
                w.set_modifiers(false, true, false);
                button(w, MouseButton::Left, ElementState::Pressed);
                hover(w, (x + 150.0, y));
                named(w, NamedKey::Escape);
                ck.check(
                    "Esc drops the scrub and returns to where it began; the window stays open",
                    w.drag.is_none() && at_s(w) == 30.0 && !w.close_requested,
                );
                button(w, MouseButton::Left, ElementState::Released);
                button(w, MouseButton::Left, ElementState::Pressed);
                hover(w, (x + 60.0, y));
                send(w, WindowEvent::Focused(false));
                ck.check("focus loss: no stuck gesture", w.drag.is_none());
                button(w, MouseButton::Left, ElementState::Released);
                send(w, WindowEvent::Focused(true));

                // With the drawing tool armed: Shift scans down the section and draws nothing.
                w.act(panel::Act::Tool(Tool::Freehand));
                w.state.as_mut().unwrap().go_s(20.0);
                let station = w.state.as_ref().unwrap().station;
                let r = place_of(w, V::Section).unwrap();
                let (f, plane) = {
                    let s = w.state.as_ref().unwrap();
                    (s.frame().unwrap(), s.plane(V::Section, r).unwrap())
                };
                let at = |q: [f64; 2]| plane.screen(r, f.point(q));
                let c = at([0.0, 0.0]);
                w.set_modifiers(false, true, false);
                drag(
                    w,
                    MouseButton::Left,
                    &[c, (c.0, c.1 + 30.0), (c.0, c.1 + 80.0)],
                );
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "with the drawing tool selected, Shift + drag scrubs and draws no contour",
                    s.station != station && s.path().edits.is_empty() && s.tool == Tool::Freehand,
                );
                // Shift pressed in the middle of a stroke does not turn it into a scan.
                w.set_modifiers(false, false, false);
                w.state.as_mut().unwrap().go(station);
                let round: Vec<_> = (0..=60)
                    .map(|i| at(measure::ellipse([0.0; 2], 5.0, 5.0, 0.0, 60)[i % 60]))
                    .collect();
                hover(w, round[0]);
                send(w, WindowEvent::RedrawRequested);
                button(w, MouseButton::Left, ElementState::Pressed);
                for (i, p) in round.iter().enumerate() {
                    if i == 20 {
                        w.set_modifiers(false, true, false);
                    }
                    hover(w, *p);
                }
                button(w, MouseButton::Left, ElementState::Released);
                w.set_modifiers(false, false, false);
                let s = w.state.as_mut().unwrap();
                let d = s.lumen(station).result.map_or(0.0, |m| m.equivalent);
                ck.check(
                    "Shift pressed while drawing does not disturb the drawing",
                    s.station == station && (d - 10.0).abs() < 0.2,
                );
                s.back_to_suggestion();
                s.tool = Tool::Look;

                // A hundred fast events at half a millimeter and twice: 70 on, 30 back.
                press(app, ck, "0.5");
                press(app, ck, "2×");
                let w = win(app).unwrap();
                let s = w.state.as_mut().unwrap();
                ck.check(
                    "speed selection: 2×, step 0.5 mm",
                    s.fast == 2 && s.step == 0.5,
                );
                s.go(0);
                w.set_modifiers(false, true, false);
                roll(w, section, 70);
                roll(w, section, -30);
                hover(w, (x, y));
                w.redraw();
            },
            |app, ck| {
                shot(app, ck, "18_hizli_gezinme");
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                ck.num("yuz_hizli_olay_sonu_mm", s.s());
                ck.check(
                    "after 100 fast events the cross-section is right and the frame on screen is \
                     the latest state",
                    s.s() == 40.0 && w.presented == Some(s.version),
                );
                w.set_modifiers(false, false, false);
                press(app, ck, "1");
                press(app, ck, "5×");
                let s = state(app).unwrap();
                ck.check("default speed 5×", s.fast == 5 && s.step == 1.0);
            },
        );
    }

    /// Reference, live preview, the narrowest candidate and the fixed result; then everything
    /// that has to end it. Four presses from the approved path to the two percentages (12G:
    /// seven).
    #[allow(clippy::too_many_lines)]
    fn compare_sections(&mut self) {
        self.vess(
            "comparison",
            |app, ck| {
                let w = win(app).unwrap();
                let graph = w.places.graph.unwrap();
                let x = {
                    let s = w.state.as_ref().unwrap();
                    s.along.x(graph, s.length(), 15.0)
                };
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "without a reference there is no ratio and no preview",
                    s.comparison().is_err() && s.preview().is_err(),
                );
                // 1: to a sound place on the graph. 2: one press approves and makes it the reference.
                click(w, (x, graph.center().1));
                press(app, ck, "Confirm Contour and Set as Reference");
                let s = state(app).unwrap();
                let r = s.station;
                ck.check(
                    "one action: the contour is confirmed and the cross-section is the reference",
                    s.path().reference == Some(r)
                        && s.lumen(r).standing == Standing::Approved
                        && (s.s() - 15.0).abs() <= 0.5,
                );
                ck.check(
                    "no preview on the reference cross-section",
                    s.preview().is_err(),
                );
                // Moving fast: a preview that says its outline is not approved, and approves nothing.
                let w = win(app).unwrap();
                let section = place_of(w, V::Section).unwrap().center();
                w.set_modifiers(false, true, false);
                roll(w, section, 4);
                w.set_modifiers(false, false, false);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "preview while navigating: the contour is unconfirmed, no fixed result",
                    s.preview().is_ok_and(|p| p.1)
                        && s.comparison().is_err()
                        && s.path().seen.is_none()
                        && s.lumen(s.station).standing == Standing::Suggested
                        && s.path().edits.len() == 1,
                );
                // 3: the candidate. 4: one press approves it and fixes the comparison.
                press(app, ck, "Find Narrowest Candidate");
                let s = state(app).unwrap();
                let found = s.candidate().cloned();
                ck.num("aday_mm", s.s());
                ck.check(
                    "the narrowest candidate is at the narrowing, there is no missing range, and \
                     the cross-section went there",
                    found
                        .as_ref()
                        .is_some_and(|c| c.station == s.station && c.missing == 0)
                        && (s.s() - (NECK.0 - 5.0)).abs() <= 2.0,
                );
                ck.check("a candidate is not a confirmation", s.comparison().is_err());
                press(app, ck, "Confirm Contour and Compare");
                ck.num("karsilastirma_tik_sayisi", 4.0);
                ck.num("karsilastirma_tik_sayisi_12g", 7.0);
            },
            |app, ck| {
                shot(app, ck, "05_oran_karti");
                let s = state(app).unwrap();
                let Ok(fixed) = s.comparison() else {
                    return ck.check("there is a comparison", false);
                };
                let (d, a) = (fixed.diameter, fixed.area);
                ck.num("cap_azalma_yuzde", d);
                ck.num("alan_azalma_yuzde", a);
                ck.check("diameter reduction 50% (±6)", (d - 50.0).abs() < 6.0);
                ck.check("area reduction 75% (±6)", (a - 75.0).abs() < 6.0);
                let [line, _] = fixed.lines();
                ck.check(
                    "text: criterion name, narrowing, two measurements, with decimals",
                    line.starts_with("Equivalent diameter narrowing")
                        && line.contains(" → ")
                        && line.contains('.'),
                );
                let (r, seen) = (s.path().reference.unwrap(), s.path().seen.unwrap());
                // Moving does not change what is fixed; watching live shows another section beside it.
                s.go_s(30.0);
                ck.check(
                    "navigation does not change the fixed result",
                    s.comparison() == Ok(fixed),
                );
                ck.check(
                    "live tracking is off while fixed",
                    !s.live && s.pair() == Some([r, seen]),
                );
                press(app, ck, "Track Live");
                let s = state(app).unwrap();
                ck.check(
                    "live tracking: the preview is on another cross-section, the fixed result is \
                     the same",
                    s.live
                        && s.preview().is_ok_and(|p| p.0 != fixed)
                        && s.comparison() == Ok(fixed)
                        && s.pair() == Some([r, s.station]),
                );
                press(app, ck, "Track Live");
                press(app, ck, "Go to Reference");
                ck.check("Go to Reference", state(app).unwrap().station == r);
                press(app, ck, "Go to Target");
                ck.check("Go to Target", state(app).unwrap().station == seen);
                // The two sections side by side at one physical scale.
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                let both = [V::Before, V::After]
                    .map(|v| place_of(w, v).and_then(|r| s.plane(v, r).map(|p| (p.mm, p.centre))));
                let c = &s.track().unwrap().line.curve;
                ck.check(
                    "two cross-sections side by side at the same physical scale",
                    matches!(both, [Some(a), Some(b)] if (a.0 - b.0).abs() < 1e-12
                        && a.1.distance(c.at(c.station_s(r)).p) < 1e-9
                        && b.1.distance(c.at(c.station_s(seen)).p) < 1e-9),
                );
                // The other diameter, named, for both sections.
                press(app, ck, "Min. Feret");
                let s = state(app).unwrap();
                let feret = s.comparison();
                ck.check(
                    "the criterion changes: under the name Min. Feret, the area is the same",
                    feret.is_ok_and(|x| {
                        x.lines()[0].starts_with("Min. Feret")
                            && x.area == a
                            && x.diameters != fixed.diameters
                    }),
                );
                press(app, ck, "Equivalent diameter");
                ck.check(
                    "criterion restored",
                    state(app).unwrap().comparison() == Ok(fixed),
                );
                // A changed outline ends the fixed result at once; undo brings it back.
                let w = win(app).unwrap();
                let rect = place_of(w, V::Section).unwrap();
                let pull = |w: &mut VesselWindow| {
                    let s = w.state.as_ref().unwrap();
                    let (f, plane) = (s.frame().unwrap(), s.plane(V::Section, rect).unwrap());
                    let edge = s.lumen(s.station).contour.unwrap()[0];
                    let at = |q: [f64; 2]| plane.screen(rect, f.point(q));
                    drag(
                        w,
                        MouseButton::Left,
                        &[at(edge), at([edge[0] * 1.4, edge[1] * 1.4])],
                    );
                };
                pull(w);
                let s = w.state.as_mut().unwrap();
                ck.check(
                    "when the target contour changes, the fixed ratio is invalid",
                    s.comparison()
                        .is_err_and(|e| e.contains("The target is invalid")),
                );
                s.undo();
                ck.check(
                    "undo: the fixed ratio returns unchanged",
                    s.comparison() == Ok(fixed),
                );
                s.go(r);
                pull(w);
                let s = w.state.as_mut().unwrap();
                ck.check(
                    "when the reference contour changes, ratio and preview are invalid",
                    s.comparison()
                        .is_err_and(|e| e.contains("The reference is invalid"))
                        && {
                            s.go(seen);
                            s.preview().is_err()
                        },
                );
                s.undo();
                // A guess must never get into a percentage: here it is forced into the document.
                let guess = |s: &mut State, n: usize| {
                    let contour = s.lumen(n).contour.unwrap();
                    s.edit(|d| {
                        d.path_mut().edits.insert(
                            n,
                            super::doc::Edit {
                                contour,
                                by_hand: false,
                                approved: true,
                                estimated: true,
                            },
                        );
                    });
                };
                guess(s, seen);
                s.go(seen);
                ck.check(
                    "an estimated contour cannot enter the percentage (target)",
                    s.comparison().is_err() && s.preview().is_err() && s.trusted(seen).is_err(),
                );
                let t = s.track().unwrap().clone();
                s.narrowest();
                ck.check(
                    "an estimated cross-section cannot be the narrowest candidate; it counts as \
                     missing",
                    s.sample(&t, seen).is_err()
                        && s.candidate()
                            .is_some_and(|c| c.station != seen && c.missing == 1),
                );
                s.undo();
                guess(s, r);
                ck.check(
                    "an estimated contour cannot enter the percentage (reference)",
                    s.comparison().is_err() && {
                        s.go(seen);
                        s.preview().is_err()
                    },
                );
                s.undo();
                ck.check(
                    "undo: the ratio is the same again",
                    s.comparison() == Ok(fixed),
                );
                // Another path has nothing of this one.
                let w = win(app).unwrap();
                w.act(panel::Act::NewPath);
                let s = w.state.as_mut().unwrap();
                ck.check(
                    "no old ratio on a new path",
                    s.comparison().is_err() && s.preview().is_err(),
                );
                s.undo();
                s.go_page(Page::Measure);
                s.go(seen);
                ck.check(
                    "the ratio is back when returning to the path",
                    s.comparison() == Ok(fixed),
                );
                let before = s.lumen(s.station).result.unwrap();
                let w = win(app).unwrap();
                let r = place_of(w, V::Section).unwrap();
                w.set_modifiers(true, false, false);
                roll(w, (r.x0 + 40.0, r.y0 + 60.0), -4);
                w.set_modifiers(false, false, false);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "zoom does not change the measurement",
                    s.section.zoom != 1.0 && s.lumen(s.station).result == Ok(before),
                );
                w.act(panel::Act::Fit);
            },
        );
    }

    /// Pulling, drawing and an ellipse, with undo and the way back to the suggestion.
    #[allow(clippy::too_many_lines)]
    fn contours(&mut self) {
        self.vess(
            "kontur",
            |app, _| {
                let s = state(app).unwrap();
                s.go_s(20.0);
            },
            |app, ck| {
                shot(app, ck, "06_kontur_once");
                let w = win(app).unwrap();
                let r = place_of(w, V::Section).unwrap();
                let s = w.state.as_ref().unwrap();
                let station = s.station;
                let old = s.lumen(station);
                let (f, plane) = (s.frame().unwrap(), s.plane(V::Section, r).unwrap());
                let at = |q: [f64; 2]| plane.screen(r, f.point(q));
                let edge = old.contour.as_ref().unwrap()[0];
                let out = [edge[0] * 1.5, edge[1] * 1.5];
                drag(w, MouseButton::Left, &[at(edge), at(out)]);
                let s = w.state.as_ref().unwrap();
                let new = s.lumen(station);
                let area = |l: &super::state::Lumen| l.result.map_or(0.0, |m| m.area);
                ck.check(
                    "a dragged contour is Manually corrected",
                    new.standing == Standing::Edited,
                );
                ck.check("the area grew", area(&new) > area(&old) * 1.05);
                ck.check(
                    "the neighboring cross-section did not change",
                    s.lumen(station + 1).standing == Standing::Suggested,
                );
                shot(app, ck, "07_kontur_sonra");
                press(app, ck, "Undo");
                let s = state(app).unwrap();
                let back = s.lumen(station);
                ck.check(
                    "undo gives exactly the suggestion",
                    back.contour == old.contour && back.standing == Standing::Suggested,
                );
                s.redo();
                ck.check("yinele", s.lumen(station).contour == new.contour);
                press(app, ck, "Back to Suggestion");
                let s = state(app).unwrap();
                ck.check("back to the suggestion", s.lumen(station).contour == old.contour);
                // An ellipse from corner to corner, then a drawn outline and a diameter.
                press(app, ck, "Ellipse");
                let w = win(app).unwrap();
                drag(
                    w,
                    MouseButton::Left,
                    &[at([-3.0, -2.0]), at([0.0, 0.0]), at([3.0, 2.0])],
                );
                let l = w.state.as_ref().unwrap().lumen(station);
                let a = area(&l);
                ck.num("elips_alan", a);
                ck.check("ellipse 6×4 mm: area π·3·2", (a - PI * 6.0).abs() < 0.5);
                let m = l.result.unwrap();
                ck.check(
                    "ellipse Feret 4 and 6 mm",
                    (m.feret_min - 4.0).abs() < 0.1 && (m.feret_max - 6.0).abs() < 0.1,
                );
                press(app, ck, "Draw Freehand");
                let w = win(app).unwrap();
                let round: Vec<_> = (0..=60)
                    .map(|i| at(measure::ellipse([0.0; 2], 5.0, 5.0, 0.0, 60)[i % 60]))
                    .collect();
                drag(w, MouseButton::Left, &round);
                let l = w.state.as_ref().unwrap().lumen(station);
                let d = l.result.map_or(0.0, |m| m.equivalent);
                ck.check("freehand drawing, 10 mm circle", (d - 10.0).abs() < 0.2);
                let circle = l.contour.clone();
                press(app, ck, "Draw Freehand");
                let w = win(app).unwrap();
                // A figure of eight around the middle.
                let bow: Vec<_> = (0..=48)
                    .map(|i| {
                        let a = 2.0 * PI * f64::from(i) / 48.0;
                        at([4.0 * a.sin(), 3.0 * (2.0 * a).sin()])
                    })
                    .collect();
                drag(w, MouseButton::Left, &bow);
                let s = w.state.as_ref().unwrap();
                let l = s.lumen(station);
                ck.check(
                    "a self-intersecting line: the old valid contour stays and the reason is \
                     written",
                    l.contour == circle && l.result.is_ok() && !s.note.is_empty(),
                );
                // A click, a short straight stroke and a stroke there and back enclose nothing.
                for (name, line) in [
                    ("single click", vec![[2.0, 2.0]]),
                    ("short straight line", vec![[-3.0, 0.0], [0.0, 0.0], [3.0, 0.0]]),
                    (
                        "back-and-forth line",
                        vec![
                            [-4.0, 0.0],
                            [4.0, 0.0],
                            [-4.0, 0.1],
                            [4.0, 0.05],
                            [-4.0, 0.0],
                        ],
                    ),
                ] {
                    let points: Vec<_> = line.into_iter().map(at).collect();
                    drag(w, MouseButton::Left, &points);
                    let s = w.state.as_ref().unwrap();
                    ck.check(
                        format!("{name}: no closed area is formed"),
                        s.lumen(station).contour == circle && !s.note.is_empty(),
                    );
                }
                // A round with a gap of 30°: closed along its ends, close to the full circle.
                let most: Vec<_> = (0..=55)
                    .map(|i| at(measure::ellipse([0.0; 2], 4.0, 4.0, 0.0, 60)[i]))
                    .collect();
                drag(w, MouseButton::Left, &most);
                let d = w.state.as_ref().unwrap().lumen(station);
                let d = d.result.map_or(0.0, |m| m.equivalent);
                ck.num("bosluklu_cizim_cap_mm", d);
                ck.check("a small gap closes: 8 mm circle", (d - 8.0).abs() < 0.25);
                w.act(panel::Act::Tool(Tool::Freehand));
                // One stretch drawn again from the outline back to it: the rest stays.
                let dent: Vec<_> = (0..=20)
                    .map(|i| {
                        let t = f64::from(i) / 20.0;
                        let a = (20.0 + 50.0 * t).to_radians();
                        let r = 4.0 - (PI * t).sin();
                        at([r * a.cos(), r * a.sin()])
                    })
                    .collect();
                drag(w, MouseButton::Left, &dent);
                let s = w.state.as_ref().unwrap();
                let l = s.lumen(station);
                let a = area(&l);
                let far = l.contour.as_ref().map_or(9.0, |c| {
                    c.iter()
                        .map(|p| (p[0] + 4.0).hypot(p[1]))
                        .fold(f64::MAX, f64::min)
                });
                ck.num("parca_yeniden_cizim_alan", a);
                ck.check(
                    "the part between two sound points is redrawn; the opposite side stays in place",
                    (45.0..49.6).contains(&a) && far < 0.2,
                );
                shot(app, ck, "08_parca_yeniden_cizim");
                let s = state(app).unwrap();
                s.tool = Tool::Look;
                s.back_to_suggestion();
                press(app, ck, "Advanced");
                // The fold opens over a few frames.
                std::thread::sleep(Duration::from_millis(250));
                if let Some(w) = win(app) {
                    send(w, WindowEvent::RedrawRequested);
                    send(w, WindowEvent::RedrawRequested);
                }
                press(app, ck, "Draw Diameter");
                let w = win(app).unwrap();
                drag(
                    w,
                    MouseButton::Left,
                    &[at([-4.0, 0.0]), at([0.0, 0.0]), at([4.0, 0.0])],
                );
                let s = w.state.as_ref().unwrap();
                let line = s.path().lines.get(&station).copied();
                let mm = line.map_or(0.0, |[a, b]| (a[0] - b[0]).hypot(a[1] - b[1]));
                ck.check("manual diameter 8 mm", (mm - 8.0).abs() < 0.1);
                ck.check(
                    "a manual diameter does not change the automatic measurement",
                    s.lumen(station).contour == old.contour,
                );
                let s = state(app).unwrap();
                s.mark(s.track().unwrap().line.curve.station_of(10.0));
                s.mark(s.track().unwrap().line.curve.station_of(42.5));
                ck.check(
                    "32.5 mm between two markers",
                    s.marked_length().is_some_and(|m| (m - 32.5).abs() < 1e-6),
                );
            },
        );
    }

    fn vessel_pictures(&mut self) {
        for (view, wide, size, name) in [
            (V::CprA, false, Size::Edge(2048), "cpr"),
            (V::Section, false, Size::Edge(1024), "kesit"),
            (V::Section, true, Size::Edge(4096), "birlesik"),
        ] {
            let (mut stage, mut done) = (0, 0);
            self.push("PNG", move |app, ck| {
                let Some(dir) = ck.shots.clone() else {
                    return true;
                };
                let finished = app.export_done;
                let Some(w) = win(app) else { return true };
                match stage {
                    0 => {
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
                            return false;
                        };
                        ck.check(format!("PNG {name}: identity off"), !f.identity);
                        let _ = std::fs::create_dir_all(&dir);
                        f.folder = Some(dir.display().to_string());
                        f.name = format!("png_{name}");
                        f.size = size;
                        f.wide = wide;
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
                        let Size::Edge(want) = size else { return true };
                        ck.check(format!("PNG {name}: {want} pixels"), edge == Some(want));
                        stage = 3;
                    }
                    _ => return w.settled(),
                }
                false
            });
        }
    }

    /// Two legs of a loop touch: the short way is told, one point in the loop puts it right.
    fn wrong_branch(&mut self) {
        self.vessel_series(LOOP);
        self.vess(
            "series suggestion",
            |app, _| app.act(Act::Vessel),
            |app, ck| {
                let w = win(app).unwrap();
                ck.check(
                    "an open window stays on its own series and a switch is suggested",
                    w.offered.is_some() && w.state.as_ref().unwrap().path().approved,
                );
                press(app, ck, "Switch Series");
            },
        );
        self.push("new series", |app, _| {
            win(app).is_some_and(|w| {
                w.offered.is_none()
                    && w.settled()
                    && w.state.as_ref().is_some_and(|s| s.path().guides.is_empty())
            })
        });
        self.two_points(LOOP, |app, ck| {
            shot(app, ck, "09_yanlis_yol");
            let sc = vessel(LOOP);
            let truth = sc.tube(0).length() - 10.0;
            let s = state(app).unwrap();
            let length = s.length();
            ck.num("kestirme_mm", length);
            ck.check("the shortcut path is short", length < 0.6 * truth);
            let warned = s.track().is_some_and(|t| !t.line.doubts.is_empty());
            ck.check("there is a warning for the shortcut", warned);
        });
        self.vess(
            "intermediate point",
            |app, ck| {
                press(app, ck, "Add Waypoint");
                let sc = vessel(LOOP);
                let t = sc.tube(0);
                let top = beside(t, t.length() / 2.0);
                let w = win(app).unwrap();
                ck.check("waypoint click", click_at(w, V::Coronal, top));
            },
            |app, ck| {
                shot(app, ck, "10_duzeltilmis_yol");
                let sc = vessel(LOOP);
                let t = sc.tube(0);
                let truth = t.length() - 10.0;
                let s = state(app).unwrap();
                let (far, length) = judge(s, &[t]);
                ck.num("duzeltilmis_mm", length);
                ck.num("duzeltilmis_merkez_maks_mm", far);
                ck.check("three points", s.path().guides.len() == 3);
                ck.check(
                    "the corrected path follows the whole bend",
                    (length - truth).abs() < 0.04 * truth && far < 1.5,
                );
                // Undo asks for nothing new: the earlier way is still known.
                s.undo();
                ck.check(
                    "undo brings the old path back without waiting",
                    s.stage.is_none() && s.track().is_some() && s.length() < 0.6 * truth,
                );
                s.redo();
                ck.check(
                    "yinele",
                    (s.length() - length).abs() < 1e-9 && s.stage.is_none(),
                );
            },
        );
    }

    /// Calcium in the wall against the true lumen, a guess where a branch opens, and what a guess
    /// may not do until a hand has shaped it.
    #[allow(clippy::too_many_lines)]
    fn calcium(&mut self) {
        self.vessel_series(CALC);
        self.push("calcified series", |app, _| {
            if shows(app, CALC) {
                return win(app).is_some_and(|w| w.settled());
            }
            if win(app).is_some_and(|w| w.offered.is_none()) {
                app.act(Act::Vessel);
                if let Some(w) = win(app) {
                    w.act(panel::Act::Change);
                }
            }
            false
        });
        self.two_points(CALC, |app, ck| {
            let s = state(app).unwrap();
            ck.check(
                "path suggestion in the calcified vessel",
                s.track().is_some(),
            );
        });
        let at_z = |s: &State, z: f64| {
            let c = &s.track().unwrap().line.curve;
            (0..s.track().unwrap().stations())
                .min_by(|a, b| {
                    let d = |i: &usize| (c.at(c.station_s(*i)).p.z - z).abs();
                    d(a).total_cmp(&d(b))
                })
                .unwrap_or(0)
        };
        self.vess(
            "calcification confirmation",
            |app, ck| press(app, ck, "Confirm Path"),
            move |app, ck| {
                let sc = vessel(CALC);
                let s = state(app).unwrap();
                let track = s.track().unwrap().clone();
                let (mut errors, mut missing) = (Vec::new(), 0);
                for i in 0..track.stations() {
                    let f = track.line.curve.at(track.line.curve.station_s(i));
                    let Some((area, _, _)) = sc.lumen(&f, 0) else {
                        continue;
                    };
                    match &s.lumen(i).result {
                        Ok(m) => errors.push(100.0 * (m.area / area - 1.0).abs()),
                        Err(_) => missing += 1,
                    }
                }
                let wrong = errors.iter().filter(|e| **e > 15.0).count();
                let p95 = percentile(&mut errors, 0.95);
                ck.num("kirec_alan_p95_yuzde", p95);
                ck.num("kirec_olculemeyen", f64::from(missing));
                ck.num("kirec_yanlis_kabul", wrong as f64);
                ck.check(
                    "calcified vessel: area p95 < 8% against the true lumen, no false acceptance",
                    p95 < 8.0 && wrong == 0,
                );
                s.go(at_z(s, -10.0));
            },
        );
        self.vess(
            "calcified wall",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "22_kirec_duvari");
                let sc = vessel(CALC);
                let s = state(app).unwrap();
                let l = s.lumen(s.station);
                let truth = sc.lumen(&s.frame().unwrap(), 0).map_or(0.0, |t| t.0);
                let area = l.result.map_or(0.0, |m| m.area);
                ck.num("kirecte_alan_mm2", area);
                ck.num("kirecte_gercek_alan_mm2", truth);
                ck.check(
                    "calcium does not count as lumen, the area is within 8% of the true lumen, \
                     and there is a warning",
                    l.dense && (area / truth - 1.0).abs() < 0.08 && truth < 26.5,
                );
                press(app, ck, "Next Problem");
                let s = state(app).unwrap();
                ck.check(
                    "Next problem: cross-section without a measurement at the branch ostium",
                    s.lumen(s.station).result.is_err() && s.frame().unwrap().p.z > 15.0,
                );
                press(app, ck, "Suggest Boundary");
            },
        );
        self.vess(
            "estimated boundary",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "23_tahmini_sinir");
                let s = state(app).unwrap();
                let n = s.station;
                let t = s.track().unwrap().clone();
                let l = s.lumen(n);
                ck.check(
                    "Suggest Boundary: there is an estimated contour and no measurement",
                    l.standing == Standing::Estimated
                        && l.contour.is_some()
                        && l.result == Err(super::doc::Why::Estimated)
                        && s.sample(&t, n).is_err()
                        && s.note.contains("It is not a measurement"),
                );
                ck.check(
                    "the estimate stays in the problem list",
                    s.problems().iter().any(|p| (p[0]..=p[1]).contains(&n)),
                );
                press(app, ck, "Confirm Contour and Set as Reference");
                let s = state(app).unwrap();
                ck.check(
                    "an estimated contour cannot be confirmed with one key and cannot be the \
                     reference",
                    s.path().reference.is_none() && s.lumen(n).standing == Standing::Estimated,
                );
                s.accept_contour();
                ck.check(
                    "Confirm does not turn an estimate into a measurement either",
                    s.lumen(n).standing == Standing::Estimated,
                );
                // The user's hand makes it theirs: then it is measured, and can be approved.
                let w = win(app).unwrap();
                let rect = place_of(w, V::Section).unwrap();
                let s = w.state.as_ref().unwrap();
                let (f, plane) = (s.frame().unwrap(), s.plane(V::Section, rect).unwrap());
                let edge = s.lumen(n).contour.unwrap()[36];
                let at = |q: [f64; 2]| plane.screen(rect, f.point(q));
                drag(
                    w,
                    MouseButton::Left,
                    &[at(edge), at([edge[0] * 0.9, edge[1] * 0.9])],
                );
            },
        );
        self.vess(
            "manual correction",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "24_elle_duzeltme");
                let s = state(app).unwrap();
                let n = s.station;
                let l = s.lumen(n);
                ck.check(
                    "a manually corrected estimate: Manually corrected, measured",
                    l.standing == Standing::Edited && l.by_hand && l.result.is_ok(),
                );
                press(app, ck, "Confirm");
                let s = state(app).unwrap();
                ck.check(
                    "user confirmation is a separate step",
                    s.lumen(n).standing == Standing::Approved,
                );
                // A place that can be measured gets no guess.
                s.go(n.saturating_sub(30));
                let had = s.path().edits.len();
                s.suggest();
                ck.check(
                    "no estimate is placed on a measurable cross-section",
                    s.path().edits.len() == had && !s.note.is_empty(),
                );
            },
        );
    }

    /// The branch of a fork, moving a point, a second path and the way back.
    fn fork_and_paths(&mut self) {
        self.vessel_series(FORK);
        self.push("branch point", |app, _| {
            if shows(app, FORK) {
                return win(app).is_some_and(|w| w.settled());
            }
            if win(app).is_some_and(|w| w.offered.is_none()) {
                app.act(Act::Vessel);
                if let Some(w) = win(app) {
                    w.act(panel::Act::Change);
                }
            }
            false
        });
        self.two_points(FORK, |app, ck| {
            shot(app, ck, "11_catal");
            let sc = vessel(FORK);
            let s = state(app).unwrap();
            let (far, _) = judge(s, &[sc.tube(0), sc.tube(1)]);
            ck.num("catal_merkez_maks_mm", far);
            ck.check(
                "the path into the side branch is inside the vessel",
                far < 2.5,
            );
            let c = &s.track().unwrap().line.curve;
            let folded = (0..((c.length() - 6.0) * 2.0) as usize)
                .map(|k| k as f64 / 2.0)
                .any(|at| c.at(at).p.distance(c.at(at + 6.0).p) < 3.0);
            ck.check("no loop at the bifurcation", !folded);
        });
        self.vess(
            "Move B",
            |app, ck| {
                let sc = vessel(FORK);
                let to = beside(sc.tube(0), 86.0);
                let w = win(app).unwrap();
                let from = w.state.as_ref().unwrap().guide_place(1);
                let r = place_of(w, V::Coronal).unwrap();
                w.act(panel::Act::Select(1));
                send(w, WindowEvent::RedrawRequested);
                let p = w.state.as_ref().unwrap().plane(V::Coronal, r).unwrap();
                drag(w, MouseButton::Left, &[p.screen(r, from), p.screen(r, to)]);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "the dragged B is at its new place",
                    s.path().guides[1].p.distance(to) < 4.0,
                );
            },
            |app, ck| {
                let sc = vessel(FORK);
                let s = state(app).unwrap();
                let (far, length) = judge(s, &[sc.tube(0)]);
                ck.check(
                    "the path is now in the main branch",
                    far < 1.6 && (length - 80.0).abs() < 2.0,
                );
                press(app, ck, "Confirm Path");
                let s = state(app).unwrap();
                s.go_s(20.0);
                s.accept_contour();
                s.go_page(Page::Way);
            },
        );
        self.vess(
            "second path",
            |app, ck| {
                press(app, ck, "New Path");
                let sc = vessel(FORK);
                let b = sc.tube(1);
                let w = win(app).unwrap();
                click_at(w, V::Axial, beside(b, 12.0));
                click_at(w, V::Coronal, beside(b, b.length() - 6.0));
            },
            |app, ck| {
                shot(app, ck, "12_ikinci_yol");
                let s = state(app).unwrap();
                ck.check(
                    "two paths, the second independent",
                    s.history.now.paths.len() == 2
                        && s.track().is_some()
                        && s.path().edits.is_empty()
                        && s.length() < 45.0,
                );
                press(app, ck, "Path 1");
                let s = state(app).unwrap();
                ck.check(
                    "the first path still has its contour",
                    s.path().approved && s.path().edits.len() == 1 && s.length() > 70.0,
                );
                // A changed way has other sections: what was drawn on the old ones is gone.
                press(app, ck, "Reverse Direction");
                let s = state(app).unwrap();
                ck.check(
                    "when the orientation changes the old contour is invalid, and this is stated",
                    s.path().edits.is_empty() && s.note.contains("removed"),
                );
                s.undo();
                ck.check("undo brings the contour back", s.path().edits.len() == 1);
            },
        );
    }

    /// Another series while the way is looked for, closing in the middle, opening again.
    fn changes_and_cycles(&mut self) {
        let base = Rc::new(RefCell::new(0));
        let start = base.clone();
        self.push("close in the middle of a computation", move |app, ck| {
            // The provider keeps finished volumes; only what the window adds counts.
            *start.borrow_mut() = app.reserved();
            let [a, b] = ends(FORK);
            let s = state(app).unwrap();
            s.edit(|d| *d.path_mut() = super::doc::Path::default());
            s.place(a);
            s.place(b);
            ck.check("the search is running", s.stage.is_some());
            app.vessel.close();
            true
        });
        let mut closed: Option<Instant> = None;
        let mut rounds = 0;
        self.push("open / close", move |app, ck| {
            if let Some(at) = closed {
                let now = app.reserved();
                if now > *base.borrow() && at.elapsed() < Duration::from_secs(5) {
                    return false;
                }
                ck.check(
                    format!("no reservation left at close ({rounds})"),
                    now <= *base.borrow(),
                );
                closed = None;
                rounds += 1;
                return rounds == 5;
            }
            if app.vessel.window.is_none() {
                app.act(Act::Vessel);
                return false;
            }
            let early = rounds % 2 == 1;
            let Some(w) = win(app) else { return false };
            if early || w.settled() {
                if !early {
                    let kept = w.state.as_ref().is_some_and(|s| s.path().guides.len() == 2);
                    ck.check(format!("the paths came back ({rounds})"), kept);
                }
                w.close_requested = true;
                w.redraw();
                closed = Some(Instant::now());
            }
            false
        });
    }

    /// MR without Hounsfield values, the consecutive sheet and two dates side by side.
    fn other_sources(&mut self) {
        self.vessel_series(MR);
        self.vess(
            "MR",
            |app, _| app.act(Act::Vessel),
            |app, ck| {
                let w = win(app).unwrap();
                let s = w.state.as_mut().unwrap();
                ck.check("MR: no suggestion", !s.auto && s.freehand_path);
                let c = lean_mpr::plane::Geo(s.volume.geometry()).center();
                s.place(c + Vec3::new(-6.0, 0.0, -10.0));
                s.place(c + Vec3::new(6.0, 0.0, 10.0));
            },
        );
        self.vess(
            "MR manual path",
            |_, _| {},
            |app, ck| {
                let s = state(app).unwrap();
                let hand = s.track().map(|t| t.line.manual.len());
                ck.check("the manually drawn path is marked", hand == Some(1));
                s.approve();
                let l = s.lumen(10);
                ck.check("MR: no automatic contour", l.result.is_err());
                s.go(10);
                s.set_contour(measure::ellipse([0.0; 2], 2.0, 2.0, 0.0, 60));
                let d = s.lumen(10).result.map_or(0.0, |m| m.equivalent);
                ck.check("MR: a manual contour is measured", (d - 4.0).abs() < 0.05);
                app.vessel.close();
            },
        );
        self.vessel_series(NARROW);
        let mut asked = false;
        self.push("3×3 tiled", move |app, _| {
            if !asked {
                asked = true;
                app.act(Act::Sheet(SheetAct::Grid(3, 3)));
                return false;
            }
            app.redraw();
            main_ready(app)
        });
        self.vess(
            "open from the tiled layout",
            |app, _| app.act(Act::Vessel),
            |app, ck| {
                let k = app.mpr_stack().unwrap();
                let want = app.study.as_ref().unwrap().stacks()[k].volume.clone();
                let right = shows(app, NARROW);
                let w = win(app).unwrap();
                ck.check(
                    "the active plane was opened from the 3×3 layout",
                    want.as_ref() == Some(&w.series) && right,
                );
                ck.check(
                    "the path of the previous session came back",
                    w.state.as_ref().is_some_and(|s| s.path().approved),
                );
                app.vessel.close();
                app.act(Act::Sheet(SheetAct::Off));
                app.close_study();
            },
        );
        self.two_dates();
    }

    fn two_dates(&mut self) {
        let dir = Rc::new(RefCell::new(None::<DemoDir>));
        let mut stage = 0;
        self.push("two dates", move |app, ck| {
            app.redraw();
            match stage {
                0 => {
                    let Ok(fix) = fixture::compare() else {
                        ck.check("fixture written", false);
                        return true;
                    };
                    app.path_text = fix.path().display().to_string();
                    *dir.borrow_mut() = Some(fix);
                    app.act(Act::OpenPath);
                    stage = 1;
                }
                1 if main_ready(app) => {
                    app.act(Act::CompareNext);
                    stage = 2;
                }
                2 if main_ready(app) && app.panes.iter().filter(|p| p.assigned).count() > 1 => {
                    for i in 0..2 {
                        app.active = i;
                        app.act(Act::Vessel);
                        let key = app
                            .mpr_stack()
                            .and_then(|k| app.study.as_ref().unwrap().stacks()[k].volume.clone());
                        let want = app.vessel.want.take().map(|w| w.key);
                        ck.check(
                            format!("two dates side by side: series of image {}", i + 1),
                            want.is_some() && want == key,
                        );
                    }
                    return true;
                }
                _ => {}
            }
            false
        });
    }

    /// Times on one long vessel in a volume of the given size.
    #[allow(clippy::too_many_lines)]
    fn vessel_bench(&mut self, size: (usize, usize)) {
        let base = Rc::new(RefCell::new(0));
        let start = base.clone();
        self.push("start", move |app, _| {
            *start.borrow_mut() = app.reserved();
            true
        });
        self.vess(
            "open",
            |app, _| app.act(Act::Vessel),
            |app, ck| {
                let w = win(app).unwrap();
                let after = w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * MS);
                ck.num("hacim_acilis_ms", after);
            },
        );
        let sc = long_scene(size.0, size.1);
        let [a, b] = {
            let t = sc.tube(0);
            [beside(t, 6.0), beside(t, t.length() - 6.0)]
        };
        let asked = Rc::new(RefCell::new(Instant::now()));
        let at = asked.clone();
        let volume = base.clone();
        self.vess(
            "yol",
            move |app, ck| {
                *volume.borrow_mut() = app.reserved();
                let s = state(app).unwrap();
                let t = Instant::now();
                s.place(a);
                ck.num("nokta_ms", t.elapsed().as_secs_f64() * MS);
                *at.borrow_mut() = Instant::now();
                s.place(b);
                win(app).unwrap().redraw();
            },
            move |app, ck| {
                ck.num(
                    "yol_ekranda_ms",
                    asked.borrow().elapsed().as_secs_f64() * MS,
                );
                let s = state(app).unwrap();
                ck.num("yol_hesabi_ms", s.path_ms);
                ck.num("yol_uzunluk_mm", s.length());
                let (far, _) = judge(s, &[sc.tube(0)]);
                ck.num("merkez_maks_mm", far);
                ck.check("the long path is inside the vessel", far < 2.0);
                shot(app, ck, "20_uzun_yol");
                state(app).unwrap().approve();
                win(app).unwrap().redraw();
                ck.num(
                    "ek_rezervasyon_bayt",
                    app.reserved() as f64 - *base.borrow() as f64,
                );
                ck.num("tepe_rezervasyon_bayt", app.peak_reserved as f64);
            },
        );
        // Walking while the sections far away are still being measured, then in quiet.
        for (name, quiet) in [("olcum_surerken", false), ("hazir", true)] {
            let mut frames: Vec<[f64; 4]> = Vec::new();
            let (mut last, mut seen) = (Instant::now(), 0);
            self.push("gezinme", move |app, ck| {
                ck.quiet = true;
                let w = win(app).unwrap();
                if quiet && frames.is_empty() && !w.settled() {
                    return false;
                }
                if w.presented != w.state.as_ref().map(|s| s.version) {
                    return false;
                }
                if w.presents != seen && seen != 0 {
                    let t = w.timing;
                    let all = last.elapsed().as_secs_f64() * MS;
                    frames.push([all, t.interface, t.pictures, t.present]);
                }
                if frames.len() >= 240 {
                    for (k, part) in ["girdi_ekran", "arayuz", "goruntuler", "sunum"]
                        .into_iter()
                        .enumerate()
                    {
                        let mut v: Vec<f64> = frames.iter().map(|f| f[k]).collect();
                        ck.num(&format!("{name}_{part}_p50_ms"), percentile(&mut v, 0.5));
                        ck.num(&format!("{name}_{part}_p95_ms"), percentile(&mut v, 0.95));
                    }
                    if quiet {
                        shot(app, ck, "21_uzun_kesit");
                        ck.num("kesitler_ms", state(app).unwrap().sections_ms);
                    }
                    return true;
                }
                seen = w.presents;
                last = Instant::now();
                let s = w.state.as_mut().unwrap();
                let up = (frames.len() / 120).is_multiple_of(2);
                s.walk(if up { 1 } else { -1 });
                w.redraw();
                false
            });
        }
        // Turning computes the whole straightened picture each time.
        for (name, dual) in [("cpr_donme", false), ("cpr_cift", true)] {
            let mut frames: Vec<f64> = Vec::new();
            let mut seen = 0;
            self.push("CPR", move |app, ck| {
                let w = win(app).unwrap();
                if w.presented != w.state.as_ref().map(|s| s.version) {
                    return false;
                }
                if w.presents != seen && seen != 0 {
                    frames.push(w.timing.pictures);
                }
                if frames.len() >= 90 {
                    ck.num(&format!("{name}_p50_ms"), percentile(&mut frames, 0.5));
                    ck.num(&format!("{name}_p95_ms"), percentile(&mut frames, 0.95));
                    return true;
                }
                seen = w.presents;
                let s = w.state.as_mut().unwrap();
                s.plan.dual = dual;
                s.angle += 4.0;
                s.touch();
                w.redraw();
                false
            });
        }
        // Nothing is drawn when nothing happens.
        let mut since: Option<(Instant, u64)> = None;
        self.push("idle", move |app, ck| {
            let w = win(app).unwrap();
            if !w.settled() {
                return false;
            }
            match since {
                None => since = Some((Instant::now(), w.presents)),
                Some((t, n)) if t.elapsed() > Duration::from_secs(1) => {
                    ck.num("bosta_1sn_sunum", (w.presents - n) as f64);
                    ck.check("no paint loop while idle", w.presents - n <= 2);
                    return true;
                }
                _ => {}
            }
            false
        });
    }
}

/// One wide vessel along the whole volume with a narrower one leaving it, beside a bone.
fn long_scene(side: usize, slices: usize) -> Scene {
    let mm = 360.0 / side as f64;
    let half = slices as f64 * 0.6 / 2.0;
    let turn = 0.35;
    let main = tube(
        [-40.0, 0.0, -half + 8.0],
        Vec3::new(0.17, 0.0, 1.0),
        half * 0.5,
    )
    .arc(half * 1.2, turn)
    .arc(half * 1.2, -turn)
    .round(11.0);
    let (p, _) = main.at(main.length() * 0.6);
    Scene {
        size: [side, side, slices],
        spacing: [mm, mm, 0.6],
        background: 45.0,
        noise: 15.0,
        shapes: vec![
            Shape::Bone {
                from: Vec3::new(20.0, 50.0, 0.0),
                t: Vec3::Z,
                r: 18.0,
                shell: 3.0,
                hard: 1000.0,
                soft: 280.0,
            },
            Shape::Tube(main),
            Shape::Tube(tube([p.x, p.y, p.z], Vec3::new(1.0, 0.0, 0.6), 60.0).round(4.0)),
        ],
    }
}

fn long(side: usize, slices: usize) -> std::io::Result<DemoDir> {
    let sc = long_scene(side, slices);
    VOXELS[0].get_or_init(|| sc.render());
    let mut dir = DemoDir::empty("lean-viewer-vessel")?;
    write(
        &mut dir,
        &sc,
        SeriesSpec {
            shape: Some(pixels::<0>),
            ..SeriesSpec::axial(1, 1, slices, side)
        },
    )?;
    Ok(dir)
}
