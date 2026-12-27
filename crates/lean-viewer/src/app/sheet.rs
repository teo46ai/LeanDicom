//! "Tile Slices": the slices of the selected scope in a grid, left to right and top to bottom.
//!
//! The cells are ordinary panes: the request queue, the decode cache, the budget, measurements, PNG
//! export and the information window all take the same path; there is no extra worker, texture or
//! volume. The normal grid (`Stash`) waits on the side and is restored exactly on return; only the
//! pane where the tiled view was opened receives the active slice.
//!
//! There is a single global window start (`start`). In "slice by slice" mode ALL images move
//! together and the active cell stays in place; images that overlap move to the neighboring cell
//! together with their panes and are neither read nor decoded again. The scope is all planes of the
//! card or a single plane; the order is the order of the card.

use super::{App, Look, Pane};
use crate::catalog::Stack;
use crate::input::Wheel;
use crate::view::View;

pub struct Sheet {
    /// `true`: the wheel turns pages; `false`: all images move by one slice.
    pub paged: bool,
    /// Frames of the scope in presentation order: (stack, local slice).
    frames: Vec<(usize, usize)>,
    /// The frame in the first cell.
    pub start: usize,
    /// Active frame.
    pub at: usize,
    /// Scope: a single plane or the whole card.
    pub single: bool,
    /// The grid's single wheel accumulator.
    pub(super) wheel: Wheel,
    normal: Stash,
}

/// A position that can be undone: a second click on a card row undoes the selection of the first.
pub(super) struct Spot {
    pub start: usize,
    pub at: usize,
    pub single: bool,
    pub frame: (usize, usize),
}

/// The normal grid waiting on the side. Pane images are dropped (requested from the cache on
/// return).
struct Stash {
    panes: Vec<Pane>,
    grid: (usize, usize),
    active: usize,
    shares: (Option<Vec<f64>>, Option<Vec<f64>>),
    maximized: Option<usize>,
    views: Vec<(u64, View)>,
}

/// The last window start: in page mode the start of the last page (cells may stay empty), in
/// slice-by-slice mode the last full window.
fn last_start(count: usize, cells: usize, paged: bool) -> usize {
    if paged {
        count.saturating_sub(1) / cells * cells
    } else {
        count.saturating_sub(cells)
    }
}

/// Window start after `steps` wheel notches. It stops at the ends; extra notches turned at a limit
/// do not accumulate, and the first notch in the opposite direction acts at once.
fn scrolled(start: usize, steps: i64, count: usize, cells: usize, paged: bool) -> usize {
    let unit = if paged { cells } else { 1 };
    let last = (last_start(count, cells, paged) / unit) as i64;
    ((start / unit) as i64).saturating_add(steps).clamp(0, last) as usize * unit
}

/// The window that shows frame `at`: in slice-by-slice mode the window moves only as far as needed.
fn revealing(start: usize, at: usize, count: usize, cells: usize, paged: bool) -> usize {
    if paged {
        return at / cells * cells;
    }
    let start = start.min(last_start(count, cells, false));
    start.clamp((at + 1).saturating_sub(cells), at)
}

/// Several frames at the same physical position: a phase, echo or time series. They are not treated
/// as anatomically consecutive.
fn repeats(stack: &Stack, slices: &[usize]) -> bool {
    let mut seen = std::collections::HashSet::new();
    slices
        .iter()
        .filter_map(|&k| stack.slices.get(k)?.plane.as_ref())
        .any(|p| {
            let o = p.origin().0;
            !seen.insert([o.x, o.y, o.z].map(|v| (v * 100.0).round() as i64))
        })
}

impl Sheet {
    pub fn count(&self) -> usize {
        self.frames.len()
    }
    /// Index of the frame within the scope.
    pub fn place(&self, series: usize, slice: usize) -> Option<usize> {
        self.frames.iter().position(|f| *f == (series, slice))
    }
    /// Identity of the active frame (stack, local slice).
    pub fn frame(&self) -> (usize, usize) {
        self.frames.get(self.at).copied().unwrap_or_default()
    }
    /// Size of the normal grid waiting on the side.
    pub fn normal_grid(&self) -> (usize, usize) {
        self.normal.grid
    }
    pub(super) fn spot(&self) -> Spot {
        Spot {
            start: self.start,
            at: self.at,
            single: self.single,
            frame: self.frame(),
        }
    }
    /// Position and length of the scroll bar: page, window start or (when maximised) slice.
    pub(super) fn rail(&self, cells: usize, big: bool) -> (usize, usize) {
        let last = last_start(self.count(), cells, self.paged);
        if big {
            (self.at, self.count())
        } else if self.paged {
            (self.start / cells, last / cells + 1)
        } else {
            (self.start, last + 1)
        }
    }
    /// The stacks of the grid on the side are carried over a rescan.
    pub(super) fn remap(
        &mut self,
        old: &std::ops::Range<usize>,
        map: &std::collections::HashMap<usize, usize>,
    ) {
        for p in self.normal.panes.iter_mut() {
            if p.assigned && old.contains(&p.series) {
                match map.get(&p.series) {
                    Some(&to) => p.series = to,
                    None => p.assigned = false,
                }
            }
        }
    }
}

