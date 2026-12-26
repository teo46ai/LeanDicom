#[path = "../tests/fixtures/mod.rs"]
mod fixtures;
use fixtures::{make, ram};
use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3};
use lean_volume::{Filter, projection::*};
use std::io::{self, BufRead};
fn main() {
    let mut lines = io::stdin().lock().lines();
    let mut valid = 0;
    let mut empty = 0;
    let mut max = 0f64;
    let mut errors = 0;
    let x = Vec3::new(1., 0., 0.);
    let y = Vec3::new(0., 1., 0.);
    let down = Vec3::new(0., 0., -1.);
    for tilt in [0., 0.25] {
        let v = make(&ram(), tilt);
        for (u, w) in [(x, y), (x, down), (y, down), (Vec3::new(0.8, 0., 0.6), y)] {
            let p = ImagePlane::new(
                P::new(5.123, 5.907, 15.137) + u * (-6.) + w * (-7.5),
                u,
                w,
                S::new(1.25, 0.75),
                13,
                17,
            )
            .unwrap();
            for mm in [0., 0.7, 8., 20.] {
                let depth = if mm == 0. {
                    Depth::Full
                } else {
                    Depth::Millimeters(mm)
                };
                for step in [0.25, 0.5, 1., 2., 4.] {
                    for filter in [Filter::Nearest, Filter::Trilinear] {
                        for mode in [Mode::Mip, Mode::MinIp] {
                            let s = v
                                .project(
                                    p,
                                    Settings {
                                        depth,
                                        mode,
                                        step,
                                        filter,
                                    },
                                    &|| false,
                                )
                                .unwrap();
                            for &a in s.values() {
                                let t = lines.next().expect("short reference").unwrap();
                                if t == "NA" {
                                    empty += 1;
                                    if !a.is_nan() {
                                        errors += 1
                                    }
                                } else {
                                    valid += 1;
                                    let b = t.parse::<f64>().unwrap();
                                    let d = (a - b).abs();
                                    max = max.max(d);
                                    if !d.is_finite() || d > 1e-10 {
                                        errors += 1
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(lines.next().is_none());
    println!("valid={valid} empty={empty} max_abs={max} errors={errors}");
    assert_eq!(errors, 0);
}
