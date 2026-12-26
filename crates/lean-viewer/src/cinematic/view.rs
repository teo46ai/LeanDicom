//! The picture of the Cinematic Render window: what the user chose, the gestures that change it, and
//! the schedule of the progressive renderer. Nothing here waits for the device.
//!
//! One batch is in flight at most, so the next one always carries the newest camera. While the
//! camera moves a batch is short; at rest batches grow until the picture has its samples, then
//! nothing runs. The volume's resolution is the same in motion and at rest.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use lean_gpu::{GpuCache, GpuError, WgpuTransport};
use lean_mpr::view::Rect;
use lean_volume::Volume;
use lean_volume::cinematic::{Light, Look, Material, Rig, Scene, Tone, Vec3};
use lean_volume::dvr::{Camera, Clip, Cut, DRAG_RADIANS, Grid, MAX_CUTS, Screen, Slab, ZOOM_RANGE};
use lean_volume::orbit::{Angles, MAX_FOV, wrapped};
use lean_volume::pick::{Picked, pick};

use super::engine::{CineRenderer, DvrVolume, MAX_SIDE, Pipelines, Still, Tile};
use crate::slab::state::{InputModifiers, PointerButton};

/// Device time of one batch while the camera moves, and at rest. A window that shares the device
/// waits no longer than this.
const MOVING_BATCH: Duration = Duration::from_millis(9);
const RESTING_BATCH: Duration = Duration::from_millis(22);
/// Batches stay short for this long after the last change.
const SETTLE: Duration = Duration::from_millis(170);
const LARGEST_BATCH: u32 = 32;
const OUTLINE_POINTS: usize = 2048;
const THICKNESS_GAIN: f64 = 0.25;
/// Scattering events after the first one.
const BOUNCES: u32 = 3;

/// How far the picture converges.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Quality {
    Fast,
    Balanced,
    High,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Fast, Quality::Balanced, Quality::High];
    pub fn samples(self) -> u32 {
        match self {
            Quality::Fast => 96,
            Quality::Balanced => 384,
            Quality::High => 1024,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Quality::Fast => "Fast",
            Quality::Balanced => "Balanced",
            Quality::High => "High",
        }
    }
}

/// The view of the quick "Oblique" button.
pub const OBLIQUE: (f64, f64) = (35.0, 20.0);
/// Quick places for views; they live as long as the window.
pub const SLOTS: usize = 4;
/// The mark of the turning point stays this long after it was chosen or used.
const MARK: Duration = Duration::from_millis(2500);
const ZERO: Vec3 = Vec3::new(0.0, 0.0, 0.0);
/// Orientations closer than this are the same: entering what is there changes nothing.
const SAME: f64 = 1e-9;

/// A stored view. Cuts are not part of it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Slot {
    pub settings: Settings,
    pivot: Option<Vec3>,
    azimuth: f64,
    /// Light, slab and material come back too, not the camera alone.
    pub whole: bool,
}

/// Everything the user chooses, cuts apart.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub camera: Camera,
    pub slab: Slab,
    pub material: Material,
    pub light: Light,
    pub tone: Tone,
    pub quality: Quality,
    /// Four samples per frame while moving: a calmer, slower picture.
    pub steady: bool,
}

impl Settings {
    pub fn of(look: Look, window: (f64, f64)) -> Self {
        Self {
            camera: Camera::default(),
            slab: Slab::default(),
            material: Material::of(look, window),
            light: Rig::Studio.light(),
            tone: Tone::default(),
            quality: Quality::Balanced,
            steady: false,
        }
    }

    pub fn scene(&self, grid: &Grid) -> Scene {
        Scene {
            camera: self.camera,
            clip: Clip {
                slab: self.slab.range(grid, self.camera.forward()),
                values: None,
            },
            material: self.material,
            light: self.light,
            bounces: BOUNCES,
        }
    }
}

/// What decides the light of the picture on the target.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Key {
    pub settings: Settings,
    pub scene: Scene,
    pub size: (u32, u32),
    pub mask: u64,
    pub cuts: u32,
}

impl Key {
    fn same_light(&self, o: &Key) -> bool {
        self.scene == o.scene && self.size == o.size && self.mask == o.mask
    }
}

struct Loaded {
    volume: Arc<DvrVolume>,
    renderer: CineRenderer,
}

enum Phase {
    Loading(Receiver<Result<Box<Loaded>, String>>),
    Ready(Box<Loaded>),
    Failed(String),
}

enum Gesture {
    Camera {
        pan: bool,
        anchor: Camera,
    },
    Thickness {
        anchor: Slab,
    },
    Outline {
        points: Vec<(f64, f64)>,
        keep: bool,
        on: Box<(Key, Rect)>,
    },
}

struct Drag {
    button: PointerButton,
    gesture: Gesture,
}

/// A PNG being computed; the settings it started with stay its own.
struct Saving {
    still: Still,
    key: Key,
    batch: u32,
    seen: u64,
    ready: bool,
}

