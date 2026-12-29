//! Smart Brush: from the voxels under a brush, those that belong to the tissue it started in.
//!
//! The first press looks at the voxels around the pointer and learns their middle value and
//! spread (robustly: median and MAD, never below the noise of the picture). A voxel under the
//! brush is then judged by three things: how well its value fits, whether it can be reached from
//! the middle of the brush without a detour or a jump, and what a border there would cost.
//! The last is settled for all voxels at once by a minimum cut, which prefers short borders along
//! real edges to ragged ones through noise.

use std::collections::BinaryHeap;

use lean_geometry::Vec3;

use crate::edit::faces;
use crate::grid::{Block, Grid};
use crate::image::Image;
use crate::{Cancel, Cancelled, cut, grow, walk};

/// How the voxels are judged. The product uses [`Solver::Hybrid`]; the others stay for the
/// comparison in `tests/brush.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Solver {
    /// Everything under the brush.
    Plain,
    /// Values near that of the tissue, connected to the middle.
    Tolerance,
    /// Cheap to reach from the middle.
    Geodesic,
    /// Random walker with the middle as object and unlikely voxels as background.
    Walker,
    /// Minimum cut with values alone.
    Cut,
    /// Minimum cut with values and reach.
    Hybrid,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub radius_mm: f64,
    /// 0..1: how far values may lie from the tissue.
    pub tolerance: f64,
    /// 0..1: how strongly borders stop the brush.
    pub edge: f64,
    /// Across this axis only the slice of the pointer.
    pub flat: Option<usize>,
    pub solver: Solver,
    /// With more voxels than this around the brush, the border is first sought between merged
    /// voxels and then drawn between the voxels themselves.
    pub voxels: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            radius_mm: 10.0,
            tolerance: 0.5,
            edge: 0.5,
            flat: None,
            solver: Solver::Hybrid,
            voxels: 60_000,
        }
    }
}

/// What a stroke started in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tissue {
    pub middle: f64,
    pub spread: f64,
    pub noise: f64,
}

impl Tissue {
    /// A stroke may follow a slow change of brightness, but not jump to another tissue.
    fn follow(&self, seen: f64) -> Self {
        let most = 0.5 * self.spread;
        Self {
            middle: self.middle + (0.3 * (seen - self.middle)).clamp(-most, most),
            ..*self
        }
    }
}

/// Voxels under a brush.
pub struct Dab {
    pub block: Block,
    pub set: Vec<u8>,
    /// For the next touch of the same stroke.
    pub tissue: Tissue,
}

fn block(g: &Grid, at: Vec3, mm: f64, flat: Option<usize>) -> Block {
    let c = g.voxel(at);
    let by = g.reach(mm);
    let n = g.n();
    let mut lo = [0i64; 3];
    let mut hi = [0i64; 3];
    for a in 0..3 {
        let r = if flat == Some(a) {
            0.0
        } else {
            by[a] as f64 + 0.5
        };
        lo[a] = (c[a] - r).round() as i64;
        hi[a] = (c[a] + r).round() as i64;
    }
    Block::between(lo, hi, n)
}

