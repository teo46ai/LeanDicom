//! The work on one volume: segments with their history, the tool in hand, what it is doing, and
//! what is computed from the segments. No window and no graphics card is needed for it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use lean_geometry::Vec3;
use lean_mpr::view::Rect;
use lean_volume::Volume;
use lean_volume::dvr::Camera;
use lean_volumetry::brush::{self, Dab, Solver, Tissue};
use lean_volumetry::contour::{self, Point, Wire};
use lean_volumetry::doc::{
    Change, Document, Effect, History, Id, Mark, Mode, Origin, Outline, Overlap, Segment,
};
use lean_volumetry::grid::Block;
use lean_volumetry::grow::{self, Limits};
use lean_volumetry::mask::{Edit, Mask};
use lean_volumetry::measure::{self, Shape, Values};
use lean_volumetry::stroke::sweep;
use lean_volumetry::surface::{Key, Surface};

use super::ops::{self, Answer, Fail, Inside, Op, Order, Scope, Source, Together};
use super::picture::{Fill, Layer, Tone};
use super::views::{Look, Map, Plan, Plane, View, planes};
use super::work::Lane;
use crate::slab::state::SeriesKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Look,
    Brush,
    Eraser,
    Restore,
    Smart,
    Freehand,
    Polygon,
    Spline,
    Wire,
    Circle,
    Ellipse,
    Rectangle,
    Points,
    Bucket,
    SmartFill,
    Threshold,
    Grow,
    Seeds,
    Scissors,
    Part,
}

impl Tool {
    /// It is moved over the picture as a disc or ball of a chosen size.
    pub fn is_brush(self) -> bool {
        matches!(
            self,
            Self::Brush | Self::Eraser | Self::Restore | Self::Smart | Self::Seeds
        )
    }
    /// It draws a line that is closed.
    pub fn is_line(self) -> bool {
        self.is_dragged_line() || matches!(self, Self::Polygon | Self::Spline | Self::Wire)
    }
    pub fn is_dragged_line(self) -> bool {
        matches!(
            self,
            Self::Freehand | Self::Scissors | Self::Circle | Self::Ellipse | Self::Rectangle
        )
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Look => "Navigate",
            Self::Brush => "Paint Brush",
            Self::Eraser => "Eraser",
            Self::Restore => "Restore Brush",
            Self::Smart => "Smart Brush",
            Self::Freehand => "Freehand Contour",
            Self::Polygon => "Polygon",
            Self::Spline => "Closed Spline",
            Self::Wire => "Live Wire",
            Self::Circle => "Circle",
            Self::Ellipse => "Ellipse",
            Self::Rectangle => "Rectangle",
            Self::Points => "Edit Contour",
            Self::Bucket => "Fill",
            Self::SmartFill => "Smart Fill",
            Self::Threshold => "Threshold",
            Self::Grow => "Region Growing",
            Self::Seeds => "Grow from Seeds",
            Self::Scissors => "Scissors",
            Self::Part => "Select Part",
        }
    }
}

/// How the Smart Brush decides what belongs together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Smart,
    Edges,
    Region,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Self::Smart => "Smart",
            Self::Edges => "Edge-aware",
            Self::Region => "Region Grow",
        }
    }
    fn solver(self) -> Solver {
        match self {
            Self::Smart => Solver::Hybrid,
            Self::Edges => Solver::Geodesic,
            Self::Region => Solver::Tolerance,
        }
    }
}

/// What a click with [`Tool::Part`] does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Keep,
    Remove,
}

/// The settings of the tools. They stay as they are while the window is open.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Half the size of the brush. In pixels it follows the pixels of the slice.
    pub radius_mm: f64,
    pub pixels: bool,
    /// A ball instead of a disc.
    pub solid: bool,
    pub mode: Mode,
    pub overlap: Overlap,
    pub method: Method,
    pub tolerance: f64,
    pub edge: f64,
    /// Smart Brush: the size of the smoothing of its result, millimeters. 0: none.
    pub smoothing: f64,
    /// Shows what a press would take.
    pub hover: bool,
    pub preview: f32,
    pub threshold: (f64, f64),
    pub spread: f64,
    pub reach_mm: f64,
    pub corners: bool,
    pub grow_edge: f64,
    /// Region growing in one slice, or in all.
    pub grow_flat: bool,
    pub minus: bool,
    pub seed: usize,
    pub seed_edge: f64,
    pub margin_mm: f64,
    pub scope: Scope,
    pub flat: bool,
    /// Commands show their result first.
    pub ask: bool,
    pub amount_mm: f64,
    pub islands_mm3: f64,
    pub inside: Inside,
    pub pick: Pick,
    /// The other views go to the place that is worked on.
    pub follow: bool,
    pub link_zoom: bool,
    pub lines: bool,
    pub shown: bool,
    pub guides: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            radius_mm: 8.0,
            pixels: false,
            solid: false,
            mode: Mode::Add,
            overlap: Overlap::Protect,
            method: Method::Smart,
            tolerance: 0.5,
            edge: 0.5,
            smoothing: 0.0,
            hover: true,
            preview: 0.45,
            threshold: (0.0, 0.0),
            spread: 2.5,
            reach_mm: 60.0,
            corners: false,
            grow_edge: 0.5,
            grow_flat: false,
            minus: false,
            seed: 0,
            seed_edge: 0.6,
            margin_mm: 30.0,
            scope: Scope::Volume,
            flat: false,
            ask: true,
            amount_mm: 2.0,
            islands_mm3: 100.0,
            inside: Inside::Remove,
            pick: Pick::Keep,
            follow: true,
            link_zoom: false,
            lines: true,
            shown: true,
            guides: true,
        }
    }
}

pub const RADIUS: (f64, f64) = (0.2, 100.0);

/// A place under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub view: View,
    pub axis: usize,
    pub at: usize,
    pub p: Point,
    pub world: Vec3,
}

/// Voxels that are being painted.
pub struct Stroke {
    number: u64,
    /// The segment it belongs to, whatever is chosen when it is finished.
    id: Option<Id>,
    tool: Tool,
    mode: Mode,
    pub axis: usize,
    at: usize,
    solid: bool,
    radius: f64,
    last: Vec3,
    /// Where the Smart Brush was used last.
    dabbed: Vec3,
    pub set: Mask,
    known: Arc<Mutex<Option<Tissue>>>,
    wall: Option<Arc<Mask>>,
    released: bool,
    /// Touches of the Smart Brush that are still being computed.
    pending: usize,
}

/// A line that is being drawn.
pub struct Draft {
    pub tool: Tool,
    pub view: View,
    pub axis: usize,
    pub at: usize,
    pub points: Vec<Point>,
    /// The end that follows the pointer.
    pub loose: Vec<Point>,
    /// All ways from the last corner along the borders of the picture.
    wire: Option<Wire>,
}

impl Draft {
    fn new(tool: Tool, s: &Spot) -> Self {
        Self {
            tool,
            view: s.view,
            axis: s.axis,
            at: s.at,
            points: vec![s.p],
            loose: Vec::new(),
            wire: None,
        }
    }

    /// The way of a live wire from the last corner to a place, the corner itself first.
    fn way(&mut self, s: &Source, to: Point) -> Vec<Point> {
        let last = self.points[self.points.len() - 1];
        let wire = self.wire.get_or_insert_with(|| {
            let n = s.grid.n();
            let [u, v] = contour::plane(self.axis);
            let step = s.grid.step(u).length().min(s.grid.step(v).length());
            let reach = ((40.0 / step) as usize).clamp(40, 220);
            let values = s.image().slice(self.axis, self.at);
            Wire::new(&values, [n[u], n[v]], last, reach, 0.8)
        });
        wire.to(to)
    }
}

/// The outlines of a slice with their points in hand.
#[derive(Clone, Debug, Default)]
pub struct Handles {
    key: Option<(Id, usize, usize, u64)>,
    pub lines: Vec<Outline>,
    pub chosen: Option<(usize, usize)>,
    grab: Option<Grab>,
}

#[derive(Clone, Debug)]
struct Grab {
    line: usize,
    what: Hold,
    from: Point,
    start: Vec<Point>,
}

#[derive(Clone, Debug, PartialEq)]
enum Hold {
    Point(usize),
    Whole,
    /// A new course for a part of the line.
    Again(Vec<Point>),
}

/// A result that waits for the user's word.
pub struct Proposal {
    pub order: Order,
    pub answer: Answer,
}

pub enum Heavy {
    Done(Box<Order>, u64, Result<Box<Answer>, Fail>),
}

pub enum Quick {
    Dab(u64, Option<Dab>),
    Hover(Mask),
}

/// How often the values occur in the volume, from evenly spread voxels.
pub struct Histogram {
    pub from: f64,
    pub to: f64,
    pub counts: Vec<u32>,
}

impl Histogram {
    fn new(s: &Source, range: &(f32, f32, Vec<f32>)) -> Option<Self> {
        let i = s.image();
        let [nx, ny, nz] = i.n();
        // Single extreme values would leave no room for the rest.
        let (p1, p99) = (f64::from(range.2[0]), f64::from(range.2[4]));
        let more = (p99 - p1) * 0.35;
        let from = (p1 - more).max(f64::from(range.0));
        let to = (p99 + more).min(f64::from(range.1));
        if to <= from {
            return None;
        }
        let mut counts = vec![0u32; 128];
        let each = (nx * ny * nz / 400_000).max(1);
        let k = counts.len() as f64 / (to - from);
        for at in (0..nx * ny * nz).step_by(each) {
            let v = f64::from(i.value([at % nx, at / nx % ny, at / nx / ny]));
            if v >= from && v <= to {
                counts[(((v - from) * k) as usize).min(127)] += 1;
            }
        }
        Some(Self { from, to, counts })
    }
}

