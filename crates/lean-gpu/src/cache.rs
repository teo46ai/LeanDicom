//! Byte-bounded raw frame cache for one device + one `ResourceManager`.
//!
//! - Key: `SourceKey`. The raw frame key has NO WC/WW, presentation or viewport; the full `LutKey`
//!   keys the LUT; the output is keyed by (frame sample, `LutKey`). The device generation and the
//!   manager belong to the cache itself.
//! - Raw frame, LUT and output textures share ONE budget, eviction and lifetime rule.
//! - No raw CPU frame is kept.
//! - Submission != completion != publishability. The reservation of a submitted job is tied to
//!   `Completion`.
//! - Under the state lock, only acceptance, space allocation and recording are done: staging,
//!   driver calls, waiting and dropping GPU objects are OUTSIDE the lock.
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lean_decode::DecodedFrame;
use lean_render::{CpuRenderer, LutKey, RenderCancellation, RenderError, RenderPlan};
use lean_resources::{
    ByteCount, Reservation, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
    Shortfall,
};

use crate::{
    Completion, DrawJob, GpuError, Layout, PixelView, RenderFailure, TransferFormat, Transport,
    UploadTiming, transport::DRAW_PARAMS_BYTES,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// GPU input identity. Namespaces are separate, and the caller CANNOT choose the values.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SourceKey {
    /// Raw frame: `DecodedFrame::instance`.
    Decoded(u64),
    /// Raw frame: the `SyntheticFrame`'s own identity.
    Synthetic(u64),
    /// Combined window table.
    Lut(Arc<LutKey>),
    /// Windowed output: (frame sample, transform).
    Output(Arc<(u64, LutKey)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Raw,
    Lut,
    Output,
}

impl SourceKey {
    fn kind(&self) -> Kind {
        match self {
            Self::Decoded(_) | Self::Synthetic(_) => Kind::Raw,
            Self::Lut(_) => Kind::Lut,
            Self::Output(_) => Kind::Output,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SyntheticPixels {
    U8(Vec<u8>),
    I8(Vec<i8>),
    U16(Vec<u16>),
    I16(Vec<i16>),
}

/// Test/benchmark source: bound to its immutable pixels, with automatic identity. The production
/// path is `acquire`.
#[derive(Debug)]
pub struct SyntheticFrame {
    id: u64,
    width: u32,
    height: u32,
    pixels: SyntheticPixels,
}

impl SyntheticFrame {
    pub fn new(width: u32, height: u32, pixels: SyntheticPixels) -> Result<Self, GpuError> {
        let this = Self {
            id: next_id(),
            width,
            height,
            pixels,
        };
        let len = this.view().len() as u64;
        if len == 0 || len != u64::from(width) * u64::from(height) {
            return Err(GpuError::Mismatch);
        }
        Ok(this)
    }

    pub fn view(&self) -> PixelView<'_> {
        match &self.pixels {
            SyntheticPixels::U8(v) => PixelView::U8(v),
            SyntheticPixels::I8(v) => PixelView::I8(v),
            SyntheticPixels::U16(v) => PixelView::U16(v),
            SyntheticPixels::I16(v) => PixelView::I16(v),
        }
    }

    pub fn key(&self) -> SourceKey {
        SourceKey::Synthetic(self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheConfig {
    /// Logical GPU texture budget. VRAM is not read from the adapter; `max_buffer_size` is not
    /// VRAM.
    pub gpu_budget: u64,
    /// Limit on prepared + incomplete transfers.
    pub max_in_flight: usize,
    /// Input limit including prepared ones (raw + LUT + output).
    pub max_entries: usize,
    /// At most this many window tables among the inputs.
    pub max_luts: usize,
    /// At most this many output textures; when full, an unowned one is reused.
    pub max_outputs: usize,
    /// 12A.8: persistent surface models' own pool ([`MODEL_BUDGET`] by default).
    pub model_budget: u64,
    /// TOTAL time limit of a single slab projection (from submission to the end of read-back). A
    /// timeout does not mean the job has finished: resources are kept in the `retired` list until
    /// the job really finishes.
    pub projection_timeout: Duration,
}

impl Default for CacheConfig {
    /// Conservative limits that also account for integrated GPUs.
    fn default() -> Self {
        Self {
            gpu_budget: 256 << 20,
            max_in_flight: 4,
            max_entries: 64,
            max_luts: 16,
            max_outputs: 8,
            model_budget: MODEL_BUDGET,
            projection_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Raw frame uploads.
    pub uploads: u64,
    /// Raw frame hits.
    pub hits: u64,
    pub lut_uploads: u64,
    pub lut_hits: u64,
    /// CPU LUT generation (including those dropped before transfer).
    pub lut_builds: u64,
    /// Real shader submissions.
    pub draws: u64,
    /// The same (frame, transform) output already existed.
    pub output_hits: u64,
    /// Reuse of an unowned output texture.
    pub recycled: u64,
    pub evictions: u64,
    pub uploaded_bytes: u64,
    pub rejected: u64,
    pub entries: usize,
    pub in_flight: usize,
    pub gpu_reserved: u64,
    pub gpu_peak: u64,
    /// 12A: persistent surface models, charged to their own pool ([`MODEL_BUDGET`]).
    pub model_reserved: u64,
    pub model_peak: u64,
}

/// 12A: GPU bytes of persistent surface models, apart from `gpu_budget` (which the 3D volume plan
/// fills): a model never makes the volume coarser, and a model that does not fit is refused (the
/// reference ray search stays). The C++ viewer keeps a 96 MiB mesh budget.
pub const MODEL_BUDGET: u64 = 128 << 20;

#[derive(Debug, Default)]
struct Budget {
    used: AtomicU64,
    peak: AtomicU64,
}

/// The logical GPU bytes of a texture and (in shared memory) its RAM counterpart. Returned exactly
/// once, when the last owner drops it.
#[derive(Debug)]
pub(crate) struct Charge {
    budget: Arc<Budget>,
    bytes: u64,
    shared: Option<Reservation>,
}

impl Charge {
    fn gpu_bytes(&self) -> u64 {
        self.bytes
    }

    fn shared_bytes(&self) -> u64 {
        self.shared.as_ref().map_or(0, |r| r.bytes().as_bytes())
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

/// Raw frame on the GPU. Shared via `Arc`; the reservation is returned when the last owner and the
/// last job finish.
pub struct GpuFrame<T> {
    // Field order matters: the texture is dropped BEFORE the reservation.
    texture: T,
    /// Emptied only during eviction.
    charge: Option<Arc<Charge>>,
    key: SourceKey,
    generation: u64,
    layout: Layout,
    done: Completion,
    timing: UploadTiming,
}

impl<T> GpuFrame<T> {
    pub fn key(&self) -> &SourceKey {
        &self.key
    }
    /// Backend texture (only for in-crate drawing).
    fn texture(&self) -> &T {
        &self.texture
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn layout(&self) -> Layout {
        self.layout
    }
    /// CPU times of the upload that created this input.
    pub fn timing(&self) -> UploadTiming {
        self.timing
    }
    /// Whether the transfer has completed (for publishability, `GpuCache::is_publishable`).
    pub fn is_complete(&self) -> bool {
        self.done.is_complete()
    }
}

/// Read-back copy; the RAM reservation is kept as long as the copy lives. Test/benchmark only.
#[cfg(feature = "gpu")]
impl GpuFrame<wgpu::Texture> {
    /// Output texture for presentation pass on the same device (no read-back to RAM). Valid as long
    /// as the frame lives.
    pub fn wgpu_texture(&self) -> &wgpu::Texture {
        &self.texture
    }
}

#[derive(Debug)]
pub struct Readback {
    data: Vec<u8>,
    _host: Reservation,
}

impl Deref for Readback {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data
    }
}

/// Frame handle and cache hit.
pub type Acquired<T> = Result<(Arc<GpuFrame<T>>, bool), GpuError>;

/// GPU objects reserved under the lock, to be dropped AFTER the lock is released.
type Trash<T> = Vec<Arc<GpuFrame<T>>>;

struct State<T> {
    /// LRU: oldest first.
    entries: Vec<Arc<GpuFrame<T>>>,
    /// Uploads prepared outside the lock.
    projections: usize,
    preparing: Vec<SourceKey>,
    /// Submitted, incomplete jobs.
    pending: Vec<Completion>,
    closed: bool,
    lost: bool,
    stats: CacheStats,
}

enum Admitted<T> {
    Hit(Arc<GpuFrame<T>>),
    /// New space allocated; the upload also has a staging reservation.
    New(Charge, Option<Reservation>),
    /// An unowned output texture and its reservation were taken over.
    Recycled(T, Arc<Charge>),
}

/// Draw times and hits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderTiming {
    /// CPU LUT generation (zero on a hit).
    pub lut_build: Duration,
    /// CPU preparation + submission time of the LUT transfer.
    pub lut_upload: Duration,
    pub submit: Duration,
    pub lut_hit: bool,
    pub output_hit: bool,
}

/// The result of a ticket: at the moment it is produced, it is permanently bound to the view,
/// sequence, generation, frame and transform.
pub struct Rendered<T> {
    ticket: Ticket,
    output: Arc<GpuFrame<T>>,
    timing: RenderTiming,
}

impl<T> Rendered<T> {
    pub fn ticket(&self) -> &Ticket {
        &self.ticket
    }
    pub fn output(&self) -> &Arc<GpuFrame<T>> {
        &self.output
    }
    pub fn timing(&self) -> RenderTiming {
        self.timing
    }
}

/// Preparation record: it is removed from the counter even on error or panic.
struct Preparing<'a, X: Transport> {
    cache: &'a GpuCache<X>,
    key: SourceKey,
}

impl<X: Transport> Drop for Preparing<'_, X> {
    fn drop(&mut self) {
        self.cache.lock().preparing.retain(|k| *k != self.key);
    }
}

pub struct GpuCache<X: Transport> {
    transport: X,
    manager: Arc<ResourceManager>,
    config: CacheConfig,
    generation: u64,
    budget: Arc<Budget>,
    model: Arc<Budget>,
    state: Mutex<State<X::Texture>>,
}

impl<X: Transport> GpuCache<X> {
    pub fn new(transport: X, manager: Arc<ResourceManager>, config: CacheConfig) -> Self {
        Self {
            transport,
            manager,
            config,
            generation: next_id(),
            budget: Arc::default(),
            model: Arc::default(),
            state: Mutex::new(State {
                entries: Vec::new(),
                projections: 0,
                preparing: Vec::new(),
                pending: Vec::new(),
                closed: false,
                lost: false,
                stats: CacheStats::default(),
            }),
        }
    }

    pub fn transport(&self) -> &X {
        &self.transport
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn lock(&self) -> MutexGuard<'_, State<X::Texture>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Device loss: no new work, the cache is dropped, resources of pending jobs are returned.
    fn check_lost(&self, s: &mut State<X::Texture>, trash: &mut Trash<X::Texture>) {
        if !s.lost && self.transport.is_lost() {
            s.lost = true;
            trash.append(&mut s.entries);
            for p in s.pending.drain(..) {
                p.abandon();
            }
        }
    }

    fn collect(&self, s: &mut State<X::Texture>) {
        s.pending.retain(|p| !p.is_complete());
    }

    /// Advances the device without blocking and collects completed transfers.
    pub fn progress(&self) {
        self.transport.poll();
        let mut trash = Trash::new();
        let mut s = self.lock();
        self.check_lost(&mut s, &mut trash);
        self.collect(&mut s);
        drop(s);
    }

    pub fn stats(&self) -> CacheStats {
        let s = self.lock();
        CacheStats {
            entries: s.entries.len(),
            in_flight: s.preparing.len() + s.pending.len() + s.projections,
            gpu_reserved: self.budget.used.load(Ordering::Acquire),
            gpu_peak: self.budget.peak.load(Ordering::Acquire),
            model_reserved: self.model.used.load(Ordering::Acquire),
            model_peak: self.model.peak.load(Ordering::Acquire),
            ..s.stats
        }
    }

    /// Makes the raw frame ready on the GPU: on a hit, the existing handle; otherwise the upload is
    /// SUBMITTED (not awaited). If the same frame is being prepared in another call, `InProgress`.
    /// The returned `bool`: cache hit.
    pub fn acquire(
        &self,
        frame: &DecodedFrame,
        priority: ResourcePriority,
    ) -> Acquired<X::Texture> {
        let f = frame.format();
        let view = PixelView::try_from(frame.pixels())?;
        self.acquire_source(
            SourceKey::Decoded(frame.instance()),
            (f.columns(), f.rows()),
            view,
            priority,
        )
    }

    /// Test/benchmark input; it cannot collide with production identities.
    pub fn acquire_synthetic(
        &self,
        frame: &SyntheticFrame,
        priority: ResourcePriority,
    ) -> Acquired<X::Texture> {
        self.acquire_source(
            frame.key(),
            (frame.width, frame.height),
            frame.view(),
            priority,
        )
    }

    fn acquire_source(
        &self,
        key: SourceKey,
        (width, height): (u32, u32),
        pixels: PixelView<'_>,
        priority: ResourcePriority,
    ) -> Acquired<X::Texture> {
        // Geometry and length check BEFORE the hit and before every allocation.
        let layout = Layout::new(width, height, pixels.format())?;
        if !pixels.matches(&layout) {
            return Err(GpuError::Mismatch);
        }
        match self.reserve(&key, layout, true, priority)? {
            Admitted::Hit(f) => Ok((f, true)),
            Admitted::New(charge, Some(host)) => self
                .upload(key, layout, charge, host, pixels)
                .map(|f| (f, false)),
            _ => Err(GpuError::Internal("rezervasyon".into())),
        }
    }

    /// Hit only: if found, it is refreshed in the LRU.
    fn lookup(&self, key: &SourceKey) -> Result<Option<Arc<GpuFrame<X::Texture>>>, GpuError> {
        self.transport.poll();
        let mut trash = Trash::new();
        let mut s = self.lock();
        if s.closed {
            return Err(GpuError::ShuttingDown);
        }
        self.check_lost(&mut s, &mut trash);
        if s.lost {
            return Err(GpuError::DeviceLost);
        }
        let found = touch(&mut s, key);
        drop(s);
        Ok(found)
    }

    fn reserve(
        &self,
        key: &SourceKey,
        layout: Layout,
        staging: bool,
        priority: ResourcePriority,
    ) -> Result<Admitted<X::Texture>, GpuError> {
        self.transport.poll();
        let mut trash = Trash::new();
        let mut s = self.lock();
        let admitted = self.admit(&mut s, &mut trash, key, layout, staging, priority);
        if !matches!(admitted, Ok(_) | Err(GpuError::InProgress)) {
            s.stats.rejected += 1;
        }
        drop(s);
        // Evicted textures are dropped outside the lock.
        drop(trash);
        admitted
    }

    /// Under the lock: check, hit, eviction plan and space allocation. No driver call.
    fn admit(
        &self,
        s: &mut State<X::Texture>,
        trash: &mut Trash<X::Texture>,
        key: &SourceKey,
        layout: Layout,
        staging: bool,
        priority: ResourcePriority,
    ) -> Result<Admitted<X::Texture>, GpuError> {
        if s.closed {
            return Err(GpuError::ShuttingDown);
        }
        self.check_lost(s, trash);
        if s.lost {
            return Err(GpuError::DeviceLost);
        }
        self.collect(s);
        if let Some(e) = touch(s, key) {
            if e.layout != layout {
                return Err(GpuError::Mismatch);
            }
            return Ok(Admitted::Hit(e));
        }
        if s.preparing.contains(key) {
            return Err(GpuError::InProgress);
        }
        let limits = self.transport.limits();
        let too_large = |limit| GpuError::TooLarge {
            width: layout.width(),
            height: layout.height(),
            limit,
        };
        let max = limits.max_texture_dimension_2d;
        if layout.width() > max || layout.height() > max {
            return Err(too_large(u64::from(max)));
        }
        if layout.buffer_bytes() > limits.max_buffer_size {
            return Err(too_large(limits.max_buffer_size));
        }
        // The output also carries the parameter buffer of the draw that wrote it (reused in an
        // inherited texture).
        let params = match key.kind() {
            Kind::Output => DRAW_PARAMS_BYTES,
            _ => 0,
        };
        let texture = layout.texture_bytes() + params;
        let budget_error = GpuError::GpuBudget {
            requested: texture,
            limit: self.config.gpu_budget,
        };
        if texture > self.config.gpu_budget {
            return Err(budget_error);
        }
        if s.preparing.len() + s.pending.len() + s.projections >= self.config.max_in_flight {
            return Err(GpuError::QueueFull);
        }

        let kind = key.kind();
        let cap = match kind {
            Kind::Raw => usize::MAX,
            Kind::Lut => self.config.max_luts,
            Kind::Output => self.config.max_outputs,
        };
        let of_kind = s.entries.iter().filter(|e| e.key.kind() == kind).count()
            + s.preparing.iter().filter(|k| k.kind() == kind).count();
        let need_kind = (of_kind + 1).saturating_sub(cap);
        // If the count limit OR the byte budget is full, an unowned output texture with the same
        // layout is reused.
        let over_budget = self
            .budget
            .used
            .load(Ordering::Acquire)
            .saturating_add(texture)
            > self.config.gpu_budget;
        if kind == Kind::Output
            && (need_kind > 0 || over_budget)
            && let Some(i) = s
                .entries
                .iter()
                .position(|e| e.key.kind() == kind && e.layout == layout && is_free(e))
        {
            let e = s.entries.remove(i);
            if let Some(GpuFrame {
                texture,
                charge: Some(charge),
                ..
            }) = Arc::into_inner(e)
            {
                s.stats.recycled += 1;
                s.preparing.push(key.clone());
                return Ok(Admitted::Recycled(texture, charge));
            }
            return Err(GpuError::Internal("output handover".into()));
        }

        let request = |bytes| {
            ResourceRequest::new(ResourceClass::GpuTransfer, priority, ByteCount::new(bytes))
        };
        // In shared memory the texture also comes from RAM; it is requested atomically TOGETHER
        // with staging.
        let mut requests = Vec::with_capacity(2);
        if staging {
            requests.push(request(layout.buffer_bytes()));
        }
        if limits.shared_memory {
            requests.push(request(texture));
        }
        let host_error = |e| GpuError::HostBudget(format!("{e:?}"));
        let reserve = || match requests.is_empty() {
            true => Ok(Vec::new()),
            false => self.manager.try_reserve_many(&requests),
        };

        // First, a calculation without eviction: how much space must be freed?
        let need_gpu = self
            .budget
            .used
            .load(Ordering::Acquire)
            .checked_add(texture)
            .ok_or(GpuError::Overflow)?
            .saturating_sub(self.config.gpu_budget);
        let need_slots =
            (s.entries.len() + s.preparing.len() + 1).saturating_sub(self.config.max_entries);
        let mut hosts = reserve();
        let (need_ram, ram_error) = match &hosts {
            Ok(_) => (0, None),
            Err(e) => match self
                .manager
                .shortfall(&requests, ResourceClass::GpuTransfer)
            {
                Shortfall::Reclaim(n) => (n, Some(host_error(*e))),
                _ => return Err(host_error(*e)),
            },
        };

        // Only completed inputs with no external owner, oldest first.
        let free: Vec<usize> = (0..s.entries.len())
            .filter(|&i| is_free(&s.entries[i]))
            .collect();
        let sum = |f: fn(&Charge) -> u64| -> u64 {
            free.iter()
                .filter_map(|&i| s.entries[i].charge.as_deref())
                .map(f)
                .sum()
        };
        // If the plan does not work, NO input is dropped.
        if need_gpu > sum(Charge::gpu_bytes) {
            return Err(budget_error);
        }
        if need_slots > free.len() {
            return Err(GpuError::EntryLimit {
                limit: self.config.max_entries,
            });
        }
        if need_kind
            > free
                .iter()
                .filter(|&&i| s.entries[i].key.kind() == kind)
                .count()
        {
            return Err(GpuError::EntryLimit { limit: cap });
        }
        if let Some(e) = ram_error
            && need_ram > sum(Charge::shared_bytes)
        {
            return Err(e);
        }
        let (mut gpu, mut ram, mut slots, mut kinds) = (0u64, 0u64, 0usize, 0usize);
        let mut victims = Vec::new();
        for &i in &free {
            if gpu >= need_gpu && ram >= need_ram && slots >= need_slots && kinds >= need_kind {
                break;
            }
            let Some(c) = s.entries[i].charge.as_deref() else {
                continue;
            };
            let same_kind = s.entries[i].key.kind() == kind;
            // Dropping an input that does not close any shortfall is pointless.
            if gpu < need_gpu
                || slots < need_slots
                || (kinds < need_kind && same_kind)
                || (ram < need_ram && c.shared_bytes() > 0)
            {
                gpu += c.gpu_bytes();
                ram += c.shared_bytes();
                slots += 1;
                kinds += usize::from(same_kind);
                victims.push(i);
            }
        }
        for &i in victims.iter().rev() {
            let e = s.entries.remove(i);
            s.stats.evictions += 1;
            // Reservation returns now (we are the last owner); the texture object is dropped
            // outside the lock.
            if let Some(mut f) = Arc::into_inner(e) {
                drop(f.charge.take());
                trash.push(Arc::new(f));
            }
        }
        if hosts.is_err() {
            hosts = reserve();
        }
        let mut hosts = hosts.map_err(host_error)?.into_iter();
        let host = match staging {
            true => Some(
                hosts
                    .next()
                    .ok_or_else(|| GpuError::Internal("rezervasyon".into()))?,
            ),
            false => None,
        };
        let shared = hosts.next();
        let now = self.budget.used.fetch_add(texture, Ordering::AcqRel) + texture;
        self.budget.peak.fetch_max(now, Ordering::AcqRel);
        let charge = Charge {
            budget: self.budget.clone(),
            bytes: texture,
            shared,
        };
        s.preparing.push(key.clone());
        Ok(Admitted::New(charge, host))
    }

    /// Load outside the lock.
    fn upload(
        &self,
        key: SourceKey,
        layout: Layout,
        charge: Charge,
        host: Reservation,
        pixels: PixelView<'_>,
    ) -> Result<Arc<GpuFrame<X::Texture>>, GpuError> {
        let preparing = Preparing {
            cache: self,
            key: key.clone(),
        };
        // On error, `charge` and `host` are returned through RAII.
        let up = match self.transport.upload(&layout, pixels) {
            Ok(up) => up,
            Err(e) => {
                self.lock().stats.rejected += 1;
                return Err(e);
            }
        };
        let charge = Arc::new(charge);
        up.done.keep((up.staging, host, charge.clone()));
        let frame = GpuFrame {
            texture: up.texture,
            charge: Some(charge),
            key,
            generation: self.generation,
            layout,
            done: up.done,
            timing: up.timing,
        };
        self.register(preparing, frame)
    }

    /// Record under the lock; in a shutdown or loss race, a late result is not cached.
    fn register(
        &self,
        preparing: Preparing<'_, X>,
        frame: GpuFrame<X::Texture>,
    ) -> Result<Arc<GpuFrame<X::Texture>>, GpuError> {
        let frame = Arc::new(frame);
        let key = frame.key.clone();
        let mut trash = Trash::new();
        let mut s = self.lock();
        self.check_lost(&mut s, &mut trash);
        let result = if s.lost {
            frame.done.abandon();
            trash.push(frame);
            Err(GpuError::DeviceLost)
        } else {
            match key.kind() {
                Kind::Raw => {
                    s.stats.uploads += 1;
                    s.stats.uploaded_bytes += frame.layout.texture_bytes();
                }
                Kind::Lut => {
                    s.stats.lut_uploads += 1;
                    s.stats.uploaded_bytes += frame.layout.texture_bytes();
                }
                Kind::Output => s.stats.draws += 1,
            }
            s.pending.push(frame.done.clone());
            if s.closed {
                // Resources stay in `Completion` until they complete.
                trash.push(frame);
                Err(GpuError::ShuttingDown)
            } else {
                s.entries.push(frame.clone());
                Ok(frame)
            }
        };
        // Removal of the record and of the preparation record happens in the same critical section.
        s.preparing.retain(|k| *k != key);
        std::mem::forget(preparing);
        drop(s);
        result
    }

    /// Window table for the plan: on a hit, there is NO CPU generation and NO transfer.
    fn lut(
        &self,
        plan: &RenderPlan,
        cpu: &CpuRenderer,
        priority: ResourcePriority,
        cancel: &RenderCancellation,
        timing: &mut RenderTiming,
    ) -> Result<Arc<GpuFrame<X::Texture>>, RenderFailure> {
        let key = SourceKey::Lut(Arc::new(plan.lut_key()));
        if let Some(hit) = self.lookup(&key)? {
            self.lock().stats.lut_hits += 1;
            timing.lut_hit = true;
            return Ok(hit);
        }
        // If the same table is being prepared in another call, do not generate it a second time on
        // the CPU.
        if self.lock().preparing.contains(&key) {
            return Err(GpuError::InProgress.into());
        }
        let start = Instant::now();
        let lut = cpu.build_lut(plan, priority, cancel).map_err(|e| match e {
            RenderError::Cancelled => RenderFailure::Gpu(GpuError::Cancelled),
            // No RAM for the table: this is a resource error, not an image error.
            e => RenderFailure::Gpu(GpuError::HostBudget(e.to_string())),
        })?;
        timing.lut_build = start.elapsed();
        self.lock().stats.lut_builds += 1;
        // 256-column texture; it is not assumed that 65536 entries fit in one row.
        let rows = lut.len().div_ceil(256);
        let height = u32::try_from(rows).map_err(|_| GpuError::Overflow)?;
        // If BitsStored >= 8, the table is a multiple of 256 and the CPU table is uploaded WITHOUT
        // A COPY; a shorter table (< 256 entries) is padded into the single row on the stack.
        let size = (256, height);
        let (frame, _) = if let Some(t) = lut.gray8() {
            let mut row = [0u8; 256];
            let t = padded(t, &mut row)?;
            self.acquire_source(key, size, PixelView::U8(t), priority)?
        } else {
            let mut row = [0u16; 256];
            let t = padded(lut.gray16().ok_or(GpuError::Mismatch)?, &mut row)?;
            self.acquire_source(key, size, PixelView::U16(t), priority)?
        };
        let t = frame.timing();
        timing.lut_upload = t.prepare + t.submit;
        Ok(frame)
    }

    /// Produces the windowed output for the ticket on the GPU (does not wait, does not read back).
    /// `InProgress`/`QueueFull`: retried after `progress`.
    pub fn render(
        &self,
        ticket: &Ticket,
        frame: &DecodedFrame,
        plan: &RenderPlan,
        cpu: &CpuRenderer,
        priority: ResourcePriority,
        cancel: &RenderCancellation,
    ) -> Result<Rendered<X::Texture>, RenderFailure> {
        // A cancelled request neither starts new work nor takes the ready output.
        if cancel.is_cancelled() {
            return Err(GpuError::Cancelled.into());
        }
        plan.check_frame(frame)?;
        let key = output_key(frame, plan);
        if ticket.key != key || ticket.generation != self.generation {
            return Err(GpuError::Mismatch.into());
        }
        let rendered = |output, timing| Rendered {
            ticket: ticket.clone(),
            output,
            timing,
        };
        let mut timing = RenderTiming::default();
        if let Some(hit) = self.lookup(&key)? {
            self.lock().stats.output_hits += 1;
            timing.output_hit = true;
            return Ok(rendered(hit, timing));
        }
        let (raw, _) = self.acquire(frame, priority)?;
        let lut = self.lut(plan, cpu, priority, cancel, &mut timing)?;
        if cancel.is_cancelled() {
            return Err(GpuError::Cancelled.into());
        }
        let format = match plan.output() {
            lean_render::OutputFormat::Gray8 => TransferFormat::R8Uint,
            lean_render::OutputFormat::Gray16 => TransferFormat::R16Uint,
        };
        let layout = Layout::new(plan.columns(), plan.rows(), format)?;
        let (target, charge) = match self.reserve(&key, layout, false, priority)? {
            Admitted::Hit(hit) => {
                timing.output_hit = true;
                return Ok(rendered(hit, timing));
            }
            Admitted::Recycled(texture, charge) => (Some(texture), charge),
            Admitted::New(charge, _) => (None, Arc::new(charge)),
        };
        let preparing = Preparing {
            cache: self,
            key: key.clone(),
        };
        let target = match target {
            Some(t) => t,
            None => self.transport.target(&layout)?,
        };
        let draw = self.transport.draw(&DrawJob {
            raw: raw.texture(),
            raw_layout: raw.layout,
            lut: lut.texture(),
            stored_lo: plan.stored_lo(),
            target: &target,
            target_layout: layout,
        })?;
        timing.submit = draw.submit;
        // The raw frame, table, and output reservations used by the command live until the work
        // finishes.
        draw.done.keep((charge.clone(), raw, lut));
        let output = self.register(
            preparing,
            GpuFrame {
                texture: target,
                charge: Some(charge),
                key,
                generation: self.generation,
                layout,
                done: draw.done,
                timing: UploadTiming::default(),
            },
        )?;
        Ok(rendered(output, timing))
    }

    fn check_handle(&self, f: &GpuFrame<X::Texture>) -> Result<(), GpuError> {
        if f.generation != self.generation {
            return Err(GpuError::WrongDevice);
        }
        let mut trash = Trash::new();
        let mut s = self.lock();
        self.check_lost(&mut s, &mut trash);
        let out = match (s.closed, s.lost) {
            (true, _) => Err(GpuError::ShuttingDown),
            (_, true) => Err(GpuError::DeviceLost),
            _ => Ok(()),
        };
        drop(s);
        out
    }

    /// Error if device loss or shutdown invalidated the expected work.
    pub(crate) fn check_alive(&self, f: &GpuFrame<X::Texture>) -> Result<(), GpuError> {
        self.check_handle(f)
    }

    /// Completed, belongs to this device generation, and the device is healthy.
    pub fn is_publishable(&self, f: &GpuFrame<X::Texture>) -> bool {
        f.is_complete() && self.check_handle(f).is_ok()
    }

    /// Waits for completion (DO NOT CALL on the UI thread). Cancellation or timeout does not stop
    /// the GPU work.
    pub fn wait(
        &self,
        f: &GpuFrame<X::Texture>,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), GpuError> {
        let start = Instant::now();
        loop {
            self.progress();
            if cancelled() {
                return Err(GpuError::Cancelled);
            }
            self.check_handle(f)?;
            if f.is_complete() {
                return Ok(());
            }
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(GpuError::Timeout);
            }
            self.transport.wait(left.min(Duration::from_millis(2)));
        }
    }

    /// Verification/benchmark only: the texture's unpadded bytes. The transfer buffer lives until
    /// the work finishes (even on timeout), and it counts for as long as the `Readback` copy lives.
    pub fn readback(
        &self,
        f: &GpuFrame<X::Texture>,
        timeout: Duration,
    ) -> Result<Readback, GpuError> {
        self.check_handle(f)?;
        if !f.is_complete() {
            return Err(GpuError::NotReady);
        }
        f.layout
            .buffer_bytes()
            .checked_add(f.layout.texture_bytes())
            .ok_or(GpuError::Overflow)?;
        let request = |bytes| {
            ResourceRequest::new(
                ResourceClass::GpuTransfer,
                ResourcePriority::Interactive,
                ByteCount::new(bytes),
            )
        };
        let mut hosts = self
            .manager
            .try_reserve_many(&[
                request(f.layout.buffer_bytes()),
                request(f.layout.texture_bytes()),
            ])
            .map_err(|e| GpuError::HostBudget(format!("{e:?}")))?
            .into_iter();
        let (Some(transfer), Some(output)) = (hosts.next(), hosts.next()) else {
            return Err(GpuError::Internal("rezervasyon".into()));
        };
        let done = Completion::default();
        done.keep(transfer);
        match self
            .transport
            .readback(&f.texture, &f.layout, timeout, &done)
        {
            Ok(data) => {
                done.complete();
                Ok(Readback {
                    data,
                    _host: output,
                })
            }
            Err(e) => {
                // A submitted copy may still be running: buffer reservation waits for completion.
                if e == GpuError::Timeout {
                    self.lock().pending.push(done);
                }
                Err(e)
            }
        }
    }

    /// Drops entries that are completed and have no external owner.
    pub fn trim(&self) {
        self.progress();
        let mut s = self.lock();
        let (keep, trash): (Trash<X::Texture>, Trash<X::Texture>) = std::mem::take(&mut s.entries)
            .into_iter()
            .partition(|e| Arc::strong_count(e) > 1 || !e.done.is_complete());
        s.entries = keep;
        s.stats.evictions += trash.len() as u64;
        drop(s);
        drop(trash);
    }

    /// Stops accepting new work, waits at most `timeout` for prepared and pending work, and drops
    /// the cache. On timeout, the reservation of the pending work is KEPT; it can be called again.
    pub fn shutdown(&self, timeout: Duration) -> Result<(), GpuError> {
        self.lock().closed = true;
        let start = Instant::now();
        loop {
            self.progress();
            let mut s = self.lock();
            if s.preparing.is_empty() && s.pending.is_empty() && s.projections == 0 {
                let trash = std::mem::take(&mut s.entries);
                drop(s);
                drop(trash);
                return Ok(());
            }
            let submitted = !s.pending.is_empty();
            drop(s);
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(GpuError::Timeout);
            }
            let step = left.min(Duration::from_millis(1));
            if submitted {
                self.transport.wait(step);
            } else {
                std::thread::sleep(step);
            }
        }
    }
}

/// A single request of a single view. Fields are private: view, sequence, expected source, and
/// device generation. (Different window requests on the same frame also each get a separate ticket
/// from a separate `begin` call.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    view: u64,
    sequence: u64,
    key: SourceKey,
    generation: u64,
}

fn padded<'a, T: Copy>(table: &'a [T], row: &'a mut [T; 256]) -> Result<&'a [T], GpuError> {
    if !table.is_empty() && table.len().is_multiple_of(256) {
        return Ok(table);
    }
    row.get_mut(..table.len())
        .ok_or(GpuError::Mismatch)?
        .copy_from_slice(table);
    Ok(row)
}

fn output_key(frame: &DecodedFrame, plan: &RenderPlan) -> SourceKey {
    SourceKey::Output(Arc::new((frame.instance(), plan.lut_key())))
}

fn is_free<T>(e: &Arc<GpuFrame<T>>) -> bool {
    Arc::strong_count(e) == 1 && e.done.is_complete()
}

/// Makes the found entry the newest; counts a raw frame hit.
fn touch<T>(s: &mut State<T>, key: &SourceKey) -> Option<Arc<GpuFrame<T>>> {
    let i = s.entries.iter().position(|e| e.key == *key)?;
    let e = s.entries.remove(i);
    s.entries.push(e.clone());
    if key.kind() == Kind::Raw {
        s.stats.hits += 1;
    }
    Some(e)
}

/// Request order for a view: only the latest request that is not cancelled may be published, once.
pub struct View<T> {
    id: u64,
    sequence: u64,
    expected: Option<Ticket>,
    front: Option<Arc<GpuFrame<T>>>,
}

impl<T> Default for View<T> {
    fn default() -> Self {
        Self {
            id: next_id(),
            sequence: 0,
            expected: None,
            front: None,
        }
    }
}

impl<T> View<T> {
    fn request(&mut self, key: SourceKey, generation: u64) -> Ticket {
        self.sequence += 1;
        let ticket = Ticket {
            view: self.id,
            sequence: self.sequence,
            key,
            generation,
        };
        self.expected = Some(ticket.clone());
        ticket
    }

    /// New request; earlier ones become stale.
    pub fn begin<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        frame: &DecodedFrame,
    ) -> Ticket {
        self.request(SourceKey::Decoded(frame.instance()), cache.generation)
    }

    pub fn begin_synthetic<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        frame: &SyntheticFrame,
    ) -> Ticket {
        self.request(frame.key(), cache.generation)
    }

    /// Windowed request: for the same frame, each different window is a SEPARATE ticket.
    pub fn begin_render<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        frame: &DecodedFrame,
        plan: &RenderPlan,
    ) -> Ticket {
        self.request(output_key(frame, plan), cache.generation)
    }

    /// A newer decision exists for this view (CPU result, plan error): the pending GPU ticket
    /// becomes invalid. The front frame is NOT DELETED (`clear` is separate).
    pub fn supersede(&mut self) {
        self.sequence += 1;
        self.expected = None;
    }

    /// Drops only this view's pending request; the previous successful frame stays, and the shared
    /// load continues.
    pub fn cancel(&mut self, ticket: &Ticket) {
        if self.expected.as_ref() == Some(ticket) {
            self.expected = None;
        }
    }

    /// Validates the ticket and brings the frame to the front. A rejected attempt does not consume
    /// the ticket.
    pub fn present<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        ticket: &Ticket,
        frame: &Arc<GpuFrame<T>>,
    ) -> bool {
        // Windowed output is published with `Rendered` tied only to its own ticket.
        ticket.key.kind() == Kind::Raw && self.accept(cache, ticket, frame)
    }

    /// If the ticket that produced it is still the latest request, brings the result to the front.
    pub fn present_rendered<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        rendered: &Rendered<T>,
    ) -> bool {
        self.accept(cache, &rendered.ticket, &rendered.output)
    }

    fn accept<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        ticket: &Ticket,
        frame: &Arc<GpuFrame<T>>,
    ) -> bool {
        let ok = self.expected.as_ref() == Some(ticket)
            && frame.key == ticket.key
            && frame.generation == ticket.generation
            && cache.generation == ticket.generation
            && cache.is_publishable(frame);
        if ok {
            self.expected = None;
            self.front = Some(frame.clone());
        }
        ok
    }

    /// The front frame, only if it is still valid on this device (after loss, shutdown, or a
    /// foreign generation: `None`).
    pub fn front<X: Transport<Texture = T>>(
        &self,
        cache: &GpuCache<X>,
    ) -> Option<&Arc<GpuFrame<T>>> {
        self.front.as_ref().filter(|f| cache.is_publishable(f))
    }

    /// Empties the screen AND invalidates the pending request.
    pub fn clear(&mut self) {
        self.expected = None;
        self.front = None;
    }
}

