use lean_geometry::{ImagePlane, PatientPoint as P, PixelSpacing as S, Vec3};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Builder, Filter, Mapping, projection::*};
use std::io::{self, BufRead};

/// Reads `tools/09b/random.cpp` output and compares it with `Volume::project`.
fn main() {
    use std::sync::{Arc, atomic::AtomicBool};
    let mut pool = std::env::args()
        .any(|arg| arg == "--pool")
        .then(|| pool::ProjectionPool::new(3).unwrap());
    let cancel = Arc::new(AtomicBool::new(false));
    let (mut n, mut errors, mut cases, mut max) = (0u64, 0u64, 0u32, 0f64);
    let mut out: Vec<f64> = Vec::new();
    let mut at = 0;
    let mut tag = String::new();
    let mut hist = std::collections::BTreeMap::<String, u32>::new();
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("C ") {
            assert_eq!(at, out.len());
            let v: Vec<f64> = rest.split(' ').map(|x| x.parse().unwrap()).collect();
            let p = |i: usize| P::new(v[3 * i], v[3 * i + 1], v[3 * i + 2]);
            let d = |i: usize| Vec3::new(v[3 * i], v[3 * i + 1], v[3 * i + 2]);
            let (sx, sy, dx, dy, mm, step) = (v[21], v[22], v[23], v[24], v[25], v[26]);
            let ram = ResourceManager::new(ResourceLimits::new(ByteCount::mib(4)));
            let planes: Vec<_> = (0..17)
                .map(|k| {
                    ImagePlane::new(p(0) + d(3) * k as f64, d(1), d(2), S::new(sy, sx), 7, 9)
                        .unwrap()
                })
                .collect();
            let mut b = Builder::new(&ram, &planes, &|| false).unwrap();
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
                let m = Mapping {
                    signed: true,
                    slope: if k % 2 == 0 { -2. } else { 1. },
                    intercept: k as f64,
                    padding: Some((-999, -999)),
                };
                b.push(k, &data, m, &|| false).unwrap();
            }
            let volume = Arc::new(b.finish().unwrap());
            let plane = ImagePlane::new(p(4), d(5), d(6), S::new(dy, dx), 9, 11).unwrap();
            let s = Settings {
                mode: if v[28] == 1. { Mode::MinIp } else { Mode::Mip },
                depth: if mm == 0. {
                    Depth::Full
                } else {
                    Depth::Millimeters(mm)
                },
                step,
                filter: if v[27] == 1. {
                    Filter::Trilinear
                } else {
                    Filter::Nearest
                },
            };
            let aligned = d(5) == d(1) && d(6) == d(2);
            let sheared = d(3).dot(d(1)).abs() + d(3).dot(d(2)).abs() > 1e-6;
            tag = format!("aligned={aligned} sheared={sheared} linear={}", v[27] == 1.);
            out = volume
                .project(plane, s, &|| false)
                .unwrap()
                .values()
                .to_vec();
            if let Some(pool) = &mut pool {
                // Extend only to the right to cross the real serial cutoff.
                // Pixel origins and spacing for the original 9x11 are unchanged.
                let wide = ImagePlane::new(p(4), d(5), d(6), S::new(dy, dx), 9, 7300).unwrap();
                let image = pool.project(&volume, wide, s, &cancel, 3).unwrap();
                assert!(pool.last_workers() >= 2);
                for (row, expected) in image
                    .values()
                    .as_chunks::<7300>()
                    .0
                    .iter()
                    .zip(out.as_chunks_mut::<11>().0.iter_mut())
                {
                    for (dst, actual) in expected.iter_mut().zip(row) {
                        assert_eq!(
                            dst.to_bits(),
                            actual.to_bits(),
                            "pool mismatch case {cases}"
                        );
                        *dst = *actual;
                    }
                }
            }
            at = 0;
            cases += 1;
            continue;
        }
        let a = out[at];
        at += 1;
        n += 1;
        let same = if line == "NA" {
            a.is_nan()
        } else {
            let d = (a - line.parse::<f64>().unwrap()).abs();
            if d <= 1e-9 {
                max = max.max(d);
            }
            d <= 1e-9
        };
        if !same {
            if errors < 5 {
                println!("case {cases} pixel {} ref {line} ours {a}", at - 1);
            }
            errors += 1;
            *hist.entry(tag.clone()).or_default() += 1;
        }
    }
    assert_eq!(at, out.len());
    if pool.is_some() {
        assert_eq!((cases, n), (3000, 297000));
        println!("pool vs serial: 297000 bitwise matches");
    }
    println!("{hist:?}");
    println!("cases={cases} samples={n} max_ok={max} errors={errors}");
}
