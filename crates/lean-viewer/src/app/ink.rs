//! Temporary pen (Ctrl+Shift+left), C++ `viewer_canvas.cpp` 397-415, 649-667, 750-763, 962.
//!
//! A stroke belongs to a pane and lives in session memory only: it does not become an ROI, does not
//! enter the measurement undo history and is not saved. It is deleted when another slice or series
//! is requested in the pane, when no image is left, when the study closes, and with Delete. "Clear
//! all" (C++ `ClearMeasurements`) does not touch strokes.

use egui::{Pos2, Stroke};
use lean_decode::FrameKey;
use winit::keyboard::ModifiersState;

use super::App;

/// Drawing style (C++ `TransientInk::Style`: kind, thickness, color). Each stroke keeps the style
/// it was drawn with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub color: egui::Color32,
    pub width: f32,
    /// Highlighter: the image underneath remains readable.
    pub clear: bool,
}

impl Style {
    pub fn of(s: &crate::prefs::Settings) -> Self {
        let c = s.ink_color();
        let clear = s.ink_kind == 1;
        Self {
            color: if clear {
                egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 85)
            } else {
                c
            },
            width: f32::from(s.ink_width) * if s.ink_kind == 2 { 2.0 } else { 1.0 },
            clear,
        }
    }
}

struct Stroked {
    points: Vec<(f64, f64)>,
    style: Style,
}

pub const MAX_STROKES: usize = 128;
pub const MAX_POINTS: usize = 2048;
/// Logical screen units: a point closer than this is not added.
const SPACING: f64 = 1.4;

/// Strokes of one pane; points are in canvas (pixel edge) coordinates.
pub struct Ink {
    key: FrameKey,
    strokes: Vec<Stroked>,
}

fn chord(m: ModifiersState) -> bool {
    m == ModifiersState::CONTROL | ModifiersState::SHIFT
}

impl App {
    pub fn inking(&self) -> bool {
        self.inking.is_some()
    }

    fn strokes_in(&self, index: usize) -> &[Stroked] {
        self.ink
            .get(&self.panes[index].id)
            .map_or(&[], |i| &i.strokes)
    }

    /// Points of the strokes in the pane.
    pub fn ink_in(&self, index: usize) -> Vec<&[(f64, f64)]> {
        self.strokes_in(index)
            .iter()
            .map(|s| s.points.as_slice())
            .collect()
    }

    /// Exactly Ctrl+Shift+left. A press that starts outside the image is consumed too but opens no
    /// stroke.
    pub(super) fn ink_press(&mut self, index: usize) {
        self.inking = None;
        let Some(key) = self.measurable(index) else {
            return;
        };
        let Some(p) = self.inside_picture(index, self.cursor) else {
            return;
        };
        let pane = self.panes[index].id;
        let ink = self.ink.entry(pane).or_insert_with(|| Ink {
            key: key.clone(),
            strokes: Vec::new(),
        });
        if ink.key != key {
            ink.key = key;
            ink.strokes.clear();
        }
        if ink.strokes.len() >= MAX_STROKES {
            ink.strokes.remove(0);
        }
        ink.strokes.push(Stroked {
            points: vec![p],
            style: self.ink_style,
        });
        self.inking = Some((pane, self.cursor));
        self.redraw();
    }

    /// Mouse movement. `true`: the event belonged to the pen.
    pub(super) fn ink_drag(&mut self, at: (f64, f64)) -> bool {
        let Some((pane, last)) = self.inking else {
            return false;
        };
        if !chord(self.modifiers) {
            self.inking = None;
            return true;
        }
        let Some(index) = self.index_of(pane) else {
            self.inking = None;
            return true;
        };
        if self.logical_distance(last, at) < SPACING {
            return true;
        }
        if let Some(p) = self.inside_picture(index, at)
            && let Some(stroke) = self.ink.get_mut(&pane).and_then(|i| i.strokes.last_mut())
            && stroke.points.len() < MAX_POINTS
        {
            stroke.points.push(p);
            self.inking = Some((pane, at));
            self.redraw();
        }
        true
    }

    /// Release, modifier release and focus loss: the stroke stays and drawing ends.
    pub fn ink_stop(&mut self) {
        if self.inking.take().is_some() {
            self.redraw();
        }
    }

    pub(super) fn ink_clear(&mut self, index: usize) {
        let pane = self.panes[index].id;
        self.ink.remove(&pane);
        if self.inking.is_some_and(|i| i.0 == pane) {
            self.inking = None;
        }
    }

    pub(super) fn ink_clear_all(&mut self) {
        self.ink.clear();
        self.inking = None;
    }

    /// The strokes of a pane that closes or requests another frame are deleted.
    pub(super) fn validate_ink(&mut self) {
        let mut ink = std::mem::take(&mut self.ink);
        ink.retain(|pane, ink| {
            self.index_of(*pane)
                .is_some_and(|i| self.measurable(i).is_some_and(|k| k == ink.key))
        });
        self.ink = ink;
        if self.inking.is_some_and(|i| !self.ink.contains_key(&i.0)) {
            self.inking = None;
        }
    }

    /// Below the measurements, clipped to image ∩ pane area.
    pub fn paint_ink(&self, painter: &egui::Painter, index: usize) {
        let strokes = self.strokes_in(index);
        if strokes.is_empty() {
            return;
        }
        let Some(quad) = self.quad_in(index) else {
            return;
        };
        let Some(shown) = self.panes[index].shown.as_ref() else {
            return;
        };
        let ppp = f64::from(self.ctx.pixels_per_point());
        let size = (f64::from(shown.columns), f64::from(shown.rows));
        let at = |p: (f64, f64)| {
            let s = quad.to_screen(p, size);
            Pos2::new((s.0 / ppp) as f32, (s.1 / ppp) as f32)
        };
        let b = quad.bounds();
        let clip = egui::Rect::from_min_max(
            Pos2::new((b.x / ppp) as f32, (b.y / ppp) as f32),
            Pos2::new(((b.x + b.w) / ppp) as f32, ((b.y + b.h) / ppp) as f32),
        )
        .intersect(self.picture_rect(index));
        let painter = painter.with_clip_rect(clip);
        for stroke in strokes {
            let Style {
                color,
                width,
                clear,
            } = stroke.style;
            let points: Vec<Pos2> = stroke.points.iter().map(|&p| at(p)).collect();
            // Round caps (C++ `Qt::RoundCap`); a single point is visible too. In a highlighter
            // stroke the cap circle would overlap the line and darken it, so it is drawn for a
            // single point only.
            if !clear || points.len() == 1 {
                for end in points.first().into_iter().chain(points.last()) {
                    painter.circle_filled(*end, width / 2.0, color);
                }
            }
            if points.len() > 1 {
                painter.line(points, Stroke::new(width, color));
            }
        }
    }
}
