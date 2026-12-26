//! Source grid only. Bounds are inclusive voxel indices. Run off the UI thread.
//! Z increases with stack order. Sagittal and coronal output rows run from high Z to low Z.
//!
//! 09E.1 waiting rules: every wait on the GPU is bounded by ONE deadline per projection
//! (`CacheConfig::projection_timeout`), counted from the start of the call. A timeout, a cancellation or a
//! lost device after submission does NOT free what the dispatch touches: the buffers, the bind group, the
//! temporary charge and a handle to the resident volume are attached to the submission's `Completion` and
//! the in-flight slot moves to the cache's `pending` list. They are released only when the GPU reports the
//! work done (or the device is declared lost). `max_in_flight` therefore also bounds abandoned work.
//! A driver call that never returns cannot be interrupted from Rust; see `docs/PROJECTION_LIFETIME_09E1.md`.
use super::WgpuTransport;
use crate::{Completion, GpuCache, GpuError as E, Transport, cache::Charge};
use lean_resources::{ResourceClass, ResourcePriority, TrackedBuffer};
use lean_volume::{Axis, Mapping, Volume, projection::Mode};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use wgpu::BufferUsages as U;

pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Calibrated extrema in row order. All-padding pixels are NaN.
    pub values: TrackedBuffer<f64>,
    /// Present only if auto had to use CPU.
    pub fallback: Option<E>,
    pub timing: Timing,
}
/// How the GPU holds the source data for one projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strategy {
    /// No GPU work (CPU fallback).
    #[default]
    None,
    /// Whole volume resident in one storage binding (09D).
    Resident,
    /// Pool of source-slice slots; chunks combine on the GPU (09E.2).
    Window,
}
/// Which GPU layout a session may use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    /// Resident when the volume fits the device limits and budget; the sliding window otherwise (axial only).
    #[default]
    Auto,
    Resident,
    /// Always the window. `slots` lowers the pool size (tests, small devices).
    Window {
        slots: Option<usize>,
    },
}
/// Wall times of one projection call (CPU clock; GPU execution is inside `wait`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    /// Slice/volume upload and pipeline build; zero when everything needed was already resident.
    pub upload: Duration,
    /// Slot, limit and budget checks and charges before any buffer exists.
    pub prepare: Duration,
    /// Output, parameter and readback buffer creation.
    pub alloc: Duration,
    /// Bind group and command encoding.
    pub encode: Duration,
    /// `Queue::submit` calls only (all chunks).
    pub submit: Duration,
    /// Registering the completion and map callbacks.
    pub register: Duration,
    /// Waiting for the GPU and the map callback.
    pub wait: Duration,
    /// Reading the mapped buffer into calibrated f64.
    pub convert: Duration,
    /// Device polls inside `wait`, and the longest one.
    pub polls: u32,
    pub max_poll: Duration,
    pub strategy: Strategy,
    pub chunks: u32,
    pub uploaded_slices: u32,
    pub reused_slices: u32,
    pub uploaded_bytes: u64,
}
#[derive(Clone, Copy)]
pub struct Request {
    pub axis: Axis,
    pub first: u32,
    pub last: u32,
    pub mode: Mode,
}
struct Resident {
    src: wgpu::Buffer,
    pipe: wgpu::ComputePipeline,
    _charge: Charge,
}
mod window;
pub use window::WindowStats;
/// Everything one submission series touches plus its completion signal. After a finished read it just drops.
/// After a timeout, cancellation or loss it is attached to the submissions' `Completion` and lives until the
/// GPU is done with it (`fail`).
struct Flight<'a> {
    t: &'a WgpuTransport,
    keep: Vec<Box<dyn std::any::Any + Send>>,
    done: Completion,
    last: Option<wgpu::SubmissionIndex>,
    slot: Option<crate::cache::Slot<'a>>,
}
impl<'a> Flight<'a> {
    fn new(t: &'a WgpuTransport, slot: crate::cache::Slot<'a>) -> Self {
        Self {
            t,
            keep: Vec::new(),
            done: Completion::default(),
            last: None,
            slot: Some(slot),
        }
    }
    fn hold(&mut self, x: impl std::any::Any + Send) {
        self.keep.push(Box::new(x));
    }
    fn submit(&mut self, cmd: wgpu::CommandBuffer) -> Result<(), E> {
        self.last = Some(self.t.scoped(|| self.t.queue.submit([cmd]))?);
        Ok(())
    }
    /// Retires everything when the GPU may still touch it; otherwise the drop frees it at once.
    fn fail(self, e: E) -> E {
        if self.last.is_some() {
            let flag = self.done.clone();
            self.t.queue.on_submitted_work_done(move || flag.complete());
        }
        self.retire_registered(e)
    }
    /// Same, when the completion callback is already registered.
    fn retire_registered(mut self, e: E) -> E {
        if self.last.is_some() {
            for x in std::mem::take(&mut self.keep) {
                self.done.keep(x);
            }
            if let Some(slot) = self.slot.take() {
                slot.retire(self.done.clone());
            }
        }
        e
    }
}
#[derive(Default)]
struct Core {
    resident: Option<Arc<Resident>>,
    window: Option<window::Window>,
    uploads: usize,
    policy: Policy,
}
pub struct Session<'a> {
    cache: &'a GpuCache<WgpuTransport>,
    v: &'a Volume,
    core: Core,
}
/// Same as [`Session`] but owns its handles, so it can live on a worker thread.
pub struct OwnedSession {
    cache: Arc<GpuCache<WgpuTransport>>,
    v: Arc<Volume>,
    core: Core,
}

