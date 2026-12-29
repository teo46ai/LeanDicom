//! `--slab-smoke` / `--slab-show`: the MIP / MinIP window in the REAL application with synthetic
//! phantoms. Input goes to the handlers real events use (not OS messages). Expected pixels come from
//! the serial reference projection of the state's own mode and thickness.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::compare::{Diff, compare};
use lean_mpr::window::{Voi, gray8};
use lean_volume::projection::{Depth, Mode, Settings};
use winit::event_loop::ControlFlow;
use winit::keyboard::{Key, NamedKey};

use super::state::{
    AnatomicalAxis, CtPreset, PointerButton, SeriesKind, SlabEvent, SlabMode, SlabThickness,
    WindowPreset,
};
use super::{SlabWindow, paint, plan};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture::{self, MPR_SIDE, MPR_SLICES, SeriesSpec};

const TOLERANCE: f64 = 1e-6;
const STEP_LIMIT: Duration = Duration::from_secs(60);

type StepFn = Box<dyn FnMut(&mut App, &mut Report) -> bool>;

#[derive(Default)]
pub struct Report {
    pub checks: Vec<(String, bool)>,
    pub numbers: Vec<(String, f64)>,
    pub notes: Vec<String>,
    pub shots: Option<PathBuf>,
    /// No forced redraws: the product alone decides when to draw (bounded-redraw checks).
    pub(crate) quiet: bool,
}

impl Report {
    pub(crate) fn check(&mut self, name: impl Into<String>, ok: bool) {
        self.checks.push((name.into(), ok));
    }
    pub(crate) fn num(&mut self, name: &str, v: f64) {
        self.numbers.push((name.to_string(), v));
    }
}

