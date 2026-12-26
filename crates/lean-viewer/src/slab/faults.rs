//! Smoke steps for presentation failures, late input and blank projections (part of `--slab-smoke`).

use super::SlabMode;
use winit::keyboard::{Key, NamedKey};

use super::SlabWindow;
use super::check::{Report, SlabCheck, center, main_ready, settled, win};
use super::state::{
    AnatomicalAxis, PointerButton, SlabEvent, SlabSnapshot, SlabThickness, WindowPreset,
};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::demo::support::Synth;
use crate::fixture::SeriesSpec;
use lean_mpr::plane::Geo;

fn snapshot(w: &SlabWindow) -> Option<SlabSnapshot> {
    w.slab.as_ref().map(super::SlabState::snapshot)
}

/// An MR series whose every pixel is padding.
fn all_padding(s: &mut Synth, side: usize, _k: usize) {
    s.remove(0x0008, 0x0060)
        .cs(0x0008, 0x0060, "MR")
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .us(0x0028, 0x0120, 0)
        .pixel_ow(vec![0; side * side * 2]);
}

/// Opens one synthetic series and its MIP window. `step` is the closure's own counter.
pub(super) fn open(
    app: &mut App,
    ck: &mut Report,
    step: &mut u32,
    dir: &mut Option<DemoDir>,
    shape: fn(&mut Synth, usize, usize),
) -> bool {
    match *step {
        0 => {
            app.close_study();
            let made = DemoDir::empty("lean-viewer-slab").and_then(|mut d| {
                SeriesSpec {
                    shape: Some(shape),
                    spacing: (0.8, 0.5),
                    ..SeriesSpec::axial(1, 1, 24, 64)
                }
                .write(&mut d, "", 1)?;
                Ok(d)
            });
            let Ok(d) = made else {
                ck.check("presentation fixture", false);
                return false;
            };
            app.path_text = d.path().display().to_string();
            *dir = Some(d);
            app.act(Act::OpenPath);
            *step = 1;
            false
        }
        1 => {
            if main_ready(app) {
                app.act(Act::Mip);
                *step = 2;
            }
            false
        }
        _ => true,
    }
}

impl SlabCheck {
    pub(super) fn faults(&mut self) {
        self.upload_failures();
        self.first_upload_failure();
        self.present_timeouts();
        self.zero_size();
        self.late_contrast();
        self.second_button();
        self.blank_contrast();
        self.rotation_bounds();
        self.source_reuse();
    }

