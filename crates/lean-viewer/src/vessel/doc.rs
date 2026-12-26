//! What the user made: paths with their points, corrected contours and marks. Everything here can
//! be undone. What is computed from it lives elsewhere and is found again by `Key`.

use std::collections::BTreeMap;
use std::sync::Arc;

use lean_geometry::Vec3;
use lean_volume::vessel::measure::{self, Measures, Point};
use lean_volume::vessel::search::Probe;
use lean_volume::vessel::section::Issue;

use super::compare::Criterion;

/// Steps that can be taken back.
const DEPTH: usize = 100;

#[derive(Clone, Debug)]
pub struct Guide {
    /// A moved point is a new point: what was computed for the old one is not taken for it.
    pub id: u64,
    pub p: Vec3,
    /// What the picture shows around the point; without it only a line by hand can pass here.
    pub probe: Option<Box<Probe>>,
    /// Stays exactly where it was put.
    pub pinned: bool,
}

/// Names the geometry of a path: its points in order and which stretches are drawn by hand.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Key(pub Vec<(u64, bool)>);

#[derive(Clone, Debug)]
pub struct Edit {
    pub contour: Arc<Vec<Point>>,
    /// Changed or drawn by the user; otherwise the suggestion as it was accepted.
    pub by_hand: bool,
    pub approved: bool,
    /// A guess between two measured neighbors: shown, never a measurement. It stops being one
    /// only when the user reshapes it by hand.
    pub estimated: bool,
}

