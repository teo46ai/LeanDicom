//! `--cinematic-show`, `--cinematic-smoke` and `--cinematic-bench`: the Cinematic Render window in
//! the REAL application on a synthetic chest. Input goes to the handlers real events use (not OS
//! messages). The harness is the one of the classic 3D window.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use lean_volume::cinematic::{Look, Rig};
use lean_volume::dvr::Camera;
use lean_volume::orbit::Angles;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{
    DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::keyboard::{Key, NamedKey};

use super::phantom::{HALF_MM, Thorax};
use super::view::{CineView, Quality};
use super::{CineWindow, panel};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::demo::support::Synth;
use crate::fixture::SeriesSpec;
use crate::slab::check::{Report, SlabCheck, main_ready, mr};
use crate::slab::state::PointerButton;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Run {
    Show,
    Smoke,
    Bench,
}

/// Stored values (HU + 1024) of the chest, in the order of the files.
static CHEST: OnceLock<Vec<u16>> = OnceLock::new();

fn chest_shape(s: &mut Synth, side: usize, k: usize) {
    let slice = &CHEST.get().expect("written before the files")[k * side * side..][..side * side];
    s.cs(0x0028, 0x1054, "HU")
        .pixel_ow(slice.iter().flat_map(|v| v.to_le_bytes()).collect());
}

/// The synthetic chest as an axial CT series, and a small MR series beside it.
pub fn chest(side: usize, slices: usize) -> std::io::Result<DemoDir> {
    let fov = 2.0 * HALF_MM[0];
    let (mm, step) = (fov / side as f64, 2.0 * HALF_MM[2] / slices as f64);
    CHEST.get_or_init(|| {
        let chest = Thorax::new();
        let mut words = vec![0_u16; side * side * slices];
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
        let part = slices.div_ceil(workers).max(1);
        std::thread::scope(|scope| {
            for (i, words) in words.chunks_mut(part * side * side).enumerate() {
                let chest = &chest;
                scope.spawn(move || {
                    for (n, v) in words.iter_mut().enumerate() {
                        let (x, y, z) = (n % side, n / side % side, n / (side * side));
                        let at = [
                            (x as f64 + 0.5) * mm - fov / 2.0,
                            (y as f64 + 0.5) * mm - fov / 2.0,
                            ((i * part + z) as f64 + 0.5) * step - HALF_MM[2],
                        ];
                        *v = (i32::from(chest.voxel(at, [mm, mm, step])) + 1024) as u16;
                    }
                });
            }
        });
        words
    });
    let mut dir = DemoDir::empty("lean-viewer-cinematic")?;
    let corner = (mm - fov) / 2.0;
    SeriesSpec {
        spacing: (mm, mm),
        place: Some(([corner, corner, 0.0], [0.0, 0.0, step])),
        shape: Some(chest_shape),
        ..SeriesSpec::axial(1, 1, slices, side)
    }
    .write(&mut dir, "", 1)?;
    SeriesSpec {
        shape: Some(mr),
        ..SeriesSpec::axial(1, 2, 24, 64)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

fn win(app: &mut App) -> Option<&mut CineWindow> {
    app.cinematic.window.as_deref_mut()
}
fn view(app: &mut App) -> Option<&mut CineView> {
    win(app)?.view.as_mut()
}
fn settled(app: &mut App) -> bool {
    win(app).is_some_and(|w| w.settled())
}

fn drag(w: &mut CineWindow, button: PointerButton, delta: (f64, f64), steps: u32) {
    let from = w.image_area.center();
    w.cursor = from;
    w.pointer_press(button, false);
    for i in 1..=steps {
        let t = f64::from(i) / f64::from(steps);
        w.pointer_motion((from.0 + delta.0 * t, from.1 + delta.1 * t));
    }
    w.pointer_release(button);
}

/// Draws a closed outline around the middle of the picture (no release).
fn outline(w: &mut CineWindow, radius: f64) {
    let c = w.image_area.center();
    let at = |i: u32| {
        let a = f64::from(i) * std::f64::consts::TAU / 24.0;
        (c.0 + radius * a.cos(), c.1 + radius * a.sin())
    };
    w.cursor = at(0);
    w.pointer_press(PointerButton::Left, false);
    for i in 1..24 {
        w.pointer_motion(at(i));
    }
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

fn key(app: &mut App, text: &str) {
    if let Some(w) = win(app) {
        w.key(&Key::Character(text.into()));
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let at = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted.get(at).copied().unwrap_or(-1.0)
}

/// A window event as Windows would send it, through the whole input path of the window.
fn send(w: &mut CineWindow, event: WindowEvent) {
    w.on_event(event, &mut crate::slab::DoubleClick::default());
}
fn hover(w: &mut CineWindow, at: egui::Pos2) {
    let k = w.scale();
    let position = PhysicalPosition::new(f64::from(at.x) * k, f64::from(at.y) * k);
    send(
        w,
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position,
        },
    );
    send(w, WindowEvent::RedrawRequested);
}
fn button(w: &mut CineWindow, state: ElementState) {
    send(
        w,
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button: MouseButton::Left,
        },
    );
    send(w, WindowEvent::RedrawRequested);
}
fn tap(w: &mut CineWindow, at: egui::Pos2) {
    hover(w, at);
    button(w, ElementState::Pressed);
    button(w, ElementState::Released);
}
/// Types into the field of an angle and leaves it with Enter; `true` when the field took the keys.
fn type_angle(w: &mut CineWindow, name: &str, text: &str) -> bool {
    let place = w
        .ctx
        .data(|d| d.get_temp::<egui::Pos2>(panel::field_id(name)));
    let Some(at) = place else { return false };
    tap(w, at);
    let took = w.typing();
    let press = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    for e in [
        press(egui::Key::A, egui::Modifiers::COMMAND),
        egui::Event::Text(text.into()),
        press(egui::Key::Enter, egui::Modifiers::NONE),
    ] {
        w.egui.egui_input_mut().events.push(e);
        send(w, WindowEvent::RedrawRequested);
    }
    send(w, WindowEvent::RedrawRequested);
    took
}
/// Greatest component of the difference of two orientations.
fn apart(a: &Camera, b: &Camera) -> f64 {
    [(a.right, b.right), (a.up, b.up)]
        .iter()
        .flat_map(|(a, b)| [a.x - b.x, a.y - b.y, a.z - b.z])
        .fold(0.0, |m, d| d.abs().max(m))
}

const MS: f64 = 1000.0;
const OBLIQUE: Angles = Angles {
    azimuth: super::view::OBLIQUE.0,
    elevation: super::view::OBLIQUE.1,
    roll: 0.0,
};

impl SlabCheck {
    pub fn cinematic(run: Run, side: usize, slices: usize, shots: Option<PathBuf>) -> Self {
        let mut check = Self::empty(run == Run::Show);
        check.report.shots = shots;
        // The demonstration has cubic voxels.
        let (side, slices) = if run == Run::Show {
            (256, 238)
        } else {
            (side, slices)
        };
        let began = Instant::now();
        // Written before the event loop starts, so that no step waits for it.
        let fix = chest(side, slices).map_err(|e| eprintln!("Cinematic fixture: {e}"));
        check
            .report
            .num("fikstur_ms", began.elapsed().as_secs_f64() * MS);
        check.open_chest(fix.ok());
        match run {
            Run::Show => check.push("open", |app, _| {
                app.act(Act::Cinematic);
                true
            }),
            Run::Smoke => check.cinematic_smoke(),
            Run::Bench => check.cinematic_bench(),
        }
        check
    }

    pub(crate) fn open_chest(&mut self, fix: Option<DemoDir>) {
        let dir = Rc::new(RefCell::new(fix));
        let mut started = false;
        self.push("open folder", move |app, ck| {
            if !started {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return false;
                }
                let Some(fix) = &*dir.borrow() else {
                    ck.check("fixture written", false);
                    return true;
                };
                app.path_text = fix.path().display().to_string();
                app.act(Act::OpenPath);
                started = true;
                return false;
            }
            main_ready(app)
        });
    }

    /// Acts once, waits until the newest settings are on screen with all samples, then checks.
    fn cine(
        &mut self,
        name: &'static str,
        mut act: impl FnMut(&mut App, &mut Report) + 'static,
        mut verify: impl FnMut(&mut App, &mut Report) + 'static,
    ) {
        let mut acted = false;
        self.push(name, move |app, ck| {
            // The product alone decides when to draw.
            ck.quiet = true;
            if !acted {
                acted = true;
                act(app, ck);
                return false;
            }
            if !settled(app) {
                return false;
            }
            verify(app, ck);
            true
        });
    }

    #[allow(clippy::too_many_lines)]
    fn cinematic_smoke(&mut self) {
        self.push("2D built no volume", |app, ck| {
            ck.check(
                "opening in 2D creates no volume, GPU copy or shader",
                !app.mpr.has_provider()
                    && crate::slab::volume3d::uploads() == 0
                    && !app.cinematic.warm(),
            );
            true
        });
        // Classic 3D first: the second window must take its texture and leave its settings alone.
        let mut asked = false;
        self.push("open classic 3D", move |app, _| {
            if !asked {
                asked = true;
                app.act(Act::Mip);
            }
            let w = app.slab.window.as_ref();
            w.and_then(|w| w.volume3d.as_ref())
                .is_some_and(|v| v.settled())
        });
        let kept = Rc::new(RefCell::new(None));
        let (keep, compare) = (kept.clone(), kept);
        self.cine(
            "open Cinematic",
            move |app, _| {
                *keep.borrow_mut() = classic(app);
                app.act(Act::Cinematic);
            },
            move |app, ck| {
                let builds = app.mpr.provider_stats().volumes_built;
                let copies = crate::slab::volume3d::uploads();
                ck.check(
                    format!("one volume ({builds}), one GPU copy ({copies})"),
                    builds == 1 && copies == 1,
                );
                ck.check(
                    "classic 3D is open and its settings are unchanged",
                    compare.borrow().is_some() && classic(app) == *compare.borrow(),
                );
                let Some(w) = win(app) else { return };
                ck.check("verified CT", w.verified_hu());
                let Some(v) = &w.view else { return };
                ck.check(
                    "full source",
                    v.volume().is_some_and(|v| v.stride == [1; 3]),
                );
                ck.check(
                    "General CT, all samples",
                    v.settings.material.look == Look::General
                        && v.samples() == Quality::Balanced.samples(),
                );
                for (name, d) in [
                    ("hacim_ms", w.volume_after),
                    ("ilk_goruntu_ms", v.first_after),
                    ("tamam_ms", Some(v.since_change.elapsed())),
                ] {
                    ck.num(name, d.map_or(-1.0, |d| d.as_secs_f64() * MS));
                }
                shot(app, ck, "01_genel_on");
            },
        );
        self.idle("no work while idle");
        self.minimised();
        let mut asked = false;
        self.push("together with MPR", move |app, ck| {
            if !asked {
                asked = true;
                app.act(Act::Mpr);
                if let Some(v) = view(app) {
                    v.turn(20.0, 0.0);
                }
                if let Some(w) = win(app) {
                    w.redraw();
                }
                return false;
            }
            let mpr = app.mpr.window.as_ref().is_some_and(|w| w.settled());
            if !mpr || !settled(app) {
                return false;
            }
            ck.check(
                "MPR, classic 3D and Cinematic are open on the same volume",
                app.slab.window.is_some()
                    && app.mpr.provider_stats().volumes_built == 1
                    && crate::slab::volume3d::uploads() == 1,
            );
            app.mpr.close();
            true
        });
        self.push("same series: same window", |app, ck| {
            let id = win(app).map(|w| w.window.id());
            app.act(Act::Cinematic);
            ck.check(
                "a second call opens no new window",
                app.cinematic.want.is_none()
                    && app.cinematic.opens == 1
                    && win(app).map(|w| w.window.id()) == id,
            );
            true
        });
        self.cine(
            "oblik",
            |app, _| {
                if let Some(w) = win(app) {
                    w.act(panel::Act::Point(OBLIQUE));
                }
            },
            |app, ck| shot(app, ck, "02_genel_oblik"),
        );
        self.fast_rotation();
        for (n, look, name) in [
            ("2", Look::Bone, "03_kemik"),
            ("3", Look::Muscle, "04_kas"),
            ("4", Look::Vessel, "05_damar"),
            ("5", Look::Skin, "06_cilt"),
            ("1", Look::General, "07_genel"),
        ] {
            let before = Rc::new(RefCell::new(None));
            let after = before.clone();
            self.cine(
                name,
                move |app, _| {
                    *before.borrow_mut() = view(app).map(|v| (v.settings.camera, v.settings.slab));
                    key(app, n);
                },
                move |app, ck| {
                    ck.check(
                        format!("{name}: camera and slab stayed"),
                        view(app).is_some_and(|v| {
                            v.settings.material.look == look
                                && Some((v.settings.camera, v.settings.slab)) == *after.borrow()
                        }),
                    );
                    shot(app, ck, name);
                },
            );
        }
        let counts = Rc::new(RefCell::new(None));
        let before = counts.clone();
        self.cine(
            "poz",
            move |app, _| {
                if let Some(v) = view(app) {
                    *before.borrow_mut() = Some(v.counts);
                    let mut s = v.settings;
                    s.tone.exposure = 0.8;
                    v.set(s);
                }
                if let Some(w) = win(app) {
                    w.redraw();
                }
            },
            move |app, ck| {
                let (Some(now), Some(old)) = (view(app).map(|v| v.counts), *counts.borrow()) else {
                    return;
                };
                ck.check(
                    "pose: the lighting was not recomputed",
                    now.batches == old.batches && now.develops == old.develops + 1,
                );
            },
        );
        self.cine(
            "light",
            |app, _| {
                let Some(w) = win(app) else { return };
                if let Some(v) = &mut w.view {
                    let mut s = v.settings;
                    s.tone.exposure = 0.0;
                    s.light = Rig::Side.light();
                    let camera = s.camera;
                    s.light.attach(false, &camera);
                    v.set(s);
                }
                w.redraw();
            },
            |app, ck| {
                shot(app, ck, "08_yan_isik");
                let Some(v) = view(app) else { return };
                let fixed = v.settings.light.fixed;
                v.point(Angles::new(-90.0, 0.0, 0.0));
                ck.check(
                    "a patient-fixed light does not turn with the camera",
                    fixed.is_some() && v.settings.light.fixed == fixed,
                );
                if let Some(w) = win(app) {
                    w.act(panel::Act::Keep);
                    let kept = w.view.as_ref().map(|v| v.settings);
                    w.act(panel::Act::Restore);
                    w.act(panel::Act::Point(OBLIQUE));
                    ck.check(
                        "reset appearance: the appearance only",
                        w.view.as_ref().is_some_and(|v| {
                            v.settings.light == Rig::Studio.light()
                                && v.settings.camera != Default::default()
                        }),
                    );
                    let now = w.view.as_ref().map(|v| v.settings);
                    w.act(panel::Act::Recall);
                    ck.check(
                        "the stored camera and light come back",
                        w.view.as_ref().map(|v| v.settings) == kept && now != kept,
                    );
                    w.act(panel::Act::Restore);
                    w.act(panel::Act::Point(OBLIQUE));
                }
            },
        );
        // Cuts, and the order of Escape.
        self.cine(
            "Remove",
            |app, ck| {
                let Some(w) = win(app) else { return };
                w.act(panel::Act::Arm(false));
                outline(w, 90.0);
                ck.check(
                    "drawing in progress",
                    w.view.as_ref().is_some_and(|v| v.outline().is_some()),
                );
                w.escape(false);
                ck.check(
                    "Esc first drops the drawing; the window stays",
                    !w.close_requested
                        && w.view
                            .as_ref()
                            .is_some_and(|v| v.outline().is_none() && v.cuts() == 0),
                );
                w.act(panel::Act::Arm(false));
                outline(w, 90.0);
                w.pointer_release(PointerButton::Left);
            },
            |app, ck| {
                ck.check("one cut", view(app).is_some_and(|v| v.cuts() == 1));
                shot(app, ck, "09_sil");
            },
        );
        self.cine(
            "Undo, Keep",
            |app, ck| {
                let Some(w) = win(app) else { return };
                w.act(panel::Act::Undo);
                ck.check("undone", w.view.as_ref().is_some_and(|v| v.cuts() == 0));
                w.set_modifiers(false, true, false);
                outline(w, 150.0);
                w.pointer_release(PointerButton::Left);
                w.set_modifiers(false, false, false);
            },
            |app, ck| {
                ck.check("Keep was applied", view(app).is_some_and(|v| v.cuts() == 1));
                shot(app, ck, "10_koru");
            },
        );
        self.cine(
            "kesit",
            |app, _| {
                let Some(w) = win(app) else { return };
                w.act(panel::Act::Clear);
                w.set_modifiers(true, true, false);
                drag(w, PointerButton::Left, (0.0, 30.0), 6);
                w.set_modifiers(false, false, false);
                w.key(&Key::Named(NamedKey::PageDown));
            },
            |app, ck| {
                ck.check(
                    "slab on",
                    view(app).is_some_and(|v| !v.settings.slab.full && v.cuts() == 0),
                );
                shot(app, ck, "11_kesit");
            },
        );
        self.cine(
            "R",
            |app, _| {
                key(app, "2");
                key(app, "r");
            },
            |app, ck| {
                ck.check(
                    "R: camera, slab and cuts; the appearance stays",
                    view(app).is_some_and(|v| {
                        v.settings.camera == Default::default()
                            && v.settings.slab.full
                            && v.cuts() == 0
                            && v.settings.material.look == Look::Bone
                    }),
                );
                key(app, "1");
                key(app, "p");
            },
        );
        self.cine(
            "panel hidden",
            |_, _| {},
            |app, ck| {
                ck.check("P hides the panel", win(app).is_some_and(|w| w.bare));
                shot(app, ck, "12_panel_gizli");
                key(app, "p");
            },
        );
        self.camera();
        self.pictures();
        self.push("Esc closes", |app, ck| {
            let Some(w) = win(app) else {
                ck.check("Esc closed the window", app.cinematic.closes == 1);
                ck.check("classic 3D stayed", app.slab.window.is_some());
                return true;
            };
            w.escape(false);
            false
        });
        self.cycles();
        self.other_series();
    }

    /// 12F.1: views, exact angles, the cube, the turning point, stored views and the panel.
    #[allow(clippy::too_many_lines)]
    fn camera(&mut self) {
        let views = [
            ("Front", 0.0, 0.0, ["R", "L", "S", "I"]),
            ("Back", 180.0, 0.0, ["L", "R", "S", "I"]),
            ("Right", 90.0, 0.0, ["P", "A", "S", "I"]),
            ("Left", -90.0, 0.0, ["A", "P", "S", "I"]),
            ("Top", 0.0, 90.0, ["R", "L", "P", "A"]),
            ("Bottom", 0.0, -90.0, ["R", "L", "A", "P"]),
        ];
        for (name, a, e, letters) in views {
            self.cine(
                name,
                move |app, _| {
                    if let Some(w) = win(app) {
                        w.page = panel::Page::Camera;
                        w.act(panel::Act::Point(Angles::new(a, e, 0.0)));
                    }
                },
                move |app, ck| {
                    ck.check(
                        format!("view {name}: letters {letters:?}"),
                        view(app)
                            .and_then(|v| v.presented())
                            .is_some_and(|(k, _)| k.settings.camera.letters() == letters),
                    );
                    shot(app, ck, &format!("k_{}", name.to_lowercase()));
                },
            );
        }
        let exact = Angles::new(30.0, -15.0, 5.0);
        let work = Rc::new(RefCell::new((0, 0)));
        let before = work.clone();
        self.cine(
            "numeric angle",
            move |app, ck| {
                let Some(w) = win(app) else { return };
                let took = type_angle(w, "Horizontal", "30")
                    && type_angle(w, "Vertical", "-15,0")
                    && type_angle(w, "Roll", "5.0");
                ck.check("the field took the keyboard", took);
                let Some(v) = &w.view else { return };
                let first = v.settings.camera;
                let mut want = Camera::default();
                want.point(exact);
                ck.check(
                    format!("30 / -15 / 5 entered: {:?}", v.angles()),
                    apart(&first, &want) < 1e-9,
                );
                type_angle(w, "Horizontal", "30");
                type_angle(w, "Horizontal", "otuz");
                ck.check(
                    "the same value is not added, and invalid text changes nothing",
                    w.view.as_ref().is_some_and(|v| v.settings.camera == first),
                );
                let c = w.image_area.center();
                hover(w, egui::pos2(c.0 as f32, c.1 as f32));
                drag(w, PointerButton::Left, (90.0, -140.0), 12);
                let moved = w.view.as_ref().map(|v| apart(&v.settings.camera, &first));
                w.act(panel::Act::Point(exact));
                ck.check(
                    "after rotating, the same three numbers give the same image",
                    moved.is_some_and(|m| m > 0.1)
                        && w.view
                            .as_ref()
                            .is_some_and(|v| apart(&v.settings.camera, &want) < 1e-12),
                );
            },
            move |app, ck| {
                shot(app, ck, "k_sayisal");
                let Some(w) = win(app) else { return };
                *before.borrow_mut() = (
                    w.view.as_ref().map_or(0, |v| v.counts.batches),
                    w.view.as_ref().map_or(0, CineView::samples),
                );
                // Nothing of this changes the picture.
                w.act(panel::Act::Point(exact));
                for (page, ..) in panel::Page::ALL {
                    w.act(panel::Act::Page(page));
                    send(w, WindowEvent::RedrawRequested);
                }
                w.act(panel::Act::Page(panel::Page::Camera));
                w.act(panel::Act::Step(15.0));
                w.act(panel::Act::Cube);
                w.act(panel::Act::Cube);
                let c = w.image_area.center();
                hover(w, egui::pos2(c.0 as f32, c.1 as f32));
                // The wheel over the panel belongs to the panel.
                let zoom = w.view.as_ref().map(|v| v.settings.camera.zoom);
                hover(w, egui::pos2(60.0, 300.0));
                send(
                    w,
                    WindowEvent::MouseWheel {
                        device_id: DeviceId::dummy(),
                        delta: MouseScrollDelta::LineDelta(0.0, 1.0),
                        phase: TouchPhase::Moved,
                    },
                );
                ck.check(
                    "the wheel over the panel does not zoom",
                    w.view.as_ref().map(|v| v.settings.camera.zoom) == zoom,
                );
            },
        );
        // Scrolling and the tooltip of the last events end first.
        let mut from: Option<Instant> = None;
        self.push("end of the animation", move |_, _| {
            from.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(1200)
        });
        self.idle("on hold while the camera tab is open");
        self.cine(
            "no needless recomputation",
            |_, _| {},
            move |app, ck| {
                let now = view(app).map(|v| (v.counts.batches, v.samples()));
                ck.check(
                    "tab, cube, step and same-angle samples did not reset",
                    now == Some(*work.borrow()),
                );
            },
        );
        self.cine(
            "rotations and the pole",
            |app, ck| {
                let Some(v) = view(app) else { return };
                v.point(OBLIQUE);
                let start = v.settings.camera;
                for _ in 0..4 {
                    v.roll(90.0);
                }
                ck.check(
                    "4 × 90° is the same place",
                    apart(&v.settings.camera, &start) < 1e-9,
                );
                for _ in 0..72 {
                    let a = v.angles();
                    v.point(Angles {
                        azimuth: a.azimuth + 5.0,
                        ..a
                    });
                }
                ck.check(
                    "a full turn is the same place",
                    apart(&v.settings.camera, &start) < 1e-9,
                );
                v.point(Angles::new(20.0, 88.0, 0.0));
                let mut worst: f64 = 0.0;
                for _ in 0..80 {
                    let was = v.settings.camera;
                    v.orbit(1.0, 1.0);
                    worst = worst.max(apart(&was, &v.settings.camera));
                }
                let c = v.settings.camera;
                let len = |a: lean_volume::cinematic::Vec3| a.x * a.x + a.y * a.y + a.z * a.z;
                ck.check(
                    format!("passing through the pole: largest step {worst:.4}"),
                    worst < 0.02
                        && (len(c.right) - 1.0).abs() < 1e-9
                        && (len(c.up) - 1.0).abs() < 1e-9,
                );
                v.level(true);
                for _ in 0..500 {
                    v.orbit(3.0, 2.0);
                }
                let a = v.angles();
                ck.check(
                    format!("Keep upright: {a:?}"),
                    a.roll.abs() < 1e-6 && (a.elevation - 90.0).abs() < 1e-6,
                );
                v.level(false);
                v.point(OBLIQUE);
                if let Some(w) = win(app) {
                    w.redraw();
                }
            },
            |_, _| {},
        );
        // The mouse on the picture, by window events alone.
        self.cine(
            "mouse events",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let c = w.image_area.center();
                let c = egui::pos2(c.0 as f32, c.1 as f32);
                let camera = |w: &CineWindow| w.view.as_ref().map(|v| v.settings.camera);
                hover(w, c);
                let before = camera(w);
                button(w, ElementState::Pressed);
                hover(w, c + egui::vec2(60.0, 20.0));
                button(w, ElementState::Released);
                let turned = camera(w);
                ck.check(
                    "a left drag rotates the image",
                    before.zip(turned).is_some_and(|(a, b)| apart(&a, &b) > 0.1),
                );
                send(
                    w,
                    WindowEvent::MouseWheel {
                        device_id: DeviceId::dummy(),
                        delta: MouseScrollDelta::LineDelta(0.0, 1.0),
                        phase: TouchPhase::Moved,
                    },
                );
                ck.check(
                    "the wheel zooms in",
                    turned.zip(camera(w)).is_some_and(|(a, b)| a.zoom != b.zoom),
                );
                w.act(panel::Act::Fit);
                w.act(panel::Act::Point(OBLIQUE));
            },
            |_, _| {},
        );
        // The cube, by window events.
        self.cine(
            "orientation cube",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let Some(cube) = w.cube_rect() else {
                    ck.check("the cube is visible", false);
                    return;
                };
                // From 35/20 the front face lies right of the middle and the right face left.
                let half = cube.width() / 2.0;
                tap(w, cube.center() + egui::vec2(half * 0.30, half * 0.12));
                let a = w.view.as_ref().map(CineView::angles);
                ck.check(
                    format!("FRONT on the cube: {a:?}"),
                    a.is_some_and(|a| {
                        a.azimuth.abs() < 1e-6 && a.elevation.abs() < 1e-6 && a.roll.abs() < 1e-6
                    }),
                );
                w.act(panel::Act::Point(OBLIQUE));
                send(w, WindowEvent::RedrawRequested);
                let before = w.view.as_ref().map(|v| v.settings);
                hover(w, cube.center());
                button(w, ElementState::Pressed);
                for i in 1..=10 {
                    hover(w, cube.center() + egui::vec2(-6.0 * i as f32, 0.0));
                }
                button(w, ElementState::Released);
                let after = w.view.as_ref().map(|v| v.settings);
                ck.check(
                    "dragging from the cube rotates; pan, zoom and light do not change",
                    before.zip(after).is_some_and(|(b, a)| {
                        apart(&a.camera, &b.camera) > 0.1
                            && a.camera.zoom == b.camera.zoom
                            && a.camera.pan == b.camera.pan
                            && a.light == b.light
                    }),
                );
                let zoom = w.view.as_ref().map(|v| v.settings.camera.zoom);
                hover(w, cube.center());
                w.wheel(120.0);
                ck.check(
                    "the wheel over the cube does not zoom",
                    w.view.as_ref().map(|v| v.settings.camera.zoom) == zoom,
                );
                w.act(panel::Act::Point(OBLIQUE));
            },
            |app, ck| shot(app, ck, "k_kup"),
        );
        // The turning point.
        self.cine(
            "center of rotation",
            |app, _| {
                let Some(w) = win(app) else { return };
                let c = w.image_area.center();
                hover(w, egui::pos2(c.0 as f32, c.1 as f32));
                w.act(panel::Act::Clear);
                w.act(panel::Act::Arm(false));
                outline(w, 40.0);
                w.pointer_release(PointerButton::Left);
                if let Some(v) = &mut w.view {
                    v.choose(Look::Bone);
                    v.zoom_to(2.0);
                }
                w.redraw();
            },
            move |app, ck| {
                let Some(w) = win(app) else { return };
                let c = w.image_area.center();
                let Some(before) = w.view.as_ref().map(|v| v.settings) else {
                    return;
                };
                // The first place right of the middle with bone.
                let mut at = None;
                w.act(panel::Act::Pick);
                for i in 0..60 {
                    let p = (c.0 - 45.0 - 4.0 * f64::from(i), c.1);
                    if !w.image_area.contains(p) {
                        break;
                    }
                    w.cursor = p;
                    w.pointer_press(PointerButton::Left, false);
                    if w.view.as_ref().is_some_and(|v| v.pivot().is_some()) {
                        at = Some(p);
                        break;
                    }
                }
                ck.check(format!("point selected {at:?}"), at.is_some());
                ck.check(
                    "the selection does not move the image",
                    w.view.as_ref().is_some_and(|v| v.settings == before),
                );
                let place = |w: &CineWindow| {
                    let v = w.view.as_ref()?;
                    let (key, _) = v.presented()?;
                    let g = v.volume()?.grid;
                    let c = &v.settings.camera;
                    Some(c.project(&g, key.size.0, key.size.1, v.pivot()?))
                };
                let Some((start, p)) = place(w).zip(at) else {
                    return;
                };
                let k = w.scale();
                let click = (
                    (p.0 - w.image_area.x0) * k - start.0,
                    (p.1 - w.image_area.y0) * k - start.1,
                );
                ck.check(
                    format!("the point is at the clicked pixel: {click:?}"),
                    click.0.hypot(click.1) < 1.5,
                );
                drag(w, PointerButton::Left, (220.0, -90.0), 50);
                w.act(panel::Act::Roll(90.0));
                w.act(panel::Act::Lens(10.0));
                w.act(panel::Act::Point(Angles::new(-70.0, 40.0, 0.0)));
                w.act(panel::Act::Lens(0.0));
                let end = place(w).unwrap_or((1e9, 1e9));
                let off = (end.0 - start.0).hypot(end.1 - start.1);
                ck.num("pivot_sapma_px", off);
                ck.check(format!("the point stays in place: {off:.6} px"), off < 0.01);
                w.act(panel::Act::Point(OBLIQUE));
                w.act(panel::Act::Fit);
            },
        );
        self.cine(
            "background rejection",
            |_, _| {},
            move |app, ck| {
                let Some(w) = win(app) else { return };
                let old = w.view.as_ref().and_then(CineView::pivot);
                w.act(panel::Act::Pick);
                w.cursor = (w.image_area.x0 + 40.0, w.image_area.y1 - 40.0);
                w.pointer_press(PointerButton::Left, false);
                ck.check(
                    "the background keeps the old point and says so",
                    old.is_some()
                        && w.view.as_ref().is_some_and(|v| {
                            v.pivot() == old && v.picking && v.note.contains("was not changed")
                        }),
                );
                w.escape(false);
                ck.check(
                    "Esc drops the selection; the window stays",
                    !w.close_requested && w.view.as_ref().is_some_and(|v| !v.picking),
                );
                shot(app, ck, "k_pivot");
                let Some(w) = win(app) else { return };
                let look = w
                    .view
                    .as_ref()
                    .map(|v| (v.settings.material, v.settings.light));
                w.act(panel::Act::ResetCamera);
                ck.check(
                    "reset camera: cuts and appearance stay",
                    w.view.as_ref().is_some_and(|v| {
                        v.cuts() == 1
                            && v.pivot().is_none()
                            && v.settings.camera == Camera::default()
                            && Some((v.settings.material, v.settings.light)) == look
                    }),
                );
                w.key(&Key::Character("r".into()));
                ck.check(
                    "R also clears the cuts",
                    w.view.as_ref().is_some_and(|v| v.cuts() == 0),
                );
            },
        );
        self.cine(
            "saved views",
            move |app, ck| {
                let Some(w) = win(app) else { return };
                use panel::Act as A;
                w.act(A::Point(exact));
                w.act(A::Zoom(1.7));
                let camera = w.view.as_ref().map(|v| v.settings.camera);
                w.act(A::Store(0, false));
                w.key(&Key::Character("4".into()));
                if let Some(v) = &mut w.view {
                    let mut s = v.settings;
                    s.light = Rig::Side.light();
                    v.set(s);
                }
                w.act(A::Point(Angles::new(-90.0, 0.0, 0.0)));
                let whole = w.view.as_ref().map(|v| v.settings);
                w.act(A::Store(1, true));
                w.act(A::Restore);
                w.key(&Key::Character("2".into()));
                w.act(A::Call(0));
                ck.check(
                    "camera only: the appearance stays Bone",
                    w.view.as_ref().is_some_and(|v| {
                        Some(v.settings.camera) == camera
                            && v.settings.material.look == Look::Bone
                            && v.settings.light != Rig::Side.light()
                    }),
                );
                w.act(A::Call(1));
                ck.check(
                    "with the appearance: light and Vessels come back",
                    w.view.as_ref().map(|v| v.settings) == whole,
                );
                w.act(A::Forget(1));
                ck.check(
                    "clear empties only its own slot",
                    w.view
                        .as_ref()
                        .is_some_and(|v| v.slots[1].is_none() && v.slots[0].is_some()),
                );
            },
            |app, ck| {
                ck.check(
                    "camera work did not reload the volume",
                    crate::slab::volume3d::uploads() == 1,
                );
                shot(app, ck, "k_kayitli");
                let Some(w) = win(app) else { return };
                let _ = w.window.request_inner_size(LogicalSize::new(640.0, 420.0));
            },
        );
        self.cine(
            "narrow window",
            |app, _| {
                if let Some(w) = win(app) {
                    w.redraw();
                }
            },
            |app, ck| {
                shot(app, ck, "k_dar");
                let Some(w) = win(app) else { return };
                let _ = w.window.request_inner_size(LogicalSize::new(1280.0, 800.0));
                key(app, "1");
                let Some(w) = win(app) else { return };
                w.act(panel::Act::Restore);
                w.act(panel::Act::Point(OBLIQUE));
                w.act(panel::Act::Fit);
                // The pictures below are written in perspective, the harder case.
                w.act(panel::Act::Lens(10.0));
            },
        );
        self.cine(
            "perspektif",
            |_, _| {},
            |app, ck| {
                ck.check(
                    "perspective on",
                    view(app).is_some_and(|v| v.settings.camera.fov == 10.0),
                );
            },
        );
    }

    fn idle(&mut self, name: &'static str) {
        let mut from: Option<(Instant, u64, u64)> = None;
        self.push(name, move |app, ck| {
            let Some(w) = win(app) else { return true };
            let now = (
                Instant::now(),
                w.presents,
                w.view.as_ref().map_or(0, |v| v.counts.batches),
            );
            let start = *from.get_or_insert(now);
            if start.0.elapsed() < Duration::from_millis(500) {
                return false;
            }
            ck.check(
                format!(
                    "{name}: {} frames, {} jobs",
                    now.1 - start.1,
                    now.2 - start.2
                ),
                now.1 - start.1 <= 1 && now.2 == start.2,
            );
            true
        });
    }

    /// A minimised window has work left and does not do it; coming back finishes the picture.
    fn minimised(&mut self) {
        let mut from: Option<(Instant, u64)> = None;
        self.push("minimised window", move |app, ck| {
            let Some(w) = win(app) else { return true };
            let batches = w.view.as_ref().map_or(0, |v| v.counts.batches);
            let Some((at, before)) = from else {
                if let Some(v) = &mut w.view {
                    v.turn(8.0, 0.0);
                }
                w.window.set_minimized(true);
                from = Some((Instant::now(), 0));
                return false;
            };
            // The first moments belong to Windows' own animation.
            if before == 0 {
                if at.elapsed() > Duration::from_millis(400) {
                    from = Some((Instant::now(), batches.max(1)));
                }
                return false;
            }
            if at.elapsed() < Duration::from_millis(500) {
                return false;
            }
            // The new camera waits: there is work to do.
            let left = w.view.as_ref().is_some_and(|v| v.due().is_some());
            let small = w.window.is_minimized() == Some(true);
            ck.check(
                format!(
                    "no work while minimised: {} jobs, pending {left}, small {small}",
                    batches - before
                ),
                small && batches == before && left,
            );
            w.window.set_minimized(false);
            true
        });
        self.push("completes when it comes back", |app, ck| {
            if !settled(app) {
                return false;
            }
            ck.check("the image completed after minimising", true);
            true
        });
    }

    /// Sixty motions as fast as the window takes them: every shown picture belongs to the newest
    /// camera it was drawn with, at the full frame size, and the picture sharpens afterwards.
    fn fast_rotation(&mut self) {
        let mut n = 0;
        let mut sizes = Vec::new();
        self.push("fast rotation", move |app, ck| {
            let Some(w) = win(app) else { return true };
            let at = w.image_area.center();
            if n == 0 {
                w.cursor = at;
                w.pointer_press(PointerButton::Left, false);
            }
            if n < 60 {
                n += 1;
                let x = f64::from(n);
                w.pointer_motion((at.0 + 4.0 * x, at.1 + x));
                if let Some((k, _)) = w.view.as_ref().and_then(CineView::presented) {
                    sizes.push(k.size);
                }
                return false;
            }
            if n == 60 {
                n += 1;
                w.pointer_release(PointerButton::Left);
            }
            if !w.settled() {
                return false;
            }
            sizes.dedup();
            ck.check(
                format!("the frame size does not change during motion {sizes:?}"),
                sizes.len() == 1,
            );
            let whole = w
                .view
                .as_ref()
                .is_some_and(|v| v.samples() == v.target_samples());
            ck.check("all samples once it stops", whole);
            true
        });
    }

    /// PNG: each size from the volume, one given up, the window's picture unchanged.
    fn pictures(&mut self) {
        use crate::saving::Size;
        for (size, name) in [
            (Size::Screen, "ekran"),
            (Size::Edge(1024), "1024"),
            (Size::Edge(4096), "4096"),
            (Size::Edge(2048), "iptal"),
        ] {
            let give_up = name == "iptal";
            let mut stage = 0;
            let mut done = 0;
            let mut began = Instant::now();
            self.push("PNG", move |app, ck| {
                let Some(dir) = ck.shots.clone() else {
                    return true;
                };
                let finished = app.export_done;
                let Some(w) = win(app) else { return true };
                match stage {
                    0 => {
                        done = finished;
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
                        w.save.accept();
                        ck.check(format!("PNG {name}: accepted"), w.save.pending.is_some());
                        began = Instant::now();
                        w.redraw();
                        stage = 2;
                    }
                    2 if give_up => {
                        let part = w.view.as_ref().and_then(CineView::save_progress);
                        if part.is_none_or(|p| p <= 0.0) {
                            return false;
                        }
                        w.cancel_save();
                        ck.check(
                            "cancel: the job ended and there is no file",
                            w.save.pending.is_none()
                                && !dir.join("png_iptal.png").exists()
                                && w.view.as_ref().is_some_and(|v| v.save_progress().is_none()),
                        );
                        stage = 3;
                    }
                    2 => {
                        if finished == done {
                            return false;
                        }
                        ck.num(
                            &format!("png_{name}_ms"),
                            began.elapsed().as_secs_f64() * MS,
                        );
                        ck.check(
                            format!("PNG {name}: written"),
                            dir.join(format!("png_{name}.png")).exists(),
                        );
                        stage = 3;
                    }
                    _ => return w.settled(),
                }
                false
            });
        }
    }

    /// Early closing and reopening: no reservation of a closed window stays.
    fn cycles(&mut self) {
        let base = Rc::new(RefCell::new(0));
        let start = base.clone();
        self.push("reservation at the start", move |app, _| {
            *start.borrow_mut() = app.reserved();
            true
        });
        for early in [true, false, true, false, false] {
            let mut opened = false;
            let base = base.clone();
            let mut closed: Option<Instant> = None;
            self.push("open / close", move |app, ck| {
                if let Some(at) = closed {
                    // Resources leave on worker threads.
                    let now = app.reserved();
                    if now > *base.borrow() && at.elapsed() < Duration::from_secs(5) {
                        return false;
                    }
                    ck.check(
                        format!("the reservation is returned on close (early: {early})"),
                        now <= *base.borrow(),
                    );
                    return true;
                }
                if !opened {
                    app.act(Act::Cinematic);
                    opened = true;
                    return false;
                }
                let Some(w) = win(app) else { return false };
                if early || w.settled() {
                    if !early && let Some(v) = &w.view {
                        ck.num(
                            "yeniden_acilis_ms",
                            v.first_after.map_or(-1.0, |d| d.as_secs_f64() * MS),
                        );
                    }
                    w.close_requested = true;
                    closed = Some(Instant::now());
                }
                false
            });
        }
    }

    /// MR: the signal look only. The window of the old series goes with its study.
    fn other_series(&mut self) {
        let mut opened = false;
        self.push(
            "series change in the middle of a computation",
            move |app, _| {
                if !opened {
                    opened = true;
                    app.act(Act::Cinematic);
                    return false;
                }
                // Samples are on the way, the picture is not finished.
                view(app).is_some_and(|v| v.samples() > 0 && v.samples() < v.target_samples())
            },
        );
        let mut asked = false;
        self.push("MR series", move |app, _| {
            if !asked {
                asked = true;
                if let Some(w) = win(app) {
                    w.act(panel::Act::Store(0, true));
                }
                app.act(Act::Series(1));
                return false;
            }
            app.redraw();
            main_ready(app)
        });
        self.cine(
            "MR",
            |app, _| app.act(Act::Cinematic),
            |app, ck| {
                ck.check(
                    "only the volume of the new series is visible",
                    view(app)
                        .and_then(|v| v.volume().map(|v| v.texels.size))
                        .is_some_and(|n| n == [64, 64, 24]),
                );
                ck.check(
                    "a saved view and the center of rotation do not carry over to another series",
                    view(app).is_some_and(|v| {
                        v.slots.iter().all(Option::is_none) && v.pivot().is_none() && !v.has_kept()
                    }),
                );
                key(app, "2");
                ck.check(
                    "MR: the signal appearance only",
                    win(app).is_some_and(|w| {
                        !w.verified_hu()
                            && w.view
                                .as_ref()
                                .is_some_and(|v| v.settings.material.look == Look::Signal)
                    }),
                );
                shot(app, ck, "13_mr_sinyal");
            },
        );
        self.push("the study closes", |app, ck| {
            app.close_study();
            ck.check(
                "the window closes with the study",
                app.cinematic.window.is_none() && app.slab.window.is_none(),
            );
            true
        });
    }

    fn cinematic_bench(&mut self) {
        self.cine(
            "cold start",
            |app, _| app.act(Act::Cinematic),
            |app, ck| {
                let Some(w) = win(app) else { return };
                ck.num(
                    "hacim_ms",
                    w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * MS),
                );
                let Some(v) = &w.view else { return };
                let texels = v.volume().map_or([0; 3], |v| v.texels.size);
                ck.notes.push(format!(
                    "GPU volume {texels:?}, frame {:?}",
                    v.presented().map(|p| p.0.size)
                ));
                ck.num(
                    "gorunum_ilk_ms",
                    v.first_after.map_or(-1.0, |d| d.as_secs_f64() * MS),
                );
                ck.num("tamam_ms", v.since_change.elapsed().as_secs_f64() * MS);
                ck.num(
                    "ornek_ms",
                    v.per_sample().map_or(-1.0, |d| d.as_secs_f64() * MS),
                );
                ck.num("cizim_bayt", v.renderer().map_or(0, |r| r.bytes()) as f64);
            },
        );
        for (name, look) in [
            ("genel", Look::General),
            ("kemik", Look::Bone),
            ("damar", Look::Vessel),
        ] {
            self.moves(name, look);
        }
        self.push("kapat", |app, ck| {
            ck.num("yukleme", crate::slab::volume3d::uploads() as f64);
            ck.num("rezervasyon_acik", app.reserved() as f64);
            if let Some(w) = win(app) {
                w.close_requested = true;
            }
            true
        });
        self.push("closed", |app, _| win(app).is_none());
        self.cine(
            "warm start",
            |app, _| app.act(Act::Cinematic),
            |app, ck| {
                let first = win(app).and_then(|w| {
                    Some(w.volume_after?.max(Duration::ZERO) + w.view.as_ref()?.first_after?)
                });
                ck.num("ilik_ilk_ms", first.map_or(-1.0, |d| d.as_secs_f64() * MS));
            },
        );
    }

    /// One hundred camera motions, each sent when the picture of the one before is on screen and
    /// its device work has ended.
    fn moves(&mut self, name: &'static str, look: Look) {
        self.cine(
            name,
            move |app, _| {
                if let Some(v) = view(app) {
                    v.choose(look);
                    v.point(OBLIQUE);
                }
                if let Some(w) = win(app) {
                    w.redraw();
                }
            },
            |_, _| {},
        );
        let (mut n, mut sent) = (0, Instant::now());
        let mut presented: Option<f64> = None;
        let (mut shown, mut ended, mut spp) = (Vec::new(), Vec::new(), Vec::new());
        self.push(name, move |app, ck| {
            let Some(w) = win(app) else { return true };
            let at = w.image_area.center();
            let Some(v) = &w.view else { return true };
            if n > 0 {
                let on = v
                    .presented()
                    .is_some_and(|p| p.0.settings.camera == v.settings.camera);
                if !on {
                    return false;
                }
                let first = *presented.get_or_insert_with(|| sent.elapsed().as_secs_f64() * MS);
                if v.renderer().is_some_and(|r| r.busy()) && v.samples() <= 4 {
                    return false;
                }
                shown.push(first);
                ended.push(sent.elapsed().as_secs_f64() * MS);
                spp.push(f64::from(v.samples()));
                presented = None;
            }
            if n == 0 {
                w.cursor = at;
                w.pointer_press(PointerButton::Left, false);
            }
            if n < 100 {
                n += 1;
                let x = f64::from(n);
                sent = Instant::now();
                w.pointer_motion((at.0 + 3.0 * x, at.1 + (x / 8.0).sin() * 20.0));
                return false;
            }
            w.pointer_release(PointerButton::Left);
            // The first ones wake the device up.
            for (what, list) in [
                ("sunum", &mut shown),
                ("gpu_bitti", &mut ended),
                ("ornek", &mut spp),
            ] {
                let mut list = list.split_off(5);
                list.sort_by(f64::total_cmp);
                ck.num(&format!("{name}_{what}_p50"), percentile(&list, 0.5));
                ck.num(&format!("{name}_{what}_p95"), percentile(&list, 0.95));
                ck.num(&format!("{name}_{what}_en_cok"), percentile(&list, 1.0));
            }
            true
        });
        self.cine(
            name,
            |_, _| {},
            move |app, ck| {
                let Some(v) = view(app) else { return };
                ck.num(
                    &format!("{name}_durunca_tamam_ms"),
                    v.since_change.elapsed().as_secs_f64() * MS,
                );
                ck.num(
                    &format!("{name}_ornek_ms"),
                    v.per_sample().map_or(-1.0, |d| d.as_secs_f64() * MS),
                );
            },
        );
    }
}

/// What the user set in the classic 3D window.
fn classic(app: &App) -> Option<String> {
    let w = app.slab.window.as_ref()?;
    Some(format!("{:?}", w.volume3d.as_ref()?.settings))
}