pub struct SlabCheck {
    steps: Vec<(&'static str, StepFn)>,
    at: usize,
    since: Instant,
    pub report: Report,
    done: bool,
    show: bool,
    turn: bool,
}

pub(super) fn win(app: &mut App) -> Option<&mut SlabWindow> {
    app.slab.window.as_deref_mut()
}

pub(super) fn settled(app: &mut App) -> bool {
    win(app).is_some_and(|w| w.settled())
}

pub(super) fn center(w: &SlabWindow) -> (f64, f64) {
    w.image_area.center()
}

fn drag(w: &mut SlabWindow, button: PointerButton, delta: (f64, f64), steps: u32) {
    let from = center(w);
    w.cursor = from;
    w.pointer_press(button, false);
    for i in 1..=steps {
        let t = f64::from(i) / f64::from(steps);
        w.pointer_motion((from.0 + delta.0 * t, from.1 + delta.1 * t));
    }
    w.pointer_release(button);
}

/// The shown values against the reference of the current state. The plane comes from the shown
/// request, so this is only the auxiliary check: geometry is judged by `slab::oracle`.
fn reference_diff(w: &SlabWindow) -> Option<Diff> {
    let (shown, volume, state) = (w.shown.as_ref()?, w.volume.as_ref()?, w.slab.as_ref()?);
    let s = state.snapshot();
    let settings = Settings {
        mode: match s.active_mode {
            SlabMode::Mip => Mode::Mip,
            SlabMode::MinIp => Mode::MinIp,
        },
        depth: match s.active_mode_state().thickness {
            SlabThickness::OneSlice => Depth::Millimeters(1e-9),
            SlabThickness::Millimeters(mm) => Depth::Millimeters(mm),
            SlabThickness::Full => Depth::Full,
        },
        ..Settings::default()
    };
    let plane = shown.done.request.plane.to_image_plane()?;
    let want = volume.project(plane, settings, &|| false).ok()?;
    let got = shown.done.result.as_ref().ok()?.as_slice();
    let width = shown.done.size().0 as usize;
    Some(compare(got, want.values(), width, TOLERANCE))
}

pub(super) fn pixels_match(app: &mut App, ck: &mut Report, what: &str) {
    let Some(w) = win(app) else {
        return ck.check(format!("{what}: no window"), false);
    };
    let lane = w.shown.as_ref().map_or_else(String::new, |s| {
        let size = s.done.size();
        format!("{} {}x{}", s.done.lane, size.0, size.1)
    });
    ck.notes.push(format!(
        "{what}: {lane} {:?}",
        w.requested.map(|r| r.1.kernel)
    ));
    let diff = reference_diff(w);
    ck.check(
        format!("{what}: pixels equal the reference ({diff:?})"),
        diff.is_some_and(|d| d.matches(TOLERANCE)),
    );
}

pub(super) fn shot(app: &mut App, ck: &mut Report, name: &str) {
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

pub(crate) fn main_ready(app: &mut App) -> bool {
    let p = app.pane();
    let ready = app.scanning.is_none()
        && matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq);
    if ready {
        app.redraw();
    }
    ready && app.mpr_enabled()
}

/// One MR series stored as RLE or as JPEG Lossless SV1 (.70).
fn compressed(rle: Option<Option<usize>>, jpeg: bool) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-slab")?;
    SeriesSpec {
        shape: Some(mr),
        rle,
        jpeg,
        ..SeriesSpec::axial(1, 1, 12, 64)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

fn monochrome1() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-slab")?;
    SeriesSpec {
        shape: Some(|s, side, k| {
            mr(s, side, k);
            s.remove(0x0028, 0x0004).cs(0x0028, 0x0004, "MONOCHROME1");
        }),
        ..SeriesSpec::axial(1, 1, 12, 64)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

/// MONOCHROME1 draws the same values as the exact complement of MONOCHROME2.
fn inverted(app: &mut App, ck: &mut Report) {
    let Some(w) = win(app) else { return };
    let (Some(wl), Some(Ok(values))) = (
        w.window_of_shown(),
        w.shown.as_ref().map(|s| s.done.result.as_ref()),
    ) else {
        return ck.check("MONOCHROME1: image", false);
    };
    let plain = Voi {
        center: wl.level(),
        width: wl.width(),
        invert: false,
    };
    let complement = w.gray.len() == values.as_slice().len()
        && w.gray
            .iter()
            .zip(values.as_slice())
            .all(|(g, v)| *g == 255 - gray8(*v, plain));
    ck.check(
        "MONOCHROME1: the gray value sent to the screen is inverted",
        complement,
    );
}

pub(crate) fn mr(s: &mut crate::demo::support::Synth, side: usize, k: usize) {
    let words: Vec<u8> = (0..side * side)
        .flat_map(|i| (((i % side) * 7 + (i / side) * 3 + k * 11) as u16).to_le_bytes())
        .collect();
    s.remove(0x0008, 0x0060)
        .cs(0x0008, 0x0060, "MR")
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .pixel_ow(words);
}

impl SlabCheck {
    pub fn new(shots: Option<PathBuf>) -> Self {
        let mut check = Self::empty(false);
        check.report.shots = shots;
        check.script();
        check
    }

    /// Opens the synthetic study and the window, then leaves them to the user.
    pub fn show() -> Self {
        let mut check = Self::empty(true);
        check.open_fixture();
        check.open_window("open MIP");
        check
    }

    pub(crate) fn empty(show: bool) -> Self {
        Self {
            steps: Vec::new(),
            at: 0,
            since: Instant::now(),
            report: Report::default(),
            done: false,
            show,
            turn: false,
        }
    }

    pub(crate) fn push(
        &mut self,
        name: &'static str,
        f: impl FnMut(&mut App, &mut Report) -> bool + 'static,
    ) {
        self.steps.push((name, Box::new(f)));
    }

    /// Acts once, waits until the newest request is on screen, then checks.
    pub(crate) fn then(
        &mut self,
        name: &'static str,
        mut act: impl FnMut(&mut App, &mut Report) + 'static,
        mut verify: impl FnMut(&mut App, &mut Report) + 'static,
    ) {
        let mut acted = false;
        self.push(name, move |app, ck| {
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

    fn open_fixture(&mut self) {
        let dir = Rc::new(std::cell::RefCell::new(None::<DemoDir>));
        let mut started = false;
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
                *dir.borrow_mut() = Some(fix);
                app.act(Act::OpenPath);
                started = true;
                return false;
            }
            main_ready(app)
        });
    }

    fn open_window(&mut self, name: &'static str) {
        self.then(name, |app, _| app.act(Act::Mip), |_, _| {});
    }

    #[allow(clippy::too_many_lines)]
    fn script(&mut self) {
        self.open_fixture();
        self.push("2D built no volume", |app, ck| {
            ck.check(
                "no volume provider was set up when 2D opened",
                !app.mpr.has_provider(),
            );
            true
        });
        self.then(
            "open MIP",
            |app, _| app.act(Act::Mip),
            |app, ck| {
                pixels_match(app, ck, "axial MIP 20 mm");
                let Some(w) = win(app) else { return };
                let s = w.slab.as_ref().map(super::SlabState::snapshot);
                ck.check(
                    "verified CT, 20 mm, MIP, axial",
                    s.is_some_and(|s| {
                        s.series_kind == SeriesKind::VerifiedHuCt
                            && s.active_mode == SlabMode::Mip
                            && s.orientation == AnatomicalAxis::Axial
                            && s.mip.thickness == SlabThickness::Millimeters(20.0)
                    }),
                );
                // The harness opens on the slab page; the 3D tab is there for this series.
                ck.check("the 3D tab is available", w.has_3d() && !w.page3d);
                ck.num(
                    "hacim_ms",
                    w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * 1000.0),
                );
                ck.num(
                    "ilk_goruntu_ms",
                    w.first_image_after
                        .map_or(-1.0, |d| d.as_secs_f64() * 1000.0),
                );
                let [left, right, top, bottom] =
                    w.shown.as_ref().map_or_else(Default::default, |s| {
                        let b = s.done.request.plane.basis;
                        lean_mpr::labels::edge_labels(b.u, b.v)
                    });
                ck.check(
                    "axial orientation labels R/L/A/P",
                    [left, right, top, bottom] == ["R", "L", "A", "P"],
                );
                shot(app, ck, "01_mip_aksiyel_20mm");
            },
        );
        // The lung nodule card applies W/L and 20 mm in one operation (the real click hit is in
        // `paint::preset_tests`; here the state and the screenshot).
        self.then(
            "lung nodule card",
            |app, _| {
                if let Some(w) = win(app) {
                    w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(5.0)));
                    w.apply(SlabEvent::ApplyPresetAndThickness(CtPreset::LungNodule));
                }
            },
            |app, ck| {
                let Some(w) = win(app) else { return };
                let s = w.slab.as_ref().map(super::SlabState::snapshot);
                ck.check(
                    "lung nodule: L -600, W 1500, 20 mm in one operation",
                    s.is_some_and(|s| {
                        s.mip.thickness == SlabThickness::Millimeters(20.0)
                            && (s.mip.window.level(), s.mip.window.width()) == (-600.0, 1500.0)
                    }),
                );
                shot(app, ck, "12a_akciger_nodulu_20mm");
            },
        );
        // One slice against the phantom's own formula: left/right and order are not symmetric.
        self.then(
            "1 slice",
            |app, _| {
                if let Some(w) = win(app) {
                    w.apply(SlabEvent::SetThickness(SlabThickness::OneSlice));
                }
            },
            |app, ck| {
                pixels_match(app, ck, "axial, 1 slice");
                let Some(w) = win(app) else { return };
                ck.check(
                    "selecting 1 slice stays at 1 slice",
                    w.slab
                        .as_ref()
                        .is_some_and(|s| s.snapshot().mip.thickness == SlabThickness::OneSlice),
                );
                let Some(shown) = &w.shown else { return };
                let Ok(values) = &shown.done.result else {
                    return;
                };
                let (at, _) = w.position(&shown.done.request);
                let k = at as usize - 1;
                let bad = values
                    .as_slice()
                    .iter()
                    .enumerate()
                    .filter(|(i, v)| {
                        **v != f64::from(fixture::mpr_hu(i % MPR_SIDE, i / MPR_SIDE, k))
                    })
                    .count();
                ck.check(
                    format!("1 slice equals the phantom formula (slice {k}, {bad} differences)"),
                    bad == 0,
                );
            },
        );
        for (name, thickness) in [
            ("aksiyel 10 mm", SlabThickness::Millimeters(10.0)),
            ("axial, whole volume", SlabThickness::Full),
            ("aksiyel 20 mm", SlabThickness::Millimeters(20.0)),
        ] {
            self.then(
                name,
                move |app, _| {
                    if let Some(w) = win(app) {
                        w.apply(SlabEvent::SetThickness(thickness));
                    }
                },
                move |app, ck| {
                    pixels_match(app, ck, name);
                    ck.check(
                        format!("{name}: the selection is kept"),
                        win(app).is_some_and(|w| {
                            w.slab
                                .as_ref()
                                .is_some_and(|s| s.snapshot().mip.thickness == thickness)
                        }),
                    );
                },
            );
        }
        self.then(
            "MinIP",
            |app, _| {
                if let Some(w) = win(app) {
                    w.apply(SlabEvent::SetMode(SlabMode::MinIp));
                }
            },
            |app, ck| {
                pixels_match(app, ck, "axial MinIP 20 mm");
                ck.check(
                    "CT MinIP default window L-600 W1500",
                    win(app).is_some_and(|w| {
                        w.window_of_shown()
                            .is_some_and(|v| (v.level(), v.width()) == (-600.0, 1500.0))
                    }),
                );
                shot(app, ck, "02_minip_aksiyel_20mm");
                if let Some(w) = win(app) {
                    w.apply(SlabEvent::SetMode(SlabMode::Mip));
                }
            },
        );
        for (name, axis) in [
            ("koronal", AnatomicalAxis::Coronal),
            ("sagittal", AnatomicalAxis::Sagittal),
        ] {
            self.then(
                name,
                move |app, _| {
                    if let Some(w) = win(app) {
                        w.act(paint::Act::Orientation(axis));
                    }
                },
                move |app, ck| {
                    pixels_match(app, ck, name);
                    shot(app, ck, name);
                },
            );
        }
        self.then(
            "free rotation",
            |app, _| {
                if let Some(w) = win(app) {
                    w.act(paint::Act::Orientation(AnatomicalAxis::Axial));
                    w.apply(SlabEvent::SetFreeRotation(true));
                    drag(w, PointerButton::Left, (40.0, 25.0), 5);
                    w.apply(SlabEvent::SetFreeRotation(false));
                }
            },
            |app, ck| {
                pixels_match(app, ck, "oblique MIP");
                ck.check(
                    "the oblique pose is marked",
                    win(app).is_some_and(|w| {
                        w.slab
                            .as_ref()
                            .is_some_and(|s| s.snapshot().has_free_rotation_offset)
                            && w.basis != plan::base_basis(AnatomicalAxis::Axial)
                    }),
                );
                shot(app, ck, "03_mip_egik");
                if let Some(w) = win(app) {
                    w.act(paint::Act::Orientation(AnatomicalAxis::Axial));
                }
            },
        );
        let before = Rc::new(std::cell::Cell::new((0, 0.0, 0.0)));
        let b2 = before.clone();
        self.then(
            "W/L, zoom, pan",
            move |app, ck| {
                let Some(w) = win(app) else { return };
                let wl = w
                    .window_of_shown()
                    .map_or((0.0, 0.0), |v| (v.level(), v.width()));
                before.set((w.stats.requests, wl.0, wl.1));
                drag(w, PointerButton::Right, (30.0, -10.0), 3);
                w.set_modifiers(true, false, false);
                w.wheel(120.0);
                w.set_modifiers(false, false, false);
                // Zoom keeps the point under the cursor, so it can change the pan too.
                let pan = w.view.pan;
                drag(w, PointerButton::Middle, (25.0, 10.0), 3);
                ck.check(
                    "Ctrl+120 units = exp(0.18)",
                    (w.view.zoom - 0.18f64.exp()).abs() < 1e-12,
                );
                let moved = (w.view.pan.0 - pan.0, w.view.pan.1 - pan.1);
                ck.check(
                    "a middle drag panned",
                    (moved.0 - 25.0).abs() < 1e-9 && (moved.1 - 10.0).abs() < 1e-9,
                );
            },
            move |app, ck| {
                let Some(w) = win(app) else { return };
                let (requests, level, width) = b2.get();
                ck.check(
                    "W/L, zoom and pan started no computation",
                    w.stats.requests == requests,
                );
                let now = w
                    .window_of_shown()
                    .map_or((0.0, 0.0), |v| (v.level(), v.width()));
                ck.check(
                    "right drag: width grows to the right, level grows upward",
                    now.0 > level && now.1 > width,
                );
                w.apply(SlabEvent::DoubleClickLeft);
                ck.check(
                    "a double-click fits",
                    w.view.zoom == 1.0 && w.view.pan == (0.0, 0.0),
                );
            },
        );
        self.then(
            "slice navigation",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let at = |w: &SlabWindow| w.requested.map_or(0, |r| w.position(&r.1).0);
                w.key(&Key::Named(NamedKey::Home));
                w.key(&Key::Named(NamedKey::PageDown));
                let start = at(w);
                ck.check("Home + PageDown = position 11", start == 11);
                w.wheel(120.0);
                ck.check("wheel up: previous slice", at(w) + 1 == start);
                w.wheel(-120.0);
                w.set_modifiers(false, true, false);
                w.wheel(-120.0);
                w.set_modifiers(false, false, false);
                ck.check("no Shift ×5", at(w) == start + 1);
                drag(w, PointerButton::Left, (0.0, 8.0), 2);
                ck.check("8 px = 2 slices", at(w) == start + 3);
                w.set_modifiers(true, false, false);
                drag(w, PointerButton::Left, (0.0, 24.0), 4);
                w.set_modifiers(false, false, false);
                ck.check("24 px with Ctrl = 2 slices", at(w) == start + 5);
                w.cursor = center(w);
                w.pointer_press(PointerButton::Left, false);
                w.pointer_motion((w.cursor.0, w.cursor.1 + 16.0));
                w.key(&Key::Named(NamedKey::Escape));
                ck.check("Esc undoes the drag", at(w) == start + 5);
                w.pointer_release(PointerButton::Left);
                w.pointer_press(PointerButton::Left, false);
                w.apply(SlabEvent::FocusLost);
                w.pointer_motion((w.cursor.0, w.cursor.1 + 40.0));
                ck.check("focus loss ends the drag", at(w) == start + 5);
                w.key(&Key::Named(NamedKey::Home));
                ck.check("Home: first position", at(w) == 1);
                w.key(&Key::Named(NamedKey::End));
                ck.check("End: last position", at(w) == MPR_SLICES as u64);
                w.key(&Key::Named(NamedKey::PageUp));
                ck.check("PageUp -10", at(w) == MPR_SLICES as u64 - 10);
            },
            |app, ck| pixels_match(app, ck, "after navigation"),
        );
        // The phantom's bright block starts at slice 17: a slab ending at slice 16 must not see it,
        // so one slice too many on either side of the routing shows.
        self.then(
            "20 mm at a block boundary",
            |app, _| {
                if let Some(w) = win(app) {
                    w.key(&Key::Named(NamedKey::Home));
                    w.key(&Key::Named(NamedKey::PageDown));
                    w.key(&Key::Named(NamedKey::ArrowDown));
                }
            },
            |app, ck| {
                pixels_match(app, ck, "at a block boundary (position 12)");
                ck.check(
                    "position 12",
                    win(app).is_some_and(|w| w.requested.is_some_and(|r| w.position(&r.1).0 == 12)),
                );
            },
        );
        let started = Rc::new(std::cell::Cell::new(Instant::now()));
        let s2 = started.clone();
        self.then(
            "1000 fast requests",
            move |app, _| {
                let Some(w) = win(app) else { return };
                started.set(Instant::now());
                for i in 0..1000u32 {
                    match i % 4 {
                        0 => w.wheel(if (i / 100) % 2 == 0 { 120.0 } else { -120.0 }),
                        1 => w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(
                            f64::from(1 + i % 37),
                        ))),
                        2 => w.apply(SlabEvent::SetMode(if i % 8 == 2 {
                            SlabMode::MinIp
                        } else {
                            SlabMode::Mip
                        })),
                        _ => w.poll_now(),
                    }
                }
                w.apply(SlabEvent::SetMode(SlabMode::Mip));
                w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(17.0)));
            },
            move |app, ck| {
                ck.num("bin_istek_ms", s2.get().elapsed().as_secs_f64() * 1000.0);
                pixels_match(app, ck, "the last frame after 1000 requests");
                if let Some(w) = win(app) {
                    ck.num("istek", w.stats.requests as f64);
                    ck.num("sonuc", w.stats.results as f64);
                    ck.num("hata", w.stats.errors as f64);
                }
            },
        );
        self.sharing();
        self.reuse();
        self.formats();
        self.device_loss();
        self.faults();
        self.screen();
    }

    /// A lost device leaves no dead window; after recovery the window computes again.
    fn device_loss(&mut self) {
        let mut phase = 0;
        let mut before = 0;
        self.push("device loss", move |app, ck| match phase {
            0 => {
                app.act(Act::Mip);
                phase = 1;
                false
            }
            1 => {
                if !settled(app) {
                    return false;
                }
                before = app.recoveries();
                if let Some(p) = app.presenter.as_ref() {
                    p.test_mark_lost();
                }
                phase = 2;
                false
            }
            2 => {
                if app.recoveries() == before {
                    return false;
                }
                ck.check("MIP closed on device loss", app.slab.window.is_none());
                phase = 3;
                false
            }
            3 => {
                if !main_ready(app) {
                    return false;
                }
                app.act(Act::Mip);
                phase = 4;
                false
            }
            _ => {
                if !settled(app) {
                    return false;
                }
                pixels_match(app, ck, "after device recovery");
                app.slab.close();
                true
            }
        });
    }

    /// Compressed sources and MONOCHROME1, each in a window of its own.
    fn formats(&mut self) {
        type Make = fn() -> std::io::Result<DemoDir>;
        // Native runs first; the compressed encodings of the same series must show its exact values.
        let native = std::rc::Rc::new(std::cell::RefCell::new(Vec::<u64>::new()));
        let cases: &[(&str, Make)] = &[
            ("native", || compressed(None, false)),
            ("RLE", || compressed(Some(None), false)),
            ("MONOCHROME1", monochrome1),
            #[cfg(feature = "jpeg-lossless")]
            (".70", || compressed(Some(None), true)),
        ];
        for &(name, make) in cases {
            let mut _dir = None;
            let mut phase = 0;
            let native = native.clone();
            self.push("source format", move |app, ck| match phase {
                0 => {
                    app.close_study();
                    let Ok(d) = make() else {
                        ck.check(format!("{name}: fixture"), false);
                        return true;
                    };
                    app.path_text = d.path().display().to_string();
                    _dir = Some(d);
                    app.act(Act::OpenPath);
                    phase = 1;
                    false
                }
                1 => {
                    if !main_ready(app) {
                        return false;
                    }
                    app.act(Act::Mip);
                    phase = 2;
                    false
                }
                _ => {
                    if !settled(app) {
                        return false;
                    }
                    pixels_match(app, ck, name);
                    let bits: Vec<u64> = win(app)
                        .and_then(|w| w.shown.as_ref())
                        .and_then(|s| s.done.result.as_ref().ok())
                        .map(|v| v.as_slice().iter().map(|x| x.to_bits()).collect())
                        .unwrap_or_default();
                    if name == "native" {
                        *native.borrow_mut() = bits;
                    } else if name != "MONOCHROME1" {
                        ck.check(
                            format!("{name}: the values equal the native series bit for bit"),
                            !bits.is_empty() && *native.borrow() == bits,
                        );
                    }
                    if name == "MONOCHROME1" {
                        inverted(app, ck);
                    }
                    shot(app, ck, &format!("06_{name}"));
                    app.slab.close();
                    true
                }
            });
        }
    }

    /// MPR and MIP on one volume; either closes without taking the other.
    fn sharing(&mut self) {
        let mut phase = 0;
        let mut builds = 0;
        self.push("MPR and MIP, one volume", move |app, ck| match phase {
            0 => {
                builds = app.mpr.provider_stats().volumes_built;
                app.act(Act::Mpr);
                phase = 1;
                false
            }
            1 => {
                if !app.mpr.window.as_ref().is_some_and(|w| w.settled()) {
                    return false;
                }
                ck.check(
                    "MPR built no second volume",
                    app.mpr.provider_stats().volumes_built == builds,
                );
                let same = app
                    .mpr
                    .window
                    .as_ref()
                    .and_then(|m| m.volume())
                    .zip(app.slab.window.as_ref().and_then(|w| w.volume.clone()));
                ck.check(
                    "MPR and MIP use the same Volume object",
                    same.is_some_and(|(a, b)| std::sync::Arc::ptr_eq(&a, &b)),
                );
                app.mpr.close();
                if let Some(w) = win(app) {
                    w.wheel(120.0);
                }
                phase = 2;
                false
            }
            2 => {
                if !settled(app) {
                    return false;
                }
                pixels_match(app, ck, "MIP after MPR was closed");
                app.act(Act::Mpr);
                phase = 3;
                false
            }
            3 => {
                if !app.mpr.window.as_ref().is_some_and(|w| w.settled()) {
                    return false;
                }
                app.slab.close();
                phase = 4;
                false
            }
            _ => {
                if !app.mpr.window.as_ref().is_some_and(|w| w.settled()) {
                    return false;
                }
                ck.check("MPR is open after MIP was closed", app.mpr.window.is_some());
                app.mpr.close();
                app.set_slice(3);
                ck.check("both windows closed", app.slab.window.is_none());
                true
            }
        });
    }

    /// Series A, close, series B, open: nothing of A, including after a failed build; then A again.
    fn reuse(&mut self) {
        let mut dirs: Vec<DemoDir> = Vec::new();
        let mut phase = 0;
        let mut round = 0;
        let mut old: Vec<(u64, String)> = Vec::new();
        let mut raced = false;
        let mut before_reply = None;
        self.push("series A-B-A, faulty volume", move |app, ck| {
            if phase == 0 {
                let specs = [
                    SeriesSpec {
                        shape: Some(mr),
                        ..SeriesSpec::axial(1, 1, 20, 64)
                    },
                    SeriesSpec {
                        shape: Some(mr),
                        ..SeriesSpec::axial(2, 1, 12, 80)
                    },
                    SeriesSpec::axial(3, 1, 16, 48),
                ];
                for spec in specs {
                    let made = DemoDir::empty("lean-viewer-slab").and_then(|mut d| {
                        spec.write(&mut d, "", 1)?;
                        Ok(d)
                    });
                    let Ok(d) = made else {
                        ck.check("reuse fixture", false);
                        return true;
                    };
                    dirs.push(d);
                }
                phase = 1;
                return false;
            }
            // Rounds: A, B, A (all must work), then C whose source disappears (must fail clean).
            let which = [0, 1, 0, 2][round];
            match phase {
                1 => {
                    // A new folder does not change the open tab (as in C++); every round is a fresh
                    // open.
                    app.close_study();
                    app.path_text = dirs[which].path().display().to_string();
                    app.act(Act::OpenPath);
                    phase = 2;
                    false
                }
                2 => {
                    if !main_ready(app) {
                        return false;
                    }
                    if round == 3 {
                        let files = std::fs::read_dir(dirs[which].path())
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| e.path())
                            .filter(|p| p.is_file());
                        for file in files.skip(3).take(4) {
                            let _ = std::fs::remove_file(file);
                        }
                    }
                    app.act(Act::Mip);
                    phase = 3;
                    false
                }
                3 => {
                    let Some(w) = app.slab.window.as_deref_mut() else {
                        return false;
                    };
                    if round == 3 {
                        let super::Phase::Failed(message) = &w.phase else {
                            return false;
                        };
                        ck.notes.push(format!(
                            "faulty volume: {message} · diagnostics: {}",
                            w.detail
                        ));
                        ck.check(
                            "the faulty-volume message is not a raw code; the reason is in the \
                             diagnostics",
                            !message.contains("NotFound") && !w.detail.is_empty(),
                        );
                        ck.check(
                            "no image and no labels with a faulty volume",
                            w.shown.is_none()
                                && paint::overlay_lines(w).iter().all(String::is_empty),
                        );
                        shot(app, ck, "05_hatali_hacim");
                        app.slab.close();
                        return true;
                    }
                    if !w.settled() {
                        return false;
                    }
                    if round == 0 && !raced {
                        ck.check(
                            "the MR series was not treated as HU",
                            w.kind == SeriesKind::NonCt,
                        );
                        // A new projection is on its way; the reply can only come after it.
                        w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(10.0)));
                        w.apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast));
                        w.cursor = center(w);
                        w.pointer_press(PointerButton::Right, false);
                        before_reply = w.window_of_shown();
                        raced = true;
                        return false;
                    }
                    if round == 0 {
                        let resolved = w.window_of_shown();
                        w.pointer_motion((w.cursor.0 + 1.0, w.cursor.1));
                        let dragged = w.window_of_shown();
                        w.pointer_release(PointerButton::Right);
                        ck.notes
                            .push(format!("oto {before_reply:?} {resolved:?} {dragged:?}"));
                        ck.check(
                            "with the right button held, the drag starts from the automatic \
                             contrast that arrived",
                            before_reply != resolved
                                && resolved.zip(dragged).is_some_and(|(a, b)| {
                                    (a.level() - b.level()).abs() < 1e-9
                                        && (b.width() - a.width() * 1.005).abs() < 1e-6
                                }),
                        );
                        w.apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Bone)));
                        ck.check(
                            "a CT preset is rejected on MR",
                            w.window_of_shown() == dragged,
                        );
                    }
                    ck.check(
                        format!("round {round}: a new session identity and a new series"),
                        old.iter().all(|(session, _)| *session < w.session),
                    );
                    old.push((w.session, w.label.clone()));
                    pixels_match(app, ck, &format!("round {round}"));
                    app.slab.close();
                    if let Some(blank) = app.slab.parked_blank() {
                        ck.check(format!("round {round}: the hidden surface is empty"), blank);
                    }
                    app.close_study();
                    round += 1;
                    phase = 1;
                    false
                }
                _ => true,
            }
        });
    }

    /// A demonstration has opened its window; the user has it now.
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
            self.report.check(format!("step timed out: {name}"), false);
            let state = win(app).map(|w| {
                format!(
                    "ready {}, error {:?}, requested {:?}, presented {:?}, window {:?}, view \
                     {:?}, 3D {}",
                    matches!(w.phase, super::Phase::Ready),
                    w.visible_error(),
                    w.requested.map(|r| r.0),
                    w.presented.as_ref().map(|p| (p.seq, p.window, p.view)),
                    w.window_of_shown().map(|w| (w.level(), w.width())),
                    (w.view.zoom, w.view.pan),
                    w.page3d,
                )
            });
            self.report.notes.push(format!(
                "stuck step: {state:?}, main image {}, state {:?}",
                main_ready(app),
                app.status
            ));
            if let Some(w) = app.cinematic.window.as_deref() {
                self.report
                    .notes
                    .push(format!("Cinematic: {}", w.describe()));
            }
            if let Some(w) = app.vessel.window.as_deref() {
                self.report.notes.push(format!("Vessel: {}", w.describe()));
            }
            if let Some(w) = app.volumetry.window.as_deref() {
                let text = format!("Volumetry: {}", w.describe());
                self.report.notes.push(text);
            }
            if let Some(w) = app.endo.window.as_deref() {
                self.report.notes.push(format!("Endo: {}", w.describe()));
            }
            self.finish(app);
            return ControlFlow::Poll;
        }
        // One window per turn: Windows serves pending paints front window first, so asking for both
        // every turn starves the one behind (the user clicking the main window was enough).
        if !self.report.quiet {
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
        if f(app, &mut self.report) {
            self.at += 1;
            self.since = Instant::now();
        }
        ControlFlow::Poll
    }

    fn finish(&mut self, app: &mut App) {
        self.report.num("slab_opens", app.slab.opens as f64);
        self.report.num("slab_closes", app.slab.closes as f64);
        self.report.num(
            "provider_builds",
            app.mpr.provider_stats().builds_started as f64,
        );
        app.endo.close();
        app.vessel.close();
        app.volumetry.close();
        app.cinematic.close();
        app.slab.close();
        app.mpr.close();
        app.close_study();
        self.done = true;
        app.exit = true;
    }

    pub fn json(&self, app: &App, adapter: &str, leaked: u64) -> (String, bool) {
        let ck = &self.report;
        let pass = ck.checks.iter().all(|c| c.1) && app.failures.is_empty() && leaked == 0;
        let mut out = format!(
            "{{\n \"adapter\": \"{adapter}\",\n \"pass\": {pass},\n \"leaked_bytes\": {leaked},\n"
        );
        // 12A.9: who still holds a reservation after the shutdown (class and bytes).
        let owners: Vec<String> = app
            .reserved_by_class()
            .iter()
            .map(|(class, bytes)| format!("[{class:?}, {bytes}]"))
            .collect();
        let _ = writeln!(out, " \"leaked_classes\": [{}],", owners.join(", "));
        for (name, value) in &ck.numbers {
            let _ = writeln!(out, " \"{name}\": {value:.3},");
        }
        let _ = writeln!(out, " \"notes\": {:?},", ck.notes);
        let checks: Vec<_> = ck
            .checks
            .iter()
            .map(|(n, ok)| format!("  [{n:?}, {ok}]"))
            .collect();
        let _ = write!(
            out,
            " \"failures\": {:?},\n \"checks\": [\n{}\n ]\n}}\n",
            app.failures,
            checks.join(",\n")
        );
        (out, pass)
    }
}
