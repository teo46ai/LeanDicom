//! 12G Vessel Analysis: following a contrast-filled vessel between two points, its cross-sections
//! and their sizes. Experimental. `lean_volume::vessel` does the mathematics, `state` holds the
//! work, `work` computes beside the interface; this module is the window and its events.

pub mod check;
mod compare;
mod doc;
mod draw;
mod graph;
mod nav;
mod overlay;
mod panel;
mod state;
pub(crate) mod views;
mod work;

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_mpr::view::{Rect, ZOOM_PER_UNIT};
use lean_resources::ResourceManager;
use lean_series_volume::{Progress, RequestError, SeriesRef, Ticket, VolumeProvider};
use lean_volume::Volume;
use lean_volume::vessel::Sampler;
use lean_volume::vessel::measure::Point;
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
use doc::Path;
use panel::Act;
use state::{Drag, Kept, Notches, Page, State, Tool};
use views::{Overview, Places, Recipe, V};
use work::Worker;

pub const NAME: &str = "Vessel Analysis";
pub const TITLE: &str = "LeanDicom — Vessel Analysis (experimental)";
/// How close a click has to come to a mark, points.
const REACH: f64 = 10.0;
/// How long a word about the last fast step stays.
const FLASH: Duration = Duration::from_millis(1400);
/// Closed series whose paths are kept while their study is open.
const SESSIONS: usize = 4;

#[derive(Default)]
pub struct Hub {
    pub want: Option<Want>,
    pub window: Option<Box<VesselWindow>>,
    parked: Option<(Arc<Window>, Presenter)>,
    kept: Vec<(SeriesRef, Kept)>,
    /// Demonstration only: two places in the synthetic vessel of a volume.
    pub demo: Option<fn(&Volume) -> Vec<lean_geometry::Vec3>>,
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

