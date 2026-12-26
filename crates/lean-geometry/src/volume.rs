//! Volume geometry from a regular slice stack (C++ `Mpr::analyze` / `Mpr::Geometry`).
//!
//! ```text
//! world = origin + x * (sx * i) + y * (sy * j) + step * k
//! ```
//!
//! `step` is the difference of the origins of the first and last slices divided by (n-1). Because
//! of gantry tilt, its component outside the normal (in-plane) is kept; `step = normal * spacing`
//! does NOT hold.
//! Slice thickness (SliceThickness) is not used anywhere.

use crate::error::GeometryError;
use crate::ordering::order_along;
use crate::plane::ImagePlane;
use crate::vector::{PatientPoint, Vec3, VoxelCoord};

/// Direction comparison tolerance: a different direction if `norm(x - x0) > tol` or `norm(y - y0) >
/// tol`. C++: 1e-4.
pub const ORIENTATION_TOLERANCE: f64 = 1e-4;
/// Pixel spacing comparison: different if `|a - b| > tol`. C++: 1e-5.
pub const PIXEL_SPACING_TOLERANCE: f64 = 1e-5;
/// A duplicate slice if the normal distance between two adjacent slices is `<=` this value. C++:
/// 0.001 mm.
pub const DUPLICATE_SLICE_THRESHOLD_MM: f64 = 0.001;
/// Absolute lower bound for the regular-stack tolerance, mm. C++: 0.02.
pub const REGULAR_STACK_ABS_TOLERANCE_MM: f64 = 0.02;
/// Ratio to the spacing for the regular-stack tolerance. C++: 0.01.
pub const REGULAR_STACK_REL_TOLERANCE: f64 = 0.01;

/// Regular-stack tolerance: `max(0.02 mm, spacing * 0.01)`. Its purpose is to absorb decimal
/// rounding, not to hide a missing slice.
pub fn regular_stack_tolerance_mm(spacing_mm: f64) -> f64 {
    REGULAR_STACK_ABS_TOLERANCE_MM.max(spacing_mm * REGULAR_STACK_REL_TOLERANCE)
}

/// Volume geometry. Created only by [`analyze_stack`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeGeometry {
    origin: PatientPoint,
    x: Vec3,
    y: Vec3,
    normal: Vec3,
    step: Vec3,
    sx: f64,
    sy: f64,
    sz: f64,
    nx: u32,
    ny: u32,
    nz: usize,
}

/// Result of [`analyze_stack`].
#[derive(Debug, Clone, PartialEq)]
pub struct StackAnalysis {
    pub geometry: VolumeGeometry,
    /// Input array indices, increasing by physical position (volume k order).
    pub order: Vec<usize>,
}

/// Analyzes the slice stack. Error priority order: slice count; then per slice (orientation, size,
/// pixel spacing) in input order; then duplicate position, irregular spacing, size overflow.
///
/// Blocks with different angles give `OrientationMismatch`; they are not counted as one volume. O(n
/// log n).
pub fn analyze_stack(planes: &[ImagePlane]) -> Result<StackAnalysis, GeometryError> {
    let n = planes.len();
    if n < 2 {
        return Err(GeometryError::TooFewSlices { count: n });
    }
    let first = &planes[0];
    let (x, y, normal) = first
        .orthonormal_frame()
        .ok_or(GeometryError::DegenerateGeometry)?;

    for (index, p) in planes.iter().enumerate() {
        let deviation = (p.x_direction() - first.x_direction())
            .length()
            .max((p.y_direction() - first.y_direction()).length());
        if deviation > ORIENTATION_TOLERANCE {
            return Err(GeometryError::OrientationMismatch { index, deviation });
        }
        if (p.rows(), p.columns()) != (first.rows(), first.columns()) {
            return Err(GeometryError::DimensionMismatch {
                index,
                expected: (first.rows(), first.columns()),
                found: (p.rows(), p.columns()),
            });
        }
        let (a, b) = (p.spacing(), first.spacing());
        if (a.row - b.row).abs() > PIXEL_SPACING_TOLERANCE
            || (a.column - b.column).abs() > PIXEL_SPACING_TOLERANCE
        {
            return Err(GeometryError::PixelSpacingMismatch {
                index,
                expected: (b.row, b.column),
                found: (a.row, a.column),
            });
        }
    }

    let (order, _) = order_along(planes, normal)?;
    for w in order.windows(2) {
        let gap = normal.dot(planes[w[1]].origin() - planes[w[0]].origin());
        if !gap.is_finite() {
            return Err(GeometryError::DegenerateGeometry);
        }
        if gap <= DUPLICATE_SLICE_THRESHOLD_MM {
            return Err(GeometryError::DuplicateSlice {
                first: w[0],
                second: w[1],
                distance_mm: gap,
            });
        }
    }

    let origin = planes[order[0]].origin();
    let last = planes[order[n - 1]].origin();
    let step = (last - origin) / (n - 1) as f64;
    let sz = step.dot(normal);
    if !(step.is_finite() && sz.is_finite() && sz > DUPLICATE_SLICE_THRESHOLD_MM) {
        return Err(GeometryError::DegenerateGeometry);
    }
    let tolerance_mm = regular_stack_tolerance_mm(sz);
    for (i, &idx) in order.iter().enumerate() {
        let expected = origin + step * i as f64;
        let deviation_mm = (planes[idx].origin() - expected).length();
        if !deviation_mm.is_finite() {
            return Err(GeometryError::DegenerateGeometry);
        }
        if deviation_mm > tolerance_mm {
            return Err(GeometryError::IrregularSpacing {
                index: idx,
                deviation_mm,
                tolerance_mm,
            });
        }
    }

    let geometry = VolumeGeometry {
        origin,
        x,
        y,
        normal,
        step,
        sx: first.spacing().column,
        sy: first.spacing().row,
        sz,
        nx: first.columns(),
        ny: first.rows(),
        nz: n,
    };
    geometry
        .voxel_count_checked()
        .ok_or(GeometryError::SizeOverflow)?;
    Ok(StackAnalysis { geometry, order })
}