impl App {
    /// Planes of the scope: all planes of the card, or only the plane that contains slice `local`.
    /// With grouping off, still only that orientation in a mixed-orientation stack.
    fn sheet_plans(&self, series: usize, local: usize, single: bool) -> Vec<Vec<(usize, usize)>> {
        let Some(study) = self.study.as_ref() else {
            return Vec::new();
        };
        let listed = |p: &crate::catalog::Plan| (0..p.len).map(|k| (p.stack, p.local(k))).collect();
        if let Some(card) = study
            .cards(self.plan_order)
            .of(series)
            .filter(|c| c.grouped() && !single && c.enhanced.is_none())
        {
            return card.plans.iter().map(listed).collect();
        }
        let own = study.cards(true).of(series).and_then(|c| {
            c.plans
                .iter()
                .filter(|p| p.stack == series)
                .find(|p| (p.slices.as_ref()).is_some_and(|v| v.contains(&(local as u32))))
        });
        match own {
            Some(p) => vec![listed(p)],
            None => {
                let n = study.stacks().get(series).map_or(0, |s| s.slices.len());
                vec![(0..n).map(|k| (series, k)).collect()]
            }
        }
    }

    /// Why the scope is not suitable for the tiled view (`None`: suitable).
    fn sheet_refusal(&self, plans: &[Vec<(usize, usize)>]) -> Option<&'static str> {
        let stacks = self.study.as_ref()?.stacks();
        let several = plans.len() > 1;
        for plan in plans {
            let stack = plan.first().and_then(|f| stacks.get(f.0));
            let Some(stack) = stack.filter(|s| s.displayable) else {
                return Some("This series cannot be displayed");
            };
            if stack.clip {
                return Some("Clip frames are a time series; they are not shown as tiled slices");
            }
            let slices: Vec<usize> = plan.iter().map(|f| f.1).collect();
            if repeats(stack, &slices) {
                return Some(if several {
                    "One plane of this card has several frames at the same position (phases or \
                     echoes); select a single plane"
                } else {
                    "There are several frames at the same position (phases or echoes); they are \
                     not treated as consecutive slices"
                });
            }
        }
        plans
            .is_empty()
            .then_some("This series cannot be displayed")
    }

    /// The same question for the active pane (tool button).
    pub fn sheet_blocked(&self) -> Option<&'static str> {
        let p = self.pane();
        if self.study.is_none() || !p.assigned {
            return Some("Open a series first");
        }
        self.sheet_refusal(&self.sheet_plans(p.series, p.slice, p.single))
    }

    /// Visible frame range and scope length, 1-based: `(first, last, total)`.
    pub fn sheet_range(&self) -> Option<(usize, usize, usize)> {
        let s = self.sheet.as_ref()?;
        if self.maximized.is_some() {
            return Some((s.at + 1, s.at + 1, s.count()));
        }
        Some((
            s.start + 1,
            (s.start + self.panes.len()).min(s.count()),
            s.count(),
        ))
    }

    /// Switches from the normal grid to the tiled view: the page of the active slice opens and that
    /// slice stays active.
    pub fn sheet_on(&mut self) {
        if self.sheet.is_some() {
            return;
        }
        if let Some(why) = self.sheet_blocked() {
            self.status = why.into();
            return self.redraw();
        }
        self.stop_cine(crate::cine::Stop::Content);
        self.cancel_gestures();
        self.clear_links();
        self.disarm_fine();
        let (series, slice, single, look) = {
            let p = self.pane();
            (p.series, p.slice, p.single, p.look)
        };
        let frames = self.sheet_plans(series, slice, single).concat();
        let at = (frames.iter().position(|f| *f == (series, slice))).unwrap_or(0);
        for i in 0..self.panes.len() {
            self.clear_image(i);
        }
        let (rows, columns) = self.sheet_size;
        let mut panes = Vec::with_capacity(rows * columns);
        for _ in 0..rows * columns {
            let mut p = self.new_pane();
            p.look = Look {
                view: View::default(),
                ..look
            };
            panes.push(p);
        }
        let normal = Stash {
            panes: std::mem::replace(&mut self.panes, panes),
            grid: std::mem::replace(&mut self.grid, (rows, columns)),
            active: std::mem::take(&mut self.active),
            shares: (self.col_shares.take(), self.row_shares.take()),
            maximized: self.maximized.take(),
            views: std::mem::take(&mut self.saved_views),
        };
        self.picked = None;
        self.box_armed = false;
        let (paged, cells) = (self.sheet_paged, self.panes.len());
        let start = (at / cells * cells).min(last_start(frames.len(), cells, paged));
        self.sheet = Some(Sheet {
            paged,
            frames,
            start,
            at,
            single,
            wheel: Wheel::default(),
            normal,
        });
        self.sheet_place(start, at);
    }

    /// Returns to the normal grid. The active slice and the window setting are written to the pane
    /// where the view was opened; the other panes are as they were left.
    pub fn sheet_off(&mut self) {
        let look = self.pane().look;
        self.cancel_gestures();
        self.clear_links();
        self.disarm_fine();
        let Some(s) = self.sheet.take() else {
            return;
        };
        for i in 0..self.panes.len() {
            self.clear_image(i);
            let id = self.panes[i].id;
            self.ink.remove(&id);
        }
        let (stack, slice) = s.frame();
        self.panes = s.normal.panes;
        self.grid = s.normal.grid;
        self.active = s.normal.active;
        (self.col_shares, self.row_shares) = s.normal.shares;
        self.maximized = s.normal.maximized;
        self.saved_views = s.normal.views;
        self.picked = None;
        self.box_armed = false;
        let p = &mut self.panes[self.active];
        if p.assigned && s.frames.iter().any(|f| f.0 == p.series) {
            let (view, turn) = (p.look.view, p.look.turn);
            p.look = Look { view, turn, ..look };
        } else {
            if p.assigned {
                self.saved_looks.insert(p.series, p.look);
            }
            p.look = Look {
                view: View::default(),
                ..look
            };
        }
        (p.assigned, p.series, p.slice, p.single) = (true, stack, slice, s.single);
        p.error.clear();
        for i in 0..self.panes.len() {
            if self.visible(i) {
                self.request_pane(i, false);
            }
        }
        self.refresh_info();
        self.validate_measure();
        self.redraw();
    }

    /// The grid size changes in the tiled view; the active slice is kept.
    pub(super) fn sheet_resize(&mut self, rows: usize, columns: usize) {
        self.sheet_size = (rows, columns);
        self.cancel_gestures();
        if self.maximized.take().is_some() {
            self.saved_views.clear();
        }
        (self.col_shares, self.row_shares) = (None, None);
        let look = self.pane().look;
        while self.panes.len() > rows * columns {
            let last = self.panes.len() - 1;
            self.clear_image(last);
            if let Some(p) = self.panes.pop() {
                self.ink.remove(&p.id);
            }
        }
        while self.panes.len() < rows * columns {
            let mut p = self.new_pane();
            p.look = look;
            self.panes.push(p);
        }
        self.grid = (rows, columns);
        self.active = self.active.min(self.panes.len() - 1);
        self.sheet_restore();
    }

    /// Rebuilds the window that keeps the active frame visible (the size or the maximised state
    /// changed).
    pub(super) fn sheet_restore(&mut self) {
        if let Some(s) = &self.sheet {
            let start = revealing(s.start, s.at, s.count(), self.panes.len(), s.paged);
            self.sheet_place(start, s.at);
        }
    }

    /// Changes the scroll mode. The active slice stays visible; no navigation event is produced.
    pub(super) fn sheet_mode(&mut self, paged: bool) {
        self.sheet_paged = paged;
        if let Some(s) = &mut self.sheet {
            s.paged = paged;
            s.wheel = Wheel::default();
            self.sheet_restore();
        }
    }

    /// Another series, plane or scope in the tiled view: the whole grid belongs to it.
    pub(super) fn sheet_series(&mut self, series: usize, local: usize, single: bool) {
        let plans = self.sheet_plans(series, local, single);
        if let Some(why) = self.sheet_refusal(&plans) {
            self.status = format!("{why}. You can open it in the normal view.");
            return self.redraw();
        }
        self.stop_cine(crate::cine::Stop::Content);
        self.cancel_gestures();
        self.clear_links();
        self.disarm_fine();
        let frames = plans.concat();
        let at = (frames.iter().position(|f| *f == (series, local))).unwrap_or(0);
        let cells = self.panes.len();
        let before = self.pane().look;
        let Some(s) = self.sheet.as_mut() else {
            return;
        };
        let old = s.frame().0;
        let foreign = !frames.iter().any(|f| s.frames.contains(f));
        if foreign {
            self.saved_looks.insert(old, before);
            let look = self
                .saved_looks
                .get(&series)
                .copied()
                .unwrap_or_else(Look::fresh);
            self.panes.iter_mut().for_each(|p| p.look = look);
        }
        let start = (at / cells * cells).min(last_start(frames.len(), cells, s.paged));
        (s.frames, s.single, s.wheel) = (frames, single, Wheel::default());
        if foreign {
            (0..cells).for_each(|i| self.clear_image(i));
        }
        self.sheet_place(start, at);
    }

    /// Scrolling (wheel, arrows, drag): the rule of the mode. In a maximised cell every step is one
    /// slice.
    pub(super) fn sheet_scroll(&mut self, steps: i64) {
        let Some(s) = &self.sheet else { return };
        if self.maximized.is_some() {
            let to = scrolled(s.at, steps, s.count(), 1, false);
            return self.sheet_place(s.start, to);
        }
        self.sheet_move(scrolled(
            s.start,
            steps,
            s.count(),
            self.panes.len(),
            s.paged,
        ));
    }

    /// PageUp / PageDown: a full page in both modes.
    pub(super) fn sheet_page(&mut self, steps: i64) {
        if let Some(s) = &self.sheet {
            let cells = self.panes.len() as i64;
            self.sheet_scroll(if s.paged && self.maximized.is_none() {
                steps
            } else {
                steps * cells
            });
        }
    }

    /// Scroll bar and Home / End: in units of `Sheet::rail`.
    pub(super) fn sheet_rail(&mut self, position: usize) {
        let Some(s) = &self.sheet else { return };
        if self.maximized.is_some() {
            return self.sheet_place(s.start, position);
        }
        let cells = self.panes.len();
        let unit = if s.paged { cells } else { 1 };
        self.sheet_move((position * unit).min(last_start(s.count(), cells, s.paged)));
    }

    /// Moves the window; the active CELL stays in place (or the last filled cell if it became
    /// empty).
    fn sheet_move(&mut self, start: usize) {
        if let Some(s) = &self.sheet {
            self.sheet_place(start, start + (s.at - s.start));
        }
    }

    /// Sets up the window. Frames that are also in the new window move to their new cells together
    /// with their panes (image, pending request, measurement layer and identity together): no
    /// request, read or decode. A cell is empty until its new frame arrives; if no frame overlaps,
    /// the old frame stays with ITS OWN text.
    pub(super) fn sheet_place(&mut self, start: usize, at: usize) {
        let Some(s) = self.sheet.as_mut() else {
            return;
        };
        let at = at.min(s.frames.len().saturating_sub(1));
        let moved = (s.start, s.at) != (start, at);
        (s.start, s.at) = (start, at);
        let single = s.single;
        let cells = self.panes.len();
        let wanted: Vec<Option<(usize, usize)>> = match self.maximized {
            // A maximised cell stays in place; the page is set up when it is restored.
            Some(m) => (0..cells)
                .map(|i| (i == m).then(|| s.frames.get(at).copied()).flatten())
                .collect(),
            None => (0..cells)
                .map(|i| s.frames.get(start + i).copied())
                .collect(),
        };
        if moved {
            self.cancel_drafts();
        }
        if self.maximized.is_none() {
            self.sheet_reuse(&wanted);
        }
        for (i, want) in wanted.iter().enumerate() {
            if self.maximized.is_some_and(|m| m != i) {
                continue;
            }
            let p = &mut self.panes[i];
            p.single = single;
            match want {
                Some(f) => {
                    if (p.series, p.slice) != *f {
                        p.error.clear();
                    }
                    (p.assigned, p.series, p.slice) = (true, f.0, f.1);
                }
                None if p.assigned => {
                    self.clear_image(i);
                    let p = &mut self.panes[i];
                    p.assigned = false;
                    p.error.clear();
                }
                None => {}
            }
        }
        self.link.region = None;
        self.activate(self.maximized.unwrap_or(at - start));
        // The active cell is requested first.
        let order = std::iter::once(self.active).chain((0..cells).filter(|&i| i != self.active));
        for i in order.collect::<Vec<_>>() {
            let p = &self.panes[i];
            let has = p.wanted.map(|w| (w.series, w.slice, w.window, w.invert));
            let want = (p.series, p.slice, p.look.window_level, p.look.invert);
            if p.assigned && self.visible(i) && has != Some(want) {
                self.request_pane(i, false);
            }
        }
        self.refresh_info();
        self.validate_measure();
        self.redraw();
    }

    /// Orders the panes for the new window: a pane that already holds the requested frame goes to
    /// that cell; the cell's place on screen stays with the cell. The images of panes that are no
    /// longer needed are dropped.
    fn sheet_reuse(&mut self, wanted: &[Option<(usize, usize)>]) {
        let holds = |p: &Pane, f: (usize, usize)| p.assigned && (p.series, p.slice) == f;
        let from: Vec<Option<usize>> = (wanted.iter())
            .map(|w| w.and_then(|f| self.panes.iter().position(|p| holds(p, f))))
            .collect();
        if from
            .iter()
            .enumerate()
            .all(|(i, f)| f.is_none_or(|f| f == i))
        {
            return;
        }
        // The queue slot is bound to the pane: the pending request of a moved pane is not removed
        // by that of another pane.
        for i in 0..self.panes.len() {
            if self.panes[i].slot.is_none() {
                let free = (0..self.panes.len())
                    .find(|k| self.panes.iter().all(|p| p.slot != Some(*k)))
                    .unwrap_or(i);
                self.panes[i].slot = Some(free);
            }
        }
        let look = self.pane().look;
        let ids: Vec<u64> = self.panes.iter().map(|p| p.id).collect();
        let places: Vec<_> = (self.panes.iter())
            .map(|p| (p.cell, p.viewport, p.frame))
            .collect();
        let mut spare = (0..self.panes.len()).filter(|i| !from.contains(&Some(*i)));
        let order: Vec<(usize, bool)> = (from.iter())
            .map(|f| match f {
                Some(f) => (*f, false),
                None => (spare.next().unwrap_or(0), true),
            })
            .collect();
        let mut old: Vec<Option<Pane>> = self.panes.drain(..).map(Some).collect();
        self.panes = order.iter().filter_map(|(i, _)| old[*i].take()).collect();
        for (p, place) in self.panes.iter_mut().zip(places) {
            (p.cell, p.viewport, p.frame) = place;
            p.look = look;
        }
        for (i, (_, recycled)) in order.iter().enumerate() {
            if *recycled {
                self.clear_image(i);
            }
        }
        // Gestures bound to a cell follow the new pane in that cell.
        let now: Vec<u64> = self.panes.iter().map(|p| p.id).collect();
        let moved = |id: u64| ids.iter().position(|x| *x == id).map_or(id, |i| now[i]);
        if let Some(d) = &mut self.drag {
            d.pane = moved(d.pane);
        }
        self.picked = self.picked.map(moved);
        self.box_pane = moved(self.box_pane);
    }

    /// All cells share the window, zoom and orientation of the active cell. The zoom of a maximised
    /// cell is not carried to the page (when restored, the page has its previous view).
    pub(super) fn sheet_share(&mut self) {
        if self.sheet.is_none() {
            return;
        }
        let (look, big) = (self.pane().look, self.maximized.is_some());
        for i in 0..self.panes.len() {
            if i == self.active {
                continue;
            }
            let p = &mut self.panes[i];
            let stale = (p.look.window_level, p.look.invert) != (look.window_level, look.invert);
            let view = p.look.view;
            p.look = look;
            if big {
                p.look.view = view;
            }
            if stale && p.assigned && self.visible(i) {
                self.request_pane(i, false);
            }
        }
    }

    /// If the study whose stacks changed is in the tiled view, it returns to the normal grid first.
    pub(super) fn sheet_leave_part(
        &mut self,
        slots: &std::ops::Range<usize>,
        map: &std::collections::HashMap<usize, usize>,
    ) {
        match &mut self.sheet {
            Some(s) if s.holds_any(slots) => self.sheet_off(),
            Some(s) => s.remap(slots, map),
            None => {}
        }
    }
}

