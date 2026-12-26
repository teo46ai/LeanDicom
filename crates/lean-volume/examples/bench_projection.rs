//! Single-thread projection timings on synthetic volumes, 20 mm MIP/MinIP.
//! Every incremental frame is checked against the general path.
use lean_geometry::{PatientPoint as P, PixelSpacing as S};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Mapping, Volume, centered, projection::*};
use std::{collections::VecDeque, hint::black_box, sync::Arc, time::Instant};

const NZ: usize = 96;
const RADIUS: usize = 10;

#[derive(Clone, Copy, Debug)]
enum Data {
    Noise,
    Rising,
    Falling,
}

fn volume(r: &Arc<ResourceManager>, n: u32, data: Data) -> Volume {
    let planes: Vec<_> = (0..NZ)
        .map(|k| {
            let c = P::new(0., 0., k as f64);
            centered(Axis::Axial, c, S::new(1., 1.), n, n).unwrap()
        })
        .collect();
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    let mut seed = 1u32;
    for k in 0..NZ {
        let pixels: Vec<u16> = (0..n * n)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                match data {
                    Data::Noise => (seed >> 20) as u16,
                    Data::Rising => (k * 40) as u16 + (i % 7) as u16,
                    Data::Falling => ((NZ - k) * 40) as u16 + (i % 7) as u16,
                }
            })
            .collect();
        b.push(k, &pixels, Mapping::IDENTITY, &|| false).unwrap();
    }
    b.finish().unwrap()
}

fn report(label: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    let at = |q: usize| ms[(ms.len() * q).div_ceil(100) - 1];
    println!(
        "{label} n={} p50={:.3} p95={:.3} ms",
        ms.len(),
        at(50),
        at(95)
    );
}

fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let start = Instant::now();
    let value = f();
    (value, start.elapsed().as_secs_f64() * 1000.)
}

fn main() {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    for n in [128, 512] {
        for data in [Data::Noise, Data::Rising, Data::Falling] {
            let v = volume(&r, n, data);
            for mode in [Mode::Mip, Mode::MinIp] {
                for (direction, ks) in [
                    ("forward", (20..64).collect::<Vec<usize>>()),
                    ("backward", (20..64).rev().collect()),
                ] {
                    let mut sweep = NativeSweep::new(&v, mode, RADIUS, &|| false).unwrap();
                    let mut held = VecDeque::new();
                    let mut ms = [Vec::new(), Vec::new(), Vec::new()];
                    for (i, &k) in ks.iter().enumerate() {
                        let (warm, t2) = timed(|| sweep.at(black_box(k), &|| false).unwrap());
                        let (cold, t1) = timed(|| {
                            NativeSweep::new(&v, mode, RADIUS, &|| false)
                                .unwrap()
                                .at(k, &|| false)
                                .unwrap()
                        });
                        let settings = Settings {
                            mode,
                            ..Default::default()
                        };
                        let (general, t0) =
                            timed(|| v.project(*warm.plane(), settings, &|| false).unwrap());
                        assert_eq!(general.values(), warm.values());
                        assert_eq!(general.values(), cold.values());
                        // Keep several results alive, as a viewer cache would.
                        held.push_back(warm);
                        if held.len() > 8 {
                            held.pop_front();
                        }
                        if i >= 4 {
                            for (all, t) in ms.iter_mut().zip([t0, t1, t2]) {
                                all.push(t)
                            }
                        }
                    }
                    for (name, values) in
                        ["general", "native-new", "native-step"].into_iter().zip(ms)
                    {
                        report(&format!("{n} {data:?} {mode:?} {direction} {name}"), values);
                    }
                }
            }
        }
    }
    assert!(r.snapshot().reserved.is_zero());
}
