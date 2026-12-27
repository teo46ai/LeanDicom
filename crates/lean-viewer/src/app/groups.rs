//! The groups of an Enhanced object in a pane: changing one dimension at the same place in the
//! patient, and playing the phases of one slice.

use super::*;
use crate::dims::{self, Landing};
use lean_index::{Axis, AxisKind, GroupInfo};

/// A pane that changed its group: the frame it started from stays the measure of "the same place"
/// for every further change, until the user moves to another slice. It holds only while the pane is
/// on `at`; no navigation path has to clear it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    study: u64,
    from: (usize, usize),
    at: (usize, usize),
    landing: Landing,
}

/// One selector over the image.
pub struct Choice<'a> {
    pub axis: usize,
    pub dimension: &'a Axis,
    pub now: usize,
}

/// A stack and a slice of it.
type At = (usize, usize);

impl App {
    /// The groups of the object that `series` belongs to, in card order; empty for everything else.
    fn groups_of(&self, series: usize) -> Vec<(usize, &GroupInfo)> {
        let Some(study) = self.study.as_ref() else {
            return Vec::new();
        };
        let card = (study.cards(self.plan_order).of(series)).filter(|c| c.enhanced.is_some());
        (card.into_iter().flat_map(|c| &c.plans))
            .filter_map(|p| Some((p.stack, study.stacks().get(p.stack)?.group.as_ref()?)))
            .collect()
    }

