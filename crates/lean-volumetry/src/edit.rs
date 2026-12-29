//! Changes of shape: margins, holes, islands, smoothing, splitting.
//!
//! Sizes are millimeters. The border of the volume is not an edge of the structure: shrinking does
//! not eat into a structure that leaves the volume.

use std::collections::BinaryHeap;

use crate::distance;
use crate::grid::{Block, Grid};
use crate::mask::Mask;
use crate::{Cancel, Cancelled};

/// `flat`: every slice across this axis on its own, instead of the whole body.
pub type Flat = Option<usize>;

fn around(m: &Mask, g: &Grid, mm: f64, flat: Flat) -> Block {
    let mut by = g.reach(mm + 1e-6).map(|v| v + 1);
    if let Some(a) = flat {
        by[a] = 0;
    }
    m.bounds().grown(by, m.n())
}

pub fn expand(
    m: &Mask,
    g: &Grid,
    mm: f64,
    flat: Flat,
    cancel: Cancel<'_>,
) -> Result<Mask, Cancelled> {
    let b = around(m, g, mm, flat);
    let d = distance::squared(&m.read(b), b, g, flat, cancel)?;
    let most = limit(mm);
    let out: Vec<u8> = d.iter().map(|d| u8::from(*d <= most)).collect();
    Ok(Mask::from_bytes(m.n(), b, &out))
}

pub fn shrink(
    m: &Mask,
    g: &Grid,
    mm: f64,
    flat: Flat,
    cancel: Cancel<'_>,
) -> Result<Mask, Cancelled> {
    let b = around(m, g, mm, flat);
    let not: Vec<u8> = m.read(b).iter().map(|v| 1 - v).collect();
    let d = distance::squared(&not, b, g, flat, cancel)?;
    let most = limit(mm);
    let out: Vec<u8> = d.iter().map(|d| u8::from(*d > most)).collect();
    Ok(Mask::from_bytes(m.n(), b, &out))
}

/// Squared reach; a voxel exactly `mm` away counts.
fn limit(mm: f64) -> f32 {
    ((mm + 1e-4) * (mm + 1e-4)) as f32
}

/// Takes away what is thinner than about twice `mm`.
pub fn open(m: &Mask, g: &Grid, mm: f64, flat: Flat, c: Cancel<'_>) -> Result<Mask, Cancelled> {
    let s = shrink(m, g, mm, flat, c)?;
    Ok(expand(&s, g, mm, flat, c)?.and(m))
}

/// Closes gaps narrower than about twice `mm`.
pub fn close(m: &Mask, g: &Grid, mm: f64, flat: Flat, c: Cancel<'_>) -> Result<Mask, Cancelled> {
    let e = expand(m, g, mm, flat, c)?;
    Ok(shrink(&e, g, mm, flat, c)?.or(m))
}

/// Fills background that cannot reach the outside. With `most` only holes up to that many mm³.
pub fn fill_holes(
    m: &Mask,
    g: &Grid,
    most: Option<f64>,
    flat: Flat,
    cancel: Cancel<'_>,
) -> Result<Mask, Cancelled> {
    let mut by = [1; 3];
    if let Some(a) = flat {
        by[a] = 0;
    }
    let b = m.bounds().grown(by, m.n());
    if b.is_empty() {
        return Ok(m.clone());
    }
    let mut v = m.read(b);
    // 0 background, 1 structure, 2 seen. Background that touches the border of the box is outside.
    let mut stack = Vec::new();
    let mut part = Vec::new();
    for start in 0..v.len() {
        if start % (1 << 20) == 0 && cancel() {
            return Err(Cancelled);
        }
        if v[start] != 0 {
            continue;
        }
        part.clear();
        stack.push(start);
        v[start] = 2;
        let mut outside = false;
        let mut mm3 = 0.0;
        while let Some(i) = stack.pop() {
            part.push(i);
            let p = b.place(i);
            mm3 += g.voxel_mm3(p[2]);
            outside |= (0..3)
                .any(|a| flat != Some(a) && (p[a] == b.lo[a] || p[a] == b.lo[a] + b.n[a] - 1));
            faces(b, p, flat, |j| {
                if v[j] == 0 {
                    v[j] = 2;
                    stack.push(j);
                }
            });
        }
        if !outside && most.is_none_or(|most| mm3 <= most) {
            for &i in &part {
                v[i] = 1;
            }
        }
    }
    for x in &mut v {
        *x = u8::from(*x == 1);
    }
    Ok(Mask::from_bytes(m.n(), b, &v))
}

