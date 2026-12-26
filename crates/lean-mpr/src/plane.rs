//! Sampling planes and volume geometry helpers (C++ `mpr_math.h:67-91, 147-180`).
//!
//! Pixel coordinate: the center is an integer; the image covers the range `[-0.5, W-0.5]`. `at(x,
//! y)` goes from pixel coordinate to patient coordinate, `project` goes the reverse way. All of
//! them are `Vec3` patient (LPS) millimeters.

use lean_geometry::{
    ImagePlane, IrregularGeometry, PatientPoint, PixelSpacing, Vec3, VolumeGeometry, VoxelCoord,
};

use crate::triad::{Basis, unit};

/// Operations MPR uses on the volume geometry.
#[derive(Clone, Copy)]
pub struct Geo<'a>(pub &'a VolumeGeometry);

impl Geo<'_> {
    pub fn nx(&self) -> u32 {
        self.0.nx()
    }
    pub fn ny(&self) -> u32 {
        self.0.ny()
    }
    pub fn nz(&self) -> usize {
        self.0.nz()
    }
    /// Voxel index (i, j, k) → patient.
    pub fn world(&self, i: f64, j: f64, k: f64) -> Vec3 {
        self.0.voxel_to_patient(VoxelCoord::new(i, j, k)).0
    }
    /// Patient → voxel index (not clamped).
    pub fn index(&self, p: Vec3) -> Option<VoxelCoord> {
        self.0.patient_to_voxel(PatientPoint(p))
    }
    pub fn center(&self) -> Vec3 {
        self.world(
            (f64::from(self.nx()) - 1.0) * 0.5,
            (f64::from(self.ny()) - 1.0) * 0.5,
            (self.nz() as f64 - 1.0) * 0.5,
        )
    }
    /// Clamps the point to the volume box (voxel centers).
    pub fn clamp(&self, p: Vec3) -> Vec3 {
        match self.index(p) {
            Some(v) => self.world(
                v.i.clamp(0.0, f64::from(self.nx()) - 1.0),
                v.j.clamp(0.0, f64::from(self.ny()) - 1.0),
                v.k.clamp(0.0, self.nz() as f64 - 1.0),
            ),
            None => self.center(),
        }
    }
    /// Is the point inside the volume box (voxel centers)? (1e-3 voxel tolerance; C++
    /// `pointSelected`).
    pub fn contains(&self, p: Vec3) -> bool {
        self.index(p).is_some_and(|v| {
            let e = 1e-3;
            v.i >= -e
                && v.j >= -e
                && v.k >= -e
                && v.i <= f64::from(self.nx()) - 1.0 + e
                && v.j <= f64::from(self.ny()) - 1.0 + e
                && v.k <= self.nz() as f64 - 1.0 + e
        })
    }
    /// Length in mm of one voxel step along the `axis` direction (C++ `stepAlong`).
    pub fn step_along(&self, axis: Vec3) -> f64 {
        let o = self.0.origin().0;
        let delta = match (self.index(o), self.index(o + unit(axis))) {
            (Some(a), Some(b)) => (b.i - a.i, b.j - a.j, b.k - a.k),
            _ => return 1.0,
        };
        1.0 / delta
            .0
            .abs()
            .max(delta.1.abs())
            .max(delta.2.abs())
            .max(1e-9)
    }
    pub fn corners(&self) -> [Vec3; 8] {
        let (mx, my, mz) = (
            f64::from(self.nx()) - 1.0,
            f64::from(self.ny()) - 1.0,
            self.nz() as f64 - 1.0,
        );
        let mut out = [Vec3::new(0.0, 0.0, 0.0); 8];
        let mut n = 0;
        for z in [0.0, mz] {
            for y in [0.0, my] {
                for x in [0.0, mx] {
                    out[n] = self.world(x, y, z);
                    n += 1;
                }
            }
        }
        out
    }
    /// Volume x/y directions (unit vectors).
    pub fn x(&self) -> Vec3 {
        self.0.x_direction()
    }
    pub fn y(&self) -> Vec3 {
        self.0.y_direction()
    }
    pub fn normal_spacing(&self) -> f64 {
        self.0.normal_spacing()
    }
}