    pub fn close(&mut self) {
        self.want = None;
        let Some(mut w) = self.window.take() else {
            return;
        };
        self.closes += 1;
        if w.save.pending.is_some() {
            self.lost_save = Some("The Vessel Analysis window was closed".into());
        }
        self.shots.extend(w.save.shot.take().map(|s| *s));
        let kept = match w.state.as_mut() {
            Some(s) => {
                // Whatever still runs ends now; its thread is waited for on the reaper.
                s.worker.cancel();
                s.keep()
            }
            // Closed before the volume came: the paths were not looked at yet.
            None => w.kept.take(),
        };
        if let Some(k) = kept {
            self.kept.retain(|x| x.0 != w.series);
            self.kept.push((w.series.clone(), k));
            if self.kept.len() > SESSIONS {
                self.kept.remove(0);
            }
        }
        lean_mpr::reaper::dispose((w.state.take(), std::mem::take(&mut w.pictures)));
        // Same rule as the other windows (09G.2): a Vulkan surface is kept hidden and blank.
        if w.presenter.info.backend == "Vulkan" && !w.presenter.lost() {
            let VesselWindow {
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
        self.kept.retain(|k| !own(&k.0));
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
        let kept = self
            .kept
            .iter()
            .position(|k| k.0 == want.key)
            .map(|i| self.kept.remove(i).1);
        let mut w = VesselWindow::open(
            want, parked, el, proxy, main, manager, font, provider, size, maximized,
        )?;
        w.kept = kept;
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

/// The picture of a view: its values, and with which window they were sent to the screen.
struct Picture {
    recipe: Recipe,
    values: Vec<f32>,
    sent: Option<((f64, f64), bool)>,
}

/// Milliseconds of the last frame, by part.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    pub interface: f64,
    pub pictures: f64,
    pub present: f64,
}

pub struct VesselWindow {
    pub window: Arc<Window>,
    pub(crate) ctx: egui::Context,
    egui: egui_winit::State,
    pub presenter: Presenter,
    pub label: String,
    pub series: SeriesRef,
    pub kind: SeriesKind,
    pub save: saving::Saver,
    pub close_requested: bool,
    /// Another series chosen in the main window, waiting for the user's word.
    pub offered: Option<Box<Want>>,
    pub accepted: Option<Box<Want>>,
    ticket: Option<Ticket>,
    pub phase: Phase,
    pub state: Option<Box<State>>,
    kept: Option<Kept>,
    manager: Arc<ResourceManager>,
    proxy: EventLoopProxy<Ev>,
    want_window: Option<(f64, f64)>,
    want_invert: bool,
    want_start: Option<lean_geometry::Vec3>,
    overview: Option<std::sync::mpsc::Receiver<Overview>>,
    pictures: Vec<(V, Picture)>,
    overview_sent: Option<((f64, f64), bool)>,
    pub places: Places,
    /// The demonstration offers to set the two points.
    pub demo: Option<fn(&Volume) -> Vec<lean_geometry::Vec3>>,
    pub bare: bool,
    pub drag: Option<Drag>,
    /// A point set by the last press: the second click of a double click takes it back.
    placed: bool,
    notches: Notches,
    /// Shift was held at the last wheel step: a change starts the count anew.
    wheel_fast: bool,
    /// A short word about the last fast step.
    pub flash: Option<(Instant, String)>,
    pub cursor: (f64, f64),
    pub image_area: Rect,
    modifiers: InputModifiers,
    backoff: Backoff,
    repaint_at: Option<Instant>,
    hidden: bool,
    fonts_ok: bool,
    pub presents: u64,
    /// What the frame on screen shows (`State::version`).
    pub presented: Option<u64>,
    pub timing: Timing,
    pub started: Instant,
    pub volume_after: Option<Duration>,
}

impl VesselWindow {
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
                let window = Arc::new(
                    el.create_window(crate::brand::dress(attributes))
                        .map_err(|e| {
                            format!("The Vessel Analysis window could not be opened: {e}")
                        })?,
                );
                let size = window.inner_size();
                let presenter = main
                    .sibling(window.clone(), (size.width, size.height))
                    .map_err(|e| {
                        format!("The Vessel Analysis surface could not be created: {e}")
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
                let _ = proxy.send_event(Ev::Vessel);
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
                    Phase::Failed(format!("Vessel Analysis is not possible: {r}")),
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
            offered: None,
            accepted: None,
            ticket,
            phase,
            state: None,
            kept: None,
            manager,
            proxy,
            want_window: want.window,
            want_invert: want.invert,
            want_start: want.start,
            overview: None,
            pictures: Vec::new(),
            overview_sent: None,
            places: Places::default(),
            demo: None,
            bare: false,
            drag: None,
            placed: false,
            notches: Notches::default(),
            wheel_fast: false,
            flash: None,
            cursor: (0.0, 0.0),
            image_area: Rect::new(0.0, 0.0, 1.0, 1.0),
            modifiers: InputModifiers::default(),
            backoff: Backoff::default(),
            repaint_at: None,
            hidden: false,
            fonts_ok,
            presents: 0,
            presented: None,
            timing: Timing::default(),
            started: Instant::now(),
            volume_after: None,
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

    /// Takes the finished volume and the results of the worker. Returns whether to draw.
    pub fn poll(&mut self) -> bool {
        if let Some(s) = &mut self.state {
            let mut any = s.news();
            if let Some(o) = self.overview.as_ref().and_then(|r| r.try_recv().ok()) {
                s.overview = Some(o);
                s.touch();
                self.overview = None;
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
                eprintln!("Vessel Analysis volume: {e}");
                self.phase = Phase::Failed(crate::mpr::build_error_text(&e));
            }
        }
        true
    }

    fn ready(&mut self, volume: Arc<Volume>) {
        self.volume_after = Some(self.started.elapsed());
        let wake = |proxy: EventLoopProxy<Ev>| {
            move || {
                let _ = proxy.send_event(Ev::Vessel);
            }
        };
        let worker = match Worker::start(
            volume.clone(),
            self.manager.clone(),
            wake(self.proxy.clone()),
        ) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("Vessel Analysis worker: {e}");
                self.phase = Phase::Failed("The computation thread could not be started.".into());
                return;
            }
        };
        let auto = self.kind == SeriesKind::VerifiedHuCt;
        // Contrast-filled vessels lie above the window of most soft tissue presets.
        let window = match self.want_window {
            Some(w) if !auto => w,
            _ if auto => (250.0, 700.0),
            _ => (40.0, 400.0),
        };
        let mut s = Box::new(State::new(
            volume.clone(),
            auto,
            worker,
            window,
            self.want_invert,
            self.want_start,
        ));
        if let Some(k) = self.kept.take() {
            s.restore(k);
        }
        let (out, inbox) = std::sync::mpsc::channel();
        let wake = wake(self.proxy.clone());
        let spawned = std::thread::Builder::new()
            .name("vessel-overview".into())
            .spawn(move || {
                let o = Overview::new(&Sampler::new(&volume));
                // The volume goes before the window hears of the picture.
                drop(volume);
                if out.send(o).is_ok() {
                    wake();
                }
            });
        self.overview = spawned.is_ok().then_some(inbox);
        self.state = Some(s);
        self.phase = Phase::Ready;
    }

    pub fn winit_modifiers(&self) -> ModifiersState {
        let mut m = ModifiersState::empty();
        m.set(ModifiersState::CONTROL, self.modifiers.ctrl);
        m.set(ModifiersState::SHIFT, self.modifiers.shift);
        m.set(ModifiersState::ALT, self.modifiers.alt);
        m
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
                s.stage,
                s.track().is_some(),
                s.problem().cloned(),
                s.version,
                self.presented
            )),
        )
    }

