//! 12F Cinematic Render: its own window beside the classic 3D page, on the same volume provider and
//! the same resident GPU texture. `view` owns the picture and its schedule, `panel` the controls,
//! this module the window and its events. It never touches the settings of the classic 3D page.

pub mod check;
mod cube;
pub(crate) mod panel;
pub mod phantom;
#[cfg(feature = "projection")]
pub mod study;
pub mod view;

/// The renderer, or without the `projection` feature a stand-in that reports failure.
pub mod engine {
    #[cfg(feature = "projection")]
    pub use lean_gpu::cinematic::{CineRenderer, MAX_SIDE, Pipelines, Still, Tile};
    #[cfg(feature = "projection")]
    pub use lean_gpu::dvr::DvrVolume;

    #[cfg(not(feature = "projection"))]
    pub use super::absent::*;
}

#[cfg(not(feature = "projection"))]
mod absent;

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_gpu::{GpuCache, WgpuTransport};
use lean_series_volume::{Progress, RequestError, SeriesRef, Ticket, VolumeProvider};
use lean_volume::Volume;
use lean_volume::cinematic::Look;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::app::Ev;
use crate::gpu::{IDENTITY, ImageQuad, Presented, Presenter, UiPaint};
use crate::input;
use crate::job::Backoff;
use crate::saving;
use crate::slab::state::{InputModifiers, PointerButton, SeriesKind};
use crate::slab::{DoubleClick, MIN_SIZE, Want, series_kind};
use crate::view::Rect as PhysRect;
use engine::Pipelines;
use view::{CineView, Settings};

pub const NAME: &str = "Cinematic Render";
pub const TITLE: &str = "LeanDicom — Cinematic Render";
/// How often a running batch is asked about; no frame is drawn for the question.
const ASK: Duration = Duration::from_millis(2);

#[derive(Default)]
pub struct Hub {
    pub want: Option<Want>,
    pub window: Option<Box<CineWindow>>,
    parked: Option<(Arc<Window>, Presenter)>,
    gpu: Option<Arc<GpuCache<WgpuTransport>>>,
    /// Compiled once per device: a second opening does not wait for the shaders.
    pipes: Option<Arc<Pipelines>>,
    pub opens: u64,
    pub closes: u64,
    pub last_error: String,
    pub shots: Vec<saving::Shot>,
    pub lost_save: Option<String>,
}

impl Hub {
    pub fn restyle(&mut self) {
        if let Some(w) = self.window.as_mut() {
            crate::theme::install(&w.ctx);
            w.window.request_redraw();
        }
    }

    pub fn set_gpu(&mut self, cache: Option<Arc<GpuCache<WgpuTransport>>>) {
        self.gpu = cache;
        self.pipes = None;
    }

    /// Another opening does not have to compile (checks).
    pub fn warm(&self) -> bool {
        self.pipes.is_some()
    }

    pub fn close(&mut self) {
        self.want = None;
        let Some(mut w) = self.window.take() else {
            return;
        };
        self.closes += 1;
        // A picture still being computed goes with its window; the user is told.
        if w.save.pending.is_some() {
            self.lost_save = Some("The Cinematic Render window was closed".into());
        }
        self.shots.extend(w.save.shot.take().map(|s| *s));
        if let Some(r) = w.view.as_ref().and_then(CineView::renderer) {
            self.pipes = Some(r.pipelines());
        }
        // The last references to a large volume are not dropped on the interface thread.
        lean_mpr::reaper::dispose((w.volume.take(), w.view.take()));
        // Same rule as the other windows (09G.2): a Vulkan surface is kept hidden and blank.
        if w.presenter.info.backend == "Vulkan" && !w.presenter.lost() {
            let CineWindow {
                window,
                mut presenter,
                ..
            } = *w;
            presenter.clear_image(0);
            let mut blank = UiPaint {
                jobs: Vec::new(),
                textures: Default::default(),
                pixels_per_point: window.scale_factor() as f32,
            };
            let cleared = matches!(presenter.present(&mut blank, &[]), Presented::Yes);
            window.set_visible(false);
            if cleared {
                window.set_title(TITLE);
                self.parked = Some((window, presenter));
            }
        }
    }