/// Operations MPR uses on the volume box. The regular [`Geo`] delegates to its own (unchanged)
/// methods; the experimental [`IrregularGeo`] maps the slice axis through the array of physical
/// positions. In both implementations `k` is a fractional source slice index: an integer `k` is
/// always a real source slice.
pub trait Grid {
    fn nx(&self) -> u32;
    fn ny(&self) -> u32;
    fn nz(&self) -> usize;
    fn world(&self, i: f64, j: f64, k: f64) -> Vec3;
    fn index(&self, p: Vec3) -> Option<VoxelCoord>;
    fn center(&self) -> Vec3;
    fn clamp(&self, p: Vec3) -> Vec3;
    fn contains(&self, p: Vec3) -> bool;
    fn step_along(&self, axis: Vec3) -> f64;
    fn corners(&self) -> [Vec3; 8];
    fn x(&self) -> Vec3;
    fn y(&self) -> Vec3;
    fn normal_spacing(&self) -> f64;
    fn column_spacing(&self) -> f64;
    fn row_spacing(&self) -> f64;
    /// The (minimum, maximum) distance in mm the cursor can travel within the volume along unit
    /// `n`.
    fn travel(&self, cursor: Vec3, n: Vec3) -> Option<(f64, f64)>;
    /// Slice rail position (0..1) aligned with the source plane, for fractional slice `k`.
    fn rail_fraction(&self, k: f64) -> f64;
}

/// Intersection of linear ranges with the constraints `(value, change per unit step, maximum)`.
fn interval(axes: [(f64, f64, f64); 3]) -> Option<(f64, f64)> {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for (value, delta, max) in axes {
        if delta.abs() < 1e-12 {
            if !(value >= -1e-8 && value <= max + 1e-8) {
                return None;
            }
            continue;
        }
        let (mut a, mut b) = ((0.0 - value) / delta, (max - value) / delta);
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        lo = lo.max(a);
        hi = hi.min(b);
        if lo > hi {
            return None;
        }
    }
    (lo.is_finite() && hi.is_finite() && hi - lo > 1e-9).then_some((lo, hi))
}

impl Grid for Geo<'_> {
    fn nx(&self) -> u32 {
        Geo::nx(self)
    }
    fn ny(&self) -> u32 {
        Geo::ny(self)
    }
    fn nz(&self) -> usize {
        Geo::nz(self)
    }
    fn world(&self, i: f64, j: f64, k: f64) -> Vec3 {
        Geo::world(self, i, j, k)
    }
    fn index(&self, p: Vec3) -> Option<VoxelCoord> {
        Geo::index(self, p)
    }
    fn center(&self) -> Vec3 {
        Geo::center(self)
    }
    fn clamp(&self, p: Vec3) -> Vec3 {
        Geo::clamp(self, p)
    }
    fn contains(&self, p: Vec3) -> bool {
        Geo::contains(self, p)
    }
    fn step_along(&self, axis: Vec3) -> f64 {
        Geo::step_along(self, axis)
    }
    fn corners(&self) -> [Vec3; 8] {
        Geo::corners(self)
    }
    fn x(&self) -> Vec3 {
        Geo::x(self)
    }
    fn y(&self) -> Vec3 {
        Geo::y(self)
    }
    fn normal_spacing(&self) -> f64 {
        Geo::normal_spacing(self)
    }
    fn column_spacing(&self) -> f64 {
        self.0.column_spacing()
    }
    fn row_spacing(&self) -> f64 {
        self.0.row_spacing()
    }
    fn travel(&self, cursor: Vec3, n: Vec3) -> Option<(f64, f64)> {
        // Regular-volume behavior: linear in voxel space (exact for a regular volume).
        let p = Geo::index(self, cursor)?;
        let q = Geo::index(self, cursor + n)?;
        interval([
            (p.i, q.i - p.i, f64::from(Geo::nx(self)) - 1.0),
            (p.j, q.j - p.j, f64::from(Geo::ny(self)) - 1.0),
            (p.k, q.k - p.k, Geo::nz(self) as f64 - 1.0),
        ])
    }
    fn rail_fraction(&self, k: f64) -> f64 {
        k / (Geo::nz(self) as f64 - 1.0).max(1.0)
    }
}

