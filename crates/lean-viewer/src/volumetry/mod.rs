//! 14D Volumetry & Segmentation: marking structures slice by slice or in 3D, by hand or with the
//! help of the picture, and measuring them. `lean_volumetry` does the mathematics, `state` holds
//! the work, `ops` and `work` compute beside the interface; this module is the window and its
//! events.

pub mod check;
mod compare;
pub(crate) mod demo;
pub(crate) mod files;
mod ops;
mod overlay;
mod panel;
mod picture;
mod scene;
mod state;
pub(crate) mod views;
mod work;

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_geometry::Vec3;
use lean_mpr::view::{Rect, ZOOM_PER_UNIT};
use lean_resources::ResourceManager;
use lean_series_volume::{Progress, RequestError, SeriesRef, Ticket, VolumeProvider};
use lean_volume::Volume;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::app::Ev;
use crate::gpu::{ImageQuad, Presented, Presenter, UiPaint};
use crate::input;
use crate::job::Backoff;
use crate::saving;
use crate::slab::state::{InputModifiers, PointerButton, SeriesKind};
use crate::slab::{DoubleClick, MIN_SIZE, Want, series_kind};
use crate::view::Rect as PhysRect;
use overlay::inside;
use panel::Act;
use picture::{Fresh, Picture};
use scene::{Paint, Scene, Shot};
use state::{CONTEXT, RADIUS, Spot, State, Tool};
use views::{Plan, Splitter, View};

pub const NAME: &str = "Volumetry";
pub const TITLE: &str = "LeanDicom — Volumetry & Segmentation (experimental)";
/// Closed series whose segments are kept while their study is open.
const SESSIONS: usize = 4;

/// What stays of a closed window until its study is closed.
struct Kept {
    history: Box<lean_volumetry::doc::History>,
    home: Option<files::Home>,
    follow: compare::Follow,
    /// The segments as another examination of the patient sees them.
    visit: Option<(lean_index::StudyPatient, compare::Visit)>,
}

#[derive(Default)]
pub struct Hub {
    pub want: Option<Want>,
    pub window: Option<Box<VolumetryWindow>>,
    parked: Option<(Arc<Window>, Presenter)>,
    kept: Vec<(SeriesRef, Kept)>,
    /// The division of the last window, for the next one.
    pub plan: Option<Plan>,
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
            self.lost_save = Some("The Volumetry window was closed".into());
        }
        self.shots.extend(w.save.shot.take().map(|s| *s));
        let kept = match w.state.as_mut() {
            Some(s) => {
                self.plan = Some(s.plan.clone());
                let home = w.files.home.take();
                let follow = std::mem::take(&mut w.files.follow);
                let visit = w.files.passport.as_ref().zip(visit(s, &w.files, &w.label));
                let visit = visit.map(|(p, v)| (p.patient, v));
                s.keep().map(|history| Kept {
                    history,
                    home,
                    follow,
                    visit,
                })
            }
            // Closed before the volume came: the segments were not looked at yet.
            None => w.kept.take(),
        };
        if let Some(k) = kept {
            self.kept.retain(|x| x.0 != w.series);
            self.kept.push((w.series.clone(), k));
            // What is in no file stays, however many there are.
            if self.kept.len() > SESSIONS
                && let Some(i) = self.kept.iter().position(|k| k.1.history.is_saved())
            {
                self.kept.remove(i);
            }
        }
        lean_mpr::reaper::dispose((
            w.state.take(),
            std::mem::take(&mut w.pictures),
            w.scene.take(),
        ));
        // Same rule as the other windows (09G.2): a Vulkan surface is kept hidden and blank.
        let VolumetryWindow {
            window, presenter, ..
        } = *w;
        self.parked = presenter.park(window, TITLE);
    }

    /// Diagnostics: a closed window is kept to be used again (Vulkan).
    #[doc(hidden)]
    pub fn keeps_window(&self) -> bool {
        self.parked.is_some()
    }

    pub fn is_parked(&self, id: WindowId) -> bool {
        self.parked.as_ref().is_some_and(|(w, _)| w.id() == id)
    }

    pub fn discard_parked(&mut self) {
        self.parked = None;
    }

    /// Segments of these series are in no file.
    pub fn unsaved(&self, own: impl Fn(&SeriesRef) -> bool) -> bool {
        let open = self.window.as_ref().is_some_and(|w| {
            own(&w.series)
                && match (&w.state, &w.kept) {
                    (Some(s), _) => !s.history.is_saved(),
                    (None, k) => k.as_ref().is_some_and(|k| !k.history.is_saved()),
                }
        });
        open || (self.kept.iter()).any(|(r, k)| own(r) && !k.history.is_saved())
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
        let mut w = VolumetryWindow::open(
            want, parked, el, proxy, main, manager, font, provider, size, maximized,
        )?;
        // Other examinations of the same patient that were segmented before.
        let patient = (w.index.as_ref())
            .and_then(|i| i.studies.iter().find(|s| s.key == w.series.study))
            .map(|s| s.patient)
            .filter(|p| matches!(p, lean_index::StudyPatient::Known(_)));
        w.others = (self.kept.iter())
            .filter_map(|k| k.1.visit.as_ref())
            .filter(|v| Some(v.0) == patient)
            .map(|v| v.1.clone())
            .collect();
        w.kept = kept;
        w.plan = self.plan.clone();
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

/// What a pressed button is doing.
enum Drag {
    Tool(View, Rect),
    Pan(View, Rect),
    Window(input::WindowDrag),
    Splitter(Splitter),
    /// Turning, moving and enlarging the 3D view; whether the pointer moved at all.
    Turn(Rect, bool),
    Slide(Rect),
    Enlarge,
}

/// Milliseconds of the last frame, by part.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    pub interface: f64,
    pub pictures: f64,
    pub solid: f64,
    pub present: f64,
}

