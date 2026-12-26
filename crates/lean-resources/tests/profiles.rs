//! Synthetic memory profiles (fake provider). The numbers are the output of the default policy;
//! they are not clinical or universal optima.

use lean_resources::*;

fn profile(
    name: &str,
    total: ByteCount,
    avail: ByteCount,
    load: Option<u8>,
) -> EffectiveResourceLimits {
    let p = ResourcePolicy::default();
    let mut s = MemorySnapshot::new(total, avail);
    s.load_percent = load;
    let l = compute_limits(&s, &p, OwnUsage::default());
    println!(
        "{name}: pressure={:?} hard={} soft={} fg_headroom={} bg_allow={} decode={} cache={} volume_max={}",
        l.pressure,
        l.hard_limit,
        l.soft_target,
        l.foreground_headroom,
        l.background_allowance,
        l.decode_working_budget,
        l.cache_target,
        l.volume_max_bytes
    );
    // invariants
    assert!(l.soft_target <= l.hard_limit);
    assert!(l.foreground_headroom <= l.soft_target);
    assert_eq!(
        l.background_allowance,
        l.soft_target.saturating_sub(l.foreground_headroom)
    );
    assert!(l.cache_target <= l.soft_target);
    assert!(l.decode_working_budget <= l.soft_target);
    assert!(l.volume_max_bytes <= l.soft_target);
    l
}

#[test]
fn synthetic_profiles_a_to_h() {
    let (g, m) = (ByteCount::gib, ByteCount::mib);
    let a = profile("A 4GiB/600MiB", g(4), m(600), None);
    let b = profile("B 8GiB/2GiB", g(8), g(2), None);
    let c = profile("C 16GiB/6GiB", g(16), g(6), None);
    let d = profile("D 32GiB/20GiB", g(32), g(20), None);
    let e = profile("E 64GiB/48GiB", g(64), g(48), None);
    let f = profile("F 32GiB/300MiB", g(32), m(300), None);
    let gg = profile("G 16GiB/load95", g(16), g(6), Some(95));
    let h = fallback_limits(&ResourcePolicy::default());
    println!(
        "H provider unavailable: pressure={:?} hard={} soft={} fg_headroom={} bg_allow={} decode={} cache={} volume_max={}",
        h.pressure,
        h.hard_limit,
        h.soft_target,
        h.foreground_headroom,
        h.background_allowance,
        h.decode_working_budget,
        h.cache_target,
        h.volume_max_bytes
    );
    assert_eq!(a.pressure, PressureLevel::High); // 600 MiB < 1 GiB
    assert_eq!(b.pressure, PressureLevel::Normal);
    assert_eq!(c.pressure, PressureLevel::Normal);
    assert_eq!(d.pressure, PressureLevel::Normal);
    assert_eq!(e.pressure, PressureLevel::Normal);
    assert_eq!(f.pressure, PressureLevel::Critical);
    assert_eq!(gg.pressure, PressureLevel::Critical);
    assert!(!h.provider_available);
    // The ceiling grows as RAM grows (at the same pressure level)
    assert!(
        b.hard_limit < c.hard_limit && c.hard_limit < d.hard_limit && d.hard_limit <= e.hard_limit
    );
    // A machine with lots of RAM but under pressure gets a smaller soft target than a machine with
    // plenty of RAM
    assert!(f.soft_target < d.soft_target);
    // Under critical pressure the cache proposal stays below the C++ reference (16 MiB)
    assert!(f.cache_target <= m(16) && gg.cache_target <= m(16));
    assert!(a.cache_target <= m(32));
    // A 2000 MiB volume is not proposed on a 4 GiB machine; it is proposed on 64 GiB
    assert!(a.volume_max_bytes < m(2000));
    assert!(e.volume_max_bytes >= m(2000));
}

#[test]
fn a_short_commit_charge_limits_capacity_like_short_physical_memory() {
    use lean_resources::{ByteCount, MemorySnapshot, OwnUsage, ResourcePolicy, compute_limits};
    let p = ResourcePolicy::default();
    let mut s = MemorySnapshot::new(ByteCount::gib(32), ByteCount::gib(24));
    let roomy = compute_limits(&s, &p, OwnUsage::default());
    s.commit_available = Some(ByteCount::gib(4));
    let tight = compute_limits(&s, &p, OwnUsage::default());
    assert!(tight.soft_target < roomy.soft_target);
    assert!(
        tight.soft_target <= ByteCount::gib(1),
        "{}",
        tight.soft_target
    );
}
