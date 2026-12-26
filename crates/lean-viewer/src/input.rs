//! Interaction rules that are independent of the window.

use std::time::Instant;

/// One wheel notch (Windows `WHEEL_DELTA`).
pub const NOTCH: f64 = 120.0;

/// Converts a winit wheel event ONCE into units of 1/120. A line event is a notch count; in a pixel
/// event 40 px is one notch (C++ `pixel/40`).
pub fn wheel_units(lines: Option<f64>, pixels: Option<f64>) -> f64 {
    match (lines, pixels) {
        (Some(l), _) => l * NOTCH,
        (None, Some(p)) => p / 40.0 * NOTCH,
        _ => 0.0,
    }
}

/// Accumulates to 120; when the direction changes the remainder is carried algebraically.
#[derive(Debug, Default, Clone, Copy)]
pub struct Wheel {
    remainder: f64,
}

impl Wheel {
    /// Slice difference: up = previous. The Shift step is ×5, and the remainder is kept.
    pub fn slice_delta(&mut self, units: f64, shift: bool) -> i64 {
        self.slice_steps(units, if shift { 5 } else { 1 })
    }

    /// `slice_delta` with `step` slices per notch (the Shift step preference).
    pub fn slice_steps(&mut self, units: f64, step: i64) -> i64 {
        self.remainder += units;
        let steps = (self.remainder / NOTCH).trunc();
        self.remainder -= steps * NOTCH;
        -(steps as i64) * step.max(1)
    }

    /// Notch count; when the direction changes, the fraction left from the old direction is dropped
    /// (the first reverse notch is not swallowed).
    pub fn turned_steps(&mut self, units: f64, step: i64) -> i64 {
        if self.remainder * units < 0.0 {
            self.remainder = 0.0;
        }
        self.slice_steps(units, step)
    }
}

/// The user's mouse sensitivities and wheel direction. Only the input layer reads them: they are
/// multiplied in while a window event is converted to a drag difference or a wheel unit.
/// Measurement, geometry, pixel and reslicing math never see these values. The 100% multiplier is
/// exactly 1.0; with the defaults the behavior is bit-identical to the version before them.
pub mod gains {
    use std::sync::atomic::{AtomicBool, AtomicU16, Ordering::Relaxed};

    static WINDOW: AtomicU16 = AtomicU16::new(100);
    static ZOOM: AtomicU16 = AtomicU16::new(100);
    static SCROLL: AtomicU16 = AtomicU16::new(100);
    static WHEEL_ZOOM: AtomicU16 = AtomicU16::new(100);
    static ORBIT: AtomicU16 = AtomicU16::new(100);
    static REVERSE: AtomicBool = AtomicBool::new(false);

    fn factor(v: &AtomicU16) -> f64 {
        f64::from(v.load(Relaxed).clamp(25, 400)) / 100.0
    }

    /// Percentages for `[W/L, drag zoom, drag slice, wheel zoom, 3D rotation]`.
    pub fn set(percent: [u16; 5], wheel_reverse: bool) {
        for (slot, v) in [&WINDOW, &ZOOM, &SCROLL, &WHEEL_ZOOM, &ORBIT]
            .into_iter()
            .zip(percent)
        {
            slot.store(v, Relaxed);
        }
        REVERSE.store(wheel_reverse, Relaxed);
    }

    pub fn window() -> f64 {
        factor(&WINDOW)
    }
    pub fn zoom() -> f64 {
        factor(&ZOOM)
    }
    pub fn scroll() -> f64 {
        factor(&SCROLL)
    }
    pub fn wheel_zoom() -> f64 {
        factor(&WHEEL_ZOOM)
    }
    pub fn orbit() -> f64 {
        factor(&ORBIT)
    }
    /// Wheel unit multiplier: -1 if the reverse direction is selected.
    pub fn wheel_sign() -> f64 {
        if REVERSE.load(Relaxed) { -1.0 } else { 1.0 }
    }
}

