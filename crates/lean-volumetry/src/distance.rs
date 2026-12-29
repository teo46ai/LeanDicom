//! Exact Euclidean distances between voxel centers, in millimeters.
//!
//! On perpendicular axes the squared distance is the lower envelope of parabolas, one axis after
//! the other (Felzenszwalb and Huttenlocher); the places on an axis may be uneven. A leaning grid
//! (gantry tilt) is not separable: there the nearest voxel is handed on from neighbour to
//! neighbour (Danielsson) and its distance measured with the real steps.

use crate::grid::{Block, Grid};
use crate::{Cancel, Cancelled};

/// Squared distance from every voxel of a block to the nearest non-zero one, infinite when there
/// is none. `flat` leaves one axis out: every plane across it is on its own.
pub fn squared(
    set: &[u8],
    b: Block,
    g: &Grid,
    flat: Option<usize>,
    cancel: Cancel<'_>,
) -> Result<Vec<f32>, Cancelled> {
    assert_eq!(set.len(), b.len());
    let square = match flat {
        None => g.is_square(),
        Some(a) => {
            let (u, v) = (g.step((a + 1) % 3), g.step((a + 2) % 3));
            u.dot(v).abs() <= 1e-4 * u.length() * v.length()
        }
    };
    if square {
        envelope(set, b, g, flat, cancel)
    } else {
        propagate(set, b, g, flat, cancel)
    }
}

/// Distance to the outside for voxels inside, minus the distance to the inside for the others:
/// positive inside, zero half way between two voxels of different kind.
pub fn signed(
    set: &[u8],
    b: Block,
    g: &Grid,
    flat: Option<usize>,
    cancel: Cancel<'_>,
) -> Result<Vec<f32>, Cancelled> {
    let not: Vec<u8> = set.iter().map(|v| u8::from(*v == 0)).collect();
    let mut inside = squared(&not, b, g, flat, cancel)?;
    let outside = squared(set, b, g, flat, cancel)?;
    for (i, o) in inside.iter_mut().zip(&outside) {
        *i = i.sqrt() - o.sqrt();
    }
    Ok(inside)
}

fn envelope(
    set: &[u8],
    b: Block,
    g: &Grid,
    flat: Option<usize>,
    cancel: Cancel<'_>,
) -> Result<Vec<f32>, Cancelled> {
    let [nx, ny, nz] = b.n;
    let mut d: Vec<f32> = set
        .iter()
        .map(|v| if *v == 0 { f32::INFINITY } else { 0.0 })
        .collect();
    let places = |a: usize| -> Vec<f64> {
        (0..b.n[a])
            .map(|i| g.height(a, (b.lo[a] + i) as f64))
            .collect()
    };
    if flat != Some(0) {
        let at = places(0);
        crate::parallel(&mut d, nx, 1 << 17, |_, part| {
            let mut line = Line::new(nx);
            for row in part.chunks_exact_mut(nx) {
                line.run(&at, row);
            }
        });
    }
    if cancel() {
        return Err(Cancelled);
    }
    if flat != Some(1) {
        let at = places(1);
        crate::parallel(&mut d, nx * ny, 1 << 17, |_, part| {
            let mut line = Line::new(ny);
            let mut col = vec![0.0; ny];
            for plane in part.chunks_exact_mut(nx * ny) {
                for x in 0..nx {
                    for y in 0..ny {
                        col[y] = plane[y * nx + x];
                    }
                    line.run(&at, &mut col);
                    for y in 0..ny {
                        plane[y * nx + x] = col[y];
                    }
                }
            }
        });
    }
    if cancel() {
        return Err(Cancelled);
    }
    if flat != Some(2) && nz > 1 {
        let at = places(2);
        // Columns through the slices: turned so that each part owns its memory, then turned back.
        let mut turned = vec![0.0f32; d.len()];
        let slice = nx * ny;
        crate::parallel(&mut turned, nz, 1 << 17, |first, part| {
            let from = first / nz;
            let mut line = Line::new(nz);
            for (c, col) in part.chunks_exact_mut(nz).enumerate() {
                for (z, v) in col.iter_mut().enumerate() {
                    *v = d[z * slice + from + c];
                }
                line.run(&at, col);
            }
        });
        if cancel() {
            return Err(Cancelled);
        }
        crate::parallel(&mut d, slice, 1 << 17, |first, part| {
            let from = first / slice;
            for (z, plane) in part.chunks_exact_mut(slice).enumerate() {
                for (c, v) in plane.iter_mut().enumerate() {
                    *v = turned[c * nz + from + z];
                }
            }
        });
    }
    Ok(d)
}

