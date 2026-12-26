//! A single image plane (slice) and patient coordinate conversion.
//!
//! Coordinate system: DICOM patient (LPS): +X left, +Y posterior, +Z superior; unit mm.
//!
//! ```text
//! P(i, j) = Origin + i * ColumnSpacing * XDirection + j * RowSpacing * YDirection
//! i = column index, j = row index, (0, 0) = CENTER of the first pixel
//! ```
//!
//! `XDirection` = first three values of Image Orientation Patient (increasing column direction),
//! `YDirection` = second three values (increasing row direction).

use crate::error::PlaneError;
use crate::vector::{PatientPoint, PixelPoint, PixelSpacing, Vec3};

/// Direction vector norm tolerance: `|norm - 1| < tol` (strictly less than). C++: 1e-4.
pub const DIRECTION_NORM_TOLERANCE: f64 = 1e-4;
/// Row/column direction perpendicularity tolerance: `|dot(x, y)| < tol` (strictly less than). C++:
/// 1e-4.
pub const ORTHOGONALITY_TOLERANCE: f64 = 1e-4;
/// Two plane normals are treated as parallel if their `|cos|` value is ABOVE this (`>`) (about 1
/// degree). C++: 0.99985.
pub const PARALLEL_COSINE_THRESHOLD: f64 = 0.99985;
/// A plane is treated as axial if the |z| component of its normal is ABOVE this (`>`) (45 degrees).
// The C++ value is kept exactly (about 1e-9 smaller than 1/sqrt(2)).
#[allow(clippy::approx_constant)]
pub const AXIAL_NORMAL_Z_THRESHOLD: f64 = 0.70710678;

/// Validated image plane. Created only by [`ImagePlane::new`]; so every existing `ImagePlane` is
/// valid (finite, positive spacing, > 0 size, unit and perpendicular directions, non-zero normal).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImagePlane {
    origin: PatientPoint,
    x: Vec3,
    y: Vec3,
    spacing: PixelSpacing,
    rows: u32,
    columns: u32,
    // Derived coefficients, computed once.
    normal: Vec3,
    xx: f64,
    yy: f64,
    xy: f64,
    inv_det: f64,
}

impl ImagePlane {
    /// Validates the plane. Invalid data is not silently corrected; the first error found is
    /// returned.
    ///
    /// Rules (C++ `Plane::validate` + named tolerances): finite values; spacings > 0; rows/columns
    /// > 0; `|norm(x)-1| < 1e-4`, `|norm(y)-1| < 1e-4`, `|dot(x,y)| < 1e-4`.
    pub fn new(
        origin: PatientPoint,
        x_direction: Vec3,
        y_direction: Vec3,
        spacing: PixelSpacing,
        rows: u32,
        columns: u32,
    ) -> Result<Self, PlaneError> {
        if !(origin.is_finite()
            && x_direction.is_finite()
            && y_direction.is_finite()
            && spacing.row.is_finite()
            && spacing.column.is_finite())
        {
            return Err(PlaneError::NonFinite);
        }
        if !spacing.is_valid() {
            return Err(PlaneError::InvalidSpacing);
        }
        if rows == 0 || columns == 0 {
            return Err(PlaneError::InvalidDimensions);
        }
        let (xx, yy, xy) = (
            x_direction.length_squared(),
            y_direction.length_squared(),
            x_direction.dot(y_direction),
        );
        let unit = |len: f64| len.is_finite() && (len - 1.0).abs() < DIRECTION_NORM_TOLERANCE;
        if !(unit(xx.sqrt()) && unit(yy.sqrt())) {
            return Err(PlaneError::NonUnitDirection);
        }
        if xy.abs().is_nan() || xy.abs() >= ORTHOGONALITY_TOLERANCE {
            return Err(PlaneError::NonOrthogonalDirections);
        }
        let normal = x_direction
            .cross(y_direction)
            .try_normalize()
            .ok_or(PlaneError::DegenerateNormal)?;
        let det = xx * yy - xy * xy;
        if !(det.is_finite() && det > 0.0) {
            return Err(PlaneError::DegenerateNormal);
        }
        Ok(Self {
            origin,
            x: x_direction,
            y: y_direction,
            spacing,
            rows,
            columns,
            normal,
            xx,
            yy,
            xy,
            inv_det: 1.0 / det,
        })
    }

    /// Image Position Patient: center of the first pixel (0,0).
    pub fn origin(&self) -> PatientPoint {
        self.origin
    }
    /// Increasing column index direction (first three IOP values).
    pub fn x_direction(&self) -> Vec3 {
        self.x
    }
    /// Increasing row index direction (last three IOP values).
    pub fn y_direction(&self) -> Vec3 {
        self.y
    }
    pub fn spacing(&self) -> PixelSpacing {
        self.spacing
    }
    pub fn rows(&self) -> u32 {
        self.rows
    }
    pub fn columns(&self) -> u32 {
        self.columns
    }

    /// Unit slice normal: `normalize(cross(x, y))`.
    pub fn normal(&self) -> Vec3 {
        self.normal
    }

    /// Converts a pixel-center coordinate to patient coordinates. There is no bounds check: points
    /// outside the image and NaN (propagated) are accepted.
    pub fn pixel_to_patient(&self, p: PixelPoint) -> PatientPoint {
        self.origin + self.x * (p.col * self.spacing.column) + self.y * (p.row * self.spacing.row)
    }