/// One touch of the brush at a place in the patient. `known` is the tissue of the stroke; without
/// it the tissue is learned here. Voxels set in `wall` are never taken and nothing passes them.
pub fn dab(
    i: Image<'_>,
    g: &Grid,
    at: Vec3,
    s: &Settings,
    known: Option<Tissue>,
    wall: impl Fn(Block) -> Option<Vec<u8>>,
    cancel: Cancel<'_>,
) -> Result<Option<Dab>, Cancelled> {
    let r = s.radius_mm;
    // A rim outside of the brush lets the border be judged from both sides.
    let b = block(g, at, r * 1.3 + 1.0, s.flat);
    if b.is_empty() {
        return Ok(None);
    }
    let mut far = vec![0f32; b.len()];
    crate::parallel(&mut far, b.n[0], 1 << 15, |first, part| {
        for (k, d) in part.iter_mut().enumerate() {
            *d = g.world(b.place(first + k).map(|v| v as f64)).distance(at) as f32;
        }
    });
    // On a slice the pointer may lie a little off the voxel centers.
    let near = far.iter().copied().fold(f32::INFINITY, f32::min);
    let under = |k: usize| f64::from(far[k]) <= r || far[k] == near;
    if s.solver == Solver::Plain {
        return Ok(Some(Dab {
            block: b,
            set: (0..b.len()).map(|k| u8::from(under(k))).collect(),
            tissue: known.unwrap_or(Tissue {
                middle: 0.0,
                spread: 0.0,
                noise: 0.0,
            }),
        }));
    }
    let mut v = i.read(b);
    // Many thousand differences say enough; an odd step meets every line of a slice.
    let rows = (b.len() >> 16) | 1;
    let raw = grow::noise_of_rows(&v, b, rows);
    if s.solver != Solver::Tolerance {
        grow::soften(&mut v, b, s.flat);
        grow::soften(&mut v, b, s.flat);
    }
    let noise = grow::noise_of_rows(&v, b, rows).max(raw * 0.25).max(1e-6);
    // The middle of the brush: a third of it, but at least the voxels around the pointer.
    let small = g.spacing().iter().copied().fold(f64::INFINITY, f64::min);
    let core = (r * 0.3).clamp(small * 1.6, 5.0);
    let tissue = match known {
        Some(t) => t,
        None => {
            let Some(t) = tissue(&v, &far, small, core, raw.max(noise)) else {
                return Ok(None);
            };
            Tissue {
                spread: t.spread.max(noise),
                noise,
                ..t
            }
        }
    };
    let walls = wall(b);
    let free = |k: usize| walls.as_ref().is_none_or(|w| w[k] == 0);
    // How many spreads still belong.
    let most = 1.6 * 2.6f64.powf(s.tolerance * 2.0 - 1.0) * 1.7;
    let off = |k: usize| {
        let z = (f64::from(v[k]) - tissue.middle).abs() / tissue.spread;
        if z.is_finite() { z } else { 1e6 }
    };
    // Where the brush starts from: fitting voxels in its middle, or the nearest fitting ones.
    let mut start = Vec::new();
    let first = (0..b.len())
        .filter(|k| free(*k))
        .min_by(|a, b| far[*a].total_cmp(&far[*b]));
    // What lies behind a wall is not in the middle, however near it is.
    if let Some(first) = first {
        let mut seen = vec![false; b.len()];
        seen[first] = true;
        let mut stack = vec![first];
        while let Some(k) = stack.pop() {
            if off(k) <= most * 0.7 && f64::from(far[k]) <= core {
                start.push(k);
            }
            faces(b, b.place(k), s.flat, |j| {
                if !seen[j] && free(j) && f64::from(far[j]) <= core {
                    seen[j] = true;
                    stack.push(j);
                }
            });
        }
    }
    if start.is_empty() {
        let best = (0..b.len())
            .filter(|&k| under(k) && free(k) && off(k) <= most)
            .min_by(|a, b| far[*a].total_cmp(&far[*b]));
        match best {
            Some(k) => start.push(k),
            None => return Ok(None),
        }
    }
    let near = Near {
        b,
        mm: g.spacing(),
        v: &v,
        far: &far,
        start: &start,
        most,
    };
    let by = merging(b, near.mm, s);
    let object = if by == [1; 3] {
        near.object(s, &tissue, &free, cancel)?
    } else {
        near.merged(by, s, &tissue, &free, cancel)?
    };
    if cancel() {
        return Err(Cancelled);
    }
    // Only what hangs together with the start, and only under the brush.
    let mut set = vec![0u8; b.len()];
    let mut stack = start;
    for k in &stack {
        set[*k] = 1;
    }
    while let Some(k) = stack.pop() {
        faces(b, b.place(k), s.flat, |j| {
            if set[j] == 0 && object[j] != 0 && under(j) && free(j) {
                set[j] = 1;
                stack.push(j);
            }
        });
    }
    let mut taken: Vec<f32> = (0..b.len())
        .filter(|k| set[*k] != 0 && f64::from(far[*k]) <= r * 0.6)
        .map(|k| v[k])
        .collect();
    let tissue = match grow::robust(&mut taken) {
        Some((seen, _)) if known.is_some() => tissue.follow(seen),
        _ => tissue,
    };
    Ok(Some(Dab {
        block: b,
        set,
        tissue,
    }))
}

