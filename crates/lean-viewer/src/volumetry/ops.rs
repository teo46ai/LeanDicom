//! Commands on a segment that are computed as a whole: automatic segmentation, changes of shape,
//! interpolation, cutting. Every one of them takes a document and gives a new one; until the user
//! agrees, the result is only shown.

use std::sync::Arc;

use lean_volume::Volume;
use lean_volumetry::contour::{self, Point};
use lean_volumetry::doc::{Change, Document, Effect, Id, Mark, Mode, Origin, Overlap, Refusal};
use lean_volumetry::edit::{self, Level};
use lean_volumetry::grid::{Block, Grid};
use lean_volumetry::grow::{self, Limits};
use lean_volumetry::image::Image;
use lean_volumetry::mask::Mask;
use lean_volumetry::seeds::Growth;
use lean_volumetry::{Cancel, Cancelled, interpolate};

/// The volume that is worked on. It is the one of the other windows; nothing is copied.
pub struct Source {
    pub volume: Arc<Volume>,
    pub grid: Grid,
}

impl Source {
    pub fn new(volume: Arc<Volume>) -> Self {
        let grid = Grid::from(volume.geometry());
        Self { volume, grid }
    }
    pub fn image(&self) -> Image<'_> {
        Image::from(&*self.volume)
    }
}

/// Which voxels a command may change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// The slice of the active view.
    Slice,
    /// Slices of the active view, first and last.
    Range(usize, usize),
    #[default]
    Volume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inside {
    Remove,
    Keep,
    /// The part becomes a segment of its own.
    Separate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Together {
    Union,
    Subtract,
    Intersect,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Threshold {
        lo: f64,
        hi: f64,
    },
    Grow {
        plus: Vec<[usize; 3]>,
        minus: Vec<[usize; 3]>,
        limits: Limits,
    },
    /// Marks of the structure, the background and other structures.
    Seeds {
        marks: Box<[Mask; 3]>,
        edge: f64,
        margin_mm: f64,
    },
    /// The empty region around a voxel, within one slice.
    Bucket([usize; 3]),
    Largest,
    KeepPart([usize; 3]),
    DropPart([usize; 3]),
    Islands {
        mm3: f64,
    },
    Split,
    Holes {
        mm3: Option<f64>,
    },
    Leaks {
        mm: f64,
    },
    Smooth {
        mm: f64,
        keep_volume: bool,
    },
    Expand {
        mm: f64,
    },
    Shrink {
        mm: f64,
    },
    Open {
        mm: f64,
    },
    Close {
        mm: f64,
    },
    /// Moves the border to the nearest edge of the picture, at most this far.
    Refine {
        mm: f64,
    },
    Invert,
    Clear,
    With {
        other: Id,
        how: Together,
    },
    Interpolate,
    Cut {
        line: Vec<Point>,
        inside: Inside,
    },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Threshold { .. } => "Threshold",
            Self::Grow { .. } => "Region Growing",
            Self::Seeds { .. } => "Grow from Seeds",
            Self::Bucket(_) => "Fill",
            Self::Largest => "Keep Largest Part",
            Self::KeepPart(_) => "Keep Selected Part",
            Self::DropPart(_) => "Remove Selected Part",
            Self::Islands { .. } => "Remove Small Islands",
            Self::Split => "Split into Parts",
            Self::Holes { .. } => "Fill Holes",
            Self::Leaks { .. } => "Remove Leakage",
            Self::Smooth {
                keep_volume: true, ..
            } => "Smooth",
            Self::Smooth { .. } => "Median Smoothing",
            Self::Expand { .. } => "Expand",
            Self::Shrink { .. } => "Shrink",
            Self::Open { .. } => "Opening",
            Self::Close { .. } => "Closing",
            Self::Refine { .. } => "Refine Border",
            Self::Invert => "Invert",
            Self::Clear => "Clear",
            Self::With {
                how: Together::Union,
                ..
            } => "Union",
            Self::With {
                how: Together::Subtract,
                ..
            } => "Subtract Segment",
            Self::With {
                how: Together::Intersect,
                ..
            } => "Intersect",
            Self::Interpolate => "Interpolate Slices",
            Self::Cut {
                inside: Inside::Remove,
                ..
            } => "Cut Inside",
            Self::Cut {
                inside: Inside::Keep,
                ..
            } => "Keep Inside",
            Self::Cut { .. } => "Separate Inside",
        }
    }
}