    /// Converts a point to a pixel-center coordinate by **orthogonal projection** onto the plane.
    /// The out-of-plane distance is discarded (see [`ImagePlane::project`]); there is no bounds
    /// clipping, so the result may lie outside the image. `None` for non-finite input or result.
    ///
    /// Because a Gram matrix is used, `patient_to_pixel(pixel_to_patient(p)) == p` holds even if
    /// the directions are not exactly unit/perpendicular.
    pub fn patient_to_pixel(&self, p: PatientPoint) -> Option<PixelPoint> {
        self.project(p).map(|pr| pr.pixel)
    }

    /// Orthogonal projection: pixel position and signed distance to the plane (mm, positive in the
    /// direction of `normal()`).
    pub fn project(&self, p: PatientPoint) -> Option<PlaneProjection> {
        if !p.is_finite() {
            return None;
        }
        let d = p - self.origin;
        let (dx, dy) = (d.dot(self.x), d.dot(self.y));
        let u = (dx * self.yy - dy * self.xy) * self.inv_det;
        let v = (dy * self.xx - dx * self.xy) * self.inv_det;
        let pixel = PixelPoint::new(u / self.spacing.column, v / self.spacing.row);
        let signed_distance_mm = d.dot(self.normal);
        (pixel.is_finite() && signed_distance_mm.is_finite()).then_some(PlaneProjection {
            pixel,
            signed_distance_mm,
        })
    }

    /// Signed distance to the plane, mm; positive in the direction of `normal()`. Non-finite point:
    /// `None`.
    pub fn signed_distance_to_plane(&self, p: PatientPoint) -> Option<f64> {
        let s = (p - self.origin).dot(self.normal);
        (p.is_finite() && s.is_finite()).then_some(s)
    }

    /// Absolute distance to the plane, mm. Non-finite point: `None`.
    pub fn distance_to_plane(&self, p: PatientPoint) -> Option<f64> {
        self.signed_distance_to_plane(p).map(f64::abs)
    }

    /// Image center pixel coordinate: `((columns-1)/2, (rows-1)/2)`.
    pub fn center_pixel(&self) -> PixelPoint {
        PixelPoint::new(
            f64::from(self.columns - 1) * 0.5,
            f64::from(self.rows - 1) * 0.5,
        )
    }

    /// Patient coordinate of the image center.
    pub fn center(&self) -> PatientPoint {
        self.pixel_to_patient(self.center_pixel())
    }

    /// CENTERS of the four corner pixels: (0,0), (c-1,0), (c-1,r-1), (0,r-1).
    pub fn corners(&self) -> [PatientPoint; 4] {
        let (c, r) = (f64::from(self.columns - 1), f64::from(self.rows - 1));
        self.corner_set(0.0, 0.0, c, r)
    }

    /// OUTER boundary corners of the image (pixel edges): -0.5 .. size-0.5.
    pub fn outer_corners(&self) -> [PatientPoint; 4] {
        let (c, r) = (f64::from(self.columns) - 0.5, f64::from(self.rows) - 0.5);
        self.corner_set(-0.5, -0.5, c, r)
    }

    fn corner_set(&self, c0: f64, r0: f64, c1: f64, r1: f64) -> [PatientPoint; 4] {
        [
            self.pixel_to_patient(PixelPoint::new(c0, r0)),
            self.pixel_to_patient(PixelPoint::new(c1, r0)),
            self.pixel_to_patient(PixelPoint::new(c1, r1)),
            self.pixel_to_patient(PixelPoint::new(c0, r1)),
        ]
    }

    /// Whether the point is within the pixel CENTER range: `0 ..= size-1` (ends included).
    pub fn contains_pixel_center(&self, p: PixelPoint) -> bool {
        (0.0..=f64::from(self.columns - 1)).contains(&p.col)
            && (0.0..=f64::from(self.rows - 1)).contains(&p.row)
    }

    /// Whether the point is within the image's OUTER boundary: `-0.5 ..= size-0.5` (ends included).
    pub fn contains_image_area(&self, p: PixelPoint) -> bool {
        (-0.5..=f64::from(self.columns) - 0.5).contains(&p.col)
            && (-0.5..=f64::from(self.rows) - 0.5).contains(&p.row)
    }

    /// Exact unit and perpendicular (x, y, normal) triple; the same re-orthogonalization as C++
    /// `Mpr::analyze`: x = unit(x), y = unit(y - x*dot(x,y)), n = cross(x, y).
    pub(crate) fn orthonormal_frame(&self) -> Option<(Vec3, Vec3, Vec3)> {
        let x = self.x.try_normalize()?;
        let y = (self.y - x * x.dot(self.y)).try_normalize()?;
        Some((x, y, x.cross(y)))
    }

    pub(crate) fn dims_f64(&self) -> (f64, f64) {
        (f64::from(self.columns), f64::from(self.rows))
    }
}

/// Result of [`ImagePlane::project`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneProjection {
    /// In-plane pixel-center coordinate (may be outside the bounds).
    pub pixel: PixelPoint,
    /// Signed distance to the plane, mm.
    pub signed_distance_mm: f64,
}

/// Whether two planes are parallel (angle between normals less than about 1 degree; opposite
/// direction also counts as parallel).
pub fn planes_parallel(a: &ImagePlane, b: &ImagePlane) -> bool {
    a.normal.dot(b.normal).abs() > PARALLEL_COSINE_THRESHOLD
}
