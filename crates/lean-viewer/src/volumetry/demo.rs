//! A synthetic abdomen for the demonstration and the checks: every structure is a formula, so its
//! true shape and volume are known. No patient data.

use std::sync::OnceLock;

use lean_geometry::Vec3;

use crate::demo::DemoDir;
use crate::demo::support::Synth;
use crate::fixture::SeriesSpec;
use crate::slab::check::mr;

/// Size of a series: columns and rows, slices, and the voxel in millimeters.
#[derive(Clone, Copy)]
pub struct Size {
    pub side: usize,
    pub slices: usize,
    pub mm: f64,
    pub gap: f64,
}

pub const DEMO: Size = Size {
    side: 256,
    slices: 96,
    mm: 1.4,
    gap: 2.0,
};

impl Size {
    /// The same body with the voxels of a bench size.
    pub fn of(side: usize, slices: usize) -> Self {
        Self {
            side,
            slices,
            mm: 358.4 / side as f64,
            gap: 190.0 / slices as f64,
        }
    }
    fn place(&self, c: usize, r: usize, k: usize) -> Vec3 {
        let mid = |n: usize| (n as f64 - 1.0) / 2.0;
        Vec3::new(
            (c as f64 - mid(self.side)) * self.mm,
            (r as f64 - mid(self.side)) * self.mm,
            (k as f64 - mid(self.slices)) * self.gap,
        )
    }
}

/// What the check looks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Body {
    Liver,
    /// Irregular, darker than the liver around it; larger at the second date.
    Mass,
    /// Touches the kidney.
    Spleen,
    Kidney,
    /// Bright rim, dark core, in the spleen.
    Lesion,
    /// Water in the kidney.
    Cyst,
    /// Very noisy surroundings.
    Noisy,
    Vessel,
    Branch,
    Nodule,
}

/// Distance to an ellipsoid, exact enough near its surface.
fn ellipsoid(p: Vec3, c: [f64; 3], r: [f64; 3]) -> f64 {
    let q = [
        (p.x - c[0]) / r[0],
        (p.y - c[1]) / r[1],
        (p.z - c[2]) / r[2],
    ];
    let k = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
    let g = q
        .iter()
        .zip(r)
        .map(|(q, r)| (q / r) * (q / r))
        .sum::<f64>()
        .sqrt();
    if g < 1e-9 {
        -r[0].min(r[1]).min(r[2])
    } else {
        k * (k - 1.0) / g
    }
}

fn along(p: Vec3, a: [f64; 3], b: [f64; 3], r: f64) -> f64 {
    let (a, b) = (Vec3::new(a[0], a[1], a[2]), Vec3::new(b[0], b[1], b[2]));
    let d = b - a;
    let t = ((p - a).dot(d) / d.dot(d)).clamp(0.0, 1.0);
    p.distance(a + d * t) - r
}

/// Signed distance to a structure, negative inside.
pub fn distance(body: Body, p: Vec3, date: usize) -> f64 {
    let e = |c, r| ellipsoid(p, c, r);
    match body {
        Body::Liver => e([-62.0, -12.0, 8.0], [62.0, 58.0, 62.0])
            .min(e([-8.0, -38.0, 24.0], [52.0, 24.0, 30.0])),
        Body::Mass => {
            let k = if date == 0 { 1.0 } else { 1.28 };
            let q = (p - Vec3::new(-68.0, -6.0, 14.0)) * (1.0 / k);
            let bumps = 1.6 * (q.x * 0.42).sin() * (q.y * 0.5 + 1.0).cos()
                + 1.3 * (q.z * 0.55 + q.x * 0.2).sin();
            let base = ellipsoid(q, [0.0; 3], [17.0, 14.0, 13.0]).min(ellipsoid(
                q,
                [11.0, -9.0, 4.0],
                [9.0, 8.0, 9.0],
            ));
            (base + bumps) * k * 0.9
        }
        Body::Spleen => e([88.0, 14.0, 26.0], [27.0, 38.0, 36.0]),
        Body::Kidney => {
            // Bean: an ellipsoid with a hollow at the hilus; its outside touches the spleen.
            let outer = e([62.0, 44.0, -22.0], [22.0, 24.0, 40.0]);
            outer.max(-e([40.0, 38.0, -22.0], [11.0, 9.0, 12.0]))
        }
        Body::Lesion => {
            let r = if date == 0 { 11.0 } else { 9.0 };
            e([92.0, 10.0, 34.0], [r, r * 1.1, r])
        }
        Body::Cyst => e([64.0, 50.0, -40.0], [9.0, 9.0, 9.0]),
        Body::Noisy => e([-20.0, 28.0, -44.0], [18.0, 15.0, 17.0]),
        Body::Vessel => along(p, [6.0, 34.0, -120.0], [6.0, 34.0, 120.0], 9.5),
        Body::Branch => along(p, [6.0, 30.0, -8.0], [-34.0, 4.0, 2.0], 2.6).min(along(
            p,
            [-34.0, 4.0, 2.0],
            [-52.0, -24.0, 26.0],
            1.8,
        )),
        Body::Nodule => {
            let r = if date == 0 { 5.0 } else { 6.5 };
            e([-54.0, 24.0, 82.0], [r, r, r])
        }
    }
}

