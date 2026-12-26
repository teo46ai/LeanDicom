//! Projection engine selection (09E.3): which lane computes a slab, why, and how the accelerator's health
//! steers that choice. Pure logic: no threads, no I/O, no global clock. Every time-dependent function takes
//! `now`, so tests drive it with a virtual clock. See `docs/PROJECTION_AUTO_09E3.md`.
//!
//! Order of decisions (accuracy first, speed last):
//! 1. forced policies (`CpuOnly`, `AcceleratorOnly`) are obeyed and never hide an error;
//! 2. technical eligibility: no accelerator, device health, unsupported source/mapping/axis/limits/budget;
//!    an ineligible engine is never chosen for speed;
//! 3. cost: estimated time until the result is deliverable (queue + prepare + upload + compute + readback),
//!    risk-adjusted by the accelerator's recent slow-completion rate, learned from this session only;
//! 4. hysteresis: a lane is only left when the other one is clearly cheaper.
use crate::Axis;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    /// Choose per request from eligibility and estimated cost.
    #[default]
    Auto,
    /// CPU lane only (debug, tests, no GPU).
    CpuOnly,
    /// Accelerator when it can serve, CPU otherwise (09E.1 behavior). The reason is recorded on the frame.
    AcceleratorFirst,
    /// Accelerator only. Anything it cannot do is reported as an error, never silently computed on the CPU.
    AcceleratorOnly,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    Cpu,
    Accel,
}
/// What the accelerator reports about one request before running it. Cheap to compute.
#[derive(Clone, Debug, PartialEq)]
pub struct AccelProbe {
    /// `Err(reason)`: mathematically or technically unable (shear, mixed mapping, axis, limits, budget...).
    pub supported: Result<(), String>,
    /// Source data already on the device (resident volume or window).
    pub warm: bool,
    pub missing_bytes: u64,
    pub missing_slices: u32,
}
impl AccelProbe {
    /// For accelerators that cannot tell: assumed able, warm, nothing to upload.
    pub fn unknown() -> Self {
        Self {
            supported: Ok(()),
            warm: true,
            missing_bytes: 0,
            missing_slices: 0,
        }
    }
}
/// Everything the decision looks at. Built by the service, or by tests.
#[derive(Clone, Debug)]
pub struct Features {
    pub axis: Axis,
    pub slices: u32,
    /// Requested slice range along `axis` (continuity of a scroll is judged from consecutive ranges).
    pub first: u32,
    pub last: u32,
    pub out_pixels: u64,
    pub cpu_threads: usize,
    /// Estimated time until the CPU lane / accelerator lane can start this job.
    pub cpu_wait: Duration,
    pub accel_wait: Duration,
    pub probe: Option<AccelProbe>,
    /// Interactive requests (a drag) weigh latency risk more than background ones.
    pub interactive: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    ForcedCpu,
    ForcedAccelerator,
    NoAccelerator,
    Health(&'static str),
    Unsupported(String),
    CostCpuLower,
    CostAccelLower,
    /// Cost differences were within the hysteresis band; the previous lane stays.
    Hysteresis,
    /// First request on a cold accelerator: the user's first image is not delayed by device preparation.
    ColdStart,
    /// The accelerator has too few measurements here (or none for a long time): a bounded trial.
    Explore,
}
impl Reason {
    pub fn text(&self) -> String {
        match self {
            Self::ForcedCpu => "forced: cpu".into(),
            Self::ForcedAccelerator => "forced: accelerator".into(),
            Self::NoAccelerator => "no accelerator".into(),
            Self::Health(h) => format!("accelerator health: {h}"),
            Self::Unsupported(r) => format!("accelerator unsupported: {r}"),
            Self::CostCpuLower => "cost: cpu lower".into(),
            Self::CostAccelLower => "cost: accelerator lower".into(),
            Self::Hysteresis => "hysteresis: keep lane".into(),
            Self::ColdStart => "cold accelerator".into(),
            Self::Explore => "trial: measuring the accelerator".into(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Decision {
    pub lane: Lane,
    pub reason: Reason,
    pub est_cpu: Duration,
    pub est_accel: Option<Duration>,
}

// ---------------------------------------------------------------- health

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Healthy,
    /// Recent repeated slowness: the CPU lane is preferred until `until`.
    TemporarilySlow {
        until: Instant,
    },
    /// Bounded trial after a slow phase: accelerator work is allowed again, successes needed to be healthy.
    Recovering {
        ok: u8,
    },
    /// Device lost: unusable until the device generation changes.
    DeviceLost,
    /// Too many failed recoveries in this session.
    DisabledForSession,
}
impl Health {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::TemporarilySlow { .. } => "temporarily slow",
            Self::Recovering { .. } => "recovering",
            Self::DeviceLost => "device lost",
            Self::DisabledForSession => "disabled for session",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct HealthConfig {
    /// Slow events inside `window` that trip Healthy -> TemporarilySlow. One slow event only triggers rescue.
    pub trip_events: usize,
    pub window: Duration,
    pub backoff_first: Duration,
    pub backoff_max: Duration,
    pub recoveries_needed: u8,
    /// Failed recovery trials (slow again while Recovering) before the session gives up on the accelerator.
    pub max_failed_recoveries: u32,
}
impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            trip_events: 2,
            window: Duration::from_secs(10),
            backoff_first: Duration::from_millis(500),
            backoff_max: Duration::from_secs(8),
            recoveries_needed: 3,
            max_failed_recoveries: 6,
        }
    }
}
pub struct HealthMachine {
    cfg: HealthConfig,
    state: Health,
    recent: Vec<Instant>,
    backoff: Duration,
    failed_recoveries: u32,
    pub transitions: u64,
}
impl HealthMachine {
    pub fn new(cfg: HealthConfig) -> Self {
        Self {
            backoff: cfg.backoff_first,
            cfg,
            state: Health::Healthy,
            recent: Vec::new(),
            failed_recoveries: 0,
            transitions: 0,
        }
    }
    fn set(&mut self, s: Health) {
        if self.state != s {
            self.transitions += 1;
        }
        self.state = s;
    }
    /// State as of `now` (a finished back-off becomes Recovering).
    pub fn state(&mut self, now: Instant) -> Health {
        if let Health::TemporarilySlow { until } = self.state
            && now >= until
        {
            self.set(Health::Recovering { ok: 0 });
        }
        self.state
    }
    pub fn allows_accelerator(&mut self, now: Instant) -> bool {
        matches!(self.state(now), Health::Healthy | Health::Recovering { .. })
    }
    /// A completion that was clearly slower than expected, a timeout, or a CPU rescue that had to start.
    pub fn slow(&mut self, now: Instant) {
        match self.state(now) {
            Health::Healthy => {
                self.recent
                    .retain(|t| now.duration_since(*t) <= self.cfg.window);
                self.recent.push(now);
                if self.recent.len() >= self.cfg.trip_events {
                    self.recent.clear();
                    self.set(Health::TemporarilySlow {
                        until: now + self.backoff,
                    });
                }
            }
            Health::Recovering { .. } => {
                self.failed_recoveries += 1;
                if self.failed_recoveries >= self.cfg.max_failed_recoveries {
                    self.set(Health::DisabledForSession);
                } else {
                    self.backoff = (self.backoff * 2).min(self.cfg.backoff_max);
                    self.set(Health::TemporarilySlow {
                        until: now + self.backoff,
                    });
                }
            }
            Health::TemporarilySlow { .. } | Health::DeviceLost | Health::DisabledForSession => {}
        }
    }
    pub fn ok(&mut self, now: Instant) {
        match self.state(now) {
            Health::Recovering { ok } => {
                if ok + 1 >= self.cfg.recoveries_needed {
                    self.backoff = self.cfg.backoff_first;
                    self.failed_recoveries = 0;
                    self.set(Health::Healthy);
                } else {
                    self.set(Health::Recovering { ok: ok + 1 });
                }
            }
            Health::Healthy => self.recent.clear(),
            _ => {}
        }
    }
    /// The device was lost (not a budget or memory refusal).
    pub fn device_lost(&mut self) {
        self.set(Health::DeviceLost);
    }
    /// A new device generation replaces a lost one: bounded trial again.
    pub fn new_device(&mut self) {
        if matches!(self.state, Health::DeviceLost) {
            self.failed_recoveries = 0;
            self.set(Health::Recovering { ok: 0 });
        }
    }
}

// ---------------------------------------------------------------- cost model

const RING: usize = 16;
/// Small robust sample window: the median ignores isolated outliers, `high` is the 3rd largest of up to 16.
#[derive(Clone, Default)]
struct Ring {
    v: Vec<f64>,
    next: usize,
}
impl Ring {
    fn push(&mut self, x: f64) {
        if !x.is_finite() || x < 0. {
            return;
        }
        if self.v.len() < RING {
            self.v.push(x);
        } else {
            self.v[self.next] = x;
            self.next = (self.next + 1) % RING;
        }
    }
    fn len(&self) -> usize {
        self.v.len()
    }
    fn sorted(&self) -> Vec<f64> {
        let mut s = self.v.clone();
        s.sort_by(f64::total_cmp);
        s
    }
    fn median(&self) -> Option<f64> {
        (self.v.len() >= 3).then(|| self.sorted()[self.v.len() / 2])
    }
    fn high(&self) -> Option<f64> {
        (self.v.len() >= 3).then(|| {
            let s = self.sorted();
            s[(s.len() * 15 / 16).min(s.len() - 1)]
        })
    }
}
/// Safe starting assumptions, replaced by session measurements. They are deliberately conservative and are
/// NOT thresholds measured on one machine: CPU 2 ns per pixel-slice per core at 75 % scaling, accelerator
/// 1 ms fixed, 1 GB/s upload, 20 ms cold preparation.
pub struct Priors {
    pub cpu_ns_per_voxel_core: f64,
    pub cpu_scaling: f64,
    pub accel_fixed: Duration,
    pub accel_ns_per_voxel: f64,
    pub accel_upload_bps: f64,
    pub accel_cold: Duration,
}
impl Default for Priors {
    fn default() -> Self {
        Self {
            cpu_ns_per_voxel_core: 2.0,
            cpu_scaling: 0.75,
            accel_fixed: Duration::from_millis(1),
            accel_ns_per_voxel: 0.05,
            accel_upload_bps: 1.0e9,
            accel_cold: Duration::from_millis(20),
        }
    }
}
/// One finished job, as the service reports it to the model.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub lane: Lane,
    pub axis: Axis,
    pub voxels: u64,
    pub out_pixels: u64,
    pub elapsed: Duration,
    pub uploaded_bytes: u64,
    pub was_cold: bool,
}
pub struct CostModel {
    pri: Priors,
    cpu_axial: Ring,
    cpu_other: Ring,
    /// Accelerator time of requests that uploaded nothing: seconds per request, keyed by pixel bucket.
    accel_fixed: HashMap<u8, Ring>,
    accel_bw: Ring,
    accel_cold: Ring,
    /// Last completions relative to the expectation (1 = slow): the accelerator's recent slow rate.
    slow_flags: Vec<bool>,
}
fn bucket(px: u64) -> u8 {
    (64 - px.max(1).leading_zeros()) as u8 / 2
}
impl CostModel {
    pub fn new(pri: Priors) -> Self {
        Self {
            pri,
            cpu_axial: Ring::default(),
            cpu_other: Ring::default(),
            accel_fixed: HashMap::new(),
            accel_bw: Ring::default(),
            accel_cold: Ring::default(),
            slow_flags: Vec::new(),
        }
    }
    fn cpu_ring(&self, axis: Axis) -> &Ring {
        if matches!(axis, Axis::Axial) {
            &self.cpu_axial
        } else {
            &self.cpu_other
        }
    }
    pub fn estimate_cpu(&self, axis: Axis, voxels: u64, threads: usize) -> Duration {
        let ns_per = self.cpu_ring(axis).median().unwrap_or(
            self.pri.cpu_ns_per_voxel_core / (threads.max(1) as f64 * self.pri.cpu_scaling).max(1.),
        );
        Duration::from_secs_f64(voxels as f64 * ns_per * 1e-9)
    }
    /// The accelerator has measured samples for this output size (otherwise estimates are priors).
    pub fn accel_known(&self, out_pixels: u64) -> bool {
        self.accel_fixed
            .get(&bucket(out_pixels))
            .and_then(Ring::median)
            .is_some()
    }
    /// Upload bandwidth has been measured (otherwise the conservative prior is used).
    pub fn bandwidth_known(&self) -> bool {
        self.accel_bw.median().is_some()
    }
    /// Accelerator time for this request, without queueing.
    pub fn estimate_accel(&self, out_pixels: u64, voxels: u64, p: &AccelProbe) -> Duration {
        let fixed = self
            .accel_fixed
            .get(&bucket(out_pixels))
            .and_then(Ring::median)
            .unwrap_or(
                self.pri.accel_fixed.as_secs_f64()
                    + voxels as f64 * self.pri.accel_ns_per_voxel * 1e-9,
            );
        let bw = self
            .accel_bw
            .median()
            .unwrap_or(self.pri.accel_upload_bps)
            .max(1.);
        let mut t = fixed + p.missing_bytes as f64 / bw;
        if !p.warm {
            t += self
                .accel_cold
                .median()
                .unwrap_or(self.pri.accel_cold.as_secs_f64());
        }
        Duration::from_secs_f64(t)
    }
    /// Recent fraction of slow accelerator completions (0..1).
    pub fn slow_rate(&self) -> f64 {
        if self.slow_flags.is_empty() {
            0.
        } else {
            self.slow_flags.iter().filter(|&&b| b).count() as f64 / self.slow_flags.len() as f64
        }
    }
    /// Time after which a running accelerator job is worth rescuing on the CPU. Scales with what this job
    /// should have taken, bounded; never a single fixed value for every system.
    pub fn rescue_after(&self, out_pixels: u64, voxels: u64, p: &AccelProbe) -> Duration {
        let expected = self.estimate_accel(out_pixels, voxels, p);
        let high = self
            .accel_fixed
            .get(&bucket(out_pixels))
            .and_then(Ring::high)
            .map_or(0., |h| {
                h + p.missing_bytes as f64
                    / self
                        .accel_bw
                        .median()
                        .unwrap_or(self.pri.accel_upload_bps)
                        .max(1.)
            });
        let t = (expected.as_secs_f64() * 3.).max(high * 2.) + 0.003;
        Duration::from_secs_f64(t.clamp(0.006, 0.4))
    }
    /// Feeds one completion. Returns true when the accelerator completion counts as slow.
    pub fn observe(&mut self, o: &Observation) -> bool {
        let secs = o.elapsed.as_secs_f64();
        match o.lane {
            Lane::Cpu => {
                if o.voxels > 0 {
                    let ns = secs * 1e9 / o.voxels as f64;
                    if matches!(o.axis, Axis::Axial) {
                        self.cpu_axial.push(ns)
                    } else {
                        self.cpu_other.push(ns)
                    }
                }
                false
            }
            Lane::Accel => {
                let mut slow = false;
                if o.was_cold {
                    self.accel_cold.push(secs);
                    // Everything (pipeline, pool, upload) counts against the bytes: a conservative bandwidth.
                    if o.uploaded_bytes > SMALL_UPLOAD {
                        self.accel_bw.push(o.uploaded_bytes as f64 / secs.max(1e-6));
                    }
                } else if o.uploaded_bytes <= SMALL_UPLOAD {
                    let ring = self.accel_fixed.entry(bucket(o.out_pixels)).or_default();
                    if let Some(m) = ring.median() {
                        slow = secs > m * 4. + 0.004;
                    }
                    // A slow sample still enters the ring; the median ignores isolated ones.
                    ring.push(secs);
                } else {
                    let fixed = self
                        .accel_fixed
                        .get(&bucket(o.out_pixels))
                        .and_then(Ring::median)
                        .unwrap_or(self.pri.accel_fixed.as_secs_f64());
                    let net = (secs - fixed).max(1e-6);
                    self.accel_bw.push(o.uploaded_bytes as f64 / net);
                }
                self.slow_flags.push(slow);
                if self.slow_flags.len() > 32 {
                    self.slow_flags.remove(0);
                }
                slow
            }
        }
    }
    pub fn samples(&self) -> (usize, usize) {
        (
            self.cpu_axial.len() + self.cpu_other.len(),
            self.accel_bw.len(),
        )
    }
}

// ---------------------------------------------------------------- selector

/// Lane changes need this much relative gain (and `MIN_GAIN` absolute) to leave the current lane.
const HYSTERESIS: f64 = 0.25;
const MIN_GAIN: f64 = 0.0003;
/// A scroll run shares one upload over at most this many requests.
const MAX_SHARE: u32 = 8;
/// Uploads up to this size (one or two slices) are part of the ordinary per-request cost.
const SMALL_UPLOAD: u64 = 2 << 20;
/// Requests between two accelerator trials while the CPU lane is kept.
const EXPLORE_EVERY: u32 = 200;
pub struct Selector {
    pub policy: Policy,
    pub model: CostModel,
    pub health: HealthMachine,
    last: HashMap<u64, Lane>,
    /// Decisions since the accelerator was last chosen for the view.
    streak: HashMap<u64, u32>,
    /// Last requested range of the view and how many consecutive requests overlapped their predecessor.
    run: HashMap<u64, (u32, u32, u32)>,
    pub switches: u64,
    pub decisions: u64,
}
impl Selector {
    pub fn new(policy: Policy, health: HealthConfig) -> Self {
        Self {
            policy,
            model: CostModel::new(Priors::default()),
            health: HealthMachine::new(health),
            last: HashMap::new(),
            streak: HashMap::new(),
            run: HashMap::new(),
            switches: 0,
            decisions: 0,
        }
    }
    pub fn forget_view(&mut self, view: u64) {
        self.last.remove(&view);
        self.streak.remove(&view);
        self.run.remove(&view);
    }
    /// Chooses the lane for one request of `view` (`None` accelerator = not configured).
    pub fn decide(&mut self, view: u64, has_accel: bool, f: &Features, now: Instant) -> Decision {
        self.decisions += 1;
        let voxels = f.out_pixels * u64::from(f.slices);
        let est_cpu = f.cpu_wait + self.model.estimate_cpu(f.axis, voxels, f.cpu_threads);
        let mk = |lane, reason, est_accel| Decision {
            lane,
            reason,
            est_cpu,
            est_accel,
        };
        match self.policy {
            Policy::CpuOnly => return mk(Lane::Cpu, Reason::ForcedCpu, None),
            Policy::AcceleratorOnly if has_accel => {
                return mk(Lane::Accel, Reason::ForcedAccelerator, None);
            }
            _ => {}
        }
        if !has_accel {
            return mk(Lane::Cpu, Reason::NoAccelerator, None);
        }
        if !self.health.allows_accelerator(now) {
            let name = self.health.state(now).name();
            return mk(Lane::Cpu, Reason::Health(name), None);
        }
        let mut probe = f.probe.clone().unwrap_or_else(AccelProbe::unknown);
        // A scroll reuses what it uploads: while consecutive requests overlap, a pool miss is paid once and
        // shared by the next steps, so only a share of it is charged to this request.
        let run = {
            let e = self.run.entry(view).or_insert((f.first, f.last, 0));
            let lo = e.0.max(f.first);
            let hi = e.1.min(f.last);
            let common = if hi >= lo { hi - lo + 1 } else { 0 };
            let short = (e.1 - e.0 + 1).min(f.last - f.first + 1);
            e.2 = if common * 2 >= short && (e.0, e.1) != (f.first, f.last) {
                e.2 + 1
            } else if (e.0, e.1) == (f.first, f.last) {
                e.2
            } else {
                0
            };
            (e.0, e.1) = (f.first, f.last);
            e.2
        };
        if run >= 2 {
            probe.missing_bytes /= u64::from(run.min(MAX_SHARE));
        }
        if let Err(r) = &probe.supported {
            return mk(Lane::Cpu, Reason::Unsupported(r.clone()), None);
        }
        if matches!(self.policy, Policy::AcceleratorFirst) {
            return mk(Lane::Accel, Reason::ForcedAccelerator, None);
        }
        // Risk: with the recent slow rate p, a slow accelerator job costs about rescue delay + CPU time.
        let base = self.model.estimate_accel(f.out_pixels, voxels, &probe);
        let rescue = self.model.rescue_after(f.out_pixels, voxels, &probe);
        let p = self.model.slow_rate();
        let weight = if f.interactive { 1. } else { 0.5 };
        let risk = Duration::from_secs_f64(p * weight * (rescue + est_cpu).as_secs_f64());
        let est_accel = f.accel_wait + base + risk;
        let prev = self.last.get(&view).copied();
        // A wrong prior must not be locked in by hysteresis: measure the accelerator when it has too few
        // samples, and re-measure now and then, as long as a bad trial can cost at most a bounded factor.
        let streak = self.streak.entry(view).or_default();
        *streak += 1;
        let stale = *streak >= EXPLORE_EVERY;
        if probe.warm
            && prev != Some(Lane::Accel)
            && (!self.model.accel_known(f.out_pixels)
                || (probe.missing_bytes > SMALL_UPLOAD && !self.model.bandwidth_known())
                || stale)
            && est_accel <= est_cpu * 3
        {
            *streak = 0;
            return mk(Lane::Accel, Reason::Explore, Some(est_accel));
        }
        let (lane, reason) = if !probe.warm && prev != Some(Lane::Accel) && est_cpu <= est_accel * 4
        {
            // First use: show the first image from the CPU unless that would be very slow. This is not a
            // cost verdict, so it neither sets the hysteresis anchor nor counts as a switch.
            return mk(Lane::Cpu, Reason::ColdStart, Some(est_accel));
        } else {
            let (cpu, acc) = (est_cpu.as_secs_f64(), est_accel.as_secs_f64());
            let better = |a: f64, b: f64| a < b * (1. - HYSTERESIS) && b - a > MIN_GAIN;
            match prev {
                Some(Lane::Cpu) if better(acc, cpu) => (Lane::Accel, Reason::CostAccelLower),
                Some(Lane::Accel) if better(cpu, acc) => (Lane::Cpu, Reason::CostCpuLower),
                Some(l) => (l, Reason::Hysteresis),
                None => {
                    if acc < cpu {
                        (Lane::Accel, Reason::CostAccelLower)
                    } else {
                        (Lane::Cpu, Reason::CostCpuLower)
                    }
                }
            }
        };
        if prev.is_some_and(|l| l != lane) {
            self.switches += 1;
        }
        if lane == Lane::Accel {
            self.streak.insert(view, 0);
        }
        self.last.insert(view, lane);
        mk(lane, reason, Some(est_accel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feat(slices: u32, probe: Option<AccelProbe>) -> Features {
        Features {
            axis: Axis::Axial,
            slices,
            first: 0,
            last: slices.saturating_sub(1),
            out_pixels: 512 * 512,
            cpu_threads: 10,
            cpu_wait: Duration::ZERO,
            accel_wait: Duration::ZERO,
            probe,
            interactive: true,
        }
    }
    fn warm() -> AccelProbe {
        AccelProbe::unknown()
    }
    fn sel() -> Selector {
        Selector::new(Policy::Auto, HealthConfig::default())
    }
    #[test]
    fn eligibility_beats_speed() {
        let mut s = sel();
        let t0 = Instant::now();
        let mut p = warm();
        p.supported = Err("shear".into());
        let d = s.decide(1, true, &feat(2000, Some(p)), t0);
        assert_eq!(d.lane, Lane::Cpu);
        assert!(matches!(d.reason, Reason::Unsupported(_)));
        assert_eq!(
            s.decide(1, false, &feat(21, None), t0).reason,
            Reason::NoAccelerator
        );
    }
    #[test]
    fn forced_policies_are_obeyed() {
        let t0 = Instant::now();
        let mut c = Selector::new(Policy::CpuOnly, HealthConfig::default());
        assert_eq!(
            c.decide(1, true, &feat(21, Some(warm())), t0).reason,
            Reason::ForcedCpu
        );
        let mut a = Selector::new(Policy::AcceleratorOnly, HealthConfig::default());
        let mut p = warm();
        p.supported = Err("shear".into());
        // Forced accelerator is not rerouted by eligibility: the accelerator reports the error itself.
        assert_eq!(a.decide(1, true, &feat(21, Some(p)), t0).lane, Lane::Accel);
    }
    #[test]
    fn cold_first_request_goes_to_cpu_then_warm_accelerator_wins_on_a_big_slab() {
        let mut s = sel();
        let t0 = Instant::now();
        let cold = AccelProbe {
            supported: Ok(()),
            warm: false,
            missing_bytes: 11_000_000,
            missing_slices: 21,
        };
        assert_eq!(
            s.decide(1, true, &feat(21, Some(cold)), t0).reason,
            Reason::ColdStart
        );
        // A warm accelerator with a large slab: priors say CPU 512x512x400 ~ 140 ms vs ~6 ms.
        let d = s.decide(1, true, &feat(400, Some(warm())), t0);
        assert_eq!(d.lane, Lane::Accel, "{d:?}");
    }
    #[test]
    fn learned_costs_replace_priors() {
        let mut s = sel();
        let t0 = Instant::now();
        // This machine's accelerator is slow (5 ms) and its CPU fast (1 ms per 21 slices).
        for _ in 0..8 {
            s.model.observe(&Observation {
                lane: Lane::Accel,
                axis: Axis::Axial,
                voxels: 512 * 512 * 21,
                out_pixels: 512 * 512,
                elapsed: Duration::from_millis(5),
                uploaded_bytes: 0,
                was_cold: false,
            });
            s.model.observe(&Observation {
                lane: Lane::Cpu,
                axis: Axis::Axial,
                voxels: 512 * 512 * 21,
                out_pixels: 512 * 512,
                elapsed: Duration::from_millis(1),
                uploaded_bytes: 0,
                was_cold: false,
            });
        }
        let d = s.decide(1, true, &feat(21, Some(warm())), t0);
        assert_eq!(d.lane, Lane::Cpu, "{d:?}");
    }
    #[test]
    fn hysteresis_stops_flapping_on_small_differences() {
        let mut s = sel();
        let t0 = Instant::now();
        let mut lanes = Vec::new();
        for i in 0..40u32 {
            // Slab thickness wobbles around the break-even point.
            let slices = 60 + (i % 5);
            lanes.push(s.decide(7, true, &feat(slices, Some(warm())), t0).lane);
        }
        let changes = lanes.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(changes <= 1, "{changes} lane changes: {lanes:?}");
    }
    #[test]
    fn upload_cost_is_counted_for_big_jumps() {
        let mut s = sel();
        let t0 = Instant::now();
        let jump = AccelProbe {
            supported: Ok(()),
            warm: true,
            missing_bytes: 50_000_000,
            missing_slices: 100,
        };
        let step = AccelProbe {
            missing_bytes: 524_288,
            missing_slices: 1,
            ..jump.clone()
        };
        // 21 slices on 10 cores: CPU ~1.5 ms. Warm step ~1.5 ms upload+exec; a jump is far more expensive.
        let dj = s.decide(1, true, &feat(21, Some(jump)), t0);
        assert_eq!(dj.lane, Lane::Cpu, "{dj:?}");
        let mut s2 = sel();
        let ds = s2.decide(1, true, &feat(400, Some(step)), t0);
        assert_eq!(ds.lane, Lane::Accel, "{ds:?}");
    }
    #[test]
    fn health_trips_only_on_repeated_slowness_and_recovers_in_bounded_steps() {
        let mut h = HealthMachine::new(HealthConfig::default());
        let t0 = Instant::now();
        h.slow(t0);
        assert_eq!(h.state(t0), Health::Healthy, "one slow event is not enough");
        h.slow(t0 + Duration::from_millis(100));
        assert!(matches!(
            h.state(t0 + Duration::from_millis(100)),
            Health::TemporarilySlow { .. }
        ));
        assert!(!h.allows_accelerator(t0 + Duration::from_millis(200)));
        // After the back-off: bounded trial.
        let t1 = t0 + Duration::from_millis(700);
        assert!(matches!(h.state(t1), Health::Recovering { ok: 0 }));
        assert!(h.allows_accelerator(t1));
        h.ok(t1);
        h.ok(t1);
        h.ok(t1);
        assert_eq!(h.state(t1), Health::Healthy);
    }
    #[test]
    fn repeated_failed_recoveries_disable_the_accelerator_for_the_session_only_after_many_trials() {
        let mut h = HealthMachine::new(HealthConfig::default());
        let mut t = Instant::now();
        h.slow(t);
        h.slow(t);
        let mut trials = 0;
        while !matches!(h.state(t), Health::DisabledForSession) {
            t += Duration::from_secs(20);
            assert!(matches!(h.state(t), Health::Recovering { .. }));
            h.slow(t);
            trials += 1;
            assert!(trials < 20);
        }
        assert_eq!(trials, 6);
        t += Duration::from_secs(3600);
        assert!(!h.allows_accelerator(t));
    }
    #[test]
    fn device_loss_waits_for_a_new_device_and_is_not_confused_with_budget() {
        let mut h = HealthMachine::new(HealthConfig::default());
        let t = Instant::now();
        h.device_lost();
        assert!(!h.allows_accelerator(t + Duration::from_secs(3600)));
        h.new_device();
        assert!(h.allows_accelerator(t));
    }
    #[test]
    fn rescue_threshold_scales_with_expected_cost_and_is_bounded() {
        let m = CostModel::new(Priors::default());
        let w = warm();
        let small = m.rescue_after(512 * 512, 512 * 512 * 21, &w);
        let big = m.rescue_after(1024 * 1024, 1024 * 1024 * 2000, &w);
        assert!(small >= Duration::from_millis(6) && small < big);
        assert!(big <= Duration::from_millis(400));
    }
    #[test]
    fn isolated_outliers_do_not_move_the_learned_cost() {
        let mut m = CostModel::new(Priors::default());
        let obs = |ms: u64| Observation {
            lane: Lane::Accel,
            axis: Axis::Axial,
            voxels: 1,
            out_pixels: 512 * 512,
            elapsed: Duration::from_millis(ms),
            uploaded_bytes: 0,
            was_cold: false,
        };
        for _ in 0..10 {
            m.observe(&obs(1));
        }
        let before = m.estimate_accel(512 * 512, 1, &warm());
        assert!(
            m.observe(&obs(900)),
            "900 ms is slow against a 1 ms history"
        );
        let after = m.estimate_accel(512 * 512, 1, &warm());
        assert_eq!(before, after);
        assert!(m.slow_rate() > 0.);
    }
    #[test]
    fn slow_accelerator_rate_raises_its_estimate() {
        let mut s = sel();
        let t0 = Instant::now();
        let base = s
            .decide(1, true, &feat(400, Some(warm())), t0)
            .est_accel
            .unwrap();
        for _ in 0..10 {
            s.model.slow_flags.push(true);
        }
        let risky = s
            .decide(2, true, &feat(400, Some(warm())), t0)
            .est_accel
            .unwrap();
        assert!(risky > base);
    }
    #[test]
    fn an_unmeasured_warm_accelerator_is_tried_then_judged_by_measurements() {
        let mut s = sel();
        let t0 = Instant::now();
        let d = s.decide(1, true, &feat(21, Some(warm())), t0);
        assert_eq!((d.lane, d.reason), (Lane::Accel, Reason::Explore));
        for _ in 0..4 {
            s.model.observe(&Observation {
                lane: Lane::Accel,
                axis: Axis::Axial,
                voxels: 21 * 512 * 512,
                out_pixels: 512 * 512,
                elapsed: Duration::from_micros(800),
                uploaded_bytes: 0,
                was_cold: false,
            });
            s.model.observe(&Observation {
                lane: Lane::Cpu,
                axis: Axis::Axial,
                voxels: 21 * 512 * 512,
                out_pixels: 512 * 512,
                elapsed: Duration::from_micros(2400),
                uploaded_bytes: 0,
                was_cold: false,
            });
        }
        let d = s.decide(1, true, &feat(21, Some(warm())), t0);
        assert_eq!(d.lane, Lane::Accel);
        assert_ne!(d.reason, Reason::Explore, "measured now: no more trials");
    }
    #[test]
    fn a_scroll_run_shares_one_upload_between_its_steps() {
        let mut s = sel();
        let t0 = Instant::now();
        let mut p = warm();
        p.missing_bytes = 8_000_000;
        p.missing_slices = 16;
        let mut est = Vec::new();
        for k in 0..4u32 {
            let mut f = feat(21, Some(p.clone()));
            f.first = k;
            f.last = k + 20;
            est.push(s.decide(1, true, &f, t0).est_accel.unwrap());
        }
        assert!(est[3] < est[0], "{est:?}");
        // A jump ends the run: the full miss counts again.
        let mut f = feat(21, Some(p));
        f.first = 300;
        f.last = 320;
        let jump = s.decide(1, true, &f, t0).est_accel.unwrap();
        assert!(jump > est[3], "{jump:?} {est:?}");
    }
    #[test]
    fn more_cpu_workers_lower_the_cpu_estimate_and_move_the_break_even() {
        let t0 = Instant::now();
        let mut last = Duration::MAX;
        for threads in [2usize, 4, 8, 12, 16] {
            let mut s = sel();
            let mut f = feat(200, Some(warm()));
            f.cpu_threads = threads;
            let d = s.decide(1, true, &f, t0);
            assert!(d.est_cpu < last, "{threads}: {:?} !< {last:?}", d.est_cpu);
            last = d.est_cpu;
        }
        // One worker and an enormous request: even a measured-nothing accelerator wins by cost, not by chance.
        let mut s = sel();
        let mut f = feat(2000, Some(warm()));
        f.cpu_threads = 1;
        assert_eq!(s.decide(1, true, &f, t0).lane, Lane::Accel);
    }
    #[test]
    fn a_busy_cpu_lane_moves_work_to_the_accelerator() {
        let t0 = Instant::now();
        let mut s = sel();
        // Measured: both lanes cost about the same when idle.
        for _ in 0..4 {
            for (lane, us) in [(Lane::Accel, 1500u64), (Lane::Cpu, 1500)] {
                s.model.observe(&Observation {
                    lane,
                    axis: Axis::Axial,
                    voxels: 21 * 512 * 512,
                    out_pixels: 512 * 512,
                    elapsed: Duration::from_micros(us),
                    uploaded_bytes: 0,
                    was_cold: false,
                });
            }
        }
        let mut f = feat(21, Some(warm()));
        f.cpu_wait = Duration::from_millis(40);
        assert_eq!(s.decide(1, true, &f, t0).lane, Lane::Accel);
        let mut s2 = sel();
        s2.model = s.model;
        let mut f = feat(21, Some(warm()));
        f.accel_wait = Duration::from_millis(40);
        assert_eq!(s2.decide(1, true, &f, t0).lane, Lane::Cpu);
    }
    /// Selection cost: run with `cargo test --release -p lean-volume --lib -- --ignored --nocapture`.
    #[test]
    #[ignore = "measurement"]
    fn decision_cost_is_microseconds() {
        let t0 = Instant::now();
        let mut s = sel();
        for _ in 0..8 {
            s.model.observe(&Observation {
                lane: Lane::Accel,
                axis: Axis::Axial,
                voxels: 21 * 512 * 512,
                out_pixels: 512 * 512,
                elapsed: Duration::from_micros(800),
                uploaded_bytes: 0,
                was_cold: false,
            });
        }
        let n = 200_000u32;
        let started = Instant::now();
        let mut acc = 0u64;
        for k in 0..n {
            let mut f = feat(21, Some(warm()));
            f.first = k % 200;
            f.last = f.first + 20;
            acc += s.decide(u64::from(k % 4), true, &f, t0).est_cpu.as_nanos() as u64;
        }
        let per = started.elapsed().as_nanos() as f64 / f64::from(n);
        println!("decision cost: {per:.0} ns per request (checksum {acc})");
        assert!(per < 50_000.0, "{per} ns");
    }
}
