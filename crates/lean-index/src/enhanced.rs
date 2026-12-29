//! Which frames of an Enhanced object belong together. The rule order is written out in
//! `docs/ENHANCED.md`.
//!
//! A group is one spatial stack: one phase, one echo, one b-value and direction, one frame type.
//! Frames are split by the values they state. Dimension indices are ordinals only; they are used
//! where the frames state no value, and they never become millimetres, milliseconds or b-values.
//! File order, InstanceNumber and descriptions do not take part. Frames that still share a position
//! are kept and make the group ambiguous: it can be browsed, but gives no volume.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lean_dicom::{Enhanced, Record, TagId};
use lean_geometry::ImagePlane;

use crate::identity::{Collected, Interner, plane_close};
use crate::model::{
    Axis, AxisKind, AxisValue, COLOR_MARKED_GRAY, ClipHead, DuplicateState, GroupInfo, SourceId,
};

/// Frame `frame` (0-based) of an Enhanced object. The table is shared by all its frames and is
/// released when the scan ends.
#[derive(Debug, Clone)]
pub(crate) struct FrameSource {
    pub table: Arc<Enhanced>,
    pub frame: u32,
}

/// Frames of one group (item indexes, excluded copies included) and what is known about it.
pub(crate) type Grouped = (Vec<usize>, GroupInfo);

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Missing,
    Number(f64),
    Text(Arc<str>),
    Vector(Arc<str>, [f64; 3]),
}

impl Value {
    fn number(v: Option<f64>) -> Self {
        v.filter(|v| v.is_finite())
            .map_or(Self::Missing, Self::Number)
    }
    fn text(v: &Option<Arc<str>>) -> Self {
        v.clone().map_or(Self::Missing, Self::Text)
    }
    fn near(&self, other: &Self, tolerance: f64) -> bool {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => (a - b).abs() <= tolerance,
            (Self::Vector(k, a), Self::Vector(l, b)) => {
                k == l && a.iter().zip(b).all(|(a, b)| (a - b).abs() <= tolerance)
            }
            _ => self == other,
        }
    }
    fn order(&self, other: &Self) -> Ordering {
        let rank = |v: &Self| match v {
            Self::Number(_) => 0,
            Self::Text(_) => 1,
            Self::Vector(..) => 2,
            Self::Missing => 3,
        };
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Text(a), Self::Text(b)) => text_order(a, b),
            (Self::Vector(k, a), Self::Vector(l, b)) => k.cmp(l).then_with(|| {
                let pairs = a.iter().zip(b).map(|(a, b)| a.total_cmp(b));
                pairs.fold(Ordering::Equal, Ordering::then)
            }),
            _ => rank(self).cmp(&rank(other)),
        }
    }
}

/// Numbers by value, original images before derived ones, the rest by letter.
fn text_order(a: &str, b: &str) -> Ordering {
    let number = |s: &str| s.trim().parse::<u32>().ok();
    let derived = |s: &str| !s.starts_with("ORIGINAL");
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x.cmp(&y).then_with(|| a.cmp(b)),
        _ => derived(a).cmp(&derived(b)).then_with(|| a.cmp(b)),
    }
}

/// A number per member: equal numbers, equal value.
struct Split {
    of: Vec<u32>,
    values: Vec<Value>,
}

/// Values within `tolerance` of the first of their cluster are one. The numbering follows the
/// values, not the order of the frames.
fn split(values: Vec<Value>, tolerance: f64) -> Split {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|&a, &b| values[a].order(&values[b]));
    let mut distinct: Vec<Value> = Vec::new();
    let mut of = vec![0; values.len()];
    for i in order {
        // Vectors that are close need not be neighbours in the order: every cluster is looked at.
        let same = |v: &Value| v.near(&values[i], tolerance);
        let at = match (&values[i], distinct.last()) {
            (Value::Vector(..), _) => distinct.iter().position(same),
            (_, Some(last)) if same(last) => Some(distinct.len() - 1),
            _ => None,
        };
        of[i] = at.unwrap_or_else(|| {
            distinct.push(values[i].clone());
            distinct.len() - 1
        }) as u32;
    }
    Split {
        of,
        values: distinct,
    }
}

