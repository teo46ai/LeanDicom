//! The segments of a study, what may change them, and the way back.
//!
//! A mask shares all untouched tiles with its predecessor, so a whole document is a cheap value:
//! an undo step is simply the document as it was, and only the changed tiles take memory.

use std::collections::{BTreeMap, VecDeque};

use crate::contour::Point;
use crate::grid::Block;
use crate::mask::Mask;

pub type Id = u32;

/// Who made the voxels of a slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    Manual,
    Interpolated,
    Automatic,
    Imported,
}

/// How a slice came about and whether somebody has agreed to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub origin: Origin,
    pub accepted: bool,
}

/// A slice across an axis.
pub type Slice = (u8, u32);

/// A closed line that can still be changed by its points.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub points: Vec<Point>,
    /// The points lie on a smooth curve, otherwise on straight lines.
    pub curved: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub id: Id,
    pub name: String,
    pub group: String,
    pub color: [u8; 3],
    pub opacity: f32,
    pub visible: bool,
    pub locked: bool,
    pub mask: Mask,
    /// Painted and erased by hand: an automatic result leaves these voxels as they are.
    pub keep: Mask,
    pub veto: Mask,
    pub marks: BTreeMap<Slice, Mark>,
    pub outlines: BTreeMap<Slice, Vec<Outline>>,
}

/// Colors that stay apart on a gray picture and next to each other.
pub const COLORS: [[u8; 3]; 12] = [
    [226, 72, 72],
    [76, 175, 80],
    [66, 135, 245],
    [240, 180, 40],
    [170, 95, 220],
    [40, 190, 190],
    [240, 125, 45],
    [230, 95, 170],
    [150, 200, 60],
    [110, 140, 250],
    [190, 140, 90],
    [120, 220, 170],
];

/// What to do with the voxels of a tool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Add,
    Subtract,
    /// The tool's voxels become the segment.
    Replace,
    /// Only what lies in both stays.
    Intersect,
}

/// What happens where another segment already is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overlap {
    /// Other segments keep their voxels.
    #[default]
    Protect,
    /// The voxels go over from other segments, unless those are locked.
    Take,
    /// Both have them. Totals then count them once.
    Allow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Locked,
    Missing,
}

/// What a change did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Effect {
    /// Box around all changed voxels.
    pub changed: Block,
    pub added: u64,
    pub removed: u64,
    /// Voxels the tool wanted that another segment kept.
    pub refused: u64,
    /// Voxels taken from other segments.
    pub taken: u64,
}

impl Effect {
    pub fn is_nothing(&self) -> bool {
        self.added + self.removed + self.taken == 0
    }
}

/// Voxels for a segment.
pub struct Change<'a> {
    pub voxels: &'a Mask,
    pub mode: Mode,
    pub overlap: Overlap,
    pub origin: Origin,
    /// `Replace` and `Intersect` leave everything outside of this block alone.
    pub scope: Option<Block>,
    /// The slice that was worked on, for its mark.
    pub slice: Option<Slice>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub n: [usize; 3],
    pub segments: Vec<Segment>,
    pub active: Option<Id>,
    next: Id,
}

impl Document {
    pub fn new(n: [usize; 3]) -> Self {
        Self {
            n,
            segments: Vec::new(),
            active: None,
            next: 1,
        }
    }

    /// Puts read segments together; ids are given anew where they repeat.
    pub fn with(n: [usize; 3], segments: Vec<Segment>) -> Self {
        let mut out = Self::new(n);
        for mut s in segments {
            if s.id == 0 || out.get(s.id).is_some() {
                s.id = out.next;
            }
            out.next = out.next.max(s.id + 1);
            out.segments.push(s);
        }
        out.active = out.segments.first().map(|s| s.id);
        out
    }

    pub fn get(&self, id: Id) -> Option<&Segment> {
        self.segments.iter().find(|s| s.id == id)
    }

    pub fn get_mut(&mut self, id: Id) -> Option<&mut Segment> {
        self.segments.iter_mut().find(|s| s.id == id)
    }

    pub fn current(&self) -> Option<&Segment> {
        self.get(self.active?)
    }

