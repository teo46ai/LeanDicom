//! Basic vector and coordinate types. Does not use the heap.
//!
//! Three separate coordinate spaces are shown with separate types, so they cannot be mixed up:
//! - [`PatientPoint`]: patient space, mm, DICOM LPS (+X left, +Y posterior, +Z superior).
//! - [`PixelPoint`]: pixel-center index in a single image (0,0 = center of the first pixel).
//! - [`VoxelCoord`]: fractional (i, j, k) index in a volume, voxel-center.

use core::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// The lower bound below which a vector counts as "zero length" (same as C++ `unit()`).
pub const MIN_NORMALIZE_LENGTH: f64 = 1e-12;

/// 3D vector (mm or dimensionless direction; the meaning depends on where it is used).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
    pub const X: Self = Self::new(1.0, 0.0, 0.0);
    pub const Y: Self = Self::new(0.0, 1.0, 0.0);
    pub const Z: Self = Self::new(0.0, 0.0, 1.0);

    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn length_squared(self) -> f64 {
        self.dot(self)
    }

    pub fn length(self) -> f64 {
        self.length_squared().sqrt()
    }

    pub fn distance(self, o: Self) -> f64 {
        (self - o).length()
    }

    /// Whether all three components are finite.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Unit vector. `None` for a non-finite vector, a zero vector (`< MIN_NORMALIZE_LENGTH`), or a
    /// vector whose length overflows/underflows.
    pub fn try_normalize(self) -> Option<Self> {
        let len = self.length();
        (self.is_finite() && len.is_finite() && len > MIN_NORMALIZE_LENGTH).then(|| self / len)
    }
}

impl Add for Vec3 {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f64> for Vec3 {
    type Output = Self;
    fn mul(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
}
impl Mul<Vec3> for f64 {
    type Output = Vec3;
    fn mul(self, v: Vec3) -> Vec3 {
        v * self
    }
}
impl Div<f64> for Vec3 {
    type Output = Self;
    fn div(self, s: f64) -> Self {
        Self::new(self.x / s, self.y / s, self.z / s)
    }
}
impl Neg for Vec3 {
    type Output = Self;
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}
impl AddAssign for Vec3 {
    fn add_assign(&mut self, o: Self) {
        *self = *self + o;
    }
}
impl SubAssign for Vec3 {
    fn sub_assign(&mut self, o: Self) {
        *self = *self - o;
    }
}

/// Point in patient space, mm, DICOM LPS.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PatientPoint(pub Vec3);

impl PatientPoint {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self(Vec3::new(x, y, z))
    }
    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }
    /// Euclidean distance between two patient points, mm.
    pub fn distance(self, o: Self) -> f64 {
        self.0.distance(o.0)
    }
}

impl Sub for PatientPoint {
    type Output = Vec3;
    fn sub(self, o: Self) -> Vec3 {
        self.0 - o.0
    }
}
impl Add<Vec3> for PatientPoint {
    type Output = Self;
    fn add(self, v: Vec3) -> Self {
        Self(self.0 + v)
    }
}
impl Sub<Vec3> for PatientPoint {
    type Output = Self;
    fn sub(self, v: Vec3) -> Self {
        Self(self.0 - v)
    }
}

/// Pixel-center coordinate in a single image: `col` increasing column (DICOM x direction), `row`
/// increasing row (DICOM y direction). (0, 0) is the center of the first pixel; the outer image
/// boundary lies in `-0.5 ..= size - 0.5`. (C++ `Spatial::Point{x=col,y=row}`.)
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PixelPoint {
    pub col: f64,
    pub row: f64,
}

impl PixelPoint {
    pub const fn new(col: f64, row: f64) -> Self {
        Self { col, row }
    }
    pub fn is_finite(self) -> bool {
        self.col.is_finite() && self.row.is_finite()
    }
}

/// Fractional voxel index in a volume: `i` column, `j` row, `k` slice (in sorted order).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VoxelCoord {
    pub i: f64,
    pub j: f64,
    pub k: f64,
}

impl VoxelCoord {
    pub const fn new(i: f64, j: f64, k: f64) -> Self {
        Self { i, j, k }
    }
    pub fn is_finite(self) -> bool {
        self.i.is_finite() && self.j.is_finite() && self.k.is_finite()
    }
}

/// Pixel spacing, mm. DICOM PixelSpacing order: `[0]` = row spacing (step to the next row, y
/// direction), `[1]` = column spacing (x direction).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelSpacing {
    /// Distance between rows (one pixel in the y direction), mm.
    pub row: f64,
    /// Distance between columns (one pixel in the x direction), mm.
    pub column: f64,
}

impl PixelSpacing {
    pub const fn new(row: f64, column: f64) -> Self {
        Self { row, column }
    }

    /// From DICOM `PixelSpacing (0028,0030)`: `[row, column]`.
    pub const fn from_dicom(values: [f64; 2]) -> Self {
        Self::new(values[0], values[1])
    }

    /// Whether both are finite and > 0.
    pub fn is_valid(self) -> bool {
        self.row.is_finite() && self.column.is_finite() && self.row > 0.0 && self.column > 0.0
    }
}