/// How a bounded wait over a pending buffer map ended. A timeout never means the GPU work ended.
#[derive(Debug, PartialEq)]
pub(crate) enum WaitEnd {
    Mapped(Result<(), String>),
    Timeout,
    Lost,
    Cancelled,
    /// The completion callback was dropped without a result.
    Gone,
}
/// One total deadline for the whole wait. `block(d)` waits at most `d` for GPU progress and must not
/// spin; `step` bounds how late cancellation and device loss are noticed.
pub(crate) fn bounded_wait(
    rx: &mpsc::Receiver<Result<(), String>>,
    deadline: Instant,
    step: Duration,
    stop: &dyn Fn() -> bool,
    lost: &dyn Fn() -> bool,
    mut block: impl FnMut(Duration),
) -> WaitEnd {
    loop {
        match rx.try_recv() {
            Ok(r) => return WaitEnd::Mapped(r),
            Err(mpsc::TryRecvError::Disconnected) => {
                return if lost() { WaitEnd::Lost } else { WaitEnd::Gone };
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if lost() {
            return WaitEnd::Lost;
        }
        if stop() {
            return WaitEnd::Cancelled;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return WaitEnd::Timeout;
        }
        block(left.min(step));
    }
}
const WAIT_STEP: Duration = Duration::from_millis(4);

fn bias(m: Mapping) -> i32 {
    if m.signed { 32768 } else { 0 }
}
fn value(x: u32, m: Mapping) -> Option<f64> {
    let raw = x as i32 - bias(m);
    if x == 65536 || m.padding.is_some_and(|(lo, hi)| (lo..=hi).contains(&raw)) {
        None
    } else {
        Some(raw as f64 * m.slope + m.intercept)
    }
}
fn check(stop: &dyn Fn() -> bool) -> Result<(), E> {
    if stop() { Err(E::Cancelled) } else { Ok(()) }
}
fn internal(e: impl std::fmt::Display) -> E {
    E::Internal(e.to_string())
}
impl<'a> Session<'a> {
    pub fn new(cache: &'a GpuCache<WgpuTransport>, v: &'a Volume) -> Self {
        Self::with_policy(cache, v, Policy::Auto)
    }
    pub fn with_policy(cache: &'a GpuCache<WgpuTransport>, v: &'a Volume, policy: Policy) -> Self {
        Self {
            cache,
            v,
            core: Core {
                policy,
                ..Core::default()
            },
        }
    }
    pub fn uploads(&self) -> usize {
        self.core.uploads
    }
    /// Window bookkeeping, when this session uses the sliding window.
    pub fn window_stats(&self) -> Option<WindowStats> {
        self.core.window.as_ref().map(|w| w.stats)
    }
    /// Auto permits CPU grid reduction on unavailable GPU resources or mixed calibration.
    pub fn project(&mut self, q: Request, auto: bool, stop: &dyn Fn() -> bool) -> Result<Image, E> {
        project(self.cache, self.v, &mut self.core, q, auto, stop)
    }
}
/// What a request would need from this session right now, without touching the device. Feeds the engine
/// selector (09E.3): eligibility first, then upload cost.
#[derive(Clone, Debug)]
pub struct Probe {
    pub supported: Result<(), String>,
    /// The source is on the device already (resident volume, or every slice of the request in the window).
    pub warm: bool,
    pub missing_bytes: u64,
    pub missing_slices: u32,
}
fn probe(cache: &GpuCache<WgpuTransport>, v: &Volume, core: &Core, q: Request) -> Probe {
    let no = |why: String| Probe {
        supported: Err(why),
        warm: false,
        missing_bytes: 0,
        missing_slices: 0,
    };
    let g = v.geometry();
    let shear = g.in_plane_shear_per_slice();
    let drift = (shear.dot(g.x_direction()) / g.column_spacing())
        .abs()
        .max((shear.dot(g.y_direction()) / g.row_spacing()).abs())
        * (g.nz() - 1) as f64;
    if !drift.is_finite() || drift > 1e-10 {
        return no("sheared source needs the patient-space sampler".into());
    }
    let maps = v.slice_mappings();
    let m = maps[0];
    if !maps.iter().all(|a| {
        a.signed == m.signed
            && a.padding == m.padding
            && a.slope == m.slope
            && a.intercept == m.intercept
    }) {
        return no("mixed calibration across slices".into());
    }
    let (x, y, z) = (g.nx(), g.ny(), g.nz() as u32);
    let (w, h, n) = match q.axis {
        Axis::Axial => (x, y, z),
        Axis::Coronal => (x, z, y),
        Axis::Sagittal => (y, z, x),
    };
    if q.first > q.last || q.last >= n {
        return no("request outside the volume".into());
    }
    let t = cache.transport();
    if t.healthy().is_err() {
        return no("device not healthy".into());
    }
    let lim = t.device.limits();
    let limit = lim.max_buffer_size.min(lim.max_storage_buffer_binding_size);
    if u64::from(w) * u64::from(h) * 4 > limit
        || w.max(h).div_ceil(8) > lim.max_compute_workgroups_per_dimension
    {
        return no("output larger than the device limit".into());
    }
    let bytes = (v.biased_codes().len() as u64).div_ceil(2) * 4;
    let axial = matches!(q.axis, Axis::Axial);
    if core.resident.is_some() {
        return Probe {
            supported: Ok(()),
            warm: true,
            missing_bytes: 0,
            missing_slices: 0,
        };
    }
    if let Some(win) = &core.window {
        // The pool is indexed by axial slice: another axis' bounds must not reach it.
        if !axial {
            return no("window needs axial".into());
        }
        let miss = win.missing(q.first, q.last);
        return Probe {
            supported: Ok(()),
            // The pool exists: only the missing slices cost something (`missing_bytes`).
            warm: true,
            missing_bytes: u64::from(miss) * win.slice_bytes(),
            missing_slices: miss,
        };
    }
    match core.policy {
        Policy::Window { .. } if !axial => no("window needs axial".into()),
        Policy::Resident | Policy::Auto if bytes > limit && !axial => {
            no("volume larger than one binding".into())
        }
        _ => {
            let per = bytes / u64::from(z.max(1));
            let slices = if bytes > limit || matches!(core.policy, Policy::Window { .. }) {
                q.last - q.first + 1
            } else {
                z
            };
            Probe {
                supported: Ok(()),
                warm: false,
                missing_bytes: if slices == z {
                    bytes
                } else {
                    per * u64::from(slices)
                },
                missing_slices: slices,
            }
        }
    }
}
impl OwnedSession {
    pub fn probe(&self, q: Request) -> Probe {
        probe(&self.cache, &self.v, &self.core, q)
    }
    pub fn new(cache: Arc<GpuCache<WgpuTransport>>, v: Arc<Volume>) -> Self {
        Self::with_policy(cache, v, Policy::Auto)
    }
    pub fn with_policy(
        cache: Arc<GpuCache<WgpuTransport>>,
        v: Arc<Volume>,
        policy: Policy,
    ) -> Self {
        Self {
            cache,
            v,
            core: Core {
                policy,
                ..Core::default()
            },
        }
    }
    pub fn uploads(&self) -> usize {
        self.core.uploads
    }
    pub fn window_stats(&self) -> Option<WindowStats> {
        self.core.window.as_ref().map(|w| w.stats)
    }
    pub fn volume(&self) -> &Arc<Volume> {
        &self.v
    }
    pub fn project(&mut self, q: Request, auto: bool, stop: &dyn Fn() -> bool) -> Result<Image, E> {
        project(&self.cache, &self.v, &mut self.core, q, auto, stop)
    }
}
fn project(
    cache: &GpuCache<WgpuTransport>,
    v: &Volume,
    core: &mut Core,
    q: Request,
    auto: bool,
    stop: &dyn Fn() -> bool,
) -> Result<Image, E> {
    let started = Instant::now();
    // One deadline for this call, however many internal steps follow.
    let deadline = started
        .checked_add(cache.projection_timeout())
        .unwrap_or_else(|| started + Duration::from_secs(86_400));
    cache.open_projection()?;
    check(stop)?;
    let g = v.geometry();
    // A physical slab on a sheared grid requires the patient-space ray sampler.
    let shear = g.in_plane_shear_per_slice();
    let drift = (shear.dot(g.x_direction()) / g.column_spacing())
        .abs()
        .max((shear.dot(g.y_direction()) / g.row_spacing()).abs())
        * (g.nz() - 1) as f64;
    if !drift.is_finite() || drift > 1e-10 {
        return Err(E::UnsupportedFormat("shear requires 09C".into()));
    }
    let (x, y, z) = (g.nx(), g.ny(), g.nz() as u32);
    let xy = x.checked_mul(y).ok_or(E::Overflow)?;
    xy.checked_mul(z).ok_or(E::Overflow)?;
    let (w, h, col, row, stride, n, flip) = match q.axis {
        Axis::Axial => (x, y, 1, x, xy, z, 0),
        Axis::Coronal => (x, z, 1, xy, x, y, 1),
        Axis::Sagittal => (y, z, x, xy, 1, x, 1),
    };
    if q.first > q.last || q.last >= n {
        return Err(E::Mismatch);
    }
    let mut out = TrackedBuffer::new_filled(
        cache.resources(),
        ResourceClass::ProjectionScratch,
        ResourcePriority::Interactive,
        (w * h) as usize,
        f64::NAN,
    )
    .map_err(|e| E::HostBudget(format!("{e:?}")))?;
    let p = [
        w,
        h,
        col,
        row,
        q.first * stride,
        stride,
        q.last - q.first + 1,
        0,
        0,
        0,
        flip,
        0,
    ];
    let mut timing = Timing::default();
    let fallback = match gpu(
        cache,
        v,
        core,
        q,
        p,
        out.as_mut_slice(),
        stop,
        deadline,
        &mut timing,
    ) {
        Ok(()) => None,
        Err(e)
            if auto
                && matches!(
                    e,
                    E::GpuBudget { .. }
                        | E::HostBudget(_)
                        | E::TooLarge { .. }
                        | E::UnsupportedFormat(_)
                        | E::QueueFull
                        | E::DeviceLost
                        | E::OutOfMemory
                        | E::Timeout
                ) =>
        {
            cache.open_projection()?;
            let codes = v.biased_codes();
            for j in 0..h {
                check(stop)?;
                let base = p[4] + if flip == 1 { h - 1 - j } else { j } * row;
                for i in 0..w {
                    let mut best = f64::NAN;
                    for k in 0..p[6] {
                        let idx = base + i * col + k * stride;
                        let m = v.slice_mappings()[(idx / xy) as usize];
                        if let Some(val) = value(codes[idx as usize] as u32, m) {
                            best = match q.mode {
                                Mode::Mip => best.max(val),
                                Mode::MinIp => best.min(val),
                            }
                        }
                    }
                    out.as_mut_slice()[(j * w + i) as usize] = best;
                }
            }
            Some(e)
        }
        Err(e) => return Err(e),
    };
    check(stop)?;
    cache.open_projection()?;
    Ok(Image {
        width: w,
        height: h,
        values: out,
        fallback,
        timing,
    })
}
#[allow(clippy::too_many_arguments)]
fn gpu(
    cache: &GpuCache<WgpuTransport>,
    v: &Volume,
    core: &mut Core,
    q: Request,
    p: [u32; 12],
    out: &mut [f64],
    stop: &dyn Fn() -> bool,
    deadline: Instant,
    timing: &mut Timing,
) -> Result<(), E> {
    let l = launch(cache, v, core, q, p, out.len(), stop, timing)?;
    // Slice uploads and multi-chunk windows can use up the single deadline before the GPU even starts.
    // The GPU wait keeps at least half the configured timeout counted from the end of the launch, so a big
    // job is not declared timed out by its own host-side preparation. Still bounded: no infinite waits.
    let wait_deadline = deadline.max(
        Instant::now()
            .checked_add(cache.projection_timeout() / 2)
            .unwrap_or(deadline),
    );
    read_back(
        cache,
        l.flight,
        &l.read,
        l.m,
        out,
        stop,
        wait_deadline,
        timing,
    )
}
/// A dispatch series that was handed to the queue and not yet read back.
struct Launched<'a> {
    flight: Flight<'a>,
    read: wgpu::Buffer,
    m: Mapping,
}
#[allow(clippy::too_many_arguments)]
fn launch<'a>(
    cache: &'a GpuCache<WgpuTransport>,
    v: &Volume,
    core: &mut Core,
    q: Request,
    mut p: [u32; 12],
    out_len: usize,
    stop: &dyn Fn() -> bool,
    timing: &mut Timing,
) -> Result<Launched<'a>, E> {
    let prepared = Instant::now();
    let slot = cache.slot()?;
    let maps = v.slice_mappings();
    let m = maps[0];
    if !maps.iter().all(|a| {
        a.signed == m.signed
            && a.padding == m.padding
            && a.slope == m.slope
            && a.intercept == m.intercept
    }) {
        return Err(E::UnsupportedFormat("mixed mapping".into()));
    }
    let maximum = matches!(q.mode, Mode::Mip) == (m.slope > 0.);
    p[7] = u32::from(maximum);
    let (lo, hi) = m.padding.unwrap_or((1, 0));
    p[8] = (lo + bias(m)) as u32;
    p[9] = (hi + bias(m)) as u32;
    let t = cache.transport();
    t.healthy()?;
    let d = &t.device;
    let lim = d.limits();
    let codes = v.biased_codes();
    let bytes = (codes.len() as u64).div_ceil(2) * 4;
    let size = out_len as u64 * 4;
    let limit = lim.max_buffer_size.min(lim.max_storage_buffer_binding_size);
    if size > limit || p[0].max(p[1]).div_ceil(8) > lim.max_compute_workgroups_per_dimension {
        return Err(E::TooLarge {
            width: p[0],
            height: p[1],
            limit,
        });
    }
    // Strategy. Auto keeps what already exists, then prefers the resident layout when it fits.
    let axial = matches!(q.axis, Axis::Axial);
    let window_ok = |what: &str| {
        if axial {
            Ok(())
        } else {
            Err(E::UnsupportedFormat(format!("window needs axial ({what})")))
        }
    };
    let mut use_window = match core.policy {
        Policy::Resident => false,
        Policy::Window { .. } => {
            window_ok("forced")?;
            true
        }
        // Auto keeps an existing layout; axial requests switch to the window when the whole volume cannot
        // be bound. Other axes have no window: they get the resident layout or `TooLarge` below.
        Policy::Auto => {
            core.resident.is_none() && axial && (core.window.is_some() || bytes > limit)
        }
    };
    if !use_window && core.resident.is_none() && bytes > limit {
        return Err(E::TooLarge {
            width: p[0],
            height: p[1],
            limit,
        });
    }
    let tmp = cache.charge_slab(size * 2 + 48, size + 48)?;
    // A resident layout the BUDGET cannot hold falls back to the window (Auto, axial).
    let mut early = None;
    if !use_window && core.resident.is_none() {
        match cache.charge_slab(bytes, 0) {
            Ok(c) => early = Some(c),
            Err(E::GpuBudget { .. } | E::HostBudget(_))
                if matches!(core.policy, Policy::Auto) && axial =>
            {
                use_window = true;
            }
            Err(e) => return Err(e),
        }
    }
    timing.prepare = prepared.elapsed();
    let mut flight = Flight::new(t, slot);
    flight.hold(tmp);
    let began = Instant::now();
    let built = (|| -> Result<(wgpu::Buffer, wgpu::Buffer), E> {
        if use_window && core.window.is_none() {
            let forced = match core.policy {
                Policy::Window { slots } => slots,
                _ => None,
            };
            core.window = Some(window::Window::new(cache, v, limit, forced)?);
            core.uploads += 1;
        }
        t.scoped(|| {
            (
                t.buffer(size, U::STORAGE | U::COPY_SRC, false),
                t.buffer(size, U::MAP_READ | U::COPY_DST, false),
            )
        })
    })();
    let (dst, read) = match built {
        Ok(x) => x,
        Err(e) => return Err(flight.fail(e)),
    };
    timing.alloc += began.elapsed();
    let outcome = if use_window {
        timing.strategy = Strategy::Window;
        match core.window.as_mut() {
            Some(win) => win.run(
                cache,
                v,
                &mut flight,
                q,
                m,
                maximum,
                &dst,
                &read,
                (p[0], p[1]),
                stop,
                timing,
            ),
            None => Err(E::NotReady),
        }
    } else {
        timing.strategy = Strategy::Resident;
        resident_dispatch(
            cache,
            v,
            core,
            early,
            &mut flight,
            p,
            &dst,
            &read,
            size,
            stop,
            timing,
        )
    };
    if let Err(e) = outcome {
        return Err(flight.fail(e));
    }
    flight.hold(dst);
    flight.hold(read.clone());
    Ok(Launched { flight, read, m })
}
/// Whole-volume layout: one upload per session, one dispatch per request (09D).
#[allow(clippy::too_many_arguments)]
fn resident_dispatch(
    cache: &GpuCache<WgpuTransport>,
    v: &Volume,
    core: &mut Core,
    early: Option<Charge>,
    flight: &mut Flight<'_>,
    p: [u32; 12],
    dst: &wgpu::Buffer,
    read: &wgpu::Buffer,
    size: u64,
    stop: &dyn Fn() -> bool,
    timing: &mut Timing,
) -> Result<(), E> {
    let t = cache.transport();
    let d = &t.device;
    let codes = v.biased_codes();
    let bytes = (codes.len() as u64).div_ceil(2) * 4;
    if core.resident.is_none() {
        let began = Instant::now();
        let charge = match early {
            Some(c) => c,
            None => cache.charge_slab(bytes, 0)?,
        };
        let shader = t.scoped(|| d.create_shader_module(wgpu::include_wgsl!("slab.wgsl")))?;
        let pipe = t.scoped(|| {
            d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &shader,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        })?;
        let src = t.scoped(|| t.buffer(bytes, U::STORAGE, true))?;
        {
            let mut view = src.get_mapped_range_mut(..).map_err(internal)?;
            for (k, chunk) in codes.chunks(8192).enumerate() {
                check(stop)?;
                let start = k * 16384;
                let mut buf = [0u8; 16384];
                let dst = &mut buf[..chunk.len() * 2];
                for (pair, x) in dst.as_chunks_mut::<2>().0.iter_mut().zip(chunk) {
                    pair.copy_from_slice(&x.to_le_bytes());
                }
                view.slice(start..start + dst.len()).copy_from_slice(dst);
            }
        }
        src.unmap();
        core.resident = Some(Arc::new(Resident {
            src,
            pipe,
            _charge: charge,
        }));
        core.uploads += 1;
        timing.upload += began.elapsed();
    }
    let began = Instant::now();
    let r = core.resident.clone().ok_or(E::NotReady)?;
    let params = t.scoped(|| t.buffer(48, U::UNIFORM, true))?;
    {
        let mut view = params.get_mapped_range_mut(..).map_err(internal)?;
        for (i, x) in p.iter().enumerate() {
            view.slice(i * 4..i * 4 + 4)
                .copy_from_slice(&x.to_le_bytes())
        }
    }
    params.unmap();
    timing.alloc += began.elapsed();
    let began = Instant::now();
    let (group, cmd) = t.scoped(|| {
        let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &r.pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: r.src.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: dst.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut enc = d.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&r.pipe);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(p[0].div_ceil(8), p[1].div_ceil(8), 1);
        }
        enc.copy_buffer_to_buffer(dst, 0, read, 0, size);
        (group, enc.finish())
    })?;
    timing.encode += began.elapsed();
    check(stop)?;
    cache.open_projection()?;
    flight.hold((r, params, group));
    let began = Instant::now();
    flight.submit(cmd)?;
    timing.submit += began.elapsed();
    timing.chunks += 1;
    Ok(())
}
/// Waits for the last submission within the deadline and converts the extrema to calibrated values.
#[allow(clippy::too_many_arguments)]
fn read_back(
    cache: &GpuCache<WgpuTransport>,
    flight: Flight<'_>,
    read: &wgpu::Buffer,
    m: Mapping,
    out: &mut [f64],
    stop: &dyn Fn() -> bool,
    deadline: Instant,
    timing: &mut Timing,
) -> Result<(), E> {
    let t = cache.transport();
    if flight.last.is_none() {
        return Err(flight.fail(E::NotReady));
    }
    let began = Instant::now();
    let flag = flight.done.clone();
    t.queue.on_submitted_work_done(move || flag.complete());
    timing.register += began.elapsed();
    let (tx, rx) = mpsc::channel();
    read.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = tx.send(result.map_err(|e| e.to_string()));
    });
    let waited = Instant::now();
    let end = bounded_wait(&rx, deadline, WAIT_STEP, stop, &|| t.is_lost(), |slice| {
        // Sleeps and polls for at most `slice`; returns early when the submission ends.
        let began = Instant::now();
        t.settle(slice, &flight.done);
        let took = began.elapsed();
        timing.polls += 1;
        timing.max_poll = timing.max_poll.max(took);
    });
    timing.wait = waited.elapsed();
    let fail = match end {
        WaitEnd::Mapped(Ok(())) => None,
        WaitEnd::Mapped(Err(e)) => Some(if t.is_lost() {
            E::DeviceLost
        } else {
            internal(e)
        }),
        WaitEnd::Timeout => Some(E::Timeout),
        WaitEnd::Lost => Some(E::DeviceLost),
        WaitEnd::Cancelled => Some(E::Cancelled),
        WaitEnd::Gone => Some(internal("map callback dropped")),
    };
    if let Some(e) = fail {
        // The callback was registered above, so `fail` must not register a second one.
        return Err(flight.retire_registered(e));
    }
    let began = Instant::now();
    let finished = (|| -> Result<(), E> {
        t.healthy()?;
        check(stop)?;
        let view = read.get_mapped_range(..).map_err(internal)?;
        for (i, bytes) in view.as_chunks::<4>().0.iter().enumerate() {
            if i % 8192 == 0 {
                check(stop)?
            }
            let code = u32::from_le_bytes(*bytes);
            if code > 65536 {
                return Err(E::Mismatch);
            }
            out[i] = value(code, m).unwrap_or(f64::NAN);
        }
        Ok(())
    })();
    read.unmap();
    timing.convert = began.elapsed();
    // The read finished, so every submission is done; `flight` and its slot drop here.
    finished
}