/// Why a section has no numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Found(Issue),
    /// No verified Hounsfield values: nothing is suggested.
    NoAuto,
    NotApproved,
    /// Not computed yet.
    Waiting,
    Crosses,
    Beside,
    Missing,
    /// The outline is a guess: it carries no numbers.
    Estimated,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Self::Found(Issue::Contrast) => {
                "Insufficient contrast: the lumen cannot be separated \
                                             from its surroundings."
            }
            Self::Found(Issue::OffData) | Self::Missing => {
                "The cross-section is at the edge of the image data; samples are missing."
            }
            Self::Found(Issue::Open) => {
                "The bright area does not close: there is a branch or an adjacent structure. Draw \
                 the contour by hand."
            }
            Self::Found(Issue::TooSmall) => "The lumen is too small to measure at this resolution.",
            Self::Found(Issue::OffCentre) | Self::Beside => {
                "The contour does not enclose the centerline. Correct the contour or the path."
            }
            Self::NoAuto => "This series has no automatic contour; draw it by hand.",
            Self::NotApproved => "Confirm the path first.",
            Self::Waiting => "Calculating…",
            Self::Crosses => "The contour intersects itself; draw it again.",
            Self::Estimated => {
                "Estimated boundary: no measurement is given. Correct it by hand, \
                                then confirm."
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Path {
    pub guides: Vec<Guide>,
    /// One for each stretch between two points: drawn by hand.
    pub manual: Vec<bool>,
    pub approved: bool,
    /// By station of the present geometry.
    pub edits: BTreeMap<usize, Edit>,
    /// A diameter drawn by hand on a section, in its own millimeters.
    pub lines: BTreeMap<usize, [Point; 2]>,
    pub reference: Option<usize>,
    pub seen: Option<usize>,
    /// The diameter the comparison uses for both sections.
    pub criterion: Criterion,
    /// Two stations for the length in between.
    pub marks: [Option<usize>; 2],
}

impl Path {
    pub fn key(&self) -> Key {
        Key(self
            .guides
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id, self.manual.get(i).copied().unwrap_or(false)))
            .collect())
    }

    pub fn complete(&self) -> bool {
        self.guides.len() > 1
    }

    /// Contours and marks that belong to the sections of the present geometry.
    pub fn attached(&self) -> usize {
        self.edits.len()
            + self.lines.len()
            + usize::from(self.reference.is_some())
            + usize::from(self.seen.is_some())
            + self.marks.iter().flatten().count()
    }

    /// The sections now lie elsewhere: nothing drawn on the old ones is valid.
    fn moved(&mut self) {
        self.approved = false;
        self.edits.clear();
        self.lines.clear();
        self.reference = None;
        self.seen = None;
        self.marks = [None; 2];
    }

    pub fn push(&mut self, g: Guide, manual: bool) {
        if !self.guides.is_empty() {
            self.manual.push(manual);
        }
        self.guides.push(g);
        self.moved();
    }

    /// Puts a point into the stretch `leg`, which becomes two of the same kind.
    pub fn insert(&mut self, leg: usize, g: Guide) {
        let leg = leg.min(self.manual.len().saturating_sub(1));
        let kind = self.manual.get(leg).copied().unwrap_or(false);
        self.guides.insert(leg + 1, g);
        self.manual.insert(leg, kind);
        self.moved();
    }

    pub fn replace(&mut self, i: usize, g: Guide) {
        if let Some(old) = self.guides.get_mut(i) {
            *old = g;
            self.moved();
        }
    }

    pub fn remove(&mut self, i: usize) {
        if i >= self.guides.len() {
            return;
        }
        self.guides.remove(i);
        if !self.manual.is_empty() {
            // The joined stretch is by hand only when both were.
            let right = i.min(self.manual.len() - 1);
            let gone = self.manual.remove(right);
            if i > 0 && right == i {
                self.manual[i - 1] &= gone;
            }
        }
        self.moved();
    }

    pub fn reverse(&mut self) {
        self.guides.reverse();
        self.manual.reverse();
        let approved = self.approved;
        self.moved();
        // The way is the same one, only counted from its other end.
        self.approved = approved;
    }

    pub fn set_manual(&mut self, leg: usize, manual: bool) {
        if let Some(m) = self.manual.get_mut(leg).filter(|m| **m != manual) {
            *m = manual;
            self.moved();
        }
    }

    /// The stretch a new point near `p` belongs to: the one it lengthens least.
    pub fn leg_for(&self, p: Vec3) -> usize {
        let more = |i: usize| {
            let (a, b) = (self.guides[i].p, self.guides[i + 1].p);
            a.distance(p) + p.distance(b) - a.distance(b)
        };
        (0..self.guides.len().saturating_sub(1))
            .min_by(|a, b| more(*a).total_cmp(&more(*b)))
            .unwrap_or(0)
    }

    pub fn name(&self, i: usize) -> String {
        if i == 0 {
            "A".into()
        } else if i + 1 == self.guides.len() {
            "B".into()
        } else {
            i.to_string()
        }
    }
}

/// The numbers of a contour drawn on a section whose line is at the origin.
pub fn judge(contour: &[Point], covered: impl Fn(Point) -> bool) -> Result<Measures, Why> {
    if contour.len() < 3 || measure::crosses_itself(contour) {
        return Err(Why::Crosses);
    }
    if !measure::inside(contour, [0.0; 2]) {
        return Err(Why::Beside);
    }
    if !contour.iter().all(|p| covered(*p)) {
        return Err(Why::Missing);
    }
    measure::of(contour).ok_or(Why::Crosses)
}

#[derive(Clone, Debug)]
pub struct Doc {
    pub paths: Vec<Path>,
    pub active: usize,
}

impl Default for Doc {
    fn default() -> Self {
        Self {
            paths: vec![Path::default()],
            active: 0,
        }
    }
}

impl Doc {
    pub fn path(&self) -> &Path {
        &self.paths[self.active.min(self.paths.len() - 1)]
    }
    pub fn path_mut(&mut self) -> &mut Path {
        let i = self.active.min(self.paths.len() - 1);
        &mut self.paths[i]
    }
}

#[derive(Default)]
pub struct History {
    pub now: Doc,
    undo: Vec<Doc>,
    redo: Vec<Doc>,
}

