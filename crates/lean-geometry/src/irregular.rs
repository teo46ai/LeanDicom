//! Variable slice spacing stack geometry (for experimental CPU MPR).
//!
//! Deliberately a SEPARATE type from the regular [`crate::VolumeGeometry`]: it is not converted to
//! it, has no equality comparison, and does not behave like a grid with an average step. Slices
//! differ in position only along the normal: positions are stored as the sequence `z_k = dot(IPP_k
//! - IPP_0, n)` in physical order.
//!
//! The fractional slice index `k` is piecewise linear: for `z_s <= z <= z_{s+1}`, `k = s + (z -
//! z_s) / (z_{s+1} - z_s)`. Thus the integer `k` is always the true position of a real source
//! slice, and the fractional part is the physical weight between two neighboring source planes.
//! Outside the ends, linear extension with the end steps is used only for boundary tests; sampling
//! rejects positions outside the ends.
//!
//! The structural rules are here; which stack to open (acceptance policy) is in
//! `lean-series-volume`.

use crate::ordering::order_along;
use crate::volume::{DUPLICATE_SLICE_THRESHOLD_MM, ORIENTATION_TOLERANCE, PIXEL_SPACING_TOLERANCE};
use crate::{ImagePlane, PatientPoint, PixelPoint, Vec3, VoxelCoord};

/// In-plane shift limit (mm): `|(IPP_k - IPP_0) - n * z_k|`. It covers DICOM DS rounding (same
/// magnitude as the absolute floor of the regular tolerance, a separate definition); gantry tilt or
/// shifted irregular stacks are not opened in this stage.
pub const IRREGULAR_IN_PLANE_MAX_MM: f64 = 0.02;

/// Fractional slice margin accepted at the end boundary (same as the regular sampler's `1e-6` voxel
/// margin).
const EDGE_EPS_INDEX: f64 = 1e-6;

#[derive(Debug, Clone, PartialEq)]
pub enum IrregularError {
    TooFewSlices {
        count: usize,
    },
    Degenerate,
    Orientation {
        index: usize,
    },
    Dimensions {
        index: usize,
    },
    PixelSpacing {
        index: usize,
    },
    NonFinite {
        index: usize,
    },
    /// Two slices in physical order at the same position (or closer than the separation threshold).
    NotIncreasing {
        first: usize,
        second: usize,
    },
    InPlaneOffset {
        index: usize,
        offset_mm: f64,
    },
    SizeOverflow,
}

impl IrregularError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooFewSlices { .. } => "too_few_slices",
            Self::Degenerate => "degenerate",
            Self::Orientation { .. } => "orientation",
            Self::Dimensions { .. } => "dimensions",
            Self::PixelSpacing { .. } => "pixel_spacing",
            Self::NonFinite { .. } => "non_finite",
            Self::NotIncreasing { .. } => "not_increasing",
            Self::InPlaneOffset { .. } => "in_plane_offset",
            Self::SizeOverflow => "size_overflow",
        }
    }
}

/// Variable-spacing stack. Produced only by [`analyze_irregular`].
#[derive(Debug, Clone)]
pub struct IrregularGeometry {
    /// Source planes in physical order.
    planes: Vec<ImagePlane>,
    origin: PatientPoint,
    x: Vec3,
    y: Vec3,
    normal: Vec3,
    sx: f64,
    sy: f64,
    nx: u32,
    ny: u32,
    /// `z[0] = 0`, strictly increasing.
    z: Vec<f64>,
    median_step: f64,
}

/// Result of [`analyze_irregular`].
#[derive(Debug, Clone)]
pub struct IrregularAnalysis {
    pub geometry: IrregularGeometry,
    /// Input indices, increasing by physical position (same rule as regular `volume_order`).
    pub order: Vec<usize>,
}

