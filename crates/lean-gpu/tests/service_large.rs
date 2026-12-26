//! 09E.2: the async service with a volume beyond one storage binding (512 x 512 x 260 = 136 MiB of codes).
//! Axial runs on the GPU window, other axes on the CPU lane; every frame equals the CPU reference.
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

fn volume(r: &Arc<ResourceManager>, d: (u32, u32, u32), seed: u32) -> Arc<Volume> {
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
    let mut b = Builder::new(r, &planes, &|| false).unwrap();
    let m = Mapping {
        signed: true,
        slope: 1.,
        intercept: -1024.,
        padding: Some((-3000, -2900)),
    };
    for z in 0..d.2 {
        let a: Vec<i32> = (0..d.0 * d.1)
            .map(|i| {
                ((i.wrapping_mul(2654435761) ^ z.wrapping_mul(40503) ^ seed) % 2400) as i32 - 800
            })
            .collect();
        b.push(z as usize, &a, m, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}
fn direct(v: &Volume, s: Spec) -> Vec<f64> {
    let sh = v.slab_shape(s.axis, s.first, s.last).unwrap();
    let mut out = vec![f64::NAN; (sh.width * sh.height) as usize];
    v.slab_into(s.axis, s.first, s.last, s.mode, &mut out, 4, &|| false)
        .unwrap();
    out
}
fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}
fn event(svc: &Service, rx: &std::sync::mpsc::Receiver<ViewId>, v: ViewId) -> Event {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(e) = svc.take(v) {
            return e;
        }
        let left = end.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no event");
        let _ = rx.recv_timeout(left);
    }
}
fn large_volume_through_the_service(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(2048)));
    let cache = Arc::new(GpuCache::new(
        connect(backend, &ConnectOptions::default()).expect("GPU"),
        r.clone(),
        CacheConfig::default(),
    ));
    let accel = Arc::new(GpuAccelerator::new(cache));
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move |v| {
        let _ = tx.lock().unwrap().send(v);
    });
    let svc = Service::new(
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
    );
    let v = volume(&r, (512, 512, 260), 3);
    let h = svc.register(v.clone());
    let views: Vec<_> = (0..4).map(|_| svc.open_view().unwrap()).collect();
    for &w in &views {
        svc.set_volume(w, Some(h.clone()));
    }
    let cases = [
        (Axis::Axial, 100, 120, Mode::Mip, Engine::Accelerator),
        (Axis::Axial, 0, 259, Mode::MinIp, Engine::Accelerator),
        (Axis::Coronal, 200, 203, Mode::Mip, Engine::Cpu),
        (Axis::Axial, 101, 121, Mode::Mip, Engine::Accelerator),
    ];
    for (i, c) in cases.iter().enumerate() {
        svc.submit(
            views[i],
            Spec {
                axis: c.0,
                first: c.1,
                last: c.2,
                mode: c.3,
            },
        )
        .unwrap();
    }
    for (i, &w) in views.iter().enumerate() {
        let Event::Frame(d) = event(&svc, &rx, w) else {
            panic!("failed view {i}")
        };
        assert!(
            same(d.frame.values.as_slice(), &direct(&v, d.frame.spec)),
            "view {i}"
        );
        println!("view {i}: {:?} {:?}", d.frame.spec.axis, d.frame.engine);
        if cases[i].0 == Axis::Axial {
            assert_eq!(d.frame.engine, cases[i].4, "view {i}");
        }
    }
    assert_eq!(accel.resident(), 1, "four views, one window");
    // 100 volume changes with small volumes while the large one is released.
    for k in 0..100u32 {
        let small = volume(&r, (40, 30, 12), k);
        let hs = svc.register(small.clone());
        svc.set_volume(views[0], Some(hs));
        svc.submit(
            views[0],
            Spec {
                axis: Axis::Axial,
                first: 1,
                last: 5,
                mode: Mode::Mip,
            },
        )
        .unwrap();
        let Event::Frame(d) = event(&svc, &rx, views[0]) else {
            panic!("failed small {k}")
        };
        assert!(
            same(d.frame.values.as_slice(), &direct(&small, d.frame.spec)),
            "small {k}"
        );
    }
    for &w in &views {
        svc.close_view(w);
    }
    drop(h);
    svc.shutdown(Duration::from_secs(10)).unwrap();
    assert_eq!(accel.resident(), 0);
    assert_eq!(accel.cache().stats().gpu_reserved, 0);
}
#[test]
#[ignore = "requires a real GPU"]
fn large_dx12() {
    large_volume_through_the_service(Backend::Dx12)
}
#[test]
#[ignore = "requires a real GPU"]
fn large_vulkan() {
    large_volume_through_the_service(Backend::Vulkan)
}