    /// A full-volume slab does not depend on the position: moving it asks for nothing new. A
    /// sliding slab does. Both images are compared with a fresh projection.
    fn source_reuse(&mut self) {
        let mut dir = None;
        let (mut step, mut phase) = (0, 0);
        let mut requests = 0;
        self.push("same source range", move |app, ck| {
            if !open(app, ck, &mut step, &mut dir, super::check::mr) {
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !w.settled() {
                return false;
            }
            let wheel = |w: &mut SlabWindow| {
                w.cursor = w.image_area.center();
                w.wheel(-120.0);
            };
            let now = w.stats.requests;
            match phase {
                0 => {
                    w.apply(SlabEvent::SetThickness(SlabThickness::Full));
                }
                1 => {
                    requests = now;
                    wheel(w);
                }
                2 => {
                    ck.check(
                        "whole volume: a position change produces no new request",
                        now == requests,
                    );
                    super::check::pixels_match(app, ck, "whole volume, new position");
                    let Some(w) = win(app) else { return false };
                    w.apply(SlabEvent::SetMode(SlabMode::MinIp));
                    w.apply(SlabEvent::SetThickness(SlabThickness::Full));
                }
                3 => {
                    ck.check("a mode change recomputes", now > requests);
                    super::check::pixels_match(app, ck, "MinIP whole volume");
                    let Some(w) = win(app) else { return false };
                    w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(4.0)));
                }
                4 => {
                    requests = now;
                    // Back towards the start: the walk above stopped at the last slice.
                    w.cursor = w.image_area.center();
                    w.wheel(120.0);
                }
                _ => {
                    ck.check(
                        "sliding slab: a position change recomputes",
                        now == requests + 1,
                    );
                    super::check::pixels_match(app, ck, "sliding slab");
                    app.slab.close();
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    fn upload_failures(&mut self) {
        let mut dir = None;
        let (mut step, mut phase, mut at) = (0, 0, std::time::Instant::now());
        let (mut good, mut presents) = (0, 0);
        self.push("upload error", move |app, ck| {
            if !open(app, ck, &mut step, &mut dir, super::check::mr) {
                return false;
            }
            let Some(w) = win(app) else { return false };
            match phase {
                0 => {
                    if !w.settled() {
                        return false;
                    }
                    good = w.presented.as_ref().map_or(0, |p| p.seq);
                    w.presenter.fail_uploads = u32::MAX;
                    w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(4.0)));
                    ck.quiet = true;
                    at = std::time::Instant::now();
                    presents = w.stats.presents;
                    phase = 1;
                    false
                }
                1 => {
                    if at.elapsed().as_millis() < 1500 {
                        return false;
                    }
                    let newest = w.requested.map_or(0, |r| r.0);
                    ck.check(
                        "upload error: the new request was computed",
                        w.shown.as_ref().is_some_and(|s| s.seq == newest),
                    );
                    ck.check(
                        "upload error: the successful presentation did not advance",
                        w.presented.as_ref().is_some_and(|p| p.seq == good),
                    );
                    ck.check(
                        "upload error: the old texture is not drawn as the new image",
                        w.presenter.last_present.0 == 0,
                    );
                    ck.check("upload error: not counted as settled", !w.settled());
                    ck.check(
                        "upload error: the message is visible",
                        !w.visible_error().is_empty(),
                    );
                    let drawn = w.stats.presents - presents;
                    ck.num("yukleme_hatasinda_sunum_1500ms", drawn as f64);
                    ck.check("upload error: no continuous redraw", drawn <= 12);
                    w.presenter.fail_uploads = 0;
                    ck.quiet = false;
                    // The user may click the main window now; the MIP window must still recover.
                    if let Some(main) = &app.window {
                        main.focus_window();
                    }
                    phase = 2;
                    false
                }
                _ => {
                    if !w.settled() {
                        return false;
                    }
                    ck.check(
                        "upload error: the retry recovered and the message was cleared",
                        w.visible_error().is_empty() && w.presenter.last_present.0 == 1,
                    );
                    true
                }
            }
        });
    }

    fn first_upload_failure(&mut self) {
        let (mut phase, mut at) = (0, std::time::Instant::now());
        self.push("first-frame upload error", move |app, ck| match phase {
            0 => {
                app.slab.close();
                app.slab.inject_upload_failures = u32::MAX;
                app.act(Act::Mip);
                at = std::time::Instant::now();
                phase = 1;
                false
            }
            1 => {
                if win(app).is_none() {
                    return false;
                }
                // The window has opened with the injection; later windows get none.
                app.slab.inject_upload_failures = 0;
                let Some(w) = win(app) else { return false };
                if w.shown.is_none() || at.elapsed().as_millis() < 1000 {
                    return false;
                }
                ck.check(
                    "first-frame error: the image was not counted as presented",
                    w.presented.is_none() && w.presenter.last_present.0 == 0 && !w.settled(),
                );
                w.presenter.fail_uploads = 0;
                w.redraw();
                phase = 2;
                false
            }
            _ => {
                if !settled(app) {
                    return false;
                }
                ck.check("first-frame error: the image arrived later", true);
                true
            }
        });
    }

    fn present_timeouts(&mut self) {
        let (mut phase, mut at) = (0, std::time::Instant::now());
        let (mut good, mut presents) = (0, 0);
        self.push("presentation timeout", move |app, ck| {
            let Some(w) = win(app) else { return false };
            match phase {
                0 => {
                    good = w.presented.as_ref().map_or(0, |p| p.seq);
                    presents = w.stats.presents;
                    w.presenter.inject_timeouts = u32::MAX;
                    w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(8.0)));
                    ck.quiet = true;
                    at = std::time::Instant::now();
                    phase = 1;
                    false
                }
                1 => {
                    if at.elapsed().as_millis() < 2000 {
                        return false;
                    }
                    let tried = u32::MAX - w.presenter.inject_timeouts;
                    ck.num("zaman_asiminda_deneme_2s", f64::from(tried));
                    ck.check("timeout: retries are bounded", tried <= 20);
                    ck.check(
                        "timeout: the successful presentation did not advance",
                        w.stats.presents == presents
                            && w.presented.as_ref().is_some_and(|p| p.seq == good),
                    );
                    w.presenter.inject_timeouts = 0;
                    ck.quiet = false;
                    w.redraw();
                    phase = 2;
                    false
                }
                _ => {
                    if !w.settled() {
                        return false;
                    }
                    ck.check("timeout: recovered by itself", true);
                    true
                }
            }
        });
    }

