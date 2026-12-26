//! 12H Virtual Endoscopy: a camera inside the airways of a CT volume. Experimental. The mathematics
//! is `lean_volume::endo`, the picture `lean_gpu::endo`; `state` holds the work, `work` computes
//! beside the interface; this module is the window and its events.

pub mod check;
mod inner;
mod overlay;
mod panel;
mod state;
mod work;

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_geometry::Vec3;
use lean_gpu::{GpuCache, WgpuTransport};
use lean_mpr::view::{Rect, ZOOM_PER_UNIT};
use lean_resources::ResourceManager;
use lean_series_volume::{Progress, RequestError, SeriesRef, Ticket, VolumeProvider};
use lean_volume::Volume;
use lean_volume::endo::look::FOV;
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
use crate::vessel::views::{self, Recipe};
use crate::view::Rect as PhysRect;
use inner::{Inner, Shot};
use panel::Act;
use state::{FAST, STEP, State, Tip, Tool, V};
use work::{Purpose, Worker};

pub const NAME: &str = "Virtual Endoscopy";
pub const TITLE: &str = "LeanDicom — Virtual Endoscopy · Virtual Bronchoscopy (experimental)";
/// How close a click has to come to a mark, points.
const REACH: f64 = 11.0;
/// Narrower than this the source slices move behind tabs, points.
const NARROW: f64 = 620.0;
/// Millimeters along the route for one point of a scan with Shift.
const SCAN: f64 = 0.3;

#[derive(Default)]
pub struct Hub {
    pub want: Option<Want>,
    pub window: Option<Box<EndoWindow>>,
    parked: Option<(Arc<Window>, Presenter)>,
    gpu: Option<Arc<GpuCache<WgpuTransport>>>,
    /// Demonstration only: start and aim in the synthetic airways of a volume.
    pub demo: Option<fn(&Volume) -> Vec<Vec3>>,
    pub opens: u64,
    pub closes: u64,
    pub last_error: String,
    pub shots: Vec<saving::Shot>,
    pub lost_save: Option<String>,
}

impl Hub {
    pub fn set_gpu(&mut self, cache: Option<Arc<GpuCache<WgpuTransport>>>) {
        self.gpu = cache;
    }

    pub fn restyle(&mut self) {
        if let Some(w) = self.window.as_mut() {
            crate::theme::install(&w.ctx);
            w.window.request_redraw();
        }
    }

