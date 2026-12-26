//! End to end: synthetic DICOM series → reader → catalog → `VolumeProvider` → `Service` (Auto and
//! forced GPU, DX12 and Vulkan). Each delivered frame must be BIT FOR BIT equal both to the CPU
//! reference AND to the independent analytic expectation. Requires a real GPU (`--ignored`,
//! `--test-threads=1`). Synthetic data only.
#![cfg(feature = "projection")]
#![allow(clippy::field_reassign_with_default)]

#[path = "../../lean-series-volume/tests/common/mod.rs"]
mod common;

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{FileOrder, Format, Spec, TempDir, only_key, scan};
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, connect, slab::GpuAccelerator};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_series_volume::{ProviderConfig, VolumeProvider};
use lean_volume::projection::Mode;
use lean_volume::service::{Config, Engine, Event, Service, Spec as Slab, ViewId, Wake};
use lean_volume::{Axis, Volume};

fn series(spec: &Spec) -> (Arc<ResourceManager>, Arc<Volume>, TempDir) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let dir = TempDir::new(spec.tag);
    spec.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, spec.study, spec.series);
    let p = VolumeProvider::new(m.clone(), ProviderConfig::default());
    let v = p
        .request(&index, &key, None, None)
        .expect("istek")
        .wait(Duration::from_secs(60))
        .expect("timeout")
        .expect("kurulum");
    p.shutdown();
    (m, v, dir)
}

fn cpu(v: &Volume, s: Slab) -> Vec<f64> {
    let sh = v.slab_shape(s.axis, s.first, s.last).unwrap();
    let mut out = vec![f64::NAN; (sh.width * sh.height) as usize];
    v.slab_into(s.axis, s.first, s.last, s.mode, &mut out, 2, &|| false)
        .unwrap();
    out
}

fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
}

/// Independent expectation for an axial slab (on calibrated values, padding excluded).
fn analytic(spec: &Spec, s: Slab) -> Vec<f64> {
    let per = usize::from(spec.cols) * usize::from(spec.rows);
    (0..per)
        .map(|i| {
            let mut best = f64::NAN;
            for k in s.first..=s.last {
                let e = spec.expected(k as usize, i);
                if e.is_nan() {
                    continue;
                }
                best = if best.is_nan() {
                    e
                } else if s.mode == Mode::Mip {
                    best.max(e)
                } else {
                    best.min(e)
                };
            }
            best
        })
        .collect()
}

struct Rig {
    svc: Service,
    accel: Arc<GpuAccelerator>,
    rx: std::sync::mpsc::Receiver<ViewId>,
}

fn rig(m: &Arc<ResourceManager>, backend: Backend, forced: bool) -> Rig {
    let t = connect(backend, &ConnectOptions::default()).expect("GPU");
    let cache = Arc::new(GpuCache::new(t, m.clone(), CacheConfig::default()));
    let accel = Arc::new(GpuAccelerator::new(cache));
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    let mut cfg = Config::default();
    if forced {
        cfg.policy = lean_volume::engine::Policy::AcceleratorFirst;
        cfg.rescue.enabled = false;
    }
    Rig {
        svc: Service::new(cfg, Some(accel.clone()), Some(wake)),
        accel,
        rx,
    }
}

fn frame(r: &Rig, v: ViewId) -> lean_volume::service::Delivery {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        match r.svc.take(v) {
            Some(Event::Frame(d)) => return d,
            Some(Event::Failed { error, .. }) => panic!("error: {error:?}"),
            None => {
                let left = end.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "no event");
                let _ = r.rx.recv_timeout(left);
            }
        }
    }
}

