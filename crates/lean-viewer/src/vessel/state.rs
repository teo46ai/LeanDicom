//! The work of the window without its surface: the path, the place on it, what is shown of it and
//! what a pointer does. It knows nothing of the graphics device.

use std::collections::HashMap;
use std::sync::Arc;

use lean_geometry::Vec3;
use lean_mpr::plane::Geo;
use lean_mpr::view::Rect;
use lean_volume::Volume;
use lean_volume::vessel::curve::STATION;
use lean_volume::vessel::measure::{self, Measures, Point};
use lean_volume::vessel::sampler::Slab;
use lean_volume::vessel::search::{self, Leg, Refusal};
use lean_volume::vessel::{Frame, Sampler};

use super::compare::Ratio;
use super::doc::{Edit, Guide, History, Key, Path, Why, judge};
use super::views::{Along, Overview, Places, Plan, Plane, Recipe, V};
use super::work::{News, Order, Part, Problem, Stage, Track, Worker, by_hand};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Way,
    Section,
    Measure,
}

/// What the next click does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    /// Points A and B while they are missing, then moving points and looking.
    #[default]
    Look,
    AddGuide,
    Freehand,
    Ellipse,
    Diameter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Suggested,
    Edited,
    Approved,
    /// A guess between two measured neighbors.
    Estimated,
    None,
}

impl Standing {
    pub fn name(self) -> &'static str {
        match self {
            Self::Suggested => "Suggested",
            Self::Edited => "Manually corrected",
            Self::Approved => "Confirmed",
            Self::Estimated => "Estimated",
            Self::None => "Not measurable",
        }
    }
}

/// A section as it is on screen: outline, numbers and what they rest on.
#[derive(Clone, Debug)]
pub struct Lumen {
    pub contour: Option<Arc<Vec<Point>>>,
    pub result: Result<Measures, Why>,
    pub standing: Standing,
    pub by_hand: bool,
    pub coarse: bool,
    pub dense: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Value {
    #[default]
    Equivalent,
    Area,
    MinFeret,
}

impl Value {
    pub fn name(self) -> &'static str {
        match self {
            Self::Equivalent => "Equivalent diameter (mm)",
            Self::Area => "Area (mm²)",
            Self::MinFeret => "Min. Feret (mm)",
        }
    }
    pub fn of(self, m: &Measures) -> f64 {
        match self {
            Self::Equivalent => m.equivalent,
            Self::Area => m.area,
            Self::MinFeret => m.feret_min,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub zoom: f64,
    pub pan: [f64; 2],
}

impl Default for Look {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: [0.0; 2],
        }
    }
}

/// One of the two sections of a comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seat {
    Reference,
    Seen,
}

/// The narrowest measured place of a stretch: somewhere to look, not a finding.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    key: Key,
    pub station: usize,
    pub value: f64,
    pub kind: Value,
    pub range: [usize; 2],
    /// The user chose the stretch; otherwise it is the whole path.
    pub chosen: bool,
    /// Sections of the stretch without a number that can be trusted: not looked at.
    pub missing: usize,
    pub flags: Vec<&'static str>,
}

/// How far a measured neighbor may lie for a guess in between, mm to each side.
pub const NEIGHBOUR_MM: f64 = 6.0;

/// A finished path, kept while undo can ask for it again.
const TRACKS: usize = 16;

pub struct State {
    pub volume: Arc<Volume>,
    /// Verified Hounsfield values: paths and contours may be suggested.
    pub auto: bool,
    pub history: History,
    pub worker: Worker,
    legs: HashMap<(u64, u64), Arc<Leg>>,
    tracks: Vec<Arc<Track>>,
    problems: Vec<(Key, Problem)>,
    /// The path being worked on and what is being done.
    asked: Option<Key>,
    pub stage: Option<Stage>,
    next_id: u64,
    pub overview: Option<Overview>,

    pub page: Page,
    pub tool: Tool,
    pub plan: Plan,
    /// The place the three source planes share.
    pub cursor: Vec3,
    pub station: usize,
    pub step: f64,
    pub looks: [Look; 3],
    /// Width of the source picture that follows the section, mm.
    pub near: f64,
    pub section: Look,
    /// Width of the section at zoom 1, mm. Set once for a path, never by moving along it.
    pub field: f64,
    pub along: Along,
    pub angle: f64,
    pub slab: Slab,
    pub contour: bool,
    pub snap: bool,
    pub freehand_path: bool,
    pub value: Value,
    pub window: (f64, f64),
    pub first_window: (f64, f64),
    pub invert: bool,
    pub selected: Option<usize>,
    pub note: String,
    /// The view last used; what a saved picture shows.
    pub active: V,
    /// Counts what changes the picture.
    pub version: u64,
    pub path_ms: f64,
    pub sections_ms: f64,
    /// What the wheel is multiplied by while Shift is held.
    pub fast: u32,
    /// The comparison follows the section on screen although one is fixed.
    pub live: bool,
    /// The graph shows the change against the reference in percent.
    pub percent: bool,
    /// Shift has been used to move fast: the hint about it has done its work.
    pub hinted: bool,
    found: Option<Candidate>,
}

/// What survives closing the window, for the same series.
pub struct Kept {
    history: History,
    legs: HashMap<(u64, u64), Arc<Leg>>,
    tracks: Vec<Arc<Track>>,
    next_id: u64,
    page: Page,
    station: usize,
}