#[cfg(feature = "projection")]
pub(crate) struct Slot<'a>(&'a GpuCache<crate::WgpuTransport>);
#[cfg(feature = "projection")]
impl Slot<'_> {
    /// Timeout/cancellation: the work may keep running on the GPU. Resources are in `done`
    /// (`Completion::keep`); the signal is handed over to the existing `pending` list (progress,
    /// shutdown, and device-loss cleanup already wait for it), and when the slot is freed the
    /// counter moves to `pending`: the total number of in-flight jobs does not change, and it stays
    /// bounded by `max_in_flight`.
    pub(crate) fn retire(self, done: Completion) {
        let cache = self.0;
        let mut s = cache.lock();
        s.pending.push(done);
        drop(s);
        drop(self);
    }
}
#[cfg(feature = "projection")]
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.lock().projections -= 1;
    }
}
#[cfg(feature = "projection")]
impl GpuCache<crate::WgpuTransport> {
    pub(crate) fn slot(&self) -> Result<Slot<'_>, GpuError> {
        self.progress();
        let mut s = self.lock();
        if s.closed {
            return Err(GpuError::ShuttingDown);
        }
        if s.preparing.len() + s.pending.len() + s.projections >= self.config.max_in_flight {
            return Err(GpuError::QueueFull);
        }
        s.projections += 1;
        Ok(Slot(self))
    }
    pub(crate) fn projection_timeout(&self) -> Duration {
        self.config.projection_timeout
    }
    pub(crate) fn open_projection(&self) -> Result<(), GpuError> {
        if self.lock().closed {
            Err(GpuError::ShuttingDown)
        } else {
            Ok(())
        }
    }
    /// Host RAM for upload staging: reserved with the resource manager, not against the logical GPU budget
    /// (the data lives in host memory until the next submission finishes).
    pub(crate) fn charge_staging(&self, host: u64) -> Result<Charge, GpuError> {
        if self.lock().closed {
            return Err(GpuError::ShuttingDown);
        }
        let shared = self
            .manager
            .try_reserve(ResourceRequest::new(
                ResourceClass::GpuTransfer,
                ResourcePriority::Interactive,
                ByteCount::new(host),
            ))
            .map_err(|e| GpuError::HostBudget(format!("{e:?}")))?;
        Ok(Charge {
            budget: self.budget.clone(),
            bytes: 0,
            shared: Some(shared),
        })
    }
    /// Logical GPU budget not yet charged.
    pub(crate) fn gpu_headroom(&self) -> u64 {
        self.config
            .gpu_budget
            .saturating_sub(self.budget.used.load(Ordering::Acquire))
    }
    pub(crate) fn resources(&self) -> &Arc<ResourceManager> {
        &self.manager
    }
    pub(crate) fn charge_slab(&self, bytes: u64, host: u64) -> Result<Charge, GpuError> {
        self.charge_to(&self.budget, self.config.gpu_budget, bytes, host)
    }
    /// 12A: a persistent surface model, to [`MODEL_BUDGET`].
    pub(crate) fn charge_model(&self, bytes: u64) -> Result<Charge, GpuError> {
        self.charge_to(&self.model, self.config.model_budget, bytes, 0)
    }
    /// 12A.8: the pool of persistent surface models.
    pub fn model_budget(&self) -> u64 {
        self.config.model_budget
    }
    /// 12A.8: the logical GPU budget of textures (the 3D volume plan fills it).
    pub fn gpu_budget(&self) -> u64 {
        self.config.gpu_budget
    }
    fn charge_to(
        &self,
        budget: &Arc<Budget>,
        limit: u64,
        bytes: u64,
        host: u64,
    ) -> Result<Charge, GpuError> {
        let shared = self.transport.limits().shared_memory;
        // 12D: textures nobody shows are a cache, not a use: they give way to a real request.
        if bytes > limit.saturating_sub(budget.used.load(Ordering::Acquire)) {
            self.trim();
        }
        let _s = self.lock();
        if _s.closed {
            return Err(GpuError::ShuttingDown);
        }
        if bytes > limit.saturating_sub(budget.used.load(Ordering::Acquire)) {
            return Err(GpuError::GpuBudget {
                requested: bytes,
                limit,
            });
        }
        let ram = if shared { bytes } else { host };
        let shared = if ram == 0 {
            None
        } else {
            Some(
                self.manager
                    .try_reserve(ResourceRequest::new(
                        ResourceClass::GpuTransfer,
                        ResourcePriority::Interactive,
                        ByteCount::new(ram),
                    ))
                    .map_err(|e| GpuError::HostBudget(format!("{e:?}")))?,
            )
        };
        let n = budget.used.fetch_add(bytes, Ordering::AcqRel) + bytes;
        budget.peak.fetch_max(n, Ordering::AcqRel);
        Ok(Charge {
            budget: budget.clone(),
            bytes,
            shared,
        })
    }
}
