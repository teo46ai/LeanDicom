//! The 3D page of the slab window: camera, transfer function, quality schedule and the upload of
//! the volume on a worker thread. The image never leaves the GPU.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

#[cfg(not(feature = "projection"))]
use self::absent::{Compiled, DvrMesh, DvrRenderer, Stage, Stages};
#[cfg(not(feature = "projection"))]
pub use self::absent::{DvrVolume, geometry_uploads, upload_wait_us, uploads};
#[cfg(feature = "projection")]
use lean_gpu::dvr::{Compiled, DvrMesh, DvrRenderer, Stage, Stages};
#[cfg(feature = "projection")]
pub use lean_gpu::dvr::{DvrVolume, geometry_uploads, upload_wait_us, uploads};
use lean_gpu::{GpuCache, GpuError, WgpuTransport};
use lean_volume::Volume;
use lean_volume::dvr::{
    Camera, Clip, Cut, DRAG_RADIANS, Grid, Lut, MAX_CUTS, MAX_SAMPLES, Method, Preset, Screen,
    Shot, Slab, Surface, Transfer, View,
};

use super::state::{InputModifiers, PointerButton};
use lean_mpr::view::Rect;

/// A drag or parameter change is followed by the full-quality frame after this pause.
pub const SETTLE: Duration = Duration::from_millis(170);
/// Longest side of an interactive frame, and of a full one.
const INTERACTIVE_SIDE: u32 = 720;
const FULL_SIDE: u32 = 2048;
/// Sample distance in voxel pitches.
const INTERACTIVE_STEP: f64 = 1.5;
const FULL_STEP: f64 = 0.6;
/// Thickness change per logical pixel of a drag, in slab steps.
const THICKNESS_GAIN: f64 = 0.25;
/// Points of one outline; later movement only moves the last one.
const OUTLINE_POINTS: usize = 2048;

/// The volume, the renderer, and how long each took on its thread (12A.7 measurements).
type Loaded = Result<(Arc<DvrVolume>, DvrRenderer, [Duration; 2]), String>;

enum Phase {
    Loading(Receiver<Loaded>),
    Ready(Arc<DvrVolume>, Box<DvrRenderer>),
    Failed(String),
}

/// Everything that identifies the pixels of one frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Key {
    pub settings: Settings,
    pub size: (u32, u32),
    pub interactive: bool,
    /// Revision of the cut list, and how many cuts it has.
    pub mask: u64,
    pub cuts: u32,
    /// 12A: drawn from the persistent surface model (else the reference ray search).
    pub model: bool,
    pub model_key: Option<ModelKey>,
}

/// 12A: what decides the geometry of a surface model. The camera, pan, zoom, frame size, DPI,
/// theme, brightness, color and lighting do not: they only change the uniform block.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ModelKey {
    pub surface: Surface,
    /// Threshold shift (HU) and the kept values of the HU filter, as bits.
    shift: u64,
    values: Option<(u64, u64)>,
    /// Revision of the cut list (a cut is part of the geometry).
    pub mask: u64,
    /// Sampling level: the stride of the resident volume.
    pub stride: [u32; 3],
}

/// 12A: built models (at most [`MODELS`], newest first) and the one build in flight.
type Built = (ModelKey, Result<(Arc<DvrMesh>, Duration), String>);

/// Models kept at once: the active one and the previous one (Shaded Surface 1–4 switches back
/// without a rebuild). Each is charged to the GPU budget.
const MODELS: usize = 2;

/// 12A.7: triangle limit of one model, from the model pool `pool`. 12A.8: 20 GPU bytes per
/// triangle (12 of indices, 16 per vertex at about one vertex per two triangles; 12A.7 measured
/// 16 with 8-byte vertices), so a model under the limit fits an empty pool; a larger surface
/// keeps the accelerated full-quality ray search.
fn model_triangles(pool: u64) -> usize {
    (pool / 20) as usize
}

#[derive(Default)]
pub struct Models {
    ready: Vec<(ModelKey, Arc<DvrMesh>)>,
    job: Option<(ModelKey, Receiver<Built>, Arc<AtomicBool>)>,
    failed: Option<(ModelKey, String)>,
    /// 12A.7: the wanted key is waiting for the pause after a threshold drag.
    waited: bool,
    /// The wanted key and since when it is unchanged: a build starts once it is still for
    /// [`SETTLE`], so a dragged slider builds once, for its last value.
    still: Option<(ModelKey, Instant)>,
    /// Builds started, finished models, frames drawn from an existing model.
    pub builds: u64,
    pub built: u64,
    pub hits: u64,
    pub build_time: Option<Duration>,
}

impl Drop for Models {
    /// A build of a closed view stops at its next layer or piece; its result is dropped (and its
    /// GPU charge returned) on the build thread.
    fn drop(&mut self) {
        if let Some((_, _, cancel)) = &self.job {
            cancel.store(true, Ordering::Release);
        }
    }
}

impl Models {
    fn get(&self, key: ModelKey) -> Option<Arc<DvrMesh>> {
        self.ready.iter().find(|m| m.0 == key).map(|m| m.1.clone())
    }
    /// The model of the newest settings is built or building.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_ref().map(|f| f.1.as_str())
    }
    /// Triangles, vertices and GPU bytes of `key`'s model.
    pub fn size_of(&self, key: ModelKey) -> Option<(usize, usize, u64)> {
        self.ready
            .iter()
            .find(|m| m.0 == key)
            .map(|m| (m.1.triangles, m.1.vertices, m.1.bytes))
    }
}

/// Without the `projection` feature there is no GPU ray march: the 3D view reports failure.
#[cfg(not(feature = "projection"))]
mod absent {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use lean_gpu::{GpuCache, GpuError, WgpuTransport};
    use lean_volume::Volume;
    use lean_volume::dvr::{Grid, Lut, Shot};

    pub enum Never {}

    #[allow(dead_code)]
    pub struct DvrVolume {
        pub grid: Grid,
        pub texels: Grid,
        pub stride: [u32; 3],
        pub range: (f64, f64),
        pub bytes: u64,
        never: Never,
    }

    impl DvrVolume {
        pub fn upload(
            _: &GpuCache<WgpuTransport>,
            _: &Volume,
            _: &AtomicBool,
        ) -> Result<Self, GpuError> {
            Err(GpuError::ShuttingDown)
        }
    }

    pub struct DvrRenderer(Never);

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Stage {
        Volume,
        Surface,
        Tissue,
    }