/// Structural analysis: direction, size and pixel spacing use the SAME tolerances as the regular
/// path; positions are finite and strictly increasing; in-plane shift is below
/// [`IRREGULAR_IN_PLANE_MAX_MM`]. O(n log n).
pub fn analyze_irregular(planes: &[ImagePlane]) -> Result<IrregularAnalysis, IrregularError> {
    let n = planes.len();
    if n < 3 {
        return Err(IrregularError::TooFewSlices { count: n });
    }
    let first = &planes[0];
    let (x, y, normal) = first
        .orthonormal_frame()
        .ok_or(IrregularError::Degenerate)?;
    for (index, p) in planes.iter().enumerate() {
        let deviation = (p.x_direction() - first.x_direction())
            .length()
            .max((p.y_direction() - first.y_direction()).length());
        if deviation.is_nan() || deviation > ORIENTATION_TOLERANCE {
            return Err(IrregularError::Orientation { index });
        }
        if (p.rows(), p.columns()) != (first.rows(), first.columns()) {
            return Err(IrregularError::Dimensions { index });
        }
        let (a, b) = (p.spacing(), first.spacing());
        if !((a.row - b.row).abs() <= PIXEL_SPACING_TOLERANCE
            && (a.column - b.column).abs() <= PIXEL_SPACING_TOLERANCE)
        {
            return Err(IrregularError::PixelSpacing { index });
        }
    }
    let (order, _) = order_along(planes, normal).map_err(|e| match e {
        crate::GeometryError::InvalidPlane { index, .. } => IrregularError::NonFinite { index },
        _ => IrregularError::Degenerate,
    })?;
    let origin = planes[order[0]].origin();
    let mut z = Vec::with_capacity(n);
    for (k, &idx) in order.iter().enumerate() {
        let d = planes[idx].origin() - origin;
        let zk = d.dot(normal);
        if !zk.is_finite() {
            return Err(IrregularError::NonFinite { index: idx });
        }
        if k > 0 && zk - z[k - 1] <= DUPLICATE_SLICE_THRESHOLD_MM {
            return Err(IrregularError::NotIncreasing {
                first: order[k - 1],
                second: idx,
            });
        }
        let offset_mm = (d - normal * zk).length();
        if offset_mm.is_nan() || offset_mm > IRREGULAR_IN_PLANE_MAX_MM {
            return Err(IrregularError::InPlaneOffset {
                index: idx,
                offset_mm,
            });
        }
        z.push(zk);
    }
    let mut steps: Vec<f64> = z.windows(2).map(|w| w[1] - w[0]).collect();
    steps.sort_by(f64::total_cmp);
    let median_step = steps[steps.len() / 2];
    let geometry = IrregularGeometry {
        planes: order.iter().map(|&i| planes[i]).collect(),
        origin,
        x,
        y,
        normal,
        sx: first.spacing().column,
        sy: first.spacing().row,
        nx: first.columns(),
        ny: first.rows(),
        z,
        median_step,
    };
    geometry
        .voxel_count_checked()
        .ok_or(IrregularError::SizeOverflow)?;
    Ok(IrregularAnalysis { geometry, order })
}

impl IrregularGeometry {
    /// Center of the first pixel of the physical first slice.
    pub fn origin(&self) -> PatientPoint {
        self.origin
    }
    pub fn x_direction(&self) -> Vec3 {
        self.x
    }
    pub fn y_direction(&self) -> Vec3 {
        self.y
    }
    /// Unit normal along which positions increase.
    pub fn normal(&self) -> Vec3 {
        self.normal
    }
    pub fn column_spacing(&self) -> f64 {
        self.sx
    }
    pub fn row_spacing(&self) -> f64 {
        self.sy
    }
    pub fn nx(&self) -> u32 {
        self.nx
    }
    pub fn ny(&self) -> u32 {
        self.ny
    }
    pub fn nz(&self) -> usize {
        self.z.len()
    }
    /// Slice positions in physical order (mm, relative to the first slice).
    pub fn positions(&self) -> &[f64] {
        &self.z
    }
    /// Median of the neighboring steps (mm). Only for the display scale and oblique steps; not used
    /// in position calculation.
    pub fn median_step(&self) -> f64 {
        self.median_step
    }
    /// Source planes in physical order.
    pub fn planes(&self) -> &[ImagePlane] {
        &self.planes
    }
    pub fn voxel_count_checked(&self) -> Option<usize> {
        (self.nx as usize)
            .checked_mul(self.ny as usize)?
            .checked_mul(self.z.len())
    }
    /// Total normal coverage (mm).
    pub fn extent_z(&self) -> f64 {
        self.z[self.z.len() - 1]
    }

    /// Fractional slice index → normal position (linear extension with end steps at the ends).
    pub fn slice_position(&self, k: f64) -> f64 {
        let n = self.z.len();
        if k <= 0.0 {
            return k * (self.z[1] - self.z[0]);
        }
        let last = (n - 1) as f64;
        if k >= last {
            return self.z[n - 1] + (k - last) * (self.z[n - 1] - self.z[n - 2]);
        }
        let s = (k as usize).min(n - 2);
        let t = k - s as f64;
        self.z[s] + t * (self.z[s + 1] - self.z[s])
    }

    /// Normal position → fractional slice index (inverse of `slice_position`). Binary search, O(log
    /// n).
    pub fn fractional_index(&self, z: f64) -> f64 {
        let n = self.z.len();
        if z <= 0.0 {
            return z / (self.z[1] - self.z[0]);
        }
        let zl = self.z[n - 1];
        if z >= zl {
            return (n - 1) as f64 + (z - zl) / (zl - self.z[n - 2]);
        }
        // z[s] <= z < z[s+1]
        let s = self
            .z
            .partition_point(|&v| v <= z)
            .saturating_sub(1)
            .min(n - 2);
        s as f64 + (z - self.z[s]) / (self.z[s + 1] - self.z[s])
    }