pub struct VolumetryWindow {
    pub window: Arc<Window>,
    pub(crate) ctx: egui::Context,
    egui: egui_winit::State,
    pub presenter: Presenter,
    pub label: String,
    pub series: SeriesRef,
    pub kind: SeriesKind,
    pub save: saving::Saver,
    pub close_requested: bool,
    pub files: files::Files,
    index: Option<Arc<lean_index::StudyIndex>>,
    /// Another series chosen in the main window, waiting for the user's word.
    pub offered: Option<Box<Want>>,
    pub accepted: Option<Box<Want>>,
    ticket: Option<Ticket>,
    pub phase: Phase,
    pub state: Option<Box<State>>,
    kept: Option<Kept>,
    others: Vec<compare::Visit>,
    plan: Option<Plan>,
    manager: Arc<ResourceManager>,
    proxy: EventLoopProxy<Ev>,
    want_window: Option<(f64, f64)>,
    want_invert: bool,
    want_start: Option<Vec3>,
    pictures: Vec<(View, Picture)>,
    pub(crate) scene: Option<Scene>,
    pub solid_error: Option<String>,
    /// The views on screen, heads included, in points.
    pub places: Vec<(View, Rect)>,
    splitters: Vec<Splitter>,
    cube: Option<Rect>,
    pub left: bool,
    pub right: bool,
    last_tools: Vec<Tool>,
    drag: Option<Drag>,
    notches: Notches,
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

/// Whole steps of a wheel; what is left over waits for the next turn the same way.
#[derive(Default)]
struct Notches(f64);

impl Notches {
    fn add(&mut self, units: f64) -> i64 {
        if self.0 * units < 0.0 {
            self.0 = 0.0;
        }
        self.0 += units;
        let n = (self.0 / 120.0).trunc();
        self.0 -= n * 120.0;
        n as i64
    }
}

impl VolumetryWindow {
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
                        .map_err(|e| format!("The Volumetry window could not be opened: {e}"))?,
                );
                let size = window.inner_size();
                let presenter = main
                    .sibling(window.clone(), (size.width, size.height))
                    .map_err(|e| format!("The Volumetry surface could not be created: {e}"))?;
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
                let _ = proxy.send_event(Ev::Volumetry);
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
                    Phase::Failed(format!("Volumetry is not possible: {r}")),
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
            files: files::Files::default(),
            index: Some(want.index),
            offered: None,
            accepted: None,
            ticket,
            phase,
            state: None,
            kept: None,
            others: Vec::new(),
            plan: None,
            manager,
            proxy,
            want_window: want.window,
            want_invert: want.invert,
            want_start: want.start,
            pictures: Vec::new(),
            scene: None,
            solid_error: None,
            places: Vec::new(),
            splitters: Vec::new(),
            cube: None,
            left: true,
            right: size.0 >= 1200.0 || maximized,
            last_tools: Vec::new(),
            drag: None,
            notches: Notches::default(),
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

    /// Takes the finished volume and the results of the threads. Returns whether to draw.
    pub fn poll(&mut self) -> bool {
        if let Some(s) = &mut self.state {
            let more = self.files.poll(&s.source, wake(&self.proxy));
            let any = s.news() || !more.is_empty();
            for n in more {
                match n {
                    files::News::Say(t) => s.say(t),
                    files::News::Warn(t) => s.warn(t),
                    files::News::Saved(t, revision, doc, leaving) => {
                        s.history.mark_saved(revision, &doc);
                        s.say(t);
                        self.close_requested |= leaving;
                    }
                }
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
                eprintln!("Volumetry volume: {e}");
                self.phase = Phase::Failed(crate::mpr::build_error_text(&e));
            }
        }
        true
    }

