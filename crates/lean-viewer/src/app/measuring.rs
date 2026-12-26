//! Measurement interaction: drawing, moving, deleting, the ROI job and the screen layer.
//!
//! The rules follow C++ `viewer_canvas.cpp`. A drawing in progress is pinned to the frame DISPLAYED
//! in the pane where it started; it is cancelled when another slice is requested in that pane, when
//! the series or layout changes, or when a dialog opens.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use egui::{Color32, FontId, Pos2, Stroke, StrokeKind, Vec2};
use lean_decode::FrameKey;
use lean_geometry::PixelPoint;

use super::App;
use crate::input::{Button, Tool};
use crate::label::{self, Ask, Placed};
use crate::measure::{
    self, Calibration, Draft, Kind, LIMIT, MIN_MARK, Measurement, RoiState, outline_end,
};
use crate::roi_job::{Done, Job};

/// C++ default measurement color `#ff4040`.
const LABEL_BACK: Color32 = Color32::from_rgba_premultiplied(5, 12, 16, 210);

/// A measurement grabbed with Ctrl+left.
pub struct Moving {
    pane: u64,
    key: FrameKey,
    id: u64,
    label: bool,
    last: (f64, f64),
    /// Starting state for Esc.
    original: Measurement,
    moved: bool,
    /// Offset equivalent of the label position visible on screen (which may have been placed
    /// automatically).
    base: (f64, f64),
}

/// Up to this distance the leader line keeps its original dashed look (logical units).
const DASHED_REACH: f32 = 48.0;

/// The last label placement of a pane; it is not recomputed while the inputs are the same.
pub struct LabelCache {
    asks: Vec<Ask>,
    area: egui::Rect,
    obstacles: Vec<egui::Rect>,
    placed: Vec<Placed>,
}

/// A label to draw and to hit-test.
pub struct Label {
    pub id: u64,
    /// The box or, if there is no room, a marker (the full box when selected or hovered).
    pub rect: egui::Rect,
    /// `false`: marker.
    pub full: bool,
    galley: Arc<egui::Galley>,
}

/// Timings of one ROI result (for measurement).
#[derive(Debug, Clone, Copy)]
pub struct RoiTiming {
    /// From queuing to the result being applied.
    pub total: Duration,
    pub compute: Duration,
    pub applied: Instant,
}

impl App {
    /// Is the frame on screen in the pane the requested frame? A measurement starts only then (C++
    /// `setMeasurementEnabled`).
    pub(super) fn measurable(&self, index: usize) -> Option<FrameKey> {
        let pane = &self.panes[index];
        let shown = pane.shown.as_ref()?;
        (shown.request.slice == pane.slice)
            .then(|| self.shown_slice(index))
            .flatten()
            .map(|s| s.key.clone())
    }

    /// Measurements of the frame displayed in the pane.
    pub fn measurements_in(&self, index: usize) -> &[Measurement] {
        self.shown_slice(index)
            .map_or(&[], |s| self.measures.get(&s.key))
    }

    pub fn calibration_in(&self, index: usize) -> Option<Calibration> {
        let shown = self.panes.get(index)?.shown.as_ref()?;
        Some(Calibration {
            spacing: shown.spacing,
            physical: !shown.spacing_assumed,
        })
    }

    pub fn draft_in(&self, index: usize) -> Option<&Draft> {
        let id = self.panes[index].id;
        self.drafts.iter().find(|d| d.pane == id)
    }

    fn drop_draft(&mut self, pane: u64) -> bool {
        let before = self.drafts.len();
        self.drafts.retain(|d| d.pane != pane);
        if self.held.is_some_and(|(p, _)| p == pane) {
            self.held = None;
        }
        before != self.drafts.len()
    }

    /// Drops every drawing in progress (tool, dialog and focus changes).
    pub(super) fn cancel_drafts(&mut self) {
        self.drafts.clear();
        self.held = None;
    }

