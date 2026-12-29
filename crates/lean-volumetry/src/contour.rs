//! Closed lines on a slice, in voxel coordinates: a voxel center is a whole number.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::grid::Block;

pub type Point = [f64; 2];

/// The two grid axes of a slice across `axis`, across and down.
pub const fn plane(axis: usize) -> [usize; 2] {
    match axis {
        0 => [1, 2],
        1 => [0, 2],
        _ => [0, 1],
    }
}

/// The slice `at` across an axis as a block. Its voxels are read with the first axis of
/// [`plane`] running fastest.
pub fn slice(n: [usize; 3], axis: usize, at: usize) -> Block {
    let mut b = Block::whole(n);
    b.lo[axis] = at.min(n[axis].saturating_sub(1));
    b.n[axis] = 1;
    b
}

/// The voxels whose center lies inside: one byte each, `n[0]` in a row. A line that crosses itself
/// encloses everything it goes around.
pub fn fill(points: &[Point], n: [usize; 2]) -> Vec<u8> {
    let mut out = vec![0u8; n[0] * n[1]];
    if points.len() < 3 {
        return out;
    }
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in points {
        lo = lo.min(p[1]);
        hi = hi.max(p[1]);
    }
    let first = lo.ceil().max(0.0) as usize;
    let mut cuts: Vec<(f64, i32)> = Vec::new();
    for v in first..n[1] {
        let y = v as f64;
        if y > hi {
            break;
        }
        cuts.clear();
        for (i, a) in points.iter().enumerate() {
            let b = &points[(i + 1) % points.len()];
            // Half open, so that a corner on the line counts once.
            let turn = match (a[1] <= y, b[1] <= y) {
                (true, false) => 1,
                (false, true) => -1,
                _ => continue,
            };
            cuts.push((a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]), turn));
        }
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut wind = 0;
        for w in cuts.windows(2) {
            wind += w[0].1;
            if wind == 0 {
                continue;
            }
            let from = w[0].0.ceil().max(0.0) as usize;
            let to = w[1].0.floor();
            if to >= 0.0 {
                for x in from..=(to as usize).min(n[0] - 1) {
                    out[v * n[0] + x] = 1;
                }
            }
        }
    }
    out
}

/// A closed curve through all points (centripetal Catmull-Rom), about `each` apart.
pub fn spline(points: &[Point], each: f64) -> Vec<Point> {
    let n = points.len();
    if n < 3 {
        return points.to_vec();
    }
    let mut out = Vec::new();
    let apart = |a: Point, b: Point| (a[0] - b[0]).hypot(a[1] - b[1]).max(1e-6).sqrt();
    for i in 0..n {
        let p: [Point; 4] = std::array::from_fn(|k| points[(i + n + k - 1) % n]);
        let (d1, d2, d3) = (apart(p[0], p[1]), apart(p[1], p[2]), apart(p[2], p[3]));
        let steps = ((d2 * d2 / each).ceil() as usize).clamp(1, 200);
        for s in 0..steps {
            let t = d1 + d2 * s as f64 / steps as f64;
            let mix = |a: Point, b: Point, t0: f64, t1: f64| -> Point {
                let f = (t - t0) / (t1 - t0);
                [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]
            };
            let (t1, t2, t3) = (d1, d1 + d2, d1 + d2 + d3);
            let a = mix(p[0], p[1], 0.0, t1);
            let b = mix(p[1], p[2], t1, t2);
            let c = mix(p[2], p[3], t2, t3);
            out.push(mix(mix(a, b, 0.0, t2), mix(b, c, t1, t3), t1, t2));
        }
    }
    out
}

