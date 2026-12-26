//! The interactive multiplanar reconstruction (MPR) window.
//!
//! A separate, modeless winit window; it uses the SAME GPU device / queue as the main window (no
//! second device) and has its own surface and egui context. The volume is built with
//! `VolumeProvider` only when the user asks; the build can be cancelled and does not block the main
//! window. The computation (reslice, windowing) is in the `lean-mpr` worker; this module only
//! uploads published frames to textures and draws them. Large frees happen on the `reaper` thread.

pub mod budget_run;
pub mod check;
pub mod control;
pub mod irregular;
pub mod latency;
pub mod layout_check;
pub mod life;
pub mod paint;
pub use paint::set_look;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_decode::SourceProblem;
use lean_index::StudyIndex;
use lean_mpr::measure::Tool as Measure;
use lean_mpr::plane::Grid;
use lean_mpr::session::{Frame, Session};
use lean_mpr::source::Source;
use lean_mpr::window::Voi;
use lean_resources::ResourceManager;
use lean_series_volume::{
    BuildError, IrregularPlan, Plan, Progress, ProviderConfig, Rejection, RequestError, SeriesRef,
    Ticket, VolumeProvider, assess, assess_irregular,
};
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::app::Ev;
use crate::gpu::{ImageQuad, Presented, Presenter, UiPaint};
use crate::input::{self, Button};
use crate::job::Backoff;
use crate::presets::{self, PresetRef};
use crate::ui;
use crate::view::Rect as PhysRect;

use control::{Controller, Layout, Mods};

pub const TITLE: &str = "LeanDicom — MPR";
/// The permanent warning in the experimental view with varying slice spacing (status bar and window
/// title).
pub const IRREGULAR_BANNER: &str = "Experimental MPR · Varying slice spacing";
/// The smallest tested window (logical px).
pub const MIN_SIZE: (f64, f64) = (480.0, 320.0);

/// A request from the main window to open MPR.
pub struct Want {
    pub index: Arc<StudyIndex>,
    pub key: SeriesRef,
    /// The name shown on screen (not an identity).
    pub label: String,
    /// The current `(level, width)` in the 2D pane.
    pub window: Option<(f64, f64)>,
    /// The user's inversion in the 2D pane.
    pub invert: bool,
    /// Origin of the slice open in the 2D pane (C++: MPR starts from that slice).
    pub start: Option<lean_mpr::Vec3>,
}

pub type Verdict = Result<Arc<Plan>, String>;
/// The separate eligibility of the experimental path with varying spacing (not mixed with the
/// regular `Verdict`).
pub type IrregularVerdict = Result<Arc<IrregularPlan>, String>;

/// Volume source of the window to open.
pub enum Kind {
    Regular(Arc<Plan>),
    /// Experimental: only with `--experimental-irregular-mpr` and when the regular rejection is
    /// `IrregularSpacing`.
    Irregular(Arc<IrregularPlan>),
}

impl Kind {
    fn monochrome1(&self) -> bool {
        match self {
            Self::Regular(p) => p.monochrome1,
            Self::Irregular(p) => p.monochrome1,
        }
    }
}

/// The regular evaluation; if the regular rejection is `IrregularSpacing` and the option is on, the
/// experimental evaluation. A regular acceptance always takes precedence.
pub fn decide(index: &StudyIndex, key: &SeriesRef, irregular: bool) -> Result<Kind, String> {
    match assess(index, key) {
        Ok(p) => Ok(Kind::Regular(Arc::new(p))),
        Err(r @ Rejection::IrregularSpacing { .. }) if irregular => {
            match assess_irregular(index, key) {
                Ok(p) => Ok(Kind::Irregular(Arc::new(p))),
                Err(e) => Err(format!("MPR is not available: {r}; experimental path: {e}")),
            }
        }
        Err(r) => Err(format!("MPR is not available: {r}")),
    }
}

/// The single point of contact between MPR and the app: provider, open window, eligibility cache,
/// counters.
#[derive(Default)]
pub struct Hub {
    provider: Option<Arc<VolumeProvider>>,
    pub want: Option<Want>,
    pub window: Option<Box<MprWindow>>,
    verdicts: HashMap<(u64, usize), Verdict>,
    irregular: HashMap<(u64, usize), IrregularVerdict>,
    /// `--experimental-irregular-mpr` (off by default; not saved to preferences).
    pub irregular_enabled: bool,
    pub opens: u64,
    pub closes: u64,
    next_volume_id: u64,
    parked: Option<(Arc<Window>, Presenter)>,
    /// The last opening error (the window could not be opened and so on).
    pub last_error: String,
    /// Confirmed exports whose window closed afterwards; if one could not be made, the reason.
    pub shots: Vec<crate::saving::Shot>,
    pub lost_save: Option<String>,
}

impl Hub {
    /// With the option for the experimental path with varying spacing.
    pub fn with_irregular(enabled: bool) -> Self {
        Self {
            irregular_enabled: enabled,
            ..Default::default()
        }
    }

