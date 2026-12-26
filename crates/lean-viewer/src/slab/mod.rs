//! Interactive MIP / MinIP (09H): its own window on the shared volume provider, resource manager
//! and GPU cache. `state` is the only owner of behavior, `plan` of geometry, `compute` of
//! execution; this module binds them to events and presents each image with the parameters it was
//! computed with.

pub mod check;
pub mod compare;
pub mod compute;
mod faults;
pub mod latency;
pub mod life;
#[cfg(test)]
mod oracle;
pub(crate) mod paint;
pub mod plan;
mod publish;
mod screen;
// The ported machine keeps its whole tested surface; the window does not send every event.
pub mod check3d;
#[allow(dead_code)]
pub mod state;
#[cfg(test)]
mod tests;
pub mod volume3d;

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_gpu::{GpuCache, WgpuTransport};
use lean_index::StudyIndex;
use lean_mpr::Vec3;
use lean_mpr::plane::Geo;
use lean_mpr::triad::Basis;
use lean_mpr::view::{Map, ViewState};
use lean_mpr::window::{Voi, to_gray8};
use lean_resources::ResourceManager;
use lean_series_volume::{Progress, RequestError, SeriesRef, Ticket, VolumeProvider};
use lean_volume::Volume;
use lean_volume::dvr::Method;
use lean_volume::service::Accelerator;
#[cfg(feature = "projection")]
use lean_volume::service::{AccelError, Accelerated, Gate, Spec as SlabSpec, VolumeHandle};
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::app::Ev;
use crate::gpu::{ImageQuad, Presented, Presenter, UiPaint};
use crate::input;
use crate::job::Backoff;
use crate::ui;
use crate::view::Rect as PhysRect;

use compute::{Compute, Done};
use plan::Request;
use publish::{Order, Verdict};
use state::{
    AnatomicalAxis, AutoContrastRequestId, Effects, ExternalCommand, GestureKind, InputModifiers,
    OrientationChange, PointerButton, SeriesKind, SlabConfig, SlabEvent, SlabKey, SlabMode,
    SlabState, SliceMotion, TransformChange, UserNotice, WindowLevel,
};

pub const TITLE: &str = "LeanDicom — 3D / MIP / MinIP";
pub const MIN_SIZE: (f64, f64) = (640.0, 420.0);
/// Free rotation per logical pixel of drag.
const ROTATE_RAD_PER_PX: f64 = std::f64::consts::PI / 360.0;

pub struct Want {
    pub index: Arc<StudyIndex>,
    pub key: SeriesRef,
    pub label: String,
    pub window: Option<(f64, f64)>,
    pub invert: bool,
    pub start: Option<Vec3>,
}

/// Modality and calibration decide which presets may be offered. HU only when every source says so
/// (the measurement rule of 08F).
pub fn series_kind(index: &StudyIndex, key: &SeriesRef) -> SeriesKind {
    let candidate = index
        .studies
        .iter()
        .find(|s| s.key == key.study)
        .and_then(|s| s.series.iter().find(|s| s.key == key.series))
        .and_then(|s| s.candidates.get(key.candidate));
    match candidate {
        Some(c) if c.signature.modality.as_deref() == Some("CT") => {
            // The same HU rule as C++ (explicit or implicit HU; `InstanceRecord::hu_units`).
            if c.instances.iter().all(|i| i.hu_units) {
                SeriesKind::VerifiedHuCt
            } else {
                SeriesKind::UnverifiedCt
            }
        }
        _ => SeriesKind::NonCt,
    }
}

/// The GPU slab engine over the application's one cache. Shutting a window's engine down releases
/// its sessions only; the cache stays with its owner (decode display).
#[cfg(feature = "projection")]
struct Shared(lean_gpu::slab::GpuAccelerator);

#[cfg(feature = "projection")]
impl Accelerator for Shared {
    fn device_generation(&self) -> u64 {
        self.0.device_generation()
    }
    fn project(
        &self,
        handle: &VolumeHandle,
        spec: SlabSpec,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Accelerated, AccelError> {
        self.0.project(handle, spec, stop)
    }
    fn project_gated(
        &self,
        handle: &VolumeHandle,
        spec: SlabSpec,
        stop: &(dyn Fn() -> bool + Sync),
        gate: &Gate<'_>,
    ) -> Result<Accelerated, AccelError> {
        self.0.project_gated(handle, spec, stop, gate)
    }
    fn retain(&self, live: &[lean_volume::service::VolumeGen]) {
        self.0.retain(live);
    }
    fn shutdown(&self, _timeout: Duration) {
        self.0.retain(&[]);
    }
}

fn accelerator(cache: Option<&Arc<GpuCache<WgpuTransport>>>) -> Option<Arc<dyn Accelerator>> {
    #[cfg(feature = "projection")]
    {
        cache.map(|c| Arc::new(Shared(lean_gpu::slab::GpuAccelerator::new(c.clone()))) as _)
    }
    #[cfg(not(feature = "projection"))]
    {
        let _ = cache;
        None
    }
}

#[derive(Default)]
pub struct Hub {
    pub want: Option<Want>,
    pub window: Option<Box<SlabWindow>>,
    parked: Option<(Arc<Window>, Presenter)>,
    /// Lives as long as the graphics device, so opening and closing never joins threads.
    compute: Option<Compute>,
    gpu: Option<Arc<GpuCache<WgpuTransport>>>,
    sessions: u64,
    /// Diagnostics: forced engine for source-grid requests (`--slab-engine`).
    pub policy: lean_volume::engine::Policy,
    /// The reference entry: open on the 3D page where it applies. Off in the slab test harnesses.
    pub enter_3d: bool,
    /// 11E measurements: the 3D page starts with the volume method (`--volume-bench-dvr`).
    pub volume_3d: bool,
    /// 12A: Shaded Surface draws only from the reference ray search (`--volume-bench-ray`).
    pub ray_surface: bool,
    /// 12A.7: the Shaded Surface preset the 3D page opens with (`--volume-surface`).
    pub surface: Option<lean_volume::dvr::Surface>,
    /// 12C: the Shaded Surface preset a new 3D page starts with (user preference, default Bone).
    pub default_surface: lean_volume::dvr::Surface,
    /// 12A.8: how much of the bone model's look is on (`--bone-look`, comparison pictures).
    pub bone_look: lean_volume::bone::Look,
    /// Diagnostics: upload failures injected into the next window before its first image.
    pub inject_upload_failures: u32,
    pub opens: u64,
    pub closes: u64,
    pub last_error: String,
    /// 12D: saves accepted in a window that has closed since; why one of them could not be made.
    pub shots: Vec<crate::saving::Shot>,
    pub lost_save: Option<String>,
}

impl Hub {
    /// When settings are saved, the open window is redrawn with the new theme and scale; a hidden
    /// window sets up the current theme anyway when it is opened again. No computation or upload
    /// starts.
    pub fn restyle(&mut self) {
        if let Some(w) = self.window.as_mut() {
            crate::theme::install(&w.ctx);
            w.window.request_redraw();
        }
    }
    pub fn with_policy(policy: lean_volume::engine::Policy) -> Self {
        Self {
            policy,
            ..Self::default()
        }
    }

    pub fn gpu(&self) -> Option<Arc<GpuCache<WgpuTransport>>> {
        self.gpu.clone()
    }

