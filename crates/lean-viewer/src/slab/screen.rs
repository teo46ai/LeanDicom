//! Smoke steps for what the draw target really contains (Gray8 value and screen position) and the
//! named screenshots. `capture` renders the same composition into an off-screen target: it is not
//! proof of what a present showed on the monitor.

use lean_mpr::window::{Voi, gray8};
use winit::dpi::LogicalSize;
use winit::keyboard::{Key, NamedKey};

use super::SlabWindow;
use super::check::{Report, SlabCheck, center, mr, settled, win};
use super::faults::open;
use super::state::{PointerButton, SlabEvent, SlabMode, SlabThickness};
use crate::app::Act;
use crate::demo::support::Synth;

/// Left quarter is padding.
fn padded(s: &mut Synth, side: usize, k: usize) {
    mr(s, side, k);
    let words: Vec<u8> = (0..side * side)
        .flat_map(|i| {
            let (x, y) = (i % side, i / side);
            let v = if x < side / 4 {
                4095
            } else {
                x * 7 + y * 3 + k * 11
            };
            (v as u16).to_le_bytes()
        })
        .collect();
    s.us(0x0028, 0x0120, 4095).pixel_ow(words);
}

fn monochrome1(s: &mut Synth, side: usize, k: usize) {
    padded(s, side, k);
    s.remove(0x0028, 0x0004).cs(0x0028, 0x0004, "MONOCHROME1");
}

/// Compares captured pixels with the fixture's own formula at positions derived here from the image
/// area, the pixel spacing and the aspect ratio.
fn screen_pixels(w: &mut SlabWindow, ck: &mut Report, what: &str, inverted: bool) {
    let Some(wl) = w.window_of_shown() else {
        return ck.check(format!("{what}: window"), false);
    };
    let mode = w.slab.as_ref().map(|s| s.snapshot().active_mode);
    let area = w.image_area;
    let k = w.window.scale_factor() * f64::from(w.ctx.zoom_factor());
    let Ok((width, height, rgba)) = w.capture() else {
        return ck.check(format!("{what}: capture"), false);
    };
    let (side, slices, sx, sy) = (64usize, 24usize, 0.5, 0.8);
    let scale = (area.width() / (side as f64 * sx)).min(area.height() / (side as f64 * sy));
    let (w_px, h_px) = (side as f64 * sx * scale, side as f64 * sy * scale);
    let (left, top) = (
        area.x0 + (area.width() - w_px) / 2.0,
        area.y0 + (area.height() - h_px) / 2.0,
    );
    let slice = if mode == Some(SlabMode::MinIp) {
        0
    } else {
        slices - 1
    };
    let voi = Voi {
        center: wl.level(),
        width: wl.width(),
        invert: false,
    };
    let (mut wrong, mut seen, mut blank, mut first) = (0, 0, 0, None);
    for y in (14..52).step_by(4) {
        for x in (6..58).step_by(3) {
            let at = (
                ((left + (x as f64 + 0.5) * sx * scale) * k) as usize,
                ((top + (y as f64 + 0.5) * sy * scale) * k) as usize,
            );
            if at.0 >= width as usize || at.1 >= height as usize {
                continue;
            }
            let got = rgba[(at.1 * width as usize + at.0) * 4];
            let want = if x < side / 4 {
                blank += 1;
                0
            } else {
                let g = gray8((x * 7 + y * 3 + slice * 11) as f64, voi);
                if inverted { 255 - g } else { g }
            };
            seen += 1;
            if got != want {
                wrong += 1;
                first.get_or_insert((x, y, got, want));
            }
        }
    }
    ck.check(
        format!(
            "{what}: screen gray value and position ({seen} points, {blank} padding, {wrong} \
             differences, {first:?})"
        ),
        seen > 100 && blank > 10 && wrong == 0,
    );
}

fn capture_png(w: &mut SlabWindow, ck: &mut Report, name: &str) {
    let Some(dir) = ck.shots.clone() else { return };
    let ok = w.capture().is_ok_and(|(width, height, rgba)| {
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join(format!("{name}.png")),
            crate::smoke::png(width, height, &rgba),
        )
        .is_ok()
    });
    ck.check(format!("screenshot {name}"), ok);
}

impl SlabCheck {
    pub(super) fn screen(&mut self) {
        self.pixels("MONOCHROME2 + padding", padded, false);
        self.pixels("MONOCHROME1 + padding", monochrome1, true);
        self.named_shots();
    }

