//! The slices between drawn slices.
//!
//! Shapes are blended as signed distance fields (Raya and Udupa) at the real heights of the
//! slices. Parts that belong together are first laid over each other by their centers, so that a
//! structure that runs aslant does not thin out half way. With a third drawn slice the change of
//! size follows a curve: the square of the width is what is interpolated, because in a round body
//! it is that which changes evenly (a sphere or an ellipsoid comes out exact). The drawn slices
//! themselves are never changed, and nothing is made outside of the first and the last of them.

use crate::contour::{plane, slice};
use crate::distance;
use crate::edit;
use crate::grid::{Block, Grid};
use crate::mask::{Edit, Mask};
use crate::{Cancel, Cancelled};

/// One part of a drawn slice.
struct Shape {
    set: Vec<u8>,
    center: [f64; 2],
    area: f64,
}

fn shapes(
    m: &Mask,
    g: &Grid,
    axis: usize,
    at: usize,
    c: Cancel<'_>,
) -> Result<Vec<Shape>, Cancelled> {
    let b = slice(m.n(), axis, at);
    let v = m.read(b);
    let (labels, parts) = edit::label(&v, b, g, Some(axis), c)?;
    let w = b.n[plane(axis)[0]];
    Ok(parts
        .iter()
        .map(|p| {
            let mut sum = [0.0; 2];
            let set: Vec<u8> = labels
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let on = *l == p.label;
                    if on {
                        sum[0] += (i % w) as f64;
                        sum[1] += (i / w) as f64;
                    }
                    u8::from(on)
                })
                .collect();
            let area = p.voxels as f64;
            Shape {
                set,
                center: sum.map(|s| s / area),
                area,
            }
        })
        .collect())
}

/// Parts of two slices that belong together: those that overlap, and of the rest the nearest,
/// when it is not further away than the two are wide.
fn groups(a: &[Shape], b: &[Shape], mm: [f64; 2]) -> Vec<(Vec<usize>, Vec<usize>)> {
    let mut link = vec![vec![false; b.len()]; a.len()];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            link[i][j] = x.set.iter().zip(&y.set).any(|(p, q)| p & q != 0);
        }
    }
    let far = |x: &Shape, y: &Shape| {
        ((x.center[0] - y.center[0]) * mm[0]).hypot((x.center[1] - y.center[1]) * mm[1])
    };
    let width = |x: &Shape| 2.0 * (x.area * mm[0] * mm[1] / std::f64::consts::PI).sqrt();
    let mut loose: Vec<(f64, usize, usize)> = Vec::new();
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            let single = !link[i].iter().any(|l| *l) && !link.iter().any(|r| r[j]);
            if single && far(x, y) <= width(x) + width(y) {
                loose.push((far(x, y), i, j));
            }
        }
    }
    loose.sort_by(|x, y| x.0.total_cmp(&y.0));
    for (_, i, j) in loose {
        if !link[i].iter().any(|l| *l) && !link.iter().any(|r| r[j]) {
            link[i][j] = true;
        }
    }
    let mut left: Vec<usize> = (0..a.len()).collect();
    let mut out = Vec::new();
    while let Some(first) = left.pop() {
        let (mut x, mut y) = (vec![first], Vec::new());
        loop {
            let more: Vec<usize> = (0..b.len())
                .filter(|j| !y.contains(j) && x.iter().any(|i| link[*i][*j]))
                .collect();
            let grown = !more.is_empty();
            y.extend(more);
            let more: Vec<usize> = left
                .iter()
                .copied()
                .filter(|i| y.iter().any(|j| link[*i][*j]))
                .collect();
            left.retain(|i| !more.contains(i));
            if !grown && more.is_empty() {
                break;
            }
            x.extend(more);
        }
        out.push((x, y));
    }
    for j in 0..b.len() {
        if !link.iter().any(|r| r[j]) {
            out.push((Vec::new(), vec![j]));
        }
    }
    out
}

