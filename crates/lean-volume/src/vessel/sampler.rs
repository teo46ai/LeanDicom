//! Calibrated trilinear reads in single precision, for pictures and searches of many samples.
//! The arithmetic is that of `Volume::sample`; NaN stands for padding and for outside the volume.

use lean_geometry::Vec3;

use super::{Curve, each};
use crate::Volume;

#[derive(Clone, Copy)]
pub struct Sampler<'a> {
    pub volume: &'a Volume,
    origin: Vec3,
    /// Rows of the matrix from millimeters to voxel indices.
    rows: [Vec3; 3],
    size: [usize; 3],
}

/// How samples across a slab become one value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Slab {
    Thin,
    Mean(f64),
    Max(f64),
}

impl<'a> Sampler<'a> {
    pub fn new(volume: &'a Volume) -> Self {
        let g = volume.geometry();
        let (x, y) = (g.x_direction(), g.y_direction());
        let k = g.normal() * (1.0 / g.normal_spacing());
        // A tilted stack: moving one slice also moves along the slice.
        let i = (x - k * g.step().dot(x)) * (1.0 / g.column_spacing());
        let j = (y - k * g.step().dot(y)) * (1.0 / g.row_spacing());
        Self {
            volume,
            origin: g.origin().0,
            rows: [i, j, k],
            size: [g.nx() as usize, g.ny() as usize, g.nz()],
        }
    }

    pub fn size(&self) -> [usize; 3] {
        self.size
    }

    pub fn index(&self, p: Vec3) -> [f64; 3] {
        let d = p - self.origin;
        self.rows.map(|r| r.dot(d))
    }

    pub fn world(&self, at: [f64; 3]) -> Vec3 {
        let g = self.volume.geometry();
        g.voxel_to_patient(lean_geometry::VoxelCoord::new(at[0], at[1], at[2]))
            .0
    }

    /// The gradient in the patient from differences along the three voxel rows (per voxel).
    pub fn patient_gradient(&self, g: [f64; 3]) -> Vec3 {
        self.rows[0] * g[0] + self.rows[1] * g[1] + self.rows[2] * g[2]
    }

    /// Voxel edge vectors in millimeters.
    pub fn steps(&self) -> [Vec3; 3] {
        let g = self.volume.geometry();
        [
            g.x_direction() * g.column_spacing(),
            g.y_direction() * g.row_spacing(),
            g.step(),
        ]
    }

    pub fn finest(&self) -> f64 {
        self.steps()
            .iter()
            .map(|v| v.length())
            .fold(f64::MAX, f64::min)
    }

    /// Size of a voxel seen along a unit direction, mm.
    pub fn extent(&self, along: Vec3) -> f64 {
        self.steps()
            .iter()
            .map(|s| s.dot(along).powi(2))
            .sum::<f64>()
            .sqrt()
    }

    #[inline]
    pub fn at(&self, p: Vec3) -> f32 {
        self.at_index(self.index(p))
    }

    #[inline]
    pub fn at_index(&self, at: [f64; 3]) -> f32 {
        let mut cell = [0usize; 3];
        let mut part = [0f32; 3];
        for a in 0..3 {
            let top = (self.size[a] - 1) as f64;
            if !(at[a] >= -1e-6 && at[a] <= top + 1e-6) {
                return f32::NAN;
            }
            let x = at[a].clamp(0.0, top);
            // On the last sample the cell before it is used with weight one.
            let i = (x as usize).min(self.size[a].saturating_sub(2));
            cell[a] = i;
            part[a] = (x - i as f64) as f32;
        }
        self.volume.trilinear(cell, part)
    }

    /// A row-major picture: value at `origin + right·x + down·y`.
    pub fn plane(&self, origin: Vec3, right: Vec3, down: Vec3, w: usize, h: usize) -> Vec<f32> {
        let mut out = vec![f32::NAN; w * h];
        let mut rows: Vec<&mut [f32]> = out.chunks_mut(w.max(1)).collect();
        each(&mut rows, |y, row| {
            let start = origin + down * y as f64;
            for (x, v) in row.iter_mut().enumerate() {
                *v = self.at(start + right * x as f64);
            }
        });
        out
    }

