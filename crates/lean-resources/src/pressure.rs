//! Memory pressure level and hysteresis controller. The clock is injected (`now`), so tests do not
//! wait for real time.

use std::time::Duration;

use crate::bytes::ByteCount;
use crate::error::ProviderError;
use crate::policy::{
    EffectiveResourceLimits, OwnUsage, ResourcePolicy, classify, compute_limits_with_hard, derive,
    fallback_limits,
};
use crate::provider::MemorySnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PressureLevel {
    Normal,
    Elevated,
    High,
    Critical,
}

impl PressureLevel {
    pub const fn index(self) -> usize {
        self as usize
    }
    const fn better(self) -> Self {
        match self {
            Self::Critical => Self::High,
            Self::High => Self::Elevated,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressureUpdate {
    pub limits: EffectiveResourceLimits,
    /// Whether the level changed in this update (previous, new).
    pub transition: Option<(PressureLevel, PressureLevel)>,
    /// Are the applied values behind the raw calculation (recovery in progress)?
    pub recovering: bool,
}

/// Shrinks immediately on deterioration; on recovery, grows gradually after consecutive healthy
/// samples and a wait period.
#[derive(Debug)]
pub struct PressureController {
    policy: ResourcePolicy,
    applied: Option<EffectiveResourceLimits>,
    healthy_streak: u32,
    last_change: Duration,
}

impl PressureController {
    pub fn new(policy: ResourcePolicy) -> Self {
        Self {
            policy,
            applied: None,
            healthy_streak: 0,
            last_change: Duration::ZERO,
        }
    }

    pub fn policy(&self) -> &ResourcePolicy {
        &self.policy
    }

    pub fn applied(&self) -> Option<EffectiveResourceLimits> {
        self.applied
    }

    /// `own`: the manager's own usage (only allocated and resident bytes are added back).
    pub fn update(
        &mut self,
        sample: Result<MemorySnapshot, ProviderError>,
        own: OwnUsage,
        hard: ByteCount,
        now: Duration,
    ) -> PressureUpdate {
        let raw = match sample {
            Ok(s) if s.validate().is_ok() => compute_limits_with_hard(&s, &self.policy, own, hard),
            _ => fallback_limits(&self.policy),
        };
        let Some(cur) = self.applied else {
            self.applied = Some(raw);
            self.last_change = now;
            return PressureUpdate {
                limits: raw,
                transition: None,
                recovering: false,
            };
        };
        let worse = raw.pressure > cur.pressure || raw.soft_target < cur.soft_target;
        let next = if worse {
            self.healthy_streak = 0;
            self.last_change = now;
            raw
        } else if raw.pressure == cur.pressure && raw.soft_target == cur.soft_target {
            self.healthy_streak = 0;
            // Same level/target: derived fields (decode, cache) match the raw value.
            raw
        } else {
            self.healthy_streak = self.healthy_streak.saturating_add(1);
            let cooled = now.saturating_sub(self.last_change) >= self.policy.recovery_cooldown;
            if self.healthy_streak >= self.policy.recovery_samples && cooled {
                self.healthy_streak = 0;
                self.last_change = now;
                let level = if raw.pressure < cur.pressure {
                    cur.pressure.better().max(raw.pressure)
                } else {
                    cur.pressure
                };
                let step = raw
                    .soft_target
                    .percent(self.policy.recovery_step_percent)
                    .unwrap_or(raw.soft_target)
                    .max(ByteCount::mib(1));
                let soft = cur
                    .soft_target
                    .checked_add(step)
                    .unwrap_or(raw.soft_target)
                    .min(raw.soft_target);
                let full = soft == raw.soft_target && level == raw.pressure;
                let cap = if full { raw.capacity } else { cur.capacity };
                derive(
                    &self.policy,
                    level,
                    raw.hard_limit,
                    soft,
                    cap,
                    raw.provider_available,
                )
            } else {
                // No growth yet: soft/level is kept; only fields that do not exceed the limit stay
                // current.
                derive(
                    &self.policy,
                    cur.pressure,
                    raw.hard_limit,
                    cur.soft_target.min(raw.hard_limit),
                    cur.capacity,
                    raw.provider_available,
                )
            }
        };
        let transition = (next.pressure != cur.pressure).then_some((cur.pressure, next.pressure));
        let recovering = next.soft_target < raw.soft_target || next.pressure > raw.pressure;
        self.applied = Some(next);
        PressureUpdate {
            limits: next,
            transition,
            recovering,
        }
    }

    /// Raw (no hysteresis) level; for diagnostics.
    pub fn classify(&self, s: &MemorySnapshot) -> PressureLevel {
        classify(s, &self.policy)
    }
}