/// Experimental: a box with variable slice spacing. In-plane axes are linear; the slice axis is
/// piecewise linear through the array of physical positions (no average step).
#[derive(Clone, Copy)]
pub struct IrregularGeo<'a>(pub &'a IrregularGeometry);

impl IrregularGeo<'_> {
    /// In-plane indices and normal position (mm): in these coordinates the box is a rectangle.
    fn physical(&self, p: Vec3) -> (f64, f64, f64) {
        let d = p - self.0.origin().0;
        (
            d.dot(self.0.x_direction()) / self.0.column_spacing(),
            d.dot(self.0.y_direction()) / self.0.row_spacing(),
            d.dot(self.0.normal()),
        )
    }
}

impl Grid for IrregularGeo<'_> {
    fn nx(&self) -> u32 {
        self.0.nx()
    }
    fn ny(&self) -> u32 {
        self.0.ny()
    }
    fn nz(&self) -> usize {
        self.0.nz()
    }
    fn world(&self, i: f64, j: f64, k: f64) -> Vec3 {
        self.0.voxel_to_patient(VoxelCoord::new(i, j, k)).0
    }
    fn index(&self, p: Vec3) -> Option<VoxelCoord> {
        self.0.patient_to_voxel(PatientPoint(p))
    }
    fn center(&self) -> Vec3 {
        self.world(
            (f64::from(self.nx()) - 1.0) * 0.5,
            (f64::from(self.ny()) - 1.0) * 0.5,
            (self.nz() as f64 - 1.0) * 0.5,
        )
    }
    fn clamp(&self, p: Vec3) -> Vec3 {
        match self.index(p) {
            Some(v) => self.world(
                v.i.clamp(0.0, f64::from(self.nx()) - 1.0),
                v.j.clamp(0.0, f64::from(self.ny()) - 1.0),
                v.k.clamp(0.0, self.nz() as f64 - 1.0),
            ),
            None => self.center(),
        }
    }
    fn contains(&self, p: Vec3) -> bool {
        self.index(p).is_some_and(|v| {
            let e = 1e-3;
            v.i >= -e
                && v.j >= -e
                && v.k >= -e
                && v.i <= f64::from(self.nx()) - 1.0 + e
                && v.j <= f64::from(self.ny()) - 1.0 + e
                && v.k <= self.nz() as f64 - 1.0 + e
        })
    }
    /// The oblique step is physical: it uses the in-plane pixel spacing and the median slice step
    /// (not the `k` index).
    fn step_along(&self, axis: Vec3) -> f64 {
        let a = unit(axis);
        let (di, dj, dz) = (
            a.dot(self.0.x_direction()) / self.0.column_spacing(),
            a.dot(self.0.y_direction()) / self.0.row_spacing(),
            a.dot(self.0.normal()) / self.0.median_step(),
        );
        1.0 / di.abs().max(dj.abs()).max(dz.abs()).max(1e-9)
    }
    fn corners(&self) -> [Vec3; 8] {
        let (mx, my, mz) = (
            f64::from(self.nx()) - 1.0,
            f64::from(self.ny()) - 1.0,
            self.nz() as f64 - 1.0,
        );
        let mut out = [Vec3::new(0.0, 0.0, 0.0); 8];
        let mut n = 0;
        for z in [0.0, mz] {
            for y in [0.0, my] {
                for x in [0.0, mx] {
                    out[n] = self.world(x, y, z);
                    n += 1;
                }
            }
        }
        out
    }
    fn x(&self) -> Vec3 {
        self.0.x_direction()
    }
    fn y(&self) -> Vec3 {
        self.0.y_direction()
    }
    /// Representative slice spacing for the screen output step: the median step (not used for
    /// position calculation).
    fn normal_spacing(&self) -> f64 {
        self.0.median_step()
    }
    fn column_spacing(&self) -> f64 {
        self.0.column_spacing()
    }
    fn row_spacing(&self) -> f64 {
        self.0.row_spacing()
    }
    /// Exact in the physical box (slice axis in mm; no linearization).
    fn travel(&self, cursor: Vec3, n: Vec3) -> Option<(f64, f64)> {
        if !cursor.is_finite() {
            return None;
        }
        let (i, j, z) = self.physical(cursor);
        interval([
            (
                i,
                n.dot(self.0.x_direction()) / self.0.column_spacing(),
                f64::from(self.nx()) - 1.0,
            ),
            (
                j,
                n.dot(self.0.y_direction()) / self.0.row_spacing(),
                f64::from(self.ny()) - 1.0,
            ),
            (z, n.dot(self.0.normal()), self.0.extent_z()),
        ])
    }
    /// Physical fraction (not with the average step).
    fn rail_fraction(&self, k: f64) -> f64 {
        self.0.slice_position(k) / self.0.extent_z()
    }
}