    fn zero_size(&mut self) {
        let (mut phase, mut at) = (0, std::time::Instant::now());
        let mut presents = 0;
        self.push("minimized", move |app, ck| {
            let Some(w) = win(app) else { return false };
            match phase {
                0 => {
                    w.window.set_minimized(true);
                    at = std::time::Instant::now();
                    phase = 1;
                    false
                }
                1 => {
                    if at.elapsed().as_millis() < 700 {
                        return false;
                    }
                    presents = w.stats.presents;
                    ck.num("simge_genislik", f64::from(w.window.inner_size().width));
                    w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(12.0)));
                    at = std::time::Instant::now();
                    phase = 2;
                    false
                }
                2 => {
                    if at.elapsed().as_millis() < 1000 {
                        return false;
                    }
                    ck.check(
                        "minimized: no presentation at zero size",
                        w.window.inner_size().width != 0 || w.stats.presents == presents,
                    );
                    w.window.set_minimized(false);
                    w.redraw();
                    phase = 3;
                    false
                }
                _ => {
                    if !w.settled() {
                        return false;
                    }
                    ck.check("minimized: the current image on return", true);
                    true
                }
            }
        });
    }

    /// The automatic-contrast reply is accepted but not yet on screen; a right drag starts.
    fn late_contrast(&mut self) {
        let (mut phase, mut visible) = (0, (0.0, 0.0));
        self.push(
            "unpresented automatic contrast and a drag",
            move |app, ck| {
                let Some(w) = win(app) else { return false };
                match phase {
                    0 => {
                        if !w.settled() {
                            return false;
                        }
                        visible = w.presented.as_ref().map_or((0.0, 0.0), |p| p.window);
                        w.presenter.inject_timeouts = u32::MAX;
                        w.apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast));
                        phase = 1;
                        false
                    }
                    1 => {
                        let Some(state) = snapshot(w) else {
                            return false;
                        };
                        if state.pending_auto_contrast.is_some() {
                            return false;
                        }
                        let accepted = state.active_mode_state().window;
                        ck.check(
                            "contrast: the answer differs from the visible window (precondition)",
                            (accepted.level() - visible.0).abs() > 0.5,
                        );
                        w.cursor = center(w);
                        w.pointer_press(PointerButton::Right, false);
                        w.pointer_motion((w.cursor.0 + 1.0, w.cursor.1));
                        let dragged = snapshot(w).map(|s| s.active_mode_state().window.level());
                        ck.check(
                            "contrast: a horizontal drag did not make L jump",
                            dragged.is_some_and(|l| (l - visible.0).abs() < 1e-9),
                        );
                        w.key(&Key::Named(NamedKey::Escape));
                        let back = snapshot(w).map(|s| s.active_mode_state().window);
                        ck.check(
                            "contrast: Esc returned to the visible window",
                            back.is_some_and(|b| (b.level(), b.width()) == visible),
                        );
                        w.pointer_release(PointerButton::Right);
                        w.presenter.inject_timeouts = 0;
                        w.redraw();
                        phase = 2;
                        false
                    }
                    _ => w.settled(),
                }
            },
        );
    }

    /// A second button while dragging must not move what Escape returns to.
    fn second_button(&mut self) {
        let mut phase = 0;
        self.push("a second button and Esc while dragging", move |app, ck| {
            let Some(w) = win(app) else { return false };
            if !w.settled() {
                return false;
            }
            if phase == 0 {
                w.apply(SlabEvent::SetFreeRotation(true));
                phase = 1;
                return false;
            }
            let from = center(w);
            for (first, second, what) in [
                (PointerButton::Left, PointerButton::Middle, "rotation"),
                (PointerButton::Middle, PointerButton::Left, "pan"),
            ] {
                let (basis, pan) = (w.basis, w.view.pan);
                w.cursor = from;
                w.pointer_press(first, false);
                w.pointer_motion((from.0 + 40.0, from.1 + 10.0));
                ck.check(
                    format!("{what}: the drag has an effect (precondition)"),
                    w.basis != basis || w.view.pan != pan,
                );
                w.pointer_press(second, false);
                w.key(&Key::Named(NamedKey::Escape));
                w.pointer_release(second);
                w.pointer_release(first);
                ck.check(
                    format!("{what}: Esc after the second button returned to the start"),
                    w.basis == basis && w.view.pan == pan,
                );
            }
            w.apply(SlabEvent::SetFreeRotation(false));
            true
        });
    }

    fn blank_contrast(&mut self) {
        let mut dir = None;
        let (mut step, mut phase) = (0, 0);
        let mut before = None;
        self.push("all padding: automatic contrast", move |app, ck| {
            if !open(app, ck, &mut step, &mut dir, all_padding) {
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !w.settled() {
                return false;
            }
            if phase == 0 {
                before = snapshot(w).map(|s| s.active_mode_state().window);
                w.apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast));
                phase = 1;
                return false;
            }
            let state = snapshot(w);
            ck.check(
                "padding: no pending contrast request is left",
                state
                    .as_ref()
                    .is_some_and(|s| s.pending_auto_contrast.is_none()),
            );
            ck.check(
                "padding: no made-up window was applied",
                state.map(|s| s.active_mode_state().window) == before,
            );
            app.slab.close();
            true
        });
    }

    /// After a free rotation, step, range, effective thickness and position follow the new normal.
    /// Expected values come from the source spacings, not from the product's helpers.
    fn rotation_bounds(&mut self) {
        let mut dir = None;
        let (mut step, mut phase) = (0, 0);
        self.push("limits of free rotation", move |app, ck| {
            if !open(app, ck, &mut step, &mut dir, super::check::mr) {
                return false;
            }
            let Some(w) = win(app) else { return false };
            if !w.settled() {
                return false;
            }
            let Some(volume) = w.volume.clone() else {
                return false;
            };
            if phase == 0 {
                w.apply(SlabEvent::SetFreeRotation(true));
                phase = 1;
                return false;
            }
            let g = volume.geometry();
            let spacing = [
                g.column_spacing(),
                g.row_spacing(),
                g.normal_spacing().abs(),
            ];
            let size = [g.nx() as f64, g.ny() as f64, g.nz() as f64];
            // 0.5 degree per pixel: 30, 44, 46 and 90 degrees from axial, then 30 about the other axis.
            for (dx, dy) in [
                (60.0, 0.0),
                (88.0, 0.0),
                (92.0, 0.0),
                (180.0, 0.0),
                (0.0, -60.0),
            ] {
                let what = format!("rotation ({dx},{dy})");
                let before = (w.basis, snapshot(w).map(|s| s.bounds));
                let from = center(w);
                w.cursor = from;
                w.pointer_press(PointerButton::Left, false);
                w.pointer_motion((from.0 + dx, from.1 + dy));
                let angle = f64::to_radians(0.5 * (f64::abs(dx) + f64::abs(dy)));
                ck.check(
                    format!("{what}: the normal is at the expected angle"),
                    (w.basis.normal().z.abs() - angle.cos().abs()).abs() < 1e-9,
                );
                agrees(w, ck, &what, spacing, size);
                w.key(&Key::Named(NamedKey::Escape));
                w.pointer_release(PointerButton::Left);
                ck.check(
                    format!("{what}: Esc restored the pose and the limits"),
                    (w.basis, snapshot(w).map(|s| s.bounds)) == before,
                );
            }
            // Keep a 45-degree pose, run to each end, then return to an anatomical axis.
            let origin = Geo(volume.geometry()).world(0.0, 0.0, 0.0);
            for key in [NamedKey::End, NamedKey::Home] {
                w.apply(SlabEvent::SetFreeRotation(true));
                let from = center(w);
                w.cursor = from;
                w.pointer_press(PointerButton::Left, false);
                w.pointer_motion((from.0 + 90.0, from.1));
                w.pointer_release(PointerButton::Left);
                agrees(w, ck, "45 degrees, released", spacing, size);
                w.key(&Key::Named(key));
                agrees(w, ck, "45 degrees, end", spacing, size);
                w.act(super::paint::Act::Orientation(AnatomicalAxis::Coronal));
                if let Some((_, request)) = w.requested {
                    let (at, of) = w.position(&request);
                    let j = (request.plane.origin - origin).y / spacing[1];
                    ck.check(
                        format!(
                            "from the end to coronal: the slice is inside the volume \
                                 (j={j:.2}, {at}/{of})"
                        ),
                        j >= -1e-6 && j <= size[1] - 1.0 + 1e-6,
                    );
                }
                w.act(super::paint::Act::Orientation(AnatomicalAxis::Axial));
            }
            // Position labels while the dominant axis changes (no C++ reference for the sign).
            w.apply(SlabEvent::SetFreeRotation(true));
            let from = center(w);
            for degrees in [-46.0, -44.0, 44.0, 46.0, 89.0, 91.0] {
                w.cursor = from;
                w.pointer_press(PointerButton::Left, false);
                w.pointer_motion((from.0 + 2.0 * degrees, from.1));
                w.key(&Key::Named(NamedKey::PageDown));
                if let Some((_, request)) = w.requested {
                    let n = super::plan::forward(w.basis);
                    ck.notes.push(format!(
                        "{degrees} degrees: forward direction ({:.3},{:.3},{:.3}), position {:?}",
                        n.x,
                        n.y,
                        n.z,
                        w.position(&request)
                    ));
                }
                w.key(&Key::Named(NamedKey::Escape));
                w.pointer_release(PointerButton::Left);
            }
            w.act(super::paint::Act::Orientation(AnatomicalAxis::Axial));
            app.slab.close();
            true
        });
    }
}