/// Time from asking for a picture to handing it to the screen (checks and measurements).
#[derive(Clone, Copy, Default, Debug)]
pub struct Counts {
    pub batches: u64,
    pub restarts: u64,
    pub develops: u64,
    pub failures: u64,
}

pub struct CineView {
    phase: Phase,
    cancel: Arc<AtomicBool>,
    cache: Arc<GpuCache<WgpuTransport>>,
    pub settings: Settings,
    initial: Settings,
    /// The stored view: camera, slab, look and light to come back to.
    kept: Option<Slot>,
    pub slots: [Option<Slot>; SLOTS],
    /// The point the camera turns about, from the volume center in patient millimeters; `None`:
    /// the center itself. It belongs to this volume and leaves with the window.
    pivot: Option<Vec3>,
    marked: Option<Instant>,
    /// The next click on the picture chooses the turning point.
    pub picking: bool,
    /// Shares a turn between azimuth and roll at a pole, where the direction alone does not.
    azimuth: f64,
    /// Turning keeps the patient's long axis upright in the picture.
    pub upright: bool,
    /// Multiplies turning by hand.
    pub gain: f64,
    grid: Option<Grid>,
    drag: Option<Drag>,
    pub armed: Option<bool>,
    cuts: Vec<Arc<Cut>>,
    revision: u64,
    pub note: String,
    pub error: String,
    changed: Option<Instant>,
    /// What the target holds, what failed and is not repeated, what the presenter has, and what
    /// the user saw last and where.
    drawn: Option<Key>,
    failed: Option<Key>,
    bound: bool,
    rebind: bool,
    presented: Option<(Key, Rect)>,
    area: (u32, u32),
    /// Device time of one sample per pixel, from the batches of this window.
    per_sample: Option<Duration>,
    in_flight: u32,
    seen: u64,
    saving: Option<Saving>,
    pub counts: Counts,
    started: Instant,
    /// Start to the first picture.
    pub first_after: Option<Duration>,
    pub since_change: Instant,
    /// Checks: a device that stays busy, a batch that fails.
    pub hold: bool,
    pub fail: bool,
}

impl Drop for CineView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub fn describe(e: &GpuError) -> String {
    match e {
        GpuError::GpuBudget { .. } => {
            "The GPU memory budget was not enough for Cinematic Render; close the other 3D window \
             and try again. The classic 3D / MIP / MinIP button can still be used."
                .into()
        }
        GpuError::HostBudget(_) => "The RAM budget was not enough for Cinematic Render.".into(),
        GpuError::OutOfMemory => "There was not enough GPU memory for Cinematic Render.".into(),
        GpuError::DeviceLost => "The graphics device was lost; open the window again.".into(),
        GpuError::Timeout => "Uploading the volume timed out.".into(),
        _ => "Cinematic Render could not be set up on this graphics card. The classic 3D / MIP / \
              MinIP button can still be used."
            .into(),
    }
}

/// Frame size for an image area: its own pixels, up to the renderer's longest side.
fn frame_size(area: (u32, u32)) -> (u32, u32) {
    let k = (f64::from(MAX_SIDE) / f64::from(area.0.max(area.1).max(1))).min(1.0);
    let px = |v: u32| (f64::from(v) * k).round().max(1.0) as u32;
    (px(area.0), px(area.1))
}

/// Samples of the next batch for a device time.
fn batch(per_sample: Option<Duration>, budget: Duration, last: u32) -> u32 {
    let Some(one) = per_sample.filter(|d| !d.is_zero()) else {
        return 1;
    };
    let fits = (budget.as_secs_f64() / one.as_secs_f64()).floor() as u32;
    // Measured times jump when the device wakes up: grow step by step.
    fits.clamp(1, LARGEST_BATCH).min(last.max(1) * 2)
}