impl State {
    pub fn new(
        volume: Arc<Volume>,
        auto: bool,
        worker: Worker,
        window: (f64, f64),
        invert: bool,
        start: Option<Vec3>,
    ) -> Self {
        let geo = Geo(volume.geometry());
        let mut cursor = geo.center();
        // The slice that was on screen: only its depth counts, its origin is a corner.
        if let (Some(p), Some(at)) = (start, geo.index(cursor))
            && let Some(slice) = geo.index(p)
        {
            cursor = geo.world(at.i, at.j, slice.k.round());
        }
        let mut s = Self {
            auto,
            history: History::default(),
            worker,
            legs: HashMap::new(),
            tracks: Vec::new(),
            problems: Vec::new(),
            asked: None,
            stage: None,
            next_id: 1,
            overview: None,
            page: Page::default(),
            tool: Tool::default(),
            plan: Plan::default(),
            cursor,
            station: 0,
            step: 1.0,
            looks: [Look::default(); 3],
            near: 110.0,
            section: Look::default(),
            field: 40.0,
            along: Along::default(),
            angle: 0.0,
            slab: Slab::Thin,
            contour: true,
            snap: true,
            freehand_path: !auto,
            value: Value::default(),
            window,
            first_window: window,
            invert,
            selected: None,
            note: String::new(),
            active: V::Axial,
            version: 0,
            path_ms: 0.0,
            sections_ms: 0.0,
            fast: 5,
            live: false,
            percent: false,
            hinted: false,
            found: None,
            volume,
        };
        for v in V::SOURCE {
            s.cursor = s.on_grid(s.cursor, v);
        }
        s
    }

    pub fn keep(&mut self) -> Option<Kept> {
        let work = self.history.now.paths.iter().any(|p| !p.guides.is_empty());
        work.then(|| Kept {
            history: std::mem::take(&mut self.history),
            legs: std::mem::take(&mut self.legs),
            tracks: std::mem::take(&mut self.tracks),
            next_id: self.next_id,
            page: self.page,
            station: self.station,
        })
    }

    pub fn restore(&mut self, k: Kept) {
        self.history = k.history;
        self.legs = k.legs;
        self.tracks = k.tracks;
        self.next_id = k.next_id;
        self.note = "The previous paths were restored.".into();
        self.sync();
        if self.track().is_some() {
            self.go_page(k.page);
            self.go(k.station);
        }
    }

