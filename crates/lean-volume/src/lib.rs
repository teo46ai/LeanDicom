#![forbid(unsafe_code)]
//! CPU MPR. Caller validates series, coordinate frame, identity and units.
//! Inputs are decoded stored values, never windowed pixels.
use lean_geometry::{
    GeometryError, ImagePlane, PatientPoint, PixelPoint, PixelSpacing, Vec3, VolumeGeometry,
    VoxelCoord, analyze_stack,
};
use lean_resources::{
    BufferError,
    ResourceClass::{ProjectionScratch, Volume as Storage},
    ResourceManager,
    ResourcePriority::Interactive,
    TrackedBuffer,
};
use std::sync::Arc;

pub use irregular::{IrregularBuilder, IrregularVolume};

/// Voxel distance within which a coordinate counts as a center or a half step.
/// Patient round trips on rotated sources leave ~1e-12 voxel noise: without
/// this a voxel center depends on its padded neighbor and a half-pixel tie
/// may round down.
const SNAP: f64 = 1e-9;

/// Lower voxel index and fraction of a non-negative coordinate.
fn split(x: f64) -> (usize, f64) {
    let i = (x + SNAP) as usize;
    let a = x - i as f64;
    (i, if a < SNAP { 0. } else { a })
}

#[derive(Debug)]
pub enum Error {
    Geometry(GeometryError),
    Buffer(BufferError),
    InvalidPlane,
    InvalidCalibration,
    BadSlice,
    OutOfRange,
    Incomplete,
    Overflow,
    Cancelled,
}
impl From<BufferError> for Error {
    fn from(e: BufferError) -> Self {
        Self::Buffer(e)
    }
}
#[derive(Clone, Copy)]
pub struct Mapping {
    pub signed: bool,
    pub slope: f64,
    pub intercept: f64,
    /// Inclusive range, in decoded stored values, ordered low to high.
    pub padding: Option<(i32, i32)>,
}
impl Mapping {
    pub const IDENTITY: Self = Self {
        signed: false,
        slope: 1.,
        intercept: 0.,
        padding: None,
    };
    fn offset(self) -> i32 {
        if self.signed { 32768 } else { 0 }
    }
    fn valid(self) -> bool {
        let lo = -self.offset();
        let hi = lo + 65535;
        self.slope != 0.
            && [lo, hi]
                .iter()
                .all(|&x| (x as f64 * self.slope + self.intercept).is_finite())
            && self
                .padding
                .is_none_or(|(a, b)| lo <= a && a <= b && b <= hi)
    }
}
/// Partial volumes cannot be sampled. Request one input at a time via next_index().
pub struct Builder {
    volume: Volume,
    order: TrackedBuffer<usize>,
    next: usize,
}
pub struct Volume {
    g: VolumeGeometry,
    data: TrackedBuffer<u16>,
    map: TrackedBuffer<Mapping>,
    manager: Arc<ResourceManager>,
}
impl Builder {
    pub fn new(
        manager: &Arc<ResourceManager>,
        planes: &[ImagePlane],
        cancel: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        if cancel() {
            return Err(Error::Cancelled);
        }
        // Bound temporary vectors allocated by lean-geometry before admission.
        if planes.len() > 10_000 {
            return Err(Error::Overflow);
        }
        let a = analyze_stack(planes).map_err(Error::Geometry)?;
        let g = a.geometry;
        if cancel() {
            return Err(Error::Cancelled);
        }
        let mut order = TrackedBuffer::new_filled(manager, Storage, Interactive, g.nz(), 0usize)?;
        order.as_mut_slice().copy_from_slice(&a.order);
        let map =
            TrackedBuffer::new_filled(manager, Storage, Interactive, g.nz(), Mapping::IDENTITY)?;
        let data = TrackedBuffer::new_filled(
            manager,
            Storage,
            Interactive,
            g.voxel_count_checked().ok_or(Error::Overflow)?,
            0u16,
        )?;
        if cancel() {
            return Err(Error::Cancelled);
        }
        Ok(Self {
            volume: Volume {
                g,
                data,
                map,
                manager: manager.clone(),
            },
            order,
            next: 0,
        })
    }
    pub fn next_index(&self) -> Option<usize> {
        self.order.as_slice().get(self.next).copied()
    }
    /// On error the same index remains pending. Drop builder to abandon.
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
        if cancel() {
            return Err(Error::Cancelled);
        }
        self.volume.map.as_mut_slice()[self.next] = m;
        self.next += 1;
        Ok(())
    }
    pub fn finish(self) -> Result<Volume, Error> {
        if self.next_index().is_some() {
            Err(Error::Incomplete)
        } else {
            Ok(self.volume)
        }
    }
}
#[derive(Clone, Copy)]
pub enum Filter {
    Nearest,
    Trilinear,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    Axial,
    Sagittal,
    Coronal,
}
/// LPS patient axes. The center may fall between pixel centers for even sizes.
pub fn centered(
    axis: Axis,
    center: PatientPoint,
    spacing: PixelSpacing,
    rows: u32,
    cols: u32,
) -> Result<ImagePlane, Error> {
    let x = Vec3::new(1., 0., 0.);
    let y = Vec3::new(0., 1., 0.);
    let down = Vec3::new(0., 0., -1.);
    let (u, v) = match axis {
        Axis::Axial => (x, y),
        Axis::Sagittal => (y, down),
        Axis::Coronal => (x, down),
    };
    let o = center
        + u * ((1. - cols as f64) * 0.5 * spacing.column)
        + v * ((1. - rows as f64) * 0.5 * spacing.row);
    ImagePlane::new(o, u, v, spacing, rows, cols).map_err(|_| Error::InvalidPlane)
}
pub struct Slice {
    plane: ImagePlane,
    values: TrackedBuffer<f64>,
}
impl Slice {
    pub fn plane(&self) -> &ImagePlane {
        &self.plane
    }
    /// Row-major calibrated values. NaN marks padding or no coverage.
    pub fn values(&self) -> &[f64] {
        self.values.as_slice()
    }
}
impl Volume {
    pub fn geometry(&self) -> &VolumeGeometry {
        &self.g
    }
    fn voxel(&self, x: usize, y: usize, z: usize) -> Option<f64> {
        let m = self.map.as_slice()[z];
        let i = (z * self.g.ny() as usize + y) * self.g.nx() as usize + x;
        let raw = i32::from(self.data.as_slice()[i]) - m.offset();
        if m.padding.is_some_and(|(a, b)| a <= raw && raw <= b) {
            None
        } else {
            Some(raw as f64 * m.slope + m.intercept)
        }
    }
    /// Calibrated value of one voxel; NaN for padding. The index must lie inside.
    #[inline]
    pub(crate) fn value(&self, [x, y, z]: [usize; 3]) -> f32 {
        let m = &self.map.as_slice()[z];
        let i = (z * self.g.ny() as usize + y) * self.g.nx() as usize + x;
        let raw = i32::from(self.data.as_slice()[i]) - m.offset();
        if m.padding.is_some_and(|(a, b)| a <= raw && raw <= b) {
            f32::NAN
        } else {
            (raw as f64 * m.slope + m.intercept) as f32
        }
    }
    /// Trilinear value inside the cell whose first corner is `[x, y, z]`, `part` of the way to the
    /// opposite one. A voxel without weight does not count, so padding beside it does no harm.
    #[inline]
    pub(crate) fn trilinear(&self, [x, y, z]: [usize; 3], [a, b, c]: [f32; 3]) -> f32 {
        let mut sum = 0.0;
        for (dz, wz) in [(0, 1.0 - c), (1, c)] {
            if wz <= 1e-6 {
                continue;
            }
            for (dy, wy) in [(0, 1.0 - b), (1, b)] {
                if wy <= 1e-6 {
                    continue;
                }
                for (dx, wx) in [(0, 1.0 - a), (1, a)] {
                    if wx > 1e-6 {
                        sum += wx * wy * wz * self.value([x + dx, y + dy, z + dz]);
                    }
                }
            }
        }
        sum
    }
    pub fn sample(&self, p: PatientPoint, f: Filter) -> Option<f64> {
        self.sample_voxel(self.g.patient_to_voxel(p)?, f)
    }
    pub fn sample_voxel(&self, p: VoxelCoord, f: Filter) -> Option<f64> {
        fn bound(x: f64, n: usize) -> Option<f64> {
            let hi = (n - 1) as f64;
            if (-1e-6..=hi + 1e-6).contains(&x) {
                Some(x.clamp(0., hi))
            } else {
                None
            }
        }
        let x = bound(p.i, self.g.nx() as usize)?;
        let y = bound(p.j, self.g.ny() as usize)?;
        let z = bound(p.k, self.g.nz())?;
        if matches!(f, Filter::Nearest) {
            let nearest = |x: f64| (x + 0.5 + SNAP) as usize;
            return self.voxel(nearest(x), nearest(y), nearest(z));
        }
        let ((i, a), (j, b), (k, c)) = (split(x), split(y), split(z));
        if a == 0. && b == 0. && c == 0. {
            return self.voxel(i, j, k);
        }
        let mut sum = 0.;
        for (dz, wz) in [1. - c, c].into_iter().enumerate() {
            for (dy, wy) in [1. - b, b].into_iter().enumerate() {
                for (dx, wx) in [1. - a, a].into_iter().enumerate() {
                    let w = wx * wy * wz;
                    if w > 1e-15 {
                        sum += w * self.voxel(i + dx, j + dy, k + dz)?;
                    }
                }
            }
        }
        sum.is_finite().then_some(sum)
    }
    /// Any validated image plane, including oblique. No partial result on cancellation.
    pub fn reslice(
        &self,
        plane: ImagePlane,
        f: Filter,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Slice, Error> {
        if cancel() {
            return Err(Error::Cancelled);
        }
        let w = plane.columns() as usize;
        let n = w
            .checked_mul(plane.rows() as usize)
            .ok_or(Error::Overflow)?;
        let mut values =
            TrackedBuffer::new_filled(&self.manager, ProjectionScratch, Interactive, n, f64::NAN)?;
        // Transform a direction directly, avoiding subtraction of two large patient origins.
        let d = plane.x_direction() * plane.spacing().column;
        let dk = d.dot(self.g.normal()) / self.g.normal_spacing();
        let local = d - self.g.step() * dk;
        let di = local.dot(self.g.x_direction()) / self.g.column_spacing();
        let dj = local.dot(self.g.y_direction()) / self.g.row_spacing();
        if !VoxelCoord::new(di, dj, dk).is_finite() {
            return Err(Error::InvalidPlane);
        }
        for (r, row) in values.as_mut_slice().chunks_mut(w).enumerate() {
            let start = self
                .g
                .patient_to_voxel(plane.pixel_to_patient(PixelPoint::new(0., r as f64)))
                .ok_or(Error::InvalidPlane)?;
            for (col, dst) in row.iter_mut().enumerate() {
                if col % 1024 == 0 && cancel() {
                    return Err(Error::Cancelled);
                }
                let t = col as f64;
                let v = VoxelCoord::new(start.i + t * di, start.j + t * dj, start.k + t * dk);
                if !v.is_finite() {
                    return Err(Error::InvalidPlane);
                }
                *dst = self.sample_voxel(v, f).unwrap_or(f64::NAN);
            }
        }
        if cancel() {
            return Err(Error::Cancelled);
        }
        Ok(Slice { plane, values })
    }
}

pub mod bone;
pub mod cinematic;
pub mod dvr;
pub mod endo;
pub mod engine;
pub mod irregular;
pub mod mesh;
pub mod orbit;
pub mod pick;
pub mod projection;
pub mod service;
pub mod slab;
pub mod vessel;

impl Volume {
    /// X-fast, then Y, then Z. Signed stored values are biased by 32768.
    pub fn biased_codes(&self) -> &[u16] {
        self.data.as_slice()
    }
    pub fn slice_mappings(&self) -> &[Mapping] {
        self.map.as_slice()
    }
}