/// What a solver looks at: the voxels around the brush.
struct Near<'a> {
    b: Block,
    mm: [f64; 3],
    v: &'a [f32],
    far: &'a [f32],
    start: &'a [usize],
    most: f64,
}

/// How many voxels to merge along each axis: the finest axes first, so that the merged ones
/// become even.
fn merging(b: Block, mm: [f64; 3], s: &Settings) -> [usize; 3] {
    let mut by = [1; 3];
    let size = |a: usize, by: &[usize; 3]| b.n[a].div_ceil(by[a]);
    while size(0, &by) * size(1, &by) * size(2, &by) > s.voxels.max(1) {
        let finest = (0..3)
            .filter(|a| s.flat != Some(*a) && size(*a, &by) > 4)
            .min_by(|x, y| (mm[*x] * by[*x] as f64).total_cmp(&(mm[*y] * by[*y] as f64)));
        let Some(a) = finest else { break };
        by[a] += 1;
    }
    by
}

impl Near<'_> {
    fn object(
        &self,
        s: &Settings,
        tissue: &Tissue,
        free: &impl Fn(usize) -> bool,
        cancel: Cancel<'_>,
    ) -> Result<Vec<u8>, Cancelled> {
        let (b, mm, v, far, start, most) =
            (self.b, self.mm, self.v, self.far, self.start, self.most);
        let r = s.radius_mm;
        let off = |k: usize| {
            let z = (f64::from(v[k]) - tissue.middle).abs() / tissue.spread;
            if z.is_finite() { z } else { 1e6 }
        };
        Ok(match s.solver {
            Solver::Plain => Vec::new(),
            Solver::Tolerance => (0..b.len())
                .map(|k| u8::from(off(k) <= most && free(k)))
                .collect(),
            Solver::Geodesic => {
                let cost = reach(v, b, mm, s, tissue, start, free, most);
                cost.iter()
                    .map(|c| u8::from(f64::from(*c) <= r * 1.25 + 1.0))
                    .collect()
            }
            Solver::Walker => walked(v, b, mm, s, tissue, start, free, &off, most, cancel)?,
            Solver::Cut | Solver::Hybrid => {
                let good: Vec<f32> = if s.solver == Solver::Hybrid {
                    let sides = sides(v, tissue, most);
                    (0..b.len())
                        .map(|k| {
                            let d = f64::from(v[k]) - tissue.middle;
                            let g = sides[usize::from(d > 0.0)].good(d.abs());
                            if g.is_finite() {
                                g.max(-3.0) as f32
                            } else {
                                -3.0
                            }
                        })
                        .collect()
                } else {
                    (0..b.len())
                        .map(|k| (1.0 - (off(k) / most).powi(2)).max(-3.0) as f32)
                        .collect()
                };
                let cost =
                    (s.solver == Solver::Hybrid).then(|| detour(&good, b, mm, s, start, free, far));
                cutting(v, b, mm, s, tissue, start, free, &good, cost, cancel)?
            }
        })
    }

    /// The same between blocks of `by` voxels. A block takes the mean of its voxels. Along the
    /// border that is found, every voxel then goes to the side whose values it is nearer to.
    fn merged(
        &self,
        by: [usize; 3],
        s: &Settings,
        tissue: &Tissue,
        free: &impl Fn(usize) -> bool,
        cancel: Cancel<'_>,
    ) -> Result<Vec<u8>, Cancelled> {
        let b = self.b;
        let c = Block {
            lo: [0; 3],
            n: std::array::from_fn(|a| b.n[a].div_ceil(by[a])),
        };
        let cell = |k: usize| {
            let p = [k % b.n[0], k / b.n[0] % b.n[1], k / (b.n[0] * b.n[1])];
            c.index(std::array::from_fn(|a| p[a] / by[a]))
        };
        let mut v = vec![0f32; c.len()];
        let mut far = vec![0f32; c.len()];
        // Voxels, those with a value, those behind a wall.
        let mut count = vec![[0u32; 3]; c.len()];
        for k in 0..b.len() {
            let i = cell(k);
            far[i] += self.far[k];
            count[i][0] += 1;
            count[i][2] += u32::from(!free(k));
            if self.v[k].is_finite() {
                v[i] += self.v[k];
                count[i][1] += 1;
            }
        }
        for (i, n) in count.iter().enumerate() {
            far[i] /= n[0].max(1) as f32;
            v[i] = if n[1] > 0 {
                v[i] / n[1] as f32
            } else {
                f32::NAN
            };
        }
        let mut start: Vec<usize> = self.start.iter().map(|k| cell(*k)).collect();
        start.sort_unstable();
        start.dedup();
        let open = |i: usize| count[i][2] * 2 <= count[i][0];
        let coarse = Near {
            b: c,
            mm: std::array::from_fn(|a| self.mm[a] * by[a] as f64),
            v: &v,
            far: &far,
            start: &start,
            most: self.most,
        };
        let found = coarse.object(s, tissue, &open, cancel)?;
        // Of every block near the border: the mean values on both sides, and how far inside it is.
        #[derive(Clone, Copy)]
        enum At {
            All(u8),
            Border(f32, f32),
        }
        let around = |i: usize, f: &mut dyn FnMut(usize)| {
            let p = c.place(i);
            let of = |a: usize| p[a].saturating_sub(1)..(p[a] + 2).min(c.n[a]);
            for z in of(2) {
                for y in of(1) {
                    for x in of(0) {
                        f(c.index([x, y, z]));
                    }
                }
            }
        };
        let at: Vec<At> = (0..c.len())
            .map(|i| {
                let (mut sum, mut n) = ([0f32; 2], [0f32; 2]);
                around(i, &mut |j| {
                    if v[j].is_finite() {
                        sum[usize::from(found[j])] += v[j];
                        n[usize::from(found[j])] += 1.0;
                    }
                });
                if n[0] == 0.0 || n[1] == 0.0 {
                    At::All(found[i])
                } else {
                    At::Border(sum[0] / n[0], sum[1] / n[1])
                }
            })
            .collect();
        let side = |x: usize, y: usize, z: usize| f32::from(found[c.index([x, y, z])]) * 2.0 - 1.0;
        let decide = |k: usize| -> u8 {
            let (out, own) = match at[cell(k)] {
                At::All(l) => return l,
                At::Border(out, own) => (out, own),
            };
            // Between the middles of the blocks: 1 inside, -1 outside.
            let p = [k % b.n[0], k / b.n[0] % b.n[1], k / (b.n[0] * b.n[1])];
            let q: [(usize, usize, f32); 3] = std::array::from_fn(|a| {
                let x = ((p[a] as f32 + 0.5) / by[a] as f32 - 0.5).clamp(0.0, (c.n[a] - 1) as f32);
                let lo = x as usize;
                (lo, (lo + 1).min(c.n[a] - 1), x - lo as f32)
            });
            let mut inside = 0.0;
            for corner in 0..8 {
                let pick = |a: usize| {
                    let (lo, hi, t) = q[a];
                    if corner >> a & 1 == 0 {
                        (lo, 1.0 - t)
                    } else {
                        (hi, t)
                    }
                };
                let [x, y, z] = [pick(0), pick(1), pick(2)];
                inside += x.1 * y.1 * z.1 * side(x.0, y.0, z.0);
            }
            let apart = (own - out).abs();
            let clear = (f64::from(apart) / tissue.noise / 4.0).min(1.0) as f32;
            let like = if apart > 0.0 && self.v[k].is_finite() {
                (((self.v[k] - out).abs() - (self.v[k] - own).abs()) / apart).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            u8::from(inside + 1.5 * clear * like > 0.0)
        };
        let mut out = vec![0u8; b.len()];
        crate::parallel(&mut out, b.n[0], 1 << 14, |first, part| {
            for (k, o) in part.iter_mut().enumerate() {
                *o = decide(first + k);
            }
        });
        Ok(out)
    }
}