    impl Stage {
        pub const ALL: [Self; 3] = [Self::Volume, Self::Surface, Self::Tissue];
        pub fn of(surface: Option<&lean_volume::dvr::Iso>) -> Self {
            match surface {
                None => Self::Volume,
                Some(s) if s.layered.is_some() => Self::Tissue,
                Some(_) => Self::Surface,
            }
        }
    }

    #[derive(Clone, Copy)]
    pub struct Stages(Stage);

    impl Stages {
        pub fn only(stage: Stage) -> Self {
            Self(stage)
        }
        pub fn has(&self, stage: Stage) -> bool {
            self.0 == stage
        }
    }

    pub struct Compiled(Never);

    pub struct PipelineMaker(Never);

    impl PipelineMaker {
        pub fn make(&self, _: Stage) -> Result<Compiled, GpuError> {
            match self.0 {}
        }
    }

    impl DvrRenderer {
        pub fn with(_: Arc<GpuCache<WgpuTransport>>, _: Stages) -> Result<Self, GpuError> {
            Err(GpuError::ShuttingDown)
        }
        pub fn can_draw(&self, _: Stage) -> bool {
            match self.0 {}
        }
        pub fn missing(&self) -> Stages {
            match self.0 {}
        }
        pub fn maker(&self) -> PipelineMaker {
            match self.0 {}
        }
        pub fn install(&mut self, _: Compiled) {
            match self.0 {}
        }
        pub fn busy(&self) -> bool {
            match self.0 {}
        }
        pub fn frames(&self) -> u64 {
            match self.0 {}
        }
        pub fn target(&self) -> Option<(&wgpu::Texture, (u32, u32))> {
            match self.0 {}
        }
        pub fn render(
            &mut self,
            _: &DvrVolume,
            _: &Lut,
            _: &Shot,
            _: &[Arc<lean_volume::dvr::Cut>],
            _: bool,
        ) -> Result<(), GpuError> {
            match self.0 {}
        }
        pub fn reserve_cuts(&mut self) -> Result<(), GpuError> {
            match self.0 {}
        }
        pub fn write_cuts(
            &mut self,
            _: &DvrVolume,
            _: &[Arc<lean_volume::dvr::Cut>],
        ) -> Result<(), GpuError> {
            match self.0 {}
        }
        pub fn mask_bytes(&self) -> u64 {
            match self.0 {}
        }
        pub fn finish(&mut self) -> Result<(), GpuError> {
            match self.0 {}
        }
        pub fn set_bone_look(&mut self, _: lean_volume::bone::Look) {
            match self.0 {}
        }
    }

    pub fn uploads() -> u64 {
        0
    }

    pub fn geometry_uploads() -> (u64, u64) {
        (0, 0)
    }

    pub fn upload_wait_us() -> u64 {
        0
    }

    #[allow(dead_code)]
    pub struct DvrMesh {
        pub triangles: usize,
        pub vertices: usize,
        pub bytes: u64,
        never: Never,
    }

    impl DvrMesh {
        pub fn upload(
            _: &GpuCache<WgpuTransport>,
            _: &lean_volume::mesh::Mesh,
            _: &AtomicBool,
        ) -> Result<Self, GpuError> {
            Err(GpuError::ShuttingDown)
        }
    }

    impl DvrRenderer {
        pub fn render_mesh(
            &mut self,
            _: &DvrVolume,
            _: &DvrMesh,
            _: &Shot,
        ) -> Result<(), GpuError> {
            match self.0 {}
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// The newest key is on the target, or it failed and is not retried.
    Keep,
    /// A frame is in flight; nothing is queued behind it.
    Wait,
    Submit,
}

/// A frame of older settings never counts as the answer to newer ones, and a failed frame is
/// neither a success nor retried until something changes.
fn next(drawn: Option<Key>, failed: Option<Key>, wanted: Key, busy: bool) -> Next {
    if drawn == Some(wanted) || failed == Some(wanted) {
        Next::Keep
    } else if busy {
        Next::Wait
    } else {
        Next::Submit
    }
}

/// Whether `shown` is the final frame of `settings` at the size a final frame has now.
fn is_final(shown: Option<Key>, settings: &Settings, size: (u32, u32)) -> bool {
    shown.is_some_and(|k| !k.interactive && k.size == size && k.settings == *settings)
}

/// Render size for an image area in physical pixels.
fn frame_size(area: (u32, u32), interactive: bool) -> (u32, u32) {
    let side = if interactive {
        INTERACTIVE_SIDE
    } else {
        FULL_SIDE
    };
    let scale = (f64::from(side) / f64::from(area.0.max(area.1).max(1))).min(1.0);
    (
        (f64::from(area.0) * scale).round().max(1.0) as u32,
        (f64::from(area.1) * scale).round().max(1.0) as u32,
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Rotate,
    Thickness,
}

/// One end of the HU filter.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Limit {
    pub on: bool,
    pub hu: f64,
}

/// Everything about a frame that the user chooses; `auto` restores exactly this.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub camera: Camera,
    pub slab: Slab,
    pub transfer: Transfer,
    /// Calibrated values below `lower` and above `upper` are hidden. Verified HU only.
    pub lower: Limit,
    pub upper: Limit,
    pub shading: bool,
    /// Full quality averages the shading normal.
    pub smooth: bool,
    /// Never lower the quality while moving.
    pub always_full: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            camera: Camera::default(),
            slab: Slab::default(),
            transfer: Transfer::default(),
            lower: Limit {
                on: false,
                hu: -500.0,
            },
            upper: Limit {
                on: false,
                hu: 1000.0,
            },
            shading: true,
            smooth: true,
            always_full: false,
        }
    }
}

impl Settings {
    fn clip(&self, grid: &Grid) -> Clip {
        let end = |l: Limit, off: f64| if l.on { l.hu } else { off };
        Clip {
            slab: self.slab.range(grid, self.camera.forward()),
            values: (self.lower.on || self.upper.on).then(|| {
                (
                    end(self.lower, f64::NEG_INFINITY),
                    end(self.upper, f64::INFINITY),
                )
            }),
        }
    }
}

enum Gesture {
    Camera {
        pan: bool,
        anchor: Camera,
    },
    Thickness {
        anchor: Slab,
    },
    /// The outline in physical window pixels, over the frame it is drawn on.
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

/// What the image area should do after [`View3d::frame`].
pub struct Frame<'a> {
    /// The target to hand to the presenter, when it holds a new frame.
    pub texture: Option<&'a wgpu::Texture>,
    /// Call again no later than this.
    pub wake: Option<Instant>,
}