/// What is known about a segment.
pub struct Facts {
    pub mask: Mask,
    pub shape: Option<Shape>,
    pub values: Option<Values>,
    /// Area of every section across the three axes, mm².
    pub sections: [Vec<f64>; 3],
}

/// Volumes over several segments.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub union_mm3: f64,
    pub shared_mm3: f64,
}

pub enum Known {
    Facts(Id, Box<Facts>),
    Totals(u64, Totals),
}

pub struct Solid {
    pub mask: Mask,
    pub surface: Surface,
    /// Pieces the graphics card does not have yet; `None`: all of them.
    pub fresh: Option<Vec<Key>>,
    pub sent: bool,
}

pub struct Built {
    id: Id,
    solid: Box<Solid>,
}

/// The surroundings shown in the 3D view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Context {
    #[default]
    None,
    Body,
    Bone,
}

pub const CONTEXT: Id = u32::MAX;
const MOST_TRIANGLES: usize = 3_000_000;
const CONTEXT_TRIANGLES: usize = 600_000;
const UNDO_BYTES: usize = 512 << 20;

pub struct State {
    pub source: Arc<Source>,
    pub kind: SeriesKind,
    pub history: History,
    pub planes: [Plane; 3],
    pub plan: Plan,
    pub looks: [Look; 3],
    pub cross: [usize; 3],
    /// The view the commands for a slice mean.
    pub active: View,
    /// The view with slices that was used last.
    pub last_flat: View,
    pub window: (f64, f64),
    pub first_window: (f64, f64),
    pub invert: bool,
    /// Smallest and largest value, and those at 1, 5, 50, 95 and 99 percent.
    pub range: (f32, f32, Vec<f32>),
    pub histogram: Option<Histogram>,
    pub tool: Tool,
    /// The tool before the last change, for a quick way back.
    pub before: Tool,
    pub options: Options,
    pub stroke: Option<Stroke>,
    /// Finished by the user, but still being computed; they are applied in their order.
    earlier: std::collections::VecDeque<Stroke>,
    /// The active segment with the stroke in it.
    pub live: Option<Mask>,
    pub draft: Option<Draft>,
    pub handles: Handles,
    /// How many voxels of the slice a hand's width on the screen is.
    pub reach: f64,
    pub marks: Box<[Mask; 3]>,
    marks_before: Vec<[Mask; 3]>,
    pub plus: Vec<[usize; 3]>,
    pub minus: Vec<[usize; 3]>,
    pub hover: Option<Mask>,
    hovered: Option<Spot>,
    pub proposal: Option<Box<Proposal>>,
    /// A command that is applied without a word when it is done.
    direct: bool,
    /// Everything a segment ever had, for the restore brush.
    ever: BTreeMap<Id, Mask>,
    pub facts: BTreeMap<Id, Facts>,
    pub totals: Option<(u64, Totals)>,
    pub solids: BTreeMap<Id, Solid>,
    pub camera: Camera,
    pub context: Context,
    pub clip: [i8; 3],
    pub outline: bool,
    pub wire: bool,
    quick: Lane<Quick>,
    peek: Lane<Quick>,
    heavy: Lane<Heavy>,
    solid: Lane<Built>,
    learn: Lane<Known>,
    strokes: u64,
    /// Everything on screen follows from the state with this number.
    pub version: u64,
    /// Everything that is drawn into the slices.
    pub painted: u64,
    pub note: String,
    pub trouble: bool,
}

/// Values that divide air or background from the body, and bone from the rest.
fn border_of_body(kind: SeriesKind, range: &(f32, f32, Vec<f32>)) -> f64 {
    if kind == SeriesKind::VerifiedHuCt {
        return -300.0;
    }
    let (low, high) = (f64::from(range.2[0]), f64::from(range.2[4]));
    low + (high - low) * 0.12
}

impl State {
    pub fn new(
        volume: Arc<Volume>,
        kind: SeriesKind,
        window: (f64, f64),
        invert: bool,
        start: Option<Vec3>,
        wake: impl Fn() + Clone + Send + 'static,
    ) -> std::io::Result<Self> {
        let source = Arc::new(Source::new(volume));
        let g = &source.grid;
        let n = g.n();
        let range = source
            .image()
            .range(&[0.01, 0.05, 0.5, 0.95, 0.99])
            .unwrap_or((0.0, 1.0, vec![0.0, 0.0, 0.5, 1.0, 1.0]));
        let cross = match start.map(|s| g.voxel(s)) {
            // The start is a corner of the slice shown in the main window: only the slice counts.
            Some(v) => [
                n[0] / 2,
                n[1] / 2,
                v[2].round().clamp(0.0, n[2] as f64 - 1.0) as usize,
            ],
            None => n.map(|n| n / 2),
        };
        let (p5, p95) = (f64::from(range.2[1]), f64::from(range.2[3]));
        let options = Options {
            threshold: if kind == SeriesKind::VerifiedHuCt {
                (40.0, 200.0)
            } else {
                (p5 + (p95 - p5) * 0.5, f64::from(range.1))
            },
            ..Options::default()
        };
        Ok(Self {
            planes: planes(g),
            plan: Plan::default(),
            looks: [Look::default(); 3],
            cross,
            active: View::Axial,
            last_flat: View::Axial,
            window,
            first_window: window,
            invert,
            tool: Tool::Look,
            before: Tool::Brush,
            options,
            stroke: None,
            earlier: Default::default(),
            live: None,
            draft: None,
            handles: Handles::default(),
            reach: 5.0,
            marks: Box::new([Mask::new(n), Mask::new(n), Mask::new(n)]),
            marks_before: Vec::new(),
            plus: Vec::new(),
            minus: Vec::new(),
            hover: None,
            hovered: None,
            proposal: None,
            direct: false,
            ever: BTreeMap::new(),
            facts: BTreeMap::new(),
            totals: None,
            solids: BTreeMap::new(),
            camera: Camera::default(),
            context: Context::None,
            clip: [0; 3],
            outline: false,
            wire: false,
            quick: Lane::new("volumetry-brush", wake.clone())?,
            peek: Lane::new("volumetry-hover", wake.clone())?,
            heavy: Lane::new("volumetry-command", wake.clone())?,
            solid: Lane::new("volumetry-surface", wake.clone())?,
            learn: Lane::new("volumetry-measure", wake)?,
            strokes: 0,
            version: 1,
            painted: 1,
            note: String::new(),
            trouble: false,
            history: History::new(Document::new(n), UNDO_BYTES),
            kind,
            histogram: Histogram::new(&source, &range),
            range,
            source,
        })
    }

    pub fn doc(&self) -> &Document {
        self.history.doc()
    }
    pub fn current(&self) -> Option<&Segment> {
        self.doc().current()
    }

    pub fn touch(&mut self) {
        if self.active != View::Solid {
            self.last_flat = self.active;
        }
        self.version += 1;
    }
    /// The slices look different now.
    pub fn repaint(&mut self) {
        self.painted += 1;
        self.touch();
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.note = text.into();
        self.trouble = false;
        self.touch();
    }
    pub fn warn(&mut self, text: impl Into<String>) {
        self.say(text);
        self.trouble = true;
    }

    pub fn plane(&self, v: View) -> &Plane {
        &self.planes[v.index().min(2)]
    }

    /// The axis across which the active view shows slices, and its slice.
    pub fn slice(&self) -> (usize, usize) {
        let axis = self.plane(self.last_flat).axis;
        (axis, self.cross[axis])
    }

    pub fn map(&self, v: View, area: Rect) -> Map {
        Map::new(area, self.plane(v), self.looks[v.index().min(2)])
    }

    pub fn spot(&self, v: View, area: Rect, at: (f64, f64)) -> Spot {
        let plane = self.plane(v);
        let g = &self.source.grid;
        let p = plane.point(plane.cell_at(g, self.map(v, area).mm(at)));
        let slice = self.cross[plane.axis];
        Spot {
            view: v,
            axis: plane.axis,
            at: slice,
            p,
            world: g.world(plane.voxel(p, slice)),
        }
    }

    pub fn screen(&self, v: View, area: Rect, p: Point) -> (f64, f64) {
        let plane = self.plane(v);
        self.map(v, area)
            .screen(plane.mm(&self.source.grid, plane.cell(p)))
    }

    /// The voxel under a place, when it lies in the volume.
    pub fn voxel(&self, s: &Spot) -> Option<[usize; 3]> {
        let n = self.source.grid.n();
        let v = self.source.grid.voxel(s.world).map(f64::round);
        (0..3)
            .all(|a| v[a] >= 0.0 && v[a] < n[a] as f64)
            .then(|| v.map(|c| c as usize))
    }

    /// Nothing is left to compute.
    pub fn idle(&self) -> bool {
        !self.busy()
            && self.quick.waiting() == 0
            && self.peek.waiting() == 0
            && self.solid.waiting() == 0
            && self.learn.waiting() == 0
            && self.stroke.is_none()
            && self.earlier.is_empty()
            && self.wants_solid().is_none()
            && self.wants_facts().is_none()
    }

    /// The 3D view shows the present segments.
    pub fn solid_done(&self) -> bool {
        self.solid.waiting() == 0 && self.wants_solid().is_none()
    }

