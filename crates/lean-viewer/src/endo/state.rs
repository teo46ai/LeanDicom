//! The work of one window: the stops of the route, where the camera is on it, what lies ahead,
//! and how the source pictures are cut. Nothing here draws.

use std::sync::Arc;
use std::time::Instant;

use lean_geometry::Vec3;
use lean_mpr::view::Rect;
use lean_volume::Volume;
use lean_volume::endo::Sense;
use lean_volume::endo::air::Refusal;
use lean_volume::endo::look::{FAR, FOV, FOV_RANGE, Path, Pose};
use lean_volume::endo::picture::{self, GREY, Hit, Look, WARM};
use lean_volume::endo::route::Leg;
use lean_volume::vessel::Sampler;

use super::work::{Found, News, Order, Purpose, Scout, Trouble, Way, Worker};
use crate::vessel::views::Plane;

/// One notch of the wheel, mm along the route; with Shift.
pub const STEP: f64 = 1.0;
pub const FAST: f64 = 5.0;
pub const SPEEDS: [f64; 4] = [2.0, 5.0, 10.0, 20.0];
pub const LUNG: (f64, f64) = (-600.0, 1500.0);
pub const MEDIASTINUM: (f64, f64) = (40.0, 400.0);
/// The way ahead is looked for when the end of the route is nearer than this, mm.
const LOOK: f64 = 14.0;
/// The flight keeps real time through frames as long as this, seconds; a longer stall is not
/// made up for by a jump.
const STALL: f64 = 0.3;
/// A branch that leaves to the side is looked for at every this many mm of an explored way.
const SIDE_EVERY: f64 = 4.0;
/// A way that leaves the route by less than this angle is the route itself, radians.
const SIDE_ANGLE: f64 = 0.7;
/// Width of the source pictures in the patient, mm.
pub const FIELD: (f64, f64, f64) = (40.0, 150.0, 500.0);
const UNDO: usize = 40;
const CACHE: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum V {
    Inner,
    Axial,
    Coronal,
    Sagittal,
}

impl V {
    pub const SOURCE: [Self; 3] = [Self::Axial, Self::Coronal, Self::Sagittal];
    pub const ALL: [Self; 4] = [Self::Inner, Self::Axial, Self::Coronal, Self::Sagittal];

    pub fn id(self) -> u64 {
        self as u64
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Inner => "Endoluminal View",
            Self::Axial => "Axial",
            Self::Coronal => "Coronal",
            Self::Sagittal => "Sagittal",
        }
    }
    /// Right and down of a source plane.
    pub fn basis(self) -> Option<(Vec3, Vec3)> {
        match self {
            Self::Axial => Some((Vec3::X, Vec3::Y)),
            Self::Sagittal => Some((Vec3::Y, -Vec3::Z)),
            Self::Coronal => Some((Vec3::X, -Vec3::Z)),
            Self::Inner => None,
        }
    }
    fn slot(self) -> usize {
        match self {
            Self::Axial | Self::Inner => 0,
            Self::Coronal => 1,
            Self::Sagittal => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    None,
    Start,
    Target,
    Guide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Start,
    /// A helping point set by the user.
    Guide,
    Target,
    /// Set by the exploration, or where the camera stood when a new aim was chosen.
    Auto,
    /// The entry of a chosen branch.
    Branch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    /// In the middle of the lumen.
    pub p: Vec3,
    /// Where the user pointed.
    pub clicked: Vec3,
    pub kind: Kind,
    pub radius: f64,
}

/// A place where the air divides. Kept for the session of the window only.
#[derive(Clone, Debug, PartialEq)]
pub struct Fork {
    /// The stop the camera stands at.
    pub stop: usize,
    pub ways: Vec<Way>,
    pub taken: Option<usize>,
    pub seen: Vec<bool>,
}

/// What undo and redo bring back.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Doc {
    pub stops: Vec<Stop>,
    /// The camera may go as far as this many stops; a proposed aim waits beyond.
    pub approved: usize,
    pub forks: Vec<Fork>,
    /// The two ways along the lumen at the start, and which one is looked along.
    pub dirs: Option<(Vec3, Vec3)>,
    pub flipped: bool,
    /// Level of the air at the start, for looking ahead before there is a route.
    pub level: f64,
}

/// What is known about the end of the route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tip {
    Unknown,
    Asking,
    /// The air divides: which of `Doc::forks`.
    Fork(usize),
    /// No way on that is an airway by the rule of the search.
    End,
    /// The data ends.
    Edge,
    Target,
    /// A proposed aim waits for approval.
    Proposal,
    Blocked,
}

struct Cached {
    a: Vec3,
    b: Vec3,
    sense: Sense,
    leg: Arc<Leg>,
}