    pub fn set_gpu(&mut self, cache: Option<Arc<GpuCache<WgpuTransport>>>) {
        self.gpu = cache;
        if let Some(c) = self.compute.take() {
            lean_mpr::reaper::dispose(c);
        }
    }

    pub fn close(&mut self) {
        self.want = None;
        let Some(mut w) = self.window.take() else {
            return;
        };
        self.closes += 1;
        // A confirmed export is not lost together with the window.
        if w.save.pending.is_some() {
            w.run_save();
            if w.save.shot.is_none() {
                self.lost_save = Some("The 3D window was closed".into());
            }
        }
        self.shots.extend(w.save.shot.take().map(|s| *s));
        if let Some(mut compute) = w.compute.take() {
            compute.set_volume(None);
            self.compute = Some(compute);
        }
        // The last references to a large volume are not dropped on the interface thread.
        lean_mpr::reaper::dispose((w.volume.take(), w.volume3d.take()));
        // Same rule as MPR (09G.2): a Vulkan surface is kept hidden, after it shows nothing.
        if w.presenter.info.backend == "Vulkan" && !w.presenter.lost() {
            let SlabWindow {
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

    #[doc(hidden)]
    pub fn parked_blank(&self) -> Option<bool> {
        self.parked.as_ref().map(|(_, p)| p.last_present == (0, 0))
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

    /// Only the window of the selected series (or the one waiting to open) closes.
    pub fn close_series(&mut self, own: impl Fn(&SeriesRef) -> bool) {
        if self.window.as_ref().is_some_and(|w| own(&w.series))
            || self.want.as_ref().is_some_and(|w| own(&w.key))
        {
            self.close();
        }
    }

    /// Opens the wanted series. Every window is a new session: nothing of an earlier one can reach
    /// it, the same series included.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        want: Want,
        el: &ActiveEventLoop,
        proxy: EventLoopProxy<Ev>,
        main: &Presenter,
        manager: Arc<ResourceManager>,
        font: Option<Vec<u8>>,
        provider: &VolumeProvider,
        size: (f64, f64),
        maximized: bool,
    ) -> Result<(), String> {
        self.close();
        self.sessions += 1;
        let compute = match self.compute.take() {
            Some(c) => c,
            None => {
                let proxy = proxy.clone();
                Compute::new(
                    accelerator(self.gpu.as_ref()),
                    manager,
                    Arc::new(move || {
                        let _ = proxy.send_event(Ev::Slab);
                    }),
                    self.policy,
                )?
            }
        };
        let parked = self.parked.take();
        let w = SlabWindow::open(
            want,
            self.sessions,
            compute,
            parked,
            el,
            proxy,
            main,
            font,
            provider,
            size,
            maximized,
        )?;
        let mut w = w;
        w.gpu.clone_from(&self.gpu);
        w.enter_3d = self.enter_3d;
        w.volume_3d = self.volume_3d;
        w.surface_model = !self.ray_surface;
        w.bench_surface = self.surface;
        w.default_surface = self.default_surface;
        w.bone_look = self.bone_look;
        w.presenter.fail_uploads = self.inject_upload_failures;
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

/// The computed image on screen (or about to be) and everything its labels say.
pub struct Shown {
    pub seq: u64,
    pub done: Done,
}

#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub requests: u64,
    pub results: u64,
    pub presents: u64,
    pub errors: u64,
}

/// What a finished present contained (latency and checks).
#[derive(Clone, Debug)]
pub struct Presentation {
    pub at: Instant,
    pub seq: u64,
    pub mode: SlabMode,
    pub window: (f64, f64),
    pub view: (f64, (f64, f64)),
    pub compute: Duration,
    pub lane: String,
    /// What was computed for this image.
    pub request: plan::Request,
    /// Source-grid service only (zero for sampled planes): queue wait and source bytes uploaded.
    pub queued: Duration,
    pub uploaded: u64,
}

fn volume3d_quad(r: lean_mpr::view::Rect) -> ImageQuad {
    let area = crate::view::Rect {
        x: r.x0,
        y: r.y0,
        w: r.width(),
        h: r.height(),
    };
    ImageQuad {
        rect: area,
        clip: area,
        smooth: true,
        turn: crate::gpu::IDENTITY,
    }
}

/// Restored by Escape.
#[derive(Clone, Copy)]
struct Anchor {
    focus: Vec3,
    basis: Basis,
    view: ViewState,
}

pub struct SlabWindow {
    pub window: Arc<Window>,
    ctx: egui::Context,
    egui: egui_winit::State,
    pub presenter: Presenter,
    pub label: String,
    pub series: SeriesRef,
    /// Saving as PNG (dialog, pending save, result text).
    pub save: crate::saving::Saver,
    pub session: u64,
    pub kind: SeriesKind,
    pub close_requested: bool,
    pub compute: Option<Compute>,
    ticket: Option<Ticket>,
    pub phase: Phase,
    pub volume: Option<Arc<Volume>>,
    pub slab: Option<SlabState>,
    /// The 3D page is selected; its view lives as long as the window once started.
    pub page3d: bool,
    pub volume3d: Option<volume3d::View3d>,
    gpu: Option<Arc<GpuCache<WgpuTransport>>>,
    proxy: EventLoopProxy<Ev>,
    enter_3d: bool,
    volume_3d: bool,
    surface_model: bool,
    bench_surface: Option<lean_volume::dvr::Surface>,
    default_surface: lean_volume::dvr::Surface,
    bone_look: lean_volume::bone::Look,
    pub basis: Basis,
    focus: Vec3,
    pub view: ViewState,
    initial_window: Option<(f64, f64)>,
    start: Option<Vec3>,
    invert: bool,
    pub requested: Option<(u64, Request)>,
    seq: u64,
    pub shown: Option<Shown>,
    gray: Vec<u8>,
    /// The fixed point of wheel zoom, relative to the center of the area; the center for keys.
    zoom_anchor: (f64, f64),
    uploaded: Option<(u64, u64, u64)>,
    order: Order,
    upload_error: String,
    upload_backoff: Backoff,
    contrast: Option<AutoContrastRequestId>,
    anchor: Option<Anchor>,
    pub cursor: (f64, f64),
    pub image_area: lean_mpr::view::Rect,
    modifiers: InputModifiers,
    pub notice: String,
    pub detail: String,
    pub error: String,
    pub stats: Stats,
    pub log: Option<Vec<Presentation>>,
    pub presented: Option<Presentation>,
    backoff: Backoff,
    repaint_at: Option<Instant>,
    fonts_ok: bool,
    pub started: Instant,
    pub volume_after: Option<Duration>,
    pub first_image_after: Option<Duration>,
}

impl SlabWindow {
    #[allow(clippy::too_many_arguments)]
    fn open(
        want: Want,
        session: u64,
        compute: Compute,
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
                let window = Arc::new(
                    el.create_window(crate::brand::dress(attributes))
                        .map_err(|e| format!("The MIP window could not be opened: {e}"))?,
                );
                let size = window.inner_size();
                let presenter = main
                    .sibling(window.clone(), (size.width, size.height))
                    .map_err(|e| format!("The MIP surface could not be created: {e}"))?;
                (window, presenter)
            }
        };
        let ctx = egui::Context::default();
        let fonts_ok = font.is_some();
        if let Some(font) = font {
            ui::install(&ctx, font);
        }
        let egui = ui::state(&ctx, &window);
        let wake = {
            let proxy = proxy.clone();
            move || {
                let _ = proxy.send_event(Ev::Slab);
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
                Err(RequestError::Rejected(r)) => {
                    (None, Phase::Failed(format!("MIP is not possible: {r}")))
                }
                Err(RequestError::Closed) => {
                    (None, Phase::Failed("The volume provider is closed.".into()))
                }
            };
        let mut w = Box::new(Self {
            window,
            ctx,
            egui,
            presenter,
            kind: series_kind(&want.index, &want.key),
            label: want.label,
            series: want.key,
            session,
            save: Default::default(),
            close_requested: false,
            compute: Some(compute),
            ticket,
            phase,
            volume: None,
            slab: None,
            page3d: false,
            volume3d: None,
            gpu: None,
            proxy: proxy.clone(),
            enter_3d: false,
            volume_3d: false,
            surface_model: true,
            bench_surface: None,
            default_surface: lean_volume::dvr::Surface::Bone,
            bone_look: lean_volume::bone::Look::Full,
            basis: plan::base_basis(AnatomicalAxis::Axial),
            focus: Vec3::new(0.0, 0.0, 0.0),
            view: ViewState::default(),
            initial_window: want.window,
            start: want.start,
            invert: want.invert,
            requested: None,
            seq: 0,
            shown: None,
            gray: Vec::new(),
            zoom_anchor: (0.0, 0.0),
            uploaded: None,
            order: Order::default(),
            upload_error: String::new(),
            upload_backoff: Backoff::default(),
            contrast: None,
            anchor: None,
            cursor: (0.0, 0.0),
            image_area: lean_mpr::view::Rect::new(0.0, 0.0, 1.0, 1.0),
            modifiers: InputModifiers::default(),
            notice: String::new(),
            detail: String::new(),
            error: String::new(),
            stats: Stats::default(),
            log: None,
            presented: None,
            backoff: Backoff::default(),
            repaint_at: None,
            fonts_ok,
            started: Instant::now(),
            volume_after: None,
            first_image_after: None,
        });
        w.poll();
        w.window.request_redraw();
        Ok(w)
    }

    pub fn has_3d(&self) -> bool {
        self.gpu.is_some() && self.volume.is_some()
    }

    /// Switches between the 3D page and the slab pages. Both keep their settings; the image of
    /// one page is never left on the other.
    pub fn set_page(&mut self, three_d: bool) {
        if three_d == self.page3d || (three_d && !self.has_3d()) {
            return;
        }
        self.apply(SlabEvent::FocusLost);
        self.page3d = three_d;
        self.presenter.clear_image(0);
        self.uploaded = None;
        self.presented = None;
        if let Some(v) = &mut self.volume3d {
            v.unbind();
            v.end_gesture();
        } else if let (true, Some(cache), Some(volume)) = (three_d, &self.gpu, &self.volume) {
            let proxy = self.proxy.clone();
            let verified = self.kind == state::SeriesKind::VerifiedHuCt;
            let mut transfer = volume3d::default_transfer(verified);
            if self.volume_3d {
                transfer.method = Method::Volume;
            }
            // The start-up surface preference; it does not change the method (only Shaded Surface
            // reads it).
            transfer.surface = self.default_surface;
            if let Some(s) = self.bench_surface {
                transfer.method = Method::Surface;
                transfer.surface = s;
            }
            let first = volume3d::stage_of(&transfer);
            let mut view =
                volume3d::View3d::start(cache.clone(), volume.clone(), first, move || {
                    let _ = proxy.send_event(Ev::Slab);
                });
            view.geometry = self.surface_model;
            view.bone_look = self.bone_look;
            view.start_with(transfer);
            self.volume3d = Some(view);
        }
        self.window.request_redraw();
    }

    /// The newest 3D settings are on screen.
    pub fn settled_3d(&self) -> bool {
        self.page3d
            && self
                .volume3d
                .as_ref()
                .is_some_and(volume3d::View3d::settled)
    }

    /// The message the window shows instead of an image.
    pub fn visible_error(&self) -> &str {
        if self.error.is_empty() {
            &self.upload_error
        } else {
            &self.error
        }
    }

    pub fn redraw(&self) {
        self.window.request_redraw();
    }

    pub fn progress(&self) -> Option<Progress> {
        self.ticket.as_ref().map(Ticket::progress)
    }

    fn scale(&self) -> f64 {
        self.window.scale_factor() * f64::from(self.ctx.zoom_factor())
    }

    /// Takes the finished volume and finished projections. Returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if matches!(self.phase, Phase::Preparing)
            && let Some(ticket) = &self.ticket
            && let Some(outcome) = ticket.try_take()
        {
            self.ticket = None;
            match outcome {
                Ok(volume) => self.ready(volume),
                Err(e) => {
                    // The exact reason, without paths, stays in the diagnostics.
                    self.detail = e.to_string();
                    eprintln!("MIP volume: {e}");
                    self.phase = Phase::Failed(crate::mpr::build_error_text(&e));
                }
            }
            changed = true;
        }
        let finished = self.compute.as_mut().map(Compute::take).unwrap_or_default();
        for done in finished {
            let newest = self.requested.map(|r| r.0);
            let verdict = self.order.judge(done.seq, done.result.is_err(), newest);
            if verdict == Verdict::Ignore {
                continue;
            }
            changed = true;
            self.stats.results += 1;
            match &done.result {
                Ok(_) => {
                    self.error.clear();
                    self.first_image_after
                        .get_or_insert_with(|| self.started.elapsed());
                    self.shown = Some(Shown {
                        seq: done.seq,
                        done,
                    });
                }
                // Only the newest request's failure gets here; an older image never stands for it.
                Err(e) => {
                    self.stats.errors += 1;
                    self.error = e.clone();
                    self.drop_image();
                }
            }
        }
        changed |= self.resolve_contrast();
        changed
    }

    fn ready(&mut self, volume: Arc<Volume>) {
        let g = Geo(volume.geometry());
        // Start on a voxel plane, at the slice the 2D pane shows.
        let k = self
            .start
            .and_then(|p| g.index(p))
            .map_or((g.nz() as f64 - 1.0) / 2.0, |i| i.k)
            .round()
            .clamp(0.0, g.nz() as f64 - 1.0);
        self.focus = g.world(
            (f64::from(g.nx() - 1) / 2.0).round(),
            (f64::from(g.ny() - 1) / 2.0).round(),
            k,
        );
        let (lo, hi) = plan::extent(&g, self.basis);
        let step = plan::step_mm(&g, self.basis);
        let (level, width) = self.initial_window.unwrap_or((40.0, 400.0));
        let config = SlabConfig::new(self.kind, level, width.max(1e-3), step, (hi - lo).max(step))
            .with_session_id(self.session)
            .with_three_d_available(self.gpu.is_some());
        match SlabState::new(config) {
            Ok(state) => {
                let decision = state.entry_decision();
                self.slab = Some(state);
                self.volume = Some(volume.clone());
                if let Some(c) = &mut self.compute {
                    c.set_volume(Some(volume));
                }
                self.phase = Phase::Ready;
                self.volume_after = Some(self.started.elapsed());
                match decision.resolution {
                    state::EntryResolution::FallbackToSlabMip(
                        state::FallbackReason::ThreeDUnavailable,
                    ) => self.notice = "The GPU cannot be used for 3D; MIP was opened.".into(),
                    state::EntryResolution::OpenThreeD if self.enter_3d => self.set_page(true),
                    _ => {}
                }
                self.sync_request();
            }
            Err(e) => self.phase = Phase::Failed(format!("MIP could not be opened: {e}")),
        }
    }

    /// Submits the request the current state asks for, if it differs from the last one.
    pub fn sync_request(&mut self) {
        let (Some(slab), Some(volume), true) = (&self.slab, &self.volume, self.compute.is_some())
        else {
            return;
        };
        let s = slab.snapshot();
        let request = plan::request(
            &Geo(volume.geometry()),
            s.orientation,
            self.basis,
            self.focus,
            s.active_mode_state().thickness,
            s.active_mode,
        );
        if self.requested.is_some_and(|r| r.1 == request) {
            return;
        }
        self.seq += 1;
        self.stats.requests += 1;
        self.requested = Some((self.seq, request));
        let Some(compute) = &mut self.compute else {
            return;
        };
        if let Err(e) = compute.submit(self.seq, request) {
            // Nothing older may stand for it, and the next event asks again.
            self.order.refused(self.seq);
            self.requested = None;
            self.error = e;
            self.drop_image();
        }
    }

    fn drop_image(&mut self) {
        self.shown = None;
        self.presenter.clear_image(0);
        self.uploaded = None;
    }

    /// The MIP window shown `(low, high)`; if there is no MIP frame yet, the window MIP will open
    /// with.
    pub fn display_window(&self) -> Option<(f64, f64)> {
        self.window_of_shown()
            .or_else(|| Some(self.slab.as_ref()?.snapshot().mip.window))
            .map(|x| (x.level() - x.width() / 2.0, x.level() + x.width() / 2.0))
    }

    /// The window of the mode the shown image belongs to.
    pub fn window_of_shown(&self) -> Option<WindowLevel> {
        let s = self.slab.as_ref()?.snapshot();
        let mode = self.shown.as_ref().map(|sh| mode_of(&sh.done.request))?;
        Some(match mode.unwrap_or(s.active_mode) {
            SlabMode::Mip => s.mip.window,
            SlabMode::MinIp => s.min_ip.window,
        })
    }

    pub fn apply(&mut self, event: SlabEvent) {
        let Some(slab) = &mut self.slab else { return };
        let effects = match slab.apply(event) {
            Ok(e) => e,
            Err(state::SlabError::InactiveAutoContrast) => return,
            Err(e) => {
                self.notice = e.to_string();
                return;
            }
        };
        self.effects(effects);
        self.sync_request();
        self.resolve_contrast();
        self.window.request_redraw();
    }

    fn effects(&mut self, e: Effects) {
        if e.notice == Some(UserNotice::ThreeDUnavailableFallbackToMip) {
            self.notice = "There is no 3D view yet; showing MIP.".into();
        }
        match e.transform {
            Some(TransformChange::Zoom { factor }) => {
                let next = (self.view.zoom * factor)
                    .clamp(lean_mpr::view::ZOOM_MIN, lean_mpr::view::ZOOM_MAX);
                // C++ `Navigation::scale`: the point under the cursor stays in place.
                let (ratio, at) = (next / self.view.zoom, self.zoom_anchor);
                let keep = |a: f64, pan: f64| a - (a - pan) * ratio;
                self.view.pan = (keep(at.0, self.view.pan.0), keep(at.1, self.view.pan.1));
                self.view.zoom = next;
            }
            Some(TransformChange::Pan { dx_px, dy_px }) => {
                self.view.pan = (self.view.pan.0 + dx_px, self.view.pan.1 + dy_px);
            }
            Some(TransformChange::FitToView) => self.view = ViewState::default(),
            None => {}
        }
        if let Some(motion) = e.slice_motion {
            self.move_slice(motion);
        }
        match e.orientation_change {
            Some(OrientationChange::AlignAxis(axis)) => self.basis = plan::base_basis(axis),
            Some(OrientationChange::FreeRotateDelta { dx_px, dy_px }) => {
                let b = self.basis.rotated(self.basis.v, dx_px * ROTATE_RAD_PER_PX);
                self.basis = b.rotated(b.u, -dy_px * ROTATE_RAD_PER_PX);
                self.follow_normal();
            }
            None => {}
        }
        if matches!(e.orientation_change, Some(OrientationChange::AlignAxis(_))) {
            // Scrolling along a tilted normal can leave the focus beside the volume.
            self.clamp_focus();
        }
        match e.external {
            Some(ExternalCommand::CloseSlab) => self.close_requested = true,
            Some(ExternalCommand::RequestAutoContrast(id)) => self.contrast = Some(id),
            Some(ExternalCommand::RollbackSlice) => {
                if let Some(a) = self.anchor {
                    self.focus = a.focus;
                }
            }
            Some(ExternalCommand::RollbackTransform) => {
                if let Some(a) = self.anchor {
                    self.focus = a.focus;
                    self.basis = a.basis;
                    self.view = a.view;
                    self.follow_normal();
                }
            }
            Some(ExternalCommand::OpenThreeD) | None => {}
        }
    }

    /// Navigation step, range and depth of the focus after the view normal changed.
    fn follow_normal(&mut self) {
        let (Some(volume), Some(slab)) = (&self.volume, &mut self.slab) else {
            return;
        };
        let g = Geo(volume.geometry());
        let (lo, hi) = plan::extent(&g, self.basis);
        let step = plan::step_mm(&g, self.basis);
        if let Err(e) = slab.set_projection_bounds(step, (hi - lo).max(step)) {
            self.notice = e.to_string();
        }
        let n = plan::forward(self.basis);
        let at = (self.focus - g.center()).dot(n);
        self.focus += n * (at.clamp(lo, hi) - at);
    }

    fn clamp_focus(&mut self) {
        let Some(volume) = &self.volume else { return };
        let g = Geo(volume.geometry());
        if let Some(i) = g.index(self.focus) {
            self.focus = g.world(
                i.i.clamp(0.0, f64::from(g.nx() - 1)),
                i.j.clamp(0.0, f64::from(g.ny() - 1)),
                i.k.clamp(0.0, g.nz() as f64 - 1.0),
            );
        }
    }

    fn move_slice(&mut self, motion: SliceMotion) {
        let Some(volume) = &self.volume else { return };
        let g = Geo(volume.geometry());
        let (n, step) = (plan::forward(self.basis), plan::step_mm(&g, self.basis));
        let (lo, hi) = plan::extent(&g, self.basis);
        let at = (self.focus - g.center()).dot(n);
        let to = match motion {
            SliceMotion::Step(d) => at + f64::from(d) * step,
            SliceMotion::First => lo,
            SliceMotion::Last => hi,
        }
        .clamp(lo, hi);
        self.focus += n * (to - at);
    }

    /// Position along the view normal: (1-based step, step count).
    pub fn position(&self, request: &Request) -> (u64, u64) {
        let Some(volume) = &self.volume else {
            return (0, 0);
        };
        let g = Geo(volume.geometry());
        let basis = request.plane.basis;
        let (lo, hi) = plan::extent(&g, basis);
        let step = plan::step_mm(&g, basis);
        let n = plan::forward(basis);
        let at = (request.plane.origin - g.center()).dot(n);
        let count = ((hi - lo) / step).round() as u64 + 1;
        (
            (((at - lo) / step).round().max(0.0) as u64 + 1).min(count),
            count,
        )
    }

    /// Answers a pending auto-contrast request from the projection it was asked for: only once that
    /// projection is the current request and has been presented with the current window.
    fn resolve_contrast(&mut self) -> bool {
        let Some(id) = self.contrast else {
            return false;
        };
        let Some(slab) = &self.slab else { return false };
        if slab.snapshot().pending_auto_contrast != Some(id) {
            self.contrast = None;
            return false;
        }
        let Some(shown) = &self.shown else {
            return false;
        };
        let on_screen = self.presented.as_ref().is_some_and(|p| {
            p.seq == shown.seq
                && self
                    .window_of_shown()
                    .is_some_and(|w| p.window == (w.level(), w.width()))
        });
        if self.requested.map(|r| r.0) != Some(shown.seq) || !on_screen {
            return false;
        }
        let Ok(values) = &shown.done.result else {
            return false;
        };
        let found = percentile_window(values.as_slice());
        self.contrast = None;
        let Some((level, width)) = found else {
            if let Some(slab) = &mut self.slab {
                slab.abandon_auto_contrast(id);
            }
            self.notice =
                "The image is completely empty; automatic contrast was not applied.".into();
            self.window.request_redraw();
            return false;
        };
        self.apply(SlabEvent::ResolveAutoContrast {
            request_id: id,
            level,
            width,
        });
        true
    }

    fn quad(&self, size: (u32, u32), plane: lean_mpr::plane::Sampling) -> Option<ImageQuad> {
        debug_assert_eq!(size, (plane.width, plane.height));
        let map = Map::new(self.image_area, &plane, &self.view)?;
        let k = self.scale();
        let phys = |r: lean_mpr::view::Rect| PhysRect {
            x: r.x0 * k,
            y: r.y0 * k,
            w: r.width() * k,
            h: r.height() * k,
        };
        Some(ImageQuad {
            rect: phys(map.rect),
            clip: phys(self.image_area),
            smooth: map.rect.width() * k / f64::from(plane.width) < 3.0,
            turn: crate::gpu::IDENTITY,
        })
    }

    /// Maps the shown values through the current window. W/L never recomputes the projection.
    /// Identity of the texture the current state asks for.
    fn upload_key(&self) -> Option<(u64, u64, u64)> {
        let wl = self.window_of_shown()?;
        let shown = self.shown.as_ref()?;
        Some((shown.seq, wl.level().to_bits(), wl.width().to_bits()))
    }

    fn upload(&mut self) {
        let Some(wl) = self.window_of_shown() else {
            return;
        };
        let Some(key) = self.upload_key() else { return };
        let Some(shown) = &self.shown else { return };
        let Ok(values) = &shown.done.result else {
            return;
        };
        if self.uploaded == Some(key) {
            return;
        }
        let values = values.as_slice();
        self.gray.resize(values.len(), 0);
        let voi = Voi {
            center: wl.level(),
            width: wl.width(),
            invert: self.invert,
        };
        to_gray8(values, voi, &mut self.gray, 4);
        let (w, h) = shown.done.size();
        match self.presenter.set_gray8(0, &self.gray, w, h) {
            Ok(()) => {
                self.uploaded = Some(key);
                self.upload_error.clear();
                self.upload_backoff.reset();
            }
            // The old texture must never wear the new geometry or window: show none, retry a
            // bounded number of times (later events retry too).
            Err(e) => {
                self.presenter.clear_image(0);
                self.uploaded = None;
                self.upload_error = format!("The image could not be loaded: {e}");
                self.repaint_at = self
                    .upload_backoff
                    .next()
                    .and_then(|d| Instant::now().checked_add(d));
            }
        }
    }

    pub fn winit_modifiers(&self) -> winit::keyboard::ModifiersState {
        use winit::keyboard::ModifiersState as M;
        let mut m = M::empty();
        m.set(M::CONTROL, self.modifiers.ctrl);
        m.set(M::SHIFT, self.modifiers.shift);
        m.set(M::ALT, self.modifiers.alt);
        m
    }

    /// The view to save; `None` while a computation, a model build or a presentation is in
    /// progress.
    pub fn save_view(&self) -> Option<crate::saving::View> {
        let ready = if self.page3d {
            self.settled_3d()
                && self
                    .volume3d
                    .as_ref()
                    .is_some_and(|v| v.failure().is_none())
        } else {
            self.settled() && self.visible_error().is_empty()
        };
        if !ready {
            return None;
        }
        let b = crate::saving::bounds(&self.save_frames())?;
        let (source, scope) = if self.page3d {
            ("3D view", "3D scene")
        } else {
            let shown = self.shown.as_ref()?;
            match mode_of(&shown.done.request) {
                Some(SlabMode::Mip) => ("MIP view", "MIP image"),
                Some(SlabMode::MinIp) => ("MinIP view", "MinIP image"),
                _ => ("Slice view", "Slice image"),
            }
        };
        Some(crate::saving::View {
            source,
            scopes: [scope.into(), String::new()],
            pixels: [(b.w, b.h); 2],
            lock: self.save_lock(),
            guides: None,
            measures: false,
            most: self.presenter.longest_edge(),
        })
    }

    pub(super) fn save_lock(&self) -> Vec<(u64, u64)> {
        let shown = self.shown.as_ref().map_or(0, |s| s.seq);
        vec![(u64::from(self.page3d), if self.page3d { 0 } else { shown })]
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

    /// Builds the confirmed save with the allow-listed layers and draws it at the target size. The
    /// 3D scene is computed again at the target size with the same camera, cuts and model.
    fn run_save(&mut self) {
        let Some((save, identity)) = self.save.pending.take() else {
            return;
        };
        let shot = self.shoot(save, identity);
        match shot {
            Ok(s) => self.save.shot = Some(Box::new(s)),
            Err(e) => {
                self.save.note = format!("Save failed: {e}.");
            }
        }
        self.window.request_redraw();
    }

    /// A drag in progress ends: focus is gone or the save dialog opened (the release event may
    /// never arrive).
    pub(crate) fn release(&mut self) {
        self.modifiers = InputModifiers::default();
        if let Some(v) = &mut self.volume3d {
            v.end_gesture();
        }
        self.apply(SlabEvent::FocusLost);
    }

    fn shoot(
        &mut self,
        save: crate::saving::Pending,
        identity: String,
    ) -> Result<crate::saving::Shot, String> {
        if save.lock.panes != self.save_lock() {
            return Err(crate::saving::CHANGED.into());
        }
        let frames = self.save_frames();
        let all = crate::saving::bounds(&frames).ok_or("the image area is empty")?;
        self.save.layers = Some((save.layers, identity));
        let mut input = self.egui.take_egui_input(&self.window);
        input.events.push(egui::Event::PointerGone);
        let ctx = self.ctx.clone();
        let out = ctx.run_ui(input, |root| {
            let _ = paint::ui(self, root);
        });
        self.save.layers = None;
        self.presenter.take_textures(out.textures_delta);
        let quads = if self.page3d {
            let (size, _) = save.size.target(all.w, all.h);
            let most = self.presenter.longest_edge();
            if size.0.max(size.1) > most {
                return Err(format!(
                    "this graphics card can draw a long edge of at most {most} pixels; choose a \
                     smaller size"
                ));
            }
            let view = self.volume3d.as_mut().ok_or("no 3D view")?;
            let texture = view.still(size)?;
            self.presenter.set_texture(0, texture);
            self.quads_3d()
        } else {
            self.quads()
        };
        if quads.is_empty() {
            return Err("the image is not ready".into());
        }
        let (scene, size) = crate::saving::scene(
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
        Ok(crate::saving::Shot::new(
            grab,
            kept,
            save,
            crate::saving::Origin::Slab,
        ))
    }

    fn draw(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.poll();
        self.run_save();
        // Before the interface, so that a failed upload is reported in the same frame.
        let retry = self.repaint_at.take();
        if !self.page3d {
            self.upload();
        }
        let retry = self
            .repaint_at
            .take()
            .or(retry.filter(|_| !self.upload_error.is_empty()));
        // The 3D frame is chosen before the interface is painted: its labels are its own.
        if self.page3d {
            self.prepare_3d();
        }
        let area = self.image_area;
        let ppp = self.scale() as f32;
        let mut acts = Vec::new();
        let mut paint = if self.fonts_ok {
            let input = self.egui.take_egui_input(&self.window);
            let ctx = self.ctx.clone();
            let out = ctx.run_ui(input, |root| acts = paint::ui(self, root));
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
                pixels_per_point: ppp,
            }
        };
        self.repaint_at = [self.repaint_at, retry].into_iter().flatten().min();
        let quads = if self.page3d {
            if self.image_area != area {
                self.window.request_redraw();
            }
            self.quads_3d()
        } else {
            self.quads()
        };
        let at = self.physical_image_area();
        match self.presenter.present(&mut paint, &quads) {
            Presented::Yes => {
                self.backoff.reset();
                self.stats.presents += 1;
                // A frame without the image is not a presentation of it.
                if !quads.is_empty()
                    && self.page3d
                    && let Some(v) = &mut self.volume3d
                {
                    v.on_presented(at);
                }
                if !quads.is_empty() && !self.page3d {
                    let now = self.presentation();
                    if let (Some(log), Some(p)) = (&mut self.log, now.clone()) {
                        log.push(p);
                    }
                    self.presented = now;
                    self.resolve_contrast();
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
    }

    pub(crate) fn physical_image_area(&self) -> lean_mpr::view::Rect {
        let k = self.scale();
        let r = self.image_area;
        lean_mpr::view::Rect::new(r.x0 * k, r.y0 * k, r.x1 * k, r.y1 * k)
    }

    /// Submits the newest 3D frame and hands a new one to the presenter.
    fn prepare_3d(&mut self) {
        let rect = self.physical_image_area();
        let Some(view) = &mut self.volume3d else {
            return;
        };
        let area = (rect.width().max(1.0) as u32, rect.height().max(1.0) as u32);
        let frame = view.frame(area);
        if let Some(t) = frame.texture {
            self.presenter.set_texture(0, t);
        }
        if let Some(at) = frame.wake {
            self.repaint_at = [self.repaint_at, Some(at)].into_iter().flatten().min();
        }
    }

    fn quads_3d(&self) -> Vec<(u64, ImageQuad)> {
        match &self.volume3d {
            Some(v) if v.shown().is_some() => {
                vec![(0, volume3d_quad(self.physical_image_area()))]
            }
            _ => Vec::new(),
        }
    }

    fn quads(&self) -> Vec<(u64, ImageQuad)> {
        self.shown
            .as_ref()
            .filter(|_| self.uploaded.is_some() && self.uploaded == self.upload_key())
            .and_then(|s| self.quad(s.done.size(), s.done.plane()))
            .map(|q| vec![(0, q)])
            .unwrap_or_default()
    }

    fn presentation(&self) -> Option<Presentation> {
        let s = self.shown.as_ref()?;
        let wl = self.window_of_shown()?;
        Some(Presentation {
            at: Instant::now(),
            seq: s.seq,
            mode: mode_of(&s.done.request).unwrap_or(self.slab.as_ref()?.snapshot().active_mode),
            window: (wl.level(), wl.width()),
            view: (self.view.zoom, self.view.pan),
            compute: s.done.compute,
            lane: s.done.lane.clone(),
            request: s.done.request,
            queued: match &s.done.result {
                Ok(compute::Values::Source(f)) => f.queued,
                _ => Duration::ZERO,
            },
            uploaded: match &s.done.result {
                Ok(compute::Values::Source(f)) => f.uploaded_bytes,
                _ => 0,
            },
        })
    }

    /// The newest request is computed and on screen.
    pub fn settled(&self) -> bool {
        matches!(self.phase, Phase::Ready)
            && self.presented.as_ref().is_some_and(|p| {
                Some(p.seq) == self.requested.map(|r| r.0)
                    && self
                        .window_of_shown()
                        .is_some_and(|w| p.window == (w.level(), w.width()))
                    && p.view == (self.view.zoom, self.view.pan)
            })
    }

    pub(super) fn act(&mut self, a: paint::Act) {
        match a {
            paint::Act::Page3d(on) => self.set_page(on),
            paint::Act::Volume(settings) => {
                if let Some(v) = &mut self.volume3d {
                    v.set(settings);
                }
                self.window.request_redraw();
            }
            paint::Act::Look(view) => {
                if let Some(v) = &mut self.volume3d {
                    v.look(view);
                }
                self.window.request_redraw();
            }
            paint::Act::Edit(edit) => {
                if let Some(v) = &mut self.volume3d {
                    match edit {
                        paint::Edit::Fit => v.fit(),
                        paint::Edit::Reset => v.reset(),
                        paint::Edit::Auto => v.auto(),
                        paint::Edit::Oblique => v.oblique(),
                        paint::Edit::Keep(k) => v.keep(k),
                        paint::Edit::Recall(k) => v.recall(k),
                        paint::Edit::Tool(t) => v.tool = t,
                        paint::Edit::Arm(keep) => v.arm(keep),
                        paint::Edit::Undo => v.undo(),
                        paint::Edit::Clear => v.clear_cuts(),
                    }
                }
                self.window.request_redraw();
            }
            paint::Act::Event(e) => self.apply(e),
            paint::Act::Invert => self.toggle_invert(),
            paint::Act::Slice(n) => self.go_to(n),
            paint::Act::Orientation(axis) => {
                let Some(volume) = &self.volume else { return };
                let g = Geo(volume.geometry());
                let basis = plan::base_basis(axis);
                let (lo, hi) = plan::extent(&g, basis);
                let step = plan::step_mm(&g, basis);
                self.apply(SlabEvent::SetOrientation {
                    axis,
                    step_mm: step,
                    max_mm: (hi - lo).max(step),
                });
            }
            paint::Act::Save => {
                self.save.asked = Some(Instant::now());
                self.save.note.clear();
                self.window.request_redraw();
            }
            paint::Act::Close => self.close_requested = true,
        }
    }

    pub fn pointer_motion(&mut self, to: (f64, f64)) {
        let (dx, dy) = (to.0 - self.cursor.0, to.1 - self.cursor.1);
        self.cursor = to;
        if self.page3d {
            let (scale, fine) = (self.scale(), self.modifiers.ctrl);
            if let Some(v) = &mut self.volume3d {
                let before = v.settings;
                v.motion((to.0 * scale, to.1 * scale), (dx, dy), scale, fine);
                if v.settings != before || v.outline().is_some() {
                    self.window.request_redraw();
                }
            }
            return;
        }
        if self
            .slab
            .as_ref()
            .is_some_and(|s| s.snapshot().active_gesture.is_some())
        {
            // A drag that has not moved yet starts from the window on screen.
            if let (Some(slab), Some(p)) = (&mut self.slab, &self.presented)
                && slab.snapshot().active_mode == p.mode
                && let Ok(visible) = WindowLevel::new(p.window.0, p.window.1)
            {
                slab.anchor_window_drag(visible);
            }
            // As in C++: the W/L sensitivity and the fine adjustment with Ctrl (×0.25) apply here
            // too.
            let window = self
                .slab
                .as_ref()
                .is_some_and(|s| s.snapshot().active_gesture == Some(GestureKind::WindowLevel));
            let gain = match (window, self.modifiers.ctrl) {
                (false, _) => 1.0,
                (true, false) => input::gains::window(),
                (true, true) => input::gains::window() * 0.25,
            };
            self.apply(SlabEvent::PointerMove {
                dx_px: dx * gain,
                dy_px: dy * gain,
            });
        }
    }

    fn over_image(&self) -> bool {
        self.image_area.contains(self.cursor) && !egui::Popup::is_any_open(&self.ctx)
    }

    pub fn pointer_press(&mut self, button: PointerButton, double: bool) {
        if !self.over_image() {
            return;
        }
        if self.page3d {
            let scale = self.scale();
            if let Some(v) = &mut self.volume3d {
                let at = (self.cursor.0 * scale, self.cursor.1 * scale);
                v.press(button, double, self.modifiers, at);
                self.window.request_redraw();
            }
            return;
        }
        // A second button does not move what Escape returns to.
        if self
            .slab
            .as_ref()
            .is_some_and(|s| s.snapshot().active_gesture.is_none())
        {
            self.anchor = Some(Anchor {
                focus: self.focus,
                basis: self.basis,
                view: self.view,
            });
        }
        self.apply(SlabEvent::PointerDown { button });
        if double && button == PointerButton::Left {
            self.apply(SlabEvent::DoubleClickLeft);
        }
    }

    pub fn pointer_release(&mut self, button: PointerButton) {
        if self.page3d {
            if let Some(v) = &mut self.volume3d {
                v.release(button);
                self.window.request_redraw();
            }
            return;
        }
        self.apply(SlabEvent::PointerUp { button });
    }

    /// Position of the cursor relative to the center of the image area (logical pixels).
    fn off_center(&self) -> (f64, f64) {
        let r = self.image_area;
        (
            self.cursor.0 - (r.x0 + r.x1) / 2.0,
            self.cursor.1 - (r.y0 + r.y1) / 2.0,
        )
    }

    pub fn wheel(&mut self, units: f64) {
        if !self.over_image() {
            return;
        }
        if self.page3d {
            let fine = self.modifiers.ctrl;
            let k = if fine { 0.25 } else { 1.0 };
            let (at, scale) = (self.off_center(), self.scale());
            if let Some(v) = &mut self.volume3d {
                if self.modifiers.shift && !v.settings.slab.full {
                    v.scroll_slab(units / 120.0, fine);
                } else {
                    v.zoom_at(
                        (0.18 * k * units / 120.0).exp(),
                        (at.0 * scale, at.1 * scale),
                    );
                }
                self.window.request_redraw();
            }
            return;
        }
        self.zoom_anchor = self.off_center();
        self.apply(SlabEvent::Wheel { units });
        self.zoom_anchor = (0.0, 0.0);
    }

    pub fn set_modifiers(&mut self, ctrl: bool, shift: bool, alt: bool) {
        self.modifiers = InputModifiers {
            ctrl,
            shift,
            alt,
            space: self.modifiers.space,
        };
        self.apply(SlabEvent::ModifiersChanged(self.modifiers));
    }

    pub fn space(&mut self, held: bool) {
        self.modifiers.space = held;
        self.apply(SlabEvent::ModifiersChanged(self.modifiers));
    }

    /// 12E: Esc closes an open menu first, then cancels the running drag, outline or armed cut
    /// button; with nothing to cancel it closes the window the way its X does. A held key cancels
    /// but never closes.
    pub fn escape(&mut self, repeat: bool) {
        self.window.request_redraw();
        if egui::Popup::is_any_open(&self.ctx) {
            egui::Popup::close_all(&self.ctx);
            return;
        }
        let busy = if self.page3d {
            self.volume3d
                .as_mut()
                .is_some_and(volume3d::View3d::cancel_gesture)
        } else {
            let running = self
                .slab
                .as_ref()
                .is_some_and(|s| s.snapshot().active_gesture.is_some());
            if running {
                self.apply(SlabEvent::KeyPress(SlabKey::Escape));
            }
            running
        };
        if !busy && !repeat {
            self.close_requested = true;
        }
    }

    pub fn key(&mut self, key: &Key) {
        let code = match key {
            Key::Named(NamedKey::ArrowUp) => SlabKey::ArrowUp,
            Key::Named(NamedKey::ArrowDown) => SlabKey::ArrowDown,
            Key::Named(NamedKey::ArrowLeft) => SlabKey::ArrowLeft,
            Key::Named(NamedKey::ArrowRight) => SlabKey::ArrowRight,
            Key::Named(NamedKey::PageUp) => SlabKey::PageUp,
            Key::Named(NamedKey::PageDown) => SlabKey::PageDown,
            Key::Named(NamedKey::Home) => SlabKey::Home,
            Key::Named(NamedKey::End) => SlabKey::End,
            Key::Named(NamedKey::Escape) => SlabKey::Escape,
            Key::Character(c) => match c.to_lowercase().as_str() {
                "+" => SlabKey::Plus,
                "=" => SlabKey::Equals,
                "-" => SlabKey::Minus,
                "w" => SlabKey::W,
                _ => SlabKey::Other,
            },
            _ => SlabKey::Other,
        };
        // Ctrl+W must close a window that is still preparing or has failed.
        if code == SlabKey::W && self.modifiers.ctrl {
            self.close_requested = true;
            return;
        }
        if code == SlabKey::Escape {
            self.escape(false);
            return;
        }
        if self.page3d {
            let step = if self.modifiers.ctrl { 1.0 } else { 5.0 };
            let Some(v) = &mut self.volume3d else { return };
            match code {
                SlabKey::ArrowLeft => v.turn(-step, 0.0),
                SlabKey::ArrowRight => v.turn(step, 0.0),
                SlabKey::ArrowUp => v.turn(0.0, -step),
                SlabKey::ArrowDown => v.turn(0.0, step),
                SlabKey::Plus | SlabKey::Equals => v.zoom(1.2),
                SlabKey::Minus => v.zoom(1.0 / 1.2),
                SlabKey::PageUp => v.page_slab(-1.0),
                SlabKey::PageDown => v.page_slab(1.0),
                SlabKey::Home => v.slab_end(false),
                SlabKey::End => v.slab_end(true),
                _ => match key {
                    Key::Character(c) if c.eq_ignore_ascii_case("r") => v.reset(),
                    // 11E: 1-4 pick the surface preset (verified HU, shaded surface method).
                    Key::Character(c)
                        if self.kind == state::SeriesKind::VerifiedHuCt
                            && v.settings.transfer.method == Method::Surface =>
                    {
                        let Some(&surface) = c
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| n.checked_sub(1))
                            .and_then(|i| volume3d::SURFACES.get(i))
                        else {
                            return;
                        };
                        let mut s = v.settings;
                        s.transfer.surface = surface;
                        v.set(s);
                    }
                    _ => return,
                },
            }
            self.window.request_redraw();
            return;
        }
        self.apply(SlabEvent::KeyPress(code));
    }

    pub fn on_event(&mut self, event: WindowEvent, double: &mut DoubleClick) {
        // While a text or number field is being typed in, keys belong to the interface; otherwise
        // to the window.
        let key = matches!(&event, WindowEvent::KeyboardInput { .. });
        let typing = key && self.typing();
        let own_key = key && !typing;
        if !own_key
            && !matches!(event, WindowEvent::RedrawRequested)
            && self.egui.on_window_event(&self.window, &event).repaint
        {
            self.window.request_redraw();
        }
        // The image takes no input while the save dialog is open; Esc closes the dialog.
        if self.save.modal() {
            match &event {
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed
                        && event.logical_key == Key::Named(NamedKey::Escape) =>
                {
                    self.save.form = None;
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

    /// Do keys belong to the interface (the save dialog or a focused field).
    pub(crate) fn typing(&self) -> bool {
        self.save.modal() || self.ctx.egui_wants_keyboard_input()
    }

    /// Fit: zoom and pan of the active page.
    pub(crate) fn fit(&mut self) {
        match &mut self.volume3d {
            Some(v) if self.page3d => v.fit(),
            _ => self.apply(SlabEvent::DoubleClickLeft),
        }
        self.window.request_redraw();
    }

    /// Gray inversion is only the presentation of the MIP / MinIP image; the volume and W/L do not
    /// change.
    pub(crate) fn toggle_invert(&mut self) {
        if !self.page3d {
            self.invert ^= true;
            self.uploaded = None;
            self.window.request_redraw();
        }
    }

    pub(crate) fn inverted(&self) -> bool {
        self.invert
    }

    /// Index of the requested slice and the slice count (the slider does not wait for the old frame
    /// on screen).
    pub(super) fn position_now(&self) -> Option<(u64, u64)> {
        let g = Geo(self.volume.as_ref()?.geometry());
        let (lo, hi) = plan::extent(&g, self.basis);
        let step = plan::step_mm(&g, self.basis);
        let at = (self.focus - g.center()).dot(plan::forward(self.basis));
        let count = ((hi - lo) / step).round() as u64 + 1;
        let now = ((at - lo) / step).round().max(0.0) as u64 + 1;
        Some((now.min(count), count))
    }

    fn go_to(&mut self, slice: u64) {
        let Some((now, _)) = self.position_now() else {
            return;
        };
        let delta = slice as f64 - now as f64;
        if delta != 0.0 && !self.modifiers.ctrl {
            self.apply(SlabEvent::Wheel {
                units: -120.0 * delta,
            });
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
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(false) => {
                self.window.request_redraw();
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
                // The wheel direction preference is applied where the event enters.
                self.wheel(units * input::gains::wheel_sign());
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let pressed = event.state == ElementState::Pressed;
                if event.logical_key == Key::Named(NamedKey::Space) {
                    self.space(pressed);
                } else if pressed && event.logical_key == Key::Named(NamedKey::Escape) {
                    self.escape(event.repeat);
                } else if pressed {
                    self.key(&crate::app::letter(&event.logical_key));
                }
            }
            _ => {}
        }
    }

    pub fn tick(&mut self) -> Option<Instant> {
        if self.repaint_at.is_some_and(|at| at <= Instant::now()) {
            self.repaint_at = None;
            self.window.request_redraw();
        }
        self.repaint_at
    }

    /// Takes finished work without waiting for the event loop (scripted bursts).
    #[doc(hidden)]
    pub fn poll_now(&mut self) {
        self.poll();
    }

    pub fn capture(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        self.poll();
        let input = self.egui.take_egui_input(&self.window);
        let ctx = self.ctx.clone();
        let out = ctx.run_ui(input, |root| {
            let _ = paint::ui(self, root);
        });
        let mut paint = UiPaint {
            jobs: ctx.tessellate(out.shapes, out.pixels_per_point),
            textures: out.textures_delta,
            pixels_per_point: out.pixels_per_point,
        };
        let quads = if self.page3d {
            self.quads_3d()
        } else {
            self.upload();
            self.quads()
        };
        self.presenter.capture(&mut paint, &quads)
    }
}

/// Level and width from the 1st to 99.5th percentile of the finite values; none when all are blank.
fn percentile_window(values: &[f64]) -> Option<(f64, f64)> {
    let mut finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    let top = finite.len().checked_sub(1)?;
    let mut pick = |p: f64| {
        let i = (top as f64 * p).round() as usize;
        *finite.select_nth_unstable_by(i, f64::total_cmp).1
    };
    let (low, high) = (pick(0.01), pick(0.995));
    Some(((low + high) / 2.0, (high - low).max(1.0)))
}

fn mode_of(request: &Request) -> Option<SlabMode> {
    let mode = match request.kernel {
        plan::Kernel::Source(s) => s.mode,
        plan::Kernel::Slab(m, _) => m,
        plan::Kernel::Single => return None,
    };
    Some(match mode {
        lean_volume::projection::Mode::Mip => SlabMode::Mip,
        lean_volume::projection::Mode::MinIp => SlabMode::MinIp,
    })
}

/// Left double click: two presses within 500 ms and 4 px.
#[derive(Default)]
pub struct DoubleClick(Option<(Instant, (f64, f64))>);

impl DoubleClick {
    pub fn press(&mut self, now: Instant, at: (f64, f64)) -> bool {
        let twice = self.0.is_some_and(|(t, p)| {
            now.duration_since(t) <= Duration::from_millis(500)
                && (p.0 - at.0).abs() <= 4.0
                && (p.1 - at.1).abs() <= 4.0
        });
        self.0 = (!twice).then_some((now, at));
        twice
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::percentile_window;

    #[test]
    fn blank_values_have_no_window_and_blanks_are_left_out() {
        assert_eq!(percentile_window(&[f64::NAN; 4]), None);
        assert_eq!(percentile_window(&[]), None);
        assert_eq!(percentile_window(&[f64::NAN, 5.0]), Some((5.0, 1.0)));
    }

    /// Cost on the UI thread for the largest resampled and a large source-grid image.
    /// `cargo test --release ... percentile_cost -- --nocapture`
    #[test]
    fn percentile_cost() {
        for (w, h) in [(1024usize, 1024usize), (1024, 2000)] {
            let values: Vec<f64> = (0..w * h).map(|i| ((i * 7919) % 4096) as f64).collect();
            let started = std::time::Instant::now();
            assert!(percentile_window(&values).is_some());
            println!(
                "percentile {w}x{h}: {:.2} ms, temporary {} MiB",
                started.elapsed().as_secs_f64() * 1000.0,
                (w * h * 8) >> 20
            );
        }
    }
}
