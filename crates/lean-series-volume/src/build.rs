//! Setup of a single volume: budget reservation → decode with a bounded window → write directly to
//! the final area.
//!
//! Memory: first, `lean_volume::Builder` reserves and allocates the final `u16` area (a budget
//! refusal is returned as a written error before the first slice is decoded). Slices come from a
//! private decode engine with the cache OFF; each slice is dropped right after it is written to the
//! volume. At most `window` slices are, or are being, decoded at the same time. A second full copy
//! of the volume is never created at any point.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lean_decode::{
    CacheConfig, DecodeConfig, DecodeError, DecodeTicket, Engine, FrameKey, FramePixels,
    FrameRequest, SeriesTag, SourceProblem, SourceRevision, ViewportId,
};
use lean_resources::{ByteCount, ResourceManager, ResourcePriority};
use lean_volume::{Builder, IrregularBuilder, IrregularVolume, Mapping, Volume};

use crate::irregular::IrregularPlan;
use crate::report::{Plan, SliceSource};

/// Source side of the setup: shared by the regular and the irregular plan (independent of the
/// geometry type).
struct Sources<'a> {
    slices: &'a [SliceSource],
    order: &'a [usize],
    rows: u32,
    columns: u32,
    bits_allocated: u16,
    volume_bytes: ByteCount,
}

impl<'a> Sources<'a> {
    fn of(plan: &'a Plan) -> Self {
        Self {
            slices: &plan.slices,
            order: &plan.order,
            rows: plan.rows,
            columns: plan.columns,
            bits_allocated: plan.bits_allocated,
            volume_bytes: plan.volume_bytes,
        }
    }
    fn of_irregular(plan: &'a IrregularPlan) -> Self {
        Self {
            slices: &plan.slices,
            order: &plan.order,
            rows: plan.rows,
            columns: plan.columns,
            bits_allocated: plan.bits_allocated,
            volume_bytes: plan.volume_bytes,
        }
    }
}

/// Target where a decoded slice is written (regular `Builder` or irregular `IrregularBuilder`).
trait Sink: Sized {
    type Out;
    fn next_index(&self) -> Option<usize>;
    fn push<T: Copy + Into<i32>>(
        &mut self,
        index: usize,
        pixels: &[T],
        m: Mapping,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), lean_volume::Error>;
    fn finish(self) -> Result<Self::Out, lean_volume::Error>;
}

impl Sink for Builder {
    type Out = Volume;
    fn next_index(&self) -> Option<usize> {
        Builder::next_index(self)
    }
    fn push<T: Copy + Into<i32>>(
        &mut self,
        index: usize,
        pixels: &[T],
        m: Mapping,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), lean_volume::Error> {
        Builder::push(self, index, pixels, m, cancel)
    }
    fn finish(self) -> Result<Volume, lean_volume::Error> {
        Builder::finish(self)
    }
}

impl Sink for IrregularBuilder {
    type Out = IrregularVolume;
    fn next_index(&self) -> Option<usize> {
        IrregularBuilder::next_index(self)
    }
    fn push<T: Copy + Into<i32>>(
        &mut self,
        index: usize,
        pixels: &[T],
        m: Mapping,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), lean_volume::Error> {
        IrregularBuilder::push(self, index, pixels, m, cancel)
    }
    fn finish(self) -> Result<IrregularVolume, lean_volume::Error> {
        IrregularBuilder::finish(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Queued,
    Allocating,
    Decoding,
    Finalizing,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: usize,
    pub total: usize,
}

/// Class of setup failure. A partial volume is never published.
#[derive(Debug, Clone, PartialEq)]
pub enum BuildError {
    Cancelled,
    /// Budget refusal (while allocating the volume or decoding a slice).
    Budget(String),
    /// Source file disappeared, changed or could not be read. `index` is the source slice index.
    Source {
        index: usize,
        problem: SourceProblem,
    },
    /// The file's actual identity/geometry contradicts the index.
    Mismatch {
        index: usize,
        field: &'static str,
    },
    Decode {
        index: usize,
        message: String,
    },
    /// Slice format differs from the others, or the calibration is invalid.
    Format {
        index: usize,
        what: &'static str,
    },
    Volume(String),
    Shutdown,
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("cancelled"),
            Self::Budget(m) => write!(f, "memory budget: {m}"),
            Self::Source { index, problem } => {
                write!(f, "source problem (slice {index}): {problem:?}")
            }
            Self::Mismatch { index, field } => {
                write!(f, "index conflict (slice {index}): {field}")
            }
            Self::Decode { index, message } => write!(f, "decode error (slice {index}): {message}"),
            Self::Format { index, what } => write!(f, "format (slice {index}): {what}"),
            Self::Volume(m) => write!(f, "volume: {m}"),
            Self::Shutdown => f.write_str("closed"),
        }
    }
}