/// Step, range, thickness and position count against the source spacings.
fn agrees(w: &SlabWindow, ck: &mut Report, what: &str, spacing: [f64; 3], size: [f64; 3]) {
    let n = w.basis.normal();
    let n = [n.x, n.y, n.z];
    let want_step = 1.0 / (0..3).map(|c| n[c].abs() / spacing[c]).fold(0.0, f64::max);
    let want_max = (0..3)
        .map(|c| n[c].abs() * (size[c] - 1.0) * spacing[c])
        .sum::<f64>()
        .max(want_step);
    let Some(s) = snapshot(w) else { return };
    let (step, max) = (s.bounds.step_mm(), s.bounds.max_mm());
    ck.check(
        format!("{what}: step {step:.4} ({want_step:.4}), limit {max:.3} ({want_max:.3})"),
        (step - want_step).abs() < 1e-6 && (max - want_max).abs() < 1e-6,
    );
    let mm = match s.active_mode_state().thickness {
        SlabThickness::Millimeters(mm) => mm,
        _ => 0.0,
    };
    ck.check(
        format!("{what}: effective thickness {mm:.1} mm, the preference was kept"),
        (mm - 20.0_f64.min(max)).abs() < 0.051,
    );
    if let Some((_, request)) = w.requested {
        let (at, of) = w.position(&request);
        let count = (want_max / want_step).round() as u64 + 1;
        ck.check(
            format!("{what}: position {at}/{of} (total {count})"),
            of == count && (1..=of).contains(&at),
        );
    }
}