/// Several parts as one field around their common center.
struct Field {
    d: Vec<f32>,
    center: [f64; 2],
    /// Depth of the deepest place.
    deep: f64,
}

/// For a disc of radius `r` the square of `r` minus the square of the distance from its center,
/// written with the depth `d` under its border.
fn round(d: f64, r: f64) -> f64 {
    d * (2.0 * r - d)
}

fn field(
    parts: &[&Shape],
    b: Block,
    g: &Grid,
    axis: usize,
    c: Cancel<'_>,
) -> Result<Field, Cancelled> {
    let mut set = vec![0u8; b.len()];
    let (mut sum, mut area) = ([0.0; 2], 0.0);
    for p in parts {
        for (s, v) in set.iter_mut().zip(&p.set) {
            *s |= v;
        }
        area += p.area;
        sum[0] += p.center[0] * p.area;
        sum[1] += p.center[1] * p.area;
    }
    let d = distance::signed(&set, b, g, Some(axis), c)?;
    Ok(Field {
        deep: f64::from(d.iter().copied().fold(0.0, f32::max)),
        d,
        center: sum.map(|s| s / area),
    })
}

impl Field {
    /// The value at a place measured from the center. Outside the slice the border goes on.
    fn at(&self, w: usize, h: usize, u: f64, v: f64) -> f32 {
        let x = (u + self.center[0]).clamp(0.0, w as f64 - 1.0);
        let y = (v + self.center[1]).clamp(0.0, h as f64 - 1.0);
        let (i, j) = (
            (x as usize).min(w.max(2) - 2),
            (y as usize).min(h.max(2) - 2),
        );
        let (a, b) = ((x - i as f64) as f32, (y - j as f64) as f32);
        let get = |i: usize, j: usize| self.d[j.min(h - 1) * w + i.min(w - 1)];
        (get(i, j) * (1.0 - a) + get(i + 1, j) * a) * (1.0 - b)
            + (get(i, j + 1) * (1.0 - a) + get(i + 1, j + 1) * a) * b
    }
}

