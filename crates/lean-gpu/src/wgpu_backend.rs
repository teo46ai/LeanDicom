//! The real `wgpu` backend. No `wgpu` type here leaves the crate.
//!
//! Measurement scope: budgets count the texture/buffer bytes we want. Driver alignment, `wgpu`'s
//! internal allocator blocks, command buffers, and the temporary `Vec` per row (at most one row)
//! are NOT counted.
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use lean_resources::ResourceManager;

use crate::{
    AdapterId, AdapterReport, AdapterSource, Backend, BackendChoice, Candidate, Completion,
    DeviceKind, DeviceLimits, Draw, DrawJob, GpuError, Layout, PixelView, Policy, Quarantine,
    Selection, TransferFormat, Transport, Upload, UploadTiming, select_adapters, self_test,
};

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Instead of an extra executor dependency: a small `block_on` that parks, for native `wgpu`
/// futures.
fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(v) => return v,
            Poll::Pending => std::thread::park(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ConnectOptions {
    /// Prefer the integrated GPU (battery/heat). Default: high performance.
    pub low_power: bool,
    /// Accept the software adapter (WARP etc.); the report says `software = true`; not counted as
    /// hardware.
    pub allow_software: bool,
}

/// Opt-in request for a larger single storage binding and buffer (bytes; 0 = keep the 128 MiB downlevel
/// default). The device is opened with `min(adapter limit, request)`, so a smaller adapter is never refused.
/// Applies to devices opened AFTER the call. Not required by any product path (09E.2).
static STORAGE_REQUEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn request_storage_limit(bytes: u64) {
    STORAGE_REQUEST.store(bytes, std::sync::atomic::Ordering::Relaxed);
}
/// What the adapter reports and what was requested for the largest storage binding / buffer (bytes).
#[derive(Debug, Clone, Copy)]
pub struct LimitReport {
    pub adapter_binding: u64,
    pub adapter_buffer: u64,
    pub requested_binding: u64,
    pub requested_buffer: u64,
}
fn required_limits(adapter: &wgpu::Adapter) -> (wgpu::Limits, LimitReport) {
    let mut required = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
    let have = adapter.limits();
    let ask = STORAGE_REQUEST.load(std::sync::atomic::Ordering::Relaxed);
    if ask > 0 {
        required.max_storage_buffer_binding_size = have.max_storage_buffer_binding_size.min(ask);
        required.max_buffer_size = have.max_buffer_size.min(ask);
    }
    let report = LimitReport {
        adapter_binding: have.max_storage_buffer_binding_size,
        adapter_buffer: have.max_buffer_size,
        requested_binding: required.max_storage_buffer_binding_size,
        requested_buffer: required.max_buffer_size,
    };
    (required, report)
}
/// Limit report for an adapter without opening a device (probe tools).
pub fn limit_report(adapter: &wgpu::Adapter) -> LimitReport {
    required_limits(adapter).1
}

const TARGET_USAGE: wgpu::TextureUsages = wgpu::TextureUsages::RENDER_ATTACHMENT
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::TEXTURE_BINDING);

use crate::transport::DRAW_PARAMS_BYTES;

const SHADER: &str = include_str!("window.wgsl");

/// Variants compiled once per device: [signed input][16-bit output].
type Pipelines = [[wgpu::RenderPipeline; 2]; 2];

fn pipelines(device: &wgpu::Device) -> Pipelines {
    ["u32", "i32"].map(|sample| {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lean-window"),
            source: wgpu::ShaderSource::Wgsl(SHADER.replace("RAW_SAMPLE", sample).into()),
        });
        [wgpu::TextureFormat::R8Uint, wgpu::TextureFormat::R16Uint].map(|format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("lean-window"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    })
}

pub struct WgpuTransport {
    pipelines: Pipelines,
    pipeline_time: Duration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    limits: DeviceLimits,
    report: AdapterReport,
    lost: Arc<AtomicBool>,
    /// The first error outside the error scopes (recorded instead of panicking).
    stray: Arc<Mutex<Option<GpuError>>>,
    #[cfg(test)]
    fail_params: AtomicBool,
}

fn map_error(e: wgpu::Error) -> GpuError {
    match e {
        wgpu::Error::OutOfMemory { .. } => GpuError::OutOfMemory,
        wgpu::Error::Validation { description, .. } => GpuError::Validation(description),
        wgpu::Error::Internal { description, .. } => GpuError::Internal(description),
    }
}

