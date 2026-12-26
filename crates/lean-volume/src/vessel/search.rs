//! From two points to a line through the vessel between them.
//!
//! The picture decides: values around each point say what lumen and surroundings are (`probe`).
//! Voxels of the lumen's range that hang together with the first point are collected until the
//! second one is met, each gets its distance to the edge of that range, and the cheapest way
//! through the middle is taken (`chain`). There is no way through anything else: when the points do not
//! hang together the answer is where it stopped, not a bridge. `refine` puts the way into the
//! middle of the measured sections, smooths it and lists stretches that need a look.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;

use lean_geometry::Vec3;
use lean_resources::{
    ResourceClass::ProjectionScratch, ResourceManager, ResourcePriority::Interactive, TrackedBuffer,
};

use super::curve::{self, Curve, Frame};
use super::each;
use super::sampler::Sampler;
use super::section::{self, Level};

/// Voxels one search may collect; about 10 cm³ of small voxels or a whole aorta and heart.
const MOST: usize = 9_000_000;
/// Pages of working memory, 3 MiB each, reserved from the shared budget as they are needed.
const PAGES: usize = 112;

/// A chosen point after it was looked at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    pub p: Vec3,
    pub radius: f64,
    pub level: Level,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Outside,
    /// The place is not brighter than its surroundings.
    Contrast,
}

fn directions() -> Vec<Vec3> {
    let mut out = Vec::with_capacity(13);
    for z in 0..=1 {
        for y in -1i32..=1 {
            for x in -1i32..=1 {
                if (z, y, x) > (0, 0, 0) {
                    let v = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                    out.push(v * (1.0 / v.length()));
                }
            }
        }
    }
    out
}

fn median(v: &mut [f64]) -> Option<f64> {
    let m = v.len() / 2;
    (!v.is_empty()).then(|| *v.select_nth_unstable_by(m, f64::total_cmp).1)
}

/// Values in a ball, on a grid of about one voxel.
fn ball(s: &Sampler, p: Vec3, r: f64, step: f64) -> Vec<f64> {
    let n = (r / step).ceil() as i32;
    let mut out = Vec::new();
    for z in -n..=n {
        for y in -n..=n {
            for x in -n..=n {
                let d = Vec3::new(f64::from(x), f64::from(y), f64::from(z)) * step;
                if d.length() <= r {
                    let v = f64::from(s.at(p + d));
                    if v.is_finite() {
                        out.push(v);
                    }
                }
            }
        }
    }
    out
}

