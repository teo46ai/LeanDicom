//! 09E.2: sliding-window and chunked GPU projection against the CPU reference (`Volume::slab_into`), real
//! DX12 and Vulkan devices. Every comparison is bit-exact (NaN equals NaN).
#![cfg(feature = "projection")]
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, GpuError, connect,
    slab::{Policy, Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Mapping, Volume, centered, projection::Mode};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
enum Pat {
    Rising,
    Falling,
    Const,
    Noise,
    OneBright,
    OneDark,
    SliceId,
    AllPad,
    PartPad,
    /// Values exactly on, just inside and just outside both padding bounds.
    PadEdge,
}
#[derive(Clone, Copy, Debug)]
enum Fmt {
    S12,
    U12,
    S16,
    U16,
}
fn hash(x: u32, y: u32, z: u32) -> u32 {
    let mut h = x
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(y.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(z.wrapping_mul(0xC2B2_AE35));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 12)
}
fn range(f: Fmt) -> (i32, i32) {
    match f {
        Fmt::S12 => (-2048, 2047),
        Fmt::U12 => (0, 4095),
        Fmt::S16 => (-32768, 32767),
        Fmt::U16 => (0, 65535),
    }
}
fn volume(
    r: &Arc<ResourceManager>,
    d: (u32, u32, u32),
    pat: Pat,
    fmt: Fmt,
    slope: f64,
    intercept: f64,
) -> Arc<Volume> {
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
    let (lo, hi) = range(fmt);
    let span = (hi - lo) as i64;
    let signed = lo < 0;
    let pad = match pat {
        Pat::AllPad => Some((lo, hi)),
        Pat::PartPad | Pat::PadEdge => Some((lo + (span / 5) as i32, lo + (span / 3) as i32)),
        _ => None,
    };
    let m = Mapping {
        signed,
        slope,
        intercept,
        padding: pad,
    };
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    for z in 0..d.2 {
        let a: Vec<i32> = (0..d.0 * d.1)
            .map(|i| {
                let (x, y) = (i % d.0, i / d.0);
                let v = match pat {
                    Pat::Rising => i64::from(z) * span / i64::from(d.2) + i64::from(x % 7),
                    Pat::Falling => span - i64::from(z) * span / i64::from(d.2) - i64::from(x % 5),
                    Pat::Const => span / 2,
                    Pat::Noise | Pat::AllPad | Pat::PartPad => {
                        i64::from(hash(x, y, z)) % (span + 1)
                    }
                    Pat::OneBright => {
                        if (x, y, z) == (d.0 / 2, d.1 / 3, d.2 / 2) {
                            span
                        } else {
                            span / 3
                        }
                    }
                    Pat::OneDark => {
                        if (x, y, z) == (d.0 / 3, d.1 / 2, d.2 / 3) {
                            0
                        } else {
                            span / 2 + i64::from(hash(x, y, z) % 50)
                        }
                    }
                    Pat::SliceId => i64::from(z) * 37 % (span + 1),
                    Pat::PadEdge => {
                        let (a, b) = (span / 5, span / 3);
                        [a - 1, a, b, b + 1, a + 1, b - 1][((x + 2 * y + z) % 6) as usize]
                    }
                };
                (v.clamp(0, span) as i32) + lo
            })
            .collect();
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn reference(v: &Volume, q: Request) -> Vec<f64> {
    let sh = v.slab_shape(q.axis, q.first, q.last).unwrap();
    let mut out = vec![f64::NAN; (sh.width * sh.height) as usize];
    v.slab_into(q.axis, q.first, q.last, q.mode, &mut out, 2, &|| false)
        .unwrap();
    out
}
fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}
fn cache(
    r: &Arc<ResourceManager>,
    backend: Backend,
    cfg: CacheConfig,
) -> GpuCache<lean_gpu::WgpuTransport> {
    GpuCache::new(
        connect(backend, &ConnectOptions::default()).expect("GPU"),
        r.clone(),
        cfg,
    )
}
fn rq(first: u32, last: u32, mode: Mode) -> Request {
    Request {
        axis: Axis::Axial,
        first,
        last,
        mode,
    }
}

fn matches_reference(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let c = cache(&r, backend, CacheConfig::default());
    let mut compared = 0;
    let cases: &[(Pat, Fmt, f64, f64)] = &[
        (Pat::Rising, Fmt::S12, 1., -1024.),
        (Pat::Falling, Fmt::U16, 1., 0.),
        (Pat::Const, Fmt::U12, 0.5, 3.),
        (Pat::Noise, Fmt::S16, 1., 0.),
        (Pat::Noise, Fmt::S12, -0.75, 40.),
        (Pat::OneBright, Fmt::U16, 1., 0.),
        (Pat::OneDark, Fmt::S16, -1., 5.),
        (Pat::SliceId, Fmt::U12, 2., -7.),
        (Pat::AllPad, Fmt::S12, 1., 0.),
        (Pat::PartPad, Fmt::U16, 1.5, 10.),
        (Pat::PartPad, Fmt::S16, -2., 0.),
        (Pat::PadEdge, Fmt::U16, 1., 0.),
        (Pat::PadEdge, Fmt::S12, -1., 9.),
    ];
    for &d in &[(17u32, 13u32, 19u32), (40, 24, 33)] {
        for &(pat, fmt, slope, icpt) in cases {
            let v = volume(&r, d, pat, fmt, slope, icpt);
            for pool in [1usize, 2, 3, 5, 64] {
                let mut s = Session::with_policy(&c, &v, Policy::Window { slots: Some(pool) });
                // Forward, backward, jumps, thickness changes, direction reversal, the ends.
                let nz = d.2;
                let mut moves: Vec<(u32, u32)> = Vec::new();
                for f in 0..nz.min(9) {
                    moves.push((f, (f + 4).min(nz - 1)));
                }
                for f in (0..nz.saturating_sub(5)).rev().take(6) {
                    moves.push((f, f + 3));
                }
                moves.extend([
                    (0, nz - 1),
                    (nz - 1, nz - 1),
                    (0, 0),
                    (nz / 2, nz / 2 + 2),
                    (2, nz - 3),
                    (nz - 4, nz - 1),
                    (1, 2),
                ]);
                for (i, &(a, b)) in moves.iter().enumerate() {
                    let mode = if i % 3 == 1 { Mode::MinIp } else { Mode::Mip };
                    let q = rq(a, b, mode);
                    let img = s.project(q, false, &|| false).unwrap_or_else(|e| {
                        panic!("{d:?} {pat:?} {fmt:?} pool {pool} move {i}: {e:?}")
                    });
                    assert!(
                        same(img.values.as_slice(), &reference(&v, q)),
                        "{d:?} {pat:?} {fmt:?} slope {slope} pool {pool} move {i} {a}..{b} {mode:?}"
                    );
                    compared += 1;
                }
                let st = s.window_stats().unwrap();
                assert_eq!(st.slots, pool.min(nz as usize));
            }
        }
    }
    println!("{backend:?}: {compared} window projections bit-equal to the CPU reference");
    assert!(compared > 2000);
    assert_eq!(c.stats().gpu_reserved, 0);
}
fn scrolling_uploads_only_missing_slices(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let c = cache(&r, backend, CacheConfig::default());
    let v = volume(&r, (32, 24, 60), Pat::SliceId, Fmt::U16, 1., 0.);
    let thick = 21u32;
    let mut s = Session::with_policy(
        &c,
        &v,
        Policy::Window {
            slots: Some(thick as usize + 3),
        },
    );
    let t = |s: &mut Session<'_>, f: u32| {
        let q = rq(f, f + thick - 1, Mode::Mip);
        let before = s.window_stats().unwrap_or_default();
        let img = s.project(q, false, &|| false).unwrap();
        assert!(same(img.values.as_slice(), &reference(&v, q)));
        let after = s.window_stats().unwrap();
        (
            after.uploaded_slices - before.uploaded_slices,
            after.reused_slices - before.reused_slices,
        )
    };
    assert_eq!(t(&mut s, 10), (21, 0), "cold");
    for f in 11..=30 {
        assert_eq!(t(&mut s, f), (1, 20), "forward to {f}");
    }
    for f in (15..30).rev() {
        let (up, reused) = t(&mut s, f);
        // The 3 spare slots keep slices left behind; going back may find one or load one.
        assert!(
            up <= 1 && up + reused == 21,
            "backward to {f}: {up}/{reused}"
        );
    }
    // Direction reversal after backward motion and a jump.
    let (up, _) = t(&mut s, 16);
    assert!(up <= 1);
    let (up, reused) = t(&mut s, 38);
    // A spare slot may still hold one slice of the target; everything else is loaded.
    assert!(up >= 19 && up + reused == 21, "jump: {up}/{reused}");
    // Thickness: growing only loads the added slices.
    let q = rq(35, 35 + 24, Mode::Mip);
    let before = s.window_stats().unwrap_or_default().uploaded_slices;
    let img = s.project(q, false, &|| false).unwrap();
    assert!(same(img.values.as_slice(), &reference(&v, q)));
    // At most the 4 slices outside the previous window; spare slots may already hold some of them.
    let up = s.window_stats().unwrap().uploaded_slices - before;
    assert!((1..=4).contains(&up), "grow: {up}");
    drop(s);
    assert_eq!(c.stats().gpu_reserved, 0);
}
fn cancel_at_every_point_never_leaves_a_partial_window(backend: Backend) {
    use std::cell::Cell;
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let c = cache(&r, backend, CacheConfig::default());
    let v = volume(&r, (24, 20, 40), Pat::Noise, Fmt::S16, 1., 0.);
    let mut s = Session::with_policy(&c, &v, Policy::Window { slots: Some(4) });
    let mut cancelled = 0;
    for stop_at in 0..300u32 {
        let q = rq(
            stop_at % 20,
            stop_at % 20 + 9,
            if stop_at % 2 == 0 {
                Mode::Mip
            } else {
                Mode::MinIp
            },
        );
        let polls = Cell::new(0);
        let stop = || {
            polls.set(polls.get() + 1);
            polls.get() > stop_at % 40
        };
        match s.project(q, false, &stop) {
            Ok(img) => assert!(same(img.values.as_slice(), &reference(&v, q))),
            Err(GpuError::Cancelled) => cancelled += 1,
            Err(e) => panic!("{e:?}"),
        }
        // Whatever was cancelled, the next complete request must be exact.
        let q2 = rq((stop_at * 7) % 25, (stop_at * 7) % 25 + 8, Mode::Mip);
        let img = s.project(q2, false, &|| false).unwrap();
        assert!(
            same(img.values.as_slice(), &reference(&v, q2)),
            "after cancel at {stop_at}"
        );
    }
    assert!(cancelled > 20, "{cancelled} cancellations reached");
    drop(s);
    // Retired work finishes, then nothing stays charged.
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while c.stats().in_flight > 0 {
        assert!(std::time::Instant::now() < end);
        c.progress();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(c.stats().gpu_reserved, 0);
}
fn large_axial_volume_runs_and_other_axes_still_refuse(backend: Backend) {
    // 512 x 512 x 260 codes are 136 MiB: above the default 128 MiB binding.
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(768)));
    let c = cache(&r, backend, CacheConfig::default());
    let v = volume(&r, (512, 512, 260), Pat::Noise, Fmt::S16, 1., -100.);
    let mut s = Session::new(&c, &v);
    for (a, b, mode) in [
        (100, 120, Mode::Mip),
        (0, 259, Mode::MinIp),
        (259, 259, Mode::Mip),
        (130, 160, Mode::MinIp),
    ] {
        let q = rq(a, b, mode);
        let img = s.project(q, false, &|| false).unwrap();
        assert!(same(img.values.as_slice(), &reference(&v, q)), "{a}..{b}");
    }
    assert!(
        s.window_stats().is_some(),
        "Auto must have chosen the window"
    );
    let sag = Request {
        axis: Axis::Sagittal,
        first: 100,
        last: 103,
        mode: Mode::Mip,
    };
    assert!(matches!(
        s.project(sag, false, &|| false),
        Err(GpuError::TooLarge { .. })
    ));
    let img = s.project(sag, true, &|| false).unwrap();
    assert!(matches!(img.fallback, Some(GpuError::TooLarge { .. })));
    // Forced resident still refuses, as before.
    let mut forced = Session::with_policy(&c, &v, Policy::Resident);
    assert!(matches!(
        forced.project(rq(1, 3, Mode::Mip), false, &|| false),
        Err(GpuError::TooLarge { .. })
    ));
    drop((s, forced));
    assert_eq!(c.stats().gpu_reserved, 0);
}
fn budget_refusal_is_clean(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let v = volume(&r, (64, 64, 30), Pat::Noise, Fmt::U16, 1., 0.);
    // Not even one slot (8 KiB) fits next to the output.
    let tiny = cache(
        &r,
        backend,
        CacheConfig {
            gpu_budget: 40_000,
            ..Default::default()
        },
    );
    let mut s = Session::with_policy(&tiny, &v, Policy::Window { slots: None });
    let e = s
        .project(rq(0, 4, Mode::Mip), false, &|| false)
        .err()
        .expect("budget");
    assert!(matches!(e, GpuError::GpuBudget { .. }), "{e:?}");
    assert_eq!(tiny.stats().gpu_reserved, 0);
    // Auto turns it into the exact CPU result with the reason.
    let mut a = Session::new(&tiny, &v);
    let img = a.project(rq(0, 4, Mode::Mip), true, &|| false).unwrap();
    assert!(img.fallback.is_some());
    assert!(same(
        img.values.as_slice(),
        &reference(&v, rq(0, 4, Mode::Mip))
    ));
    // A budget that holds only a few slots still gives the exact answer (chunked).
    let small = cache(
        &r,
        backend,
        CacheConfig {
            gpu_budget: 200_000,
            ..Default::default()
        },
    );
    let mut s = Session::with_policy(&small, &v, Policy::Window { slots: None });
    let q = rq(0, 29, Mode::MinIp);
    let img = s.project(q, false, &|| false).unwrap();
    assert!(same(img.values.as_slice(), &reference(&v, q)));
    assert!(s.window_stats().unwrap().slots < 30);
    assert!(small.stats().gpu_peak <= 200_000);
}
/// 09H: with the axial pool built, probing another axis must answer "not supported", not index
/// the pool with that axis' slice numbers (more rows or columns than slices).
fn probing_another_axis_after_the_window_exists(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let c = Arc::new(cache(&r, backend, CacheConfig::default()));
    let v = volume(&r, (32, 40, 6), Pat::Noise, Fmt::S16, 1., 0.);
    let mut s = lean_gpu::slab::OwnedSession::with_policy(c, v, Policy::Window { slots: Some(3) });
    s.project(rq(0, 2, Mode::Mip), false, &|| false).unwrap();
    for (axis, first) in [(Axis::Coronal, 30), (Axis::Sagittal, 20)] {
        let q = Request {
            axis,
            first,
            last: first + 1,
            mode: Mode::Mip,
        };
        assert!(s.probe(q).supported.is_err(), "{axis:?}");
    }
}