pub struct View3d {
    phase: Phase,
    cancel: Arc<AtomicBool>,
    pub settings: Settings,
    /// What reset returns to.
    initial: Settings,
    grid: Option<Grid>,
    drag: Option<Drag>,
    pub tool: Tool,
    /// A cut button is waiting for its outline: keep (`true`) or remove.
    pub armed: Option<bool>,
    /// "View Memory" (C++ `MipBookmarkSlots`): camera, slab and look of this window; cuts are not
    /// part of it.
    pub kept: [Option<Settings>; 3],
    /// Lives as long as the window: tab changes keep it, another series starts without it, R and
    /// Clear empties it.
    cuts: Vec<Arc<Cut>>,
    revision: u64,
    /// Why the last editing request did nothing.
    pub note: String,
    changed: Option<Instant>,
    /// What the render target holds, what the presenter was given, and what reached the screen.
    drawn: Option<Key>,
    failed: Option<Key>,
    bound: Option<Key>,
    /// The save texture was bound to the presenter; the next screen frame must bind again.
    rebind: bool,
    presented: Option<(Key, Rect)>,
    /// Fault injection for the window checks: a GPU that stays busy, a frame that fails.
    pub hold: bool,
    pub fail: bool,
    /// Submissions that failed; a failed request is not repeated.
    pub failures: u64,
    lut: Option<(Transfer, Lut)>,
    /// Image area in physical pixels of the last frame.
    area: (u32, u32),
    pub error: String,
    pub renders: u64,
    pub upload_time: Option<Duration>,
    /// 12A.7: volume upload and pipeline creation, each on its own thread (they overlap).
    pub load_times: Option<[Duration; 2]>,
    /// 12A.7: pipelines made after the first frame, installed as they arrive.
    pipelines: Receiver<Compiled>,
    started: Instant,
    /// 12A: the source of the surface models, the device and the wake-up of the window.
    source: Arc<Volume>,
    cache: Arc<GpuCache<WgpuTransport>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    pub models: Models,
    /// Draw Shaded Surface from persistent geometry when its model is ready (benchmarks turn it
    /// off to measure the reference renderer).
    pub geometry: bool,
    /// 12A.8: how much of the bone model's look is on (comparison pictures).
    pub bone_look: lean_volume::bone::Look,
}