/// The neighbours across a face, as indexes of the block.
#[inline]
pub(crate) fn faces(b: Block, p: [usize; 3], flat: Flat, mut f: impl FnMut(usize)) {
    let i = b.index(p);
    let step = [1, b.n[0], b.n[0] * b.n[1]];
    for a in 0..3 {
        if flat == Some(a) {
            continue;
        }
        if p[a] > b.lo[a] {
            f(i - step[a]);
        }
        if p[a] + 1 < b.lo[a] + b.n[a] {
            f(i + step[a]);
        }
    }
}

/// A connected part.
#[derive(Clone, Debug)]
pub struct Part {
    pub label: u32,
    pub voxels: u64,
    pub mm3: f64,
    /// One of its voxels.
    pub at: [usize; 3],
}

/// Parts that hang together across faces, the largest first, and the label of every voxel of the
/// block (0: background).
pub fn parts(
    m: &Mask,
    g: &Grid,
    flat: Flat,
    cancel: Cancel<'_>,
) -> Result<(Block, Vec<u32>, Vec<Part>), Cancelled> {
    let b = m.bounds();
    let v = m.read(b);
    label(&v, b, g, flat, cancel).map(|(l, p)| (b, l, p))
}

pub(crate) fn label(
    v: &[u8],
    b: Block,
    g: &Grid,
    flat: Flat,
    cancel: Cancel<'_>,
) -> Result<(Vec<u32>, Vec<Part>), Cancelled> {
    let mut labels = vec![0u32; v.len()];
    let mut out: Vec<Part> = Vec::new();
    let mut stack = Vec::new();
    for start in 0..v.len() {
        if start % (1 << 20) == 0 && cancel() {
            return Err(Cancelled);
        }
        if v[start] == 0 || labels[start] != 0 {
            continue;
        }
        let name = out.len() as u32 + 1;
        labels[start] = name;
        stack.push(start);
        let (mut voxels, mut mm3) = (0, 0.0);
        while let Some(i) = stack.pop() {
            let p = b.place(i);
            voxels += 1;
            mm3 += g.voxel_mm3(p[2]);
            faces(b, p, flat, |j| {
                if v[j] != 0 && labels[j] == 0 {
                    labels[j] = name;
                    stack.push(j);
                }
            });
        }
        out.push(Part {
            label: name,
            voxels,
            mm3,
            at: b.place(start),
        });
    }
    out.sort_by(|a, b| b.mm3.total_cmp(&a.mm3).then(a.label.cmp(&b.label)));
    Ok((labels, out))
}

/// Keeps the parts `want` says yes to.
pub fn choose(
    m: &Mask,
    g: &Grid,
    flat: Flat,
    cancel: Cancel<'_>,
    want: impl Fn(usize, &Part) -> bool,
) -> Result<Mask, Cancelled> {
    let (b, labels, parts) = parts(m, g, flat, cancel)?;
    let mut keep = vec![false; parts.len() + 1];
    for (rank, p) in parts.iter().enumerate() {
        keep[p.label as usize] = want(rank, p);
    }
    let out: Vec<u8> = labels.iter().map(|l| u8::from(keep[*l as usize])).collect();
    Ok(Mask::from_bytes(m.n(), b, &out))
}

/// The part nearest to a voxel, within `reach` voxels.
pub fn part_at(
    m: &Mask,
    g: &Grid,
    at: [usize; 3],
    reach: usize,
    cancel: Cancel<'_>,
) -> Result<Option<Mask>, Cancelled> {
    let (b, labels, _) = parts(m, g, None, cancel)?;
    let near = Block { lo: at, n: [1; 3] }
        .grown([reach; 3], m.n())
        .intersection(&b);
    let mut best: Option<(f64, u32)> = None;
    for i in 0..near.len() {
        let p = near.place(i);
        let l = labels[b.index(p)];
        if l == 0 {
            continue;
        }
        let d = (0..3).map(|a| p[a].abs_diff(at[a]).pow(2) as f64).sum();
        if best.is_none_or(|x| d < x.0) {
            best = Some((d, l));
        }
    }
    Ok(best.map(|(_, l)| {
        let out: Vec<u8> = labels.iter().map(|x| u8::from(*x == l)).collect();
        Mask::from_bytes(m.n(), b, &out)
    }))
}