/// The lower envelope of the parabolas over one line.
struct Line {
    from: Vec<f64>,
    apex: Vec<usize>,
    old: Vec<f32>,
}

impl Line {
    fn new(n: usize) -> Self {
        Self {
            from: vec![0.0; n + 1],
            apex: vec![0; n],
            old: vec![0.0; n],
        }
    }

    fn run(&mut self, at: &[f64], f: &mut [f32]) {
        self.old.copy_from_slice(f);
        let old = &self.old;
        let mut k = 0usize; // parabolas in the envelope
        for q in 0..f.len() {
            if old[q] == f32::INFINITY {
                continue;
            }
            let rise = |i: usize| f64::from(old[i]) + at[i] * at[i];
            let mut start = f64::NEG_INFINITY;
            while k > 0 {
                let p = self.apex[k - 1];
                start = (rise(q) - rise(p)) / (2.0 * (at[q] - at[p]));
                if start > self.from[k - 1] {
                    break;
                }
                k -= 1;
                start = f64::NEG_INFINITY;
            }
            self.apex[k] = q;
            self.from[k] = start;
            k += 1;
        }
        if k == 0 {
            return;
        }
        let mut j = 0;
        for (i, v) in f.iter_mut().enumerate() {
            while j + 1 < k && self.from[j + 1] < at[i] {
                j += 1;
            }
            let p = self.apex[j];
            let d = at[i] - at[p];
            *v = (d * d) as f32 + old[p];
        }
    }
}

fn propagate(
    set: &[u8],
    b: Block,
    g: &Grid,
    flat: Option<usize>,
    cancel: Cancel<'_>,
) -> Result<Vec<f32>, Cancelled> {
    const FAR: [i16; 3] = [i16::MAX; 3];
    let n = b.n.map(|v| v as i64);
    let step = [g.step(0), g.step(1), g.step(2)];
    let length = |d: [i16; 3]| -> f32 {
        if d == FAR {
            return f32::INFINITY;
        }
        let v = step[0] * f64::from(d[0]) + step[1] * f64::from(d[1]) + step[2] * f64::from(d[2]);
        v.length_squared() as f32
    };
    let mut near: Vec<[i16; 3]> = set
        .iter()
        .map(|v| if *v == 0 { FAR } else { [0; 3] })
        .collect();
    let mut dist: Vec<f32> = near.iter().map(|d| length(*d)).collect();
    // The half of the 26 neighbours that a forward sweep has already seen.
    let mut before = Vec::new();
    for dz in -1i64..=0 {
        for dy in -1i64..=1 {
            for dx in -1i64..=1 {
                let past = dz < 0 || dy < 0 || (dy == 0 && dx < 0);
                let d = [dx, dy, dz];
                if past && (dz < 0 || dy <= 0) && flat.is_none_or(|a| d[a] == 0) {
                    before.push(d);
                }
            }
        }
    }
    for round in 0..4 {
        let sign = if round % 2 == 0 { 1 } else { -1 };
        let total = b.len();
        for i in 0..total {
            if i % (1 << 20) == 0 && cancel() {
                return Err(Cancelled);
            }
            let i = if sign > 0 { i } else { total - 1 - i };
            if dist[i] == 0.0 {
                continue;
            }
            let p = [
                i as i64 % n[0],
                i as i64 / n[0] % n[1],
                i as i64 / (n[0] * n[1]),
            ];
            for d in &before {
                let d = d.map(|v| v * sign);
                let q: [i64; 3] = std::array::from_fn(|a| p[a] + d[a]);
                if (0..3).any(|a| q[a] < 0 || q[a] >= n[a]) {
                    continue;
                }
                let j = ((q[2] * n[1] + q[1]) * n[0] + q[0]) as usize;
                if near[j] == FAR {
                    continue;
                }
                let v: [i16; 3] = std::array::from_fn(|a| near[j][a] + d[a] as i16);
                let l = length(v);
                if l < dist[i] {
                    dist[i] = l;
                    near[i] = v;
                }
            }
        }
    }
    Ok(dist)
}