fn texture_format(f: TransferFormat) -> wgpu::TextureFormat {
    match f {
        TransferFormat::R8Uint => wgpu::TextureFormat::R8Uint,
        TransferFormat::R8Sint => wgpu::TextureFormat::R8Sint,
        TransferFormat::R16Uint => wgpu::TextureFormat::R16Uint,
        TransferFormat::R16Sint => wgpu::TextureFormat::R16Sint,
    }
}

const USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::COPY_DST)
    .union(wgpu::TextureUsages::COPY_SRC);

struct WgpuSource {
    /// Listed candidates (the sample outlives the adapter); each is opened at most once.
    listed: Vec<(AdapterId, wgpu::Instance, wgpu::Adapter)>,
    /// If full, a candidate must pass the opening draw check.
    verify: Option<Arc<ResourceManager>>,
}

impl AdapterSource for WgpuSource {
    type Device = WgpuTransport;

    fn list(&mut self, backend: Backend) -> Result<Vec<Candidate>, GpuError> {
        let backends = match backend {
            Backend::Dx12 => wgpu::Backends::DX12,
            Backend::Vulkan => wgpu::Backends::VULKAN,
        };
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = backends;
        let instance = wgpu::Instance::new(desc);
        let mut found: Vec<Candidate> = Vec::new();
        for adapter in block_on(instance.enumerate_adapters(backends)) {
            let info = adapter.get_info();
            let base = format!(
                "{}|{:04x}:{:04x}|{}",
                info.name, info.vendor, info.device, info.device_pci_bus_id
            );
            // Two identical cards: the system order distinguishes them by number.
            let same = found.iter().filter(|c| c.id.key.starts_with(&base)).count();
            let id = AdapterId {
                backend,
                key: format!("{base}#{same}"),
            };
            let kind = match info.device_type {
                wgpu::DeviceType::DiscreteGpu => DeviceKind::Discrete,
                wgpu::DeviceType::IntegratedGpu => DeviceKind::Integrated,
                wgpu::DeviceType::VirtualGpu => DeviceKind::Virtual,
                wgpu::DeviceType::Cpu => DeviceKind::Software,
                wgpu::DeviceType::Other => DeviceKind::Other,
            };
            found.push(Candidate {
                id: id.clone(),
                kind,
            });
            self.listed.push((id, instance.clone(), adapter));
        }
        Ok(found)
    }

    fn open(&mut self, candidate: &Candidate) -> Result<WgpuTransport, GpuError> {
        let (_, _, adapter) = self
            .listed
            .iter()
            .find(|(id, ..)| *id == candidate.id)
            .ok_or_else(|| GpuError::NoAdapter("candidate not in list".into()))?;
        let transport = open_adapter(adapter)?;
        if let Some(manager) = &self.verify {
            self_test(&transport, manager, SELF_TEST_TIMEOUT)?;
            transport.healthy()?;
        }
        Ok(transport)
    }
}

const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(5);

fn policy(options: &ConnectOptions) -> Policy {
    Policy {
        low_power: options.low_power,
        allow_software: options.allow_software,
        ..Policy::default()
    }
}

/// The first openable adapter of the backend; does NOT perform the opening draw check (`self_test`
/// is separate). Blocking call: do not use on the UI thread (`connect_in_background`).
pub fn connect(backend: Backend, options: &ConnectOptions) -> Result<WgpuTransport, GpuError> {
    let mut source = WgpuSource {
        listed: Vec::new(),
        verify: None,
    };
    let selection = select_adapters(
        BackendChoice::Only(backend),
        &policy(options),
        &Quarantine::default(),
        &mut source,
    );
    match selection.device {
        Some((_, transport)) => Ok(transport),
        None => Err(selection
            .attempts
            .into_iter()
            .rev()
            .find_map(|a| a.error)
            .unwrap_or_else(|| GpuError::NoAdapter("no candidate".into()))),
    }
}