    fn ready(&mut self, volume: Arc<Volume>) {
        self.volume_after = Some(self.started.elapsed());
        let ct = self.kind == SeriesKind::VerifiedHuCt;
        let window = self.want_window.unwrap_or((40.0, 400.0));
        let grid = lean_volume::dvr::Grid::of(volume.geometry());
        let wake = wake(&self.proxy);
        let state = State::new(
            volume,
            self.kind,
            window,
            self.want_invert,
            self.want_start,
            wake,
        );
        let mut s = match state {
            Ok(s) => Box::new(s),
            Err(e) => {
                eprintln!("Volumetry threads: {e}");
                self.phase = Phase::Failed("The computation threads could not be started.".into());
                return;
            }
        };
        if self.want_window.is_none() && !ct {
            let (lo, hi) = (f64::from(s.range.2[0]), f64::from(s.range.2[4]));
            s.window = ((lo + hi) / 2.0, (hi - lo).max(1.0));
            s.first_window = s.window;
        }
        if let Some(p) = self.plan.take() {
            s.plan = p;
        }
        if let Some(k) = self.kept.take() {
            s.restore(*k.history);
            self.files.home = k.home;
            self.files.follow = k.follow;
        }
        match grid {
            Some(g) => {
                let (d, q) = (&self.presenter.device, &self.presenter.queue);
                self.scene = Some(Scene::new(d, q, self.manager.clone(), g));
            }
            None => self.solid_error = Some("The 3D view is not available for this volume.".into()),
        }
        if let Some(index) = self.index.take() {
            let p = files::Passport::new(&index, &self.series, &s.source.grid);
            self.files.passport = p.map(Arc::new);
        }
        for v in self.others.drain(..) {
            self.files.follow.add(v);
        }
        s.fit();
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
                Phase::Failed(_) => "failed",
                Phase::Preparing => "waiting for the volume",
            },
            self.hidden,
            self.presents,
            self.state
                .as_ref()
                .map(|s| (s.idle(), s.version, self.presented, s.note.clone())),
        )
    }

    /// Nothing is left to compute and the newest state is on screen.
    pub fn settled(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| s.idle() && self.presented == Some(s.version))
            && !self.files.working()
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
            source: "Volumetry Window",
            scopes: [
                format!("Active view ({})", s.active.name()),
                if self.places.len() > 1 {
                    "All views".into()
                } else {
                    String::new()
                },
            ],
            pixels: [(one.w, one.h), (all.w, all.h)],
            lock: self.save_lock(),
            guides: None,
            measures: false,
            most: self.presenter.longest_edge(),
        })
    }

    fn save_lock(&self) -> Vec<(u64, u64)> {
        vec![(4, self.state.as_ref().map_or(0, |s| s.version))]
    }

    fn save_frames(&self, wide: bool) -> Vec<PhysRect> {
        let Some(s) = &self.state else {
            return Vec::new();
        };
        let k = self.scale();
        let one = |p: &&(View, Rect)| wide || p.0 == s.active || self.places.len() == 1;
        let places = self.places.iter().filter(one);
        places.map(|p| physical(inside(p.1), k)).collect()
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
        Ok(saving::Shot::new(
            grab?,
            kept,
            save,
            saving::Origin::Volumetry,
        ))
    }

    pub(crate) fn release(&mut self) {
        self.modifiers = InputModifiers::default();
        // Another window took the pointer: what was painted so far is kept, once.
        if matches!(self.drag.take(), Some(Drag::Tool(..)))
            && let Some(s) = &mut self.state
        {
            s.release();
        }
    }

    // --- drawing ---

    fn render(&mut self, k: f64) -> Result<(), String> {
        let Some(s) = &mut self.state else {
            return Ok(());
        };
        let began = Instant::now();
        let tone = s.tone();
        let shown = |v: View| self.places.iter().any(|p| p.0 == v);
        self.pictures.retain(|p| shown(p.0));
        for v in View::FLAT.into_iter().filter(|v| shown(*v)) {
            let plane = s.plane(v);
            let at = s.cross[plane.axis];
            let i = match self.pictures.iter().position(|p| p.0 == v) {
                Some(i) => i,
                None => {
                    let p = Picture::new(s.source.image(), &s.source.grid, plane, at);
                    self.pictures.push((v, p));
                    self.pictures.len() - 1
                }
            };
            if self.pictures[i].1.at != at {
                self.pictures[i].1 = Picture::new(s.source.image(), &s.source.grid, plane, at);
            }
            let p = &mut self.pictures[i].1;
            if p.shown != Some((s.painted, tone)) {
                let [w, h] = p.size.map(|n| n as u32);
                let known = p.shown.is_some();
                match p.paint(plane, tone, s.layers(plane.axis, at)) {
                    Fresh::None if known => {}
                    Fresh::Part(r) if known => {
                        let at = [r[0].start as u32, r[1].start as u32];
                        let size = [r[0].len() as u32, r[1].len() as u32];
                        (self.presenter).set_rgba8_part(v.id(), &p.part(&r), at, size)?;
                    }
                    _ => self.presenter.set_rgba8(v.id(), &p.pixels(), w, h)?,
                }
                p.shown = Some((s.painted, tone));
            }
        }
        self.timing.pictures = began.elapsed().as_secs_f64() * 1000.0;
        let began = Instant::now();
        if let (Some(scene), Some((_, r))) = (
            &mut self.scene,
            self.places.iter().find(|p| p.0 == View::Solid),
        ) {
            let size = physical(inside(*r), k);
            let drawn = draw_solid(scene, s, (size.w as u32, size.h as u32));
            self.solid_error = drawn.err();
            if let Some(t) = scene.texture() {
                self.presenter.set_texture(View::Solid.id(), t);
            }
        }
        self.timing.solid = began.elapsed().as_secs_f64() * 1000.0;
        Ok(())
    }

    fn quads(&self) -> Vec<(u64, ImageQuad)> {
        let k = self.scale();
        let Some(s) = &self.state else {
            return Vec::new();
        };
        self.places
            .iter()
            .filter_map(|&(v, r)| {
                let r = inside(r);
                let clip = physical(r, k);
                if v == View::Solid {
                    self.scene.as_ref()?.texture()?;
                    let turn = crate::gpu::IDENTITY;
                    return Some((
                        v.id(),
                        ImageQuad {
                            rect: clip,
                            clip,
                            smooth: false,
                            turn,
                        },
                    ));
                }
                self.pictures.iter().find(|p| p.0 == v)?;
                let plane = s.plane(v);
                let map = s.map(v, r);
                let c = map.screen((0.0, 0.0));
                let (w, h) = (plane.size.0 * map.scale * k, plane.size.1 * map.scale * k);
                let rect = PhysRect {
                    x: c.0 * k - w / 2.0,
                    y: c.1 * k - h / 2.0,
                    w,
                    h,
                };
                // Far enlarged, single voxels are what one wants to see.
                let smooth = w / (plane.n[0] as f64) < 12.0;
                Some((
                    v.id(),
                    ImageQuad {
                        rect,
                        clip,
                        smooth,
                        turn: plane.slant(),
                    },
                ))
            })
            .collect()
    }

    /// The middle of the volume, around which the 3D view turns.
    pub(crate) fn center(&self) -> Vec3 {
        self.scene
            .as_ref()
            .map_or(Vec3::new(0.0, 0.0, 0.0), |s| s.grid.center())
    }

    /// Points of the screen for a millimeter in the 3D view.
    pub(crate) fn solid_scale(&self, s: &State, r: Rect) -> f64 {
        let radius = self.scene.as_ref().map_or(1.0, |s| s.grid.radius());
        r.width().min(r.height()) * s.camera.zoom / (2.0 * radius)
    }

    /// Bars, panels, marks and dialogs. The places of the pictures come out of it.
    fn ui(&mut self, root: &mut egui::Ui) -> Vec<Act> {
        let mut acts = Vec::new();
        if let Some(mut s) = self.state.take() {
            s.sync_handles();
            panel::bar(self, &s, root, &mut acts);
            panel::status(self, &s, root);
            panel::left(self, &s, root, &mut acts);
            panel::right(self, &s, root, &mut acts);
            self.state = Some(s);
        }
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
                let Some(s) = self.state.take() else {
                    self.places.clear();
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
                self.views(&s, ui, &mut acts);
                self.state = Some(s);
            });
        if self.save.layers.is_none() && self.save.form.is_some() {
            let lock = self.save_lock();
            self.save.dialog(root.ctx(), &lock);
        }
        if self.save.layers.is_none()
            && let Some(s) = &self.state
        {
            let saved = s.history.is_saved();
            self.files.show(s.doc(), saved, root.ctx(), &mut acts);
        }
        acts
    }

    fn views(&mut self, s: &State, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        self.places = s.plan.places(self.image_area);
        self.splitters = s.plan.splitters(self.image_area);
        for b in &self.splitters {
            ui.painter()
                .rect_filled(overlay::area(b.at), 0.0, crate::theme::P.bg);
        }
        self.cube = None;
        for (v, r) in self.places.clone() {
            overlay::head(s, v, r, ui, acts);
            let r = inside(r);
            if v != View::Solid {
                let pic = self
                    .pictures
                    .iter()
                    .find(|p| p.0 == v && p.1.at == s.cross[s.plane(v).axis]);
                overlay::slice(self, s, v, r, pic.map(|p| &p.1), ui);
                continue;
            }
            overlay::solid(self, s, r, ui);
            let area = overlay::area(r);
            if let Some(size) = crate::cinematic::cube::size(area.size())
                && self.save.layers.is_none()
            {
                let at = egui::Rect::from_min_size(
                    area.right_top() + egui::vec2(-size - 6.0, 6.0),
                    egui::Vec2::splat(size),
                );
                self.cube = Some(Rect::new(
                    f64::from(at.min.x),
                    f64::from(at.min.y),
                    f64::from(at.max.x),
                    f64::from(at.max.y),
                ));
                let mut turns = Vec::new();
                crate::cinematic::cube::show(ui, at, &s.camera, &mut turns);
                for t in turns {
                    use crate::cinematic::panel::Act as Turn;
                    match t {
                        Turn::Orbit(x, y) => acts.push(Act::Orbit(x, y)),
                        Turn::Point(a) => acts.push(Act::Point(a)),
                        _ => {}
                    }
                }
            }
        }
        if self.save.layers.is_none() {
            overlay::question(s, self.image_area, ui, acts);
            self.pointer_shape(s, ui.ctx());
        }
    }

    fn pointer_shape(&self, s: &State, ctx: &egui::Context) {
        use egui::CursorIcon as C;
        let split = match &self.drag {
            Some(Drag::Splitter(b)) => Some(b),
            Some(_) => None,
            None => self.splitters.iter().find(|b| near(b, self.cursor)),
        };
        if let Some(b) = split {
            ctx.set_cursor_icon(if b.upright {
                C::ResizeHorizontal
            } else {
                C::ResizeVertical
            });
        } else if self.over_image()
            && let Some((v, _)) = self.view_at(self.cursor)
            && v != View::Solid
            && s.tool != Tool::Look
        {
            // The ring of the brush is its own pointer.
            ctx.set_cursor_icon(if s.tool.is_brush() {
                C::None
            } else {
                C::Crosshair
            });
        }
    }

    pub(crate) fn draw(&mut self) {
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
        if let Err(e) = self.render(self.scale()) {
            eprintln!("Volumetry image: {e}");
        }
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
            Act::Close => return self.ask_close(),
            Act::File(d) => return self.file(d),
            Act::Fill(k, w, name, p) => return self.files.fill(k, w, name, p),
            Act::Pair(here, series, there) => return self.files.follow.pair(here, &series, there),
            Act::Unvisit(series) => return self.files.follow.remove(&series),
            Act::Picture => {
                self.save.asked = Some(Instant::now());
                self.save.note.clear();
                return;
            }
            Act::Left => return self.left ^= true,
            Act::Right => {
                let on = !self.shows_right();
                self.right = on;
                self.left &= !(on && self.is_narrow());
                return;
            }
            Act::Change => {
                self.accepted = self.offered.take();
                return;
            }
            Act::Keep => return self.offered = None,
            _ => {}
        }
        let Some(s) = &mut self.state else { return };
        match a {
            Act::Layout(l) => {
                s.plan = Plan::of(l);
                s.touch();
                s.compute();
            }
            Act::Put(place, view) => {
                s.plan.put(place, view);
                s.touch();
                s.compute();
            }
            Act::Big(v) => {
                s.plan.toggle_big(v);
                s.active = v;
                s.touch();
                s.compute();
            }
            Act::Tool(t) => {
                s.take_tool(t);
                self.last_tools.retain(|x| *x != t);
                self.last_tools.push(t);
            }
            Act::Options(o) => s.set_options(*o),
            Act::Undo => s.undo(),
            Act::Redo => s.redo(),
            Act::Fit => s.fit(),
            Act::Preset(r) => {
                if let Some(w) = crate::presets::window(r) {
                    s.window = w.unwrap_or(s.first_window);
                }
            }
            Act::Window(level, width) => s.window = (level, width),
            Act::ResetWindow => s.window = s.first_window,
            Act::Invert => s.invert ^= true,
            Act::Add => s.add_segment(),
            Act::Select(id) => s.select(id),
            Act::Name(id, t) => s.dress(id, |x| x.name = t),
            Act::Group(id, t) => s.dress(id, |x| x.group = t),
            Act::Color(id, c) => s.dress(id, |x| x.color = c),
            Act::Opacity(id, a) => s.dress(id, |x| x.opacity = a),
            Act::Visible(id, on) => s.dress(id, |x| x.visible = on),
            Act::Lock(id, on) => s.dress(id, |x| x.locked = on),
            Act::Delete(id) => s.arrange("Delete Segment", |d| d.remove(id)),
            Act::Copy(id) => s.arrange("Duplicate Segment", |d| d.duplicate(id).map(|_| ())),
            Act::Shift(id, by) => s.arrange("Move Segment", |d| d.shift(id, by)),
            Act::Merge(into, from) => s.arrange("Merge Segments", |d| {
                d.merge(&[into, from])?;
                d.active = Some(into);
                Ok(())
            }),
            Act::AcceptSlices => s.accept_slices(),
            Act::Command(op) => {
                let direct = matches!(op, ops::Op::Threshold { .. });
                s.command(op, direct);
            }
            Act::With(id, how) => s.combine(id, how),
            Act::Apply => s.accept(),
            Act::Cancel => s.reject(),
            Act::Lines(how) => s.change_lines(how),
            Act::Carry(by) => s.carry(by),
            Act::ClearSeeds => s.clear_seeds(),
            Act::CloseLine => s.close_draft(),
            Act::ShowSegment => s.show_segment(),
            Act::Context(c) => s.set_context(c),
            Act::Clip(i, side) => s.clip[i] = side,
            Act::Outline => s.outline ^= true,
            Act::Wire => s.wire ^= true,
            Act::Camera(v) => {
                let c = lean_volume::dvr::Camera::looking(v);
                (s.camera.right, s.camera.up) = (c.right, c.up);
            }
            Act::Orbit(x, y) => s.camera.rotate(x * ORBIT, y * ORBIT),
            Act::Point(a) => s.camera.point(a),
            Act::Go(v) => s.go(v),
            _ => {}
        }
        s.touch();
    }

    /// Closes, but asks first when segments are in no file.
    pub fn ask_close(&mut self) {
        match &self.state {
            Some(s) if !s.history.is_saved() => {
                self.files.page = Some(files::Page::Leave);
                self.redraw();
            }
            _ => self.close_requested = true,
        }
    }

    pub fn file(&mut self, what: files::Do) {
        self.redraw();
        let Some(s) = &mut self.state else { return };
        if what == files::Do::Leave {
            self.files.page = None;
            self.close_requested = true;
            return;
        }
        if s.busy() || s.stroke.is_some() || s.proposal.is_some() {
            return s.warn("Apply or cancel the preview first.");
        }
        if what == files::Do::Compare
            && let Some(v) = visit(s, &self.files, &self.label)
        {
            self.files.page = Some(files::Page::Compare(Box::new(v)));
        }
        let unit = panel::unit(self.kind);
        let (source, revision) = (s.source.clone(), s.history.revision());
        let wake = wake(&self.proxy);
        let whole = what == files::Do::Replace;
        match (self.files).act(what, &source, s.history.doc(), revision, unit, wake) {
            Ok(Some(doc)) => {
                let written = whole && self.files.fresh();
                s.commit("Open Segmentation", doc);
                if written {
                    let (r, d) = (s.history.revision(), s.doc().clone());
                    s.history.mark_saved(r, &d);
                }
            }
            Ok(None) => {}
            Err(e) => s.warn(e),
        }
    }

    /// Too narrow for both panels.
    pub(crate) fn is_narrow(&self) -> bool {
        f64::from(self.window.inner_size().width) / self.scale() < 980.0
    }

    /// A narrow window has room for one panel; the other comes back with the room.
    pub(crate) fn shows_right(&self) -> bool {
        self.right && !(self.left && self.is_narrow())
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
        self.act(Act::Invert);
    }
    pub fn preset(&mut self, r: crate::presets::PresetRef) {
        self.act(Act::Preset(r));
    }

    // --- pointer ---

    pub(crate) fn alt(&self) -> bool {
        self.modifiers.alt
    }

    fn view_at(&self, at: (f64, f64)) -> Option<(View, Rect)> {
        let mut all = self.places.iter().map(|p| (p.0, inside(p.1)));
        all.find(|p| p.1.contains(at))
    }

    /// The pointer is over the picture of this view, or was pressed there.
    pub(crate) fn hovers(&self, v: View) -> bool {
        match &self.drag {
            Some(Drag::Tool(x, _)) => *x == v,
            Some(_) => false,
            None => self.over_image() && self.view_at(self.cursor).is_some_and(|x| x.0 == v),
        }
    }

    pub(crate) fn over_image(&self) -> bool {
        let at = egui::pos2(self.cursor.0 as f32, self.cursor.1 as f32);
        self.image_area.contains(self.cursor)
            && self.cube.is_none_or(|c| !c.contains(self.cursor))
            && !egui::Popup::is_any_open(&self.ctx)
            && self
                .ctx
                .layer_id_at(at)
                .is_none_or(|l| l.order == egui::Order::Background)
    }

    /// Place and value under the pointer.
    pub(crate) fn under_pointer(&self, s: &State) -> Option<(Vec3, Option<f32>)> {
        let (v, r) = self.view_at(self.cursor).filter(|v| v.0 != View::Solid)?;
        let spot = s.spot(v, r, self.cursor);
        s.voxel(&spot)?;
        let p = &self.pictures.iter().find(|p| p.0 == v)?.1;
        let value = p.value(s.plane(v).cell(spot.p))?;
        Some((spot.world, Some(value).filter(|v| !v.is_nan())))
    }

    fn spot(&self, v: View, r: Rect) -> Option<Spot> {
        Some(self.state.as_ref()?.spot(v, r, self.cursor))
    }

    pub fn pointer_motion(&mut self, to: (f64, f64)) {
        let (dx, dy) = (to.0 - self.cursor.0, to.1 - self.cursor.1);
        self.cursor = to;
        let (alt, shift) = (self.modifiers.alt, self.modifiers.shift);
        let over = self.over_image();
        let hovered = self.view_at(to).filter(|v| over && v.0 != View::Solid);
        let spot = match &self.drag {
            Some(Drag::Tool(v, r)) => self.spot(*v, *r),
            _ => hovered.and_then(|(v, r)| self.spot(v, r)),
        };
        let area = self.image_area;
        let Some(s) = &mut self.state else { return };
        match &mut self.drag {
            None => {
                s.moved(spot, alt);
                // The numbers of the status bar follow the pointer.
                self.window.request_redraw();
                return;
            }
            Some(Drag::Tool(..)) => {
                if let Some(p) = spot {
                    s.drag(p, shift);
                }
            }
            Some(Drag::Pan(v, r)) => s.pan(*v, *r, (dx, dy)),
            Some(Drag::Window(wl)) => {
                let gain = input::gains::window();
                s.window = wl.apply(s.window, dx * gain, dy * gain, Instant::now());
                s.touch();
            }
            Some(Drag::Splitter(b)) => {
                // The window may have changed its size meanwhile.
                (b.from, b.to) = if b.upright {
                    (area.x0, area.x1)
                } else {
                    (area.y0, area.y1)
                };
                s.plan.drag(b, to);
                s.touch();
            }
            Some(Drag::Turn(_, moved)) => {
                *moved |= dx.abs() + dy.abs() > 0.0;
                let k = ORBIT * input::gains::orbit();
                s.camera.rotate(dx * k, dy * k);
                s.touch();
            }
            Some(Drag::Slide(r)) => {
                let radius = self.scene.as_ref().map_or(1.0, |s| s.grid.radius());
                let mm = 2.0 * radius / (r.width().min(r.height()) * s.camera.zoom);
                s.camera.pan.0 += dx * mm;
                s.camera.pan.1 -= dy * mm;
                s.touch();
            }
            Some(Drag::Enlarge) => {
                s.camera.zoom_by((-dy * 0.008 * input::gains::zoom()).exp());
                s.touch();
            }
        }
        self.window.request_redraw();
    }

    pub fn pointer_press(&mut self, button: PointerButton, double: bool) {
        self.window.request_redraw();
        if self.drag.is_some() {
            return;
        }
        if button == PointerButton::Left
            && self.over_image()
            && let Some(b) = self.splitters.iter().find(|b| near(b, self.cursor))
        {
            self.drag = Some(Drag::Splitter(*b));
            return;
        }
        if !self.over_image() {
            return;
        }
        let at = self.cursor;
        // The head of a view: a double click enlarges it.
        if let Some((v, _)) = self
            .places
            .iter()
            .find(|p| p.1.contains(at) && !inside(p.1).contains(at))
        {
            if double {
                let v = *v;
                self.act(Act::Big(v));
            }
            return;
        }
        let Some((v, r)) = self.view_at(at) else {
            return;
        };
        let Some(s) = &mut self.state else { return };
        s.active = v;
        s.touch();
        self.drag = match (button, v == View::Solid) {
            (PointerButton::Left, true) => {
                if double {
                    s.plan.toggle_big(v);
                    s.compute();
                    return;
                }
                Some(Drag::Turn(r, false))
            }
            (PointerButton::Middle, true) => Some(Drag::Slide(r)),
            (PointerButton::Right, true) => Some(Drag::Enlarge),
            (PointerButton::Middle, false) => Some(Drag::Pan(v, r)),
            (PointerButton::Right, false) => {
                Some(Drag::Window(input::WindowDrag::new(Instant::now())))
            }
            (PointerButton::Left, false) => {
                if double && s.draft.as_ref().is_some_and(|d| !d.tool.is_dragged_line()) {
                    s.close_draft();
                    return;
                }
                if double && s.tool == Tool::Look {
                    s.plan.toggle_big(v);
                    s.compute();
                    return;
                }
                if s.closes(v, r, at) {
                    s.close_draft();
                    return;
                }
                let voxel = s.source.grid.step(s.plane(v).across).length();
                s.reach = 9.0 / (s.map(v, r).scale * voxel);
                let spot = s.spot(v, r, at);
                s.press(spot, self.modifiers.alt, self.modifiers.shift);
                Some(Drag::Tool(v, r))
            }
        };
    }

    pub fn pointer_release(&mut self, button: PointerButton) {
        let held = match &self.drag {
            Some(Drag::Pan(..) | Drag::Slide(_)) => PointerButton::Middle,
            Some(Drag::Window(_) | Drag::Enlarge) => PointerButton::Right,
            Some(_) => PointerButton::Left,
            None => return,
        };
        if held != button {
            return;
        }
        self.window.request_redraw();
        let drag = self.drag.take();
        let ray = match &drag {
            Some(Drag::Turn(r, false)) => self.ray(*r),
            _ => None,
        };
        let Some(s) = &mut self.state else { return };
        match drag {
            Some(Drag::Tool(..)) => s.release(),
            Some(Drag::Turn(_, false)) => {
                // A click without a drag: the slices go to the place on the surface.
                if let Some((from, dir)) = ray
                    && let Some((id, v)) = s.meet(from, dir)
                {
                    s.select(id);
                    s.go(v);
                }
            }
            _ => {}
        }
        s.touch();
    }

    /// The ray into the 3D view under the pointer.
    fn ray(&self, r: Rect) -> Option<(Vec3, Vec3)> {
        let s = self.state.as_ref()?;
        let scale = self.solid_scale(s, r);
        let c = r.center();
        let x = (self.cursor.0 - c.0) / scale - s.camera.pan.0;
        let y = -(self.cursor.1 - c.1) / scale - s.camera.pan.1;
        let f = s.camera.forward();
        let radius = self.scene.as_ref()?.grid.radius();
        Some((
            self.center() + s.camera.right * x + s.camera.up * y - f * radius,
            f,
        ))
    }

    pub fn wheel(&mut self, units: f64) {
        if !self.over_image() {
            return;
        }
        let Some((v, r)) = self.view_at(self.cursor) else {
            return;
        };
        let (ctrl, shift) = (self.modifiers.ctrl, self.modifiers.shift);
        let at = self.cursor;
        let painting = matches!(self.drag, Some(Drag::Tool(..)));
        let Some(s) = &mut self.state else { return };
        if ctrl && shift {
            let mut o = s.options.clone();
            o.radius_mm = (o.radius_mm * (units * 0.0012).exp()).clamp(RADIUS.0, RADIUS.1);
            s.set_options(o);
        } else if v == View::Solid {
            s.camera.zoom_by((units * ZOOM_PER_UNIT).exp());
            s.touch();
        } else if ctrl {
            s.zoom(v, r, at, (units * ZOOM_PER_UNIT).exp());
        } else if !painting {
            // Towards the user: the next slice.
            let n = -self.notches.add(units);
            if n != 0 {
                s.scroll(v, if shift { n * 5 } else { n });
            }
        }
        self.window.request_redraw();
    }

    /// Esc: an open menu, a stroke, a line, a preview, the tool, an enlarged view; then it closes
    /// the window. A held key never closes.
    pub fn escape(&mut self, repeat: bool) {
        self.window.request_redraw();
        if egui::Popup::is_any_open(&self.ctx) {
            egui::Popup::close_all(&self.ctx);
            return;
        }
        let held = self.drag.take();
        if let Some(s) = &mut self.state {
            if s.escape() || held.is_some() {
                return;
            }
            if s.plan.big.take().is_some() {
                s.touch();
                s.compute();
                return;
            }
        }
        if !repeat {
            self.ask_close();
        }
    }

    pub fn key(&mut self, key: &Key) {
        let text = match key {
            Key::Character(c) => c.to_lowercase(),
            _ => String::new(),
        };
        let (ctrl, shift) = (self.modifiers.ctrl, self.modifiers.shift);
        let Some(s) = &mut self.state else {
            if ctrl && text == "w" {
                self.close_requested = true;
            }
            return;
        };
        let active = if s.active == View::Solid {
            View::Axial
        } else {
            s.active
        };
        let fast = if shift { 5 } else { 1 };
        let act = match (key, text.as_str()) {
            (Key::Named(NamedKey::Enter), _) => {
                if s.proposal.is_some() {
                    Act::Apply
                } else {
                    Act::CloseLine
                }
            }
            (Key::Named(NamedKey::Backspace), _) if s.draft.is_some() => Act::Undo,
            (Key::Named(NamedKey::Delete), _) => {
                s.delete_point();
                return self.window.request_redraw();
            }
            (Key::Named(NamedKey::PageUp), _) if ctrl => Act::Carry(-1),
            (Key::Named(NamedKey::PageDown), _) if ctrl => Act::Carry(1),
            (Key::Named(NamedKey::ArrowUp | NamedKey::ArrowLeft), _) => {
                s.scroll(active, -fast);
                return self.window.request_redraw();
            }
            (Key::Named(NamedKey::ArrowDown | NamedKey::ArrowRight), _) => {
                s.scroll(active, fast);
                return self.window.request_redraw();
            }
            (Key::Named(NamedKey::PageUp), _) => {
                s.scroll(active, -10);
                return self.window.request_redraw();
            }
            (Key::Named(NamedKey::PageDown), _) => {
                s.scroll(active, 10);
                return self.window.request_redraw();
            }
            (_, "w") if ctrl => Act::Close,
            (_, "s") if ctrl && shift => Act::Picture,
            (_, "s") if ctrl => Act::File(files::Do::Save),
            (_, "o") if ctrl => Act::File(files::Do::Open),
            (_, "z") if ctrl && shift => Act::Redo,
            (_, "z") if ctrl => Act::Undo,
            (_, "y") if ctrl => Act::Redo,
            (_, "0") if ctrl => Act::Fit,
            _ if ctrl => return,
            (_, "[" | "]") => {
                let k = if text == "[" { 1.0 / 1.15 } else { 1.15 };
                let mut o = s.options.clone();
                o.radius_mm = (o.radius_mm * k).clamp(RADIUS.0, RADIUS.1);
                Act::Options(Box::new(o))
            }
            (_, "p") => Act::Left,
            (_, "m") => Act::Right,
            (_, "i") => Act::Invert,
            (_, "h") => {
                let mut o = s.options.clone();
                o.shown ^= true;
                Act::Options(Box::new(o))
            }
            (_, t) => match t {
                "n" => Act::Tool(Tool::Look),
                "b" => Act::Tool(Tool::Brush),
                "e" => Act::Tool(Tool::Eraser),
                "s" => Act::Tool(Tool::Smart),
                "c" => Act::Tool(Tool::Freehand),
                "f" => Act::Tool(Tool::Bucket),
                "t" => Act::Tool(Tool::Threshold),
                "r" => Act::Tool(Tool::Grow),
                "g" => Act::Tool(Tool::Seeds),
                "x" => Act::Tool(Tool::Scissors),
                _ => return,
            },
        };
        self.act(act);
    }

    /// Keys belong to the interface (save dialog or a focused field).
    pub(crate) fn typing(&self) -> bool {
        self.save.modal() || self.files.modal() || self.ctx.egui_wants_keyboard_input()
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
        if self.save.modal() || self.files.modal() {
            match &event {
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed
                        && event.logical_key == Key::Named(NamedKey::Escape) =>
                {
                    if self.save.form.take().is_none() {
                        self.files.escape();
                    }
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
        // Saving works from a text field as well.
        let save = self.modifiers.ctrl
            && matches!(&event, WindowEvent::KeyboardInput { event, .. }
                if matches!(crate::app::letter(&event.logical_key), Key::Character(c) if c.eq_ignore_ascii_case("s")));
        if !typing || save {
            self.window_event(event, double);
        }
    }

    fn window_event(&mut self, event: WindowEvent, double: &mut DoubleClick) {
        match event {
            WindowEvent::CloseRequested => self.ask_close(),
            WindowEvent::DroppedFile(path) => {
                let wake = wake(&self.proxy);
                if let Some(s) = &mut self.state
                    && !self.files.modal()
                    && let Err(e) = self.files.read(path, &s.source, wake)
                {
                    s.warn(e);
                }
                self.window.request_redraw();
            }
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

/// The segments of the window as a point in time.
fn visit(s: &State, f: &files::Files, label: &str) -> Option<compare::Visit> {
    let p = f.passport.as_ref()?;
    let doc = s.doc();
    if doc.segments.iter().all(|x| x.mask.is_empty()) {
        return None;
    }
    let who = (p.key.series.clone(), label.to_owned(), p.exam.clone());
    let picture = Some((s.source.image(), s.window));
    Some(compare::Visit::of(doc, &s.source.grid, picture, who, false))
}

/// Threads report through the event loop.
fn wake(proxy: &EventLoopProxy<Ev>) -> impl Fn() + Clone + Send + 'static {
    let proxy = proxy.clone();
    move || {
        let _ = proxy.send_event(Ev::Volumetry);
    }
}

/// Radians for each point of a drag.
const ORBIT: f64 = std::f64::consts::PI / 360.0;

fn near(b: &Splitter, at: (f64, f64)) -> bool {
    let r = b.at;
    let more = if b.upright { (2.0, 0.0) } else { (0.0, 2.0) };
    r.adjusted(-more.0, -more.1, more.0, more.1).contains(at)
}

/// Sends new surfaces and draws the 3D view when something changed.
fn draw_solid(scene: &mut Scene, s: &mut State, size: (u32, u32)) -> Result<(), String> {
    let mut ids: Vec<u32> = s.doc().segments.iter().map(|x| x.id).collect();
    ids.push(CONTEXT);
    ids.retain(|id| s.solids.contains_key(id));
    scene.keep_only(&ids);
    for (id, b) in &mut s.solids {
        if !b.sent {
            scene.set(*id, &b.surface, b.fresh.as_deref())?;
            b.sent = true;
            b.fresh = Some(Vec::new());
        }
        if s.wire && *id != CONTEXT {
            scene.need_lines(*id, &b.surface)?;
        }
    }
    let mut paints: Vec<Paint> = s
        .doc()
        .segments
        .iter()
        .filter(|x| x.visible && scene.has(x.id))
        .map(|x| Paint {
            id: x.id,
            color: x.color,
            // Solid as it is made at first; lowered, one can look through it.
            opacity: (x.opacity / 0.45).min(1.0),
            faint: false,
        })
        .collect();
    if s.context != state::Context::None && scene.has(CONTEXT) {
        paints.push(Paint {
            id: CONTEXT,
            color: [205, 198, 188],
            opacity: 0.16,
            faint: true,
        });
    }
    let shot = Shot {
        camera: s.camera,
        size,
        clip: s.clips(),
        paints,
        outline: s.outline,
        wire: s.wire,
    };
    scene.draw(&shot).map(|_| ())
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