/// Fewer points, none further than `off` from the closed line (Douglas and Peucker).
pub fn thin(points: &[Point], off: f64) -> Vec<Point> {
    let n = points.len();
    if n < 5 {
        return points.to_vec();
    }
    // Two fixed ends: the first point and the one furthest from it.
    let far = (0..n)
        .max_by(|&a, &b| {
            let d = |i: usize| {
                (points[i][0] - points[0][0]).powi(2) + (points[i][1] - points[0][1]).powi(2)
            };
            d(a).total_cmp(&d(b))
        })
        .unwrap_or(n / 2);
    let mut keep = vec![false; n + 1];
    keep[0] = true;
    keep[far] = true;
    let mut jobs = vec![(0, far), (far, n)];
    while let Some((a, b)) = jobs.pop() {
        let (p, q) = (points[a], points[b % n]);
        let worst = (a + 1..b)
            .map(|i| (to_segment(points[i], p, q), i))
            .max_by(|x, y| x.0.total_cmp(&y.0));
        if let Some((d, i)) = worst
            && d > off
        {
            keep[i] = true;
            jobs.push((a, i));
            jobs.push((i, b));
        }
    }
    (0..n).filter(|&i| keep[i]).map(|i| points[i]).collect()
}

pub fn to_segment(p: Point, a: Point, b: Point) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = d[0] * d[0] + d[1] * d[1];
    let t = if l > 0.0 {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - a[0] - d[0] * t).hypot(p[1] - a[1] - d[1] * t)
}

/// Twice the signed area; its sign is the sense of the line.
pub fn doubled_area(p: &[Point]) -> f64 {
    (0..p.len())
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum()
}

/// Moves every point outwards (inwards when negative) by `by`, in voxels of the first axis;
/// `tall` is the size of a voxel down in units of its size across.
pub fn offset(points: &[Point], by: f64, tall: f64) -> Vec<Point> {
    let n = points.len();
    let sense = doubled_area(points).signum();
    (0..n)
        .map(|i| {
            let (a, b) = (points[(i + n - 1) % n], points[(i + 1) % n]);
            let t = [b[0] - a[0], (b[1] - a[1]) * tall];
            let l = t[0].hypot(t[1]).max(1e-9);
            [
                points[i][0] + sense * t[1] / l * by,
                points[i][1] - sense * t[0] / l * by / tall,
            ]
        })
        .collect()
}

/// One round of smoothing that does not shrink the line (Taubin).
pub fn relax(points: &[Point], rounds: usize) -> Vec<Point> {
    let mut p = points.to_vec();
    let n = p.len();
    if n < 4 {
        return p;
    }
    for _ in 0..rounds {
        for by in [0.5, -0.53] {
            let old = p.clone();
            for i in 0..n {
                for a in 0..2 {
                    let mid = (old[(i + n - 1) % n][a] + old[(i + 1) % n][a]) / 2.0;
                    p[i][a] = old[i][a] + (mid - old[i][a]) * by;
                }
            }
        }
    }
    p
}

