//! The source grid in the patient: `x` along a row, `y` down the rows, `z` through the slices.

use std::sync::Arc;

use lean_geometry::{IrregularGeometry, Vec3, VolumeGeometry, VoxelCoord};

/// A box of voxels: first voxel and size. A size of zero is empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub lo: [usize; 3],
    pub n: [usize; 3],
}

impl Block {
    pub fn whole(n: [usize; 3]) -> Self {
        Self { lo: [0; 3], n }
    }

    /// From inclusive corners, cut to a grid of `limit` voxels.
    pub fn between(lo: [i64; 3], hi: [i64; 3], limit: [usize; 3]) -> Self {
        let mut b = Self::default();
        for a in 0..3 {
            let first = lo[a].clamp(0, limit[a] as i64);
            let end = (hi[a] + 1).clamp(first, limit[a] as i64);
            b.lo[a] = first as usize;
            b.n[a] = (end - first) as usize;
        }
        b
    }

    pub fn is_empty(&self) -> bool {
        self.n.contains(&0)
    }

    pub fn len(&self) -> usize {
        self.n[0] * self.n[1] * self.n[2]
    }

    /// One past the last voxel.
    pub fn end(&self) -> [usize; 3] {
        std::array::from_fn(|a| self.lo[a] + self.n[a])
    }

    pub fn contains(&self, p: [usize; 3]) -> bool {
        (0..3).all(|a| p[a] >= self.lo[a] && p[a] < self.lo[a] + self.n[a])
    }

    /// Wider by `by` voxels on every side, cut to the grid.
    pub fn grown(&self, by: [usize; 3], limit: [usize; 3]) -> Self {
        if self.is_empty() {
            return *self;
        }
        let end = self.end();
        Self::between(
            std::array::from_fn(|a| self.lo[a] as i64 - by[a] as i64),
            std::array::from_fn(|a| (end[a] + by[a]) as i64 - 1),
            limit,
        )
    }

    pub fn union(&self, o: &Self) -> Self {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let (e, f) = (self.end(), o.end());
        let lo = std::array::from_fn(|a| self.lo[a].min(o.lo[a]));
        Self {
            lo,
            n: std::array::from_fn(|a| e[a].max(f[a]) - lo[a]),
        }
    }

    pub fn intersection(&self, o: &Self) -> Self {
        let (e, f) = (self.end(), o.end());
        let lo: [usize; 3] = std::array::from_fn(|a| self.lo[a].max(o.lo[a]));
        Self {
            lo,
            n: std::array::from_fn(|a| e[a].min(f[a]).saturating_sub(lo[a])),
        }
    }

    pub fn index(&self, p: [usize; 3]) -> usize {
        ((p[2] - self.lo[2]) * self.n[1] + p[1] - self.lo[1]) * self.n[0] + p[0] - self.lo[0]
    }

    pub fn place(&self, i: usize) -> [usize; 3] {
        let row = i / self.n[0];
        [
            self.lo[0] + i % self.n[0],
            self.lo[1] + row % self.n[1],
            self.lo[2] + row / self.n[1],
        ]
    }
}

/// How much of the patient lies between the slices.
#[derive(Clone, Debug)]
enum Through {
    /// Every step is the same vector. It may lean (gantry tilt).
    Even(Vec3),
    /// Slices straight above each other at their own heights; each slice owns the space half way
    /// to its neighbours, the first and the last one as much outwards as inwards.
    Uneven {
        normal: Vec3,
        heights: Arc<[f64]>,
        thickness: Arc<[f64]>,
    },
}

#[derive(Clone, Debug)]
pub struct Grid {
    n: [usize; 3],
    origin: Vec3,
    x: Vec3,
    y: Vec3,
    through: Through,
}

impl From<&VolumeGeometry> for Grid {
    fn from(g: &VolumeGeometry) -> Self {
        Self {
            n: [g.nx() as usize, g.ny() as usize, g.nz()],
            origin: g.origin().0,
            x: g.x_direction() * g.column_spacing(),
            y: g.y_direction() * g.row_spacing(),
            through: Through::Even(g.step()),
        }
    }
}

impl From<&IrregularGeometry> for Grid {
    fn from(g: &IrregularGeometry) -> Self {
        let at = g.positions();
        Self::uneven(
            [g.nx() as usize, g.ny() as usize, g.nz()],
            g.origin().0,
            g.x_direction() * g.column_spacing(),
            g.y_direction() * g.row_spacing(),
            g.normal(),
            at.iter().map(|z| z - at[0]).collect(),
        )
    }
}

impl Grid {
    /// Equal steps; `z` need not be perpendicular to the slices.
    pub fn even(n: [usize; 3], origin: Vec3, x: Vec3, y: Vec3, z: Vec3) -> Self {
        Self {
            n,
            origin,
            x,
            y,
            through: Through::Even(z),
        }
    }

