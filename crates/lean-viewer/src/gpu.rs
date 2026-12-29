//! Adapter selection (on a non-UI thread) and presentation to the surface. The UI and `lean-gpu`
//! use the same `Device` / `Queue`.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use lean_gpu::{WgpuTransport, open_shared, self_test};
use lean_resources::{
    ByteCount, Reservation, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
};

use crate::engine::Pixels;
use crate::trace::Trace;
use crate::view::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Present {
    Auto,
    Dx12,
    Vulkan,
    Warp,
}

impl Present {
    /// `(backend, is it a software adapter)`. Auto: DX12 → Vulkan → WARP; never silent, the report
    /// says software.
    pub fn candidates(self) -> &'static [(wgpu::Backends, bool)] {
        const DX: wgpu::Backends = wgpu::Backends::DX12;
        const VK: wgpu::Backends = wgpu::Backends::VULKAN;
        match self {
            Self::Auto => &[(DX, false), (VK, false), (DX, true)],
            Self::Dx12 => &[(DX, false)],
            Self::Vulkan => &[(VK, false)],
            Self::Warp => &[(DX, true)],
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AdapterInfo {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub software: bool,
}

pub struct Ready {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub transport: WgpuTransport,
    pub surface: wgpu::Surface<'static>,
    pub info: AdapterInfo,
    /// Candidates that were tried and could not be opened.
    pub attempts: Vec<String>,
}

pub enum InitEvent {
    /// The UI creates the window surface for this instance and sends it back.
    NeedSurface(
        wgpu::Instance,
        Sender<Result<wgpu::Surface<'static>, String>>,
    ),
    Ready(Box<Ready>),
    Failed(Vec<String>),
}

pub fn spawn_init(
    present: Present,
    manager: Arc<ResourceManager>,
    send: impl Fn(InitEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("viewer-gpu-init".into())
        .spawn(move || {
            let mut attempts = Vec::new();
            for &(backends, software) in present.candidates() {
                let label = format!("{backends:?}{}", if software { " software" } else { "" });
                let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
                desc.backends = backends;
                let instance = wgpu::Instance::new(desc);
                let (tx, rx): (_, Receiver<Result<wgpu::Surface<'static>, String>>) = channel();
                send(InitEvent::NeedSurface(instance.clone(), tx));
                let surface = match rx.recv_timeout(Duration::from_secs(30)) {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        attempts.push(format!("{label}: surface: {e}"));
                        continue;
                    }
                    Err(_) => return,
                };
                let listed = block_on(instance.enumerate_adapters(backends));
                let mut found = false;
                for adapter in listed {
                    let i = adapter.get_info();
                    if (i.device_type == wgpu::DeviceType::Cpu) != software {
                        continue;
                    }
                    found = true;
                    if !adapter.is_surface_supported(&surface) {
                        attempts.push(format!(
                            "{label}: {}: the surface is not compatible",
                            i.name
                        ));
                        continue;
                    }
                    let opened = open_shared(&adapter).and_then(|(t, d, q)| {
                        self_test(&t, &manager, Duration::from_secs(10))?;
                        Ok((t, d, q))
                    });
                    match opened {
                        Ok((transport, device, queue)) => {
                            let info = AdapterInfo {
                                name: i.name.clone(),
                                backend: format!("{:?}", i.backend),
                                device_type: format!("{:?}", i.device_type),
                                driver: format!("{} {}", i.driver, i.driver_info),
                                software,
                            };
                            send(InitEvent::Ready(Box::new(Ready {
                                adapter,
                                device,
                                queue,
                                transport,
                                surface,
                                info,
                                attempts,
                            })));
                            return;
                        }
                        Err(e) => attempts.push(format!("{label}: {}: {e}", i.name)),
                    }
                }
                if !found {
                    attempts.push(format!("{label}: no adapter"));
                }
            }
            send(InitEvent::Failed(attempts));
        });
}

/// A small executor for the native `wgpu` futures (no extra dependency).
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    struct W(std::thread::Thread);
    impl std::task::Wake for W {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(Arc::new(W(std::thread::current())));
    let mut cx = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => return v,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

const SHADER: &str = r#"
struct U { rect: vec4<f32>, area: vec4<f32>, screen: vec4<f32>, flags: vec4<u32>, turn: vec4<f32> };
// Screen point to the source rectangle (rotation/mirror; with the identity matrix the old path, bit-identical).
fn place(at: vec2<f32>) -> vec2<f32> {
    var q = at - u.rect.xy;
    if (any(u.turn != vec4(1., 0., 0., 1.))) {
        let h = 0.5 * u.rect.zw;
        let d = q - h;
        q = vec2(u.turn.x * d.x + u.turn.z * d.y, u.turn.y * d.x + u.turn.w * d.y) + h;
    }
    return q / u.rect.zw;
}
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var t: texture_2d<u32>;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var corners = array<vec2<f32>, 6>(vec2(0.,0.), vec2(1.,0.), vec2(0.,1.), vec2(0.,1.), vec2(1.,0.), vec2(1.,1.));
    let p = u.area.xy + corners[i] * u.area.zw;
    return vec4(p.x / u.screen.x * 2. - 1., 1. - p.y / u.screen.y * 2., 0., 1.);
}
fn load(p: vec2<i32>) -> f32 {
    let d = vec2<i32>(textureDimensions(t));
    return f32(textureLoad(t, clamp(p, vec2(0), d - 1), 0).r);
}
@fragment fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    // The whole image area is drawn; outside the image it is black.
    let uv = place(at.xy);
    if (any(uv < vec2(0.)) || any(uv >= vec2(1.))) { return vec4(0., 0., 0., 1.); }
    let d = vec2<f32>(textureDimensions(t));
    var g: f32;
    if (u.flags.x != 0u) {
        let p = uv * d - 0.5;
        let b = vec2<i32>(floor(p));
        let f = p - floor(p);
        g = mix(mix(load(b), load(b + vec2(1, 0)), f.x), mix(load(b + vec2(0, 1)), load(b + vec2(1, 1)), f.x), f.y);
    } else {
        g = load(vec2<i32>(floor(uv * d)));
    }
    g = round(g) / 255.;
    if (u.flags.y != 0u) {
        // sRGB surface: the hardware will encode, so the inverse is applied; the gray code reaches the screen unchanged.
        if (g <= 0.04045) { g = g / 12.92; } else { g = pow((g + 0.055) / 1.055, 2.4); }
    }
    return vec4(g, g, g, 1.);
}
// Color images (the 3D page): sampled bilinearly, written as they are.
@group(0) @binding(2) var c: texture_2d<f32>;
fn texel(p: vec2<i32>) -> vec3<f32> {
    let d = vec2<i32>(textureDimensions(c));
    return textureLoad(c, clamp(p, vec2(0), d - 1), 0).rgb;
}
@fragment fn fs_color(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = place(at.xy);
    if (any(uv < vec2(0.)) || any(uv >= vec2(1.))) { return vec4(0., 0., 0., 1.); }
    let p = uv * vec2<f32>(textureDimensions(c)) - 0.5;
    let b = vec2<i32>(floor(p));
    let f = p - floor(p);
    var g = mix(mix(texel(b), texel(b + vec2(1, 0)), f.x), mix(texel(b + vec2(0, 1)), texel(b + vec2(1, 1)), f.x), f.y);
    if (u.flags.y != 0u) {
        g = select(pow((g + 0.055) / 1.055, vec3(2.4)), g / 12.92, g <= vec3(0.04045));
    }
    return vec4(g, 1.);
}
// 2D color image (RGBA8, converted once on the CPU). The same nearest/bilinear choice as the gray path;
// the code value is written unchanged (inverse on an sRGB surface), the theme does not change a pixel.
@fragment fn fs_rgb(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = place(at.xy);
    if (any(uv < vec2(0.)) || any(uv >= vec2(1.))) { return vec4(0., 0., 0., 1.); }
    let d = vec2<f32>(textureDimensions(c));
    var g: vec3<f32>;
    if (u.flags.x != 0u) {
        let p = uv * d - 0.5;
        let b = vec2<i32>(floor(p));
        let f = p - floor(p);
        g = mix(mix(texel(b), texel(b + vec2(1, 0)), f.x), mix(texel(b + vec2(0, 1)), texel(b + vec2(1, 1)), f.x), f.y);
    } else {
        g = texel(vec2<i32>(floor(uv * d)));
    }
    if (u.flags.y != 0u) {
        g = select(pow((g + 0.055) / 1.055, vec3(2.4)), g / 12.92, g <= vec3(0.04045));
    }
    return vec4(g, 1.);
}
"#;

/// The same color as `theme::P.surface` (in the encoding of the surface).
fn clear_color(format: wgpu::TextureFormat) -> wgpu::Color {
    let [r, g, b, _] = crate::theme::P.surface.to_array().map(|v| {
        let v = f64::from(v) / 255.0;
        if !format.is_srgb() {
            v
        } else if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    wgpu::Color { r, g, b, a: 1.0 }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Counters {
    pub presents: u64,
    /// 12H.2: how often the surface was set up again after the first time.
    pub configures: u64,
    pub cpu_uploads: u64,
    pub cpu_upload_bytes: u64,
    pub gpu_frames: u64,
    pub ui_texture_bytes: u64,
}

/// The on-screen image of a pane; its own placement buffer and (on the CPU path) its own texture.
#[derive(Default)]
struct PaneImage {
    shown: Option<Shown>,
    upload: Option<Upload>,
    uniform: Option<wgpu::Buffer>,
}

struct Shown {
    bind: wgpu::BindGroup,
    /// Must live as long as the GPU output stays on screen.
    _gpu: Option<Arc<lean_gpu::GpuFrame<wgpu::Texture>>>,
    kind: Kind,
}

/// Pipeline: gray (R8Uint), the color texture of the 3D page, or 2D color (RGBA8).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Gray,
    Color3d,
    Rgb,
}

struct Upload {
    texture: wgpu::Texture,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    _charge: Reservation,
}

fn image_uniform<'a>(
    device: &wgpu::Device,
    slot: &'a mut Option<wgpu::Buffer>,
) -> &'a wgpu::Buffer {
    slot.get_or_insert_with(|| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewer-image-u"),
            size: 80,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    })
}

pub struct Presenter {
    /// For the second window (MPR): a second surface from the same instance and adapter; device and
    /// queue are shared.
    adapter: wgpu::Adapter,
    instance: Option<wgpu::Instance>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    color: wgpu::RenderPipeline,
    rgb: wgpu::RenderPipeline,
    egui: egui_wgpu::Renderer,
    manager: Arc<ResourceManager>,
    images: std::collections::HashMap<u64, PaneImage>,
    pub counters: Counters,
    ui_sizes: std::collections::HashMap<egui::TextureId, u64>,
    pub info: AdapterInfo,
    pub trace: Trace,
    /// Request sequence number of the frame to present (for the trace only).
    pub frame_id: u64,
    /// EXPERIMENT layer switches; both are on in production.
    pub draw_ui: bool,
    pub draw_image: bool,
    /// EXPERIMENT: a copy of the last CPU frame (only while tracing) and rewriting it on every
    /// present.
    pub keep: bool,
    kept: Vec<u8>,
    pub reupload: bool,
    /// TEST: this many presents count as a timeout without asking the surface.
    pub inject_timeouts: u32,
    /// The surface took its configuration. Asking an unconfigured one for a frame ends the program.
    configured: bool,
    /// TEST: the next this many configurations fail; a second window starts with the number of the
    /// first.
    pub fail_configures: u32,
    /// TEST: the next this many Gray8 uploads fail (the real error path runs).
    pub fail_uploads: u32,
    /// The last upload of an image failed.
    upload_failed: bool,
    /// Diagnostics: number of image and interface parts in the last frame that was presented
    /// SUCCESSFULLY.
    pub last_present: (usize, usize),
    lost: Arc<std::sync::atomic::AtomicBool>,
}

pub struct UiPaint {
    pub jobs: Vec<egui::ClippedPrimitive>,
    pub textures: egui::TexturesDelta,
    pub pixels_per_point: f32,
}

/// Position of the image (px) and the image area it is clipped to.
#[derive(Debug, Clone, Copy)]
pub struct ImageQuad {
    /// The unrotated image rectangle; the center of rotation is its center.
    pub rect: Rect,
    pub clip: Rect,
    pub smooth: bool,
    /// From source to screen `[a, b, c, d]` (`view::Turn::matrix`); the identity matrix is the old
    /// path.
    pub turn: [f64; 4],
}

pub const IDENTITY: [f64; 4] = [1.0, 0.0, 0.0, 1.0];

impl ImageQuad {
    fn turned(&self) -> bool {
        self.turn != IDENTITY
    }
    /// The matrix whose transpose leads from the screen back to the source: `turn` itself for a
    /// rotation or mirroring; a sheared picture needs its inverse.
    fn back(&self) -> [f64; 4] {
        let [a, b, c, d] = self.turn;
        let near = |x: f64, y: f64| (x - y).abs() < 1e-9;
        if near(a * a + c * c, 1.0) && near(b * b + d * d, 1.0) && near(a * b + c * d, 0.0) {
            return self.turn;
        }
        let det = a * d - b * c;
        [d / det, -c / det, -b / det, a / det]
    }
    /// Canvas point (`size` = columns, rows) to the screen (physical px).
    pub fn to_screen(self, p: (f64, f64), size: (f64, f64)) -> (f64, f64) {
        let r = self.rect;
        if !self.turned() {
            return (r.x + p.0 / size.0 * r.w, r.y + p.1 / size.1 * r.h);
        }
        let l = ((p.0 / size.0 - 0.5) * r.w, (p.1 / size.1 - 0.5) * r.h);
        let m = self.turn;
        (
            r.x + r.w / 2.0 + m[0] * l.0 + m[1] * l.1,
            r.y + r.h / 2.0 + m[2] * l.0 + m[3] * l.1,
        )
    }
    /// Screen point to the canvas; `None` if the rectangle is empty.
    pub fn to_canvas(self, s: (f64, f64), size: (f64, f64)) -> Option<(f64, f64)> {
        let r = self.rect;
        if r.w <= 0.0 || r.h <= 0.0 {
            return None;
        }
        if !self.turned() {
            return Some(((s.0 - r.x) / r.w * size.0, (s.1 - r.y) / r.h * size.1));
        }
        let d = (s.0 - r.x - r.w / 2.0, s.1 - r.y - r.h / 2.0);
        let m = self.back();
        let l = (m[0] * d.0 + m[2] * d.1, m[1] * d.0 + m[3] * d.1);
        Some(((l.0 / r.w + 0.5) * size.0, (l.1 / r.h + 0.5) * size.1))
    }
    /// Bounding box of the image on screen.
    pub fn bounds(&self) -> Rect {
        if !self.turned() {
            return self.rect;
        }
        let one = (1.0, 1.0);
        let c = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|p| self.to_screen(p, one));
        let (x0, x1) = c
            .iter()
            .fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        let (y0, y1) = c
            .iter()
            .fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

/// A window view that is independent of the target size. Positions are logical points; `quads` are
/// already in target pixels.
pub struct Scene {
    pub shapes: Vec<egui::epaint::ClippedShape>,
    pub fonts: egui::FontDefinitions,
    /// Target pixels per logical point.
    pub points: f32,
    /// Top-left corner of the target (logical).
    pub origin: egui::Vec2,
    pub quads: Vec<(u64, ImageQuad)>,
    /// Rectangles to keep in the target; everything outside is black.
    pub frames: Vec<Rect>,
}

/// Lays out the text in the shapes again at the new scale (same place and color).
fn relay(shape: &mut egui::Shape, fonts: &mut egui::epaint::text::FontsView<'_>) {
    match shape {
        egui::Shape::Vec(v) => v.iter_mut().for_each(|s| relay(s, fonts)),
        egui::Shape::Text(t) => t.galley = fonts.layout_job((*t.galley.job).clone()),
        _ => {}
    }
}

/// A read-back in progress. The memory reservation lives until reading and encoding have finished.
pub struct Grab {
    buffer: wgpu::Buffer,
    pub size: (u32, u32),
    row: u32,
    bgr: bool,
    state: Arc<std::sync::atomic::AtomicU8>,
    device: wgpu::Device,
    _charge: Reservation,
}

impl Grab {
    /// Polls without waiting: `None` in progress, `Some(false)` could not be read.
    pub fn ready(&self) -> Option<bool> {
        let _ = self.device.poll(wgpu::PollType::Poll);
        match self.state.load(std::sync::atomic::Ordering::Acquire) {
            0 => None,
            s => Some(s == 1),
        }
    }