/// Cuts a body at its necks. The body is worn down until it falls into at least two parts that
/// are not mere crumbs; those grow back, deepest voxels first, and meet at the neck.
pub fn split(m: &Mask, g: &Grid, cancel: Cancel<'_>) -> Result<Vec<Mask>, Cancelled> {
    let b = m.bounds().grown([1; 3], m.n());
    let v = m.read(b);
    let not: Vec<u8> = v.iter().map(|x| 1 - x).collect();
    let mut deep = distance::squared(&not, b, g, None, cancel)?;
    for d in &mut deep {
        *d = d.sqrt();
    }
    let most = deep
        .iter()
        .copied()
        .filter(|d| d.is_finite())
        .fold(0.0, f32::max);
    let whole: f64 = (0..v.len())
        .filter(|&i| v[i] != 0)
        .map(|i| g.voxel_mm3(b.place(i)[2]))
        .sum();
    let step =
        (g.spacing().iter().copied().fold(f64::INFINITY, f64::min) as f32 / 2.0).max(most / 60.0);
    let mut level = 0.0f32;
    let mut seeds = Vec::new();
    while level < most {
        let worn: Vec<u8> = deep.iter().map(|d| u8::from(*d > level)).collect();
        let (labels, parts) = label(&worn, b, g, None, cancel)?;
        // A crumb: under a hundredth of the body and not much deeper than the level itself.
        let real: Vec<&Part> = parts
            .iter()
            .filter(|p| {
                let peak = || {
                    (0..labels.len())
                        .filter(|&i| labels[i] == p.label)
                        .map(|i| deep[i])
                        .fold(0.0, f32::max)
                };
                p.mm3 >= whole * 0.01 || (p.mm3 >= whole * 0.001 && peak() > level * 1.4)
            })
            .collect();
        if real.len() >= 2 {
            seeds = labels
                .iter()
                .map(|l| {
                    real.iter()
                        .position(|p| p.label == *l)
                        .map_or(0, |i| i as u32 + 1)
                })
                .collect();
            break;
        }
        level += step;
    }
    if seeds.is_empty() {
        return Ok(vec![m.clone()]);
    }
    let mut heap: BinaryHeap<(u32, std::cmp::Reverse<usize>)> = (0..seeds.len())
        .filter(|&i| seeds[i] != 0)
        .map(|i| (deep[i].to_bits(), std::cmp::Reverse(i)))
        .collect();
    while let Some((_, std::cmp::Reverse(i))) = heap.pop() {
        let l = seeds[i];
        faces(b, b.place(i), None, |j| {
            if v[j] != 0 && seeds[j] == 0 {
                seeds[j] = l;
                heap.push((deep[j].to_bits(), std::cmp::Reverse(j)));
            }
        });
    }
    let n = seeds.iter().copied().max().unwrap_or(0);
    Ok((1..=n)
        .map(|l| {
            let out: Vec<u8> = seeds.iter().map(|x| u8::from(*x == l)).collect();
            Mask::from_bytes(m.n(), b, &out)
        })
        .collect())
}

/// Takes away what hangs on the body by a neck thinner than about twice `mm`: the main body after
/// an opening, grown back where the structure was.
pub fn cut_leaks(
    m: &Mask,
    g: &Grid,
    mm: f64,
    keep: Option<[usize; 3]>,
    cancel: Cancel<'_>,
) -> Result<Mask, Cancelled> {
    let worn = shrink(m, g, mm, None, cancel)?;
    let body = match keep {
        Some(at) => part_at(&worn, g, at, g.reach(mm * 2.0)[0], cancel)?,
        None => None,
    };
    let body = match body {
        Some(b) => b,
        None => choose(&worn, g, None, cancel, |rank, _| rank == 0)?,
    };
    if body.is_empty() {
        return Ok(m.clone());
    }
    Ok(expand(&body, g, mm * 1.25, None, cancel)?.and(m))
}

/// How the smoothed structure is cut from the blurred one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Half: convex corners shrink a little.
    Half,
    /// The level that keeps the number of voxels.
    KeepVolume,
}