    pub fn sampler(&self) -> Sampler<'_> {
        Sampler::new(&self.volume)
    }

    pub fn touch(&mut self) {
        self.version += 1;
    }

    // --- paths ---

    pub fn path(&self) -> &Path {
        self.history.now.path()
    }

    pub fn track(&self) -> Option<&Arc<Track>> {
        let key = self.path().key();
        self.tracks.iter().rev().find(|t| t.key == key)
    }

    pub fn problem(&self) -> Option<&Problem> {
        let key = self.path().key();
        self.problems
            .iter()
            .rev()
            .find(|p| p.0 == key)
            .map(|p| &p.1)
    }

    /// Nothing about the present path is still being computed.
    pub fn idle(&self) -> bool {
        self.stage.is_none() && self.overview.is_some()
    }

    /// Orders what the present path still lacks. Everything ordered before is called off.
    pub fn sync(&mut self) {
        self.touch();
        self.selected = self.selected.filter(|i| *i < self.path().guides.len());
        let path = self.path();
        let key = path.key();
        if path.complete() && self.track().is_none() && self.problem().is_none() {
            if self.asked.as_ref() == Some(&key) {
                return;
            }
            let points: Vec<Vec3> = path.guides.iter().map(|g| g.p).collect();
            let hand = by_hand(&points, &path.manual);
            let parts = hand
                .into_iter()
                .enumerate()
                .map(|(i, line)| {
                    let (a, b) = (&path.guides[i], &path.guides[i + 1]);
                    match (line, &a.probe, &b.probe) {
                        (Some(l), ..) => Part::Hand(l),
                        (None, Some(x), Some(y)) => match self.legs.get(&(a.id, b.id)) {
                            Some(l) => Part::Known(l.clone()),
                            None => Part::Find(x.clone(), y.clone()),
                        },
                        _ => Part::Hand(vec![a.p, b.p]),
                    }
                })
                .collect();
            let level = path
                .guides
                .iter()
                .find_map(|g| g.probe.as_ref())
                .map(|p| p.level)
                .filter(|_| self.auto);
            let pinned = path.guides.iter().map(|g| g.pinned).collect();
            self.stage = Some(Stage::Centre);
            self.asked = Some(key.clone());
            self.worker.follow(Order {
                key,
                parts,
                pinned,
                level,
            });
            return;
        }
        self.asked = None;
        self.stage = None;
        match self.track().cloned() {
            Some(t) if self.path().approved && t.progress() < 1.0 => {
                self.stage = Some(Stage::Sections);
                self.worker.measure(t);
            }
            _ => {
                self.worker.cancel();
            }
        }
        self.station = self.station.min(self.last_station());
    }

    /// The user ends a search that takes too long. The points stay.
    pub fn call_off(&mut self) {
        if self.asked.is_some() {
            self.worker.cancel();
            self.stage = None;
            self.asked = None;
            self.note = "The search was stopped. Move a point or choose “Search Again”.".into();
            self.touch();
        }
    }

    pub fn again(&mut self) {
        let key = self.path().key();
        self.problems.retain(|p| p.0 != key);
        self.sync();
    }

    /// Takes the worker's results. Returns whether anything changed.
    pub fn news(&mut self) -> bool {
        let mut any = false;
        while let Some(n) = self.worker.next() {
            any = true;
            match n {
                News::Stage(s) => self.stage = Some(s),
                News::Leg(key, i, leg) => {
                    if let (Some(a), Some(b)) = (key.0.get(i), key.0.get(i + 1)) {
                        self.legs.insert((a.0, b.0), leg);
                    }
                }
                News::Measured(ms) => {
                    self.sections_ms = ms;
                    self.stage = None;
                }
                News::Done(key, done, ms) => {
                    self.path_ms = ms;
                    self.stage = None;
                    self.asked = None;
                    match done {
                        Ok(t) => self.arrived(t),
                        Err(e) => {
                            self.problems.push((key, e));
                            if self.problems.len() > TRACKS {
                                self.problems.remove(0);
                            }
                        }
                    }
                }
            }
        }
        if any {
            self.touch();
        }
        any
    }

    fn arrived(&mut self, t: Arc<Track>) {
        let r = {
            let mut r = t.line.radius.clone();
            r.sort_by(f64::total_cmp);
            r.get(r.len() / 2).copied().unwrap_or(3.0)
        };
        self.field = (r * 9.0).clamp(24.0, 70.0);
        self.along = Along::default();
        // The place looked at stays the nearest one on the new way.
        self.station = t.line.curve.station_of(t.line.curve.nearest(self.cursor).0);
        self.tracks.push(t);
        if self.tracks.len() > TRACKS {
            self.tracks.remove(0);
        }
        // Approved before it was computed: a reversed path.
        if self.path().approved {
            self.sync();
        }
        if self.page != Page::Way {
            self.go(self.station);
        }
    }

    /// A change of the document. Lost contours and marks are named; undo brings them back.
    pub fn edit(&mut self, change: impl FnOnce(&mut super::doc::Doc)) {
        let before = self.path().attached();
        let key = self.path().key();
        let active = self.history.now.active;
        self.history.edit(change);
        self.note.clear();
        for p in &mut self.history.now.paths {
            for i in 0..p.manual.len() {
                if p.guides[i].probe.is_none() || p.guides[i + 1].probe.is_none() {
                    p.manual[i] = true;
                }
            }
        }
        if active == self.history.now.active && before > 0 && self.path().key() != key {
            self.note = format!(
                "The path changed: {before} contours and markers of the old cross-sections were \
                 removed. “Undo” brings them back."
            );
        }
        self.sync();
    }

    pub fn undo(&mut self) {
        if self.history.undo() {
            self.note.clear();
            self.sync();
        }
    }
    pub fn redo(&mut self) {
        if self.history.redo() {
            self.note.clear();
            self.sync();
        }
    }

    /// A point of the path at `p`, or the reason why there is none.
    pub fn guide(&mut self, p: Vec3) -> Result<Guide, String> {
        let s = self.sampler();
        if !s.at(p).is_finite() {
            return Err("There is no image data here.".into());
        }
        let mut g = Guide {
            id: self.next_id,
            p,
            probe: None,
            pinned: !self.snap || self.freehand_path,
        };
        if self.auto {
            match search::probe(&s, p, self.snap) {
                Ok(probe) => {
                    if !g.pinned {
                        g.p = probe.p;
                    }
                    g.probe = Some(Box::new(probe));
                }
                Err(_) if self.freehand_path => {}
                Err(Refusal::Outside) => return Err("There is no image data here.".into()),
                Err(Refusal::Contrast) => {
                    return Err(
                        "There is no bright vessel here that stands out from its surroundings. \
                         Click inside the lumen or turn on “Draw by Hand”."
                            .into(),
                    );
                }
            }
        }
        self.next_id += 1;
        Ok(g)
    }

    /// A click for a point: A, then B, then one between them when asked for.
    pub fn place(&mut self, p: Vec3) -> bool {
        let g = match self.guide(p) {
            Ok(g) => g,
            Err(e) => {
                self.note = e;
                self.touch();
                return false;
            }
        };
        self.cursor = g.p;
        let (count, hand) = (self.path().guides.len(), self.freehand_path);
        // By hand the line grows at its end; otherwise a third point lies between A and B.
        if count < 2 {
            self.edit(|d| d.path_mut().push(g, hand));
            self.selected = Some(count);
        } else {
            let leg = self.leg_at(g.p);
            self.edit(|d| {
                d.path_mut().insert(leg, g);
                if hand {
                    d.path_mut().manual[leg] = true;
                    d.path_mut().manual[leg + 1] = true;
                }
            });
            self.selected = Some(leg + 1);
            self.tool = Tool::Look;
        }
        true
    }

    /// The stretch a new point belongs to: the one that failed when it lies there, else by the
    /// present line, else by the points.
    fn leg_at(&self, p: Vec3) -> usize {
        if let Some(leg) = self.problem().and_then(Problem::leg) {
            return leg;
        }
        match self.track() {
            Some(t) => {
                let s = t.line.curve.nearest(p).0;
                let after = t.line.guides.iter().skip(1).position(|g| s <= g.0);
                after.unwrap_or(self.path().manual.len().saturating_sub(1))
            }
            None => self.path().leg_for(p),
        }
    }

    pub fn move_guide(&mut self, i: usize, p: Vec3) {
        match self.guide(p) {
            Ok(g) => {
                self.cursor = g.p;
                self.edit(|d| d.path_mut().replace(i, g));
            }
            Err(e) => {
                self.note = e;
                self.touch();
            }
        }
    }

    /// Where a point is drawn: on the finished line when there is one.
    pub fn guide_place(&self, i: usize) -> Vec3 {
        match self.track().and_then(|t| t.line.guides.get(i)) {
            Some(g) => g.1,
            None => self.path().guides[i].p,
        }
    }

    pub fn approve(&mut self) {
        if self.track().is_some() {
            self.edit(|d| d.path_mut().approved = true);
            self.go_page(Page::Measure);
        }
    }

    // --- places along the vessel ---

    pub fn length(&self) -> f64 {
        self.track().map_or(0.0, |t| t.line.curve.length())
    }
    pub fn last_station(&self) -> usize {
        self.track().map_or(0, |t| t.stations() - 1)
    }
    pub fn s(&self) -> f64 {
        self.s_of(self.station)
    }
    pub fn s_of(&self, station: usize) -> f64 {
        self.track()
            .map_or(0.0, |t| t.line.curve.station_s(station))
    }
    pub fn frame(&self) -> Option<Frame> {
        self.track().map(|t| t.line.curve.at(self.s()))
    }

    /// Every view goes to this place.
    pub fn go(&mut self, station: usize) {
        self.station = station.min(self.last_station());
        self.worker
            .focus
            .store(self.station, std::sync::atomic::Ordering::Relaxed);
        if let Some(f) = self.frame() {
            self.cursor = f.p;
        }
        self.touch();
    }
    pub fn go_s(&mut self, s: f64) {
        if let Some(t) = self.track() {
            let n = t.line.curve.station_of(s);
            self.go(n);
        }
    }
    pub fn walk(&mut self, steps: i64) {
        let by = steps * (self.step / STATION).round() as i64;
        let to = (self.station as i64 + by).clamp(0, self.last_station() as i64);
        if to as usize != self.station {
            self.go(to as usize);
        }
    }

    /// The step of the wheel and the keys in mm, with Shift or without.
    pub fn step_mm(&self, fast: bool) -> f64 {
        let stations = (self.step / STATION).round().max(1.0);
        stations * STATION * if fast { f64::from(self.fast) } else { 1.0 }
    }

    /// Stretches that need a look, as first and last station: sections that gave no number and
    /// outlines that are guesses. What is still being computed is not one of them.
    pub fn problems(&self) -> Vec<[usize; 2]> {
        let Some(t) = self.track().filter(|_| self.path().approved) else {
            return Vec::new();
        };
        let mut out: Vec<[usize; 2]> = Vec::new();
        for i in 0..t.stations() {
            if matches!(self.sample(t, i), Ok(_) | Err(Why::Waiting)) {
                continue;
            }
            match out.last_mut() {
                Some(l) if l[1] + 1 == i => l[1] = i,
                _ => out.push([i, i]),
            }
        }
        out
    }

    /// To the next stretch that needs a look, or the one before.
    pub fn go_problem(&mut self, forward: bool) {
        let all = self.problems();
        let n = self.station;
        let to = if forward {
            all.iter().find(|p| p[0] > n)
        } else {
            all.iter().rev().find(|p| p[1] < n)
        };
        match to {
            Some(p) => self.go(p[0]),
            None if all.is_empty() => {
                self.note = "There is no cross-section with a problem.".into()
            }
            None => {
                self.note =
                    "There is no other cross-section with a problem in this direction.".into()
            }
        }
    }

    pub fn walk_mm(&mut self, mm: f64) {
        let by = (mm / STATION).round() as i64;
        self.go((self.station as i64 + by).max(0) as usize);
    }

    pub fn go_page(&mut self, page: Page) {
        if page != Page::Way && self.track().is_none() {
            self.note = "Select two points and complete the path first.".into();
            return;
        }
        self.page = page;
        self.tool = Tool::Look;
        self.plan.big = None;
        self.plan.inspect = page != Page::Way;
        self.active = if self.plan.inspect {
            V::Section
        } else {
            V::Axial
        };
        if self.plan.inspect {
            self.go(self.station);
        }
        self.touch();
    }

    /// The place on the path under a click. `Err`: two places far apart along the vessel lie
    /// equally close to it.
    pub fn nearest_on_screen(
        &self,
        to: impl Fn(Vec3) -> Option<(f64, f64)>,
        at: (f64, f64),
        reach: f64,
    ) -> Result<Option<usize>, ()> {
        let Some(t) = self.track() else {
            return Ok(None);
        };
        let c = &t.line.curve;
        let near: Vec<(usize, f64)> = (0..t.stations())
            .filter_map(|i| {
                let p = to(c.at(c.station_s(i)).p)?;
                let d = (p.0 - at.0).hypot(p.1 - at.1);
                (d <= reach).then_some((i, d))
            })
            .collect();
        let Some(best) = near.iter().min_by(|a, b| a.1.total_cmp(&b.1)) else {
            return Ok(None);
        };
        // The way back along the screen: neighbors of the best one leave the circle first.
        let mut low = best.0;
        let mut high = best.0;
        for n in &near {
            if n.0 == high + 1 {
                high = n.0;
            }
        }
        for n in near.iter().rev() {
            if n.0 + 1 == low {
                low = n.0;
            }
        }
        let rival = near
            .iter()
            .any(|n| (n.0 < low || n.0 > high) && n.1 < best.1 + 5.0);
        if rival { Err(()) } else { Ok(Some(best.0)) }
    }

    // --- sections ---

    /// Outline and numbers of a section, always those of the present path.
    pub fn lumen(&self, station: usize) -> Lumen {
        let none = |why| Lumen {
            contour: None,
            result: Err(why),
            standing: Standing::None,
            by_hand: false,
            coarse: false,
            dense: false,
        };
        let Some(t) = self.track() else {
            return none(Why::Waiting);
        };
        if !self.path().approved {
            return none(Why::NotApproved);
        }
        if let Some(e) = self.path().edits.get(&station).filter(|e| e.estimated) {
            return Lumen {
                contour: Some(e.contour.clone()),
                result: Err(Why::Estimated),
                standing: Standing::Estimated,
                by_hand: false,
                coarse: false,
                dense: false,
            };
        }
        if let Some(e) = self.path().edits.get(&station) {
            let f = t.line.curve.at(t.line.curve.station_s(station));
            let s = self.sampler();
            let result = judge(&e.contour, |p| s.at(f.point(p)).is_finite());
            let coarse = result.is_ok_and(|m| {
                m.feret_min < 4.0 * lean_volume::vessel::section::resolution(&s, &f)
            });
            return Lumen {
                contour: Some(e.contour.clone()),
                standing: match (&result, e.approved) {
                    (Err(_), _) => Standing::None,
                    (_, true) => Standing::Approved,
                    _ => Standing::Edited,
                },
                result,
                by_hand: e.by_hand,
                coarse,
                dense: false,
            };
        }
        match t.section(&self.volume, station) {
            Ok(f) => Lumen {
                contour: Some(Arc::new(f.contour.clone())),
                result: Ok(f.measures),
                standing: Standing::Suggested,
                by_hand: false,
                coarse: f.coarse,
                dense: f.dense,
            },
            Err(e) => none(*e),
        }
    }

    /// A number for the graph without computing anything: `Err(Waiting)` where it is not there yet.
    pub fn sample(&self, t: &Track, station: usize) -> Result<f64, Why> {
        if self.path().edits.contains_key(&station) {
            return self.lumen(station).result.map(|m| self.value.of(&m));
        }
        match t.ready(station) {
            Some(Ok(f)) => Ok(self.value.of(&f.measures)),
            Some(Err(e)) => Err(*e),
            None => Err(Why::Waiting),
        }
    }

    pub fn set_contour(&mut self, contour: Vec<Point>) {
        let n = self.station;
        self.edit(|d| {
            d.path_mut().edits.insert(
                n,
                Edit {
                    contour: Arc::new(contour),
                    by_hand: true,
                    approved: false,
                    estimated: false,
                },
            );
        });
    }

    /// The user takes the numbers of this section as they are.
    pub fn accept_contour(&mut self) {
        let l = self.lumen(self.station);
        let (Some(contour), Ok(_)) = (l.contour, &l.result) else {
            return;
        };
        let n = self.station;
        self.edit(|d| {
            d.path_mut().edits.insert(
                n,
                Edit {
                    contour,
                    by_hand: l.by_hand,
                    approved: true,
                    estimated: false,
                },
            );
        });
    }

    /// One step: the outline on screen is taken as it is and its section becomes one of the two
    /// of the comparison. Going to a place alone approves nothing.
    pub fn fix(&mut self, seat: Seat) {
        let n = self.station;
        let l = self.lumen(n);
        let (Some(contour), Ok(_)) = (l.contour.clone(), &l.result) else {
            self.note = if l.standing == Standing::Estimated {
                "An estimated boundary cannot be confirmed: correct it by hand, then confirm."
            } else {
                "This cross-section has no valid contour: draw one or go to another cross-section."
            }
            .into();
            return;
        };
        if seat == Seat::Seen {
            match self.path().reference {
                None => return self.note = "Select the reference cross-section first.".into(),
                Some(r) if r == n => {
                    return self.note = "The reference and the target cannot be the same \
                                        cross-section."
                        .into();
                }
                _ => {}
            }
        }
        self.edit(|d| {
            let p = d.path_mut();
            p.edits.insert(
                n,
                Edit {
                    contour,
                    by_hand: l.by_hand,
                    approved: true,
                    estimated: false,
                },
            );
            match seat {
                Seat::Reference => {
                    p.reference = Some(n);
                    if p.seen == Some(n) {
                        p.seen = None;
                    }
                }
                Seat::Seen => p.seen = Some(n),
            }
        });
        self.live = false;
        self.plan.neighbours = true;
    }

    /// A guess for a section that gave no outline, from measured neighbors and the picture.
    pub fn suggest(&mut self) {
        let n = self.station;
        let Some(t) = self.track().cloned().filter(|_| self.path().approved) else {
            return;
        };
        if self.path().edits.contains_key(&n) {
            self.note = "This cross-section already has a contour.".into();
            return;
        }
        use lean_volume::vessel::section::{self, Issue};
        match self.lumen(n).result {
            Ok(_) => {
                return self.note =
                    "This cross-section can be measured; no estimate is needed.".into();
            }
            Err(Why::Found(Issue::Open | Issue::OffCentre)) => {}
            Err(e) => return self.note = format!("No boundary is suggested. {}", e.text()),
        }
        // Measured from the picture or approved by the user; a guess does not carry a guess.
        let sound = |k: usize| {
            let l = self.lumen(k);
            l.contour.filter(|_| l.result.is_ok())
        };
        let reach = (NEIGHBOUR_MM / STATION) as usize;
        let before = (1..=reach)
            .filter_map(|k| n.checked_sub(k))
            .find_map(|k| sound(k).map(|c| (k, c)));
        let after = (1..=reach)
            .map(|k| n + k)
            .filter(|k| *k < t.stations())
            .find_map(|k| sound(k).map(|c| (k, c)));
        let (Some(a), Some(b)) = (before, after) else {
            self.note = format!(
                "No boundary is suggested: there is no measured cross-section within \
                 {NEIGHBOUR_MM:.0} mm on both sides. Draw the contour by hand."
            );
            return;
        };
        let f = t.line.curve.at(t.line.curve.station_s(n));
        let at = (n - a.0) as f64 / (b.0 - a.0) as f64;
        let guess = t
            .level()
            .and_then(|level| section::suggest(&self.sampler(), &f, &a.1, &b.1, at, level));
        match guess {
            Some(g) if g.carried >= section::RAYS / 3 => {
                let carried = g.carried;
                self.edit(|d| {
                    d.path_mut().edits.insert(
                        n,
                        Edit {
                            contour: Arc::new(g.contour),
                            by_hand: false,
                            approved: false,
                            estimated: true,
                        },
                    );
                });
                self.note = format!(
                    "Estimated boundary: an image edge was found in {carried}/{} directions, the \
                     rest comes from the neighboring cross-sections. It is not a measurement.",
                    section::RAYS
                );
            }
            Some(_) => {
                self.note = "No boundary is suggested: the image carries no edge on this \
                             cross-section."
                    .into();
            }
            None => {
                self.note = "No boundary is suggested: there is no contrast or the lumen \
                                 cannot be followed."
                    .into()
            }
        }
    }

    /// The narrowest measured section of the marked stretch, or of the whole path, by the size
    /// the graph shows. Sections without a trusted number are counted, never guessed.
    pub fn narrowest(&mut self) {
        let Some(t) = self.track().cloned().filter(|_| self.path().approved) else {
            return;
        };
        let (range, chosen) = match self.path().marks {
            [Some(a), Some(b)] if a != b => ([a.min(b), a.max(b)], true),
            _ => ([0, t.stations() - 1], false),
        };
        let (mut best, mut missing, mut waiting) = (None::<(usize, f64)>, 0, 0);
        for i in range[0]..=range[1].min(t.stations() - 1) {
            match self.sample(&t, i) {
                Ok(v) if v.is_finite() && v > 0.0 => {
                    if best.is_none_or(|b| v < b.1) {
                        best = Some((i, v));
                    }
                }
                Err(Why::Waiting) => waiting += 1,
                _ => missing += 1,
            }
        }
        if waiting > 0 {
            self.note = format!(
                "{waiting} cross-sections are still being computed; try again \
                                 when they are done."
            );
            return;
        }
        let Some((station, value)) = best else {
            self.note = "There is no measurable cross-section in this range.".into();
            return;
        };
        let l = self.lumen(station);
        let mut flags = Vec::new();
        if l.dense {
            flags.push("calcium or a dense neighbor");
        }
        if l.coarse {
            flags.push("narrower than four voxels");
        }
        if l.by_hand {
            flags.push("manually drawn contour");
        }
        let near = (2.0 / STATION) as usize;
        let around = station.saturating_sub(near)..=(station + near).min(t.stations() - 1);
        use lean_volume::vessel::section::Issue;
        let beside = |want: &dyn Fn(&Why) -> bool| {
            around
                .clone()
                .any(|i| self.sample(&t, i).is_err_and(|e| want(&e)))
        };
        if beside(&|e| matches!(e, Why::Found(Issue::Open | Issue::OffCentre))) {
            flags.push("a branch or an adjacent structure is near");
        }
        if beside(&|e| matches!(e, Why::Found(Issue::OffData) | Why::Missing)) {
            flags.push("the image edge is near");
        }
        if beside(&|e| matches!(e, Why::Found(Issue::Contrast | Issue::TooSmall))) {
            flags.push("low contrast nearby");
        }
        self.found = Some(Candidate {
            key: t.key.clone(),
            station,
            value,
            kind: self.value,
            range,
            chosen,
            missing,
            flags,
        });
        self.go(station);
    }

    /// The candidate while it still says what the sections say.
    pub fn candidate(&self) -> Option<&Candidate> {
        let t = self.track()?;
        self.found.as_ref().filter(|c| {
            c.key == t.key && c.kind == self.value && self.sample(t, c.station) == Ok(c.value)
        })
    }

    /// The numbers of a section that the user has taken as they are.
    pub fn trusted(&self, station: usize) -> Result<Measures, &'static str> {
        let l = self.lumen(station);
        match (&l.result, l.standing) {
            (Ok(m), Standing::Approved) => Ok(*m),
            (Ok(_), _) => Err("The contour changed or is not confirmed."),
            (Err(Why::Estimated), _) => Err("An estimated boundary does not enter the percentage."),
            _ => Err("The cross-section has no valid measurement."),
        }
    }

    /// The comparison with the section on screen, before anything is fixed. `true`: its outline
    /// is not approved. Only outlines that carry numbers get one.
    pub fn preview(&self) -> Result<(Ratio, bool), &'static str> {
        let p = self.path();
        let r = p.reference.ok_or("No reference.")?;
        let a = self
            .trusted(r)
            .map_err(|_| "The reference is invalid: its contour changed. Select it again.")?;
        if r == self.station {
            return Err(
                "You are on the reference cross-section: go to the cross-section to examine.",
            );
        }
        let l = self.lumen(self.station);
        match (&l.result, l.standing) {
            (Ok(m), s) => super::compare::ratio(&a, m, p.criterion)
                .map(|x| (x, s != Standing::Approved))
                .ok_or("One of the measurements is zero or undefined."),
            (Err(Why::Estimated), _) => Err("Estimated boundary: no preview is given."),
            (Err(_), _) => Err("This cross-section cannot be measured: no preview."),
        }
    }

    /// The two sections shown beside each other while comparing: the reference, and the fixed
    /// seen one or the one on screen.
    pub fn pair(&self) -> Option<[usize; 2]> {
        let p = self.path();
        let r = p
            .reference
            .filter(|_| self.page == Page::Measure && p.approved)?;
        Some([
            r,
            match p.seen {
                Some(i) if !self.live => i,
                _ => self.station,
            },
        ])
    }

    /// The station a view of a section shows.
    pub fn station_in(&self, v: V) -> Option<usize> {
        match (v, self.pair()) {
            (V::Section, _) => Some(self.station),
            (V::Before, Some([r, _])) => Some(r),
            (V::After, Some([_, i])) => Some(i),
            _ => None,
        }
    }

    pub fn back_to_suggestion(&mut self) {
        let n = self.station;
        if self.path().edits.contains_key(&n) {
            self.edit(|d| {
                d.path_mut().edits.remove(&n);
            });
        }
    }

    /// The fixed comparison between the reference and the seen section, or what is missing for
    /// it. Both outlines are approved ones of this path; a changed outline ends it at once.
    pub fn comparison(&self) -> Result<Ratio, &'static str> {
        let p = self.path();
        if !p.approved {
            return Err("Confirm the path first.");
        }
        let r = p.reference.ok_or(
            "Select a reference: use “Confirm Contour and Set as Reference” on a healthy \
                    cross-section.",
        )?;
        let i = p
            .seen
            .ok_or("Go to the cross-section to examine, then use “Confirm Contour and Compare”.")?;
        if r == i {
            return Err("The reference and the target are the same cross-section.");
        }
        let a = self.trusted(r).map_err(|_| {
            "The reference is invalid: its contour changed or is not confirmed. \
                          Select it again."
        })?;
        let b = self.trusted(i).map_err(|_| {
            "The target is invalid: its contour changed or is not confirmed. Confirm \
                          it again."
        })?;
        super::compare::ratio(&a, &b, p.criterion).ok_or(
            "One of the measurements is zero or \
                                                          undefined.",
        )
    }

    pub fn mark(&mut self, station: usize) {
        self.edit(|d| {
            let m = &mut d.path_mut().marks;
            match (m[0], m[1]) {
                (None, _) => m[0] = Some(station),
                (_, None) => m[1] = Some(station),
                _ => *m = [Some(station), None],
            }
        });
    }

    pub fn marked_length(&self) -> Option<f64> {
        let [a, b] = self.path().marks;
        Some((self.s_of(a?) - self.s_of(b?)).abs())
    }

    // --- pictures ---

    /// Middle of the volume seen in this direction and the size of its box there.
    fn whole(&self, v: V) -> (Vec3, f64, f64) {
        let geo = Geo(self.volume.geometry());
        let c = geo.center();
        let (u, d) = v.basis().unwrap_or((Vec3::X, Vec3::Y));
        let (mut w, mut h) = (0.0f64, 0.0f64);
        for q in geo.corners() {
            w = w.max(2.0 * (q - c).dot(u).abs());
            h = h.max(2.0 * (q - c).dot(d).abs());
        }
        (c, w.max(1.0), h.max(1.0))
    }

    fn look_of(v: V) -> usize {
        match v {
            V::Sagittal => 1,
            V::Coronal => 2,
            _ => 0,
        }
    }

    pub fn plane(&self, v: V, r: Rect) -> Option<Plane> {
        if let Some((u, d)) = v.basis() {
            if self.plan.inspect {
                return Some(Plane {
                    centre: self.frame()?.p,
                    u,
                    v: d,
                    mm: self.near / r.width().min(r.height()).max(1.0),
                });
            }
            let (c, w, h) = self.whole(v);
            let look = self.looks[Self::look_of(v)];
            let mm = (w / (r.width() - 24.0).max(20.0)).max(h / (r.height() - 24.0).max(20.0))
                / look.zoom;
            let n = u.cross(d);
            return Some(Plane {
                centre: c + u * look.pan[0] + d * look.pan[1] + n * (self.cursor - c).dot(n),
                u,
                v: d,
                mm,
            });
        }
        let off = match v {
            V::Section => 0.0,
            V::Before => -5.0,
            V::After => 5.0,
            _ => return None,
        };
        let t = self.track()?;
        let s = match self.station_in(v) {
            Some(n) => self.s_of(n),
            None => self.s() + off,
        };
        if s < -1e-9 || s > t.line.curve.length() + 1e-9 {
            return None;
        }
        let f = t.line.curve.at(s);
        let (zoom, pan) = if v == V::Section {
            (self.section.zoom, self.section.pan)
        } else {
            (1.4, [0.0; 2])
        };
        Some(Plane {
            centre: f.point(pan),
            u: f.u,
            v: f.v,
            mm: self.field / zoom / r.width().min(r.height()).max(1.0),
        })
    }

    pub fn recipe(&self, v: V, r: Rect, k: f64) -> Option<Recipe> {
        if v.is_cpr() {
            let t = self.track()?;
            let length = t.line.curve.length();
            let mm = self.along.mm(r, length);
            return Some(Recipe::Straight {
                key: t.key.clone(),
                angle: self.angle_of(v).to_radians(),
                from: self.along.s(r, length, r.x0 + 0.5 / k),
                mm: mm / k,
                size: super::views::pixels(r, k),
                slab: self.slab,
            });
        }
        self.plane(v, r).map(|p| Recipe::flat(&p, r, k))
    }

    pub fn angle_of(&self, v: V) -> f64 {
        self.angle + if v == V::CprB { 90.0 } else { 0.0 }
    }

    /// Onto the slices of the volume when the plane runs along them: those are shown as they are.
    pub fn on_grid(&self, p: Vec3, v: V) -> Vec3 {
        let geo = Geo(self.volume.geometry());
        let p = geo.clamp(p);
        let Some((u, d)) = v.basis() else { return p };
        let n = u.cross(d);
        let s = self.sampler();
        let steps = s.steps();
        let mut at = s.index(p);
        for (i, e) in steps.iter().enumerate() {
            if (e.dot(n).abs() / e.length()) > 0.9999 {
                at[i] = at[i].round();
                return s.world(at);
            }
        }
        p
    }

    pub fn slice_step(&self, v: V) -> f64 {
        let Some((u, d)) = v.basis() else { return 1.0 };
        self.sampler().extent(u.cross(d)).max(0.1)
    }

    /// Slices of a source plane: positive steps go to the next one.
    pub fn scroll(&mut self, v: V, steps: i64) {
        let Some((u, d)) = v.basis() else { return };
        let to = self.cursor + u.cross(d) * (self.slice_step(v) * steps as f64);
        self.cursor = self.on_grid(to, v);
        self.touch();
    }

    pub fn zoom(&mut self, v: V, r: Rect, at: (f64, f64), factor: f64) {
        if v.is_cpr() {
            let length = self.length();
            self.along.zoom_at(r, length, at.0, factor);
        } else if v == V::Section {
            let Some(before) = self.plane(v, r) else {
                return;
            };
            let z = (self.section.zoom * factor).clamp(0.4, 12.0);
            // The same place of the section stays under the pointer.
            let mm = before.mm * self.section.zoom / z;
            let c = r.center();
            self.section.pan[0] += (at.0 - c.0) * (before.mm - mm);
            self.section.pan[1] += (at.1 - c.1) * (before.mm - mm);
            self.section.zoom = z;
        } else if v.is_source() && self.plan.inspect {
            self.near = (self.near / factor).clamp(15.0, 900.0);
        } else if v.is_source() {
            let Some(before) = self.plane(v, r) else {
                return;
            };
            let look = &mut self.looks[Self::look_of(v)];
            let z = (look.zoom * factor).clamp(0.5, 24.0);
            let mm = before.mm * look.zoom / z;
            let c = r.center();
            look.pan[0] += (at.0 - c.0) * (before.mm - mm);
            look.pan[1] += (at.1 - c.1) * (before.mm - mm);
            look.zoom = z;
        }
        self.touch();
    }

    pub fn pan(&mut self, v: V, r: Rect, by: (f64, f64)) {
        if v.is_cpr() {
            let length = self.length();
            self.along.pan(r, length, by.0);
        } else if let Some(p) = self.plane(v, r) {
            let look = if v == V::Section {
                &mut self.section
            } else if v.is_source() && !self.plan.inspect {
                &mut self.looks[Self::look_of(v)]
            } else {
                return;
            };
            look.pan[0] -= by.0 * p.mm;
            look.pan[1] -= by.1 * p.mm;
        }
        self.touch();
    }

    pub fn fit(&mut self) {
        self.looks = [Look::default(); 3];
        self.section = Look::default();
        self.near = 110.0;
        self.along = Along::default();
        self.touch();
    }
}