/// Ctrl+wheel zoom factor.
pub fn wheel_zoom_factor(units: f64) -> f64 {
    1.06_f64.powf((units / NOTCH).clamp(-10.0, 10.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Scroll,
    Window,
    Pan,
    Zoom,
    /// The left button draws a measurement or a marker.
    Measure(crate::measure::Kind),
}

impl Tool {
    /// Can it be assigned to the right button. All continuous tools; of the measurements only the
    /// numeric ones (markers are not assigned to the right button).
    pub fn right_assignable(self) -> bool {
        match self {
            Tool::Measure(k) => k.assignable(),
            _ => true,
        }
    }

    /// Name of the right-button choice (settings, status bar and tooltip).
    pub fn right_name(self) -> &'static str {
        match self {
            Tool::Window => "Window/Level (W/L) · default",
            Tool::Scroll => "Scroll Slices",
            Tool::Pan => "Pan",
            Tool::Zoom => "Zoom",
            Tool::Measure(k) => k.name(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragKind {
    Scroll,
    Window,
    Pan,
    Zoom,
    BoxZoom,
}

/// Which drag starts at the moment of the press. `None`: no gesture.
/// `right`: the tool assigned to the right button. When a measurement assignment has been used up,
/// or a measurement is not possible, the right-drag is the default Window/Level. The middle button
/// is resolved separately with `middle_drag`.
pub fn drag_kind(
    button: Button,
    ctrl: bool,
    shift: bool,
    (tool, right): (Tool, Tool),
    box_armed: bool,
) -> Option<DragKind> {
    match button {
        // The middle button default is Pan.
        Button::Middle => Some(DragKind::Pan),
        // The right button default is Window/Level.
        Button::Right => Some(match right {
            Tool::Scroll => DragKind::Scroll,
            Tool::Pan => DragKind::Pan,
            Tool::Zoom => DragKind::Zoom,
            Tool::Window | Tool::Measure(_) => DragKind::Window,
        }),
        // Ctrl+drag over an empty area outside a measurement has no effect; Shift+left is the
        // patient point and starts no drag.
        Button::Left if ctrl || shift => None,
        Button::Left if box_armed => Some(DragKind::BoxZoom),
        Button::Left => match tool {
            Tool::Scroll => Some(DragKind::Scroll),
            Tool::Window => Some(DragKind::Window),
            Tool::Pan => Some(DragKind::Pan),
            Tool::Zoom => Some(DragKind::Zoom),
            Tool::Measure(_) => None,
        },
    }
}

/// The drag of the continuous tool assigned to the middle button (default Pan; a measurement cannot
/// be assigned).
pub fn middle_drag(middle: Tool) -> DragKind {
    match middle {
        Tool::Scroll => DragKind::Scroll,
        Tool::Window => DragKind::Window,
        Tool::Zoom => DragKind::Zoom,
        Tool::Pan | Tool::Measure(_) => DragKind::Pan,
    }
}

/// 8 pixels = 1 slice; down = next.
#[derive(Debug, Default, Clone, Copy)]
pub struct DragScroll {
    remainder: f64,
}

impl DragScroll {
    pub fn steps(&mut self, dy: f64) -> i64 {
        self.remainder += dy;
        let steps = (self.remainder / 8.0).trunc();
        self.remainder -= steps * 8.0;
        steps as i64
    }
}

/// The speed smoothing and sensitivity formula of C++ `interaction_math.h`.
#[derive(Debug, Clone, Copy)]
pub struct WindowDrag {
    speed: f64,
    last: Instant,
}

impl WindowDrag {
    pub fn new(now: Instant) -> Self {
        Self {
            speed: 0.0,
            last: now,
        }
    }

    /// `(center, width)` in and out. Right is W+, up is L+.
    pub fn apply(&mut self, window: (f64, f64), dx: f64, dy: f64, now: Instant) -> (f64, f64) {
        let seconds = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        let seconds = seconds.clamp(0.001, 0.5);
        let instantaneous = (dx.hypot(dy) / seconds).min(2000.0);
        self.speed += (1.0 - (-seconds / 0.035).exp()) * (instantaneous - self.speed);
        let range = (window.1 / 800.0).clamp(0.04, 64.0);
        let speed = (self.speed / 450.0).clamp(0.0, 2.5);
        let s = range * (0.20 + speed * speed);
        (
            (window.0 - dy * s).clamp(-1_000_000.0, 1_000_000.0),
            (window.1 + dx * s).clamp(1.0, 1_000_000.0),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    /// The topmost menu or dialog closes.
    CloseTop,
    /// The active gesture (a drag or an armed Area Zoom) is cancelled.
    CancelGesture,
    /// Idle with an open study: close confirmation.
    AskClose,
    Nothing,
}

/// A single press affects only one layer; key repeat does nothing.
pub fn escape(repeat: bool, top_open: bool, gesture: bool, study_open: bool) -> Escape {
    if repeat {
        Escape::Nothing
    } else if top_open {
        Escape::CloseTop
    } else if gesture {
        Escape::CancelGesture
    } else if study_open {
        Escape::AskClose
    } else {
        Escape::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn two_half_notches_make_one_step_and_reversal_cancels() {
        let mut w = Wheel::default();
        assert_eq!(w.slice_delta(60.0, false), 0);
        assert_eq!(w.slice_delta(60.0, false), -1);
        assert_eq!(w.slice_delta(60.0, false), 0);
        assert_eq!(w.slice_delta(-60.0, false), 0);
        assert_eq!(w.slice_delta(-120.0, false), 1);
    }

    #[test]
    fn shift_multiplies_steps_and_keeps_remainder() {
        let mut w = Wheel::default();
        assert_eq!(w.slice_delta(-180.0, true), 5);
        assert_eq!(w.slice_delta(-60.0, false), 1);
    }

    #[test]
    fn line_and_pixel_events_are_not_scaled_twice() {
        assert_eq!(wheel_units(Some(1.0), None), 120.0);
        assert_eq!(wheel_units(None, Some(40.0)), 120.0);
        assert!((wheel_zoom_factor(120.0) - 1.06).abs() < 1e-12);
        assert!((wheel_zoom_factor(120.0 * 100.0) - 1.06_f64.powi(10)).abs() < 1e-9);
    }

    #[test]
    fn ctrl_drag_on_empty_area_does_nothing() {
        for tool in [Tool::Scroll, Tool::Window, Tool::Pan, Tool::Zoom] {
            assert_eq!(
                drag_kind(Button::Left, true, false, (tool, Tool::Window), true),
                None
            );
        }
        assert_eq!(
            drag_kind(
                Button::Middle,
                true,
                false,
                (Tool::Zoom, Tool::Window),
                false
            ),
            Some(DragKind::Pan)
        );
        assert_eq!(
            drag_kind(
                Button::Right,
                false,
                false,
                (Tool::Scroll, Tool::Window),
                false
            ),
            Some(DragKind::Window)
        );
    }

    /// The right button is a single-type assignment; the left tool is not affected by it.
    #[test]
    fn the_right_button_follows_its_own_tool() {
        let measure = Tool::Measure(crate::measure::Kind::Length);
        for (right, want) in [
            (Tool::Window, DragKind::Window),
            (Tool::Scroll, DragKind::Scroll),
            (Tool::Pan, DragKind::Pan),
            (Tool::Zoom, DragKind::Zoom),
            (measure, DragKind::Window),
        ] {
            assert_eq!(
                drag_kind(Button::Right, false, false, (measure, right), false),
                Some(want)
            );
            assert_eq!(
                drag_kind(Button::Left, false, false, (Tool::Pan, right), false),
                Some(DragKind::Pan),
                "the left tool is independent of the right assignment"
            );
        }
        assert!(!Tool::Measure(crate::measure::Kind::RectMark).right_assignable());
        assert!(Tool::Pan.right_assignable() && measure.right_assignable());
    }

    #[test]
    fn escape_affects_one_layer_and_ignores_repeat() {
        assert_eq!(escape(false, true, true, true), Escape::CloseTop);
        assert_eq!(escape(false, false, true, true), Escape::CancelGesture);
        assert_eq!(escape(false, false, false, true), Escape::AskClose);
        assert_eq!(escape(false, false, false, false), Escape::Nothing);
        assert_eq!(escape(true, false, false, true), Escape::Nothing);
    }

    #[test]
    fn scroll_drag_uses_eight_pixels() {
        let mut d = DragScroll::default();
        assert_eq!(d.steps(7.0), 0);
        assert_eq!(d.steps(1.0), 1);
        assert_eq!(d.steps(-16.0), -2);
    }

    #[test]
    fn window_drag_right_widens_up_raises_and_clamps() {
        let start = Instant::now();
        let mut d = WindowDrag::new(start);
        let (c, w) = d.apply(
            (40.0, 400.0),
            10.0,
            -10.0,
            start + Duration::from_millis(16),
        );
        assert!(c > 40.0 && w > 400.0);
        let (_, w) = d.apply((40.0, 2.0), -1e6, 0.0, start + Duration::from_millis(32));
        assert_eq!(w, 1.0);
    }
}
