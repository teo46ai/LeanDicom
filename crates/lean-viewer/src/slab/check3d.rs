//! 09I: the 3D page driven through the product window: show, smoke and short benchmark.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_volume::dvr::{Camera, Method, Preset, View};
use winit::event::WindowEvent;
use winit::keyboard::{Key, NamedKey};

use super::DoubleClick;
use super::SlabWindow;
use super::check::{Report, SlabCheck, main_ready, shot, win};
use super::state::{PointerButton, SlabEvent, SlabMode};
use super::volume3d::{SETTLE, Settings, Tool, View3d};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeRun {
    Show,
    Smoke,
    Bench,
    /// 11E: the same measurement with the volume method.
    BenchVolume,
    /// 12A: Shaded Surface from the reference ray search only (no persistent model).
    BenchRay,
    /// 12A.8: front, back, lateral and oblique pictures of the opening preset, same cameras in
    /// every run (comparison pictures).
    Views,
    /// 12A.9: open/close life cycle in one process (ten cycles, an early close, a shared volume).
    Cycles,
}

#[derive(Default)]
struct Seen {
    uploads: u64,
    reserved: u64,
    camera: Camera,
    volume: usize,
    image: Vec<u8>,
    released: Option<Instant>,
}

fn view(app: &mut App) -> Option<&mut View3d> {
    win(app).and_then(|w| w.volume3d.as_mut())
}

fn ready_3d(app: &mut App) -> bool {
    win(app).is_some_and(|w| w.settled_3d())
}

/// 12D: a closed 3D window hands its volume to the release queue, so what is left is read once
/// that queue is empty (12A.9 reads the shutdown report the same way).
fn released() -> bool {
    lean_mpr::reaper::wait_idle(Duration::from_secs(10))
}

fn reserved(app: &App) -> u64 {
    app.slab.gpu.as_ref().map_or(0, |g| g.stats().gpu_reserved)
}

fn peak(app: &App) -> u64 {
    app.slab.gpu.as_ref().map_or(0, |g| g.stats().gpu_peak)
}

fn press_and_move(w: &mut SlabWindow, button: PointerButton, delta: (f64, f64)) {
    let from = w.image_area.center();
    w.cursor = from;
    w.pointer_press(button, false);
    for i in 1..=8 {
        let t = f64::from(i) / 8.0;
        w.pointer_motion((from.0 + delta.0 * t, from.1 + delta.1 * t));
    }
}

fn drag(w: &mut SlabWindow, button: PointerButton, delta: (f64, f64)) {
    press_and_move(w, button, delta);
    w.pointer_release(button);
}

fn key(w: &mut SlabWindow, c: &str) {
    w.key(&Key::Character(c.into()));
}

/// The window's own pixels, image and panel.
fn pixels(app: &mut App) -> Vec<u8> {
    win(app)
        .and_then(|w| w.capture().ok())
        .map_or_else(Vec::new, |c| c.2)
}

/// 12A: like `changed`, limited to the 3D image rectangle (the control panel is excluded).
fn changed_image(app: &mut App, a: &[u8], b: &[u8]) -> f64 {
    let Some(w) = win(app) else { return 1.0 };
    let Ok((width, _, _)) = w.capture() else {
        return 1.0;
    };
    let k = w.window.scale_factor();
    let a0 = &w.image_area;
    let px = |v: f64| (v * k).max(0.0) as usize;
    let r = (px(a0.x0), px(a0.y0), px(a0.x1), px(a0.y1));
    let width = width as usize;
    if a.len() != b.len() || a.is_empty() || width == 0 {
        return 1.0;
    }
    let (mut n, mut total) = (0usize, 0usize);
    for y in r.1..r.3 {
        for x in r.0..r.2 {
            let i = (y * width + x) * 4;
            if i + 3 >= a.len() {
                continue;
            }
            total += 1;
            if (0..3).any(|k| a[i + k].abs_diff(b[i + k]) > 8) {
                n += 1;
            }
        }
    }
    if total == 0 {
        1.0
    } else {
        n as f64 / total as f64
    }
}

/// Share of pixels that differ noticeably between two captures of one size.
fn changed(a: &[u8], b: &[u8]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    let n = a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(x, y)| (0..3).any(|i| x[i].abs_diff(y[i]) > 8))
        .count();
    n as f64 / (a.len() / 4) as f64
}

/// 12A.9: what a turn did to the picture, measured on the object. `before` and `after` are the
/// lit shares of the box; `changed` is the share of the union of the two silhouettes whose
/// pixels differ. An unchanged frame gives 0, a black one is not visible, and what happens
/// outside the box (the panel, the edge texts) is not seen at all.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Turned {
    before: f64,
    after: f64,
    changed: f64,
}

impl Turned {
    /// The object fills at least this share of the box, before and after.
    const VISIBLE: f64 = 0.001;
    /// At least this share of the union of the silhouettes changed.
    const CHANGED: f64 = 0.10;

    fn of(a: &[[u8; 3]], b: &[[u8; 3]]) -> Self {
        if a.len() != b.len() || a.is_empty() {
            return Self {
                before: 0.0,
                after: 0.0,
                changed: 0.0,
            };
        }
        let lit = |p: &[u8; 3]| p[0].max(p[1]).max(p[2]) > 12;
        let (mut before, mut after, mut union, mut changed) = (0usize, 0usize, 0usize, 0usize);
        for (x, y) in a.iter().zip(b) {
            let (lx, ly) = (lit(x), lit(y));
            before += usize::from(lx);
            after += usize::from(ly);
            if lx || ly {
                union += 1;
                changed += usize::from((0..3).any(|i| x[i].abs_diff(y[i]) > 8));
            }
        }
        let n = a.len() as f64;
        Self {
            before: before as f64 / n,
            after: after as f64 / n,
            changed: if union == 0 {
                0.0
            } else {
                changed as f64 / union as f64
            },
        }
    }

    fn ok(&self) -> bool {
        self.before >= Self::VISIBLE && self.after >= Self::VISIBLE && self.changed >= Self::CHANGED
    }

    /// A tool changed the picture of a visible object (it may have hidden all of it).
    fn acted(&self) -> bool {
        self.before >= Self::VISIBLE && self.changed >= Self::CHANGED
    }
}

/// Image pixels of a capture, so that the panel and its buttons never count.
struct Shot {
    width: usize,
    rgba: Vec<u8>,
    /// The image area and a box in its middle, physical pixels: x0, y0, x1, y1.
    image: [usize; 4],
}

impl Shot {
    fn of(app: &mut App) -> Option<Self> {
        let w = win(app)?;
        let (width, height, rgba) = w.capture().ok()?;
        let k = w.window.scale_factor();
        let r = w.image_area;
        let at = |v: f64, most: u32| ((v * k).round().max(0.0) as usize).min(most as usize);
        Some(Self {
            width: width as usize,
            rgba,
            image: [
                at(r.x0, width),
                at(r.y0, height),
                at(r.x1, width),
                at(r.y1, height),
            ],
        })
    }
    fn region(&self, [x0, y0, x1, y1]: [usize; 4]) -> Vec<[u8; 3]> {
        (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (y * self.width + x) * 4))
            .map(|at| [self.rgba[at], self.rgba[at + 1], self.rgba[at + 2]])
            .collect()
    }
    /// 12A.9: lit pixels of the middle of the picture outside the rectangle `keep` (grown by
    /// 4 px: the edge of a cut is not sharper than that).
    fn lit_outside(&self, keep: [usize; 4]) -> usize {
        let [x0, y0, x1, y1] = self.middle();
        let inside = |x: usize, y: usize| {
            x + 4 >= keep[0] && x < keep[2] + 4 && y + 4 >= keep[1] && y < keep[3] + 4
        };
        (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| !inside(x, y))
            .filter(|&(x, y)| {
                let at = (y * self.width + x) * 4;
                self.rgba[at].max(self.rgba[at + 1]).max(self.rgba[at + 2]) > 12
            })
            .count()
    }

    /// The middle of the picture, clear of the texts around its edges.
    fn middle(&self) -> [usize; 4] {
        let [x0, y0, x1, y1] = self.image;
        let (w, h) = (x1 - x0, y1 - y0);
        [x0 + w / 8, y0 + h / 6, x1 - w / 8, y1 - h / 6]
    }
    fn differs(&self, other: &Self) -> f64 {
        let (a, b) = (self.region(self.middle()), other.region(other.middle()));
        if a.len() != b.len() || a.is_empty() {
            return 1.0;
        }
        let n = a
            .iter()
            .zip(&b)
            .filter(|(x, y)| (0..3).any(|i| x[i].abs_diff(y[i]) > 8))
            .count();
        n as f64 / a.len() as f64
    }
    fn same(&self, other: &Self) -> bool {
        self.region(self.middle()) == other.region(other.middle())
    }
    /// Share of lit pixels in a box.
    fn lit(&self, at: [usize; 4]) -> f64 {
        let r = self.region(at);
        r.iter().filter(|p| p.iter().any(|&c| c > 12)).count() as f64 / r.len().max(1) as f64
    }
}

/// A box of `half` logical pixels around `dx, dy` from the image center, shrunk by two pixels,
/// in capture pixels.
fn boxed(w: &SlabWindow, centre: (f64, f64), half: (f64, f64)) -> [usize; 4] {
    let k = w.window.scale_factor();
    let c = w.image_area.center();
    let at = |v: f64| (v * k).round().max(0.0) as usize;
    [
        at(c.0 + centre.0 - half.0) + 2,
        at(c.1 + centre.1 - half.1) + 2,
        at(c.0 + centre.0 + half.0) - 2,
        at(c.1 + centre.1 + half.1) - 2,
    ]
}

/// Draws a rectangle outline with the left button; `release` ends it.
fn outline(w: &mut SlabWindow, centre: (f64, f64), half: (f64, f64), release: bool) {
    let c = w.image_area.center();
    let (x, y) = (c.0 + centre.0, c.1 + centre.1);
    w.cursor = (x - half.0, y - half.1);
    w.pointer_press(PointerButton::Left, false);
    for p in [
        (x + half.0, y - half.1),
        (x + half.0, y + half.1),
        (x - half.0, y + half.1),
    ] {
        w.pointer_motion(p);
    }
    if release {
        w.pointer_release(PointerButton::Left);
    }
}

fn settings(app: &mut App, change: impl FnOnce(&mut Settings)) {
    if let Some(v) = view(app) {
        let mut next = v.settings;
        change(&mut next);
        v.set(next);
    }
}

/// A fingerprint of the stored voxels: editing the picture must never touch them.
fn voxels(app: &mut App) -> u64 {
    win(app).and_then(|w| w.volume.as_ref()).map_or(0, |v| {
        v.biased_codes()
            .iter()
            .fold(0xcbf2_9ce4_8422_2325, |h, &c| {
                (h ^ u64::from(c)).wrapping_mul(0x100_0000_01b3)
            })
    })
}