/// Steps of a wheel. Turning back starts anew: what was left of the other direction is dropped.
#[derive(Default)]
pub struct Notches(f64);

impl Notches {
    pub fn add(&mut self, units: f64) -> i64 {
        if self.0 * units < 0.0 {
            self.0 = 0.0;
        }
        self.0 += units;
        let n = (self.0 / 120.0).trunc();
        self.0 -= n * 120.0;
        n as i64
    }
}

/// What a pressed button is doing.
pub enum Drag {
    Pan(V, Rect),
    Window(crate::input::WindowDrag),
    /// Moving a point; where it is now.
    Guide {
        index: usize,
        view: V,
        rect: Rect,
        to: Vec3,
        moved: bool,
    },
    Along(Rect),
    /// Shift and the left button: scanning along the vessel, across the view or down it. The
    /// gesture is this one from the press to the release, whatever Shift does in between.
    Scan {
        scan: super::nav::Scan,
        upright: bool,
    },
    /// Shift and the left button where there is nothing to scan: the press is taken and does
    /// nothing, so that it sets no point.
    Idle,
    /// The right button on the graph: a stretch from one arc length to another.
    Range(Rect, f64, f64),
    /// Pulling the outline at one place: its shape at the start, the point and the pull.
    Contour {
        from: Vec<Point>,
        at: Point,
        now: Vec<Point>,
    },
    Line(Vec<Point>),
    Box(Point, Point),
    Ruler(Point, Point),
    Column,
    Row,
}