impl std::error::Error for BuildError {}

/// External memory return hook: requests `need` bytes and returns the bytes actually released. The
/// owner (e.g. the cache of the 2B decode engine) provides the hook; this crate only requests
/// (`Engine::reclaim_bytes` is a suitable implementation).
pub type ReclaimFn = Arc<dyn Fn(ByteCount) -> ByteCount + Send + Sync>;

#[derive(Clone)]
pub struct BuildOptions {
    /// Number of decode threads; 0 = automatic (`auto_workers`).
    pub workers: usize,
    /// Number of slices in flight at the same time; 0 = `2 * workers`.
    pub window: usize,
    /// Test hooks.
    pub decode_hooks: lean_decode::engine::DecodeHooks,
    /// Budget wait (decode side).
    pub reserve_timeout: Duration,
    /// Free budget to leave for the foreground 2B after the volume reservation. `None`: `min(64
    /// MiB, limit/8)`.
    pub foreground_headroom: Option<ByteCount>,
    /// Memory return hook given by the owner, called if the budget is insufficient (at most 3
    /// attempts).
    pub reclaim: Option<ReclaimFn>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            workers: 0,
            window: 0,
            decode_hooks: Default::default(),
            reserve_timeout: Duration::from_secs(10),
            foreground_headroom: None,
            reclaim: None,
        }
    }
}

/// Automatic worker count: half of the cores, 1..=4. Leaves cores for the foreground 2B decode and
/// the UI. This value was not chosen by measurement on this machine; see
/// `docs/VOLUME_BENCHMARK_09F.md`.
pub fn auto_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(2, std::num::NonZero::get)
        .div_ceil(2)
        .clamp(1, 4)
}

pub(crate) fn budget_or<E: std::fmt::Display>(e: E) -> BuildError {
    BuildError::Budget(e.to_string())
}

fn map_buffer(e: lean_volume::Error) -> BuildError {
    match e {
        lean_volume::Error::Cancelled => BuildError::Cancelled,
        lean_volume::Error::Buffer(b) => budget_or(format!("{b:?}")),
        other => BuildError::Volume(format!("{other:?}")),
    }
}

fn map_decode(index: usize, e: DecodeError) -> BuildError {
    match e {
        DecodeError::Cancelled | DecodeError::Invalidated => BuildError::Cancelled,
        DecodeError::Shutdown => BuildError::Shutdown,
        DecodeError::Source(problem) => BuildError::Source { index, problem },
        DecodeError::MetadataMismatch(field) => BuildError::Mismatch { index, field },
        DecodeError::Resource(r) => budget_or(r),
        DecodeError::Allocation => BuildError::Budget("allocation failed".into()),
        other => BuildError::Decode {
            index,
            message: other.to_string(),
        },
    }
}

struct Pending {
    /// Source slice index (`Plan::slices`).
    source: usize,
    ticket: DecodeTicket,
}