/// If the tab was rescanned in the background, its normal grid stays instead of the stored tiled
/// view.
pub(super) struct Parked {
    pub panes: Vec<(bool, (usize, usize, bool), Look)>,
    pub grid: (usize, usize),
    pub active: usize,
    pub shares: (Option<Vec<f64>>, Option<Vec<f64>>),
}

impl Sheet {
    pub(super) fn holds_any(&self, slots: &std::ops::Range<usize>) -> bool {
        slots.contains(&self.frame().0)
    }
    pub(super) fn park(self) -> Parked {
        let ((stack, slice), single) = (self.frame(), self.single);
        let n = self.normal;
        let mut panes: Vec<_> = (n.panes.iter())
            .map(|p| (p.assigned, (p.series, p.slice, p.single), p.look))
            .collect();
        if let Some(p) = panes.get_mut(n.active) {
            (p.0, p.1) = (true, (stack, slice, single));
        }
        Parked {
            panes,
            grid: n.grid,
            active: n.active,
            shares: n.shares,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1-based first and last frame of the window.
    fn seen(start: usize, count: usize, cells: usize) -> (usize, usize) {
        (start + 1, (start + cells).min(count))
    }

    fn walk(start: usize, steps: &[i64], count: usize, paged: bool) -> Vec<(usize, usize)> {
        let mut at = start;
        steps
            .iter()
            .map(|&s| {
                at = scrolled(at, s, count, 9, paged);
                seen(at, count, 9)
            })
            .collect()
    }

    /// The user's example: 20 slices, 3×3.
    #[test]
    fn single_steps_move_the_whole_window_and_reverse_at_once() {
        assert_eq!(
            walk(0, &[1, 1, -1, -1], 20, false),
            [(2, 10), (3, 11), (2, 10), (1, 9)]
        );
        // Twenty extra notches at the limit do not accumulate.
        let mut there = vec![1; 31];
        there.push(-1);
        let seen = walk(0, &there, 20, false);
        assert_eq!(
            (seen[10], seen[30], seen[31]),
            ((12, 20), (12, 20), (11, 19))
        );
        let mut back = vec![-1; 20];
        back.push(1);
        assert_eq!(walk(0, &back, 20, false)[20], (2, 10));
        // Scope shorter than the grid: the window does not move, and nothing is repeated.
        assert_eq!(walk(0, &[1, 5, -1], 8, false), [(1, 8); 3]);
        assert_eq!(
            walk(0, &[i64::MAX, i64::MIN], 20, false),
            [(12, 20), (1, 9)]
        );
    }

    #[test]
    fn page_mode_keeps_page_starts_and_leaves_the_last_page_open() {
        assert_eq!(
            walk(0, &[1, 1, 1, -1, -1, -1], 20, true),
            [(10, 18), (19, 20), (19, 20), (10, 18), (1, 9), (1, 9)]
        );
        // Every slice is on exactly one page.
        for count in [1usize, 8, 9, 10, 20, 1000] {
            let pages = count.div_ceil(9);
            let mut n = 0;
            for p in 0..pages {
                let (a, b) = seen(scrolled(0, p as i64, count, 9, true), count, 9);
                assert_eq!(a, n + 1);
                n = b;
            }
            assert_eq!(n, count);
            assert_eq!(last_start(count, 9, true), (pages - 1) * 9);
        }
    }

    /// When mode and size change, the active frame stays visible and the window does not move more
    /// than necessary.
    #[test]
    fn the_active_slice_stays_visible_across_modes() {
        assert_eq!(revealing(18, 19, 20, 9, false), 11, "19–20 → 12–20");
        assert_eq!(revealing(3, 5, 20, 9, false), 3);
        assert_eq!(revealing(3, 13, 20, 9, false), 5);
        assert_eq!(revealing(9, 4, 20, 9, false), 4);
        assert_eq!(revealing(2, 13, 20, 9, true), 9);
        assert_eq!(revealing(5, 7, 8, 9, false), 0);
        for (start, at) in (0..20).flat_map(|s| (0..20).map(move |a| (s, a))) {
            for paged in [true, false] {
                let r = revealing(start, at, 20, 9, paged);
                assert!(r <= at && at < r + 9 && r <= last_start(20, 9, paged));
            }
        }
    }
}