impl Drag {
    /// The outline while it is being drawn or pulled.
    pub fn outline(&self) -> Option<Vec<Point>> {
        match self {
            Self::Contour { now, .. } | Self::Line(now) => Some(now.clone()),
            Self::Box(a, b) => Some(oval(*a, *b)),
            _ => None,
        }
    }
}

pub fn oval(a: Point, b: Point) -> Vec<Point> {
    let c = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
    let half = |k: usize| ((a[k] - b[k]).abs() / 2.0).max(0.05);
    measure::ellipse(c, half(0), half(1), 0.0, 96)
}

/// The outline pulled from `at` by `by`: its neighbourhood follows, the far side stays.
pub fn pulled(from: &[Point], at: Point, by: Point) -> Vec<Point> {
    let size = measure::of(from).map_or(2.0, |m| m.equivalent);
    let reach = (0.28 * size).max(0.4);
    from.iter()
        .map(|p| {
            let d = (p[0] - at[0]).hypot(p[1] - at[1]) / reach;
            let w = (-0.5 * d * d).exp();
            [p[0] + by[0] * w, p[1] + by[1] * w]
        })
        .collect()
}

/// A drawn line as an outline: equal steps, closed.
pub fn closed(line: &[Point]) -> Option<Vec<Point>> {
    let mut p: Vec<Point> = Vec::with_capacity(line.len() + 1);
    for q in line {
        if p.last()
            .is_none_or(|l| (l[0] - q[0]).hypot(l[1] - q[1]) > 1e-3)
        {
            p.push(*q);
        }
    }
    if p.len() < 4 {
        return None;
    }
    p.push(p[0]);
    let d = |i: usize| (p[i + 1][0] - p[i][0]).hypot(p[i + 1][1] - p[i][1]);
    let total: f64 = (0..p.len() - 1).map(d).sum();
    if total < 1.0 {
        return None;
    }
    const N: usize = 96;
    let (mut out, mut i, mut before) = (Vec::with_capacity(N), 0, 0.0);
    for k in 0..N {
        let want = total * k as f64 / N as f64;
        while before + d(i) < want && i + 2 < p.len() {
            before += d(i);
            i += 1;
        }
        let f = ((want - before) / d(i)).clamp(0.0, 1.0);
        out.push([
            p[i][0] + (p[i + 1][0] - p[i][0]) * f,
            p[i][1] + (p[i + 1][1] - p[i][1]) * f,
        ]);
    }
    Some(out)
}

