use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager as R};
use lean_volume::{Builder, Mapping, Volume};
use std::sync::Arc;
pub fn ram() -> Arc<R> {
    R::new(ResourceLimits::new(ByteCount::mib(4)))
}
pub fn plane(k: f64, tilt: f64) -> ImagePlane {
    ImagePlane::new(
        P::new(tilt * k, 0., 2. * k),
        Vec3::new(1., 0., 0.),
        Vec3::new(0., 1., 0.),
        S::new(2., 1.),
        7,
        9,
    )
    .unwrap()
}
pub fn make(r: &Arc<R>, tilt: f64) -> Volume {
    let p: Vec<_> = (0..17).map(|k| plane(k as f64, tilt)).collect();
    let mut b = Builder::new(r, &p, &|| false).unwrap();
    for k in 0..17 {
        let data: Vec<i32> = (0..63)
            .map(|i| {
                if i == 0 || (i + 3 * k) % 13 == 0 {
                    -999
                } else {
                    ((i * 37 + k * 47) % 137) as i32 - 64
                }
            })
            .collect();
        b.push(
            k,
            &data,
            Mapping {
                signed: true,
                slope: if k % 2 == 0 { -2. } else { 1. },
                intercept: k as f64,
                padding: Some((-999, -999)),
            },
            &|| false,
        )
        .unwrap()
    }
    b.finish().unwrap()
}