    /// Nothing is left to compute and the newest state is on screen.
    pub fn settled(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| s.idle() && self.presented == Some(s.version))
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
            source: "Vessel Analysis Window",
            scopes: [
                format!("Active view ({})", self.active(s).0.name()),
                if self.places.views.len() > 1 || self.places.graph.is_some() {
                    "Combined analysis view".into()
                } else {
                    String::new()
                },
            ],
            pixels: [(one.w, one.h), (all.w, all.h)],
            lock: self.save_lock(),
            guides: Some(true),
            measures: s.path().approved && s.plan.inspect,
            most: self.presenter.longest_edge(),
        })
    }

    fn save_lock(&self) -> Vec<(u64, u64)> {
        vec![(3, self.state.as_ref().map_or(0, |s| s.version))]
    }

    /// The view last used, or the first one on screen.
    fn active(&self, s: &State) -> (V, Rect) {
        let find = |v: V| self.places.views.iter().copied().find(|x| x.0 == v);
        find(s.active)
            .or_else(|| self.places.views.first().copied())
            .unwrap_or((V::Axial, self.image_area))
    }

    fn save_frames(&self, wide: bool) -> Vec<PhysRect> {
        let Some(s) = &self.state else {
            return Vec::new();
        };
        let k = self.scale();
        let rects: Vec<Rect> = if wide {
            let views = self.places.views.iter().map(|v| v.1);
            views.chain(self.places.graph).collect()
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

    /// The saved picture is sampled again from the volume for its own pixels.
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
        self.render(k)?;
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
        Ok(saving::Shot::new(grab?, kept, save, saving::Origin::Vessel))
    }

    pub(crate) fn release(&mut self) {
        self.modifiers = InputModifiers::default();
        self.drag = None;
    }

    // --- drawing ---

    /// Computes what changed since the last frame, `k` pixels for each point.
    fn render(&mut self, k: f64) -> Result<(), String> {
        let Some(s) = &self.state else { return Ok(()) };
        let sampler = s.sampler();
        self.pictures
            .retain(|p| self.places.views.iter().any(|v| v.0 == p.0));
        for &(v, r) in &self.places.views {
            if v == V::Overview {
                continue;
            }
            let Some(recipe) = s.recipe(v, r, k) else {
                self.pictures.retain(|p| p.0 != v);
                continue;
            };
            let at = match self.pictures.iter().position(|p| p.0 == v) {
                Some(i) if self.pictures[i].1.recipe == recipe => i,
                old => {
                    let curve = s.track().map(|t| &t.line.curve);
                    let values = recipe.render(&sampler, curve);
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
            let look = (s.window, s.invert);
            if p.sent != Some(look) {
                let (w, h) = p.recipe.size();
                let bytes = views::grey(&p.values, s.window, s.invert);
                self.presenter
                    .set_gray8(v.id(), &bytes, w as u32, h as u32)?;
                p.sent = Some(look);
            }
        }
        if let Some(o) = &s.overview
            && self.overview_sent != Some((s.window, s.invert))
            && self.places.views.iter().any(|v| v.0 == V::Overview)
        {
            let bytes = views::grey(&o.values, s.window, s.invert);
            self.presenter
                .set_gray8(V::Overview.id(), &bytes, o.size.0 as u32, o.size.1 as u32)?;
            self.overview_sent = Some((s.window, s.invert));
        }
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
                let rect = if v == V::Overview {
                    s.overview.as_ref()?.place(r)
                } else {
                    self.pictures.iter().find(|p| p.0 == v)?;
                    r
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

    /// Panel, marks and dialogs. The places of the pictures come out of it.
    fn ui(&mut self, root: &mut egui::Ui) -> Vec<Act> {
        let mut acts = Vec::new();
        panel::side(self, root, &mut acts);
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
                let Some(s) = &self.state else {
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
                self.places = s.plan.places(self.image_area);
                overlay::paint(self, s, ui.painter());
                if let Some(g) = self.places.graph {
                    let range = match &self.drag {
                        Some(Drag::Range(_, a, b)) => Some((*a, *b)),
                        _ => None,
                    };
                    graph::paint(s, ui.painter(), g, range);
                }
                // The pointer says what a press with Shift would do.
                let scan = match &self.drag {
                    Some(Drag::Scan { upright, .. }) => Some(*upright),
                    Some(_) => None,
                    None if self.modifiers.shift && s.track().is_some() && self.over_image() => {
                        let over = state::hit(&self.places, self.cursor).map(|v| v.0);
                        Some(matches!(over, Some(V::Section | V::Before | V::After)))
                    }
                    None => None,
                };
                match scan {
                    Some(true) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical),
                    Some(false) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal),
                    None => {}
                }
                if let Some((at, _)) = &self.flash {
                    match FLASH.checked_sub(at.elapsed()) {
                        Some(left) => ui.ctx().request_repaint_after(left),
                        None => self.flash = None,
                    }
                }
                if self.save.layers.is_none()
                    && let Some(why) = panel::why(s)
                    && let Some((_, r)) = self.places.views.iter().find(|v| v.0 == V::Section)
                {
                    let r = overlay::area(*r).shrink(8.0);
                    crate::slab::paint::plate(
                        ui.painter(),
                        r.left_top() + egui::vec2(0.0, 26.0),
                        egui::Align2::LEFT_TOP,
                        why,
                        r.width(),
                    );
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
            return;
        }
        self.poll();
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
        self.timing.interface = mark(began);
        // The marks were just drawn from the same state: picture and numbers cannot differ.
        let began = Instant::now();
        if let Err(e) = self.render(self.scale()) {
            eprintln!("Vessel Analysis image: {e}");
        }
        self.timing.pictures = mark(began);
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
        self.timing.present = mark(began);
        if !acts.is_empty() {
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
            Act::Save => {
                self.save.asked = Some(Instant::now());
                self.save.note.clear();
                return;
            }
            Act::Panel => return self.bare ^= true,
            Act::Change => {
                self.accepted = self.offered.take();
                return;
            }
            Act::Keep => return self.offered = None,
            _ => {}
        }
        let demo = self.demo;
        let Some(s) = &mut self.state else { return };
        // A command ends what a pressed button was doing.
        self.drag = None;
        match a {
            Act::Page(p) => s.go_page(p),
            Act::Tool(t) => {
                s.tool = t;
                if matches!(t, Tool::Freehand | Tool::Ellipse | Tool::Diameter) {
                    s.contour = true;
                }
            }
            Act::Snap(on) => s.snap = on,
            Act::Hand(on) => s.freehand_path = on,
            Act::Approve => s.approve(),
            Act::Reverse => s.edit(|d| d.path_mut().reverse()),
            Act::NewPath => {
                s.edit(|d| {
                    d.paths.push(Path::default());
                    d.active = d.paths.len() - 1;
                });
                s.go_page(Page::Way);
                s.selected = None;
            }
            Act::DropPath => {
                s.edit(|d| {
                    let i = d.active.min(d.paths.len() - 1);
                    d.paths.remove(i);
                    if d.paths.is_empty() {
                        d.paths.push(Path::default());
                    }
                    d.active = i.min(d.paths.len() - 1);
                });
                s.note = "The path was deleted. “Undo” brings it back.".into();
                s.go_page(Page::Way);
            }
            Act::Path(i) => {
                s.history.choose(i);
                s.selected = None;
                s.note.clear();
                s.sync();
                if s.track().is_none() {
                    s.go_page(Page::Way);
                } else {
                    s.go(s.station);
                }
            }
            Act::Select(i) => {
                s.selected = Some(i);
                s.cursor = s.guide_place(i);
                if let Some(at) = s.track().and_then(|t| t.line.guides.get(i)).map(|g| g.0) {
                    s.go_s(at);
                }
            }
            Act::Remove(i) => s.edit(|d| d.path_mut().remove(i)),
            Act::HandLeg(i) => s.edit(|d| d.path_mut().set_manual(i, true)),
            Act::AutoLeg(i) => s.edit(|d| d.path_mut().set_manual(i, false)),
            Act::Again => s.again(),
            Act::CallOff => s.call_off(),
            Act::Undo => s.undo(),
            Act::Redo => s.redo(),
            Act::Go(at) => s.go_s(at),
            Act::Walk(n) => s.walk(n),
            Act::Step(mm) => s.step = mm,
            Act::Angle(a) => s.angle = a.rem_euclid(360.0),
            Act::Dual => s.plan.dual ^= true,
            Act::Neighbours => s.plan.neighbours ^= true,
            Act::Contour => s.contour ^= true,
            Act::Graph => s.plan.graph ^= true,
            Act::Source(v) => s.plan.source = v,
            Act::Slab(slab) => s.slab = slab,
            Act::Value(v) => {
                s.value = v;
                s.plan.graph = true;
            }
            Act::AcceptContour => s.accept_contour(),
            Act::Suggestion => s.back_to_suggestion(),
            Act::DropLine => {
                let n = s.station;
                s.edit(|d| {
                    d.path_mut().lines.remove(&n);
                });
            }
            Act::Fix(seat) => s.fix(seat),
            Act::Live => s.live ^= true,
            Act::GoSeat(seat) => {
                let to = match seat {
                    state::Seat::Reference => s.path().reference,
                    state::Seat::Seen => s.path().seen,
                };
                if let Some(n) = to {
                    s.go(n);
                }
            }
            Act::Reselect => {
                s.edit(|d| d.path_mut().seen = None);
                s.live = false;
            }
            Act::ClearCompare => {
                s.edit(|d| {
                    d.path_mut().reference = None;
                    d.path_mut().seen = None;
                });
                s.live = false;
            }
            Act::Criterion(c) => s.edit(|d| d.path_mut().criterion = c),
            Act::Narrowest => s.narrowest(),
            Act::Problem(forward) => s.go_problem(forward),
            Act::Suggest => s.suggest(),
            Act::Percent => {
                s.percent ^= true;
                s.plan.graph = true;
            }
            Act::Fast(k) => {
                s.fast = k;
                self.notches = Notches::default();
            }
            Act::Mark => s.mark(s.station),
            Act::ClearMarks => s.edit(|d| d.path_mut().marks = [None; 2]),
            Act::Fit => s.fit(),
            Act::ResetWindow => s.window = s.first_window,
            Act::Demo => {
                let points = demo.map(|f| f(&s.volume)).unwrap_or_default();
                if !points.is_empty() {
                    s.edit(|d| *d.path_mut() = Path::default());
                }
                s.go_page(Page::Way);
                for p in points {
                    s.place(p);
                }
            }
            _ => {}
        }
        if let Some(s) = &mut self.state {
            s.touch();
        }
    }

    /// The commands of the main window that have a counterpart here.
    pub fn fit(&mut self) {
        self.act(Act::Fit);
    }
    pub fn undo(&mut self) {
        self.act(Act::Undo);
    }
    pub fn reset_window(&mut self) {
        self.act(Act::ResetWindow);
    }
    pub fn invert(&mut self) {
        if let Some(s) = &mut self.state {
            s.invert ^= true;
            s.touch();
        }
        self.redraw();
    }
    pub fn preset(&mut self, r: crate::presets::PresetRef) {
        if let (Some(s), Some(w)) = (&mut self.state, crate::presets::window(r)) {
            s.window = w.unwrap_or(s.first_window);
            s.touch();
        }
        self.redraw();
    }

    // --- input ---

    /// The place of the section under a point of the screen, in its own millimeters.
    pub(super) fn on_section(&self, r: Rect, at: (f64, f64)) -> Option<Point> {
        let s = self.state.as_ref()?;
        Some(s.frame()?.flat(s.plane(V::Section, r)?.at(r, at)))
    }

    pub fn pointer_motion(&mut self, to: (f64, f64)) {
        let (dx, dy) = (to.0 - self.cursor.0, to.1 - self.cursor.1);
        self.cursor = to;
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        let section = self
            .places
            .views
            .iter()
            .find(|v| v.0 == V::Section)
            .and_then(|v| self.on_section(v.1, to));
        let area = self.image_area;
        let Some(s) = &mut self.state else { return };
        match &mut drag {
            Drag::Pan(v, r) => s.pan(*v, *r, (dx, dy)),
            Drag::Window(wl) => {
                let gain = input::gains::window();
                s.window = wl.apply(s.window, dx * gain, dy * gain, Instant::now());
            }
            Drag::Guide {
                view,
                rect,
                to: at,
                moved,
                ..
            } => {
                if let Some(p) = s.plane(*view, *rect) {
                    *at = p.at(*rect, rect.clamp_point(to));
                    *moved = true;
                }
            }
            Drag::Along(r) => {
                let at = s.along.s(*r, s.length(), to.0);
                s.go_s(at);
            }
            Drag::Scan { scan, upright } => {
                let at = scan.at(if *upright { to.1 } else { to.0 });
                // Only the last place is worked on: the section is computed when it is drawn.
                if s.track()
                    .is_some_and(|t| t.line.curve.station_of(at) != s.station)
                {
                    s.go_s(at);
                }
            }
            Drag::Idle => {}
            Drag::Range(r, _, b) => *b = s.along.s(*r, s.length(), to.0).clamp(0.0, s.length()),
            Drag::Contour { from, at, now } => {
                if let Some(q) = section {
                    *now = state::pulled(from, *at, [q[0] - at[0], q[1] - at[1]]);
                }
            }
            Drag::Line(points) => {
                if let Some(q) = section {
                    points.push(q);
                }
            }
            Drag::Box(_, b) | Drag::Ruler(_, b) => {
                if let Some(q) = section {
                    *b = q;
                }
            }
            Drag::Column => {
                s.plan.column_share = ((to.0 - area.x0) / area.width()).clamp(0.3, 0.75);
            }
            Drag::Row => {
                s.plan.graph_share = ((area.y1 - to.1) / area.height()).clamp(0.15, 0.6);
            }
        }
        s.touch();
        self.drag = Some(drag);
        self.window.request_redraw();
    }

    pub(super) fn over_image(&self) -> bool {
        let at = egui::pos2(self.cursor.0 as f32, self.cursor.1 as f32);
        self.image_area.contains(self.cursor)
            && !egui::Popup::is_any_open(&self.ctx)
            && self
                .ctx
                .layer_id_at(at)
                .is_none_or(|l| l.order == egui::Order::Background)
    }

    pub fn pointer_press(&mut self, button: PointerButton, double: bool) {
        if !self.over_image() || self.drag.is_some() {
            return;
        }
        // A field of the panel gives the keyboard back.
        if let Some(id) = self.ctx.memory(|m| m.focused()) {
            self.ctx.memory_mut(|m| m.surrender_focus(id));
        }
        let (at, shift) = (self.cursor, self.modifiers.shift);
        let placed = std::mem::take(&mut self.placed);
        let places = self.places.clone();
        let Some(s) = &mut self.state else { return };
        self.window.request_redraw();
        s.touch();
        let left = button == PointerButton::Left;
        // The borders between the views.
        if left {
            let near = |line: Option<f64>, v: f64| line.is_some_and(|l| (v - l + 2.0).abs() < 5.0);
            let split = places.column.is_none_or(|x| at.0 < x);
            if near(places.column, at.0) {
                self.drag = Some(Drag::Column);
                return;
            }
            if split && near(places.row, at.1) {
                self.drag = Some(Drag::Row);
                return;
            }
        }
        if left && shift {
            // Owned from here to the release: never a point, an outline or a pan.
            let graph = places.graph.filter(|g| g.contains(at));
            let view = state::hit(&places, at);
            let length = s.length();
            let ready = s.track().is_some();
            s.hinted |= ready;
            self.drag = Some(match (graph, view) {
                (Some(g), _) if ready => Drag::Scan {
                    scan: nav::Scan::new(s.s(), at.0, g.width(), length),
                    upright: false,
                },
                (None, Some((v, r))) if ready && v.is_cpr() => Drag::Scan {
                    scan: nav::Scan::new(s.s(), at.0, r.width(), length),
                    upright: false,
                },
                (None, Some((V::Section | V::Before | V::After, r))) if ready => Drag::Scan {
                    scan: nav::Scan::new(s.s(), at.1, r.height(), length),
                    upright: true,
                },
                _ => Drag::Idle,
            });
            return;
        }
        if let Some(g) = places.graph.filter(|g| g.contains(at)) {
            match button {
                PointerButton::Left => self.along_press(g, at),
                PointerButton::Middle => self.drag = Some(Drag::Pan(V::CprA, g)),
                PointerButton::Right if s.path().approved => {
                    let from = s.along.s(g, s.length(), at.0).clamp(0.0, s.length());
                    self.drag = Some(Drag::Range(g, from, from));
                }
                PointerButton::Right => {}
            }
            return;
        }
        let Some((v, r)) = state::hit(&places, at) else {
            return;
        };
        s.active = v;
        match button {
            PointerButton::Middle => return self.drag = Some(Drag::Pan(v, r)),
            PointerButton::Right => {
                let wl = input::WindowDrag::new(Instant::now());
                return self.drag = Some(Drag::Window(wl));
            }
            PointerButton::Left => {}
        }
        if double && s.tool == Tool::Look {
            // The first of the two clicks was not meant as a point.
            if placed {
                s.undo();
            }
            s.plan.big = if s.plan.big.is_some() { None } else { Some(v) };
            return;
        }
        if v.is_cpr() {
            return self.along_press(r, at);
        }
        match v {
            V::Section => self.section_press(r, at),
            V::Before | V::After => match s.station_in(v) {
                Some(n) => s.go(n),
                None => s.walk_mm(if v == V::Before { -5.0 } else { 5.0 }),
            },
            V::Overview => self.overview_press(r, at),
            _ => self.source_press(v, r, at),
        }
    }

    fn along_press(&mut self, r: Rect, at: (f64, f64)) {
        let Some(s) = &mut self.state else { return };
        s.go_s(s.along.s(r, s.length(), at.0));
        self.drag = Some(Drag::Along(r));
    }

    /// How near counts as on the outline, and the size of a voxel in the section, both in mm.
    pub(super) fn hand(&self) -> (f64, f64) {
        let Some(s) = &self.state else {
            return (0.5, 0.5);
        };
        let section = self.places.views.iter().find(|v| v.0 == V::Section);
        let mm = section
            .and_then(|v| s.plane(V::Section, v.1))
            .map_or(0.1, |p| p.mm);
        let fine = s.frame().map_or(0.5, |f| {
            lean_volume::vessel::section::resolution(&s.sampler(), &f)
        });
        ((REACH * mm).max(0.2), fine)
    }

    fn section_press(&mut self, r: Rect, at: (f64, f64)) {
        let Some(q) = self.on_section(r, at) else {
            return;
        };
        let Some(s) = &self.state else { return };
        if !s.path().approved {
            return;
        }
        self.drag = match s.tool {
            Tool::Freehand => Some(Drag::Line(vec![q])),
            Tool::Ellipse => Some(Drag::Box(q, q)),
            Tool::Diameter => Some(Drag::Ruler(q, q)),
            _ => {
                let reach = REACH * s.plane(V::Section, r).map_or(0.1, |p| p.mm);
                let l = s.lumen(s.station);
                l.contour
                    .filter(|_| s.contour)
                    .filter(|c| {
                        c.iter()
                            .any(|p| (p[0] - q[0]).hypot(p[1] - q[1]) <= reach.max(0.2))
                    })
                    .map(|c| Drag::Contour {
                        from: c.to_vec(),
                        at: q,
                        now: c.to_vec(),
                    })
            }
        };
    }

    fn overview_press(&mut self, r: Rect, at: (f64, f64)) {
        let Some(s) = &mut self.state else { return };
        let near = {
            let Some(o) = &s.overview else { return };
            s.nearest_on_screen(|p| Some(o.screen(r, p)), at, REACH)
        };
        match near {
            Ok(Some(n)) => s.go(n),
            Ok(None) if s.track().is_none() => {
                s.note =
                    "Depth is ambiguous in the overview: pick the points on the slices.".into();
            }
            Ok(None) => {}
            Err(()) => s.note = CLOSE.into(),
        }
    }

    fn source_press(&mut self, v: V, r: Rect, at: (f64, f64)) {
        let Some(s) = &mut self.state else { return };
        let Some(plane) = s.plane(v, r) else { return };
        let here = plane.at(r, at);
        let edit = !s.plan.inspect;
        let adding = s.tool == Tool::AddGuide || !s.path().complete();
        if edit && s.tool != Tool::AddGuide {
            // A point close to this slice is taken hold of; those far away are only shown.
            let half = (s.slice_step(v) * 0.75).max(1.0);
            let taken = (0..s.path().guides.len()).find(|&i| {
                let p = s.guide_place(i);
                let q = plane.screen(r, p);
                plane.depth(p).abs() <= half && (q.0 - at.0).hypot(q.1 - at.1) <= REACH
            });
            if let Some(index) = taken {
                s.selected = Some(index);
                self.drag = Some(Drag::Guide {
                    index,
                    view: v,
                    rect: r,
                    to: s.guide_place(index),
                    moved: false,
                });
                return;
            }
        }
        if edit && adding {
            self.placed = s.place(here);
            return;
        }
        // The place on the path nearest to the click, when the path is drawn here.
        let near = s.nearest_on_screen(
            |p| (plane.depth(p).abs() <= overlay::NEAR_MM).then(|| plane.screen(r, p)),
            at,
            REACH,
        );
        match near {
            Ok(Some(n)) => s.go(n),
            Err(()) => s.note = CLOSE.into(),
            Ok(None) if edit => {
                s.cursor = here;
                for o in V::SOURCE {
                    s.cursor = s.on_grid(s.cursor, o);
                }
            }
            Ok(None) => {}
        }
    }

    pub fn pointer_release(&mut self, button: PointerButton) {
        let held = match &self.drag {
            Some(Drag::Pan(..)) => PointerButton::Middle,
            Some(Drag::Window(_) | Drag::Range(..)) => PointerButton::Right,
            Some(_) => PointerButton::Left,
            None => return,
        };
        if held != button {
            return;
        }
        self.window.request_redraw();
        let (reach, fine) = self.hand();
        let Some(drag) = self.drag.take() else { return };
        let Some(s) = &mut self.state else { return };
        s.touch();
        match drag {
            Drag::Range(_, a, b) => {
                let c = s.track().map(|t| t.line.curve.clone());
                let at = |v: f64| c.as_ref().map_or(0, |c| c.station_of(v));
                let (a, b) = (at(a), at(b));
                if a != b {
                    s.edit(|d| d.path_mut().marks = [Some(a.min(b)), Some(a.max(b))]);
                }
            }
            Drag::Guide {
                index,
                to,
                moved: true,
                ..
            } => s.move_guide(index, to),
            Drag::Contour { from, now, .. } if from != now => s.set_contour(now),
            Drag::Line(points) => {
                let old = s.lumen(s.station).contour.filter(|_| s.contour);
                match draw::read(&points, old.as_ref().map(|c| c.as_slice()), reach, fine) {
                    draw::Stroke::Loop(c) | draw::Stroke::Arc(c) => {
                        s.set_contour(c);
                        s.tool = Tool::Look;
                    }
                    // The outline that was there stays as it was.
                    draw::Stroke::No(why) => s.note = why.into(),
                }
            }
            Drag::Box(a, b) if (a[0] - b[0]).abs() > 0.5 && (a[1] - b[1]).abs() > 0.5 => {
                s.set_contour(state::oval(a, b));
                s.tool = Tool::Look;
            }
            Drag::Ruler(a, b) if (a[0] - b[0]).hypot(a[1] - b[1]) > 0.3 => {
                let n = s.station;
                s.edit(|d| {
                    d.path_mut().lines.insert(n, [a, b]);
                });
                s.tool = Tool::Look;
            }
            _ => {}
        }
    }

    pub fn wheel(&mut self, units: f64) {
        if !self.over_image() || self.drag.is_some() {
            return;
        }
        let at = self.cursor;
        let graph = self.places.graph.filter(|g| g.contains(at));
        let Some((v, r)) = graph
            .map(|g| (V::CprA, g))
            .or_else(|| state::hit(&self.places, at))
        else {
            return;
        };
        let (ctrl, shift) = (self.modifiers.ctrl, self.modifiers.shift);
        let Some(s) = &mut self.state else { return };
        if ctrl {
            s.zoom(v, r, at, (units * ZOOM_PER_UNIT).exp());
        } else {
            // What was left of a turn at the other speed is not carried over.
            if shift != self.wheel_fast {
                self.notches = Notches::default();
                self.wheel_fast = shift;
            }
            // Towards the user: the next slice, or on along the vessel.
            let n = -self.notches.add(units);
            if n == 0 {
                return;
            }
            let n = if shift { n * i64::from(s.fast) } else { n };
            let along = s.plan.inspect || v == V::Overview || v.is_cpr();
            if along {
                s.walk(n);
            } else {
                s.scroll(v, n);
            }
            if shift {
                s.hinted = true;
                let text = if along && s.track().is_some() {
                    format!(
                        "Fast ×{} · step {} mm",
                        s.fast,
                        compare::fixed(s.step_mm(true), 1)
                    )
                } else {
                    format!("Fast ×{} · {} cross-sections", s.fast, s.fast)
                };
                self.flash = Some((Instant::now(), text));
            }
        }
        self.window.request_redraw();
    }

    /// Esc: an open menu, a running drag, an armed tool, an enlarged view; then it closes the
    /// window. A held key never closes.
    pub fn escape(&mut self, repeat: bool) {
        self.window.request_redraw();
        if egui::Popup::is_any_open(&self.ctx) {
            egui::Popup::close_all(&self.ctx);
            return;
        }
        if let Some(drag) = self.drag.take() {
            if let Some(s) = &mut self.state {
                // A scan that is called off goes back to where it began.
                if let Drag::Scan { scan, .. } = drag {
                    s.go_s(scan.start());
                }
                s.touch();
            }
            return;
        }
        if let Some(s) = &mut self.state {
            s.touch();
            if s.tool != Tool::Look {
                s.tool = Tool::Look;
                return;
            }
            if s.plan.big.take().is_some() {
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
        let fast = match &self.state {
            Some(s) if self.modifiers.shift => i64::from(s.fast),
            _ => 1,
        };
        let act = match (key, text.as_str()) {
            (Key::Named(NamedKey::Escape), _) => return self.escape(false),
            (_, "w") if ctrl => Act::Close,
            (_, "z") if ctrl && self.modifiers.shift => Act::Redo,
            (_, "z") if ctrl => Act::Undo,
            (_, "y") if ctrl => Act::Redo,
            (_, "p") if !ctrl => Act::Panel,
            (_, "h") if !ctrl => Act::Contour,
            (Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp), _) => Act::Walk(-fast),
            (Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown), _) => Act::Walk(fast),
            (Key::Named(NamedKey::PageUp), _) => Act::Walk(-10),
            (Key::Named(NamedKey::PageDown), _) => Act::Walk(10),
            (Key::Named(NamedKey::Home), _) => Act::Go(0.0),
            (Key::Named(NamedKey::End), _) => Act::Go(f64::MAX),
            (Key::Named(NamedKey::Delete), _) => {
                let on = self.state.as_ref().filter(|s| s.page == Page::Way);
                match on.and_then(|s| s.selected) {
                    Some(i) => Act::Remove(i),
                    None => return,
                }
            }
            _ => return,
        };
        self.act(act);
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
                if !hidden {
                    self.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => {
                let m = m.state();
                self.set_modifiers(m.control_key(), m.shift_key(), m.alt_key());
                self.window.request_redraw();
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
            } if event.state == ElementState::Pressed => {
                if event.logical_key == Key::Named(NamedKey::Escape) {
                    self.escape(event.repeat);
                } else {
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

    pub fn capture(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        let input = self.egui.take_egui_input(&self.window);
        let ctx = self.ctx.clone();
        let out = ctx.run_ui(input, |root| {
            let _ = self.ui(root);
        });
        self.render(self.scale())?;
        let mut paint = UiPaint {
            jobs: ctx.tessellate(out.shapes, out.pixels_per_point),
            textures: out.textures_delta,
            pixels_per_point: out.pixels_per_point,
        };
        let quads = self.quads();
        self.presenter.capture(&mut paint, &quads)
    }
}

const CLOSE: &str = "Two separate parts of the path overlap here: zoom in or use another plane.";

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