    fn pixels(&mut self, what: &'static str, shape: fn(&mut Synth, usize, usize), inverted: bool) {
        let mut dir = None;
        let (mut step, mut phase) = (0, 0);
        self.push("screen pixels", move |app, ck| {
            if !open(app, ck, &mut step, &mut dir, shape) {
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !w.settled() {
                return false;
            }
            match phase {
                0 => {
                    w.apply(SlabEvent::SetThickness(SlabThickness::Full));
                    phase = 1;
                    false
                }
                1 => {
                    screen_pixels(w, ck, &format!("{what} MIP"), inverted);
                    w.apply(SlabEvent::SetMode(SlabMode::MinIp));
                    phase = 2;
                    false
                }
                2 => {
                    w.apply(SlabEvent::SetThickness(SlabThickness::Full));
                    phase = 3;
                    false
                }
                _ => {
                    screen_pixels(w, ck, &format!("{what} MinIP"), inverted);
                    app.slab.close();
                    true
                }
            }
        });
    }

    fn named_shots(&mut self) {
        let mut dir = None;
        let (mut step, mut phase) = (0, 0);
        self.push("named screenshots", move |app, ck| {
            if ck.shots.is_none() {
                return true;
            }
            if !open(app, ck, &mut step, &mut dir, mr) || !settled(app) {
                return false;
            }
            let Some(w) = win(app) else { return false };
            phase += 1;
            match phase {
                1 => capture_png(w, ck, "merkez_20mm"),
                2 => w.key(&Key::Named(NamedKey::End)),
                3 => {
                    capture_png(w, ck, "uc_20mm_sinirda");
                    w.apply(SlabEvent::SetThickness(SlabThickness::OneSlice));
                }
                4 => {
                    capture_png(w, ck, "uc_1_kesit");
                    w.apply(SlabEvent::SetThickness(SlabThickness::Full));
                }
                5 => {
                    capture_png(w, ck, "tum_hacim");
                    w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(20.0)));
                    w.apply(SlabEvent::SetFreeRotation(true));
                    let from = center(w);
                    w.cursor = from;
                    w.pointer_press(PointerButton::Left, false);
                    w.pointer_motion((from.0 + 70.0, from.1 + 20.0));
                    w.pointer_release(PointerButton::Left);
                }
                6 => {
                    capture_png(w, ck, "egik_20mm");
                    w.act(super::paint::Act::Orientation(
                        super::state::AnatomicalAxis::Axial,
                    ));
                    let _ = w.window.request_inner_size(LogicalSize::new(640.0, 420.0));
                }
                7 => {
                    capture_png(w, ck, "dar_640x420");
                    let _ = w.window.request_inner_size(LogicalSize::new(1366.0, 768.0));
                }
                8 => {
                    capture_png(w, ck, "boyut_1366x768");
                    let _ = w
                        .window
                        .request_inner_size(LogicalSize::new(1900.0, 1000.0));
                }
                9 => {
                    capture_png(w, ck, "genis_1900x1000");
                    let _ = w.window.request_inner_size(LogicalSize::new(1366.0, 768.0));
                    // Simulated scale: the interface zoom, not the operating system's DPI.
                    w.ctx.set_zoom_factor(1.75);
                }
                10 => w.redraw(),
                11 => {
                    capture_png(w, ck, "olcek_175_benzetim");
                    w.ctx.set_zoom_factor(1.0);
                    app.act(Act::Mpr);
                }
                _ => {
                    let Some(mpr) = app.mpr.window.as_deref_mut() else {
                        return false;
                    };
                    if !mpr.settled() {
                        return false;
                    }
                    let ok = mpr.capture().is_ok_and(|(width, height, rgba)| {
                        ck.shots.as_ref().is_some_and(|d| {
                            std::fs::write(
                                d.join("mpr_ve_slab_mpr.png"),
                                crate::smoke::png(width, height, &rgba),
                            )
                            .is_ok()
                        })
                    });
                    ck.check("screenshot mpr_ve_slab_mpr", ok);
                    if let Some(w) = win(app) {
                        capture_png(w, ck, "mpr_ve_slab_mip");
                    }
                    app.mpr.close();
                    app.slab.close();
                    return true;
                }
            }
            false
        });
    }
}