impl CineView {
    /// Starts the upload (or takes the texture the classic 3D page already has) and the shader
    /// compilation on a worker thread.
    pub fn start(
        cache: Arc<GpuCache<WgpuTransport>>,
        volume: Arc<Volume>,
        pipes: Option<Arc<Pipelines>>,
        settings: Settings,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (stop, device) = (cancel.clone(), cache.clone());
        let spawned = std::thread::Builder::new()
            .name("cinematic-load".into())
            .spawn(move || {
                let loaded = std::thread::scope(|scope| {
                    let compile = scope.spawn(|| match pipes {
                        Some(p) => Ok(p),
                        None => Pipelines::new(&device).map(Arc::new),
                    });
                    let copy = crate::resident::resident(&device, &volume, &stop);
                    let pipes = compile.join().unwrap_or(Err(GpuError::ShuttingDown))?;
                    let volume = copy?;
                    if stop.load(Ordering::Acquire) {
                        return Err(GpuError::Cancelled);
                    }
                    let renderer = CineRenderer::new(device.clone(), pipes)?;
                    Ok(Box::new(Loaded { volume, renderer }))
                })
                .map_err(|e: GpuError| {
                    if !matches!(e, GpuError::Cancelled) {
                        eprintln!("Cinematic: {e}");
                    }
                    describe(&e)
                });
                // A closed window's volume leaves here, not on the interface thread.
                let _ = tx.send(loaded);
                wake();
            });
        Self {
            phase: match spawned {
                Ok(_) => Phase::Loading(rx),
                Err(_) => Phase::Failed("Cinematic Render could not be set up.".into()),
            },
            cancel,
            cache,
            settings,
            initial: settings,
            kept: None,
            slots: [None; SLOTS],
            pivot: None,
            marked: None,
            picking: false,
            azimuth: 0.0,
            upright: false,
            gain: 1.0,
            grid: None,
            drag: None,
            armed: None,
            cuts: Vec::new(),
            revision: 0,
            note: String::new(),
            error: String::new(),
            changed: None,
            drawn: None,
            failed: None,
            bound: false,
            rebind: false,
            presented: None,
            area: (1, 1),
            per_sample: None,
            in_flight: 0,
            seen: 0,
            saving: None,
            counts: Counts::default(),
            started: Instant::now(),
            first_after: None,
            since_change: Instant::now(),
            hold: false,
            fail: false,
        }
    }

    pub fn failure(&self) -> Option<&str> {
        match &self.phase {
            Phase::Failed(m) => Some(m),
            _ => None,
        }
    }
    pub fn volume(&self) -> Option<&DvrVolume> {
        match &self.phase {
            Phase::Ready(l) => Some(&l.volume),
            _ => None,
        }
    }
    pub fn renderer(&self) -> Option<&CineRenderer> {
        match &self.phase {
            Phase::Ready(l) => Some(&l.renderer),
            _ => None,
        }
    }
    pub fn shown(&self) -> Option<&Key> {
        self.drawn.as_ref().filter(|_| self.bound)
    }
    pub fn presented(&self) -> Option<(Key, Rect)> {
        self.presented
    }
    pub fn on_presented(&mut self, at: Rect) {
        self.presented = self.shown().map(|k| (*k, at));
        if self.presented.is_some() && self.first_after.is_none() {
            self.first_after = Some(self.started.elapsed());
        }
    }
    pub fn samples(&self) -> u32 {
        self.renderer().map_or(0, CineRenderer::samples)
    }
    pub fn target_samples(&self) -> u32 {
        self.settings.quality.samples()
    }
    pub fn per_sample(&self) -> Option<Duration> {
        self.per_sample
    }

    fn wanted(&self) -> Option<Key> {
        let grid = self.grid?;
        Some(Key {
            settings: self.settings,
            scene: self.settings.scene(&grid),
            size: frame_size(self.area),
            mask: self.mask(),
            cuts: self.cuts.len() as u32,
        })
    }

    /// The newest settings are on screen with all their samples and the device is idle.
    pub fn settled(&self) -> bool {
        match &self.phase {
            Phase::Ready(l) => {
                !l.renderer.busy()
                    && self.wanted().is_some_and(|w| {
                        self.failed == Some(w)
                            || self.presented.is_some_and(|p| p.0 == w)
                                && l.renderer.samples() >= self.target_samples()
                    })
            }
            Phase::Failed(_) => true,
            Phase::Loading(_) => false,
        }
    }

    /// Work is left that needs another frame: `Some(false)` while a batch is still running.
    pub fn due(&self) -> Option<bool> {
        if let Some(s) = &self.saving
            && !s.ready
        {
            return Some(!s.still.busy());
        }
        let Phase::Ready(l) = &self.phase else {
            return None;
        };
        let wanted = self.wanted()?;
        if self.failed == Some(wanted)
            || self.drawn == Some(wanted) && l.renderer.samples() >= self.target_samples()
        {
            return None;
        }
        Some(!self.hold && !l.renderer.busy())
    }

    fn touch(&mut self) {
        if matches!(
            self.drag,
            Some(Drag {
                gesture: Gesture::Outline { .. },
                ..
            })
        ) {
            self.drag = None;
        }
        let now = Instant::now();
        self.changed = Some(now);
        self.since_change = now;
    }

    fn moving(&self) -> bool {
        matches!(
            self.drag,
            Some(Drag {
                gesture: Gesture::Camera { .. } | Gesture::Thickness { .. },
                ..
            })
        ) || self.changed.is_some_and(|t| t.elapsed() < SETTLE)
    }

