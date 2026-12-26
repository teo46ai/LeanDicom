use lean_geometry::{PatientPoint, PixelSpacing, VoxelCoord};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Filter, Mapping, centered};
use std::io::{self, BufRead};
fn main() {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(1)));
    let planes = [0., 1., 2.].map(|z| {
        centered(
            Axis::Axial,
            PatientPoint::new(0., 0., z),
            PixelSpacing::new(1., 1.),
            4,
            5,
        )
        .unwrap()
    });
    let mut b = Builder::new(&r, &planes, &|| false).unwrap();
    for k in 0..3 {
        let data: Vec<_> = (20 * k..20 * k + 20)
            .map(|i| if i % 13 == 0 { 255 } else { i as u8 })
            .collect();
        b.push(
            k,
            &data,
            Mapping {
                signed: false,
                slope: k as f64 + 0.3,
                intercept: -100.,
                padding: Some((255, 255)),
            },
            &|| false,
        )
        .unwrap();
    }
    let v = b.finish().unwrap();
    let mut lines = io::stdin().lock().lines();
    let mut n = 0;
    let mut max = 0f64;
    for f in [Filter::Nearest, Filter::Trilinear] {
        for z in -1..=17 {
            for y in -1..=25 {
                for x in -1..=33 {
                    let s = lines.next().unwrap().unwrap();
                    let reference = s.parse::<f64>().unwrap();
                    let p = VoxelCoord::new(x as f64 / 8., y as f64 / 8., z as f64 / 8.);
                    match v.sample_voxel(p, f) {
                        None => assert!(reference.is_nan()),
                        Some(a) => {
                            let d = (a - reference).abs();
                            assert!(d < 1e-11, "{p:?}");
                            max = max.max(d);
                        }
                    }
                    n += 1;
                }
            }
        }
    }
    assert!(lines.next().is_none());
    println!("{n} samples, max absolute error {max}");
}