    /// When settings are saved, the open window is redrawn with the new theme and scale; a hidden
    /// window sets up the current theme anyway when it is opened again. No computation or upload
    /// starts.
    pub fn restyle(&mut self) {
        if let Some(w) = self.window.as_mut() {
            crate::theme::install(&w.ctx);
            w.window.request_redraw();
        }
    }
    /// The appearance preference changed; the open window is redrawn once (no computation).
    pub fn repaint(&mut self) {
        if let Some(w) = self.window.as_mut() {
            w.window.request_redraw();
        }
    }
    pub fn provider(
        &mut self,
        manager: &Arc<ResourceManager>,
        reclaim: Option<lean_series_volume::ReclaimFn>,
    ) -> Arc<VolumeProvider> {
        self.provider
            .get_or_insert_with(|| {
                Arc::new(VolumeProvider::new(
                    manager.clone(),
                    ProviderConfig {
                        build: lean_series_volume::BuildOptions {
                            reclaim,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ))
            })
            .clone()
    }

    /// Diagnostics: number of volumes in the cache.
    pub fn cached_volumes(&self) -> usize {
        self.provider.as_ref().map_or(0, |p| p.cached())
    }

    /// Diagnostics: drops the volume cache of this index (cold cycle scenario).
    pub fn drop_cache(&self, index_uid: u64) {
        if let Some(p) = &self.provider {
            lean_mpr::reaper::dispose(p.close_index(index_uid));
        }
    }

    pub fn take_parked(&mut self) -> Option<(Arc<Window>, Presenter)> {
        self.parked.take()
    }

    pub fn has_provider(&self) -> bool {
        self.provider.is_some()
    }

    /// Eligibility of the stack for MPR; the analysis runs only on the first query (from the index
    /// in memory, without reading files).
    pub fn verdict(
        &mut self,
        study_gen: u64,
        stack: usize,
        index: &StudyIndex,
        key: &SeriesRef,
    ) -> &Verdict {
        let at = (study_gen, stack);
        if !self.verdicts.contains_key(&at) {
            let r = assess(index, key);
            // The experimental path is evaluated only while the option is on and the actual
            // rejection is `IrregularSpacing`.
            if self.irregular_enabled && matches!(r, Err(Rejection::IrregularSpacing { .. })) {
                let v = assess_irregular(index, key)
                    .map(Arc::new)
                    .map_err(|e| format!("experimental path: {e}"));
                self.irregular.insert(at, v);
            }
            self.verdicts.insert(
                at,
                r.map(Arc::new)
                    .map_err(|r| format!("MPR is not available: {r}")),
            );
        }
        &self.verdicts[&at]
    }

    /// Experimental eligibility with varying spacing (only if it was evaluated).
    pub fn cached_irregular(&self, study_gen: u64, stack: usize) -> Option<&IrregularVerdict> {
        self.irregular.get(&(study_gen, stack))
    }

    pub fn cached_verdict(&self, study_gen: u64, stack: usize) -> Option<&Verdict> {
        self.verdicts.get(&(study_gen, stack))
    }

    pub fn insert_verdict(&mut self, study_gen: u64, stack: usize, v: Verdict) {
        self.verdicts.insert((study_gen, stack), v);
    }

    pub fn forget_verdicts(&mut self) {
        self.verdicts.clear();
        self.irregular.clear();
    }

    pub fn provider_stats(&self) -> lean_series_volume::ProviderStats {
        self.provider
            .as_ref()
            .map(|p| p.stats())
            .unwrap_or_default()
    }

    /// Diagnostics: owner counts of the cached volumes ([`VolumeProvider::cached_owners`]).
    pub fn cached_owners(&self) -> Vec<usize> {
        self.provider
            .as_ref()
            .map(|p| p.cached_owners())
            .unwrap_or_default()
    }

    pub fn next_volume_id(&mut self) -> u64 {
        self.next_volume_id += 1;
        self.next_volume_id
    }

    /// Closes the window: the request is cancelled, a late result is not applied, and large frees
    /// happen in `reaper`.
    pub fn close(&mut self) {
        self.want = None;
        if let Some(mut w) = self.window.take() {
            self.closes += 1;
            // A confirmed export is not lost together with the window.
            if w.save.pending.is_some() {
                w.run_save();
                if w.save.shot.is_none() {
                    self.lost_save = Some("the MPR window closed".into());
                }
            }
            self.shots.extend(w.save.shot.take().map(|s| *s));
            // On Vulkan, destroying and recreating the surface grows dedicated GPU memory per cycle
            // (also measured without the application, with `examples/surface_life.rs`); the window
            // is hidden and reused. On DX12 there is no growth: the window is destroyed.
            if w.presenter.info.backend == "Vulkan" && !w.presenter.lost() {
                let MprWindow {
                    window,
                    mut presenter,
                    ..
                } = *w;
                for view in 0..3 {
                    presenter.clear_image(view);
                }
                // No frame of the old series may stay on the surface: when the window is shown
                // again an empty frame is visible. If it cannot be presented, the window is not
                // kept (the risk of old content outweighs the memory growth).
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
    }

    /// Is the kept window this identity (its events are ignored).
    /// Diagnostics: are there no image and no interface at all in the last present of the kept
    /// surface (`None`: nothing is kept).
    #[doc(hidden)]
    pub fn parked_blank(&self) -> Option<bool> {
        self.parked.as_ref().map(|(_, p)| p.last_present == (0, 0))
    }

    pub fn is_parked(&self, id: WindowId) -> bool {
        self.parked.as_ref().is_some_and(|(w, _)| w.id() == id)
    }

    /// While the device is being renewed: the kept surface bound to the old device is dropped.
    pub fn discard_parked(&mut self) {
        self.parked = None;
    }

    /// When a study closes: the window closes, and the cached volumes of that index are released.
    pub fn close_study(&mut self, indexes: &[u64]) {
        self.close();
        self.forget_verdicts();
        for &uid in indexes {
            self.drop_index(uid);
        }
    }

    /// Only the window of the selected series (or the one waiting to open) closes.
    pub fn close_series(&mut self, own: impl Fn(&lean_series_volume::SeriesRef) -> bool) {
        if self.window.as_ref().is_some_and(|w| own(&w.series))
            || self.want.as_ref().is_some_and(|w| own(&w.key))
        {
            self.close();
        }
    }

    /// The cached volumes of the index are released (when no study uses the index any more).
    pub fn drop_index(&mut self, uid: u64) {
        if let Some(p) = &self.provider {
            lean_mpr::reaper::dispose(p.close_index(uid));
        }
    }

    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }
}

pub enum Phase2 {
    Preparing,
    Ready,
    Failed(String),
}

/// Window state: the last frames uploaded to textures (drawing uses only these).
/// The longest wait so that two planes are presented together.
const HOLD: Duration = Duration::from_millis(6);

pub struct MprWindow {
    pub asked: std::cell::RefCell<std::collections::BTreeMap<u32, u32>>,
    /// Input queued new MPR work; the draw happens when the frame is published (`Ev::Mpr`). Because
    /// the overlay is drawn from the presented frame, an intermediate draw brings no visual change
    /// and only waits for VSync.
    deferred: bool,
    /// In a deferred draw one plane has arrived and the other is awaited: at most `HOLD` from this
    /// moment.
    hold: Option<Instant>,
    pub window: Arc<Window>,
    ctx: egui::Context,
    state: egui_winit::State,
    pub presenter: Presenter,
    proxy: EventLoopProxy<Ev>,
    manager: Arc<ResourceManager>,
    pub label: String,
    pub series: SeriesRef,
    /// PNG export (dialog, pending export).
    pub save: crate::saving::Saver,
    pub close_requested: bool,
    pub volume_id: u64,
    ticket: CancelOnDrop,
    /// The experimental build with varying spacing (uncached); cancelled when dropped.
    irregular_job: Option<irregular::Job>,
    /// Is this window the experimental view with varying spacing (permanent warning from opening
    /// on).
    pub experimental: bool,
    pub phase: Phase2,
    pub session: Option<Session>,
    pub ctl: Controller,
    /// The frame uploaded to the texture and used for drawing (with its publication sequence
    /// number).
    pub shown: [Option<Arc<Frame>>; 3],
    layout: Layout,
    center_rect: lean_mpr::view::Rect,
    initial_voi: Voi,
    start: Option<lean_mpr::Vec3>,
    preset: PresetRef,
    modifiers: ModifiersState,
    pub cursor: (f64, f64),
    pub started: Instant,
    pub ready_after: Option<Duration>,
    pub first_frames: Option<Duration>,
    pub stats: WindowStats,
    repaint_at: Option<Instant>,
    backoff: Backoff,
    /// The moment a texture that could not be uploaded will be retried.
    upload_at: Option<Instant>,
    upload_backoff: Backoff,
    fonts_ok: bool,
    pub quads_last: Vec<(u64, ImageQuad)>,
}

/// Diagnostics (`--mpr-latency`): a presented frame.
pub struct FrameLog {
    pub draw_start: Instant,
    pub presented: Instant,
    pub size: (u32, u32),
    /// Job sequence numbers and time stamps of the images on screen.
    pub seq: [u64; 3],
    pub timing: [Option<lean_mpr::engine::Timing>; 3],
}

#[derive(Default)]
pub struct WindowStats {
    pub log: Option<Vec<FrameLog>>,
    pub uploads: u64,
    pub upload_bytes: u64,
    pub upload_us_total: u64,
    pub upload_us_max: u64,
    pub presents: u64,
    pub draws: u64,
    pub ui_us_total: u64,
    pub ui_us_max: u64,
}

pub enum Flow {
    Keep,
    Close,
}

/// The error text shown on screen for MPR.
pub fn build_error_text(e: &BuildError) -> String {
    match e {
        BuildError::Budget(m) => format!("Not enough memory; the volume could not be built ({m})."),
        BuildError::Source { index, problem } => {
            let what = match problem {
                SourceProblem::NotFound => "not found",
                SourceProblem::Changed => "changed after it was opened",
                SourceProblem::Io => "could not be read",
            };
            format!(
                "The volume could not be built: the source file of slice {} {what}. Open the \
                 series again.",
                index + 1
            )
        }
        BuildError::Mismatch { index, .. } => format!(
            "The volume could not be built: the file of slice {} does not match the listed series.",
            index + 1
        ),
        BuildError::Decode { index, .. } => format!(
            "The volume could not be built: the image data of slice {} could not be decoded.",
            index + 1
        ),
        BuildError::Format { index, .. } => format!(
            "The volume could not be built: the format of slice {} does not match the others.",
            index + 1
        ),
        BuildError::Volume(_) => "The volume could not be built: the slices do not form a single \
                                  volume."
            .into(),
        BuildError::Cancelled => "Volume preparation was cancelled.".into(),
        BuildError::Shutdown => "Volume preparation was closed.".into(),
    }
}

pub struct OpenArgs<'a> {
    pub parked: Option<(Arc<Window>, Presenter)>,
    pub el: &'a ActiveEventLoop,
    pub proxy: EventLoopProxy<Ev>,
    pub presenter: &'a Presenter,
    pub manager: Arc<ResourceManager>,
    pub font: Option<Vec<u8>>,
    pub provider: Arc<VolumeProvider>,
    pub want: Want,
    pub kind: Kind,
    /// Return of memory in the experimental build (the same as the provider).
    pub reclaim: Option<lean_series_volume::ReclaimFn>,
    pub volume_id: u64,
    pub size: (f64, f64),
    /// If the main window is maximized, this window opens that way too.
    pub maximized: bool,
}

impl MprWindow {
    pub fn open(a: OpenArgs<'_>) -> Result<Box<Self>, String> {
        let experimental = matches!(a.kind, Kind::Irregular(_));
        let title = if experimental {
            format!("{TITLE} · {} · {IRREGULAR_BANNER}", a.want.label)
        } else {
            format!("{TITLE} · {}", a.want.label)
        };
        let attributes = Window::default_attributes()
            .with_title(&title)
            .with_maximized(a.maximized)
            .with_inner_size(LogicalSize::new(a.size.0, a.size.1))
            .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1));
        let (window, presenter) = match a.parked {
            // Vulkan: the kept window and surface are reused (see `Hub::close`).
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
                let window = Arc::new(
                    a.el.create_window(crate::brand::dress(attributes))
                        .map_err(|e| format!("The MPR window could not be opened: {e}"))?,
                );
                let size = window.inner_size();
                let presenter = a
                    .presenter
                    .sibling(window.clone(), (size.width, size.height))
                    .map_err(|e| format!("The MPR surface could not be created: {e}"))?;
                (window, presenter)
            }
        };
        let ctx = egui::Context::default();
        let fonts_ok = a.font.is_some();
        if let Some(font) = a.font {
            ui::install(&ctx, font);
        }
        let state = ui::state(&ctx, &window);
        let voi = match a.want.window {
            Some((c, w)) => Voi {
                center: c,
                width: w,
                invert: a.want.invert ^ a.kind.monochrome1(),
            },
            None => Voi {
                center: 40.0,
                width: 400.0,
                invert: a.want.invert ^ a.kind.monochrome1(),
            },
        }
        .sanitized();
        let wake = {
            let proxy = a.proxy.clone();
            move || {
                let _ = proxy.send_event(Ev::Mpr);
            }
        };
        let progress: lean_series_volume::ProgressFn = {
            let wake = wake.clone();
            Arc::new(move |_p: Progress| wake())
        };
        let done: lean_series_volume::DoneFn = {
            let wake = wake.clone();
            Arc::new(wake)
        };
        let mut irregular_job = None;
        let (ticket, phase) = match &a.kind {
            Kind::Regular(_) => {
                match a
                    .provider
                    .request(&a.want.index, &a.want.key, Some(progress), Some(done))
                {
                    Ok(t) => (Some(t), Phase2::Preparing),
                    Err(RequestError::Rejected(r)) => {
                        (None, Phase2::Failed(format!("MPR is not available: {r}")))
                    }
                    Err(RequestError::Closed) => (
                        None,
                        Phase2::Failed("The volume provider is closed.".into()),
                    ),
                }
            }
            Kind::Irregular(plan) => {
                let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake.clone());
                match irregular::Job::start(a.manager.clone(), plan.clone(), a.reclaim, wake) {
                    Ok(j) => {
                        irregular_job = Some(j);
                        (None, Phase2::Preparing)
                    }
                    Err(e) => (None, Phase2::Failed(e)),
                }
            }
        };
        let mut w = Box::new(Self {
            asked: Default::default(),
            deferred: false,
            hold: None,
            window,
            ctx,
            state,
            presenter,
            proxy: a.proxy,
            manager: a.manager,
            label: a.want.label,
            series: a.want.key.clone(),
            save: Default::default(),
            close_requested: false,
            volume_id: a.volume_id,
            ticket: CancelOnDrop(ticket),
            irregular_job,
            experimental,
            phase,
            session: None,
            ctl: Controller::presented_only(),
            backoff: Backoff::default(),
            upload_at: None,
            upload_backoff: Backoff::default(),
            shown: [None, None, None],
            layout: Layout::split(lean_mpr::view::Rect::new(0.0, 0.0, 1.0, 1.0), None, true),
            center_rect: lean_mpr::view::Rect::new(0.0, 0.0, 1.0, 1.0),
            initial_voi: voi,
            start: a.want.start,
            preset: PresetRef::Builtin(0),
            modifiers: ModifiersState::empty(),
            cursor: (0.0, 0.0),
            started: Instant::now(),
            ready_after: None,
            first_frames: None,
            stats: WindowStats::default(),
            repaint_at: None,
            fonts_ok,
            quads_last: Vec::new(),
        });
        // A small volume or a cache hit: the ticket may already be resolved.
        w.poll();
        w.ask();
        Ok(w)
    }

    fn scale(&self) -> f64 {
        // The egui zoom counts too: image rectangles must be at the same scale as the interface.
        self.window.scale_factor() * f64::from(self.ctx.zoom_factor())
    }

    #[track_caller]
    pub fn redraw(&self) {
        self.ask();
    }

    /// Every redraw the window asks for itself, by source line (the idle-redraw diagnostic).
    #[track_caller]
    pub(crate) fn ask(&self) {
        *self
            .asked
            .borrow_mut()
            .entry(std::panic::Location::caller().line())
            .or_insert(0) += 1;
        self.window.request_redraw();
    }

    pub fn progress(&self) -> Option<Progress> {
        match &self.irregular_job {
            Some(j) => j.progress(),
            None => self.ticket.as_ref().map(Ticket::progress),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.phase, Phase2::Ready)
    }

    /// Progress of ticket and session. `true`: there is a visual change.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if matches!(self.phase, Phase2::Preparing) {
            let outcome = match (&*self.ticket, &self.irregular_job) {
                (Some(t), _) => t.try_take().map(|o| o.map(Source::Regular)),
                (None, Some(j)) => j.try_take().map(|o| o.map(Source::Irregular)),
                (None, None) => None,
            };
            if let Some(outcome) = outcome {
                *self.ticket = None;
                self.irregular_job = None;
                match outcome {
                    Ok(source) => self.start_session(source),
                    Err(e) => self.phase = Phase2::Failed(build_error_text(&e)),
                }
                changed = true;
            }
        }
        if let Some(s) = &mut self.session {
            changed |= s.poll() > 0;
        }
        changed |= self.upload();
        // Deferred draw: if the job finished without producing a publication (for example the same
        // result), one draw still happens.
        if self.deferred && self.session.as_ref().is_some_and(Session::is_settled) {
            self.deferred = false;
            changed = true;
        }
        // If the other plane of the same input is awaited too, the present is held briefly
        // (crosshair: two planes, one present).
        if changed && self.deferred {
            let busy = self.session.as_ref().is_some_and(|s| s.pending_jobs() > 0);
            let since = *self.hold.get_or_insert_with(Instant::now);
            if busy && since.elapsed() < HOLD {
                return false;
            }
        }
        if changed {
            self.hold = None;
        }
        changed
    }

    /// If the input queued work, defer the draw; if it did not (zoom, pan, highlighting), draw at
    /// once.
    #[track_caller]
    fn after_input(&mut self, before: u64) {
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.last_seq() != before)
        {
            self.deferred = true;
        } else {
            self.ask();
        }
    }

    fn seq(&self) -> u64 {
        self.session.as_ref().map_or(0, Session::last_seq)
    }

    fn start_session(&mut self, source: Source) {
        let g = source.grid();
        // Start cursor: the volume center, snapped to a source slice (C++: an exact slice). For an
        // irregular source `k` is a fractional source index; the rounded `k` is the position of a
        // real source slice.
        let center = {
            let (i, j, k) = (
                (f64::from(g.nx()) - 1.0) / 2.0,
                (f64::from(g.ny()) - 1.0) / 2.0,
                self.start
                    .and_then(|p| g.index(p))
                    .map_or((g.nz() as f64 - 1.0) / 2.0, |i| i.k)
                    .round()
                    .clamp(0.0, g.nz() as f64 - 1.0),
            );
            g.world(i, j, k)
        };
        let wake = {
            let proxy = self.proxy.clone();
            Arc::new(move || {
                let _ = proxy.send_event(Ev::Mpr);
            }) as Arc<dyn Fn() + Send + Sync>
        };
        let workers = std::thread::available_parallelism()
            .map_or(2, std::num::NonZero::get)
            .clamp(1, 8);
        self.session = Some(Session::new(
            source,
            self.manager.clone(),
            self.volume_id,
            center,
            self.initial_voi,
            workers,
            wake,
        ));
        self.phase = Phase2::Ready;
        self.ready_after = Some(self.started.elapsed());
    }

    /// Uploads newly published frames to textures; drawing and interaction rely ONLY on uploaded
    /// frames.
    fn upload(&mut self) -> bool {
        // Waiting for the retry time of a failed upload.
        if self.upload_at.is_some_and(|at| at > Instant::now()) {
            return false;
        }
        let Some(s) = &mut self.session else {
            return false;
        };
        let mut changed = false;
        for view in 0..3 {
            let Some(frame) = s.frame(view).cloned() else {
                continue;
            };
            let have = self.shown[view].as_ref().map(|f| f.meta.publish_seq);
            if have == Some(frame.meta.publish_seq) {
                continue;
            }
            let plane = frame.meta.plane;
            // The texture is rewritten only if the image (image_seq) changed; the same pixels + a
            // new overlay are cheap.
            let same_image = self.shown[view]
                .as_ref()
                .is_some_and(|f| f.meta.image_seq == frame.meta.image_seq);
            if !same_image {
                let t = Instant::now();
                if let Err(e) = self.presenter.set_gray8(
                    view as u64,
                    frame.image.gray.as_slice(),
                    plane.width,
                    plane.height,
                ) {
                    // An old texture must not wear the new geometry. A memory shortage can be
                    // temporary: it is retried a limited number of times, then the error is shown
                    // and the MPR command renews the window.
                    self.presenter.clear_image(view as u64);
                    self.shown[view] = None;
                    match self.upload_backoff.next() {
                        Some(d) => self.upload_at = Instant::now().checked_add(d),
                        None => {
                            self.phase = Phase2::Failed(format!(
                                "The image texture could not be \
                                                                 uploaded: {e}"
                            ));
                        }
                    }
                    return true;
                }
                let us = t.elapsed().as_micros() as u64;
                self.stats.uploads += 1;
                self.stats.upload_bytes += frame.image.gray.as_slice().len() as u64;
                self.stats.upload_us_total += us;
                self.stats.upload_us_max = self.stats.upload_us_max.max(us);
            }
            // If the plane changed, a half-finished measurement that is not visible in that plane
            // is dropped.
            s.measurements.drop_draft_if_hidden(view, &plane);
            self.shown[view] = Some(frame);
            changed = true;
        }
        self.upload_backoff.reset();
        if changed && self.first_frames.is_none() && self.shown.iter().all(Option::is_some) {
            self.first_frames = Some(self.started.elapsed());
        }
        changed
    }

    // ---------------------------------------------------------------- events

    pub fn on_event(&mut self, event: WindowEvent) -> Flow {
        // While a text or number field is being typed in, keys belong to the interface; otherwise
        // to the window.
        let key = matches!(&event, WindowEvent::KeyboardInput { .. });
        let typing = key && self.typing();
        let own_key = key && !typing;
        // For mouse events in the image area the handler decides about drawing (`after_input`).
        let at = match &event {
            WindowEvent::CursorMoved { position, .. } => {
                let k = self.scale();
                Some((position.x / k, position.y / k))
            }
            WindowEvent::MouseWheel { .. } | WindowEvent::MouseInput { .. } => Some(self.cursor),
            _ => None,
        };
        let in_image = at.is_some_and(|p| !self.over_ui(p) && !self.over_ui(self.cursor));
        if !own_key
            && !matches!(event, WindowEvent::RedrawRequested)
            && self.state.on_window_event(&self.window, &event).repaint
            && !in_image
        {
            self.ask();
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
                _ => return self.window_event(event),
            }
            self.ask();
            return Flow::Keep;
        }
        if typing {
            return Flow::Keep;
        }
        self.window_event(event)
    }

    /// Do keys belong to the interface (the save dialog or a focused field).
    pub(crate) fn typing(&self) -> bool {
        self.save.modal() || self.ctx.egui_wants_keyboard_input()
    }

    fn window_event(&mut self, event: WindowEvent) -> Flow {
        match event {
            WindowEvent::CloseRequested => return Flow::Close,
            WindowEvent::Resized(size) => {
                if (self.presenter.config.width, self.presenter.config.height)
                    != (size.width, size.height)
                {
                    self.presenter.resize(size.width, size.height);
                }
                self.ask();
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(false) => {
                self.ask();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Focused(false) => {
                self.release();
                self.ask();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let k = self.scale();
                self.cursor = (position.x / k, position.y / k);
                self.pointer_motion();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    MouseButton::Right => Button::Right,
                    _ => return Flow::Keep,
                };
                match state {
                    ElementState::Pressed => self.pointer_press(button),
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
            } if event.state == ElementState::Pressed => {
                return self.key(&crate::app::letter(&event.logical_key), event.repeat);
            }
            _ => {}
        }
        Flow::Keep
    }

    fn mods(&self) -> Mods {
        Mods {
            shift: self.modifiers.shift_key(),
            ctrl: self.modifiers.control_key(),
        }
    }

    /// Is the mouse over egui elements (menu / toolbar).
    fn over_ui(&self, p: (f64, f64)) -> bool {
        egui::Popup::is_any_open(&self.ctx)
            || !(p.0 >= self.center_rect.x0
                && p.0 <= self.center_rect.x1
                && p.1 >= self.center_rect.y0
                && p.1 <= self.center_rect.y1)
    }

    pub fn pointer_motion(&mut self) {
        self.poll_quiet();
        let (pos, layout) = (self.cursor, self.layout);
        let active = self.ctl.dragging() || !self.over_ui(pos);
        let before = self.seq();
        let Some(s) = &mut self.session else { return };
        if active {
            self.ctl.motion(s, &layout, pos, Instant::now());
            self.after_input(before);
        }
    }

    pub fn pointer_press(&mut self, button: Button) {
        self.poll_quiet();
        let (pos, layout, mods) = (self.cursor, self.layout, self.mods());
        if self.over_ui(pos) {
            return;
        }
        let before = self.seq();
        let Some(s) = &mut self.session else { return };
        self.ctl
            .press(s, &layout, pos, button, mods, Instant::now());
        self.after_input(before);
    }

    pub fn pointer_release(&mut self, button: Button) {
        let (pos, layout) = (self.cursor, self.layout);
        let Some(s) = &mut self.session else { return };
        self.ctl.release(s, &layout, pos, button);
        self.ask();
    }

    pub fn wheel(&mut self, units: f64) {
        self.poll_quiet();
        let (pos, layout, ctrl) = (self.cursor, self.layout, self.modifiers.control_key());
        if self.over_ui(pos) {
            return;
        }
        let before = self.seq();
        let Some(s) = &mut self.session else { return };
        self.ctl.wheel(s, &layout, pos, units, ctrl);
        self.after_input(before);
    }

    /// Take in the published frames before the interaction (visible geometry = the one in the
    /// texture).
    fn poll_quiet(&mut self) {
        if let Some(s) = &mut self.session {
            s.poll();
        }
        self.upload();
    }

    pub fn key(&mut self, key: &Key, repeat: bool) -> Flow {
        let ctrl = self.modifiers.control_key();
        let text = match key {
            Key::Character(c) => c.to_lowercase(),
            _ => String::new(),
        };
        if ctrl && text == "w" {
            return Flow::Close;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                // First an open menu, then an operation in progress; if there is neither, the
                // window closes through the same path as X (also while preparing and on the error
                // screen). A held key does not close.
                self.ask();
                if egui::Popup::is_any_open(&self.ctx) {
                    egui::Popup::close_all(&self.ctx);
                } else if !self.session.as_mut().is_some_and(|s| self.ctl.escape(s)) && !repeat {
                    return Flow::Close;
                }
            }
            Key::Named(NamedKey::Delete) => self.act(paint::Act::ClearMeasures),
            _ if ctrl => {}
            _ => match text.as_str() {
                "s" => self.act(paint::Act::Tool(Measure::None)),
                "m" => self.act(paint::Act::Tool(Measure::Distance)),
                "a" => self.act(paint::Act::Tool(Measure::Area)),
                "l" => self.act(paint::Act::Guides),
                "f" => self.act(paint::Act::Fit),
                "r" => self.act(paint::Act::ResetWindow),
                "i" => self.act(paint::Act::Invert),
                _ => {}
            },
        }
        Flow::Keep
    }

    /// Toolbar and keyboard commands.
    pub fn modifiers(&self) -> ModifiersState {
        self.modifiers
    }

    /// A message shown in the status bar for a few seconds.
    pub fn say(&mut self, text: String) {
        self.ctl.message = Some((text, Instant::now()));
        self.ask();
    }

    /// The view to save; `None` while computation or presentation is in progress.
    pub fn save_view(&self) -> Option<crate::saving::View> {
        if !self.settled() {
            return None;
        }
        let edge = |wide: bool| {
            crate::saving::bounds(&self.save_frames(wide)).map_or((1.0, 1.0), |b| (b.w, b.h))
        };
        let shown = self.layout.visible.iter().filter(|v| **v).count();
        let s = self.session.as_ref()?;
        Some(crate::saving::View {
            source: "MPR window",
            scopes: [
                "Active Plane".into(),
                if shown > 1 {
                    format!("Whole View ({shown} planes)")
                } else {
                    String::new()
                },
            ],
            pixels: [edge(false), edge(true)],
            lock: self.save_lock(),
            guides: Some(self.ctl.guides),
            measures: (0..3).any(|v| !s.measurements.list(v).is_empty()),
            most: self.presenter.longest_edge(),
        })
    }

    fn save_lock(&self) -> Vec<(u64, u64)> {
        (0..3)
            .map(|v| {
                let seq = self.shown[v].as_ref().map_or(0, |f| f.meta.publish_seq);
                (v as u64, seq)
            })
            .collect()
    }

    fn save_frames(&self, wide: bool) -> Vec<PhysRect> {
        let k = self.scale();
        let active = self.session.as_ref().map(|s| s.active());
        (0..3)
            .filter(|&v| self.layout.visible[v] && (wide || active == Some(v)))
            .map(|v| {
                let r = self.layout.rects[v];
                PhysRect {
                    x: r.x0 * k,
                    y: r.y0 * k,
                    w: r.width() * k,
                    h: r.height() * k,
                }
            })
            .collect()
    }

    /// A drag in progress ends: focus is gone or the save dialog opened (the release event may
    /// never arrive).
    pub(crate) fn release(&mut self) {
        if let Some(s) = &mut self.session {
            self.ctl.focus_lost(s);
        }
        self.modifiers = ModifiersState::empty();
    }

    /// Builds the confirmed export from the allow-listed layers and draws it at the target size.
    fn run_save(&mut self) {
        let Some((save, identity)) = self.save.pending.take() else {
            return;
        };
        if save.lock.panes != self.save_lock() {
            self.say(format!("Save failed: {}.", crate::saving::CHANGED));
            self.ask();
            return;
        }
        if let Some(all) = crate::saving::bounds(&self.save_frames(save.wide)) {
            self.save.scale = self.scale() * save.size.target(all.w, all.h).1;
        }
        self.save.layers = Some((save.layers, identity));
        let mut input = self.state.take_egui_input(&self.window);
        input.events.push(egui::Event::PointerGone);
        let ctx = self.ctx.clone();
        let mut layout = (self.layout, self.center_rect);
        let out = ctx.run_ui(input, |root| {
            let _ = paint::ui(self, root, &mut layout);
        });
        self.save.layers = None;
        self.presenter.take_textures(out.textures_delta);
        let (quads, frames) = (self.quads(), self.save_frames(save.wide));
        let shot = crate::saving::scene(
            &ctx,
            out.shapes,
            out.pixels_per_point,
            &quads,
            &frames,
            save.size,
        )
        .ok_or("the image area is empty".to_string())
        .and_then(|(scene, size)| {
            let kept = scene.frames.clone();
            let grab = self.presenter.shoot(scene, size)?;
            Ok(crate::saving::Shot::new(
                grab,
                kept,
                save,
                crate::saving::Origin::Mpr,
            ))
        });
        match shot {
            Ok(s) => self.save.shot = Some(Box::new(s)),
            Err(e) => self.say(format!("Save failed: {e}.")),
        }
        self.ask();
    }

    pub fn act(&mut self, act: paint::Act) {
        use paint::Act;
        if matches!(act, Act::Close) {
            return;
        }
        if matches!(act, Act::Save) {
            self.save.asked = Some(Instant::now());
            return self.ask();
        }
        let Some(s) = &mut self.session else { return };
        match act {
            Act::Tool(t) => self.ctl.set_tool(s, t),
            Act::ClearMeasures => s.measurements.clear(),
            Act::Guides => self.ctl.guides = !self.ctl.guides,
            Act::ResetPlanes => self.ctl.reset_planes(s),
            Act::Fit => self.ctl.fit(s),
            Act::Preset(r) => {
                // The preset is shared with the main window; if it has been deleted the window does
                // not change.
                let Some(window) = presets::window(r) else {
                    return;
                };
                self.preset = r;
                if let Some((c, w)) = window {
                    s.set_voi(c, w);
                } else {
                    s.set_voi(self.initial_voi.center, self.initial_voi.width);
                }
            }
            Act::ResetWindow => {
                self.preset = PresetRef::Builtin(0);
                s.set_voi(self.initial_voi.center, self.initial_voi.width);
            }
            Act::Invert => {
                let now = s.requested().voi.invert;
                s.set_invert(!now);
            }
            Act::Close | Act::Save => {}
        }
        self.ask();
    }

    // ---------------------------------------------------------------- drawing

    fn seen_now(&self) -> control::Seen {
        control::Seen {
            frames: self.shown.clone(),
            views: self.session.as_ref().map(|s| s.views).unwrap_or_default(),
            layout: self.layout,
        }
    }

    fn quads(&self) -> Vec<(u64, ImageQuad)> {
        let k = self.scale();
        let mut out = Vec::new();
        for view in 0..3 {
            if !self.layout.visible[view] {
                continue;
            }
            let (Some(frame), Some(s)) = (&self.shown[view], &self.session) else {
                continue;
            };
            let Some(map) =
                lean_mpr::view::Map::new(self.layout.area(view), &frame.meta.plane, &s.views[view])
            else {
                continue;
            };
            let phys = |r: lean_mpr::view::Rect| PhysRect {
                x: r.x0 * k,
                y: r.y0 * k,
                w: r.width() * k,
                h: r.height() * k,
            };
            let clip = self.layout.rects[view];
            let scale = map.rect.width() * k / f64::from(frame.meta.plane.width);
            out.push((
                view as u64,
                ImageQuad {
                    rect: phys(map.rect),
                    clip: phys(clip),
                    // Pixel squares are visible when enlarged, and it is smooth when reduced.
                    smooth: scale < 3.0,
                    turn: crate::gpu::IDENTITY,
                },
            ));
        }
        out
    }

    fn draw(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let started = Instant::now();
        self.deferred = false;
        self.hold = None;
        self.poll();
        self.run_save();
        self.stats.draws += 1;
        let ppp = self.scale() as f32;
        let mut quads = None;
        let mut paint = if self.fonts_ok {
            let input = self.state.take_egui_input(&self.window);
            let ctx = self.ctx.clone();
            let mut acts = Vec::new();
            let mut layout = (self.layout, self.center_rect);
            let out = ctx.run_ui(input, |root| {
                acts = paint::ui(self, root, &mut layout);
            });
            self.layout = layout.0;
            self.center_rect = layout.1;
            self.state
                .handle_platform_output(&self.window, out.platform_output);
            self.repaint_at = None;
            if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
                if v.repaint_delay.is_zero() {
                    self.ask();
                } else {
                    self.repaint_at = Instant::now().checked_add(v.repaint_delay);
                }
            }
            // Image rectangles are taken from the state in which the overlays were drawn (commands
            // are applied afterwards).
            quads = Some((self.quads(), self.seen_now()));
            if !acts.is_empty() {
                self.ask();
            }
            for a in acts {
                if a == paint::Act::Close {
                    self.close_requested = true;
                }
                self.act(a);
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
        let ui_us = started.elapsed().as_micros() as u64;
        self.stats.ui_us_total += ui_us;
        self.stats.ui_us_max = self.stats.ui_us_max.max(ui_us);
        let (quads, seen) = quads.unwrap_or_else(|| (self.quads(), self.seen_now()));
        self.presenter.frame_id = self.stats.draws;
        match self.presenter.present(&mut paint, &quads) {
            Presented::Yes => {
                self.ctl.seen = Some(seen);
                self.backoff.reset();
                self.stats.presents += 1;
                let entry = self.stats.log.is_some().then(|| FrameLog {
                    draw_start: started,
                    presented: Instant::now(),
                    size: (self.presenter.config.width, self.presenter.config.height),
                    seq: std::array::from_fn(|v| {
                        self.shown[v].as_ref().map_or(0, |f| f.meta.image_seq)
                    }),
                    timing: std::array::from_fn(|v| self.shown[v].as_ref().map(|f| f.image.timing)),
                });
                if let (Some(log), Some(e)) = (&mut self.stats.log, entry) {
                    log.push(e);
                }
            }
            // Requesting again at once would spin the CPU on a permanent surface error.
            Presented::Retry | Presented::TimedOut => {
                // The same growing delay as 2D; once the retries are used up, once per second (so
                // that it recovers without input too).
                let delay = self.backoff.next().unwrap_or(Duration::from_secs(1));
                self.repaint_at = Instant::now().checked_add(delay);
            }
            Presented::Skipped => {}
        }
        self.quads_last = quads;
    }

    /// Requests the deferred draw if its time has come; returns the time of the next wake-up.
    pub fn tick(&mut self) -> Option<Instant> {
        if self.repaint_at.is_some_and(|at| at <= Instant::now()) {
            self.repaint_at = None;
            self.ask();
        }
        if self.upload_at.is_some_and(|at| at <= Instant::now()) {
            self.upload_at = None;
            self.upload();
            self.ask();
        }
        [self.repaint_at, self.upload_at]
            .into_iter()
            .flatten()
            .min()
    }

    /// The volume this window displays.
    #[doc(hidden)]
    pub fn volume(&self) -> Option<Arc<lean_volume::Volume>> {
        self.session.as_ref().and_then(Session::volume)
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// TEST: sets the modifier keys directly (the same field as `ModifiersChanged` on the real
    /// event path).
    /// TEST (screenshot): forces the phase to show the "failed" screen through the real drawing
    /// path.
    #[doc(hidden)]
    pub fn test_force_failed(&mut self, text: &str) {
        self.phase = Phase2::Failed(text.into());
    }

    pub fn set_mods(&mut self, ctrl: bool, shift: bool) {
        let mut m = ModifiersState::empty();
        m.set(ModifiersState::CONTROL, ctrl);
        m.set(ModifiersState::SHIFT, shift);
        self.modifiers = m;
    }

    /// Is the texture of every drawn view the same as the last frame published by the session, and
    /// is no work left.
    /// Diagnostics: the text of a preparation or drawing error.
    pub fn failure(&self) -> Option<&str> {
        match &self.phase {
            Phase2::Failed(m) => Some(m),
            _ => None,
        }
    }

    pub fn settled(&self) -> bool {
        let Some(s) = &self.session else { return false };
        s.is_settled()
            && (0..3).all(|v| {
                let seen = self.ctl.seen.as_ref().and_then(|p| p.frames[v].as_ref());
                matches!((seen, &self.shown[v]), (Some(a), Some(b)) if a.meta.publish_seq == b.meta.publish_seq)
            })
            && (0..3).all(|v| {
                matches!((s.frame(v), &self.shown[v]), (Some(a), Some(b)) if a.meta.publish_seq == b.meta.publish_seq)
            })
    }

    /// TEST: draws the same composition to an intermediate target and reads it (not a screen
    /// capture).
    pub fn capture(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        self.poll();
        let input = self.state.take_egui_input(&self.window);
        let ctx = self.ctx.clone();
        let mut layout = (self.layout, self.center_rect);
        let out = ctx.run_ui(input, |root| {
            let _ = paint::ui(self, root, &mut layout);
        });
        self.layout = layout.0;
        self.center_rect = layout.1;
        let mut paint = UiPaint {
            jobs: ctx.tessellate(out.shapes, out.pixels_per_point),
            textures: out.textures_delta,
            pixels_per_point: out.pixels_per_point,
        };
        let quads = self.quads();
        self.presenter.capture(&mut paint, &quads)
    }

    /// Is work in progress (queue / preparation): to show it in the status bar.
    pub fn busy(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.is_settled())
    }
}

/// Preparation is cancelled when the ticket is dropped. (`MprWindow` has no `Drop` of its own, so
/// that window and surface can be detached and kept at close. When the session is dropped, frames
/// and volume go to `reaper`.)
struct CancelOnDrop(Option<Ticket>);

impl std::ops::Deref for CancelOnDrop {
    type Target = Option<Ticket>;
    fn deref(&self) -> &Option<Ticket> {
        &self.0
    }
}
impl std::ops::DerefMut for CancelOnDrop {
    fn deref_mut(&mut self) -> &mut Option<Ticket> {
        &mut self.0
    }
}
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(t) = &self.0 {
            t.cancel();
        }
    }
}