/// The tissue in the middle of the brush. Close to a border the middle also holds voxels of the
/// neighbour, and the pointer may be on a voxel that is part of both: from the value under the
/// pointer the search climbs to the nearest heap of like values (mean shift).
pub(crate) fn tissue(v: &[f32], far: &[f32], small: f64, core: f64, noise: f64) -> Option<Tissue> {
    let (middle, spread) = learn(v, far, small * 1.3, core, noise)?;
    Some(Tissue {
        middle,
        // Never below what is left of the noise after softening.
        spread: spread.max(noise * 0.3).max(1e-6),
        noise,
    })
}

fn learn(v: &[f32], far: &[f32], close: f64, core: f64, noise: f64) -> Option<(f64, f64)> {
    let pick = |mm: f64, ok: &dyn Fn(f64) -> bool| -> Vec<f32> {
        v.iter()
            .zip(far)
            .filter(|(v, d)| f64::from(**d) <= mm && v.is_finite() && ok(f64::from(**v)))
            .map(|(v, _)| *v)
            .collect()
    };
    let least = f64::from(far.iter().copied().fold(f32::INFINITY, f32::min));
    let (mut middle, _) = grow::robust(&mut pick(close.max(least), &|_| true))?;
    let mut all = pick(core.max(least), &|_| true);
    all.sort_unstable_by(f32::total_cmp);
    let wide = f64::from(all[all.len() * 9 / 10] - all[all.len() / 10]);
    let window = (2.0 * noise).max(wide * 0.2);
    for _ in 0..20 {
        let (mut sum, mut w) = (0.0, 0.0);
        for x in &all {
            let k = ((f64::from(*x) - middle) / window).powi(2);
            if k < 9.0 {
                let k = (-k / 2.0).exp();
                sum += f64::from(*x) * k;
                w += k;
            }
        }
        if w > 0.0 {
            middle = sum / w;
        }
    }
    let near: Vec<f32> = all
        .into_iter()
        .filter(|x| (f64::from(*x) - middle).abs() <= 2.0 * window)
        .collect();
    grow::robust(&mut near.clone()).or(Some((middle, 0.0)))
}