    /// RGB rows (on a worker thread); black outside `frames`.
    pub fn rgb(&self, frames: &[Rect]) -> Result<Vec<u8>, String> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let data = self
            .buffer
            .get_mapped_range(..)
            .map_err(|e| e.to_string())?;
        let clamp = |v: f64, max: usize| (v.round().max(0.0) as usize).min(max);
        let mut out = vec![0u8; w * h * 3];
        for f in frames {
            let (x0, x1) = (clamp(f.x, w), clamp(f.x + f.w, w));
            for y in clamp(f.y, h)..clamp(f.y + f.h, h) {
                let line = y * self.row as usize;
                for x in x0..x1 {
                    let p = &data[line + x * 4..line + x * 4 + 3];
                    let d = (y * w + x) * 3;
                    if self.bgr {
                        out[d..d + 3].copy_from_slice(&[p[2], p[1], p[0]]);
                    } else {
                        out[d..d + 3].copy_from_slice(p);
                    }
                }
            }
        }
        Ok(out)
    }
}

pub enum Presented {
    Yes,
    /// The surface was reconfigured; a repaint must be requested.
    Retry,
    /// Occluded: an event arrives when it becomes visible, and it is drawn then.
    Skipped,
    /// The surface did not deliver a frame in time; the caller retries a limited number of times.
    TimedOut,
}

impl Presenter {
    pub fn new(
        ready: Ready,
        instance: Option<wgpu::Instance>,
        manager: Arc<ResourceManager>,
        size: (u32, u32),
    ) -> Result<(Self, WgpuTransport), String> {
        let Ready {
            adapter,
            device,
            queue,
            transport,
            surface,
            info,
            ..
        } = ready;
        let (config, [pipeline, color, rgb], egui) =
            Self::pipeline(&device, &adapter, &surface, size)?;
        let lost = transport.lost_flag();
        Ok((
            Self {
                adapter,
                instance,
                device,
                queue,
                surface,
                config,
                pipeline,
                color,
                rgb,
                egui,
                manager,
                images: Default::default(),
                counters: Counters::default(),
                ui_sizes: Default::default(),
                info,
                trace: Trace::default(),
                frame_id: 0,
                draw_ui: true,
                draw_image: true,
                keep: false,
                kept: Vec::new(),
                reupload: false,
                inject_timeouts: 0,
                configured: false,
                fail_configures: 0,
                fail_uploads: 0,
                upload_failed: false,
                last_present: (0, 0),
                lost,
            },
            transport,
        ))
    }

