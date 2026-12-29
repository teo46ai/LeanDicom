//! Putting a mask from another program onto the voxels of the open study.
//!
//! A file says where its voxels are in the patient. When they are the voxels of the study, in
//! whatever order the axes run, they are copied one to one. Anything else would have to be
//! sampled anew, which changes the border: that is never done silently.

use lean_geometry::Vec3;

use crate::grid::{Block, Grid};
use crate::mask::{Edit, Mask};
use crate::{Cancel, Cancelled};

/// One slice of a file: set voxels, and the place of its first one.
pub struct Plane {
    pub at: Vec3,
    pub set: Vec<u8>,
}

/// Slices that all have the same size and direction.
pub struct Planes {
    pub n: [usize; 2],
    pub x: Vec3,
    pub y: Vec3,
    /// Distance between neighbouring slices when the file gives one, for sampling.
    pub gap: Option<f64>,
    pub planes: Vec<Plane>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    /// Voxel for voxel. `outside`: set voxels that lie beyond the study.
    Exact { outside: u64 },
    /// The voxels lie elsewhere, at most so many millimeters from the nearest one.
    Different { off_mm: f64 },
}

/// How far a voxel may lie from its place, in voxels, to count as the same.
const SAME: f64 = 0.02;

impl Planes {
    /// Whole steps of the study's grid for one step across and one down, and the first voxel of
    /// each slice.
    #[allow(clippy::type_complexity)]
    fn steps(&self, g: &Grid) -> Result<([i64; 3], [i64; 3], Vec<[i64; 3]>), f64> {
        let mut worst = 0.0f64;
        let mut whole = |at: Vec3| -> [i64; 3] {
            let v = g.voxel(at);
            for (a, v) in v.iter().enumerate() {
                let off = (v - v.round()).abs();
                worst = worst.max(off * g.step(a).length());
                if off > SAME {
                    worst = worst.max(SAME * 1.01 * g.step(a).length());
                }
            }
            v.map(|v| v.round() as i64)
        };
        let across = |k: usize| (self.n[k].max(2) - 1) as i64;
        let mut first = Vec::new();
        let mut along: Option<([i64; 3], [i64; 3])> = None;
        let mut same = true;
        for p in &self.planes {
            let o = whole(p.at);
            let u = whole(p.at + self.x * across(0) as f64);
            let v = whole(p.at + self.y * across(1) as f64);
            let part = |q: [i64; 3], k: usize| -> Option<[i64; 3]> {
                let d: [i64; 3] = std::array::from_fn(|a| q[a] - o[a]);
                let whole = d.iter().all(|d| d % across(k) == 0);
                whole.then(|| d.map(|d| d / across(k)))
            };
            match (part(u, 0), part(v, 1)) {
                (Some(x), Some(y)) if along.is_none_or(|a| a == (x, y)) => along = Some((x, y)),
                _ => same = false,
            }
            first.push(o);
        }
        let unit = |s: [i64; 3]| s.iter().map(|v| v.abs()).sum::<i64>() == 1;
        let limit = SAME * g.spacing().iter().copied().fold(f64::INFINITY, f64::min);
        match along {
            Some((x, y)) if same && worst <= limit && unit(x) && unit(y) => {
                // Two slices on the same voxels, or slices along their own plane, are not a volume.
                let axis = (0..3).find(|a| x[*a] == 0 && y[*a] == 0);
                let mut at: Vec<i64> = first.iter().map(|f| axis.map_or(0, |a| f[a])).collect();
                at.sort_unstable();
                at.dedup();
                if at.len() == first.len() {
                    Ok((x, y, first))
                } else {
                    Err(worst)
                }
            }
            _ => Err(worst),
        }
    }