    pub fn close(&mut self) {
        self.want = None;
        let Some(mut w) = self.window.take() else {
            return;
        };
        self.closes += 1;
        if w.save.pending.is_some() {
            self.lost_save = Some("The Virtual Endoscopy window was closed".into());
        }
        self.shots.extend(w.save.shot.take().map(|s| *s));
        if let Some(s) = &w.state {
            // Whatever still runs ends now; its thread is waited for on the reaper.
            s.worker.cancel();
        }
        lean_mpr::reaper::dispose((
            w.state.take(),
            w.inner.take(),
            std::mem::take(&mut w.pictures),
        ));
        // Same rule as the other windows (09G.2): a Vulkan surface is kept hidden and blank.
        if w.presenter.info.backend == "Vulkan" && !w.presenter.lost() {
            let EndoWindow {
                window,
                mut presenter,
                ..
            } = *w;
            for v in V::ALL {
                presenter.clear_image(v.id());
            }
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
        let parked = self.parked.take();
        let mut w = EndoWindow::open(
            want, parked, el, proxy, main, manager, font, provider, size, maximized,
        )?;
        w.gpu.clone_from(&self.gpu);
        w.demo = self.demo;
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

/// The picture of a source slice: its values, and with which window they were sent to the screen.
struct Picture {
    recipe: Recipe,
    values: Vec<f32>,
    sent: Option<(f64, f64)>,
}

pub enum Drag {
    /// Looking around; a press without a move is a click.
    Look {
        moved: bool,
    },
    /// Along the route with Shift: where the press was and the camera stood.
    Scan {
        at: (f64, f64),
        from: f64,
    },
    Pan {
        v: V,
        moved: bool,
    },
    Stop {
        index: usize,
        v: V,
        moved: bool,
    },
}

pub struct EndoWindow {
    pub window: Arc<Window>,
    pub(crate) ctx: egui::Context,
    egui: egui_winit::State,
    pub presenter: Presenter,
    pub label: String,
    pub series: SeriesRef,
    pub save: saving::Saver,
    pub close_requested: bool,
    /// Another series chosen in the main window, waiting for the user's word.
    pub offered: Option<Box<Want>>,
    pub accepted: Option<Box<Want>>,
    ticket: Option<Ticket>,
    pub phase: Phase,
    pub state: Option<Box<State>>,
    pub(crate) inner: Option<Inner>,
    gpu: Option<Arc<GpuCache<WgpuTransport>>>,
    manager: Arc<ResourceManager>,
    proxy: EventLoopProxy<Ev>,
    want_start: Option<Vec3>,
    pictures: Vec<(V, Picture)>,
    /// A source picture waits for its turn while the camera moves.
    stale: bool,
    turn: usize,
    pub places: Places,
    /// The demonstration offers to set the two points.
    pub demo: Option<fn(&Volume) -> Vec<Vec3>>,
    /// The aim of the demonstration, set when its start is there.
    demo_next: Option<Vec3>,
    pub bare: bool,
    pub narrow: bool,
    pub drag: Option<Drag>,
    last: (f64, f64),
    notches: f64,
    /// When the wheel or a key last moved the camera: the slices follow one in a frame.
    moved_at: Option<Instant>,
    pub cursor: (f64, f64),
    pub image_area: Rect,
    modifiers: InputModifiers,
    backoff: Backoff,
    repaint_at: Option<Instant>,
    hidden: bool,
    fonts_ok: bool,
    /// How often the window lost the keyboard: a flight that stopped then was not at fault.
    pub unfocused: u32,
    pub presents: u64,
    /// What the frame on screen shows (`State::version`).
    pub presented: Option<u64>,
    /// Milliseconds of the last frame: interface, pictures, presentation.
    pub timing: [f64; 3],
    pub started: Instant,
    pub volume_after: Option<Duration>,
    pub first_picture: Option<Duration>,
}

#[derive(Default)]
pub struct Places {
    pub views: Vec<(V, Rect)>,
}

fn layout(a: Rect, solo: Option<V>, tab: Option<V>) -> Vec<(V, Rect)> {
    if let Some(v) = tab.or(solo) {
        return vec![(v, a)];
    }
    // The inner view takes about two thirds; the three slices stand beside it.
    let split = (a.x0 + a.width() * 0.68).round();
    let h = a.height() / 3.0;
    let mut views = vec![(V::Inner, Rect::new(a.x0, a.y0, split - 1.0, a.y1))];
    for (i, v) in V::SOURCE.into_iter().enumerate() {
        let top = (a.y0 + h * i as f64).round();
        let bottom = (a.y0 + h * (i + 1) as f64).round() - if i < 2 { 2.0 } else { 0.0 };
        views.push((v, Rect::new(split + 1.0, top, a.x1, bottom)));
    }
    views
}

impl EndoWindow {
    #[allow(clippy::too_many_arguments)]
    fn open(
        want: Want,
        parked: Option<(Arc<Window>, Presenter)>,
        el: &ActiveEventLoop,
        proxy: EventLoopProxy<Ev>,
        main: &Presenter,
        manager: Arc<ResourceManager>,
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
                    |e| format!("The Virtual Endoscopy window could not be opened: {e}"),
                )?);
                let size = window.inner_size();
                let presenter = main
                    .sibling(window.clone(), (size.width, size.height))
                    .map_err(|e| {
                        format!("The Virtual Endoscopy surface could not be created: {e}")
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
                let _ = proxy.send_event(Ev::Endo);
            }
        };
        let kind = series_kind(&want.index, &want.key);
        // The air is told from the wall by calibrated values: nothing is prepared without them.
        let (ticket, phase) = if kind != SeriesKind::VerifiedHuCt {
            (
                None,
                Phase::Failed(
                    "Virtual bronchoscopy needs calibrated CT: this series has no verified HU \
                     values."
                        .into(),
                ),
            )
        } else {
            let progress: lean_series_volume::ProgressFn = {
                let wake = wake.clone();
                Arc::new(move |_: Progress| wake())
            };
            let done: lean_series_volume::DoneFn = Arc::new(wake);
            match provider.request(&want.index, &want.key, Some(progress), Some(done)) {
                Ok(t) => (Some(t), Phase::Preparing),
                Err(RequestError::Rejected(r)) => (
                    None,
                    Phase::Failed(format!("Virtual bronchoscopy is not available: {r}")),
                ),
                Err(RequestError::Closed) => {
                    (None, Phase::Failed("The volume provider is closed.".into()))
                }
            }
        };
        let w = Box::new(Self {
            window,
            ctx,
            egui,
            presenter,
            label: want.label,
            series: want.key,
            save: Default::default(),
            close_requested: false,
            offered: None,
            accepted: None,
            ticket,
            phase,
            state: None,
            inner: None,
            gpu: None,
            manager,
            proxy,
            want_start: want.start,
            pictures: Vec::new(),
            stale: false,
            turn: 0,
            places: Places::default(),
            demo: None,
            demo_next: None,
            bare: false,
            narrow: false,
            drag: None,
            last: (0.0, 0.0),
            notches: 0.0,
            moved_at: None,
            cursor: (0.0, 0.0),
            image_area: Rect::new(0.0, 0.0, 1.0, 1.0),
            modifiers: InputModifiers::default(),
            backoff: Backoff::default(),
            repaint_at: None,
            hidden: false,
            fonts_ok,
            unfocused: 0,
            presents: 0,
            presented: None,
            timing: [0.0; 3],
            started: Instant::now(),
            volume_after: None,
            first_picture: None,
        });
        w.window.request_redraw();
        Ok(w)
    }

    /// The button was pressed in the main window while this one is open.
    pub fn offer(&mut self, want: Want) {
        self.offered = (want.key != self.series).then(|| Box::new(want));
        self.redraw();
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

    fn wake(&self) -> impl Fn() + Send + Sync + 'static {
        let proxy = self.proxy.clone();
        move || {
            let _ = proxy.send_event(Ev::Endo);
        }
    }

    /// Takes the finished volume and the results of the worker. Returns whether to draw.
    pub fn poll(&mut self) -> bool {
        if let Some(s) = &mut self.state {
            let mut any = s.news();
            any |= self.inner.as_mut().is_some_and(Inner::poll);
            // The aim of the demonstration follows its start.
            if s.start().is_some()
                && s.seeking == 0
                && let Some(p) = self.demo_next.take()
            {
                s.ask(p, Purpose::Target);
                any = true;
            }
            return any;
        }
        if !matches!(self.phase, Phase::Preparing) {
            return false;
        }
        let Some(outcome) = self.ticket.as_ref().and_then(Ticket::try_take) else {
            return true;
        };
        self.ticket = None;
        match outcome {
            Ok(volume) => self.ready(volume),
            Err(e) => {
                eprintln!("Virtual Endoscopy volume: {e}");
                self.phase = Phase::Failed(crate::mpr::build_error_text(&e));
            }
        }
        true
    }

    fn ready(&mut self, volume: Arc<Volume>) {
        self.volume_after = Some(self.started.elapsed());
        let worker = match Worker::start(volume.clone(), self.manager.clone(), self.wake()) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("Virtual Endoscopy worker: {e}");
                self.phase = Phase::Failed("The computation thread could not be started.".into());
                return;
            }
        };
        self.inner = Some(Inner::start(volume.clone(), self.gpu.clone(), self.wake()));
        self.state = Some(Box::new(State::new(volume, worker, self.want_start)));
        self.phase = Phase::Ready;
    }

    pub fn winit_modifiers(&self) -> ModifiersState {
        let mut m = ModifiersState::empty();
        m.set(ModifiersState::CONTROL, self.modifiers.ctrl);
        m.set(ModifiersState::SHIFT, self.modifiers.shift);
        m.set(ModifiersState::ALT, self.modifiers.alt);
        m
    }

    /// A word under the inner picture when it is not the full one.
    pub(crate) fn inner_preview(&self) -> Option<String> {
        self.inner.as_ref().and_then(Inner::preview_text)
    }

    /// For the notes of a stopped window test.
    pub(crate) fn describe(&self) -> String {
        format!(
            "{}, occluded {}, {} presents, {:?}",
            match &self.phase {
                Phase::Ready => "ready",
                Phase::Failed(_) => "hata",
                Phase::Preparing => "waiting for the volume",
            },
            self.hidden,
            self.presents,
            self.state.as_ref().map(|s| (
                s.tip,
                s.doc.stops.len(),
                s.routing,
                s.seeking,
                s.playing,
                s.version,
                self.presented,
                self.stale,
                s.idle(),
                self.inner.as_ref().map(|i| (i.loading(), i.has_picture())),
                &s.note,
            )),
        )
    }

    fn inner_rect(&self) -> Option<Rect> {
        self.places
            .views
            .iter()
            .find(|v| v.0 == V::Inner)
            .map(|v| v.1)
    }

    /// The picture the inner view has to show now, `k` pixels for each point.
    fn shot(&self, k: f64) -> Option<Shot> {
        let s = self.state.as_ref()?;
        let (w, h) = views::pixels(self.inner_rect()?, k);
        Some(Shot {
            pose: s.pose()?,
            look: s.look(),
            size: (w as u32, h as u32),
        })
    }

    /// Nothing is left to compute and the newest state is on screen.
    pub fn settled(&self) -> bool {
        let Some(s) = &self.state else { return false };
        let inner = match (&self.inner, self.shot(self.scale())) {
            (Some(i), Some(shot)) => i.shows(&shot),
            (Some(i), None) => !i.loading(),
            _ => true,
        };
        s.idle() && !self.stale && inner && self.presented == Some(s.version)
    }

    // --- PNG ---

    pub fn save_view(&self) -> Option<saving::View> {
        if !self.settled() || self.drag.is_some() {
            return None;
        }
        let s = self.state.as_ref()?;
        let one = saving::bounds(&self.save_frames(false))?;
        let all = saving::bounds(&self.save_frames(true))?;
        Some(saving::View {
            source: "Virtual Endoscopy Window",
            scopes: [
                format!("Active view ({})", self.active(s).0.name()),
                if self.places.views.len() > 1 {
                    "Endoluminal view and source slices".into()
                } else {
                    String::new()
                },
            ],
            pixels: [(one.w, one.h), (all.w, all.h)],
            lock: self.save_lock(),
            guides: Some(true),
            measures: false,
            most: self.presenter.longest_edge(),
        })
    }

    fn save_lock(&self) -> Vec<(u64, u64)> {
        vec![(4, self.state.as_ref().map_or(0, |s| s.version))]
    }

    /// The view last used, or the first one on screen.
    fn active(&self, s: &State) -> (V, Rect) {
        let find = |v: V| self.places.views.iter().copied().find(|x| x.0 == v);
        find(s.active)
            .or_else(|| self.places.views.first().copied())
            .unwrap_or((V::Inner, self.image_area))
    }

    fn save_frames(&self, wide: bool) -> Vec<PhysRect> {
        let Some(s) = &self.state else {
            return Vec::new();
        };
        let k = self.scale();
        let rects: Vec<Rect> = if wide {
            self.places.views.iter().map(|v| v.1).collect()
        } else {
            vec![self.active(s).1]
        };
        rects.into_iter().map(|r| physical(r, k)).collect()
    }

    fn run_save(&mut self) {
        let Some((save, identity)) = self.save.pending.take() else {
            return;
        };
        if save.lock.panes != self.save_lock() {
            self.save.note = format!("Save failed: {}.", saving::CHANGED);
            self.redraw();
            return;
        }
        match self.shoot(save, identity) {
            Ok(s) => self.save.shot = Some(Box::new(s)),
            Err(e) => self.save.note = format!("Save failed: {e}."),
        }
        self.redraw();
    }

    /// The saved picture is drawn again from the volume for its own pixels.
    fn shoot(&mut self, save: saving::Pending, identity: String) -> Result<saving::Shot, String> {
        let frames = self.save_frames(save.wide);
        let all = saving::bounds(&frames).ok_or("the image area is empty")?;
        let (size, factor) = save.size.target(all.w, all.h);
        let most = self.presenter.longest_edge();
        if size.0.max(size.1) > most {
            return Err(format!(
                "this graphics card can draw a long edge of at most {most} pixels; choose a \
                 smaller size"
            ));
        }
        self.save.layers = Some((save.layers, identity));
        let mut input = self.egui.take_egui_input(&self.window);
        input.events.push(egui::Event::PointerGone);
        let ctx = self.ctx.clone();
        let out = ctx.run_ui(input, |root| {
            let _ = self.ui(root);
        });
        self.save.layers = None;
        self.presenter.take_textures(out.textures_delta);
        let k = self.scale() * factor;
        self.pictures.clear();
        self.render(k, true)?;
        let shot = self.shot(k);
        if let (Some(inner), Some(shot)) = (self.inner.as_mut(), shot) {
            inner.finish(&mut self.presenter, V::Inner.id(), &shot)?;
        }
        let quads = self.quads();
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
        let grab = self.presenter.shoot(scene, size);
        // The screen gets its own size back.
        self.pictures.clear();
        Ok(saving::Shot::new(grab?, kept, save, saving::Origin::Endo))
    }

    pub(crate) fn release(&mut self) {
        self.modifiers = InputModifiers::default();
        self.drag = None;
    }

    // --- drawing ---

    /// Computes what changed since the last frame, `k` pixels for each point. While the camera
    /// moves one source slice is computed in a frame; the others follow in the next ones.
    fn render(&mut self, k: f64, all: bool) -> Result<(), String> {
        let Some(s) = &self.state else { return Ok(()) };
        let shot = self.shot(k);
        if let (Some(inner), Some(shot)) = (self.inner.as_mut(), &shot) {
            inner.draw(&mut self.presenter, V::Inner.id(), shot)?;
            if self.first_picture.is_none() && inner.has_picture() {
                self.first_picture = Some(self.started.elapsed());
            }
        }
        let sampler = s.sampler();
        self.pictures
            .retain(|p| self.places.views.iter().any(|v| v.0 == p.0));
        let lately = |t: Instant| t.elapsed() < Duration::from_millis(120);
        let moving =
            !all && (s.playing || self.drag.is_some() || self.moved_at.is_some_and(lately));
        let mut budget = if moving { 1 } else { usize::MAX };
        let n = self.places.views.len();
        self.stale = false;
        for i in 0..n {
            let (v, r) = self.places.views[(i + self.turn) % n];
            let Some(plane) = s.plane(v, r) else { continue };
            let recipe = Recipe::flat(&plane, r, k);
            let at = match self.pictures.iter().position(|p| p.0 == v) {
                Some(i) if self.pictures[i].1.recipe == recipe => i,
                // A picture of the old place stays until its turn comes.
                Some(_) if budget == 0 => {
                    self.stale = true;
                    continue;
                }
                old => {
                    budget = budget.saturating_sub(1);
                    let values = recipe.render(&sampler, None);
                    let p = Picture {
                        recipe,
                        values,
                        sent: None,
                    };
                    match old {
                        Some(i) => {
                            self.pictures[i].1 = p;
                            i
                        }
                        None => {
                            self.pictures.push((v, p));
                            self.pictures.len() - 1
                        }
                    }
                }
            };
            let p = &mut self.pictures[at].1;
            if p.sent != Some(s.window) {
                let (w, h) = p.recipe.size();
                let bytes = views::grey(&p.values, s.window, false);
                self.presenter
                    .set_gray8(v.id(), &bytes, w as u32, h as u32)?;
                p.sent = Some(s.window);
            }
        }
        self.turn = self.turn.wrapping_add(1);
        Ok(())
    }

    fn quads(&self) -> Vec<(u64, ImageQuad)> {
        let k = self.scale();
        let Some(s) = &self.state else {
            return Vec::new();
        };
        self.places
            .views
            .iter()
            .filter_map(|&(v, r)| {
                let rect = if v == V::Inner {
                    s.pose()?;
                    self.inner.as_ref().filter(|i| i.has_picture())?;
                    r
                } else {
                    // A picture that waits for its turn still lies where it was computed for.
                    let p = &self.pictures.iter().find(|p| p.0 == v)?.1;
                    let Recipe::Flat {
                        origin,
                        right,
                        size,
                        ..
                    } = &p.recipe
                    else {
                        return None;
                    };
                    let plane = s.plane(v, r)?;
                    let step = right.length();
                    let a = plane.screen(r, *origin);
                    let half = 0.5 * step / plane.mm;
                    Rect::new(
                        a.0 - half,
                        a.1 - half,
                        a.0 - half + size.0 as f64 * step / plane.mm,
                        a.1 - half + size.1 as f64 * step / plane.mm,
                    )
                };
                Some((
                    v.id(),
                    ImageQuad {
                        rect: physical(rect, k),
                        clip: physical(r, k),
                        smooth: true,
                        turn: IDENTITY,
                    },
                ))
            })
            .collect()
    }

    /// Panel, bars, marks and dialogs. The places of the pictures come out of it.
    fn ui(&mut self, root: &mut egui::Ui) -> Vec<Act> {
        let mut acts = Vec::new();
        let room = f64::from(root.available_width());
        let panel = if self.bare {
            30.0
        } else {
            f64::from(crate::slab::paint::panel_width(room as f32))
        };
        self.narrow = room - panel < NARROW;
        panel::side(self, root, &mut acts);
        panel::bars(self, root, &mut acts);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(root, |ui| {
                let r = ui.max_rect();
                self.image_area = Rect::new(
                    f64::from(r.min.x),
                    f64::from(r.min.y),
                    f64::from(r.max.x),
                    f64::from(r.max.y),
                );
                let Some(s) = self.state.as_mut() else {
                    self.places = Places::default();
                    let (text, failed) = match (&self.phase, self.progress()) {
                        (Phase::Failed(e), _) => (e.clone(), true),
                        (_, Some(p)) => {
                            (format!("Preparing volume… {}/{}", p.done, p.total), false)
                        }
                        _ => ("Preparing volume…".into(), false),
                    };
                    crate::cinematic::panel::message(ui, text, failed);
                    return;
                };
                self.places.views = layout(self.image_area, s.solo, self.narrow.then_some(s.tab));
                s.track(&self.places.views);
                if let Some(s) = &self.state {
                    overlay::paint(self, s, ui.painter());
                }
            });
        if self.save.layers.is_none() && self.save.form.is_some() {
            let lock = self.save_lock();
            self.save.dialog(root.ctx(), &lock);
        }
        acts
    }

    fn draw(&mut self) {
        let size = self.window.inner_size();
        self.hidden = size.width == 0 || size.height == 0;
        if self.hidden {
            if let Some(s) = &mut self.state {
                s.play(false);
            }
            return;
        }
        self.poll();
        if let Some(s) = &mut self.state {
            s.fly(Instant::now());
        }
        self.run_save();
        let mut acts = Vec::new();
        let began = Instant::now();
        let mut paint = if self.fonts_ok {
            let input = self.egui.take_egui_input(&self.window);
            let ctx = self.ctx.clone();
            let out = ctx.run_ui(input, |root| acts = self.ui(root));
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
        let mark = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
        self.timing[0] = mark(began);
        // The marks were just drawn from the same state: picture and marks cannot differ.
        let began = Instant::now();
        if let Err(e) = self.render(self.scale(), false) {
            eprintln!("Virtual Endoscopy image: {e}");
        }
        self.timing[1] = mark(began);
        let version = self.state.as_ref().map(|s| s.version);
        let quads = self.quads();
        let began = Instant::now();
        match self.presenter.present(&mut paint, &quads) {
            Presented::Yes => {
                self.backoff.reset();
                self.presents += 1;
                self.presented = version;
            }
            Presented::Retry | Presented::TimedOut => {
                let delay = self.backoff.next().unwrap_or(Duration::from_secs(1));
                self.repaint_at = Instant::now().checked_add(delay);
            }
            Presented::Skipped => {}
        }
        self.timing[2] = mark(began);
        let moving = self.state.as_ref().is_some_and(|s| s.playing);
        if self.stale && !moving {
            // The slices left behind are computed when the hand rests.
            self.repaint_at = self
                .repaint_at
                .or_else(|| Instant::now().checked_add(Duration::from_millis(40)));
        }
        if !acts.is_empty() || moving {
            for a in acts {
                self.act(a);
            }
            self.window.request_redraw();
        }
    }

    pub fn tick(&mut self) -> Option<Instant> {
        if self.repaint_at.is_some_and(|at| at <= Instant::now()) {
            self.repaint_at = None;
            self.window.request_redraw();
        }
        self.repaint_at
    }

    // --- commands ---

    pub(crate) fn act(&mut self, a: Act) {
        self.window.request_redraw();
        match a {
            Act::Close => return self.close_requested = true,
            Act::Save => return self.save.asked = Some(Instant::now()),
            Act::Panel => return self.bare = !self.bare,
            Act::Change => return self.accepted = self.offered.take(),
            Act::Keep => return self.offered = None,
            _ => {}
        }
        let Some(s) = &mut self.state else { return };
        // Whatever the user does ends the flight; only its own buttons keep it.
        if !matches!(
            a,
            Act::Play(_) | Act::Speed(_) | Act::Light(_) | Act::Warm(_)
        ) {
            s.play(false);
        }
        match a {
            Act::Tool(t) => {
                s.tool = if s.tool == t { Tool::None } else { t };
                if s.start().is_none() && s.tool == Tool::None {
                    s.tool = Tool::Start;
                }
                s.note.clear();
                s.touch();
            }
            Act::Flip => s.flip(),
            Act::Approve => s.approve(),
            Act::Play(on) => s.play(on),
            Act::Stop => s.go(0.0),
            Act::Go(to) => s.go(to),
            Act::Mark(sign) => {
                let to = s.waypoint(sign);
                s.go(to);
            }
            Act::Speed(v) => {
                s.speed = v;
                s.touch();
            }
            Act::Choose(k) => s.choose(k),
            Act::BackFork => s.back_to_fork(),
            Act::Face => s.face(),
            Act::Back => {
                s.back = !s.back;
                (s.yaw, s.pitch) = (0.0, 0.0);
                s.touch();
            }
            Act::Fov(v) => s.set_fov(v),
            Act::Light(v) => {
                s.light = v.clamp(0.5, 2.5);
                s.touch();
            }
            Act::Warm(on) => {
                s.warm = on;
                s.touch();
            }
            Act::Line => {
                s.line = !s.line;
                s.touch();
            }
            Act::Sense(x) => s.set_sense(x),
            Act::Window(w) => {
                s.window = w;
                s.touch();
            }
            Act::Follow => s.set_follow(!s.follow),
            Act::ShowTrouble => {
                if let Some(p) = s.trouble.as_ref().and_then(work::Trouble::place) {
                    s.show(p);
                }
            }
            Act::Undo => s.undo(),
            Act::Redo => s.redo(),
            Act::ClearRoute => s.clear_route(),
            Act::Remove(i) => s.remove(i),
            Act::Tab(v) => {
                s.tab = v;
                s.active = v;
                s.touch();
            }
            Act::Demo => {
                if let Some(points) = self.demo.map(|f| f(&s.volume))
                    && let [a, b] = points[..]
                {
                    s.ask(a, Purpose::Start);
                    self.demo_next = Some(b);
                }
            }
            Act::Close | Act::Save | Act::Panel | Act::Change | Act::Keep => {}
        }
    }

    pub fn undo(&mut self) {
        self.act(Act::Undo);
    }

    fn over_image(&self) -> bool {
        let at = egui::pos2(self.cursor.0 as f32, self.cursor.1 as f32);
        self.image_area.contains(self.cursor)
            && !self.save.modal()
            && !egui::Popup::is_any_open(&self.ctx)
            && self
                .ctx
                .layer_id_at(at)
                .is_none_or(|l| l.order == egui::Order::Background)
    }

    fn hit(&self) -> Option<(V, Rect)> {
        self.places
            .views
            .iter()
            .copied()
            .find(|v| v.1.contains(self.cursor))
    }

    /// The stop under the pointer in a source slice.
    fn stop_at(&self, v: V, r: Rect) -> Option<usize> {
        let s = self.state.as_ref()?;
        let plane = s.plane(v, r)?;
        let near = |p: Vec3| {
            let q = plane.screen(r, p);
            (q.0 - self.cursor.0).hypot(q.1 - self.cursor.1)
        };
        s.doc
            .stops
            .iter()
            .enumerate()
            .filter(|(_, x)| {
                matches!(
                    x.kind,
                    state::Kind::Start | state::Kind::Guide | state::Kind::Target
                )
            })
            .map(|(i, x)| (i, near(x.p)))
            .filter(|x| x.1 <= REACH)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|x| x.0)
    }

    pub fn pointer_motion(&mut self, to: (f64, f64)) {
        let by = (to.0 - self.cursor.0, to.1 - self.cursor.1);
        self.cursor = to;
        let Some(s) = &mut self.state else { return };
        match &mut self.drag {
            Some(Drag::Look { moved }) => {
                if !*moved && (to.0 - self.last.0).hypot(to.1 - self.last.1) < 4.0 {
                    return;
                }
                *moved = true;
                // The picture goes with the pointer, as when a hand turns it.
                let height = self
                    .places
                    .views
                    .iter()
                    .find(|v| v.0 == V::Inner)
                    .map_or(600.0, |v| v.1.height());
                let k = s.fov.to_radians() / height.max(1.0);
                s.turn(-by.0 * k, by.1 * k);
            }
            Some(Drag::Scan { at, from }) => {
                let to_s = *from + ((at.1 - to.1) + (to.0 - at.0)) * SCAN;
                s.go(to_s);
            }
            Some(Drag::Pan { v, moved }) => {
                if !*moved && (to.0 - self.last.0).hypot(to.1 - self.last.1) < 4.0 {
                    return;
                }
                *moved = true;
                let v = *v;
                if let Some(r) = self.places.views.iter().find(|x| x.0 == v).map(|x| x.1)
                    && let Some(plane) = s.plane(v, r)
                {
                    s.pan(v, -(plane.u * by.0 + plane.v * by.1) * plane.mm);
                }
            }
            Some(Drag::Stop { moved, .. }) => {
                *moved |= (to.0 - self.last.0).hypot(to.1 - self.last.1) >= 4.0;
            }
            None => {
                // The ring of an armed tool goes with the pointer.
                if s.tool == Tool::None {
                    return;
                }
            }
        }
        self.window.request_redraw();
    }

    pub fn pointer_press(&mut self, button: PointerButton, double: bool) {
        if !self.over_image() || self.drag.is_some() {
            return;
        }
        let Some((v, r)) = self.hit() else { return };
        self.last = self.cursor;
        self.window.request_redraw();
        let stale = self.presented != self.state.as_ref().map(|s| s.version) || self.stale;
        let stop = self.stop_at(v, r);
        let narrow = self.narrow;
        let shift = self.modifiers.shift;
        let cursor = self.cursor;
        let Some(s) = &mut self.state else { return };
        s.play(false);
        s.active = v;
        if double && button == PointerButton::Left && s.tool == Tool::None {
            // The first click of the two was no wish to go anywhere.
            s.take_back_go();
            if !narrow {
                s.solo = if s.solo.is_some() { None } else { Some(v) };
            }
            s.touch();
            return;
        }
        match (v, button) {
            (V::Inner, PointerButton::Left) if shift && s.path.is_some() => {
                self.drag = Some(Drag::Scan {
                    at: cursor,
                    from: s.s,
                });
            }
            (V::Inner, PointerButton::Left) => self.drag = Some(Drag::Look { moved: false }),
            (V::Inner, PointerButton::Middle) => s.face(),
            (_, PointerButton::Left) if s.tool != Tool::None && v != V::Inner => {
                // A place is only taken from the picture that is on the screen.
                if stale {
                    s.note = "The image was being updated; click again.".into();
                    s.touch();
                    return;
                }
                let Some(p) = s.plane(v, r).map(|p| p.at(r, cursor)) else {
                    return;
                };
                let purpose = match s.tool {
                    Tool::Start => Purpose::Start,
                    Tool::Target => Purpose::Target,
                    _ => match s.guide_leg(p) {
                        Some(leg) => Purpose::Guide(leg),
                        None => return,
                    },
                };
                s.ask(p, purpose);
            }
            (_, PointerButton::Left) if v != V::Inner => {
                self.drag = Some(match stop {
                    Some(index) => Drag::Stop {
                        index,
                        v,
                        moved: false,
                    },
                    None => Drag::Pan { v, moved: false },
                });
            }
            (_, PointerButton::Middle) if v != V::Inner => {
                self.drag = Some(Drag::Pan { v, moved: true });
            }
            (_, PointerButton::Right) if v != V::Inner => {
                if let Some(i) = stop {
                    s.remove(i);
                }
            }
            _ => {}
        }
    }

    /// A click in the inner view: a way at a fork, or a place to go to.
    fn inner_click(&mut self) {
        let Some(r) = self.inner_rect() else { return };
        let cursor = self.cursor;
        let Some(s) = &mut self.state else { return };
        if s.pose().is_none() {
            return;
        }
        let aspect = r.width() / r.height().max(1.0);
        let c = r.center();
        if let Tip::Fork(i) = s.tip
            && let Some(f) = s.doc.forks.get(i)
        {
            let hit = f.ways.iter().position(|w| {
                overlay::way_mark(s, r, w.target)
                    .is_some_and(|(q, _)| (q.0 - cursor.0).hypot(q.1 - cursor.1) <= 18.0)
            });
            if let Some(k) = hit {
                return s.choose(k);
            }
        }
        let x = (cursor.0 - c.0) / (r.width() / 2.0);
        let y = (cursor.1 - c.1) / (r.height() / 2.0);
        if let Err(why) = s.point_at(x, y, aspect) {
            s.note = why.into();
            s.touch();
        }
    }

    /// A click in a source slice: the camera goes to the place of the route under the pointer.
    fn source_click(&mut self, v: V) {
        let cursor = self.cursor;
        let Some(r) = self.places.views.iter().find(|x| x.0 == v).map(|x| x.1) else {
            return;
        };
        let Some(s) = &mut self.state else { return };
        let (Some(plane), Some(path)) = (s.plane(v, r), &s.path) else {
            return;
        };
        let n = (path.length() / 0.5).ceil().max(1.0) as usize;
        let best = (0..=n)
            .map(|k| path.length() * k as f64 / n as f64)
            .map(|at| {
                let q = plane.screen(r, path.curve.at(at).p);
                (at, (q.0 - cursor.0).hypot(q.1 - cursor.1))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((at, d)) = best
            && d <= REACH
        {
            s.go(at);
        }
    }

    pub fn pointer_release(&mut self, button: PointerButton) {
        let held = match &self.drag {
            Some(Drag::Pan { moved: true, .. }) if button == PointerButton::Middle => button,
            Some(_) => PointerButton::Left,
            None => return,
        };
        if held != button {
            return;
        }
        self.window.request_redraw();
        let Some(drag) = self.drag.take() else { return };
        match drag {
            Drag::Look { moved: false } => self.inner_click(),
            Drag::Pan { v, moved: false } => self.source_click(v),
            Drag::Stop {
                index,
                v,
                moved: true,
            } => {
                let cursor = self.cursor;
                let r = self.places.views.iter().find(|x| x.0 == v).map(|x| x.1);
                if let (Some(s), Some(r)) = (&mut self.state, r)
                    && let Some(plane) = s.plane(v, r)
                {
                    s.ask(plane.at(r, cursor), Purpose::Move(index));
                }
            }
            _ => {}
        }
        if let Some(s) = &mut self.state {
            s.touch();
        }
    }

    pub fn wheel(&mut self, units: f64) {
        if !self.over_image() || self.drag.is_some() {
            return;
        }
        let Some((v, _)) = self.hit() else { return };
        // From here on in notches.
        let units = units / input::NOTCH;
        let (ctrl, shift) = (self.modifiers.ctrl, self.modifiers.shift);
        let Some(s) = &mut self.state else { return };
        s.play(false);
        match (v, ctrl) {
            (V::Inner, true) => s.set_fov(s.fov - units * 5.0),
            // Towards the user: on along the route, by a distance and not by frames.
            (V::Inner, false) => {
                s.advance(-units * if shift { FAST } else { STEP });
                self.moved_at = Some(Instant::now());
            }
            (_, true) => s.zoom((units * ZOOM_PER_UNIT).exp()),
            (_, false) => {
                self.notches += units;
                let n = self.notches.trunc();
                self.notches -= n;
                if n != 0.0 {
                    s.scroll(v, -(n as i64) * if shift { 5 } else { 1 });
                }
            }
        }
        self.window.request_redraw();
    }

    /// Esc: an open menu, a running drag, an armed tool, the flight, an enlarged view; then it
    /// closes the window. A held key never closes.
    pub fn escape(&mut self, repeat: bool) {
        self.window.request_redraw();
        if egui::Popup::is_any_open(&self.ctx) {
            egui::Popup::close_all(&self.ctx);
            return;
        }
        if let Some(drag) = self.drag.take() {
            if let Some(s) = &mut self.state {
                // A scan that is called off goes back to where it began.
                if let Drag::Scan { from, .. } = drag {
                    s.go(from);
                }
                s.touch();
            }
            return;
        }
        if let Some(s) = &mut self.state {
            s.touch();
            if s.tool != Tool::None && s.start().is_some() {
                s.tool = Tool::None;
                return;
            }
            if s.playing {
                s.play(false);
                return;
            }
            if !self.narrow && s.solo.take().is_some() {
                return;
            }
        }
        if !repeat {
            self.close_requested = true;
        }
    }

    pub fn key(&mut self, key: &Key) {
        let text = match key {
            Key::Character(c) => c.to_lowercase(),
            _ => String::new(),
        };
        let ctrl = self.modifiers.ctrl;
        let step = if self.modifiers.shift { FAST } else { STEP };
        let (at, playing) = self
            .state
            .as_ref()
            .map_or((0.0, false), |s| (s.s, s.playing));
        let act = match (key, text.as_str()) {
            (Key::Named(NamedKey::Escape), _) => return self.escape(false),
            (_, "w") if ctrl => Act::Close,
            (_, "z") if ctrl && self.modifiers.shift => Act::Redo,
            (_, "z") if ctrl => Act::Undo,
            (_, "y") if ctrl => Act::Redo,
            (_, "p") if !ctrl => Act::Panel,
            (_, "b") if !ctrl => Act::Back,
            (_, "r") if !ctrl => {
                self.act(Act::Fov(FOV));
                Act::Face
            }
            (Key::Named(NamedKey::Space), _) | (_, " ") => Act::Play(!playing),
            (Key::Named(NamedKey::ArrowRight | NamedKey::ArrowUp), _) => Act::Go(at + step),
            (Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowDown), _) => {
                Act::Go((at - step).max(0.0))
            }
            (Key::Named(NamedKey::PageDown), _) => Act::Go(at + 10.0),
            (Key::Named(NamedKey::PageUp), _) => Act::Go((at - 10.0).max(0.0)),
            (Key::Named(NamedKey::Home), _) => Act::Go(0.0),
            (Key::Named(NamedKey::End), _) => Act::Go(f64::MAX),
            (_, d) if !ctrl && d.len() == 1 && ("1"..="9").contains(&d) => {
                Act::Choose(d.parse::<usize>().unwrap_or(1) - 1)
            }
            _ => return,
        };
        self.act(act);
    }

    /// The three slices through a place, as "Show Problem" does.
    pub(crate) fn show_at(&mut self, p: Vec3) {
        if let Some(s) = &mut self.state {
            s.show(p);
        }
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
        // While the save dialog is open the pictures take no input; Esc ends it.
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
                    if let Some(s) = &mut self.state {
                        s.play(false);
                    }
                } else {
                    self.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => {
                let m = m.state();
                self.set_modifiers(m.control_key(), m.shift_key(), m.alt_key());
                self.window.request_redraw();
            }
            WindowEvent::Focused(false) => {
                self.release();
                self.unfocused += 1;
                // Nobody watches: the flight waits where it is.
                if let Some(s) = &mut self.state {
                    s.play(false);
                }
                self.window.request_redraw();
            }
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
            } if event.state == ElementState::Pressed => {
                if event.logical_key == Key::Named(NamedKey::Escape) {
                    self.escape(event.repeat);
                } else if !(event.repeat && event.logical_key == Key::Named(NamedKey::Space)) {
                    self.key(&crate::app::letter(&event.logical_key));
                }
            }
            _ => {}
        }
    }

    pub fn set_modifiers(&mut self, ctrl: bool, shift: bool, alt: bool) {
        self.modifiers = InputModifiers {
            ctrl,
            shift,
            alt,
            space: false,
        };
    }

    /// Measurements: the frame that was just drawn is finished on the graphics card.
    pub fn finish(&mut self) -> Result<(), String> {
        let shot = self.shot(self.scale());
        match (self.inner.as_mut(), shot) {
            (Some(inner), Some(shot)) => inner.finish(&mut self.presenter, V::Inner.id(), &shot),
            _ => Ok(()),
        }
    }

    pub fn capture(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        let input = self.egui.take_egui_input(&self.window);
        let ctx = self.ctx.clone();
        let out = ctx.run_ui(input, |root| {
            let _ = self.ui(root);
        });
        self.render(self.scale(), true)?;
        self.finish()?;
        let mut paint = UiPaint {
            jobs: ctx.tessellate(out.shapes, out.pixels_per_point),
            textures: out.textures_delta,
            pixels_per_point: out.pixels_per_point,
        };
        let quads = self.quads();
        self.presenter.capture(&mut paint, &quads)
    }
}

fn physical(r: Rect, k: f64) -> PhysRect {
    // Whole pixels: a picture is computed for exactly those it covers.
    let (x, y) = ((r.x0 * k).round(), (r.y0 * k).round());
    PhysRect {
        x,
        y,
        w: (r.width() * k).round().max(1.0),
        h: (r.height() * k).round().max(1.0),
    }
}