/// The session's volume box: regular, or irregular (experimental).
#[derive(Clone, Copy)]
pub enum Space<'a> {
    Regular(Geo<'a>),
    Irregular(IrregularGeo<'a>),
}

macro_rules! dispatch {
    ($self:ident, $g:ident => $e:expr) => {
        match $self {
            Space::Regular($g) => $e,
            Space::Irregular($g) => $e,
        }
    };
}

impl Space<'_> {
    pub fn is_irregular(&self) -> bool {
        matches!(self, Self::Irregular(_))
    }
}

impl Grid for Space<'_> {
    fn nx(&self) -> u32 {
        dispatch!(self, g => Grid::nx(g))
    }
    fn ny(&self) -> u32 {
        dispatch!(self, g => Grid::ny(g))
    }
    fn nz(&self) -> usize {
        dispatch!(self, g => Grid::nz(g))
    }
    fn world(&self, i: f64, j: f64, k: f64) -> Vec3 {
        dispatch!(self, g => Grid::world(g, i, j, k))
    }
    fn index(&self, p: Vec3) -> Option<VoxelCoord> {
        dispatch!(self, g => Grid::index(g, p))
    }
    fn center(&self) -> Vec3 {
        dispatch!(self, g => Grid::center(g))
    }
    fn clamp(&self, p: Vec3) -> Vec3 {
        dispatch!(self, g => Grid::clamp(g, p))
    }
    fn contains(&self, p: Vec3) -> bool {
        dispatch!(self, g => Grid::contains(g, p))
    }
    fn step_along(&self, axis: Vec3) -> f64 {
        dispatch!(self, g => Grid::step_along(g, axis))
    }
    fn corners(&self) -> [Vec3; 8] {
        dispatch!(self, g => Grid::corners(g))
    }
    fn x(&self) -> Vec3 {
        dispatch!(self, g => Grid::x(g))
    }
    fn y(&self) -> Vec3 {
        dispatch!(self, g => Grid::y(g))
    }
    fn normal_spacing(&self) -> f64 {
        dispatch!(self, g => Grid::normal_spacing(g))
    }
    fn column_spacing(&self) -> f64 {
        dispatch!(self, g => Grid::column_spacing(g))
    }
    fn row_spacing(&self) -> f64 {
        dispatch!(self, g => Grid::row_spacing(g))
    }
    fn travel(&self, cursor: Vec3, n: Vec3) -> Option<(f64, f64)> {
        dispatch!(self, g => Grid::travel(g, cursor, n))
    }
    fn rail_fraction(&self, k: f64) -> f64 {
        dispatch!(self, g => Grid::rail_fraction(g, k))
    }
}

/// Sampling plane: pixel (x, y) → `origin + u·x·dx + v·y·dy`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sampling {
    pub origin: Vec3,
    pub basis: Basis,
    pub dx: f64,
    pub dy: f64,
    pub width: u32,
    pub height: u32,
}