/// Blurs with a Gaussian of standard deviation `mm` and cuts again.
pub fn smooth(
    m: &Mask,
    g: &Grid,
    mm: f64,
    level: Level,
    flat: Flat,
    cancel: Cancel<'_>,
) -> Result<Mask, Cancelled> {
    let b = around(m, g, mm * 3.0, flat);
    let v = m.read(b);
    let mut f: Vec<f32> = v.iter().map(|x| f32::from(*x)).collect();
    for a in 0..3 {
        if flat != Some(a) {
            blur(&mut f, b, g, a, mm);
        }
        if cancel() {
            return Err(Cancelled);
        }
    }
    let cut = match level {
        Level::Half => 0.5,
        Level::KeepVolume => {
            let want = v.iter().filter(|x| **x != 0).count();
            let mut bins = [0usize; 4097];
            for x in &f {
                bins[(x.clamp(0.0, 1.0) * 4096.0) as usize] += 1;
            }
            let mut have = 0;
            let mut at = 4096;
            while at > 0 && have + bins[at] <= want {
                have += bins[at];
                at -= 1;
            }
            (at as f32 + 1.0) / 4096.0
        }
    };
    // `cut` never reaches the empty background.
    let cut = cut.max(1e-3);
    let out: Vec<u8> = f.iter().map(|x| u8::from(*x >= cut)).collect();
    Ok(Mask::from_bytes(m.n(), b, &out))
}

/// Gaussian along one axis with the real distances; the border value goes on outside.
pub(crate) fn blur(f: &mut [f32], b: Block, g: &Grid, axis: usize, mm: f64) {
    let n = b.n[axis];
    let at: Vec<f64> = (0..n)
        .map(|i| g.height(axis, (b.lo[axis] + i) as f64))
        .collect();
    // One set of weights for each place: uneven slices need their own.
    let kernels: Vec<(usize, Vec<f32>)> = (0..n)
        .map(|i| {
            let first = at.partition_point(|z| *z < at[i] - 3.0 * mm);
            let end = at.partition_point(|z| *z <= at[i] + 3.0 * mm);
            let mut w: Vec<f64> = (first..end)
                .map(|j| (-((at[j] - at[i]) / mm).powi(2) / 2.0).exp())
                .collect();
            // Mirrored at the border, so that a structure that leaves the volume keeps its weight.
            for (j, w) in w.iter_mut().enumerate() {
                let z = at[first + j];
                let (lo, hi) = (2.0 * at[0] - z, 2.0 * at[n - 1] - z);
                for m in [lo, hi] {
                    if (m - at[i]).abs() <= 3.0 * mm && (m - z).abs() > 1e-9 {
                        *w += (-((m - at[i]) / mm).powi(2) / 2.0).exp();
                    }
                }
            }
            let sum: f64 = w.iter().sum();
            (first, w.iter().map(|w| (w / sum) as f32).collect())
        })
        .collect();
    let [nx, ny, _] = b.n;
    match axis {
        0 => crate::parallel(f, nx, 1 << 17, |_, part| {
            let mut old = vec![0.0; nx];
            for row in part.chunks_exact_mut(nx) {
                old.copy_from_slice(row);
                for (v, (first, w)) in row.iter_mut().zip(&kernels) {
                    *v = w.iter().zip(&old[*first..]).map(|(w, o)| w * o).sum();
                }
            }
        }),
        1 => crate::parallel(f, nx * ny, 1 << 17, |_, part| {
            let mut old = vec![0.0; nx * ny];
            for plane in part.chunks_exact_mut(nx * ny) {
                old.copy_from_slice(plane);
                for (row, (first, w)) in plane.chunks_exact_mut(nx).zip(&kernels) {
                    row.fill(0.0);
                    for (j, w) in w.iter().enumerate() {
                        let from = &old[(first + j) * nx..][..nx];
                        for (v, o) in row.iter_mut().zip(from) {
                            *v += w * o;
                        }
                    }
                }
            }
        }),
        _ => {
            let old = f.to_vec();
            let slice = nx * ny;
            crate::parallel(f, slice, 1 << 17, |first_z, part| {
                let from = first_z / slice;
                for (z, plane) in part.chunks_exact_mut(slice).enumerate() {
                    let (first, w) = &kernels[from + z];
                    plane.fill(0.0);
                    for (j, w) in w.iter().enumerate() {
                        let src = &old[(first + j) * slice..][..slice];
                        for (v, o) in plane.iter_mut().zip(src) {
                            *v += w * o;
                        }
                    }
                }
            });
        }
    }
}
