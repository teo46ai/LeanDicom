//! Memory accounting check: reserved ≠ allocated ≠ resident ≠ available ≠ reclaimable.
use std::sync::Arc;
use std::time::Duration;

use lean_resources::*;

fn snap(avail: ByteCount, ws: Option<ByteCount>) -> MemorySnapshot {
    let mut s = MemorySnapshot::new(ByteCount::gib(16), avail);
    s.process_working_set = ws;
    s
}
fn mgr() -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::gib(4)))
}
fn dec(b: ByteCount) -> ResourceRequest {
    ResourceRequest::new(ResourceClass::DecodedFrame, ResourcePriority::Visible, b)
}

#[test]
fn a_reserved_but_not_allocated_is_never_added_back() {
    // 1 GiB reserved, 100 MiB allocated. Available RAM has already subtracted our own allocation;
    // reserved permission is not RAM.
    let p = ResourcePolicy::default();
    let s = snap(ByteCount::gib(2), Some(ByteCount::mib(100)));
    let none = compute_limits(&s, &p, OwnUsage::default());
    let a = compute_limits(
        &s,
        &p,
        OwnUsage {
            reserved: ByteCount::gib(1),
            allocated: ByteCount::mib(100),
            reclaimable: ByteCount::ZERO,
        },
    );
    assert_eq!(
        a.capacity.as_bytes() - none.capacity.as_bytes(),
        ByteCount::mib(100).as_bytes()
    );
    // The old behavior added 1 GiB: an overestimate of capacity.
    assert!(a.capacity < none.capacity.checked_add(ByteCount::gib(1)).unwrap());
}

#[test]
fn b_allocated_but_not_resident_adds_back_only_working_set() {
    let p = ResourcePolicy::default();
    let own = OwnUsage {
        reserved: ByteCount::gib(1),
        allocated: ByteCount::gib(1),
        reclaimable: ByteCount::ZERO,
    };
    let resident = compute_limits(&snap(ByteCount::gib(2), Some(ByteCount::mib(200))), &p, own);
    let base = compute_limits(
        &snap(ByteCount::gib(2), Some(ByteCount::mib(200))),
        &p,
        OwnUsage::default(),
    );
    assert_eq!(
        resident.capacity.as_bytes() - base.capacity.as_bytes(),
        ByteCount::mib(200).as_bytes()
    );
}

#[test]
fn unknown_working_set_adds_nothing_conservative() {
    let p = ResourcePolicy::default();
    let own = OwnUsage {
        reserved: ByteCount::gib(1),
        allocated: ByteCount::gib(1),
        reclaimable: ByteCount::ZERO,
    };
    let unknown = compute_limits(&snap(ByteCount::gib(2), None), &p, own);
    let base = compute_limits(&snap(ByteCount::gib(2), None), &p, OwnUsage::default());
    assert_eq!(unknown.capacity, base.capacity); // missing measurement is not invented
}

#[test]
fn c_resident_cache_still_used_by_viewers_is_not_reclaimable() {
    let m = mgr();
    let held: Vec<_> = (0..5)
        .map(|_| m.try_reserve(dec(ByteCount::mib(100))).unwrap())
        .collect();
    m.update_soft_target(ByteCount::mib(200)); // target 200 MiB; 500 MiB in use
    m.set_reclaimable(ByteCount::ZERO); // all of it in the viewer even if the cache is evicted
    let s = m.snapshot();
    assert_eq!(s.over_soft_target, ByteCount::mib(300));
    assert_eq!(s.unreclaimable_over_soft, ByteCount::mib(300));
    drop(held);
}

#[test]
fn d_fully_releasable_cache_is_reported_reclaimable() {
    let m = mgr();
    let _held: Vec<_> = (0..5)
        .map(|_| m.try_reserve(dec(ByteCount::mib(100))).unwrap())
        .collect();
    m.update_soft_target(ByteCount::mib(200));
    m.set_reclaimable(ByteCount::mib(500));
    let s = m.snapshot();
    assert_eq!(s.over_soft_target, ByteCount::mib(300));
    assert_eq!(s.unreclaimable_over_soft, ByteCount::ZERO);
}

#[test]
fn e_two_scans_and_a_decode_share_one_manager_without_double_counting() {
    let m = mgr();
    let meta = |b| {
        ResourceRequest::new(
            ResourceClass::MetadataWorking,
            ResourcePriority::Visible,
            ByteCount::new(b),
        )
    };
    let scan_a = m.try_reserve(meta(8 << 20)).unwrap();
    let scan_b = m.try_reserve(meta(8 << 20)).unwrap();
    let work = m
        .try_reserve(ResourceRequest::new(
            ResourceClass::DecodeWorking,
            ResourcePriority::Interactive,
            ByteCount::mib(4),
        ))
        .unwrap();
    let buf = TrackedBuffer::<u16>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Interactive,
        1 << 20,
        0,
    )
    .unwrap();
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::mib(8 + 8 + 4 + 2));
    assert_eq!(s.allocated, ByteCount::mib(2)); // only the real buffer
    assert_eq!(
        s.by_class[ResourceClass::MetadataWorking.index()],
        ByteCount::mib(16)
    );
    // Pressure update: capacity depends only on the 2 MiB allocated (WS unknown → 0)
    let u = m.update_pressure_with(Ok(snap(ByteCount::gib(6), None)), Duration::ZERO);
    let base = compute_limits(
        &snap(ByteCount::gib(6), None),
        &ResourcePolicy::default(),
        OwnUsage::default(),
    );
    assert_eq!(u.limits.capacity, base.capacity);
    drop((scan_a, scan_b, work));
    drop(buf);
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::ZERO);
    assert_eq!(s.allocated, ByteCount::ZERO);
}