pub struct State {
    pub volume: Arc<Volume>,
    pub worker: Worker,
    pub doc: Doc,
    undo: Vec<Doc>,
    redo: Vec<Doc>,
    pub sense: Sense,
    pub tool: Tool,
    pub path: Option<Path>,
    /// Stops the present path goes through.
    routed: Vec<Vec3>,
    /// Arc length of every routed stop.
    pub ends: Vec<f64>,
    pub routing: bool,
    pub trouble: Option<Trouble>,
    /// The camera takes the place of this stop when the route comes.
    resume: Option<usize>,
    pub tip: Tip,
    /// Changes with every change of the stops: what was seen ahead belongs to one of them.
    stamp: u64,
    /// Arc length of the camera, mm.
    pub s: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub back: bool,
    pub fov: f64,
    pub light: f64,
    pub warm: bool,
    /// The route ahead is drawn into the inner view.
    pub line: bool,
    pub playing: bool,
    pub speed: f64,
    clock: Option<Instant>,
    pub window: (f64, f64),
    /// The place the three source planes go through.
    pub focus: Vec3,
    /// The source planes go with the camera.
    pub follow: bool,
    mid: [Vec3; 3],
    pub field: f64,
    pub active: V,
    /// One view fills the picture area.
    pub solo: Option<V>,
    /// The view of a narrow window.
    pub tab: V,
    pub note: String,
    pub version: u64,
    legs: Vec<Cached>,
    pub route_ms: f64,
    /// Seeds asked for and not yet answered.
    pub seeking: u32,
    /// A place pointed at in the inner view: asked about, or gone to at this stamp.
    going: bool,
    went: Option<u64>,
    /// Where on the route a branch to the side was last looked for, and where one is asked about.
    /// How far along the explored route branches to the side were looked for; the camera goes
    /// no further.
    surveyed: f64,
    side_asked: Option<f64>,
}

impl State {
    pub fn new(volume: Arc<Volume>, worker: Worker, start: Option<Vec3>) -> Self {
        let s = Sampler::new(&volume);
        let top = s.size().map(|n| (n - 1) as f64);
        let centre = s.world(top.map(|t| t / 2.0));
        // The slice shown in the main window stays the slice here; its middle is the volume's.
        let across = (s.world([0.0, 0.0, 1.0]) - s.world([0.0; 3]))
            .try_normalize()
            .unwrap_or(Vec3::Z);
        let depth = start.map_or(0.0, |p| (p - centre).dot(across));
        // Not the outermost slices: half of their picture is outside the data.
        let reach =
            ((s.world([0.0, 0.0, top[2]]) - s.world([0.0; 3])).length() / 2.0 - 2.0).max(0.0);
        let focus = centre + across * depth.clamp(-reach, reach);
        Self {
            volume,
            worker,
            doc: Doc::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            sense: Sense::Normal,
            tool: Tool::Start,
            path: None,
            routed: Vec::new(),
            ends: Vec::new(),
            routing: false,
            trouble: None,
            resume: None,
            tip: Tip::Unknown,
            stamp: 0,
            s: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            back: false,
            fov: FOV,
            light: 1.0,
            warm: true,
            line: true,
            playing: false,
            speed: SPEEDS[1],
            clock: None,
            window: LUNG,
            focus,
            follow: true,
            mid: [focus; 3],
            field: FIELD.1,
            active: V::Inner,
            solo: None,
            tab: V::Inner,
            note: String::new(),
            version: 0,
            legs: Vec::new(),
            route_ms: 0.0,
            seeking: 0,
            going: false,
            went: None,
            surveyed: 0.0,
            side_asked: None,
        }
    }

