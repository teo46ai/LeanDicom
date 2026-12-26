//! An adaptive, deterministic prefetch planner (it knows nothing of the UI, the disk, the clock or
//! the engine). Time is injected by the caller (`NavigationSample::at`). The constants are
//! UNMEASURED starting candidates; they are not a universal optimum and can be configured.
//!
//! estimated_ahead = ceil(|speed| [slices/s] × latency [s]) + safety_margin, then limited by [min,
//! max], the end of the series, cache room, budget room, queue room and the pressure level.

use std::time::Duration;

use lean_resources::PressureLevel;

use crate::navigation::NavigationOrder;

#[derive(Debug, Clone, PartialEq)]
pub struct PrefetchPolicy {
    pub enabled: bool,
    pub min_ahead: usize,
    pub max_ahead: usize,
    pub behind: usize,
    pub safety_margin: usize,
    /// Radius of the window at rest (in both directions).
    pub stationary_radius: usize,
    /// Fast scrolling if |speed| ≥ this (slices/s).
    pub fast_velocity: f64,
    /// A large jump if |position difference| > this.
    pub jump_threshold: usize,
    /// Upper limit for the speed; a broken timestamp must not produce unbounded prefetch.
    pub max_velocity: f64,
    pub ema_alpha: f64,
    /// Being still for this long resets the speed to zero.
    pub idle_after: Duration,
    /// The default when the latency is unknown.
    pub default_latency: Duration,
    /// The most targets in one plan (a hard ceiling apart from the queue).
    pub max_targets: usize,
}