    /// The straightened vessel. Column `x` lies at arc length `s0 + x·mm`, row `y` at the distance
    /// `(y − (h−1)/2)·mm` from the line, in the direction `angle` (radians) of the line's own frame.
    /// Columns outside the line are NaN.
    #[allow(clippy::too_many_arguments)]
    pub fn straight(
        &self,
        curve: &Curve,
        angle: f64,
        s0: f64,
        mm: f64,
        w: usize,
        h: usize,
        slab: Slab,
    ) -> Vec<f32> {
        let mut out = vec![f32::NAN; w * h];
        let mid = (h as f64 - 1.0) / 2.0;
        let columns: Vec<Option<(Vec3, Vec3, Vec3)>> = (0..w)
            .map(|x| {
                let s = s0 + x as f64 * mm;
                (s >= -1e-9 && s <= curve.length() + 1e-9).then(|| {
                    let f = curve.at(s);
                    let (sin, cos) = angle.sin_cos();
                    (f.p, f.u * cos + f.v * sin, f.v * cos - f.u * sin)
                })
            })
            .collect();
        let (thick, max) = match slab {
            Slab::Thin => (0.0, false),
            Slab::Mean(t) => (t, false),
            Slab::Max(t) => (t, true),
        };
        let layers = if thick > 0.0 {
            ((thick / (self.finest() * 0.7)).ceil() as usize).clamp(2, 64) + 1
        } else {
            1
        };
        let mut rows: Vec<&mut [f32]> = out.chunks_mut(w.max(1)).collect();
        each(&mut rows, |y, row| {
            let r = (y as f64 - mid) * mm;
            for (v, c) in row.iter_mut().zip(&columns) {
                let Some((p, down, across)) = c else { continue };
                let at = *p + *down * r;
                if layers == 1 {
                    *v = self.at(at);
                    continue;
                }
                let (mut sum, mut top, mut n) = (0f32, f32::MIN, 0);
                for l in 0..layers {
                    let o = (l as f64 / (layers - 1) as f64 - 0.5) * thick;
                    let x = self.at(at + *across * o);
                    if x.is_finite() {
                        sum += x;
                        top = top.max(x);
                        n += 1;
                    }
                }
                if n > 0 {
                    *v = if max { top } else { sum / n as f32 };
                }
            }
        });
        out
    }

    /// Greatest value along each line of sight through the whole volume, for orientation only.
    /// Looks along the voxel row `axis` (0 or 1); columns are the other row, rows the slices.
    pub fn overview(&self, axis: usize, most: usize) -> (Vec<f32>, usize, usize, f64, f64) {
        let across = 1 - axis.min(1);
        let step_a = self.size[across].div_ceil(most).max(1);
        let step_z = self.size[2].div_ceil(most).max(1);
        let (w, h) = (
            self.size[across].div_ceil(step_a),
            self.size[2].div_ceil(step_z),
        );
        let mut out = vec![f32::NAN; w * h];
        let mut rows: Vec<&mut [f32]> = out.chunks_mut(w).collect();
        each(&mut rows, |y, row| {
            let z = y * step_z;
            for (x, v) in row.iter_mut().enumerate() {
                let mut top = f32::NAN;
                for d in 0..self.size[axis.min(1)] {
                    let mut at = [0, 0, z];
                    at[across] = x * step_a;
                    at[axis.min(1)] = d;
                    top = top.max(self.volume.value(at));
                }
                *v = top;
            }
        });
        (out, w, h, step_a as f64, step_z as f64)
    }
}

#[cfg(test)]
mod tests {
    use lean_geometry::PatientPoint;

    use super::*;
    use crate::Filter;
    use crate::vessel::phantom;

    #[test]
    fn it_reads_the_same_values_as_the_volume() {
        let v = phantom::tilted_noise();
        let s = Sampler::new(&v);
        let mut compared = 0;
        for n in 0..20_000 {
            let r = |k: u64| (phantom::hash(n * 7 + k) % 10_000) as f64 / 10_000.0;
            let at = [r(1) * 34.0 - 2.0, r(2) * 30.0 - 2.0, r(3) * 22.0 - 2.0];
            let p = s.world(at);
            let back = s.index(p);
            for a in 0..3 {
                assert!((back[a] - at[a]).abs() < 1e-6, "{at:?} {back:?}");
            }
            let want = v.sample(PatientPoint(p), Filter::Trilinear);
            let got = s.at(p);
            match want {
                Some(w) => {
                    compared += 1;
                    assert!((f64::from(got) - w).abs() < 0.02, "{at:?} {got} {w}");
                }
                None => assert!(got.is_nan(), "{at:?} {got}"),
            }
        }
        assert!(compared > 5000);
    }
}