    /// Segment for sampling: if `z` is inside the volume, `(s, t)` with `z = z_s + t (z_{s+1} -
    /// z_s)`, `t ∈ [0, 1]`. End margin `1e-6` slice; outside, `None` (no extension or fabrication).
    pub fn segment(&self, z: f64) -> Option<(usize, f64)> {
        if !z.is_finite() {
            return None;
        }
        let k = self.fractional_index(z);
        let last = (self.z.len() - 1) as f64;
        if !(-EDGE_EPS_INDEX..=last + EDGE_EPS_INDEX).contains(&k) {
            return None;
        }
        let k = k.clamp(0.0, last);
        let s = (k as usize).min(self.z.len() - 2);
        Some((s, (k - s as f64).clamp(0.0, 1.0)))
    }

    /// Voxel (fractional slice index, piecewise linear) → patient. The display frame is the first
    /// physical slice.
    pub fn voxel_to_patient(&self, v: VoxelCoord) -> PatientPoint {
        self.origin
            + self.x * (v.i * self.sx)
            + self.y * (v.j * self.sy)
            + self.normal * self.slice_position(v.k)
    }

    /// Patient → voxel (inverse of `voxel_to_patient`). Also works outside the boundary;
    /// non-finite: `None`.
    pub fn patient_to_voxel(&self, p: PatientPoint) -> Option<VoxelCoord> {
        if !p.is_finite() {
            return None;
        }
        let d = p - self.origin;
        let v = VoxelCoord::new(
            d.dot(self.x) / self.sx,
            d.dot(self.y) / self.sy,
            self.fractional_index(d.dot(self.normal)),
        );
        v.is_finite().then_some(v)
    }

    /// Normal position (mm, relative to the first slice).
    pub fn normal_position(&self, p: PatientPoint) -> f64 {
        (p - self.origin).dot(self.normal)
    }

    /// Pixel position of the point on source plane `k` with the real plane geometry (perpendicular
    /// projection).
    pub fn pixel_on(&self, k: usize, p: PatientPoint) -> Option<PixelPoint> {
        self.planes.get(k)?.patient_to_pixel(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PixelSpacing;

    fn plane(z: f64, dx: f64) -> ImagePlane {
        ImagePlane::new(
            PatientPoint::new(-10.0 + dx, -10.0, z),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            PixelSpacing::new(0.5, 0.5),
            8,
            8,
        )
        .unwrap()
    }

    #[test]
    fn index_and_position_are_inverse_and_hit_real_slices() {
        let zs = [0.0, 1.0, 2.1, 3.0, 4.5];
        let planes: Vec<_> = [2, 0, 4, 1, 3].iter().map(|&i| plane(zs[i], 0.0)).collect();
        let a = analyze_irregular(&planes).unwrap();
        assert_eq!(a.order, vec![1, 3, 0, 4, 2]);
        let g = &a.geometry;
        assert_eq!(g.positions(), &zs);
        for (k, &z) in zs.iter().enumerate() {
            assert_eq!(g.fractional_index(z), k as f64);
            assert_eq!(g.slice_position(k as f64), z);
        }
        // Between 2.1 → 3.0: z = 2.55, weight 0.5.
        let (s, t) = g.segment(2.55).unwrap();
        assert_eq!(s, 2);
        assert!((t - 0.5).abs() < 1e-12);
        assert!(g.segment(-0.01).is_none() && g.segment(4.51).is_none());
        assert!(g.segment(4.5).is_some() && g.segment(0.0).is_some());
        for z in [-1.0, 0.3, 1.7, 2.9, 4.0, 6.0] {
            assert!((g.slice_position(g.fractional_index(z)) - z).abs() < 1e-12);
        }
    }

    #[test]
    fn structural_rejections() {
        let ok: Vec<_> = [0.0, 1.0, 2.0, 3.1]
            .iter()
            .map(|&z| plane(z, 0.0))
            .collect();
        assert!(analyze_irregular(&ok).is_ok());
        let dup: Vec<_> = [0.0, 1.0, 1.0, 3.1]
            .iter()
            .map(|&z| plane(z, 0.0))
            .collect();
        assert!(matches!(
            analyze_irregular(&dup),
            Err(IrregularError::NotIncreasing { .. })
        ));
        let mut tilt = ok.clone();
        tilt[2] = plane(2.0, 0.05);
        assert!(matches!(
            analyze_irregular(&tilt),
            Err(IrregularError::InPlaneOffset { index: 2, .. })
        ));
        assert!(matches!(
            analyze_irregular(&ok[..2]),
            Err(IrregularError::TooFewSlices { count: 2 })
        ));
    }
}
