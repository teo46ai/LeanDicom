//! Multi-frame clips: the commands of the player at the bottom, and switching clips with the wheel
//! at the same in-file frame number. The clock, the request queue and the present notification are
//! shared with `cine`; there is no second playback engine.
//!
//! Switching clips matches only the in-file frame NUMBER. The same number does not mean the same
//! acquisition time, the same anatomical position or the same processing; no time matching,
//! subtraction or pixel fusion is performed.

use std::time::Instant;

use super::{App, Look};
use crate::cine::Stop;
use crate::job::Request;

/// Commands of the player bar; all of them apply to the clip in the active pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Media {
    First,
    Prev,
    Next,
    Last,
    /// Ends playback and returns to the first frame of the scope.
    Stop,
    /// Wrap to the start at the end of the scope (toggle).
    Loop,
    /// `true`: a single clip, `false`: all clips on the card.
    Scope(bool),
    /// A clip of the group, at the same frame number.
    Clip(usize),
    /// The timeline is being dragged: position within the scope.
    Seek(usize),
    SeekEnd,
}

/// The state shown by the bar: the clip and scope of the PRESENTED frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub name: String,
    /// Index of the clip in the group, and the number of clips.
    pub at: usize,
    pub of: usize,
    /// In-file frame and the clip's frame count.
    pub frame: usize,
    pub frames: usize,
    /// Position within the scope (target frame) and its length; the timeline.
    pub position: usize,
    /// The frame on screen, within the scope.
    pub position_shown: usize,
    pub total: usize,
    pub single: bool,
    pub playing: bool,
}

impl App {
    /// The bar exists only for a real multi-frame clip, in the active and visible pane.
    pub fn clip_bar(&self) -> Option<Clip> {
        let index = self.active;
        if self.sheet.is_some() || !self.is_clip(index) || !self.visible(index) {
            return None;
        }
        let p = &self.panes[index];
        let stacks = self.study.as_ref()?.stacks();
        if !stacks.get(p.series)?.displayable {
            return None;
        }
        // Name and frame counter come from the frame on screen; the timeline comes from the target.
        let (series, slice) = match p.shown.as_ref().map(|s| s.request) {
            Some(r)
                if r.study == self.study_gen
                    && (r.series == p.series
                        || self.card_in(index).is_some_and(|c| c.holds(r.series))) =>
            {
                (r.series, r.slice)
            }
            _ => (p.series, p.slice),
        };
        let stack = stacks.get(series)?;
        let (position, total) = self.position_in(index);
        if total < 2 && stack.slices.len() < 2 {
            return None;
        }
        let place = self.place_in(index, series, slice);
        Some(Clip {
            name: place
                .as_ref()
                .map_or_else(|| stack.title.clone(), |p| p.name.clone()),
            at: place.as_ref().map_or(0, |p| p.plan),
            of: place.as_ref().map_or(1, |p| p.plans),
            frame: slice,
            frames: stack.slices.len(),
            position,
            position_shown: place.as_ref().map_or(slice, |p| p.position),
            total,
            single: p.single || place.is_none(),
            playing: self.cine.playing() == Some(p.id)
                || matches!(self.scrub, Some((id, true)) if id == p.id),
        })
    }

    pub(super) fn media(&mut self, m: Media) {
        if self.clip_bar().is_none() {
            return;
        }
        let index = self.active;
        match m {
            Media::Loop => {
                self.cine.looping ^= true;
                self.status = if self.cine.looping {
                    "Loop on: playback returns to the start after the last frame".into()
                } else {
                    "Loop off: playback stops at the last frame".into()
                };
            }
            Media::Scope(single) => self.set_scope(index, single),
            Media::Clip(k) => self.clip_to(index, k, true),
            Media::Seek(at) => {
                if self.scrub.is_none() {
                    let playing = self.cine.playing().is_some();
                    self.stop_cine(Stop::Scrub);
                    self.scrub = Some((self.panes[index].id, playing));
                }
                self.go_to(index, at as i64);
            }
            Media::SeekEnd => {
                if let Some((id, true)) = self.scrub.take()
                    && self.panes[index].id == id
                    && self.cine_blocked().is_none()
                {
                    self.play();
                }
            }
            Media::Stop | Media::First | Media::Last | Media::Prev | Media::Next => {
                self.scrub = None;
                self.stop_cine(Stop::User);
                let (at, total) = self.position_in(index);
                let to = match m {
                    Media::Prev => at as i64 - 1,
                    Media::Next => at as i64 + 1,
                    Media::Last => total as i64 - 1,
                    _ => 0,
                };
                self.go_to(index, to);
            }
        }
        self.redraw();
    }

    /// Plays in the active pane. A target pending on the clip (slider, clip change) is presented
    /// first; with the loop off and the last frame showing, playback starts from the beginning.
    pub(super) fn play(&mut self) {
        let index = self.active;
        let now = Instant::now();
        self.cine.start(self.panes[index].id, now);
        if !self.is_clip(index) {
            return;
        }
        let (at, total) = self.position_in(index);
        if !self.cine.looping && at + 1 == total {
            self.go_to(index, 0);
        }
        if !self.on_target(index) {
            let (at, _) = self.position_in(index);
            self.cine.retarget(Some(at), now);
        }
    }