    /// The newest touch of the brush is in the picture.
    pub fn stroke_done(&self) -> bool {
        self.quick.waiting() == 0
    }

    /// A command is being computed; the segments must not change meanwhile.
    pub fn busy(&self) -> bool {
        self.heavy.busy()
    }

    /// The document and its history, for the next window on this series.
    pub fn keep(&mut self) -> Option<Box<History>> {
        self.wait_for_strokes();
        self.escape();
        let none = History::new(Document::new(self.source.grid.n()), UNDO_BYTES);
        let h = std::mem::replace(&mut self.history, none);
        (!h.doc().segments.is_empty() || h.can_undo().is_some()).then(|| Box::new(h))
    }

    pub fn restore(&mut self, h: History) {
        if h.doc().n == self.source.grid.n() {
            self.history = h;
            self.changed();
        }
    }

    pub fn set_options(&mut self, o: Options) {
        let old = std::mem::replace(&mut self.options, o);
        let o = &self.options;
        let again = match self.tool {
            Tool::Grow => {
                (
                    old.spread,
                    old.reach_mm,
                    old.corners,
                    old.grow_edge,
                    old.grow_flat,
                    old.mode,
                    old.overlap,
                ) != (
                    o.spread,
                    o.reach_mm,
                    o.corners,
                    o.grow_edge,
                    o.grow_flat,
                    o.mode,
                    o.overlap,
                )
            }
            Tool::Seeds => {
                (old.seed_edge, old.margin_mm, old.overlap) != (o.seed_edge, o.margin_mm, o.overlap)
            }
            _ => false,
        };
        let seen = old.shown != o.shown || old.lines != o.lines || old.preview != o.preview;
        if self.tool == Tool::Smart && old != *o {
            self.hover = None;
            self.repaint();
        }
        if seen {
            self.repaint();
        }
        if again && (self.proposal.is_some() || self.busy()) {
            self.again();
        }
        self.touch();
    }

    // --- navigation ---

    pub fn go(&mut self, voxel: [usize; 3]) {
        let n = self.source.grid.n();
        let to = [0, 1, 2].map(|a| voxel[a].min(n[a] - 1));
        if to != self.cross {
            self.end_draft();
            self.cross = to;
            self.hover = None;
            self.touch();
        }
    }

    pub fn scroll(&mut self, v: View, by: i64) {
        let axis = self.plane(v).axis;
        let last = self.source.grid.n()[axis] as i64 - 1;
        let mut to = self.cross;
        to[axis] = (to[axis] as i64 + by).clamp(0, last) as usize;
        self.go(to);
    }

    /// Fills the 3D view with the volume as it is seen now, whatever its shape.
    fn solid_zoom(&self) -> f64 {
        let g = &self.source.grid;
        let n = g.n();
        let half = |to: Vec3| -> f64 {
            let step = |a: usize| g.step(a).dot(to).abs() * n[a] as f64 / 2.0;
            step(0) + step(1) + step(2)
        };
        let radius = [Vec3::X, Vec3::Y, Vec3::Z]
            .map(half)
            .iter()
            .map(|v| v * v)
            .sum::<f64>()
            .sqrt();
        radius / half(self.camera.right).max(half(self.camera.up)).max(1.0) * 0.96
    }

    pub fn fit(&mut self) {
        self.looks = [Look::default(); 3];
        self.camera.zoom = self.solid_zoom();
        self.camera.pan = (0.0, 0.0);
        self.touch();
    }

    pub fn zoom(&mut self, v: View, area: Rect, at: (f64, f64), factor: f64) {
        let old = self.looks[v.index().min(2)];
        let new = self.map(v, area).zoomed(at, factor);
        self.looks[v.index().min(2)] = new;
        if self.options.link_zoom {
            for (i, l) in self.looks.iter_mut().enumerate() {
                if i != v.index() {
                    l.zoom = (l.zoom * new.zoom / old.zoom)
                        .clamp(super::views::ZOOM.0, super::views::ZOOM.1);
                }
            }
        }
        self.touch();
    }

    pub fn pan(&mut self, v: View, area: Rect, by: (f64, f64)) {
        self.looks[v.index().min(2)] = self.map(v, area).moved(by);
        self.touch();
    }

    // --- tools ---

    pub fn take_tool(&mut self, t: Tool) {
        if t == self.tool {
            return;
        }
        self.end_draft();
        self.before = self.tool;
        self.tool = t;
        self.hover = None;
        self.peek.cancel();
        if self.proposal.is_some() {
            self.reject();
        }
        self.handles = Handles::default();
        self.note.clear();
        self.repaint();
    }

    fn end_draft(&mut self) {
        self.draft = None;
        self.handles.grab = None;
        self.handles.key = None;
    }

    /// The mode of the next press: Alt turns adding and erasing around.
    pub fn mode_now(&self, alt: bool) -> Mode {
        let mode = match self.tool {
            Tool::Eraser => Mode::Subtract,
            Tool::Restore => Mode::Add,
            _ => self.options.mode,
        };
        match (alt, mode) {
            (true, Mode::Subtract) => Mode::Add,
            (true, _) => Mode::Subtract,
            (false, m) => m,
        }
    }

    pub fn radius(&self) -> f64 {
        self.options.radius_mm.clamp(RADIUS.0, RADIUS.1)
    }

    /// The segment that is worked on; a first one is made when there is none.
    fn target(&mut self) -> Option<Id> {
        if self.busy() {
            self.warn("A command is still being calculated. Esc stops it.");
            return None;
        }
        if self.proposal.is_some() {
            self.warn("Apply or cancel the preview first.");
            return None;
        }
        self.first_segment();
        let s = self.current()?;
        if s.locked {
            let text = format!("“{}” is locked. Unlock it to change it.", s.name);
            self.warn(text);
            return None;
        }
        if !s.visible {
            let id = s.id;
            self.history.quietly(|d| {
                if let Some(s) = d.get_mut(id) {
                    s.visible = true;
                }
            });
        }
        self.doc().active
    }

    pub fn press(&mut self, s: Spot, alt: bool, shift: bool) {
        self.active = s.view;
        self.hover = None;
        self.peek.cancel();
        self.note.clear();
        match self.tool {
            Tool::Look | Tool::Threshold => {
                if let Some(v) = self.voxel(&s) {
                    self.go(v);
                }
            }
            t if t.is_brush() => self.begin_stroke(s, alt),
            Tool::Points => self.grab(s, alt, shift),
            Tool::Polygon | Tool::Spline | Tool::Wire => self.add_corner(s),
            t if t.is_line() => {
                if self.target().is_some() {
                    self.draft = Some(Draft::new(t, &s));
                }
            }
            Tool::Bucket => {
                if let (Some(v), Some(_)) = (self.voxel(&s), self.target()) {
                    self.command(Op::Bucket(v), true);
                }
            }
            Tool::SmartFill => {
                if let (Some(v), Some(_)) = (self.voxel(&s), self.target()) {
                    self.follow(v);
                    let op = Op::Grow {
                        plus: vec![v],
                        minus: Vec::new(),
                        limits: self.limits(),
                    };
                    self.command(op, true);
                }
            }
            Tool::Grow => {
                if let Some(v) = self.voxel(&s) {
                    self.add_seed(v, alt || self.options.minus);
                }
            }
            Tool::Part => {
                if let (Some(v), Some(_)) = (self.voxel(&s), self.target()) {
                    let op = match (self.options.pick, alt) {
                        (Pick::Keep, false) | (Pick::Remove, true) => Op::KeepPart(v),
                        _ => Op::DropPart(v),
                    };
                    self.command(op, true);
                }
            }
            _ => {}
        }
        self.touch();
    }

    fn follow(&mut self, v: [usize; 3]) {
        if self.options.follow {
            self.go(v);
        }
    }

    pub fn drag(&mut self, s: Spot, shift: bool) {
        if self.stroke.is_some() {
            self.move_stroke(s);
        } else if self.handles.grab.is_some() {
            self.move_grab(s);
        } else if self.tool == Tool::Look {
            if let Some(v) = self.voxel(&s) {
                self.go(v);
            }
        } else if let Some(d) = &mut self.draft {
            let first = d.points[0];
            match d.tool {
                Tool::Freehand | Tool::Scissors => {
                    let last = d.points[d.points.len() - 1];
                    if (s.p[0] - last[0]).hypot(s.p[1] - last[1]) > 0.3 {
                        d.points.push(s.p);
                    }
                }
                _ => d.loose = figure(&self.source.grid, d.tool, d.axis, first, s.p, shift),
            }
            self.touch();
        }
    }

    pub fn release(&mut self) {
        if let Some(s) = &mut self.stroke {
            s.released = true;
            self.settle_stroke();
        } else if self.handles.grab.is_some() {
            self.drop_grab();
        } else if self
            .draft
            .as_ref()
            .is_some_and(|d| d.tool.is_dragged_line())
        {
            self.close_draft();
        }
    }

