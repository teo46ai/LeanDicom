//! 09E.1: the async projection service with the REAL GPU lane (DX12 and Vulkan).
#![cfg(feature = "projection")]
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, connect, slab::GpuAccelerator};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::projection::Mode;
use lean_volume::service::{Config, Engine, Event, Service, Spec, ViewId, Wake};
use lean_volume::{Axis, Builder, Mapping, Volume, centered};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const N: (u32, u32, u32) = (96, 64, 40);
fn volume(r: &Arc<ResourceManager>, seed: u32) -> Arc<Volume> {
    let planes: Vec<_> = (0..N.2)
        .map(|k| {
            centered(
                Axis::Axial,
                PatientPoint::new(0., 0., f64::from(k)),
                PixelSpacing::new(1., 1.),
                N.1,
                N.0,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    for z in 0..N.2 {
        let a: Vec<i32> = (0..N.0 * N.1)
            .map(|i| {
                ((i.wrapping_mul(2654435761) ^ z.wrapping_mul(40503) ^ seed) % 1800) as i32 - 600
            })
            .collect();
        let m = Mapping {
            signed: true,
            slope: 0.5,
            intercept: -3.,
            padding: Some((-20, -10)),
        };
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn direct(v: &Volume, s: Spec) -> Vec<f64> {
    let sh = v.slab_shape(s.axis, s.first, s.last).unwrap();
    let mut out = vec![f64::NAN; (sh.width * sh.height) as usize];
    v.slab_into(s.axis, s.first, s.last, s.mode, &mut out, 2, &|| false)
        .unwrap();
    out
}
fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}
fn start(
    r: &Arc<ResourceManager>,
    backend: Backend,
    cfg: CacheConfig,
) -> (
    Service,
    Arc<GpuAccelerator>,
    std::sync::mpsc::Receiver<ViewId>,
) {
    let t = connect(backend, &ConnectOptions::default()).expect("GPU");
    let cache = Arc::new(GpuCache::new(t, r.clone(), cfg));
    let accel = Arc::new(GpuAccelerator::new(cache));
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    (
        Service::new(
            Config {
                policy: lean_volume::engine::Policy::AcceleratorFirst,
                // These tests check the accelerator lane itself; the CPU rescue has its own tests (`auto.rs`).
                rescue: lean_volume::service::RescueConfig {
                    enabled: false,
                    ..Default::default()
                },
                ..Config::default()
            },
            Some(accel.clone()),
            Some(wake),
        ),
        accel,
        rx,
    )
}
fn event(svc: &Service, rx: &std::sync::mpsc::Receiver<ViewId>, v: ViewId) -> Event {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(e) = svc.take(v) {
            return e;
        }
        let left = end.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no event");
        let _ = rx.recv_timeout(left);
    }
}
fn idle(svc: &Service) {
    let end = Instant::now() + Duration::from_secs(20);
    while {
        let s = svc.stats();
        s.queued + s.inflight > 0
    } {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn spec(first: u32, last: u32, mode: Mode, axis: Axis) -> Spec {
    Spec {
        axis,
        first,
        last,
        mode,
    }
}

fn real_lane_equals_cpu_and_views_share_one_upload(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let (svc, accel, rx) = start(&r, backend, CacheConfig::default());
    let v = volume(&r, 5);
    let h = svc.register(v.clone());
    let views: Vec<_> = (0..4).map(|_| svc.open_view().unwrap()).collect();
    for &w in &views {
        svc.set_volume(w, Some(h.clone()));
    }
    for (i, axis) in [Axis::Axial, Axis::Coronal, Axis::Sagittal, Axis::Axial]
        .into_iter()
        .enumerate()
    {
        let s = spec(
            3,
            9 + i as u32,
            if i % 2 == 0 { Mode::Mip } else { Mode::MinIp },
            axis,
        );
        svc.submit(views[i], s).unwrap();
    }
    for (i, &w) in views.iter().enumerate() {
        let Event::Frame(d) = event(&svc, &rx, w) else {
            panic!("failed")
        };
        assert_eq!(d.frame.engine, Engine::Accelerator, "view {i}");
        assert!(d.current);
        assert!(
            same(d.frame.values.as_slice(), &direct(&v, d.frame.spec)),
            "view {i}"
        );
    }
    assert_eq!(accel.resident(), 1, "one upload for the shared volume");
    assert!(accel.cache().stats().gpu_reserved > 0);
    for &w in &views {
        svc.close_view(w);
    }
    assert_eq!(accel.resident(), 0, "last view gone: upload released");
    assert_eq!(accel.cache().stats().gpu_reserved, 0);
    svc.shutdown(Duration::from_secs(5)).unwrap();
}
fn drag_1000_on_the_real_lane_ends_correct_and_bounded(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let (svc, accel, rx) = start(&r, backend, CacheConfig::default());
    let v = volume(&r, 6);
    let h = svc.register(v.clone());
    let view = svc.open_view().unwrap();
    svc.set_volume(view, Some(h));
    let mut last = None;
    let mut frames = 0u32;
    for n in 0..1000u32 {
        let f = n % 30;
        let s = spec(
            f,
            f + 1 + n % 6,
            if n % 5 == 0 { Mode::MinIp } else { Mode::Mip },
            Axis::Axial,
        );
        svc.submit(view, s).unwrap();
        last = Some(s);
        while let Some(Event::Frame(d)) = svc.take(view) {
            frames += 1;
            assert_eq!(d.frame.view, view);
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    idle(&svc);
    let mut fin = None;
    while let Some(e) = svc.take(view) {
        fin = Some(e);
    }
    let _ = rx.try_recv();
    if let Some(Event::Frame(d)) = fin {
        frames += 1;
        assert_eq!(d.frame.spec, last.unwrap());
        assert!(d.current);
        assert!(same(d.frame.values.as_slice(), &direct(&v, last.unwrap())));
    } else {
        panic!("no final frame");
    }
    let st = svc.stats();
    assert!(st.max_queue_depth <= 1, "{st:?}");
    assert!(frames >= 20, "{frames} frames");
    assert_eq!(accel.cache().stats().in_flight, 0);
    svc.shutdown(Duration::from_secs(5)).unwrap();
    assert_eq!(accel.cache().stats().gpu_reserved, 0);
}
fn a_gpu_timeout_is_served_by_the_cpu_lane_with_the_same_identity(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let (svc, accel, rx) = start(
        &r,
        backend,
        CacheConfig {
            projection_timeout: Duration::ZERO,
            ..Default::default()
        },
    );
    let v = volume(&r, 7);
    let h = svc.register(v.clone());
    let view = svc.open_view().unwrap();
    svc.set_volume(view, Some(h));
    let s = spec(2, 8, Mode::Mip, Axis::Coronal);
    let seq = svc.submit(view, s).unwrap();
    let Event::Frame(d) = event(&svc, &rx, view) else {
        panic!("failed")
    };
    assert_eq!((d.seq, d.frame.engine), (seq, Engine::Cpu));
    assert!(
        d.frame
            .fallback
            .as_deref()
            .is_some_and(|m| m.contains("Timeout"))
    );
    assert!(same(d.frame.values.as_slice(), &direct(&v, s)));
    // Retired GPU work still holds its charge until it ends; shutdown waits for it.
    svc.shutdown(Duration::from_secs(10)).unwrap();
    assert_eq!(accel.cache().stats().in_flight, 0);
    assert_eq!(accel.cache().stats().gpu_reserved, 0);
}
/// 09E.3: `Policy::Auto` with the CPU rescue ON, on the real device. Whatever the router and the rescue do, every
/// delivered frame equals the serial reference, the last request wins, nothing is published twice, and all
/// reservations return to zero. (Which engine served each frame is timing dependent and is only reported.)
fn auto_on_the_real_device_is_exact_and_ends_clean(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let t = connect(backend, &ConnectOptions::default()).expect("GPU");
    let cache = Arc::new(GpuCache::new(t, r.clone(), CacheConfig::default()));
    let accel = Arc::new(GpuAccelerator::new(cache));
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    let svc = Service::new(Config::default(), Some(accel.clone()), Some(wake));
    let v = volume(&r, 8);
    let h = svc.register(v.clone());
    let view = svc.open_view().unwrap();
    svc.set_volume(view, Some(h));
    let (mut gpu, mut cpu) = (0u32, 0u32);
    let mut seen = std::collections::HashSet::new();
    for n in 0..300u32 {
        let f = n % 30;
        let s = spec(
            f,
            f + 1 + n % 6,
            if n % 5 == 0 { Mode::MinIp } else { Mode::Mip },
            Axis::Axial,
        );
        let seq = svc.submit(view, s).unwrap();
        let Event::Frame(d) = event(&svc, &rx, view) else {
            panic!("failed")
        };
        assert_eq!((d.seq, d.frame.spec), (seq, s));
        assert!(seen.insert(d.seq), "published twice");
        assert!(
            same(d.frame.values.as_slice(), &direct(&v, s)),
            "request {n}"
        );
        match d.frame.engine {
            Engine::Accelerator => gpu += 1,
            Engine::Cpu => cpu += 1,
        }
    }
    println!("{backend:?}: auto served {gpu} frames on the accelerator, {cpu} on the CPU");
    assert_eq!(svc.stats().errors_delivered, 0);
    svc.close_view(view);
    svc.shutdown(Duration::from_secs(10)).unwrap();
    assert_eq!(accel.cache().stats().in_flight, 0);
    assert_eq!(accel.cache().stats().gpu_reserved, 0);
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
    real_lane_equals_cpu_and_views_share_one_upload,
    drag_1000_on_the_real_lane_ends_correct_and_bounded,
    a_gpu_timeout_is_served_by_the_cpu_lane_with_the_same_identity,
    auto_on_the_real_device_is_exact_and_ends_clean
);