/// Volume of a structure in mm³ from a fine raster, without the parts that lie in it.
pub fn volume(body: Body, date: usize) -> f64 {
    let step = 0.5;
    let n = |half: f64| (half / step) as i64;
    let mut count = 0.0;
    for z in -n(130.0)..n(130.0) {
        for y in -n(100.0)..n(100.0) {
            for x in -n(130.0)..n(130.0) {
                // The middle of each cell of the raster.
                let p = Vec3::new(x as f64 + 0.5, y as f64 + 0.5, z as f64 + 0.5) * step;
                // A cell on the border counts in part.
                count += (0.5 - distance(body, p, date) / step).clamp(0.0, 1.0);
            }
        }
    }
    count * step.powi(3)
}

fn hash(c: usize, r: usize, k: usize, salt: u32) -> f32 {
    let mut h = (c as u32)
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add((r as u32).wrapping_mul(0x85EB_CA77))
        .wrapping_add((k as u32).wrapping_mul(0xC2B2_AE3D))
        .wrapping_add(salt.wrapping_mul(0x27D4_EB2F));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    h as f32 / u32::MAX as f32
}

/// Close to normally distributed, mean 0 and deviation 1.
fn noise(c: usize, r: usize, k: usize, salt: u32) -> f32 {
    let one = |i| hash(c, r, k, salt * 4 + i);
    (one(0) + one(1) + one(2) + one(3) - 2.0) * 1.732
}

/// Hounsfield value at a place, without noise. Borders are as wide as a scanner makes them.
pub fn value(p: Vec3, date: usize) -> f64 {
    let mut v = -1000.0;
    let mut lay = |d: f64, inside: f64| {
        let t = (0.5 - d / 1.4).clamp(0.0, 1.0);
        v += (inside - v) * t;
    };
    let d = |b| distance(b, p, date);
    let wall = ((p.x / 150.0).hypot(p.y / 104.0) - 1.0) * 104.0;
    lay(wall, 30.0);
    lay(wall + 3.0, -105.0);
    lay(wall + 14.0, 56.0);
    lay(wall + 24.0, -98.0);
    // Lung above the diaphragm, with ribs of the wall left out.
    let lung = ellipsoid(p, [0.0, 8.0, 112.0], [112.0, 74.0, 50.0]);
    lay(
        lung.max(-(ellipsoid(p, [0.0, 20.0, 110.0], [26.0, 60.0, 60.0]))),
        -860.0,
    );
    lay(d(Body::Liver).max(-lung - 3.0), 108.0);
    lay(d(Body::Mass), 62.0);
    lay(d(Body::Spleen), 122.0);
    lay(d(Body::Lesion), 168.0);
    lay(d(Body::Lesion) + 4.0, 34.0);
    lay(d(Body::Kidney), 178.0);
    lay(d(Body::Cyst), 6.0);
    lay(
        ellipsoid(p, [-60.0, 48.0, -34.0], [21.0, 22.0, 38.0]),
        176.0,
    );
    lay(d(Body::Noisy), 74.0);
    lay(d(Body::Vessel), 262.0);
    lay(d(Body::Branch), 236.0);
    lay(d(Body::Nodule), 35.0);
    // Spine: a dense shell around spongy bone.
    let spine = (p.x / 20.0).hypot((p.y - 66.0) / 16.0) * 16.0 - 16.0;
    lay(spine, 620.0);
    lay(spine + 3.0, 210.0);
    lay(
        along(p, [0.0, 82.0, -120.0], [0.0, 82.0, 120.0], 4.0),
        480.0,
    );
    v
}

