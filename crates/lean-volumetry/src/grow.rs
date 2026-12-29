//! Growing from points and choosing by value.

use std::collections::VecDeque;

use crate::brush;
use crate::edit::faces;
use crate::grid::{Block, Grid};
use crate::image::Image;
use crate::mask::{Edit, Mask};
use crate::{Cancel, Cancelled};

/// Every voxel whose value lies in `lo..=hi`, in a block.
pub fn threshold(
    i: Image<'_>,
    lo: f64,
    hi: f64,
    b: Block,
    cancel: Cancel<'_>,
) -> Result<Mask, Cancelled> {
    let n = i.n();
    let mut out = Edit::new(&Mask::new(n));
    let end = b.end();
    // Slices of a tile together on each thread.
    let first = b.lo[2] / 8;
    let last = end[2].div_ceil(8);
    let jobs = crate::threads(b.len(), 1 << 21);
    let words = n[0].div_ceil(64);
    for start in (first..last).step_by(jobs) {
        if cancel() {
            return Err(Cancelled);
        }
        let rows: Vec<Vec<(usize, usize, usize, u64)>> = std::thread::scope(|s| {
            let work: Vec<_> = (start..(start + jobs).min(last))
                .map(|t| {
                    s.spawn(move || {
                        let mut out = Vec::new();
                        for z in (t * 8).max(b.lo[2])..(t * 8 + 8).min(end[2]) {
                            let c = i.calibration(z);
                            for y in b.lo[1]..end[1] {
                                let row = i.row(y, z);
                                for w in 0..words {
                                    let (x0, x1) = (w * 64, (w * 64 + 64).min(n[0]));
                                    if x1 <= b.lo[0] || x0 >= end[0] {
                                        continue;
                                    }
                                    let mut bits = 0u64;
                                    for (k, &code) in row[x0..x1].iter().enumerate() {
                                        let v = c.exact(code);
                                        let on = v >= lo && v <= hi && !c.is_padding(code);
                                        bits |= u64::from(on) << k;
                                    }
                                    if x0 < b.lo[0] {
                                        bits &= u64::MAX << (b.lo[0] - x0);
                                    }
                                    if x1 > end[0] {
                                        bits &= u64::MAX >> (64 - (end[0] - x0));
                                    }
                                    if bits != 0 {
                                        out.push((w, y, z, bits));
                                    }
                                }
                            }
                        }
                        out
                    })
                })
                .collect();
            work.into_iter().filter_map(|w| w.join().ok()).collect()
        });
        for (w, y, z, bits) in rows.into_iter().flatten() {
            out.change(w, y, z, |_| bits);
        }
    }
    Ok(out.finish())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Accepted values; found from the surroundings of the seeds when `None`.
    pub range: Option<(f64, f64)>,
    /// How many robust deviations around the seeds still belong, without a range.
    pub spread: f64,
    /// 0: borders do not stop the growth. 1: already weak ones do.
    pub edge: f64,
    /// Furthest place from a seed, millimeters.
    pub reach_mm: f64,
    /// Steps over a corner as well.
    pub corners: bool,
    /// Across this axis only the slice of the seed.
    pub flat: Option<usize>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            range: None,
            spread: 2.5,
            edge: 0.5,
            reach_mm: 60.0,
            corners: false,
            flat: None,
        }
    }
}

/// What a growth found, and with which values.
pub struct Grown {
    pub mask: Mask,
    pub range: (f64, f64),
    /// It reached the furthest allowed distance somewhere: a hint that it runs out.
    pub at_limit: bool,
}

/// Middle and robust deviation (scaled MAD) of finite values.
pub fn robust(v: &mut Vec<f32>) -> Option<(f64, f64)> {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return None;
    }
    let mid = v.len() / 2;
    let m = *v.select_nth_unstable_by(mid, f32::total_cmp).1;
    for x in v.iter_mut() {
        *x = (*x - m).abs();
    }
    let d = *v.select_nth_unstable_by(mid, f32::total_cmp).1;
    Some((f64::from(m), f64::from(d) * 1.4826))
}

/// The noise of a region from differences of neighbours, which a slow change of the tissue does
/// not raise.
pub fn noise(v: &[f32], b: Block) -> f64 {
    noise_of_rows(v, b, 1)
}

/// The same from every `step`th row.
pub(crate) fn noise_of_rows(v: &[f32], b: Block, step: usize) -> f64 {
    let mut d: Vec<f32> = v
        .chunks_exact(b.n[0].max(1))
        .step_by(step)
        .flat_map(|r| r.windows(2).map(|w| w[1] - w[0]))
        .collect();
    robust(&mut d).map_or(0.0, |(_, s)| s / std::f64::consts::SQRT_2)
}

