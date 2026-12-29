//! Numbers of a segment, from its voxels in source resolution.
//!
//! Volume is the number of voxels times what one voxel takes of the patient, never the slice
//! thickness of the header. Surface area counts how often straight lines in 13 directions cross
//! the border (Crofton; Lehmann and Legland), which has no staircase error. Lengths run between
//! voxel centers. Padding belongs to the volume that was drawn but has no value: it is counted
//! and left out of the statistics.

use std::collections::BTreeMap;

use lean_geometry::Vec3;

use crate::contour::slice;
use crate::grid::{Block, Grid};
use crate::image::Image;
use crate::mask::Mask;
use crate::{Cancel, Cancelled};

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub voxels: u64,
    pub mm3: f64,
    pub area_mm2: f64,
    /// Box of the voxels with their full size, along the axes of the grid, millimeters.
    pub size_mm: [f64; 3],
    pub block: Block,
    /// Mean place in the patient (LPS, millimeters).
    pub center: Vec3,
    /// Longest distance between two of its voxels, and the two places.
    pub longest_mm: f64,
    pub longest: [Vec3; 2],
    /// The largest section across the slices of the volume: slice, mm².
    pub widest: (usize, f64),
}

impl Shape {
    pub fn ml(&self) -> f64 {
        self.mm3 / 1000.0
    }
    /// Diameter of the sphere of the same volume.
    pub fn sphere_mm(&self) -> f64 {
        (6.0 * self.mm3 / std::f64::consts::PI).cbrt()
    }
}

pub fn volume_mm3(m: &Mask, g: &Grid) -> f64 {
    if g.is_even() {
        return m.count() as f64 * g.voxel_mm3(0);
    }
    let counts = m.slice_counts();
    counts
        .iter()
        .enumerate()
        .map(|(z, c)| *c as f64 * g.voxel_mm3(z))
        .sum()
}

/// Area of the section with one slice.
pub fn section_mm2(m: &Mask, g: &Grid, axis: usize, at: usize) -> f64 {
    let b = slice(m.n(), axis, at);
    (b.lo[2]..b.end()[2])
        .map(|z| {
            let mut count = 0;
            for y in b.lo[1]..b.end()[1] {
                if axis == 0 {
                    count += usize::from(m.get([b.lo[0], y, z]));
                } else {
                    m.runs(y, z, |a, e| count += e - a);
                }
            }
            count as f64 * face_mm2(g, axis, z)
        })
        .sum()
}

/// What a voxel of slice `z` covers of a section across `axis`.
fn face_mm2(g: &Grid, axis: usize, z: usize) -> f64 {
    if axis == 2 {
        g.step(0).cross(g.step(1)).length()
    } else {
        g.voxel_mm3(z) / g.plane_gap(axis)
    }
}

/// The areas of all sections across the three axes.
pub fn sections(m: &Mask, g: &Grid, cancel: Cancel<'_>) -> Result<[Vec<f64>; 3], Cancelled> {
    let n = m.n();
    let mut out = n.map(|n| vec![0.0; n]);
    let b = m.bounds();
    let mut across = vec![0i64; n[0] + 1];
    for z in b.lo[2]..b.end()[2] {
        if cancel() {
            return Err(Cancelled);
        }
        across.fill(0);
        let mut all = 0;
        let rows = b.lo[1]..b.end()[1];
        for (y, area) in rows.clone().zip(&mut out[1][rows]) {
            let mut row = 0;
            m.runs(y, z, |a, e| {
                row += e - a;
                across[a] += 1;
                across[e] -= 1;
            });
            *area += row as f64 * face_mm2(g, 1, z);
            all += row;
        }
        out[2][z] = all as f64 * face_mm2(g, 2, z);
        let mut open = 0;
        for (x, area) in out[0].iter_mut().enumerate() {
            open += across[x];
            *area += open as f64 * face_mm2(g, 0, z);
        }
    }
    Ok(out)
}

