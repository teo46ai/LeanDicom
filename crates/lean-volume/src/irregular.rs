//! Direct CPU sampling from a variable-slice-spacing stack (experimental).
//!
//! It is a separate type from [`crate::Volume`]: it cannot be given to any consumer that requires
//! regular geometry (MIP, MinIP, 3D, GPU, volume cache). The data are the source slices themselves
//! (in physical order, mapping per slice); no second full copy is made on a regular grid.
//!
//! Sampling (patient point `p`):
//! 1. `z = dot(p - IPP_0, n)`; two neighboring source slices `s`, `s+1` and physical weight `t = (z
//!    - z_s) / (z_{s+1} - z_s)`. Out of scope: no data (no extrapolated or invented pixels).
//! 2. In each source plane, the point's row/column is found with that plane's OWN geometry
//!    (orthogonal projection).
//! 3. Nearest: the slice is chosen by physical distance (`k = s + t` rounding; a tie at half a step
//!    goes up, as in `nearest`), and the nearest pixel within the plane.
//! 4. Linear: blend `(1-t, t)` of the bilinear values in the two planes. Calibration
//!    (slope/intercept) and padding are applied per slice, BEFORE the blend; a neighbor with zero
//!    weight (padding included) is not read. If a neighbor with weight greater than zero is
//!    padding, the result is "no data".

use lean_geometry::{IrregularGeometry, PatientPoint, PixelPoint};
use lean_resources::{
    ResourceClass::Volume as Storage, ResourceManager, ResourcePriority::Interactive, TrackedBuffer,
};
use std::sync::Arc;

use crate::{Error, Filter, Mapping, SNAP, split};

pub struct IrregularVolume {
    g: IrregularGeometry,
    data: TrackedBuffer<u16>,
    map: TrackedBuffer<Mapping>,
}

/// It takes the source slices in physical order (`next_index` gives the input index). The
/// reservation is made inside `new`, before any slice is decoded (the budget refusal comes from
/// here).
pub struct IrregularBuilder {
    volume: IrregularVolume,
    order: Vec<usize>,
    next: usize,
}

impl IrregularBuilder {
    pub fn new(
        manager: &Arc<ResourceManager>,
        geometry: IrregularGeometry,
        order: Vec<usize>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        if cancel() {
            return Err(Error::Cancelled);
        }
        if order.len() != geometry.nz() {
            return Err(Error::BadSlice);
        }
        let map = TrackedBuffer::new_filled(
            manager,
            Storage,
            Interactive,
            geometry.nz(),
            Mapping::IDENTITY,
        )?;
        let data = TrackedBuffer::new_filled(
            manager,
            Storage,
            Interactive,
            geometry.voxel_count_checked().ok_or(Error::Overflow)?,
            0u16,
        )?;
        if cancel() {
            return Err(Error::Cancelled);
        }
        Ok(Self {
            volume: IrregularVolume {
                g: geometry,
                data,
                map,
            },
            order,
            next: 0,
        })
    }
    pub fn next_index(&self) -> Option<usize> {
        self.order.get(self.next).copied()
    }
    /// On error, the same index stays pending (the same contract as the regular `Builder::push`).
    pub fn push<T: Copy + Into<i32>>(
        &mut self,
        index: usize,
        pixels: &[T],
        m: Mapping,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Error> {
        if cancel() {
            return Err(Error::Cancelled);
        }
        let n = self.volume.data.len() / self.volume.g.nz();
        if self.next_index() != Some(index) || pixels.len() != n {
            return Err(Error::BadSlice);
        }
        if !m.valid() {
            return Err(Error::InvalidCalibration);
        }
        let dst = &mut self.volume.data.as_mut_slice()[self.next * n..(self.next + 1) * n];
        for (a, b) in dst.chunks_mut(4096).zip(pixels.chunks(4096)) {
            if cancel() {
                return Err(Error::Cancelled);
            }
            for (x, &y) in a.iter_mut().zip(b) {
                *x = u16::try_from(y.into().checked_add(m.offset()).ok_or(Error::OutOfRange)?)
                    .map_err(|_| Error::OutOfRange)?;
            }
        }
        self.volume.map.as_mut_slice()[self.next] = m;
        self.next += 1;
        Ok(())
    }
    pub fn finish(self) -> Result<IrregularVolume, Error> {
        if self.next_index().is_some() {
            Err(Error::Incomplete)
        } else {
            Ok(self.volume)
        }
    }
}

fn bound(x: f64, n: u32) -> Option<f64> {
    let hi = f64::from(n) - 1.0;
    (-1e-6..=hi + 1e-6).contains(&x).then(|| x.clamp(0.0, hi))
}

impl IrregularVolume {
    pub fn geometry(&self) -> &IrregularGeometry {
        &self.g
    }
    /// Mapping per slice in physical order.
    pub fn slice_mappings(&self) -> &[Mapping] {
        self.map.as_slice()
    }
    /// X fastest, then Y, then physical slice. Signed values are shifted by 32768.
    pub fn biased_codes(&self) -> &[u16] {
        self.data.as_slice()
    }

    fn voxel(&self, x: usize, y: usize, z: usize) -> Option<f64> {
        let m = self.map.as_slice()[z];
        let i = (z * self.g.ny() as usize + y) * self.g.nx() as usize + x;
        let raw = i32::from(self.data.as_slice()[i]) - m.offset();
        if m.padding.is_some_and(|(a, b)| a <= raw && raw <= b) {
            None
        } else {
            Some(f64::from(raw) * m.slope + m.intercept)
        }
    }

    /// Sample at the pixel coordinate of that plane in source slice `k` (calibrated).
    fn in_plane(&self, k: usize, px: PixelPoint, f: Filter) -> Option<f64> {
        let x = bound(px.col, self.g.nx())?;
        let y = bound(px.row, self.g.ny())?;
        if matches!(f, Filter::Nearest) {
            let nearest = |v: f64| (v + 0.5 + SNAP) as usize;
            return self.voxel(nearest(x), nearest(y), k);
        }
        let ((i, a), (j, b)) = (split(x), split(y));
        if a == 0. && b == 0. {
            return self.voxel(i, j, k);
        }
        let mut sum = 0.;
        for (dy, wy) in [1. - b, b].into_iter().enumerate() {
            for (dx, wx) in [1. - a, a].into_iter().enumerate() {
                let w = wx * wy;
                if w > 1e-15 {
                    sum += w * self.voxel(i + dx, j + dy, k)?;
                }
            }
        }
        sum.is_finite().then_some(sum)
    }

    /// Calibrated value at the patient point; `None`: padding or out of scope.
    pub fn sample(&self, p: PatientPoint, f: Filter) -> Option<f64> {
        let (s, t) = self.g.segment(self.g.normal_position(p))?;
        // For the `t` tie, the same consistency as `split`: 1e-9 noise around the center is the
        // center.
        let t = if t < SNAP {
            0.0
        } else if t > 1.0 - SNAP {
            1.0
        } else {
            t
        };
        if matches!(f, Filter::Nearest) {
            // Physical proximity; at exactly half, the upper slice (same direction as `nearest`).
            let k = if t + SNAP >= 0.5 { s + 1 } else { s };
            let k = k.min(self.g.nz() - 1);
            return self.in_plane(k, self.g.pixel_on(k, p)?, f);
        }
        let mut sum = 0.;
        for (dk, w) in [(0usize, 1. - t), (1usize, t)] {
            if w > 1e-15 {
                let k = s + dk;
                sum += w * self.in_plane(k, self.g.pixel_on(k, p)?, f)?;
            }
        }
        sum.is_finite().then_some(sum)
    }
}