    /// Submits the next batch when the device is free, and returns the picture when the presenter
    /// has to take it (again). `area` is in physical pixels.
    pub fn frame(&mut self, area: (u32, u32)) -> Option<&wgpu::Texture> {
        if let Phase::Loading(rx) = &self.phase {
            match rx.try_recv() {
                Ok(Ok(l)) => {
                    self.grid = Some(l.volume.grid);
                    self.phase = Phase::Ready(l);
                }
                Ok(Err(m)) => self.phase = Phase::Failed(m),
                Err(TryRecvError::Disconnected) => {
                    self.phase = Phase::Failed("Cinematic Render could not be set up.".into());
                }
                Err(TryRecvError::Empty) => return None,
            }
        }
        if self.area != area && self.outline().is_some() {
            self.drag = None;
        }
        self.area = area;
        if self.saving.is_none() {
            self.advance();
        }
        let Phase::Ready(l) = &self.phase else {
            return None;
        };
        self.drawn?;
        if self.bound && !self.rebind {
            return None;
        }
        let texture = l.renderer.target()?.0;
        self.bound = true;
        self.rebind = false;
        Some(texture)
    }

    fn advance(&mut self) {
        let Some(wanted) = self.wanted() else { return };
        let (moving, target) = (self.moving(), self.target_samples());
        let Phase::Ready(l) = &mut self.phase else {
            return;
        };
        if self.hold || l.renderer.busy() || self.failed == Some(wanted) {
            return;
        }
        // The batch that just ended tells how long a sample takes.
        let (done, took) = l.renderer.finished();
        if done != self.seen {
            self.seen = done;
            if self.in_flight > 0 {
                self.per_sample = Some(took / self.in_flight);
            }
        }
        let same = self.drawn.is_some_and(|d| d.same_light(&wanted));
        let have = if same { l.renderer.samples() } else { 0 };
        let done = if self.fail {
            Err(GpuError::OutOfMemory)
        } else if have < target {
            let n = match (moving, self.settings.steady) {
                (true, true) => 4,
                (true, false) => batch(self.per_sample, MOVING_BATCH, self.in_flight),
                (false, _) => batch(self.per_sample, RESTING_BATCH, self.in_flight),
            }
            .min(target - have);
            let size = l.renderer.target().map(|t| t.1);
            let r = l.renderer.add(
                &l.volume,
                &wanted.scene,
                &self.cuts,
                wanted.mask,
                Tile::all(wanted.size),
                &wanted.settings.tone,
                n,
            );
            self.counts.batches += 1;
            self.in_flight = n;
            if !same {
                self.counts.restarts += 1;
            }
            // A target of another size is another texture.
            if size != Some(wanted.size) {
                self.rebind = true;
            }
            r
        } else if self.drawn.map(|d| d.settings.tone) != Some(wanted.settings.tone) {
            self.counts.develops += 1;
            self.in_flight = 0;
            l.renderer.develop(&l.volume, &wanted.settings.tone)
        } else {
            self.drawn = Some(wanted);
            return;
        };
        match done {
            Ok(()) => {
                self.drawn = Some(wanted);
                self.failed = None;
                self.error.clear();
            }
            Err(e) => {
                eprintln!("Cinematic: {e}");
                self.error = describe(&e);
                self.failed = Some(wanted);
                self.counts.failures += 1;
                if l.renderer.target().is_none() {
                    // Never an old picture under new labels.
                    self.drawn = None;
                    self.bound = false;
                    self.presented = None;
                }
            }
        }
    }

    // --- PNG ---

    /// Reserves everything the picture of `size` needs and starts it.
    pub fn save_start(&mut self, size: (u32, u32)) -> Result<(), String> {
        let key = self.wanted().ok_or("the image is not ready")?;
        let Phase::Ready(l) = &self.phase else {
            return Err("the image is not ready".into());
        };
        // Large pictures get fewer samples and the (exact to the tile edge) filter instead.
        let spp = match size.0.max(size.1) {
            0..=1200 => 768,
            1201..=2400 => 512,
            _ => 256,
        };
        let still = Still::new(self.cache.clone(), l.renderer.pipelines(), size, spp)
            .map_err(|e| describe(&e))?;
        self.saving = Some(Saving {
            still,
            key,
            batch: 1,
            seen: 0,
            ready: false,
        });
        Ok(())
    }

    /// Advances the saved picture without waiting; `true` when it is complete.
    pub fn save_step(&mut self) -> Result<bool, String> {
        let (Some(s), Phase::Ready(l)) = (&mut self.saving, &self.phase) else {
            return Err("the image is not ready".into());
        };
        if s.ready {
            return Ok(true);
        }
        let (done, took) = s.still.finished();
        if done != s.seen && !s.still.busy() {
            s.seen = done;
            s.batch = batch(Some(took / s.batch), RESTING_BATCH, s.batch);
        }
        s.ready = s
            .still
            .step(
                &l.volume,
                &s.key.scene,
                &self.cuts,
                s.key.mask,
                &s.key.settings.tone,
                s.batch,
            )
            .map_err(|e| describe(&e))?;
        Ok(s.ready)
    }