/// The COMMON device from the adapter chosen by the presentation layer (compatible with the
/// surface): the carrier and the interface use the same `Device` and `Queue`. The opening draw
/// check is NOT performed (`self_test` is separate). Device-loss and uncaptured-error handlers
/// belong to the carrier; the caller does NOT install a new one, it asks with `Transport::healthy`.
/// Blocking call: do not use on the UI thread.
pub fn open_shared(
    adapter: &wgpu::Adapter,
) -> Result<(WgpuTransport, wgpu::Device, wgpu::Queue), GpuError> {
    let transport = open_adapter(adapter)?;
    let (device, queue) = (transport.device.clone(), transport.queue.clone());
    Ok((transport, device, queue))
}

fn open_adapter(adapter: &wgpu::Adapter) -> Result<WgpuTransport, GpuError> {
    let info = adapter.get_info();
    let software = info.device_type == wgpu::DeviceType::Cpu;
    for f in TransferFormat::ALL {
        let ok = adapter
            .get_texture_format_features(texture_format(f))
            .allowed_usages
            .contains(USAGE);
        if !ok {
            return Err(GpuError::UnsupportedFormat(format!("{f:?}")));
        }
    }
    for f in [TransferFormat::R8Uint, TransferFormat::R16Uint] {
        let ok = adapter
            .get_texture_format_features(texture_format(f))
            .allowed_usages
            .contains(TARGET_USAGE);
        if !ok {
            return Err(GpuError::UnsupportedFormat(format!("{f:?} draw target")));
        }
    }
    // No extra feature is requested; limits are a cautious baseline plus the adapter's texture
    // size.
    let (required, _) = required_limits(adapter);
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("lean-gpu"),
        required_limits: required,
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .map_err(|e| GpuError::DeviceRequest(e.to_string()))?;

    let lost = Arc::new(AtomicBool::new(false));
    let flag = lost.clone();
    device.set_device_lost_callback(move |_, _| flag.store(true, Ordering::Release));
    let stray: Arc<Mutex<Option<GpuError>>> = Arc::default();
    let slot = stray.clone();
    device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
        slot.lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert(map_error(e));
    }));

    let got = device.limits();
    let limits = DeviceLimits {
        max_texture_dimension_2d: got.max_texture_dimension_2d,
        max_buffer_size: got.max_buffer_size,
        shared_memory: info.device_type != wgpu::DeviceType::DiscreteGpu,
    };
    let report = AdapterReport {
        name: info.name.clone(),
        backend: format!("{:?}", info.backend),
        device_type: format!("{:?}", info.device_type),
        driver: format!("{} {}", info.driver, info.driver_info),
        software,
        limits,
        copy_row_alignment: wgpu::COPY_BYTES_PER_ROW_ALIGNMENT,
        formats: TransferFormat::ALL
            .iter()
            .map(|f| format!("{f:?}"))
            .collect(),
    };
    let start = Instant::now();
    // OOM, validation, and internal errors during pipeline setup are caught separately.
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let built = pipelines(&device);
    let errors = [
        block_on(internal.pop()),
        block_on(validation.pop()),
        block_on(oom.pop()),
    ];
    if let Some(e) = errors.into_iter().flatten().next() {
        return Err(match map_error(e) {
            GpuError::OutOfMemory => GpuError::OutOfMemory,
            e => GpuError::PipelineFailed(e.to_string()),
        });
    }
    let transport = WgpuTransport {
        pipelines: built,
        pipeline_time: start.elapsed(),
        device,
        queue,
        limits,
        report,
        lost,
        stray,
        #[cfg(test)]
        fail_params: AtomicBool::new(false),
    };
    transport.healthy()?;
    Ok(transport)
}

/// Result of the background startup. A call stuck in the driver cannot be FORCIBLY cut; on timeout
/// the thread is abandoned.
pub struct Connecting(mpsc::Receiver<Selection<WgpuTransport>>);

impl Connecting {
    /// Waits for at most `timeout`; after `Timeout` it can be asked again, or `Connecting` is left
    /// (cancel).
    pub fn wait(&self, timeout: Duration) -> Result<Selection<WgpuTransport>, GpuError> {
        self.0.recv_timeout(timeout).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => GpuError::Timeout,
            mpsc::RecvTimeoutError::Disconnected => GpuError::Internal("startup thread".into()),
        })
    }
}