/// GPU lane of `lean_volume::service::Service`. Keeps at most `MAX_RESIDENT` uploaded volumes (LRU); views
/// that show the same registered volume share one upload. It is called from ONE service thread, but the
/// session is taken out of the map during the call so no lock is held while the GPU is waited on.
pub struct GpuAccelerator {
    cache: Arc<GpuCache<WgpuTransport>>,
    sessions: std::sync::Mutex<Vec<(lean_volume::service::VolumeGen, OwnedSession)>>,
}
const MAX_RESIDENT: usize = 2;
impl GpuAccelerator {
    pub fn new(cache: Arc<GpuCache<WgpuTransport>>) -> Self {
        Self {
            cache,
            sessions: std::sync::Mutex::new(Vec::new()),
        }
    }
    pub fn cache(&self) -> &Arc<GpuCache<WgpuTransport>> {
        &self.cache
    }
    /// Volumes currently uploaded.
    pub fn resident(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, Vec<(lean_volume::service::VolumeGen, OwnedSession)>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }
}
impl lean_volume::service::Accelerator for GpuAccelerator {
    fn device_generation(&self) -> u64 {
        self.cache.generation()
    }
    fn project(
        &self,
        handle: &lean_volume::service::VolumeHandle,
        spec: lean_volume::service::Spec,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<lean_volume::service::Accelerated, lean_volume::service::AccelError> {
        self.run(handle, spec, stop, None)
    }
    fn project_gated(
        &self,
        handle: &lean_volume::service::VolumeHandle,
        spec: lean_volume::service::Spec,
        stop: &(dyn Fn() -> bool + Sync),
        gate: &lean_volume::service::Gate<'_>,
    ) -> Result<lean_volume::service::Accelerated, lean_volume::service::AccelError> {
        self.run(handle, spec, stop, Some(gate))
    }
    fn retain(&self, live: &[lean_volume::service::VolumeGen]) {
        let dropped: Vec<_> = {
            let mut list = self.lock();
            let (keep, gone): (Vec<_>, Vec<_>) =
                list.drain(..).partition(|(g, _)| live.contains(g));
            *list = keep;
            gone
        };
        drop(dropped);
    }
    fn shutdown(&self, timeout: Duration) {
        self.retain(&[]);
        let _ = self.cache.shutdown(timeout);
    }
}

impl GpuAccelerator {
    fn run(
        &self,
        handle: &lean_volume::service::VolumeHandle,
        spec: lean_volume::service::Spec,
        stop: &(dyn Fn() -> bool + Sync),
        gate: Option<&lean_volume::service::Gate<'_>>,
    ) -> Result<lean_volume::service::Accelerated, lean_volume::service::AccelError> {
        use lean_volume::service::AccelError as A;
        let taken = {
            let mut list = self.lock();
            list.iter()
                .position(|(g, _)| *g == handle.generation)
                .map(|i| list.remove(i))
        };
        let (gen_, mut session) = taken.unwrap_or_else(|| {
            (
                handle.generation,
                OwnedSession::new(self.cache.clone(), handle.volume.clone()),
            )
        });
        // Nothing on the device yet: pipeline, pool and source upload are part of this request.
        let cold = session.uploads() == 0;
        let request = Request {
            axis: spec.axis,
            first: spec.first,
            last: spec.last,
            mode: spec.mode,
        };
        let refused = gate.and_then(|g| {
            let p = session.probe(request);
            g(&lean_volume::engine::AccelProbe {
                supported: p.supported,
                warm: p.warm,
                missing_bytes: p.missing_bytes,
                missing_slices: p.missing_slices,
            })
        });
        let result = match refused {
            Some(why) => Err(why),
            None => Ok(session.project(request, false, stop)),
        };
        let evicted = {
            let mut list = self.lock();
            list.insert(0, (gen_, session));
            let keep = MAX_RESIDENT.min(list.len());
            let tail = list.split_off(keep);
            drop(list);
            tail
        };
        drop(evicted);
        let result = match result {
            Ok(r) => r,
            Err(why) => return Err(A::NotChosen(why)),
        };
        match result {
            Ok(image) => Ok(lean_volume::service::Accelerated {
                shape: lean_volume::slab::Shape {
                    width: image.width,
                    height: image.height,
                },
                stats: lean_volume::service::AccelStats {
                    uploaded_bytes: image.timing.uploaded_bytes,
                    cold,
                },
                values: image.values,
            }),
            Err(E::Cancelled) => Err(A::Cancelled),
            Err(E::Timeout) => Err(A::Slow("Timeout: gpu wait timed out".into())),
            Err(E::DeviceLost) => Err(A::DeviceLost("DeviceLost".into())),
            Err(
                e @ (E::GpuBudget { .. }
                | E::HostBudget(_)
                | E::TooLarge { .. }
                | E::UnsupportedFormat(_)
                | E::QueueFull
                | E::OutOfMemory
                | E::ShuttingDown
                | E::Quarantined),
            ) => Err(A::Unavailable(format!("{e:?}"))),
            Err(e) => Err(A::Failed(format!("{e:?}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    type Pair = (
        mpsc::Sender<Result<(), String>>,
        mpsc::Receiver<Result<(), String>>,
    );
    fn channel() -> Pair {
        mpsc::channel()
    }
    fn far() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }
    const STEP: Duration = Duration::from_millis(2);

    #[test]
    fn a_result_that_never_arrives_ends_at_the_single_deadline_without_spinning() {
        let (_tx, rx) = channel();
        let started = Instant::now();
        let blocks = Cell::new(0u32);
        let end = bounded_wait(
            &rx,
            started + Duration::from_millis(60),
            STEP,
            &|| false,
            &|| false,
            |d| {
                blocks.set(blocks.get() + 1);
                std::thread::sleep(d);
            },
        );
        assert_eq!(end, WaitEnd::Timeout);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(60), "{took:?}");
        assert!(took < Duration::from_millis(400), "{took:?}");
        // Each block is a real wait of at most the step: no tight loop around try_recv.
        assert!(blocks.get() <= 40, "{} blocks", blocks.get());
        assert!(blocks.get() >= 3, "{} blocks", blocks.get());
    }
    #[test]
    fn repeated_blocks_never_restart_the_deadline() {
        let (_tx, rx) = channel();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(30);
        // `block` overshoots badly; the total still ends at the first check after the deadline.
        let end = bounded_wait(&rx, deadline, STEP, &|| false, &|| false, |_| {
            std::thread::sleep(Duration::from_millis(12));
        });
        assert_eq!(end, WaitEnd::Timeout);
        assert!(started.elapsed() < Duration::from_millis(120));
    }
    #[test]
    fn a_late_callback_after_some_blocks_is_still_delivered() {
        let (tx, rx) = channel();
        let sent = Cell::new(0u32);
        let end = bounded_wait(&rx, far(), STEP, &|| false, &|| false, |_| {
            sent.set(sent.get() + 1);
            if sent.get() == 3 {
                tx.send(Ok(())).unwrap();
            }
        });
        assert_eq!(end, WaitEnd::Mapped(Ok(())));
        assert_eq!(sent.get(), 3);
    }
    #[test]
    fn a_map_error_is_returned_as_is() {
        let (tx, rx) = channel();
        tx.send(Err("boom".into())).unwrap();
        let end = bounded_wait(&rx, far(), STEP, &|| false, &|| false, |_| {});
        assert_eq!(end, WaitEnd::Mapped(Err("boom".into())));
    }
    #[test]
    fn cancellation_device_loss_and_timeout_are_three_different_ends() {
        let (_tx, rx) = channel();
        let cancel = bounded_wait(&rx, far(), STEP, &|| true, &|| false, |_| {});
        assert_eq!(cancel, WaitEnd::Cancelled);
        let lost = bounded_wait(&rx, far(), STEP, &|| true, &|| true, |_| {});
        assert_eq!(lost, WaitEnd::Lost, "loss outranks cancellation");
        let timeout = bounded_wait(&rx, Instant::now(), STEP, &|| false, &|| false, |_| {});
        assert_eq!(timeout, WaitEnd::Timeout);
    }
    #[test]
    fn a_dropped_callback_is_loss_when_the_device_is_lost_and_gone_otherwise() {
        let (tx, rx) = channel();
        drop(tx);
        assert_eq!(
            bounded_wait(&rx, far(), STEP, &|| false, &|| true, |_| {}),
            WaitEnd::Lost
        );
        assert_eq!(
            bounded_wait(&rx, far(), STEP, &|| false, &|| false, |_| {}),
            WaitEnd::Gone
        );
    }
    #[test]
    fn cancellation_is_noticed_within_one_step() {
        let (_tx, rx) = channel();
        let polls = Cell::new(0u32);
        let stop = || {
            polls.set(polls.get() + 1);
            polls.get() > 3
        };
        let end = bounded_wait(&rx, far(), STEP, &stop, &|| false, |d| {
            assert!(d <= STEP);
        });
        assert_eq!(end, WaitEnd::Cancelled);
        assert_eq!(polls.get(), 4);
    }
    #[test]
    fn a_ready_result_wins_over_an_expired_deadline() {
        let (tx, rx) = channel();
        tx.send(Ok(())).unwrap();
        let end = bounded_wait(&rx, Instant::now(), STEP, &|| true, &|| false, |_| {});
        assert_eq!(end, WaitEnd::Mapped(Ok(())));
    }
}