    /// Slices at growing `heights` along `normal`, the first one at 0.
    pub fn uneven(
        n: [usize; 3],
        origin: Vec3,
        x: Vec3,
        y: Vec3,
        normal: Vec3,
        heights: Vec<f64>,
    ) -> Self {
        let m = heights.len();
        let gap = |i: usize| heights[i + 1] - heights[i];
        let thickness = (0..m)
            .map(|k| match (k, m) {
                (_, 1) => 0.0,
                (0, _) => gap(0),
                (k, m) if k == m - 1 => gap(m - 2),
                _ => (gap(k - 1) + gap(k)) / 2.0,
            })
            .collect();
        Self {
            n,
            origin,
            x,
            y,
            through: Through::Uneven {
                normal,
                heights: heights.into(),
                thickness,
            },
        }
    }

    pub fn n(&self) -> [usize; 3] {
        self.n
    }

    pub fn is_even(&self) -> bool {
        matches!(self.through, Through::Even(_))
    }

    /// Millimeters from voxel (0,0,0) to a voxel.
    pub fn offset(&self, p: [f64; 3]) -> Vec3 {
        self.x * p[0]
            + self.y * p[1]
            + match &self.through {
                Through::Even(z) => *z * p[2],
                Through::Uneven {
                    normal, heights, ..
                } => *normal * height(heights, p[2]),
            }
    }

    pub fn world(&self, p: [f64; 3]) -> Vec3 {
        self.origin + self.offset(p)
    }

    pub fn origin(&self) -> Vec3 {
        self.origin
    }

    /// The voxel coordinates of a place in the patient.
    pub fn voxel(&self, at: Vec3) -> [f64; 3] {
        let d = at - self.origin;
        let normal = self.x.cross(self.y);
        let normal = normal * (1.0 / normal.length());
        let (k, rest) = match &self.through {
            Through::Even(z) => {
                let k = d.dot(normal) / z.dot(normal);
                (k, d - *z * k)
            }
            Through::Uneven {
                normal, heights, ..
            } => {
                let h = d.dot(*normal);
                (index(heights, h), d - *normal * h)
            }
        };
        [
            rest.dot(self.x) / self.x.length_squared(),
            rest.dot(self.y) / self.y.length_squared(),
            k,
        ]
    }

    pub fn coord(&self, at: Vec3) -> VoxelCoord {
        let v = self.voxel(at);
        VoxelCoord::new(v[0], v[1], v[2])
    }

    /// The step from a voxel to the next along an axis. Uneven slices give their mean step.
    pub fn step(&self, axis: usize) -> Vec3 {
        match (axis, &self.through) {
            (0, _) => self.x,
            (1, _) => self.y,
            (_, Through::Even(z)) => *z,
            (
                _,
                Through::Uneven {
                    normal, heights, ..
                },
            ) => {
                let m = heights.len().max(2) - 1;
                *normal * (heights[heights.len() - 1] / m as f64)
            }
        }
    }

    /// Lengths of the three steps, millimeters.
    pub fn spacing(&self) -> [f64; 3] {
        std::array::from_fn(|a| self.step(a).length())
    }

    /// Perpendicular distance between neighbouring planes across `axis`.
    pub fn plane_gap(&self, axis: usize) -> f64 {
        let (u, v) = (self.step((axis + 1) % 3), self.step((axis + 2) % 3));
        let normal = u.cross(v);
        self.step(axis).dot(normal).abs() / normal.length()
    }

    /// The three steps are perpendicular to each other.
    pub fn is_square(&self) -> bool {
        let s = [self.step(0), self.step(1), self.step(2)];
        [(0, 1), (0, 2), (1, 2)]
            .iter()
            .all(|&(a, b)| s[a].dot(s[b]).abs() <= 1e-4 * s[a].length() * s[b].length())
    }

    /// What one voxel of slice `z` takes of the patient: the determinant of the three steps, or
    /// the area of a pixel times the thickness the slice stands for.
    pub fn voxel_mm3(&self, z: usize) -> f64 {
        let area = self.x.cross(self.y);
        match &self.through {
            Through::Even(step) => area.dot(*step).abs(),
            Through::Uneven { thickness, .. } => area.length() * thickness[z],
        }
    }

    /// Place of a slice along the line of slice centers, millimeters from the first.
    pub fn height(&self, axis: usize, at: f64) -> f64 {
        match (axis, &self.through) {
            (2, Through::Uneven { heights, .. }) => height(heights, at),
            _ => self.step(axis).length() * at,
        }
    }

    /// Whole voxels along each axis that cover `mm` in every direction.
    pub fn reach(&self, mm: f64) -> [usize; 3] {
        std::array::from_fn(|a| {
            let gap = match (a, &self.through) {
                (2, Through::Uneven { heights, .. }) => heights
                    .windows(2)
                    .map(|w| w[1] - w[0])
                    .fold(f64::INFINITY, f64::min)
                    .max(1e-3),
                _ => self.plane_gap(a),
            };
            ((mm / gap).ceil() as usize).min(self.n[a])
        })
    }
}

fn height(h: &[f64], k: f64) -> f64 {
    if h.len() < 2 {
        return 0.0;
    }
    let i = (k.floor().max(0.0) as usize).min(h.len() - 2);
    h[i] + (h[i + 1] - h[i]) * (k - i as f64)
}

fn index(h: &[f64], z: f64) -> f64 {
    if h.len() < 2 {
        return 0.0;
    }
    let i = h.partition_point(|&v| v <= z).clamp(1, h.len() - 1) - 1;
    i as f64 + (z - h[i]) / (h[i + 1] - h[i])
}