    /// A half-finished operation in a pane that disappears, is hidden or changes frame is not
    /// carried to another frame.
    pub(super) fn validate_measure(&mut self) {
        let shown: Vec<FrameKey> = (0..self.panes.len())
            .filter(|&i| self.visible(i))
            .filter_map(|i| self.shown_slice(i).map(|s| s.key.clone()))
            .collect();
        self.roi.show(shown);
        self.validate_ink();
        let keep = |app: &App, pane: u64, key: &FrameKey| {
            app.dialog.is_none()
                && app
                    .index_of(pane)
                    .is_some_and(|i| app.visible(i) && app.measurable(i).is_some_and(|k| k == *key))
        };
        let lost: Vec<u64> = self
            .drafts
            .iter()
            .filter(|d| !keep(self, d.pane, &d.key))
            .map(|d| d.pane)
            .collect();
        for pane in lost {
            self.drop_draft(pane);
        }
        if self
            .moving
            .as_ref()
            .is_some_and(|m| !keep(self, m.pane, &m.key))
        {
            self.end_move();
        }
    }

    /// The selected tool on the left button; on the right button, the assigned measurement tool
    /// that has not been used up yet.
    pub(super) fn measure_tool(&self, index: usize, button: Button) -> Option<Kind> {
        match button {
            Button::Left if !self.modifiers.control_key() => match self.tool {
                Tool::Measure(kind) => Some(kind),
                _ => None,
            },
            Button::Right => match self.right_tool {
                Tool::Measure(kind) if !self.right_spent.contains(&self.panes[index].id) => {
                    Some(kind)
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn measure_press(&mut self, index: usize, button: Button, kind: Kind) {
        // When a measurement starts, cine stops and the pane returns to the visible frame; the
        // measurement is bound to that frame. `measurable` requires the requested and the visible
        // frame to be the same: stopping comes first.
        self.stop_cine_in(index, crate::cine::Stop::Measure);
        let Some(key) = self.measurable(index) else {
            return;
        };
        let Some(p) = self.inside_picture(index, self.cursor) else {
            return;
        };
        let p = PixelPoint::new(p.0, p.1);
        let pane = self.panes[index].id;
        let click_length = kind == Kind::Length && self.click_length;
        let continues = self
            .drafts
            .iter()
            .position(|d| d.pane == pane && d.kind == kind && !d.dragged());
        let draft = |points| Draft {
            pane,
            key,
            kind,
            points,
            button,
            click_length,
        };
        if click_length {
            match continues {
                Some(at) => {
                    self.drafts[at].points[1] = p;
                    if self.drafts[at].long_enough() {
                        self.finish(at);
                    }
                }
                None => {
                    self.drop_draft(pane);
                    self.drafts.push(draft(vec![p, p]));
                }
            }
        } else if kind.clicks() {
            let at = match continues {
                Some(at) => {
                    self.drafts[at].points.push(p);
                    at
                }
                None => {
                    self.drop_draft(pane);
                    self.drafts.push(draft(vec![p]));
                    self.drafts.len() - 1
                }
            };
            if self.drafts[at].complete() {
                self.finish(at);
            }
        } else {
            self.drop_draft(pane);
            self.drafts.push(draft(vec![p, p]));
            self.held = Some((pane, button));
        }
        self.redraw();
    }

    /// A second quick press during a click-drawn measurement: it finishes a polygon; for the others
    /// it is the next point.
    pub(super) fn measure_continue(&mut self, index: usize, double: bool) -> bool {
        let pane = self.panes[index].id;
        let Some(at) = self
            .drafts
            .iter()
            .position(|d| d.pane == pane && !d.dragged())
        else {
            return false;
        };
        let (kind, button) = (self.drafts[at].kind, self.drafts[at].button);
        if button != Button::Left || self.measure_tool(index, button) != Some(kind) {
            return false;
        }
        if double && kind == Kind::Polygon {
            // The first press of the pair has already added the point.
            self.finish(at);
        } else {
            self.measure_press(index, button, kind);
        }
        self.redraw();
        true
    }

    /// Enter: finishes the polygon in the active pane.
    pub fn finish_polygon(&mut self) {
        let Some(pane) = self.panes.get(self.active).map(|p| p.id) else {
            return;
        };
        if let Some(at) = self
            .drafts
            .iter()
            .position(|d| d.pane == pane && d.kind == Kind::Polygon)
        {
            self.finish(at);
            self.redraw();
        }
    }

    fn finish(&mut self, at: usize) {
        let draft = self.drafts.remove(at);
        if self.held.is_some_and(|(p, _)| p == draft.pane) {
            self.held = None;
        }
        if let Err(reason) = draft.accept() {
            self.status = reason.into();
            return;
        }
        let Some(id) = self.measures.add(&draft.key, draft.preview()) else {
            self.status = format!("An image can hold at most {LIMIT} measurements and markers.");
            return;
        };
        if draft.kind.roi()
            && let Some(index) = self.index_of(draft.pane)
        {
            self.submit_roi(index, &draft.key, id);
        }
        self.double.measurement_done(Instant::now());
        self.consume_tool(draft.pane);
    }

    /// C++ `measurementFinished`: with the setting on, all panes return to Scroll; the right-button
    /// assignment is used up.
    fn consume_tool(&mut self, pane: u64) {
        self.right_spent.insert(pane);
        if self.return_to_scroll {
            self.tool = Tool::Scroll;
            self.right_spent.extend(self.panes.iter().map(|p| p.id));
        }
        self.cancel_drafts();
    }

    /// Right-button assignment from the toolbar, the measurement menu or the overflow menu. It
    /// takes effect immediately; only Settings > Save writes it to the settings file. It starts no
    /// work on the image.
    pub fn assign_right(&mut self, tool: Tool) {
        if !tool.right_assignable() {
            return;
        }
        self.right_tool = tool;
        self.right_spent.clear();
        self.status = format!(
            "Right button: {} · for this session (Settings > Save makes it permanent)",
            tool.right_name()
        );
    }

    fn logical_scale(&self, index: usize) -> Option<(f64, f64)> {
        let shown = self.panes[index].shown.as_ref()?;
        let quad = self.quad_in(index)?;
        let ppp = f64::from(self.ctx.pixels_per_point());
        Some((
            quad.rect.w / f64::from(shown.columns) / ppp,
            quad.rect.h / f64::from(shown.rows) / ppp,
        ))
    }

    /// The second point when drawing by dragging.
    fn drag_end_point(&self, index: usize, draft: &Draft, at: (f64, f64)) -> Option<PixelPoint> {
        if draft.kind.outline() {
            let shown = self.panes[index].shown.as_ref()?;
            let p = self.canvas_point(index, at)?;
            Some(outline_end(
                PixelPoint::new(p.0, p.1),
                (f64::from(shown.columns), f64::from(shown.rows)),
            ))
        } else {
            self.inside_picture(index, at)
                .map(|p| PixelPoint::new(p.0, p.1))
        }
    }

    /// Mouse move. `true`: the event belonged to a measurement.
    pub(super) fn measure_drag(&mut self, at: (f64, f64)) -> bool {
        if self.moving.is_some() {
            self.move_to(at);
            return true;
        }
        if let Some((pane, _)) = self.held {
            if let Some(index) = self.index_of(pane)
                && let Some(i) = self.drafts.iter().position(|d| d.pane == pane)
                && let Some(p) = self.drag_end_point(index, &self.drafts[i], at)
            {
                self.drafts[i].points[1] = p;
                self.redraw();
            }
            return true;
        }
        // Preview without a button for the two-click length.
        if self.drag.is_none() {
            for i in 0..self.drafts.len() {
                if self.drafts[i].click_length
                    && let Some(index) = self.index_of(self.drafts[i].pane)
                    && let Some(p) = self.inside_picture(index, at)
                {
                    self.drafts[i].points[1] = PixelPoint::new(p.0, p.1);
                    self.redraw();
                }
            }
        }
        false
    }

    /// Button release. `true`: the event belonged to a measurement.
    pub(super) fn measure_release(&mut self, button: Button) -> bool {
        if button == Button::Left && self.moving.is_some() {
            self.move_to(self.cursor);
            self.end_move();
            self.redraw();
            return true;
        }
        let Some((pane, held)) = self.held else {
            return false;
        };
        if held != button {
            return false;
        }
        self.held = None;
        let (Some(index), Some(at)) = (
            self.index_of(pane),
            self.drafts.iter().position(|d| d.pane == pane),
        ) else {
            return true;
        };
        let visible = if self.drafts[at].kind.outline() {
            if let Some(p) = self.drag_end_point(index, &self.drafts[at], self.cursor) {
                self.drafts[at].points[1] = p;
            }
            let d = &self.drafts[at];
            self.logical_scale(index).is_some_and(|(x, y)| {
                (d.points[1].col - d.points[0].col).abs() * x >= MIN_MARK
                    && (d.points[1].row - d.points[0].row).abs() * y >= MIN_MARK
            })
        } else {
            self.drafts[at].long_enough()
        };
        if visible {
            self.finish(at);
        } else {
            self.drop_draft(pane);
        }
        self.redraw();
        true
    }

    /// Ctrl+left: grabs the measurement under the pointer, or its label.
    pub(super) fn begin_move(&mut self, index: usize) -> bool {
        let Some(key) = self.measurable(index) else {
            return false;
        };
        let Some((id, label)) = self.hit_measurement(index, self.cursor) else {
            return false;
        };
        let Some(original) = self.measures.get(&key).iter().find(|m| m.id == id) else {
            return false;
        };
        let pane = self.panes[index].id;
        let base = self
            .shown_label_offset(index, original)
            .unwrap_or(original.label_offset);
        let original = original.clone();
        self.selected_measure = Some(id);
        self.moving = Some(Moving {
            pane,
            key,
            id,
            label,
            last: self.cursor,
            original,
            moved: false,
            base,
        });
        self.drop_draft(pane);
        true
    }

    fn shown_label_offset(&self, index: usize, m: &Measurement) -> Option<(f64, f64)> {
        let rect = self
            .labels_in(index)
            .into_iter()
            .find(|l| l.id == m.id)?
            .rect;
        let last = *m.points.last()?;
        let anchor = self.screen(
            index,
            &[PixelPoint::new(
                last.col + m.label_offset.0,
                last.row + m.label_offset.1,
            )],
        )?[0];
        let ppp = f64::from(self.ctx.pixels_per_point());
        let window = |x: f64, y: f64| self.canvas_point(index, (x * ppp, y * ppp));
        let a = window(anchor.0 + 8.0, anchor.1 + 8.0)?;
        let b = window(f64::from(rect.left()), f64::from(rect.top()))?;
        Some((m.label_offset.0 + b.0 - a.0, m.label_offset.1 + b.1 - a.1))
    }

    fn move_to(&mut self, at: (f64, f64)) {
        let Some(mut moving) = self.moving.take() else {
            return;
        };
        if let Some(index) = self.index_of(moving.pane)
            && at != moving.last
            && let (Some(a), Some(b)) = (
                self.canvas_point(index, moving.last),
                self.canvas_point(index, at),
            )
        {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let first = !moving.moved;
            moving.last = at;
            moving.moved = true;
            if let Some(m) = self.measures.find_mut(&moving.key, moving.id) {
                if moving.label {
                    // An automatically placed label is dragged from where it appears.
                    if first {
                        m.label_offset = moving.base;
                    }
                    m.label_offset.0 += dx;
                    m.label_offset.1 += dy;
                } else {
                    for p in &mut m.points {
                        p.col += dx;
                        p.row += dy;
                    }
                    if m.kind.roi() {
                        // The old statistics are invalid at once; new ones are requested on
                        // release.
                        m.version += 1;
                        m.stats = RoiState::None;
                        self.roi.cancel(m.id);
                    }
                }
            }
            self.redraw();
        }
        self.moving = Some(moving);
    }

    /// Leaves the move where it is and requests statistics if the body was moved.
    pub(super) fn end_move(&mut self) {
        let Some(moving) = self.moving.take() else {
            return;
        };
        if moving.moved
            && !moving.label
            && moving.original.kind.roi()
            && let Some(index) = self.index_of(moving.pane)
        {
            self.submit_roi(index, &moving.key, moving.id);
        }
    }

    /// Esc: cancels the move or the drawing in progress in the active pane.
    pub(super) fn escape_measure(&mut self) -> bool {
        if let Some(moving) = self.moving.take() {
            let index = self.index_of(moving.pane);
            if let Some(m) = self.measures.find_mut(&moving.key, moving.id) {
                let version = m.version;
                *m = moving.original.clone();
                // The version is not rolled back: a computation result from in between will not
                // match.
                m.version = version + 1;
                if moving.moved
                    && !moving.label
                    && m.kind.roi()
                    && !matches!(m.stats, RoiState::Done(..) | RoiState::Failed(_))
                    && let Some(index) = index
                {
                    self.submit_roi(index, &moving.key, moving.id);
                }
            }
            return true;
        }
        let Some(pane) = self.panes.get(self.active).map(|p| p.id) else {
            return false;
        };
        self.drop_draft(pane)
    }

    /// Ctrl+Z: undoes the drawing in progress if there is one, otherwise the last measurement of
    /// the active image.
    pub fn undo_measurement(&mut self) {
        let Some(pane) = self.panes.get(self.active).map(|p| p.id) else {
            return;
        };
        if self.drop_draft(pane) {
            return;
        }
        self.end_move();
        let Some(key) = self.shown_slice(self.active).map(|s| s.key.clone()) else {
            return;
        };
        if let Some(id) = self.measures.undo(&key) {
            self.roi.cancel(id);
        }
    }

    /// Delete: only the measurements and markers of the active image.
    pub fn clear_slice_measurements(&mut self) {
        let Some(pane) = self.panes.get(self.active).map(|p| p.id) else {
            return;
        };
        self.drop_draft(pane);
        self.moving = None;
        self.ink_clear(self.active);
        let Some(key) = self.shown_slice(self.active).map(|s| s.key.clone()) else {
            return;
        };
        for id in self.measures.clear_frame(&key) {
            self.roi.cancel(id);
        }
    }

    /// The whole study (separate button) and closing the study.
    pub fn clear_study_measurements(&mut self) {
        self.cancel_drafts();
        self.moving = None;
        self.roi.cancel_all();
        self.measures.clear();
    }

    /// Only the measurements of this study; those of the patient's other studies stay.
    pub(super) fn clear_measurements_of(&mut self, part: &super::session::Part) {
        self.cancel_drafts();
        self.moving = None;
        for s in part.study().stacks.iter().flat_map(|s| &s.slices) {
            for id in self.measures.clear_frame(&s.key) {
                self.roi.cancel(id);
            }
        }
    }

    /// "Delete all measurements and markers in the active study". Pen strokes stay (Delete removes
    /// them).
    pub fn clear_active_study(&mut self) {
        let Some(part) = self.active_part().cloned() else {
            return;
        };
        self.clear_measurements_of(&part);
    }

    pub(super) fn submit_roi(&mut self, index: usize, key: &FrameKey, id: u64) {
        let Some(slice) = self.shown_slice(index).filter(|s| s.key == *key) else {
            return;
        };
        let expected = slice.expected.clone();
        let series = self.panes[index].series;
        let study = self.study_gen;
        let Some(m) = self.measures.find_mut(key, id) else {
            return;
        };
        m.stats = RoiState::Pending;
        self.roi_submitted += 1;
        let job = Job {
            id,
            version: m.version,
            study,
            series,
            key: key.clone(),
            expected,
            measurement: m.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            queued: Instant::now(),
        };
        if !self.roi.push(job) {
            m.stats = RoiState::Full;
        }
    }

    /// When a frame is displayed: ROIs that could not be computed because the queue was full are
    /// requested once more.
    pub(super) fn retry_roi(&mut self, index: usize) {
        let Some(key) = self.shown_slice(index).map(|s| s.key.clone()) else {
            return;
        };
        let full: Vec<u64> = self
            .measures
            .get(&key)
            .iter()
            .filter(|m| m.stats == RoiState::Full)
            .map(|m| m.id)
            .collect();
        for id in full {
            self.submit_roi(index, &key, id);
        }
    }

    pub fn roi_done(&mut self, done: Done) {
        self.roi_decodes = done.physical_decodes;
        self.roi_sources[done.source as usize] += 1;
        if done.study != self.study_gen {
            return;
        }
        let state = match done.outcome {
            Ok((stats, unit)) => RoiState::Done(stats, unit),
            Err(e) => RoiState::Failed(e),
        };
        if self.measures.apply(&done.key, done.id, done.version, state) {
            self.roi_log.push(RoiTiming {
                total: done.queued.elapsed(),
                compute: done.compute,
                applied: Instant::now(),
            });
            self.redraw();
        }
    }

    fn screen(&self, index: usize, points: &[PixelPoint]) -> Option<Vec<(f64, f64)>> {
        let shown = self.panes[index].shown.as_ref()?;
        let quad = self.quad_in(index)?;
        let ppp = f64::from(self.ctx.pixels_per_point());
        let size = (f64::from(shown.columns), f64::from(shown.rows));
        Some(
            points
                .iter()
                .map(|p| {
                    let s = quad.to_screen((p.col, p.row), size);
                    (s.0 / ppp, s.1 / ppp)
                })
                .collect(),
        )
    }

    /// Measurement lines are built on the canvas and then moved to the screen (a rotated ellipse or
    /// rectangle comes out right).
    fn screen_strokes(&self, index: usize, m: &Measurement) -> Option<Vec<Vec<(f64, f64)>>> {
        let shown = self.panes[index].shown.as_ref()?;
        let quad = self.quad_in(index)?;
        let ppp = f64::from(self.ctx.pixels_per_point());
        let size = (f64::from(shown.columns), f64::from(shown.rows));
        let canvas: Vec<(f64, f64)> = m.points.iter().map(|p| (p.col, p.row)).collect();
        Some(
            measure::strokes(m.kind, &canvas)
                .into_iter()
                .map(|s| {
                    s.into_iter()
                        .map(|p| {
                            let s = quad.to_screen(p, size);
                            (s.0 / ppp, s.1 / ppp)
                        })
                        .collect()
                })
                .collect(),
        )
    }

    pub(super) fn picture_rect(&self, index: usize) -> egui::Rect {
        let v = self.panes[index].viewport;
        let ppp = f64::from(self.ctx.pixels_per_point());
        egui::Rect::from_min_max(
            Pos2::new((v.x / ppp) as f32, (v.y / ppp) as f32),
            Pos2::new(((v.x + v.w) / ppp) as f32, ((v.y + v.h) / ppp) as f32),
        )
    }

    /// Label placement of the pane (drawing and hit-testing use the same result).
    pub fn labels_in(&self, index: usize) -> Vec<Label> {
        let Some(calibration) = self.calibration_in(index) else {
            return Vec::new();
        };
        let pane = self.panes[index].id;
        let first = self
            .moving
            .as_ref()
            .filter(|m| m.pane == pane)
            .map(|m| m.id)
            .or(self.selected_measure);
        let draft = self.draft_in(index).map(Draft::preview);
        let mut found = Vec::new();
        let mut asks = Vec::new();
        for m in self.measurements_in(index).iter().chain(&draft) {
            let Some(text) = m.label(calibration) else {
                continue;
            };
            let Some(last) = m.points.last() else {
                continue;
            };
            let at = PixelPoint::new(last.col + m.label_offset.0, last.row + m.label_offset.1);
            let Some(anchor) = self.screen(index, &[at]).map(|p| p[0]) else {
                continue;
            };
            let galley = self.ctx.fonts_mut(|f| {
                f.layout_no_wrap(text, FontId::proportional(12.0), self.measure_color)
            });
            asks.push(Ask {
                anchor: Pos2::new(anchor.0 as f32, anchor.1 as f32),
                size: galley.size() + Vec2::new(12.0, 8.0),
                manual: m.label_offset != (0.0, 0.0),
                first: Some(m.id) == first,
            });
            found.push((m.id, galley));
        }
        let area = self.picture_rect(index);
        let obstacles = self.label_obstacles.get(&pane).cloned().unwrap_or_default();
        let mut cache = self.label_cache.borrow_mut();
        let fresh = cache
            .get(&pane)
            .is_none_or(|c| c.asks != asks || c.area != area || c.obstacles != obstacles);
        if fresh {
            self.label_layouts.set(self.label_layouts.get() + 1);
            let placed = label::place(&asks, area, &obstacles);
            cache.insert(
                pane,
                LabelCache {
                    asks,
                    area,
                    obstacles,
                    placed,
                },
            );
        }
        let Some(c) = cache.get(&pane) else {
            return Vec::new();
        };
        let focus = self.hover_label.filter(|h| h.0 == pane).map(|h| h.1);
        found
            .into_iter()
            .zip(c.placed.iter().zip(&c.asks))
            .map(|((id, galley), (placed, ask))| {
                let mut out = Label {
                    id,
                    rect: placed.rect,
                    full: placed.full,
                    galley,
                };
                // A selected label that has no room: the full box over the marker (does not change
                // the placement).
                if !placed.full && (Some(id) == focus || ask.first) {
                    let min = placed
                        .rect
                        .min
                        .min(area.max - ask.size - Vec2::splat(2.0))
                        .max(area.min + Vec2::splat(2.0));
                    out.rect = egui::Rect::from_min_size(min, ask.size);
                    out.full = true;
                }
                out
            })
            .collect()
    }

    /// Test: window pixels per logical unit.
    pub fn pixels_per_point(&self) -> f64 {
        f64::from(self.ctx.pixels_per_point())
    }

    /// Opens the label under the mouse that has no room.
    pub(super) fn hover_labels(&mut self) {
        let next = self.pane_under().and_then(|i| {
            let (id, _) = self.hit_measurement(i, self.cursor)?;
            Some((self.panes[i].id, id))
        });
        if next != self.hover_label {
            self.hover_label = next;
            self.redraw();
        }
    }

    /// The measurement at a window point (physical px): `(id, is it the label)`.
    pub fn hit_measurement(&self, index: usize, at: (f64, f64)) -> Option<(u64, bool)> {
        let mut list: Vec<&Measurement> = self.measurements_in(index).iter().collect();
        // What is drawn on top (the hovered one) also comes first in hit-testing: the scan starts
        // from the end.
        let pane = self.panes[index].id;
        let focus = self.hover_label.filter(|h| h.0 == pane).map(|h| h.1);
        list.sort_by_key(|m| Some(m.id) == focus);
        let labels = self.labels_in(index);
        let shapes: Vec<_> = list
            .iter()
            .map(|m| {
                let strokes = self.screen_strokes(index, m).unwrap_or_default();
                let label = labels.iter().find(|l| l.id == m.id).map(|l| {
                    (
                        (f64::from(l.rect.left()), f64::from(l.rect.top())),
                        (f64::from(l.rect.right()), f64::from(l.rect.bottom())),
                    )
                });
                (strokes, label)
            })
            .collect();
        let ppp = f64::from(self.ctx.pixels_per_point());
        measure::hit_strokes((at.0 / ppp, at.1 / ppp), &shapes)
            .map(|(i, label)| (list[i].id, label))
    }

    /// Label center of the measurement in window coordinates (for tests).
    pub fn label_center(&self, index: usize, id: u64) -> Option<(f64, f64)> {
        let r = self.labels_in(index).into_iter().find(|l| l.id == id)?.rect;
        let ppp = f64::from(self.ctx.pixels_per_point());
        Some((f64::from(r.center().x) * ppp, f64::from(r.center().y) * ppp))
    }

    /// A separate layer: it does not touch image pixels and is clipped to the pane's image area.
    /// Screen points of the measurements drawn in a pane, for keeping corner text off them.
    pub fn measure_points_on_screen(&self, index: usize) -> Vec<Pos2> {
        self.measurements_in(index)
            .iter()
            .filter_map(|m| self.screen(index, &m.points))
            .flatten()
            .map(|p| Pos2::new(p.0 as f32, p.1 as f32))
            .collect()
    }

    pub fn paint_measurements(&self, painter: &egui::Painter, index: usize) {
        let painter = painter.with_clip_rect(self.picture_rect(index));
        let at = |p: (f64, f64)| Pos2::new(p.0 as f32, p.1 as f32);
        let draft = self.draft_in(index).map(Draft::preview);
        for m in self.measurements_in(index).iter().chain(&draft) {
            let Some(points) = self.screen(index, &m.points) else {
                continue;
            };
            for stroke in self.screen_strokes(index, m).unwrap_or_default() {
                painter.line(
                    stroke.into_iter().map(at).collect(),
                    Stroke::new(self.measure_width, self.measure_color),
                );
            }
            if m.kind.outline() {
                continue;
            }
            for p in &points {
                painter.circle_filled(at(*p), 1.0 + self.measure_width, self.measure_color);
            }
        }
        // Boxes go above all lines; the open (hovered) one is on top.
        let mut labels = self.labels_in(index);
        let pane = self.panes[index].id;
        let focus = self.hover_label.filter(|h| h.0 == pane).map(|h| h.1);
        labels.sort_by_key(|l| Some(l.id) == focus);
        // Leader lines stay below all boxes.
        for l in &labels {
            let last = self
                .measurements_in(index)
                .iter()
                .chain(&draft)
                .find(|m| m.id == l.id)
                .and_then(|m| self.screen(index, &m.points))
                .and_then(|p| p.last().copied());
            let Some(last) = last else {
                continue;
            };
            let last = at(last);
            let end = Pos2::new(
                last.x.clamp(l.rect.left(), l.rect.right()),
                last.y.clamp(l.rect.top(), l.rect.bottom()),
            );
            let stroke = Stroke::new(1.0, self.measure_color);
            // The line of a box that moved far away is solid: hundreds of long dashed lines were
            // split into segments and grew the paint memory by hundreds of MB.
            if last.distance(end) > DASHED_REACH {
                painter.line_segment([last, end], stroke);
            } else {
                painter.extend(egui::Shape::dashed_line(&[last, end], stroke, 4.0, 3.0));
            }
        }
        for l in labels {
            if l.full {
                painter.rect(l.rect, 3.0, LABEL_BACK, Stroke::NONE, StrokeKind::Inside);
                painter.galley(
                    l.rect.min + Vec2::new(6.0, 4.0),
                    l.galley,
                    self.measure_color,
                );
            } else {
                painter.rect(
                    l.rect,
                    3.0,
                    LABEL_BACK,
                    Stroke::new(1.0, self.measure_color),
                    StrokeKind::Inside,
                );
                painter.text(
                    l.rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "⋯",
                    FontId::proportional(14.0),
                    self.measure_color,
                );
            }
        }
    }
}