pub fn shape(m: &Mask, g: &Grid, cancel: Cancel<'_>) -> Result<Option<Shape>, Cancelled> {
    let counts = m.slice_counts();
    let voxels: u64 = counts.iter().sum();
    if voxels == 0 {
        return Ok(None);
    }
    let block = m.bounds();
    let pixel = g.step(0).cross(g.step(1)).length();
    let widest = counts
        .iter()
        .enumerate()
        .max_by_key(|c| (c.1, std::cmp::Reverse(c.0)))
        .map_or((0, 0.0), |(z, c)| (z, *c as f64 * pixel));
    // The mean place, every slice with the volume it stands for.
    let (mut at, mut weight) = (Vec3::new(0.0, 0.0, 0.0), 0.0);
    let mut ends: Vec<[usize; 3]> = Vec::new();
    for z in block.lo[2]..block.end()[2] {
        if cancel() {
            return Err(Cancelled);
        }
        let (mut sx, mut sy, mut c) = (0.0, 0.0, 0.0);
        for y in block.lo[1]..block.end()[1] {
            let mut edge = [usize::MAX, 0];
            m.runs(y, z, |a, e| {
                let k = (e - a) as f64;
                sx += (a + e - 1) as f64 / 2.0 * k;
                sy += y as f64 * k;
                c += k;
                edge = [edge[0].min(a), e - 1];
            });
            if edge[0] != usize::MAX {
                ends.push([edge[0], y, z]);
                if edge[1] != edge[0] {
                    ends.push([edge[1], y, z]);
                }
            }
        }
        if c > 0.0 {
            let w = c * g.voxel_mm3(z);
            at += g.offset([sx / c, sy / c, z as f64]) * w;
            weight += w;
        }
    }
    let (longest_mm, longest) = longest(&ends, g);
    let size_mm = std::array::from_fn(|a| {
        if a == 2 && !g.is_even() {
            let (first, last) = (block.lo[2], block.end()[2] - 1);
            let half = |z| g.voxel_mm3(z) / pixel / 2.0;
            return g.height(2, last as f64) - g.height(2, first as f64) + half(first) + half(last);
        }
        block.n[a] as f64 * g.step(a).length()
    });
    Ok(Some(Shape {
        voxels,
        mm3: volume_mm3(m, g),
        area_mm2: area_mm2(m, g, cancel)?,
        size_mm,
        block,
        center: g.origin() + at * (1.0 / weight),
        longest_mm,
        longest,
        widest,
    }))
}

/// The two points that are furthest apart. Only the ends of the rows can be, and of those only
/// pairs whose distances from the middle add up to more than the best so far are looked at.
fn longest(ends: &[[usize; 3]], g: &Grid) -> (f64, [Vec3; 2]) {
    let places: Vec<Vec3> = ends.iter().map(|p| g.offset(p.map(|v| v as f64))).collect();
    let n = places.len().max(1) as f64;
    let mid = places.iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, p| a + *p) * (1.0 / n);
    let mut far: Vec<(f64, Vec3)> = places.iter().map(|p| (p.distance(mid), *p)).collect();
    far.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut best = (0.0, [mid; 2]);
    // A long start value: from the furthest point to the furthest from it, and back once.
    let mut p = far.first().map_or(mid, |f| f.1);
    for _ in 0..3 {
        if let Some(q) = far
            .iter()
            .map(|f| f.1)
            .max_by(|a, b| a.distance(p).total_cmp(&b.distance(p)))
        {
            if q.distance(p) > best.0 {
                best = (q.distance(p), [p, q]);
            }
            p = q;
        }
    }
    for i in 0..far.len() {
        if far[i].0 * 2.0 <= best.0 {
            break;
        }
        for j in i + 1..far.len() {
            if far[i].0 + far[j].0 <= best.0 {
                break;
            }
            let d = far[i].1.distance(far[j].1);
            if d > best.0 {
                best = (d, [far[i].1, far[j].1]);
            }
        }
    }
    (best.0, best.1.map(|p| g.origin() + p))
}

/// The 13 directions to a neighbour voxel; the others are their opposites.
const WAYS: [[i64; 3]; 13] = [
    [1, 0, 0],
    [0, 1, 0],
    [0, 0, 1],
    [1, 1, 0],
    [1, -1, 0],
    [1, 0, 1],
    [1, 0, -1],
    [0, 1, 1],
    [0, 1, -1],
    [1, 1, 1],
    [1, 1, -1],
    [1, -1, 1],
    [1, -1, -1],
];