/// How far a value may lie from the tissue on one side: up to `cut` it speaks for it, from
/// `cut` to `soft` it says little (a border blurred between two tissues), beyond against it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Side {
    pub cut: f64,
    pub soft: f64,
}

/// Weight of a value between the tissue and the middle of the border.
const LITTLE: f64 = 0.25;

impl Side {
    fn good(&self, x: f64) -> f64 {
        if x <= self.cut {
            1.0 - (1.0 - LITTLE) * (x / self.cut).powi(2)
        } else if x <= self.soft {
            LITTLE * (self.soft - x) / (self.soft - self.cut)
        } else {
            1.0 - (1.0 + (x - self.soft) / self.cut).powi(2)
        }
    }
}

/// Looks for the neighbouring tissues, darker and brighter: the first peak of the values under
/// and around the brush. The border to it lies half way.
pub(crate) fn sides(v: &[f32], t: &Tissue, most: f64) -> [Side; 2] {
    let own = most * t.spread;
    let mut out = [Side {
        cut: own,
        soft: own,
    }; 2];
    // Bins of half a spread, out to 400 spreads; the rest lies in the last one.
    const N: usize = 800;
    let mut bins = [vec![0f64; N], vec![0f64; N]];
    let mut all = 0.0;
    for x in v {
        let d = f64::from(*x) - t.middle;
        if d.is_finite() {
            all += 1.0;
            let at = (d.abs() / t.spread * 2.0) as usize;
            bins[usize::from(d > 0.0)][at.min(N - 1)] += 1.0;
        }
    }
    for (side, bins) in out.iter_mut().zip(&bins) {
        let at = |i: i64| bins.get(i.unsigned_abs() as usize).copied().unwrap_or(0.0);
        // Wider windows further out: a tissue has about the same number of voxels, not of bins.
        let near = |i: usize| -> f64 {
            let w = 2 + (i / 12) as i64;
            (-w..=w).map(|k| at(i as i64 + k)).sum::<f64>()
        };
        let mut low = near(0);
        let mut peak: Option<(f64, usize)> = None;
        for i in 2..N {
            let n = near(i);
            match peak {
                None => {
                    low = low.min(n);
                    if n > low * 1.6 + 1.0 && n > all * 0.04 {
                        peak = Some((n, i));
                    }
                }
                Some((most, _)) if n > most => peak = Some((n, i)),
                Some((most, _)) if n < most * 0.7 => break,
                Some(_) => {}
            }
        }
        let peak = peak
            .map(|(_, i)| (i as f64 + 0.5) / 2.0)
            .or_else(|| hidden(bins, all));
        if let Some(at) = peak {
            let half = at * t.spread / 2.0;
            side.cut = own.min(half);
            side.soft = half.max(side.cut);
        }
    }
    out
}

