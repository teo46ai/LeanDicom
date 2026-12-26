use std::time::{Duration, Instant};

use lean_platform_windows::*;
use lean_resources::*;

#[test]
fn mock_raw_values_convert_and_validate() {
    let raw = RawSystemMemory {
        total_phys: 16 << 30,
        avail_phys: 6 << 30,
        load_percent: 62,
        avail_commit: 20 << 30,
    };
    let s = to_snapshot(
        raw,
        Some(RawProcessMemory {
            working_set: 100 << 20,
            private_bytes: 120 << 20,
        }),
        Duration::from_secs(1),
    );
    assert_eq!(s.validate(), Ok(()));
    assert_eq!(s.load_percent, Some(62));
    assert_eq!(s.process_working_set, Some(ByteCount::mib(100)));
    assert_eq!(s.commit_available, Some(ByteCount::gib(20)));
    let none = to_snapshot(raw, None, Duration::ZERO);
    assert!(none.process_working_set.is_none() && none.process_private.is_none());
    let bad = RawSystemMemory {
        load_percent: 4_000_000_000,
        ..raw
    };
    assert_eq!(to_snapshot(bad, None, Duration::ZERO).load_percent, None);
}

#[cfg(windows)]
#[test]
fn real_windows_sample_is_sane_and_cheap() {
    let p = WindowsMemoryProvider::new();
    let s = p.sample().expect("GlobalMemoryStatusEx");
    println!(
        "REAL total={} available={} load={:?}% working_set={:?} private={:?} commit_available={:?}",
        s.total_physical,
        s.available_physical,
        s.load_percent,
        s.process_working_set,
        s.process_private,
        s.commit_available
    );
    assert_eq!(s.validate(), Ok(()));
    assert!(s.total_physical >= ByteCount::mib(256));
    assert!(s.load_percent.is_some_and(|l| l <= 100));
    let ws = s.process_working_set.expect("process info");
    let private = s.process_private.expect("private bytes");
    assert!(ws > ByteCount::ZERO && private > ByteCount::ZERO);
    assert!(ws < s.total_physical);
    let t = Instant::now();
    let n = 2000;
    for _ in 0..n {
        p.sample().unwrap();
    }
    let per = t.elapsed() / n;
    println!("REAL sample cost: {per:?} per call");
    assert!(
        per < Duration::from_millis(5),
        "sampling must be cheap: {per:?}"
    );
}

#[cfg(windows)]
#[test]
fn real_provider_drives_manager_and_sampler() {
    let prov = std::sync::Arc::new(WindowsMemoryProvider::new());
    let m = ResourceManager::from_provider(ResourcePolicy::default(), prov);
    let snap = m.snapshot();
    println!(
        "REAL hard={} soft={} pressure={:?}",
        snap.hard_limit, snap.effective.soft_target, snap.effective.pressure
    );
    assert!(snap.hard_limit >= ResourcePolicy::default().hard_floor);
    let sampler = PressureSampler::spawn(m.clone(), Duration::from_millis(5));
    let end = Instant::now() + Duration::from_secs(10);
    while sampler.samples() < 3 {
        assert!(Instant::now() < end);
        std::thread::yield_now();
    }
    drop(sampler);
    let e = m.effective_limits();
    println!(
        "REAL after sampling: soft={} cache_target={} decode={} provider_available={}",
        e.soft_target, e.cache_target, e.decode_working_budget, e.provider_available
    );
    assert!(e.provider_available);
    assert!(e.soft_target <= m.snapshot().hard_limit);
}