    pub fn save_progress(&self) -> Option<f32> {
        self.saving.as_ref().map(|s| s.still.progress())
    }
    pub fn save_picture(&self) -> Option<&wgpu::Texture> {
        self.saving
            .as_ref()
            .filter(|s| s.ready)
            .map(|s| s.still.texture())
    }
    /// The job ends or is given up; the window's own picture comes back.
    pub fn save_end(&mut self) {
        if self.saving.take().is_some() {
            self.rebind = true;
        }
    }

    // --- gestures (the same hands as the classic 3D page) ---

    pub fn outline(&self) -> Option<(&[(f64, f64)], bool)> {
        match &self.drag {
            Some(Drag {
                gesture: Gesture::Outline { points, keep, .. },
                ..
            }) => Some((points, *keep)),
            _ => None,
        }
    }
    fn mask(&self) -> u64 {
        if self.cuts.is_empty() {
            0
        } else {
            self.revision
        }
    }
    pub fn cuts(&self) -> usize {
        self.cuts.len()
    }

    /// `at` in physical window pixels. Nothing starts before a picture is on screen.
    pub fn press(
        &mut self,
        button: PointerButton,
        double: bool,
        mods: InputModifiers,
        at: (f64, f64),
    ) {
        if button == PointerButton::Right || self.drag.is_some() {
            return;
        }
        let Some(on) = self.presented else { return };
        let left = button == PointerButton::Left && !mods.space;
        let outline = match (left, mods.alt, mods.ctrl, mods.shift) {
            (true, true, false, false) => Some(false),
            (true, false, false, true) => Some(true),
            (true, false, false, false) => self.armed,
            _ => None,
        };
        let gesture = if let Some(keep) = outline {
            if self.cuts.len() >= MAX_CUTS {
                self.note = "The cut limit was reached. Use Undo or Clear to make room.".into();
                return;
            }
            self.note.clear();
            Gesture::Outline {
                points: vec![at],
                keep,
                on: Box::new(on),
            }
        } else if button == PointerButton::Left && double {
            self.fit();
            return;
        } else if left && mods.ctrl && mods.shift {
            let anchor = self.settings.slab;
            self.settings.slab.full = false;
            self.touch();
            Gesture::Thickness { anchor }
        } else {
            Gesture::Camera {
                pan: button == PointerButton::Middle || mods.space,
                anchor: self.settings.camera,
            }
        };
        self.drag = Some(Drag { button, gesture });
    }

    /// `delta` in logical pixels, `scale` to physical ones, `at` in physical window pixels.
    pub fn motion(&mut self, at: (f64, f64), delta: (f64, f64), scale: f64, fine: bool) {
        let (Some(drag), Some(grid)) = (&mut self.drag, self.grid) else {
            return;
        };
        let k = if fine { 0.25 } else { 1.0 };
        match &mut drag.gesture {
            Gesture::Outline { points, .. } => {
                let last = points[points.len() - 1];
                if (at.0 - last.0).hypot(at.1 - last.1) >= 2.0 {
                    if points.len() < OUTLINE_POINTS {
                        points.push(at);
                    } else {
                        points[OUTLINE_POINTS - 1] = at;
                    }
                }
                return;
            }
            Gesture::Thickness { .. } => {
                let ahead = self.settings.camera.forward();
                let slab = &mut self.settings.slab;
                let mm = slab.thickness - delta.1 * grid.step_along(ahead) * THICKNESS_GAIN * k;
                slab.set_thickness(&grid, ahead, mm);
            }
            Gesture::Camera { pan: true, .. } => self.settings.camera.pan_by(
                &grid,
                self.area.0,
                self.area.1,
                delta.0 * scale * k,
                delta.1 * scale * k,
            ),
            Gesture::Camera { .. } => {
                let k = k * crate::input::gains::orbit();
                self.orbit(delta.0 * k, delta.1 * k);
                return;
            }
        }
        self.touch();
    }

    pub fn release(&mut self, button: PointerButton) {
        if self.drag.as_ref().is_none_or(|d| d.button != button) {
            return;
        }
        match self.drag.take().map(|d| d.gesture) {
            Some(Gesture::Outline { points, keep, on }) => self.apply_outline(&points, keep, *on),
            _ => self.changed = Some(Instant::now()),
        }
    }

    fn apply_outline(&mut self, points: &[(f64, f64)], keep: bool, (key, at): (Key, Rect)) {
        let Phase::Ready(l) = &mut self.phase else {
            return;
        };
        let (w, h) = key.size;
        let pixels: Vec<(f64, f64)> = points
            .iter()
            .map(|p| {
                (
                    (p.0 - at.x0) * f64::from(w) / at.width().max(1.0),
                    (p.1 - at.y0) * f64::from(h) / at.height().max(1.0),
                )
            })
            .collect();
        let screen = Screen::of(&key.settings.camera, &l.volume.grid, w, h);
        let Some(cut) = Cut::new(&pixels, &screen, keep) else {
            self.note = "The selection is too small; no cut was applied.".into();
            return;
        };
        if let Err(e) = l.renderer.reserve_cuts() {
            eprintln!("Cinematic cut: {e}");
            self.note =
                "There was not enough GPU memory for the cut; the previous view was kept.".into();
            return;
        }
        self.cuts.push(Arc::new(cut));
        self.armed = None;
        self.revision += 1;
        self.touch();
    }