/// If the volume + slice tables + foreground share do not fit the manager limit, it first asks the
/// owner for a memory return (at most 3 attempts); otherwise it returns a typed budget error. It
/// runs before any slice is decoded.
fn ensure_budget(
    manager: &Arc<ResourceManager>,
    plan: &Sources<'_>,
    opts: &BuildOptions,
    inflight: ByteCount,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), BuildError> {
    let n = plan.slices.len() as u64;
    // Mapping (≈ 32 bytes) + order table (8 bytes) + safety margin.
    let tables = n.saturating_mul(64);
    for attempt in 0..=3 {
        if cancelled() {
            return Err(BuildError::Cancelled);
        }
        let snap = manager.snapshot();
        let hard = snap.hard_limit.as_bytes();
        // A new large volume is only placed within the target that shrinks with pressure (on a
        // manager without a provider, target = limit). An image and volume that are already open
        // are not affected.
        let ceiling = snap.effective.soft_target.as_bytes().min(hard);
        let headroom = opts
            .foreground_headroom
            .map_or_else(|| (64u64 << 20).min(hard / 8), ByteCount::as_bytes);
        let wanted = snap
            .reserved
            .as_bytes()
            .saturating_add(plan.volume_bytes.as_bytes())
            .saturating_add(tables)
            .saturating_add(inflight.as_bytes())
            .saturating_add(headroom);
        if wanted <= ceiling {
            return Ok(());
        }
        // Even if everything is given back and it still will not fit, another cache is not emptied
        // in vain.
        if wanted - snap.reserved.as_bytes() > ceiling {
            break;
        }
        let need = ByteCount::new(wanted - ceiling);
        match &opts.reclaim {
            Some(f) if attempt < 3 => {
                if f(need).is_zero() {
                    break;
                }
            }
            _ => break,
        }
    }
    let snap = manager.snapshot();
    Err(BuildError::Budget(format!(
        "not enough budget for volume {} + in-flight slices + foreground share (limit {}, \
         reserved {})",
        plan.volume_bytes,
        snap.effective.soft_target.min(snap.hard_limit),
        snap.reserved
    )))
}

/// Ensures the engine shutdown on every exit path.
struct EngineGuard(Engine);
impl Drop for EngineGuard {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

#[derive(Clone, Copy, PartialEq)]
struct FormatSeen {
    signed: bool,
    bits_allocated: u8,
    bits_stored: u8,
}

/// Time breakdown of the setup (for measurement and observation; does not affect behavior).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BuildStats {
    /// Volume reservation + allocation + starting the decode engine.
    pub allocate: Duration,
    /// Waiting for the decode result (file read + decode): total time the main loop was blocked.
    pub wait_decode: Duration,
    /// Writes the solved slice into the volume field (`Builder::push`).
    pub place: Duration,
    /// Source validation (re-reads size and timestamp) and engine shutdown.
    pub finish: Duration,
    pub total: Duration,
    pub workers: usize,
    pub window: usize,
    pub slices: usize,
}

pub fn build_volume(
    manager: &Arc<ResourceManager>,
    plan: &Plan,
    opts: &BuildOptions,
    cancel: &AtomicBool,
    progress: &dyn Fn(Progress),
) -> Result<Volume, BuildError> {
    build_volume_with_stats(manager, plan, opts, cancel, progress).map(|(v, _)| v)
}

/// Builds the volume. `cancel` is checked between slices and during the decode wait. `progress` is
/// called without holding the lock and its frequency is limited (the caller's responsibility).
pub fn build_volume_with_stats(
    manager: &Arc<ResourceManager>,
    plan: &Plan,
    opts: &BuildOptions,
    cancel: &AtomicBool,
    progress: &dyn Fn(Progress),
) -> Result<(Volume, BuildStats), BuildError> {
    let planes = plan.planes();
    build_core(
        manager,
        &Sources::of(plan),
        opts,
        cancel,
        progress,
        |c: &dyn Fn() -> bool| Builder::new(manager, &planes, c),
    )
}

/// The same core for an irregular plan (budget, bounded window, identity and format checks, source
/// validation). The result is not cached; the caller becomes the sole owner.
pub fn build_irregular(
    manager: &Arc<ResourceManager>,
    plan: &IrregularPlan,
    opts: &BuildOptions,
    cancel: &AtomicBool,
    progress: &dyn Fn(Progress),
) -> Result<IrregularVolume, BuildError> {
    build_core(
        manager,
        &Sources::of_irregular(plan),
        opts,
        cancel,
        progress,
        |c: &dyn Fn() -> bool| {
            IrregularBuilder::new(manager, plan.geometry.clone(), plan.order.clone(), c)
        },
    )
    .map(|(v, _)| v)
}