/// The part of all directions in space that lies nearest to each of the 13.
fn shares(g: &Grid) -> [f64; 13] {
    let unit = WAYS.map(|w| {
        let v = g.step(0) * w[0] as f64 + g.step(1) * w[1] as f64 + g.step(2) * w[2] as f64;
        v * (1.0 / v.length())
    });
    const N: usize = 40_000;
    let mut hits = [0u32; 13];
    let turn = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    for i in 0..N {
        // Half a sphere: a direction and its opposite are the same line.
        let z = (i as f64 + 0.5) / N as f64;
        let r = (1.0 - z * z).sqrt();
        let (s, c) = (turn * i as f64).sin_cos();
        let d = Vec3::new(r * c, r * s, z);
        let best = (0..13)
            .max_by(|&a, &b| d.dot(unit[a]).abs().total_cmp(&d.dot(unit[b]).abs()))
            .unwrap_or(0);
        hits[best] += 1;
    }
    hits.map(|h| f64::from(h) / N as f64)
}

/// Surface area: a border element is crossed by lines of direction `u` as often as its shadow
/// along `u` is wide, on average over all directions half of its area.
pub fn area_mm2(m: &Mask, g: &Grid, cancel: Cancel<'_>) -> Result<f64, Cancelled> {
    let b = m.bounds();
    if b.is_empty() {
        return Ok(0.0);
    }
    let n = m.n();
    let shares = shares(g);
    let words = n[0].div_ceil(64);
    let first = b.lo[0] / 64;
    let last = ((b.end()[0]) / 64).min(words - 1);
    // Each slice pair on its own, so that uneven slices take their own distance.
    let mut sum = 0.0;
    for z in b.lo[2] as i64 - 1..b.end()[2] as i64 {
        if cancel() {
            return Err(Cancelled);
        }
        let mut crossed = [0u64; 13];
        for (k, w) in WAYS.iter().enumerate() {
            // The two ends of a step in the direction: (x, y, z) and its neighbour above, for a
            // step that stays in the slice `z` itself.
            let (dx, dy, dz) = if w[2] < 0 {
                (-w[0], -w[1], 1)
            } else {
                (w[0], w[1], w[2])
            };
            if dz == 0 && z < b.lo[2] as i64 {
                continue;
            }
            let word = |x: i64, y: i64, z: i64| -> u64 {
                if x < 0 || y < 0 || z < 0 {
                    return 0;
                }
                let (x, y, z) = (x as usize, y as usize, z as usize);
                if x >= words || y >= n[1] || z >= n[2] {
                    0
                } else {
                    m.word(x, y, z)
                }
            };
            for y in b.lo[1] as i64 - 1..=b.end()[1] as i64 {
                for x in first as i64 - 1..=last as i64 + 1 {
                    let here = word(x, y, z);
                    // The neighbour's bits moved onto the voxel they belong to.
                    let (q, r) = (y + dy, z + dz);
                    let there = match dx {
                        0 => word(x, q, r),
                        1 => word(x, q, r) >> 1 | word(x + 1, q, r) << 63,
                        _ => word(x, q, r) << 1 | word(x - 1, q, r) >> 63,
                    };
                    crossed[k] += u64::from((here ^ there).count_ones());
                }
            }
        }
        for (k, w) in WAYS.iter().enumerate() {
            if crossed[k] == 0 {
                continue;
            }
            let (volume, length) = if w[2] == 0 {
                let at = (z.max(0) as usize).min(n[2] - 1);
                let l = (g.step(0) * w[0] as f64 + g.step(1) * w[1] as f64).length();
                (g.voxel_mm3(at), l)
            } else {
                // Between two slices: the space from center to center.
                let (lo, hi) = (z.max(0) as f64, (z + 1).min(n[2] as i64 - 1) as f64);
                let up = if g.is_even() || hi <= lo {
                    g.step(2)
                } else {
                    g.offset([0.0, 0.0, hi]) - g.offset([0.0, 0.0, lo])
                };
                let pixel = g.step(0).cross(g.step(1));
                let l =
                    (g.step(0) * w[0] as f64 + g.step(1) * w[1] as f64 + up * w[2] as f64).length();
                (pixel.dot(up).abs(), l)
            };
            // Lines along the step: one for each `volume / length` mm² across them.
            sum += shares[k] * crossed[k] as f64 * volume / length;
        }
    }
    Ok(2.0 * sum)
}