    /// Whether the frame the pane asked for is on screen.
    fn on_target(&self, index: usize) -> bool {
        let p = &self.panes[index];
        p.shown.as_ref().is_some_and(|s| {
            s.request.study == self.study_gen
                && (s.request.series, s.request.slice) == (p.series, p.slice)
        })
    }

    /// The view when a pane moves to another clip: each clip keeps its own window setting; zoom,
    /// pan and orientation carry over only if the matrix is the same. For static planes the view is
    /// shared.
    pub(super) fn cross_look(&mut self, index: usize, to: usize) {
        let p = &self.panes[index];
        let (from, look) = (p.series, p.look);
        if from == to || !self.is_clip(index) {
            return;
        }
        let Some(stacks) = self.study.as_ref().map(|s| s.stacks()) else {
            return;
        };
        let shape = |s: usize| {
            let e = &stacks.get(s)?.slices.first()?.expected;
            Some((e.rows, e.columns))
        };
        let same = shape(from).is_some() && shape(from) == shape(to);
        self.saved_looks.insert(from, look);
        let mut next = self
            .saved_looks
            .get(&to)
            .copied()
            .unwrap_or_else(Look::fresh);
        if same {
            (next.view, next.turn, next.sharp) = (look.view, look.turn, look.sharp);
        }
        self.panes[index].look = next;
    }

    /// Wheel: next / previous clip of the group at the same frame number; wraps at the ends.
    pub(super) fn clip_step(&mut self, index: usize, steps: i64) {
        let Some((n, k)) = self.card_in(index).and_then(|c| {
            let p = &self.panes[index];
            Some((
                c.plans.len(),
                c.plans.iter().position(|x| x.stack == p.series)?,
            ))
        }) else {
            self.status = "There is no other clip; use the player below to change frames".into();
            return self.redraw();
        };
        // The target clip advances from the PENDING selection (fast consecutive notches); the frame
        // is read from the one on screen.
        let to = (k as i64 + steps).rem_euclid(n as i64) as usize;
        if to != k {
            self.clip_to(index, to, false);
        }
    }

    /// The frame of clip `k` of the group that carries the in-file number of the PRESENTED frame.
    /// If that clip does not have the number, the wheel stays on the current clip; a deliberate
    /// choice from the bar (`chosen`) opens the clip from its start.
    fn clip_to(&mut self, index: usize, k: usize, chosen: bool) {
        let Some((to, len)) = self
            .card_in(index)
            .filter(|c| c.clip)
            .and_then(|c| c.plans.get(k).map(|p| (p.stack, p.len)))
        else {
            return;
        };
        let p = &self.panes[index];
        let shown = p.shown.as_ref().map(|s| s.request).filter(|r| {
            r.study == self.study_gen && self.card_in(index).is_some_and(|c| c.holds(r.series))
        });
        let frame = shown.map_or(p.slice, |r| r.slice);
        if (to, frame) == (p.series, p.slice) {
            return;
        }
        let mut slice = frame;
        if frame >= len {
            if !chosen {
                self.status = format!(
                    "The other clip does not have this frame ({} / {len})",
                    frame + 1
                );
                return self.redraw();
            }
            slice = 0;
        }
        self.scrub = None;
        self.link.region = None;
        self.cross_look(index, to);
        // Old pending requests (A11 of the playback, or the B of a fast A→B→A) can no longer be
        // published.
        let floor = self.seq;
        let p = &mut self.panes[index];
        (p.series, p.slice, p.floor) = (to, slice, floor);
        p.error.clear();
        let now = Instant::now();
        let look = (p.look.window_level, p.look.invert);
        match shown.filter(|r| (r.series, r.slice, (r.window, r.invert)) == (to, slice, look)) {
            // Back at the frame on screen: no new request and no decode.
            Some(r) => {
                self.panes[index].wanted = Some(r);
                self.clip_wait = None;
                self.cine.retarget(None, now);
            }
            None => {
                self.request_pane(index, false);
                self.clip_wait = Some(self.seq);
                let (at, _) = self.position_in(index);
                self.cine.retarget(Some(at), now);
            }
        }
        if slice != frame {
            self.status = format!(
                "This clip has no frame {}; showing the clip from its start",
                frame + 1
            );
        }
        self.validate_measure();
        self.redraw();
    }

    /// The target of a clip change could not be read: the clip and frame on screen stay in place,
    /// and playback stops.
    pub(super) fn clip_failed(&mut self, index: usize, request: &Request, why: &str) -> bool {
        if self.clip_wait != Some(request.seq) {
            return false;
        }
        self.clip_wait = None;
        let Some(r) = self.panes[index]
            .shown
            .as_ref()
            .map(|s| s.request)
            .filter(|r| r.study == self.study_gen && r.series != request.series)
        else {
            return false;
        };
        self.cine.stop(Stop::Failed);
        self.cross_look(index, r.series);
        let floor = self.seq;
        let p = &mut self.panes[index];
        (p.series, p.slice, p.floor, p.wanted) = (r.series, r.slice, floor, Some(r));
        self.status = format!(
            "Frame {} of the other clip could not be read; the clip was not changed: {why}",
            request.slice + 1
        );
        self.redraw();
        true
    }
}
