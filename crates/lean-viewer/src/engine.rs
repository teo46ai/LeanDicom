//! Work outside the UI: a single render worker (decode → CPU or GPU windowing, thumbnails).

use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use lean_decode::{
    DecodeConfig, DecodeTicket, DecodedFrame, Engine as DecodeEngine, FrameHandle, FrameRequest,
    SeriesTag, ViewportId,
};
use lean_gpu::{CacheConfig, GpuCache, GpuError, GpuFrame, RenderFailure, View};
use lean_gpu::{Produced, RenderChoice, Transport, WgpuTransport, render_once};
use lean_render::{
    CpuRenderer, OutputFormat, RenderCancellation, RenderError, RenderOptions, RenderedFrame,
    RenderedPixels, WindowSource,
};
use lean_resources::{ResourceManager, ResourcePriority};

use crate::catalog::{Slice, right_label};
use crate::job::{Lanes, Request, Work};
use crate::roi_job;
use crate::trace::Trace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelPath {
    Cpu,
    Gpu,
    Auto,
}

pub enum Pixels {
    Cpu(RenderedFrame),
    Gpu(Arc<GpuFrame<wgpu::Texture>>),
    /// RGBA8 (alpha 255), a budgeted temporary buffer; written to the texture at presentation and
    /// then dropped.
    Color(lean_resources::TrackedBuffer<u8>),
}

/// Image, identity and the applied window are published in ONE value.
pub struct Output {
    pub request: Request,
    pub pixels: Pixels,
    pub columns: u32,
    pub rows: u32,
    pub spacing: (f64, f64),
    pub spacing_assumed: bool,
    /// This frame was decoded from a lossy JPEG Baseline (`.50`) source (derived from the decoded
    /// frame itself).
    pub lossy: Option<lean_dicom::PixelCodec>,
    /// The file declares (0028,2110) = 01 (method unknown; includes Native). It is not necessarily
    /// JPEG.
    pub lossy_recorded: bool,
    /// Patient direction at the right edge of the screen; `None` if not reliable.
    pub right: Option<char>,
    /// Row and column direction (for the right / left marker of a rotated image).
    pub axes: Option<(lean_geometry::Vec3, lean_geometry::Vec3)>,
    /// There was no window tag; chosen from the smallest / largest value.
    pub auto_window: bool,
    /// The applied `(center, width)`.
    pub window: (f64, f64),
    /// If the test asks for it, the CPU Gray8 bytes for the same parameters.
    pub reference: Option<Vec<u8>>,
    pub decode_time: Duration,
    pub render_time: Duration,
    pub decodes: DecodeCounts,
    /// Cine measurement: total bytes read by the engine (metadata + pixels) and peak queue depth.
    pub bytes_read: u64,
    pub peak_queue_depth: usize,
    /// Total raw uploads and windowed draws in the window's GPU pixel cache.
    pub gpu_uploads: u64,
    pub gpu_draws: u64,
    /// Current counters of the GPU cache (measurement).
    pub gpu_stats: Option<lean_gpu::CacheStats>,
    /// The reason if the `Auto` pixel path fell back to the CPU.
    pub fallback: Option<String>,
    /// For a color frame, the source layout ("RGB", "YBR_FULL_422", ...). Gray-scale operations are
    /// not applied.
    pub color: Option<&'static str>,
}

/// Where the frames of the window came from, since the engine started. Numbers only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecodeCounts {
    /// Physical decodes of any kind.
    pub physical: u64,
    /// Those nobody on screen waited for: the thumbnails of the series list.
    pub background: u64,
    /// Requests answered from the decoded cache, and those that joined a running decode.
    pub hits: u64,
    pub joined: u64,
    /// Requests given up, and results that came too late to be used.
    pub cancelled: u64,
    pub stale: u64,
}

impl DecodeCounts {
    pub fn of(engine: &DecodeEngine) -> Self {
        let m = engine.metrics();
        Self {
            physical: m.physical_decodes,
            background: m.background_decodes,
            hits: m.cache_hits,
            joined: m.shared_inflight,
            cancelled: m.cancelled_requests,
            stale: m.stale_results_rejected,
        }
    }

    /// Decodes made for a visible view.
    pub fn foreground(self) -> u64 {
        self.physical - self.background
    }

    /// Contract of moving a tiled page slice by slice, on the work since the first step: one new
    /// frame per step for the page, and one background decode per series for its thumbnail, which
    /// may fall inside the measured time. Every further decode breaks it.
    pub fn is_one_frame_per_step(self, steps: u64, series: u64) -> bool {
        self.foreground() <= steps && self.background <= series
    }

    /// The work since `base`.
    pub fn since(self, base: Self) -> Self {
        Self {
            physical: self.physical - base.physical,
            background: self.background - base.background,
            hits: self.hits - base.hits,
            joined: self.joined - base.joined,
            cancelled: self.cancelled - base.cancelled,
            stale: self.stale - base.stale,
        }
    }
}