    /// The pointer moved without a pressed button.
    pub fn moved(&mut self, s: Option<Spot>, alt: bool) {
        if let (Some(d), Some(s)) = (&mut self.draft, s)
            && d.view == s.view
        {
            d.loose = vec![s.p];
            if d.tool == Tool::Wire {
                d.loose = d.way(&self.source, s.p);
            }
            return self.touch();
        }
        self.hovered = s;
        if self.tool.is_brush() || self.tool == Tool::Points {
            self.touch();
        }
        if self.tool != Tool::Smart
            || !self.options.hover
            || self.stroke.is_some()
            || self.proposal.is_some()
            || self.busy()
        {
            return;
        }
        let Some(s) = s.filter(|s| self.voxel(s).is_some()) else {
            self.peek.cancel();
            if self.hover.take().is_some() {
                self.repaint();
            }
            return;
        };
        let (source, settings) = (self.source.clone(), self.settings(s.axis));
        let wall = self.wall(self.mode_now(alt)).map(Arc::new);
        let n = source.grid.n();
        self.peek.order(move |old| {
            let wall = |b: Block| wall.as_ref().map(|w| w.read(b));
            let d = brush::dab(
                source.image(),
                &source.grid,
                s.world,
                &settings,
                None,
                wall,
                old,
            );
            let d = d.ok()??;
            Some(Quick::Hover(Mask::from_bytes(n, d.block, &d.set)))
        });
    }

    fn settings(&self, axis: usize) -> brush::Settings {
        brush::Settings {
            radius_mm: self.radius(),
            tolerance: self.options.tolerance,
            edge: self.options.edge,
            flat: (!self.options.solid).then_some(axis),
            solver: self.options.method.solver(),
            ..brush::Settings::default()
        }
    }

    /// Voxels the smart tools do not enter.
    fn wall(&self, mode: Mode) -> Option<Mask> {
        let id = self.doc().active?;
        let mut w = self.doc().protected(id, self.options.overlap);
        if mode != Mode::Subtract
            && let Some(s) = self.doc().get(id)
        {
            w = w.or(&s.veto);
        }
        (!w.is_empty()).then_some(w)
    }

    fn begin_stroke(&mut self, s: Spot, alt: bool) {
        let seeds = self.tool == Tool::Seeds;
        if self.target().is_none() && !seeds {
            return;
        }
        let mode = self.mode_now(alt);
        self.strokes += 1;
        if let Some(v) = self.voxel(&s) {
            self.follow(v);
        }
        // Let go already, and still being computed: it goes on beside the new one.
        self.earlier.extend(self.stroke.take());
        self.stroke = Some(Stroke {
            number: self.strokes,
            id: self.doc().active,
            tool: self.tool,
            mode,
            axis: s.axis,
            at: s.at,
            solid: self.options.solid,
            radius: self.radius(),
            last: s.world,
            dabbed: s.world,
            set: Mask::new(self.source.grid.n()),
            known: Arc::default(),
            wall: self.wall(mode).map(Arc::new),
            released: false,
            pending: 0,
        });
        if self.tool == Tool::Smart {
            self.dab(s.world);
        } else {
            self.sweep(s.world);
        }
    }

    fn move_stroke(&mut self, s: Spot) {
        let Some(k) = &self.stroke else { return };
        // The stroke belongs to its slice; the pointer may have gone to another view.
        if s.axis != k.axis || s.at != k.at || k.released {
            return;
        }
        if k.tool != Tool::Smart {
            return self.sweep(s.world);
        }
        let each = (k.radius * 0.5).max(0.5);
        loop {
            let Some(k) = &self.stroke else { return };
            let way = s.world - k.dabbed;
            if way.length() < each {
                return;
            }
            self.dab(k.dabbed + way / way.length() * each);
        }
    }

    fn dab(&mut self, at: Vec3) {
        let Some(axis) = self.stroke.as_ref().map(|k| k.axis) else {
            return;
        };
        let settings = self.settings(axis);
        let Some(k) = &mut self.stroke else { return };
        k.dabbed = at;
        k.pending += 1;
        let (number, known, wall) = (k.number, k.known.clone(), k.wall.clone());
        let source = self.source.clone();
        self.quick.queue(move |old| {
            let mut known = known.lock().unwrap_or_else(|e| e.into_inner());
            let wall = |b: Block| wall.as_ref().map(|w| w.read(b));
            let d = brush::dab(
                source.image(),
                &source.grid,
                at,
                &settings,
                *known,
                wall,
                old,
            );
            let d = d.ok().flatten();
            if let Some(d) = &d {
                *known = Some(d.tissue);
            }
            // Always an answer: the stroke waits for each of its touches.
            Some(Quick::Dab(number, d))
        });
    }

    fn sweep(&mut self, to: Vec3) {
        let Some(k) = &mut self.stroke else { return };
        let mut e = Edit::new(&k.set);
        let flat = (!k.solid).then_some((k.axis, k.at));
        sweep(&mut e, &self.source.grid, k.last, to, k.radius, flat);
        k.set = e.finish();
        k.last = to;
        self.show_stroke();
    }

    /// The segment as it will be when all strokes are finished.
    fn show_stroke(&mut self) {
        self.live = None;
        if let Some(s) = self.doc().current() {
            let own = |k: &&Stroke| k.tool != Tool::Seeds && k.id == Some(s.id);
            let mut m: Option<Mask> = None;
            for k in self.earlier.iter().chain(&self.stroke).filter(own) {
                m = Some(self.with_stroke(s, m.as_ref().unwrap_or(&s.mask), k));
            }
            self.live = m;
        }
        self.repaint();
    }

    fn with_stroke(&self, s: &Segment, mask: &Mask, k: &Stroke) -> Mask {
        let set = match k.tool {
            Tool::Restore => k.set.and(self.ever.get(&s.id).unwrap_or(&s.mask)),
            _ => k.set.clone(),
        };
        match (k.mode, &k.wall) {
            (Mode::Subtract, _) => mask.minus(&set),
            // Painting by hand may enter what was erased by hand.
            (_, Some(w)) if k.tool != Tool::Smart => mask.or(&set.minus(&w.minus(&s.veto))),
            (_, Some(w)) => mask.or(&set.minus(w)),
            _ => mask.or(&set),
        }
    }

    /// Applies what is computed, in the order it was drawn.
    fn settle_stroke(&mut self) {
        while self.earlier.front().is_some_and(|k| k.pending == 0) {
            if let Some(k) = self.earlier.pop_front() {
                self.finish_stroke(k);
            }
        }
        if self.earlier.is_empty()
            && self
                .stroke
                .as_ref()
                .is_some_and(|k| k.released && k.pending == 0)
            && let Some(k) = self.stroke.take()
        {
            self.finish_stroke(k);
        }
    }

    /// Waits for strokes that are still being computed; a command needs their result.
    fn wait_for_strokes(&mut self) {
        let began = std::time::Instant::now();
        while (self.stroke.is_some() || !self.earlier.is_empty())
            && began.elapsed() < std::time::Duration::from_secs(2)
        {
            if !self.take_dabs() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            self.settle_stroke();
        }
    }

    fn take_dabs(&mut self) -> bool {
        let n = self.source.grid.n();
        let mut any = false;
        while let Some(q) = self.quick.take() {
            let Quick::Dab(number, d) = q else { continue };
            any = true;
            let mut all = self.earlier.iter_mut().chain(&mut self.stroke);
            if let Some(k) = all.find(|k| k.number == number) {
                k.pending = k.pending.saturating_sub(1);
                if let Some(d) = d {
                    k.set = k.set.or(&Mask::from_bytes(n, d.block, &d.set));
                }
            }
        }
        any
    }

    fn finish_stroke(&mut self, k: Stroke) {
        if k.set.is_empty() {
            self.show_stroke();
            if k.tool == Tool::Smart {
                self.warn(
                    "Nothing was found here: the place is padding, locked or erased by hand.",
                );
            }
            return;
        }
        if k.tool == Tool::Seeds {
            return self.mark_seeds(&k);
        }
        let mut set = k.set;
        let Some(id) = k.id else { return };
        if k.tool == Tool::Restore {
            set = set.and(self.ever.get(&id).unwrap_or(&Mask::new(set.n())));
        }
        let flat = !k.solid;
        if k.tool == Tool::Smart && self.options.smoothing > 0.0 {
            let axis = flat.then_some(k.axis);
            let (g, mm) = (&self.source.grid, self.options.smoothing);
            if let Ok(m) = lean_volumetry::edit::smooth(
                &set,
                g,
                mm,
                lean_volumetry::edit::Level::KeepVolume,
                axis,
                &|| false,
            ) {
                set = m;
            }
        }
        let slice = flat.then_some((k.axis as u8, k.at as u32));
        let scope = flat.then(|| contour::slice(set.n(), k.axis, k.at));
        let name = k.tool.name();
        self.change(id, name, &set, k.mode, scope, slice, None);
        self.show_stroke();
    }

    /// One step: voxels made by hand. `line` stays with the slice as its outline.
    #[allow(clippy::too_many_arguments)]
    fn change(
        &mut self,
        id: Id,
        what: &str,
        voxels: &Mask,
        mode: Mode,
        scope: Option<Block>,
        slice: Option<(u8, u32)>,
        line: Option<Outline>,
    ) -> Option<Effect> {
        let mut doc = self.doc().clone();
        let empty = slice.is_some_and(|(a, at)| {
            let b = contour::slice(voxels.n(), usize::from(a), at as usize);
            doc.get(id).is_some_and(|s| s.mask.within(b).is_empty())
        });
        let e = doc.apply(
            id,
            &Change {
                voxels,
                mode,
                overlap: self.options.overlap,
                origin: Origin::Manual,
                scope,
                slice,
            },
        );
        let e = match e {
            Ok(e) => e,
            Err(r) => {
                if let Fail::Say(t) = r.into() {
                    self.warn(t);
                }
                return None;
            }
        };
        if e.is_nothing() {
            if e.refused > 0 {
                self.warn("These voxels belong to other segments. Change “Overlap” to take or share them.");
            }
            return None;
        }
        if let (true, Some(l), Some(k), Some(s)) =
            (empty && e.refused == 0, line, slice, doc.get_mut(id))
        {
            s.outlines.insert(k, vec![l]);
        }
        self.commit(what, doc);
        if e.refused > 0 {
            self.say("Voxels of other segments were left out.");
        }
        Some(e)
    }