/// A command with everything it needs.
#[derive(Clone)]
pub struct Order {
    pub op: Op,
    pub id: Id,
    /// The axis across which the active view shows slices, and the slice.
    pub axis: usize,
    pub at: usize,
    pub scope: Scope,
    /// Every slice on its own.
    pub flat: bool,
    pub mode: Mode,
    pub overlap: Overlap,
}

pub struct Answer {
    pub doc: Document,
    pub added: Mask,
    pub removed: Mask,
    pub note: String,
    /// The accepted values of a region growing.
    pub range: Option<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    Cancelled,
    Say(String),
}

impl From<Cancelled> for Fail {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<Refusal> for Fail {
    fn from(r: Refusal) -> Self {
        Self::Say(
            match r {
                Refusal::Locked => "The segment is locked. Unlock it to change it.",
                Refusal::Missing => "The segment is no longer there.",
            }
            .into(),
        )
    }
}

fn say<T>(text: &str) -> Result<T, Fail> {
    Err(Fail::Say(text.into()))
}

pub fn block(n: [usize; 3], axis: usize, at: usize, scope: Scope) -> Block {
    match scope {
        Scope::Volume => Block::whole(n),
        Scope::Slice => contour::slice(n, axis, at),
        Scope::Range(a, b) => {
            let last = n[axis] - 1;
            let (a, b) = (a.min(b).min(last), a.max(b).min(last));
            let mut out = Block::whole(n);
            out.lo[axis] = a;
            out.n[axis] = b - a + 1;
            out
        }
    }
}

/// The voxels inside a line on one slice, through all slices of a block.
pub fn prism(n: [usize; 3], axis: usize, line: &[Point], b: Block) -> Mask {
    let [u, v] = contour::plane(axis);
    let set = contour::fill(line, [n[u], n[v]]);
    let one = Mask::from_bytes(n, contour::slice(n, axis, b.lo[axis]), &set);
    let area = one.bounds();
    if area.is_empty() {
        return one;
    }
    // One byte for each voxel of the box around the line, the same in every slice.
    let mut all = area;
    all.n[axis] = b.n[axis];
    let flat = one.read(area);
    let bytes: Vec<u8> = (0..all.len())
        .map(|i| {
            let mut p = all.place(i);
            p[axis] = area.lo[axis];
            flat[area.index(p)]
        })
        .collect();
    Mask::from_bytes(n, all, &bytes)
}

pub fn run(s: &Source, doc: &Document, o: &Order, c: Cancel<'_>) -> Result<Answer, Fail> {
    let g = &s.grid;
    let n = g.n();
    let seg = doc.get(o.id).ok_or(Refusal::Missing)?;
    if seg.locked {
        return Err(Refusal::Locked.into());
    }
    let old = doc.clone();
    let mut new = doc.clone();
    let scope = block(n, o.axis, o.at, o.scope);
    let flat = (o.flat || o.scope == Scope::Slice).then_some(o.axis);
    let m = &seg.mask;
    // What a change of shape looks at. Slices on their own need nothing outside of the scope.
    let part = match flat {
        Some(_) => m.within(scope),
        None => m.clone(),
    };
    if m.is_empty()
        && !matches!(
            o.op,
            Op::Threshold { .. }
                | Op::Grow { .. }
                | Op::Seeds { .. }
                | Op::Invert
                | Op::With { .. }
        )
    {
        return say("The segment is empty.");
    }
    let mut note = String::new();
    let mut range = None;
    let auto = |voxels: &Mask, new: &mut Document, origin: Origin| {
        new.apply(
            o.id,
            &Change {
                voxels,
                mode: o.mode,
                overlap: o.overlap,
                origin,
                scope: Some(scope),
                slice: None,
            },
        )
    };
    let shape = |out: &Mask, new: &mut Document| reshape(new, o.id, out, scope, o.overlap);
    let effect = match &o.op {
        Op::Threshold { lo, hi } => {
            let found = grow::threshold(s.image(), *lo, *hi, scope, c)?;
            if found.is_empty() {
                return say("No voxel in the scope lies in this range.");
            }
            auto(&found, &mut new, Origin::Automatic)?
        }
        Op::Grow {
            plus,
            minus,
            limits,
        } => {
            let mut limits = *limits;
            limits.flat = flat;
            let stop = Mask::full(n).without(scope);
            let stop = stop.or(&seg.veto).or(&doc.protected(o.id, o.overlap));
            let Some(found) = grow::grow(s.image(), g, plus, limits, Some(&stop), c)? else {
                return say("Nothing can grow from here: the place is padding, locked or taken.");
            };
            let mut mask = found.mask;
            if !minus.is_empty() && !mask.is_empty() {
                mask = compete(s, &mask, plus, minus, limits.edge, flat, c)?;
            } else {
                // Single voxels that noise put outside of the range.
                let specks = NOISE_HOLE * g.voxel_mm3(n[2] / 2);
                mask = lean_volumetry::edit::fill_holes(&mask, g, Some(specks), flat, c)?;
            }
            range = Some(found.range);
            if found.at_limit {
                note = "It reached the greatest distance: check for leakage.".into();
            }
            auto(&mask, &mut new, Origin::Automatic)?
        }
        Op::Seeds {
            marks,
            edge,
            margin_mm,
        } => {
            let (found, cut) = seeds(s, doc, o, marks, *edge, *margin_mm, scope, flat, c)?;
            if cut {
                note = "It ends at the border of the region that was looked at: raise “Margin”."
                    .into();
            }
            auto(&found, &mut new, Origin::Automatic)?
        }
        Op::Bucket(p) => {
            let found = bucket(m, o.axis, *p)?;
            new.apply(
                o.id,
                &Change {
                    voxels: &found,
                    mode: Mode::Add,
                    overlap: o.overlap,
                    origin: Origin::Manual,
                    scope: None,
                    slice: Some((o.axis as u8, p[o.axis] as u32)),
                },
            )?
        }
        Op::Largest => shape(&edit::choose(&part, g, flat, c, |i, _| i == 0)?, &mut new)?,
        Op::KeepPart(at) | Op::DropPart(at) => {
            let Some(one) = edit::part_at(&part.within(scope), g, *at, 3, c)? else {
                return say("There is no part of the segment at this place.");
            };
            let out = if matches!(o.op, Op::KeepPart(_)) {
                one
            } else {
                m.minus(&one)
            };
            shape(&out, &mut new)?
        }
        Op::Islands { mm3 } => {
            let out = edit::choose(&part, g, flat, c, |i, p| i == 0 || p.mm3 >= *mm3)?;
            shape(&out, &mut new)?
        }
        Op::Split => {
            let parts = edit::split(m, g, c)?;
            if parts.len() < 2 {
                return say("The segment does not fall into parts that can be told apart.");
            }
            note = format!("{} parts", parts.len());
            let name = seg.name.clone();
            let mut all = Effect::default();
            for (i, p) in parts.iter().enumerate().skip(1) {
                let id = new.duplicate(o.id)?;
                let e = reshape(&mut new, id, p, Block::whole(n), Overlap::Allow)?;
                all.changed = all.changed.union(&e.changed);
                if let Some(s) = new.get_mut(id) {
                    s.name = format!("{name} {}", i + 1);
                    s.color = lean_volumetry::doc::COLORS
                        [(id as usize - 1) % lean_volumetry::doc::COLORS.len()];
                }
            }
            let e = reshape(&mut new, o.id, &parts[0], Block::whole(n), Overlap::Allow)?;
            new.active = Some(o.id);
            Effect {
                changed: all.changed.union(&e.changed),
                ..e
            }
        }
        Op::Holes { mm3 } => shape(&edit::fill_holes(&part, g, *mm3, flat, c)?, &mut new)?,
        Op::Leaks { mm } => shape(&edit::cut_leaks(m, g, *mm, None, c)?, &mut new)?,
        Op::Smooth { mm, keep_volume } => {
            let level = if *keep_volume {
                Level::KeepVolume
            } else {
                Level::Half
            };
            shape(&edit::smooth(&part, g, *mm, level, flat, c)?, &mut new)?
        }
        Op::Expand { mm } => shape(&edit::expand(&part, g, *mm, flat, c)?, &mut new)?,
        Op::Shrink { mm } => shape(&edit::shrink(&part, g, *mm, flat, c)?, &mut new)?,
        Op::Open { mm } => shape(&edit::open(&part, g, *mm, flat, c)?, &mut new)?,
        Op::Close { mm } => shape(&edit::close(&part, g, *mm, flat, c)?, &mut new)?,
        Op::Refine { mm } => shape(&refine(s, &part, *mm, flat, c)?, &mut new)?,
        Op::Invert => shape(&m.inverted().within(scope), &mut new)?,
        Op::Clear => {
            let e = shape(&Mask::new(n), &mut new)?;
            if let Some(s) = new.get_mut(o.id) {
                // The next result starts without old corrections.
                (s.keep, s.veto) = (
                    s.keep.minus(&removed_in(n, scope)),
                    s.veto.minus(&removed_in(n, scope)),
                );
            }
            e
        }
        Op::With { other, how } => {
            let b = &doc.get(*other).ok_or(Refusal::Missing)?.mask;
            let out = match how {
                Together::Union => m.or(b),
                Together::Subtract => m.minus(b),
                Together::Intersect => m.and(b),
            };
            // Both segments may have the voxels afterwards: that is what was asked for.
            reshape(&mut new, o.id, &out, scope, Overlap::Allow)?
        }
        Op::Interpolate => {
            let (e, text) = between(s, &mut new, o, c)?;
            note = text;
            e
        }
        Op::Cut { line, inside } => {
            let cut = prism(n, o.axis, line, scope).and(m);
            if cut.is_empty() {
                return say("The line does not go around any voxel of the segment.");
            }
            let hand = |voxels: &Mask, new: &mut Document| {
                new.apply(
                    o.id,
                    &Change {
                        voxels,
                        mode: Mode::Subtract,
                        overlap: o.overlap,
                        origin: Origin::Manual,
                        scope: None,
                        slice: None,
                    },
                )
            };
            match inside {
                Inside::Remove => hand(&cut, &mut new)?,
                Inside::Keep => hand(&m.within(scope).minus(&cut), &mut new)?,
                Inside::Separate => {
                    let id = new.create(None);
                    let e = hand(&cut, &mut new)?;
                    new.apply(
                        id,
                        &Change {
                            voxels: &cut,
                            mode: Mode::Add,
                            overlap: Overlap::Allow,
                            origin: Origin::Manual,
                            scope: None,
                            slice: None,
                        },
                    )?;
                    e
                }
            }
        }
    };
    if effect.is_nothing() && new.segments.len() == old.segments.len() {
        return Err(Fail::Say(if effect.refused > 0 {
            "All these voxels belong to other segments. Change “Overlap” to take or share them."
                .into()
        } else {
            "This changes nothing.".into()
        }));
    }
    if effect.refused > 0 && note.is_empty() {
        note = "Voxels of other segments were left out.".into();
    }
    let after = new
        .get(o.id)
        .map(|s| s.mask.clone())
        .unwrap_or(Mask::new(n));
    Ok(Answer {
        added: after.minus(m),
        removed: m.minus(&after),
        doc: new,
        note,
        range,
    })
}

fn removed_in(n: [usize; 3], scope: Block) -> Mask {
    Mask::full(n).within(scope)
}

/// A new shape for the segment within a block. Corrections by hand stay protected where they
/// still hold, and slices keep their history.
fn reshape(
    doc: &mut Document,
    id: Id,
    out: &Mask,
    scope: Block,
    overlap: Overlap,
) -> Result<Effect, Refusal> {
    let n = doc.n;
    let s = doc.get_mut(id).ok_or(Refusal::Missing)?;
    let keep = std::mem::replace(&mut s.keep, Mask::new(n));
    let veto = std::mem::replace(&mut s.veto, Mask::new(n));
    let marks = s.marks.clone();
    let e = doc.apply(
        id,
        &Change {
            voxels: out,
            mode: Mode::Replace,
            overlap,
            origin: Origin::Automatic,
            scope: Some(scope),
            slice: None,
        },
    )?;
    let s = doc.get_mut(id).ok_or(Refusal::Missing)?;
    s.keep = keep.and(&s.mask);
    s.veto = veto.minus(&s.mask);
    s.marks = marks;
    Ok(e)
}

/// What of a grown region is nearer to its own marks than to those against it.
fn compete(
    s: &Source,
    found: &Mask,
    plus: &[[usize; 3]],
    minus: &[[usize; 3]],
    edge: f64,
    flat: Option<usize>,
    c: Cancel<'_>,
) -> Result<Mask, Fail> {
    let n = found.n();
    let mut b = found.bounds();
    for p in minus {
        b = b.union(&Block { lo: *p, n: [1; 3] });
    }
    let mut growth = Growth::new(s.image(), &s.grid, b.grown([1; 3], n), edge, flat);
    let at = growth.block;
    let label = |l: u8, p: &[[usize; 3]]| -> Vec<(u8, usize)> {
        p.iter()
            .filter(|p| at.contains(**p))
            .map(|p| (l, at.index(*p)))
            .collect()
    };
    let marks = [label(1, plus), label(2, minus)].concat();
    growth.add(&marks, None, c)?;
    let own: Vec<u8> = growth.label.iter().map(|l| u8::from(*l == 1)).collect();
    Ok(found.and(&Mask::from_bytes(n, at, &own)))
}

#[allow(clippy::too_many_arguments)]
fn seeds(
    s: &Source,
    doc: &Document,
    o: &Order,
    marks: &[Mask; 3],
    edge: f64,
    margin_mm: f64,
    scope: Block,
    flat: Option<usize>,
    c: Cancel<'_>,
) -> Result<(Mask, bool), Fail> {
    let n = s.grid.n();
    if marks[0].is_empty() || marks[1].is_empty() && marks[2].is_empty() {
        return say("Mark the structure and its surroundings: at least one stroke of each.");
    }
    let mut b = marks
        .iter()
        .fold(Block::default(), |b, m| b.union(&m.bounds()));
    b = b.grown(s.grid.reach(margin_mm), n).intersection(&scope);
    if b.is_empty() || marks[0].within(b).is_empty() {
        return say("The marks lie outside of the scope.");
    }
    // Two bytes of label and cost, two values: about 13 bytes for each voxel.
    if b.len() > 400_000_000 {
        return say("The marks lie too far apart: choose a slice range or mark a smaller region.");
    }
    let mut wall = doc.protected(o.id, o.overlap);
    if let Some(s) = doc.get(o.id) {
        wall = wall.or(&s.veto);
    }
    let wall = wall.minus(&marks[0]).read(b);
    let mut growth = Growth::new(s.image(), &s.grid, b, edge, flat);
    let mut list = Vec::new();
    for (l, m) in marks.iter().enumerate() {
        let set = m.read(b);
        list.extend(
            set.iter()
                .enumerate()
                .filter(|v| *v.1 == 1)
                .map(|(i, _)| (l as u8 + 1, i)),
        );
    }
    growth.add(&list, Some(&wall), c)?;
    let own: Vec<u8> = growth.label.iter().map(|l| u8::from(*l == 1)).collect();
    let found = Mask::from_bytes(n, b, &own);
    // It touches a side of the region that is not a side of the volume or the scope.
    let f = found.bounds();
    let cut = !f.is_empty()
        && (0..3).any(|a| {
            f.lo[a] == b.lo[a] && b.lo[a] > scope.lo[a]
                || f.end()[a] == b.end()[a] && b.end()[a] < scope.end()[a]
        });
    Ok((found, cut))
}

/// Holes of so many voxels in a region that has grown are noise.
const NOISE_HOLE: f64 = 12.5;

fn bucket(m: &Mask, axis: usize, p: [usize; 3]) -> Result<Mask, Fail> {
    let n = m.n();
    let b = contour::slice(n, axis, p[axis]);
    let mut v = m.read(b);
    let [a, d] = contour::plane(axis);
    let (w, h) = (n[a], n[d]);
    let start = p[d] * w + p[a];
    if v[start] == 1 {
        return say("This place already belongs to the segment.");
    }
    let mut out = vec![0u8; v.len()];
    let mut open = vec![start];
    v[start] = 1;
    while let Some(i) = open.pop() {
        out[i] = 1;
        let (x, y) = (i % w, i / w);
        if x == 0 || y == 0 || x + 1 == w || y + 1 == h {
            return say("The region is not closed: draw its border first.");
        }
        for j in [i - 1, i + 1, i - w, i + w] {
            if v[j] == 0 {
                v[j] = 1;
                open.push(j);
            }
        }
    }
    Ok(Mask::from_bytes(n, b, &out))
}

/// The border is looked for again in a band around the old one.
fn refine(s: &Source, m: &Mask, mm: f64, flat: Option<usize>, c: Cancel<'_>) -> Result<Mask, Fail> {
    let g = &s.grid;
    let inner = edit::shrink(m, g, mm, flat, c)?;
    let outer = edit::expand(m, g, mm, flat, c)?;
    if inner.is_empty() {
        return say("The segment is thinner than the band. Choose a smaller distance.");
    }
    let b = outer.bounds().grown([1; 3], m.n());
    let (inside, near) = (inner.read(b), outer.read(b));
    let mut growth = Growth::new(s.image(), g, b, 0.8, flat);
    let marks: Vec<(u8, usize)> = (0..inside.len())
        .filter_map(|i| match (inside[i], near[i]) {
            (1, _) => Some((1, i)),
            (_, 0) => Some((2, i)),
            _ => None,
        })
        .collect();
    growth.add(&marks, None, c)?;
    let own: Vec<u8> = growth.label.iter().map(|l| u8::from(*l == 1)).collect();
    // Thin parts that lie wholly in the band stay as they are.
    let found = Mask::from_bytes(m.n(), b, &own);
    let thin = m.minus(&edit::expand(&inner, g, mm * 1.5, flat, c)?);
    Ok(found.or(&thin))
}

/// Slices between those drawn by hand. Results of an earlier run that nobody agreed to are made
/// again; everything else stays.
fn between(
    s: &Source,
    doc: &mut Document,
    o: &Order,
    c: Cancel<'_>,
) -> Result<(Effect, String), Fail> {
    let n = doc.n;
    let axis = o.axis;
    let all = block(n, axis, o.at, o.scope);
    let seg = doc.get_mut(o.id).ok_or(Refusal::Missing)?;
    let mut old = Mask::new(n);
    let stale: Vec<_> = seg
        .marks
        .iter()
        .filter(|((a, at), m)| {
            usize::from(*a) == axis
                && m.origin == Origin::Interpolated
                && !m.accepted
                && (all.lo[axis]..all.end()[axis]).contains(&(*at as usize))
        })
        .map(|(k, _)| *k)
        .collect();
    for k in &stale {
        old = old.or(&seg.mask.within(contour::slice(n, axis, k.1 as usize)));
        seg.marks.remove(k);
    }
    let old = old.minus(&seg.keep);
    let before = seg.mask.clone();
    seg.mask = before.minus(&old);
    let mut keys = seg.drawn(axis);
    keys.retain(|k| (all.lo[axis]..all.end()[axis]).contains(k));
    let slices: usize = keys.windows(2).map(|k| k[1] - k[0] - 1).sum();
    if keys.len() < 2 || slices == 0 {
        return say(
            "Draw the structure on at least two slices of this view, with a gap between them.",
        );
    }
    let shown = seg.mask.clone();
    let new = interpolate::between(&shown, &s.grid, axis, &keys, c)?;
    // A slice in the gap that holds an accepted result is not touched.
    let mut taken = Mask::new(n);
    let mut fresh = Vec::new();
    for w in keys.windows(2) {
        for at in w[0] + 1..w[1] {
            let slice = contour::slice(n, axis, at);
            if shown.within(slice).is_empty() {
                fresh.push(at);
            } else {
                taken = taken.or(&new.within(slice));
            }
        }
    }
    let new = new.minus(&taken);
    if new.is_empty() {
        return say("All slices between the drawn ones hold voxels already.");
    }
    let e = doc.apply(
        o.id,
        &Change {
            voxels: &new,
            mode: Mode::Add,
            overlap: o.overlap,
            origin: Origin::Interpolated,
            scope: None,
            slice: Some((axis as u8, fresh[0] as u32)),
        },
    )?;
    let seg = doc.get_mut(o.id).ok_or(Refusal::Missing)?;
    for at in &fresh {
        seg.marks.insert(
            (axis as u8, *at as u32),
            Mark {
                origin: Origin::Interpolated,
                accepted: false,
            },
        );
    }
    let changed = seg.mask.xor(&before).bounds();
    let text = format!(
        "{} slices from {} drawn ones (every {} on average). Check them and accept.",
        fresh.len(),
        keys.len(),
        (keys[keys.len() - 1] - keys[0]) / (keys.len() - 1)
    );
    Ok((Effect { changed, ..e }, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    /// Runs the tools on the series of a local folder, named in `LEAN_LOCAL_DICOM`. The folder is
    /// only read; nothing but sums is printed: no names, no values, no single series.
    #[test]
    #[ignore = "needs a local folder"]
    fn tools_run_on_a_local_folder() {
        let dir = std::env::var_os("LEAN_LOCAL_DICOM").expect("the folder");
        let engine = lean_index::IndexEngine::new(lean_index::ScanOptions::default()).unwrap();
        let request = lean_index::ScanRequest::directory(std::path::Path::new(&dir), true);
        let handle = engine
            .start_with_token(request, lean_index::CancellationToken::new())
            .unwrap();
        let index = handle.join().expect("the scan").index;
        let manager = crate::memory::manager(
            None,
            Arc::new(lean_platform_windows::WindowsMemoryProvider::new()),
        );
        let began = Instant::now();
        let (mut series, mut refused, mut failed, mut tilted) = (0, 0, 0, 0);
        let mut largest = 0;
        let mut ms: std::collections::BTreeMap<&str, Vec<f64>> = Default::default();
        let (mut found, mut wrong, mut lost) = (0, 0, 0);
        for key in lean_series_volume::candidates(&index) {
            if began.elapsed() > Duration::from_secs(100) {
                println!("stopped after 100 s");
                break;
            }
            let Ok(plan) = lean_series_volume::assess(&index, &key) else {
                refused += 1;
                continue;
            };
            let built = lean_series_volume::build_volume_with_stats(
                &manager,
                &plan,
                &Default::default(),
                &AtomicBool::new(false),
                &|_| {},
            );
            let Ok((volume, _)) = built else {
                failed += 1;
                continue;
            };
            series += 1;
            let s = Source::new(Arc::new(volume));
            let (g, n) = (&s.grid, s.grid.n());
            largest = largest.max(n.iter().product::<usize>());
            tilted += usize::from(plan.eligibility.gpu_reasons.contains(&"shear"));
            let mid = n.map(|n| n / 2);
            let mut time = |name, began: Instant| {
                let t = began.elapsed().as_secs_f64() * 1000.0;
                ms.entry(name).or_default().push(t);
            };
            // Whatever comes out must lie in the grid, hold the seed and have a volume that fits.
            let mut judge = |m: &Mask| {
                found += 1;
                let mm3 = lean_volumetry::measure::volume_mm3(m, g);
                let sum = lean_volumetry::measure::shape(m, g, &|| false)
                    .ok()
                    .flatten()
                    .map_or(0.0, |s| s.mm3);
                wrong += usize::from((mm3 - sum).abs() > 1e-6 * mm3.max(1.0));
            };
            let t = Instant::now();
            let at = g.world(mid.map(|v| v as f64));
            let set = lean_volumetry::brush::Settings::default();
            let dab = lean_volumetry::brush::dab(s.image(), g, at, &set, None, |_| None, &|| false);
            time("smart brush", t);
            if let Some(d) = dab.unwrap() {
                let mut e = lean_volumetry::mask::Edit::new(&Mask::new(n));
                e.write(d.block, &d.set, |a, b| a | b);
                judge(&e.finish());
            }
            let t = Instant::now();
            let grown = grow::grow(s.image(), g, &[mid], Limits::default(), None, &|| false);
            time("region growing", t);
            let mut m = Mask::new(n);
            if let Some(x) = grown.unwrap() {
                lost += usize::from(!x.mask.is_empty() && !x.mask.get(mid));
                m = x.mask;
                judge(&m);
            }
            let mut doc = Document::new(n);
            let id = doc.create(None);
            doc.apply(
                id,
                &Change {
                    voxels: &m,
                    mode: Mode::Add,
                    overlap: Overlap::Protect,
                    origin: Origin::Automatic,
                    scope: None,
                    slice: None,
                },
            )
            .unwrap();
            if m.is_empty() {
                continue;
            }
            let order = Order {
                op: Op::Smooth {
                    mm: 2.0,
                    keep_volume: true,
                },
                id,
                axis: 2,
                at: mid[2],
                scope: Scope::Volume,
                flat: false,
                mode: Mode::Replace,
                overlap: Overlap::Protect,
            };
            let t = Instant::now();
            if let Ok(a) = run(&s, &doc, &order, &|| false) {
                judge(&a.doc.segments[0].mask);
            }
            time("smoothing", t);
            let t = Instant::now();
            lean_volumetry::surface::Surface::build(&m, g, 3_000_000, &|| false).unwrap();
            time("surface", t);
        }
        println!("volumes {series}, not suited {refused}, not built {failed}");
        println!(
            "leaning {tilted}, largest {} million voxels",
            largest / 1_000_000
        );
        println!("results {found}, volumes that differ {wrong}, seeds lost {lost}");
        for (name, mut v) in ms {
            v.sort_unstable_by(f64::total_cmp);
            println!(
                "{name}: median {:.1} ms, p95 {:.1} ms, largest {:.1} ms",
                v[v.len() / 2],
                v[(v.len() - 1) * 95 / 100],
                v[v.len() - 1]
            );
        }
        assert!(series > 0 && wrong + lost == 0);
    }
}
