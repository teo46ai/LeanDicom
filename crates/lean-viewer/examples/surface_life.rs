//! Experiment: the winit + wgpu window and surface life cycle WITHOUT any application code. Opens a
//! second window that shares the device N times, presents one frame and closes it. Measured with
//! `tools/09g1/sample.ps1 -Exe`.
//!
//! Mode (`LIFE_MODE`): `window` (a new window and surface every cycle), `surface` (the window
//! stays, the surface is recreated), `keep` (window and surface stay, only presentation).
//! Presentation backend: `--present dx12|vulkan`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

const POINTS: [u32; 10] = [0, 1, 2, 5, 10, 25, 50, 100, 250, 500];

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

struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    _main: Arc<Window>,
}

struct App {
    backend: wgpu::Backends,
    mode: String,
    dir: PathBuf,
    cycles: u32,
    done: u32,
    seq: u32,
    pending: Option<(u32, Instant)>,
    gpu: Option<Gpu>,
    window: Option<Arc<Window>>,
    surface: Option<wgpu::Surface<'static>>,
}

fn window(el: &ActiveEventLoop, title: &str) -> Arc<Window> {
    let a = Window::default_attributes()
        .with_title(title)
        .with_inner_size(LogicalSize::new(1120.0, 700.0));
    Arc::new(el.create_window(a).expect("pencere"))
}

impl App {
    fn checkpoint(&mut self, label: &str) {
        self.seq += 1;
        let line = format!(
            "{{\"seq\":{},\"senaryo\":\"surface-{}\",\"etiket\":\"{label}\",\"dongu\":{},\"rezerve_bayt\":0,\"yasayan_hacim\":0}}",
            self.seq, self.mode, self.done
        );
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = std::fs::write(self.dir.join(format!("cp_{}.ready", self.seq)), line);
        self.pending = Some((self.seq, Instant::now()));
    }

    fn present(&mut self) {
        let (Some(g), Some(w)) = (&self.gpu, &self.window) else {
            return;
        };
        if self.surface.is_none() {
            let s = g.instance.create_surface(w.clone()).expect("surface");
            let size = w.inner_size();
            let config = s
                .get_default_config(&g.adapter, size.width.max(1), size.height.max(1))
                .expect("configuration");
            s.configure(&g.device, &config);
            self.surface = Some(s);
        }
        let Some(surface) = &self.surface else { return };
        if let wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) = surface.get_current_texture()
        {
            let view = frame.texture.create_view(&Default::default());
            let mut enc = g.device.create_command_encoder(&Default::default());
            drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLUE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            }));
            g.queue.submit([enc.finish()]);
            g.queue.present(frame);
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let main = window(el, "surface_life main");
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = self.backend;
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(main.clone()).expect("main surface");
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .expect("adapter");
        let (device, queue) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("device");
        drop(surface);
        self.gpu = Some(Gpu {
            instance,
            adapter,
            device,
            queue,
            _main: main,
        });
        self.checkpoint("once");
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::CloseRequested) {
            el.exit();
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        el.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(5),
        ));
        if let Some((seq, at)) = self.pending {
            if !self.dir.join(format!("cp_{seq}.ack")).exists() && at.elapsed().as_secs() < 5 {
                return;
            }
            self.pending = None;
        }
        if self.gpu.is_none() {
            return;
        }
        if self.done >= self.cycles {
            el.exit();
            return;
        }
        if self.window.is_none() {
            self.window = Some(window(el, "surface_life ikinci"));
        }
        self.present();
        self.done += 1;
        if self.mode != "keep" {
            self.surface = None;
        }
        if self.mode == "window" {
            self.window = None;
        }
        if let Some(g) = &self.gpu {
            let _ = g.device.poll(wgpu::PollType::wait_indefinitely());
        }
        if POINTS.contains(&self.done) || self.done == self.cycles {
            self.checkpoint("kapali");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let backend = match get("--present").as_deref() {
        Some("vulkan") => wgpu::Backends::VULKAN,
        _ => wgpu::Backends::DX12,
    };
    let mut app = App {
        backend,
        mode: std::env::var("LIFE_MODE").unwrap_or_else(|_| "window".into()),
        dir: get("--mpr-life-dir").unwrap_or_else(|| ".".into()).into(),
        cycles: get("--mpr-cycles")
            .and_then(|v| v.parse().ok())
            .unwrap_or(100),
        done: 0,
        seq: 0,
        pending: None,
        gpu: None,
        window: None,
        surface: None,
    };
    EventLoop::new()
        .expect("event loop")
        .run_app(&mut app)
        .expect("run");
}