    pub fn arm(&mut self, keep: bool) {
        self.armed = (self.armed != Some(keep)).then_some(keep);
        self.picking = false;
        self.note.clear();
    }
    pub fn undo(&mut self) {
        if self.cuts.pop().is_some() {
            self.revision += 1;
            self.note.clear();
            self.touch();
        }
    }
    pub fn clear_cuts(&mut self) {
        if !self.cuts.is_empty() {
            self.cuts.clear();
            self.revision += 1;
            self.note.clear();
            self.touch();
        }
    }

    /// Focus lost: a half-drawn outline is dropped, other gestures end where they are.
    pub fn end_gesture(&mut self) {
        self.drag = None;
    }

    /// Escape: the running gesture is undone; with none, the cut button is disarmed. `false`:
    /// nothing to cancel.
    pub fn cancel_gesture(&mut self) -> bool {
        match self.drag.take().map(|d| d.gesture) {
            Some(Gesture::Camera { anchor, .. }) => self.settings.camera = anchor,
            Some(Gesture::Thickness { anchor }) => self.settings.slab = anchor,
            Some(Gesture::Outline { .. }) => {
                self.armed = None;
                return true;
            }
            None => {
                return std::mem::take(&mut self.picking) | self.armed.take().is_some();
            }
        }
        self.touch();
        true
    }

    fn move_slab(&mut self, by: impl FnOnce(f64, f64, f64, f64) -> f64) {
        let Some(grid) = self.grid.filter(|_| !self.settings.slab.full) else {
            return;
        };
        let ahead = self.settings.camera.forward();
        let slab = &mut self.settings.slab;
        let to = by(
            slab.offset(&grid, ahead),
            grid.step_along(ahead),
            slab.thickness,
            grid.half_depth(ahead),
        );
        slab.move_to(&grid, ahead, to);
        self.touch();
    }
    pub fn scroll_slab(&mut self, notches: f64, fine: bool) {
        let k = if fine { 0.25 } else { 1.0 };
        self.move_slab(|o, step, _, _| o - step * notches * k);
    }
    pub fn page_slab(&mut self, direction: f64) {
        self.move_slab(|o, step, thickness, _| o + direction * step.max(thickness * 0.5));
    }
    pub fn slab_end(&mut self, last: bool) {
        self.move_slab(|_, _, _, half| if last { half } else { -half });
    }

    /// Keeps the point under `at` (image pixels from the middle of the area) in place.
    pub fn zoom_at(&mut self, factor: f64, at: (f64, f64)) {
        let Some(grid) = self.grid else { return };
        let camera = &mut self.settings.camera;
        let before = camera.mm_per_pixel(&grid, self.area.0, self.area.1);
        camera.zoom_by(factor);
        let change = camera.mm_per_pixel(&grid, self.area.0, self.area.1) - before;
        camera.pan.0 += at.0 * change;
        camera.pan.1 -= at.1 * change;
        self.touch();
    }

    // --- the camera: every way of turning it ends in `steer` ---

    /// Changes orientation or projection; the turning point keeps its place in the picture.
    /// Nothing starts again when the view stays the same.
    fn steer(&mut self, change: impl FnOnce(&mut Camera)) {
        let before = self.settings.camera;
        let mut camera = before;
        match &self.grid {
            Some(g) => camera.about(g, self.pivot.unwrap_or(ZERO), change),
            None => change(&mut camera),
        }
        let apart = |a: Vec3, b: Vec3| {
            (a.x - b.x)
                .abs()
                .max((a.y - b.y).abs())
                .max((a.z - b.z).abs())
        };
        if apart(before.right, camera.right) < SAME
            && apart(before.up, camera.up) < SAME
            && before.fov == camera.fov
        {
            return;
        }
        self.settings.camera = camera;
        self.azimuth = Angles::of(&camera, self.azimuth).azimuth;
        self.touch();
    }