/// Millimeters from the start, longer across jumps and through voxels that do not fit.
#[allow(clippy::too_many_arguments)]
fn reach(
    v: &[f32],
    b: Block,
    mm: [f64; 3],
    s: &Settings,
    t: &Tissue,
    start: &[usize],
    free: &impl Fn(usize) -> bool,
    most: f64,
) -> Vec<f32> {
    let step = [1usize, b.n[0], b.n[0] * b.n[1]];
    let weight = 1.5 * 9f64.powf(s.edge * 2.0 - 1.0);
    let still = 1.5 * t.noise;
    let mut cost = vec![f32::INFINITY; b.len()];
    let mut heap = BinaryHeap::new();
    for k in start {
        cost[*k] = 0.0;
        heap.push((std::cmp::Reverse(0u32), *k as u32));
    }
    while let Some((std::cmp::Reverse(c), k)) = heap.pop() {
        let k = k as usize;
        let now = f32::from_bits(c);
        if now > cost[k] {
            continue;
        }
        faces(b, b.place(k), s.flat, |j| {
            if !free(j) || !v[j].is_finite() {
                return;
            }
            let d = k.abs_diff(j);
            let l = if d == step[2] && b.n[2] > 1 {
                mm[2]
            } else if d == step[1] {
                mm[1]
            } else {
                mm[0]
            };
            let jump = (f64::from((v[j] - v[k]).abs()) - still).max(0.0) / t.noise;
            let off = ((f64::from(v[j]) - t.middle).abs() / t.spread / most - 0.6).max(0.0);
            let new = now + (l * (1.0 + 4.0 * off * off) + weight * (0.35 * jump).min(6.0)) as f32;
            if new < cost[j] {
                cost[j] = new;
                heap.push((std::cmp::Reverse(new.to_bits()), j as u32));
            }
        });
    }
    cost
}

/// How much better, per voxel, two bells have to be than one, and how far they lie apart.
const GAIN: f64 = 0.01;
const APART: f64 = 2.2;

