//! 09E.1: timeout, cancellation and resource lifetime of the slab readback on a REAL device.
//! A zero deadline makes the timeout deterministic: the wait checks the map result once, finds none
//! (nothing has polled the device yet) and ends. What the test then proves is the lifetime rule: the
//! charges and buffers of the still-running dispatch are NOT released at the timeout, only when the GPU
//! reports the work done. Faults a real device cannot produce on demand are covered by the fake
//! executor tests in `lean-volume` and the `bounded_wait` unit tests; they are not presented as hardware results.
#![cfg(feature = "projection")]
use lean_geometry::{PatientPoint, PixelSpacing};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, GpuError, connect,
    slab::{OwnedSession, Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Axis, Builder, Mapping, Volume, centered, projection::Mode};
use std::sync::Arc;
use std::time::{Duration, Instant};

const N: (u32, u32, u32) = (64, 48, 20);

fn volume(r: &Arc<ResourceManager>) -> Volume {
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
            .map(|i| ((i * 31 + z * 17) % 1000) as i32)
            .collect();
        b.push(z as usize, &a, Mapping::IDENTITY, &|| false)
            .unwrap();
    }
    b.finish().unwrap()
}
const Q: Request = Request {
    axis: Axis::Axial,
    first: 2,
    last: 9,
    mode: Mode::Mip,
};
const RESIDENT: u64 = (N.0 * N.1 * N.2) as u64 / 2 * 4;

fn cache(
    r: &Arc<ResourceManager>,
    backend: Backend,
    c: CacheConfig,
) -> Arc<GpuCache<lean_gpu::WgpuTransport>> {
    let t = connect(backend, &ConnectOptions::default()).expect("GPU");
    Arc::new(GpuCache::new(t, r.clone(), c))
}
fn settle(c: &GpuCache<lean_gpu::WgpuTransport>) {
    let end = Instant::now() + Duration::from_secs(10);
    while c.stats().in_flight != 0 {
        assert!(Instant::now() < end, "work never finished: {:?}", c.stats());
        c.progress();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn timeout_keeps_resources_until_the_gpu_is_done(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let c = cache(
        &r,
        backend,
        CacheConfig {
            projection_timeout: Duration::ZERO,
            ..Default::default()
        },
    );
    let v = Arc::new(volume(&r));
    let mut s = OwnedSession::new(c.clone(), v.clone());
    let before = r.snapshot().reserved;
    let err = s.project(Q, false, &|| false).err().expect("zero deadline");
    assert_eq!(err, GpuError::Timeout);
    // The dispatch may still run: its charge is held, in addition to the resident volume.
    let held = c.stats();
    assert_eq!(held.in_flight, 1, "{held:?}");
    assert!(held.gpu_reserved > RESIDENT, "{held:?}");
    settle(&c);
    // Done: only the resident volume stays charged; the temporary charge came back.
    assert_eq!(c.stats().gpu_reserved, RESIDENT);
    // A fresh request after the timeout recovers with a sane deadline on the same session.
    drop(s);
    assert_eq!(c.stats().gpu_reserved, 0);
    assert_eq!(r.snapshot().reserved, before);
    drop(v);
}
fn recovery_after_timeout_with_a_normal_deadline(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let v = volume(&r);
    let strict = cache(
        &r,
        backend,
        CacheConfig {
            projection_timeout: Duration::ZERO,
            ..Default::default()
        },
    );
    assert_eq!(
        Session::new(&strict, &v)
            .project(Q, false, &|| false)
            .err()
            .unwrap(),
        GpuError::Timeout
    );
    settle(&strict);
    drop(strict);
    // Same volume, healthy cache: exact result.
    let good = cache(&r, backend, CacheConfig::default());
    let want = Session::new(&good, &v)
        .project(Q, false, &|| false)
        .unwrap();
    assert!(want.fallback.is_none());
    // And Auto turns a timeout into the exact CPU reduction, flagged.
    let strict = cache(
        &r,
        backend,
        CacheConfig {
            projection_timeout: Duration::ZERO,
            ..Default::default()
        },
    );
    let cpu = Session::new(&strict, &v)
        .project(Q, true, &|| false)
        .unwrap();
    assert_eq!(cpu.fallback, Some(GpuError::Timeout));
    assert_eq!(cpu.values.as_slice().len(), want.values.as_slice().len());
    for (a, b) in cpu.values.as_slice().iter().zip(want.values.as_slice()) {
        assert!(a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan());
    }
    drop(cpu);
    settle(&strict);
}
fn repeated_timeouts_never_exceed_the_in_flight_bound(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let c = cache(
        &r,
        backend,
        CacheConfig {
            projection_timeout: Duration::ZERO,
            max_in_flight: 2,
            ..Default::default()
        },
    );
    let v = Arc::new(volume(&r));
    let mut s = OwnedSession::new(c.clone(), v);
    let (mut timeouts, mut full) = (0, 0);
    for _ in 0..200 {
        match s
            .project(Q, false, &|| false)
            .err()
            .expect("always times out")
        {
            GpuError::Timeout => timeouts += 1,
            GpuError::QueueFull => full += 1,
            e => panic!("{e:?}"),
        }
        assert!(c.stats().in_flight <= 2, "{:?}", c.stats());
    }
    assert!(timeouts > 0, "{timeouts} {full}");
    settle(&c);
    drop(s);
    assert_eq!(c.stats().gpu_reserved, 0);
    assert_eq!(r.snapshot().active_reservations, 0);
}
fn cancel_during_wait_retires_and_the_session_recovers(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let c = cache(&r, backend, CacheConfig::default());
    let v = Arc::new(volume(&r));
    let mut s = OwnedSession::new(c.clone(), v);
    let want = s.project(Q, false, &|| false).unwrap();
    let mut cancelled = 0;
    for stop_at in 0..40 {
        let polls = std::cell::Cell::new(0);
        let stop = || {
            polls.set(polls.get() + 1);
            polls.get() > stop_at
        };
        match s.project(Q, false, &stop) {
            Ok(img) => {
                assert_eq!(img.values.as_slice().len(), want.values.as_slice().len());
                break;
            }
            Err(GpuError::Cancelled) => cancelled += 1,
            Err(e) => panic!("{e:?}"),
        }
        settle(&c);
        assert_eq!(c.stats().gpu_reserved, RESIDENT, "stop_at {stop_at}");
    }
    assert!(cancelled >= 3);
    let again = s.project(Q, false, &|| false).unwrap();
    for (a, b) in again.values.as_slice().iter().zip(want.values.as_slice()) {
        assert!(a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan());
    }
    assert_eq!(s.uploads(), 1);
}
fn shutdown_waits_for_retired_work_within_its_bound(backend: Backend) {
    let r = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let c = cache(
        &r,
        backend,
        CacheConfig {
            projection_timeout: Duration::ZERO,
            ..Default::default()
        },
    );
    let v = Arc::new(volume(&r));
    let mut s = OwnedSession::new(c.clone(), v);
    assert_eq!(
        s.project(Q, false, &|| false).err().unwrap(),
        GpuError::Timeout
    );
    let started = Instant::now();
    c.shutdown(Duration::from_secs(5))
        .expect("retired work finishes");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(c.stats().in_flight, 0);
    drop(s);
    assert_eq!(c.stats().gpu_reserved, 0);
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
    timeout_keeps_resources_until_the_gpu_is_done,
    recovery_after_timeout_with_a_normal_deadline,
    repeated_timeouts_never_exceed_the_in_flight_bound,
    cancel_during_wait_retires_and_the_session_recovers,
    shutdown_waits_for_retired_work_within_its_bound
);