fn mean_at(s: &Sampler, p: Vec3, step: f64) -> f64 {
    let v = ball(s, p, step * 1.01, step);
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

/// Reads lumen, surroundings and size at a place. With `snap` the point goes to the middle of the
/// lumen it lies in or at most 2 mm beside.
pub fn probe(s: &Sampler, p: Vec3, snap: bool) -> Result<Probe, Refusal> {
    if !s.at(p).is_finite() {
        return Err(Refusal::Outside);
    }
    let step = s.finest().clamp(0.3, 1.0);
    let mut at = p;
    if snap {
        // Uphill to the plateau, a short way only.
        let around: Vec<Vec3> = directions().into_iter().flat_map(|d| [d, -d]).collect();
        let mut here = mean_at(s, at, step);
        while at.distance(p) < 2.0 {
            let next = around
                .iter()
                .map(|d| at + *d * (step * 0.7))
                .map(|q| (mean_at(s, q, step), q))
                .max_by(|a, b| a.0.total_cmp(&b.0));
            match next {
                // A small rise is noise or the plateau.
                Some((v, q)) if v > here + 25.0 => (here, at) = (v, q),
                _ => break,
            }
        }
    }
    let lumen = mean_at(s, at, step);
    // Surroundings: what is clearly darker, from as close as there is enough of it. Air and lung
    // count as soft tissue, or the half way value would lie inside the vessel wall.
    let mut ground = None;
    for r in [6.0, 12.0, 24.0, 40.0] {
        let grid = (r / 9.0f64).max(step);
        let all = ball(s, at, r, grid);
        let mut dark: Vec<f64> = all.iter().copied().filter(|v| *v < lumen - 70.0).collect();
        if dark.len() * 7 >= all.len() {
            dark.iter_mut().for_each(|v| *v = v.max(-30.0));
            ground = median(&mut dark);
            break;
        }
    }
    let Some(ground) = ground else {
        return Err(Refusal::Contrast);
    };
    let mut level = Level {
        lumen,
        ground,
        noise: 0.0,
    };
    if level.weak() {
        return Err(Refusal::Contrast);
    }
    let dirs = directions();
    let mut radius = step;
    for _ in 0..if snap { 8 } else { 1 } {
        let edge = |d: Vec3| {
            let low = ground + 0.5 * (lumen - ground);
            let high = lumen + 0.8 * (lumen - ground);
            let mut r = 0.0;
            while r < 25.0 {
                let v = f64::from(s.at(at + d * r));
                if !(v >= low && v <= high) {
                    return Some(r);
                }
                r += step * 0.4;
            }
            None
        };
        let mut shift = Vec3::ZERO;
        let mut narrow = f64::MAX;
        for d in &dirs {
            if let (Some(a), Some(b)) = (edge(*d), edge(-*d)) {
                // Long chords run along the vessel and say little about its middle.
                let w = 1.0 / (a + b + step).powi(2);
                shift += *d * ((a - b) / 2.0 * w);
                narrow = narrow.min((a + b) / 2.0);
            }
        }
        let total: f64 = dirs
            .iter()
            .filter_map(|d| Some((edge(*d)?, edge(-*d)?)))
            .map(|(a, b)| 1.0 / (a + b + step).powi(2))
            .sum();
        if narrow < f64::MAX {
            radius = narrow.max(step * 0.5);
        }
        if !snap || total <= 0.0 {
            break;
        }
        // Three axes share the directions, so the mean counts a third of the way.
        let shift = shift * (2.0 / total);
        if shift.length() < 0.05 * step || !s.at(at + shift).is_finite() {
            break;
        }
        at += shift;
    }
    let mut inner = ball(s, at, (radius * 0.7).max(step), step);
    if let Some(mid) = median(&mut inner) {
        level.lumen = mid;
        let mut off: Vec<f64> = inner.iter().map(|v| (v - mid).abs()).collect();
        level.noise = 1.48 * median(&mut off).unwrap_or(0.0);
    }
    if level.weak() {
        return Err(Refusal::Contrast);
    }
    Ok(Probe {
        p: at,
        radius,
        level,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    Cancelled,
    Memory,
    /// The bright area is larger than one search may take.
    Budget,
    /// The lumen ends between these two places.
    Apart(Vec3, Vec3),
}

#[derive(Clone, Copy)]
pub(crate) struct Cell {
    /// Distance to the edge of the bright area, mm.
    pub(crate) d: f32,
    /// Cost of the way here.
    g: f32,
    from: u8,
    seen: bool,
}

const FRESH: Cell = Cell {
    d: f32::MAX,
    g: f32::MAX,
    from: 255,
    seen: false,
};
const NONE: u32 = u32::MAX;
/// Blocks of 16³ voxels; a page holds 64 of them.
const PAGE: u32 = 18;

pub(crate) struct Grid<'a> {
    /// 12H: only voxels with a wall within this many millimeters along at least four of the six
    /// voxel axes are collected; open space is not a lumen.
    pub(crate) gate: Option<f32>,
    pub(crate) s: &'a Sampler<'a>,
    manager: &'a Arc<ResourceManager>,
    blocks: [usize; 3],
    table: Vec<u32>,
    corner: Vec<[u16; 3]>,
    pages: Vec<TrackedBuffer<Cell>>,
    low: f32,
    high: f32,
    /// Values are averaged with their neighbors when noise is large against the contrast.
    calm: bool,
    moves: Vec<([isize; 3], f32)>,
}

impl<'a> Grid<'a> {
    pub(crate) fn new(
        s: &'a Sampler<'a>,
        manager: &'a Arc<ResourceManager>,
        low: f64,
        high: f64,
        calm: bool,
    ) -> Self {
        let blocks = s.size().map(|n| n.div_ceil(16));
        let steps = s.steps();
        let mut moves = Vec::with_capacity(26);
        for z in -1isize..=1 {
            for y in -1isize..=1 {
                for x in -1isize..=1 {
                    if (x, y, z) != (0, 0, 0) {
                        let d = steps[0] * x as f64 + steps[1] * y as f64 + steps[2] * z as f64;
                        moves.push(([x, y, z], d.length() as f32));
                    }
                }
            }
        }
        Self {
            gate: None,
            s,
            manager,
            blocks,
            table: vec![NONE; blocks.iter().product()],
            corner: Vec::new(),
            pages: Vec::new(),
            low: low as f32,
            high: high as f32,
            calm,
            moves,
        }
    }

    fn block(&self, at: [usize; 3]) -> usize {
        (at[2] / 16 * self.blocks[1] + at[1] / 16) * self.blocks[0] + at[0] / 16
    }

    fn get(&self, at: [usize; 3]) -> Option<u32> {
        let slot = self.table[self.block(at)];
        (slot != NONE)
            .then(|| slot << 12 | ((at[2] % 16 * 16 + at[1] % 16) * 16 + at[0] % 16) as u32)
    }

    fn make(&mut self, at: [usize; 3]) -> Result<u32, Fail> {
        if let Some(id) = self.get(at) {
            return Ok(id);
        }
        let slot = self.corner.len() as u32;
        if (slot << 12) >> PAGE >= self.pages.len() as u32 {
            if self.pages.len() >= PAGES {
                return Err(Fail::Budget);
            }
            let page = TrackedBuffer::new_filled(
                self.manager,
                ProjectionScratch,
                Interactive,
                1 << PAGE,
                FRESH,
            )
            .map_err(|_| Fail::Memory)?;
            self.pages.push(page);
        }
        let b = self.block(at);
        self.table[b] = slot;
        self.corner.push(at.map(|x| (x / 16) as u16));
        self.get(at).ok_or(Fail::Memory)
    }

    pub(crate) fn cell(&self, id: u32) -> &Cell {
        &self.pages[(id >> PAGE) as usize].as_slice()[(id & ((1 << PAGE) - 1)) as usize]
    }

    fn cell_mut(&mut self, id: u32) -> &mut Cell {
        &mut self.pages[(id >> PAGE) as usize].as_mut_slice()[(id & ((1 << PAGE) - 1)) as usize]
    }

    pub(crate) fn at(&self, id: u32) -> [usize; 3] {
        let c = self.corner[(id >> 12) as usize];
        let i = (id & 4095) as usize;
        [
            usize::from(c[0]) * 16 + i % 16,
            usize::from(c[1]) * 16 + i / 16 % 16,
            usize::from(c[2]) * 16 + i / 256,
        ]
    }

    fn step(&self, at: [usize; 3], by: [isize; 3]) -> Option<[usize; 3]> {
        let n = self.s.size();
        let mut out = [0; 3];
        for a in 0..3 {
            out[a] = at[a].checked_add_signed(by[a]).filter(|x| *x < n[a])?;
        }
        Some(out)
    }

    fn value(&self, at: [usize; 3]) -> f32 {
        let v = self.s.volume.value(at);
        if !self.calm {
            return v;
        }
        let (mut sum, mut n) = (2.0 * v, 2.0);
        for by in [[-1, 0, 0], [1, 0, 0], [0, -1, 0], [0, 1, 0]] {
            if let Some(q) = self.step(at, by) {
                let x = self.s.volume.value(q);
                if x.is_finite() {
                    sum += x;
                    n += 1.0;
                }
            }
        }
        sum / n
    }

    fn holds(&self, v: f32) -> bool {
        v >= self.low && v <= self.high
    }

    /// 12H: something that is not lumen lies within the gate along four of the six axes. The end
    /// of the data is not a wall.
    pub(crate) fn enclosed(&self, at: [usize; 3]) -> bool {
        let Some(reach) = self.gate else { return true };
        let mut walls = 0;
        for (by, len) in &self.moves {
            if by.iter().map(|x| x.abs()).sum::<isize>() != 1 {
                continue;
            }
            let (mut q, mut gone) = (at, 0.0);
            while gone < reach {
                let Some(next) = self.step(q, *by) else { break };
                if !self.holds(self.s.volume.value(next)) {
                    walls += u32::from(self.s.volume.value(next).is_finite());
                    break;
                }
                q = next;
                gone += len;
            }
        }
        walls >= 4
    }

    /// Across an edge or corner the picture between the two voxels must be bright too.
    fn joined(&self, at: [usize; 3], by: [isize; 3]) -> bool {
        if by.iter().map(|x| x.abs()).sum::<isize>() == 1 {
            return true;
        }
        let mid: [f64; 3] = std::array::from_fn(|a| at[a] as f64 + 0.5 * by[a] as f64);
        self.holds(self.s.at_index(mid))
    }
}

pub(crate) struct Pool {
    pub(crate) nodes: Vec<u32>,
    pub(crate) met: bool,
    /// The collected voxel closest to the target.
    pub(crate) closest: [usize; 3],
}

/// Collects the bright voxels that hang together with `from`, in rings, until `to` was met and a
/// little further.
pub(crate) fn flood(
    g: &mut Grid,
    from: [usize; 3],
    to: [usize; 3],
    cancel: &dyn Fn() -> bool,
) -> Result<Pool, Fail> {
    let goal = g.s.world(to.map(|x| x as f64));
    let first = g.make(from)?;
    g.cell_mut(first).seen = true;
    let mut nodes = vec![first];
    let (mut start, mut ring, mut last) = (0, 0usize, usize::MAX);
    let mut closest = (f64::MAX, from);
    let moves = g.moves.clone();
    while start < nodes.len() && ring <= last {
        let end = nodes.len();
        for n in start..end {
            if n % 4096 == 0 && cancel() {
                return Err(Fail::Cancelled);
            }
            let at = g.at(nodes[n]);
            if at == to && last == usize::MAX {
                last = ring + ring / 8 + 6;
            }
            // Every voxel would be costly; the rings change slowly.
            if n % 7 == 0 || end - start < 64 {
                let d = goal.distance(g.s.world(at.map(|x| x as f64)));
                if d < closest.0 {
                    closest = (d, at);
                }
            }
            for (by, _) in &moves {
                let Some(q) = g.step(at, *by) else { continue };
                if let Some(id) = g.get(q)
                    && g.cell(id).seen
                {
                    continue;
                }
                if !g.holds(g.value(q)) || !g.joined(at, *by) || !g.enclosed(q) {
                    continue;
                }
                let id = g.make(q)?;
                g.cell_mut(id).seen = true;
                nodes.push(id);
            }
        }
        if nodes.len() > MOST {
            return Err(Fail::Budget);
        }
        start = end;
        ring += 1;
    }
    Ok(Pool {
        nodes,
        met: last != usize::MAX,
        closest: closest.1,
    })
}

/// Distance of every collected voxel to the edge of the bright range, by layers.
pub(crate) fn distances(
    g: &mut Grid,
    nodes: &[u32],
    cancel: &dyn Fn() -> bool,
) -> Result<(), Fail> {
    let faces: Vec<([isize; 3], f32)> = g
        .moves
        .iter()
        .copied()
        .filter(|(by, _)| by.iter().map(|x| x.abs()).sum::<isize>() == 1)
        .collect();
    let width = g.s.finest() as f32 * 0.5;
    let mut layers: Vec<Vec<u32>> = Vec::new();
    let put = |layers: &mut Vec<Vec<u32>>, d: f32, id: u32| {
        let k = ((d / width) as usize).min(4000);
        if layers.len() <= k {
            layers.resize_with(k + 1, Vec::new);
        }
        layers[k].push(id);
    };
    for (n, &id) in nodes.iter().enumerate() {
        if n % 8192 == 0 && cancel() {
            return Err(Fail::Cancelled);
        }
        let at = g.at(id);
        let v = g.value(at);
        let mut best = f32::MAX;
        for (by, len) in &faces {
            let part = match g.step(at, *by) {
                None => 0.5,
                Some(q) => {
                    let w = g.value(q);
                    if g.holds(w) {
                        continue;
                    }
                    if w < g.low {
                        (v - g.low) / (v - w)
                    } else if w > g.high {
                        (g.high - v) / (w - v)
                    } else {
                        0.5
                    }
                }
            };
            best = best.min(len * part.clamp(0.05, 1.0));
        }
        if best < f32::MAX {
            g.cell_mut(id).d = best;
            put(&mut layers, best, id);
        }
    }
    let moves = g.moves.clone();
    let mut k = 0;
    while k < layers.len() {
        if cancel() {
            return Err(Fail::Cancelled);
        }
        // A voxel may come back into the layer that is being read.
        while let Some(id) = layers[k].pop() {
            let d = g.cell(id).d;
            if ((d / width) as usize).min(4000) != k {
                continue;
            }
            let at = g.at(id);
            for (by, len) in &moves {
                let Some(q) = g.step(at, *by).and_then(|q| g.get(q)) else {
                    continue;
                };
                let c = g.cell_mut(q);
                if c.seen && d + len < c.d {
                    c.d = d + len;
                    put(&mut layers, d + len, q);
                }
            }
        }
        k += 1;
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct Chain {
    pub points: Vec<Vec3>,
    /// Rough distance to the wall at each point.
    pub radius: Vec<f64>,
    /// Found only after dimmer values were let in.
    pub weak: bool,
    pub voxels: usize,
}

pub(crate) fn cheapest(
    g: &mut Grid,
    from: [usize; 3],
    to: [usize; 3],
    cap: f32,
    level: (f32, f32),
    cancel: &dyn Fn() -> bool,
) -> Result<Option<Vec<u32>>, Fail> {
    let (Some(start), Some(goal)) = (g.get(from), g.get(to)) else {
        return Ok(None);
    };
    let end = g.s.world(to.map(|x| x as f64));
    let fine = g.s.finest() as f32;
    let ahead =
        |g: &Grid, at: [usize; 3]| 0.8 * end.distance(g.s.world(at.map(|x| x as f64))) as f32;
    // Costs are ordered as whole micrometres of a way through the middle.
    let key = |f: f32| (f * 1000.0) as u64;
    let price = |g: &Grid, id: u32, at: [usize; 3]| {
        let d = g.cell(id).d.min(cap);
        let odd = ((g.value(at) - level.0).abs() / level.1 - 0.3).max(0.0);
        cap / (d + 0.1 * fine) + 2.0 * odd
    };
    let mut heap = BinaryHeap::new();
    g.cell_mut(start).g = 0.0;
    heap.push(Reverse((key(ahead(g, from)), start)));
    let moves = g.moves.clone();
    let mut n = 0u32;
    while let Some(Reverse((f, id))) = heap.pop() {
        n = n.wrapping_add(1);
        if n.is_multiple_of(4096) && cancel() {
            return Err(Fail::Cancelled);
        }
        if id == goal {
            let mut way = vec![goal];
            let mut at = to;
            while let Some((by, _)) = moves.get(usize::from(g.cell(way[way.len() - 1]).from)) {
                let Some(q) = g.step(at, by.map(|x| -x)) else {
                    break;
                };
                at = q;
                let Some(id) = g.get(q) else { break };
                way.push(id);
                if id == start {
                    break;
                }
            }
            way.reverse();
            return Ok(Some(way));
        }
        let at = g.at(id);
        let cost = g.cell(id).g;
        if f > key(cost + ahead(g, at)) + 1 {
            continue;
        }
        let here = price(g, id, at);
        for (k, (by, len)) in moves.iter().enumerate() {
            let Some(q) = g.step(at, *by) else { continue };
            let Some(next) = g.get(q) else { continue };
            if !g.cell(next).seen || !g.joined(at, *by) {
                continue;
            }
            let new = cost + len * 0.5 * (here + price(g, next, q));
            if new < g.cell(next).g {
                let c = g.cell_mut(next);
                c.g = new;
                c.from = k as u8;
                heap.push(Reverse((key(new + ahead(g, q)), next)));
            }
        }
    }
    Ok(None)
}

/// The voxel at `p`, or the brightest-enough one right beside it.
pub(crate) fn seed(g: &Grid, p: Vec3) -> Option<[usize; 3]> {
    let i = g.s.index(p);
    let n = g.s.size();
    let mut best: Option<(f64, [usize; 3])> = None;
    let near = |a: usize| -> std::ops::RangeInclusive<isize> {
        let c = i[a].round() as isize;
        c - 2..=c + 2
    };
    for z in near(2) {
        for y in near(1) {
            for x in near(0) {
                let at = [x, y, z];
                if (0..3).any(|a| at[a] < 0 || at[a] >= n[a] as isize) {
                    continue;
                }
                let at = at.map(|x| x as usize);
                let d = g.s.world(at.map(|x| x as f64)).distance(p);
                if g.holds(g.value(at)) && best.is_none_or(|b| d < b.0) {
                    best = Some((d, at));
                }
            }
        }
    }
    best.map(|b| b.1)
}

/// The way from `a` to `b` through the bright area that holds both.
pub fn chain(
    s: &Sampler,
    manager: &Arc<ResourceManager>,
    a: &Probe,
    b: &Probe,
    cancel: &dyn Fn() -> bool,
) -> Result<Chain, Fail> {
    let dim = a.level.lumen.min(b.level.lumen);
    let bright = a.level.lumen.max(b.level.lumen);
    let ground = 0.5 * (a.level.ground + b.level.ground);
    let span = dim - ground;
    if span < 50.0 {
        return Err(Fail::Apart(a.p, b.p));
    }
    let calm = a.level.noise.max(b.level.noise) > 0.12 * span;
    let high = bright + 0.8 * (bright - ground);
    let mut apart = None;
    for (n, share) in [0.5, 0.36].into_iter().enumerate() {
        let mut g = Grid::new(s, manager, ground + share * span, high, calm);
        let (Some(from), Some(to)) = (seed(&g, a.p), seed(&g, b.p)) else {
            apart.get_or_insert((a.p, b.p));
            continue;
        };
        let pool = flood(&mut g, from, to, cancel)?;
        if !pool.met {
            if apart.is_none() {
                let stop = s.world(pool.closest.map(|x| x as f64));
                drop(g);
                let mut g = Grid::new(s, manager, ground + share * span, high, calm);
                let near = pool.closest;
                let other = flood(&mut g, to, near, cancel)?;
                apart = Some((stop, s.world(other.closest.map(|x| x as f64))));
            }
            continue;
        }
        distances(&mut g, &pool.nodes, cancel)?;
        let cap = a.radius.max(b.radius).max(s.finest()) as f32;
        let middle = (0.5 * (a.level.lumen + b.level.lumen)) as f32;
        let Some(way) = cheapest(&mut g, from, to, cap, (middle, span as f32), cancel)? else {
            continue;
        };
        let mut points: Vec<Vec3> = way
            .iter()
            .map(|id| s.world(g.at(*id).map(|x| x as f64)))
            .collect();
        let radius: Vec<f64> = way
            .iter()
            .map(|id| f64::from(g.cell(*id).d).min(40.0))
            .collect();
        if points.len() == 1 {
            points.push(points[0]);
        }
        let last = points.len() - 1;
        points[0] = a.p;
        points[last] = b.p;
        let mut radius = radius;
        radius.resize(points.len(), a.radius);
        return Ok(Chain {
            points,
            radius,
            weak: n > 0,
            voxels: pool.nodes.len(),
        });
    }
    let (x, y) = apart.unwrap_or((a.p, b.p));
    Err(Fail::Apart(x, y))
}

/// A stretch between two guides.
#[derive(Clone, Debug)]
pub struct Leg {
    pub points: Vec<Vec3>,
    pub radius: Vec<f64>,
    /// Found in the picture; otherwise set by hand and left as it is.
    pub auto: bool,
    pub weak: bool,
}

/// Why a stretch deserves a look. Each is something measured on the way, not a probability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doubt {
    /// Brightness was close to that of the surroundings.
    Dim,
    /// Much narrower than on both sides: a narrowing, or two structures touching.
    Neck,
    /// The size changes suddenly and stays changed.
    Jump,
    /// The brightness changes suddenly and stays changed.
    Shade,
    /// A bend tighter than the vessel is wide.
    Bend,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch {
    pub from: f64,
    pub to: f64,
    pub doubt: Doubt,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub curve: Curve,
    /// Arc length and place of every guide; free guides have moved to the middle.
    pub guides: Vec<(f64, Vec3)>,
    /// Stretches that were set by hand.
    pub manual: Vec<(f64, f64)>,
    pub doubts: Vec<Stretch>,
    /// Rough radius at equal distances from the start to the end, mm.
    pub radius: Vec<f64>,
}

impl Line {
    /// Where the search for the edge of a section begins. It depends on the line alone, so a
    /// section gives the same numbers in whichever order the sections are asked for.
    pub fn radius_at(&self, s: f64) -> f64 {
        let last = self.radius.len().saturating_sub(1);
        let x = (s / self.curve.length().max(1e-9)).clamp(0.0, 1.0) * last as f64;
        self.radius.get(x.round() as usize).copied().unwrap_or(1.0)
    }
}

fn frame(p: Vec3, t: Vec3) -> Option<Frame> {
    // Any frame across the line will do for finding a middle.
    let c = Curve::new(&[p - t, p + t])?;
    Some(Frame { p, ..c.at(1.0) })
}

/// Takes loops out of a line whose points were moved: the middle of a vessel cannot turn tighter
/// than the vessel is wide, so a piece no longer than half such a turn whose ends lie closer
/// together than half its length was folded by the sections of a fork, not by the vessel.
fn unfold(points: &mut [Vec3], radius: &[f64], free: &[bool]) {
    let mut i = 0;
    while i + 2 < points.len() {
        let (mut arc, mut end) = (0.0, None);
        for j in i + 1..points.len() {
            arc += points[j].distance(points[j - 1]);
            if arc > std::f64::consts::PI * radius[i] || (j > i + 1 && !free[j - 1]) {
                break;
            }
            if j > i + 1 && points[i].distance(points[j]) < 0.5 * arc {
                end = Some(j);
            }
        }
        let Some(j) = end else {
            i += 1;
            continue;
        };
        let (a, b) = (points[i], points[j]);
        for (k, p) in points[i + 1..j].iter_mut().enumerate() {
            *p = a + (b - a) * ((k + 1) as f64 / (j - i) as f64);
        }
        i = j;
    }
}

/// Joins the legs, moves found stretches into the middle of their sections and smooths them.
/// `pinned` guides stay where they were set.
pub fn refine(
    s: &Sampler,
    legs: &[Leg],
    pinned: &[bool],
    level: &Level,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Option<Line> {
    const STEP: f64 = 0.5;
    let mut points: Vec<Vec3> = Vec::new();
    let mut guess: Vec<f64> = Vec::new();
    let mut free: Vec<bool> = Vec::new();
    let mut marks = vec![0usize];
    for leg in legs {
        let (p, _) = if leg.auto {
            curve::resample(&leg.points, STEP)?
        } else {
            curve::resample(&leg.points, curve::STEP)?
        };
        let skip = usize::from(!points.is_empty());
        let n = p.len();
        for (i, q) in p.into_iter().enumerate().skip(skip) {
            points.push(q);
            let r = leg.radius.len();
            let near = if r == 0 {
                1.0
            } else {
                leg.radius[(i * (r - 1) / (n - 1).max(1)).min(r - 1)]
            };
            guess.push(near.max(0.5 * s.finest()));
            free.push(leg.auto && i > 0 && i + 1 < n);
        }
        marks.push(points.len() - 1);
    }
    let last = points.len().checked_sub(1).filter(|n| *n > 0)?;
    for (k, &m) in marks.iter().enumerate() {
        let both =
            k.checked_sub(1).is_none_or(|k| legs[k].auto) && legs.get(k).is_none_or(|l| l.auto);
        free[m] = both && !pinned.get(k).copied().unwrap_or(false);
    }
    let held: Vec<usize> = (0..=last).filter(|i| !free[*i]).collect();
    let any = free.iter().any(|f| *f);
    // Voxel stairs first: the way was one of whole voxels.
    if any {
        let mut sizes = guess.clone();
        let r = median(&mut sizes).unwrap_or(1.0);
        points = curve::smooth(
            &points,
            STEP,
            (0.7 * r).clamp(1.2 * s.finest().min(1.0), 2.5),
            &held,
        );
    }
    for round in 0..if any { 4 } else { 0 } {
        if cancel() {
            return None;
        }
        let reach = |i: usize| ((guess[i] / STEP) as usize).clamp(2, 6);
        let mut moved: Vec<(Option<Vec3>, f64)> = (0..=last).map(|i| (None, guess[i])).collect();
        each(&mut moved, |i, out| {
            if !free[i] {
                *out = (Some(Vec3::ZERO), out.1);
                return;
            }
            let k = reach(i);
            let t = points[(i + k).min(last)] - points[i.saturating_sub(k)];
            let Some(f) = t.try_normalize().and_then(|t| frame(points[i], t)) else {
                return;
            };
            if let Ok(found) = section::find(s, &f, guess[i], level) {
                let [x, y] = found.measures.centre;
                let r = found.measures.equivalent / 2.0;
                if x.hypot(y) <= r.max(1.0) {
                    *out = (Some(f.u * x + f.v * y), r);
                }
            }
        });
        // Where no section was found the neighbors' movement fades out over 4 mm.
        let known: Vec<Option<Vec3>> = moved.iter().map(|m| m.0).collect();
        let shift: Vec<Vec3> = (0..=last)
            .map(|i| {
                known[i].unwrap_or_else(|| {
                    let find = |sign: isize| {
                        (1..=8isize).find_map(|k| {
                            let j = i.checked_add_signed(sign * k).filter(|j| *j <= last)?;
                            known[j].map(|v| (k as f64, v))
                        })
                    };
                    match (find(-1), find(1)) {
                        (Some((a, x)), Some((b, y))) => (x * b + y * a) / (a + b),
                        (Some((a, x)), None) | (None, Some((a, x))) => x * (1.0 - a / 9.0),
                        _ => Vec3::ZERO,
                    }
                })
            })
            .collect();
        for i in 0..=last {
            guess[i] = moved[i].1;
            points[i] += shift[i];
        }
        unfold(&mut points, &guess, &free);
        let sigma = if round < 2 { 1.6 } else { 1.0 };
        points = curve::smooth(&points, STEP, sigma, &held);
        // Ends that may move are not held to a single section's middle.
        for (end, inner) in [(0, 1), (last, last - 1)] {
            if free[end] && last > 4 {
                let far = if end == 0 { 3 } else { last - 3 };
                let line = points[inner] + (points[inner] - points[far]) * 0.5;
                points[end] = (points[end] + line) * 0.5;
            }
        }
    }
    let curve = Curve::new(&points)?;
    let mut along = Vec::with_capacity(points.len());
    let mut sum = 0.0;
    for i in 0..=last {
        if i > 0 {
            sum += points[i].distance(points[i - 1]);
        }
        along.push(sum);
    }
    let k = curve.length() / sum.max(1e-9);
    let guides: Vec<(f64, Vec3)> = marks.iter().map(|&m| (along[m] * k, points[m])).collect();
    let manual: Vec<(f64, f64)> = legs
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.auto)
        .map(|(i, _)| (guides[i].0, guides[i + 1].0))
        .collect();
    let mut doubts: Vec<Stretch> = legs
        .iter()
        .enumerate()
        .filter(|(_, l)| l.auto && l.weak)
        .map(|(i, _)| Stretch {
            from: guides[i].0,
            to: guides[i + 1].0,
            doubt: Doubt::Dim,
        })
        .collect();
    doubts.extend(look(s, &curve, &manual, level));
    if cancel() {
        return None;
    }
    Some(Line {
        curve,
        guides,
        manual,
        doubts,
        radius: guess,
    })
}

/// Walks the finished line and notes what is unusual about it.
fn look(s: &Sampler, curve: &Curve, manual: &[(f64, f64)], level: &Level) -> Vec<Stretch> {
    const MM: f64 = 1.0;
    let n = (curve.length() / MM) as usize + 1;
    let mut size: Vec<(f64, f64)> = vec![(f64::NAN, f64::NAN); n];
    let radius = |i: usize| {
        // A free estimate at each place: the shortest way out.
        let f = curve.at(i as f64 * MM);
        let half = (level.lumen + level.ground) / 2.0;
        let mut r = Vec::with_capacity(16);
        for k in 0..16 {
            let (sin, cos) = (std::f64::consts::TAU * f64::from(k) / 16.0).sin_cos();
            let mut d = 0.0;
            while d < 25.0 {
                let v = f64::from(s.at(f.p + (f.u * cos + f.v * sin) * d));
                if v.is_nan() || v < half {
                    break;
                }
                d += 0.3;
            }
            r.push(d);
        }
        median(&mut r).unwrap_or(1.0).max(0.3)
    };
    each(&mut size, |i, out| {
        let f = curve.at(i as f64 * MM);
        out.1 = mean_at(s, f.p, s.finest().clamp(0.3, 1.0));
        if let Ok(x) = section::find(s, &f, radius(i), level) {
            out.0 = x.measures.equivalent;
        }
    });
    let window = |from: isize, to: isize, value: usize| -> Option<f64> {
        let mut v: Vec<f64> = (from.max(0)..to.min(n as isize))
            .map(|i| {
                if value == 0 {
                    size[i as usize].0
                } else {
                    size[i as usize].1
                }
            })
            .filter(|v| v.is_finite())
            .collect();
        if v.len() < 3 { None } else { median(&mut v) }
    };
    let mut flags: Vec<(usize, Doubt)> = Vec::new();
    for (i, &(here, _)) in size.iter().enumerate().take(n) {
        let at = i as isize;
        if let (Some(a), Some(b)) = (window(at - 14, at - 3, 0), window(at + 4, at + 15, 0)) {
            if here < 0.5 * a.min(b) {
                flags.push((i, Doubt::Neck));
            }
            if a.max(b) > 1.9 * a.min(b)
                && let (Some(x), Some(y)) = (window(at - 5, at, 0), window(at + 1, at + 6, 0))
                && x.max(y) > 1.7 * x.min(y)
            {
                flags.push((i, Doubt::Jump));
            }
        }
        if let (Some(a), Some(b)) = (window(at - 9, at - 1, 1), window(at + 2, at + 10, 1))
            && (a - b).abs() > 0.3 * level.contrast()
        {
            flags.push((i, Doubt::Shade));
        }
        let w = (0.5 * window(at - 3, at + 4, 0).unwrap_or(4.0)).clamp(1.5, 8.0);
        let at = i as f64 * MM;
        if at > w && at + w < curve.length() && curve.at(at - w).t.dot(curve.at(at + w).t) < 0.1 {
            flags.push((i, Doubt::Bend));
        }
    }
    let mut out: Vec<Stretch> = Vec::new();
    for doubt in [Doubt::Neck, Doubt::Jump, Doubt::Shade, Doubt::Bend] {
        for (i, _) in flags.iter().filter(|f| f.1 == doubt) {
            let at = *i as f64 * MM;
            if manual.iter().any(|(a, b)| at >= *a && at <= *b) {
                continue;
            }
            match out
                .last_mut()
                .filter(|s| s.doubt == doubt && at - s.to < 4.0)
            {
                Some(s) => s.to = at,
                None => out.push(Stretch {
                    from: at,
                    to: at,
                    doubt,
                }),
            }
        }
    }
    out.sort_by(|a, b| a.from.total_cmp(&b.from));
    out
}