impl Drop for View3d {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn describe(e: &GpuError) -> String {
    match e {
        GpuError::GpuBudget { .. } => "The GPU memory budget was not enough for 3D.".into(),
        GpuError::HostBudget(_) => "The RAM budget was not enough for 3D.".into(),
        GpuError::OutOfMemory => "There was not enough GPU memory for 3D.".into(),
        GpuError::DeviceLost => "The graphics device was lost; open the window again.".into(),
        GpuError::Timeout => "The 3D volume upload timed out.".into(),
        _ => "The 3D view could not be built.".into(),
    }
}

impl View3d {
    /// Starts the one upload of `volume`. `wake` is called when it has finished.
    /// `first`: what the page opens on, so its pipeline is made first and the
    /// volume method's pipeline after the first frame (12A.7; each takes seconds on DX12).
    pub fn start(
        cache: Arc<GpuCache<WgpuTransport>>,
        volume: Arc<Volume>,
        first: Stage,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = channel();
        let (more_tx, more_rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let (source, device, waker) = (volume.clone(), cache.clone(), wake.clone());
        let spawned = std::thread::Builder::new()
            .name("volume3d-upload".into())
            .spawn(move || {
                // 11E: the pipelines compile while the volume uploads (seconds on DX12).
                let loaded = std::thread::scope(|scope| {
                    let renderer = scope.spawn(|| {
                        let began = Instant::now();
                        DvrRenderer::with(cache.clone(), Stages::only(first))
                            .map(|r| (r, began.elapsed()))
                    });
                    let began = Instant::now();
                    let uploaded = crate::resident::resident(&cache, &volume, &stop);
                    let took = began.elapsed();
                    // The pipelines can take seconds more. A view closed meanwhile gives its memory
                    // back now: the next one sizes its volume from what is free.
                    drop(volume);
                    let volume = match uploaded {
                        Ok(_) if stop.load(Ordering::Acquire) => Err(GpuError::ShuttingDown),
                        r => r,
                    };
                    let renderer = renderer.join().unwrap_or(Err(GpuError::ShuttingDown));
                    let (renderer, compiled) = renderer?;
                    Ok((volume?, renderer, [took, compiled]))
                })
                .map_err(|e: GpuError| {
                    eprintln!("3D: {e}");
                    describe(&e)
                });
                // 12A.7: the other pipeline is made after the first frame can be drawn.
                let rest = loaded.as_ref().ok().map(|l| (l.1.maker(), l.1.missing()));
                let _ = tx.send(loaded);
                wake();
                if let Some((maker, missing)) = rest {
                    for stage in Stage::ALL {
                        if !missing.has(stage) || stop.load(Ordering::Acquire) {
                            continue;
                        }
                        match maker.make(stage) {
                            Ok(c) => {
                                let _ = more_tx.send(c);
                                wake();
                            }
                            Err(e) => eprintln!("3D: {e}"),
                        }
                    }
                }
            });
        Self {
            phase: match spawned {
                Ok(_) => Phase::Loading(rx),
                Err(_) => Phase::Failed("The 3D view could not be built.".into()),
            },
            cancel,
            pipelines: more_rx,
            settings: Settings::default(),
            initial: Settings::default(),
            grid: None,
            drag: None,
            tool: Tool::Rotate,
            armed: None,
            kept: [None; 3],
            cuts: Vec::new(),
            revision: 0,
            note: String::new(),
            changed: None,
            drawn: None,
            failed: None,
            bound: None,
            rebind: false,
            presented: None,
            hold: false,
            fail: false,
            failures: 0,
            lut: None,
            area: (1, 1),
            error: String::new(),
            renders: 0,
            upload_time: None,
            load_times: None,
            started: Instant::now(),
            source,
            cache: device,
            wake: waker,
            models: Models::default(),
            geometry: true,
            bone_look: lean_volume::bone::Look::Full,
        }
    }

    /// 12A: how the current Shaded Surface is drawn, for the panel; `None` for the volume method.
    /// 12A.7: preset, path, source (full or preview) and, for a fallback, why. Every path draws
    /// at the resting quality while the camera moves.
    pub fn model_status(&self) -> Option<String> {
        let t = &self.settings.transfer;
        if t.method != Method::Surface {
            return None;
        }
        let name = surface_name(t.surface);
        let source = match self.volume() {
            Some(v) if v.stride != [1; 3] => format!(
                "source preview {}×{}×{}",
                v.stride[0], v.stride[1], v.stride[2]
            ),
            Some(_) => "full source".to_string(),
            None => return Some(format!("{name}: preparing")),
        };
        if let Phase::Ready(_, r) = &self.phase
            && !r.can_draw(stage_of(t))
            && self.presented().is_none_or(|p| !p.0.model)
        {
            return Some(format!("{name}: preparing (shader) · {source}"));
        }
        if t.layered() {
            return Some(format!(
                "{name}: volumetric accumulation, semi-transparent · {source}"
            ));
        }
        let ray = "accelerated ray search";
        if !lean_volume::mesh::persistent(t.surface) || !self.geometry {
            return Some(format!("{name}: {ray} · {source}"));
        }
        let drawn = self.presented().and_then(|p| p.0.model_key);
        if let Some((tri, _, bytes)) = drawn.and_then(|k| self.models.size_of(k)) {
            return Some(format!(
                "{name}: persistent model · {:.2} M triangles · {} MiB GPU · {source}",
                tri as f64 / 1e6,
                bytes.div_ceil(1 << 20)
            ));
        }
        if let Some(e) = self.models.failure() {
            let why = match e
                .strip_prefix("TooLarge(")
                .and_then(|n| n.strip_suffix(')'))
                .and_then(|n| n.parse::<f64>().ok())
            {
                Some(n) => format!(
                    "model limit: {:.2} M > {:.2} M triangles",
                    n / 1e6,
                    model_triangles(self.cache.model_budget()) as f64 / 1e6
                ),
                None => format!("the model could not be built: {e}"),
            };
            return Some(format!("{name}: {ray} ({why}) · {source}"));
        }
        if self.models.busy() {
            // 12A.8: the bone model is the bone surface: no other picture meanwhile.
            if t.surface == Surface::Bone {
                return Some(format!("{name}: preparing the model · {source}"));
            }
            return Some(format!(
                "{name}: preparing the model · meanwhile {ray} · {source}"
            ));
        }
        Some(format!("{name}: {ray} · {source}"))
    }

    /// 12A: the model key of `settings`, when Shaded Surface draws this preset from geometry.
    fn model_key(&self, settings: &Settings, volume: &DvrVolume) -> Option<ModelKey> {
        let iso = settings.transfer.iso()?;
        if !self.geometry || !lean_volume::mesh::persistent(settings.transfer.surface) {
            return None;
        }
        let _ = iso;
        let values = settings.clip(&volume.grid).values;
        Some(ModelKey {
            surface: settings.transfer.surface,
            shift: settings.transfer.shift.to_bits(),
            values: values.map(|(a, b)| (a.to_bits(), b.to_bits())),
            mask: self.mask(),
            stride: volume.stride,
        })
    }

    /// 12A: collects a finished build and starts the build of `wanted` once it is still. Returns
    /// when to look again.
    fn schedule_model(&mut self, wanted: Option<ModelKey>, now: Instant) -> Option<Instant> {
        let m = &mut self.models;
        if let Some((key, rx, _)) = &m.job {
            match rx.try_recv() {
                Ok((k, Ok((model, took)))) => {
                    m.built += 1;
                    m.build_time = Some(took);
                    m.ready.retain(|r| r.0 != k);
                    m.ready.insert(0, (k, model));
                    m.ready.truncate(MODELS);
                    m.job = None;
                }
                Ok((k, Err(e))) => {
                    if e != "Cancelled" {
                        eprintln!("3D model: {e}");
                        m.failed = Some((k, e));
                    }
                    m.job = None;
                }
                Err(TryRecvError::Empty) => {
                    // A newer key cancels the old build; it ends at its next layer or piece.
                    if Some(*key) != wanted
                        && let Some((_, _, cancel)) = &m.job
                    {
                        cancel.store(true, Ordering::Release);
                    }
                    return None;
                }
                Err(TryRecvError::Disconnected) => m.job = None,
            }
        }
        let wanted = wanted?;
        if m.get(wanted).is_some() || m.failed.as_ref().is_some_and(|f| f.0 == wanted) {
            m.still = Some((wanted, now));
            m.waited = false;
            return None;
        }
        // 12A.7: only a dragged threshold waits for the pause (one build for its last value);
        // the first entry, a preset, a range or a cut starts at once.
        let dragged = m.still.is_some_and(|(k, _)| {
            k.shift != wanted.shift
                && ModelKey {
                    shift: wanted.shift,
                    ..k
                } == wanted
        }) || m
            .still
            .is_some_and(|(k, t)| k == wanted && now < t + SETTLE && m.waited);
        let since = match m.still {
            Some((k, t)) if k == wanted => t,
            _ => {
                m.still = Some((wanted, now));
                now
            }
        };
        if dragged && now < since + SETTLE {
            m.waited = true;
            return Some(since + SETTLE);
        }
        m.waited = false;
        let Phase::Ready(volume, _) = &self.phase else {
            return None;
        };
        let iso = self.settings.transfer.iso()?;
        let grid = volume.grid;
        let values = self.settings.clip(&grid).values;
        // 12A.7: a new model may need the whole pool: older models leave first (each rebuilds in
        // under a second), never two large ones at once.
        let pool = self.cache.model_budget();
        let mut kept = 0;
        m.ready.retain(|r| {
            kept += r.1.bytes;
            kept <= pool / 2
        });
        // 12A.8: bone is the C++ viewer's reconstructed bone (its thresholds move with the shift).
        let bone = (wanted.surface == Surface::Bone
            && self.bone_look != lean_volume::bone::Look::Classic)
            .then(|| lean_volume::bone::Levels::of(self.settings.transfer.shift));
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (stop, source, cache, cuts, wake) = (
            cancel.clone(),
            self.source.clone(),
            self.cache.clone(),
            self.cuts.clone(),
            self.wake.clone(),
        );
        let stride = wanted.stride;
        let spawned = std::thread::Builder::new()
            .name("surface-model".into())
            .spawn(move || {
                let began = Instant::now();
                let spec = lean_volume::mesh::Spec {
                    iso,
                    values,
                    cuts: &cuts,
                    body: None,
                    stride,
                    max_triangles: model_triangles(pool),
                    bone,
                };
                // The CPU model is dropped here, on this thread, once it is on the device.
                let done = lean_volume::mesh::extract(&source, &grid, &spec, &stop)
                    .map_err(|e| format!("{e:?}"))
                    .and_then(|mesh| {
                        DvrMesh::upload(&cache, &mesh, &stop).map_err(|e| match e {
                            GpuError::Cancelled => "Cancelled".to_string(),
                            e => e.to_string(),
                        })
                    })
                    .map(|model| (Arc::new(model), began.elapsed()));
                let _ = tx.send((wanted, done));
                wake();
            });
        m.still = Some((wanted, now));
        m.waited = false;
        if spawned.is_ok() {
            m.builds += 1;
            m.job = Some((wanted, rx, cancel));
        } else {
            m.failed = Some((wanted, "the job could not be started".into()));
        }
        None
    }

    /// The method and presets this series opens and resets with.
    pub fn start_with(&mut self, transfer: Transfer) {
        self.initial.transfer = transfer;
        self.settings = self.initial;
    }

    pub fn failure(&self) -> Option<&str> {
        match &self.phase {
            Phase::Failed(m) => Some(m),
            _ => None,
        }
    }
    pub fn volume(&self) -> Option<&DvrVolume> {
        match &self.phase {
            Phase::Ready(v, _) => Some(v),
            _ => None,
        }
    }
    /// The newest settings reached the screen in full quality.
    pub fn settled(&self) -> bool {
        match &self.phase {
            Phase::Ready(volume, r) => {
                // 12A: a preset drawn from geometry is final once its model is drawn, or once
                // its build has failed (the ray search stays).
                let modelled = self.model_key(&self.settings, volume).is_none_or(|k| {
                    self.presented.is_some_and(|p| p.0.model_key == Some(k))
                        || self.models.failed.as_ref().is_some_and(|f| f.0 == k)
                });
                !r.busy()
                    && modelled
                    && is_final(
                        self.presented.map(|p| p.0),
                        &self.settings,
                        frame_size(self.area, false),
                    )
            }
            Phase::Failed(_) => true,
            Phase::Loading(_) => false,
        }
    }
    /// The image handed to the presenter: every label over it comes from here.
    pub fn shown(&self) -> Option<&Key> {
        self.bound.as_ref()
    }
    /// The image the user last saw, and where; editing starts from this.
    pub fn presented(&self) -> Option<(Key, Rect)> {
        self.presented
    }
    pub fn on_presented(&mut self, at: Rect) {
        self.presented = self.bound.map(|k| (k, at));
    }
    /// The presenter dropped the image (another tab).
    pub fn unbind(&mut self) {
        self.bound = None;
        self.presented = None;
    }
    pub fn interactive_shown(&self) -> bool {
        self.presented.is_some_and(|p| p.0.interactive)
    }
    pub fn renderer(&self) -> Option<&DvrRenderer> {
        match &self.phase {
            Phase::Ready(_, r) => Some(r),
            _ => None,
        }
    }

    fn touch(&mut self) {
        // An outline belongs to the picture it was started on.
        if matches!(
            self.drag,
            Some(Drag {
                gesture: Gesture::Outline { .. },
                ..
            })
        ) {
            self.drag = None;
        }
        self.changed = Some(Instant::now());
    }

    /// Draws the newest settings if they are not on the target yet. `area` is in physical pixels.
    /// A frame is one submission; while one is in flight nothing is queued behind it, so the next
    /// submission always carries the newest camera.
    pub fn frame(&mut self, area: (u32, u32)) -> Frame<'_> {
        let now = Instant::now();
        if let Phase::Loading(rx) = &self.phase {
            match rx.try_recv() {
                Ok(Ok((v, r, times))) => {
                    self.grid = Some(v.grid);
                    self.upload_time = Some(self.started.elapsed());
                    self.load_times = Some(times);
                    self.phase = Phase::Ready(v, Box::new(r));
                }
                Ok(Err(m)) => self.phase = Phase::Failed(m),
                Err(TryRecvError::Disconnected) => {
                    self.phase = Phase::Failed("The 3D view could not be built.".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Phase::Ready(_, r) = &mut self.phase {
            while let Ok(c) = self.pipelines.try_recv() {
                r.install(c);
            }
        }
        if self.area != area && self.outline().is_some() {
            self.drag = None;
        }
        self.area = area;
        let moving_until = self
            .changed
            .map(|t| t + SETTLE)
            .filter(|&t| t > now || self.drag.is_some());
        let settings = self.settings;
        let wanted = match &self.phase {
            Phase::Ready(volume, _) => self.model_key(&settings, volume),
            _ => None,
        };
        let model_wake = self.schedule_model(wanted, now);
        // 12A.8: while the bone model of a new threshold builds, the newest bone model of the
        // same volume, cuts and filter stays on screen (a full model, not a coarser picture);
        // without one the view shows its preparing state, never the threshold ray search.
        let (model, drawn_key) = match wanted.and_then(|k| self.models.get(k).map(|m| (m, k))) {
            Some((m, k)) => (Some(m), Some(k)),
            None => match wanted.filter(|k| k.surface == Surface::Bone).and_then(|w| {
                self.models
                    .ready
                    .iter()
                    .find(|r| {
                        r.0.surface == w.surface
                            && r.0.stride == w.stride
                            && r.0.mask == w.mask
                            && r.0.values == w.values
                    })
                    .map(|r| (r.1.clone(), r.0))
            }) {
                Some((m, k)) => (Some(m), Some(k)),
                None => (None, None),
            },
        };
        let bone_waits = model.is_none()
            && self.bone_look != lean_volume::bone::Look::Classic
            && wanted.is_some_and(|k| {
                k.surface == Surface::Bone && self.models.failed.as_ref().is_none_or(|f| f.0 != k)
            });
        // 12A: a model is drawn at full quality while moving too: the same picture at rest.
        // 12A.7: so is every Shaded Surface preset: the ray search skips empty blocks instead of
        // lowering size, step or smoothing. The volume method keeps its moving quality.
        let interactive = moving_until.is_some()
            && !self.settings.always_full
            && model.is_none()
            && self.settings.transfer.method != Method::Surface;
        let mask = self.mask();
        let Phase::Ready(volume, renderer) = &mut self.phase else {
            return Frame {
                texture: None,
                wake: None,
            };
        };
        let size = frame_size(area, interactive);
        let key = Key {
            settings,
            size,
            interactive,
            mask,
            cuts: self.cuts.len() as u32,
            model: model.is_some(),
            model_key: drawn_key,
        };
        let mut wake = moving_until.filter(|&t| t > now);
        if let Some(t) = model_wake {
            wake = Some(wake.map_or(t, |w| w.min(t)));
        }
        // 12A.7: a pipeline still being made is a short preparing state, never another picture;
        // its thread wakes the window when it is installed.
        let pending =
            (model.is_none() && !renderer.can_draw(stage_of(&settings.transfer))) || bone_waits;
        // 12A.8: the bone model's wait draws no ray picture; the cuts reach the device all the
        // same (the ray and volume pictures read them).
        if bone_waits
            && !self.cuts.is_empty()
            && let Err(e) = renderer.write_cuts(volume, &self.cuts)
        {
            eprintln!("3D: {e}");
        }
        let busy = self.hold || renderer.busy() || pending;
        match next(self.drawn, self.failed, key, busy) {
            Next::Keep => {}
            Next::Wait if !pending => wake = Some(now + Duration::from_millis(2)),
            Next::Wait => {}
            Next::Submit => {
                if self.lut.as_ref().is_none_or(|l| l.0 != settings.transfer) {
                    self.lut = Some((settings.transfer, settings.transfer.lut(volume.range)));
                }
                let shot = Shot {
                    camera: settings.camera,
                    width: size.0,
                    height: size.1,
                    step_mm: step_of(volume, interactive, stage_of(&settings.transfer)),
                    shading: settings.shading,
                    smooth: settings.smooth && !interactive,
                    clip: settings.clip(&volume.grid),
                    surface: settings.transfer.iso(),
                };
                let lut = &self.lut.as_ref().expect("set above").1;
                let done = if self.fail {
                    Err(GpuError::OutOfMemory)
                } else if let Some(model) = &model {
                    self.models.hits += 1;
                    renderer.set_bone_look(self.bone_look);
                    renderer.render_mesh(volume, model, &shot)
                } else {
                    renderer.render(volume, lut, &shot, &self.cuts, interactive)
                };
                match done {
                    Ok(()) => {
                        self.renders += 1;
                        self.drawn = Some(key);
                        self.failed = None;
                        self.error.clear();
                    }
                    Err(e) => {
                        eprintln!("3D: {e}");
                        self.error = describe(&e);
                        self.failed = Some(key);
                        self.failures += 1;
                        // A target that was replaced holds nothing; the presenter keeps the old one.
                        if renderer.target().map(|t| t.1) != self.drawn.map(|k| k.size) {
                            self.drawn = None;
                        }
                    }
                }
            }
        }
        let mut texture = None;
        if self.drawn.is_some()
            && (self.bound != self.drawn || self.rebind)
            && let Some(t) = renderer.target()
        {
            self.bound = self.drawn;
            self.rebind = false;
            texture = Some(t.0);
        }
        Frame { texture, wake }
    }

    /// 12D: the picture on screen drawn once more at `size` for a PNG: same camera, model, cuts,
    /// filters and full quality. The size on screen is timed first, so that a slow device refuses a
    /// large picture instead of running into the driver's time limit.
    pub fn still(&mut self, size: (u32, u32)) -> Result<&wgpu::Texture, String> {
        const LIMIT: Duration = Duration::from_millis(1500);
        let key = self
            .bound
            .filter(|k| !k.interactive && k.settings == self.settings)
            .ok_or("the image is not ready")?;
        let model = match key.model {
            true => Some(
                key.model_key
                    .and_then(|k| self.models.get(k))
                    .ok_or("the surface model is not ready")?,
            ),
            false => None,
        };
        let Phase::Ready(volume, renderer) = &mut self.phase else {
            return Err("the 3D view is not ready".into());
        };
        let settings = key.settings;
        let lut = settings.transfer.lut(volume.range);
        let mut draw = |size: (u32, u32)| -> Result<Duration, GpuError> {
            let shot = Shot {
                camera: settings.camera,
                width: size.0,
                height: size.1,
                step_mm: step_of(volume, false, stage_of(&settings.transfer)),
                shading: settings.shading,
                smooth: settings.smooth,
                clip: settings.clip(&volume.grid),
                surface: settings.transfer.iso(),
            };
            let began = Instant::now();
            if let Some(model) = &model {
                renderer.set_bone_look(self.bone_look);
                renderer.render_mesh(volume, model, &shot)?;
            } else {
                renderer.render(volume, &lut, &shot, &self.cuts, false)?;
            }
            renderer.finish()?;
            Ok(began.elapsed())
        };
        // The target is replaced: whatever happens next, the window draws its own frame again.
        self.drawn = None;
        self.rebind = true;
        let pixels = |s: (u32, u32)| f64::from(s.0) * f64::from(s.1);
        let refuse = |e: GpuError| describe(&e);
        if pixels(size) > pixels(key.size) {
            let once = draw(key.size).map_err(refuse)?;
            if once.mul_f64(pixels(size) / pixels(key.size)) > LIMIT {
                return Err(
                    "at the selected size this 3D scene would keep the graphics card busy for too \
                     long; choose a smaller size"
                        .into(),
                );
            }
        }
        draw(size).map_err(refuse)?;
        self.renders += 1;
        match &self.phase {
            Phase::Ready(_, r) => r
                .target()
                .map(|t| t.0)
                .ok_or("the 3D view is not ready".into()),
            _ => Err("the 3D view is not ready".into()),
        }
    }

    /// One frame of `side`² at the interactive or full policy, waited for. Benchmarks only.
    /// `model`: from the persistent surface model of the current settings (must be ready).
    pub fn bench(
        &mut self,
        side: u32,
        interactive: bool,
        yaw: f64,
        model: bool,
    ) -> Option<Duration> {
        let mut settings = self.initial;
        settings.camera.rotate(yaw.to_radians() / DRAG_RADIANS, 0.0);
        let Phase::Ready(volume, renderer) = &mut self.phase else {
            return None;
        };
        let lut = settings.transfer.lut(volume.range);
        let shot = Shot {
            camera: settings.camera,
            width: side,
            height: side,
            step_mm: step_of(volume, interactive, stage_of(&settings.transfer)),
            shading: settings.shading,
            smooth: settings.smooth && !interactive,
            clip: settings.clip(&volume.grid),
            surface: settings.transfer.iso(),
        };
        let began = Instant::now();
        if model {
            let mesh = self.models.ready.first()?.1.clone();
            renderer.render_mesh(volume, &mesh, &shot).ok()?;
        } else {
            renderer
                .render(volume, &lut, &shot, &self.cuts, interactive)
                .ok()?;
        }
        renderer.finish().ok()?;
        self.drawn = None;
        Some(began.elapsed())
    }

    /// The outline being drawn, physical window pixels, and whether it keeps its inside.
    pub fn outline(&self) -> Option<(&[(f64, f64)], bool)> {
        match &self.drag {
            Some(Drag {
                gesture: Gesture::Outline { points, keep, .. },
                ..
            }) => Some((points, *keep)),
            _ => None,
        }
    }
    /// Revision of the cut list; every uncut volume is the same one (12E: its model is reused).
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
    pub fn mask_bytes(&self) -> u64 {
        self.renderer().map_or(0, DvrRenderer::mask_bytes)
    }

    /// `at` in physical window pixels. Nothing starts before a frame is on screen.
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
        let Some(on) = self.presented else {
            self.note = "Wait until the 3D image is ready before editing.".into();
            return;
        };
        let left = button == PointerButton::Left && !mods.space;
        // Exact modifiers: Ctrl+Shift is the thickness drag, not a keeping outline.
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
        } else if left && (self.tool == Tool::Thickness || (mods.ctrl && mods.shift)) {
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
                let step = grid.step_along(ahead);
                let mm = slab.thickness - delta.1 * step * THICKNESS_GAIN * k;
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
                // The rotation sensitivity only scales the drag delta; the camera model is the
                // same.
                let gain = crate::input::gains::orbit();
                self.settings
                    .camera
                    .rotate(delta.0 * k * gain, delta.1 * k * gain)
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
            _ => self.touch(),
        }
    }

    fn apply_outline(&mut self, points: &[(f64, f64)], keep: bool, (key, at): (Key, Rect)) {
        let Phase::Ready(volume, renderer) = &mut self.phase else {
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
        let screen = Screen::of(&key.settings.camera, &volume.grid, w, h);
        let Some(cut) = Cut::new(&pixels, &screen, keep) else {
            self.note = "The selection is too small; no cut was applied.".into();
            return;
        };
        if let Err(e) = renderer.reserve_cuts() {
            eprintln!("3D cut: {e}");
            self.note =
                "There was not enough GPU memory for the cut; the previous view was kept.".into();
            return;
        }
        self.cuts.push(Arc::new(cut));
        self.armed = None;
        self.revision += 1;
    }

    /// Arms or disarms a cut button.
    pub fn arm(&mut self, keep: bool) {
        self.armed = (self.armed != Some(keep)).then_some(keep);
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
        match self.drag.take().map(|d| d.gesture) {
            Some(Gesture::Outline { .. }) | None => {}
            Some(_) => self.touch(),
        }
    }

    /// Escape: the running gesture is undone; with none, the cut button is disarmed. `false`:
    /// there was nothing to cancel.
    pub fn cancel_gesture(&mut self) -> bool {
        match self.drag.take().map(|d| d.gesture) {
            Some(Gesture::Camera { anchor, .. }) => self.settings.camera = anchor,
            Some(Gesture::Thickness { anchor }) => self.settings.slab = anchor,
            Some(Gesture::Outline { .. }) => {
                self.armed = None;
                return true;
            }
            None => return self.armed.take().is_some(),
        }
        self.touch();
        true
    }

    /// Slab position along the view: `None` while the whole model is shown.
    fn slab_along(&self) -> Option<(Grid, lean_geometry::Vec3)> {
        (!self.settings.slab.full)
            .then_some(self.grid)
            .flatten()
            .map(|g| (g, self.settings.camera.forward()))
    }
    fn move_slab(&mut self, by: impl FnOnce(f64, f64, f64, f64) -> f64) {
        let Some((grid, ahead)) = self.slab_along() else {
            return;
        };
        let slab = &mut self.settings.slab;
        let offset = slab.offset(&grid, ahead);
        let to = by(
            offset,
            grid.step_along(ahead),
            slab.thickness,
            grid.half_depth(ahead),
        );
        slab.move_to(&grid, ahead, to);
        self.touch();
    }
    /// Shift+wheel, in wheel notches.
    pub fn scroll_slab(&mut self, notches: f64, fine: bool) {
        let k = if fine { 0.25 } else { 1.0 };
        self.move_slab(|o, step, _, _| o - step * notches * k);
    }
    /// PageUp (-1) and PageDown (+1).
    pub fn page_slab(&mut self, direction: f64) {
        self.move_slab(|o, step, thickness, _| o + direction * step.max(thickness * 0.5));
    }
    /// Home (`false`) and End.
    pub fn slab_end(&mut self, last: bool) {
        self.move_slab(|_, _, _, half| if last { half } else { -half });
    }

    /// The slab of a frame: position, half depth and least step, all millimeters along its view.
    pub fn slab_of(&self, key: &Key) -> Option<(f64, f64, f64)> {
        let grid = self.grid?;
        let ahead = key.settings.camera.forward();
        Some((
            key.settings.slab.offset(&grid, ahead),
            grid.half_depth(ahead),
            grid.step_along(ahead),
        ))
    }

    /// The step a frame had to take instead of the one of its quality, on very long rays.
    pub fn long_step(&self, key: &Key) -> Option<f64> {
        let volume = self.volume()?;
        let ahead = key.settings.camera.forward();
        let slab = &key.settings.slab;
        let depth = if slab.full {
            2.0 * volume.grid.half_depth(ahead)
        } else {
            slab.thickness
        };
        let taken = depth / MAX_SAMPLES;
        (taken > step_of(volume, key.interactive, stage_of(&key.settings.transfer)))
            .then_some(taken)
    }

    /// Zoom; `at` is the image pixel relative to the center of the area, and the point under it
    /// stays in place.
    pub fn zoom_at(&mut self, factor: f64, at: (f64, f64)) {
        let Some(grid) = self.grid else {
            return self.zoom(factor);
        };
        let camera = &mut self.settings.camera;
        let before = camera.mm_per_pixel(&grid, self.area.0, self.area.1);
        camera.zoom_by(factor);
        let change = camera.mm_per_pixel(&grid, self.area.0, self.area.1) - before;
        camera.pan.0 += at.0 * change;
        camera.pan.1 -= at.1 * change;
        self.touch();
    }

    /// TEST: the point under pixel `at` relative to the center of the area (in the camera plane,
    /// mm).
    pub fn point_under(&self, at: (f64, f64)) -> Option<(f64, f64)> {
        let c = &self.settings.camera;
        let mm = c.mm_per_pixel(&self.grid?, self.area.0, self.area.1);
        Some((at.0 * mm - c.pan.0, -at.1 * mm - c.pan.1))
    }

    pub fn zoom(&mut self, factor: f64) {
        self.settings.camera.zoom_by(factor);
        self.touch();
    }

    /// Degrees about the screen's vertical and horizontal axes.
    pub fn turn(&mut self, yaw: f64, pitch: f64) {
        let pixels = |d: f64| d.to_radians() / DRAG_RADIANS;
        self.settings.camera.rotate(pixels(yaw), pixels(pitch));
        self.touch();
    }

    /// Zoom and pan back; the orientation stays.
    pub fn fit(&mut self) {
        self.settings.camera.zoom = 1.0;
        self.settings.camera.pan = (0.0, 0.0);
        self.touch();
    }

    pub fn look(&mut self, view: View) {
        let camera = &mut self.settings.camera;
        *camera = Camera {
            zoom: camera.zoom,
            pan: camera.pan,
            ..Camera::looking(view)
        };
        self.touch();
    }

    pub fn set(&mut self, settings: Settings) {
        if self.settings != settings {
            // A new preset starts from its own thresholds.
            let mut next = settings;
            if next.transfer.preset != self.settings.transfer.preset {
                next.transfer.shift = 0.0;
            }
            self.settings = next;
            self.touch();
        }
    }

    /// The C++ oblique direction: 35 degrees of yaw and 20 of pitch from the front.
    pub fn oblique(&mut self) {
        self.look(View::Anterior);
        self.turn(35.0, 20.0);
    }

    pub fn keep(&mut self, slot: usize) {
        if let Some(k) = self.kept.get_mut(slot) {
            *k = Some(self.settings);
        }
    }

    pub fn recall(&mut self, slot: usize) {
        if let Some(Some(s)) = self.kept.get(slot).copied() {
            self.drag = None;
            self.settings = s;
            self.touch();
        }
    }

    /// User decision: R and "Reset" also drop the running outline, the armed cut button and every
    /// cut with its undo history. The preset, colors, thresholds and HU filter stay.
    pub fn reset(&mut self) {
        self.reset_view();
        self.clear_cuts();
        self.note.clear();
    }

    /// Camera, slab and fit; cuts stay.
    fn reset_view(&mut self) {
        self.drag = None;
        self.armed = None;
        self.settings.camera = self.initial.camera;
        self.settings.slab = self.initial.slab;
        self.touch();
    }

    /// The start view plus the default transfer, filter, lighting and quality; cuts stay.
    pub fn auto(&mut self) {
        self.reset_view();
        self.settings = self.initial;
    }
}

/// 11E: a surface ray stops at its first hit, so it can sample more densely; a half voxel step
/// in full quality and one voxel while moving never step over a one-voxel cortex (the iso band of
/// a one-voxel plate is wider than a voxel along any ray).
const SURFACE_INTERACTIVE_STEP: f64 = 1.0;
const SURFACE_FULL_STEP: f64 = 0.5;
/// 12E: the layered soft tissue look, moving and at rest. 0.8 leaves rings on smooth muscles.
const TISSUE_STEP: f64 = 0.5;

fn step_of(volume: &DvrVolume, interactive: bool, stage: Stage) -> f64 {
    volume.texels.min_pitch()
        * match (stage, interactive) {
            (Stage::Volume, true) => INTERACTIVE_STEP,
            (Stage::Volume, false) => FULL_STEP,
            (Stage::Surface, true) => SURFACE_INTERACTIVE_STEP,
            (Stage::Surface, false) => SURFACE_FULL_STEP,
            (Stage::Tissue, _) => TISSUE_STEP,
        }
}

/// What `transfer` is drawn with.
pub fn stage_of(transfer: &Transfer) -> Stage {
    Stage::of(transfer.iso().as_ref())
}

/// 12A.7: the panel's name of a Shaded Surface preset.
fn surface_name(s: Surface) -> &'static str {
    match s {
        Surface::Skin => "Skin",
        Surface::Bone => "Bone",
        Surface::Airway => "Airways",
        Surface::Soft => "Soft Tissue",
    }
}

/// Preset for a series: CT thresholds only for verified Hounsfield values.
pub fn default_preset(verified_hu: bool) -> Preset {
    if verified_hu {
        Preset::Bone
    } else {
        Preset::Generic
    }
}

/// 11E: the 3D page opens with the shaded surface (bone, the first C++ classic preset) on
/// verified HU; without verified HU there is no surface threshold, so it opens the volume method.
pub fn default_transfer(verified_hu: bool) -> Transfer {
    Transfer {
        preset: default_preset(verified_hu),
        method: if verified_hu {
            Method::Surface
        } else {
            Method::Volume
        },
        ..Transfer::default()
    }
}

/// 11E: surface buttons and their keys 1-4, in the order the user asked for.
pub const SURFACES: [Surface; 4] = [Surface::Skin, Surface::Bone, Surface::Airway, Surface::Soft];

#[cfg(test)]
mod tests {
    use super::*;

    fn key_of(settings: &Settings, interactive: bool) -> Key {
        Key {
            settings: *settings,
            size: (100, 100),
            interactive,
            mask: 0,
            cuts: 0,
            model: false,
            model_key: None,
        }
    }

    #[test]
    fn a_frame_of_an_old_camera_is_never_the_result() {
        let old = Settings::default();
        let size = (100, 100);
        let drawn = Some(key_of(&old, false));
        assert!(is_final(drawn, &old, size));
        assert_eq!(next(drawn, None, key_of(&old, false), false), Next::Keep);

        let mut new = old;
        new.camera.rotate(40.0, 0.0);
        assert!(
            !is_final(drawn, &new, size),
            "the old camera's frame is stale"
        );
        assert_eq!(next(drawn, None, key_of(&new, false), true), Next::Wait);
        assert_eq!(next(drawn, None, key_of(&new, false), false), Next::Submit);
        // Nor is a moving-quality frame of the right camera, or one of another size.
        assert!(!is_final(Some(key_of(&new, true)), &new, size));
        assert!(!is_final(drawn, &old, (120, 100)));
        // A failed frame is neither retried nor final.
        let failed = Some(key_of(&new, false));
        assert_eq!(next(drawn, failed, key_of(&new, false), false), Next::Keep);
        assert!(!is_final(drawn, &new, size));

        let mut preset = old;
        preset.transfer.preset = Preset::Vessel;
        assert!(!is_final(drawn, &preset, size));
        assert!(is_final(Some(key_of(&preset, false)), &preset, size));
    }
}