    pub fn fit(&self, g: &Grid) -> Fit {
        match self.steps(g) {
            Ok((x, y, first)) => {
                let n = g.n();
                let mut outside = 0;
                for (p, o) in self.planes.iter().zip(&first) {
                    for (k, _) in p.set.iter().enumerate().filter(|v| *v.1 != 0) {
                        let (i, j) = ((k % self.n[0]) as i64, (k / self.n[0]) as i64);
                        outside += u64::from((0..3).any(|a| {
                            let v = o[a] + x[a] * i + y[a] * j;
                            v < 0 || v >= n[a] as i64
                        }));
                    }
                }
                Fit::Exact { outside }
            }
            Err(off_mm) => Fit::Different { off_mm },
        }
    }

    /// The mask voxel for voxel; `None` when the voxels are not the same.
    pub fn exact(&self, g: &Grid) -> Option<Mask> {
        let (x, y, first) = self.steps(g).ok()?;
        let n = g.n();
        let mut out = Edit::new(&Mask::new(n));
        for (p, o) in self.planes.iter().zip(&first) {
            for (row, set) in p.set.chunks_exact(self.n[0]).enumerate() {
                for (i, _) in set.iter().enumerate().filter(|v| *v.1 != 0) {
                    let v: [i64; 3] =
                        std::array::from_fn(|a| o[a] + x[a] * i as i64 + y[a] * row as i64);
                    if (0..3).all(|a| v[a] >= 0 && v[a] < n[a] as i64) {
                        out.set(v.map(|v| v as usize), true);
                    }
                }
            }
        }
        Some(out.finish())
    }

    /// The mask sampled anew: every voxel of the study takes the nearest voxel of the file.
    pub fn sampled(&self, g: &Grid, cancel: Cancel<'_>) -> Result<Option<Mask>, Cancelled> {
        let normal = self.x.cross(self.y);
        if self.planes.is_empty() || normal.length() < 1e-12 {
            return Ok(None);
        }
        let normal = normal * (1.0 / normal.length());
        let mut order: Vec<&Plane> = self.planes.iter().collect();
        order.sort_by(|a, b| a.at.dot(normal).total_cmp(&b.at.dot(normal)));
        let height: Vec<f64> = order.iter().map(|p| p.at.dot(normal)).collect();
        let least = height
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|d| *d > 1e-6)
            .fold(f64::INFINITY, f64::min);
        // A slice stands for the space half way to its neighbours, but not for a gap in the file.
        let reach = self.gap.filter(|g| *g > 0.0).unwrap_or(least).min(least) * 0.5 + 1e-6;
        let reach = if reach.is_finite() { reach } else { 0.5 };
        let (xx, yy, xy) = (
            self.x.length_squared(),
            self.y.length_squared(),
            self.x.dot(self.y),
        );
        let det = xx * yy - xy * xy;
        let n = g.n();
        let mut out = Edit::new(&Mask::new(n));
        for z in 0..n[2] {
            if cancel() {
                return Err(Cancelled);
            }
            let b = Block {
                lo: [0, 0, z],
                n: [n[0], n[1], 1],
            };
            let mut set = vec![0u8; b.len()];
            crate::parallel(&mut set, n[0], 1 << 16, |first, part| {
                for (k, out) in part.iter_mut().enumerate() {
                    let i = first + k;
                    let at = g.world([(i % n[0]) as f64, (i / n[0]) as f64, z as f64]);
                    let h = at.dot(normal);
                    let right = height.partition_point(|v| *v < h);
                    let near = [right.wrapping_sub(1), right]
                        .into_iter()
                        .filter(|i| *i < height.len())
                        .min_by(|a, b| (height[*a] - h).abs().total_cmp(&(height[*b] - h).abs()));
                    let Some(s) = near.filter(|s| (height[*s] - h).abs() <= reach) else {
                        continue;
                    };
                    let d = at - order[s].at;
                    let (dx, dy) = (d.dot(self.x), d.dot(self.y));
                    let u = ((dx * yy - dy * xy) / det).round();
                    let v = ((dy * xx - dx * xy) / det).round();
                    if u >= 0.0 && v >= 0.0 && u < self.n[0] as f64 && v < self.n[1] as f64 {
                        *out = order[s].set[v as usize * self.n[0] + u as usize];
                    }
                }
            });
            out.write(b, &set, |_, new| new);
        }
        Ok(Some(out.finish()))
    }
}
