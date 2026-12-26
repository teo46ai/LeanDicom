//! Screen ↔ image ↔ patient transforms, zoom/pan and reference lines (C++ `MprCanvas`).
//!
//! Units are logical pixels (points with DPI scale applied). Single definition: a `Map` is built
//! from the PUBLISHED image's plane (`Sampling`) and the rectangle it covers on screen.
//! Measurement, patient point selection and reference lines always use the geometry of the
//! published image; they are never derived from a pending request.

use lean_geometry::Vec3;

use crate::plane::{Sampling, intersection};
use crate::triad::{Triad, VIEW_COUNT};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self { x0, y0, x1, y1 }
    }
    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> f64 {
        self.y1 - self.y0
    }
    pub fn center(&self) -> (f64, f64) {
        ((self.x0 + self.x1) * 0.5, (self.y0 + self.y1) * 0.5)
    }
    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x0 && p.0 <= self.x1 && p.1 >= self.y0 && p.1 <= self.y1
    }
    pub fn adjusted(&self, l: f64, t: f64, r: f64, b: f64) -> Self {
        Self::new(self.x0 + l, self.y0 + t, self.x1 + r, self.y1 + b)
    }
    pub fn clamp_point(&self, p: (f64, f64)) -> (f64, f64) {
        (p.0.clamp(self.x0, self.x1), p.1.clamp(self.y0, self.y1))
    }
    pub fn is_empty(&self) -> bool {
        self.width() <= 0.0 || self.height() <= 0.0
    }
}

pub const ZOOM_MIN: f64 = 0.15;
pub const ZOOM_MAX: f64 = 16.0;
/// Ctrl+wheel: `exp(delta × 0.0015)` (120 → ×1.197). `pixelDelta` is not used.
pub const ZOOM_PER_UNIT: f64 = 0.0015;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewState {
    pub zoom: f64,
    /// Screen offset from the center, logical pixels.
    pub pan: (f64, f64),
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.0, 0.0),
        }
    }
}

/// The area where the image can be placed; margin on the right for the slice rail (C++
/// `navigationArea`).
pub fn navigation_area(widget: Rect, rail: bool) -> Rect {
    widget.adjusted(12.0, 32.0, if rail { -42.0 } else { -12.0 }, -28.0)
}

/// The area, excluding title and footer, to which the lines are clipped.
pub fn guide_clip(widget: Rect, rail: bool) -> Rect {
    widget.adjusted(18.0, 38.0, if rail { -42.0 } else { -18.0 }, -34.0)
}

/// Screen position and plane of the published image.
#[derive(Debug, Clone, Copy)]
pub struct Map {
    pub plane: Sampling,
    pub rect: Rect,
}

impl Map {
    /// The physical ratio is kept: one scale (mm → pixel), `min(area/mm)·zoom`.
    pub fn new(area: Rect, plane: &Sampling, state: &ViewState) -> Option<Self> {
        let (w, h) = (plane.width_mm(), plane.height_mm());
        if area.is_empty() || !(w > 0.0 && h > 0.0) || !state.zoom.is_finite() {
            return None;
        }
        let scale = (area.width() / w).min(area.height() / h) * state.zoom;
        let (cx, cy) = area.center();
        let rect = Rect::new(
            cx - w * scale * 0.5 + state.pan.0,
            cy - h * scale * 0.5 + state.pan.1,
            cx + w * scale * 0.5 + state.pan.0,
            cy + h * scale * 0.5 + state.pan.1,
        );
        (rect.width() > 0.0 && rect.width().is_finite()).then_some(Self {
            plane: *plane,
            rect,
        })
    }
    /// Screen → image pixel (center is an integer).
    pub fn image_point(&self, s: (f64, f64)) -> (f64, f64) {
        (
            (s.0 - self.rect.x0) * f64::from(self.plane.width) / self.rect.width() - 0.5,
            (s.1 - self.rect.y0) * f64::from(self.plane.height) / self.rect.height() - 0.5,
        )
    }
    /// Image pixel → screen.
    pub fn widget_point(&self, p: (f64, f64)) -> (f64, f64) {
        (
            self.rect.x0 + (p.0 + 0.5) * self.rect.width() / f64::from(self.plane.width),
            self.rect.y0 + (p.1 + 0.5) * self.rect.height() / f64::from(self.plane.height),
        )
    }
    /// Screen → patient (on the image plane).
    pub fn patient_at(&self, s: (f64, f64)) -> Vec3 {
        let p = self.image_point(s);
        self.plane.at(p.0, p.1)
    }
    /// Patient → screen (perpendicular projection onto the plane).
    pub fn screen_of(&self, p: Vec3) -> (f64, f64) {
        self.widget_point(self.plane.project(p))
    }
    /// Millimeters per logical pixel (same on both axes).
    pub fn mm_per_pixel(&self) -> f64 {
        self.plane.width_mm() / self.rect.width()
    }
}

/// Ctrl+wheel: the image point under the cursor stays fixed.
pub fn zoom_at(
    state: &mut ViewState,
    area: Rect,
    plane: &Sampling,
    at: (f64, f64),
    units: f64,
) -> bool {
    let Some(before) = Map::new(area, plane, state) else {
        return false;
    };
    let anchor = before.image_point(at);
    state.zoom = (state.zoom * (units * ZOOM_PER_UNIT).exp()).clamp(ZOOM_MIN, ZOOM_MAX);
    let Some(after) = Map::new(area, plane, state) else {
        return false;
    };
    let now = after.widget_point(anchor);
    state.pan.0 += at.0 - now.0;
    state.pan.1 += at.1 - now.1;
    true
}