/// Statistics of the calibrated values.
#[derive(Clone, Debug, PartialEq)]
pub struct Values {
    /// Voxels with a value, and those that are padding.
    pub used: u64,
    pub padding: u64,
    pub mean: f64,
    pub deviation: f64,
    pub min: f64,
    pub max: f64,
    pub median: f64,
    /// 5, 25, 75 and 95 percent of the voxels lie at or below.
    pub percentiles: [f64; 4],
    /// Equal steps from `min` to `max`.
    pub histogram: Vec<u64>,
}

pub const BINS: usize = 96;

/// Exact values: every stored number is counted with the calibration of its own slice.
pub fn values(m: &Mask, i: Image<'_>, cancel: Cancel<'_>) -> Result<Option<Values>, Cancelled> {
    let b = m.bounds();
    if b.is_empty() {
        return Ok(None);
    }
    let mut counts = vec![0u32; 65536];
    let mut all: BTreeMap<u64, u64> = BTreeMap::new();
    let mut padding = 0u64;
    // Order-preserving bits of a finite number.
    let key = |v: f64| {
        let k = (v + 0.0).to_bits();
        if k >> 63 == 1 { !k } else { k | 1 << 63 }
    };
    let back = |k: u64| f64::from_bits(if k >> 63 == 1 { k & !(1 << 63) } else { !k });
    let mut flush = |counts: &mut [u32], z: usize| {
        let c = i.calibration(z);
        for (code, n) in counts.iter_mut().enumerate() {
            if *n == 0 {
                continue;
            }
            let n = u64::from(std::mem::take(n));
            if c.is_padding(code as u16) {
                padding += n;
            } else {
                *all.entry(key(c.exact(code as u16))).or_default() += n;
            }
        }
    };
    let same = |a: usize, b: usize| {
        let (x, y) = (i.calibration(a), i.calibration(b));
        x.exact(0) == y.exact(0)
            && x.exact(1) == y.exact(1)
            && [0u16, 1, 65535]
                .iter()
                .all(|c| x.is_padding(*c) == y.is_padding(*c))
            && format!("{x:?}") == format!("{y:?}")
    };
    let mut held = 0u64;
    for z in b.lo[2]..b.end()[2] {
        if cancel() {
            return Err(Cancelled);
        }
        if held > 0 && (!same(z - 1, z) || held > 1 << 30) {
            flush(&mut counts, z - 1);
            held = 0;
        }
        for y in b.lo[1]..b.end()[1] {
            let row = i.row(y, z);
            m.runs(y, z, |a, e| {
                held += (e - a) as u64;
                for c in &row[a..e] {
                    counts[usize::from(*c)] += 1;
                }
            });
        }
    }
    flush(&mut counts, b.end()[2] - 1);
    let used: u64 = all.values().sum();
    if used == 0 {
        return Ok(None);
    }
    let list: Vec<(f64, u64)> = all.iter().map(|(k, n)| (back(*k), *n)).collect();
    let mean = list.iter().map(|(v, n)| v * *n as f64).sum::<f64>() / used as f64;
    let var = list
        .iter()
        .map(|(v, n)| (v - mean).powi(2) * *n as f64)
        .sum::<f64>()
        / used as f64;
    let below = |p: f64| {
        let want = ((used as f64 * p).ceil() as u64).max(1);
        let mut have = 0;
        list.iter()
            .find(|(_, n)| {
                have += n;
                have >= want
            })
            .map_or(list[list.len() - 1].0, |v| v.0)
    };
    let (min, max) = (list[0].0, list[list.len() - 1].0);
    let mut histogram = vec![0; BINS];
    for (v, n) in &list {
        let at = if max > min {
            (v - min) / (max - min)
        } else {
            0.0
        };
        histogram[((at * BINS as f64) as usize).min(BINS - 1)] += n;
    }
    Ok(Some(Values {
        used,
        padding,
        mean,
        deviation: var.sqrt(),
        min,
        max,
        median: below(0.5),
        percentiles: [0.05, 0.25, 0.75, 0.95].map(below),
        histogram,
    }))
}