/// The slices between the drawn slices `keys` (ascending) of a mask, across `axis`. The result
/// holds only new slices.
pub fn between(
    m: &Mask,
    g: &Grid,
    axis: usize,
    keys: &[usize],
    cancel: Cancel<'_>,
) -> Result<Mask, Cancelled> {
    let n = m.n();
    let [ua, va] = plane(axis);
    let (w, h) = (n[ua], n[va]);
    let mm = [g.step(ua).length(), g.step(va).length()];
    let height = |at: usize| g.height(axis, at as f64);
    let drawn: Vec<Vec<Shape>> = keys
        .iter()
        .map(|k| shapes(m, g, axis, *k, cancel))
        .collect::<Result<_, _>>()?;
    let mut out = Edit::new(&Mask::new(n));
    for i in 0..keys.len().saturating_sub(1) {
        let (from, to) = (keys[i], keys[i + 1]);
        if to <= from + 1 {
            continue;
        }
        let (ha, hb) = (height(from), height(to));
        let whole = slice(n, axis, from);
        for (x, y) in groups(&drawn[i], &drawn[i + 1], mm) {
            // A part without a partner ends here: it is not guessed how far it goes.
            if x.is_empty() || y.is_empty() {
                continue;
            }
            let pick = |s: &'_ [Shape], v: &[usize]| -> Result<Field, Cancelled> {
                let parts: Vec<&Shape> = v.iter().map(|k| &s[*k]).collect();
                field(&parts, whole, g, axis, cancel)
            };
            let a = pick(&drawn[i], &x)?;
            let b = pick(&drawn[i + 1], &y)?;
            // The slice beyond, when the group goes on there as it is.
            let beyond = |k: Option<usize>, own: &[Shape], v: &[usize]| {
                let next = &drawn[k.filter(|k| *k < drawn.len())?];
                let all: Vec<_> = groups(own, next, mm)
                    .into_iter()
                    .filter(|(p, q)| p.iter().any(|i| v.contains(i)) && !q.is_empty())
                    .collect();
                match all.as_slice() {
                    [(p, q)] if p.len() == v.len() => Some(pick(next, q)),
                    _ => None,
                }
            };
            let zero = beyond(i.checked_sub(1), &drawn[i], &x).transpose()?;
            let three = beyond(Some(i + 2), &drawn[i + 1], &y).transpose()?;
            let curved = zero.is_some() || three.is_some();
            let h0 = i.checked_sub(1).map_or(0.0, |k| height(keys[k]));
            let h3 = keys.get(i + 2).map_or(0.0, |k| height(*k));
            for at in from + 1..to {
                if cancel() {
                    return Err(Cancelled);
                }
                let t = (height(at) - ha) / (hb - ha);
                let curve = Curve::new(t, [h0, ha, hb, h3], [zero.is_some(), three.is_some()]);
                let center: [f64; 2] = std::array::from_fn(|k| {
                    curve.mix([
                        zero.as_ref().map_or(0.0, |f| f.center[k]),
                        a.center[k],
                        b.center[k],
                        three.as_ref().map_or(0.0, |f| f.center[k]),
                    ])
                });
                let mut set = vec![0u8; w * h];
                crate::parallel(&mut set, w, 1 << 16, |first, part| {
                    for (r, row) in part.chunks_exact_mut(w).enumerate() {
                        let v = (first / w + r) as f64 - center[1];
                        for (x, out) in row.iter_mut().enumerate() {
                            let u = x as f64 - center[0];
                            let p = f64::from(a.at(w, h, u, v));
                            let q = f64::from(b.at(w, h, u, v));
                            let d = if curved {
                                let other = |f: &Option<Field>| {
                                    f.as_ref()
                                        .map_or(0.0, |f| round(f64::from(f.at(w, h, u, v)), f.deep))
                                };
                                curve.mix([
                                    other(&zero),
                                    round(p, a.deep),
                                    round(q, b.deep),
                                    other(&three),
                                ])
                            } else {
                                curve.mix([0.0, p, q, 0.0])
                            };
                            *out = u8::from(d > 0.0);
                        }
                    }
                });
                out.write(slice(n, axis, at), &set, |old, new| old | new);
            }
        }
    }
    Ok(out.finish())
}

/// Weights of the four drawn slices around a place: the cubic whose slopes at the two inner ones
/// are those of the parabolas through their neighbours; with one neighbour that parabola itself,
/// without any a straight line.
struct Curve([f64; 4]);

impl Curve {
    fn new(t: f64, h: [f64; 4], has: [bool; 2]) -> Self {
        let l = h[2] - h[1];
        // Weights of the slope at the middle one of three places.
        let slope = |i: usize| -> [f64; 3] {
            let (left, right) = (h[i] - h[i - 1], h[i + 1] - h[i]);
            let (a, b) = (
                right / (left * (left + right)),
                left / (right * (left + right)),
            );
            [-a, a - b, b]
        };
        let (t2, t3) = (t * t, t * t * t);
        let mut w = [0.0, 1.0 - t, t, 0.0];
        // The slopes minus the slope of the straight line, each with its share of the interval.
        let shares = match has {
            [false, false] => [0.0, 0.0],
            [true, false] => [t - t2, 0.0],
            [false, true] => [0.0, t2 - t],
            [true, true] => [t3 - 2.0 * t2 + t, t3 - t2],
        };
        for (i, share) in shares.into_iter().enumerate() {
            if share != 0.0 {
                for (k, s) in slope(i + 1).into_iter().enumerate() {
                    w[i + k] += share * l * s;
                }
                w[1] += share;
                w[2] -= share;
            }
        }
        Self(w)
    }

    fn mix(&self, v: [f64; 4]) -> f64 {
        self.0.iter().zip(v).map(|(w, v)| w * v).sum()
    }
}