/// The parts of a view a click can reach.
pub fn hit(places: &Places, at: (f64, f64)) -> Option<(V, Rect)> {
    places
        .views
        .iter()
        .find(|(_, r)| r.contains(at))
        .map(|(v, r)| (*v, *r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wheel_that_turns_back_takes_no_extra_step() {
        let mut n = Notches::default();
        assert_eq!([90.0, 90.0, 90.0].map(|u| n.add(u)), [0, 1, 1]);
        assert_eq!(n.add(-120.0), -1, "nothing is left over");
        assert_eq!([-60.0, 60.0, 60.0].map(|u| n.add(u)), [0, 0, 1]);
    }

    #[test]
    fn a_pulled_outline_moves_where_it_was_taken() {
        let round = measure::ellipse([0.0; 2], 4.0, 4.0, 0.0, 96);
        let out = pulled(&round, [4.0, 0.0], [2.0, 0.0]);
        let far = |p: &[Point], s: f64| p.iter().map(|q| q[0] * s).fold(f64::MIN, f64::max);
        assert!((far(&out, 1.0) - 6.0).abs() < 0.01);
        assert!((far(&out, -1.0) - 4.0).abs() < 0.01);
        assert!(!measure::crosses_itself(&out));
    }

    #[test]
    fn a_drawn_line_becomes_an_outline_of_its_size() {
        let line: Vec<Point> = (0..40)
            .map(|i| {
                let a = f64::from(i) / 40.0 * std::f64::consts::TAU;
                [5.0 * a.cos(), 5.0 * a.sin()]
            })
            .collect();
        let m = measure::of(&closed(&line).unwrap()).unwrap();
        assert!((m.equivalent - 10.0).abs() < 0.06, "{}", m.equivalent);
        assert!(closed(&line[..2]).is_none());
        assert!(closed(&[[0.0; 2]; 9]).is_none());
    }
}
