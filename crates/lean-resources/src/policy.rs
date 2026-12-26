//! Pure policy: `MemorySnapshot + ResourcePolicy (+ current reservation) →
//! EffectiveResourceLimits`. No system call, no clock, no side effect: fully deterministic.
//!
//! No double subtraction: the measured "available RAM" has already had our own memory subtracted,
//! so capacity = reserved + (available − OS share). The pressure multiplier is applied to the
//! configured ceiling and taken with `min`; the two are not multiplied.

use std::time::Duration;

use crate::bytes::ByteCount;
use crate::pressure::PressureLevel;
use crate::provider::MemorySnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressureThresholds {
    pub critical_available: ByteCount,
    pub critical_load: u8,
    pub high_available: ByteCount,
    pub high_load: u8,
    /// Percentage of total RAM.
    pub elevated_available_percent: u32,
    pub elevated_load: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourcePolicy {
    pub hard_percent_of_total: u32,
    pub hard_floor: ByteCount,
    pub hard_cap: ByteCount,
    pub os_reserve_floor: ByteCount,
    pub os_reserve_percent: u32,
    pub soft_floor: ByteCount,
    /// Configured ceiling multiplier (percent) by pressure level: Normal, Elevated, High, Critical.
    pub level_percent: [u32; 4],
    pub thresholds: PressureThresholds,
    pub headroom_percent: u32,
    pub headroom_floor: ByteCount,
    /// Cache target upper bound by level (C++: High=32 MiB, Critical=16 MiB).
    pub cache_cap: [ByteCount; 4],
    pub cache_percent_of_soft: u32,
    pub cache_floor: ByteCount,
    pub decode_min: ByteCount,
    pub decode_max: ByteCount,
    pub volume_percent_of_soft: u32,
    pub recovery_samples: u32,
    pub recovery_cooldown: Duration,
    pub recovery_step_percent: u32,
    pub fallback_hard: ByteCount,
    pub fallback_soft: ByteCount,
}

impl Default for ResourcePolicy {
    /// Assumptions are for testability; they are NOT clinical or universal optima.
    fn default() -> Self {
        Self {
            hard_percent_of_total: 25,
            hard_floor: ByteCount::mib(256),
            hard_cap: ByteCount::gib(16),
            os_reserve_floor: ByteCount::mib(512),
            os_reserve_percent: 10,
            soft_floor: ByteCount::mib(32),
            level_percent: [100, 75, 50, 25],
            thresholds: PressureThresholds {
                critical_available: ByteCount::mib(512),
                critical_load: 92,
                high_available: ByteCount::mib(1024),
                high_load: 85,
                elevated_available_percent: 15,
                elevated_load: 75,
            },
            headroom_percent: 25,
            headroom_floor: ByteCount::mib(16),
            cache_cap: [
                ByteCount::mib(256),
                ByteCount::mib(128),
                ByteCount::mib(32),
                ByteCount::mib(16),
            ],
            cache_percent_of_soft: 25,
            cache_floor: ByteCount::mib(4),
            decode_min: ByteCount::mib(64),
            decode_max: ByteCount::mib(512),
            volume_percent_of_soft: 60,
            recovery_samples: 3,
            recovery_cooldown: Duration::from_secs(5),
            recovery_step_percent: 25,
            fallback_hard: ByteCount::mib(512),
            fallback_soft: ByteCount::mib(256),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveResourceLimits {
    pub pressure: PressureLevel,
    pub hard_limit: ByteCount,
    pub soft_target: ByteCount,
    pub foreground_headroom: ByteCount,
    /// `soft_target − foreground_headroom`: total share for optional jobs.
    pub background_allowance: ByteCount,
    pub decode_working_budget: ByteCount,
    /// PROPOSAL: cache target. Separate from the global limit; the cache manager applies it.
    pub cache_target: ByteCount,
    /// PROPOSAL: the largest size a single volume may be accepted at.
    pub volume_max_bytes: ByteCount,
    /// Measured (or fallback) capacity; for re-deriving during recovery.
    pub capacity: ByteCount,
    pub provider_available: bool,
}

/// The manager's own usage. The concepts cannot be used in place of each other: `reserved` is
/// permission (it may not be RAM yet), `allocated` is really allocated buffer payload,
/// `reclaimable` is the bytes the cache may release (no external owner).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OwnUsage {
    pub reserved: ByteCount,
    pub allocated: ByteCount,
    pub reclaimable: ByteCount,
}

pub fn classify(s: &MemorySnapshot, p: &ResourcePolicy) -> PressureLevel {
    let t = &p.thresholds;
    let load = s.load_percent;
    let avail = s.available_physical;
    if avail < t.critical_available || load.is_some_and(|l| l >= t.critical_load) {
        return PressureLevel::Critical;
    }
    if avail < t.high_available || load.is_some_and(|l| l >= t.high_load) {
        return PressureLevel::High;
    }
    let elevated_floor = s
        .total_physical
        .percent(t.elevated_available_percent)
        .unwrap_or(ByteCount::ZERO);
    if avail < elevated_floor || load.is_some_and(|l| l >= t.elevated_load) {
        return PressureLevel::Elevated;
    }
    PressureLevel::Normal
}

/// Configured hard limit (from total RAM, independent of instantaneous pressure).
pub fn hard_limit_for(total: ByteCount, p: &ResourcePolicy) -> ByteCount {
    total
        .percent(p.hard_percent_of_total)
        .unwrap_or(p.hard_cap)
        .max(p.hard_floor)
        .min(p.hard_cap)
}

pub(crate) fn derive(
    p: &ResourcePolicy,
    level: PressureLevel,
    hard: ByteCount,
    soft: ByteCount,
    capacity: ByteCount,
    provider_available: bool,
) -> EffectiveResourceLimits {
    let soft = soft.min(hard);
    let half = ByteCount::new(soft.as_bytes() / 2);
    let headroom = soft
        .percent(p.headroom_percent)
        .unwrap_or(soft)
        .max(p.headroom_floor)
        .min(half);
    let cache = soft
        .percent(p.cache_percent_of_soft)
        .unwrap_or(soft)
        .min(p.cache_cap[level.index()])
        .max(p.cache_floor)
        .min(soft);
    let decode = ByteCount::new(capacity.as_bytes() / 4)
        .max(p.decode_min)
        .min(p.decode_max)
        .min(half)
        .max(ByteCount::mib(1))
        .min(soft);
    EffectiveResourceLimits {
        pressure: level,
        hard_limit: hard,
        soft_target: soft,
        foreground_headroom: headroom,
        background_allowance: soft.saturating_sub(headroom),
        decode_working_budget: decode,
        cache_target: cache,
        volume_max_bytes: soft.percent(p.volume_percent_of_soft).unwrap_or(soft),
        capacity,
        provider_available,
    }
}

pub fn compute_limits(
    s: &MemorySnapshot,
    p: &ResourcePolicy,
    own: OwnUsage,
) -> EffectiveResourceLimits {
    compute_limits_with_hard(s, p, own, hard_limit_for(s.total_physical, p))
}

/// `hard`: the manager's configured hard limit (not a value derived by the policy).
pub fn compute_limits_with_hard(
    s: &MemorySnapshot,
    p: &ResourcePolicy,
    own: OwnUsage,
    hard: ByteCount,
) -> EffectiveResourceLimits {
    let level = classify(s, p);
    let os_reserve = s
        .total_physical
        .percent(p.os_reserve_percent)
        .unwrap_or(p.os_reserve_floor)
        .max(p.os_reserve_floor);
    // The measured available RAM has already had our PHYSICALLY resident memory subtracted. We add
    // back only: min(allocated, process working set). The reservation (permission not yet
    // allocated) is not real RAM and is NEVER added. If the working set is unknown, nothing is
    // added (conservative: no measurement is invented; our own memory is treated as subtracted
    // twice). Whichever is smaller of physical memory and (if known) the remaining commit headroom;
    // the system share is subtracted once from both. Both already exclude our own usage (see
    // `addback` below).
    let free = s
        .commit_available
        .map_or(s.available_physical, |c| c.min(s.available_physical));
    let usable_now = free.saturating_sub(os_reserve);
    let addback = s
        .process_working_set
        .map_or(ByteCount::ZERO, |ws| ws.min(own.allocated));
    let capacity = addback.checked_add(usable_now).unwrap_or(hard);
    let configured_ceiling = hard.percent(p.level_percent[level.index()]).unwrap_or(hard);
    let soft = configured_ceiling.min(capacity).max(p.soft_floor).min(hard);
    derive(p, level, hard, soft, capacity, true)
}

/// Conservative fallback if the provider is missing or fails. Hardware information is not invented:
/// configured constants.
pub fn fallback_limits(p: &ResourcePolicy) -> EffectiveResourceLimits {
    derive(
        p,
        PressureLevel::Elevated,
        p.fallback_hard,
        p.fallback_soft.min(p.fallback_hard),
        p.fallback_soft,
        false,
    )
}