    /// Presenter of the second window: the SAME device and queue, its own surface, pipeline and
    /// egui renderer.
    pub fn sibling(
        &self,
        window: Arc<winit::window::Window>,
        size: (u32, u32),
    ) -> Result<Self, String> {
        let instance = self.instance.as_ref().ok_or("no graphics instance")?;
        let surface = instance
            .create_surface(window)
            .map_err(|e| format!("second surface: {e}"))?;
        if !self.adapter.is_surface_supported(&surface) {
            return Err("a second surface is not supported on this adapter".into());
        }
        let (config, [pipeline, color, rgb], egui) =
            Self::pipeline(&self.device, &self.adapter, &surface, size)?;
        Ok(Self {
            adapter: self.adapter.clone(),
            instance: self.instance.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
            surface,
            config,
            pipeline,
            color,
            rgb,
            egui,
            manager: self.manager.clone(),
            images: Default::default(),
            counters: Counters::default(),
            ui_sizes: Default::default(),
            info: self.info.clone(),
            trace: Trace::default(),
            frame_id: 0,
            draw_ui: true,
            draw_image: true,
            keep: false,
            kept: Vec::new(),
            reupload: false,
            inject_timeouts: 0,
            configured: false,
            fail_configures: self.fail_configures,
            fail_uploads: 0,
            upload_failed: false,
            last_present: (0, 0),
            lost: self.lost.clone(),
        })
    }