/// Background selection: each candidate is opened and checked with the real shader; if it fails,
/// the next one is tried. `quarantine` excludes the pairs that faulted in this session.
pub fn connect_in_background(
    choice: BackendChoice,
    options: ConnectOptions,
    manager: Arc<ResourceManager>,
    quarantine: Quarantine,
) -> Connecting {
    let (tx, rx) = mpsc::channel();
    // If the thread cannot be opened, `tx` is dropped and `wait` returns Internal.
    let _ = std::thread::Builder::new()
        .name("lean-gpu-init".into())
        .spawn(move || {
            let mut source = WgpuSource {
                listed: Vec::new(),
                verify: Some(manager),
            };
            let _ = tx.send(select_adapters(
                choice,
                &policy(&options),
                &quarantine,
                &mut source,
            ));
        });
    Connecting(rx)
}

impl WgpuTransport {
    /// Limits the opened device really enforces: (max storage binding, max buffer) in bytes.
    pub fn effective_storage_limits(&self) -> (u64, u64) {
        let l = self.device.limits();
        (l.max_storage_buffer_binding_size, l.max_buffer_size)
    }
    pub fn report(&self) -> &AdapterReport {
        &self.report
    }

    /// Preparation time of the four shader/pipeline variants (once, while connecting).
    pub fn pipeline_time(&self) -> Duration {
        self.pipeline_time
    }

    /// Device loss flag; for the side that presents with the same device (even if it owns the cache
    /// transfer).
    pub fn lost_flag(&self) -> Arc<AtomicBool> {
        self.lost.clone()
    }

    /// The first error caught outside the scope.
    pub fn take_stray_error(&self) -> Option<GpuError> {
        self.stray.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    /// Whether a loss or out-of-scope error occurred during setup/checking.
    fn healthy(&self) -> Result<(), GpuError> {
        let _ = self.device.poll(wgpu::PollType::Poll);
        if self.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        self.take_stray_error().map_or(Ok(()), Err)
    }

    /// Draw parameter. If it cannot be written, an error is returned: no draw is made with
    /// `stored_lo` = 0.
    fn params(&self, stored_lo: i32) -> Result<wgpu::Buffer, GpuError> {
        let params = self.buffer(DRAW_PARAMS_BYTES, wgpu::BufferUsages::UNIFORM, true);
        let mapped = params.get_mapped_range_mut(..);
        #[cfg(test)]
        let mapped = mapped.map_err(|e| e.to_string()).and_then(|v| {
            match self.fail_params.load(Ordering::Relaxed) {
                true => Err("injected mapping error".to_string()),
                false => Ok(v),
            }
        });
        mapped
            .map_err(|e| GpuError::Internal(format!("draw parameter: {e}")))?
            .slice(..4)
            .copy_from_slice(&stored_lo.to_le_bytes());
        params.unmap();
        Ok(params)
    }

    /// Flag that is set when all work submitted so far finishes (as someone keeps calling `poll`).
    pub(crate) fn submitted(&self) -> Completion {
        let done = Completion::default();
        let flag = done.clone();
        self.queue.on_submitted_work_done(move || flag.complete());
        done
    }

    /// Waits at most `max` for `done` to complete; `false`: the time ran out or the device was
    /// lost.
    ///
    /// `PollType::Wait` + `timeout` is deliberately NOT USED: in wgpu-core 30.0.2, if another
    /// thread drains the queue after the timed wait reads the expired fence value, the assertion at
    /// `device/resource.rs:948` panics and the calling thread dies (counterexample in the test
    /// below). Indefinite polling (`Poll`) has no such assertion.
    pub(crate) fn settle(&self, max: Duration, done: &Completion) -> bool {
        let start = Instant::now();
        loop {
            let _ = self.device.poll(wgpu::PollType::Poll);
            if done.is_complete() {
                return true;
            }
            let spent = start.elapsed();
            if spent >= max || self.is_lost() {
                return false;
            }
            // For very short jobs, submit first, then wait.
            if spent < Duration::from_micros(100) {
                std::thread::yield_now();
            } else {
                std::thread::sleep((max - spent).min(Duration::from_micros(200)));
            }
        }
    }

    fn scoped<T>(&self, f: impl FnOnce() -> T) -> Result<T, GpuError> {
        if self.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let out = f();
        // Scopes are closed in reverse order.
        let errors = [
            block_on(internal.pop()),
            block_on(validation.pop()),
            block_on(oom.pop()),
        ];
        if self.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        match errors.into_iter().flatten().next() {
            Some(e) => Err(map_error(e)),
            None => Ok(out),
        }
    }

    fn buffer(&self, size: u64, usage: wgpu::BufferUsages, mapped: bool) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: mapped,
        })
    }
}

