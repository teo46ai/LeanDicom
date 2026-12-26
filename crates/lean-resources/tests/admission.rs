//! Permanently impossible group, adopt accounting, reclaimable bytes per engine.
use std::time::{Duration, Instant};

use lean_resources::*;

fn req(b: ByteCount) -> ResourceRequest {
    ResourceRequest::new(ResourceClass::DecodedFrame, ResourcePriority::Visible, b)
}

#[test]
fn group_that_can_never_fit_fails_without_waiting() {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(100)));
    let t = Instant::now();
    let r = m.reserve_many_interruptible(
        &[req(ByteCount::mib(60)), req(ByteCount::mib(60))],
        Some(Duration::from_secs(10)),
        &|| false,
    );
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "must return a permanent refusal without waiting"
    );
    assert_eq!(r.err(), Some(AdmissionError::GroupNeverFits));
    assert!(!AdmissionError::GroupNeverFits.is_retriable());
    assert_eq!(m.snapshot().reserved, ByteCount::ZERO);
    // Each one fits individually.
    assert!(m.try_reserve(req(ByteCount::mib(60))).is_ok());
}

#[test]
fn class_total_and_job_count_are_checked_for_groups() {
    let lim = ResourceLimits::new(ByteCount::mib(100))
        .class_limit(ResourceClass::DecodedFrame, ByteCount::mib(50));
    let m = ResourceManager::new(lim);
    let r = m.reserve_many_interruptible(
        &[req(ByteCount::mib(30)), req(ByteCount::mib(30))],
        Some(Duration::from_secs(10)),
        &|| false,
    );
    assert_eq!(r.err(), Some(AdmissionError::GroupNeverFits));

    let mut lim = ResourceLimits::new(ByteCount::mib(100));
    lim.max_active_jobs = Some(1);
    let m = ResourceManager::new(lim);
    let t = Instant::now();
    let r = m.reserve_many_interruptible(
        &[req(ByteCount::mib(1)).job(), req(ByteCount::mib(1)).job()],
        Some(Duration::from_secs(10)),
        &|| false,
    );
    assert!(t.elapsed() < Duration::from_secs(2));
    assert_eq!(r.err(), Some(AdmissionError::GroupNeverFits));
    assert_eq!(
        m.try_reserve_many(&[req(ByteCount::mib(1)).job(), req(ByteCount::mib(1)).job()])
            .err(),
        Some(AdmissionError::GroupNeverFits)
    );
}

#[test]
fn byte_total_overflow_is_a_controlled_error() {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::new(u64::MAX)));
    let r = m.try_reserve_many(&[req(ByteCount::new(u64::MAX)), req(ByteCount::new(2))]);
    assert_eq!(r.err(), Some(AdmissionError::ArithmeticOverflow));
    assert_eq!(m.snapshot().reserved, ByteCount::ZERO);
}

#[test]
fn adopt_accounts_the_real_payload_not_the_permit() {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
    let permit = m.try_reserve(req(ByteCount::mib(10))).unwrap();
    let buf = TrackedBuffer::adopt(permit, vec![0u8; 1 << 20]).unwrap();
    let s = m.snapshot();
    assert_eq!(
        s.reserved,
        ByteCount::mib(10),
        "reserved until the end of the permit"
    );
    assert_eq!(
        s.allocated,
        ByteCount::mib(1),
        "allocation equals the real payload"
    );
    drop(buf);
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::ZERO);
    assert_eq!(s.allocated, ByteCount::ZERO);
}

#[test]
fn reclaimable_is_a_sum_of_per_owner_contributions() {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
    let (a, b) = (m.register_reclaim_owner(), m.register_reclaim_owner());
    m.set_reclaimable_for(a, ByteCount::mib(10));
    m.set_reclaimable_for(b, ByteCount::mib(20));
    assert_eq!(m.snapshot().reclaimable, ByteCount::mib(30));
    m.set_reclaimable_for(a, ByteCount::mib(5));
    assert_eq!(m.snapshot().reclaimable, ByteCount::mib(25));
    m.remove_reclaim_owner(b);
    assert_eq!(m.snapshot().reclaimable, ByteCount::mib(5));
    m.remove_reclaim_owner(a);
    assert_eq!(m.snapshot().reclaimable, ByteCount::ZERO);
}

#[test]
fn shortfall_classifies_reclaimable_and_unreclaimable_cases() {
    let frame = |b| {
        ResourceRequest::new(
            ResourceClass::DecodedFrame,
            ResourcePriority::Critical,
            ByteCount::new(b),
        )
    };
    let work = |b| {
        ResourceRequest::new(
            ResourceClass::DecodeWorking,
            ResourcePriority::Critical,
            ByteCount::new(b),
        )
    };
    let lim = ResourceLimits::new(ByteCount::new(100))
        .class_limit(ResourceClass::DecodeWorking, ByteCount::new(30));
    let m = ResourceManager::new(lim);
    let _held = m.try_reserve(frame(80)).unwrap();
    // Fits.
    assert_eq!(
        m.shortfall(&[frame(20)], ResourceClass::DecodedFrame),
        Shortfall::Fits
    );
    // 80 + 25 + 20 > 100: 25 bytes short; decoded by dropping a DecodedFrame.
    assert_eq!(
        m.shortfall(&[frame(5), work(20)], ResourceClass::DecodedFrame),
        Shortfall::Reclaim(5)
    );
    // Permanently impossible (class total): dropping does not help.
    assert_eq!(
        m.shortfall(&[work(31)], ResourceClass::DecodedFrame),
        Shortfall::Unreclaimable
    );
    // An optional job does not request reclaim.
    let opt = ResourceRequest::new(
        ResourceClass::DecodedFrame,
        ResourcePriority::Prefetch,
        ByteCount::new(30),
    );
    assert_eq!(
        m.shortfall(&[opt], ResourceClass::DecodedFrame),
        Shortfall::Unreclaimable
    );
    // Nothing is waited for at shutdown.
    m.shutdown();
    assert_eq!(
        m.shortfall(&[frame(1)], ResourceClass::DecodedFrame),
        Shortfall::Unreclaimable
    );
}