    /// The angles of the newest camera.
    pub fn angles(&self) -> Angles {
        Angles::of(&self.settings.camera, self.azimuth)
    }
    /// The angles of a camera on screen.
    pub fn angles_of(&self, camera: &Camera) -> Angles {
        Angles::of(camera, self.azimuth)
    }
    /// Exactly these angles, whatever the view is now.
    pub fn point(&mut self, to: Angles) {
        if [to.azimuth, to.elevation, to.roll]
            .iter()
            .any(|v| !v.is_finite())
        {
            return;
        }
        let to = Angles {
            elevation: to.elevation.clamp(-90.0, 90.0),
            ..to
        };
        self.azimuth = wrapped(to.azimuth);
        self.steer(|c| c.point(to));
    }
    /// Turning by hand, in logical pixels.
    pub fn orbit(&mut self, dx: f64, dy: f64) {
        let (dx, dy) = (dx * self.gain, dy * self.gain);
        if self.upright {
            let degrees = |d: f64| (d * DRAG_RADIANS).to_degrees();
            let a = self.angles();
            self.point(Angles {
                azimuth: a.azimuth + degrees(dx),
                elevation: a.elevation + degrees(dy),
                roll: 0.0,
            });
        } else {
            self.steer(|c| c.rotate(dx, dy));
        }
    }
    /// Turns by degrees around the axes of the screen (arrow keys).
    pub fn turn(&mut self, yaw: f64, pitch: f64) {
        let pixels = |d: f64| d.to_radians() / DRAG_RADIANS / self.gain;
        let (dx, dy) = (pixels(yaw), pixels(pitch));
        self.orbit(dx, dy);
    }
    pub fn roll(&mut self, by: f64) {
        let a = self.angles();
        self.point(Angles {
            roll: wrapped(a.roll + by),
            ..a
        });
        self.upright &= self.angles().roll.abs() < 1e-6;
    }
    /// Levels the picture and, when `keep`, holds it there while turning.
    pub fn level(&mut self, keep: bool) {
        self.upright = keep;
        let a = self.angles();
        self.point(Angles { roll: 0.0, ..a });
    }
    /// Opening angle of the perspective; 0: parallel rays.
    pub fn lens(&mut self, fov: f64) {
        if fov.is_finite() {
            self.steer(|c| c.fov = fov.clamp(0.0, MAX_FOV));
        }
    }
    pub fn zoom_to(&mut self, zoom: f64) {
        if zoom.is_finite() && zoom > 0.0 {
            let zoom = zoom.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
            if zoom != self.settings.camera.zoom {
                self.settings.camera.zoom = zoom;
                self.touch();
            }
        }
    }

    pub fn pivot(&self) -> Option<Vec3> {
        self.pivot
    }
    /// How long the mark of the turning point is still shown.
    pub fn mark(&self) -> Option<Duration> {
        self.pivot?;
        let turning = matches!(
            &self.drag,
            Some(Drag {
                gesture: Gesture::Camera { pan: false, .. },
                ..
            })
        );
        if turning || self.picking {
            return Some(MARK);
        }
        MARK.checked_sub(self.marked?.elapsed())
    }
    pub fn pick_mode(&mut self) {
        self.picking ^= true;
        self.armed = None;
        self.note.clear();
    }
    /// The turning point under `at` (physical window pixels) of the picture on screen. The picture
    /// does not move; without a trustworthy depth the old point stays.
    pub fn pick(&mut self, volume: &Volume, at: (f64, f64)) {
        let (Some((key, area)), Phase::Ready(l)) = (self.presented, &self.phase) else {
            return;
        };
        if key.mask != self.mask() {
            return;
        }
        let (w, h) = key.size;
        let x = (at.0 - area.x0) * f64::from(w) / area.width().max(1.0);
        let y = (at.1 - area.y0) * f64::from(h) / area.height().max(1.0);
        let grid = &l.volume.grid;
        let found = pick(
            grid,
            |q| lean_volume::dvr::sample(volume, q, [1; 3], grid.size),
            &key.scene.material.table(l.volume.range),
            &key.scene,
            &self.cuts,
            key.scene.camera.ray(grid, w, h, x, y),
        );
        let c = grid.center();
        self.note = match found {
            Picked::At(p) => {
                self.pivot = Some(Vec3::new(p.x - c.x, p.y - c.y, p.z - c.z));
                self.marked = Some(Instant::now());
                self.picking = false;
                "Center of rotation set. It is a visual pivot, not a measurement.".into()
            }
            Picked::Unclear => "The tissue here is transparent; no single depth was found. Click \
                                a more opaque spot or increase Opacity."
                .into(),
            Picked::Nothing => "There is no visible tissue here; the center of rotation was not \
                                changed."
                .into(),
        };
    }
    pub fn centre_pivot(&mut self) {
        self.pivot = None;
        self.picking = false;
        self.note.clear();
    }

    pub fn fit(&mut self) {
        self.settings.camera.zoom = 1.0;
        self.settings.camera.pan = (0.0, 0.0);
        self.touch();
    }
    /// Orientation, zoom, shift and turning point as opened. Projection, slab, cuts, light and
    /// look stay.
    pub fn reset_camera(&mut self) {
        self.drag = None;
        self.picking = false;
        self.pivot = None;
        self.azimuth = 0.0;
        let camera = Camera {
            fov: self.settings.camera.fov,
            ..self.initial.camera
        };
        self.set(Settings {
            camera,
            ..self.settings
        });
    }

    pub fn set(&mut self, settings: Settings) {
        if self.settings != settings {
            self.settings = settings;
            self.touch();
        }
    }