    /// The dimensions that have a choice in this pane.
    pub fn choices(&self, index: usize) -> Vec<Choice<'_>> {
        let Some(pane) = self.panes.get(index).filter(|p| p.assigned) else {
            return Vec::new();
        };
        let group = (self.study.as_ref())
            .and_then(|s| s.stacks().get(pane.series))
            .and_then(|s| s.group.as_ref());
        (group.into_iter())
            .flat_map(|g| g.axes.iter().zip(g.at.iter()).enumerate())
            .filter(|(_, (a, _))| a.values.len() > 1)
            .map(|(axis, (dimension, &now))| Choice {
                axis,
                dimension,
                now: usize::from(now),
            })
            .collect()
    }

    /// Shows the group with `value` on `axis`, at the same place in the patient.
    pub fn choose_group(&mut self, index: usize, axis: usize, value: usize) {
        let Some(pane) = self.panes.get(index).filter(|p| p.assigned) else {
            return;
        };
        let groups = self.groups_of(pane.series);
        let infos: Vec<&GroupInfo> = groups.iter().map(|g| g.1).collect();
        let to = (groups.iter().position(|g| g.0 == pane.series))
            .and_then(|now| dims::pick(&infos, now, axis, u16::try_from(value).ok()?))
            .map(|k| groups[k].0);
        if let Some(to) = to {
            self.show_group(index, to);
        }
    }

    /// The frame that says where the pane is.
    fn anchor_of(&self, index: usize) -> (usize, usize) {
        let p = &self.panes[index];
        let now = (p.series, p.slice);
        p.anchor
            .filter(|a| a.study == self.study_gen && a.at == now)
            .map_or(now, |a| a.from)
    }

    fn landing(&self, from: (usize, usize), to: usize) -> Landing {
        let from = self
            .slice_of(from.0, from.1)
            .and_then(|s| Some((s.plane.as_ref()?, frame_of(s))));
        let slices = self.study.as_ref().and_then(|s| s.stacks().get(to));
        dims::land(
            from,
            (slices.iter().flat_map(|s| &s.slices)).map(|s| (s.plane.as_ref(), frame_of(s))),
        )
    }

    /// Another group of the object that the pane shows. The window the user set stays while the
    /// values mean the same; a group of another image type (magnitude, phase, ADC) has its own.
    pub(super) fn show_group(&mut self, index: usize, to: usize) {
        let was = self.panes[index].series;
        if was == to {
            return;
        }
        self.stop_cine_in(index, crate::cine::Stop::Navigate);
        let from = self.anchor_of(index);
        let landing = self.landing(from, to);
        let slice = match landing {
            Landing::Same(k) | Landing::Near(k, _) => k,
            Landing::Unknown => 0,
        };
        let mut look = self.panes[index].look;
        self.saved_looks.insert(was, look);
        if self.other_values(was, to) {
            let own = self.saved_looks.get(&to).copied();
            look.window_level = own.and_then(|l| l.window_level);
            look.invert = own.is_some_and(|l| l.invert);
        }
        if self.sheet.is_some() {
            self.saved_looks.insert(to, look);
            self.sheet_series(to, slice, false);
            if let Some(note) = landing.note() {
                self.status = note;
            }
            return;
        }
        self.panes[index].look = look;
        self.show_frame(index, to, slice);
        self.panes[index].anchor = Some(Anchor {
            study: self.study_gen,
            from,
            at: (to, slice),
            landing,
        });
    }

    /// Whether two groups differ in the kind of value that a pixel holds.
    fn other_values(&self, a: usize, b: usize) -> bool {
        let group = |k: usize| self.study.as_ref()?.stacks().get(k)?.group.as_ref();
        let (Some(a), Some(b)) = (group(a), group(b)) else {
            return false;
        };
        (a.axes.iter().zip(a.at.iter().zip(b.at.iter()))).any(|(axis, (x, y))| {
            x != y
                && matches!(
                    axis.kind,
                    AxisKind::FrameType | AxisKind::Component | AxisKind::Unknown
                )
        })
    }

    /// The pane goes to a frame of a card it already shows.
    pub(super) fn show_frame(&mut self, index: usize, stack: usize, slice: usize) {
        let pane = &mut self.panes[index];
        (pane.series, pane.slice) = (stack, slice);
        pane.error.clear();
        if index == self.active {
            self.link.region = None;
        }
        if self.visible(index) {
            self.request_pane(index, false);
        }
        self.redraw();
        // A half-finished measurement does not cross into another frame.
        self.validate_measure();
    }

    /// Said over the PRESENTED frame if it is not at the place the group was changed at.
    pub fn place_note(&self, index: usize) -> Option<String> {
        let pane = &self.panes[index];
        let shown = pane.shown.as_ref()?.request;
        let a = pane.anchor?;
        if (a.study, a.at) != (shown.study, (shown.series, shown.slice)) {
            return None;
        }
        a.landing.note()
    }

    /// The frames of all phases at the place of the pane, in the order of the phases. A phase
    /// without a slice there is left out and counted; its neighbour is not shown in its place.
    fn phases_here(&self, index: usize) -> Result<(Vec<At>, usize), &'static str> {
        const NONE: &str = "this series has no phases";
        let pane = (self.panes.get(index).filter(|p| p.assigned)).ok_or(NONE)?;
        let groups = self.groups_of(pane.series);
        let own = (groups.iter().find(|g| g.0 == pane.series)).ok_or(NONE)?.1;
        let axis = (own.axes.iter().position(|a| a.kind == AxisKind::Phase)).ok_or(NONE)?;
        let from = self.anchor_of(index);
        let mut frames = Vec::new();
        for value in 0..own.axes[axis].values.len() {
            let group = groups.iter().find(|(_, g)| {
                (g.at.iter().enumerate()).all(|(i, &v)| {
                    if i == axis {
                        usize::from(v) == value
                    } else {
                        v == own.at[i]
                    }
                })
            });
            if let Some((stack, _)) = group
                && let Landing::Same(k) = self.landing(from, *stack)
            {
                frames.push((*stack, k));
            }
        }
        if frames.len() < 2 {
            return Err("fewer than two phases have a slice at this position");
        }
        let missing = own.axes[axis].values.len() - frames.len();
        Ok((frames, missing))
    }

    /// Whether the phases of this slice are playing in the pane.
    pub fn phases_playing(&self, index: usize) -> bool {
        self.phase_cine.is_some() && self.panes.get(index).map(|p| p.id) == self.cine.playing()
    }

    /// Plays the phases at one place, or stops. Cine with the space bar goes through the slices.
    pub fn toggle_phase_cine(&mut self, index: usize) {
        if self.phases_playing(index) {
            return self.stop_cine(crate::cine::Stop::User);
        }
        if self.sheet.is_some() || !self.visible(index) {
            self.status = "Phases play in the normal view only".into();
            return self.redraw();
        }
        self.stop_cine(crate::cine::Stop::Content);
        self.activate(index);
        match self.phases_here(index) {
            Err(why) => self.status = format!("Cine did not start: {why}"),
            Ok((frames, missing)) => {
                let now = (self.panes[index].series, self.panes[index].slice);
                if !frames.contains(&now) {
                    let (stack, slice) = frames[0];
                    self.show_frame(index, stack, slice);
                }
                self.status = format!(
                    "Cine: {} phases at this position, target {} fps (not the acquisition time)",
                    frames.len(),
                    self.cine.fps()
                );
                if missing > 0 {
                    let s = if missing == 1 { "" } else { "s" };
                    self.status.push_str(&format!(
                        " · {missing} phase{s} without this slice left out"
                    ));
                }
                self.phase_cine = Some(frames);
                self.cine.start(self.panes[index].id, Instant::now());
            }
        }
        self.redraw();
    }

    /// Position and length of what cine plays in the pane: phases of a slice, or its scope.
    pub(super) fn cine_position(&self, index: usize) -> Option<(usize, usize)> {
        match &self.phase_cine {
            None => Some(self.position_in(index)),
            Some(frames) => {
                let p = &self.panes[index];
                Some((self.cine_frame(index, p.series, p.slice)?, frames.len()))
            }
        }
    }

    /// Cine position of a frame.
    pub(super) fn cine_frame(&self, index: usize, series: usize, slice: usize) -> Option<usize> {
        match &self.phase_cine {
            Some(frames) => frames.iter().position(|f| *f == (series, slice)),
            None => match self.place_in(index, series, slice) {
                Some(p) => Some(p.position),
                None => (series == self.panes[index].series).then_some(slice),
            },
        }
    }

    /// The frame at a cine position.
    pub(super) fn cine_at(&self, index: usize, position: usize) -> Option<(usize, usize)> {
        if let Some(frames) = &self.phase_cine {
            return frames.get(position).copied();
        }
        match self.scope_in(index) {
            Some((card, from, len)) => (position < len).then(|| {
                let (_, stack, slice) = card.locate(from + position);
                (stack, slice)
            }),
            None => Some((self.panes[index].series, position)),
        }
    }
}
