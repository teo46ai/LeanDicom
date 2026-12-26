//! GPU slab projection against the independent 09C ray reducer (serial and pool).
//! 09C samples the same source-grid rays: nearest filter, one voxel step, slab depth
//! reaching a quarter voxel past both end slices. Results must be bit identical.
#![cfg(feature = "projection")]
use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, GpuError, connect,
    slab::{Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{
    Axis, Builder, Filter, Mapping, Volume,
    projection::{Depth, Mode, Settings, pool::ProjectionPool},
};
use std::sync::{Arc, atomic::AtomicBool};

const N: (u32, u32, u32) = (19, 11, 9);
const SP: (f64, f64, f64) = (0.7, 0.9, 2.5);

struct Stack {
    ex: [f64; 3],
    ey: [f64; 3],
    ez: [f64; 3],
    shear: f64,
}
impl Stack {
    fn new(degrees: f64, shear: f64) -> Self {
        let (s, c) = degrees.to_radians().sin_cos();
        Self {
            ex: [c, s, 0.],
            ey: [-s, c, 0.],
            ez: [0., 0., 1.],
            shear,
        }
    }
    fn at(&self, i: f64, j: f64, k: f64) -> PatientPoint {
        let (a, b, c) = (i * SP.0 + k * self.shear * SP.0, j * SP.1, k * SP.2);
        let origin = [7., -3., 11.];
        let p = |n: usize| origin[n] + a * self.ex[n] + b * self.ey[n] + c * self.ez[n];
        PatientPoint::new(p(0), p(1), p(2))
    }
}
fn v3(a: [f64; 3]) -> Vec3 {
    Vec3::new(a[0], a[1], a[2])
}
fn neg(a: [f64; 3]) -> [f64; 3] {
    [-a[0], -a[1], -a[2]]
}
fn hash(x: u32, y: u32, z: u32, seed: u32) -> u16 {
    let h = (x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663) ^ z.wrapping_mul(83492791))
        .wrapping_add(seed)
        .wrapping_mul(2654435761);
    (h >> 16) as u16
}
fn volume(r: &Arc<ResourceManager>, st: &Stack, map: Mapping, seed: u32) -> Volume {
    let planes: Vec<ImagePlane> = (0..N.2)
        .map(|k| {
            ImagePlane::new(
                st.at(0., 0., k as f64),
                v3(st.ex),
                v3(st.ey),
                PixelSpacing {
                    row: SP.1,
                    column: SP.0,
                },
                N.1,
                N.0,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    let off = if map.signed { 32768 } else { 0 };
    for z in 0..N.2 {
        let a: Vec<i32> = (0..N.0 * N.1)
            .map(|i| {
                let (x, y) = (i % N.0, i / N.0);
                if x == 0 {
                    // A whole padded column: some rays have no valid sample.
                    map.padding.map_or(5, |(lo, _)| lo)
                } else if let Some((lo, hi)) = map.padding.filter(|_| (x + y + z) % 3 == 0) {
                    // Exact padding bounds and their neighbors decide inclusive limits.
                    [lo - 1, lo, hi, hi + 1][(hash(x, y, z, seed) & 3) as usize]
                } else {
                    i32::from(hash(x, y, z, seed)) - off
                }
            })
            .collect();
        b.push(z as usize, &a, map, &|| false).unwrap();
    }
    b.finish().unwrap()
}
/// 09C plane covering the same source rays as a GPU request.
fn plane(st: &Stack, axis: Axis, first: u32, last: u32) -> (ImagePlane, f64) {
    let m = (first + last) as f64 * 0.5;
    let top = (N.2 - 1) as f64;
    let (o, u, v, sp, rows, cols, step) = match axis {
        Axis::Axial => (st.at(0., 0., m), st.ex, st.ey, (SP.1, SP.0), N.1, N.0, SP.2),
        Axis::Sagittal => (
            st.at(m, 0., top),
            st.ey,
            neg(st.ez),
            (SP.2, SP.1),
            N.2,
            N.1,
            SP.0,
        ),
        Axis::Coronal => (
            st.at(0., m, top),
            st.ex,
            neg(st.ez),
            (SP.2, SP.0),
            N.2,
            N.0,
            SP.1,
        ),
    };
    let p = ImagePlane::new(
        o,
        v3(u),
        v3(v),
        PixelSpacing {
            row: sp.0,
            column: sp.1,
        },
        rows,
        cols,
    )
    .unwrap();
    (p, ((last - first) as f64 + 0.5) * step)
}
fn same(what: &str, got: &[f64], want: &[f64]) {
    assert_eq!(got.len(), want.len(), "{what}");
    for (i, (a, b)) in got.iter().zip(want).enumerate() {
        assert!(
            a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan(),
            "{what} pixel {i}: gpu {a} cpu {b}"
        );
    }
}
fn axis_len(axis: Axis) -> u32 {
    match axis {
        Axis::Axial => N.2,
        Axis::Sagittal => N.0,
        Axis::Coronal => N.1,
    }
}
fn check(backend: Backend, soft: bool) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let t = connect(
        backend,
        &ConnectOptions {
            allow_software: soft,
            ..Default::default()
        },
    )
    .unwrap();
    println!("{:?}", t.report());
    let cache = GpuCache::new(t, r.clone(), CacheConfig::default());
    let mut pool = ProjectionPool::new(4).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let maps = [
        ("unsigned identity", Mapping::IDENTITY),
        (
            "unsigned positive slope, padding",
            Mapping {
                signed: false,
                slope: 0.015625,
                intercept: -17.5,
                padding: Some((100, 4095)),
            },
        ),
        (
            "signed negative slope, padding",
            Mapping {
                signed: true,
                slope: -0.7,
                intercept: 300.1,
                padding: Some((-4096, 4095)),
            },
        ),
    ];
    let mut compared = 0;
    for (name, map) in maps {
        for (degrees, seed) in [(0., 1), (30., 2)] {
            let st = Stack::new(degrees, 0.);
            let vol = Arc::new(volume(&r, &st, map, seed));
            let mut s = Session::new(&cache, &vol);
            for axis in [Axis::Axial, Axis::Sagittal, Axis::Coronal] {
                let n = axis_len(axis);
                for (first, last) in [
                    (0, 0),
                    (n - 1, n - 1),
                    (0, n - 1),
                    (1, n - 2),
                    (n / 2, n / 2 + 1),
                ] {
                    for mode in [Mode::Mip, Mode::MinIp] {
                        let axis_name = ["axial", "sagittal", "coronal"][axis as usize];
                        let what =
                            format!("{name} {degrees}° {axis_name} {first}..={last} {mode:?}");
                        let (p, depth) = plane(&st, axis, first, last);
                        let settings = Settings {
                            mode,
                            depth: Depth::Millimeters(depth),
                            step: 1.,
                            filter: Filter::Nearest,
                        };
                        let serial = vol.project(p, settings, &|| false).unwrap();
                        let pooled = pool.project(&vol, p, settings, &cancel, 4).unwrap();
                        same(&what, pooled.values(), serial.values());
                        let g = s
                            .project(
                                Request {
                                    axis,
                                    first,
                                    last,
                                    mode,
                                },
                                false,
                                &|| false,
                            )
                            .unwrap();
                        assert_eq!(g.width, p.columns(), "{what}");
                        assert_eq!(g.height, p.rows(), "{what}");
                        assert!(g.fallback.is_none(), "{what}");
                        same(&what, g.values.as_slice(), serial.values());
                        compared += 1;
                    }
                }
            }
            assert_eq!(s.uploads(), 1);
        }
    }
    assert_eq!(compared, 3 * 2 * 3 * 5 * 2);
    // A slab on a sheared stack needs the 09C ray sampler: both modes must refuse it.
    let sheared = Arc::new(volume(&r, &Stack::new(0., 0.2), Mapping::IDENTITY, 3));
    let mut s = Session::new(&cache, &sheared);
    let q = Request {
        axis: Axis::Axial,
        first: 0,
        last: 2,
        mode: Mode::Mip,
    };
    for auto in [false, true] {
        assert!(
            matches!(
                s.project(q, auto, &|| false),
                Err(GpuError::UnsupportedFormat(_))
            ),
            "shear auto={auto}"
        );
    }
    assert_eq!(s.uploads(), 0);
    assert_eq!(cache.stats().gpu_reserved, 0);
}
/// Cancellation at every poll point, two sessions, concurrent sessions and release of
/// every GPU charge. A cancelled call must leave the session usable.
fn lifecycle(backend: Backend) {
    use std::cell::Cell;
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let t = connect(backend, &ConnectOptions::default()).unwrap();
    let cache = GpuCache::new(t, r.clone(), CacheConfig::default());
    let map = Mapping {
        signed: true,
        slope: 0.5,
        intercept: -3.,
        padding: Some((-50, 50)),
    };
    let a = volume(&r, &Stack::new(0., 0.), map, 11);
    let b = volume(&r, &Stack::new(15., 0.), Mapping::IDENTITY, 12);
    let q = Request {
        axis: Axis::Coronal,
        first: 1,
        last: 7,
        mode: Mode::MinIp,
    };
    let want_a = Session::new(&cache, &a)
        .project(q, false, &|| false)
        .unwrap();
    let want_b = Session::new(&cache, &b)
        .project(q, false, &|| false)
        .unwrap();
    assert_ne!(want_a.values.as_slice(), want_b.values.as_slice());
    let mut s = Session::new(&cache, &a);
    let mut cancelled = 0;
    for stop_at in 0..64 {
        let polls = Cell::new(0);
        let stop = || {
            polls.set(polls.get() + 1);
            polls.get() > stop_at
        };
        match s.project(q, true, &stop) {
            Ok(image) => {
                assert!(image.fallback.is_none());
                same(
                    "late cancel survivor",
                    image.values.as_slice(),
                    want_a.values.as_slice(),
                );
                break;
            }
            Err(GpuError::Cancelled) => cancelled += 1,
            Err(e) => panic!("poll {stop_at}: {e:?}"),
        }
        // Only the resident volume stays charged between calls.
        let held = cache.stats().gpu_reserved;
        assert!(
            held == 0 || s.uploads() == 1,
            "poll {stop_at}: {held} bytes"
        );
        let again = s.project(q, false, &|| false).unwrap();
        same(
            "after cancel",
            again.values.as_slice(),
            want_a.values.as_slice(),
        );
    }
    assert!(cancelled >= 3, "cancel points reached: {cancelled}");
    assert_eq!(s.uploads(), 1);
    drop(s);
    assert_eq!(cache.stats().gpu_reserved, 0);
    // Interleaved sessions on one cache, each with its own resident volume.
    let (mut sa, mut sb) = (Session::new(&cache, &a), Session::new(&cache, &b));
    for _ in 0..3 {
        same(
            "a",
            sa.project(q, false, &|| false).unwrap().values.as_slice(),
            want_a.values.as_slice(),
        );
        same(
            "b",
            sb.project(q, false, &|| false).unwrap().values.as_slice(),
            want_b.values.as_slice(),
        );
    }
    assert_eq!((sa.uploads(), sb.uploads()), (1, 1));
    drop((sa, sb));
    assert_eq!(cache.stats().gpu_reserved, 0);
    // Concurrent sessions: each either finishes exactly or is refused with QueueFull.
    std::thread::scope(|scope| {
        for (vol, want) in [(&a, &want_a), (&b, &want_b), (&a, &want_a), (&b, &want_b)] {
            let cache = &cache;
            scope.spawn(move || {
                let mut s = Session::new(cache, vol);
                for _ in 0..20 {
                    match s.project(q, false, &|| false) {
                        Ok(im) => same("thread", im.values.as_slice(), want.values.as_slice()),
                        Err(GpuError::QueueFull) => {}
                        Err(e) => panic!("{e:?}"),
                    }
                }
            });
        }
    });
    assert_eq!(cache.stats().gpu_reserved, 0);
    // Shutdown ends later calls and releases the volume.
    let mut s = Session::new(&cache, &a);
    s.project(q, false, &|| false).unwrap();
    cache.shutdown(std::time::Duration::from_secs(1)).unwrap();
    assert!(matches!(
        s.project(q, true, &|| false),
        Err(GpuError::ShuttingDown)
    ));
    drop(s);
    assert_eq!(cache.stats().gpu_reserved, 0);
}
/// A volume above the single storage binding limit must be refused before any GPU charge,
/// and Auto must still return the exact CPU reduction.
fn too_large(backend: Backend) {
    use lean_geometry::PixelSpacing as Ps;
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(768)));
    let t = connect(backend, &ConnectOptions::default()).unwrap();
    let cache = GpuCache::new(t, r.clone(), CacheConfig::default());
    // 512 x 512 x 260 codes need 136 MiB of storage; the device is opened with the 128 MiB default.
    let planes: Vec<_> = (0..260)
        .map(|z| {
            lean_volume::centered(
                Axis::Axial,
                PatientPoint::new(0., 0., z as f64),
                Ps::new(1., 1.),
                512,
                512,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(&r, &planes, &|| false).unwrap();
    for z in 0..260u32 {
        let a: Vec<i32> = (0..512 * 512u32)
            .map(|i| i32::from(hash(i & 511, i >> 9, z, 5)))
            .collect();
        b.push(z as usize, &a, Mapping::IDENTITY, &|| false)
            .unwrap();
    }
    let v = b.finish().unwrap();
    let q = Request {
        axis: Axis::Sagittal,
        first: 100,
        last: 103,
        mode: Mode::Mip,
    };
    let mut s = Session::new(&cache, &v);
    assert!(matches!(
        s.project(q, false, &|| false),
        Err(GpuError::TooLarge { .. })
    ));
    assert_eq!((s.uploads(), cache.stats().gpu_reserved), (0, 0));
    let image = s.project(q, true, &|| false).unwrap();
    assert!(matches!(image.fallback, Some(GpuError::TooLarge { .. })));
    assert_eq!((image.width, image.height), (512, 260));
    for (row, col) in [(0usize, 0usize), (17, 300), (259, 511), (130, 5)] {
        let z = 259 - row;
        let want = (100..=103)
            .map(|x| hash(x as u32, col as u32, z as u32, 5))
            .max()
            .unwrap();
        assert_eq!(
            image.values.as_slice()[row * 512 + col],
            f64::from(want),
            "row {row} col {col}"
        );
    }
    assert_eq!((s.uploads(), cache.stats().gpu_reserved), (0, 0));
}
#[test]
#[ignore]
fn too_large_native_dx12() {
    too_large(Backend::Dx12)
}
#[test]
#[ignore]
fn too_large_native_vulkan() {
    too_large(Backend::Vulkan)
}
#[test]
#[ignore]
fn lifecycle_native_dx12() {
    lifecycle(Backend::Dx12)
}
#[test]
#[ignore]
fn lifecycle_native_vulkan() {
    lifecycle(Backend::Vulkan)
}
#[test]
#[ignore]
fn parity_native_dx12() {
    check(Backend::Dx12, false)
}
#[test]
#[ignore]
fn parity_native_vulkan() {
    check(Backend::Vulkan, false)
}
#[test]
#[ignore]
fn parity_software() {
    check(Backend::Vulkan, true)
}
