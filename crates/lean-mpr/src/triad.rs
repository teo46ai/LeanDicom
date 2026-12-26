//! Base of the three perpendicular planes and rotation (C++ `Mpr::Triad`, `mpr_math.h:21-62`).

use lean_geometry::Vec3;

pub fn unit(a: Vec3) -> Vec3 {
    let n = a.length();
    if n > 1e-12 && n.is_finite() {
        a * (1.0 / n)
    } else {
        Vec3::new(0.0, 0.0, 0.0)
    }
}

/// Rodrigues rotation. If the axis is zero or not finite, the vector is unchanged.
pub fn rotate(value: Vec3, axis: Vec3, radians: f64) -> Vec3 {
    if !axis.is_finite() || axis.length() < 1e-12 {
        return value;
    }
    let axis = unit(axis);
    let (s, c) = radians.sin_cos();
    value * c + axis.cross(value) * s + axis * (axis.dot(value) * (1.0 - c))
}

/// Screen-right (`u`) and screen-down (`v`) directions of the plane. Normal `u × v`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Basis {
    pub u: Vec3,
    pub v: Vec3,
}

impl Basis {
    pub fn normal(&self) -> Vec3 {
        self.u.cross(self.v)
    }
    pub fn rotated(&self, axis: Vec3, radians: f64) -> Self {
        let a = unit(rotate(self.u, axis, radians));
        let b = rotate(self.v, axis, radians);
        Self {
            u: a,
            v: unit(b - a * a.dot(b)),
        }
    }
}

/// Viewport IDs: 0 axial (green), 1 sagittal (red), 2 coronal (blue).
pub const VIEW_COUNT: usize = 3;
pub const VIEW_AXES: [usize; 3] = [2, 0, 1];

/// Patient LPS. Screen right/down is given explicitly.
pub fn anatomical(axis: usize) -> Basis {
    match axis {
        0 => Basis {
            u: Vec3::new(0.0, 1.0, 0.0),
            v: Vec3::new(0.0, 0.0, -1.0),
        },
        1 => Basis {
            u: Vec3::new(1.0, 0.0, 0.0),
            v: Vec3::new(0.0, 0.0, -1.0),
        },
        _ => Basis {
            u: Vec3::new(1.0, 0.0, 0.0),
            v: Vec3::new(0.0, 1.0, 0.0),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Triad {
    pub planes: [Basis; 3],
}

impl Default for Triad {
    fn default() -> Self {
        Self::new()
    }
}

impl Triad {
    pub fn new() -> Self {
        Self {
            planes: [anatomical(2), anatomical(0), anatomical(1)],
        }
    }

    /// Rotation in one viewport: that viewport stays fixed, the other two rotate as a perpendicular
    /// pair. Rebuilt from the shared normals; long rotation sequences do not produce cumulative
    /// drift in mutual orthogonality.
    pub fn rotate_in_view(&mut self, view: usize, radians: f64) {
        if view >= VIEW_COUNT || !radians.is_finite() {
            return;
        }
        let axis = unit(self.planes[view].normal());
        let (a, b) = ((view + 1) % 3, (view + 2) % 3);
        let ra = self.planes[a].rotated(axis, radians);
        let rb = self.planes[b].rotated(axis, radians);
        let na = unit(ra.normal() - axis * axis.dot(ra.normal()));
        let mut nb = unit(axis.cross(na));
        if nb.dot(rb.normal()) < 0.0 {
            nb = nb * -1.0;
        }
        let align = |p: Basis, n: Vec3| {
            let u = unit(p.u - n * n.dot(p.u));
            Basis { u, v: n.cross(u) }
        };
        self.planes[a] = align(ra, na);
        self.planes[b] = align(rb, nb);
    }

    /// Largest deviation (not radians, dimensionless): unit length, pairwise orthogonality, mutual
    /// perpendicularity of the normals.
    pub fn orthogonality_error(&self) -> f64 {
        let mut worst = 0.0f64;
        for p in &self.planes {
            worst = worst
                .max((p.u.length() - 1.0).abs())
                .max((p.v.length() - 1.0).abs())
                .max(p.u.dot(p.v).abs());
        }
        for i in 0..3 {
            for j in i + 1..3 {
                worst = worst.max(self.planes[i].normal().dot(self.planes[j].normal()).abs());
            }
        }
        worst
    }
}
