//! Synthetic volumes with independent references. Expectations are computed not from the production
//! code but from the directions here and the analytic functions of the voxel index.
#![allow(dead_code)]

use std::sync::Arc;

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Builder, Mapping, Volume};

pub fn manager() -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::mib(1024)))
}

pub fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

#[derive(Clone)]
pub struct Spec {
    pub n: (u32, u32, u32),
    /// (column spacing sx, row spacing sy, slice step sz) mm.
    pub sp: (f64, f64, f64),
    pub x: Vec3,
    pub y: Vec3,
    pub origin: Vec3,
    /// Extra in-plane shift per slice (gantry tilt / shifted stack), mm.
    pub shear: Vec3,
    /// File order is the reverse of slice order.
    pub reversed: bool,
    pub slope: f64,
    pub intercept: f64,
    pub signed: bool,
    pub padding: Option<(i32, i32)>,
    /// Raw value (i, j, k) → stored code.
    pub raw: fn(u32, u32, u32) -> i32,
}

impl Spec {
    pub fn axial(n: (u32, u32, u32), sp: (f64, f64, f64)) -> Self {
        Self {
            n,
            sp,
            x: v(1.0, 0.0, 0.0),
            y: v(0.0, 1.0, 0.0),
            origin: v(-30.0, -20.0, 10.0),
            shear: v(0.0, 0.0, 0.0),
            reversed: false,
            slope: 1.0,
            intercept: 0.0,
            signed: true,
            padding: None,
            raw: ramp,
        }
    }
    pub fn normal(&self) -> Vec3 {
        self.x.cross(self.y)
    }
    /// Step from one slice to the next (mm).
    pub fn step(&self) -> Vec3 {
        self.normal() * self.sp.2 + self.shear
    }
    /// Patient position of voxel (i, j, k) — independent forward formula.
    pub fn world(&self, i: f64, j: f64, k: f64) -> Vec3 {
        self.origin + self.x * (i * self.sp.0) + self.y * (j * self.sp.1) + self.step() * k
    }
    /// Patient → voxel (independent inverse formula).
    pub fn index(&self, p: Vec3) -> (f64, f64, f64) {
        let d = p - self.origin;
        let n = self.normal();
        let k = d.dot(n) / self.step().dot(n);
        let local = d - self.step() * k;
        (
            local.dot(self.x) / self.sp.0,
            local.dot(self.y) / self.sp.1,
            k,
        )
    }
    pub fn center(&self) -> Vec3 {
        self.world(
            (f64::from(self.n.0) - 1.0) / 2.0,
            (f64::from(self.n.1) - 1.0) / 2.0,
            (f64::from(self.n.2) - 1.0) / 2.0,
        )
    }
    /// Expected calibrated value at the voxel center.
    pub fn value_at(&self, i: u32, j: u32, k: u32) -> f64 {
        f64::from((self.raw)(i, j, k)) * self.slope + self.intercept
    }
    pub fn build(&self, m: &Arc<ResourceManager>) -> Arc<Volume> {
        let plane = |k: u32| {
            ImagePlane::new(
                PatientPoint(self.origin + self.step() * f64::from(k)),
                self.x,
                self.y,
                PixelSpacing::new(self.sp.1, self.sp.0),
                self.n.1,
                self.n.0,
            )
            .expect("plane")
        };
        let order: Vec<u32> = if self.reversed {
            (0..self.n.2).rev().collect()
        } else {
            (0..self.n.2).collect()
        };
        let planes: Vec<_> = order.iter().map(|&k| plane(k)).collect();
        let mut b = Builder::new(m, &planes, &|| false).expect("kurucu");
        while let Some(slot) = b.next_index() {
            let k = order[slot];
            let data: Vec<i16> = (0..self.n.1)
                .flat_map(|j| (0..self.n.0).map(move |i| (i, j)))
                .map(|(i, j)| (self.raw)(i, j, k) as i16)
                .collect();
            let map = Mapping {
                signed: self.signed,
                slope: self.slope,
                intercept: self.intercept,
                padding: self.padding,
            };
            b.push(slot, &data, map, &|| false).expect("kesit");
        }
        Arc::new(b.finish().expect("hacim"))
    }
}

/// Linear ramp with different slopes on the three axes (in voxel index): trilinear sampling
/// reproduces it exactly.
pub fn ramp(i: u32, j: u32, k: u32) -> i32 {
    (i as i32) + 3 * (j as i32) + 7 * (k as i32) - 200
}

pub fn ramp_expected(spec: &Spec, p: Vec3) -> f64 {
    let (i, j, k) = spec.index(p);
    (i + 3.0 * j + 7.0 * k - 200.0) * spec.slope + spec.intercept
}