/// Replaces the part of a closed line that a drawn stroke runs along. The stroke has to start and
/// end within `reach` of the line; the shorter of the two ways around is the one replaced.
pub fn redraw(points: &[Point], stroke: &[Point], reach: f64) -> Option<Vec<Point>> {
    let n = points.len();
    let (first, last) = (*stroke.first()?, *stroke.last()?);
    let near = |p: Point| {
        (0..n)
            .map(|i| ((points[i][0] - p[0]).hypot(points[i][1] - p[1]), i))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let on = |p: Point| (0..n).any(|i| to_segment(p, points[i], points[(i + 1) % n]) <= reach);
    if n < 3 || stroke.len() < 2 || !on(first) || !on(last) {
        return None;
    }
    let (a, b) = (near(first)?.1, near(last)?.1);
    let way = |from: usize, to: usize| -> Vec<Point> {
        let steps = (to + n - from) % n;
        (0..=steps).map(|k| points[(from + k) % n]).collect()
    };
    let length = |p: &[Point]| -> f64 {
        p.windows(2)
            .map(|w| (w[0][0] - w[1][0]).hypot(w[0][1] - w[1][1]))
            .sum()
    };
    let (there, back) = (way(a, b), way(b, a));
    // The new line is the stroke and the way that stays, end to end.
    let mut out = stroke.to_vec();
    if length(&there) <= length(&back) {
        out.extend(&back[1..back.len() - 1]);
    } else {
        out.extend(there[1..there.len() - 1].iter().rev());
    }
    (out.len() >= 3).then_some(out)
}

/// The borders of the set voxels as closed lines through the middles between voxels: outer ones
/// run one way, holes the other.
pub fn trace(set: &[u8], n: [usize; 2]) -> Vec<Vec<Point>> {
    let at = |x: i64, y: i64| {
        x >= 0
            && y >= 0
            && (x as usize) < n[0]
            && (y as usize) < n[1]
            && set[y as usize * n[0] + x as usize] != 0
    };
    // Cell (x, y) has the voxels (x-1..x, y-1..y). Its sides: 0 top, 1 right, 2 bottom, 3 left.
    let (w, h) = (n[0] + 1, n[1] + 1);
    let mut seen = vec![false; w * h * 4];
    let mut out = Vec::new();
    let middle = |x: usize, y: usize, side: usize| -> Point {
        let (x, y) = (x as f64, y as f64);
        match side {
            0 => [x - 0.5, y - 1.0],
            1 => [x, y - 0.5],
            2 => [x - 0.5, y],
            _ => [x - 1.0, y - 0.5],
        }
    };
    // Where a line that enters a cell by a side leaves it, the set voxels on its right. Two set
    // voxels that only touch at a corner stay apart.
    let next = |x: usize, y: usize, enter: usize| -> usize {
        let (i, j) = (x as i64, y as i64);
        let corner = [at(i - 1, j - 1), at(i, j - 1), at(i, j), at(i - 1, j)];
        // Side s lies between the corners s and s + 1. Go around the set corner that touches
        // the side entered, until a side with an unset corner behind it.
        let mut s = enter;
        // The set corner of side `enter`.
        let mut c = if corner[enter] {
            enter
        } else {
            (enter + 1) % 4
        };
        let up = c == (enter + 1) % 4;
        for _ in 0..4 {
            let other = if up { (c + 1) % 4 } else { (c + 3) % 4 };
            s = if up { c } else { (c + 3) % 4 };
            if !corner[other] {
                return s;
            }
            c = other;
        }
        s
    };
    for y in 0..h {
        for x in 0..w {
            // A line starts at a left side between a set and an unset voxel.
            let (i, j) = (x as i64, y as i64);
            if at(i - 1, j - 1) == at(i - 1, j) || seen[(y * w + x) * 4 + 3] {
                continue;
            }
            let (mut cx, mut cy, mut side) = (x, y, 3usize);
            let mut line = Vec::new();
            loop {
                if std::mem::replace(&mut seen[(cy * w + cx) * 4 + side], true) {
                    break;
                }
                line.push(middle(cx, cy, side));
                let out = next(cx, cy, side);
                seen[(cy * w + cx) * 4 + out] = true;
                (cx, cy, side) = match out {
                    0 => (cx, cy - 1, 2),
                    1 => (cx + 1, cy, 3),
                    2 => (cx, cy + 1, 0),
                    _ => (cx - 1, cy, 1),
                };
            }
            if line.len() >= 3 {
                out.push(line);
            }
        }
    }
    out
}

/// Magnetic line: the cheapest way over an image where borders are cheap (live wire, Mortensen
/// and Barrett).
pub struct Wire {
    lo: [usize; 2],
    n: [usize; 2],
    from: Vec<u8>,
    start: Point,
}

const AROUND: [[i64; 2]; 8] = [
    [1, 0],
    [1, 1],
    [0, 1],
    [-1, 1],
    [-1, 0],
    [-1, -1],
    [0, -1],
    [1, -1],
];

impl Wire {
    /// All ways from `start`, up to `reach` voxels away. `pull` 0..1: how strongly borders draw.
    pub fn new(values: &[f32], n: [usize; 2], start: Point, reach: usize, pull: f64) -> Self {
        let s = [0, 1].map(|a| start[a].round().clamp(0.0, n[a] as f64 - 1.0) as usize);
        let lo = [0, 1].map(|a| s[a].saturating_sub(reach));
        let m: [usize; 2] = std::array::from_fn(|a| (s[a] + reach + 1).min(n[a]) - lo[a]);
        let value = |x: usize, y: usize| {
            let v = values[(lo[1] + y) * n[0] + lo[0] + x];
            if v.is_finite() { f64::from(v) } else { 0.0 }
        };
        let mut slope = vec![0.0f64; m[0] * m[1]];
        for y in 1..m[1].saturating_sub(1) {
            for x in 1..m[0].saturating_sub(1) {
                // Sobel: some smoothing along the border.
                let g = |a: [i64; 6], b: [i64; 6]| -> f64 {
                    let at = |i: usize, k: [i64; 6]| {
                        value(
                            (x as i64 + k[2 * i]) as usize,
                            (y as i64 + k[2 * i + 1]) as usize,
                        )
                    };
                    at(0, b) + 2.0 * at(1, b) + at(2, b) - at(0, a) - 2.0 * at(1, a) - at(2, a)
                };
                let gx = g([-1, -1, -1, 0, -1, 1], [1, -1, 1, 0, 1, 1]);
                let gy = g([-1, -1, 0, -1, 1, -1], [-1, 1, 0, 1, 1, 1]);
                slope[y * m[0] + x] = gx.hypot(gy);
            }
        }
        let mut order: Vec<f64> = slope.iter().copied().filter(|v| *v > 0.0).collect();
        order.sort_unstable_by(f64::total_cmp);
        // The strongest twentieth counts as a full border.
        let full = order
            .get(order.len() * 19 / 20)
            .copied()
            .unwrap_or(1.0)
            .max(1e-9);
        let cost: Vec<u32> = slope
            .iter()
            .map(|g| {
                let border = (g / full).min(1.0);
                (20.0 + 1000.0 * (1.0 - border).powi(2) * pull + 200.0 * (1.0 - pull)) as u32
            })
            .collect();
        let mut dist = vec![u32::MAX; cost.len()];
        let mut from = vec![255u8; cost.len()];
        let mut heap = BinaryHeap::new();
        let at = (s[1] - lo[1]) * m[0] + s[0] - lo[0];
        dist[at] = 0;
        heap.push(Reverse((0u32, at)));
        while let Some(Reverse((d, i))) = heap.pop() {
            if d > dist[i] {
                continue;
            }
            let p = [(i % m[0]) as i64, (i / m[0]) as i64];
            for (k, step) in AROUND.iter().enumerate() {
                let q = [p[0] + step[0], p[1] + step[1]];
                if q[0] < 0 || q[1] < 0 || q[0] >= m[0] as i64 || q[1] >= m[1] as i64 {
                    continue;
                }
                let j = q[1] as usize * m[0] + q[0] as usize;
                let each = if k % 2 == 1 {
                    cost[j] * 1414 / 1000
                } else {
                    cost[j]
                };
                let new = d.saturating_add(each);
                if new < dist[j] {
                    dist[j] = new;
                    from[j] = k as u8;
                    heap.push(Reverse((new, j)));
                }
            }
        }
        Self {
            lo,
            n: m,
            from,
            start,
        }
    }

    /// The way from the start to a place, both included. Outside the reach: a straight line.
    pub fn to(&self, end: Point) -> Vec<Point> {
        let q = [0, 1].map(|a| end[a].round() as i64 - self.lo[a] as i64);
        if q[0] < 0 || q[1] < 0 || q[0] >= self.n[0] as i64 || q[1] >= self.n[1] as i64 {
            return vec![self.start, end];
        }
        let mut p = q;
        let mut out = vec![end];
        loop {
            let k = self.from[p[1] as usize * self.n[0] + p[0] as usize];
            if k == 255 {
                break;
            }
            let step = AROUND[usize::from(k)];
            p = [p[0] - step[0], p[1] - step[1]];
            out.push([
                (p[0] + self.lo[0] as i64) as f64,
                (p[1] + self.lo[1] as i64) as f64,
            ]);
        }
        *out.last_mut().unwrap_or(&mut [0.0; 2]) = self.start;
        out.reverse();
        out
    }
}