impl Default for PrefetchPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            min_ahead: 2,
            max_ahead: 24,
            behind: 1,
            safety_margin: 1,
            stationary_radius: 2,
            fast_velocity: 12.0,
            jump_threshold: 16,
            max_velocity: 400.0,
            ema_alpha: 0.5,
            idle_after: Duration::from_millis(250),
            default_latency: Duration::from_millis(20),
            max_targets: 32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NavigationSample {
    pub position: usize,
    pub at: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrefetchContext {
    pub decode_latency: Option<Duration>,
    pub pressure: PressureLevel,
    /// Estimated number of frames that can be given to new entries in the cache.
    pub cache_free_frames: usize,
    /// Estimated number of frames left in the manager's budget (the share of optional work).
    pub budget_free_frames: usize,
    pub queue_depth: usize,
    pub queue_capacity: usize,
}

impl PrefetchContext {
    pub fn unconstrained() -> Self {
        Self {
            decode_latency: None,
            pressure: PressureLevel::Normal,
            cache_free_frames: usize::MAX,
            budget_free_frames: usize::MAX,
            queue_depth: 0,
            queue_capacity: usize::MAX,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Stationary,
    SlowForward,
    SlowBackward,
    FastForward,
    FastBackward,
    Reversal,
    Jump,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrefetchPlan {
    pub motion: Motion,
    pub direction: i8,
    /// Target positions in priority order (the current position excluded).
    pub targets: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct PrefetchPlanner {
    policy: PrefetchPolicy,
    last: Option<NavigationSample>,
    direction: i8,
    velocity: f64, // signed slices/s (EMA)
    latency_ema: Option<f64>,
}

impl PrefetchPlanner {
    pub fn new(policy: PrefetchPolicy) -> Self {
        Self {
            policy,
            last: None,
            direction: 0,
            velocity: 0.0,
            latency_ema: None,
        }
    }

    pub fn policy(&self) -> &PrefetchPolicy {
        &self.policy
    }

    /// The series changed or the viewport was reset: the history is discarded.
    pub fn reset(&mut self) {
        self.last = None;
        self.direction = 0;
        self.velocity = 0.0;
    }

    pub fn velocity(&self) -> f64 {
        self.velocity
    }

    /// Smooths the measured decode latency with an EMA (`ctx.decode_latency` if there is no
    /// measurement).
    pub fn observe_latency(&mut self, d: Duration) {
        let s = d.as_secs_f64();
        if s.is_finite() && s >= 0.0 {
            self.latency_ema = Some(match self.latency_ema {
                Some(e) => self.policy.ema_alpha * s + (1.0 - self.policy.ema_alpha) * e,
                None => s,
            });
        }
    }

    pub fn observe(
        &mut self,
        s: NavigationSample,
        order: &NavigationOrder,
        ctx: &PrefetchContext,
    ) -> PrefetchPlan {
        let p = self.policy.clone();
        let pos = s.position;
        let mut motion = Motion::Stationary;

        match self.last {
            None => {}
            Some(prev) => {
                let delta = pos as i64 - prev.position as i64;
                let dt = s.at.checked_sub(prev.at).map(|d| d.as_secs_f64());
                if delta == 0 {
                    // At rest: if the wait was long enough the speed is reset to zero; if time went
                    // backwards it is ignored.
                    if dt.is_some_and(|d| d >= p.idle_after.as_secs_f64()) {
                        self.velocity = 0.0;
                        self.direction = 0;
                    }
                } else if delta.unsigned_abs() as usize > p.jump_threshold {
                    motion = Motion::Jump;
                    self.velocity = 0.0;
                    self.direction = 0;
                } else {
                    let dir: i8 = if delta > 0 { 1 } else { -1 };
                    // An invalid/reversed/very small dt: the speed is not updated (no unbounded
                    // prefetch).
                    let valid_dt = dt.filter(|d| d.is_finite() && *d >= 0.001);
                    let inst =
                        valid_dt.map(|d| (delta as f64 / d).clamp(-p.max_velocity, p.max_velocity));
                    let reversed = self.direction != 0 && dir != self.direction;
                    if reversed {
                        motion = Motion::Reversal;
                        self.velocity = inst.unwrap_or(f64::from(dir));
                    } else if let Some(v) = inst {
                        self.velocity = if self.velocity == 0.0 {
                            v
                        } else {
                            p.ema_alpha * v + (1.0 - p.ema_alpha) * self.velocity
                        };
                    } else if self.velocity == 0.0 {
                        self.velocity = f64::from(dir);
                    }
                    self.direction = dir;
                }
            }
        }
        self.last = Some(s);

        let plan = |motion, direction: i8, targets| PrefetchPlan {
            motion,
            direction,
            targets,
        };
        if !p.enabled
            || order.is_empty()
            || order.group_of(pos).is_none()
            || ctx.pressure == PressureLevel::Critical
        {
            return plan(motion, self.direction, Vec::new());
        }

        // Capacity limit: cache, budget and queue room.
        let queue_room = ctx.queue_capacity.saturating_sub(ctx.queue_depth);
        let room = ctx
            .cache_free_frames
            .min(ctx.budget_free_frames)
            .min(queue_room)
            .min(p.max_targets);
        let pressure_cap = match ctx.pressure {
            PressureLevel::Normal => usize::MAX,
            PressureLevel::Elevated => (p.max_ahead * 3 / 4).max(p.min_ahead),
            PressureLevel::High => 2,
            PressureLevel::Critical => 0,
        };

        let near_window = |radius: usize| -> Vec<usize> {
            let mut v = Vec::new();
            for k in 1..=radius {
                for dir in [1i8, -1] {
                    if let Some(t) = order.offset(pos, dir, k) {
                        v.push(t);
                    }
                }
            }
            v
        };
        let truncate = |mut v: Vec<usize>, extra_cap: usize| {
            v.truncate(room.min(extra_cap).min(p.max_targets));
            v
        };

        if motion == Motion::Jump || self.direction == 0 || self.velocity == 0.0 {
            let radius = match ctx.pressure {
                PressureLevel::High => 1,
                _ => p.stationary_radius,
            };
            let m = if motion == Motion::Jump {
                Motion::Jump
            } else {
                Motion::Stationary
            };
            return plan(m, 0, truncate(near_window(radius), pressure_cap));
        }

        let dir = self.direction;
        let v = self.velocity.abs();
        let lat = ctx
            .decode_latency
            .map(|d| d.as_secs_f64())
            .or(self.latency_ema)
            .unwrap_or(p.default_latency.as_secs_f64());
        let lead = (v * lat).ceil().max(0.0) as usize;
        let total = (lead + p.safety_margin)
            .clamp(p.min_ahead, p.max_ahead)
            .min(pressure_cap);
        let fast = v >= p.fast_velocity;
        let first_k = if fast { lead.clamp(1, total) } else { 1 };
        let mut targets: Vec<usize> = Vec::new();
        for k in first_k..=total {
            match order.offset(pos, dir, k) {
                Some(t) => targets.push(t),
                None => break, // group/series end
            }
        }
        if ctx.pressure <= PressureLevel::Elevated && !fast {
            for k in 1..=p.behind {
                if let Some(t) = order.offset(pos, -dir, k) {
                    targets.push(t);
                }
            }
        }
        let m = if motion == Motion::Reversal {
            Motion::Reversal
        } else {
            match (fast, dir > 0) {
                (true, true) => Motion::FastForward,
                (true, false) => Motion::FastBackward,
                (false, true) => Motion::SlowForward,
                (false, false) => Motion::SlowBackward,
            }
        };
        plan(m, dir, truncate(targets, usize::MAX))
    }
}