fn render(size: Size, date: usize) -> Vec<i16> {
    let (side, slices) = (size.side, size.slices);
    let mut out = vec![0i16; side * side * slices];
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let each = slices.div_ceil(threads);
    std::thread::scope(|s| {
        for (t, part) in out.chunks_mut(side * side * each).enumerate() {
            s.spawn(move || {
                for (i, v) in part.iter_mut().enumerate() {
                    let (c, r) = (i % side, i / side % side);
                    let k = t * each + i / (side * side);
                    let p = size.place(c, r, k);
                    let rough = distance(Body::Noisy, p, date) < 12.0;
                    let deviation = if rough { 34.0 } else { 11.0 };
                    let n = f64::from(noise(c, r, k, date as u32 + 1)) * deviation;
                    *v = (value(p, date) + n).round().clamp(-1024.0, 3071.0) as i16;
                }
            });
        }
    });
    out
}

static VOXELS: [OnceLock<Vec<i16>>; 3] = [const { OnceLock::new() }; 3];
const NAMES: [&str; 3] = [
    "Synthetic abdomen, first",
    "Synthetic abdomen, later",
    "Large",
];

fn pixels<const N: usize>(s: &mut Synth, side: usize, k: usize) {
    let all = VOXELS[N].get().expect("rendered before the files");
    let slice = &all[k * side * side..][..side * side];
    let bytes = slice
        .iter()
        .flat_map(|v| ((i32::from(*v) + 1024) as u16).to_le_bytes());
    s.cs(0x0028, 0x1054, "HU")
        .lo(0x0008, 0x103E, NAMES[N])
        .pixel_ow(bytes.collect());
}

fn write(dir: &mut DemoDir, size: Size, n: usize, spec: SeriesSpec) -> std::io::Result<()> {
    VOXELS[n].get_or_init(|| render(size, usize::from(n == 1)));
    let p = size.place(0, 0, 0);
    SeriesSpec {
        shape: Some([pixels::<0>, pixels::<1>, pixels::<2>][n]),
        spacing: (size.mm, size.mm),
        place: Some(([p.x, p.y, p.z], [0.0, 0.0, size.gap])),
        ..spec
    }
    .write(dir, "", 1)
    .map(|_| ())
}

/// MR values with a window that fits them.
fn slope(s: &mut Synth, side: usize, k: usize) {
    mr(s, side, k);
    s.remove(0x0008, 0x103E)
        .lo(0x0008, 0x103E, "Synthetic MR")
        .remove(0x0028, 0x1050)
        .remove(0x0028, 0x1051)
        .ds(0x0028, 0x1050, "440")
        .ds(0x0028, 0x1051, "900");
}

/// Two examinations of the same synthetic body, and a small MR series.
pub fn studies() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-volumetry")?;
    let who = ["SENT-V1", "LOCAL", "19700101"];
    for (n, date) in ["20250310", "20250915"].into_iter().enumerate() {
        let spec = SeriesSpec {
            patient: Some(who),
            name: Some("SYNTHETIC^ABDOMEN"),
            date: Some(date),
            ..SeriesSpec::axial(n as u32 + 1, 1, DEMO.slices, DEMO.side)
        };
        write(&mut dir, DEMO, n, spec)?;
    }
    SeriesSpec {
        patient: Some(who),
        name: Some("SYNTHETIC^ABDOMEN"),
        date: Some("20250310"),
        shape: Some(slope),
        ..SeriesSpec::axial(1, 2, 24, 64)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

pub fn large(side: usize, slices: usize) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-volumetry")?;
    let spec = SeriesSpec::axial(1, 1, slices, side);
    write(&mut dir, Size::of(side, slices), 2, spec)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_structures_have_the_volumes_of_their_formulas() {
        let ball = |r: f64| 4.0 / 3.0 * std::f64::consts::PI * r.powi(3);
        for (body, date, want) in [
            (Body::Cyst, 0, ball(9.0)),
            (Body::Nodule, 0, ball(5.0)),
            (Body::Nodule, 1, ball(6.5)),
        ] {
            let got = volume(body, date);
            assert!(
                (got / want - 1.0).abs() < 0.01,
                "{body:?}: {got} for {want}"
            );
        }
        // The mass grows by the cube of its factor, the lesion in the spleen gets smaller.
        let grown = volume(Body::Mass, 1) / volume(Body::Mass, 0);
        assert!((grown / 1.28f64.powi(3) - 1.0).abs() < 0.02, "{grown}");
        assert!(volume(Body::Lesion, 1) < volume(Body::Lesion, 0) * 0.6);
    }
}