/// A neighbour whose values run into those of the tissue shows no peak of its own. It is there
/// when two bells explain the values clearly better than one. Its distance in spreads.
fn hidden(bins: &[f64], all: f64) -> Option<f64> {
    const LAST: usize = 24;
    let x = |i: usize| (i as f64 + 0.5) / 2.0;
    let bell = |d: f64, s: f64| (-(d / s).powi(2) / 2.0).exp() / s;
    let count: f64 = bins[..LAST].iter().sum();
    if count < all * 0.1 || count < 40.0 {
        return None;
    }
    // Shares of the tissue, of the neighbour and of anything else, by expectation maximization.
    let fit = |p: Option<f64>, wide: f64| -> (f64, f64) {
        let mut w = [0.6, if p.is_some() { 0.3 } else { 0.0 }, 0.1];
        let mut like = 0.0;
        for _ in 0..12 {
            let mut sum = [0.0; 3];
            like = 0.0;
            for (i, n) in bins[..LAST].iter().enumerate().filter(|(_, n)| **n > 0.0) {
                let part = [
                    w[0] * 2.0 * bell(x(i), wide),
                    w[1] * p.map_or(0.0, |p| bell(x(i) - p, wide)),
                    w[2] * 0.2,
                ];
                let total: f64 = part.iter().sum::<f64>().max(1e-300);
                like += n * total.ln();
                for (s, q) in sum.iter_mut().zip(part) {
                    *s += n * q / total;
                }
            }
            w = sum.map(|s| s / count);
        }
        (like / count, w[1])
    };
    // The spread was learned from few voxels: a wider bell has to be ruled out as well.
    const WIDE: [f64; 5] = [0.8, 1.0, 1.25, 1.6, 2.0];
    let one = WIDE
        .map(|w| fit(None, w).0)
        .into_iter()
        .fold(f64::MIN, f64::max);
    let ((like, share), p, wide) = (4..22)
        .map(|k| f64::from(k) * 0.4)
        .flat_map(|p| WIDE.map(|w| (fit(Some(p), w), p, w)))
        .max_by(|a, b| a.0.0.total_cmp(&b.0.0))?;
    (like - one > GAIN && share > 0.12 && p >= APART * wide).then_some(p)
}

/// How much longer than straight the way to each voxel is, millimeters. Voxels that do not fit
/// make it longer, and so does coming back from them: what lies behind a film or a gap is
/// something else, although it looks the same.
fn detour(
    good: &[f32],
    b: Block,
    mm: [f64; 3],
    s: &Settings,
    start: &[usize],
    free: &impl Fn(usize) -> bool,
    far: &[f32],
) -> Vec<f32> {
    let step = [1usize, b.n[0], b.n[0] * b.n[1]];
    let weight = s.radius_mm * 0.8 * 4f64.powf(s.edge * 2.0 - 1.0);
    let mut cost = vec![f32::INFINITY; b.len()];
    let mut heap = BinaryHeap::new();
    for k in start {
        cost[*k] = 0.0;
        heap.push((std::cmp::Reverse(0u32), *k as u32));
    }
    while let Some((std::cmp::Reverse(c), k)) = heap.pop() {
        let k = k as usize;
        let now = f32::from_bits(c);
        if now > cost[k] {
            continue;
        }
        faces(b, b.place(k), s.flat, |j| {
            if !free(j) {
                return;
            }
            let d = k.abs_diff(j);
            let l = if d == step[2] && b.n[2] > 1 {
                mm[2]
            } else if d == step[1] {
                mm[1]
            } else {
                mm[0]
            };
            let (from, to) = (f64::from(good[k]), f64::from(good[j]));
            let bad = (-to).clamp(0.0, 2.0);
            let back = (to.min(0.6) - from.max(-1.0)).max(0.0);
            let back = if from < 0.3 { back } else { 0.0 };
            let new = now + (l * (1.0 + 3.0 * bad) + weight * back) as f32;
            if new < cost[j] {
                cost[j] = new;
                heap.push((std::cmp::Reverse(new.to_bits()), j as u32));
            }
        });
    }
    // Steps run along the axes: a slanting way is up to 1.7 times as long without a detour.
    cost.iter()
        .zip(far)
        .map(|(c, f)| (c - 1.7 * f).max(0.0))
        .collect()
}