/// The last pending request; the slice information travels inside the request, and the worker holds
/// no study.
pub struct Command {
    pub request: Request,
    /// Grid cell: decode view and queue slot.
    pub slot: usize,
    pub slice: Slice,
    /// Active pane: higher decode priority, first in the queue.
    pub urgent: bool,
    /// The frames a playing clip shows next, nearest first; they are decoded ahead of time. Empty
    /// for every other request. What an earlier request of the slot asked for and this one does
    /// not is dropped.
    pub ahead: Vec<(usize, Slice)>,
}

/// The most frames a playing clip has decoded ahead of the one on the screen.
pub const CINE_AHEAD: usize = 4;

/// Decode view of the thumbnails; does not collide with the pane slots 0..9.
const THUMB_VIEW: ViewportId = ViewportId(100);

/// A new GPU cache (or its absence) is handed to the worker in one go.
pub type Gpu = Option<std::sync::Arc<GpuCache<WgpuTransport>>>;

/// Thumbnail request; if the `study` generation is stale, the result is discarded.
pub struct ThumbJob {
    pub study: u64,
    pub stack: usize,
    pub slice: Slice,
}

pub struct Thumb {
    pub study: u64,
    pub stack: usize,
    /// (width, height, bytes); `None`: could not be produced. Bytes are Gray8 or RGB8.
    pub image: Option<(u32, u32, Vec<u8>)>,
    /// The counters after this thumbnail.
    pub decodes: DecodeCounts,
    /// `image` is RGB8 (3 bytes per pixel).
    pub color: bool,
}

/// Thumbnail limit (the physical texture itself).
pub const THUMB: (u32, u32) = (184, 128);
/// Number of 2D decode workers (Settings › Performance only displays it): two, and on a processor
/// with room for it one per frame that a clip decodes ahead. At most half of the logical processors
/// are used. One worker is always left to what is on the screen.
pub fn decode_workers() -> usize {
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
    (cpus / 2).clamp(2, CINE_AHEAD + 1)
}

pub enum Published {
    Frame(Box<Result<Output, (Request, String)>>),
    Thumb(Thumb),
    Roi(Box<roi_job::Done>),
}

pub type Queue = Lanes<Command, ThumbJob>;