    pub fn commit(&mut self, what: &str, doc: Document) {
        self.history.commit(what, doc);
        self.changed();
    }

    /// After every new state of the document.
    pub fn changed(&mut self) {
        for s in &self.history.doc().segments {
            let e = self.ever.entry(s.id).or_insert_with(|| s.mask.clone());
            if !s.mask.minus(e).is_empty() {
                *e = e.or(&s.mask);
            }
        }
        let doc = self.history.doc();
        self.solids
            .retain(|id, _| *id == CONTEXT || doc.get(*id).is_some());
        self.facts.retain(|id, _| doc.get(*id).is_some());
        self.hover = None;
        self.repaint();
        self.compute();
    }

    pub fn undo(&mut self) {
        // Taken back before it was finished.
        if self.stroke.take().is_some() || self.earlier.pop_back().is_some() {
            return self.show_stroke();
        }
        if self.busy() {
            return;
        }
        if let Some(d) = &mut self.draft {
            d.points.pop();
            if d.points.is_empty() {
                self.draft = None;
            }
            return self.touch();
        }
        if self.tool == Tool::Seeds
            && let Some(m) = self.marks_before.pop()
        {
            *self.marks = m;
            self.again();
            return self.repaint();
        }
        if self.tool == Tool::Grow && (self.plus.len() + self.minus.len() > 0) {
            if self.minus.pop().is_none() {
                self.plus.pop();
            }
            self.again();
            return self.repaint();
        }
        self.reject();
        if let Some(what) = self.history.undo() {
            self.say(format!("Undone: {what}"));
            self.changed();
        }
    }

    pub fn redo(&mut self) {
        if self.stroke.is_some() || !self.earlier.is_empty() || self.busy() {
            return;
        }
        self.reject();
        if let Some(what) = self.history.redo() {
            self.say(format!("Redone: {what}"));
            self.changed();
        }
    }

    // --- lines ---

    fn add_corner(&mut self, s: Spot) {
        if self
            .draft
            .as_ref()
            .is_some_and(|d| d.view != s.view || d.at != s.at)
        {
            self.draft = None;
        }
        if self.draft.is_none() {
            if self.target().is_none() {
                return;
            }
            self.draft = Some(Draft::new(self.tool, &s));
            return;
        }
        let Some(d) = &mut self.draft else { return };
        if d.tool == Tool::Wire {
            let way = d.way(&self.source, s.p);
            d.points.extend(way.into_iter().skip(1));
            d.wire = None;
        } else {
            d.points.push(s.p);
        }
        d.loose.clear();
    }

    /// Close enough to the first corner that a click closes the line.
    pub fn closes(&self, v: View, area: Rect, at: (f64, f64)) -> bool {
        self.draft.as_ref().is_some_and(|d| {
            let first = self.screen(v, area, d.points[0]);
            d.view == v && d.points.len() > 2 && (first.0 - at.0).hypot(first.1 - at.1) < 8.0
        })
    }

    pub fn close_draft(&mut self) {
        let Some(mut d) = self.draft.take() else {
            return;
        };
        self.touch();
        if d.tool == Tool::Wire {
            // The way back to the start follows the border as well.
            let first = d.points[0];
            let way = d.way(&self.source, first);
            d.points.extend(way.into_iter().skip(1));
        }
        let figure = matches!(d.tool, Tool::Circle | Tool::Ellipse | Tool::Rectangle);
        let points = if figure {
            std::mem::take(&mut d.loose)
        } else {
            d.points
        };
        if points.len() < 3 || contour::doubled_area(&points).abs() < 1.0 {
            if points.len() > 1 {
                self.warn("The line does not go around any voxel.");
            }
            return;
        }
        if d.tool == Tool::Scissors {
            return self.command(
                Op::Cut {
                    line: points,
                    inside: self.options.inside,
                },
                true,
            );
        }
        let curved = d.tool == Tool::Spline;
        let mut line = Outline { points, curved };
        if matches!(d.tool, Tool::Freehand | Tool::Wire) {
            line.points = contour::thin(&line.points, 0.25);
        }
        self.fill_line(d.tool.name(), d.axis, d.at, line);
    }

    fn fill_line(&mut self, what: &str, axis: usize, at: usize, line: Outline) {
        let n = self.source.grid.n();
        let b = contour::slice(n, axis, at);
        let set = self.filled(axis, at, &line);
        if set.is_empty() {
            return self.warn("The line does not go around any voxel.");
        }
        let mut line = line;
        if !is_outer(&line.points) {
            line.points.reverse();
        }
        let mode = self.options.mode;
        let slice = Some((axis as u8, at as u32));
        let line = (mode == Mode::Add || mode == Mode::Replace).then_some(line);
        if let Some(id) = self.doc().active {
            self.change(id, what, &set, mode, Some(b), slice, line);
        }
    }

    fn filled(&self, axis: usize, at: usize, line: &Outline) -> Mask {
        let n = self.source.grid.n();
        ops::prism(n, axis, &course(line), contour::slice(n, axis, at))
    }

    // --- points of the outlines ---

    pub fn sync_handles(&mut self) {
        if self.tool != Tool::Points || self.handles.grab.is_some() {
            return;
        }
        let (axis, at) = self.slice();
        let Some(s) = self.doc().current() else {
            self.handles = Handles::default();
            return;
        };
        let key = Some((s.id, axis, at, self.history.revision()));
        if self.handles.key == key {
            return;
        }
        let lines = match s.outlines.get(&(axis as u8, at as u32)) {
            Some(l) => l.clone(),
            None => {
                let n = s.mask.n();
                let [u, v] = contour::plane(axis);
                let set = s.mask.read(contour::slice(n, axis, at));
                contour::trace(&set, [n[u], n[v]])
                    .iter()
                    .map(|l| Outline {
                        points: contour::thin(l, 0.6),
                        curved: false,
                    })
                    .filter(|l| l.points.len() > 2)
                    .collect()
            }
        };
        self.handles = Handles {
            key,
            lines,
            chosen: None,
            grab: None,
        };
    }

    /// What of the outlines lies under a place: a point, or a stretch of a line.
    fn near(&self, p: Point, reach: f64) -> Option<(usize, Option<usize>)> {
        let mut best: Option<(f64, usize, usize)> = None;
        for (l, line) in self.handles.lines.iter().enumerate() {
            for (i, q) in line.points.iter().enumerate() {
                let d = (q[0] - p[0]).hypot(q[1] - p[1]);
                if d < reach && best.is_none_or(|b| d < b.0) {
                    best = Some((d, l, i));
                }
            }
        }
        if let Some((_, l, i)) = best {
            return Some((l, Some(i)));
        }
        let on = |line: &Outline| {
            let c = course(line);
            (0..c.len())
                .map(|i| contour::to_segment(p, c[i], c[(i + 1) % c.len()]))
                .fold(f64::INFINITY, f64::min)
        };
        let lines = self.handles.lines.iter().enumerate();
        let near = lines.map(|(l, line)| (on(line), l)).filter(|d| d.0 < reach);
        near.min_by(|a, b| a.0.total_cmp(&b.0)).map(|d| (d.1, None))
    }

    fn grab(&mut self, s: Spot, alt: bool, shift: bool) {
        if self.target().is_none() {
            return;
        }
        self.sync_handles();
        if self.handles.lines.is_empty() {
            return self.warn("The segment has no outline on this slice.");
        }
        let hit = self.near(s.p, self.reach);
        let what = match hit {
            Some((l, Some(i))) if alt => {
                let before = self.handles.lines.clone();
                if before[l].points.len() > 3 {
                    self.handles.lines[l].points.remove(i);
                    self.keep_lines("Delete Point", &before);
                }
                return;
            }
            Some((l, _)) if shift => (l, Hold::Again(vec![s.p])),
            Some((l, Some(i))) => (l, Hold::Point(i)),
            Some((l, None)) => {
                let i = place_on(&self.handles.lines[l], s.p);
                self.handles.lines[l].points.insert(i, s.p);
                (l, Hold::Point(i))
            }
            None => {
                let around = |l: &Outline| winds(&course(l), s.p);
                match self.handles.lines.iter().position(around) {
                    Some(l) => (l, Hold::Whole),
                    None => {
                        self.handles.chosen = None;
                        return;
                    }
                }
            }
        };
        let (line, what) = what;
        self.handles.chosen = match what {
            Hold::Point(i) => Some((line, i)),
            _ => None,
        };
        self.handles.grab = Some(Grab {
            line,
            what,
            from: s.p,
            start: self.handles.lines[line].points.clone(),
        });
    }

    fn move_grab(&mut self, s: Spot) {
        let Some(g) = &mut self.handles.grab else {
            return;
        };
        let points = &mut self.handles.lines[g.line].points;
        match &mut g.what {
            Hold::Point(i) => points[*i] = s.p,
            Hold::Whole => {
                let by = [s.p[0] - g.from[0], s.p[1] - g.from[1]];
                *points = g
                    .start
                    .iter()
                    .map(|q| [q[0] + by[0], q[1] + by[1]])
                    .collect();
            }
            Hold::Again(way) => way.push(s.p),
        }
        self.touch();
    }

