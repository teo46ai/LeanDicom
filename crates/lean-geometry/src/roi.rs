//! ROI membership and density statistics.
//!
//! Coordinates are **canvas (pixel edge)** coordinates: the image covers `0..columns × 0..rows`,
//! and the center of pixel `(x, y)` is the point `(x + 0.5, y + 0.5)` (C++
//! `DecodeService::roiStatistics`).
//! Membership follows Qt rules: all edges of the rectangle are included (`QRectF::contains`); in an
//! ellipse, normalized distance² ≤ 1; in a polygon, even-odd fill (`QPolygonF::containsPoint`:
//! top/left edges included, bottom/right edges excluded).

use crate::vector::PixelPoint;
use std::ops::Range;

/// The closed shape that defines membership.
#[derive(Debug, Clone, Copy)]
pub enum RoiShape<'a> {
    /// Diagonal endpoints.
    Rectangle(PixelPoint, PixelPoint),
    /// Diagonal endpoints of the bounding box.
    Ellipse(PixelPoint, PixelPoint),
    Polygon(&'a [PixelPoint]),
}

/// Conversion from stored value to modality value, and the padding range in the stored domain (ends
/// included).
#[derive(Debug, Clone, Copy)]
pub struct Scale {
    pub slope: f64,
    pub intercept: f64,
    pub padding: Option<(i32, i32)>,
}

impl Default for Scale {
    fn default() -> Self {
        Self {
            slope: 1.0,
            intercept: 0.0,
            padding: None,
        }
    }
}

/// Statistics with population standard deviation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub count: u64,
    pub mean: f64,
    pub sd: f64,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoiError {
    /// No valid (non-padding) pixels inside; a numeric zero is not produced.
    Empty,
    /// Result exceeds the f64 range.
    Overflow,
    /// Buffer size is smaller than `columns × rows`.
    Missing,
    Canceled,
}

/// `(left, top, right, bottom)`; `None` for a non-finite corner.
fn bounds(points: &[PixelPoint]) -> Option<(f64, f64, f64, f64)> {
    let mut b = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for p in points {
        if !p.is_finite() {
            return None;
        }
        b = (
            b.0.min(p.col),
            b.1.min(p.row),
            b.2.max(p.col),
            b.3.max(p.row),
        );
    }
    (!points.is_empty()).then_some(b)
}

/// `QRectF(a, b).normalized()`: `(left, top, width, height)`. Qt stores width, not a corner; the
/// right edge becomes `left + width` and may differ by one ulp from the given corner. Membership
/// follows this.
fn rect(a: PixelPoint, b: PixelPoint) -> Option<(f64, f64, f64, f64)> {
    if !a.is_finite() || !b.is_finite() {
        return None;
    }
    let side = |from: f64, to: f64| {
        let size = to - from;
        if size < 0.0 {
            (from + size, -size)
        } else {
            (from, size)
        }
    };
    let ((x, w), (y, h)) = (side(a.col, b.col), side(a.row, b.row));
    Some((x, y, w, h))
}

/// Qt `qFuzzyCompare`: horizontal edges are not counted.
fn level(a: f64, b: f64) -> bool {
    (a - b).abs() * 1e12 <= a.abs().min(b.abs())
}

/// x positions of the edges crossing the horizontal line `y` (half-open: top end included, bottom
/// end excluded).
fn crossings(points: &[PixelPoint], y: f64, out: &mut Vec<f64>) {
    out.clear();
    for i in 0..points.len() {
        let (mut a, mut b) = (points[i], points[(i + 1) % points.len()]);
        if level(a.row, b.row) {
            continue;
        }
        if b.row < a.row {
            std::mem::swap(&mut a, &mut b);
        }
        if y >= a.row && y < b.row {
            out.push(a.col + ((b.col - a.col) / (b.row - a.row)) * (y - a.row));
        }
    }
}

/// Single-point membership (the scan gives the same result as this).
pub fn contains(shape: RoiShape, p: PixelPoint) -> bool {
    match shape {
        RoiShape::Rectangle(a, b) => {
            let Some((x, y, w, h)) = rect(a, b) else {
                return false;
            };
            w > 0.0 && h > 0.0 && p.col >= x && p.col <= x + w && p.row >= y && p.row <= y + h
        }
        RoiShape::Ellipse(a, b) => {
            let Some((x, y, w, h)) = rect(a, b) else {
                return false;
            };
            if !(w > 0.0 && h > 0.0) {
                return false;
            }
            let dx = (p.col - (x + w / 2.0)) / (w * 0.5);
            let dy = (p.row - (y + h / 2.0)) / (h * 0.5);
            dx * dx + dy * dy <= 1.0
        }
        RoiShape::Polygon(points) => {
            let mut at = Vec::new();
            crossings(points, p.row, &mut at);
            at.iter().filter(|x| **x <= p.col).count() % 2 == 1
        }
    }
}

/// Welford accumulator.
#[derive(Default)]
struct Sum {
    n: u64,
    mean: f64,
    m2: f64,
    min: f64,
    max: f64,
}

impl Sum {
    #[inline(always)]
    fn add(&mut self, stored: i32, scale: &Scale) {
        if let Some((low, high)) = scale.padding
            && stored >= low
            && stored <= high
        {
            return;
        }
        let v = f64::from(stored) * scale.slope + scale.intercept;
        if self.n == 0 {
            (self.min, self.max) = (v, v);
        }
        self.n += 1;
        let delta = v - self.mean;
        self.mean += delta / self.n as f64;
        self.m2 += delta * (v - self.mean);
        self.min = self.min.min(v);
        self.max = self.max.max(v);
    }
}