fn build_core<S: Sink>(
    manager: &Arc<ResourceManager>,
    plan: &Sources<'_>,
    opts: &BuildOptions,
    cancel: &AtomicBool,
    progress: &dyn Fn(Progress),
    make: impl FnOnce(&dyn Fn() -> bool) -> Result<S, lean_volume::Error>,
) -> Result<(S::Out, BuildStats), BuildError> {
    let t_start = Instant::now();
    let mut stats = BuildStats::default();
    let total = plan.slices.len();
    let is_cancelled = || cancel.load(Ordering::Acquire);
    if is_cancelled() {
        return Err(BuildError::Cancelled);
    }
    progress(Progress {
        phase: Phase::Allocating,
        done: 0,
        total,
    });
    let workers = if opts.workers == 0 {
        auto_workers()
    } else {
        opts.workers
    };
    let window = if opts.window == 0 {
        workers * 2
    } else {
        opts.window
    }
    .max(1);
    let est = ByteCount::of_elements(
        u64::from(plan.rows) * u64::from(plan.columns),
        usize::from(plan.bits_allocated / 8),
    )
    .ok_or_else(|| BuildError::Volume("size overflow".into()))?;
    // Each in-flight slice: decoded frame + decode work buffer + margin ≈ 3 × frame.
    let inflight = est
        .checked_mul((window as u64).saturating_mul(3))
        .ok_or_else(|| BuildError::Volume("size overflow".into()))?;
    ensure_budget(manager, plan, opts, inflight, &is_cancelled)?;
    // Volume reservation: the budget refusal is issued here, before any slice is decoded.
    let mut builder = make(&is_cancelled).map_err(map_buffer)?;

    let cfg = DecodeConfig {
        workers,
        // Dedicated engine: all workers belong to this job. To keep a foreground worker anyway, the
        // Interactive priority is used instead of disabling the optional limit (it is not treated
        // as optional).
        max_optional_workers: workers,
        max_queued: (window * 2).max(16),
        // Cache OFF: slices go only to the volume; the 2D cache is not touched.
        cache: CacheConfig {
            max_bytes: ByteCount::ZERO,
            protected_percent: 0,
        },
        cancel_superseded: false,
        reserve_timeout: Some(opts.reserve_timeout),
        hooks: opts.decode_hooks.clone(),
        ..DecodeConfig::default()
    };
    stats.workers = workers;
    stats.window = window;
    stats.slices = total;
    let engine = EngineGuard(Engine::new(cfg, manager.clone()).map_err(|e| map_decode(0, e))?);
    let vp = engine.0.viewport(ViewportId(0));

    let mut order = plan.order.iter().copied();
    let mut queue: VecDeque<Pending> = VecDeque::with_capacity(window);
    let mut done = 0usize;
    let mut seen: Option<FormatSeen> = None;
    stats.allocate = t_start.elapsed();
    progress(Progress {
        phase: Phase::Decoding,
        done: 0,
        total,
    });

    loop {
        // Fill the window.
        while queue.len() < window {
            let Some(source) = order.next() else { break };
            let s = &plan.slices[source];
            let req = FrameRequest::new(
                FrameKey::new(Arc::clone(&s.path), s.frame, s.revision),
                SeriesTag(1),
            )
            .expect(s.expected.clone())
            .estimate(est);
            queue.push_back(Pending {
                source,
                ticket: vp.request(req, ResourcePriority::Interactive),
            });
        }
        let Some(head) = queue.pop_front() else { break };
        let t_wait = Instant::now();
        let outcome = loop {
            if is_cancelled() {
                head.ticket.cancel();
                return Err(BuildError::Cancelled);
            }
            if let Some(o) = head.ticket.wait(Duration::from_millis(20)) {
                break o;
            }
        };
        stats.wait_decode += t_wait.elapsed();
        let frame = outcome.result.map_err(|e| map_decode(head.source, e))?;
        let idx = head.source;
        if builder.next_index() != Some(idx) {
            return Err(BuildError::Volume(
                "slice order does not match Builder".into(),
            ));
        }
        let fmt = frame.format();
        let cur = FormatSeen {
            signed: fmt.signed(),
            bits_allocated: fmt.bits_allocated(),
            bits_stored: fmt.bits_stored(),
        };
        match seen {
            None => seen = Some(cur),
            Some(s) if s != cur => {
                return Err(BuildError::Format {
                    index: idx,
                    what: "slice format changed",
                });
            }
            Some(_) => {}
        }
        if frame.rows() != plan.rows || frame.columns() != plan.columns {
            return Err(BuildError::Mismatch {
                index: idx,
                field: "rows/columns",
            });
        }
        // If there is no rescale, values are unitless: identity mapping, no HU claim (plan warning
        // `NoRescale`).
        let rescale = frame.rescale().map_err(|_| BuildError::Format {
            index: idx,
            what: "invalid rescale",
        })?;
        let padding = frame.padding().map_err(|_| BuildError::Format {
            index: idx,
            what: "invalid padding",
        })?;
        let mapping = Mapping {
            signed: cur.signed,
            slope: rescale.map_or(1.0, |r| r.slope),
            intercept: rescale.map_or(0.0, |r| r.intercept),
            padding: padding.map(|p| (p.low(), p.high())),
        };
        let t_place = Instant::now();
        let r = match frame.pixels() {
            FramePixels::U8(b) => builder.push(idx, b.as_slice(), mapping, &is_cancelled),
            FramePixels::I8(b) => builder.push(idx, b.as_slice(), mapping, &is_cancelled),
            FramePixels::U16(b) => builder.push(idx, b.as_slice(), mapping, &is_cancelled),
            FramePixels::I16(b) => builder.push(idx, b.as_slice(), mapping, &is_cancelled),
            // A color slice does not enter the volume (no gray value; no silent conversion to
            // gray).
            FramePixels::Rgb8(_) => {
                return Err(BuildError::Format {
                    index: idx,
                    what: "color slice does not enter the volume",
                });
            }
        };
        // Release the slice buffer immediately: the budget goes to the next slices.
        drop(frame);
        stats.place += t_place.elapsed();
        r.map_err(|e| match e {
            lean_volume::Error::InvalidCalibration => BuildError::Format {
                index: idx,
                what: "invalid calibration",
            },
            lean_volume::Error::OutOfRange => BuildError::Format {
                index: idx,
                what: "pixel value out of range",
            },
            other => map_buffer(other),
        })?;
        done += 1;
        progress(Progress {
            phase: Phase::Decoding,
            done,
            total,
        });
    }
    if is_cancelled() {
        return Err(BuildError::Cancelled);
    }
    progress(Progress {
        phase: Phase::Finalizing,
        done,
        total,
    });
    let t_finish = Instant::now();
    let volume = builder.finish().map_err(map_buffer)?;
    // Whether the file changed during creation (size/timestamp). A content change with the same
    // size and timestamp cannot be detected: see docs/VOLUME_CONNECTOR_09F.md.
    verify_slices(plan.slices, &is_cancelled)?;
    drop(vp);
    drop(engine);
    stats.finish = t_finish.elapsed();
    stats.total = t_start.elapsed();
    Ok((volume, stats))
}

/// Whether the current (size, timestamp) value of each source matches the one in the index.
pub fn verify_sources(plan: &Plan, cancelled: &dyn Fn() -> bool) -> Result<(), BuildError> {
    verify_slices(&plan.slices, cancelled)
}

fn verify_slices(slices: &[SliceSource], cancelled: &dyn Fn() -> bool) -> Result<(), BuildError> {
    for (i, s) in slices.iter().enumerate() {
        if cancelled() {
            return Err(BuildError::Cancelled);
        }
        // The slices of an Enhanced object are in one file.
        if i > 0 && slices[i - 1].path == s.path && slices[i - 1].revision == s.revision {
            continue;
        }
        match SourceRevision::probe(&s.path) {
            Ok(now) if s.revision.matches(&now) => {}
            Ok(_) => {
                return Err(BuildError::Source {
                    index: i,
                    problem: SourceProblem::Changed,
                });
            }
            Err(problem) => return Err(BuildError::Source { index: i, problem }),
        }
    }
    Ok(())
}