    pub fn sampler(&self) -> Sampler<'_> {
        Sampler::new(&self.volume)
    }

    pub fn touch(&mut self) {
        self.version += 1;
    }

    /// Nothing is computed and nothing moves by itself.
    pub fn idle(&self) -> bool {
        self.worker.idle()
            && !self.routing
            && self.tip != Tip::Asking
            && !self.playing
            && self.seeking == 0
            && self.side_asked.is_none()
            && !self.survey_due()
    }

    pub fn start(&self) -> Option<&Stop> {
        self.doc.stops.first()
    }

    pub fn length(&self) -> f64 {
        self.path.as_ref().map_or(0.0, Path::length)
    }

    /// How far the camera may go: a proposed aim is not flown before it is approved.
    pub fn limit(&self) -> f64 {
        let n = self.doc.approved.min(self.ends.len());
        let end = match n {
            0 => 0.0,
            n if n == self.ends.len() && self.doc.approved >= self.doc.stops.len() => self.length(),
            n => self.ends[n - 1],
        };
        if self.exploring() {
            // Never ahead of what was looked at, and never pulled back.
            end.min(self.surveyed.max(self.s))
        } else {
            end
        }
    }

    pub fn look(&self) -> Look {
        Look {
            wall: self.sense.wall(),
            fov: self.fov,
            light: self.light,
            base: if self.warm { WARM } else { GREY },
        }
    }

    fn start_dir(&self) -> Option<Vec3> {
        let (a, b) = self.doc.dirs?;
        Some(if self.doc.flipped { b } else { a })
    }

    /// The camera on the route, before the user's own turn of the head.
    pub fn base_pose(&self) -> Option<Pose> {
        let pose = match &self.path {
            Some(p) => p.pose(self.s),
            None => Pose::upright(self.start()?.p, self.start_dir()?)?,
        };
        Some(if self.back { pose.back() } else { pose })
    }

    pub fn pose(&self) -> Option<Pose> {
        Some(self.base_pose()?.turned(self.yaw, self.pitch))
    }

    /// The pose at the end of the route, looking on.
    fn end_pose(&self) -> Option<(Pose, f64)> {
        match &self.path {
            Some(p) => Some((p.pose(p.length()), p.radius(p.length()))),
            None => {
                let st = self.start()?;
                Some((Pose::upright(st.p, self.start_dir()?)?, st.radius))
            }
        }
    }

    // --- the stops ---

    fn record(&mut self) {
        self.undo.push(self.doc.clone());
        if self.undo.len() > UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        if let Some(d) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.doc, d));
            self.changed();
        }
    }
    pub fn redo(&mut self) {
        if let Some(d) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.doc, d));
            self.changed();
        }
    }

    /// The stops changed: the route is found again; what stands of the old one is kept.
    fn changed(&mut self) {
        self.stamp += 1;
        self.side_asked = None;
        self.playing = false;
        self.trouble = None;
        self.note.clear();
        self.touch();
        let stops: Vec<Vec3> = self.doc.stops.iter().map(|s| s.p).collect();
        if stops.len() < 2 {
            self.worker.forget();
            self.path = None;
            self.routed.clear();
            self.ends.clear();
            self.routing = false;
            self.s = 0.0;
            self.surveyed = 0.0;
            self.resume = None;
            self.settle_tip();
            self.want_more();
            return;
        }
        let known = stops
            .windows(2)
            .map(|w| {
                self.legs
                    .iter()
                    .find(|c| c.a == w[0] && c.b == w[1] && c.sense == self.sense)
                    .map(|c| c.leg.clone())
            })
            .collect();
        self.routing = true;
        self.tip = Tip::Unknown;
        self.worker.route(Order {
            stops,
            known,
            sense: self.sense,
        });
    }

    fn settle_tip(&mut self) {
        let n = self.doc.stops.len();
        self.tip = if self.trouble.is_some() {
            Tip::Blocked
        } else if n == 0 {
            Tip::Unknown
        } else if self.doc.approved < n {
            Tip::Proposal
        } else if self.doc.stops[n - 1].kind == Kind::Target {
            Tip::Target
        } else if let Some(i) = self
            .doc
            .forks
            .iter()
            .position(|f| f.stop == n - 1 && f.taken.is_none())
        {
            Tip::Fork(i)
        } else {
            Tip::Unknown
        };
    }

    /// Asks what lies ahead when the camera comes near the end of what is known.
    fn want_more(&mut self) {
        if self.routing || self.doc.stops.is_empty() {
            return;
        }
        // One question at a time.
        if self.side_asked.is_some() || self.tip == Tip::Asking {
            return;
        }
        if self.survey_due()
            && let Some(path) = &self.path
        {
            let at = (self.surveyed + SIDE_EVERY).min(path.length());
            self.side_asked = Some(at);
            self.worker.scout(
                self.stamp,
                path.pose(at),
                path.radius(at),
                self.doc.level,
                self.sense,
            );
            return;
        }
        if self.tip != Tip::Unknown {
            return;
        }
        if self.path.is_some() && self.length() - self.s > LOOK {
            return;
        }
        let Some((pose, radius)) = self.end_pose() else {
            return;
        };
        self.tip = Tip::Asking;
        self.worker
            .scout(self.stamp, pose, radius, self.doc.level, self.sense);
    }

    /// A way that is explored; a route to an aim was chosen as it is.
    fn exploring(&self) -> bool {
        self.doc
            .stops
            .iter()
            .all(|s| !matches!(s.kind, Kind::Target | Kind::Guide))
    }

    /// A part of the explored way was not yet looked at for branches that leave to the side.
    fn survey_due(&self) -> bool {
        self.path.is_some() && self.exploring() && self.surveyed < self.length() - 0.5
    }

    /// A branch to the side of the route: the route ends there and the ways are offered, the
    /// one that was being followed among them.
    fn sided(&mut self, at: f64, scout: Scout) {
        let Some(path) = &self.path else { return };
        if !self.exploring() {
            return;
        }
        let pose = path.pose(at);
        let known: Vec<Vec3> = self
            .doc
            .forks
            .iter()
            .flat_map(|f| f.ways.iter().map(|w| w.target))
            .collect();
        let mut ways: Vec<Way> = scout
            .ways
            .into_iter()
            .filter(|w| {
                w.dir.dot(pose.forward) < SIDE_ANGLE.cos()
                    && path.curve.nearest(w.target).1 > w.radius + 3.0
                    && known.iter().all(|k| k.distance(w.target) > 6.0)
            })
            .collect();
        // The way that was being followed stays a way, and the first one.
        let on = (at + 0.8 * super::work::REACH).min(path.length());
        if !ways.is_empty() && on - at > 3.0 {
            let f = path.curve.at(on);
            ways.insert(
                0,
                Way {
                    dir: (f.p - pose.eye).try_normalize().unwrap_or(pose.forward),
                    depth: on - at,
                    target: f.p,
                    radius: path.radius(on),
                },
            );
        }
        self.surveyed = at;
        self.touch();
        if ways.is_empty() {
            return;
        }
        self.cut_at(at, false);
        let seen = vec![false; ways.len()];
        self.doc.forks.push(Fork {
            stop: self.doc.stops.len() - 1,
            ways,
            taken: None,
            seen,
        });
        self.changed();
    }

    /// The stops up to the camera, with one where it stands when that is between two.
    fn cut_here(&mut self) {
        self.cut_at(self.s, true);
    }

    /// The stops up to `at` on the route; the camera goes there when it is to `stay` at the end.
    fn cut_at(&mut self, at: f64, stay: bool) {
        let n = self.doc.stops.len();
        if self.path.is_none() || n < 2 {
            self.doc.stops.truncate(1);
            self.doc.forks.clear();
            self.doc.approved = self.doc.stops.len();
            return;
        }
        let keep = self
            .ends
            .iter()
            .take(n)
            .filter(|e| **e <= at + 1.0)
            .count()
            .max(1);
        let here = self.ends.get(keep - 1).copied().unwrap_or(0.0);
        self.doc.stops.truncate(keep);
        // A fork behind the cut stays: its chosen way is the one that is cut.
        let beyond = at - here > 1.0;
        self.doc
            .forks
            .retain(|f| f.stop < keep - 1 || (beyond && f.stop == keep - 1 && f.taken.is_some()));
        if at - here > 1.0
            && let Some(p) = &self.path
        {
            let f = p.curve.at(at);
            self.doc.stops.push(Stop {
                p: f.p,
                clicked: f.p,
                kind: Kind::Auto,
                radius: p.radius(at),
            });
        }
        self.doc.approved = self.doc.stops.len();
        if stay {
            self.resume = Some(self.doc.stops.len() - 1);
        }
    }

    fn stop(found: &Found, clicked: Vec3, kind: Kind) -> Stop {
        Stop {
            p: found.seed.p,
            clicked,
            kind,
            radius: found.seed.radius,
        }
    }

    fn set_start(&mut self, found: &Found, clicked: Vec3) {
        self.record();
        // Down the airway first: towards the feet where the lumen runs that way.
        let dirs = found
            .axis
            .map(|(a, b)| if b.z < a.z - 0.2 { (b, a) } else { (a, b) });
        self.doc = Doc {
            stops: vec![Self::stop(found, clicked, Kind::Start)],
            approved: 1,
            forks: Vec::new(),
            dirs,
            flipped: false,
            level: found.seed.level,
        };
        (self.s, self.yaw, self.pitch, self.back) = (0.0, 0.0, 0.0, false);
        self.tool = Tool::None;
        self.follow = true;
        self.changed();
    }

    fn set_target(&mut self, found: &Found, clicked: Vec3) {
        if self.doc.stops.is_empty() {
            return;
        }
        self.record();
        self.cut_here();
        self.doc
            .stops
            .push(Self::stop(found, clicked, Kind::Target));
        self.tool = Tool::None;
        self.changed();
    }

    fn go_to(&mut self, found: &Found, clicked: Vec3) {
        if self.doc.stops.is_empty() {
            return;
        }
        self.record();
        self.cut_here();
        self.doc.stops.push(Self::stop(found, clicked, Kind::Auto));
        self.doc.approved = self.doc.stops.len();
        self.changed();
    }

    fn add_guide(&mut self, leg: usize, found: &Found, clicked: Vec3) {
        let at = (leg + 1).min(self.doc.stops.len());
        if at == 0 || at >= self.doc.stops.len() {
            return;
        }
        self.record();
        self.doc
            .stops
            .insert(at, Self::stop(found, clicked, Kind::Guide));
        if at < self.doc.approved {
            self.doc.approved += 1;
        }
        for f in &mut self.doc.forks {
            if f.stop >= at {
                f.stop += 1;
            }
        }
        self.tool = Tool::None;
        self.changed();
    }

    fn move_stop(&mut self, i: usize, found: &Found, clicked: Vec3) {
        let Some(kind) = self.doc.stops.get(i).map(|s| s.kind) else {
            return;
        };
        self.record();
        self.doc.stops[i] = Self::stop(found, clicked, kind);
        if i == 0 {
            self.doc.level = found.seed.level;
        }
        // What was explored beyond a moved stop belonged to the old place.
        self.doc.forks.retain(|f| f.stop < i);
        self.changed();
    }

    /// Takes a stop away. Without its start nothing is left; a branch goes with what follows it.
    pub fn remove(&mut self, i: usize) {
        let Some(stop) = self.doc.stops.get(i).copied() else {
            return;
        };
        self.record();
        match stop.kind {
            Kind::Start => self.doc = Doc::default(),
            Kind::Guide => {
                self.doc.stops.remove(i);
                if i < self.doc.approved {
                    self.doc.approved -= 1;
                }
                for f in &mut self.doc.forks {
                    if f.stop >= i {
                        f.stop -= 1;
                    }
                }
            }
            _ => {
                self.doc.stops.truncate(i);
                self.doc.forks.retain(|f| f.stop < i);
                for f in &mut self.doc.forks {
                    if f.stop == i - 1 {
                        f.taken = None;
                    }
                }
                self.doc.approved = self.doc.approved.min(i);
            }
        }
        if self.doc.stops.is_empty() {
            self.tool = Tool::Start;
        }
        self.changed();
    }

    /// The stretch a new helping point belongs to: the one without a way, else the nearest.
    pub fn guide_leg(&self, p: Vec3) -> Option<usize> {
        if self.doc.stops.len() < 2 {
            return None;
        }
        if let Some(leg) = self.trouble.as_ref().and_then(Trouble::leg) {
            return Some(leg);
        }
        let path = self.path.as_ref()?;
        let s = path.curve.nearest(p).0;
        Some(
            self.ends
                .iter()
                .skip(1)
                .position(|e| s <= *e)
                .unwrap_or(self.ends.len().saturating_sub(2)),
        )
    }

    pub fn approve(&mut self) {
        if self.doc.approved < self.doc.stops.len() && self.trouble.is_none() && !self.routing {
            self.record();
            self.doc.approved = self.doc.stops.len();
            self.settle_tip();
            self.touch();
        }
    }

    pub fn flip(&mut self) {
        if self.doc.stops.is_empty() {
            return;
        }
        self.record();
        self.doc.stops.truncate(1);
        self.doc.forks.clear();
        self.doc.approved = 1;
        self.doc.flipped = !self.doc.flipped;
        (self.yaw, self.pitch, self.back) = (0.0, 0.0, false);
        self.changed();
    }

    /// The start stays; everything found from it goes.
    pub fn clear_route(&mut self) {
        if self.doc.stops.len() < 2 {
            return;
        }
        self.record();
        self.doc.stops.truncate(1);
        self.doc.forks.clear();
        self.doc.approved = 1;
        self.changed();
    }

    pub fn choose(&mut self, way: usize) {
        let Tip::Fork(i) = self.tip else { return };
        let Some(w) = self.doc.forks[i].ways.get(way).copied() else {
            return;
        };
        self.doc.forks[i].taken = Some(way);
        self.doc.forks[i].seen[way] = true;
        let wide = self.path.as_ref().map_or(w.radius, |p| p.radius(self.s));
        // The mouth of the branch that is chosen at is still beside the camera for a while.
        self.surveyed = self.surveyed.max(self.length() + 2.0 * wide + 6.0);
        self.doc.stops.push(Stop {
            p: w.target,
            clicked: w.target,
            kind: Kind::Branch,
            radius: w.radius,
        });
        self.doc.approved = self.doc.stops.len();
        self.changed();
    }

    pub fn last_fork(&self) -> Option<usize> {
        self.doc.forks.iter().rposition(|f| f.taken.is_some())
    }

    /// Back to the last place a branch was chosen at, to take another.
    pub fn back_to_fork(&mut self) {
        let Some(i) = self.last_fork() else { return };
        let stop = self.doc.forks[i].stop;
        self.doc.forks.truncate(i + 1);
        self.doc.forks[i].taken = None;
        self.doc.stops.truncate(stop + 1);
        self.doc.approved = self.doc.stops.len();
        self.resume = Some(stop);
        (self.yaw, self.pitch, self.back) = (0.0, 0.0, false);
        self.changed();
    }

    pub fn set_sense(&mut self, sense: Sense) {
        if sense == self.sense {
            return;
        }
        self.sense = sense;
        self.note.clear();
        if let Some(st) = self.start().copied()
            && self.doc.stops.len() == 1
        {
            // The level of the air belongs to the sensitivity: the start is looked at again.
            self.stamp += 1;
            self.seeking += 1;
            self.worker.seed(st.clicked, sense, Purpose::Start);
            self.touch();
        } else {
            self.changed();
        }
    }

    // --- answers of the worker ---

    /// Takes what the worker found. Returns whether anything changed.
    pub fn news(&mut self) -> bool {
        let mut any = false;
        while let Some(n) = self.worker.next() {
            any = true;
            match n {
                News::Seed(purpose, clicked, found) => self.seeded(purpose, clicked, found),
                News::Leg(a, b, sense, leg) => {
                    self.legs.push(Cached { a, b, sense, leg });
                    if self.legs.len() > CACHE {
                        self.legs.remove(0);
                    }
                }
                News::Route(r) => self.routed(r.map(|b| *b)),
                News::Scout(stamp, scout) => self.scouted(stamp, scout),
            }
        }
        if any {
            self.touch();
            self.want_more();
        }
        any
    }

    fn seeded(&mut self, purpose: Purpose, clicked: Vec3, found: Result<Found, Refusal>) {
        self.seeking = self.seeking.saturating_sub(1);
        if purpose == Purpose::Go {
            self.going = false;
        }
        let found = match found {
            Ok(f) => f,
            Err(r) => {
                self.note = refusal(r).into();
                return;
            }
        };
        self.note.clear();
        match purpose {
            Purpose::Start => self.set_start(&found, clicked),
            Purpose::Target => self.set_target(&found, clicked),
            Purpose::Guide(leg) => self.add_guide(leg, &found, clicked),
            Purpose::Go => {
                self.go_to(&found, clicked);
                self.went = Some(self.stamp);
            }
            Purpose::Move(i) => self.move_stop(i, &found, clicked),
        }
    }

    fn routed(&mut self, r: Result<super::work::Routed, Trouble>) {
        self.routing = false;
        let stops: Vec<Vec3> = self.doc.stops.iter().map(|s| s.p).collect();
        match r {
            Ok(r) => {
                let total: f64 = r.lengths.iter().sum();
                self.path = Path::new(&r.whole.points, &r.whole.radius);
                let length = self.length();
                let mut at = 0.0;
                self.ends = std::iter::once(0.0)
                    .chain(r.lengths.iter().map(|l| {
                        at += l;
                        at / total.max(1e-9) * length
                    }))
                    .collect();
                self.routed = stops;
                self.doc.level = r.level;
                self.route_ms = r.ms;
                self.surveyed = self.surveyed.min(length);
                if let Some(i) = self.resume.take() {
                    self.s = self.ends.get(i).copied().unwrap_or(self.s);
                }
            }
            Err(t) => {
                // What stands of the old route is kept when it still begins the new stops.
                if !stops.starts_with(&self.routed) || self.routed.len() < 2 {
                    self.path = None;
                    self.routed.clear();
                    self.ends.clear();
                    self.s = 0.0;
                }
                self.resume = None;
                self.trouble = Some(t);
            }
        }
        self.s = self.s.clamp(0.0, self.limit());
        self.settle_tip();
        self.want_more();
    }

    fn scouted(&mut self, stamp: u64, scout: Scout) {
        if let Some(at) = self.side_asked.take() {
            if stamp == self.stamp {
                self.sided(at, scout);
            }
            return self.want_more();
        }
        if self.tip != Tip::Asking {
            return;
        }
        self.tip = Tip::Unknown;
        if stamp != self.stamp {
            return self.want_more();
        }
        let next = match (scout.ways.len(), scout.approach) {
            (0, _) => {
                self.tip = if scout.edge { Tip::Edge } else { Tip::End };
                return;
            }
            (1, _) => (scout.ways[0].target, scout.ways[0].radius),
            (_, Some(p)) => (p, scout.ways[0].radius),
            _ => {
                let seen = vec![false; scout.ways.len()];
                self.doc.forks.push(Fork {
                    stop: self.doc.stops.len() - 1,
                    ways: scout.ways,
                    taken: None,
                    seen,
                });
                self.tip = Tip::Fork(self.doc.forks.len() - 1);
                return;
            }
        };
        let last = self.doc.stops[self.doc.stops.len() - 1].p;
        if next.0.distance(last) < 1.5 {
            self.tip = Tip::End;
            return;
        }
        self.doc.stops.push(Stop {
            p: next.0,
            clicked: next.0,
            kind: Kind::Auto,
            radius: next.1,
        });
        self.doc.approved = self.doc.stops.len();
        let playing = self.playing;
        self.changed();
        // The flight goes on when the way does.
        self.playing = playing;
    }

    // --- the camera ---

    /// Moves along the route by `mm`, never beyond a place whose value is no air: every half
    /// millimeter on the way is looked at. Returns how far it went.
    pub fn advance(&mut self, mm: f64) -> f64 {
        let Some(path) = &self.path else {
            self.want_more();
            return 0.0;
        };
        let to = (self.s + mm).clamp(0.0, self.limit());
        let sampler = Sampler::new(&self.volume);
        let wall = self.sense.wall() as f32;
        let n = ((to - self.s).abs() / 0.5).ceil().max(1.0) as usize;
        let mut reached = self.s;
        for k in 1..=n {
            let at = self.s + (to - self.s) * k as f64 / n as f64;
            let v = sampler.at(path.curve.at(at).p);
            if v.is_nan() || v >= wall {
                self.note = "What lies ahead of this place is not air: the camera stopped at the \
                             last valid position."
                    .into();
                self.playing = false;
                break;
            }
            reached = at;
        }
        let moved = reached - self.s;
        if moved != 0.0 {
            self.s = reached;
            self.touch();
        }
        self.want_more();
        moved
    }

    pub fn go(&mut self, s: f64) {
        self.advance(s.clamp(0.0, self.limit()) - self.s);
    }

    /// The flight: real time and distance, a heavy frame is not made up for by a jump.
    pub fn fly(&mut self, now: Instant) {
        if !self.playing {
            self.clock = None;
            return;
        }
        let dt = self
            .clock
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64().min(STALL));
        self.clock = Some(now);
        let left = self.limit() - self.s;
        if left <= 1e-6 {
            // The way ahead may still be coming.
            if !matches!(self.tip, Tip::Unknown | Tip::Asking)
                && !self.routing
                && !self.survey_due()
            {
                self.playing = false;
                self.touch();
            }
            return;
        }
        let slow = match self.tip {
            Tip::Fork(_) => (left / 15.0).clamp(0.35, 1.0),
            _ => 1.0,
        };
        self.advance((self.speed * slow * dt).min(left));
    }

    pub fn play(&mut self, on: bool) {
        self.playing = on && self.path.is_some();
        self.clock = None;
        self.touch();
    }

    pub fn turn(&mut self, yaw: f64, pitch: f64) {
        self.yaw = (self.yaw + yaw).clamp(-2.6, 2.6);
        self.pitch = (self.pitch + pitch).clamp(-1.45, 1.45);
        self.touch();
    }

    /// Back to the direction of the route.
    pub fn face(&mut self) {
        (self.yaw, self.pitch, self.back) = (0.0, 0.0, false);
        self.touch();
    }

    pub fn set_fov(&mut self, fov: f64) {
        self.fov = fov.clamp(FOV_RANGE.0, FOV_RANGE.1);
        self.touch();
    }

    /// The next stop or fork from the camera in the direction of `sign`.
    pub fn waypoint(&self, sign: i64) -> f64 {
        let marks = self.ends.iter().copied().filter(|e| *e <= self.limit());
        if sign > 0 {
            marks
                .filter(|e| *e > self.s + 0.05)
                .fold(self.limit(), f64::min)
        } else {
            marks.filter(|e| *e < self.s - 0.05).fold(0.0, f64::max)
        }
    }

    /// A place pointed at in the inner view, `x` and `y` in −1…1. `Err` says why not there.
    pub fn point_at(&mut self, x: f64, y: f64, aspect: f64) -> Result<(), &'static str> {
        let pose = self.pose().ok_or("Set a start point first.")?;
        let look = self.look();
        let tan = look.tan();
        let sampler = Sampler::new(&self.volume);
        let depth = |dx: f64, dy: f64| {
            let dir = pose.ray(x + dx, y + dy, tan, aspect);
            match picture::trace(&sampler, look.wall as f32, pose.eye, dir, FAR) {
                Hit::Wall { t, .. } => Some(t),
                _ => None,
            }
        };
        let e = 0.03;
        let around =
            [(0.0, 0.0), (e, 0.0), (-e, 0.0), (0.0, e), (0.0, -e)].map(|d| depth(d.0, d.1));
        let Some(mid) = around[0] else {
            return Err("No wall is visible there: set a target in a source slice.");
        };
        let near = around.iter().flatten().copied().fold(f64::MAX, f64::min);
        let far = around.iter().flatten().copied().fold(0.0, f64::max);
        if around.iter().any(Option::is_none) || far - near > (0.35 * near).max(4.0) {
            return Err("There are two separate depths there: set a target in a source slice.");
        }
        if mid < 6.0 {
            return Err("That is right in front of the wall: there is nowhere to go.");
        }
        let to = pose.eye + pose.ray(x, y, tan, aspect) * (0.8 * mid).min(60.0);
        self.ask(to, Purpose::Go);
        Ok(())
    }

    /// The second click of a double click: the first one was no wish to go anywhere.
    pub fn take_back_go(&mut self) {
        if self.going {
            self.worker.drop_seed();
            self.going = false;
            self.seeking = 0;
            self.touch();
        } else if self.went == Some(self.stamp) {
            self.undo();
        }
        self.went = None;
    }

    pub fn ask(&mut self, p: Vec3, purpose: Purpose) {
        self.going = purpose == Purpose::Go;
        self.seeking += 1;
        self.worker.seed(p, self.sense, purpose);
        self.touch();
    }

    /// A word about the lumen where the camera is.
    pub fn remark(&self) -> Option<&'static str> {
        let path = self.path.as_ref()?;
        let r = path.radius(self.s);
        let before = path.radius((self.s - 8.0).max(0.0));
        if r < 1.5 {
            Some(
                "Narrow lumen: the wall may look thicker than it is because of the partial \
                  volume effect.",
            )
        } else if r > 1.8 * before && r - before > 3.0 {
            Some(
                "The lumen widens abruptly here: this may be a branch point or an opening in the \
                  wall.",
            )
        } else {
            None
        }
    }

    // --- the source pictures ---

    fn on_grid(&self, p: Vec3, n: Vec3) -> Vec3 {
        let s = self.sampler();
        let step = s.extent(n).max(0.1);
        let d = (p - s.world([0.0; 3])).dot(n);
        p + n * ((d / step).round() * step - d)
    }

    pub fn slice_step(&self, v: V) -> f64 {
        let Some((u, d)) = v.basis() else { return 1.0 };
        self.sampler().extent(u.cross(d)).max(0.1)
    }

    pub fn plane(&self, v: V, r: Rect) -> Option<Plane> {
        let (u, d) = v.basis()?;
        let n = u.cross(d);
        let mid = self.mid[v.slot()];
        Some(Plane {
            centre: mid + n * (self.focus - mid).dot(n),
            u,
            v: d,
            mm: self.field / r.width().min(r.height()).max(1.0),
        })
    }

    /// With the camera: the planes go through it, and a picture is moved when the camera comes
    /// near its edge. Between two slices nothing is computed anew.
    pub fn track(&mut self, views: &[(V, Rect)]) {
        if !self.follow {
            return;
        }
        let Some(eye) = self.base_pose().map(|p| p.eye) else {
            return;
        };
        let mut focus = eye;
        for v in V::SOURCE {
            if let Some((u, d)) = v.basis() {
                focus = self.on_grid(focus, u.cross(d));
            }
        }
        self.focus = focus;
        for &(v, r) in views {
            let Some(plane) = self.plane(v, r) else {
                continue;
            };
            let (x, y) = plane.screen(r, eye);
            let c = r.center();
            if (x - c.0).abs() > 0.3 * r.width() || (y - c.1).abs() > 0.3 * r.height() {
                // Around the camera, but not half outside the data when the camera is near its
                // edge.
                let mut mid = eye;
                for (axis, room) in [(plane.u, r.width()), (plane.v, r.height())] {
                    let half = plane.mm * room / 2.0;
                    let (lo, hi) = self.span(axis);
                    let at = mid.dot(axis);
                    let to = if hi - lo > 2.0 * half {
                        at.clamp(lo + half, hi - half)
                    } else {
                        (lo + hi) / 2.0
                    };
                    mid += axis * (to - at);
                }
                self.mid[v.slot()] = mid;
            }
        }
    }

    /// From where to where the data reaches along a direction of the patient, mm.
    fn span(&self, axis: Vec3) -> (f64, f64) {
        let s = self.sampler();
        let top = s.size().map(|n| (n - 1) as f64);
        let mut span = (f64::MAX, f64::MIN);
        for k in 0..8 {
            let corner: [f64; 3] =
                std::array::from_fn(|a| if k >> a & 1 == 1 { top[a] } else { 0.0 });
            let at = s.world(corner).dot(axis);
            span = (span.0.min(at), span.1.max(at));
        }
        span
    }

    /// Slices of a source plane: positive steps go to the next one.
    pub fn scroll(&mut self, v: V, steps: i64) {
        let Some((u, d)) = v.basis() else { return };
        let n = u.cross(d);
        self.follow = false;
        self.focus = self.on_grid(self.focus + n * (self.slice_step(v) * steps as f64), n);
        self.touch();
    }

    pub fn pan(&mut self, v: V, by: Vec3) {
        self.follow = false;
        self.mid[v.slot()] += by;
        self.touch();
    }

    /// The three planes through `p`, each picture around it.
    pub fn show(&mut self, p: Vec3) {
        self.follow = false;
        self.focus = p;
        for v in V::SOURCE {
            if let Some((u, d)) = v.basis() {
                self.focus = self.on_grid(self.focus, u.cross(d));
            }
        }
        self.mid = [p; 3];
        self.touch();
    }

    pub fn set_follow(&mut self, on: bool) {
        self.follow = on;
        if on && let Some(eye) = self.base_pose().map(|p| p.eye) {
            self.mid = [eye; 3];
        }
        self.touch();
    }

    pub fn zoom(&mut self, factor: f64) {
        self.field = (self.field / factor).clamp(FIELD.0, FIELD.2);
        self.touch();
    }
}

pub fn refusal(r: Refusal) -> &'static str {
    match r {
        Refusal::Outside => "That is outside the image.",
        Refusal::NotAir => "There is no air there: click inside the airway.",
        Refusal::Open => {
            "That is not enclosed by a wall (outside the body, or a large cavity): click inside \
             the airway."
        }
    }
}