impl History {
    pub fn edit(&mut self, change: impl FnOnce(&mut Doc)) {
        let old = self.now.clone();
        change(&mut self.now);
        self.undo.push(old);
        if self.undo.len() > DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    /// Which path is looked at is not work that undo has to bring back.
    pub fn choose(&mut self, path: usize) {
        self.now.active = path.min(self.now.paths.len() - 1);
    }
    pub fn undo(&mut self) -> bool {
        let Some(old) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.now, old));
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.now, next));
        true
    }
    pub fn can(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: u64, x: f64) -> Guide {
        Guide {
            id,
            p: Vec3::new(x, 0.0, 0.0),
            probe: None,
            pinned: false,
        }
    }

    fn edit() -> Edit {
        Edit {
            contour: Arc::new(measure::ellipse([0.0; 2], 2.0, 2.0, 0.0, 40)),
            by_hand: true,
            approved: true,
            estimated: false,
        }
    }

    #[test]
    fn a_changed_path_loses_what_was_drawn_on_it_and_undo_brings_it_back() {
        let mut h = History::default();
        h.edit(|d| d.path_mut().push(at(1, 0.0), false));
        h.edit(|d| d.path_mut().push(at(2, 50.0), false));
        h.edit(|d| d.path_mut().approved = true);
        h.edit(|d| {
            d.path_mut().edits.insert(12, edit());
            d.path_mut().reference = Some(12);
        });
        let before = h.now.path().key();
        h.edit(|d| {
            let leg = d.path().leg_for(Vec3::new(20.0, 3.0, 0.0));
            d.path_mut().insert(leg, at(3, 20.0));
        });
        let p = h.now.path();
        assert!(!p.approved && p.attached() == 0 && p.key() != before);
        assert_eq!((p.guides.len(), p.manual.len()), (3, 2));
        assert_eq!([0, 1, 2].map(|i| p.name(i)), ["A", "1", "B"]);
        assert!(h.undo());
        let p = h.now.path();
        assert!(p.approved && p.edits.contains_key(&12) && p.key() == before);
        assert!(h.redo() && h.now.path().guides.len() == 3);
        // A new step ends the way forward.
        assert!(h.undo());
        h.edit(|d| d.path_mut().reverse());
        assert!(!h.redo());
        assert!(h.now.path().approved && h.now.path().attached() == 0);
    }

    #[test]
    fn stretches_follow_their_points() {
        let mut p = Path::default();
        for (i, manual) in [false, true, false, true].into_iter().enumerate() {
            p.push(at(i as u64, i as f64 * 10.0), manual);
        }
        assert_eq!(p.manual, [true, false, true]);
        assert_eq!(p.leg_for(Vec3::new(14.0, 1.0, 0.0)), 1);
        p.insert(1, at(9, 14.0));
        assert_eq!(p.manual, [true, false, false, true]);
        p.remove(2);
        assert_eq!(p.manual, [true, false, true]);
        p.remove(0);
        assert_eq!(p.manual, [false, true]);
        p.remove(2);
        assert_eq!((p.guides.len(), p.manual.as_slice()), (2, &[false][..]));
        p.remove(1);
        p.remove(0);
        assert!(p.guides.is_empty() && p.manual.is_empty());
    }

    #[test]
    fn a_contour_that_says_nothing_gets_no_numbers() {
        let all = |_: Point| true;
        let round = measure::ellipse([0.0; 2], 4.0, 4.0, 0.0, 90);
        let m = judge(&round, all).unwrap();
        assert!((m.equivalent - 8.0).abs() < 0.02);
        assert_eq!(
            judge(&measure::ellipse([9.0, 0.0], 4.0, 4.0, 0.0, 90), all),
            Err(Why::Beside)
        );
        let bow = [[-2.0, -2.0], [2.0, 2.0], [2.0, -2.0], [-2.0, 2.0]];
        assert_eq!(judge(&bow, all), Err(Why::Crosses));
        assert_eq!(judge(&round, |p| p[0] < 3.0), Err(Why::Missing));
    }
}