    fn pipeline(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        surface: &wgpu::Surface<'static>,
        size: (u32, u32),
    ) -> Result<
        (
            wgpu::SurfaceConfiguration,
            [wgpu::RenderPipeline; 3],
            egui_wgpu::Renderer,
        ),
        String,
    > {
        let mut config = surface
            .get_default_config(adapter, size.0.max(1), size.1.max(1))
            .ok_or("the surface could not be configured")?;
        let formats = surface.get_capabilities(adapter).formats;
        // An 8-bit format that is NOT sRGB is preferred so that the gray code is written unchanged.
        if let Some(f) = formats.iter().copied().find(|f| {
            matches!(
                f,
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
            )
        }) {
            config.format = f;
        }
        config.present_mode = wgpu::PresentMode::AutoVsync;
        config.desired_maximum_frame_latency = 1;

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewer-image"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let build = |entry| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("viewer-image"),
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
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(config.format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines = [build("fs"), build("fs_color"), build("fs_rgb")];
        let egui = egui_wgpu::Renderer::new(device, config.format, Default::default());
        Ok((config, pipelines, egui))
    }

    /// With a zero size (minimized) no surface is configured. A size the surface already has
    /// configures nothing again; a lost or outdated surface is configured again in `present`,
    /// whatever its size.
    pub fn resize(&mut self, width: u32, height: u32) {
        let max = self.device.limits().max_texture_dimension_2d;
        let (width, height) = (width.min(max), height.min(max));
        if width > 0 && height > 0 && (width, height) != (self.config.width, self.config.height) {
            self.config.width = width;
            self.config.height = height;
            self.configure();
        }
    }

    pub fn clear_image(&mut self, pane: u64) {
        self.images.remove(&pane);
    }

    pub fn set_image(
        &mut self,
        pane: u64,
        pixels: Pixels,
        columns: u32,
        rows: u32,
    ) -> Result<(), String> {
        let mut image = self.images.remove(&pane).unwrap_or_default();
        let (texture, gpu) = match pixels {
            Pixels::Gpu(frame) => {
                self.counters.gpu_frames += 1;
                image.upload = None;
                (frame.wgpu_texture().clone(), Some(frame))
            }
            Pixels::Cpu(frame) => {
                let lean_render::RenderedPixels::Gray8(bytes) = &frame.pixels else {
                    return Err("presentation accepts Gray8 only".into());
                };
                (
                    self.upload_gray8(&mut image.upload, bytes.as_slice(), columns, rows)?,
                    None,
                )
            }
            // The temporary RGBA8 buffer is uploaded and dropped here (no permanent CPU copy).
            Pixels::Color(rgba) => {
                let texture = self.upload(
                    &mut image.upload,
                    rgba.as_slice(),
                    columns,
                    rows,
                    wgpu::TextureFormat::Rgba8Unorm,
                )?;
                self.bind_color(&mut image, &texture, Kind::Rgb);
                self.images.insert(pane, image);
                return Ok(());
            }
        };
        self.bind(&mut image, &texture, gpu);
        self.images.insert(pane, image);
        Ok(())
    }

    /// MPR: a ready Gray8 byte array (windowed on the CPU); a single texture per pane is reused.
    pub fn set_gray8(
        &mut self,
        pane: u64,
        bytes: &[u8],
        columns: u32,
        rows: u32,
    ) -> Result<(), String> {
        if bytes.len() as u64 != u64::from(columns) * u64::from(rows) {
            return Err("the Gray8 size does not match".into());
        }
        let mut image = self.images.remove(&pane).unwrap_or_default();
        let texture = match self.upload_gray8(&mut image.upload, bytes, columns, rows) {
            Ok(t) => t,
            Err(e) => {
                self.images.insert(pane, image);
                return Err(e);
            }
        };
        self.bind(&mut image, &texture, None);
        self.images.insert(pane, image);
        Ok(())
    }

    /// 12H: a finished RGBA picture computed on the processor (alpha 255).
    pub fn set_rgba8(
        &mut self,
        pane: u64,
        bytes: &[u8],
        columns: u32,
        rows: u32,
    ) -> Result<(), String> {
        if bytes.len() as u64 != u64::from(columns) * u64::from(rows) * 4 {
            return Err("the RGBA8 size does not match".into());
        }
        let mut image = self.images.remove(&pane).unwrap_or_default();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = match self.upload(&mut image.upload, bytes, columns, rows, format) {
            Ok(t) => t,
            Err(e) => {
                self.images.insert(pane, image);
                return Err(e);
            }
        };
        self.bind_color(&mut image, &texture, Kind::Rgb);
        self.images.insert(pane, image);
        Ok(())
    }

    /// Replaces some columns and rows of an image that [`Self::set_rgba8`] put there.
    pub fn set_rgba8_part(
        &mut self,
        pane: u64,
        bytes: &[u8],
        at: [u32; 2],
        size: [u32; 2],
    ) -> Result<(), String> {
        let upload = (self.images.get(&pane))
            .and_then(|i| i.upload.as_ref())
            .filter(|u| u.format == wgpu::TextureFormat::Rgba8Unorm)
            .ok_or("no image to change")?;
        let fits = at[0] + size[0] <= upload.size.0 && at[1] + size[1] <= upload.size.1;
        if !fits || bytes.len() as u64 != u64::from(size[0]) * u64::from(size[1]) * 4 {
            return Err("the changed part does not fit the image".into());
        }
        let mut place = upload.texture.as_image_copy();
        (place.origin.x, place.origin.y) = (at[0], at[1]);
        self.queue.write_texture(
            place,
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        self.counters.cpu_uploads += 1;
        self.counters.cpu_upload_bytes += bytes.len() as u64;
        Ok(())
    }

    /// Number of panes with a texture (MPR leak check).
    pub fn image_textures(&self) -> usize {
        self.images.values().filter(|i| i.upload.is_some()).count()
    }

    fn bind(
        &self,
        image: &mut PaneImage,
        texture: &wgpu::Texture,
        gpu: Option<Arc<lean_gpu::GpuFrame<wgpu::Texture>>>,
    ) {
        let uniform = image_uniform(&self.device, &mut image.uniform);
        let view = texture.create_view(&Default::default());
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        image.shown = Some(Shown {
            bind,
            _gpu: gpu,
            kind: Kind::Gray,
        });
    }

    /// An RGBA texture that already lives on this device; nothing is copied.
    pub fn set_texture(&mut self, pane: u64, texture: &wgpu::Texture) {
        let mut image = self.images.remove(&pane).unwrap_or_default();
        image.upload = None;
        self.bind_color(&mut image, texture, Kind::Color3d);
        self.images.insert(pane, image);
    }

    fn bind_color(&self, image: &mut PaneImage, texture: &wgpu::Texture, kind: Kind) {
        let uniform = image_uniform(&self.device, &mut image.uniform);
        let view = texture.create_view(&Default::default());
        let pipeline = if kind == Kind::Rgb {
            &self.rgb
        } else {
            &self.color
        };
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        image.shown = Some(Shown {
            bind,
            _gpu: None,
            kind,
        });
    }

    fn upload_gray8(
        &mut self,
        upload: &mut Option<Upload>,
        bytes: &[u8],
        columns: u32,
        rows: u32,
    ) -> Result<wgpu::Texture, String> {
        self.upload(upload, bytes, columns, rows, wgpu::TextureFormat::R8Uint)
    }

    /// Texture of the pane: recreated when size or format changes; the budget is taken BEFORE the
    /// texture.
    fn upload(
        &mut self,
        upload: &mut Option<Upload>,
        bytes: &[u8],
        columns: u32,
        rows: u32,
        format: wgpu::TextureFormat,
    ) -> Result<wgpu::Texture, String> {
        let done = self.try_upload(upload, bytes, columns, rows, format);
        self.upload_failed = done.is_err();
        done
    }

    fn try_upload(
        &mut self,
        upload: &mut Option<Upload>,
        bytes: &[u8],
        columns: u32,
        rows: u32,
        format: wgpu::TextureFormat,
    ) -> Result<wgpu::Texture, String> {
        let bpp: u32 = if format == wgpu::TextureFormat::R8Uint {
            1
        } else {
            4
        };
        let row = columns.checked_mul(bpp).ok_or("the image row overflows")?;
        if bytes.len() as u64 != u64::from(row) * u64::from(rows) {
            return Err("the texture size does not match".into());
        }
        if self.fail_uploads > 0 {
            self.fail_uploads -= 1;
            return Err("test: upload error".into());
        }
        let max = self.device.limits().max_texture_dimension_2d;
        if columns > max || rows > max {
            return Err(format!(
                "the image {columns}×{rows} exceeds the device limit ({max})"
            ));
        }
        if upload
            .as_ref()
            .is_none_or(|u| u.size != (columns, rows) || u.format != format)
        {
            *upload = None;
            let charge = self
                .manager
                .try_reserve(ResourceRequest::new(
                    ResourceClass::GpuTransfer,
                    ResourcePriority::Interactive,
                    ByteCount::new(u64::from(row) * u64::from(rows)),
                ))
                .map_err(|e| format!("image texture budget: {e:?}"))?;
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer-cpu-frame"),
                size: wgpu::Extent3d {
                    width: columns,
                    height: rows,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            *upload = Some(Upload {
                texture,
                size: (columns, rows),
                format,
                _charge: charge,
            });
        }
        let texture = upload
            .as_ref()
            .map(|u| u.texture.clone())
            .ok_or("no texture")?;
        self.queue.write_texture(
            texture.as_image_copy(),
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
            texture.size(),
        );
        if self.keep {
            self.kept.clear();
            self.kept.extend_from_slice(bytes);
        }
        self.counters.cpu_uploads += 1;
        self.counters.cpu_upload_bytes += bytes.len() as u64;
        Ok(texture)
    }

    fn update_ui_textures(&mut self, delta: &mut egui::TexturesDelta) {
        for (id, images) in delta.set.drain() {
            for image in images {
                self.egui
                    .update_texture(&self.device, &self.queue, id, &image);
                if image.pos.is_none() {
                    let [w, h] = image.image.resolution();
                    self.ui_sizes.insert(id, (w * h * 4) as u64);
                }
            }
        }
        self.counters.ui_texture_bytes = self.ui_sizes.values().sum();
    }

    fn encode(
        &mut self,
        target: &wgpu::TextureView,
        paint: &UiPaint,
        images: &[(u64, ImageQuad)],
        size: (u32, u32),
    ) -> wgpu::CommandBuffer {
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [size.0, size.1],
            pixels_per_point: paint.pixels_per_point,
        };
        for &(pane, q) in images {
            let Some(uniform) = self.images.get(&pane).and_then(|i| i.uniform.as_ref()) else {
                continue;
            };
            let r = q.rect;
            let mut data = Vec::with_capacity(80);
            for v in [
                r.x as f32,
                r.y as f32,
                r.w as f32,
                r.h as f32,
                q.clip.x as f32,
                q.clip.y as f32,
                q.clip.w as f32,
                q.clip.h as f32,
                size.0 as f32,
                size.1 as f32,
                0.0,
                0.0,
            ] {
                data.extend_from_slice(&v.to_le_bytes());
            }
            for v in [
                u32::from(q.smooth),
                u32::from(self.config.format.is_srgb()),
                0,
                0,
            ] {
                data.extend_from_slice(&v.to_le_bytes());
            }
            for v in q.back() {
                data.extend_from_slice(&(v as f32).to_le_bytes());
            }
            self.queue.write_buffer(uniform, 0, &data);
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let extra = self.egui.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &paint.jobs,
            &screen,
        );
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("viewer"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            // The panel background is the clear color: large egui fills are
                            // expensive on a software adapter.
                            load: wgpu::LoadOp::Clear(clear_color(self.config.format)),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            if self.draw_image {
                for (pane, _) in images {
                    if let Some(shown) = self.images.get(pane).and_then(|i| i.shown.as_ref()) {
                        pass.set_pipeline(match shown.kind {
                            Kind::Gray => &self.pipeline,
                            Kind::Color3d => &self.color,
                            Kind::Rgb => &self.rgb,
                        });
                        pass.set_bind_group(0, &shown.bind, &[]);
                        pass.draw(0..6, 0..1);
                    }
                }
            }
            if self.draw_ui {
                self.egui.render(&mut pass, &paint.jobs, &screen);
            }
        }
        if !extra.is_empty() {
            self.queue.submit(extra);
        }
        encoder.finish()
    }

    /// EXPERIMENT: present without waiting for VSync; only with `--bench`.
    pub fn immediate(&mut self) {
        self.config.present_mode = wgpu::PresentMode::AutoNoVsync;
        self.configure();
    }

    /// Gives the surface its configuration; `false` if it was not taken. That was seen
    /// now and then on a busy computer. wgpu reports it only through the error scopes.
    fn configure(&mut self) -> bool {
        self.counters.configures += 1;
        if self.fail_configures > 0 {
            self.fail_configures -= 1;
            self.configured = false;
            return false;
        }
        let scopes = [
            wgpu::ErrorFilter::OutOfMemory,
            wgpu::ErrorFilter::Internal,
            wgpu::ErrorFilter::Validation,
        ]
        .map(|f| self.device.push_error_scope(f));
        self.surface.configure(&self.device, &self.config);
        self.configured = true;
        // The scopes are a stack: the last one opened is closed first.
        for scope in scopes.into_iter().rev() {
            if let Some(e) = block_on(scope.pop()) {
                eprintln!("the surface was not configured: {e}");
                self.configured = false;
            }
        }
        self.configured
    }

    /// TEST: simulates a device loss (the real recovery path runs).
    #[doc(hidden)]
    pub fn test_mark_lost(&self) {
        self.lost.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Diagnostics: waits for submitted GPU work.
    pub fn wait_idle(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// 12H.2: waits until the frames given so far are drawn, at most `limit`. Only before the
    /// window is shown for the first time: a software adapter needs long for its first frame, and
    /// a window shown before that is white.
    ///
    /// Not `PollType::Wait` with a timeout: in wgpu-core 30.0.2 that call can panic when its time
    /// runs out while another thread polls the same device, and the decode worker does
    /// (`WgpuTransport::settle` in `lean-gpu`, which waits in the same way).
    pub fn settle(&self, limit: std::time::Duration) {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        self.queue.on_submitted_work_done(move || {
            flag.store(true, std::sync::atomic::Ordering::Release);
        });
        let until = std::time::Instant::now() + limit;
        loop {
            let _ = self.device.poll(wgpu::PollType::Poll);
            if done.load(std::sync::atomic::Ordering::Acquire)
                || self.lost.load(std::sync::atomic::Ordering::Acquire)
                || std::time::Instant::now() >= until
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }

    /// 12H.2: the compositor keeps the last frame of this surface whole, also the part that was
    /// beyond the edge of the screen. True for Direct3D 12, whose surfaces are always of the flip
    /// kind; not assumed for the others.
    pub fn keeps_frame(&self) -> bool {
        self.info.backend == "Dx12"
    }

    /// Takes a closing window apart. On Vulkan every surface that is destroyed and created again
    /// leaves dedicated memory behind (also without the application, `examples/surface_life.rs`):
    /// the window is hidden, blank, and used again. Elsewhere it is destroyed.
    ///
    /// Never kept: a presenter whose last upload failed or whose device is gone, because the next
    /// window would start inside the same failure; and one that could not show an empty frame,
    /// because the old series would be seen when it opens again.
    pub fn park(
        mut self,
        window: Arc<winit::window::Window>,
        title: &str,
    ) -> Option<(Arc<winit::window::Window>, Self)> {
        if self.info.backend != "Vulkan" || self.lost() || self.upload_failed {
            return None;
        }
        self.images.clear();
        let mut blank = UiPaint {
            jobs: Vec::new(),
            textures: Default::default(),
            pixels_per_point: window.scale_factor() as f32,
        };
        let cleared = matches!(self.present(&mut blank, &[]), Presented::Yes);
        window.set_visible(false);
        cleared.then(|| {
            window.set_title(title);
            (window, self)
        })
    }

    pub fn lost(&self) -> bool {
        // The loss callback runs during polling; it does not block.
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.lost.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn present(&mut self, paint: &mut UiPaint, images: &[(u64, ImageQuad)]) -> Presented {
        self.update_ui_textures(&mut paint.textures);
        let id = self.frame_id;
        if self.reupload
            && let Some(u) = images
                .first()
                .and_then(|(pane, _)| self.images.get(pane))
                .and_then(|i| i.upload.as_ref())
        {
            self.queue.write_texture(
                u.texture.as_image_copy(),
                &self.kept,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(u.size.0),
                    rows_per_image: None,
                },
                u.texture.size(),
            );
        }
        self.trace.mark("acquire", id, 0);
        let acquired = if self.inject_timeouts > 0 {
            self.inject_timeouts -= 1;
            wgpu::CurrentSurfaceTexture::Timeout
        } else if self.configured || self.configure() {
            self.surface.get_current_texture()
        } else {
            // The caller asks again, later each time.
            wgpu::CurrentSurfaceTexture::Timeout
        };
        self.trace.mark("acquired", id, 0);
        let result = match acquired {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                let view = t.texture.create_view(&Default::default());
                let size = (self.config.width, self.config.height);
                let commands = self.encode(&view, paint, images, size);
                self.trace.mark("encoded", id, 0);
                self.queue.submit([commands]);
                self.trace.mark("submitted", id, 0);
                self.queue.present(t);
                self.trace.mark("presented", id, 0);
                self.last_present = (images.len(), paint.jobs.len());
                self.counters.presents += 1;
                Presented::Yes
            }
            wgpu::CurrentSurfaceTexture::Timeout => Presented::TimedOut,
            wgpu::CurrentSurfaceTexture::Occluded => Presented::Skipped,
            _ => {
                self.configure();
                Presented::Retry
            }
        };
        for id in paint.textures.free.drain() {
            self.egui.free_texture(&id);
            self.ui_sizes.remove(&id);
        }
        result
    }

    /// The longest edge this device can draw in one pass.
    pub fn longest_edge(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    /// Draws the scene at the target size into a texture that is independent of the window and
    /// starts the read-back. The image is sampled from its source, and text and drawings are laid
    /// out again at the target scale; the screen is not enlarged. The UI does not wait: the result
    /// is polled with [`Grab::ready`]. Memory is reserved first.
    pub fn shoot(&mut self, scene: Scene, size: (u32, u32)) -> Result<Grab, String> {
        let (w, h) = size;
        let most = self.longest_edge();
        if w.max(h) > most {
            return Err(format!(
                "this graphics card can draw a long edge of at most {most} pixels; choose a \
                 smaller size"
            ));
        }
        let pixels = u64::from(w) * u64::from(h);
        let row = (w * 4).div_ceil(256) * 256;
        // The read-back buffer and the encoding (RGB rows and PNG output) are reserved together.
        let charge = self
            .manager
            .try_reserve(ResourceRequest::new(
                ResourceClass::GpuTransfer,
                ResourcePriority::Interactive,
                ByteCount::new(u64::from(row) * u64::from(h) + pixels * 6),
            ))
            .map_err(|_| {
                format!(
                    "memory for {w}×{h} pixels could not be reserved; choose a smaller size or \
                     close open windows"
                )
            })?;
        let Scene {
            shapes,
            fonts,
            points,
            origin,
            quads,
            ..
        } = scene;
        let (paint, mut own) = self.lay_out(shapes, fonts, points, origin);
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("png"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("png-read"),
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        if block_on(oom.pop()).is_some() {
            return Err(format!(
                "graphics card memory was not enough for {w}×{h} pixels; choose a smaller size"
            ));
        }
        let view = target.create_view(&Default::default());
        std::mem::swap(&mut self.egui, &mut own);
        let draw = self.encode(&view, &paint, &quads, size);
        std::mem::swap(&mut self.egui, &mut own);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        self.queue.submit([draw, encoder.finish()]);
        let state = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let done = state.clone();
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            done.store(
                if r.is_ok() { 1 } else { 2 },
                std::sync::atomic::Ordering::Release,
            );
        });
        Ok(Grab {
            buffer,
            size,
            row,
            bgr: matches!(
                self.config.format,
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
            ),
            state,
            device: self.device.clone(),
            _charge: charge,
        })
    }

    /// Lays out the text again at scale `points` and sets up a single-use egui renderer: the
    /// window's font atlas and renderer do not change.
    fn lay_out(
        &self,
        shapes: Vec<egui::epaint::ClippedShape>,
        fonts: egui::FontDefinitions,
        points: f32,
        origin: egui::Vec2,
    ) -> (UiPaint, egui_wgpu::Renderer) {
        let options = egui::epaint::TextOptions {
            max_texture_side: self.longest_edge() as usize,
            ..Default::default()
        };
        let mut fonts = egui::epaint::text::Fonts::new(options, fonts);
        let shapes: Vec<_> = {
            let mut view = fonts.with_pixels_per_point(points);
            shapes
                .into_iter()
                .map(|mut c| {
                    relay(&mut c.shape, &mut view);
                    c.shape.translate(-origin);
                    c.clip_rect = c.clip_rect.translate(-origin);
                    c
                })
                .collect()
        };
        let atlas = fonts.texture_atlas();
        let jobs = egui::epaint::Tessellator::new(
            points,
            Default::default(),
            atlas.resolution(),
            atlas.prepared_discs(),
        )
        .tessellate_shapes(shapes);
        let mut own =
            egui_wgpu::Renderer::new(&self.device, self.config.format, Default::default());
        let image =
            egui::epaint::ImageDelta::full(atlas.image().clone(), egui::TextureOptions::LINEAR);
        own.update_texture(
            &self.device,
            &self.queue,
            egui::TextureId::default(),
            &image,
        );
        let paint = UiPaint {
            jobs,
            textures: Default::default(),
            pixels_per_point: points,
        };
        (paint, own)
    }

    /// Applies only the texture deltas (so that the window's atlas is not left incomplete after a
    /// capture pass).
    pub fn take_textures(&mut self, mut textures: egui::TexturesDelta) {
        self.update_ui_textures(&mut textures);
        for id in textures.free.drain() {
            self.egui.free_texture(&id);
            self.ui_sizes.remove(&id);
        }
    }

    /// TEST: draws the same composition to an intermediate target in the surface format and reads
    /// it as RGBA (NOT a screen capture). Waits; never called during normal presentation.
    pub fn capture(
        &mut self,
        paint: &mut UiPaint,
        images: &[(u64, ImageQuad)],
    ) -> Result<(u32, u32, Vec<u8>), String> {
        self.capture_inner(paint, images)
    }

    fn capture_inner(
        &mut self,
        paint: &mut UiPaint,
        images: &[(u64, ImageQuad)],
    ) -> Result<(u32, u32, Vec<u8>), String> {
        self.update_ui_textures(&mut paint.textures);
        let (w, h) = (self.config.width, self.config.height);
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewer-capture"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let draw = self.encode(&view, paint, images, (w, h));
        let row = (w * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewer-capture-read"),
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        self.queue.submit([draw, encoder.finish()]);
        buffer.map_async(wgpu::MapMode::Read, .., |_| {});
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        let data = buffer.get_mapped_range(..).map_err(|e| e.to_string())?;
        let bgr = matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let start = (y * row) as usize;
            for px in data[start..start + (w * 4) as usize].as_chunks::<4>().0 {
                if bgr {
                    out.extend_from_slice(&[px[2], px[1], px[0], 255]);
                } else {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
        }
        drop(data);
        buffer.unmap();
        Ok((w, h, out))
    }
}