fn extent(l: &Layout) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: l.width(),
        height: l.height(),
        depth_or_array_layers: 1,
    }
}

fn buffer_layout<'a>(
    buffer: &'a wgpu::Buffer,
    l: &Layout,
) -> Result<wgpu::TexelCopyBufferInfo<'a>, GpuError> {
    Ok(wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(u32::try_from(l.padded_row()).map_err(|_| GpuError::Overflow)?),
            rows_per_image: Some(l.height()),
        },
    })
}

impl Transport for WgpuTransport {
    type Texture = wgpu::Texture;
    type Staging = wgpu::Buffer;

    fn limits(&self) -> DeviceLimits {
        self.limits
    }

    fn upload(
        &self,
        l: &Layout,
        pixels: PixelView<'_>,
    ) -> Result<Upload<wgpu::Texture, wgpu::Buffer>, GpuError> {
        if !pixels.matches(l) {
            return Err(GpuError::Mismatch);
        }
        let row_len = usize::try_from(l.row_bytes()).map_err(|_| GpuError::Overflow)?;
        let stride = usize::try_from(l.padded_row()).map_err(|_| GpuError::Overflow)?;
        let width = l.width() as usize;
        let start = Instant::now();
        // Buffers first, in their own scope: trying to map a failed buffer panics.
        let staging =
            self.scoped(|| self.buffer(l.buffer_bytes(), wgpu::BufferUsages::COPY_SRC, true))?;
        {
            let mut view = staging
                .get_mapped_range_mut(..)
                .map_err(|e| GpuError::Internal(e.to_string()))?;
            let mut row = vec![0u8; row_len];
            for y in 0..l.height() as usize {
                pixels.write_le(y * width, &mut row);
                view.slice(y * stride..y * stride + row_len)
                    .copy_from_slice(&row);
            }
        }
        staging.unmap();
        let prepare = start.elapsed();
        let start = Instant::now();
        let done = Completion::default();
        let flag = done.clone();
        let target = buffer_layout(&staging, l)?;
        let texture = self.scoped(|| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: extent(l),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: texture_format(l.format()),
                usage: USAGE,
                view_formats: &[],
            });
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_texture(target, texture.as_image_copy(), extent(l));
            self.queue.submit([enc.finish()]);
            self.queue.on_submitted_work_done(move || flag.complete());
            texture
        })?;
        Ok(Upload {
            texture,
            staging,
            done,
            timing: UploadTiming {
                prepare,
                submit: start.elapsed(),
            },
        })
    }

    fn target(&self, l: &Layout) -> Result<wgpu::Texture, GpuError> {
        if !matches!(l.format(), TransferFormat::R8Uint | TransferFormat::R16Uint) {
            return Err(GpuError::Mismatch);
        }
        self.scoped(|| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: extent(l),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: texture_format(l.format()),
                usage: TARGET_USAGE,
                view_formats: &[],
            })
        })
    }

    fn draw(&self, job: &DrawJob<'_, wgpu::Texture>) -> Result<Draw, GpuError> {
        use TransferFormat::{R8Sint, R8Uint, R16Sint, R16Uint};
        let signed = matches!(job.raw_layout.format(), R8Sint | R16Sint);
        let wide = match job.target_layout.format() {
            R8Uint => false,
            R16Uint => true,
            _ => return Err(GpuError::Mismatch),
        };
        let (rl, tl) = (&job.raw_layout, &job.target_layout);
        if (rl.width(), rl.height()) != (tl.width(), tl.height()) {
            return Err(GpuError::Mismatch);
        }
        let start = Instant::now();
        let done = Completion::default();
        let flag = done.clone();
        // Scopes are closed in every case within `scoped`; an internal error returns BEFORE
        // submission.
        self.scoped(|| -> Result<(), GpuError> {
            let pipeline = &self.pipelines[usize::from(signed)][usize::from(wide)];
            // Each draw's own 16-byte parameter: views do not overwrite one another.
            let params = self.params(job.stored_lo)?;
            let view = |t: &wgpu::Texture| t.create_view(&Default::default());
            let (raw, lut, target) = (view(job.raw), view(job.lut), view(job.target));
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&raw),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&lut),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: params.as_entire_binding(),
                    },
                ],
            });
            let mut enc = self.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &bind, &[]);
                pass.draw(0..3, 0..1);
            }
            self.queue.submit([enc.finish()]);
            self.queue.on_submitted_work_done(move || flag.complete());
            Ok(())
        })??;
        Ok(Draw {
            done,
            submit: start.elapsed(),
        })
    }

    fn readback(
        &self,
        texture: &wgpu::Texture,
        l: &Layout,
        timeout: Duration,
        done: &Completion,
    ) -> Result<Vec<u8>, GpuError> {
        let usage = wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ;
        let buffer = self.scoped(|| self.buffer(l.buffer_bytes(), usage, false))?;
        let target = buffer_layout(&buffer, l)?;
        self.scoped(|| {
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(texture.as_image_copy(), target, extent(l));
            self.queue.submit([enc.finish()]);
            let flag = done.clone();
            self.queue.on_submitted_work_done(move || flag.complete());
        })?;
        let (tx, rx) = mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(GpuError::Overflow)?;
        if !self.settle(timeout, done) {
            return Err(if self.is_lost() {
                GpuError::DeviceLost
            } else {
                GpuError::Timeout
            });
        }
        // The mapping callback may be run by the `poll` of ANOTHER thread: when `poll` returns, the
        // result may not have arrived yet; it is waited for until the time runs out.
        let mapped = loop {
            match rx.recv_timeout(Duration::from_millis(1)) {
                Ok(r) => break r,
                Err(mpsc::RecvTimeoutError::Disconnected) if self.is_lost() => {
                    return Err(GpuError::DeviceLost);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(GpuError::Internal("mapping callback was dropped".into()));
                }
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                    return Err(GpuError::Timeout);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.poll();
                }
            }
        };
        if let Err(e) = mapped {
            return Err(if self.is_lost() {
                GpuError::DeviceLost
            } else {
                GpuError::Internal(e.to_string())
            });
        }
        let row_len = usize::try_from(l.row_bytes()).map_err(|_| GpuError::Overflow)?;
        let stride = usize::try_from(l.padded_row()).map_err(|_| GpuError::Overflow)?;
        let mut out = Vec::new();
        out.try_reserve_exact(usize::try_from(l.texture_bytes()).map_err(|_| GpuError::Overflow)?)
            .map_err(|_| GpuError::OutOfMemory)?;
        {
            let view = buffer
                .get_mapped_range(..)
                .map_err(|e| GpuError::Internal(e.to_string()))?;
            for row in view.chunks(stride) {
                out.extend_from_slice(&row[..row_len]);
            }
        }
        buffer.unmap();
        Ok(out)
    }

    fn poll(&self) {
        // An error (e.g., a lost device) is tracked via the callback and `is_lost`.
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    fn wait(&self, max: Duration) {
        self.settle(max, &self.submitted());
    }

    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Requires a real device: `cargo test -p lean-gpu --features gpu -- --ignored`.
    fn validation_is_captured_per_thread(backend: Backend) {
        let t = connect(backend, &ConnectOptions::default()).expect("GPU");
        let l = Layout::new(64, 64, TransferFormat::R16Uint).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..200 {
                    let r = t.scoped(|| t.buffer(8, wgpu::BufferUsages::empty(), false));
                    assert!(matches!(r, Err(GpuError::Validation(_))), "{backend:?}");
                }
            });
            scope.spawn(|| {
                for _ in 0..200 {
                    let r = t.upload(&l, PixelView::U16(&[3; 4096])).map(|_| ());
                    assert_eq!(
                        r,
                        Ok(()),
                        "{backend:?}: error from another job was attributed"
                    );
                }
            });
        });
        assert_eq!(t.take_stray_error(), None);
    }

    #[test]
    #[ignore = "requires a real GPU"]
    fn dx12_validation_errors_stay_with_their_thread() {
        validation_is_captured_per_thread(Backend::Dx12);
    }

    #[test]
    #[ignore = "requires a real GPU"]
    fn vulkan_validation_errors_stay_with_their_thread() {
        validation_is_captured_per_thread(Backend::Vulkan);
    }

    /// Timed wait and another thread's polling side by side: how many times the waiter panicked.
    fn timed_waits(
        backend: Backend,
        turns: usize,
        wait: impl Fn(&WgpuTransport) + Send + Sync,
    ) -> usize {
        let t = connect(backend, &ConnectOptions::default()).expect("GPU");
        let l = Layout::new(1024, 1024, TransferFormat::R16Uint).unwrap();
        let pixels = vec![3u16; 1024 * 1024];
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        t.poll();
                    }
                });
            }
            let waiter = scope.spawn(|| {
                let mut panics = 0;
                for _ in 0..turns {
                    drop(t.upload(&l, PixelView::U16(&pixels)).unwrap());
                    let hit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wait(&t)));
                    panics += usize::from(hit.is_err());
                }
                panics
            });
            let panics = waiter.join().unwrap();
            stop.store(true, Ordering::Relaxed);
            panics
        })
    }

    /// Counterexample: wgpu-core's own timed wait. The count is printed; if it drops to zero in a
    /// newer version, `settle` can be re-evaluated.
    #[test]
    #[ignore = "real GPU required; counterexample for the wgpu-core defect"]
    fn wgpu_timed_wait_races_with_another_poll() {
        for backend in [Backend::Dx12, Backend::Vulkan] {
            let panics = timed_waits(backend, 6000, |t| {
                let _ = t.device.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::ZERO),
                });
            });
            println!("{backend:?}: 6000 pending {panics} panics");
        }
    }

    #[test]
    #[ignore = "requires a real GPU"]
    fn settle_never_panics_beside_another_poll() {
        for backend in [Backend::Dx12, Backend::Vulkan] {
            for max in [Duration::ZERO, Duration::from_millis(5)] {
                let panics = timed_waits(backend, 6000, |t| {
                    t.settle(max, &t.submitted());
                });
                assert_eq!(panics, 0, "{backend:?}");
            }
        }
    }

    /// If the parameter cannot be written: an explicit error, no submission, the target does not
    /// change; the next draw is correct.
    fn failed_parameters_stop_the_draw(backend: Backend) {
        let t = connect(backend, &ConnectOptions::default()).expect("GPU");
        let raw_l = Layout::new(2, 1, TransferFormat::R16Sint).unwrap();
        let lut_l = Layout::new(256, 1, TransferFormat::R8Uint).unwrap();
        let out_l = Layout::new(2, 1, TransferFormat::R8Uint).unwrap();
        let table: Vec<u8> = (0..=255).collect();
        let raw = t.upload(&raw_l, PixelView::I16(&[-100, -1])).unwrap();
        let lut = t.upload(&lut_l, PixelView::U8(&table)).unwrap();
        let target = t.target(&out_l).unwrap();
        let job = DrawJob {
            raw: &raw.texture,
            raw_layout: raw_l,
            lut: &lut.texture,
            stored_lo: -128,
            target: &target,
            target_layout: out_l,
        };
        let read = || {
            let done = Completion::default();
            t.readback(&target, &out_l, Duration::from_secs(5), &done)
                .unwrap()
        };
        t.fail_params.store(true, Ordering::Relaxed);
        let failed = t.draw(&job).map(|_| ());
        assert!(
            matches!(failed, Err(GpuError::Internal(_))),
            "{backend:?}: {failed:?}"
        );
        assert_eq!(read(), [0, 0], "{backend:?}: no submission should happen");
        t.fail_params.store(false, Ordering::Relaxed);
        t.draw(&job).unwrap();
        assert_eq!(read(), [28, 127], "{backend:?}");
        assert_eq!(t.take_stray_error(), None);
    }

    #[test]
    #[ignore = "requires a real GPU"]
    fn dx12_failed_parameters_stop_the_draw() {
        failed_parameters_stop_the_draw(Backend::Dx12);
    }

    #[test]
    #[ignore = "requires a real GPU"]
    fn vulkan_failed_parameters_stop_the_draw() {
        failed_parameters_stop_the_draw(Backend::Vulkan);
    }
}

#[cfg(feature = "projection")]
pub mod cinematic;
#[cfg(feature = "projection")]
pub mod dvr;
#[cfg(feature = "projection")]
pub mod endo;
#[cfg(feature = "projection")]
pub mod slab;