/// When the window size changes, the pan is scaled so the image stays in the same place
/// (`resizeEvent`).
pub fn rescale_pan(state: &mut ViewState, old: Rect, new: Rect, plane: &Sampling) {
    let fit = |a: Rect| (a.width() / plane.width_mm()).min(a.height() / plane.height_mm());
    let (a, b) = (fit(old), fit(new));
    if a > 0.0 && b > 0.0 && a.is_finite() && b.is_finite() {
        let k = b / a;
        state.pan = (state.pan.0 * k, state.pan.1 * k);
    }
}

/// Trace of another plane on this image.
#[derive(Debug, Clone, Copy)]
pub struct Guide {
    /// ID of the OTHER viewport whose line is drawn (color depends on it).
    pub other: usize,
    pub p1: (f64, f64),
    pub p2: (f64, f64),
}

fn clip_line(a: (f64, f64), b: (f64, f64), r: Rect) -> Option<((f64, f64), (f64, f64))> {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let mut bound = |p: f64, q: f64| -> bool {
        if p.abs() < 1e-10 {
            return q >= 0.0;
        }
        let t = q / p;
        if p < 0.0 {
            lo = lo.max(t);
        } else {
            hi = hi.min(t);
        }
        lo <= hi
    };
    if !bound(-dx, a.0 - r.x0)
        || !bound(dx, r.x1 - a.0)
        || !bound(-dy, a.1 - r.y0)
        || !bound(dy, r.y1 - a.1)
    {
        return None;
    }
    Some((
        (a.0 + dx * lo, a.1 + dy * lo),
        (a.0 + dx * hi, a.1 + dy * hi),
    ))
}

/// Reference lines: the traces of the other two planes on the image, shortened around the pivot (so
/// they do not unnecessarily cover the image) — at least 36 px or 2/3 of the length.
pub fn guides(
    map: &Map,
    this_view: usize,
    cursor: Vec3,
    triad: &Triad,
    widget: Rect,
    rail: bool,
) -> Vec<Guide> {
    let clip = guide_clip(widget, rail);
    let focus = map.screen_of(cursor);
    let mut out = Vec::with_capacity(2);
    for (other, basis) in triad.planes.iter().enumerate().take(VIEW_COUNT) {
        if other == this_view {
            continue;
        }
        let Some((a, b)) = intersection(cursor, basis.normal(), &map.plane) else {
            continue;
        };
        let Some((v1, v2)) = clip_line(map.widget_point(a), map.widget_point(b), clip) else {
            continue;
        };
        let (dx, dy) = (v2.0 - v1.0, v2.1 - v1.1);
        let len = dx.hypot(dy);
        if len < 12.0 {
            continue;
        }
        let d2 = dx * dx + dy * dy;
        let pivot_t = if d2 > 1e-9 {
            (((focus.0 - v1.0) * dx + (focus.1 - v1.1) * dy) / d2).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let span = (f64::max(36.0, len * 2.0 / 3.0) / len).min(1.0);
        let start = (pivot_t - span * 0.5).clamp(0.0, 1.0 - span);
        let at = |t: f64| (v1.0 + dx * t, v1.1 + dy * t);
        out.push(Guide {
            other,
            p1: at(start),
            p2: at(start + span),
        });
    }
    out
}

/// Interaction radii (C++ `mousePressEvent`).
pub const HANDLE_HIT: f64 = 12.0;
pub const HANDLE_HOVER: f64 = 18.0;
pub const AXIS_HIT: f64 = 7.0;
pub const CENTER_HIT: f64 = 9.0;
pub const ROTATE_MIN_FROM_PIVOT: f64 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    /// Rotation ring.
    Rotate,
    /// Axis line or center: drags the cursor.
    Cursor,
    None,
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

pub fn hit_test(guides: &[Guide], pivot: (f64, f64), at: (f64, f64), guides_visible: bool) -> Hit {
    let handle = guides
        .iter()
        .any(|g| dist(g.p1, at) <= HANDLE_HIT || dist(g.p2, at) <= HANDLE_HIT);
    let mut axis = guides_visible && dist(pivot, at) <= CENTER_HIT;
    for g in guides {
        let (dx, dy) = (g.p2.0 - g.p1.0, g.p2.1 - g.p1.1);
        let d2 = dx * dx + dy * dy;
        if d2 <= 0.0 {
            continue;
        }
        let t = (((at.0 - g.p1.0) * dx + (at.1 - g.p1.1) * dy) / d2).clamp(0.0, 1.0);
        if dist(at, (g.p1.0 + dx * t, g.p1.1 + dy * t)) <= AXIS_HIT {
            axis = true;
        }
    }
    if handle && dist(pivot, at) > ROTATE_MIN_FROM_PIVOT {
        Hit::Rotate
    } else if axis {
        Hit::Cursor
    } else {
        Hit::None
    }
}

/// Rotation angle: signed angle around the pivot between the previous and new cursor direction. If
/// both points are within 12 px of the pivot, there is no rotation.
pub fn rotation_angle(pivot: (f64, f64), last: (f64, f64), now: (f64, f64)) -> Option<f64> {
    let a = (last.0 - pivot.0, last.1 - pivot.1);
    let b = (now.0 - pivot.0, now.1 - pivot.1);
    if a.0.hypot(a.1) > 12.0 && b.0.hypot(b.1) > 12.0 {
        Some((a.0 * b.1 - a.1 * b.0).atan2(a.0 * b.0 + a.1 * b.1))
    } else {
        None
    }
}