    /// A new empty segment, active from now on.
    pub fn create(&mut self, name: Option<&str>) -> Id {
        let id = self.next;
        self.next += 1;
        let used: Vec<[u8; 3]> = self.segments.iter().map(|s| s.color).collect();
        let color = COLORS
            .iter()
            .find(|c| !used.contains(c))
            .unwrap_or(&COLORS[(id as usize - 1) % COLORS.len()]);
        let name = name.map_or_else(|| self.free_name("Segment"), str::to_owned);
        self.segments.push(Segment {
            id,
            name,
            group: String::new(),
            color: *color,
            opacity: 0.45,
            visible: true,
            locked: false,
            mask: Mask::new(self.n),
            keep: Mask::new(self.n),
            veto: Mask::new(self.n),
            marks: BTreeMap::new(),
            outlines: BTreeMap::new(),
        });
        self.active = Some(id);
        id
    }

    fn free_name(&self, base: &str) -> String {
        (1..)
            .map(|k| format!("{base} {k}"))
            .find(|n| self.segments.iter().all(|s| s.name != *n))
            .unwrap_or_default()
    }

    pub fn remove(&mut self, id: Id) -> Result<(), Refusal> {
        let at = self.position(id)?;
        if self.segments[at].locked {
            return Err(Refusal::Locked);
        }
        self.segments.remove(at);
        if self.active == Some(id) {
            let next = at.min(self.segments.len().max(1) - 1);
            self.active = self.segments.get(next).map(|s| s.id);
        }
        Ok(())
    }

    fn position(&self, id: Id) -> Result<usize, Refusal> {
        self.segments
            .iter()
            .position(|s| s.id == id)
            .ok_or(Refusal::Missing)
    }

    /// A copy right behind the original. It lies on the same voxels until either is changed.
    pub fn duplicate(&mut self, id: Id) -> Result<Id, Refusal> {
        let at = self.position(id)?;
        let mut copy = self.segments[at].clone();
        let new = self.create(Some(&format!("{} copy", copy.name)));
        let fresh = self.segments.pop().ok_or(Refusal::Missing)?;
        copy.id = new;
        copy.name = fresh.name;
        copy.color = fresh.color;
        copy.locked = false;
        self.segments.insert(at + 1, copy);
        Ok(new)
    }

    /// Moves a segment up (-1) or down the list.
    pub fn shift(&mut self, id: Id, by: i32) -> Result<(), Refusal> {
        let at = self.position(id)?;
        let to = (at as i64 + i64::from(by)).clamp(0, self.segments.len() as i64 - 1) as usize;
        let s = self.segments.remove(at);
        self.segments.insert(to, s);
        Ok(())
    }

    /// Everything that keeps its voxels against a tool on segment `id`.
    pub fn protected(&self, id: Id, overlap: Overlap) -> Mask {
        let mut all = Mask::new(self.n);
        if overlap != Overlap::Allow {
            for s in &self.segments {
                if s.id != id && (overlap == Overlap::Protect || s.locked) {
                    all = all.or(&s.mask);
                }
            }
        }
        all
    }

    /// Changes one segment, all of it or nothing.
    pub fn apply(&mut self, id: Id, c: &Change<'_>) -> Result<Effect, Refusal> {
        let at = self.position(id)?;
        if self.segments[at].locked {
            return Err(Refusal::Locked);
        }
        let old = self.segments[at].mask.clone();
        let hand = c.origin == Origin::Manual;
        let mut want = c.voxels.clone();
        // What was drawn or taken away by hand wins over a machine.
        if !hand && c.mode != Mode::Subtract {
            want = want.minus(&self.segments[at].veto);
        }
        let scope = c.scope.unwrap_or(Block::whole(self.n));
        let new = match c.mode {
            Mode::Add => old.or(&want),
            Mode::Subtract if hand => old.minus(&want),
            Mode::Subtract => old.minus(&want.minus(&self.segments[at].keep)),
            Mode::Replace | Mode::Intersect => {
                let inside = if c.mode == Mode::Replace {
                    want
                } else {
                    old.and(&want)
                };
                let kept = if hand {
                    inside
                } else {
                    inside.or(&self.segments[at].keep)
                };
                let kept = kept.within(scope);
                old.without(scope).or(&kept)
            }
        };
        let mut added = new.minus(&old);
        let mut effect = Effect::default();
        let wall = self.protected(id, c.overlap);
        let refused = added.and(&wall);
        effect.refused = refused.count();
        added = added.minus(&refused);
        let removed = old.minus(&new);
        if c.overlap == Overlap::Take {
            for s in self.segments.iter_mut().filter(|s| s.id != id && !s.locked) {
                let lost = s.mask.and(&added);
                if !lost.is_empty() {
                    effect.taken += lost.count();
                    effect.changed = effect.changed.union(&lost.bounds());
                    s.mask = s.mask.minus(&lost);
                    s.keep = s.keep.minus(&lost);
                    s.forget_outlines(&lost);
                }
            }
        }
        effect.added = added.count();
        effect.removed = removed.count();
        effect.changed = effect
            .changed
            .union(&added.bounds())
            .union(&removed.bounds());
        let s = &mut self.segments[at];
        s.mask = old.minus(&removed).or(&added);
        if hand {
            // Painting over voxels that were there already protects them as well.
            let touched = match c.mode {
                Mode::Add | Mode::Replace => c.voxels.and(&s.mask),
                _ => Mask::new(self.n),
            };
            s.keep = s.keep.minus(&removed).or(&touched);
            s.veto = match c.mode {
                Mode::Subtract => s.veto.or(c.voxels),
                _ => s.veto.minus(&added).or(&removed),
            }
            .minus(&s.mask);
        } else {
            s.keep = s.keep.minus(&removed);
        }
        let moved = added.or(&removed);
        s.forget_outlines(&moved);
        s.mark(&moved, c.origin, c.slice);
        Ok(effect)
    }

