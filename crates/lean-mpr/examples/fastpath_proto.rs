//! Prototype (not tied to the product): instead of resampling on an axial plane aligned with the
//! source, a voxel copy. It verifies equivalence at bit level and compares the time with the
//! generic reslice.

use std::sync::Arc;
use std::time::Instant;

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_mpr::plane::{Geo, source_plane};
use lean_mpr::reslice::reslice;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Builder, Mapping, Volume};

fn build(m: &Arc<ResourceManager>, side: u32, map: Mapping) -> Volume {
    let planes: Vec<_> = (0..64)
        .map(|k| {
            ImagePlane::new(
                PatientPoint(Vec3::new(0.0, 0.0, f64::from(k) * 1.5)),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                PixelSpacing::new(0.7, 0.7),
                side,
                side,
            )
            .expect("plane")
        })
        .collect();
    let mut b = Builder::new(m, &planes, &|| false).expect("kurucu");
    while let Some(slot) = b.next_index() {
        let data: Vec<i16> = (0..side * side)
            .map(|n| ((n * 31 + slot as u32 * 977) % 4000) as i16 - 1000)
            .collect();
        b.push(slot, &data, map, &|| false).expect("kesit");
    }
    b.finish().expect("hacim")
}

/// Only for a plane that falls exactly on a voxel center: slice `k` is copied directly.
fn direct(v: &Volume, k: usize, out: &mut [f64]) {
    let n = out.len();
    let m = v.slice_mappings()[k];
    let offset = if m.signed { 32768 } else { 0 };
    for (dst, &code) in out.iter_mut().zip(&v.biased_codes()[k * n..(k + 1) * n]) {
        let raw = i32::from(code) - offset;
        *dst = if m.padding.is_some_and(|(a, b)| a <= raw && raw <= b) {
            f64::NAN
        } else {
            f64::from(raw) * m.slope + m.intercept
        };
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(1024)));
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
    for side in [512u32, 1024] {
        for (name, slope, padding) in [
            ("imzali", 1.0, None),
            ("dolgulu", 1.0, Some((-1000, -900))),
            ("negatif-egim", -0.75, None),
        ] {
            let volume = build(
                &m,
                side,
                Mapping {
                    signed: true,
                    slope,
                    intercept: 12.5,
                    padding,
                },
            );
            let plane = source_plane(&Geo(volume.geometry()), 20.0, 1);
            let mut out = vec![0.0; plane.pixels()];
            let (mut general, mut copy) = (Vec::new(), Vec::new());
            for _ in 0..50 {
                let t = Instant::now();
                let r = reslice(&volume, &m, plane, true, workers, &|| false).expect("reslice");
                general.push(t.elapsed().as_secs_f64() * 1e3);
                let t = Instant::now();
                direct(&volume, 20, &mut out);
                copy.push(t.elapsed().as_secs_f64() * 1e3);
                let same = r
                    .values
                    .as_slice()
                    .iter()
                    .zip(&out)
                    .all(|(a, b)| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()));
                assert!(same, "{name} {side}: results diverge");
            }
            println!(
                "{side} {name}: generic {:.3} ms ({workers} threads), copy {:.3} ms (single), \
                 equivalent",
                median(general),
                median(copy)
            );
        }
    }
}