    /// The new course of a part of a line while it is drawn.
    pub fn redrawn(&self) -> Option<&[Point]> {
        match &self.handles.grab.as_ref()?.what {
            Hold::Again(way) => Some(way),
            _ => None,
        }
    }

    fn drop_grab(&mut self) {
        let Some(g) = self.handles.grab.take() else {
            return;
        };
        self.touch();
        let mut before = self.handles.lines.clone();
        let what = match g.what {
            Hold::Point(_) => "Move Point",
            Hold::Whole => "Move Contour",
            Hold::Again(way) => {
                let line = &mut self.handles.lines[g.line];
                let Some(new) = contour::redraw(&course(line), &way, self.reach * 2.0) else {
                    return self.warn("Start and end the new part on the outline.");
                };
                line.points = contour::thin(&new, 0.4);
                line.curved = false;
                "Redraw Part"
            }
        };
        // A point put in by this press is not in the stored line yet: compare with the segment.
        self.handles.key = None;
        let new = std::mem::take(&mut self.handles.lines);
        self.sync_handles();
        if self.handles.lines.len() == new.len() {
            before = std::mem::replace(&mut self.handles.lines, new);
        } else {
            self.handles.lines = new;
        }
        self.keep_lines(what, &before);
    }

    /// Deletes the chosen point.
    pub fn delete_point(&mut self) {
        let Some((l, i)) = self.handles.chosen.take() else {
            return;
        };
        let before = self.handles.lines.clone();
        if let Some(line) = self.handles.lines.get_mut(l)
            && line.points.len() > 3
            && i < line.points.len()
        {
            line.points.remove(i);
            self.keep_lines("Delete Point", &before);
        }
    }

    /// Changes all outlines of the slice in the same way.
    pub fn change_lines(&mut self, how: LineChange) {
        if self.target().is_none() {
            return;
        }
        let tool = std::mem::replace(&mut self.tool, Tool::Points);
        self.handles.key = None;
        self.sync_handles();
        self.tool = tool;
        if self.handles.lines.is_empty() {
            return self.warn("The segment has no outline on this slice.");
        }
        let before = self.handles.lines.clone();
        let (axis, _) = self.slice();
        let g = &self.source.grid;
        let [u, v] = contour::plane(axis).map(|a| g.step(a).length());
        for l in &mut self.handles.lines {
            match how {
                LineChange::Move(mm) => {
                    // A hole gets smaller when the structure grows.
                    let by = if is_outer(&l.points) { mm } else { -mm };
                    l.points = contour::offset(&course(l), by / u, v / u);
                    l.curved = false;
                }
                LineChange::Smooth => l.points = contour::relax(&course(l), 4),
            }
            l.points = contour::thin(&l.points, 0.25);
        }
        self.handles.lines.retain(|l| l.points.len() > 2);
        let what = match how {
            LineChange::Move(mm) if mm < 0.0 => "Shrink Contour",
            LineChange::Move(_) => "Expand Contour",
            LineChange::Smooth => "Smooth Contour",
        };
        self.keep_lines(what, &before);
    }

    /// Takes changed outlines into the segment. Only voxels between an old and its new line change.
    fn keep_lines(&mut self, what: &str, before: &[Outline]) {
        let (axis, at) = self.slice();
        let n = self.source.grid.n();
        let (mut add, mut take) = (Mask::new(n), Mask::new(n));
        let lines = self.handles.lines.clone();
        for i in 0..before.len().max(lines.len()) {
            if before.get(i) == lines.get(i) {
                continue;
            }
            let set = |l: Option<&Outline>| l.map_or(Mask::new(n), |l| self.filled(axis, at, l));
            let (old, new) = (set(before.get(i)), set(lines.get(i)));
            let one = lines.get(i).or(before.get(i));
            if one.is_none_or(|l| is_outer(&l.points)) {
                add = add.or(&new.minus(&old));
                take = take.or(&old.minus(&new));
            } else {
                add = add.or(&old.minus(&new));
                take = take.or(&new.minus(&old));
            }
        }
        let Some(id) = self.doc().active else { return };
        let mut doc = self.doc().clone();
        let slice = (axis as u8, at as u32);
        let mut refused = 0;
        for (voxels, mode) in [(&take, Mode::Subtract), (&add, Mode::Add)] {
            if voxels.is_empty() {
                continue;
            }
            let c = Change {
                voxels,
                mode,
                overlap: self.options.overlap,
                origin: Origin::Manual,
                scope: None,
                slice: Some(slice),
            };
            match doc.apply(id, &c) {
                Ok(e) => refused += e.refused,
                Err(_) => return,
            }
        }
        if let Some(s) = doc.get_mut(id) {
            if refused == 0 {
                s.outlines.insert(slice, lines);
            } else {
                s.outlines.remove(&slice);
            }
        }
        let chosen = self.handles.chosen;
        self.commit(what, doc);
        self.handles.key = None;
        self.sync_handles();
        self.handles.chosen = chosen;
        if refused > 0 {
            self.say("Voxels of other segments were left out.");
        }
    }

    /// Copies the slice of the active view to a neighbour and goes there.
    pub fn carry(&mut self, by: i64) {
        let Some(id) = self.target() else { return };
        let (axis, at) = self.slice();
        let n = self.source.grid.n();
        let to = at as i64 + by;
        if to < 0 || to >= n[axis] as i64 {
            return self.warn("There is no slice on this side.");
        }
        let to = to as usize;
        let Some(s) = self.doc().get(id) else { return };
        let (from, goal) = (contour::slice(n, axis, at), contour::slice(n, axis, to));
        let bytes = s.mask.read(from);
        if !bytes.contains(&1) {
            return self.warn("The segment is not on this slice.");
        }
        let lines = s.outlines.get(&(axis as u8, at as u32)).cloned();
        let copy = Mask::from_bytes(n, goal, &bytes);
        let slice = (axis as u8, to as u32);
        let e = self.change(
            id,
            "Copy to Slice",
            &copy,
            Mode::Replace,
            Some(goal),
            Some(slice),
            None,
        );
        if e.is_some_and(|e| e.refused == 0)
            && let Some(lines) = lines
        {
            self.history.quietly(|d| {
                if let Some(s) = d.get_mut(id) {
                    s.outlines.insert(slice, lines);
                }
            });
        }
        let mut cross = self.cross;
        cross[axis] = to;
        self.go(cross);
    }

    // --- commands ---

    pub fn limits(&self) -> Limits {
        let o = &self.options;
        Limits {
            range: None,
            spread: o.spread,
            edge: o.grow_edge,
            reach_mm: o.reach_mm,
            corners: o.corners,
            flat: None,
        }
    }

    fn order(&self, op: Op) -> Option<Order> {
        let (axis, at) = self.slice();
        let o = &self.options;
        let (scope, flat) = match (&op, self.tool) {
            (Op::Grow { .. }, Tool::SmartFill) => (Scope::Slice, true),
            (Op::Grow { .. }, _) => (o.scope, o.grow_flat),
            (Op::Seeds { .. } | Op::Threshold { .. }, _) => (o.scope, false),
            _ => (o.scope, o.flat),
        };
        Some(Order {
            id: self.doc().active?,
            op,
            axis,
            at,
            scope,
            flat,
            mode: o.mode,
            overlap: o.overlap,
        })
    }

    /// Starts a command. `direct`: it is applied as soon as it is done.
    pub fn command(&mut self, op: Op, direct: bool) {
        self.wait_for_strokes();
        if self.target().is_none() {
            return;
        }
        self.start(op, direct || !self.options.ask);
    }

    fn start(&mut self, op: Op, direct: bool) {
        let Some(order) = self.order(op) else { return };
        self.direct = direct;
        self.proposal = None;
        let (source, doc) = (self.source.clone(), self.doc().clone());
        let revision = self.history.revision();
        self.heavy.order(move |old| {
            let answer = ops::run(&source, &doc, &order, old);
            if matches!(answer, Err(Fail::Cancelled)) {
                return None;
            }
            Some(Heavy::Done(Box::new(order), revision, answer.map(Box::new)))
        });
        self.repaint();
    }

    /// Calculates a live preview again after a seed or a setting changed.
    pub fn again(&mut self) {
        let op = match self.tool {
            Tool::Grow if !self.plus.is_empty() => Op::Grow {
                plus: self.plus.clone(),
                minus: self.minus.clone(),
                limits: self.limits(),
            },
            Tool::Seeds
                if !self.marks[0].is_empty()
                    && !(self.marks[1].is_empty() && self.marks[2].is_empty()) =>
            {
                Op::Seeds {
                    marks: self.marks.clone(),
                    edge: self.options.seed_edge,
                    margin_mm: self.options.margin_mm,
                }
            }
            Tool::Grow | Tool::Seeds => {
                self.proposal = None;
                self.heavy.cancel();
                return self.repaint();
            }
            _ => return,
        };
        if self.current().is_none_or(|s| s.locked) {
            return;
        }
        self.start(op, false);
    }

    fn add_seed(&mut self, v: [usize; 3], minus: bool) {
        self.proposal = None;
        self.heavy.cancel();
        if self.target().is_none() {
            return;
        }
        if minus {
            &mut self.minus
        } else {
            &mut self.plus
        }
        .push(v);
        self.follow(v);
        self.again();
        if self.plus.is_empty() {
            self.say("Now click the structure itself.");
        }
        self.repaint();
    }