    /// Joins segments into the first; the others go.
    pub fn merge(&mut self, ids: &[Id]) -> Result<(), Refusal> {
        for id in ids {
            if self.segments[self.position(*id)?].locked {
                return Err(Refusal::Locked);
            }
        }
        let Some((first, rest)) = ids.split_first() else {
            return Ok(());
        };
        for id in rest {
            let other = self.segments.remove(self.position(*id)?);
            let at = self.position(*first)?;
            let s = &mut self.segments[at];
            s.mask = s.mask.or(&other.mask);
            s.keep = s.keep.or(&other.keep);
            s.veto = s.veto.minus(&s.mask);
            s.outlines.clear();
            for (k, m) in other.marks {
                s.marks.entry(k).or_insert(m);
            }
        }
        self.active = Some(*first);
        Ok(())
    }

    /// Voxels in any of the segments, and in more than one of them.
    pub fn together(&self, ids: &[Id]) -> (Mask, Mask) {
        let (mut any, mut twice) = (Mask::new(self.n), Mask::new(self.n));
        for s in self.segments.iter().filter(|s| ids.contains(&s.id)) {
            twice = twice.or(&any.and(&s.mask));
            any = any.or(&s.mask);
        }
        (any, twice)
    }

    /// Bytes of this document that `other` does not hold as well.
    fn own_bytes(&self, other: &Self) -> usize {
        let none = Mask::new(self.n);
        self.segments
            .iter()
            .map(|s| {
                let o = other.get(s.id);
                let part = |a: &Mask, b: Option<&Mask>| a.own_bytes(b.unwrap_or(&none));
                256 + part(&s.mask, o.map(|o| &o.mask))
                    + part(&s.keep, o.map(|o| &o.keep))
                    + part(&s.veto, o.map(|o| &o.veto))
                    + s.outlines
                        .values()
                        .flatten()
                        .map(|l| 48 + l.points.len() * 16)
                        .sum::<usize>()
            })
            .sum()
    }
}

impl Segment {
    /// Lines no longer describe slices whose voxels changed otherwise.
    fn forget_outlines(&mut self, moved: &Mask) {
        if self.outlines.is_empty() || moved.is_empty() {
            return;
        }
        let b = moved.bounds();
        self.outlines.retain(|(axis, at), _| {
            let (a, at) = (usize::from(*axis), *at as usize);
            at < b.lo[a] || at >= b.end()[a]
        });
    }

    fn mark(&mut self, moved: &Mask, origin: Origin, slice: Option<Slice>) {
        let accepted = origin == Origin::Manual || origin == Origin::Imported;
        if let Some(s) = slice {
            self.marks.insert(s, Mark { origin, accepted });
            return;
        }
        for (z, _) in moved.slice_counts().iter().enumerate().filter(|c| *c.1 > 0) {
            let key = (2, z as u32);
            // A slice drawn by hand stays one when a machine adds to it.
            if self
                .marks
                .get(&key)
                .is_none_or(|m| m.origin != Origin::Manual)
                || origin == Origin::Manual
            {
                self.marks.insert(key, Mark { origin, accepted });
            }
        }
    }