    pub fn is_parked(&self, id: WindowId) -> bool {
        self.parked.as_ref().is_some_and(|(w, _)| w.id() == id)
    }

    pub fn discard_parked(&mut self) {
        self.parked = None;
    }

    pub fn close_study(&mut self, indexes: &[u64]) {
        self.close_series(|k| indexes.is_empty() || indexes.contains(&k.index));
    }

    pub fn close_series(&mut self, own: impl Fn(&SeriesRef) -> bool) {
        if self.window.as_ref().is_some_and(|w| own(&w.series))
            || self.want.as_ref().is_some_and(|w| own(&w.key))
        {
            self.close();
        }
    }

    /// Every window is a new session: nothing of an earlier one can reach it.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        want: Want,
        el: &ActiveEventLoop,
        proxy: EventLoopProxy<Ev>,
        main: &Presenter,
        font: Option<Vec<u8>>,
        provider: &VolumeProvider,
        size: (f64, f64),
        maximized: bool,
    ) -> Result<(), String> {
        self.close();
        let parked = self.parked.take();
        let mut w = CineWindow::open(
            want, parked, el, proxy, main, font, provider, size, maximized,
        )?;
        w.gpu.clone_from(&self.gpu);
        w.pipes.clone_from(&self.pipes);
        w.poll();
        self.opens += 1;
        self.window = Some(w);
        Ok(())
    }
}

pub enum Phase {
    Preparing,
    Ready,
    Failed(String),
}

pub struct CineWindow {
    pub window: Arc<Window>,
    pub(crate) ctx: egui::Context,
    egui: egui_winit::State,
    pub presenter: Presenter,
    pub label: String,
    pub series: SeriesRef,
    pub kind: SeriesKind,
    pub save: saving::Saver,
    pub close_requested: bool,
    ticket: Option<Ticket>,
    pub phase: Phase,
    volume: Option<Arc<Volume>>,
    pub view: Option<CineView>,
    gpu: Option<Arc<GpuCache<WgpuTransport>>>,
    pipes: Option<Arc<Pipelines>>,
    proxy: EventLoopProxy<Ev>,
    /// The display window of the pane it was opened from: scale of the signal look.
    window_values: Option<(f64, f64)>,
    /// The control panel is hidden (P).
    pub bare: bool,
    pub advanced: bool,
    pub page: panel::Page,
    /// Step of the angle buttons in degrees.
    pub step: f64,
    /// Views are stored with light, slab and material.
    pub whole_slots: bool,
    pub cube: bool,
    pub cursor: (f64, f64),
    pub image_area: lean_mpr::view::Rect,
    modifiers: InputModifiers,
    backoff: Backoff,
    repaint_at: Option<Instant>,
    /// A batch or a saved picture is running: ask again then.
    ask_at: Option<Instant>,
    hidden: bool,
    fonts_ok: bool,
    pub presents: u64,
    pub started: Instant,
    pub volume_after: Option<Duration>,
}