/// The automatic window is used only if there is no window tag at all; other errors are not hidden.
fn window_or_auto(
    cpu: &CpuRenderer,
    frame: &DecodedFrame,
    options: &mut RenderOptions,
    cancel: &RenderCancellation,
) -> Result<((f64, f64), bool), String> {
    match cpu.plan(frame, options, cancel) {
        Ok((p, _)) => {
            let w = p.window();
            Ok(((w.center, w.width), false))
        }
        Err(RenderError::NoWindowAvailable) if options.window == WindowSource::DicomFirst => {
            options.window = WindowSource::AutoMinMax;
            let (p, _) = cpu
                .plan(frame, options, cancel)
                .map_err(|e| e.to_string())?;
            let w = p.window();
            Ok(((w.center, w.width), true))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Is the geometry of the decoded frame the same as in the index? The orientation label and the
/// spacing come from the index.
fn check_geometry(frame: &DecodedFrame, slice: &Slice) -> Result<(), String> {
    let g = frame.geometry();
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-4;
    let same = match &slice.plane {
        Some(p) => {
            let (x, y) = (p.x_direction(), p.y_direction());
            g.image_orientation_patient.is_some_and(|o| {
                [x.x, x.y, x.z, y.x, y.y, y.z]
                    .iter()
                    .zip(o)
                    .all(|(a, b)| near(*a, b))
            }) && g
                .pixel_spacing
                .is_some_and(|[row, col]| near(row, slice.spacing.1) && near(col, slice.spacing.0))
        }
        None => {
            slice.spacing_assumed
                || g.pixel_spacing.is_some_and(|[row, col]| {
                    near(row, slice.spacing.1) && near(col, slice.spacing.0)
                })
        }
    };
    same.then_some(())
        .ok_or_else(|| "the source changed after indexing; open the folder again".into())
}

/// Box-average downscaling that preserves the aspect ratio (pixel spacing included). `channels` is
/// 1 (gray) or 3 (RGB; channels are averaged separately and not reduced to gray).
fn shrink(
    px: &[u8],
    channels: usize,
    columns: u32,
    rows: u32,
    spacing: (f64, f64),
) -> (u32, u32, Vec<u8>) {
    let (w, h) = (f64::from(columns) * spacing.0, f64::from(rows) * spacing.1);
    let scale = (f64::from(THUMB.0) / w).min(f64::from(THUMB.1) / h);
    let tw = ((w * scale).round() as u32).clamp(1, THUMB.0);
    let th = ((h * scale).round() as u32).clamp(1, THUMB.1);
    let span = |i: u32, of: u32, total: u32| {
        let a = u64::from(i) * u64::from(total) / u64::from(of);
        let b = (u64::from(i) + 1) * u64::from(total) / u64::from(of);
        a as usize..b.max(a + 1) as usize
    };
    let mut out = Vec::with_capacity((tw * th) as usize * channels);
    for y in 0..th {
        for x in 0..tw {
            for k in 0..channels {
                let (mut sum, mut n) = (0u64, 0u64);
                for sy in span(y, th, rows) {
                    for sx in span(x, tw, columns) {
                        sum += u64::from(px[(sy * columns as usize + sx) * channels + k]);
                        n += 1;
                    }
                }
                out.push((sum / n) as u8);
            }
        }
    }
    (tw, th, out)
}

pub struct Worker {
    pub trace: Trace,
    pub manager: Arc<ResourceManager>,
    pub path: PixelPath,
    pub queue: Arc<Queue>,
    pub gpu: Receiver<Gpu>,
    pub roi: Arc<roi_job::Queue>,
    /// When the engine is set up, the reclaim hook of the 2D cache is put here (so that an MPR
    /// volume can ask for room).
    pub reclaim: Arc<std::sync::OnceLock<lean_series_volume::ReclaimFn>>,
}

pub fn gpu_cache(
    transport: WgpuTransport,
    manager: &Arc<ResourceManager>,
    budget_mib: u64,
    model_mib: u64,
) -> GpuCache<WgpuTransport> {
    GpuCache::new(
        transport,
        manager.clone(),
        CacheConfig {
            // The ONE budget of the window (not per pane): 9 visible outputs + spare.
            gpu_budget: budget_mib << 20,
            max_in_flight: 4,
            max_entries: 64,
            max_luts: 12,
            max_outputs: 12,
            model_budget: model_mib << 20,
            ..CacheConfig::default()
        },
    )
}

impl Worker {
    /// Returns when the queue closes; on return the engine, the caches and the GPU resources are
    /// dropped.
    pub fn run(self, publish: impl Fn(Published) + Sync) {
        let config = DecodeConfig {
            workers: decode_workers(),
            max_optional_workers: decode_workers() - 1,
            ..DecodeConfig::default()
        };
        let engine = match DecodeEngine::new(config, self.manager.clone()) {
            Ok(e) => {
                let _ = self.reclaim.set(Arc::new(e.reclaimer()));
                e
            }
            Err(e) => {
                while let Some(work) = self.queue.take() {
                    if let Work::Main(commands) = work {
                        for c in commands {
                            publish(Published::Frame(Box::new(Err((
                                c.request,
                                format!("decode engine: {e:?}"),
                            )))));
                        }
                    }
                }
                return;
            }
        };
        // The ROI computation shares the same decode engine; it does not hold up frame production.
        std::thread::scope(|scope| {
            let spawned = std::thread::Builder::new()
                .name("viewer-roi".into())
                .spawn_scoped(scope, || {
                    roi_job::run(&self.roi, &engine, |d| publish(Published::Roi(Box::new(d))))
                });
            if spawned.is_err() {
                self.roi.close();
            }
            self.serve(&engine, &publish);
            self.roi.close();
        });
        engine.shutdown();
    }

    fn serve(&self, engine: &DecodeEngine, publish: &impl Fn(Published)) {
        let cpu = CpuRenderer::new(self.manager.clone(), 16, 4 << 20);
        let mut gpu: Gpu = None;
        // Requests in flight (waiting for a decode) and those that will follow them in the same
        // cell.
        let mut flying: Vec<(Command, DecodeTicket, Instant)> = Vec::new();
        let mut next: Vec<Command> = Vec::new();
        loop {
            let fresh = if flying.is_empty() && next.is_empty() {
                match self.queue.take() {
                    Some(Work::Main(c)) => c,
                    Some(Work::Idle(job)) => {
                        let (image, color) = match thumbnail(engine, &cpu, &job) {
                            Some((w, h, px, color)) => (Some((w, h, px)), color),
                            None => (None, false),
                        };
                        publish(Published::Thumb(Thumb {
                            study: job.study,
                            stack: job.stack,
                            image,
                            decodes: DecodeCounts::of(engine),
                            color,
                        }));
                        continue;
                    }
                    None => break,
                }
            } else {
                match self.queue.try_take_main() {
                    Some(c) => c,
                    None => break,
                }
            };
            for command in fresh {
                next.retain(|c| c.slot != command.slot);
                // A job in flight that belongs to another identity is not awaited; a frame of the
                // same stack is allowed to finish so that there is intermediate progress.
                flying.retain(|(f, ..)| {
                    f.slot != command.slot
                        || (f.request.pane == command.request.pane
                            && f.request.study == command.request.study
                            && f.request.series == command.request.series)
                });
                next.push(command);
            }
            next.sort_by_key(|c| !c.urgent);
            let mut i = 0;
            while i < next.len() {
                if flying.iter().any(|(f, ..)| f.slot == next[i].slot) {
                    i += 1;
                    continue;
                }
                let command = next.remove(i);
                self.trace.mark("take", command.request.seq, 0);
                let view = engine.viewport(ViewportId(command.slot as u32));
                let ticket = view.request(
                    FrameRequest::new(
                        command.slice.key.clone(),
                        SeriesTag(command.request.series as u64),
                    )
                    .expect(command.slice.expected.clone()),
                    if command.urgent {
                        ResourcePriority::Interactive
                    } else {
                        ResourcePriority::Visible
                    },
                );
                // After the request itself: a frame that was being decoded ahead and is asked for
                // now belongs to the request and is not dropped here.
                let ahead: Vec<FrameRequest> = command
                    .ahead
                    .iter()
                    .map(|(series, s)| {
                        FrameRequest::new(s.key.clone(), SeriesTag(*series as u64))
                            .expect(s.expected.clone())
                    })
                    .collect();
                view.cancel_prefetch_except(&ahead.iter().map(|r| r.key.clone()).collect());
                view.prefetch(&ahead);
                flying.push((command, ticket, Instant::now()));
            }
            flying.sort_by_key(|(c, ..)| !c.urgent);
            // What is ready is processed first: one pane waiting does not stop the others.
            let at = flying
                .iter()
                .position(|(_, t, _)| t.is_ready())
                .unwrap_or(0);
            let Some((_, ticket, since)) = flying.get(at) else {
                continue;
            };
            let outcome = ticket.wait(Duration::from_millis(1));
            if outcome.is_none() && since.elapsed() < Duration::from_secs(30) {
                continue;
            }
            let (command, ..) = flying.remove(at);
            for new in self.gpu.try_iter() {
                gpu = new;
            }
            let request = command.request;
            publish(Published::Frame(Box::new(
                outcome
                    .ok_or_else(|| "decode timeout".to_string())
                    .and_then(|o| o.result.map_err(|e| decode_text(&e)))
                    .and_then(|frame| {
                        self.render(engine, &cpu, gpu.as_deref(), request, &command.slice, frame)
                    })
                    .map_err(|e| (request, e)),
            )));
        }
        drop(flying);
        drop(gpu);
    }

    fn render(
        &self,
        engine: &DecodeEngine,
        cpu: &CpuRenderer,
        gpu: Option<&GpuCache<WgpuTransport>>,
        request: Request,
        slice: &Slice,
        frame: FrameHandle,
    ) -> Result<Output, String> {
        let start = Instant::now();
        // A ticket is bound only to the publish of its own cell; the output is shared through the
        // cache by (frame, LUT).
        let mut view: View<wgpu::Texture> = View::default();
        check_geometry(&frame, slice)?;
        let decode_time = start.elapsed();
        self.trace.mark("decoded", request.seq, 0);
        let start = Instant::now();
        if frame.is_color() {
            return self.render_color(engine, request, slice, &frame, decode_time, start);
        }
        let cancel = RenderCancellation::new();
        let mut options = RenderOptions {
            window: match request.window {
                Some((center, width)) => WindowSource::Manual { center, width },
                None => WindowSource::DicomFirst,
            },
            user_invert: request.invert,
            output: OutputFormat::Gray8,
            priority: ResourcePriority::Interactive,
            ..RenderOptions::default()
        };
        let (window, auto_window) = window_or_auto(cpu, &frame, &mut options, &cancel)?;
        let choice = match (self.path, gpu.is_some()) {
            (PixelPath::Gpu, _) => RenderChoice::Gpu,
            (PixelPath::Auto, true) => RenderChoice::Auto,
            _ => RenderChoice::Cpu,
        };
        // QueueFull / InProgress are not errors: the engine is advanced and the request retried
        // (within a time limit).
        let deadline = Instant::now() + Duration::from_secs(5);
        let produced = loop {
            match render_once(
                choice,
                gpu,
                &mut view,
                cpu,
                &frame,
                &options,
                &cancel,
                Duration::from_secs(5),
            ) {
                Err(RenderFailure::Gpu(GpuError::QueueFull | GpuError::InProgress))
                    if Instant::now() < deadline =>
                {
                    if let Some(g) = gpu {
                        g.progress();
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                other => break other.map_err(|e| e.to_string())?,
            }
        };
        let (pixels, fallback) = match produced {
            Produced::Gpu(r) => (Pixels::Gpu(r.output().clone()), None),
            Produced::Cpu { frame, reason } => (Pixels::Cpu(frame), reason.map(|e| e.to_string())),
        };
        let render_time = start.elapsed();
        self.trace.mark("pixels", request.seq, 0);
        let reference = if request.reference {
            let (f, _) = cpu
                .render(&frame, &options, &cancel)
                .map_err(|e| e.to_string())?;
            match f.pixels {
                RenderedPixels::Gray8(b) => Some(b.as_slice().to_vec()),
                RenderedPixels::Gray16(_) => None,
            }
        } else {
            None
        };
        if let Some(g) = gpu {
            g.progress();
            if Transport::is_lost(g.transport()) {
                return Err("the graphics device was lost".into());
            }
        }
        Ok(Output {
            request,
            pixels,
            columns: frame.columns(),
            rows: frame.rows(),
            spacing: slice.spacing,
            spacing_assumed: slice.spacing_assumed,
            lossy: frame.lossy_codec(),
            lossy_recorded: frame.lossy_recorded(),
            right: slice.plane.as_ref().and_then(right_label),
            axes: slice
                .plane
                .as_ref()
                .map(|p| (p.x_direction(), p.y_direction())),
            auto_window,
            window,
            reference,
            decode_time,
            render_time,
            decodes: DecodeCounts::of(engine),
            bytes_read: engine.metrics().bytes_read,
            peak_queue_depth: engine.metrics().peak_queue_depth,
            gpu_uploads: gpu.map_or(0, |g| g.stats().uploads),
            gpu_draws: gpu.map_or(0, |g| g.stats().draws),
            gpu_stats: gpu.map(|g| g.stats()),
            fallback,
            color: None,
        })
    }

    /// A color frame. NO window / VOI / HU / inversion; the RGB → RGBA8 (alpha 255) copy is
    /// reserved from the budget first, written to the texture at presentation and then dropped. The
    /// GPU windowing path is not used.
    fn render_color(
        &self,
        engine: &DecodeEngine,
        request: Request,
        slice: &Slice,
        frame: &FrameHandle,
        decode_time: Duration,
        start: Instant,
    ) -> Result<Output, String> {
        let lean_decode::FramePixels::Rgb8(rgb) = frame.pixels() else {
            return Err("the color frame is not RGB".into());
        };
        let n = usize::try_from(u64::from(frame.columns()) * u64::from(frame.rows()))
            .map_err(|_| "the image size overflows".to_string())?;
        let mut rgba = lean_resources::TrackedBuffer::new_filled(
            &self.manager,
            lean_resources::ResourceClass::RenderedFrame,
            ResourcePriority::Interactive,
            n.checked_mul(4).ok_or("the image size overflows")?,
            255u8,
        )
        .map_err(|e| format!("color image budget: {e:?}"))?;
        for (d, s) in rgba
            .as_mut_slice()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgb.as_slice().as_chunks::<3>().0)
        {
            d[..3].copy_from_slice(s);
        }
        self.trace.mark("pixels", request.seq, 0);
        Ok(Output {
            request,
            pixels: Pixels::Color(rgba),
            columns: frame.columns(),
            rows: frame.rows(),
            spacing: slice.spacing,
            spacing_assumed: slice.spacing_assumed,
            lossy: frame.lossy_codec(),
            lossy_recorded: frame.lossy_recorded(),
            right: slice.plane.as_ref().and_then(right_label),
            axes: slice
                .plane
                .as_ref()
                .map(|p| (p.x_direction(), p.y_direction())),
            auto_window: false,
            window: (0.0, 0.0),
            reference: None,
            decode_time,
            render_time: start.elapsed(),
            decodes: DecodeCounts::of(engine),
            bytes_read: engine.metrics().bytes_read,
            peak_queue_depth: engine.metrics().peak_queue_depth,
            gpu_uploads: 0,
            gpu_draws: 0,
            gpu_stats: None,
            fallback: None,
            color: frame.format().color_layout().map(|l| l.label()),
        })
    }
}

/// (width, height, bytes, is it color).
pub(crate) fn thumbnail(
    engine: &DecodeEngine,
    cpu: &CpuRenderer,
    job: &ThumbJob,
) -> Option<(u32, u32, Vec<u8>, bool)> {
    let frame = engine
        .viewport(THUMB_VIEW)
        .request(
            FrameRequest::new(job.slice.key.clone(), SeriesTag(job.stack as u64))
                .expect(job.slice.expected.clone()),
            ResourcePriority::Background,
        )
        .wait(Duration::from_secs(30))?
        .result
        .ok()?;
    check_geometry(&frame, &job.slice).ok()?;
    // A color thumbnail stays RGB (no window).
    if let lean_decode::FramePixels::Rgb8(rgb) = frame.pixels() {
        let (w, h, px) = shrink(
            rgb.as_slice(),
            3,
            frame.columns(),
            frame.rows(),
            job.slice.spacing,
        );
        return Some((w, h, px, true));
    }
    let cancel = RenderCancellation::new();
    let mut options = RenderOptions {
        window: WindowSource::DicomFirst,
        output: OutputFormat::Gray8,
        priority: ResourcePriority::Background,
        ..RenderOptions::default()
    };
    window_or_auto(cpu, &frame, &mut options, &cancel).ok()?;
    let (rendered, _) = cpu.render(&frame, &options, &cancel).ok()?;
    let RenderedPixels::Gray8(bytes) = rendered.pixels else {
        return None;
    };
    let (w, h, px) = shrink(
        bytes.as_slice(),
        1,
        frame.columns(),
        frame.rows(),
        job.slice.spacing,
    );
    Some((w, h, px, false))
}

/// The error as the pane shows it. The color reasons a user can meet with a readable file are
/// written out; the others keep their short code.
fn decode_text(e: &lean_decode::DecodeError) -> String {
    let text = match e {
        lean_decode::DecodeError::Unsupported("jpeg-renk-celiskisi") => {
            "the JPEG stream does not confirm the color space named in the file"
        }
        lean_decode::DecodeError::Unsupported("icc-profili") => {
            "ICC color profiles are not supported"
        }
        lean_decode::DecodeError::Unsupported("ornekleme") => {
            "this JPEG chroma sampling is not supported"
        }
        lean_decode::DecodeError::Unsupported("progresif") => "progressive JPEG is not supported",
        lean_decode::DecodeError::Unsupported("aritmetik") => {
            "arithmetic-coded JPEG is not supported"
        }
        lean_decode::DecodeError::JpegBaseline("kare-sinirlari")
        | lean_decode::DecodeError::Codestream("kare-sinirlari") => {
            "the file does not say where each frame of the clip starts"
        }
        lean_decode::DecodeError::Codestream("near-kayipsiz-uid" | "kayipli-kayipsiz-uid") => {
            "the file says lossless, but its image data is lossy"
        }
        lean_decode::DecodeError::Codestream(_) => "the compressed image data is damaged",
        lean_decode::DecodeError::Unsupported("isaretli-near") => {
            "lossy JPEG-LS of signed values is not supported"
        }
        lean_decode::DecodeError::Unsupported("renk-donusumu-celiskisi") => {
            "the color space named in the file contradicts its image data"
        }
        e => return format!("decode: {e:?}"),
    };
    format!("Not displayed: {text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::DemoDir;
    use lean_resources::{ByteCount, ResourceLimits};
    use std::sync::Mutex;

    fn request(series: usize, slice: usize, seq: u64) -> Request {
        Request {
            pane: 1,
            study: 1,
            series,
            slice,
            window: None,
            invert: false,
            reference: true,
            seq,
        }
    }

    /// Processes queued requests on the CPU path; `budget_mib` is the RAM budget.
    fn run(budget_mib: u32, series: usize, slice: usize) -> (Result<Output, String>, u64) {
        let files = DemoDir::create().expect("demo");
        let token = lean_index::CancellationToken::new();
        let catalog = crate::open::scan(files.path(), false, true, &token, None, |_, _| {})
            .expect("scan")
            .expect("no cancellation");
        let list = &catalog.studies[0].stacks;
        assert_eq!(
            list.iter().map(|s| s.slices.len()).collect::<Vec<_>>(),
            [crate::demo::SLICES, 3]
        );
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(budget_mib)));
        let queue = Arc::new(Queue::new());
        let (_gpu_tx, gpu_rx) = std::sync::mpsc::channel();
        let worker = Worker {
            reclaim: Default::default(),
            roi: Arc::default(),
            trace: Trace::default(),
            manager: manager.clone(),
            path: PixelPath::Cpu,
            queue: queue.clone(),
            gpu: gpu_rx,
        };
        // A pending request is replaced: only the last one must be processed.
        for seq in 1..=5 {
            queue.put(
                0,
                Command {
                    request: request(series, slice, seq),
                    slot: 0,
                    slice: list[series].slices[slice].clone(),
                    urgent: true,
                    ahead: Vec::new(),
                },
                true,
            );
        }
        let results = Mutex::new(Vec::new());
        worker.run(|r| {
            let Published::Frame(r) = r else {
                return;
            };
            results.lock().unwrap().push((*r).map_err(|e| e.1));
            queue.close();
        });
        let mut results = results.into_inner().unwrap();
        assert_eq!(results.len(), 1);
        let result = results.remove(0);
        if let Ok(o) = &result {
            assert_eq!(o.request.seq, 5);
        }
        let reserved = manager.snapshot().reserved.as_bytes();
        (result, reserved)
    }

    #[test]
    fn real_chain_renders_latest_request_and_returns_budget() {
        let (result, held_bytes) = run(128, 0, 7);
        let out = result.expect("frame");
        assert_eq!((out.columns, out.rows), (512, 512));
        assert_eq!(out.window, (40.0, 400.0));
        let Pixels::Cpu(frame) = &out.pixels else {
            panic!("CPU path");
        };
        let lean_render::RenderedPixels::Gray8(bytes) = &frame.pixels else {
            panic!("Gray8");
        };
        assert_eq!(Some(bytes.as_slice()), out.reference.as_deref());
        // White corner marker on a black background: orientation and window are right.
        assert_eq!(bytes.as_slice()[0], 255);
        assert_eq!(bytes.as_slice()[100 * 512 + 100], 0);
        // Only the published frame is held.
        assert_eq!(held_bytes, 512 * 512);
    }

    #[test]
    fn over_budget_is_an_error_and_leaves_nothing_reserved() {
        let (result, held_bytes) = run(1, 1, 0);
        assert!(result.is_err());
        assert_eq!(held_bytes, 0);
    }

    /// Shows the given slices one after another through the real worker. `thumb` puts the
    /// thumbnail job of slice 20 in the queue after that many frames. Returns the counters after
    /// every frame.
    fn walk(slices: &[usize], thumb: Option<usize>, ahead: usize) -> Vec<DecodeCounts> {
        let files = DemoDir::create().expect("demo");
        let token = lean_index::CancellationToken::new();
        let catalog = crate::open::scan(files.path(), false, true, &token, None, |_, _| {})
            .expect("scan")
            .expect("no cancellation");
        let list = &catalog.studies[0].stacks[0].slices;
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
        let queue = Arc::new(Queue::new());
        let (_gpu_tx, gpu_rx) = std::sync::mpsc::channel();
        let worker = Worker {
            reclaim: Default::default(),
            roi: Arc::default(),
            trace: Trace::default(),
            manager,
            path: PixelPath::Cpu,
            queue: queue.clone(),
            gpu: gpu_rx,
        };
        let ask = |at: usize| {
            let command = Command {
                request: request(0, slices[at], at as u64 + 1),
                slot: 0,
                slice: list[slices[at]].clone(),
                urgent: true,
                ahead: slices[at + 1..]
                    .iter()
                    .take(ahead)
                    .map(|&s| (0, list[s].clone()))
                    .collect(),
            };
            queue.put(0, command, true);
        };
        ask(0);
        let seen = Mutex::new(Vec::new());
        worker.run(|r| {
            let done = match r {
                Published::Frame(r) => {
                    let out = r.map_err(|e| e.1).expect("frame");
                    let mut seen = seen.lock().unwrap();
                    assert_eq!(out.request.slice, slices[seen.len()]);
                    seen.push(out.decodes);
                    if thumb == Some(seen.len()) {
                        // The next frame is asked for when the thumbnail has been made.
                        queue.put_idle([ThumbJob {
                            study: 1,
                            stack: 0,
                            slice: list[20].clone(),
                        }]);
                        return;
                    }
                    seen.len()
                }
                Published::Thumb(t) => {
                    assert!(t.image.is_some());
                    seen.lock().unwrap().len()
                }
                Published::Roi(_) => return,
            };
            if done < slices.len() {
                ask(done);
            } else {
                queue.close();
            }
        });
        seen.into_inner().unwrap()
    }

    #[test]
    fn a_thumbnail_inside_the_measured_steps_is_not_counted_as_a_page_frame() {
        let seen = walk(&[0, 1, 2, 3, 4], Some(1), 0);
        let work = seen[4].since(seen[0]);
        // Four steps, five decodes: the old total-only limit of four called this a failure.
        assert_eq!((work.physical, work.background), (5, 1));
        assert_eq!(work.foreground(), 4);
        assert!(work.is_one_frame_per_step(4, 1));
    }

    #[test]
    fn frames_decoded_ahead_are_shown_in_order_and_decoded_once() {
        // The order of the frames is checked in `walk`.
        let slices: Vec<usize> = (0..16).collect();
        let seen = walk(&slices, None, CINE_AHEAD);
        let work = seen[15].since(seen[0]);
        assert_eq!(work.hits + work.joined, 15, "{work:?}");
        assert_eq!(seen[15].physical, 16);
        assert_eq!(work.cancelled, 0);
    }

    #[test]
    fn an_unneeded_decode_breaks_the_step_contract() {
        // The fifth frame belongs to no step.
        let seen = walk(&[0, 1, 2, 3, 4, 9], Some(1), 0);
        let work = seen[5].since(seen[0]);
        assert_eq!((work.foreground(), work.background), (5, 1));
        assert!(!work.is_one_frame_per_step(4, 1));
        // Nor does the allowance of the thumbnail cover more background work than one per series.
        let twice = DecodeCounts {
            physical: 6,
            background: 2,
            ..DecodeCounts::default()
        };
        assert!(!twice.is_one_frame_per_step(4, 1));
    }

    #[test]
    fn a_frame_seen_before_comes_from_the_cache() {
        let seen = walk(&[0, 1, 2, 1, 0], None, 0);
        let work = seen[4].since(seen[2]);
        assert_eq!((work.physical, work.hits), (0, 2));
    }

    /// Requests processed one after another with the same engine and budget on the color fixture
    /// (per slot).
    fn run_color(budget: u64, list: &[(usize, usize)]) -> (Vec<Result<Output, String>>, u64) {
        run_files(crate::fixture::color().expect("fixture"), budget, list)
    }

    fn run_files(
        files: crate::demo::DemoDir,
        budget: u64,
        list: &[(usize, usize)],
    ) -> (Vec<Result<Output, String>>, u64) {
        let token = lean_index::CancellationToken::new();
        let catalog = crate::open::scan(files.path(), false, true, &token, None, |_, _| {})
            .expect("scan")
            .expect("no cancellation");
        let stacks = &catalog.studies[0].stacks;
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::new(budget)));
        let queue = Arc::new(Queue::new());
        let (_gpu_tx, gpu_rx) = std::sync::mpsc::channel();
        let worker = Worker {
            reclaim: Default::default(),
            roi: Arc::default(),
            trace: Trace::default(),
            manager: manager.clone(),
            path: PixelPath::Cpu,
            queue: queue.clone(),
            gpu: gpu_rx,
        };
        // The next request starts when the one before is answered: with a small budget two at once
        // would compete for the same bytes.
        let put = |slot: usize| {
            let (series, slice) = list[slot];
            queue.put(
                slot,
                Command {
                    request: Request {
                        pane: slot as u64 + 1,
                        ..request(series, slice, slot as u64 + 1)
                    },
                    slot,
                    slice: stacks[series].slices[slice].clone(),
                    urgent: true,
                    ahead: Vec::new(),
                },
                true,
            );
        };
        put(0);
        let results = Mutex::new(Vec::new());
        worker.run(|r| {
            let Published::Frame(r) = r else {
                return;
            };
            let mut all = results.lock().unwrap();
            all.push((*r).map_err(|e| e.1));
            match all.len() {
                n if n == list.len() => queue.close(),
                n => put(n),
            }
        });
        let mut results = results.into_inner().unwrap();
        results.sort_by_key(|r| r.as_ref().map_or(0, |o| o.request.pane));
        (results, manager.snapshot().reserved.as_bytes())
    }

    /// Color `.50` says that it is lossy in every build that opens it, not only in one with the
    /// decoder of gray `.50`; RLE and native frames never say so.
    #[cfg(feature = "jpeg-color")]
    #[test]
    fn a_color_jpeg_frame_is_labelled_as_lossy() {
        use crate::fixture::codec::stack as st;
        let files = crate::fixture::codec::codec().expect("fixture");
        let (results, _) = run_files(files, 64 << 20, &[(st::J420, 0), (st::RLE_RGB, 0)]);
        let lossy: Vec<_> = (results.iter())
            .map(|r| r.as_ref().expect("frame").lossy)
            .collect();
        assert_eq!(lossy, [Some(lean_dicom::PixelCodec::JpegBaseline), None]);
    }

    #[test]
    fn color_frame_renders_rgba_once_with_the_layout_label() {
        use crate::fixture::{CARD_SIZE, card_rgb, color_stack as cs};
        let (results, _) = run_color(64 << 20, &[(cs::RGB, 0)]);
        let out = results[0].as_ref().expect("color frame");
        assert_eq!(out.color, Some("RGB"));
        assert_eq!((out.columns, out.rows), (64, 48));
        let Pixels::Color(px) = &out.pixels else {
            panic!("the color pixel path was expected");
        };
        let (w, h) = CARD_SIZE;
        assert_eq!(px.as_slice().len(), w * h * 4);
        for (i, p) in px.as_slice().as_chunks::<4>().0.iter().enumerate() {
            let want = card_rgb(i % w, i / w);
            assert_eq!(&p[..3], &want, "pixel {i}");
            assert_eq!(p[3], 255, "alpha opaque");
        }
    }

    #[test]
    fn low_budget_rejects_color_with_a_typed_error_and_gray_still_opens() {
        use crate::fixture::color_stack as cs;
        // Decode peak is a 64 KiB I/O buffer + the decoded frame: gray 64² I16 = 73 728 B, color
        // 64×48 RGB = 74 752 B. With a budget of 74 240 B the color frame is rejected with a typed
        // error, and the gray slice opens with the same budget.
        let (results, held) = run_color(74_240, &[(cs::RGB, 0), (cs::GRAY, 0)]);
        let errors: Vec<_> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        let shown: Vec<_> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].contains("decode: Resource("),
            "typed budget error: {}",
            errors[0]
        );
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].request.series, cs::GRAY);
        assert!(shown[0].color.is_none());
        // Only the published gray frame is held; nothing is left over from the rejected color
        // frame.
        assert_eq!(held, 64 * 64);
    }

    #[test]
    fn thumbnail_keeps_physical_aspect() {
        let gray = vec![200u8; 100 * 50];
        assert_eq!(shrink(&gray, 1, 100, 50, (1.0, 1.0)).0, THUMB.0);
        let (w, h, out) = shrink(&gray, 1, 100, 50, (1.0, 2.0));
        assert_eq!((w, h), (THUMB.1, THUMB.1), "100×50 pixels, 100×100 mm");
        assert!(out.iter().all(|&v| v == 200));
    }
}