impl VolumeGeometry {
    /// Center of the first pixel of the first slice (the lowest position).
    pub fn origin(&self) -> PatientPoint {
        self.origin
    }
    /// Unit column direction.
    pub fn x_direction(&self) -> Vec3 {
        self.x
    }
    /// Unit row direction (made perpendicular to x).
    pub fn y_direction(&self) -> Vec3 {
        self.y
    }
    /// `cross(x, y)`, unit.
    pub fn normal(&self) -> Vec3 {
        self.normal
    }
    /// Full vector from one slice to the next (including tilt/shear), mm.
    pub fn step(&self) -> Vec3 {
        self.step
    }
    /// Column spacing (x direction), mm.
    pub fn column_spacing(&self) -> f64 {
        self.sx
    }
    /// Row spacing (y direction), mm.
    pub fn row_spacing(&self) -> f64 {
        self.sy
    }
    /// Distance along the normal between slices `dot(step, normal)`, mm. Always > 0.
    pub fn normal_spacing(&self) -> f64 {
        self.sz
    }
    /// Number of columns (i axis).
    pub fn nx(&self) -> u32 {
        self.nx
    }
    /// Number of rows (j axis).
    pub fn ny(&self) -> u32 {
        self.ny
    }
    /// Number of slices (k axis).
    pub fn nz(&self) -> usize {
        self.nz
    }

    /// `nx * ny * nz`; `None` if `usize` overflows.
    pub fn voxel_count_checked(&self) -> Option<usize> {
        usize::try_from(self.nx)
            .ok()?
            .checked_mul(usize::try_from(self.ny).ok()?)?
            .checked_mul(self.nz)
    }

    /// In-plane shear vector: `step - normal * normal_spacing`. About 0 if there is no tilt.
    pub fn in_plane_shear_per_slice(&self) -> Vec3 {
        self.step - self.normal * self.sz
    }

    /// Gantry tilt angle, degrees: angle between `step` and `normal`.
    pub fn tilt_degrees(&self) -> f64 {
        (self.sz / self.step.length())
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees()
    }

    /// Physical edge lengths of the volume, mm: including the half-voxel edges (`nx*sx`, `ny*sy`,
    /// `nz*normal_spacing`).
    pub fn extent_mm(&self) -> Vec3 {
        Vec3::new(
            f64::from(self.nx) * self.sx,
            f64::from(self.ny) * self.sy,
            self.nz as f64 * self.sz,
        )
    }

    /// Voxel (fractional, center index) → patient. No bounds check.
    pub fn voxel_to_patient(&self, v: VoxelCoord) -> PatientPoint {
        self.origin + self.x * (v.i * self.sx) + self.y * (v.j * self.sy) + self.step * v.k
    }

    /// Patient → voxel; the exact inverse of `voxel_to_patient` (shear included). First the slice
    /// index `k = dot(d, normal) / normal_spacing` is found; the remaining in-plane component is
    /// projected onto x and y. Points outside the bounds work (negative/large index). Non-finite
    /// input or result: `None`.
    pub fn patient_to_voxel(&self, p: PatientPoint) -> Option<VoxelCoord> {
        if !p.is_finite() {
            return None;
        }
        let d = p - self.origin;
        let k = d.dot(self.normal) / self.sz;
        let local = d - self.step * k;
        let v = VoxelCoord::new(local.dot(self.x) / self.sx, local.dot(self.y) / self.sy, k);
        v.is_finite().then_some(v)
    }

    /// Volume center (midpoint of the voxel centers): `((nx-1)/2, (ny-1)/2, (nz-1)/2)`.
    pub fn volume_center(&self) -> PatientPoint {
        self.voxel_to_patient(VoxelCoord::new(
            f64::from(self.nx - 1) * 0.5,
            f64::from(self.ny - 1) * 0.5,
            (self.nz - 1) as f64 * 0.5,
        ))
    }

    /// CENTERS of the eight corner voxels. Order same as C++: k outer, j middle, i inner loop; each
    /// of {0, n-1}.
    pub fn volume_corners(&self) -> [PatientPoint; 8] {
        let (i1, j1, k1) = (
            f64::from(self.nx - 1),
            f64::from(self.ny - 1),
            (self.nz - 1) as f64,
        );
        let mut out = [PatientPoint::default(); 8];
        let mut n = 0;
        for k in [0.0, k1] {
            for j in [0.0, j1] {
                for i in [0.0, i1] {
                    out[n] = self.voxel_to_patient(VoxelCoord::new(i, j, k));
                    n += 1;
                }
            }
        }
        out
    }

    /// Whether the coordinate is within the voxel CENTER range: on each axis `0 ..= n-1` (ends
    /// included).
    pub fn contains_voxel(&self, v: VoxelCoord) -> bool {
        (0.0..=f64::from(self.nx - 1)).contains(&v.i)
            && (0.0..=f64::from(self.ny - 1)).contains(&v.j)
            && (0.0..=(self.nz - 1) as f64).contains(&v.k)
    }

    /// Whether the coordinate is within the volume's OUTER boundary: on each axis `-0.5 ..= n-0.5`.
    pub fn contains_volume_extent(&self, v: VoxelCoord) -> bool {
        (-0.5..=f64::from(self.nx) - 0.5).contains(&v.i)
            && (-0.5..=f64::from(self.ny) - 0.5).contains(&v.j)
            && (-0.5..=self.nz as f64 - 0.5).contains(&v.k)
    }
}