/// How little a border between two neighbours costs, 0..1.
fn like(a: f32, b: f32, t: &Tissue, edge: f64) -> f64 {
    let scale = t.noise * (4.5 - 3.0 * edge);
    let d = f64::from(a - b) / scale;
    if d.is_finite() { (-d * d).exp() } else { 0.0 }
}

#[allow(clippy::too_many_arguments)]
fn walked(
    v: &[f32],
    b: Block,
    mm: [f64; 3],
    s: &Settings,
    t: &Tissue,
    start: &[usize],
    free: &impl Fn(usize) -> bool,
    off: &impl Fn(usize) -> f64,
    most: f64,
    cancel: Cancel<'_>,
) -> Result<Vec<u8>, Cancelled> {
    let step = [1usize, b.n[0], b.n[0] * b.n[1]];
    let mut mark: Vec<u8> = (0..b.len())
        .map(|k| {
            if !free(k) || off(k) > most * 1.6 {
                2
            } else {
                0
            }
        })
        .collect();
    for k in start {
        mark[*k] = 1;
    }
    let link: Vec<[f32; 3]> = (0..b.len())
        .map(|k| {
            let p = [k % b.n[0], k / b.n[0] % b.n[1], k / step[2]];
            std::array::from_fn(|a| {
                if p[a] + 1 < b.n[a] {
                    ((like(v[k], v[k + step[a]], t, s.edge) + 1e-3) * (mm[0] / mm[a]).powi(2))
                        as f32
                } else {
                    0.0
                }
            })
        })
        .collect();
    let x = walk::solve(&link, &mark, b, 150, cancel)?;
    Ok((0..b.len())
        .map(|k| u8::from(x[k] > 0.5 && off(k) <= most * 1.6))
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn cutting(
    v: &[f32],
    b: Block,
    mm: [f64; 3],
    s: &Settings,
    t: &Tissue,
    start: &[usize],
    free: &impl Fn(usize) -> bool,
    good: &[f32],
    detour: Option<Vec<f32>>,
    cancel: Cancel<'_>,
) -> Result<Vec<u8>, Cancelled> {
    const UNIT: f64 = 1000.0;
    let step = [1usize, b.n[0], b.n[0] * b.n[1]];
    let mut terminal: Vec<i32> = (0..b.len())
        .map(|k| {
            if !free(k) {
                return -cut::HARD;
            }
            let mut good = f64::from(good[k]);
            if let Some(d) = &detour {
                good -= (f64::from(d[k]) / s.radius_mm * 1.6).min(4.0);
            }
            (good.max(-3.0) * UNIT) as i32
        })
        .collect();
    for k in start {
        terminal[*k] = cut::HARD;
    }
    // Per area of the border: a face between two voxels counts more, the larger it is.
    let volume = mm[0] * mm[1] * mm[2];
    let whole = 1.4;
    let link: Vec<[i32; 3]> = (0..b.len())
        .map(|k| {
            let p = [k % b.n[0], k / b.n[0] % b.n[1], k / step[2]];
            std::array::from_fn(|a| {
                if p[a] + 1 < b.n[a] && s.flat != Some(a) {
                    let face = (volume / mm[a]) / volume.powf(2.0 / 3.0);
                    let l = like(v[k], v[k + step[a]], t, s.edge) + 0.03;
                    (l * face * whole * UNIT) as i32
                } else {
                    0
                }
            })
        })
        .collect();
    cut::solve(cut::Graph { terminal, link }, b, cancel)
}