impl Sampling {
    pub fn at(&self, x: f64, y: f64) -> Vec3 {
        self.origin + self.basis.u * (x * self.dx) + self.basis.v * (y * self.dy)
    }
    /// In-plane pixel coordinate of a patient point (perpendicular projection onto the plane).
    pub fn project(&self, p: Vec3) -> (f64, f64) {
        let d = p - self.origin;
        (d.dot(self.basis.u) / self.dx, d.dot(self.basis.v) / self.dy)
    }
    /// Signed distance of the point to the plane (mm, positive along the normal).
    pub fn distance(&self, p: Vec3) -> f64 {
        (p - self.origin).dot(self.basis.normal())
    }
    pub fn width_mm(&self) -> f64 {
        f64::from(self.width) * self.dx
    }
    pub fn height_mm(&self) -> f64 {
        f64::from(self.height) * self.dy
    }
    pub fn to_image_plane(&self) -> Option<ImagePlane> {
        ImagePlane::new(
            PatientPoint(self.origin),
            self.basis.u,
            self.basis.v,
            PixelSpacing::new(self.dy, self.dx),
            self.height,
            self.width,
        )
        .ok()
    }
    pub fn pixels(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

/// Does the plane coincide with the acquisition base (source slice)?
pub fn is_source_aligned<G: Grid>(g: &G, basis: Basis) -> bool {
    (basis.u - g.x()).length() < 1e-8 && (basis.v - g.y()).length() < 1e-8
}

/// Source plane: slice `z` (may be fractional), thinned with a `stride` voxel step.
pub fn source_plane<G: Grid>(g: &G, z: f64, stride: u32) -> Sampling {
    let stride = stride.max(1);
    Sampling {
        origin: g.world(0.0, 0.0, z),
        basis: Basis { u: g.x(), v: g.y() },
        dx: g.column_spacing() * f64::from(stride),
        dy: g.row_spacing() * f64::from(stride),
        width: g.nx().div_ceil(stride),
        height: g.ny().div_ceil(stride),
    }
}

/// The plane that wraps the volume and passes through the cursor; output step `min(sx, sy, sz)` and
/// at most `max_side` edges (source voxels are never thinned; `fittedPlane`).
pub fn fitted_plane<G: Grid>(g: &G, basis: Basis, cursor: Vec3, max_side: u32) -> Sampling {
    let max_side = max_side.clamp(2, 2048);
    let center = g.center();
    let (mut xmin, mut xmax, mut ymin, mut ymax) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in g.corners() {
        let d = p - center;
        let (x, y) = (d.dot(basis.u), d.dot(basis.v));
        xmin = xmin.min(x);
        xmax = xmax.max(x);
        ymin = ymin.min(y);
        ymax = ymax.max(y);
    }
    let desired = g
        .column_spacing()
        .min(g.row_spacing())
        .min(g.normal_spacing().abs());
    let side = f64::from(max_side - 1).max(1.0);
    let step = desired.max((xmax - xmin) / side).max((ymax - ymin) / side);
    let dim = |extent: f64| {
        ((extent / step - 1e-9).ceil() as i64 + 1).clamp(1, i64::from(max_side)) as u32
    };
    let normal = basis.normal();
    let on_plane = center + normal * (cursor - center).dot(normal);
    Sampling {
        origin: on_plane + basis.u * xmin + basis.v * ymin,
        basis,
        dx: step,
        dy: step,
        width: dim(xmax - xmin),
        height: dim(ymax - ymin),
    }
}

/// Intersection line (pixel coordinates) of the plane with normal `normal` through point `origin`
/// with the `target` image.
pub fn intersection(
    origin: Vec3,
    normal: Vec3,
    target: &Sampling,
) -> Option<((f64, f64), (f64, f64))> {
    let a = normal.dot(target.basis.u) * target.dx;
    let b = normal.dot(target.basis.v) * target.dy;
    let c = normal.dot(target.origin - origin);
    if a.hypot(b) < 1e-10 {
        return None;
    }
    let (w, h) = (f64::from(target.width), f64::from(target.height));
    let mut points: Vec<(f64, f64)> = Vec::with_capacity(4);
    let mut add = |x: f64, y: f64| {
        if x < -0.5 - 1e-7 || y < -0.5 - 1e-7 || x > w - 0.5 + 1e-7 || y > h - 0.5 + 1e-7 {
            return;
        }
        if points.iter().any(|p| (x - p.0).hypot(y - p.1) < 1e-7) {
            return;
        }
        points.push((x, y));
    };
    if b.abs() > 1e-12 {
        add(-0.5, (-c + 0.5 * a) / b);
        add(w - 0.5, (-c - a * (w - 0.5)) / b);
    }
    if a.abs() > 1e-12 {
        add((-c + 0.5 * b) / a, -0.5);
        add((-c - b * (h - 0.5)) / a, h - 0.5);
    }
    (points.len() >= 2).then(|| (points[0], points[1]))
}
