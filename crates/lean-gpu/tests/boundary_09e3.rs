//! 09E.3: full-image comparison of the GPU paths against the serial CPU reference for the sizes around the
//! 128 MiB binding, odd dimensions (a last odd U16 packed into U32), ring wrap-around, one-slot windows,
//! request == window capacity and capacity + 1, first/last slice, and negative slope. Every slice carries its own
//! extremum on its own pixels, so a skipped or misplaced slice (chunk boundary, ring slot) changes pixels.
//! Real DX12 and Vulkan devices; run one at a time: `--include-ignored --test-threads=1`.
#![cfg(feature = "projection")]
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, connect,
    slab::{Policy, Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Mapping, Volume, centered, projection::Mode};
use std::sync::Arc;

fn hash(x: u32, y: u32, z: u32) -> u32 {
    let mut h = x
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(y.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(z.wrapping_mul(0xC2B2_AE35));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 12)
}
/// U16 codes. Background in the middle third; per slice one high and one low pixel (values depend on z).
fn volume(r: &Arc<ResourceManager>, d: (u32, u32, u32), slope: f64, signed: bool) -> Arc<Volume> {
    let planes: Vec<_> = (0..d.2)
        .map(|k| {
            centered(
                Axis::Axial,
                PatientPoint::new(0., 0., f64::from(k)),
                PixelSpacing::new(1., 1.),
                d.1,
                d.0,
            )
            .unwrap()
        })
        .collect();
    let (lo, span): (i32, i64) = if signed { (-32768, 65535) } else { (0, 65535) };
    // Padding range inside the background so empty pixels exist in every slice.
    let pad = Some((lo + 21000, lo + 22000));
    let m = Mapping {
        signed,
        slope,
        intercept: -3.,
        padding: pad,
    };
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    for z in 0..d.2 {
        let hi_at = (z % d.0, (z * 7) % d.1);
        let lo_at = ((z * 3 + 1) % d.0, (z * 5 + 2) % d.1);
        let a: Vec<i32> = (0..d.0 * d.1)
            .map(|i| {
                let (x, y) = (i % d.0, i / d.0);
                let v = if (x, y) == hi_at {
                    span - i64::from(z % 5)
                } else if (x, y) == lo_at {
                    i64::from(z % 5)
                } else {
                    span / 3 + i64::from(hash(x, y, z)) % (span / 3)
                };
                v as i32 + lo
            })
            .collect();
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn reference(v: &Volume, q: Request) -> Vec<f64> {
    let sh = v.slab_shape(q.axis, q.first, q.last).unwrap();
    let mut out = vec![f64::NAN; (sh.width * sh.height) as usize];
    v.slab_into(q.axis, q.first, q.last, q.mode, &mut out, 8, &|| false)
        .unwrap();
    out
}
fn same(a: &[f64], b: &[f64]) -> Option<usize> {
    if a.len() != b.len() {
        return Some(usize::MAX);
    }
    a.iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits())
}
fn rq(first: u32, last: u32, mode: Mode) -> Request {
    Request {
        axis: Axis::Axial,
        first,
        last,
        mode,
    }
}
fn cache(r: &Arc<ResourceManager>, backend: Backend) -> GpuCache<lean_gpu::WgpuTransport> {
    GpuCache::new(
        connect(backend, &ConnectOptions::default()).expect("GPU"),
        r.clone(),
        CacheConfig::default(),
    )
}
fn check(s: &mut Session<'_>, v: &Volume, q: Request, what: &str) {
    let img = s
        .project(q, false, &|| false)
        .unwrap_or_else(|e| panic!("{what} {}..{} {:?}: {e:?}", q.first, q.last, q.mode));
    if let Some(i) = same(img.values.as_slice(), &reference(v, q)) {
        panic!(
            "{what} {}..{} {:?}: first differing pixel {i} of {} (gpu {:?} cpu {:?})",
            q.first,
            q.last,
            q.mode,
            img.values.as_slice().len(),
            img.values.as_slice().get(i),
            reference(v, q).get(i)
        );
    }
}
/// Dimensions, expected to need the window (volume larger than the 128 MiB logical binding)?
fn sweep(
    backend: Backend,
    d: (u32, u32, u32),
    slope: f64,
    signed: bool,
    window_expected: bool,
) -> usize {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(6144)));
    let c = cache(&r, backend);
    let v = volume(&r, d, slope, signed);
    let nz = d.2;
    let mut n = 0;
    {
        let mut s = Session::new(&c, &v);
        let mut plan: Vec<(u32, u32)> =
            vec![(0, nz - 1), (0, 0), (nz - 1, nz - 1), (0, 19.min(nz - 1))];
        for f in (0..nz.saturating_sub(21)).step_by(((nz / 7).max(1)) as usize) {
            plan.push((f, f + 20));
        }
        plan.extend([
            (nz - 21.min(nz), nz - 1),
            (nz / 2, (nz / 2 + 128).min(nz - 1)),
            (1, nz.min(130) - 1),
            (0, nz.min(129) - 1),
        ]);
        for (i, &(a, b)) in plan.iter().enumerate() {
            for mode in [Mode::Mip, Mode::MinIp] {
                check(&mut s, &v, rq(a, b, mode), &format!("{d:?} auto step {i}"));
                n += 1;
            }
        }
        assert_eq!(
            s.window_stats().is_some(),
            window_expected,
            "{d:?}: strategy at the 128 MiB boundary"
        );
    }
    // Small pools force ring wrap-around, one-slot windows and chunking (capacity and capacity + 1).
    if nz <= 301 {
        for pool in [1usize, 2, 7, 16] {
            let mut s = Session::with_policy(&c, &v, Policy::Window { slots: Some(pool) });
            let p = pool as u32;
            let mut plan: Vec<(u32, u32)> = Vec::new();
            for f in 0..nz.min(2 * p + 3) {
                plan.push((f, (f + p - 1).min(nz - 1)));
            }
            plan.extend([
                (0, (p).min(nz - 1)),
                (0, (p + 1).min(nz - 1)),
                (3.min(nz - 1), (3 + 2 * p).min(nz - 1)),
                (nz - 1 - p.min(nz - 1), nz - 1),
                (nz - 1, nz - 1),
                (0, 0),
                (0, nz - 1),
            ]);
            for (i, &(a, b)) in plan.iter().enumerate() {
                let mode = if i % 2 == 0 { Mode::Mip } else { Mode::MinIp };
                check(
                    &mut s,
                    &v,
                    rq(a, b, mode),
                    &format!("{d:?} pool {pool} step {i}"),
                );
                n += 1;
            }
        }
    }
    drop(v);
    assert_eq!(c.stats().gpu_reserved, 0);
    n
}
macro_rules! sizes {
    ($($name:ident: ($x:expr, $y:expr, $z:expr, $win:expr)),* $(,)?) => {$(
        mod $name {
            use super::*;
            #[test]
            #[ignore = "requires a real GPU"]
            fn dx12() { let n = sweep(Backend::Dx12, ($x, $y, $z), 1., false, $win); println!("dx12 {} comparisons", n); }
            #[test]
            #[ignore = "requires a real GPU"]
            fn vulkan() { let n = sweep(Backend::Vulkan, ($x, $y, $z), 1., false, $win); println!("vulkan {} comparisons", n); }
            #[test]
            #[ignore = "requires a real GPU"]
            fn dx12_negative_slope() { sweep(Backend::Dx12, ($x, $y, $z), -1.5, true, $win); }
        }
    )*};
}
// 512 x 512 x 256 U16 is exactly 128 MiB of packed codes: still one binding. 255 is below, 257 above.
sizes!(
    s255x257x101: (255, 257, 101, false),
    s512x512x255: (512, 512, 255, false),
    s512x512x256: (512, 512, 256, false),
    s512x512x257: (512, 512, 257, true),
    s512x512x300: (512, 512, 300, true),
    s1024x1024x128: (1024, 1024, 128, true),
    s1024x1024x500: (1024, 1024, 500, true),
);