    fn mark_seeds(&mut self, k: &Stroke) {
        self.marks_before.push((*self.marks).clone());
        if self.marks_before.len() > 100 {
            self.marks_before.remove(0);
        }
        let i = self.options.seed.min(2);
        for (j, m) in self.marks.iter_mut().enumerate() {
            *m = if j == i && k.mode != Mode::Subtract {
                m.or(&k.set)
            } else {
                m.minus(&k.set)
            };
        }
        self.first_segment();
        self.again();
    }

    pub fn clear_seeds(&mut self) {
        let n = self.source.grid.n();
        if self.marks.iter().any(|m| !m.is_empty()) {
            let none = [Mask::new(n), Mask::new(n), Mask::new(n)];
            self.marks_before
                .push(std::mem::replace(&mut *self.marks, none));
        }
        self.plus.clear();
        self.minus.clear();
        self.again();
    }

    /// Takes the previewed result.
    pub fn accept(&mut self) {
        let Some(p) = self.proposal.take() else {
            return;
        };
        self.plus.clear();
        self.minus.clear();
        let what = p.order.op.name();
        let Answer { doc, note, .. } = p.answer;
        self.commit(what, doc);
        self.say(if note.is_empty() {
            format!("{what}: applied")
        } else {
            note
        });
    }

    /// Drops the previewed result and what is still being computed.
    pub fn reject(&mut self) {
        self.heavy.cancel();
        self.plus.clear();
        self.minus.clear();
        if self.proposal.take().is_some() {
            self.note.clear();
        }
        self.repaint();
    }

    /// Takes an operation back that is still going on. Says whether there was one.
    pub fn escape(&mut self) -> bool {
        if self.stroke.take().is_some() {
            if self.earlier.is_empty() {
                self.quick.cancel();
            }
            self.show_stroke();
            return true;
        }
        if self.handles.grab.take().is_some() || self.draft.take().is_some() {
            self.handles.key = None;
            self.touch();
            return true;
        }
        if self.busy() || self.proposal.is_some() || self.plus.len() + self.minus.len() > 0 {
            self.reject();
            return true;
        }
        if self.tool != Tool::Look {
            self.take_tool(Tool::Look);
            return true;
        }
        false
    }

    // --- segments ---

    /// Made by the first stroke; taking the stroke back is one step.
    fn first_segment(&mut self) {
        if self.current().is_none() {
            self.history.quietly(|d| {
                d.create(None);
            });
            self.changed();
        }
    }

    pub fn add_segment(&mut self) {
        let mut doc = self.doc().clone();
        doc.create(None);
        self.commit("New Segment", doc);
    }

    pub fn select(&mut self, id: Id) {
        if self.doc().active != Some(id) {
            self.reject();
            self.end_draft();
            self.history.quietly(|d| d.active = Some(id));
            self.repaint();
            self.compute();
        }
    }

    /// Names, colors, visibility: no step of their own.
    pub fn dress(&mut self, id: Id, f: impl FnOnce(&mut Segment)) {
        self.history.quietly(|d| {
            if let Some(s) = d.get_mut(id) {
                f(s);
            }
        });
        self.repaint();
        self.compute();
    }

    /// A step on the list of segments.
    pub fn arrange(
        &mut self,
        what: &str,
        f: impl FnOnce(&mut Document) -> Result<(), lean_volumetry::doc::Refusal>,
    ) {
        if self.busy() || self.proposal.is_some() {
            return self.warn("Apply or cancel the preview first.");
        }
        let mut doc = self.doc().clone();
        match f(&mut doc) {
            Ok(()) => self.commit(what, doc),
            Err(r) => {
                if let Fail::Say(t) = r.into() {
                    self.warn(t);
                }
            }
        }
    }

    pub fn accept_slices(&mut self) {
        let Some(id) = self.doc().active else { return };
        self.arrange("Accept", |d| {
            if let Some(s) = d.get_mut(id) {
                s.accept();
            }
            Ok(())
        });
    }

    pub fn combine(&mut self, other: Id, how: Together) {
        self.command(Op::With { other, how }, false);
    }

    /// The mark of a slice of a segment.
    pub fn mark(s: &Segment, axis: usize, at: usize) -> Option<Mark> {
        s.marks.get(&(axis as u8, at as u32)).copied()
    }

    // --- results ---

    /// Takes over what was computed. Says whether there was anything.
    pub fn news(&mut self) -> bool {
        let mut any = false;

        if self.take_dabs() {
            any = true;
            self.show_stroke();
        }
        self.settle_stroke();
        while let Some(q) = self.peek.take() {
            if let Quick::Hover(m) = q {
                self.hover = Some(m);
                self.repaint();
                any = true;
            }
        }
        while let Some(Heavy::Done(order, revision, answer)) = self.heavy.take() {
            any = true;
            self.repaint();
            if revision != self.history.revision() {
                self.warn("The segments changed meanwhile. Start the command again.");
                continue;
            }
            match answer {
                Ok(answer) => {
                    self.note.clear();
                    self.trouble = false;
                    self.proposal = Some(Box::new(Proposal {
                        order: *order,
                        answer: *answer,
                    }));
                    if self.direct {
                        self.accept();
                    }
                }
                Err(Fail::Say(t)) => self.warn(t),
                Err(Fail::Cancelled) => {}
            }
        }
        while let Some(b) = self.solid.take() {
            any = true;
            let mut s = *b.solid;
            if let Some(old) = self.solids.remove(&b.id) {
                // Pieces the card did not get yet are still to be sent.
                s.fresh = match (s.fresh, old.fresh) {
                    (Some(mut a), Some(b)) => {
                        a.extend(b);
                        a.sort_unstable();
                        a.dedup();
                        Some(a)
                    }
                    _ => None,
                };
                if s.fresh.is_none() || old.sent {
                    s.sent = false;
                }
            }
            self.solids.insert(b.id, s);
            self.touch();
        }
        while let Some(k) = self.learn.take() {
            any = true;
            match k {
                Known::Facts(id, f) => {
                    self.facts.insert(id, *f);
                }
                Known::Totals(r, t) => self.totals = Some((r, t)),
            }
            self.touch();
        }
        self.compute();
        any
    }

    fn sees_solid(&self) -> bool {
        match self.plan.big {
            Some(v) => v == View::Solid,
            None => self.plan.views.contains(&View::Solid),
        }
    }

    /// The segment whose surface is out of date.
    fn wants_solid(&self) -> Option<Id> {
        if !self.sees_solid() {
            return None;
        }
        let doc = self.doc();
        let old = |s: &&Segment| {
            let m = match &self.live {
                Some(l) if doc.active == Some(s.id) => l,
                _ => &s.mask,
            };
            match self.solids.get(&s.id) {
                Some(b) => !b.mask.changed(m).is_empty(),
                None => !m.is_empty(),
            }
        };
        if let Some(s) = doc.segments.iter().filter(|s| s.visible).find(old) {
            return Some(s.id);
        }
        (self.context != Context::None && !self.solids.contains_key(&CONTEXT)).then_some(CONTEXT)
    }

    fn wants_facts(&self) -> Option<Result<Id, u64>> {
        if self.stroke.is_some() || !self.earlier.is_empty() {
            return None;
        }
        let doc = self.doc();
        let old = |s: &&Segment| {
            let f = self.facts.get(&s.id);
            f.is_none_or(|f| !f.mask.changed(&s.mask).is_empty())
        };
        if let Some(s) = doc.current().filter(old) {
            return Some(Ok(s.id));
        }
        if let Some(s) = doc.segments.iter().find(old) {
            return Some(Ok(s.id));
        }
        let r = self.history.revision();
        (doc.segments.len() > 1 && self.totals.is_none_or(|t| t.0 != r)).then_some(Err(r))
    }

    /// Orders the next surface and the next measurement when their thread has nothing to do.
    pub fn compute(&mut self) {
        if self.solid.waiting() == 0
            && let Some(id) = self.wants_solid()
        {
            self.build(id);
        }
        if self.learn.waiting() == 0
            && let Some(want) = self.wants_facts()
        {
            let (source, doc) = (self.source.clone(), self.doc().clone());
            self.learn.queue(move |old| match want {
                Ok(id) => {
                    let mask = doc.get(id)?.mask.clone();
                    let g = &source.grid;
                    Some(Known::Facts(
                        id,
                        Box::new(Facts {
                            shape: measure::shape(&mask, g, old).ok()?,
                            values: measure::values(&mask, source.image(), old).ok()?,
                            sections: measure::sections(&mask, g, old).ok()?,
                            mask,
                        }),
                    ))
                }
                Err(revision) => {
                    let ids: Vec<Id> = doc.segments.iter().map(|s| s.id).collect();
                    let (all, twice) = doc.together(&ids);
                    let g = &source.grid;
                    Some(Known::Totals(
                        revision,
                        Totals {
                            union_mm3: measure::volume_mm3(&all, g),
                            shared_mm3: measure::volume_mm3(&twice, g),
                        },
                    ))
                }
            });
        }
    }