impl CineWindow {
    #[allow(clippy::too_many_arguments)]
    fn open(
        want: Want,
        parked: Option<(Arc<Window>, Presenter)>,
        el: &ActiveEventLoop,
        proxy: EventLoopProxy<Ev>,
        main: &Presenter,
        font: Option<Vec<u8>>,
        provider: &VolumeProvider,
        size: (f64, f64),
        maximized: bool,
    ) -> Result<Box<Self>, String> {
        let title = format!("{TITLE} · {}", want.label);
        let (window, presenter) = match parked {
            Some((window, mut presenter)) => {
                window.set_title(&title);
                window.set_visible(true);
                window.focus_window();
                let size = window.inner_size();
                if (presenter.config.width, presenter.config.height) != (size.width, size.height) {
                    presenter.resize(size.width, size.height);
                }
                (window, presenter)
            }
            None => {
                let attributes = Window::default_attributes()
                    .with_title(title)
                    .with_maximized(maximized)
                    .with_inner_size(LogicalSize::new(size.0, size.1))
                    .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1));
                let window = Arc::new(el.create_window(crate::brand::dress(attributes)).map_err(
                    |e| format!("The Cinematic Render window could not be opened: {e}"),
                )?);
                let size = window.inner_size();
                let presenter = main
                    .sibling(window.clone(), (size.width, size.height))
                    .map_err(|e| {
                        format!("The Cinematic Render surface could not be created: {e}")
                    })?;
                (window, presenter)
            }
        };
        let ctx = egui::Context::default();
        let fonts_ok = font.is_some();
        if let Some(font) = font {
            crate::ui::install(&ctx, font);
        }
        let egui = crate::ui::state(&ctx, &window);
        let wake = {
            let proxy = proxy.clone();
            move || {
                let _ = proxy.send_event(Ev::Cinematic);
            }
        };
        let progress: lean_series_volume::ProgressFn = {
            let wake = wake.clone();
            Arc::new(move |_: Progress| wake())
        };
        let done: lean_series_volume::DoneFn = Arc::new(wake);
        let (ticket, phase) =
            match provider.request(&want.index, &want.key, Some(progress), Some(done)) {
                Ok(t) => (Some(t), Phase::Preparing),
                Err(RequestError::Rejected(r)) => (
                    None,
                    Phase::Failed(format!("Cinematic Render is not available: {r}")),
                ),
                Err(RequestError::Closed) => {
                    (None, Phase::Failed("The volume provider is closed.".into()))
                }
            };
        let w = Box::new(Self {
            window,
            ctx,
            egui,
            presenter,
            kind: series_kind(&want.index, &want.key),
            label: want.label,
            series: want.key,
            save: Default::default(),
            close_requested: false,
            ticket,
            phase,
            volume: None,
            view: None,
            gpu: None,
            pipes: None,
            proxy,
            window_values: want.window,
            bare: false,
            advanced: false,
            page: panel::Page::default(),
            step: 5.0,
            whole_slots: false,
            cube: true,
            cursor: (0.0, 0.0),
            image_area: lean_mpr::view::Rect::new(0.0, 0.0, 1.0, 1.0),
            modifiers: InputModifiers::default(),
            backoff: Backoff::default(),
            repaint_at: None,
            ask_at: None,
            hidden: false,
            fonts_ok,
            presents: 0,
            started: Instant::now(),
            volume_after: None,
        });
        w.window.request_redraw();
        Ok(w)
    }

    pub fn verified_hu(&self) -> bool {
        self.kind == SeriesKind::VerifiedHuCt
    }

    pub fn progress(&self) -> Option<Progress> {
        self.ticket.as_ref().map(Ticket::progress)
    }

    pub(crate) fn scale(&self) -> f64 {
        self.window.scale_factor() * f64::from(self.ctx.zoom_factor())
    }

    pub fn redraw(&self) {
        self.window.request_redraw();
    }

    /// Takes the finished volume. Returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        // The upload thread wakes the window through the same event.
        let loading = self
            .view
            .as_ref()
            .is_some_and(|v| v.volume().is_none() && v.failure().is_none());
        if !matches!(self.phase, Phase::Preparing) {
            return loading;
        }
        let Some(outcome) = self.ticket.as_ref().and_then(Ticket::try_take) else {
            return true;
        };
        self.ticket = None;
        match outcome {
            Ok(volume) => self.ready(volume),
            Err(e) => {
                eprintln!("Cinematic volume: {e}");
                self.phase = Phase::Failed(crate::mpr::build_error_text(&e));
            }
        }
        true
    }

    fn ready(&mut self, volume: Arc<Volume>) {
        self.volume_after = Some(self.started.elapsed());
        let Some(cache) = &self.gpu else {
            self.phase = Phase::Failed(
                "Cinematic Render needs a graphics card; no GPU is available in this session. The \
                 classic 3D / MIP / MinIP button can still be used."
                    .into(),
            );
            return;
        };
        // Signal look: relative to the window of the pane.
        let (level, width) = self.window_values.unwrap_or((40.0, 400.0));
        let window = (level - width / 2.0, level + width.max(1e-3) / 2.0);
        let look = if self.verified_hu() {
            Look::General
        } else {
            Look::Signal
        };
        let proxy = self.proxy.clone();
        self.view = Some(CineView::start(
            cache.clone(),
            volume.clone(),
            self.pipes.clone(),
            Settings::of(look, window),
            move || {
                let _ = proxy.send_event(Ev::Cinematic);
            },
        ));
        self.volume = Some(volume);
        self.phase = Phase::Ready;
    }

    pub fn winit_modifiers(&self) -> ModifiersState {
        let mut m = ModifiersState::empty();
        m.set(ModifiersState::CONTROL, self.modifiers.ctrl);
        m.set(ModifiersState::SHIFT, self.modifiers.shift);
        m.set(ModifiersState::ALT, self.modifiers.alt);
        m
    }

    /// Nothing is left to compute and the newest settings are on screen.
    /// For the notes of a stopped window test.
    pub(crate) fn describe(&self) -> String {
        let phase = match &self.phase {
            Phase::Ready => "ready",
            Phase::Failed(_) => "failed",
            _ => "waiting for the volume",
        };
        format!(
            "{phase}, occluded {}, small {:?}, {} presents, samples {:?}, busy {:?}",
            self.hidden,
            self.window.is_minimized(),
            self.presents,
            self.view
                .as_ref()
                .map(|v| (v.samples(), v.target_samples())),
            self.view.as_ref().map(|v| v.due().is_some()),
        )
    }

    pub fn settled(&self) -> bool {
        self.view.as_ref().is_some_and(CineView::settled)
    }

    // --- PNG ---

    /// The view offered to the save dialog: once a picture is on screen. The PNG is computed again
    /// with its own samples, so it does not wait for the window's.
    pub fn save_view(&self) -> Option<saving::View> {
        let v = self.view.as_ref()?;
        v.presented()?;
        if v.failure().is_some() || !v.error.is_empty() {
            return None;
        }
        let b = saving::bounds(&self.save_frames())?;
        Some(saving::View {
            source: "Cinematic Render view",
            scopes: ["Cinematic Render scene".into(), String::new()],
            pixels: [(b.w, b.h); 2],
            lock: self.save_lock(),
            guides: None,
            measures: false,
            most: self.presenter.longest_edge(),
        })
    }

    pub(crate) fn save_lock(&self) -> Vec<(u64, u64)> {
        // While the dialog or the job is open the picture cannot be changed by hand.
        vec![(2, 0)]
    }

    fn save_frames(&self) -> Vec<PhysRect> {
        let r = self.physical_image_area();
        vec![PhysRect {
            x: r.x0,
            y: r.y0,
            w: r.width(),
            h: r.height(),
        }]
    }

    /// Advances an accepted save: starts it, adds a batch when the device is free, and at the end
    /// hands the picture to the common PNG flow.
    fn run_save(&mut self) {
        if self.save.pending.is_none() {
            return;
        }
        let step = self.save_step();
        match step {
            Ok(false) => {}
            Ok(true) => {
                let Some((save, identity)) = self.save.pending.take() else {
                    return;
                };
                match self.shoot(save, identity) {
                    Ok(s) => self.save.shot = Some(Box::new(s)),
                    Err(e) => self.save.note = format!("Save failed: {e}."),
                }
                self.end_save();
            }
            Err(e) => {
                self.save.note = format!("Save failed: {e}.");
                self.save.pending = None;
                self.end_save();
            }
        }
    }

    fn save_step(&mut self) -> Result<bool, String> {
        let (save, _) = self.save.pending.as_ref().ok_or("no save")?;
        let all = saving::bounds(&self.save_frames()).ok_or("the image area is empty")?;
        let (size, _) = save.size.target(all.w, all.h);
        let most = self.presenter.longest_edge();
        if size.0.max(size.1) > most {
            return Err(format!(
                "this graphics card can draw a long edge of at most {most} pixels; choose a \
                 smaller size"
            ));
        }
        let view = self.view.as_mut().ok_or("the image is not ready")?;
        if view.save_progress().is_none() {
            view.save_start(size)?;
        }
        view.save_step()
    }

    fn end_save(&mut self) {
        if let Some(v) = &mut self.view {
            v.save_end();
        }
        self.window.request_redraw();
    }

    /// The user gives up a save that is still being computed: no file is written.
    pub fn cancel_save(&mut self) {
        if self.save.pending.take().is_some() {
            self.save.note = "Save cancelled; no file was written.".into();
            self.end_save();
        }
    }

    pub(crate) fn release(&mut self) {
        self.modifiers = InputModifiers::default();
        if let Some(v) = &mut self.view {
            v.end_gesture();
        }
    }

    fn shoot(&mut self, save: saving::Pending, identity: String) -> Result<saving::Shot, String> {
        let frames = self.save_frames();
        self.save.layers = Some((save.layers, identity));
        let mut input = self.egui.take_egui_input(&self.window);
        input.events.push(egui::Event::PointerGone);
        let ctx = self.ctx.clone();
        let out = ctx.run_ui(input, |root| {
            let _ = panel::ui(self, root);
        });
        self.save.layers = None;
        self.presenter.take_textures(out.textures_delta);
        let picture = self
            .view
            .as_ref()
            .and_then(CineView::save_picture)
            .ok_or("the image is not ready")?;
        self.presenter.set_texture(0, picture);
        let quads = vec![(0, self.quad())];
        let (scene, size) = saving::scene(
            &ctx,
            out.shapes,
            out.pixels_per_point,
            &quads,
            &frames,
            save.size,
        )
        .ok_or("the image area is empty")?;
        let kept = scene.frames.clone();
        let grab = self.presenter.shoot(scene, size)?;
        Ok(saving::Shot::new(
            grab,
            kept,
            save,
            saving::Origin::Cinematic,
        ))
    }

    // --- drawing ---

    pub(crate) fn physical_image_area(&self) -> lean_mpr::view::Rect {
        let k = self.scale();
        let r = self.image_area;
        lean_mpr::view::Rect::new(r.x0 * k, r.y0 * k, r.x1 * k, r.y1 * k)
    }

    fn quad(&self) -> ImageQuad {
        let r = self.physical_image_area();
        let area = PhysRect {
            x: r.x0,
            y: r.y0,
            w: r.width(),
            h: r.height(),
        };
        ImageQuad {
            rect: area,
            clip: area,
            smooth: true,
            turn: IDENTITY,
        }
    }

    fn quads(&self) -> Vec<(u64, ImageQuad)> {
        match self.view.as_ref().and_then(CineView::shown) {
            Some(_) => vec![(0, self.quad())],
            None => Vec::new(),
        }
    }

    /// The newest picture goes to the presenter before the interface is painted: the labels are
    /// those of this picture.
    fn prepare(&mut self) {
        let rect = self.physical_image_area();
        let area = (rect.width().max(1.0) as u32, rect.height().max(1.0) as u32);
        if let Some(v) = &mut self.view
            && let Some(t) = v.frame(area)
        {
            self.presenter.set_texture(0, t);
        }
    }

    fn draw(&mut self) {
        let size = self.window.inner_size();
        // A minimised window adds no samples.
        self.hidden = size.width == 0 || size.height == 0;
        if self.hidden {
            return;
        }
        self.poll();
        self.run_save();
        self.prepare();
        let area = self.image_area;
        let mut acts = Vec::new();
        let mut paint = if self.fonts_ok {
            let input = self.egui.take_egui_input(&self.window);
            let ctx = self.ctx.clone();
            let out = ctx.run_ui(input, |root| acts = panel::ui(self, root));
            self.egui
                .handle_platform_output(&self.window, out.platform_output);
            self.repaint_at = None;
            if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
                if v.repaint_delay.is_zero() {
                    self.window.request_redraw();
                } else {
                    self.repaint_at = Instant::now().checked_add(v.repaint_delay);
                }
            }
            UiPaint {
                jobs: ctx.tessellate(out.shapes, out.pixels_per_point),
                textures: out.textures_delta,
                pixels_per_point: out.pixels_per_point,
            }
        } else {
            UiPaint {
                jobs: Vec::new(),
                textures: Default::default(),
                pixels_per_point: self.scale() as f32,
            }
        };
        if self.image_area != area {
            // The picture was computed for the old area: not stretched over the new one for long.
            self.window.request_redraw();
        }
        let quads = self.quads();
        let at = self.physical_image_area();
        match self.presenter.present(&mut paint, &quads) {
            Presented::Yes => {
                self.backoff.reset();
                self.presents += 1;
                if !quads.is_empty()
                    && let Some(v) = &mut self.view
                {
                    v.on_presented(at);
                }
            }
            Presented::Retry | Presented::TimedOut => {
                let delay = self.backoff.next().unwrap_or(Duration::from_secs(1));
                self.repaint_at = Instant::now().checked_add(delay);
            }
            Presented::Skipped => {}
        }
        if !acts.is_empty() {
            for a in acts {
                self.act(a);
            }
            self.window.request_redraw();
        }
        self.schedule();
    }

    /// Whether another batch is due: a frame when the device is free, else a question later.
    fn schedule(&mut self) {
        self.ask_at = None;
        if self.hidden || self.close_requested {
            return;
        }
        match self.view.as_ref().and_then(CineView::due) {
            Some(true) => self.window.request_redraw(),
            Some(false) => self.ask_at = Some(Instant::now() + ASK),
            None => {}
        }
    }

    pub fn tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.ask_at.is_some_and(|at| at <= now) {
            self.schedule();
        }
        if self.repaint_at.is_some_and(|at| at <= now) {
            self.repaint_at = None;
            self.window.request_redraw();
        }
        [self.repaint_at, self.ask_at].into_iter().flatten().min()
    }

    pub(crate) fn act(&mut self, a: panel::Act) {
        use panel::Act;
        match a {
            Act::Close => self.close_requested = true,
            Act::Save => {
                self.save.asked = Some(Instant::now());
                self.save.note.clear();
            }
            Act::CancelSave => self.cancel_save(),
            Act::Panel => self.bare ^= true,
            Act::Advanced => self.advanced ^= true,
            Act::Page(p) => self.page = p,
            Act::Step(d) => self.step = d,
            Act::WholeSlots => self.whole_slots ^= true,
            Act::Cube => self.cube ^= true,
            _ => {
                let Some(v) = &mut self.view else { return };
                match a {
                    Act::Set(s) => v.set(*s),
                    Act::Choose(l) => v.choose(l),
                    Act::Restore => v.restore_look(),
                    Act::Point(to) => v.point(to),
                    Act::Orbit(dx, dy) => {
                        let k = input::gains::orbit();
                        v.orbit(dx * k, dy * k);
                    }
                    Act::Roll(by) => v.roll(by),
                    Act::Level(keep) => v.level(keep),
                    Act::Gain(k) => v.gain = k.clamp(0.1, 2.0),
                    Act::Zoom(z) => v.zoom_to(z),
                    Act::Lens(fov) => v.lens(fov),
                    Act::ResetCamera => v.reset_camera(),
                    Act::Pick => v.pick_mode(),
                    Act::CentrePivot => v.centre_pivot(),
                    Act::Store(n, whole) => v.slot_store(n, whole),
                    Act::Call(n) => v.slot_recall(n),
                    Act::Forget(n) => v.slot_clear(n),
                    Act::Fit => v.fit(),
                    Act::Reset => v.reset(),
                    Act::Keep => v.keep(),
                    Act::Recall => v.recall(),
                    Act::Arm(keep) => v.arm(keep),
                    Act::Undo => v.undo(),
                    Act::Clear => v.clear_cuts(),
                    _ => {}
                }
            }
        }
        self.window.request_redraw();
    }

    // --- input ---

    pub fn pointer_motion(&mut self, to: (f64, f64)) {
        let (dx, dy) = (to.0 - self.cursor.0, to.1 - self.cursor.1);
        self.cursor = to;
        let (scale, fine) = (self.scale(), self.modifiers.ctrl && !self.modifiers.shift);
        if let Some(v) = &mut self.view {
            let before = v.settings;
            v.motion((to.0 * scale, to.1 * scale), (dx, dy), scale, fine);
            if v.settings != before || v.outline().is_some() {
                self.window.request_redraw();
            }
        }
    }

    /// Where the view cube lies: the lower right corner, clear of the direction letters.
    pub(crate) fn cube_rect(&self) -> Option<egui::Rect> {
        let r = self.image_area;
        let area = egui::vec2(r.width() as f32, r.height() as f32);
        let side = cube::size(area).filter(|_| self.cube)?;
        let corner = egui::pos2(r.x1 as f32 - 12.0, r.y1 as f32 - 12.0);
        Some(egui::Rect::from_min_max(
            corner - egui::Vec2::splat(side),
            corner,
        ))
    }

    fn over_image(&self) -> bool {
        let at = egui::pos2(self.cursor.0 as f32, self.cursor.1 as f32);
        self.image_area.contains(self.cursor)
            // The cube turns the camera itself: no drag, cut or zoom starts under it.
            && !self.cube_rect().is_some_and(|c| c.contains(at))
            && !egui::Popup::is_any_open(&self.ctx)
            // A box above the picture keeps its own clicks. `is_pointer_over_egui` cannot tell: the
            // central panel uses up the whole window, so it is true over the picture too.
            && self
                .ctx
                .layer_id_at(at)
                .is_none_or(|l| l.order == egui::Order::Background)
    }

    pub fn pointer_press(&mut self, button: PointerButton, double: bool) {
        if !self.over_image() {
            return;
        }
        let (scale, mods) = (self.scale(), self.modifiers);
        let at = (self.cursor.0 * scale, self.cursor.1 * scale);
        if let Some(v) = &mut self.view {
            let plain = !(mods.ctrl || mods.shift || mods.alt || mods.space);
            if v.picking
                && button == PointerButton::Left
                && plain
                && let Some(volume) = &self.volume
            {
                v.pick(volume, at);
            } else {
                v.press(button, double, mods, at);
            }
            self.window.request_redraw();
        }
    }

    pub fn pointer_release(&mut self, button: PointerButton) {
        if let Some(v) = &mut self.view {
            v.release(button);
            self.window.request_redraw();
        }
    }

    pub fn wheel(&mut self, units: f64) {
        if !self.over_image() {
            return;
        }
        let (fine, shift, scale) = (self.modifiers.ctrl, self.modifiers.shift, self.scale());
        let r = self.image_area;
        let at = (
            (self.cursor.0 - (r.x0 + r.x1) / 2.0) * scale,
            (self.cursor.1 - (r.y0 + r.y1) / 2.0) * scale,
        );
        if let Some(v) = &mut self.view {
            if shift && !v.settings.slab.full {
                v.scroll_slab(units / 120.0, fine);
            } else {
                let k = if fine { 0.25 } else { 1.0 };
                v.zoom_at((0.18 * k * units / 120.0).exp(), at);
            }
            self.window.request_redraw();
        }
    }

    pub fn set_modifiers(&mut self, ctrl: bool, shift: bool, alt: bool) {
        self.modifiers = InputModifiers {
            ctrl,
            shift,
            alt,
            space: self.modifiers.space,
        };
    }

    pub(crate) fn fit(&mut self) {
        if let Some(v) = &mut self.view {
            v.fit();
            self.window.request_redraw();
        }
    }

    /// Esc: an open menu, then the running drag, outline or armed cut; with nothing to cancel it
    /// closes the window. A held key never closes.
    pub fn escape(&mut self, repeat: bool) {
        self.window.request_redraw();
        if egui::Popup::is_any_open(&self.ctx) {
            egui::Popup::close_all(&self.ctx);
            return;
        }
        let busy = self.view.as_mut().is_some_and(CineView::cancel_gesture);
        if !busy && !repeat {
            self.close_requested = true;
        }
    }

    pub fn key(&mut self, key: &Key) {
        let text = match key {
            Key::Character(c) => c.to_lowercase(),
            _ => String::new(),
        };
        if text == "w" && self.modifiers.ctrl {
            self.close_requested = true;
            return;
        }
        if *key == Key::Named(NamedKey::Escape) {
            self.escape(false);
            return;
        }
        let hu = self.verified_hu();
        let step = if self.modifiers.ctrl { 1.0 } else { 5.0 };
        let Some(v) = &mut self.view else { return };
        match key {
            Key::Named(NamedKey::ArrowLeft) => v.turn(-step, 0.0),
            Key::Named(NamedKey::ArrowRight) => v.turn(step, 0.0),
            Key::Named(NamedKey::ArrowUp) => v.turn(0.0, -step),
            Key::Named(NamedKey::ArrowDown) => v.turn(0.0, step),
            Key::Named(NamedKey::PageUp) => v.page_slab(-1.0),
            Key::Named(NamedKey::PageDown) => v.page_slab(1.0),
            Key::Named(NamedKey::Home) => v.slab_end(false),
            Key::Named(NamedKey::End) => v.slab_end(true),
            Key::Character(_) if !self.modifiers.ctrl && !self.modifiers.alt => {
                match text.as_str() {
                    "+" | "=" => v.zoom_at(1.2, (0.0, 0.0)),
                    "-" => v.zoom_at(1.0 / 1.2, (0.0, 0.0)),
                    "r" => v.reset(),
                    "p" => self.bare ^= true,
                    n => {
                        let look = n
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| n.checked_sub(1))
                            .and_then(|i| Look::CT.get(i));
                        match look {
                            Some(&l) if hu => v.choose(l),
                            _ => return,
                        }
                    }
                }
            }
            _ => return,
        }
        self.window.request_redraw();
    }

    /// Keys belong to the interface (save dialog or a focused field).
    pub(crate) fn typing(&self) -> bool {
        self.save.modal() || self.ctx.egui_wants_keyboard_input()
    }

    pub fn on_event(&mut self, event: WindowEvent, double: &mut DoubleClick) {
        let key = matches!(&event, WindowEvent::KeyboardInput { .. });
        let typing = key && self.typing();
        if (!key || typing)
            && !matches!(event, WindowEvent::RedrawRequested)
            && self.egui.on_window_event(&self.window, &event).repaint
        {
            self.window.request_redraw();
        }
        // While the save dialog or its job is open the picture takes no input; Esc ends them.
        if self.save.modal() {
            match &event {
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed
                        && event.logical_key == Key::Named(NamedKey::Escape) =>
                {
                    self.save.form = None;
                    self.cancel_save();
                }
                WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. } => {}
                WindowEvent::CursorMoved { position, .. } => {
                    let k = self.scale();
                    self.cursor = (position.x / k, position.y / k);
                }
                _ => return self.window_event(event, double),
            }
            self.window.request_redraw();
            return;
        }
        if !typing {
            self.window_event(event, double);
        }
    }

    fn window_event(&mut self, event: WindowEvent, double: &mut DoubleClick) {
        match event {
            WindowEvent::CloseRequested => self.close_requested = true,
            WindowEvent::Resized(size) => {
                if (self.presenter.config.width, self.presenter.config.height)
                    != (size.width, size.height)
                {
                    self.presenter.resize(size.width, size.height);
                }
                self.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.window.request_redraw(),
            WindowEvent::Occluded(hidden) => {
                self.hidden = hidden;
                if hidden {
                    self.ask_at = None;
                } else {
                    self.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => {
                let m = m.state();
                self.set_modifiers(m.control_key(), m.shift_key(), m.alt_key());
            }
            WindowEvent::Focused(false) => self.release(),
            WindowEvent::CursorMoved { position, .. } => {
                let k = self.scale();
                self.pointer_motion((position.x / k, position.y / k));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => PointerButton::Left,
                    MouseButton::Middle => PointerButton::Middle,
                    MouseButton::Right => PointerButton::Right,
                    _ => return,
                };
                match state {
                    ElementState::Pressed => {
                        let twice = button == PointerButton::Left
                            && double.press(Instant::now(), self.cursor);
                        self.pointer_press(button, twice);
                    }
                    ElementState::Released => self.pointer_release(button),
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let units = match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        input::wheel_units(Some(f64::from(y)), None)
                    }
                    MouseScrollDelta::PixelDelta(p) => input::wheel_units(None, Some(p.y)),
                };
                self.wheel(units * input::gains::wheel_sign());
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let pressed = event.state == ElementState::Pressed;
                if event.logical_key == Key::Named(NamedKey::Space) {
                    self.modifiers.space = pressed;
                } else if pressed && event.logical_key == Key::Named(NamedKey::Escape) {
                    self.escape(event.repeat);
                } else if pressed {
                    self.key(&crate::app::letter(&event.logical_key));
                }
            }
            _ => {}
        }
    }

    pub fn capture(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        let input = self.egui.take_egui_input(&self.window);
        let ctx = self.ctx.clone();
        let out = ctx.run_ui(input, |root| {
            let _ = panel::ui(self, root);
        });
        let mut paint = UiPaint {
            jobs: ctx.tessellate(out.shapes, out.pixels_per_point),
            textures: out.textures_delta,
            pixels_per_point: out.pixels_per_point,
        };
        let quads = self.quads();
        self.presenter.capture(&mut paint, &quads)
    }
}
