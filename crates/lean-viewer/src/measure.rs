//! Measurement and marker model: drawing rules, labels, hit testing and ownership.
//!
//! Points are canvas (pixel edge) coordinates and belong to the image; they are not tied to a pane,
//! a slice number or a pixel buffer. The rules are the same as in C++ `viewer_canvas.cpp` /
//! `measurement.h`.

use std::collections::HashMap;

use lean_decode::FrameKey;
use lean_geometry::{
    PixelPoint, PixelSpacing, RoiShape, Stats, angle_degrees, distance_mm, is_simple_polygon,
    polygon_area_mm2,
};

use crate::input::Button;

/// The largest number of measurements and markers on one image (C++ `viewer_canvas.cpp:527`).
pub const LIMIT: usize = 256;
/// A drag shorter than this does not count as a measurement, in image pixels.
pub const MIN_LENGTH: f64 = 0.2;
/// The smallest size needed on both axes for a marker to count as visible, in logical screen
/// pixels.
pub const MIN_MARK: f64 = 3.0;
pub const BAD_POLYGON: &str = "ROI edges must not cross; pick at least 3 distinct points";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Length,
    Angle,
    Cobb,
    Ellipse,
    Rectangle,
    Polygon,
    RectMark,
    OvalMark,
}

impl Kind {
    /// Menu order.
    pub const ALL: [Kind; 8] = [
        Kind::Length,
        Kind::Angle,
        Kind::Cobb,
        Kind::Ellipse,
        Kind::Rectangle,
        Kind::Polygon,
        Kind::RectMark,
        Kind::OvalMark,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Length => "Length · drag (M)",
            Kind::Angle => "Angle · 3 points, the vertex is the second point",
            Kind::Cobb => "Cobb Angle · 4 points / 2 lines",
            Kind::Ellipse => "Ellipse ROI · drag (H)",
            Kind::Rectangle => "Rectangle ROI · drag",
            Kind::Polygon => "Polygon Area (mm²) · click points, finish with Enter",
            Kind::RectMark => "Rectangle Marker · drag (Ctrl+X)",
            Kind::OvalMark => "Oval Marker · drag (Ctrl+C)",
        }
    }

    /// A drawing without a numeric result.
    pub fn outline(self) -> bool {
        matches!(self, Kind::RectMark | Kind::OvalMark)
    }

    pub fn roi(self) -> bool {
        matches!(self, Kind::Ellipse | Kind::Rectangle | Kind::Polygon)
    }

    /// A tool that collects points with individual clicks.
    pub fn clicks(self) -> bool {
        matches!(self, Kind::Angle | Kind::Cobb | Kind::Polygon)
    }

    /// The first six tools, which can be assigned to the right button.
    pub fn assignable(self) -> bool {
        !self.outline()
    }

    fn needed(self) -> usize {
        match self {
            Kind::Angle | Kind::Polygon => 3,
            Kind::Cobb => 4,
            _ => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum RoiState {
    #[default]
    None,
    Pending,
    /// The queue was full; it is requested once more when the frame is shown again.
    Full,
    Done(Stats, &'static str),
    Failed(&'static str),
}

impl RoiState {
    pub fn text(&self) -> String {
        match self {
            RoiState::None => String::new(),
            RoiState::Pending => "Calculating…".into(),
            RoiState::Full => "The ROI queue is full; select the slice again to retry.".into(),
            RoiState::Failed(e) => (*e).into(),
            RoiState::Done(s, unit) => format!(
                "Mean {:.2} · SD {:.2} {unit}\nMin {:.2} · Max {:.2} · n={}",
                s.mean, s.sd, s.min, s.max, s.count
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    /// Unique for the whole process; the identity of a deleted measurement is not reused.
    pub id: u64,
    pub kind: Kind,
    pub points: Vec<PixelPoint>,
    /// Offset of the label from the last point, in image pixels.
    pub label_offset: (f64, f64),
    /// Increases every time the geometry changes; an old calculation result does not match.
    pub version: u64,
    pub stats: RoiState,
}

/// Physical scale of the image. Without reliable spacing the results are in pixel units.
#[derive(Debug, Clone, Copy)]
pub struct Calibration {
    /// `(column, row)` in mm.
    pub spacing: (f64, f64),
    pub physical: bool,
}

impl Measurement {
    pub fn shape(&self) -> Option<RoiShape<'_>> {
        match self.kind {
            Kind::Rectangle if self.points.len() == 2 => {
                Some(RoiShape::Rectangle(self.points[0], self.points[1]))
            }
            Kind::Ellipse if self.points.len() == 2 => {
                Some(RoiShape::Ellipse(self.points[0], self.points[1]))
            }
            Kind::Polygon => Some(RoiShape::Polygon(&self.points)),
            _ => None,
        }
    }

    /// Label text; `None` for markers and for a single point.
    pub fn label(&self, calibration: Calibration) -> Option<String> {
        if self.kind.outline() || self.points.len() < 2 {
            return None;
        }
        let physical = calibration.physical;
        let spacing = if physical {
            PixelSpacing::new(calibration.spacing.1, calibration.spacing.0)
        } else {
            PixelSpacing::new(1.0, 1.0)
        };
        let p = &self.points;
        match self.kind {
            Kind::Length => Some(format!(
                "{:.2} {}",
                distance_mm(p[0], p[1], spacing)?,
                if physical { "mm" } else { "px" }
            )),
            Kind::Angle | Kind::Cobb => {
                let angle = match (self.kind, p.len()) {
                    (Kind::Angle, 3) => angle_degrees(p[0], p[1], p[2], spacing),
                    (Kind::Cobb, 4) => {
                        let arm = |a: PixelPoint, b: PixelPoint| {
                            PixelPoint::new(b.col - a.col, b.row - a.row)
                        };
                        angle_degrees(
                            arm(p[0], p[1]),
                            PixelPoint::new(0.0, 0.0),
                            arm(p[2], p[3]),
                            spacing,
                        )
                        .map(|a| a.min(180.0 - a))
                    }
                    _ => None,
                };
                Some(angle.map_or_else(
                    || "Complete the points".to_string(),
                    |a| {
                        let unit = if physical { "" } else { " (pixel ratio)" };
                        format!("{a:.2}°{unit}")
                    },
                ))
            }
            _ => {
                let area = if self.kind == Kind::Polygon {
                    polygon_area_mm2(p, spacing)?
                } else {
                    let box_area = (p[1].col - p[0].col).abs()
                        * spacing.column
                        * (p[1].row - p[0].row).abs()
                        * spacing.row;
                    if self.kind == Kind::Ellipse {
                        box_area * std::f64::consts::FRAC_PI_4
                    } else {
                        box_area
                    }
                };
                let unit = if physical { "mm²" } else { "px²" };
                let stats = self.stats.text();
                let gap = if stats.is_empty() { "" } else { "\n" };
                Some(format!("{area:.2} {unit}{gap}{stats}"))
            }
        }
    }
}

/// A drawing in progress. It is pinned to the pane where it started and to the frame shown at that
/// moment; it is cancelled if the frame changes.
#[derive(Debug, Clone)]
pub struct Draft {
    pub pane: u64,
    pub key: FrameKey,
    pub kind: Kind,
    pub points: Vec<PixelPoint>,
    pub button: Button,
    /// The two-click method of the distance tool.
    pub click_length: bool,
}

impl Draft {
    /// Is this a tool drawn by dragging (finished on release)?
    pub fn dragged(&self) -> bool {
        !self.kind.clicks() && !(self.kind == Kind::Length && self.click_length)
    }

    pub fn long_enough(&self) -> bool {
        self.points.len() == 2
            && (self.points[1].col - self.points[0].col)
                .hypot(self.points[1].row - self.points[0].row)
                > MIN_LENGTH
    }

    /// Has the number of points needed by a click tool been reached (a polygon never finishes on
    /// its own).
    pub fn complete(&self) -> bool {
        matches!(self.kind, Kind::Angle | Kind::Cobb) && self.points.len() >= self.kind.needed()
    }

    /// The finished geometry, or the reason for rejecting it.
    pub fn accept(&self) -> Result<(), &'static str> {
        if self.kind == Kind::Polygon && !is_simple_polygon(&self.points) {
            return Err(BAD_POLYGON);
        }
        if self.points.len() < self.kind.needed() || self.points.iter().any(|p| !p.is_finite()) {
            return Err("The measurement points are not complete");
        }
        Ok(())
    }

    /// A temporary measurement for preview and drawing.
    pub fn preview(&self) -> Measurement {
        Measurement {
            id: 0,
            kind: self.kind,
            points: self.points.clone(),
            label_offset: (0.0, 0.0),
            version: 0,
            stats: RoiState::None,
        }
    }
}

/// Second corner of a marker: the image coordinate of the pointer, clamped to the image. By the
/// owner's decision the width and height of a rectangle marker are independent (C++ and an earlier
/// version forced a square); the start corner stays fixed and the opposite corner follows the
/// pointer.
pub fn outline_end(target: PixelPoint, (width, height): (f64, f64)) -> PixelPoint {
    PixelPoint::new(target.col.clamp(0.0, width), target.row.clamp(0.0, height))
}

/// Measurements per image. If the same real frame is open in several panes it is drawn from a
/// single set.
#[derive(Default)]
pub struct Store {
    frames: HashMap<FrameKey, Vec<Measurement>>,
    last_id: u64,
}

impl Store {
    pub fn get(&self, key: &FrameKey) -> &[Measurement] {
        self.frames.get(key).map_or(&[], Vec::as_slice)
    }

    /// Adds nothing if the limit is reached and does not touch the existing ones.
    pub fn add(&mut self, key: &FrameKey, mut measurement: Measurement) -> Option<u64> {
        let list = self.frames.entry(key.clone()).or_default();
        if list.len() >= LIMIT {
            return None;
        }
        self.last_id += 1;
        measurement.id = self.last_id;
        list.push(measurement);
        Some(self.last_id)
    }

    pub fn find_mut(&mut self, key: &FrameKey, id: u64) -> Option<&mut Measurement> {
        self.frames.get_mut(key)?.iter_mut().find(|m| m.id == id)
    }

    /// A calculation result is written only to the same image, identity and geometry version.
    pub fn apply(&mut self, key: &FrameKey, id: u64, version: u64, state: RoiState) -> bool {
        match self.find_mut(key, id) {
            Some(m) if m.version == version => {
                m.stats = state;
                true
            }
            _ => false,
        }
    }

    /// Deletes the last measurement of the image.
    pub fn undo(&mut self, key: &FrameKey) -> Option<u64> {
        let list = self.frames.get_mut(key)?;
        let id = list.pop()?.id;
        if list.is_empty() {
            self.frames.remove(key);
        }
        Some(id)
    }

    /// The measurements and markers of this image only.
    pub fn clear_frame(&mut self, key: &FrameKey) -> Vec<u64> {
        self.frames
            .remove(key)
            .map(|l| l.into_iter().map(|m| m.id).collect())
            .unwrap_or_default()
    }

    /// The whole study; the identity counter continues.
    /// When a tab is left, a pending ROI calculation is cancelled; on returning to the tab it is
    /// requested again when the frame is shown (`Full` → `retry_roi`).
    pub fn requeue_pending(&mut self) {
        for m in self.frames.values_mut().flatten() {
            if m.stats == RoiState::Pending {
                m.stats = RoiState::Full;
            }
        }
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }

    pub fn total(&self) -> usize {
        self.frames.values().map(Vec::len).sum()
    }
}

type Point = (f64, f64);

fn segment_distance(p: Point, a: Point, b: Point) -> f64 {
    let v = (b.0 - a.0, b.1 - a.1);
    let d = v.0 * v.0 + v.1 * v.1;
    let t = if d > 0.0 {
        (((p.0 - a.0) * v.0 + (p.1 - a.1) * v.1) / d).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.0 - a.0 - v.0 * t).hypot(p.1 - a.1 - v.1 * t)
}

/// The on-screen line segments of a measurement (drawing and hit testing use the same geometry).
pub fn strokes(kind: Kind, points: &[Point]) -> Vec<Vec<Point>> {
    if points.len() < 2 {
        return Vec::new();
    }
    let (a, b) = (points[0], points[1]);
    match kind {
        Kind::Ellipse | Kind::OvalMark => {
            let c = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let r = ((b.0 - a.0).abs() / 2.0, (b.1 - a.1).abs() / 2.0);
            vec![
                (0..=96)
                    .map(|i| {
                        let t = f64::from(i) * std::f64::consts::TAU / 96.0;
                        (c.0 + r.0 * t.cos(), c.1 + r.1 * t.sin())
                    })
                    .collect(),
            ]
        }
        Kind::Rectangle | Kind::RectMark => vec![vec![a, (b.0, a.1), b, (a.0, b.1), a]],
        Kind::Cobb => points
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| c.to_vec())
            .collect(),
        Kind::Polygon => {
            let mut closed = points.to_vec();
            closed.push(a);
            vec![closed]
        }
        _ => vec![points.to_vec()],
    }
}

/// A measurement that takes part in hit testing: kind, screen points and label box.
#[cfg(test)]
pub type Shape = (Kind, Vec<(f64, f64)>, Option<((f64, f64), (f64, f64))>);

/// The measurement at point `at`: `(index, is it the label)`. The one closer than 8 logical pixels
/// to the label or 12 to a line; scanned from last to first (C++ `hitMeasurement`). `shapes`:
/// screen points and label box.
#[cfg(test)]
pub fn hit(at: Point, shapes: &[Shape]) -> Option<(usize, bool)> {
    let drawn: Vec<Drawn> = shapes
        .iter()
        .map(|(kind, points, label)| (strokes(*kind, points), *label))
        .collect();
    hit_strokes(at, &drawn)
}

/// The lines drawn on screen and the label box (in a rotated image the lines are carried over from
/// the canvas).
pub type Drawn = (Vec<Vec<Point>>, Option<((f64, f64), (f64, f64))>);

/// The same rule as `hit`; the lines are given ready-made.
pub fn hit_strokes(at: Point, shapes: &[Drawn]) -> Option<(usize, bool)> {
    let mut best = 12.0;
    let mut found = None;
    for (i, (lines, label)) in shapes.iter().enumerate().rev() {
        if let Some((min, max)) = label {
            let d = (at.0 - at.0.clamp(min.0, max.0)).hypot(at.1 - at.1.clamp(min.1, max.1));
            if d <= 8.0 && d < best {
                (best, found) = (d, Some((i, true)));
            }
        }
        for stroke in lines {
            for pair in stroke.windows(2) {
                let d = segment_distance(at, pair[0], pair[1]);
                if d < best {
                    (best, found) = (d, Some((i, false)));
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use lean_decode::SourceRevision;
    use std::path::Path;

    fn p(col: f64, row: f64) -> PixelPoint {
        PixelPoint::new(col, row)
    }

    fn key(name: &str, size: u64) -> FrameKey {
        FrameKey::new(Path::new(name), 0, SourceRevision::new(size, None))
    }

    fn made(kind: Kind, points: Vec<PixelPoint>) -> Measurement {
        Measurement {
            id: 0,
            kind,
            points,
            label_offset: (0.0, 0.0),
            version: 0,
            stats: RoiState::None,
        }
    }

    /// Reference A: spacing [2 mm row, 0.5 mm column]; `spacing` here is `(column, row)`.
    #[test]
    fn labels_use_column_and_row_spacing() {
        let c = Calibration {
            spacing: (0.5, 2.0),
            physical: true,
        };
        let ends = vec![p(1.0, 1.0), p(7.0, 3.0)];
        let label = |kind| made(kind, ends.clone()).label(c).unwrap();
        assert_eq!(label(Kind::Length), "5.00 mm");
        assert_eq!(label(Kind::Rectangle), "12.00 mm²");
        assert_eq!(label(Kind::Ellipse), "9.42 mm²");
        let unknown = Calibration {
            physical: false,
            ..c
        };
        assert_eq!(
            made(Kind::Length, ends.clone()).label(unknown).unwrap(),
            "6.32 px"
        );
        assert_eq!(
            made(Kind::Rectangle, ends.clone()).label(unknown).unwrap(),
            "12.00 px²"
        );
        let angle = made(Kind::Angle, vec![p(4.0, 0.0), p(0.0, 0.0), p(0.0, 4.0)]);
        assert_eq!(angle.label(unknown).unwrap(), "90.00° (pixel ratio)");
        assert_eq!(
            made(Kind::Length, vec![p(2.0, 2.0), p(2.0, 2.0)])
                .label(c)
                .unwrap(),
            "0.00 mm"
        );
        assert_eq!(made(Kind::RectMark, ends).label(c), None);
    }

    #[test]
    fn cobb_takes_the_acute_angle() {
        let c = Calibration {
            spacing: (1.0, 1.0),
            physical: true,
        };
        let h = 75.0_f64.sqrt();
        let cobb = made(
            Kind::Cobb,
            vec![p(0.0, 0.0), p(10.0, 0.0), p(20.0, 0.0), p(15.0, h)],
        );
        assert_eq!(cobb.label(c).unwrap(), "60.00°");
    }

    #[test]
    fn limit_is_per_image_and_never_overwrites() {
        let mut store = Store::default();
        let (a, b) = (key("a", 1), key("b", 1));
        let first = store.add(&a, made(Kind::Length, vec![p(0.0, 0.0), p(1.0, 0.0)]));
        for _ in 1..LIMIT {
            assert!(store.add(&a, made(Kind::OvalMark, Vec::new())).is_some());
        }
        assert_eq!(store.add(&a, made(Kind::Length, Vec::new())), None);
        assert_eq!(store.get(&a).len(), LIMIT);
        assert_eq!(Some(store.get(&a)[0].id), first);
        assert!(store.add(&b, made(Kind::Length, Vec::new())).is_some());
        // The same path with a changed source revision does not receive the old geometry.
        assert!(store.get(&key("a", 2)).is_empty());
        let last = store.get(&a).last().unwrap().id;
        assert_eq!(store.undo(&a), Some(last));
        assert_eq!(store.clear_frame(&a).len(), LIMIT - 1);
        assert_eq!(store.total(), 1);
        // A deleted identity is not handed out again.
        assert!(store.add(&a, made(Kind::Length, Vec::new())).unwrap() > last);
    }

    #[test]
    fn late_results_never_reach_moved_deleted_or_recreated_measurements() {
        let mut store = Store::default();
        let a = key("a", 1);
        let id = store.add(&a, made(Kind::Rectangle, vec![p(0.0, 0.0), p(1.0, 1.0)]));
        let id = id.unwrap();
        store.find_mut(&a, id).unwrap().version = 2;
        assert!(!store.apply(&a, id, 0, RoiState::Failed("old error")));
        assert_eq!(store.get(&a)[0].stats, RoiState::None);
        assert!(store.apply(&a, id, 2, RoiState::Pending));
        store.undo(&a);
        let next = store.add(&a, made(Kind::Rectangle, Vec::new())).unwrap();
        assert!(next != id && !store.apply(&a, id, 2, RoiState::Failed("deleted")));
        assert_eq!(store.get(&a)[0].stats, RoiState::None);
    }

    /// Rectangle marker: the opposite corner is the pointer (wide and tall rectangles, four
    /// directions); it is clamped only to the image border; the drawing is a closed path with four
    /// corners.
    #[test]
    fn rectangle_mark_follows_the_cursor_in_every_direction() {
        let size = (10.0, 10.0);
        let anchor = p(5.0, 5.0);
        for (target, want) in [
            (p(9.0, 6.0), (9.0, 6.0)),    // wide, down-right
            (p(4.0, 0.5), (4.0, 0.5)),    // tall, up-left
            (p(1.0, 8.0), (1.0, 8.0)),    // down-left
            (p(8.0, 2.0), (8.0, 2.0)),    // up-right
            (p(80.0, -3.0), (10.0, 0.0)), // clamping
        ] {
            let end = outline_end(target, size);
            assert_eq!((end.col, end.row), want);
        }
        let wide = outline_end(p(9.0, 6.0), size);
        let (w, h) = (wide.col - anchor.col, wide.row - anchor.row);
        assert!(w > 3.0 * h, "wide: {w}×{h}");
        let tall = outline_end(p(5.5, 0.0), size);
        let (w, h) = (tall.col - anchor.col, anchor.row - tall.row);
        assert!(h > 3.0 * w, "long: {w}×{h}");
        let m = made(Kind::RectMark, vec![anchor, wide]);
        let c = Calibration {
            spacing: (0.5, 2.0),
            physical: true,
        };
        assert_eq!(m.label(c), None, "a marker has no numeric label");
    }

    #[test]
    fn hit_prefers_the_newest_and_respects_distances() {
        let shapes = vec![
            (Kind::Length, vec![(0.0, 0.0), (100.0, 0.0)], None),
            (
                Kind::Length,
                vec![(0.0, 4.0), (100.0, 4.0)],
                Some(((110.0, 10.0), (150.0, 30.0))),
            ),
        ];
        assert_eq!(hit((50.0, 3.0), &shapes), Some((1, false)));
        assert_eq!(hit((50.0, 0.0), &shapes), Some((0, false)));
        assert_eq!(hit((50.0, 16.0), &shapes), None);
        assert_eq!(hit((120.0, 37.9), &shapes), Some((1, true)));
        assert_eq!(hit((120.0, 38.1), &shapes), None);
    }

    #[test]
    fn polygon_rejects_crossing_and_needs_three_points() {
        let draft = |points| Draft {
            pane: 1,
            key: key("a", 1),
            kind: Kind::Polygon,
            points,
            button: Button::Left,
            click_length: false,
        };
        assert!(draft(vec![p(0.0, 0.0), p(1.0, 0.0)]).accept().is_err());
        assert!(
            draft(vec![p(0.0, 0.0), p(2.0, 2.0), p(2.0, 0.0), p(0.0, 2.0)])
                .accept()
                .is_err()
        );
        assert!(
            draft(vec![p(0.0, 0.0), p(2.0, 0.0), p(0.0, 2.0)])
                .accept()
                .is_ok()
        );
    }
}