/// Requests all axis/mode/spacing combinations for a series in order; each frame must equal the
/// CPU. `axial_analytic`: axial frames are also compared with the independent expectation.
fn drive(
    spec: &Spec,
    backend: Backend,
    forced: bool,
    expect_gpu: Option<bool>,
    axial_analytic: bool,
) {
    let (m, v, _d) = series(spec);
    let r = rig(&m, backend, forced);
    let h = r.svc.register(v.clone());
    let view = r.svc.open_view().unwrap();
    r.svc.set_volume(view, Some(h));
    let n = spec.n as u32;
    let mut served_gpu = 0;
    let mut total = 0;
    for axis in [Axis::Axial, Axis::Coronal, Axis::Sagittal] {
        for mode in [Mode::Mip, Mode::MinIp] {
            for (a, b) in [
                (0u32, 0u32),
                (1, 4),
                (n / 2, n / 2 + 2),
                (0, n - 1),
                (n - 1, n - 1),
            ] {
                let last_axis = match axis {
                    Axis::Axial => n,
                    Axis::Coronal => u32::from(spec.rows),
                    Axis::Sagittal => u32::from(spec.cols),
                };
                let s = Slab {
                    axis,
                    first: a.min(last_axis - 1),
                    last: b.min(last_axis - 1),
                    mode,
                };
                r.svc.submit(view, s).unwrap();
                let d = frame(&r, view);
                assert!(
                    same(d.frame.values.as_slice(), &cpu(&v, d.frame.spec)),
                    "{axis:?} {mode:?} {a}..{b}: differs from CPU"
                );
                if axial_analytic && axis == Axis::Axial {
                    assert!(
                        same(d.frame.values.as_slice(), &analytic(spec, d.frame.spec)),
                        "{mode:?} {a}..{b}: differs from analytic expectation"
                    );
                }
                if d.frame.engine == Engine::Accelerator {
                    served_gpu += 1;
                }
                total += 1;
            }
        }
    }
    println!(
        "{backend:?} forced={forced} {}: {served_gpu}/{total} frames on GPU",
        spec.tag
    );
    match expect_gpu {
        Some(true) => assert!(served_gpu > 0, "GPU was never used"),
        Some(false) => assert_eq!(
            served_gpu, 0,
            "a volume not suitable for the GPU ran on the GPU"
        ),
        None => {}
    }
    assert_eq!(r.svc.stats().errors_delivered, 0);
    r.svc.close_view(view);
    r.svc.shutdown(Duration::from_secs(10)).unwrap();
    assert_eq!(r.accel.cache().stats().gpu_reserved, 0);
    drop(v);
}

fn base(tag: &'static str) -> Spec {
    let mut s = Spec::ct(24);
    s.tag = tag;
    s.rows = 48;
    s.cols = 64;
    s.order = FileOrder::Shuffled;
    s
}

fn forced_gpu_axial_and_rotated_series_are_served_by_the_gpu_and_exact(b: Backend) {
    for format in Format::all() {
        let mut s = base("gpu-axial");
        s.format = format;
        drive(&s, b, true, Some(true), true);
        let mut r = base("gpu-rot");
        r.format = format;
        let (c, sn) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        r.xdir = [c, sn, 0.0];
        r.ydir = [-sn, c, 0.0];
        r.study = 2;
        drive(&r, b, true, Some(true), true);
    }
}

fn auto_with_rescue_on_is_exact_for_every_series_kind(b: Backend) {
    let plain = base("auto-plain");
    drive(&plain, b, false, None, true);
    // Gantry tilt: not suitable for the GPU; Auto runs it on the CPU, and the result is still
    // complete.
    let mut tilt = base("auto-tilt");
    tilt.shear = [0.0, 1.7, 0.0];
    tilt.study = 3;
    drive(&tilt, b, false, Some(false), false);
    // Mixed calibration: not suitable for the GPU.
    fn per(k: usize) -> (f64, f64) {
        if k.is_multiple_of(2) {
            (1.0, -1024.0)
        } else {
            (2.0, -500.5)
        }
    }
    let mut mix = base("auto-mix");
    mix.per_slice = Some(per);
    mix.study = 4;
    drive(&mix, b, false, Some(false), true);
    // Negative slope and MONOCHROME1.
    let mut neg = base("auto-neg");
    neg.slope = -0.75;
    neg.intercept = 300.5;
    neg.mono1 = true;
    neg.study = 5;
    drive(&neg, b, false, None, true);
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
    forced_gpu_axial_and_rotated_series_are_served_by_the_gpu_and_exact,
    auto_with_rescue_on_is_exact_for_every_series_kind
);