    /// Slices across an axis that were drawn by hand and still hold something.
    pub fn drawn(&self, axis: usize) -> Vec<usize> {
        self.marks
            .iter()
            .filter(|((a, _), m)| usize::from(*a) == axis && m.origin == Origin::Manual)
            .map(|((_, at), _)| *at as usize)
            .filter(|at| {
                !self
                    .mask
                    .within(crate::contour::slice(self.mask.n(), axis, *at))
                    .is_empty()
            })
            .collect()
    }

    pub fn accept(&mut self) {
        for m in self.marks.values_mut() {
            m.accepted = true;
        }
    }

    /// Slices with a result nobody has agreed to yet.
    pub fn open(&self) -> usize {
        self.marks.values().filter(|m| !m.accepted).count()
    }
}

/// The document and its past, within a budget.
pub struct History {
    now: Document,
    past: VecDeque<Step>,
    future: Vec<Step>,
    budget: usize,
    revision: u64,
    last: u64,
    saved: u64,
    /// Names, groups and colors as they were saved; changing them takes no step.
    dress: Vec<(Id, String, String, [u8; 3])>,
}

fn dress(d: &Document) -> impl Iterator<Item = (Id, &str, &str, [u8; 3])> {
    (d.segments.iter()).map(|s| (s.id, s.name.as_str(), s.group.as_str(), s.color))
}

struct Step {
    what: String,
    doc: Document,
    revision: u64,
    bytes: usize,
}

pub const MOST_STEPS: usize = 200;

impl History {
    pub fn new(doc: Document, budget: usize) -> Self {
        Self {
            now: doc,
            past: VecDeque::new(),
            future: Vec::new(),
            budget,
            revision: 0,
            last: 0,
            saved: 0,
            dress: Vec::new(),
        }
    }

    pub fn doc(&self) -> &Document {
        &self.now
    }

    /// Changes with every edit, undo and redo to a number that stands for exactly this state.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Puts a new state in place; the old one is one step back.
    pub fn commit(&mut self, what: &str, doc: Document) {
        if doc == self.now {
            return;
        }
        let old = std::mem::replace(&mut self.now, doc);
        self.past.push_back(Step {
            what: what.to_owned(),
            bytes: old.own_bytes(&self.now),
            doc: old,
            revision: self.revision,
        });
        self.future.clear();
        self.last += 1;
        self.revision = self.last;
        while self.past.len() > MOST_STEPS || (self.bytes() > self.budget && self.past.len() > 1) {
            self.past.pop_front();
        }
    }

    /// Changes that are not worth a step of their own: selection, visibility, opacity.
    pub fn quietly(&mut self, f: impl FnOnce(&mut Document)) {
        f(&mut self.now);
    }

    pub fn undo(&mut self) -> Option<String> {
        let step = self.past.pop_back()?;
        Some(self.swap(step, false))
    }

    pub fn redo(&mut self) -> Option<String> {
        let step = self.future.pop()?;
        Some(self.swap(step, true))
    }

    fn swap(&mut self, step: Step, forward: bool) -> String {
        let old = std::mem::replace(&mut self.now, step.doc);
        let back = Step {
            what: step.what.clone(),
            bytes: old.own_bytes(&self.now),
            doc: old,
            revision: self.revision,
        };
        self.revision = step.revision;
        if forward {
            self.past.push_back(back);
        } else {
            self.future.push(back);
        }
        step.what
    }

    pub fn can_undo(&self) -> Option<&str> {
        self.past.back().map(|s| s.what.as_str())
    }

    pub fn can_redo(&self) -> Option<&str> {
        self.future.last().map(|s| s.what.as_str())
    }

    pub fn steps(&self) -> usize {
        self.past.len()
    }

    /// Memory of all kept steps beyond the document itself.
    pub fn bytes(&self) -> usize {
        self.past.iter().chain(&self.future).map(|s| s.bytes).sum()
    }

    /// Everything worth keeping is in a file. Segments without a voxel are not.
    pub fn is_saved(&self) -> bool {
        let same = || {
            let old = self.dress.iter();
            dress(&self.now).eq(old.map(|(id, n, g, c)| (*id, n.as_str(), g.as_str(), *c)))
        };
        self.saved == self.revision && same()
            || self.saved == 0 && self.now.segments.iter().all(|s| s.mask.is_empty())
    }

    /// The state with this number, as `doc`, was written.
    pub fn mark_saved(&mut self, revision: u64, doc: &Document) {
        self.saved = revision;
        self.dress = dress(doc)
            .map(|(id, n, g, c)| (id, n.to_owned(), g.to_owned(), c))
            .collect();
    }
}