macro_rules! on_both {
    ($($name:ident),*) => {$(
        mod $name {
            #[test]
            #[ignore = "requires a real GPU"]
            fn dx12() { super::$name(super::Backend::Dx12) }
            #[test]
            #[ignore = "requires a real GPU"]
            fn vulkan() { super::$name(super::Backend::Vulkan) }
        }
    )*};
}
on_both!(
    matches_reference,
    scrolling_uploads_only_missing_slices,
    cancel_at_every_point_never_leaves_a_partial_window,
    large_axial_volume_runs_and_other_axes_still_refuse,
    probing_another_axis_after_the_window_exists,
    budget_refusal_is_clean
);

fn thousand_moves_forward_backward_random_stay_exact(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let c = cache(&r, backend, CacheConfig::default());
    let v = volume(&r, (24, 18, 90), Pat::Noise, Fmt::S16, 1., -3.);
    let mut s = Session::with_policy(&c, &v, Policy::Window { slots: Some(14) });
    let thick = 11u32;
    let mut seed = 12345u32;
    let done = std::cell::Cell::new(0u32);
    let check_one = |s: &mut Session<'_>, f: u32, mode: Mode| {
        let q = rq(f, f + thick - 1, mode);
        let img = s.project(q, false, &|| false).unwrap();
        assert!(
            same(img.values.as_slice(), &reference(&v, q)),
            "{f} {mode:?}"
        );
        done.set(done.get() + 1);
    };
    for i in 0..1000u32 {
        check_one(
            &mut s,
            i % (90 - thick + 1),
            if i % 17 == 0 { Mode::MinIp } else { Mode::Mip },
        );
    }
    for i in 0..1000u32 {
        check_one(&mut s, (90 - thick) - i % (90 - thick + 1), Mode::Mip);
    }
    for _ in 0..1000u32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        check_one(
            &mut s,
            (seed >> 8) % (90 - thick + 1),
            if seed & 1 == 0 {
                Mode::Mip
            } else {
                Mode::MinIp
            },
        );
    }
    assert_eq!(done.get(), 3000);
    // Fast direction changes and thickness oscillation.
    for i in 0..300u32 {
        let f = if i % 2 == 0 { 20 + i % 5 } else { 25 - i % 5 };
        check_one(&mut s, f, Mode::Mip);
    }
    for t in (1..60u32).chain((1..60).rev()) {
        let q = rq(10, 10 + t - 1, Mode::MinIp);
        let img = s.project(q, false, &|| false).unwrap();
        assert!(
            same(img.values.as_slice(), &reference(&v, q)),
            "thickness {t}"
        );
    }
    drop(s);
    assert_eq!(c.stats().gpu_reserved, 0);
}
fn a_late_job_reads_its_own_slices_after_slots_were_overwritten(backend: Backend) {
    // Two sessions on one device with 3-slot pools: the second reuses nothing of the first, but a request
    // whose readback is abandoned by timeout must not corrupt the next request on the same pool.
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let c = cache(&r, backend, CacheConfig::default());
    let v = volume(&r, (48, 40, 30), Pat::SliceId, Fmt::U16, 1., 0.);
    let mut s = Session::with_policy(&c, &v, Policy::Window { slots: Some(3) });
    for i in 0..200u32 {
        let a = rq(i % 20, i % 20 + 8, Mode::Mip);
        // Abandon the read after submission, then immediately ask for different slices on the same slots.
        let stop_after_submit = std::cell::Cell::new(0u32);
        let stop = || {
            stop_after_submit.set(stop_after_submit.get() + 1);
            stop_after_submit.get() > 10 + i % 7
        };
        let _ = s.project(a, false, &stop);
        let b = rq((i * 5) % 20, (i * 5) % 20 + 6, Mode::MinIp);
        let img = s.project(b, false, &|| false).unwrap();
        assert!(
            same(img.values.as_slice(), &reference(&v, b)),
            "iteration {i}"
        );
    }
}
on_both!(
    thousand_moves_forward_backward_random_stay_exact,
    a_late_job_reads_its_own_slices_after_slots_were_overwritten
);