    fn build(&mut self, id: Id) {
        let source = self.source.clone();
        if id == CONTEXT {
            let border = match self.context {
                Context::Bone => 250.0,
                _ => border_of_body(self.kind, &self.range),
            };
            return self.solid.queue(move |old| {
                let g = &source.grid;
                let all = Block::whole(g.n());
                let mask = grow::threshold(source.image(), border, f64::INFINITY, all, old).ok()?;
                let surface = Surface::build(&mask, g, CONTEXT_TRIANGLES, old).ok()?;
                Some(Built {
                    id,
                    solid: Box::new(Solid {
                        mask,
                        surface,
                        fresh: None,
                        sent: false,
                    }),
                })
            });
        }
        let Some(s) = self.doc().get(id) else { return };
        let mask = match &self.live {
            Some(l) if self.doc().active == Some(id) => l.clone(),
            _ => s.mask.clone(),
        };
        let old = self
            .solids
            .get(&id)
            .map(|s| (s.mask.clone(), s.surface.clone()));
        self.solid.queue(move |stop| {
            let g = &source.grid;
            let (surface, fresh) = match old {
                Some((before, surface)) if surface.coarse == 1 && !before.is_empty() => {
                    let changed = before.changed(&mask);
                    let (s, keys) = surface.update(&mask, g, changed, stop).ok()?;
                    (s, Some(keys))
                }
                _ => (Surface::build(&mask, g, MOST_TRIANGLES, stop).ok()?, None),
            };
            Some(Built {
                id,
                solid: Box::new(Solid {
                    mask,
                    surface,
                    fresh,
                    sent: false,
                }),
            })
        });
    }

    pub fn set_context(&mut self, c: Context) {
        self.context = c;
        self.solids.remove(&CONTEXT);
        self.touch();
        self.compute();
    }

    // --- what is seen ---

    pub fn tone(&self) -> Tone {
        let color = self.current().map_or([255, 160, 40], |s| s.color);
        let (lo, hi) = self.options.threshold;
        Tone {
            window: self.window,
            invert: self.invert,
            range: (self.tool == Tool::Threshold).then_some((lo, hi, color)),
        }
    }

    /// Everything that lies over the gray picture of a slice.
    pub fn layers(&self, axis: usize, at: usize) -> Vec<Layer> {
        let mut out = Vec::new();
        let (doc, o) = (self.doc(), &self.options);
        let line = f32::from(u8::from(o.lines));
        if o.shown {
            for s in doc.segments.iter().filter(|s| s.visible) {
                let active = doc.active == Some(s.id);
                let mask = match &self.live {
                    Some(l) if active => l,
                    _ => &s.mask,
                };
                let open = Self::mark(s, axis, at)
                    .is_some_and(|m| m.origin == Origin::Interpolated && !m.accepted);
                out.push(Layer {
                    mask: mask.clone(),
                    color: s.color,
                    alpha: s.opacity * if active { 1.0 } else { 0.75 },
                    fill: if open { Fill::Striped } else { Fill::Plain },
                    line: line * if active { 2.0 } else { 1.2 },
                });
            }
        }
        let light = |c: [u8; 3]| c.map(|c| c / 2 + 127);
        let color = self.current().map_or([255, 160, 40], |s| s.color);
        if self.tool == Tool::Seeds {
            let mut marks = self.marks.clone();
            if let Some(k) = &self.stroke {
                let i = o.seed.min(2);
                for (j, m) in marks.iter_mut().enumerate() {
                    *m = if j == i && k.mode != Mode::Subtract {
                        m.or(&k.set)
                    } else {
                        m.minus(&k.set)
                    };
                }
            }
            for (mask, color) in marks.into_iter().zip(SEED_COLORS) {
                out.push(Layer {
                    mask,
                    color,
                    alpha: 0.75,
                    fill: Fill::Plain,
                    line: 1.0,
                });
            }
        }
        if let Some(m) = self.hover.as_ref().filter(|_| self.stroke.is_none()) {
            out.push(Layer {
                mask: m.clone(),
                color: light(color),
                alpha: o.preview,
                fill: Fill::Striped,
                line: 1.0,
            });
        }
        if let Some(p) = &self.proposal {
            for (mask, color, fill) in [
                (&p.answer.added, light(color), Fill::Striped),
                (&p.answer.removed, [255, 90, 60], Fill::Dotted),
            ] {
                out.push(Layer {
                    mask: mask.clone(),
                    color,
                    alpha: (o.preview + 0.2).min(1.0),
                    fill,
                    line: 1.5,
                });
            }
        }
        out
    }

    /// The place of a visible structure that a ray meets first.
    pub fn meet(&self, from: Vec3, dir: Vec3) -> Option<(Id, [usize; 3])> {
        let g = &self.source.grid;
        let n = g.n();
        let least = g.spacing().iter().copied().fold(f64::INFINITY, f64::min);
        let far: f64 = (0..3)
            .map(|a| g.step(a).length() * n[a] as f64)
            .sum::<f64>()
            * 2.0;
        let seen: Vec<&Segment> = self.doc().segments.iter().filter(|s| s.visible).collect();
        let clip = self.clips();
        let steps = (far / (least * 0.5)) as usize;
        (0..steps.min(200_000)).find_map(|i| {
            let at = from + dir * (i as f64 * least * 0.5);
            let v = g.voxel(at).map(f64::round);
            if (0..3).any(|a| v[a] < 0.0 || v[a] >= n[a] as f64) {
                return None;
            }
            let off = at - g.origin();
            if clip.iter().flatten().any(|(n, d)| n.dot(off) > *d) {
                return None;
            }
            let v = v.map(|c| c as usize);
            seen.iter().find(|s| s.mask.get(v)).map(|s| (s.id, v))
        })
    }

    /// Planes through the crosshair that cut the 3D view open.
    pub fn clips(&self) -> [Option<(Vec3, f64)>; 3] {
        let g = &self.source.grid;
        View::FLAT.map(|v| {
            let side = self.clip[v.index()];
            let axis = self.plane(v).axis;
            let [a, b] = contour::plane(axis);
            let c = g.step(a).cross(g.step(b));
            let mut normal = c / c.length();
            if normal.dot(g.step(axis)) < 0.0 {
                normal = -normal;
            }
            normal = normal * f64::from(side);
            let at = g.offset(self.cross.map(|c| c as f64));
            (side != 0).then(|| (normal, normal.dot(at)))
        })
    }

    /// Goes to the middle of the active segment.
    pub fn show_segment(&mut self) {
        let Some(s) = self.current().filter(|s| !s.mask.is_empty()) else {
            return;
        };
        let b = s.mask.bounds();
        self.go([0, 1, 2].map(|a| b.lo[a] + b.n[a] / 2));
    }
}

/// Marks of the structure, the background and other structures.
pub const SEED_COLORS: [[u8; 3]; 3] = [[230, 60, 60], [70, 130, 250], [70, 190, 90]];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineChange {
    /// Outwards by this many millimeters.
    Move(f64),
    Smooth,
}

/// The line as it is filled and drawn.
pub fn course(l: &Outline) -> Vec<Point> {
    if l.curved {
        contour::spline(&l.points, 0.5)
    } else {
        l.points.clone()
    }
}

/// Lines around voxels run the other way than lines around holes.
fn is_outer(p: &[Point]) -> bool {
    let one = contour::trace(&[0, 0, 0, 0, 1, 0, 0, 0, 0], [3, 3]);
    contour::doubled_area(p) * contour::doubled_area(&one[0]) >= 0.0
}

/// The line goes around a place.
fn winds(c: &[Point], p: Point) -> bool {
    let mut inside = false;
    for i in 0..c.len() {
        let (a, b) = (c[i], c[(i + 1) % c.len()]);
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            inside ^= x > p[0];
        }
    }
    inside
}

/// Between which points of a line a new one belongs.
fn place_on(l: &Outline, p: Point) -> usize {
    let n = l.points.len();
    (0..n)
        .map(|i| {
            // On a curve the stretch between two points bends away from their straight line.
            let (a, b) = (l.points[i], l.points[(i + 1) % n]);
            let along = (p[0] - a[0]).hypot(p[1] - a[1]) + (p[0] - b[0]).hypot(p[1] - b[1]);
            (along - (a[0] - b[0]).hypot(a[1] - b[1]), i + 1)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(0, |d| d.1)
}

/// Circle, ellipse and rectangle in true millimeters, whatever the shape of the voxels.
fn figure(
    g: &lean_volumetry::grid::Grid,
    tool: Tool,
    axis: usize,
    from: Point,
    to: Point,
    even: bool,
) -> Vec<Point> {
    let [u, v] = contour::plane(axis);
    let place = |p: Point| {
        let mut q = [0.0; 3];
        (q[u], q[v]) = (p[0], p[1]);
        g.offset(q)
    };
    let x = g.step(u) / g.step(u).length();
    let y = g.step(v) - x * g.step(v).dot(x);
    let y = y / y.length();
    let (a, b) = (place(from), place(to));
    let d = b - a;
    let (mut w, mut h) = (d.dot(x), d.dot(y));
    let back = |at: Vec3| {
        let q = g.voxel(g.origin() + at);
        [q[u], q[v]]
    };
    if tool == Tool::Circle {
        let r = d.length();
        return ring(|c, s| back(a + x * (r * c) + y * (r * s)));
    }
    if even {
        let side = w.abs().max(h.abs());
        (w, h) = (side.copysign(w), side.copysign(h));
    }
    if tool == Tool::Rectangle {
        return [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]
            .map(|(p, q)| back(a + x * p + y * q))
            .to_vec();
    }
    let m = a + x * (w / 2.0) + y * (h / 2.0);
    ring(|c, s| back(m + x * (w / 2.0 * c) + y * (h / 2.0 * s)))
}

fn ring(at: impl Fn(f64, f64) -> Point) -> Vec<Point> {
    (0..96)
        .map(|i| {
            let (s, c) = (f64::from(i) / 96.0 * std::f64::consts::TAU).sin_cos();
            at(c, s)
        })
        .collect()
}