const CUT: ((f64, f64), (f64, f64)) = ((-40.0, -20.0), (50.0, 70.0));
const KEEP: ((f64, f64), (f64, f64)) = ((10.0, 0.0), (90.0, 120.0));

impl SlabCheck {
    /// Slab, value filter and cuts, judged by the pixels they leave.
    #[allow(clippy::too_many_lines)]
    fn tools3d(&mut self) {
        #[derive(Default)]
        struct Kept {
            full: Option<Shot>,
            cut: Option<Shot>,
            voxels: u64,
            mip: Option<Shot>,
            uploads: u64,
        }
        let kept = Rc::new(RefCell::new(Kept::default()));
        let k = kept.clone();
        self.then3d(
            "tools: start",
            |app, _| {
                if let Some(v) = view(app) {
                    v.auto();
                }
            },
            move |app, ck| {
                let mut kept = k.borrow_mut();
                kept.voxels = voxels(app);
                kept.uploads = super::volume3d::uploads();
                kept.full = Shot::of(app);
                let Some(v) = view(app) else { return };
                ck.check(
                    "start: complete model, 20 mm preference, rotate tool",
                    v.settings.slab.full
                        && v.settings.slab.thickness == 20.0
                        && v.tool == Tool::Rotate
                        && v.cuts() == 0,
                );
            },
        );
        self.then3d(
            "thickness drag",
            |app, ck| {
                let Some(w) = win(app) else { return };
                // 12A.9: the product's step is the grid's along the view; 1 mm only in the
                // default fixture. The expectations follow the real step.
                let step = slab_step(w);
                ck.num("kalinlik_adimi_mm", step);
                if let Some(v) = &mut w.volume3d {
                    v.tool = Tool::Thickness;
                }
                drag(w, PointerButton::Left, (0.0, -60.0));
                let slab = w.volume3d.as_ref().map(|v| v.settings.slab);
                ck.check(
                    "Thickness tool: −dy × step × 0.25, full volume turned off",
                    slab.is_some_and(|s| {
                        !s.full && (s.thickness - (20.0 + 15.0 * step)).abs() < 1e-6
                    }),
                );
                if let Some(v) = &mut w.volume3d {
                    v.tool = Tool::Rotate;
                }
                w.set_modifiers(true, true, false);
                drag(w, PointerButton::Left, (0.0, -60.0));
                w.set_modifiers(false, false, false);
                ck.check(
                    "Ctrl+Shift drag: extra ×0.25, no cut started",
                    w.volume3d.as_ref().is_some_and(|v| {
                        (v.settings.slab.thickness - (20.0 + 18.75 * step)).abs() < 1e-6
                            && v.cuts() == 0
                    }),
                );
                press_and_move(w, PointerButton::Left, (0.0, 0.0));
                w.pointer_release(PointerButton::Left);
                if let Some(v) = &mut w.volume3d {
                    v.tool = Tool::Thickness;
                }
                press_and_move(w, PointerButton::Left, (0.0, -200.0));
                w.key(&Key::Named(NamedKey::Escape));
                w.pointer_release(PointerButton::Left);
                ck.check(
                    "Esc undid the thickness drag",
                    w.volume3d.as_ref().is_some_and(|v| {
                        (v.settings.slab.thickness - (20.0 + 18.75 * step)).abs() < 1e-6
                    }),
                );
                if let Some(v) = &mut w.volume3d {
                    v.tool = Tool::Rotate;
                }
            },
            |_, _| {},
        );
        let k = kept.clone();
        self.then3d(
            "slice position",
            |app, ck| {
                settings(app, |s| s.slab.thickness = 20.0);
                let Some(w) = win(app) else { return };
                let at = |w: &SlabWindow| {
                    w.volume3d.as_ref().map_or(f64::NAN, |v| {
                        let ahead = v.settings.camera.forward();
                        v.volume()
                            .map_or(f64::NAN, |d| v.settings.slab.offset(&d.grid, ahead))
                    })
                };
                let zoom = w.volume3d.as_ref().map(|v| v.settings.camera.zoom);
                let step = slab_step(w);
                w.cursor = w.image_area.center();
                w.set_modifiers(false, true, false);
                w.wheel(120.0);
                w.set_modifiers(false, false, false);
                ck.check("Shift+wheel scrolled one step and did not zoom", {
                    step > 0.0
                        && (at(w) + step).abs() < 1e-6
                        && w.volume3d.as_ref().map(|v| v.settings.camera.zoom) == zoom
                });
                w.key(&Key::Named(NamedKey::PageDown));
                ck.check(
                    "PageDown advanced half a thickness",
                    (at(w) - (10.0 - step)).abs() < 1e-6,
                );
                w.key(&Key::Named(NamedKey::End));
                let end = at(w);
                w.key(&Key::Named(NamedKey::Home));
                ck.check(
                    "Home and End are the two ends of the volume",
                    end > 100.0 && (at(w) + end).abs() < 1e-6,
                );
                for _ in 0..40 {
                    w.key(&Key::Named(NamedKey::PageDown));
                }
                ck.check(
                    "the position stayed at the volume boundary",
                    (at(w) - end).abs() < 1e-6,
                );
                w.key(&Key::Named(NamedKey::Home));
                for _ in 0..12 {
                    w.key(&Key::Named(NamedKey::PageDown));
                }
                let focus = w.volume3d.as_ref().map(|v| v.settings.slab.focus);
                if let Some(v) = &mut w.volume3d {
                    v.turn(30.0, 10.0);
                    v.turn(-30.0, -10.0);
                }
                ck.check(
                    "rotation kept the selected physical focus",
                    w.volume3d.as_ref().map(|v| v.settings.slab.focus) == focus,
                );
                ck.num("kesit_konumu_mm", at(w));
            },
            move |app, ck| {
                let now = Shot::of(app);
                let kept = k.borrow();
                // 12A.9: measured on the object (a thin preset fills about 1 % of the box).
                let t = now
                    .as_ref()
                    .zip(kept.full.as_ref())
                    .map(|(a, b)| Turned::of(&b.region(b.middle()), &a.region(a.middle())));
                if let Some(t) = t {
                    ck.num("kesit_siluet_birlesiminde_degisen_oran", t.changed);
                }
                ck.check("the slice changed the image", t.is_some_and(|t| t.acted()));
                shot(app, ck, "03_kesit");
            },
        );
        let k = kept.clone();
        self.then3d(
            "HU filtresi",
            |app, _| {
                if let Some(v) = view(app) {
                    v.auto();
                }
                settings(app, |s| {
                    s.lower.on = true;
                    s.lower.hu = 600.0;
                });
            },
            move |app, ck| {
                let now = Shot::of(app);
                let kept = k.borrow();
                let (Some(a), Some(b)) = (&now, &kept.full) else {
                    ck.check("the image was read back", false);
                    return;
                };
                let t = Turned::of(&b.region(b.middle()), &a.region(a.middle()));
                ck.num("hu_filtre_siluet_birlesiminde_degisen_oran", t.changed);
                ck.check(
                    "below 600 HU hidden: the image got smaller",
                    t.acted() && t.after < t.before,
                );
                shot(app, ck, "04_hu_filtre");
            },
        );
        self.then3d(
            "the HU range is empty",
            |app, _| {
                settings(app, |s| {
                    s.upper.on = true;
                    s.upper.hu = 100.0;
                });
            },
            |app, ck| {
                ck.check(
                    "lower limit above the upper: nothing is visible",
                    Shot::of(app).is_some_and(|a| a.lit(a.middle()) == 0.0),
                );
            },
        );
        // The same view again, cut free: the baseline of the pixel checks.
        let k = kept.clone();
        self.then3d(
            "MIP before the cut",
            |app, _| {
                if let Some(v) = view(app) {
                    v.auto();
                }
            },
            move |app, _| {
                k.borrow_mut().full = Shot::of(app);
            },
        );
        let k = kept.clone();
        let mut phase = 0;
        self.push("MIP base image", move |app, ck| {
            let Some(w) = win(app) else { return false };
            match phase {
                0 => w.set_page(false),
                1 => {
                    if !w.settled() {
                        return false;
                    }
                    k.borrow_mut().mip = Shot::of(app);
                    ck.check("the MIP image was read back", k.borrow().mip.is_some());
                    if let Some(w) = win(app) {
                        w.set_page(true);
                    }
                }
                _ => return w.settled_3d(),
            }
            phase += 1;
            false
        });
        self.first_stroke();
        let mut drawn = false;
        self.push("cut drawing", move |app, ck| {
            let Some(w) = win(app) else { return false };
            if !drawn {
                w.set_modifiers(false, false, true);
                outline(w, CUT.0, CUT.1, false);
                drawn = true;
                return false;
            }
            ck.check(
                "while drawing there is a selection line and no mask",
                w.volume3d
                    .as_ref()
                    .is_some_and(|v| v.outline().is_some_and(|o| !o.1) && v.cuts() == 0),
            );
            shot(app, ck, "05_yontma_cizimi");
            if let Some(w) = win(app) {
                w.pointer_release(PointerButton::Left);
                w.set_modifiers(false, false, false);
            }
            true
        });
        let k = kept.clone();
        self.then3d(
            "Alt cut",
            |_, _| {},
            move |app, ck| {
                let Some(now) = Shot::of(app) else { return };
                let Some(w) = win(app) else { return };
                let at = boxed(w, CUT.0, CUT.1);
                let mut kept = k.borrow_mut();
                let was = kept.full.as_ref().map_or(0.0, |f| f.lit(at));
                ck.num("kesilen_alan_onceki_dolu_oran", was);
                ck.check(
                    "Alt: the inside of the drawing was emptied",
                    was > 0.05 && now.lit(at) == 0.0,
                );
                if let Some(v) = &w.volume3d {
                    ck.check("one cut", v.cuts() == 1 && v.mask_bytes() > 0);
                    ck.num("maske_bayt_ilk", v.mask_bytes() as f64);
                }
                kept.cut = Some(now);
            },
        );
        let k = kept.clone();
        self.then3d(
            "view from behind",
            |app, _| {
                if let Some(v) = view(app) {
                    v.look(View::Posterior);
                }
            },
            move |app, ck| {
                let Some(now) = Shot::of(app) else { return };
                let Some(w) = win(app) else { return };
                // Seen from behind the removed column is mirrored: the cut went through.
                let at = boxed(w, (-CUT.0.0, CUT.0.1), CUT.1);
                ck.check(
                    "the cut is in the anatomy: the gap is mirrored from behind",
                    now.lit(at) == 0.0,
                );
                let _ = &k;
                shot(app, ck, "06_yontma_donmus");
            },
        );
        self.then3d(
            "oblique view",
            |app, _| {
                if let Some(v) = view(app) {
                    v.look(View::Anterior);
                    v.turn(35.0, 12.0);
                }
            },
            |app, ck| shot(app, ck, "06b_yontma_oblik"),
        );
        let k = kept.clone();
        self.then3d(
            "from the front, pan and zoom",
            |app, _| {
                if let Some(v) = view(app) {
                    v.look(View::Anterior);
                }
            },
            move |app, ck| {
                let now = Shot::of(app);
                ck.check(
                    "back at the same pose the cut is exactly the same",
                    matches!((&now, &k.borrow().cut), (Some(a), Some(b)) if a.same(b)),
                );
            },
        );
        let k = kept.clone();
        self.then3d(
            "Shift keep",
            |app, _| {
                let Some(w) = win(app) else { return };
                w.set_modifiers(false, true, false);
                outline(w, KEEP.0, KEEP.1, true);
                w.set_modifiers(false, false, false);
            },
            move |app, ck| {
                let Some(now) = Shot::of(app) else { return };
                let Some(w) = win(app) else { return };
                // 12A.9: everything visible outside the kept rectangle counts, not one box
                // beside it (a thin preset has nothing in that box): there was something
                // outside, and nothing is left.
                let keep = boxed(w, KEEP.0, KEEP.1);
                let was = k.borrow().cut.as_ref().map_or(0, |c| c.lit_outside(keep));
                let left = now.lit_outside(keep);
                ck.num("koru_disinda_onceki_piksel", was as f64);
                ck.num("koru_disinda_kalan_piksel", left as f64);
                ck.check(
                    "Shift: the outside of the drawing was emptied, two cuts",
                    was >= 30 && left == 0 && w.volume3d.as_ref().is_some_and(|v| v.cuts() == 2),
                );
            },
        );
        let k = kept.clone();
        self.then3d(
            "undo",
            |app, _| {
                if let Some(v) = view(app) {
                    v.undo();
                }
            },
            move |app, ck| {
                let now = Shot::of(app);
                ck.check(
                    "undo brought back exactly the previous result",
                    matches!((&now, &k.borrow().cut), (Some(a), Some(b)) if a.same(b)),
                );
                shot(app, ck, "06c_geri_al");
            },
        );
        let k = kept.clone();
        self.then3d(
            "R deletes all cuts",
            |app, ck| {
                let Some(w) = win(app) else { return };
                // R in the middle of an outline: the release that follows must not cut.
                w.set_modifiers(false, false, true);
                outline(w, KEEP.0, KEEP.1, false);
                w.set_modifiers(false, false, false);
                key(w, "r");
                w.pointer_release(PointerButton::Left);
                ck.check(
                    "R while drawing: no contour, tool or cut, and the release did not cut",
                    w.volume3d.as_ref().is_some_and(|v| {
                        v.cuts() == 0 && v.outline().is_none() && v.armed.is_none()
                    }),
                );
            },
            move |app, ck| {
                let now = Shot::of(app);
                ck.check(
                    "after R the uncut model is exactly the same",
                    matches!((&now, &k.borrow().full), (Some(a), Some(b)) if a.same(b)),
                );
                shot(app, ck, "06d_r_sonrasi");
                let Some(w) = win(app) else { return };
                let Some(v) = &mut w.volume3d else { return };
                let before = (v.models.builds, v.renders);
                v.undo();
                ck.check("after R there is no cut to undo", v.cuts() == 0);
                key(w, "r");
                ck.check(
                    "an empty R built no model and requested no draw",
                    w.settled_3d()
                        && w.volume3d
                            .as_ref()
                            .is_some_and(|v| (v.models.builds, v.renders) == before),
                );
            },
        );
        let k = kept.clone();
        self.then3d(
            "cutting again after R",
            |app, ck| {
                let Some(w) = win(app) else { return };
                if let Some(v) = &mut w.volume3d {
                    v.arm(false);
                }
                key(w, "r");
                ck.check(
                    "R released the pending Remove tool",
                    w.volume3d.as_ref().is_some_and(|v| v.armed.is_none()),
                );
                w.set_modifiers(false, false, true);
                outline(w, CUT.0, CUT.1, true);
                w.set_modifiers(false, false, false);
            },
            move |app, ck| {
                let now = Shot::of(app);
                ck.check(
                    "the same contour gave the same cut",
                    view(app).is_some_and(|v| v.cuts() == 1)
                        && matches!((&now, &k.borrow().cut), (Some(a), Some(b)) if a.same(b)),
                );
            },
        );
        let k = kept.clone();
        let mut phase = 0;
        self.push("MIP is not affected by cuts", move |app, ck| {
            let Some(w) = win(app) else { return false };
            match phase {
                0 => w.set_page(false),
                1 => {
                    if !w.settled() {
                        return false;
                    }
                    let now = Shot::of(app);
                    ck.check(
                        "the MIP pixels equal those before the cut",
                        matches!((&now, &k.borrow().mip), (Some(a), Some(b)) if a.same(b)),
                    );
                    if let Some(w) = win(app) {
                        w.apply(SlabEvent::SetMode(SlabMode::MinIp));
                    }
                }
                2 => {
                    if !w.settled() {
                        return false;
                    }
                    w.apply(SlabEvent::SetMode(SlabMode::Mip));
                    w.set_page(true);
                }
                _ => {
                    if !w.settled_3d() {
                        return false;
                    }
                    ck.check(
                        "the cut is still there after returning to the tab",
                        w.volume3d.as_ref().is_some_and(|v| v.cuts() == 1),
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
        let k = kept.clone();
        self.then3d(
            "temizle",
            |app, _| {
                if let Some(v) = view(app) {
                    v.clear_cuts();
                }
            },
            move |app, ck| {
                let now = Shot::of(app);
                ck.check(
                    "clear brought the model back",
                    matches!((&now, &k.borrow().full), (Some(a), Some(b)) if a.same(b)),
                );
                shot(app, ck, "07_temizle");
            },
        );
        let k = kept.clone();
        self.then3d(
            "unfinished and invalid selections",
            |app, ck| {
                let Some(w) = win(app) else { return };
                let cuts = |w: &SlabWindow| w.volume3d.as_ref().map_or(99, |v| v.cuts());
                w.set_modifiers(false, false, true);
                outline(w, CUT.0, CUT.1, false);
                w.key(&Key::Named(NamedKey::Escape));
                w.pointer_release(PointerButton::Left);
                ck.check("Esc did not apply the unfinished drawing", cuts(w) == 0);
                outline(w, CUT.0, CUT.1, false);
                w.on_event(WindowEvent::Focused(false), &mut DoubleClick::default());
                w.pointer_release(PointerButton::Left);
                ck.check(
                    "losing focus did not apply the unfinished drawing",
                    cuts(w) == 0,
                );
                w.set_modifiers(false, true, false);
                outline(w, (0.0, 0.0), (2.0, 2.0), true);
                ck.check(
                    "a click-sized Keep was rejected",
                    cuts(w) == 0 && w.volume3d.as_ref().is_some_and(|v| !v.note.is_empty()),
                );
                w.set_modifiers(false, false, false);
                let before = w.volume3d.as_ref().map(|v| v.settings);
                drag(w, PointerButton::Right, (40.0, 40.0));
                ck.check(
                    "the right button has no function",
                    w.volume3d.as_ref().map(|v| v.settings) == before && cuts(w) == 0,
                );
                if let Some(v) = &mut w.volume3d {
                    v.arm(false);
                }
                outline(w, CUT.0, CUT.1, true);
                ck.check("a Remove armed with the button was applied", cuts(w) == 1);
                if let Some(v) = &mut w.volume3d {
                    v.undo();
                }
            },
            move |app, ck| {
                let kept = k.borrow();
                ck.check(
                    "the source voxels did not change",
                    voxels(app) == kept.voxels && kept.voxels != 0,
                );
                ck.check(
                    "the tools did not upload the volume again",
                    super::volume3d::uploads() == kept.uploads,
                );
            },
        );
    }

    /// 12E: the first frames of a short Alt stroke. The pointer comes from the opposite corner;
    /// every changed pixel must lie by the path itself, and a stroke without an area cuts nothing.
    fn first_stroke(&mut self) {
        const STROKES: [(&str, [(f64, f64); 3]); 4] = [
            ("right", [(3.0, 0.0), (8.0, 0.0), (15.0, 0.2)]),
            ("down", [(0.0, 3.0), (0.0, 8.0), (0.2, 15.0)]),
            ("diagonal", [(3.0, 3.0), (7.0, 7.0), (12.0, 12.2)]),
            ("turn", [(8.0, 0.0), (15.0, 0.0), (4.0, 0.3)]),
        ];
        let (mut stroke, mut phase) = (0usize, 0usize);
        let mut base: Option<Shot> = None;
        let mut worst = 0.0f64;
        self.push("short first line", move |app, ck| {
            let Some(&(name, path)) = STROKES.get(stroke) else {
                ck.num("ilk_cizgi_en_uzak_piksel", worst);
                return true;
            };
            let Some(w) = win(app) else { return false };
            if !w.settled_3d() {
                return false;
            }
            let k = w.window.scale_factor();
            let r = w.image_area;
            let from = (
                r.center().0 - 60.0 + 30.0 * stroke as f64,
                r.center().1 + 20.0,
            );
            if phase == 0 {
                w.pointer_motion((r.x1 - 2.0, r.y1 - 2.0));
                w.set_modifiers(false, false, true);
                ck.check(
                    format!("{name}: Alt alone started no drawing"),
                    w.volume3d.as_ref().is_some_and(|v| v.outline().is_none()),
                );
                base = Shot::of(app);
                phase = 1;
                return false;
            }
            match phase {
                1 => {
                    w.pointer_motion(from);
                    w.pointer_press(PointerButton::Left, false);
                    ck.check(
                        format!("{name}: the first point is where the button was pressed"),
                        w.volume3d.as_ref().is_some_and(|v| {
                            v.outline().is_some_and(|o| {
                                o.0.len() == 1
                                    && (o.0[0].0 - from.0 * k).abs() < 0.01
                                    && (o.0[0].1 - from.1 * k).abs() < 0.01
                            })
                        }),
                    );
                }
                2..=4 => {
                    let d = path[phase - 2];
                    w.pointer_motion((from.0 + d.0, from.1 + d.1));
                }
                _ => {
                    w.pointer_release(PointerButton::Left);
                    w.set_modifiers(false, false, false);
                    ck.check(
                        format!("{name}: a line without area did not cut"),
                        w.volume3d
                            .as_ref()
                            .is_some_and(|v| v.cuts() == 0 && v.outline().is_none()),
                    );
                    (stroke, phase) = (stroke + 1, 0);
                    return false;
                }
            }
            let now = Shot::of(app);
            let far = now.as_ref().zip(base.as_ref()).map(|(n, b)| {
                let [x0, y0, x1, y1] = n.middle();
                let mut far = 0.0f64;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let at = (y * n.width + x) * 4;
                        if (0..3).any(|i| n.rgba[at + i].abs_diff(b.rgba[at + i]) > 8) {
                            let d = (x as f64 / k - from.0).hypot(y as f64 / k - from.1);
                            far = far.max(d);
                        }
                    }
                }
                far
            });
            worst = worst.max(far.unwrap_or(f64::MAX));
            ck.check(
                format!(
                    "{name}: in frame {} the line is only on the traced path",
                    phase
                ),
                far.is_some_and(|f| f <= 22.0),
            );
            if phase == 3 {
                shot(
                    app,
                    ck,
                    [
                        "05a_ilk_saga",
                        "05a_ilk_asagi",
                        "05a_ilk_capraz",
                        "05a_ilk_donus",
                    ][stroke],
                );
            }
            phase += 1;
            false
        });
    }

    pub fn volume(
        run: VolumeRun,
        side: usize,
        slices: usize,
        shots: Option<std::path::PathBuf>,
    ) -> Self {
        let mut check = Self::empty(run == VolumeRun::Show);
        check.report.shots = shots;
        // Written before the event loop starts, so that no step waits for it.
        let fix = fixture::anatomy(side, slices).map_err(|e| eprintln!("3D fixture: {e}"));
        check.open_anatomy(fix.ok());
        match run {
            VolumeRun::Show => check.then("open 3D", |app, _| app.act(Act::Mip), |_, _| {}),
            VolumeRun::Smoke => check.smoke3d(),
            VolumeRun::Bench | VolumeRun::BenchVolume | VolumeRun::BenchRay => check.bench3d(),
            VolumeRun::Views => check.views3d(),
            VolumeRun::Cycles => check.cycles3d(),
        }
        check
    }

    fn open_anatomy(&mut self, fix: Option<DemoDir>) {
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

    /// Acts once, waits until the newest 3D settings are on screen, then checks.
    fn then3d(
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
            if !ready_3d(app) {
                return false;
            }
            verify(app, ck);
            true
        });
    }

    /// The shaded surface is the default; keys 1-4 pick its four presets from one camera, with no
    /// upload; the volume method keeps the camera; Skin and Soft Tissue differ.
    fn surfaces3d(&mut self) {
        use lean_volume::dvr::{Method, Surface};
        let names = ["1_cilt", "2_kemik", "3_hava_yollari", "4_yumusak_doku"];
        let mut phase = 0usize;
        let mut camera = None;
        let mut uploads = 0;
        let mut shots: Vec<Shot> = Vec::new();
        let mut waited = 0u32;
        let mut first: Option<Shot> = None;
        self.push("Shaded Surface presets", move |app, ck| {
            // 12A.9: `--volume-surface` asks for a preset; without it the verified-CT default
            // (bone) is what is tested.
            let asked = app.slab.surface;
            let opened = Shot::of(app);
            let Some(w) = win(app) else { return false };
            w.redraw();
            if !w.settled_3d() {
                waited += 1;
                return false;
            }
            let Some(v) = &w.volume3d else { return false };
            let settings = v.settings;
            match phase {
                0 => {
                    match asked {
                        None => ck.check(
                            "verified CT: the 3D default is Shaded Surface, bone",
                            settings.transfer.method == Method::Surface
                                && settings.transfer.surface == Surface::Bone,
                        ),
                        // The selection (what the panel shows), the frame on screen and its
                        // title all carry the asked preset; the picture is compared below.
                        Some(want) => ck.check(
                            "explicit selection: the selected preset, the presented frame and its \
                             title agree",
                            settings.transfer.method == Method::Surface
                                && settings.transfer.surface == want
                                && v.shown().is_some_and(|k| {
                                    k.settings.transfer.method == Method::Surface
                                        && k.settings.transfer.surface == want
                                })
                                && v.presented()
                                    .is_some_and(|p| p.0.settings.transfer.surface == want),
                        ),
                    }
                    first = opened;
                    camera = Some(settings.camera);
                    uploads = super::volume3d::uploads();
                }
                1..=4 => {
                    let want = super::volume3d::SURFACES[phase - 1];
                    ck.check(
                        format!("key {}: preset, same camera, no upload", phase),
                        settings.transfer.surface == want
                            && Some(settings.camera) == camera
                            && super::volume3d::uploads() == uploads
                            && v.shown()
                                .is_some_and(|k| k.settings.transfer.surface == want),
                    );
                    shot(app, ck, &format!("11e_ssd_{}", names[phase - 1]));
                    if let Some(s) = Shot::of(app) {
                        shots.push(s);
                    }
                }
                5 => {
                    let lit = shots.iter().map(|s| s.lit(s.middle())).collect::<Vec<_>>();
                    ck.notes.push(format!("ssd fill ratios {lit:?}"));
                    let differ = |a: usize, b: usize| {
                        shots
                            .get(a)
                            .zip(shots.get(b))
                            .map_or(0.0, |(x, y)| x.differs(y))
                    };
                    ck.check(
                        "the four surface images are filled",
                        lit.len() == 4 && lit.iter().all(|&l| l > 0.01),
                    );
                    // 12A.9: the first picture is the asked preset's (bone without a flag):
                    // the same as that key's picture, and not another preset's.
                    let own = super::volume3d::SURFACES
                        .iter()
                        .position(|p| *p == asked.unwrap_or(Surface::Bone));
                    let same = |i: usize| {
                        first
                            .as_ref()
                            .zip(shots.get(i))
                            .map_or(1.0, |(a, b)| a.differs(b))
                    };
                    if let Some(own) = own {
                        let others = (0..4).filter(|i| *i != own).map(same).fold(1.0, f64::min);
                        ck.num("ilk_kare_kendi_on_ayar_farki", same(own));
                        ck.num("ilk_kare_en_yakin_diger_fark", others);
                        ck.check(
                            "the first frame is the image of the opened preset, not of another one",
                            same(own) < 0.002 && others > 0.01,
                        );
                    }
                    ck.check("skin and soft tissue look different", differ(0, 3) > 0.05);
                    ck.check("skin and bone look different", differ(0, 1) > 0.05);
                    ck.check(
                        "the airway is only inside the body, not like skin",
                        differ(0, 2) > 0.05,
                    );
                    if let Some(v) = &mut w.volume3d {
                        let mut next = v.settings;
                        next.transfer.method = Method::Volume;
                        v.set(next);
                    }
                }
                6 => {
                    ck.check(
                        "volume (DVR) method: same camera, no upload",
                        settings.transfer.method == Method::Volume
                            && Some(settings.camera) == camera
                            && super::volume3d::uploads() == uploads,
                    );
                    shot(app, ck, "11e_dvr_kemik");
                    ck.num("ssd_bekleme_kare", f64::from(waited));
                    if let Some(v) = view(app) {
                        let mut next = v.settings;
                        next.transfer.method = Method::Surface;
                        next.transfer.surface = Surface::Bone;
                        v.set(next);
                    }
                }
                _ => return true,
            }
            phase += 1;
            if (1..=4).contains(&phase)
                && let Some(w) = win(app)
            {
                key(w, &phase.to_string());
            }
            false
        });
    }

    /// The picture and its labels stay one while the GPU is busy or a frame fails.
    fn identity3d(&mut self) {
        let mut phase = 0;
        let mut frames = 0;
        let mut before = None;
        let mut renders = (0, 0);
        self.push("identity of the presented frame", move |app, ck| {
            let Some(w) = win(app) else { return false };
            w.redraw();
            let settled = w.settled_3d();
            let Some(v) = &mut w.volume3d else {
                return false;
            };
            match phase {
                0 => {
                    if !settled {
                        return false;
                    }
                    before = v.presented().map(|p| p.0);
                    v.hold = true;
                    let mut next = v.settings;
                    next.transfer.preset = Preset::Vessel;
                    v.set(next);
                    v.look(View::Left);
                }
                1 => {
                    frames += 1;
                    if frames < 40 {
                        return false;
                    }
                    let shown = v.shown().copied();
                    ck.check(
                        "while the GPU is busy the image has its own orientation and preset",
                        shown == before
                            && v.presented().map(|p| p.0) == before
                            && shown.is_some_and(|k| {
                                k.settings.transfer.preset == Preset::Bone
                                    && k.settings.camera != v.settings.camera
                            })
                            && !settled,
                    );
                    v.hold = false;
                }
                2 => {
                    if !settled {
                        return false;
                    }
                    let k = v.presented().map(|p| p.0);
                    ck.check(
                        "the pending request was presented",
                        k.is_some_and(|k| {
                            k.settings.camera.letters() == ["A", "P", "S", "I"]
                                && k.settings.transfer.preset == Preset::Vessel
                        }),
                    );
                    before = k;
                    v.fail = true;
                    v.look(View::Superior);
                    frames = 0;
                }
                3 => {
                    frames += 1;
                    if frames == 40 {
                        renders = (v.renders, v.failures);
                    }
                    if frames < 80 {
                        return false;
                    }
                    ck.check(
                        "on a faulty frame: a message, the old image, no success, no retry",
                        !v.error.is_empty()
                            && v.presented().map(|p| p.0) == before
                            && (v.renders, v.failures) == renders
                            && !settled,
                    );
                    v.fail = false;
                    v.auto();
                }
                _ => {
                    if !settled {
                        return false;
                    }
                    ck.check(
                        "a new request was presented after the error",
                        v.error.is_empty(),
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    #[allow(clippy::too_many_lines)]
    fn smoke3d(&mut self) {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let s = seen.clone();
        self.then3d(
            "open 3D",
            move |app, _| {
                s.borrow_mut().uploads = super::volume3d::uploads();
                app.act(Act::Mip);
            },
            {
                let s = seen.clone();
                move |app, ck| {
                    let mut seen = s.borrow_mut();
                    seen.reserved = reserved(app);
                    let builds = app.mpr.provider_stats().volumes_built;
                    ck.check("a single volume was built", builds == 1);
                    let Some(w) = win(app) else { return };
                    ck.check("the 3D tab is selected at opening", w.page3d);
                    ck.check(
                        "no slice image was presented when 3D opened",
                        w.presented.is_none(),
                    );
                    seen.volume = w.volume.as_ref().map_or(0, |v| Arc::as_ptr(v) as usize);
                    let Some(v) = w.volume3d.as_ref() else { return };
                    ck.check(
                        "full resolution",
                        v.volume().is_some_and(|d| d.stride == [1; 3]),
                    );
                    ck.check(
                        "verified CT: bone preset",
                        v.settings.transfer.preset == Preset::Bone,
                    );
                    let letters = v.settings.camera.letters();
                    ck.check(
                        "orientation letters R L S I in the front view",
                        letters == ["R", "L", "S", "I"],
                    );
                    ck.check(
                        "a single volume upload",
                        super::volume3d::uploads() == seen.uploads + 1,
                    );
                    ck.num(
                        "yukleme_ms",
                        v.upload_time.map_or(-1.0, |d| d.as_secs_f64() * 1e3),
                    );
                    ck.num("yukleme_bayt", v.volume().map_or(0.0, |d| d.bytes as f64));
                    seen.image = pixels(app);
                    shot(app, ck, "01_kemik_on");
                }
            },
        );
        let s = seen.clone();
        // 12A.9: the turn is judged on the object, not on the window: a thin preset (airway)
        // lights about 1 % of the screen, so a share of all pixels cannot tell its turn. The
        // camera must have changed, the frame on screen must be the new camera's, the object
        // must be visible before and after, and the pixels that changed are measured against
        // the union of the two silhouettes ([`Turned`]). The panel is outside the measured box.
        let start = Rc::new(RefCell::new(None::<(Shot, lean_volume::dvr::Camera)>));
        let from = start.clone();
        self.then3d(
            "rotate",
            move |app, _| {
                let before = Shot::of(app);
                let camera = view(app).map(|v| v.settings.camera);
                *from.borrow_mut() = before.zip(camera);
                // Proof that the check can fail: with this variable set the turn is not made,
                // so the same frame comes back and the two checks below must fail.
                if std::env::var_os("LEAN_SINAMA_DONUS_YOK").is_some() {
                    return;
                }
                if let Some(w) = win(app) {
                    drag(w, PointerButton::Left, (90.0, -40.0));
                }
            },
            move |app, ck| {
                let now = pixels(app);
                let mut seen = s.borrow_mut();
                let part = changed(&seen.image, &now);
                ck.num("donme_degisen_oran", part);
                let after = Shot::of(app);
                let cameras = view(app).map(|v| {
                    (
                        v.settings.camera,
                        v.presented().map(|p| p.0.settings.camera),
                    )
                });
                let start = start.borrow();
                let turned = start
                    .as_ref()
                    .zip(after.as_ref())
                    .map(|((b, _), a)| Turned::of(&b.region(b.middle()), &a.region(a.middle())));
                if let Some(t) = turned {
                    ck.num("donme_onceki_gorunen_oran", t.before);
                    ck.num("donme_sonraki_gorunen_oran", t.after);
                    ck.num("donme_siluet_birlesiminde_degisen_oran", t.changed);
                }
                ck.check(
                    "rotation: the camera changed and the frame of the new camera was presented",
                    start
                        .as_ref()
                        .zip(cameras)
                        .is_some_and(|((_, was), (is, shown))| *was != is && shown == Some(is)),
                );
                ck.check("rotation changed the image", turned.is_some_and(|t| t.ok()));
                seen.image = now;
                shot(app, ck, "02_kemik_oblik");
            },
        );
        self.surfaces3d();
        self.identity3d();
        let s = seen.clone();
        self.then3d(
            "zoom and pan",
            |app, _| {
                if let Some(w) = win(app) {
                    w.cursor = w.image_area.center();
                    w.wheel(240.0);
                    drag(w, PointerButton::Middle, (40.0, 25.0));
                }
            },
            move |app, ck| {
                let Some(v) = view(app) else { return };
                let c = v.settings.camera;
                ck.check("the wheel zoomed", c.zoom > 1.3);
                ck.check("the middle button panned", c.pan != (0.0, 0.0));
                s.borrow_mut().camera = c;
            },
        );
        let s = seen.clone();
        self.then3d(
            "Esc and focus loss",
            move |app, ck| {
                let before = s.borrow().camera;
                let Some(w) = win(app) else { return };
                press_and_move(w, PointerButton::Left, (60.0, 30.0));
                w.key(&Key::Named(winit::keyboard::NamedKey::Escape));
                w.pointer_release(PointerButton::Left);
                ck.check(
                    "Esc undid the drag",
                    w.volume3d
                        .as_ref()
                        .is_some_and(|v| v.settings.camera == before),
                );
                press_and_move(w, PointerButton::Left, (30.0, 0.0));
                w.on_event(WindowEvent::Focused(false), &mut DoubleClick::default());
                let held = w.volume3d.as_ref().map(|v| v.settings.camera);
                w.pointer_motion((w.cursor.0 + 50.0, w.cursor.1));
                ck.check(
                    "losing focus ended the gesture",
                    w.volume3d.as_ref().map(|v| v.settings.camera) == held,
                );
                key(w, "r");
            },
            |app, ck| {
                let Some(v) = view(app) else { return };
                ck.check(
                    "R returned to the start",
                    v.settings.camera == Camera::default()
                        && v.settings.transfer.preset == Preset::Bone,
                );
            },
        );
        self.then3d(
            "view memory",
            |app, ck| {
                let Some(v) = view(app) else { return };
                let first = v.settings;
                v.oblique();
                ck.check(
                    "the Oblique direction turns the camera",
                    v.settings.camera.forward() != first.camera.forward(),
                );
                let mut next = v.settings;
                next.transfer.shift = 40.0;
                next.camera.zoom = 1.7;
                v.set(next);
                v.keep(1);
                v.recall(0);
                ck.check("an empty slot changes nothing", v.settings == next);
                v.settings = first;
                v.recall(1);
                ck.check(
                    "a stored view returns with all of its settings",
                    v.settings == next && v.kept[0].is_none(),
                );
                v.settings = first;
                v.kept = [None; 3];
            },
            |_, _| {},
        );
        for (name, preset, file) in [
            ("damar", Preset::Vessel, "03_damar"),
            ("soft tissue", Preset::SoftTissue, "04_yumusak_doku"),
            ("bright signal", Preset::Bright, "04b_parlak_sinyal"),
            ("medium signal", Preset::Middle, "04c_orta_sinyal"),
        ] {
            let s = seen.clone();
            self.then3d(
                name,
                move |app, _| {
                    if let Some(v) = view(app) {
                        // A DVR preset affects the image only in the volume method (with the
                        // surface method the difference came only from the highlight in the panel).
                        let mut next = v.settings;
                        next.transfer.method = Method::Volume;
                        next.transfer.preset = preset;
                        next.transfer.window = preset.relative().then_some((-200.0, 1000.0));
                        v.set(next);
                    }
                },
                move |app, ck| {
                    let now = pixels(app);
                    let mut seen = s.borrow_mut();
                    ck.check(
                        format!("{file}: the preset changed the image"),
                        changed(&seen.image, &now) > 0.02,
                    );
                    ck.check(
                        format!("{file}: the change is in the image area (outside the panel)"),
                        changed_image(app, &seen.image, &now) > 0.02,
                    );
                    seen.image = now;
                    shot(app, ck, file);
                },
            );
        }
        let s = seen.clone();
        self.then3d(
            "threshold and opacity",
            |app, _| {
                if let Some(v) = view(app) {
                    let mut next = v.settings;
                    next.transfer.preset = Preset::Bone;
                    v.set(next);
                    next.transfer.shift = 300.0;
                    next.transfer.opacity = 0.7;
                    v.set(next);
                }
            },
            move |app, ck| {
                let now = pixels(app);
                let mut seen = s.borrow_mut();
                ck.check(
                    "the threshold changed the image",
                    changed(&seen.image, &now) > 0.005,
                );
                seen.image = now;
                shot(app, ck, "05_esik_degisim");
            },
        );
        // Interactive quality while the button is down, full quality after the pause.
        // 12A: a preset drawn from geometry has no moving quality: the frame while the button is
        // down is the rest frame of the same camera, pixel for pixel.
        let s = seen.clone();
        // 12A.9: three paths, told apart by the frame that is on screen for the moved camera:
        // a persistent model, the full-quality ray search (Shaded Surface without a model: no
        // moving quality since 12A.7) and the volume method (DVR), which keeps its moving quality.
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Path {
            Model,
            Ray,
            Volume,
        }
        let moving = Rc::new(RefCell::new(None::<(Shot, Path, super::volume3d::Key)>));
        let held = moving.clone();
        let mut pressed = false;
        let mut before = None;
        self.push("motion quality", move |app, ck| {
            if !pressed {
                if let Some(w) = win(app) {
                    // Same pose and transfer as the 09I pictures.
                    if let Some(v) = &mut w.volume3d {
                        v.auto();
                        before = Some(v.settings.camera);
                    }
                    press_and_move(w, PointerButton::Left, (45.0, 10.0));
                }
                pressed = true;
                return false;
            }
            // A frame of the moved camera, presented after the press (not the one before it).
            let Some(v) = view(app) else { return false };
            let Some(key) = v.presented().map(|p| p.0) else {
                return false;
            };
            if Some(v.settings.camera) == before || key.settings.camera != v.settings.camera {
                return false;
            }
            let surface = key.settings.transfer.method == lean_volume::dvr::Method::Surface;
            let path = match (key.model, surface) {
                (true, _) => Path::Model,
                (false, true) => Path::Ray,
                (false, false) => Path::Volume,
            };
            // The volume method's frame while the button is down is the interactive one.
            if path == Path::Volume && !key.interactive {
                return false;
            }
            ck.notes.push(format!(
                "motion frame: path {path:?}, size {:?}, interactive {}",
                key.size, key.interactive
            ));
            match path {
                Path::Model => {
                    ck.check(
                        "persistent model: the motion frame while pressed is full size and has no \
                         motion quality",
                        !key.interactive,
                    );
                    shot(app, ck, "12a_hareket_karesi_model");
                }
                Path::Ray => {
                    ck.check(
                        "ray search: the motion frame while pressed is full size and has no \
                         motion quality",
                        !key.interactive,
                    );
                    shot(app, ck, "12a9_hareket_karesi_isin");
                }
                Path::Volume => shot(app, ck, "06_etkilesimli_kalite"),
            }
            *held.borrow_mut() = Shot::of(app).map(|s| (s, path, key));
            if let Some(w) = win(app) {
                w.pointer_release(PointerButton::Left);
            }
            s.borrow_mut().released = Some(Instant::now());
            true
        });
        let s = seen.clone();
        self.then3d(
            "full quality",
            |_, _| {},
            move |app, ck| {
                let after = s
                    .borrow()
                    .released
                    .map_or_else(Default::default, |t| t.elapsed());
                ck.num("tam_kaliteye_donus_ms", after.as_secs_f64() * 1e3);
                let now = Shot::of(app);
                let rest = view(app).and_then(|v| v.presented().map(|p| p.0));
                match &*moving.borrow() {
                    // The frame at rest has the moving frame's key (camera, size, method,
                    // quality, cuts, model) and its pixels.
                    Some((during, path @ (Path::Model | Path::Ray), key)) => {
                        let name = if *path == Path::Model {
                            "persistent model"
                        } else {
                            "ray search"
                        };
                        ck.check(
                            format!(
                                "{name}: the motion frame equals the still frame pixel for \
                                     pixel"
                            ),
                            now.as_ref().is_some_and(|n| n.same(during)),
                        );
                        ck.check(
                            format!(
                                "{name}: motion and still frame have the same size, method and \
                                 quality"
                            ),
                            rest == Some(*key),
                        );
                    }
                    _ => ck.check(
                        "full quality arrives by itself after the wait",
                        after >= SETTLE && view(app).is_some_and(|v| !v.interactive_shown()),
                    ),
                }
                shot(app, ck, "07_tam_kalite");
            },
        );
        // 12A.7: a preset without a model (Airway, ray search) has no moving quality either: the
        // frame while the button is down is the rest frame of the same camera, pixel for pixel.
        let ray = Rc::new(RefCell::new(None::<Shot>));
        let held = ray.clone();
        let mut step = 0;
        self.push("ray search motion frame", move |app, ck| {
            let Some(w) = win(app) else { return false };
            match step {
                0 => {
                    if let Some(v) = &mut w.volume3d {
                        let mut s = v.settings;
                        s.transfer.method = lean_volume::dvr::Method::Surface;
                        s.transfer.surface = lean_volume::dvr::Surface::Airway;
                        v.set(s);
                    }
                    step = 1;
                }
                1 => {
                    if !ready_3d(app) {
                        return false;
                    }
                    if let Some(w) = win(app) {
                        press_and_move(w, PointerButton::Left, (30.0, -8.0));
                    }
                    step = 2;
                }
                _ => {
                    let Some(v) = view(app) else { return false };
                    let Some(k) = v.presented().map(|p| p.0) else {
                        return false;
                    };
                    if k.settings.camera != v.settings.camera {
                        return false;
                    }
                    ck.check(
                        "airways (ray): while pressed full size, full step, no model",
                        !k.interactive && !k.model,
                    );
                    shot(app, ck, "12a7_hava_yolu_hareket");
                    *held.borrow_mut() = Shot::of(app);
                    if let Some(w) = win(app) {
                        w.pointer_release(PointerButton::Left);
                    }
                    return true;
                }
            }
            false
        });
        self.then3d(
            "ray search still frame",
            |_, _| {},
            move |app, ck| {
                let now = Shot::of(app);
                ck.check(
                    "airways (ray): the motion frame equals the still frame pixel for pixel",
                    now.as_ref()
                        .is_some_and(|n| ray.borrow().as_ref().is_some_and(|d| n.same(d))),
                );
                if let Some(n) = &now {
                    ck.num("hava_yolu_dolu_oran", n.lit(n.middle()));
                }
                shot(app, ck, "12a7_hava_yolu_durgun");
                if let Some(v) = win(app).and_then(|w| w.volume3d.as_mut()) {
                    v.auto();
                }
            },
        );
        // 100 camera moves, each on screen before the next.
        let s = seen.clone();
        let mut moves = 0u32;
        let mut frames = 0;
        let mut since = Instant::now();
        self.push("100 camera moves", move |app, ck| {
            let Some(v) = view(app) else { return false };
            let drawn = v.renderer().map_or(0, |r| r.frames());
            if moves == 0 {
                since = Instant::now();
            } else if drawn == frames {
                return false;
            }
            if moves == 100 {
                let seen = s.borrow();
                ck.num("hareket_100_ms", since.elapsed().as_secs_f64() * 1e3);
                ck.check(
                    "no volume upload again in 100 moves",
                    super::volume3d::uploads() == seen.uploads + 1,
                );
                ck.num(
                    "hareket_basina_ek_hacim_yuklemesi",
                    (super::volume3d::uploads() - seen.uploads - 1) as f64 / 100.0,
                );
                return true;
            }
            frames = drawn;
            moves += 1;
            v.turn(3.6, 0.0);
            if let Some(w) = win(app) {
                w.redraw();
            }
            false
        });
        self.tools3d();
        let s = seen.clone();
        let mut phase = 0;
        self.push("MIP and MinIP", move |app, ck| {
            let mut seen = s.borrow_mut();
            let Some(w) = win(app) else { return false };
            match phase {
                0 => {
                    if !w.settled_3d() {
                        return false;
                    }
                    seen.camera = w
                        .volume3d
                        .as_ref()
                        .map_or_else(Default::default, |v| v.settings.camera);
                    w.set_page(false);
                }
                1 => {
                    if !w.settled() {
                        return false;
                    }
                    ck.check(
                        "MIP uses the same Volume",
                        w.volume.as_ref().map_or(0, |v| Arc::as_ptr(v) as usize) == seen.volume,
                    );
                    shot(app, ck, "08_mip_minip_gecis");
                    if let Some(w) = win(app) {
                        w.apply(SlabEvent::SetMode(SlabMode::MinIp));
                    }
                }
                2 => {
                    if !w.settled() {
                        return false;
                    }
                    ck.check(
                        "MinIP was presented",
                        w.presented
                            .as_ref()
                            .is_some_and(|p| p.mode == SlabMode::MinIp),
                    );
                    w.set_page(true);
                }
                _ => {
                    if !w.settled_3d() {
                        return false;
                    }
                    ck.check(
                        "the camera was kept after returning to the tab",
                        w.volume3d
                            .as_ref()
                            .is_some_and(|v| v.settings.camera == seen.camera),
                    );
                    ck.check(
                        "no reload on tab switches",
                        super::volume3d::uploads() == seen.uploads + 1,
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
        let mut opened = false;
        self.push("MPR on the same volume", move |app, ck| {
            if !opened {
                app.act(Act::Mpr);
                opened = true;
                return false;
            }
            if !app.mpr.window.as_ref().is_some_and(|w| w.settled()) {
                return false;
            }
            ck.check(
                "no second volume was built for MPR",
                app.mpr.provider_stats().volumes_built == 1,
            );
            app.mpr.close();
            true
        });
        let mut asked = false;
        self.push("narrow window", move |app, ck| {
            let Some(w) = win(app) else { return false };
            if !asked {
                let _ = w
                    .window
                    .request_inner_size(winit::dpi::LogicalSize::new(640.0, 420.0));
                asked = true;
                return false;
            }
            if w.image_area.width() > 500.0 || !w.settled_3d() {
                return false;
            }
            shot(app, ck, "09_dar_pencere");
            true
        });
        let s = seen.clone();
        let mut phase = 0;
        self.push("series change", move |app, ck| {
            match phase {
                0 => {
                    app.slab.close();
                    ck.check("close: the release queue emptied", released());
                    ck.num("kapanis_sonrasi_gpu_bayt", reserved(app) as f64);
                    app.act(Act::Series(1));
                }
                1 => {
                    if !main_ready(app) {
                        return false;
                    }
                    app.act(Act::Mip);
                }
                _ => {
                    if !ready_3d(app) {
                        return false;
                    }
                    let seen = s.borrow();
                    ck.check(
                        "a new series, a new upload",
                        super::volume3d::uploads() == seen.uploads + 2,
                    );
                    ck.check(
                        "a separate Volume for the new series",
                        win(app).is_some_and(|w| {
                            w.volume.as_ref().map_or(0, |v| Arc::as_ptr(v) as usize) != seen.volume
                        }),
                    );
                    app.slab.close();
                    app.act(Act::Series(0));
                    return true;
                }
            }
            phase += 1;
            false
        });
        let s = seen.clone();
        let mut round = 0u32;
        let mut open = false;
        let mut baseline = None;
        self.push("close and open 10 times", move |app, ck| {
            if !open {
                if !main_ready(app) {
                    return false;
                }
                app.act(Act::Mip);
                open = true;
                return false;
            }
            if !ready_3d(app) {
                return false;
            }
            app.slab.close();
            open = false;
            if !released() {
                ck.check(
                    format!("round {}: the release queue emptied", round + 1),
                    false,
                );
            }
            let left = reserved(app);
            let first = *baseline.get_or_insert(left);
            round += 1;
            if left > first {
                ck.check(
                    format!("round {round}: the GPU allocation did not grow"),
                    false,
                );
            }
            if round < 10 {
                return false;
            }
            ck.num("10_tur_sonu_gpu_bayt", left as f64);
            ck.num("gpu_tepe_bayt", peak(app) as f64);
            ck.check(
                "the GPU allocation is constant after 10 close/open rounds",
                left == first,
            );
            ck.check(
                "every opening is a single upload",
                super::volume3d::uploads() == s.borrow().uploads + 12,
            );
            true
        });
    }

    #[allow(clippy::too_many_lines)]
    /// 12A.8: four fixed cameras of the opening preset, each once its newest picture (the model,
    /// when the preset has one) is on screen; numbers of the image area for the report.
    /// 12A.9: who owns the volume after the 3D window closes, in one process. While the study is
    /// open the provider's cache keeps the last volume (09F: one volume, released when memory is
    /// needed or the study closes): a valid owner. The run proves that it is the only one (its
    /// `Arc` has one owner once the release queue is empty), that ten open/close cycles build no
    /// second volume and leave no more memory behind than the first, that a close during the
    /// setup ends the same way, that a volume shared with an open MPR window stays with it, and
    /// that closing the study returns the reservation to zero. Every wait has a deadline; a
    /// deadline passed fails the step with what was still held.
    fn cycles3d(&mut self) {
        const CYCLES: usize = 10;
        const DEADLINE: Duration = Duration::from_secs(20);
        fn volume_bytes(app: &App) -> u64 {
            app.reserved_by_class()
                .iter()
                .filter(|(class, _)| class == "Volume")
                .map(|(_, b)| *b)
                .sum()
        }
        /// The 3D view and its workers are gone: only the cache owns the volume.
        fn cache_only(app: &App) -> bool {
            lean_mpr::reaper::pending() == 0 && app.mpr.cached_owners() == [1]
        }
        fn modelled(app: &mut App) -> bool {
            ready_3d(app)
                && view(app).is_some_and(|v| {
                    v.models.failure().is_some() || v.presented().is_some_and(|p| p.0.model)
                })
        }
        fn held(app: &App, ck: &mut Report, name: &str) {
            ck.notes.push(format!(
                "{name}: volume {} B, cache owners {:?}, release queue {}",
                volume_bytes(app),
                app.mpr.cached_owners(),
                lean_mpr::reaper::pending()
            ));
        }
        let mut phase = 0usize;
        let mut cycle = 0usize;
        let mut at = Instant::now();
        let mut one = 0u64;
        let mut gpu_after: Vec<u64> = Vec::new();
        let mut ram_after: Vec<u64> = Vec::new();
        let mut volume_after: Vec<u64> = Vec::new();
        self.push("3D open/close cycles", move |app, ck| {
            let late = at.elapsed() > DEADLINE;
            match phase {
                0 => {
                    at = Instant::now();
                    app.act(Act::Mip);
                    phase = 1;
                }
                1 => {
                    if !modelled(app) {
                        if late {
                            ck.check("cycle: 3D ready in time", false);
                            return true;
                        }
                        return false;
                    }
                    one = volume_bytes(app);
                    app.slab.close();
                    at = Instant::now();
                    phase = 2;
                }
                2 => {
                    if !cache_only(app) {
                        if late {
                            held(app, ck, "cycle timeout");
                            ck.check("cycle: after closing only the cache is an owner", false);
                            return true;
                        }
                        return false;
                    }
                    gpu_after.push(reserved(app));
                    ram_after.push(app.reserved());
                    volume_after.push(volume_bytes(app));
                    cycle += 1;
                    if cycle < CYCLES {
                        phase = 0;
                        return false;
                    }
                    let p = app.mpr.provider_stats();
                    ck.num("dongu_sayisi", cycle as f64);
                    ck.num("tek_hacim_bayt", one as f64);
                    ck.num("dongu_ilk_kalan_ram_bayt", ram_after[0] as f64);
                    ck.num("dongu_son_kalan_ram_bayt", ram_after[CYCLES - 1] as f64);
                    ck.num("dongu_ilk_kalan_gpu_bayt", gpu_after[0] as f64);
                    ck.num("dongu_son_kalan_gpu_bayt", gpu_after[CYCLES - 1] as f64);
                    ck.num("dongu_hacim_kurulumu", p.volumes_built as f64);
                    ck.num("dongu_onbellek_isabeti", p.cache_hits as f64);
                    ck.check("while open there is a single volume reservation", one > 0);
                    ck.check(
                        "10 cycles: after every close only the single volume in the cache remained",
                        volume_after.iter().all(|b| *b == one),
                    );
                    ck.check(
                        "10 cycles: the volume was built once, the later ones came from the cache",
                        p.volumes_built == 1 && p.cache_hits >= CYCLES as u64 - 1,
                    );
                    ck.check(
                        "10 cycles: the remaining RAM does not accumulate",
                        ram_after.iter().all(|b| *b <= ram_after[0]),
                    );
                    ck.check(
                        "10 cycles: the remaining GPU memory does not accumulate",
                        gpu_after.iter().all(|b| *b <= gpu_after[0]),
                    );
                    phase = 3;
                }
                // Early close: on the tick after the window was asked for.
                3 => {
                    app.act(Act::Mip);
                    phase = 4;
                }
                4 => {
                    ck.check("early close: the view was not ready yet", !modelled(app));
                    app.slab.close();
                    at = Instant::now();
                    phase = 5;
                }
                5 => {
                    if !cache_only(app) {
                        if late {
                            held(app, ck, "early close timeout");
                            ck.check("early close: only the cache is an owner", false);
                            return true;
                        }
                        return false;
                    }
                    ck.num("erken_kapatma_birakma_ms", at.elapsed().as_secs_f64() * 1e3);
                    ck.check("early close: only the cache is an owner", true);
                    ck.check(
                        "early close: a single volume, RAM and GPU did not accumulate",
                        volume_bytes(app) == one
                            && app.reserved() <= ram_after[0]
                            && reserved(app) <= gpu_after[0],
                    );
                    app.act(Act::Mpr);
                    at = Instant::now();
                    phase = 6;
                }
                // Shared volume: MPR first, then 3D; closing 3D leaves the MPR's volume.
                6 => {
                    if !app.mpr.window.as_ref().is_some_and(|w| w.settled()) {
                        if late {
                            ck.check("sharing: MPR ready in time", false);
                            return true;
                        }
                        return false;
                    }
                    app.act(Act::Mip);
                    at = Instant::now();
                    phase = 7;
                }
                7 => {
                    if !modelled(app) {
                        if late {
                            ck.check("sharing: 3D ready in time", false);
                            return true;
                        }
                        return false;
                    }
                    ck.check(
                        "sharing: MPR and 3D use the same single volume",
                        app.mpr.is_open() && volume_bytes(app) == one,
                    );
                    app.slab.close();
                    at = Instant::now();
                    phase = 8;
                }
                8 => {
                    if lean_mpr::reaper::pending() > 0 {
                        if late {
                            ck.check("sharing: the release queue emptied in time", false);
                            return true;
                        }
                        return false;
                    }
                    let owners = app.mpr.cached_owners();
                    ck.notes
                        .push(format!("3D closed, MPR open: cache owners {owners:?}"));
                    ck.check(
                        "sharing: 3D closed, the volume stays with the open MPR",
                        app.mpr.is_open()
                            && volume_bytes(app) == one
                            && owners.len() == 1
                            && owners[0] > 1,
                    );
                    app.mpr.close();
                    at = Instant::now();
                    phase = 9;
                }
                9 => {
                    if !cache_only(app) {
                        if late {
                            held(app, ck, "sharing timeout");
                            ck.check(
                                "sharing: when MPR closes too, only the cache is an owner",
                                false,
                            );
                            return true;
                        }
                        return false;
                    }
                    ck.check(
                        "sharing: when MPR closes too, only the cache is an owner",
                        true,
                    );
                    // The study closes: the cache lets go of its volume.
                    app.close_study();
                    at = Instant::now();
                    phase = 10;
                }
                _ => {
                    if lean_mpr::reaper::pending() > 0 || volume_bytes(app) > 0 {
                        if late {
                            held(app, ck, "study close timeout");
                            ck.check(
                                "the volume reservation is zero when the study closes",
                                false,
                            );
                            return true;
                        }
                        return false;
                    }
                    ck.num(
                        "tetkik_kapanisi_birakma_ms",
                        at.elapsed().as_secs_f64() * 1e3,
                    );
                    ck.check("the volume reservation is zero when the study closes", true);
                    return true;
                }
            }
            false
        });
    }

    fn views3d(&mut self) {
        let views: [(&str, View, (f64, f64)); 4] = [
            ("on", View::Anterior, (0.0, 0.0)),
            ("arka", View::Posterior, (0.0, 0.0)),
            ("yan", View::Left, (0.0, 0.0)),
            ("oblik", View::Anterior, (35.0, -20.0)),
        ];
        let mut phase = 0usize;
        let mut at = Instant::now();
        self.push("3D views", move |app, ck| {
            if phase == 0 {
                at = Instant::now();
                app.act(Act::Mip);
                phase = 1;
                return false;
            }
            if view(app).is_some_and(|v| v.failure().is_some()) {
                ck.check("3D was built", false);
                return true;
            }
            if !ready_3d(app) {
                return false;
            }
            let Some(v) = view(app) else { return false };
            let modelled = !v.geometry
                || !lean_volume::mesh::persistent(v.settings.transfer.surface)
                || v.models.failure().is_some()
                || v.presented().is_some_and(|p| p.0.model);
            if !modelled {
                return false;
            }
            if phase == 1 {
                ck.num("hazir_ms", at.elapsed().as_secs_f64() * 1e3);
                if let Some(s) = v.model_status() {
                    ck.notes.push(s);
                }
                if let Some(t) = v.models.build_time {
                    ck.num("model_kurma_ms", t.as_secs_f64() * 1e3);
                }
            }
            if phase > 1 {
                let (name, _, _) = views[phase - 2];
                super::check::shot(app, ck, name);
                if let Some(px) = Shot::of(app).map(|s| s.region(s.image)) {
                    let lit: Vec<&[u8; 3]> = px
                        .iter()
                        .filter(|p| p[0].max(p[1]).max(p[2]) > 12)
                        .collect();
                    let n = lit.len().max(1) as f64;
                    let clipped = lit
                        .iter()
                        .filter(|p| p[0].max(p[1]).max(p[2]) >= 250)
                        .count();
                    let luma: f64 = lit
                        .iter()
                        .map(|p| {
                            0.2126 * f64::from(p[0])
                                + 0.7152 * f64::from(p[1])
                                + 0.0722 * f64::from(p[2])
                        })
                        .sum::<f64>()
                        / n;
                    ck.num(&format!("{name}_kirpik_yuzde"), clipped as f64 * 100.0 / n);
                    ck.num(&format!("{name}_parlaklik"), luma);
                    ck.num(&format!("{name}_dolu_piksel"), lit.len() as f64);
                }
            }
            if phase - 1 == views.len() {
                if let Some(v) = view(app) {
                    ck.num("model_insasi", v.models.builds as f64);
                    ck.num("model_isi_suruyor", f64::from(u8::from(v.models.busy())));
                }
                app.slab.close();
                ck.check("close: the release queue emptied", released());
                ck.num("kapanis_sonrasi_gpu_bayt", reserved(app) as f64);
                return true;
            }
            let (_, look, turn) = views[phase - 1];
            if let Some(v) = win(app).and_then(|w| w.volume3d.as_mut()) {
                v.look(look);
                if turn != (0.0, 0.0) {
                    v.turn(turn.0, turn.1);
                }
            }
            phase += 1;
            false
        });
    }

    fn bench3d(&mut self) {
        let mut phase = 0;
        let mut at = Instant::now();
        let mut uploads = 0;
        let mut waits: Vec<f64> = Vec::new();
        let mut first = false;
        // 12A: counters before the moves: model builds, geometry uploads, volume uploads, hits.
        let mut before = (0u64, (0u64, 0u64), 0u64, 0u64);
        let mut modelled = 0usize;
        let mut full = 0usize;
        let mut cameras: Vec<lean_volume::dvr::Camera> = Vec::new();
        let mut uniforms = 0u64;
        self.push("3D measurement", move |app, ck| {
            match phase {
                0 => {
                    uploads = super::volume3d::uploads();
                    at = Instant::now();
                    app.act(Act::Mip);
                }
                1 => {
                    if view(app).is_some_and(|v| v.failure().is_some()) {
                        ck.check("3D was built", false);
                        return true;
                    }
                    if !ready_3d(app) {
                        return false;
                    }
                    if !first {
                        first = true;
                        ck.num("ilk_3b_goruntu_ms", at.elapsed().as_secs_f64() * 1e3);
                    }
                    // 12A: a preset drawn from geometry waits for its model (or its failure).
                    let Some(v) = view(app) else { return false };
                    let surface = v.settings.transfer.surface;
                    let wants = v.geometry
                        && v.settings.transfer.method == lean_volume::dvr::Method::Surface
                        && lean_volume::mesh::persistent(surface);
                    if wants {
                        if v.models.failure().is_some() {
                            ck.notes.push(format!(
                                "the model could not be built: {:?}",
                                v.models.failure()
                            ));
                        } else if !v.presented().is_some_and(|p| p.0.model) {
                            return false;
                        } else {
                            ck.num("ilk_model_goruntu_ms", at.elapsed().as_secs_f64() * 1e3);
                            ck.num(
                                "model_insa_ms",
                                v.models.build_time.map_or(-1.0, |d| d.as_secs_f64() * 1e3),
                            );
                            if let Some(key) = v.presented().and_then(|p| p.0.model_key)
                                && let Some((t, n, b)) = v.models.size_of(key)
                            {
                                ck.num("model_ucgen", t as f64);
                                ck.num("model_kose", n as f64);
                                ck.num("model_gpu_bayt", b as f64);
                            }
                        }
                    }
                    ck.notes.push(format!(
                        "surface {surface:?}, method {:?}, persistent geometry {wants}",
                        v.settings.transfer.method
                    ));
                    before = (
                        v.models.builds,
                        super::volume3d::geometry_uploads(),
                        super::volume3d::uploads(),
                        v.models.hits,
                    );
                    uniforms = v.renders;
                    let Some(w) = win(app) else { return false };
                    let size = w.window.inner_size();
                    ck.num(
                        "hacim_hazirlama_ms",
                        w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * 1000.0),
                    );
                    let Some(v) = &w.volume3d else { return false };
                    ck.num(
                        "yukleme_ms",
                        v.upload_time.map_or(-1.0, |d| d.as_secs_f64() * 1e3),
                    );
                    // 12A.7: the two overlapping parts of the load, and the device waits inside the
                    // volume upload (part of the first, not added to it).
                    if let Some([volume, compiled]) = v.load_times {
                        ck.num("yukleme_hacim_ms", volume.as_secs_f64() * 1e3);
                        ck.num("yukleme_pipeline_ms", compiled.as_secs_f64() * 1e3);
                    }
                    ck.num(
                        "yukleme_hacim_bekleme_ms",
                        super::volume3d::upload_wait_us() as f64 / 1e3,
                    );
                    if let Some(d) = v.volume() {
                        ck.num("yukleme_bayt", d.bytes as f64);
                        ck.notes.push(format!(
                            "window {}×{}, full frame {:?}, source texture {:?}, step {:?}",
                            size.width,
                            size.height,
                            v.presented().map(|p| p.0.size),
                            d.texels.size,
                            d.stride
                        ));
                        if d.stride != [1; 3] {
                            shot(app, ck, "08_onizleme_uyarisi");
                        }
                    }
                    // A held drag keeps the moving quality; each move waits for its own present.
                    if let Some(w) = win(app) {
                        press_and_move(w, PointerButton::Left, (0.0, 0.0));
                    }
                    at = Instant::now();
                }
                2 => {
                    let Some(w) = win(app) else { return false };
                    let Some(v) = &mut w.volume3d else {
                        return false;
                    };
                    let shown = v.presented().map(|p| p.0);
                    if shown.is_none_or(|k| k.settings.camera != v.settings.camera) {
                        return false;
                    }
                    // 12A.7: every presented camera counts; full frames are the ones at rest size,
                    // step and smoothing (model or ray search).
                    waits.push(at.elapsed().as_secs_f64() * 1e3);
                    modelled += usize::from(shown.is_some_and(|k| k.model && !k.interactive));
                    full += usize::from(shown.is_some_and(|k| !k.interactive));
                    if let Some(k) = shown
                        && cameras.last() != Some(&k.settings.camera)
                    {
                        cameras.push(k.settings.camera);
                    }
                    if waits.len() <= 100 {
                        if waits.len() == 1 {
                            ck.notes
                                .push(format!("motion frame {:?}", shown.map(|k| k.size)));
                        }
                        v.turn(3.6, 0.0);
                        at = Instant::now();
                        w.redraw();
                        return false;
                    }
                    waits.remove(0);
                    waits.sort_by(f64::total_cmp);
                    ck.num("girdi_sunum_p50_ms", waits[50]);
                    ck.num("girdi_sunum_p95_ms", waits[95]);
                    ck.num("girdi_sunum_p99_ms", waits[99]);
                    let after = (
                        v.models.builds,
                        super::volume3d::geometry_uploads(),
                        super::volume3d::uploads(),
                        v.models.hits,
                    );
                    ck.num("hareket_model_insasi", (after.0 - before.0) as f64);
                    ck.num("hareket_geometri_yukleme", (after.1.0 - before.1.0) as f64);
                    ck.num("hareket_geometri_bayt", (after.1.1 - before.1.1) as f64);
                    ck.num("hareket_hacim_yukleme", (after.2 - before.2) as f64);
                    ck.num("hareket_model_isabet", (after.3 - before.3) as f64);
                    ck.num("hareket_tam_kalite_model_kare", modelled as f64);
                    ck.num("hareket_tam_kare", full as f64);
                    ck.num("hareket_farkli_kamera", cameras.len() as f64);
                    ck.num("hareket_kare_gonderimi", (v.renders - uniforms) as f64);
                    if v.settings.transfer.method == lean_volume::dvr::Method::Surface {
                        ck.check(
                            "Shaded Surface motion frames have still quality (full size, step, \
                             smoothing)",
                            full == waits.len() + 1,
                        );
                    }
                    if v.presented().is_some_and(|p| p.0.model) {
                        ck.check(
                            "100 camera moves: 0 model builds, 0 geometry and 0 volume uploads",
                            after.0 == before.0 && after.1 == before.1 && after.2 == before.2,
                        );
                        ck.check(
                            "motion frames have still quality (model, full size)",
                            modelled == waits.len() + 1,
                        );
                    }
                    w.pointer_release(PointerButton::Left);
                    at = Instant::now();
                }
                3 => {
                    if !ready_3d(app) {
                        return false;
                    }
                    ck.num("durustan_tam_kareye_ms", at.elapsed().as_secs_f64() * 1e3);
                    let Some(v) = view(app) else { return false };
                    let full = v.presented().map_or((0, 0), |p| p.0.size);
                    let model = v.presented().is_some_and(|p| p.0.model);
                    let mut rows =
                        vec![("hareket", true, 100u32, false), ("tam", false, 20, false)];
                    if model {
                        rows.push(("model", false, 100, true));
                    }
                    for (name, interactive, count, model) in rows {
                        let side = full.0.max(full.1).min(if interactive { 720 } else { 2048 });
                        let mut ms: Vec<f64> = (0..count)
                            .filter_map(|i| v.bench(side, interactive, 3.6 * f64::from(i), model))
                            .map(|d| d.as_secs_f64() * 1e3)
                            .collect();
                        ms.sort_by(f64::total_cmp);
                        ck.check(
                            format!("{name}: {count} frames were drawn"),
                            ms.len() == count as usize,
                        );
                        if !ms.is_empty() {
                            ck.num(
                                &format!("ekran_disi_{name}_{side}kare_p50_ms"),
                                ms[ms.len() / 2],
                            );
                            ck.num(
                                &format!("ekran_disi_{name}_{side}kare_p95_ms"),
                                ms[ms.len() * 95 / 100],
                            );
                            ck.num(
                                &format!("ekran_disi_{name}_{side}kare_p99_ms"),
                                ms[(ms.len() * 99 / 100).min(ms.len() - 1)],
                            );
                        }
                    }
                }
                4 => {
                    if !ready_3d(app) {
                        return false;
                    }
                    ck.num("yontma_oncesi_gpu_bayt", reserved(app) as f64);
                    ck.num("yontma_oncesi_ayrilan_bayt", app.reserved() as f64);
                    let Some(w) = win(app) else { return false };
                    w.set_modifiers(false, false, true);
                    at = Instant::now();
                    outline(w, CUT.0, CUT.1, true);
                    w.set_modifiers(false, false, false);
                    w.redraw();
                }
                _ => {
                    if !ready_3d(app) {
                        return false;
                    }
                    ck.num("yontma_sunum_ms", at.elapsed().as_secs_f64() * 1e3);
                    ck.num("yontma_sonrasi_gpu_bayt", reserved(app) as f64);
                    ck.num("yontma_sonrasi_ayrilan_bayt", app.reserved() as f64);
                    if let Some(v) = view(app) {
                        ck.check("the cut was applied", v.cuts() == 1);
                        ck.num("maske_yazilan_bayt", v.mask_bytes() as f64);
                    }
                    ck.num(
                        "kamera_hareketi_ek_yukleme",
                        (super::volume3d::uploads() - uploads - 1) as f64,
                    );
                    ck.num("gpu_tepe_bayt", peak(app) as f64);
                    if let Some(g) = &app.slab.gpu {
                        ck.num("model_havuzu_tepe_bayt", g.stats().model_peak as f64);
                    }
                    if let Some(v) = view(app) {
                        ck.num("toplam_model_insasi", v.models.builds as f64);
                        ck.num("toplam_model_isabeti", v.models.hits as f64);
                    }
                    ck.num(
                        "geometri_yukleme_bayt",
                        super::volume3d::geometry_uploads().1 as f64,
                    );
                    app.slab.close();
                    ck.check("close: the release queue emptied", released());
                    ck.num("kapanis_sonrasi_gpu_bayt", reserved(app) as f64);
                    return true;
                }
            }
            phase += 1;
            false
        });
        // The volume is given back on a background thread once the study is closed; leaks are
        // counted after that.
        let mut since = None;
        self.push("study close", move |app, _| {
            let began = since.get_or_insert_with(|| {
                app.close_study();
                Instant::now()
            });
            began.elapsed() > Duration::from_secs(3)
        });
    }
}

/// 12A.9: the slab step along the current view (mm): the unit of the thickness and position
/// gestures. NaN without a volume.
fn slab_step(w: &SlabWindow) -> f64 {
    w.volume3d.as_ref().map_or(f64::NAN, |v| {
        v.volume()
            .map_or(f64::NAN, |d| d.grid.step_along(v.settings.camera.forward()))
    })
}

#[cfg(test)]
mod tests {
    use super::Turned;

    /// A 100 × 100 box with a bar of `width` columns starting at column `x`.
    fn bar(x: usize, width: usize, value: u8) -> Vec<[u8; 3]> {
        (0..100 * 100)
            .map(|i| {
                if (x..x + width).contains(&(i % 100)) {
                    [value; 3]
                } else {
                    [0; 3]
                }
            })
            .collect()
    }

    /// 12A.9: the turn measure fails the frames that must not pass.
    #[test]
    fn a_turn_needs_a_visible_object_that_changed() {
        // A thin object (1 % of the box) that moved: passes, although 2 % of the box changed.
        let thin = Turned::of(&bar(40, 1, 200), &bar(41, 1, 200));
        assert!(thin.ok(), "{thin:?}");
        assert!((thin.changed - 1.0).abs() < 1e-9 && thin.before < 0.02);
        // The same frame again (a stale frame, a camera that did not move): fails.
        let same = Turned::of(&bar(40, 1, 200), &bar(40, 1, 200));
        assert!(!same.ok() && same.changed == 0.0, "{same:?}");
        // A black frame before or after: fails.
        assert!(!Turned::of(&bar(40, 3, 200), &bar(0, 0, 0)).ok());
        assert!(!Turned::of(&bar(0, 0, 0), &bar(0, 0, 0)).ok());
        // A large object of which a sliver changed (3 of 60 columns): fails.
        let sliver = Turned::of(&bar(20, 60, 200), &bar(23, 60, 200));
        assert!(!sliver.ok(), "{sliver:?}");
        assert!((sliver.changed - 6.0 / 63.0).abs() < 1e-9);
        // Sizes that do not match (no capture): fails.
        assert!(!Turned::of(&bar(40, 1, 200)[..50], &bar(41, 1, 200)).ok());
    }
}