struct Member {
    item: usize,
    record: Record,
    /// Members with the same number lie at the same place.
    place: u32,
}

/// Position clusters. Frames without a plane are told apart by In-Stack Position, or not at all.
fn places(members: &mut [Member], items: &[Collected]) {
    let plane = |m: &Member| items[m.item].common.plane;
    let Some(reference) = members.iter().find_map(plane) else {
        for (i, m) in members.iter_mut().enumerate() {
            m.place = m.record.in_stack.unwrap_or(u32::MAX - i as u32);
        }
        return;
    };
    let height = |p: &ImagePlane| reference.normal().dot(p.origin() - reference.origin());
    let mut order: Vec<(f64, usize)> = Vec::new();
    for (i, m) in members.iter().enumerate() {
        if let Some(p) = plane(m) {
            order.push((height(&p), i));
        }
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    // Open clusters: those that can still be reached by the current height.
    let mut open: Vec<(f64, u32, ImagePlane)> = Vec::new();
    let mut next = 0u32;
    for (h, i) in order {
        let p = plane(&members[i]);
        open.retain(|c| h - c.0 <= lean_geometry::DUPLICATE_SLICE_THRESHOLD_MM);
        let known = open.iter().find(|c| plane_close(&Some(c.2), &p));
        members[i].place = match known {
            Some(c) => c.1,
            None => {
                next += 1;
                if let Some(p) = p {
                    open.push((h, next, p));
                }
                next
            }
        };
    }
    for (i, m) in members.iter_mut().enumerate() {
        if plane(m).is_none() {
            m.place = u32::MAX - i as u32;
        }
    }
}

/// The state of the splitting: `cell[i]` is the group of member `i`.
struct Cells {
    cell: Vec<u32>,
    places: Vec<u32>,
    axes: Vec<(AxisKind, Split)>,
}

impl Cells {
    fn refined(&self, of: &[u32]) -> Vec<u32> {
        let mut ids: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for (c, v) in self.cell.iter().zip(of) {
            ids.entry((*c, *v)).or_default();
        }
        ids.values_mut()
            .enumerate()
            .for_each(|(i, id)| *id = i as u32);
        self.cell
            .iter()
            .zip(of)
            .map(|(c, v)| ids[&(*c, *v)])
            .collect()
    }
    fn count(cell: &[u32]) -> usize {
        cell.iter().max().map_or(0, |m| *m as usize + 1)
    }
    /// Members that share group and place with an earlier one.
    fn collisions(&self, cell: &[u32]) -> usize {
        let mut seen: HashMap<(u32, u32), ()> = HashMap::new();
        let pairs = cell.iter().zip(&self.places);
        pairs
            .filter(|(c, p)| seen.insert((**c, **p), ()).is_some())
            .count()
    }
    fn crowded(&self) -> bool {
        self.collisions(&self.cell) > 0
    }
    /// Whether the split tells members of one group apart at all.
    fn refines(&self, of: &[u32]) -> bool {
        Self::count(&self.refined(of)) > Self::count(&self.cell)
    }
    /// A value of its own for every slice of a stack without repeated positions describes the
    /// slice; it does not separate stacks.
    fn numbers_slices(&self, of: &[u32]) -> bool {
        let fine = self.refined(of);
        !self.crowded() && self.cell.len() > 1 && Self::count(&fine) == self.cell.len()
    }
    fn apply(&mut self, kind: AxisKind, split: Split) {
        self.cell = self.refined(&split.of);
        self.axes.push((kind, split));
    }
    /// One value for every place of a group, and one place for every value.
    fn follows_place(&self, of: &[u32]) -> bool {
        let mut forward: HashMap<(u32, u32), u32> = HashMap::new();
        let mut back: HashMap<(u32, u32), u32> = HashMap::new();
        (0..of.len()).all(|i| {
            let (c, p, v) = (self.cell[i], self.places[i], of[i]);
            *forward.entry((c, p)).or_insert(v) == v && *back.entry((c, v)).or_insert(p) == p
        })
    }
    /// The k-th smallest value at every place, if every place of a group has the same number of
    /// different values. A trigger delay can differ from slice to slice within one phase.
    fn ranks(&self, values: &[Value]) -> Option<Vec<u32>> {
        let mut at: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
        for i in 0..values.len() {
            at.entry((self.cell[i], self.places[i]))
                .or_default()
                .push(i);
        }
        let mut of = vec![0; values.len()];
        let mut depth: HashMap<u32, usize> = HashMap::new();
        for ((c, _), mut all) in at {
            all.sort_by(|&a, &b| values[a].order(&values[b]));
            let numbers = all.iter().all(|&i| matches!(values[i], Value::Number(_)));
            let distinct = all
                .windows(2)
                .all(|w| !values[w[0]].near(&values[w[1]], 1e-6));
            if !numbers || !distinct || *depth.entry(c).or_insert(all.len()) != all.len() {
                return None;
            }
            all.iter().enumerate().for_each(|(k, &i)| of[i] = k as u32);
        }
        Some(of)
    }
}

/// What a Dimension Index Pointer stands for.
enum Meaning {
    /// Order along the stack; the positions already say it.
    Space,
    Known(AxisKind),
    /// Values that can differ from slice to slice within one stack.
    Weak(AxisKind),
    Unknown,
}

fn meaning(pointer: Option<TagId>) -> Meaning {
    let Some(TagId(g, e)) = pointer else {
        return Meaning::Unknown;
    };
    match (g, e) {
        (0x0020, 0x9057 | 0x0032 | 0x9113 | 0x9301 | 0x930E) => Meaning::Space,
        (0x0020, 0x9056 | 0x0037 | 0x9116) => Meaning::Known(AxisKind::Stack),
        (0x0020, 0x9128) => Meaning::Known(AxisKind::Phase),
        (0x0020, 0x930D | 0x9153 | 0x9241 | 0x9245 | 0x9255) => Meaning::Weak(AxisKind::Phase),
        (0x0018, 0x9074 | 0x9151) => Meaning::Weak(AxisKind::Acquisition),
        (0x0020, 0x9156) => Meaning::Weak(AxisKind::Acquisition),
        (0x0018, 0x9082) => Meaning::Known(AxisKind::Echo),
        (0x0018, 0x9087) => Meaning::Known(AxisKind::BValue),
        (0x0018, 0x9075 | 0x9076 | 0x9089) => Meaning::Known(AxisKind::Direction),
        (0x0018, 0x9090 | 0x9217) => Meaning::Known(AxisKind::Velocity),
        (0x0018, 0x9344) => Meaning::Known(AxisKind::Contrast),
        (0x0018, 0x937C) => Meaning::Known(AxisKind::Energy),
        (0x0018, 0x9079) => Meaning::Weak(AxisKind::Inversion),
        (0x0018, 0x1314) => Meaning::Weak(AxisKind::Flip),
        (0x0018, 0x0080) => Meaning::Weak(AxisKind::Repetition),
        (0x0018, 0x0060) => Meaning::Weak(AxisKind::Voltage),
        (0x0008, 0x9007) => Meaning::Known(AxisKind::FrameType),
        (0x0008, 0x9208) => Meaning::Known(AxisKind::Component),
        _ => Meaning::Unknown,
    }
}

fn direction(r: &Record) -> Value {
    let Some(d) = &r.diffusion else {
        return Value::Missing;
    };
    let kind: Arc<str> = d.directionality.clone().unwrap_or_else(|| Arc::from(""));
    match (d.direction, d.matrix) {
        // The sign is kept: opposite gradients are different acquisitions.
        (Some(v), _) => Value::Vector(kind, v),
        // Without a direction the matrix tells acquisitions apart; its text is only a key.
        (None, Some(m)) => Value::Text(Arc::from(m.map(|v| format!("{v:.3}")).join(" "))),
        _ if kind.is_empty() => Value::Missing,
        _ => Value::Text(kind),
    }
}

fn frame_type(r: &Record) -> Value {
    let joined = r.frame_type.as_deref().map(|t| {
        let parts: Vec<String> = t
            .split('\\')
            .map(|p| p.trim().to_ascii_uppercase())
            .collect();
        Arc::from(parts.join("\\"))
    });
    Value::text(&joined)
}

type Key = (AxisKind, f64, fn(&Record) -> Value);

/// Values that always separate stacks.
const STRONG: [Key; 9] = [
    (AxisKind::Stack, 0.0, |r| Value::text(&r.stack_id)),
    (
        AxisKind::Spacing,
        lean_geometry::PIXEL_SPACING_TOLERANCE,
        |r| match (r.spacing, r.geometry_broken()) {
            (Some([a, b]), false) => Value::Vector(Arc::from(""), [a, b, 0.0]),
            _ => Value::Missing,
        },
    ),
    (AxisKind::FrameType, 0.0, frame_type),
    (AxisKind::Component, 0.0, |r| Value::text(&r.complex)),
    (AxisKind::Echo, crate::model::ECHO_TIME_TOLERANCE_MS, |r| {
        Value::number(r.echo_time)
    }),
    (AxisKind::BValue, 1e-3, |r| {
        Value::number(r.diffusion.as_ref().and_then(|d| d.b))
    }),
    (AxisKind::Direction, 1e-3, direction),
    (AxisKind::Velocity, 1e-3, |r| {
        let v = r.velocity.as_deref();
        v.map_or(Value::Missing, |(d, max)| {
            let max = max.map(|m| format!("{m}")).unwrap_or_default();
            Value::Vector(Arc::from(max), *d)
        })
    }),
    (AxisKind::Energy, 1e-3, |r| Value::number(r.energy)),
];

/// Values that can also differ between the slices of one stack: they separate frames only where
/// several frames share a position. `true`: the order at one position is enough.
const WEAK: [(Key, bool); 10] = [
    (
        (AxisKind::Phase, 1e-3, |r| Value::number(r.time_offset)),
        true,
    ),
    (
        (AxisKind::Phase, 1e-3, |r| Value::number(r.cardiac_delay)),
        true,
    ),
    (
        (AxisKind::Phase, 1e-3, |r| Value::number(r.cardiac_percent)),
        true,
    ),
    (
        (AxisKind::Phase, 1e-3, |r| {
            Value::number(r.respiratory_percent)
        }),
        true,
    ),
    (
        (AxisKind::Phase, 1e-3, |r| {
            Value::number(r.respiratory_delay)
        }),
        true,
    ),
    (
        (AxisKind::Inversion, 1e-3, |r| match *r.inversion {
            [] => Value::Missing,
            [t] => Value::Number(t),
            ref all => Value::Text(Arc::from(format!("{all:?}"))),
        }),
        false,
    ),
    ((AxisKind::Flip, 1e-3, |r| Value::number(r.flip)), false),
    ((AxisKind::Repetition, 1e-3, |r| Value::number(r.tr)), false),
    ((AxisKind::Voltage, 1e-3, |r| Value::number(r.kvp)), false),
    (
        (AxisKind::Acquisition, 0.0, |r| {
            Value::text(&r.acquisition_time)
        }),
        false,
    ),
];

/// Splits the frames of one object. A reason in the result: no group of it gives a volume.
fn separate(members: &mut [Member], items: &[Collected]) -> (Cells, Option<&'static str>) {
    places(members, items);
    let mut cells = Cells {
        cell: vec![0; members.len()],
        places: members.iter().map(|m| m.place).collect(),
        axes: Vec::new(),
    };
    let mut refused = None;
    let read = |key: fn(&Record) -> Value| -> Vec<Value> {
        members.iter().map(|m| key(&m.record)).collect()
    };
    for (kind, tolerance, key) in STRONG {
        let s = split(read(key), tolerance);
        if cells.refines(&s.of) && !cells.numbers_slices(&s.of) {
            cells.apply(kind, s);
        }
    }
    let index = |r: &Record| Value::number(r.temporal_index.map(f64::from));
    let s = split(read(index), 0.0);
    if cells.refines(&s.of) && !cells.numbers_slices(&s.of) {
        cells.apply(AxisKind::Phase, s);
    }
    let s = split(read(|r| Value::text(&r.contrast_phase)), 0.0);
    if cells.refines(&s.of) && !cells.numbers_slices(&s.of) {
        cells.apply(AxisKind::Contrast, s);
    }

    let table = &items[members[0].item].common.enhanced;
    let table = table.as_ref().map(|e| e.table.clone());
    let declared = table.as_ref().map_or(&[][..], |t| &t.dimensions);
    let n = members[0].record.index_values.len();
    let fits = members.iter().all(|m| m.record.index_values.len() == n);
    if !fits || table.as_ref().is_some_and(|t| t.dimensions_unreadable) {
        refused = Some("the dimension indices of this object cannot be read");
    } else if n > 0 {
        // Indices that no declaration explains are unknown dimensions, not nothing.
        let pointer = |d: usize| declared.get(d).filter(|_| declared.len() == n)?.pointer;
        let mut weak = Vec::new();
        for d in 0..n {
            let ordinal = |m: &Member| Value::Number(m.record.index_values[d].into());
            let s = split(members.iter().map(ordinal).collect(), 0.0);
            if !cells.refines(&s.of) {
                continue;
            }
            match meaning(pointer(d)) {
                Meaning::Space => {}
                Meaning::Known(kind) => {
                    if !cells.numbers_slices(&s.of) {
                        cells.apply(kind, s);
                    }
                }
                Meaning::Weak(kind) => weak.push((kind, s)),
                Meaning::Unknown => {
                    if !cells.follows_place(&s.of) {
                        cells.apply(AxisKind::Unknown, s);
                        refused = Some("frames differ in a dimension that is not supported");
                    }
                }
            }
        }
        for (kind, s) in weak {
            if cells.collisions(&cells.refined(&s.of)) < cells.collisions(&cells.cell) {
                cells.apply(kind, s);
            }
        }
    }
    for ((kind, tolerance, key), by_order) in WEAK {
        if !cells.crowded() {
            break;
        }
        let values = read(key);
        let exact = split(values.clone(), tolerance);
        let left = cells.collisions(&cells.refined(&exact.of));
        let before = cells.collisions(&cells.cell);
        // One value per phase for all slices, or the order of the values at every position.
        let whole = left == 0 && {
            let groups = Cells::count(&cells.refined(&exact.of));
            groups * places_per_group(&cells) == cells.cell.len()
        };
        if by_order
            && !whole
            && before > 0
            && let Some(of) = cells.ranks(&values)
        {
            let n = of.iter().max().map_or(0, |m| m + 1);
            let values = (1..=n).map(|k| Value::Number(k.into())).collect();
            cells.apply(kind, Split { of, values });
        } else if left < before {
            cells.apply(kind, exact);
        }
    }
    (cells, refused)
}

/// Different places in the largest group.
fn places_per_group(cells: &Cells) -> usize {
    let mut all: BTreeMap<u32, std::collections::BTreeSet<u32>> = BTreeMap::new();
    for (c, p) in cells.cell.iter().zip(&cells.places) {
        all.entry(*c).or_default().insert(*p);
    }
    all.values()
        .map(std::collections::BTreeSet::len)
        .max()
        .unwrap_or(0)
}

fn short(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn axis_text(kind: AxisKind, value: &Value, place: usize) -> String {
    let unit = match kind {
        AxisKind::Echo | AxisKind::Inversion | AxisKind::Repetition => " ms",
        AxisKind::Voltage => " kV",
        AxisKind::Energy => " keV",
        AxisKind::Flip => "°",
        _ => "",
    };
    match value {
        Value::Missing => "not stated".to_owned(),
        Value::Number(v) => format!("{}{unit}", short(*v)),
        Value::Text(t) if kind == AxisKind::FrameType => t.replace('\\', " "),
        Value::Text(t) => t.to_string(),
        Value::Vector(_, [a, b, _]) if kind == AxisKind::Spacing => {
            format!("{} × {} mm", short(*a), short(*b))
        }
        Value::Vector(_, v) => {
            format!("{} ({:.2}, {:.2}, {:.2})", place + 1, v[0], v[1], v[2])
        }
    }
}

/// Time of a frame in milliseconds, with the reason why it is one. Values of different kinds are
/// not compared with each other.
fn moment(items: &[Collected], m: &Member) -> [Option<f64>; 3] {
    let c = &items[m.item].common;
    [
        m.record.time_offset.map(|s| s * 1000.0),
        m.record.cardiac_delay,
        c.acquired
            .filter(|a| a.source == 0)
            .map(|a| a.date.unwrap_or(0) as f64 * 86_400_000.0 + a.seconds * 1000.0),
    ]
}

fn finish(
    object: u32,
    items: &[Collected],
    members: &[Member],
    cells: Cells,
    refused: Option<&'static str>,
    frames: u32,
) -> Vec<Grouped> {
    let head = &items[members[0].item].common;
    let head = ClipHead {
        series_number: head.series_number,
        description: head.description.clone(),
        protocol: head.protocol.clone(),
    };
    let axes: Arc<[Axis]> = cells
        .axes
        .iter()
        .map(|(kind, split)| Axis {
            kind: *kind,
            values: split
                .values
                .iter()
                .enumerate()
                .map(|(v, value)| {
                    let mine = || (0..members.len()).filter(|&i| split.of[i] == v as u32);
                    // Directions are numbered among themselves.
                    let vectors = |v: &&Value| matches!(v, Value::Vector(..));
                    let place = split.values[..v].iter().filter(vectors).count();
                    let mut text = axis_text(*kind, value, place);
                    let mut time_ms = None;
                    if *kind == AxisKind::Phase {
                        // A contrast phase that is the same for the whole time point names it.
                        let mut names = mine().map(|i| &members[i].record.contrast_phase);
                        if let Some(Some(first)) = names.next()
                            && names.all(|n| n.as_ref() == Some(first))
                        {
                            text = format!("{text} · {first}");
                        }
                        // The earliest frame of the time point; only if all its frames say when.
                        time_ms = (0..3).find_map(|source| {
                            let all: Option<Vec<f64>> =
                                mine().map(|i| moment(items, &members[i])[source]).collect();
                            all?.into_iter().min_by(f64::total_cmp).map(|t| (source, t))
                        });
                    }
                    AxisValue { text, time_ms }
                })
                .collect(),
        })
        .collect();
    let mut groups: BTreeMap<Vec<u16>, Vec<usize>> = BTreeMap::new();
    for i in 0..members.len() {
        let at = cells.axes.iter().map(|(_, s)| s.of[i] as u16).collect();
        groups.entry(at).or_default().push(i);
    }
    let whole =
        |f: &dyn Fn(&Record) -> bool, all: &[usize]| all.iter().any(|&i| f(&members[i].record));
    groups
        .into_iter()
        .map(|(at, all)| {
            let refused = refused.or_else(|| {
                if whole(&|r| r.grouping_broken(), &all) {
                    Some("functional groups of this object contradict each other")
                } else if whole(&|r| r.distorted(), &all) {
                    Some("the frames are marked as geometrically distorted")
                } else {
                    None
                }
            });
            let table = |i: &usize| items[members[*i].item].common.enhanced.as_ref();
            let info = GroupInfo {
                object,
                head: head.clone(),
                axes: axes.clone(),
                at: at.into(),
                refused,
                note: all
                    .iter()
                    .any(|&i| {
                        let table = items[members[i].item].common.enhanced.as_ref();
                        table.is_some_and(|e| e.table.kind == lean_dicom::EnhancedKind::MrColor)
                            && members[i].record.presentation.as_deref().map(str::trim)
                                == Some("MONOCHROME")
                    })
                    .then_some(COLOR_MARKED_GRAY),
                real_world_mapping: all
                    .iter()
                    .filter_map(table)
                    .any(|e| e.table.real_world_mapping),
                object_frames: frames,
            };
            let mut all = all;
            // Without planes, In-Stack Position is the only order the object gives.
            if all.iter().all(|&i| members[i].record.in_stack.is_some()) {
                all.sort_by_key(|&i| members[i].record.in_stack);
            }
            (all.into_iter().map(|i| members[i].item).collect(), info)
        })
        .collect()
}

/// Logical place of a frame in its object: parts of a concatenation follow each other.
fn logical(c: &Collected) -> u32 {
    c.common.enhanced.as_ref().map_or(0, |e| {
        let first = e.table.concatenation.as_ref().and_then(|c| c.first_frame);
        first.unwrap_or(0).saturating_add(e.frame)
    })
}

/// Whether the files are all parts of one object, none missing and none twice. The error says what
/// is wrong; `true` with it: the frames do not overlap, they may be shown together.
fn whole(items: &[Collected], files: &[Vec<usize>]) -> Result<(), (&'static str, bool)> {
    let head = |f: &Vec<usize>| {
        let c = &items[f[0]];
        let e = c.common.enhanced.as_ref()?;
        Some((c, e.table.clone(), e.table.concatenation.clone()?))
    };
    let parts: Option<Vec<_>> = files.iter().map(head).collect();
    let mut parts = parts.ok_or(("the parts of this object cannot be read", false))?;
    let bad = ("the parts of this object do not fit together", false);
    let mut order: Vec<(u32, u32, u32)> = Vec::new();
    for (f, (_, _, c)) in files.iter().zip(&parts) {
        let (Some(n), Some(first)) = (c.number, c.first_frame) else {
            return Err(bad);
        };
        order.push((n, first, f.len() as u32));
    }
    order.sort_unstable();
    parts.sort_by_key(|p| p.2.number);
    let (a, table, c) = &parts[0];
    let same = parts.iter().all(|(b, t, d)| {
        let (x, y) = (&a.common, &b.common);
        (
            x.rows,
            x.columns,
            x.bits_stored,
            x.pixel_representation,
            x.photometric,
        ) == (
            y.rows,
            y.columns,
            y.bits_stored,
            y.pixel_representation,
            y.photometric,
        ) && a.ids.sop_class == b.ids.sop_class
            && a.ids.frame_ref == b.ids.frame_ref
            && t.dimensions == table.dimensions
            && (d.parts, d.total_frames, &d.source) == (c.parts, c.total_frames, &c.source)
    });
    let apart = order
        .windows(2)
        .all(|w| w[1].0 > w[0].0 && w[1].1 >= w[0].1.saturating_add(w[0].2));
    if !same || !apart {
        return Err(bad);
    }
    let gapless = order[0].1 == 0
        && order[0].0 == 1
        && order
            .windows(2)
            .all(|w| w[1].1 == w[0].1 + w[0].2 && w[1].0 == w[0].0 + 1);
    let frames: u32 = order.iter().map(|o| o.2).sum();
    let count = files.len() as u32;
    // At least one of the two totals has to say that nothing is missing at the end.
    let ends = match (c.parts, c.total_frames) {
        (None, None) => false,
        (parts, total) => parts.is_none_or(|p| p == count) && total.is_none_or(|t| t == frames),
    };
    if gapless && ends {
        Ok(())
    } else {
        Err(("parts of this object are missing", true))
    }
}

/// Key of single-frame objects that can form one stack, as with classic images. The rest of the
/// signature is left to the splitting.
fn pool<'a>(c: &'a Collected, names: &'a Interner) -> impl Ord + use<'a> {
    let x = &c.common;
    (
        names.get_opt(c.ids.sop_class),
        names.get_opt(c.ids.modality),
        names.get_opt(c.ids.frame_ref),
        (x.rows, x.columns, x.photometric),
        (x.bits_allocated, x.bits_stored, x.pixel_representation),
        x.decodable,
    )
}

/// Groups of all Enhanced frames of one series.
pub(crate) fn groups(
    items: &[Collected],
    states: &[DuplicateState],
    names: &Interner,
    members: Vec<usize>,
    next_object: &mut u32,
) -> Vec<Grouped> {
    // Files, in item order. Copies wait until their original has found its group.
    let mut files: BTreeMap<SourceId, Vec<usize>> = BTreeMap::new();
    for i in members {
        files.entry(items[i].source).or_default().push(i);
    }
    let mut copies: BTreeMap<SourceId, Vec<Vec<usize>>> = BTreeMap::new();
    let present: Vec<SourceId> = files.keys().copied().collect();
    files.retain(|_, f| match states[f[0]] {
        DuplicateState::ProbableDuplicate { of } | DuplicateState::DuplicateSource { of }
            if present.contains(&of) =>
        {
            copies.entry(of).or_default().push(std::mem::take(f));
            false
        }
        _ => true,
    });

    let mut objects: Vec<(Vec<Vec<usize>>, Option<&'static str>)> = Vec::new();
    let mut pooled: Vec<Vec<usize>> = Vec::new();
    let mut parts: BTreeMap<Box<str>, Vec<Vec<usize>>> = BTreeMap::new();
    for f in files.into_values() {
        let table = items[f[0]].common.enhanced.as_ref().map(|e| &e.table);
        match table.and_then(|t| t.concatenation.as_ref()) {
            Some(c) => parts.entry(c.uid.clone()).or_default().push(f),
            None if items[f[0]].common.object_frames == 1 => pooled.push(f),
            None => objects.push((vec![f], None)),
        }
    }
    for mut files in parts.into_values() {
        files.sort_by_key(|f| (logical(&items[f[0]]), f[0]));
        match whole(items, &files) {
            Ok(()) => objects.push((files, None)),
            Err((why, true)) => objects.push((files, Some(why))),
            Err((why, false)) => {
                objects.extend(files.into_iter().map(|f| (vec![f], Some(why))));
            }
        }
    }
    pooled.sort_by(|a, b| {
        let (x, y) = (&items[a[0]], &items[b[0]]);
        pool(x, names).cmp(&pool(y, names)).then_with(|| {
            (x.common.instance_number, x.common.sop.as_deref())
                .cmp(&(y.common.instance_number, y.common.sop.as_deref()))
        })
    });
    for run in pooled.chunk_by(|a, b| {
        pool(&items[a[0]], names).cmp(&pool(&items[b[0]], names)) == Ordering::Equal
    }) {
        objects.push((run.to_vec(), None));
    }

    let mut out = Vec::new();
    for (files, joined) in objects {
        let mut members: Vec<Member> = files
            .iter()
            .flatten()
            .filter_map(|&item| {
                let e = items[item].common.enhanced.as_ref()?;
                Some(Member {
                    item,
                    record: e.table.frame(e.frame),
                    place: 0,
                })
            })
            .collect();
        let frames = members.len() as u32;
        let (cells, refused) = separate(&mut members, items);
        let object = *next_object;
        *next_object += 1;
        let mut made = finish(object, items, &members, cells, joined.or(refused), frames);
        for f in &files {
            for copy in copies.remove(&items[f[0]].source).into_iter().flatten() {
                for (original, twin) in f.iter().zip(copy) {
                    if let Some(g) = made.iter_mut().find(|g| g.0.contains(original)) {
                        g.0.push(twin);
                    }
                }
            }
        }
        out.extend(made);
    }
    out
}