    /// Another material: camera, slab, cuts, light and exposure stay.
    pub fn choose(&mut self, look: Look) {
        let mut s = self.settings;
        s.material = Material::of(look, s.material.window);
        self.set(s);
    }

    /// Material, light and tone of the chosen preset as delivered; the view stays.
    pub fn restore_look(&mut self) {
        let mut s = self.settings;
        s.material = Material::of(s.material.look, s.material.window);
        s.light = self.initial.light;
        s.tone = self.initial.tone;
        self.set(s);
    }

    /// Remembers camera, slab, look and light of now.
    pub fn keep(&mut self) {
        self.kept = Some(self.slot(true));
        self.note = "View stored: camera, slab, appearance and light.".into();
    }
    pub fn has_kept(&self) -> bool {
        self.kept.is_some()
    }
    pub fn recall(&mut self) {
        if let Some(s) = self.kept {
            self.restore(s);
        }
    }

    fn slot(&self, whole: bool) -> Slot {
        Slot {
            settings: self.settings,
            pivot: self.pivot,
            azimuth: self.azimuth,
            whole,
        }
    }
    fn restore(&mut self, s: Slot) {
        self.drag = None;
        self.picking = false;
        self.note.clear();
        self.pivot = s.pivot;
        self.azimuth = s.azimuth;
        self.upright &= self.angles_of(&s.settings.camera).roll.abs() < 1e-6;
        self.set(if s.whole {
            s.settings
        } else {
            Settings {
                camera: s.settings.camera,
                ..self.settings
            }
        });
    }
    /// Stores the present view in place `n`, over what is there.
    pub fn slot_store(&mut self, n: usize, whole: bool) {
        let s = self.slot(whole);
        if let Some(place) = self.slots.get_mut(n) {
            *place = Some(s);
        }
    }
    pub fn slot_recall(&mut self, n: usize) {
        if let Some(Some(s)) = self.slots.get(n).copied() {
            self.restore(s);
        }
    }
    pub fn slot_clear(&mut self, n: usize) {
        if let Some(place) = self.slots.get_mut(n) {
            *place = None;
        }
    }

    /// R and "Reset": camera, slab and cuts; the look stays.
    pub fn reset(&mut self) {
        self.drag = None;
        self.armed = None;
        self.picking = false;
        self.pivot = None;
        self.azimuth = 0.0;
        self.upright = false;
        self.settings.camera = self.initial.camera;
        self.settings.slab = self.initial.slab;
        self.clear_cuts();
        self.note.clear();
        self.touch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_follow_the_measured_time_and_grow_step_by_step() {
        let ms = Duration::from_millis;
        assert_eq!(batch(None, ms(22), 8), 1, "nothing measured yet");
        assert_eq!(batch(Some(ms(5)), ms(22), 8), 4);
        assert_eq!(batch(Some(ms(5)), ms(22), 1), 2, "at most twice the last");
        assert_eq!(batch(Some(ms(40)), ms(22), 8), 1, "never none");
        assert_eq!(
            batch(Some(Duration::from_micros(10)), ms(22), 32),
            LARGEST_BATCH
        );
    }

    #[test]
    fn a_picture_keeps_the_area_up_to_the_longest_side() {
        assert_eq!(frame_size((900, 700)), (900, 700));
        let (w, h) = frame_size((MAX_SIDE * 2, MAX_SIDE));
        assert_eq!((w, h), (MAX_SIDE, MAX_SIDE / 2));
        assert_eq!(frame_size((0, 0)), (1, 1));
    }

    #[test]
    fn exposure_keeps_the_light_and_everything_else_restarts_it() {
        let grid = Grid::new(
            lean_volume::cinematic::Vec3::new(0.0, 0.0, 0.0),
            [
                lean_volume::cinematic::Vec3::new(1.0, 0.0, 0.0),
                lean_volume::cinematic::Vec3::new(0.0, 1.0, 0.0),
                lean_volume::cinematic::Vec3::new(0.0, 0.0, 1.0),
            ],
            [32, 32, 32],
        )
        .unwrap();
        let key = |s: Settings, mask| Key {
            settings: s,
            scene: s.scene(&grid),
            size: (64, 64),
            mask,
            cuts: 0,
        };
        let base = Settings::of(Look::General, (0.0, 1.0));
        let changed = |f: fn(&mut Settings)| {
            let mut s = base;
            f(&mut s);
            key(base, 0).same_light(&key(s, 0))
        };
        assert!(changed(|s| s.tone.exposure = 1.0));
        assert!(changed(|s| s.quality = Quality::High));
        assert!(!changed(|s| s.camera.rotate(3.0, 0.0)));
        assert!(!changed(|s| s.light.softness = 0.4));
        assert!(!changed(|s| s.material.opacity = 0.5));
        assert!(!changed(|s| s.slab.full = false));
        assert!(!key(base, 0).same_light(&key(base, 1)), "a cut");
    }
}