/// Grows from `seeds` through connected voxels of like value. `stop` holds voxels that must not
/// be entered (negative marks, protected segments).
pub fn grow(
    i: Image<'_>,
    g: &Grid,
    seeds: &[[usize; 3]],
    limits: Limits,
    stop: Option<&Mask>,
    cancel: Cancel<'_>,
) -> Result<Option<Grown>, Cancelled> {
    let n = i.n();
    let mut by = g.reach(limits.reach_mm);
    if let Some(a) = limits.flat {
        by[a] = 0;
    }
    let mut b = Block::default();
    for s in seeds {
        b = b.union(&Block { lo: *s, n: [1; 3] }.grown(by, n));
    }
    if b.is_empty() {
        return Ok(None);
    }
    let mut v = i.read(b);
    let sigma = noise(&v, b);
    if cancel() {
        return Err(Cancelled);
    }
    let range = match limits.range {
        Some(r) => r,
        None => {
            let mut all: Option<(f64, f64)> = None;
            for s in seeds {
                let Some(one) = around(&v, b, g, *s, limits, sigma) else {
                    continue;
                };
                all = Some(all.map_or(one, |a| (a.0.min(one.0), a.1.max(one.1))));
            }
            match all {
                Some(r) => r,
                None => return Ok(None),
            }
        }
    };
    // A little smoothing, no wider than the noise asks for: single noisy voxels neither stop nor
    // carry the growth.
    if sigma > (range.1 - range.0) * 0.12 && limits.range.is_none() {
        soften(&mut v, b, limits.flat);
    }
    let blocked = stop.map(|m| m.read(b));
    // The jump between two neighbours that counts as a border.
    let jump = if limits.edge > 0.0 {
        ((range.1 - range.0) / 2.0).max(sigma) * (2.2 - 1.9 * limits.edge.min(1.0))
    } else {
        f64::INFINITY
    };
    let most = limits.reach_mm * limits.reach_mm;
    let mut out = vec![0u8; b.len()];
    let mut queue = VecDeque::new();
    for s in seeds {
        let k = b.index(*s);
        if out[k] == 0 && blocked.as_ref().is_none_or(|m| m[k] == 0) {
            out[k] = 1;
            queue.push_back((k, *s));
        }
    }
    let mut at_limit = false;
    let mut steps = 0usize;
    while let Some((k, from)) = queue.pop_front() {
        steps += 1;
        if steps.is_multiple_of(1 << 18) && cancel() {
            return Err(Cancelled);
        }
        let p = b.place(k);
        let here = f64::from(v[k]);
        let mut look = |j: usize| {
            if out[j] != 0 || blocked.as_ref().is_some_and(|m| m[j] != 0) {
                return;
            }
            let x = f64::from(v[j]);
            if !(x >= range.0 && x <= range.1) || (x - here).abs() > jump {
                return;
            }
            let q = b.place(j);
            let d = g.offset(q.map(|a| a as f64)) - g.offset(from.map(|a| a as f64));
            if d.length_squared() > most {
                at_limit = true;
                return;
            }
            out[j] = 1;
            queue.push_back((j, from));
        };
        if limits.corners {
            let mut one = [1; 3];
            if let Some(a) = limits.flat {
                one[a] = 0;
            }
            let around = Block { lo: p, n: [1; 3] }.grown(one, n).intersection(&b);
            for m in 0..around.len() {
                look(b.index(around.place(m)));
            }
        } else {
            faces(b, p, limits.flat, &mut look);
        }
    }
    Ok(Some(Grown {
        mask: Mask::from_bytes(n, b, &out),
        range,
        at_limit,
    }))
}

/// The values that belong to the tissue at a seed: out to half way to the neighbouring tissues.
fn around(
    v: &[f32],
    b: Block,
    g: &Grid,
    seed: [usize; 3],
    limits: Limits,
    sigma: f64,
) -> Option<(f64, f64)> {
    let mut by = g.reach(12.0);
    if let Some(a) = limits.flat {
        by[a] = 0;
    }
    let near = Block {
        lo: seed,
        n: [1; 3],
    }
    .grown(by, b.end())
    .intersection(&b);
    let at = g.offset(seed.map(|p| p as f64));
    let mut some: Vec<f32> = (0..near.len()).map(|k| v[b.index(near.place(k))]).collect();
    let far: Vec<f32> = (0..near.len())
        .map(|k| (g.offset(near.place(k).map(|p| p as f64)) - at).length() as f32)
        .collect();
    soften(&mut some, near, limits.flat);
    let small = g.spacing().iter().copied().fold(f64::INFINITY, f64::min);
    let t = brush::tissue(&some, &far, small, 3.0, sigma)?;
    let [lo, hi] = brush::sides(&some, &t, limits.spread * 1.1);
    Some((t.middle - lo.soft, t.middle + hi.soft))
}

/// Mean of a voxel (twice) and its neighbours across the faces; padding takes no part.
pub(crate) fn soften(v: &mut [f32], b: Block, flat: Option<usize>) {
    let old = v.to_vec();
    let step = [1, b.n[0], b.n[0] * b.n[1]];
    crate::parallel(v, b.n[0], 1 << 16, |first, part| {
        for (k, x) in part.iter_mut().enumerate() {
            let i = first + k;
            if !old[i].is_finite() {
                continue;
            }
            let at = [i % b.n[0], i / b.n[0] % b.n[1], i / step[2]];
            let (mut sum, mut w) = (old[i] * 2.0, 2.0);
            for a in 0..3 {
                if flat == Some(a) {
                    continue;
                }
                let mut take = |j: usize| {
                    if old[j].is_finite() {
                        sum += old[j];
                        w += 1.0;
                    }
                };
                if at[a] > 0 {
                    take(i - step[a]);
                }
                if at[a] + 1 < b.n[a] {
                    take(i + step[a]);
                }
            }
            *x = sum / w;
        }
    });
}