/// The first column whose center is on or to the right of `edge` (`x + 0.5 >= edge`).
#[inline]
fn first_centre(edge: f64) -> usize {
    let mut x = (edge - 0.5).ceil().max(0.0) as usize;
    // `edge - 0.5` can round; the decision is made by the center itself.
    while (x as f64 + 0.5) < edge {
        x += 1;
    }
    while x > 0 && (x - 1) as f64 + 0.5 >= edge {
        x -= 1;
    }
    x
}

/// For a convex shape in a row (rectangle, ellipse): only the two ends are searched; interior
/// pixels are not tested a second time. `inside` must open once and close once, from left to right.
#[inline]
fn span(
    base: usize,
    x0: usize,
    x1: usize,
    inside: impl Fn(f64) -> bool,
    visit: &mut impl FnMut(Range<usize>),
) {
    let inside = |x: &usize| inside(*x as f64 + 0.5);
    let Some(first) = (x0..=x1).find(inside) else {
        return;
    };
    let last = (first..=x1).rev().find(inside).unwrap_or(first);
    visit(base + first..base + last + 1);
}

/// Gives the linear indices (`y * columns + x`) of pixels that are members of the shape, row by
/// row, as consecutive ranges. The range keeps the inner loop in the caller (there is no call per
/// pixel). Only the bounding box is scanned; no mask or image copy is allocated. `canceled` is
/// checked on every row.
pub fn members(
    columns: usize,
    rows: usize,
    shape: RoiShape,
    canceled: impl Fn() -> bool,
    mut visit: impl FnMut(Range<usize>),
) -> Result<(), RoiError> {
    if columns.checked_mul(rows).is_none_or(|n| n == 0) {
        return Err(RoiError::Missing);
    }
    let found = match shape {
        RoiShape::Rectangle(a, b) | RoiShape::Ellipse(a, b) => {
            rect(a, b).map(|(x, y, w, h)| (x, y, x + w, y + h))
        }
        RoiShape::Polygon(p) => bounds(p),
    };
    let Some((l, t, r, d)) = found else {
        return Err(RoiError::Empty);
    };
    // The ROI outside the image is clipped before conversion to integer (float → usize saturating).
    let clamp = |v: f64, size: usize| (v.max(0.0) as usize).min(size - 1);
    let (x0, x1) = (clamp(l.floor(), columns), clamp(r.ceil(), columns));
    let (y0, y1) = (clamp(t.floor(), rows), clamp(d.ceil(), rows));
    let mut at = Vec::new();
    for y in y0..=y1 {
        if canceled() {
            return Err(RoiError::Canceled);
        }
        let py = y as f64 + 0.5;
        let base = y * columns;
        match shape {
            RoiShape::Polygon(points) => {
                crossings(points, py, &mut at);
                if at.is_empty() {
                    continue;
                }
                at.sort_by(f64::total_cmp);
                // Even-odd rule: the center is a member if it lies in `[at[0], at[1])`, `[at[2],
                // at[3])`, ...
                for pair in at.chunks(2) {
                    let start = first_centre(pair[0]).max(x0);
                    let end = pair.get(1).map_or(x1 + 1, |&e| first_centre(e).min(x1 + 1));
                    if start < end {
                        visit(base + start..base + end);
                    }
                }
            }
            // Same arithmetic as `contains`; the bounds are not recomputed per pixel.
            RoiShape::Rectangle(..) => {
                if !(l < r && t < d && py >= t && py <= d) {
                    continue;
                }
                span(base, x0, x1, |px| px >= l && px <= r, &mut visit);
            }
            RoiShape::Ellipse(a, b) => {
                let Some((left, top, w, h)) = rect(a, b) else {
                    continue;
                };
                if !(w > 0.0 && h > 0.0) {
                    continue;
                }
                let dy = (py - (top + h / 2.0)) / (h * 0.5);
                let (cx, half) = (left + w / 2.0, w * 0.5);
                let within = |px: f64| {
                    let dx = (px - cx) / half;
                    dx * dx + dy * dy <= 1.0
                };
                span(base, x0, x1, within, &mut visit);
            }
        }
    }
    Ok(())
}

pub fn statistics<T: Copy + Into<i32>>(
    pixels: &[T],
    columns: usize,
    rows: usize,
    shape: RoiShape,
    scale: Scale,
    canceled: impl Fn() -> bool,
) -> Result<Stats, RoiError> {
    if columns.checked_mul(rows).is_none_or(|n| pixels.len() < n) {
        return Err(RoiError::Missing);
    }
    let mut sum = Sum::default();
    members(columns, rows, shape, canceled, |run| {
        for &stored in &pixels[run] {
            sum.add(stored.into(), &scale);
        }
    })?;
    if sum.n == 0 {
        return Err(RoiError::Empty);
    }
    let sd = (sum.m2 / sum.n as f64).max(0.0).sqrt();
    if [sum.mean, sd, sum.min, sum.max]
        .iter()
        .any(|v| !v.is_finite())
    {
        return Err(RoiError::Overflow);
    }
    Ok(Stats {
        count: sum.n,
        mean: sum.mean,
        sd,
        min: sum.min,
        max: sum.max,
    })
}
