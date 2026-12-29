//! The winit event loop and the application state. There is NO disk access, decoding, LUT work, GPU
//! start-up or waiting here (only the `--smoke` run waits while it reads the intermediate target).

pub mod clips;
mod exporting;
pub mod groups;
mod ink;
mod measuring;
pub mod session;
pub mod sheet;
pub mod tabs;

#[cfg(test)]
pub(crate) use exporting::sources_of;
pub use exporting::{ExportForm, ExportJob, ExportKind, ExportLayers, Lock};
pub use session::{Part, Study};

/// When winit cannot translate the character of a letter key, the virtual key code is used (Qt
/// `Key_A..Z`).
pub(crate) fn letter(key: &Key) -> Key {
    match key {
        Key::Unidentified(NativeKey::Windows(vk @ 0x41..=0x5A)) => {
            let c = char::from(*vk as u8).to_ascii_lowercase();
            Key::Character(c.to_string().into())
        }
        _ => key.clone(),
    }
}

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::Instant;

use lean_geometry::navigation;
use lean_index::CancellationToken;
use lean_resources::{
    ByteCount, Reservation, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey, NativeKey};
use winit::window::{Window, WindowId};

use crate::bench::Bench;
use crate::catalog::{Slice, frame_of};
use crate::engine::{
    self, Command, Gpu, Output, PixelPath, Pixels, Published, Queue, THUMB, Thumb, ThumbJob, Worker,
};
use crate::gpu::{self, ImageQuad, InitEvent, Present, Presented, Presenter, UiPaint};
use crate::grid::GridCheck;
use crate::input::{self, Button, DragKind, DragScroll, Escape, Tool, WindowDrag};
use crate::job::{Backoff, Latest, Request, accept, is_current_error};
use crate::link::{self, Link, Overlay, Region};
use crate::local::LocalCheck;
use crate::measure::{Draft, Kind, Store};
use crate::open::{self, Job, OpenEvent, Opened, Source};
use crate::pane::{self, DoubleClick, Look, Pane};
use crate::presets::{self, PresetRef};
use crate::roi_job;
use crate::smoke::Smoke;
use crate::trace::Trace;
use crate::ui;
use crate::view::{self, Rect, View};

pub const TITLE: &str = "LeanDicom · Not for clinical use";
/// 12H.2: the main window is shown at the latest this long after it was made, drawn or not.
const REVEAL_LATEST: std::time::Duration = std::time::Duration::from_secs(3);
/// 12H.2: changes of place closer together than this are one movement of the window.
const MOVING: std::time::Duration = std::time::Duration::from_millis(100);

/// Maximum number of thumbnails kept in memory.
const THUMB_CACHE: usize = 64;
/// The thumbnail key is the stack position; a later plane of a mixed-orientation stack carries
/// `plan + 1` in the upper bits (a separate middle slice of the same stack).
const THUMB_PLAN: u32 = 40;

pub fn thumb_stack(key: usize) -> usize {
    key & ((1 << THUMB_PLAN) - 1)
}

pub fn plan_thumb(stack: usize, plan: usize) -> usize {
    stack | (plan + 1) << THUMB_PLAN
}
/// Longest wait for the drop queue to drain at shutdown.
const SHUTDOWN_DRAIN: std::time::Duration = std::time::Duration::from_secs(10);

pub struct Options {
    /// Multi-pane acceptance checks or the measurement report; `grid_bench` is the image side used
    /// for the measurement.
    pub grid_smoke: Option<PathBuf>,
    pub grid_bench: Option<usize>,
    pub grid_show: Option<String>,
    /// Measurement checks (`--measure-smoke`, `--measure-show`).
    pub measure: bool,
    /// Interface screenshots (`--ui-shots FOLDER`).
    pub ui_shots: Option<PathBuf>,
    /// ROI performance measurement (`--measure-bench`).
    pub measure_bench: bool,
    /// Navigation experiments (`--nav-smoke`, `--nav-show`).
    pub nav: bool,
    /// RLE experiments (`--rle-smoke`, `--rle-show`).
    pub rle: bool,
    /// JPEG Lossless SV1 series in the `rle` experiments
    /// (`--jpegll-smoke`, `--jpegll-bench`, `--jpegll-show`).
    pub jpeg_ll: bool,
    /// `.50` experiments (`--jpeg50-smoke`, `--jpeg50-show`).
    pub jpeg50: bool,
    /// Cine experiments (`--cine-smoke`, `--cine-bench`).
    pub cine: bool,
    pub cine_bench: bool,
    /// Color image checks (`--color-smoke`, `--color-bench`).
    pub color: bool,
    pub color_bench: bool,
    /// Compressed color checks (`--codec-smoke`, `--codec-bench`).
    pub codec: bool,
    pub codec_bench: bool,
    /// Synthetic folder of `--stream-smoke`, `--stream-bench` and `--stream-volume`.
    pub stream: Option<PathBuf>,
    /// `--enhanced-smoke`: the folder in `stream` holds the Enhanced samples.
    pub enhanced: bool,
    /// Budget of the window's GPU pixel cache in MiB (default 192; `--gpu-budget` for testing).
    /// `None`: chosen by the adapter ([`auto_budget`]).
    pub gpu_budget_mib: Option<u64>,
    /// `--grid-bench`: the inactive panes show the same slice.
    pub bench_same: bool,
    pub present: Present,
    pub pixels: PixelPath,
    pub size: (f64, f64),
    /// Opening size of the MPR window (logical px).
    pub mpr_size: (f64, f64),
    /// `--mpr-show`: a synchronised synthetic MPR at start-up.
    pub mpr_show: bool,
    /// `--mpr-smoke report.json`: the synthetic MPR scenario in a real window; `--mpr-shots
    /// folder`.
    pub mpr_smoke: Option<PathBuf>,
    pub mpr_life: Option<String>,
    /// Diagnostics: MPR input-to-present latency (`--mpr-latency <report>`), series `SIDExSLICES`.
    pub mpr_latency: Option<PathBuf>,
    pub mpr_budget: Option<PathBuf>,
    pub slab_show: bool,
    /// 12F: `--cinematic-show`, `--cinematic-smoke`, `--cinematic-bench`.
    pub cinematic_run: Option<crate::cinematic::check::Run>,
    /// 12G: `--vessel-show`, `--vessel-smoke`, `--vessel-bench`.
    pub vessel_run: Option<crate::vessel::check::Run>,
    /// 14D: `--volumetry-show`, `--volumetry-smoke`, `--volumetry-bench`.
    pub volumetry_run: Option<crate::volumetry::check::Run>,
    /// 12H: `--endoscopy-show`, `--endoscopy-smoke`, `--endoscopy-bench`.
    pub endo_run: Option<crate::endo::check::Run>,
    /// 09I: `--volume-show`, `--volume-smoke`, `--volume-bench`.
    pub volume_run: Option<crate::slab::check3d::VolumeRun>,
    pub volume_size: (usize, usize),
    /// 12A.7: the Shaded Surface preset the 3D harness opens with (`--volume-surface`).
    pub volume_surface: Option<lean_volume::dvr::Surface>,
    /// 12A.8: `--bone-look` (comparison pictures of the bone model).
    pub bone_look: lean_volume::bone::Look,
    /// 12A.8: `--volume-phantom iskelet`: the 3D harness opens the skeleton phantom.
    pub skeleton: bool,
    pub slab_engine: lean_volume::engine::Policy,
    pub slab_smoke: Option<PathBuf>,
    pub slab_shots: Option<PathBuf>,
    pub slab_latency: Option<PathBuf>,
    pub slab_life: Option<PathBuf>,
    pub slab_life_only: Option<String>,
    pub mpr_series: (usize, usize),
    /// Diagnostics: number of slices to scroll in the 2D pane before the MPR opens (fills the
    /// cache).
    pub mpr_prescroll: usize,
    /// Diagnostics: layout and pixel check over sizes and scales (`--mpr-layout <folder>`).
    pub mpr_layout: Option<PathBuf>,
    /// Total managed memory budget (MiB); the production default is 384.
    pub memory_mib: Option<u32>,
    pub mpr_life_dir: Option<PathBuf>,
    pub mpr_cycles: u32,
    pub mpr_shots: Option<PathBuf>,
    pub smoke: Option<std::path::PathBuf>,
    /// Path of the stage trace CSV; when given, the workload runs and the program exits.
    pub bench: Option<std::path::PathBuf>,
    pub scenario: String,
    /// Experiment only: presentation mode `Immediate`.
    pub immediate: bool,
    /// TEST: `CursorLeft` is ignored for posted window messages, and status lines are printed.
    pub test_events: bool,
    pub capture: Option<std::path::PathBuf>,
    /// Open the synthetic demo at start-up.
    pub demo: bool,
    /// Open a local folder at start-up.
    pub open: Option<PathBuf>,
    pub recursive: bool,
    /// `--experimental-irregular-mpr`: experimental CPU MPR for stacks with varying slice spacing
    /// (off by default).
    pub irregular_mpr: bool,
    /// `--irregular-mpr-smoke`: the `mpr_smoke` report is written with the irregular-spacing
    /// scenario.
    pub irregular_smoke: bool,
    /// `--tabs-smoke`: the multi-patient drop and tab scenario (written to the `mpr_smoke` report).
    pub tabs_smoke: bool,
    /// `--study-smoke`: several studies of one patient (written to the `mpr_smoke` report).
    pub study_smoke: bool,
    /// `--sheet-smoke`: tiled slices, acquisition details, plane tree.
    pub sheet_smoke: bool,
    /// `--clip-smoke`: the clip player and switching clips.
    pub clip_smoke: bool,
    /// `--tissue-smoke`: soft-tissue views side by side.
    pub tissue_smoke: bool,
    pub save_smoke: bool,
    pub daily_smoke: bool,
    /// Report of the local-path check that uses its own fixture, and the fixture name.
    pub local_smoke: Option<PathBuf>,
    pub fixture: String,
    /// Where persistent preferences live: `None` keeps them in memory (test runs and `--no-prefs`).
    pub prefs_dir: Option<PathBuf>,
    /// Normal run: the position of the main window is remembered (not in test modes or with
    /// `--size`).
    pub remember_window: bool,
    /// 13B: an ordinary start, where the usage text is shown until it is answered (`usage`).
    pub first_notice: bool,
    /// 12H.2 diagnostics: the times of the start and the window counters, written once at exit.
    pub window_report: Option<PathBuf>,
    /// First start of a new version: the token the installing process waits for.
    pub after_update: Option<String>,
    /// The previous version after an update that did not start.
    pub update_failed: bool,
}

pub type FrameResult = Result<Output, (Request, String)>;

pub enum Ev {
    Update(Box<crate::update::Event>),
    Roi(Box<roi_job::Done>),
    Font(Result<Vec<u8>, String>),
    Gpu(InitEvent),
    /// MPR: volume preparation advanced, the session published a frame, or preparation finished.
    Mpr,
    /// MIP/MinIP: volume progress or a finished projection.
    Slab,
    /// Cinematic Render: volume progress or a finished upload.
    Cinematic,
    /// Vessel Analysis: volume progress or a finished job.
    Vessel,
    /// Volumetry: volume progress or a finished job.
    Volumetry,
    /// Virtual Endoscopy: volume progress, a finished job or a drawn preview.
    Endo,
    Open(Box<OpenEvent>),
    Frame(Box<Result<Output, (Request, String)>>),
    Thumb(Box<Thumb>),
    /// Input number `k` of the `--bench` scheduler.
    Input(u64),
}

/// Position of the presented frame within its card (consecutive planes on one card).
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub position: usize,
    pub total: usize,
    pub plan: usize,
    pub plans: usize,
    /// Index within the plane and the plane's slice count.
    pub within: usize,
    pub plan_len: usize,
    pub name: String,
    /// The pane is scoped to one plane: position and total refer to that plane.
    pub single: bool,
    /// A temporal clip card.
    pub clip: bool,
    /// A group of an Enhanced object; `name` holds its values.
    pub enhanced: bool,
}

pub struct Scanning {
    pub token: CancellationToken,
    pub discovered: u64,
    pub processed: u64,
}

pub struct ThumbEntry {
    /// `None`: could not be produced; it is not requested again.
    pub texture: Option<egui::TextureHandle>,
    used: u64,
    _charge: Option<Reservation>,
}

/// TEST record: what the pane showed and what it was aiming for at the moment of acceptance.
#[derive(Debug, Clone, Copy)]
pub struct Accepted {
    pub pane: u64,
    pub previous: Option<usize>,
    pub slice: usize,
    pub target: usize,
    pub at: Instant,
}

/// Identity and overlay text of the image on screen; they change together with the pixels.
#[derive(Clone)]
pub struct Shown {
    pub request: Request,
    pub columns: u32,
    pub rows: u32,
    pub spacing: (f64, f64),
    pub spacing_assumed: bool,
    /// The presented frame comes from a lossy `.50` source; the info area shows "Lossy JPEG ·
    /// Experimental".
    pub lossy: Option<lean_dicom::PixelCodec>,
    /// The file of the presented frame declares a lossy compression history (0028,2110 = 01).
    pub lossy_recorded: bool,
    pub right: Option<char>,
    /// Row and column direction; the right/left marker of a rotated image is derived from them.
    pub axes: Option<(lean_geometry::Vec3, lean_geometry::Vec3)>,
    pub auto_window: bool,
    pub window: (f64, f64),
    pub reference: Option<Arc<Vec<u8>>>,
    pub gpu_pixels: bool,
    /// For a color frame, the source layout ("RGB", ...); gray window, VOI, HU and inversion are
    /// not applied.
    pub color: Option<&'static str>,
}

/// Short reason shown when a gray-scale operation is requested in a color pane.
pub const COLOR_GRAY: &str = "Window/level, VOI, HU and inversion do not apply to color images; \
                              colors are shown as stored";

/// Why linked navigation does not work across different studies.
pub const FOREIGN_STUDY: &str = "Positions are not matched across studies (no proof of a shared \
                                 coordinate system): the Shift point works within one study only";
pub const FOREIGN_SYNC: &str = "Linked scrolling works within one study only";

/// Free rotation in progress: pane id, total angle, last vector (logical px), starting angle.
type FineDrag = (u64, f64, Option<(f64, f64)>, i32);

/// Rotation and mirroring in the active pane (C++ `ViewerCanvas::rotateRight` …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TurnOp {
    Right,
    Left,
    MirrorH,
    MirrorV,
}

/// Manual W/L entry.
#[derive(Default)]
pub struct ManualWindow {
    pub pane: u64,
    pub width: String,
    pub level: String,
    pub error: String,
    /// On the first frame the width box takes focus and its content is selected.
    pub fresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialog {
    /// 13B: what the program is offered for, at the first ordinary start (`usage`).
    Usage,
    /// Entering the active pane's W/L as numbers.
    Manual,
    /// The active patient tab with all of its studies.
    ClosePatient,
    /// One study of the patient (`Part::id`).
    ClosePart(u64),
    CloseApp,
    /// The check for a new version and its installation.
    Update,
    Settings,
    /// DICOM information (the text snapshot `info_text`).
    Info,
    /// The PNG / DICOM export dialog (`export_form`).
    Export,
}

struct Drag {
    /// Id of the pane where the gesture started; the target does not change when the pointer leaves
    /// it.
    pane: u64,
    kind: DragKind,
    button: Button,
    start: (f64, f64),
    last: (f64, f64),
    /// Starting state for cancelling with Esc: view, window, preset.
    saved: (View, Option<(f64, f64)>, PresetRef),
    scroll: DragScroll,
    window: WindowDrag,
    /// Starting stack and slice of every pane: Esc also undoes a synchronised move and a switch to
    /// another plane of the card.
    places: Vec<(u64, usize, usize)>,
    /// In the tiled view: the starting page and active slice.
    sheet_at: Option<(usize, usize)>,
}

struct SharpBefore {
    smooth: bool,
    tab: Option<usize>,
    panes: Vec<(u64, bool)>,
    looks: Vec<(usize, bool)>,
}

/// Commands issued by the interface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    /// Pane, dimension and value of an Enhanced object.
    Group(usize, usize, usize),
    /// Plays the phases of the slice in this pane, or stops.
    Phases(usize),
    Update(crate::update::Step),
    /// The series panel width was released (the drag ended, or a double-click).
    SeriesWidth(u16),
    Undo,
    ClearSlice,
    ClearStudy,
    /// Assign the tool to the right button (for the session; Save makes it permanent).
    AssignRight(Tool),
    ReturnToScroll,
    ClickLength,
    /// Toolbar item only; the interface opens the menu.
    MeasureMenu,
    Open,
    /// TEST: opens the path in `path_text`.
    OpenPath,
    CancelScan,
    /// Switch to a tab (tab index).
    Tab(usize),
    /// Rotate / mirror (C++ `transform:*`, no default key).
    Turn(TurnOp),
    /// Free rotation mode (C++ `FineRotate`): a left drag rotates the image about its center.
    FineRotate,
    /// DICOM information of the active frame (C++ `info:open`, no default key).
    DicomInfo,
    /// Smooth / pixel scaling in the active pane (C++ `command:B`, no default key).
    Smooth,
    /// Ctrl+Shift+S saves the view as PNG, Ctrl+S exports the study as DICOM; the dialog buttons.
    Export(ExportKind),
    ExportPick,
    ExportSave,
    ExportCancel,
    /// Next (`true`) / previous tab, cyclic (C++ Ctrl+Tab / Ctrl+Shift+Tab).
    /// The tab menu and middle click.
    TabClose(usize),
    TabSort,
    /// Opens the selected series side by side; `Some`: starting from this pane.
    OpenPicks(Option<usize>),
    ClearPicks,
    /// Series list view (large, compact, text).
    SeriesView(u8),
    SeriesViewNext,
    TabStep(bool),
    /// Reopen the folder of the last closed tab (C++ Ctrl+Shift+T).
    ReopenClosed,
    /// Rescan the local folder of the active tab (C++ Ctrl+Shift+R).
    Rescan,
    /// Toggle full screen (C++ F11).
    Fullscreen,
    Overlay,
    Diagnostics,
    /// Close the patient tab (with all of its studies); asks for confirmation.
    ClosePatient,
    /// Close the study of the active pane; asks for confirmation.
    CloseActive,
    /// Close the study whose header was selected; asks for confirmation.
    ClosePart(u64),
    /// Expand / collapse a study header (list only).
    Fold(u64),
    /// Open the series next to the active image.
    Compare(usize),
    /// Open a series of this study next to the active image.
    ComparePart(u64),
    /// Open the patient's next study alongside (command).
    CompareNext,
    Tool(Tool),
    BoxZoom,
    Reset,
    Fit,
    Native,
    Invert,
    /// The numeric W/L entry window and its confirmation.
    ManualWindow,
    ManualApply,
    Preset(PresetRef),
    Series(usize),
    Confirm(bool),
    Layout(usize, usize),
    Equalize,
    /// Open the grid picker.
    Picker,
    /// A series card was dropped on a pane.
    Drop(usize, usize),
    /// The pane's own slider.
    /// Tab.
    Sync,
    /// L.
    Lines,
    PaneSlice(usize, usize),
    /// First stack and plane index of the card: go to the start of that plane (card menu).
    Plan(usize, usize),
    /// The "Tile Slices" view.
    Sheet(SheetAct),
    /// Click on a multi-plane card (`None`) or on an open plane row (`Some(plan)`). `true`: second
    /// click.
    Tap(usize, Option<usize>, bool),
    /// Expand / collapse the plane branch of a card (plane button).
    Branch(usize),
    /// A plane row was dropped on a pane: (card, plane, pane).
    DropPlan(usize, usize, usize),
    /// Open the MPR window (toolbar "MPR").
    Mpr,
    /// 09H: MIP / MinIP window (toolbar "MIP").
    Mip,
    /// 12F: Cinematic Render window.
    Cinematic,
    /// 12G: Vessel Analysis window.
    Vessel,
    /// 14D: Volumetry window.
    Volumetry,
    /// 12H: Virtual Endoscopy window.
    Endo,
    /// The settings window (KEY-V-19).
    Settings,
    /// Validate, save and apply the Settings draft.
    SaveSettings,
    /// Read the settings file from disk again (in case another instance changed it).
    ReloadSettings,
    /// Play / stop cine in the active 2D pane (Space).
    Cine,
    /// The clip player bar.
    Media(clips::Media),
    /// Cine target speed in frames per second (toolbar slider; Save makes it permanent).
    CineSpeed(u32),
    /// "Apply" in Settings: validate, save, keep the window open.
    ApplySettings,
    /// Opens the folder picker for importing / exporting settings.
    TransferPick(crate::settings::transfer::Mode),
    /// Open Settings on a given section.
    SettingsAt(crate::settings::Cat),
    /// Next (`true`) / previous series in the active pane.
    SeriesStep(bool),
    /// Maximise / restore the active pane (the command behind a double-click).
    Maximize,
    /// Show / hide the series panel for this session.
    SeriesPanel,
    /// Switch to a workspace profile (id). Writes nothing to disk; study, measurements and view
    /// stay unchanged.
    Profile(u32),
    /// Next workspace profile (cyclic).
    ProfileNext,
}

/// Commands of the tiled slice view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SheetAct {
    Toggle,
    On,
    Off,
    /// Wheel: `true` page by page, `false` slice by slice.
    Paged(bool),
    /// A full page forward / back.
    Page(i64),
    /// Tiles the active series at this size (rows, columns).
    Grid(usize, usize),
    /// Opens the size picker.
    Picker,
}

/// What the pane showed: (series, slice, this plane only).
type Seat = (usize, usize, bool);

/// The panes as they were before the first click on a multi-plane card; the second click opens the
/// branch and undoes the assignment.
struct BeforeTap {
    grid: (usize, usize),
    active: usize,
    picked: Option<u64>,
    panes: Vec<(u64, bool, Seat, Look)>,
    sheet: Option<sheet::Spot>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Times {
    pub window: Option<f64>,
    /// The window gave its surface to the graphics thread.
    pub surface: Option<f64>,
    /// The graphics device arrived from its thread.
    pub device: Option<f64>,
    /// The font arrived (or failed).
    pub font: Option<f64>,
    /// The first pass of the interface with its font.
    pub first_layout: Option<f64>,
    pub first_present: Option<f64>,
    /// The window was asked to become visible.
    pub shown: Option<f64>,
    pub study_ready: Option<f64>,
    pub gpu_ready: Option<f64>,
    pub first_image: Option<f64>,
}

pub struct App {
    pub options: Options,
    pub(crate) proxy: EventLoopProxy<Ev>,
    pub updates: crate::update::Updates,
    pub start: Instant,
    pub window: Option<Arc<Window>>,
    pub ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    pub presenter: Option<Presenter>,
    /// The last graphics instance tried; for the successful candidate, the surface of the second
    /// window (MPR) is created from it.
    gpu_instance: Option<wgpu::Instance>,
    /// MPR: provider, open window, eligibility cache.
    pub mpr: crate::mpr::Hub,
    pub slab: crate::slab::Hub,
    pub cinematic: crate::cinematic::Hub,
    pub vessel: crate::vessel::Hub,
    pub volumetry: crate::volumetry::Hub,
    pub endo: crate::endo::Hub,
    slab_click: crate::slab::DoubleClick,
    pub manager: Arc<ResourceManager>,
    reclaim: Arc<std::sync::OnceLock<lean_series_volume::ReclaimFn>>,
    /// The volume provider reached by the pressure sampler (filled by the first MPR).
    volumes: Arc<std::sync::OnceLock<std::sync::Weak<lean_series_volume::VolumeProvider>>>,
    _sampler: lean_resources::PressureSampler,
    queue: Arc<Queue>,
    jobs: Arc<Latest<Job>>,
    opener: Option<JoinHandle<()>>,
    /// The thread that receives `Drop`s which may block (deleting demo files).
    trash: Option<Sender<Arc<Study>>>,
    janitor: Option<JoinHandle<()>>,
    scan_generation: u64,
    pub scanning: Option<Scanning>,
    /// Open tabs (patient sessions) and the active tab.
    pub tabs: Vec<tabs::Tab>,
    pub tab: Option<usize>,
    next_part: u64,
    use_clock: u64,
    /// Inputs of the scan in progress (a new drop is merged with them).
    scan_roots: Vec<crate::open::Root>,
    /// Root → the studies found in that scan (C++ `directoryStudyKeys_`, at most 64).
    root_studies: HashMap<crate::open::Root, Vec<lean_index::UidKey>>,
    /// Closed patients and studies (at most 16), for Ctrl+Shift+T.
    closed_roots: Vec<tabs::Closed>,
    /// When the scan in progress is a "reopen", only these studies are taken.
    reopening: Option<Vec<lean_index::UidKey>>,
    /// Studies whose header is collapsed in the list (session only; does not affect image
    /// selection).
    pub folded: HashSet<u64>,
    /// The pane the user selected by clicking: the next series selection goes there.
    picked: Option<u64>,
    /// The open "Tile Slices" view; kept inside the normal grid. It belongs to the patient.
    pub sheet: Option<sheet::Sheet>,
    /// Last used mode and size (session only).
    pub sheet_paged: bool,
    pub sheet_size: (usize, usize),
    /// Open plane branches: (study, SeriesNumber or, for an unnumbered card, its position in the
    /// study).
    pub branches: HashSet<(u64, i64)>,
    before_tap: Option<BeforeTap>,
    /// The timeline is being dragged: (pane, play on release).
    pub scrub: Option<(u64, bool)>,
    /// Pending request of a clip change by wheel (`Request::seq`).
    clip_wait: Option<u64>,
    last_tap: Option<(usize, Option<usize>, Instant)>,
    /// The plane row being dragged (card, plane); used together with `series_drag`.
    pub plan_drag: Option<(usize, usize)>,
    /// Default for subfolders with `--open` and drops (turned off by `--no-recursive`).
    pub recursive_default: bool,
    /// User message about opening.
    pub notice: String,
    /// TEST: the path to open with `Act::OpenPath` (the user interface uses the Windows picker).
    pub path_text: String,
    /// Provider of the folder picker and the clipboard (a fake one in tests).
    pub shell: crate::shell::Backend,
    /// The open folder picker. At most one at a time; its result starts the scan.
    pub browse: Option<std::sync::mpsc::Receiver<crate::shell::Pick>>,
    pub recursive: bool,
    pub overlay: bool,
    pub diagnostics: bool,
    dropped: Vec<PathBuf>,
    pub thumbs: HashMap<usize, ThumbEntry>,
    /// Thumbnails sent to the worker whose result has not arrived yet.
    wanted_thumbs: Vec<usize>,
    thumb_clock: u64,
    pub thumbs_made: u64,
    gpu_tx: Sender<Gpu>,
    worker: Option<JoinHandle<()>>,
    fonts_ready: bool,
    font: Option<Vec<u8>>,
    recoveries: u32,
    /// Session of the active patient (the same object as `tabs[tab].study`).
    pub study: Option<Arc<Study>>,
    pub study_gen: u64,
    /// Grid cells in row order; at least one.
    pub panes: Vec<Pane>,
    pub grid: (usize, usize),
    pub active: usize,
    next_pane: u64,
    /// `None`: equal shares.
    pub col_shares: Option<Vec<f64>>,
    pub row_shares: Option<Vec<f64>>,
    /// The temporarily maximised pane.
    pub maximized: Option<usize>,
    /// The views at the moment of maximising (restored on return).
    saved_views: Vec<(u64, View)>,
    double: DoubleClick,
    pub(crate) measures: Store,
    drafts: Vec<Draft>,
    /// Drawing with a button held down: `(pane, button)`.
    held: Option<(u64, Button)>,
    moving: Option<measuring::Moving>,
    /// The tool assigned to the right button; the default is Window/Level. This is the only
    /// right-button state.
    pub right_tool: Tool,
    /// Panes that have already used up the right-button assignment.
    right_spent: HashSet<u64>,
    /// Return to the Scroll tool when a measurement is finished (C++ `autoReturnToScroll`).
    pub return_to_scroll: bool,
    /// The single active cine playback (in the active pane).
    pub cine: crate::cine::Cine,
    /// The frames cine goes through when it plays the phases of one slice (`app::groups`).
    phase_cine: Option<Vec<(usize, usize)>>,
    /// Length with two clicks (C++ `lengthClickMode`).
    pub click_length: bool,
    /// Acquisition order of planes with the same number (preference, `catalog::plan_order`).
    pub plan_order: bool,
    /// Series panel width (logical; 0 = default). Stored when the drag ends.
    pub series_width: u16,
    /// The session's active workspace profile (id). Switching profiles writes nothing to disk.
    pub profile: u32,
    /// Toolbar, mouse, text, layout, favorite, MPR and 3D preferences of the active profile.
    pub toolbar: crate::toolbar::Layout,
    pub mouse: crate::prefs::Mouse,
    pub overlay_set: crate::prefs::Overlay,
    pub default_layout: (u8, u8),
    pub favorites: Vec<PresetRef>,
    pub mpr_look: crate::prefs::MprLook,
    pub surface: lean_volume::dvr::Surface,
    /// The series panel is hidden for this session (toggled by a command; not stored).
    pub series_hidden: bool,
    /// Upper limit applied to managed memory in MiB (`--memory-mib` or the setting); automatic
    /// otherwise.
    pub memory_limit: Option<u32>,
    /// The last measurement tool shown by the toolbar button.
    pub last_measure: Kind,
    /// Main window shortcuts: keyboard, tooltips and menus read the same mapping.
    pub keys: crate::commands::Keymap,
    pub prefs: crate::prefs::Store,
    pub settings: Option<Box<crate::settings::Editor>>,
    pub measure_color: egui::Color32,
    pub measure_width: f32,
    pub ink_style: ink::Style,
    pub(crate) roi: Arc<roi_job::Queue>,
    pub roi_log: Vec<measuring::RoiTiming>,
    pub roi_decodes: u64,
    /// Raw frame source of the ROI jobs: held frame, cache, decode.
    pub roi_sources: [u64; 3],
    /// Temporary pen strokes (by pane id) and the stroke in progress: (pane, last point).
    ink: HashMap<u64, ink::Ink>,
    inking: Option<(u64, (f64, f64))>,
    /// Corner text: the obstacles of label placement (logical units).
    pub label_obstacles: HashMap<u64, Vec<egui::Rect>>,
    /// The acquisition lines last drawn in the pane (the test compares the text with the image).
    pub technical_drawn: HashMap<u64, Vec<String>>,
    label_cache: RefCell<HashMap<u64, measuring::LabelCache>>,
    /// How many times the layout was recomputed.
    pub label_layouts: Cell<u64>,
    selected_measure: Option<u64>,
    hover_label: Option<(u64, u64)>,
    /// Number of ROI jobs queued (measurement).
    pub roi_submitted: u64,
    /// TEST: while set, ROI results are held back.
    pub hold_roi: Option<Vec<roi_job::Done>>,
    pub link: Link,
    saved_looks: HashMap<usize, Look>,
    pub picker: Option<ui::Picker>,
    /// Buttons (split screen, tile slices): whether the picker may reopen on hover, and where the
    /// button is on screen. The picker does not reopen until the pointer has left the button.
    pub picker_armed: [bool; 2],
    pub picker_button: [egui::Rect; 2],
    /// The series card being dragged.
    pub series_drag: Option<usize>,
    /// The splitter being dragged: (is it a column, index, starting px).
    pub divider: Option<(bool, usize, f64)>,
    pub seq: u64,
    pub tool: Tool,
    pub box_armed: bool,
    /// Free rotation is armed (C++ `FineRotate`; it turns off after one drag).
    pub fine_armed: bool,
    pub manual: ManualWindow,
    /// Position of the window before it was maximised; when `Some`, it is stored at shutdown.
    pub place: Option<crate::winpos::Place>,
    /// The window was moved or resized. The position is read once the events have settled: when
    /// maximising, the new size is reported first and the maximised state after it.
    place_dirty: bool,
    /// The window waiting underneath the close question (Settings, export, numeric W/L): "No"
    /// brings it back.
    under: Option<Dialog>,
    /// Series selected in the list with Ctrl / Shift (stack id); a plain click and Esc clear the
    /// selection.
    pub picks: Vec<usize>,
    pub pick_from: Option<usize>,
    /// Series list: 0 large preview, 1 compact, 2 text.
    pub series_view: u8,
    /// A single file was opened: when the scan ends, the patient and series of that image come to
    /// the front.
    pub(super) wanted_file: Option<PathBuf>,
    /// Why the wanted file is not shown.
    pub(super) wanted_refusal: Option<String>,
    /// The open DICOM information text (the image at the time it was opened).
    pub info_text: String,
    /// Outcome of the last copy, without the content.
    pub info_note: &'static str,
    pub export_form: Option<ExportForm>,
    /// Only during the PNG capture pass: the allow-listed layers.
    pub export_layers: Option<ExportLayers>,
    pub export_job: Option<exporting::ExportJob>,
    /// A Settings preview is active, and the smoothing choices from before the preview.
    previewing: bool,
    sharp_before: Option<SharpBefore>,
    png_pending: Option<crate::saving::Pending>,
    /// The image being read back from the GPU (only one at a time, whichever window it comes from).
    pub(crate) png_shot: Option<Box<crate::saving::Shot>>,
    /// Last export folders (PNG, DICOM); for the session only.
    save_folder: [Option<String>; 2],
    /// Number of completed exports (test).
    pub export_done: u64,
    /// Free rotation in progress: pane, total angle, last vector, starting angle.
    fine_drag: Option<FineDrag>,
    /// The pane where Area Zoom is being prepared.
    box_pane: u64,
    pub smooth: bool,
    drag: Option<Drag>,
    /// egui's deferred repaint request (tooltip delay and the like).
    pub(crate) repaint_at: Option<Instant>,
    modifiers: ModifiersState,
    pub cursor: (f64, f64),
    /// Text boxes over the image (physical px).
    pub overlays: Vec<Rect>,
    /// The buttons of the last pass (name, position in points); read only by the test click.
    pub hits: Vec<(&'static str, egui::Rect)>,
    pub dialog: Option<Dialog>,
    pub status: String,
    pub times: Times,
    pub failures: Vec<String>,
    pub adapter_attempts: Vec<String>,
    pub physical_decodes: u64,
    /// The same total, split by who waited for it (measurement).
    pub decode_counts: engine::DecodeCounts,
    pub accepted: u64,
    pub rejected: u64,
    pub peak_reserved: u64,
    /// Cine measurement: total bytes read by the engine and peak queue depth (since the last
    /// publish).
    pub bytes_read: u64,
    pub peak_queue_depth: usize,
    pub smoke: Option<Smoke>,
    pub bench: Option<Bench>,
    pub local: Option<LocalCheck>,
    pub mpr_check: Option<crate::mpr::check::MprCheck>,
    pub mpr_life: Option<crate::mpr::life::Life>,
    pub mpr_latency: Option<crate::mpr::latency::Latency>,
    pub mpr_budget: Option<crate::mpr::budget_run::BudgetRun>,
    pub slab_check: Option<crate::slab::check::SlabCheck>,
    slab_latency: Option<crate::slab::latency::Latency>,
    slab_life: Option<crate::slab::life::SlabLife>,
    mpr_layout: Option<crate::mpr::layout_check::LayoutCheck>,
    pub grid_check: Option<GridCheck>,
    /// TEST: while `Some`, every accepted result is recorded.
    pub accept_log: Option<Vec<Accepted>>,
    /// TEST: while `Some`, thumbnail results are held here.
    pub hold_thumbs: Option<Vec<Thumb>>,
    pub gpu_uploads: u64,
    pub gpu_draws: u64,
    pub gpu_stats: Option<lean_gpu::CacheStats>,
    /// Number of results that fell back to the CPU because the GPU path was not enough.
    pub cpu_fallbacks: u64,
    pub trace: Trace,
    /// Request sequence number of the last presented frame.
    pub presented_seq: u64,
    /// Diagnostics: number of main window paints.
    pub main_draws: u64,
    /// 12H.2: what the main window did, in numbers.
    pub probe: crate::probe::Probe,
    /// 12H.2: the main window is created hidden and shown with its first finished frame. Until
    /// then this is the moment by which it is shown whatever happened.
    reveal_by: Option<Instant>,
    /// 12H.2: the font could not be read; the window does not wait for it.
    font_failed: bool,
    /// 12H.2: the program itself asked for the next frame. Windows also asks, when a part of the
    /// window comes back onto the screen.
    asked: std::cell::Cell<bool>,
    /// 12H.2: the last change of place, and a frame Windows asked for meanwhile that is still owed.
    moved_at: Option<Instant>,
    exposed: bool,
    pub exit: bool,
    /// TEST: while `Some`, worker results are not applied but held here in order.
    pub hold: Option<std::collections::VecDeque<FrameResult>>,
    /// TEST: the command produced by the next interface pass.
    pub ui_act: Option<Act>,
    /// Number of presented frames whose text and pixels belong to different states.
    pub torn: u32,
    pub(crate) backoff: Backoff,
    /// No retries left; the title shows a warning.
    pub(crate) stalled: bool,
    last_state: String,
    /// Theme and scale have been set up at least once (the same theme is not set up again).
    styled: bool,
}

impl App {
    pub fn new(options: Options, proxy: EventLoopProxy<Ev>, start: Instant) -> Self {
        // Preferences are read before the window, the font and the memory manager; reading never
        // writes. The stored memory limit applies only when `--memory-mib` is not given.
        let stored = options
            .prefs_dir
            .clone()
            .map_or_else(crate::prefs::Store::memory, crate::prefs::Store::open);
        let updates = crate::update::Updates::new(options.prefs_dir.as_deref());
        let usage_due = options.first_notice && crate::usage::due(options.prefs_dir.as_deref());
        let memory_limit = options
            .memory_mib
            .or((stored.saved.memory_cap != 0).then_some(stored.saved.memory_cap));
        let manager = crate::memory::manager(
            memory_limit,
            Arc::new(lean_platform_windows::WindowsMemoryProvider::new()),
        );
        let volumes = Arc::new(std::sync::OnceLock::new());
        let sampler = crate::memory::sampler(manager.clone(), volumes.clone());
        let queue = Arc::new(Queue::new());
        let jobs: Arc<Latest<Job>> = Arc::new(Latest::new());
        let opener = {
            let (jobs, manager, proxy) = (jobs.clone(), manager.clone(), proxy.clone());
            std::thread::Builder::new()
                .name("viewer-scan".into())
                .spawn(move || {
                    open::run(&jobs, &manager, |e| {
                        let _ = proxy.send_event(Ev::Open(Box::new(e)));
                    });
                })
                .ok()
        };
        let (trash, retired) = channel::<Arc<Study>>();
        let janitor = std::thread::Builder::new()
            .name("viewer-janitor".into())
            .spawn(move || retired.into_iter().for_each(drop))
            .ok();
        let recursive = options.recursive;
        let irregular_mpr = options.irregular_mpr;
        let (gpu_tx, gpu_rx) = channel();
        let trace = if options.bench.is_some() {
            Trace::on(start)
        } else {
            Trace::default()
        };
        let roi = Arc::new(roi_job::Queue::default());
        let reclaim = Arc::new(std::sync::OnceLock::new());
        let worker = Worker {
            reclaim: reclaim.clone(),
            roi: roi.clone(),
            trace: trace.clone(),
            manager: manager.clone(),
            path: options.pixels,
            queue: queue.clone(),
            gpu: gpu_rx,
        };
        let publish = proxy.clone();
        let worker = std::thread::Builder::new()
            .name("viewer-render".into())
            .spawn(move || {
                worker.run(|r| {
                    let _ = publish.send_event(match r {
                        Published::Frame(r) => Ev::Frame(r),
                        Published::Thumb(t) => Ev::Thumb(Box::new(t)),
                        Published::Roi(d) => Ev::Roi(d),
                    });
                })
            })
            .ok();
        let font = proxy.clone();
        let _ = std::thread::Builder::new()
            .name("viewer-font".into())
            .spawn(move || {
                // The Windows system font is read at run time; no font is embedded in the package.
                let root = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
                let path = std::path::Path::new(&root)
                    .join("Fonts")
                    .join("segoeui.ttf");
                let _ = font.send_event(Ev::Font(
                    std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display())),
                ));
            });
        let smoke = options.smoke.is_some().then(Smoke::new);
        let probing = options.window_report.is_some();
        let bench = options
            .bench
            .is_some()
            .then(|| Bench::new(&options.scenario, proxy.clone()));
        let local = options
            .local_smoke
            .is_some()
            .then(|| LocalCheck::new(&options.fixture));
        let grid_check = options.grid_smoke.is_some().then(|| {
            let mut check = GridCheck::new(options.grid_bench, options.grid_show.clone());
            check.nav = options.nav;
            check.measure = options.measure;
            check.measure_bench = options.measure_bench;
            check.rle = options.rle;
            check.jpeg = options.jpeg_ll;
            check.jpeg50 = options.jpeg50;
            check.cine = options.cine;
            check.cine_bench = options.cine_bench;
            check.color = options.color;
            check.color_bench = options.color_bench;
            check.codec = options.codec;
            check.codec_bench = options.codec_bench;
            check.stream = options.stream.clone();
            check.enhanced = options.enhanced;
            check
        });
        let mpr_check = if options.mpr_smoke.is_some() && options.tabs_smoke {
            Some(crate::mpr::check::MprCheck::tabs(options.mpr_shots.clone()))
        } else if let (Some(_), Some(dir)) = (&options.mpr_smoke, &options.stream) {
            Some(crate::mpr::check::MprCheck::streams(
                options.mpr_shots.clone(),
                dir.clone(),
            ))
        } else if options.mpr_smoke.is_some() && options.save_smoke {
            Some(crate::mpr::check::MprCheck::saves(
                options.mpr_shots.clone(),
            ))
        } else if options.mpr_smoke.is_some() && options.sheet_smoke {
            Some(crate::mpr::check::MprCheck::sheets(
                options.mpr_shots.clone(),
            ))
        } else if options.mpr_smoke.is_some() && options.clip_smoke {
            Some(crate::mpr::check::MprCheck::clips(
                options.mpr_shots.clone(),
            ))
        } else if options.mpr_smoke.is_some() && options.tissue_smoke {
            Some(crate::mpr::check::MprCheck::tissue(
                options.mpr_shots.clone(),
            ))
        } else if options.mpr_smoke.is_some() && options.daily_smoke {
            Some(crate::mpr::check::MprCheck::daily(
                options.mpr_shots.clone(),
            ))
        } else if options.mpr_smoke.is_some() && options.study_smoke {
            Some(crate::mpr::check::MprCheck::studies(
                options.mpr_shots.clone(),
            ))
        } else if options.mpr_smoke.is_some() && options.irregular_smoke {
            Some(crate::mpr::check::MprCheck::irregular(
                options.mpr_shots.clone(),
            ))
        } else if options.mpr_smoke.is_some() {
            Some(crate::mpr::check::MprCheck::new(options.mpr_shots.clone()))
        } else if options.mpr_show {
            Some(crate::mpr::check::MprCheck::show())
        } else {
            None
        };
        let slab_engine = options.slab_engine;
        let slab_check = if let Some(run) = options.endo_run {
            Some(crate::slab::check::SlabCheck::endo(
                run,
                options.volume_size,
                options.slab_shots.clone(),
            ))
        } else if let Some(run) = options.vessel_run {
            Some(crate::slab::check::SlabCheck::vessel(
                run,
                options.volume_size,
                options.slab_shots.clone(),
            ))
        } else if let Some(run) = options.volumetry_run {
            Some(crate::slab::check::SlabCheck::volumetry(
                run,
                options.volume_size,
                options.slab_shots.clone(),
            ))
        } else if let Some(run) = options.cinematic_run {
            let (side, slices) = options.volume_size;
            Some(crate::slab::check::SlabCheck::cinematic(
                run,
                side,
                slices,
                options.slab_shots.clone(),
            ))
        } else if let Some(run) = options.volume_run {
            let (side, slices) = options.volume_size;
            crate::fixture::SKELETON.store(options.skeleton, std::sync::atomic::Ordering::Relaxed);
            Some(crate::slab::check::SlabCheck::volume(
                run,
                side,
                slices,
                options.slab_shots.clone(),
            ))
        } else if options.slab_smoke.is_some() {
            Some(crate::slab::check::SlabCheck::new(
                options.slab_shots.clone(),
            ))
        } else {
            options.slab_show.then(crate::slab::check::SlabCheck::show)
        };
        // The reference entry is the 3D page; the slab harnesses start on the slab pages.
        let volume_3d = options.volume_run == Some(crate::slab::check3d::VolumeRun::BenchVolume);
        let ray_surface = options.volume_run == Some(crate::slab::check3d::VolumeRun::BenchRay);
        let volume_surface = options.volume_surface;
        let bone_look = options.bone_look;
        let enter_3d = options.volume_run.is_some()
            || options.cinematic_run.is_some()
            || options.vessel_run.is_some()
            || options.volumetry_run.is_some()
            || options.endo_run.is_some()
            || options.slab_smoke.is_none()
                && options.slab_latency.is_none()
                && options.slab_life.is_none();
        let slab_latency = options
            .slab_latency
            .clone()
            .map(|out| crate::slab::latency::Latency::new(out, options.mpr_series));
        let slab_life = options.slab_life.clone().map(|out| {
            crate::slab::life::SlabLife::new(
                out,
                options.mpr_series,
                options.slab_life_only.clone(),
            )
        });
        let mpr_layout = options
            .mpr_layout
            .clone()
            .map(crate::mpr::layout_check::LayoutCheck::new);
        let mpr_latency = options.mpr_latency.clone().map(|out| {
            crate::mpr::latency::Latency::new(out, options.mpr_series, options.mpr_prescroll)
        });
        let mpr_budget = options.mpr_budget.clone().map(|out| {
            crate::mpr::budget_run::BudgetRun::new(out, options.mpr_series, options.mpr_prescroll)
        });
        let mpr_life = options.mpr_life.clone().map(|s| {
            let dir = options
                .mpr_life_dir
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("lean-mpr-life"));
            crate::mpr::life::Life::new(s, dir, options.mpr_cycles)
        });
        let mut app = Self {
            mpr_life,
            mpr_latency,
            mpr_budget,
            mpr_layout,
            mpr_check,
            slab_check,
            slab_latency,
            slab_life,
            grid_check,
            accept_log: None,
            hold_thumbs: None,
            gpu_uploads: 0,
            gpu_draws: 0,
            gpu_stats: None,
            cpu_fallbacks: 0,
            local,
            options,
            proxy,
            start,
            window: None,
            ctx: egui::Context::default(),
            egui_state: None,
            presenter: None,
            gpu_instance: None,
            mpr: crate::mpr::Hub::with_irregular(irregular_mpr),
            slab: {
                let mut hub = crate::slab::Hub::with_policy(slab_engine);
                hub.enter_3d = enter_3d;
                hub.volume_3d = volume_3d;
                hub.ray_surface = ray_surface;
                hub.surface = volume_surface;
                hub.bone_look = bone_look;
                hub
            },
            cinematic: Default::default(),
            vessel: Default::default(),
            volumetry: Default::default(),
            endo: Default::default(),
            slab_click: Default::default(),
            reclaim,
            volumes,
            _sampler: sampler,
            manager,
            queue,
            jobs,
            opener,
            trash: Some(trash),
            janitor,
            scan_generation: 0,
            scanning: None,
            tabs: Vec::new(),
            tab: None,
            next_part: 0,
            use_clock: 0,
            scan_roots: Vec::new(),
            root_studies: HashMap::new(),
            closed_roots: Vec::new(),
            reopening: None,
            folded: HashSet::new(),
            picked: None,
            recursive_default: recursive,
            notice: String::new(),
            path_text: String::new(),
            shell: crate::shell::Backend::System,
            browse: None,
            recursive,
            overlay: true,
            diagnostics: false,
            dropped: Vec::new(),
            thumbs: HashMap::new(),
            wanted_thumbs: Vec::new(),
            thumb_clock: 0,
            thumbs_made: 0,
            gpu_tx,
            worker,
            fonts_ready: false,
            font: None,
            recoveries: 0,
            study: None,
            study_gen: 0,
            panes: vec![Pane::new(1)],
            grid: (1, 1),
            active: 0,
            next_pane: 1,
            col_shares: None,
            row_shares: None,
            maximized: None,
            saved_views: Vec::new(),
            double: DoubleClick::default(),
            measures: Store::default(),
            drafts: Vec::new(),
            held: None,
            moving: None,
            right_tool: Tool::Window,
            right_spent: HashSet::new(),
            return_to_scroll: true,
            cine: crate::cine::Cine::new(crate::cine::DEFAULT_FPS),
            phase_cine: None,
            click_length: false,
            plan_order: true,
            series_width: 0,
            profile: stored.saved.default_profile,
            toolbar: Default::default(),
            mouse: Default::default(),
            overlay_set: Default::default(),
            default_layout: (1, 1),
            favorites: Vec::new(),
            mpr_look: Default::default(),
            surface: lean_volume::dvr::Surface::Bone,
            series_hidden: false,
            memory_limit,
            last_measure: Kind::Length,
            keys: Default::default(),
            prefs: stored,
            settings: None,
            measure_color: crate::prefs::Settings::default().measure_color(),
            measure_width: crate::prefs::Settings::default().measure_width(),
            ink_style: ink::Style::of(&crate::prefs::Settings::default()),
            roi,
            roi_log: Vec::new(),
            roi_decodes: 0,
            roi_sources: [0; 3],
            ink: HashMap::new(),
            inking: None,
            label_obstacles: HashMap::new(),
            sheet: None,
            sheet_paged: true,
            sheet_size: (3, 3),
            branches: HashSet::new(),
            before_tap: None,
            scrub: None,
            clip_wait: None,
            last_tap: None,
            plan_drag: None,
            technical_drawn: HashMap::new(),
            label_cache: RefCell::default(),
            label_layouts: Cell::new(0),
            selected_measure: None,
            hover_label: None,
            roi_submitted: 0,
            hold_roi: None,
            link: Link::default(),
            saved_looks: HashMap::new(),
            picker: None,
            picker_armed: [true; 2],
            picker_button: [egui::Rect::NOTHING; 2],
            series_drag: None,
            divider: None,
            seq: 0,
            tool: Tool::Scroll,
            box_armed: false,
            fine_armed: false,
            manual: ManualWindow::default(),
            place: None,
            place_dirty: false,
            under: None,
            updates,
            picks: Vec::new(),
            pick_from: None,
            series_view: 0,
            wanted_file: None,
            wanted_refusal: None,
            info_text: String::new(),
            info_note: "",
            export_form: None,
            export_layers: None,
            export_job: None,
            png_pending: None,
            previewing: false,
            sharp_before: None,
            png_shot: None,
            save_folder: [None, None],
            export_done: 0,
            fine_drag: None,
            box_pane: 0,
            smooth: true,
            drag: None,
            repaint_at: None,
            modifiers: ModifiersState::empty(),
            cursor: (0.0, 0.0),
            overlays: Vec::new(),
            hits: Vec::new(),
            dialog: usage_due.then_some(Dialog::Usage),
            status: "Preparing the graphics device…".into(),
            times: Times::default(),
            failures: Vec::new(),
            adapter_attempts: Vec::new(),
            physical_decodes: 0,
            decode_counts: engine::DecodeCounts::default(),
            accepted: 0,
            rejected: 0,
            peak_reserved: 0,
            bytes_read: 0,
            peak_queue_depth: 0,
            smoke,
            bench,
            trace,
            presented_seq: 0,
            main_draws: 0,
            probe: crate::probe::Probe::new(probing),
            reveal_by: None,
            font_failed: false,
            asked: std::cell::Cell::new(false),
            moved_at: None,
            exposed: false,
            exit: false,
            hold: None,
            ui_act: None,
            torn: 0,
            backoff: Backoff::default(),
            stalled: false,
            last_state: String::new(),
            styled: false,
        };
        let saved = app.prefs.saved.clone();
        app.apply_prefs(&saved);
        app
    }

    /// Applies stored or newly saved preferences to every window. Images, measurements and the
    /// window values of other panes do not change; a pane that uses a deleted preset keeps its
    /// numeric W/L and switches to "Custom".
    pub fn apply_prefs(&mut self, p: &crate::prefs::Prefs) {
        // If the session's profile was deleted, fall back to the default profile.
        if !p.has(self.profile) {
            self.profile = p.default_profile;
        }
        // A presentation permutation only; no rescan, decode or volume build.
        self.plan_order = p.plan_order;
        crate::presets::set_user(p.presets.clone());
        for pane in &mut self.panes {
            if let PresetRef::User(_) = pane.look.preset
                && presets::window(pane.look.preset) != Some(pane.look.window_level)
            {
                pane.look.preset = PresetRef::Manual;
            }
        }
        let settings = p.profile(self.profile).s.clone();
        self.apply_settings(&settings);
    }

    /// Applies the appearance and interaction preferences of a profile (saving, switching profiles
    /// and the Settings preview all take this path). It does not touch the study, pane, series,
    /// slice, window values, zoom or measurements, and starts no decode or volume work. The default
    /// screen layout applies only to studies opened afterwards.
    pub fn apply_settings(&mut self, p: &crate::prefs::Settings) {
        let look = (crate::theme::current().name, crate::theme::scale());
        if look != (p.theme, p.scale) || !self.styled {
            crate::theme::select(p.theme);
            crate::theme::set_scale(p.scale);
            crate::theme::install(&self.ctx);
            self.mpr.restyle();
            self.slab.restyle();
            self.cinematic.restyle();
            self.vessel.restyle();
            self.volumetry.restyle();
            self.endo.restyle();
            self.styled = true;
        }
        self.keys = p.keys.clone();
        if self.right_tool != p.right_tool {
            self.right_tool = p.right_tool;
            self.right_spent.clear();
        }
        self.click_length = p.click_length;
        self.return_to_scroll = p.return_to_scroll;
        self.cine.set_fps(p.cine_fps);
        self.series_width = p.series_width;
        self.series_view = p.series_view;
        self.measure_color = p.measure_color();
        self.measure_width = p.measure_width();
        self.ink_style = crate::app::ink::Style::of(p);
        crate::mpr::paint::set_hand(crate::mpr::paint::Hand {
            click_length: p.click_length,
            back: p.return_to_scroll,
            // The default red is the color of a guide line in the MPR; yellow is used there.
            color: if p.measure_color == 0 {
                egui::Color32::from_rgb(255, 214, 90)
            } else {
                p.measure_color()
            },
            width: p.measure_width(),
        });
        self.mpr.repaint();
        if crate::pane::set_smooth(p.smooth) {
            // C++: when a setting is saved it is applied to all open panes.
            self.smooth_changed(p.smooth);
        }
        self.toolbar = p.toolbar.clone();
        self.mouse = p.mouse;
        let m = p.mouse;
        input::gains::set(
            [m.window, m.zoom, m.scroll, m.wheel_zoom, m.orbit],
            m.wheel_reverse,
        );
        self.overlay_set = p.overlay;
        self.default_layout = p.layout;
        self.favorites = p.favorites.clone();
        if self.mpr_look != p.mpr {
            self.mpr_look = p.mpr;
            crate::mpr::set_look(p.mpr);
            self.mpr.repaint();
        }
        self.surface = p.surface;
        self.slab.default_surface = p.surface;
        self.redraw();
    }

    /// The settings in effect for the session right now: the active profile plus session changes
    /// (right-button assignment, cine speed, panel width).
    pub fn session_settings(&self) -> crate::prefs::Settings {
        let mut s = self.prefs.saved.profile(self.profile).s.clone();
        s.right_tool = self.right_tool;
        s.click_length = self.click_length;
        s.return_to_scroll = self.return_to_scroll;
        s.cine_fps = self.cine.fps();
        s.series_width = self.series_width;
        s.series_view = self.series_view;
        s
    }

    /// Switches to a workspace profile. Writes nothing to disk; the open patient, series, slice,
    /// window values, zoom and measurements stay exactly as they are. Unsaved session choices are
    /// dropped.
    pub fn switch_profile(&mut self, id: u32) {
        if self.settings.is_some() || !self.prefs.saved.has(id) {
            return;
        }
        let profile = self.prefs.saved.profile(id).clone();
        // A drag in progress ends; a half-drawn measurement is dropped only when the click mode
        // changes (a two-click length draft cannot be completed in drag mode). Finished
        // measurements, the view and the study are not touched.
        if profile.s.click_length == self.click_length {
            self.drag = None;
            self.double.forget();
        } else {
            self.cancel_gestures();
        }
        self.profile = id;
        self.apply_settings(&profile.s);
        self.status = format!("Workspace profile: {}", profile.name);
    }

    pub fn profile_name(&self) -> &str {
        &self.prefs.saved.profile(self.profile).name
    }

    /// Settings opens: gestures in progress end without changing a value, and the active pane is
    /// kept.
    fn open_settings(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        self.cancel_gestures();
        self.box_armed = false;
        let mut draft = self.prefs.saved.clone();
        // Mouse and measurement choices changed during the session go into the draft: Save makes
        // them permanent.
        let before = self.session_settings();
        draft.profile_mut(self.profile).s = before.clone();
        // The requested window (being dragged, or chosen by preset) comes first; otherwise that of
        // the drawn image.
        let current = self.panes.get(self.active).and_then(|p| {
            p.look
                .window_level
                .or_else(|| p.shown.as_ref().map(|s| s.window))
        });
        let mut editor = crate::settings::Editor::new(draft, current, self.profile);
        editor.before = Some((self.profile, before));
        editor.upgrade = self.prefs.upgrades();
        self.settings = Some(Box::new(editor));
        self.dialog = Some(Dialog::Settings);
    }

    /// While Settings is open, the active profile of the draft is previewed live. Only appearance
    /// and interaction are applied; the preset library, the plane order and the file do not change
    /// until Save. With no change, no work is done (no repaint is produced while idle).
    pub fn preview_settings(&mut self) {
        self.previewing = true;
        self.preview();
        self.previewing = false;
    }

    /// The new smoothing default. The preview keeps the panes' own choices: when the default
    /// returns to its old value (Cancel or undo), the choices return too. Other tabs change only
    /// after saving.
    fn smooth_changed(&mut self, smooth: bool) {
        if self.previewing && self.sharp_before.is_none() {
            self.sharp_before = Some(SharpBefore {
                smooth: !smooth,
                tab: self.tab,
                panes: self.panes.iter().map(|p| (p.id, p.look.sharp)).collect(),
                looks: (self.saved_looks.iter())
                    .map(|(k, l)| (*k, l.sharp))
                    .collect(),
            });
        }
        for pane in &mut self.panes {
            pane.look.sharp = !smooth;
        }
        for look in self.saved_looks.values_mut() {
            look.sharp = !smooth;
        }
        match &self.sharp_before {
            Some(b) if b.smooth == smooth && b.tab == self.tab => {
                for (id, sharp) in &b.panes {
                    if let Some(p) = self.panes.iter_mut().find(|p| p.id == *id) {
                        p.look.sharp = *sharp;
                    }
                }
                for (k, sharp) in &b.looks {
                    if let Some(l) = self.saved_looks.get_mut(k) {
                        l.sharp = *sharp;
                    }
                }
            }
            Some(_) => {}
            None => self.sharpen_tabs(!smooth),
        }
    }

    fn preview(&mut self) {
        let Some(e) = self.settings.as_ref() else {
            return;
        };
        let want = e.draft.profile(e.profile).s.clone();
        if e.previewed.as_ref() == Some(&want) {
            return;
        }
        self.apply_settings(&want);
        if let Some(e) = self.settings.as_mut() {
            e.previewed = Some(want);
        }
    }

    /// Cancel, Esc and ×: the preview is undone completely (profile, theme, scale, toolbar,
    /// mouse…).
    fn cancel_settings(&mut self) {
        let Some(e) = self.settings.take() else {
            return;
        };
        if let Some((profile, settings)) = e.before {
            // After "Load settings from disk" the profile may no longer be in the file: fall back
            // to the start-up profile.
            self.profile = if self.prefs.saved.has(profile) {
                profile
            } else {
                self.prefs.saved.default_profile
            };
            self.previewing = true;
            self.apply_settings(&settings);
            self.previewing = false;
        }
        self.sharp_before = None;
    }

    /// The series panel width is stored once when the drag ends. Only this field is written over
    /// the settings saved on disk; unsaved session choices are not mixed in. If the file was not
    /// read cleanly or another window changed it, nothing is written (the existing conflict
    /// protection); the width stays for the session and becomes permanent with Save in Settings.
    fn keep_series_width(&mut self, width: u16) {
        self.series_width = width;
        self.keep_panel(
            "The panel width applies to this session; select Save in Settings to keep it.",
        );
    }

    fn keep_series_view(&mut self, view: u8) {
        self.series_view = view.min(2);
        self.keep_panel(
            "The list view applies to this session; select Save in Settings to keep it.",
        );
    }

    /// The width and view of the series panel are stored without opening Settings (as in the C++
    /// program).
    fn keep_panel(&mut self, refused: &str) {
        use crate::prefs::Status;
        let (width, view) = (self.series_width, self.series_view);
        let was = &self.prefs.saved.profile(self.profile).s;
        if (was.series_width, was.series_view) == (width, view) {
            return;
        }
        let clean = match &self.prefs.status {
            Status::Loaded(notes) => notes.is_empty(),
            Status::Missing | Status::Memory => true,
            _ => false,
        };
        let mut next = self.prefs.saved.clone();
        let s = &mut next.profile_mut(self.profile).s;
        (s.series_width, s.series_view) = (width, view);
        if !clean || self.prefs.save(&next).is_err() {
            self.status = refused.into();
        }
    }

    /// `stay`: "Apply" (save and keep the window open).
    /// The folder where the window position is stored: in a normal run and when preferences are
    /// enabled.
    fn window_dir(&self) -> Option<&std::path::Path> {
        (self.options.remember_window && self.prefs.saved.window_memory)
            .then_some(self.options.prefs_dir.as_deref())
            .flatten()
    }

    /// The window was moved or resized: the position is tracked except while maximised or
    /// minimised.
    fn track_window(&mut self) {
        let Some(w) = &self.window else { return };
        if w.is_minimized() == Some(true) || w.fullscreen().is_some() {
            return;
        }
        let size = w.inner_size();
        let maximized = w.is_maximized();
        match (&mut self.place, w.outer_position()) {
            (Some(p), _) if maximized => p.maximized = true,
            (_, Ok(at)) if size.width > 0 && size.height > 0 => {
                self.place = Some(crate::winpos::Place {
                    x: at.x,
                    y: at.y,
                    w: size.width,
                    h: size.height,
                    maximized,
                });
            }
            _ => {}
        }
    }

    /// Once at shutdown (after the event loop).
    pub fn remember_window(&self) {
        if let (Some(dir), Some(place)) = (self.window_dir(), self.place) {
            crate::winpos::save(dir, place);
        }
        let open = self
            .volumetry
            .window
            .as_ref()
            .and_then(|w| w.state.as_ref());
        let plan = open.map(|s| &s.plan).or(self.volumetry.plan.as_ref());
        if let (Some(dir), Some(plan)) = (self.window_dir(), plan) {
            crate::winpos::save_volumetry(dir, plan);
        }
    }

    fn save_settings(&mut self, stay: bool) {
        let Some(editor) = self.settings.as_mut() else {
            return;
        };
        if let Err(e) = editor.check() {
            editor.error = Some(e);
            return;
        }
        let draft = editor.draft.clone();
        let profile = editor.profile;
        // When imported settings are saved, the current file is backed up first.
        match self.prefs.save_with(&draft, editor.imported) {
            Ok(on_disk) => {
                self.profile = profile;
                self.apply_prefs(&draft);
                if let Some(b) = self.sharp_before.take()
                    && b.smooth != crate::pane::smooth()
                {
                    self.sharpen_tabs(b.smooth);
                }
                let text = if on_disk {
                    "Settings saved."
                } else {
                    "Settings applied to this session (not written to disk)."
                };
                if stay {
                    let before = self.session_settings();
                    if let Some(e) = self.settings.as_mut() {
                        e.saved(draft, (profile, before), text);
                    }
                } else {
                    self.settings = None;
                    self.dialog = None;
                }
                self.status = text.into();
            }
            Err(e) => {
                editor.conflict = e.contains("another LeanDicom");
                editor.error = Some(e);
            }
        }
    }

    pub fn ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    /// Snapshot of managed memory (Settings › Performance; read only on request).
    pub fn manager_snapshot(&self) -> lean_resources::ResourceSnapshot {
        self.manager.snapshot()
    }

    pub fn fonts_ready(&self) -> bool {
        self.fonts_ready
    }

    pub fn presents(&self) -> u64 {
        self.presenter.as_ref().map_or(0, |p| p.counters.presents)
    }

    /// EXPERIMENT: which layers are drawn when presenting a static image.
    pub fn layers(&mut self, ui: bool, image: bool) {
        if let Some(p) = &mut self.presenter {
            (p.draw_ui, p.draw_image) = (ui, image);
        }
    }

    /// EXPERIMENT: rewrite the same CPU frame to the texture on every present.
    pub fn reupload(&mut self, again: bool) {
        if let Some(p) = &mut self.presenter {
            p.reupload = again;
        }
    }

    pub fn redraw(&self) {
        if let Some(w) = &self.window {
            self.asked.set(true);
            w.request_redraw();
        }
    }

    /// 12H.2: Windows asks for a frame when a part of the window returns from beyond the edge of
    /// the screen. While the window is being moved that frame is not drawn at once: drawing waits
    /// for the display and holds the hand that moves the window. A surface that keeps its picture
    /// loses nothing by it, and one frame follows when the movement rests.
    fn moving_exposure(&self) -> bool {
        !self.asked.get()
            && self.times.first_present.is_some()
            && self.moved_at.is_some_and(|t| t.elapsed() < MOVING)
            && self.presenter.as_ref().is_some_and(Presenter::keeps_frame)
    }

    /// 12H.2: the counters of the main window at this moment.
    pub fn counts(&self) -> crate::probe::Counts {
        let p = &self.probe;
        let shown = self.presenter.as_ref().map(|p| p.counters);
        crate::probe::Counts {
            moved: p.moved,
            resized: p.resized,
            scaled: p.scaled,
            waits: p.waits,
            redraws: p.redraws,
            put_off: p.put_off,
            draws: self.main_draws,
            presents: shown.map_or(0, |c| c.presents),
            configures: shown.map_or(0, |c| c.configures),
            uploads: shown.map_or(0, |c| c.cpu_uploads) + self.gpu_uploads,
            ui_texture_bytes: shown.map_or(0, |c| c.ui_texture_bytes),
            decodes: self.physical_decodes,
            bytes_read: self.bytes_read,
            present_us: p.present_us,
            present_max_us: p.present_max_us,
            event_max_us: p.event_max_us,
        }
    }

    /// 12H.2: the counters are kept under a name (only with `--window-report`).
    pub fn mark(&mut self, name: &'static str) {
        if !self.probe.on {
            return;
        }
        let size = self
            .window
            .as_ref()
            .map_or((0, 0), |w| w.inner_size().into());
        let (ms, counts) = (self.ms(), self.counts());
        self.probe.mark(ms, name, size, counts);
    }

    /// 12H.2: the report of `--window-report`.
    pub fn window_report(&mut self) -> String {
        self.mark("cikis");
        let t = self.times;
        let times = [
            ("window", t.window),
            ("font", t.font),
            ("surface", t.surface),
            ("device", t.device),
            ("gpu_ready", t.gpu_ready),
            ("first_layout", t.first_layout),
            ("first_present", t.first_present),
            ("shown", t.shown),
            ("study_ready", t.study_ready),
            ("first_image", t.first_image),
        ];
        let window = self.window.as_ref();
        let facts = [
            (
                "backend",
                self.presenter
                    .as_ref()
                    .map_or("null".into(), |p| format!("\"{}\"", p.info.backend)),
            ),
            (
                "scale",
                window.map_or("null".into(), |w| format!("{:.2}", w.scale_factor())),
            ),
            (
                "maximized",
                window.map_or("null".into(), |w| w.is_maximized().to_string()),
            ),
            ("failures", self.failures.len().to_string()),
        ];
        crate::probe::report(&times, &facts, &self.probe.marks)
    }

    /// Diagnostics: drops the projection service and its accelerator sessions, keeping the cache.
    pub(crate) fn release_slab_compute(&mut self) {
        let gpu = self.slab.gpu();
        self.slab.set_gpu(gpu);
    }

    /// Reservations for GPU resources (textures, transfer and projection pools).
    pub fn gpu_reserved(&self) -> u64 {
        self.manager.snapshot().by_class[lean_resources::ResourceClass::GpuTransfer as usize]
            .as_bytes()
    }

    /// Remaining reservation per class (only those above zero): the shutdown report shows the
    /// owner.
    pub fn reserved_by_class(&self) -> Vec<(String, u64)> {
        let snapshot = self.manager.snapshot();
        lean_resources::ResourceClass::ALL
            .iter()
            .zip(snapshot.by_class)
            .filter(|(_, b)| b.as_bytes() > 0)
            .map(|(c, b)| (format!("{c:?}"), b.as_bytes()))
            .collect()
    }

    pub fn reserved(&self) -> u64 {
        self.manager.snapshot().reserved.as_bytes()
    }

    /// Closes the queue, waits for the worker and drops the presentation (called after the event
    /// loop has ended).
    pub fn shutdown(&mut self) {
        self.cancel_scan();
        self.jobs.close();
        if let Some(h) = self.opener.take()
            && h.join().is_err()
        {
            self.failures.push("the scan worker panicked".into());
        }
        self.thumbs.clear();
        self.queue.close();
        if let Some(w) = self.worker.take()
            && w.join().is_err()
        {
            self.failures.push("the render worker panicked".into());
        }
        self.presenter = None;
        let study = self.study.take();
        self.retire(study);
        for tab in std::mem::take(&mut self.tabs) {
            self.retire(Some(tab.study));
        }
        self.trash = None;
        if let Some(h) = self.janitor.take() {
            let _ = h.join();
        }
        // The volumes of closed views are in the background drop queue. The event loop has ended;
        // the queue is given a bounded time to drain, and it is an error if it does not (the
        // reservation report is read after this).
        if !lean_mpr::reaper::drain(SHUTDOWN_DRAIN) {
            self.failures.push(format!(
                "shutdown: the drop queue did not drain within {} s ({} pending)",
                SHUTDOWN_DRAIN.as_secs(),
                lean_mpr::reaper::pending()
            ));
        }
    }

    /// A dropped path; all paths of the same event round are opened together in `about_to_wait`.
    pub fn drop_path(&mut self, path: PathBuf) {
        self.dropped.push(path);
    }

    pub fn open_demo(&mut self) {
        self.scan_roots.clear();
        self.open(Source::Demo);
    }

    /// A new scan; cancels the previous one. The open study stays open until the new list is
    /// applied.
    fn open(&mut self, source: Source) {
        self.cancel_scan();
        self.scan_generation += 1;
        self.reopening = None;
        let token = CancellationToken::new();
        self.scanning = Some(Scanning {
            token: token.clone(),
            discovered: 0,
            processed: 0,
        });
        self.notice.clear();
        if self.opener.is_none() {
            self.scanning = None;
            self.fail("the scan thread could not be started".into());
            return;
        }
        self.jobs.put(Job {
            generation: self.scan_generation,
            source,
            token,
        });
        self.redraw();
    }

    fn cancel_scan(&mut self) {
        if let Some(s) = self.scanning.take() {
            s.token.cancel();
            // Not applied even if its result arrives.
            self.scan_generation += 1;
        }
    }

    fn retire(&self, study: Option<Arc<Study>>) {
        if let (Some(study), Some(trash)) = (study, &self.trash) {
            let _ = trash.send(study);
        }
    }

    fn clear_thumbs(&mut self) {
        self.thumbs.clear();
        self.wanted_thumbs.clear();
        self.queue.put_idle([]);
    }

    /// All tabs close and the scan is cancelled (the counterpart of the old single-study close).
    pub fn close_study(&mut self) {
        self.cancel_scan();
        self.scan_roots.clear();
        self.tab = None;
        self.detach();
        for tab in std::mem::take(&mut self.tabs) {
            self.retire(Some(tab.study));
        }
    }

    /// The view of the active study is dropped (tabs and the scan continue). Late results are
    /// discarded by `study_gen`.
    fn detach(&mut self) {
        self.stop_cine(crate::cine::Stop::Content);
        let mut indexes: Vec<u64> = self
            .study
            .iter()
            .flat_map(|s| s.parts())
            .map(|p| p.catalog.index.uid)
            .collect();
        indexes.dedup();
        self.mpr.close_study(&indexes);
        self.slab.close_study(&indexes);
        self.cinematic.close_study(&indexes);
        self.vessel.close_study(&indexes);
        self.volumetry.close_study(&indexes);
        self.endo.close_study(&indexes);
        self.clear_study_measurements();
        self.ink_clear_all();
        self.study_gen += 1;
        let old = self.study.take();
        self.retire(old);
        self.reset_panes();
        self.clear_thumbs();
        self.status.clear();
        self.notice.clear();
        // When the study changes, the information window of the previous patient closes.
        if self.dialog == Some(Dialog::Info) {
            self.dialog = None;
        }
        self.info_text.clear();
    }

    fn open_event(&mut self, event: OpenEvent) {
        match event {
            OpenEvent::Progress {
                generation,
                discovered,
                processed,
            } => {
                if generation == self.scan_generation
                    && let Some(s) = &mut self.scanning
                    && (s.discovered, s.processed) != (discovered, processed)
                {
                    (s.discovered, s.processed) = (discovered, processed);
                    self.redraw();
                }
            }
            OpenEvent::Done { generation, result } => {
                if generation != self.scan_generation {
                    // Demo files are deleted outside the UI thread.
                    if let Ok(Some(o)) = result {
                        self.discard(o);
                    }
                    return;
                }
                self.scanning = None;
                self.scan_roots.clear();
                let kept = if self.study.is_some() {
                    "; the previous study stays open"
                } else {
                    ""
                };
                match result {
                    Err(e) => self.notice = format!("{e}{kept}"),
                    Ok(None) => self.notice = format!("Scan cancelled{kept}"),
                    Ok(Some(o)) if o.catalog.studies.iter().all(|s| s.images() == 0) => {
                        let why = o.catalog.counts.summary();
                        self.notice = if why.is_empty() {
                            format!("No DICOM images in this folder{kept}")
                        } else {
                            format!("No supported images ({why}){kept}")
                        };
                        self.discard(o);
                    }
                    Ok(Some(o)) => self.install(o),
                }
                self.redraw();
            }
        }
    }

    fn discard(&self, opened: Opened) {
        self.retire(Self::discarded(opened.catalog, opened.files));
    }

    /// Series of the open study.
    pub fn stack_count(&self) -> usize {
        self.study.as_ref().map_or(0, |s| s.stacks().len())
    }

    pub fn thumbs_pending(&self) -> bool {
        !self.wanted_thumbs.is_empty()
    }

    /// Requests thumbnails for the visible cards and their neighbors; earlier requests are dropped
    /// when the list changes.
    /// `listed`: cards under expanded headers, in list order (session position); `rows` is the
    /// visible range.
    pub fn want_thumbs(&mut self, listed: &[usize], rows: std::ops::Range<usize>) {
        let Some(study) = &self.study else { return };
        let stacks = study.stacks();
        let order = listed;
        let range = rows.start.saturating_sub(2)..(rows.end + 2).min(order.len());
        let visible: Vec<usize> = rows.clone().filter_map(|r| order.get(r).copied()).collect();
        self.thumb_clock += 1;
        let mut missing = Vec::new();
        for i in range.filter_map(|r| order.get(r).copied()) {
            match self.thumbs.get_mut(&i) {
                Some(e) => e.used = self.thumb_clock,
                None if stacks[thumb_stack(i)].displayable => missing.push(i),
                None => {}
            }
        }
        // Visible ones first, from the middle slice.
        missing.sort_by_key(|i| (!visible.contains(i), order.iter().position(|o| o == i)));
        if missing != self.wanted_thumbs {
            // In a mixed stack the middle slice may belong to another plane: the middle of the
            // card's first plane is used.
            let cards = study.cards(self.plan_order);
            let middle = |key: usize| {
                let stack = thumb_stack(key);
                if let Some(k) = (key >> THUMB_PLAN).checked_sub(1) {
                    return cards
                        .of(stack)
                        .and_then(|c| c.plans.get(k))
                        .map_or(0, |p| p.local(p.len / 2));
                }
                cards
                    .of(stack)
                    .filter(|c| c.first() == stack)
                    .map(|c| c.locate(c.plans[0].len / 2))
                    .filter(|at| at.1 == stack)
                    .map_or(stacks[stack].slices.len() / 2, |at| at.2)
            };
            self.queue.put_idle(missing.iter().map(|&stack| ThumbJob {
                study: self.study_gen,
                stack,
                slice: stacks[thumb_stack(stack)].slices[middle(stack)].clone(),
            }));
            self.wanted_thumbs = missing;
        }
    }

    fn count_decodes(&mut self, counts: engine::DecodeCounts) {
        self.physical_decodes = counts.physical;
        self.decode_counts = counts;
    }

    fn thumb(&mut self, thumb: Thumb) {
        self.count_decodes(thumb.decodes);
        if thumb.study != self.study_gen || self.study.is_none() {
            return;
        }
        self.wanted_thumbs.retain(|&s| s != thumb.stack);
        let charge = self
            .manager
            .try_reserve(ResourceRequest::new(
                ResourceClass::Thumbnail,
                ResourcePriority::Background,
                ByteCount::new(u64::from(THUMB.0 * THUMB.1) * 4),
            ))
            .ok();
        let texture = thumb.image.filter(|_| charge.is_some()).map(|(w, h, px)| {
            self.thumbs_made += 1;
            let size = [w as usize, h as usize];
            // A color thumbnail is RGB (not reduced to gray).
            let image = if thumb.color {
                egui::ColorImage::from_rgb(size, &px)
            } else {
                egui::ColorImage::from_gray(size, &px)
            };
            self.ctx.load_texture(
                format!("onizleme-{}-{}", thumb.study, thumb.stack),
                image,
                egui::TextureOptions::LINEAR,
            )
        });
        self.thumbs.insert(
            thumb.stack,
            ThumbEntry {
                texture,
                used: self.thumb_clock,
                _charge: charge,
            },
        );
        while self.thumbs.len() > THUMB_CACHE {
            let Some(old) = self
                .thumbs
                .iter()
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| *k)
            else {
                break;
            };
            self.thumbs.remove(&old);
        }
        self.redraw();
    }

    pub fn pane(&self) -> &Pane {
        &self.panes[self.active]
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        &mut self.panes[self.active]
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.panes.iter().position(|p| p.id == id)
    }

    fn new_pane(&mut self) -> Pane {
        self.next_pane += 1;
        Pane::new(self.next_pane)
    }

    /// New study or close: a single empty pane, equal shares.
    fn reset_panes(&mut self) {
        self.stop_cine(crate::cine::Stop::Content);
        (self.sheet, self.before_tap) = (None, None);
        self.cancel_gestures();
        self.clear_links();
        let ids: Vec<u64> = self.panes.iter().map(|p| p.id).collect();
        if let Some(p) = &mut self.presenter {
            ids.iter().for_each(|&id| p.clear_image(id));
        }
        let pane = self.new_pane();
        self.panes = vec![pane];
        self.grid = (1, 1);
        self.active = 0;
        (self.col_shares, self.row_shares) = (None, None);
        self.maximized = None;
        self.saved_views.clear();
        self.saved_looks.clear();
        self.box_armed = false;
    }

    /// Changes the grid: the leading panes stay, new ones open empty. The remaining ones are not
    /// requested again.
    pub fn set_grid(&mut self, rows: usize, columns: usize) {
        self.stop_cine(crate::cine::Stop::Content);
        if self.sheet.is_some() {
            return self.sheet_resize(rows.clamp(1, pane::MAX), columns.clamp(1, pane::MAX));
        }
        self.restore_maximized();
        self.cancel_gestures();
        self.clear_links();
        (self.col_shares, self.row_shares) = (None, None);
        let (rows, columns) = (rows.clamp(1, pane::MAX), columns.clamp(1, pane::MAX));
        self.grid = (rows, columns);
        self.picked = None;
        while self.panes.len() > rows * columns {
            if let Some(old) = self.panes.pop() {
                // C++ `savePaneView`: the W/L, zoom and orientation of a closing pane are stored
                // with its series.
                if old.assigned {
                    self.saved_looks.insert(old.series, old.look);
                }
                if let Some(p) = &mut self.presenter {
                    p.clear_image(old.id);
                }
            }
        }
        while self.panes.len() < rows * columns {
            let pane = self.new_pane();
            self.panes.push(pane);
        }
        self.active = self.active.min(self.panes.len() - 1);
        self.redraw();
    }

    pub fn activate(&mut self, index: usize) {
        if index < self.panes.len() && index != self.active {
            // In the tiled view an empty cell cannot be selected; the selected cell determines the
            // active slice.
            if let Some(s) = &mut self.sheet {
                if !self.panes[index].assigned {
                    return;
                }
                s.at = s.start + index;
            }
            self.scrub = None;
            // Cine stops in the previous pane.
            self.stop_cine(crate::cine::Stop::Pane);
            // The region source is the active pane.
            self.link.region = None;
            self.active = index;
            self.refresh_info();
            self.redraw();
        }
    }

    /// The open DICOM information window follows the presented frame (no stale source text
    /// remains).
    fn refresh_info(&mut self) {
        if self.dialog == Some(Dialog::Info) {
            self.info_text = crate::info::text(self);
        }
    }

    pub fn visible(&self, index: usize) -> bool {
        self.maximized.is_none_or(|m| m == index)
    }

    /// Temporary maximise: the layout does not change; on return, zoom and pan of every pane go
    /// back to their values at the moment of maximising.
    pub fn toggle_maximize(&mut self, index: usize) {
        if self.maximized.is_some() {
            self.restore_maximized();
        } else if self.panes.len() > 1 && index < self.panes.len() {
            self.activate(index);
            self.saved_views = self.panes.iter().map(|p| (p.id, p.look.view)).collect();
            self.maximized = Some(index);
        }
        self.redraw();
        // A half-finished measurement is dropped as soon as the slice, series or view changes.
        self.validate_measure();
    }

    fn restore_maximized(&mut self) {
        if self.maximized.take().is_some() {
            for (id, view) in std::mem::take(&mut self.saved_views) {
                if let Some(p) = self.panes.iter_mut().find(|p| p.id == id) {
                    p.look.view = view;
                }
            }
            if self.sheet.is_some() {
                return self.sheet_restore();
            }
            // Panes that advanced by synchronisation while hidden are requested now.
            for i in 0..self.panes.len() {
                let p = &self.panes[i];
                let has = p.wanted.map(|w| (w.series, w.slice));
                if p.assigned && self.visible(i) && has != Some((p.series, p.slice)) {
                    self.request_pane(i, false);
                }
            }
        }
    }

    fn clear_image(&mut self, index: usize) {
        let pane = &mut self.panes[index];
        pane.shown = None;
        pane.wanted = None;
        pane.floor = self.seq;
        let id = pane.id;
        if self.drag.as_ref().is_some_and(|d| d.pane == id) {
            self.drag = None;
        }
        if let Some(p) = &mut self.presenter {
            p.clear_image(id);
        }
    }

    /// TEST: the next press is not the second one of a double-click.
    pub fn test_end_double_click(&mut self) {
        self.double.forget();
    }

    /// TEST: forgets the stored views of the series.
    pub fn forget_looks(&mut self) {
        self.saved_looks.clear();
    }

    /// Armed free rotation is dropped when another tool, a rotation or a series is selected (as in
    /// C++).
    fn disarm_fine(&mut self) {
        (self.fine_drag, self.fine_armed) = (None, false);
    }

    fn reset_view(&mut self) {
        // C++ `resetView`: orientation, fit and automatic window; inversion and scaling stay.
        let Look { sharp, invert, .. } = self.pane().look;
        self.pane_mut().look = Look {
            sharp,
            invert,
            ..Look::default()
        };
        self.box_armed = false;
    }

    pub fn box_armed_on(&self, index: usize) -> bool {
        self.box_armed && self.panes[index].id == self.box_pane
    }

    fn cancel_gestures(&mut self) {
        self.drag = None;
        self.series_drag = None;
        self.divider = None;
        self.picker = None;
        self.scrub = None;
        (self.link.ctrl, self.link.selecting) = (None, None);
        self.double.forget();
        self.cancel_drafts();
        self.end_move();
        self.ink_stop();
    }

    /// A new request for the active pane from the current state; a pending request is replaced.
    pub fn request(&mut self, reference: bool) {
        self.request_pane(self.active, reference);
    }

    fn request_all(&mut self) {
        for i in 0..self.panes.len() {
            self.request_pane(i, false);
        }
    }

    /// The frames that cine shows after the current one, nearest first: only for a clip that is
    /// or an Enhanced object that is playing in this pane and whose coding is slow to decode. They
    /// follow what is played: slices of one phase, or phases of one slice.
    fn cine_ahead(&self, index: usize) -> Vec<(usize, Slice)> {
        let pane = &self.panes[index];
        let Some(study) = &self.study else {
            return Vec::new();
        };
        let frames = (study.stacks().get(pane.series)).is_some_and(|s| s.clip || s.group.is_some());
        if self.cine.playing() != Some(pane.id) || !frames {
            return Vec::new();
        }
        let Some((at, count)) = self.cine_position(index) else {
            return Vec::new();
        };
        let wrap = self.cine.looping || !self.is_clip(index);
        (1..=crate::engine::CINE_AHEAD.min(count.saturating_sub(1)))
            .map(|k| at + k)
            .take_while(|p| wrap || *p < count)
            .filter_map(|p| {
                let (stack, slice) = self.cine_at(index, p % count)?;
                let s = study.stacks().get(stack).filter(|s| s.object.slow)?;
                Some((stack, s.slices.get(slice)?.clone()))
            })
            .collect()
    }

    pub fn request_pane(&mut self, index: usize, reference: bool) {
        if index >= self.panes.len() {
            return;
        }
        let ahead = self.cine_ahead(index);
        let Some(study) = &self.study else { return };
        if self.presenter.is_none() {
            return;
        }
        let Some(pane) = self.panes.get_mut(index).filter(|p| p.assigned) else {
            return;
        };
        let Some(slice) = study
            .stacks()
            .get(pane.series)
            .filter(|s| s.displayable)
            .and_then(|s| s.slices.get(pane.slice))
        else {
            return;
        };
        self.seq += 1;
        let request = Request {
            pane: pane.id,
            study: self.study_gen,
            series: pane.series,
            slice: pane.slice,
            window: pane.look.window_level,
            invert: pane.look.invert,
            reference,
            seq: self.seq,
        };
        pane.wanted = Some(request);
        pane.error.clear();
        self.trace.mark("put", request.seq, request.slice as u64);
        let urgent = index == self.active;
        let slot = pane.slot.unwrap_or(index);
        self.queue.put(
            slot,
            Command {
                request,
                slot,
                slice: slice.clone(),
                urgent,
                ahead,
            },
            urgent,
        );
    }

    pub fn slices_in(&self, index: usize) -> usize {
        let pane = &self.panes[index];
        self.study
            .as_ref()
            .filter(|_| pane.assigned)
            .and_then(|s| s.stacks().get(pane.series))
            .map_or(0, |s| s.slices.len())
    }

    pub fn slices(&self) -> usize {
        self.slices_in(self.active)
    }

    pub fn set_slice(&mut self, slice: i64) {
        self.set_slice_in(self.active, slice);
    }

    pub fn set_slice_in(&mut self, index: usize, slice: i64) {
        let last = self.slices_in(index).saturating_sub(1) as i64;
        let slice = slice.clamp(0, last) as usize;
        if slice != self.panes[index].slice {
            self.panes[index].slice = slice;
            if index == self.active {
                self.link.region = None;
            }
            if self.visible(index) {
                self.request_pane(index, false);
            }
        }
        // A half-finished measurement is dropped as soon as the slice, series or view changes.
        self.validate_measure();
    }

    /// Whether the pane's stack is on a multi-plane card (preference enabled).
    pub fn card_in(&self, index: usize) -> Option<&crate::catalog::Card> {
        let pane = self.panes.get(index).filter(|p| p.assigned)?;
        self.study
            .as_ref()?
            .cards(self.plan_order)
            .of(pane.series)
            .filter(|c| c.grouped())
    }

    /// Navigation scope on a multi-plane card: card, first position, length. With a single-plane
    /// scope the plane is found from the pane's ACTUAL frame (no stored index; it does not drift
    /// after a rescan).
    fn scope_in(&self, index: usize) -> Option<(&crate::catalog::Card, usize, usize)> {
        let card = self.card_in(index)?;
        let pane = &self.panes[index];
        // The groups of an Enhanced object are never run through as one list.
        if !pane.single && card.enhanced.is_none() {
            return Some((card, 0, card.total));
        }
        let (k, _, _) = card.locate(card.position(pane.series, pane.slice)?);
        Some((card, card.start(k), card.plans[k].len))
    }

    /// Navigation position and length of the pane: the position within the scope on a multi-plane
    /// card, otherwise within the stack. In the tiled view, the position of the page.
    pub fn position_in(&self, index: usize) -> (usize, usize) {
        let pane = &self.panes[index];
        if let Some(s) = &self.sheet {
            return s.rail(self.panes.len(), self.maximized.is_some());
        }
        match self.scope_in(index) {
            Some((card, from, len)) => {
                let at = card.position(pane.series, pane.slice).unwrap_or(from);
                (at - from, len)
            }
            None => (pane.slice, self.slices_in(index)),
        }
    }

    /// Position of the frame (stack, local slice) within its card; `None` on a single-plane card.
    pub fn place_of(&self, series: usize, slice: usize) -> Option<Place> {
        let card = self
            .study
            .as_ref()?
            .cards(self.plan_order)
            .of(series)
            .filter(|c| c.grouped())?;
        let position = card.position(series, slice)?;
        let (plan, _, _) = card.locate(position);
        Some(Place {
            position,
            total: card.total,
            plan,
            plans: card.plans.len(),
            within: position - card.start(plan),
            plan_len: card.plans[plan].len,
            name: card.plans[plan].shown(),
            single: false,
            clip: card.clip,
            enhanced: card.enhanced.is_some(),
        })
    }

    /// `place_of` within the pane's scope: with a single plane, position and total refer to that
    /// plane.
    pub fn place_in(&self, index: usize, series: usize, slice: usize) -> Option<Place> {
        let mut p = self.place_of(series, slice)?;
        if self.panes[index].single || p.enhanced {
            (p.position, p.total, p.single) = (p.within, p.plan_len, true);
        }
        Some(p)
    }

    /// Changes the scope; the frame on screen and playback are kept.
    pub fn set_scope(&mut self, index: usize, single: bool) {
        if self.card_in(index).is_none() || self.panes[index].single == single {
            return;
        }
        self.panes[index].single = single;
        if self.cine.playing() == Some(self.panes[index].id) {
            let (at, _) = self.position_in(index);
            self.cine.rebase(at);
        }
        self.redraw();
    }

    /// Moves the pane to a navigation position. On a multi-plane card the plane boundary is crossed
    /// within the same pane: the actual stack and local slice change, the view (W/L, zoom) is kept,
    /// and the frame on screen stays until the new one arrives (no blank image). Navigation never
    /// leaves the card; it is clamped at both ends.
    pub fn go_to(&mut self, index: usize, position: i64) {
        if self.sheet.is_some() {
            return self.sheet_rail(position.max(0) as usize);
        }
        let Some((card, from, len)) = self.scope_in(index) else {
            self.set_slice_in(index, position);
            return;
        };
        let position = position.clamp(0, len.saturating_sub(1) as i64) as usize;
        let (_, stack, local) = card.locate(from + position);
        if stack == self.panes[index].series {
            self.set_slice_in(index, local as i64);
            return;
        }
        self.cross_look(index, stack);
        let pane = &mut self.panes[index];
        pane.series = stack;
        pane.slice = local;
        pane.error.clear();
        if index == self.active {
            self.link.region = None;
        }
        if self.visible(index) {
            self.request_pane(index, false);
        }
        self.redraw();
        // A half-finished measurement and a measurement being moved do not cross into another
        // plane.
        self.validate_measure();
    }

    /// Whether the stack in the pane is a classic multi-frame clip (a time series, for which
    /// spatial links are off).
    pub fn is_clip(&self, index: usize) -> bool {
        let Some(pane) = self.panes.get(index).filter(|p| p.assigned) else {
            return false;
        };
        self.study
            .as_ref()
            .and_then(|s| s.stacks().get(pane.series))
            .is_some_and(|s| s.clip)
    }

    /// Whether cine can play in the active pane; if not, the reason shown to the user.
    pub fn cine_blocked(&self) -> Option<&'static str> {
        let index = self.active;
        let pane = self.panes.get(index)?;
        if self.study.is_none() || !pane.assigned {
            return Some("Open a series first");
        }
        if self.sheet.is_some() {
            return Some("not available in the tiled view; switch back to the normal view");
        }
        if self.phase_cine.is_none() && self.position_in(index).1 < 2 {
            return Some("Cine needs at least two frames or slices");
        }
        if !self.visible(index) {
            return Some("The pane is not visible");
        }
        None
    }

    fn toggle_cine(&mut self) {
        if self.cine.playing().is_some() {
            self.stop_cine(crate::cine::Stop::User);
            return;
        }
        // The timeline is being dragged: this changes whether it plays on release.
        if let Some((_, resume)) = &mut self.scrub {
            *resume ^= true;
            return self.redraw();
        }
        // Space + drag: the drag or drawing in progress is not disturbed, and cine does not start.
        if self.drag.is_some() || !self.drafts.is_empty() {
            return;
        }
        match self.cine_blocked() {
            Some(why) => self.status = format!("Cine did not start: {why}"),
            None => {
                self.play();
                self.status = format!("Cine: target {} fps", self.cine.fps());
            }
        }
        self.redraw();
    }

    /// Stops playback only if pane `index` is the one playing.
    pub fn stop_cine_in(&mut self, index: usize, why: crate::cine::Stop) {
        if self
            .panes
            .get(index)
            .is_some_and(|p| self.cine.playing() == Some(p.id))
        {
            self.stop_cine(why);
        }
    }

    /// Stops playback. The pending frame is cancelled: the pane stays on the frame visible on
    /// screen and a late result is rejected (it neither restarts playback nor advances the image).
    pub fn stop_cine(&mut self, why: crate::cine::Stop) {
        let Some(id) = self.cine.playing() else {
            return;
        };
        let waiting = self.cine.stop(why).flatten();
        let phases = self.phase_cine.take();
        if !matches!(why, crate::cine::Stop::Failed | crate::cine::Stop::Scrub) {
            self.status = why.text().into();
        }
        let Some(index) = self.index_of(id) else {
            return;
        };
        // The pending cine step is a card position; if the frame on screen is on the same card,
        // playback returns to it.
        let pane = &self.panes[index];
        if let Some(frames) = phases {
            // The same for phases: their positions are places in the list that was played.
            let shown = pane.shown.as_ref().map(|s| s.request);
            if let Some(r) = shown.filter(|r| {
                waiting.is_some()
                    && r.study == self.study_gen
                    && frames.contains(&(r.series, r.slice))
            }) {
                let pane = &mut self.panes[index];
                (pane.series, pane.slice) = (r.series, r.slice);
                pane.wanted = Some(r);
                pane.floor = self.seq;
            }
            return self.redraw();
        }
        let (at, _) = self.position_in(index);
        let back = match (waiting, pane.shown.as_ref()) {
            (Some(k), Some(shown)) if at == k && shown.request.study == self.study_gen => {
                let r = shown.request;
                let was = match self.card_in(index) {
                    Some(c) if c.holds(r.series) => {
                        self.place_in(index, r.series, r.slice).map(|p| p.position)
                    }
                    None if r.series == pane.series => Some(r.slice),
                    _ => None,
                };
                was.filter(|w| *w != k).map(|_| r)
            }
            _ => None,
        };
        if let Some(r) = back {
            self.cross_look(index, r.series);
            let pane = &mut self.panes[index];
            pane.series = r.series;
            pane.slice = r.slice;
            pane.wanted = Some(r);
            pane.floor = self.seq;
        }
        self.redraw();
    }

    /// A cine step that is due: only the next frame is requested (decoding happens on the worker).
    fn cine_service(&mut self, now: Instant) {
        let Some(id) = self.cine.playing() else {
            return;
        };
        let Some(index) = self.index_of(id) else {
            self.stop_cine(crate::cine::Stop::Content);
            return;
        };
        if index != self.active || self.cine_blocked().is_some() {
            self.stop_cine(crate::cine::Stop::Content);
            return;
        }
        let Some((at, count)) = self.cine_position(index) else {
            self.stop_cine(crate::cine::Stop::Content);
            return;
        };
        // The loop option belongs to clips only; cine over static stacks always wraps to the start.
        let wrap = self.cine.looping || !self.is_clip(index);
        match self.cine.tick(now, at, count, wrap) {
            Some(next) if self.phase_cine.is_some() => {
                if let Some((stack, slice)) = self.cine_at(index, next) {
                    self.show_frame(index, stack, slice);
                }
            }
            Some(next) => self.go_to(index, next as i64),
            None if self.cine.playing().is_none() => {
                self.status = crate::cine::Stop::End.text().into();
                self.redraw();
            }
            None => {}
        }
    }

    /// After the real present: the frame DRAWN in the playing pane is reported.
    fn cine_presented(&mut self) {
        let Some(id) = self.cine.playing() else {
            return;
        };
        let Some(index) = self.index_of(id) else {
            return;
        };
        let p = &self.panes[index];
        if let Some(s) = p.shown.as_ref().filter(|s| {
            p.drawn == Some(s.request.seq)
                && s.request.study == self.study_gen
                && (s.request.series, s.request.slice) == (p.series, p.slice)
        }) {
            // The cine position is a scope position. Only the frame the pane is aiming for counts.
            if let Some(at) = self.cine_frame(index, s.request.series, s.request.slice) {
                self.cine.presented(id, at, Instant::now());
            }
        }
    }

    /// The explicit reason appended to the sync / reference line status text for a clip.
    fn clip_reason(&self, index: usize) -> &'static str {
        if self.is_clip(index) {
            " · off for clips: frames are a time series and have no position"
        } else {
            ""
        }
    }

    fn clear_links(&mut self) {
        self.link.group.clear();
        (self.link.ctrl, self.link.selecting, self.link.region) = (None, None, None);
    }

    /// The user's raw slice step (wheel, arrow, drag): it goes to synchronisation unchanged even
    /// when the source is at its limit.
    pub fn scroll_pane(&mut self, index: usize, steps: i64) {
        self.stop_cine_in(index, crate::cine::Stop::Navigate);
        self.link.region = None;
        if self.sheet.is_some() {
            return self.sheet_scroll(steps);
        }
        let (at, _) = self.position_in(index);
        self.go_to(index, at as i64 + steps);
        self.synchronize(index, steps);
    }

    fn slice_of(&self, series: usize, slice: usize) -> Option<&Slice> {
        self.study.as_ref()?.stacks().get(series)?.slices.get(slice)
    }

    /// Tab synchronisation: each receiver gets the same step once; a receiver does not trigger
    /// another receiver.
    fn synchronize(&mut self, source: usize, steps: i64) {
        if !self.link.sync || steps == 0 || self.study.is_none() || self.sheet.is_some() {
            return;
        }
        let pane = &self.panes[source];
        let Some(reference) = pane
            .assigned
            .then(|| self.slice_of(pane.series, pane.slice))
            .flatten()
            .and_then(|s| s.plane)
        else {
            return;
        };
        let (id, from) = (pane.id, pane.series);
        for target in 0..self.panes.len() {
            let pane = &self.panes[target];
            if target == source || !pane.assigned || !self.link.linked(id, pane.id) {
                continue;
            }
            let (series, slice) = (pane.series, pane.slice);
            // A position from another study is not treated as being in the same coordinate system
            // (`foreign_note`).
            if !self.same_study_slots(from, series) {
                continue;
            }
            // On a multi-plane card the position runs along the whole card (C++: merged series);
            // the family check is the same.
            let card = self.scope_in(target);
            let at = |i: usize| match card {
                Some((c, from, _)) => {
                    let (_, stack, local) = c.locate(from + i);
                    self.slice_of(stack, local)
                }
                None => self.slice_of(series, i),
            };
            let (now, count) = match card {
                Some(_) => self.position_in(target),
                None => (slice, self.slices_in(target)),
            };
            let next = link::sync_target(
                &reference,
                |i| at(i).and_then(|s| s.plane.as_ref()),
                now,
                count,
                steps,
            );
            if let Some(next) = next {
                self.go_to(target, next as i64);
            }
        }
    }

    /// The reason in the status line when synchronised scrolling is on and the visible panes belong
    /// to different studies.
    pub fn foreign_note(&self) -> Option<&'static str> {
        let from = self.pane().assigned.then(|| self.pane().series)?;
        let other = |i: usize| {
            let p = &self.panes[i];
            self.visible(i) && p.assigned && !self.same_study_slots(from, p.series)
        };
        (self.link.sync && (0..self.panes.len()).any(other)).then_some(FOREIGN_SYNC)
    }

    /// Whether two session positions are in the same study.
    pub fn same_study_slots(&self, a: usize, b: usize) -> bool {
        self.study.as_ref().is_some_and(|s| s.same_part(a, b))
    }

    /// The slice currently on screen in the pane; `None` if it belongs to another study or series.
    fn shown_slice(&self, index: usize) -> Option<&Slice> {
        let pane = &self.panes[index];
        let shown = pane.shown.as_ref()?.request;
        (pane.assigned && shown.study == self.study_gen && shown.series == pane.series)
            .then(|| self.slice_of(shown.series, shown.slice))
            .flatten()
    }

    /// Canvas (pixel edge) coordinate of a window point in the pane's image.
    fn canvas_point(&self, index: usize, at: (f64, f64)) -> Option<(f64, f64)> {
        let shown = self.panes[index].shown.as_ref()?;
        let quad = self.quad_in(index)?;
        quad.to_canvas(at, (f64::from(shown.columns), f64::from(shown.rows)))
    }

    /// Changes the orientation of the active pane; the source point at the center of the area stays
    /// in place.
    fn set_turn(&mut self, turn: view::Turn) {
        self.cancel_drafts();
        let pane = self.pane_mut();
        let before = pane.look.turn.matrix();
        pane.look.view.pan = view::keep_center(pane.look.view.pan, before, turn.matrix());
        pane.look.turn = turn;
        self.redraw();
    }

    fn inside_picture(&self, index: usize, at: (f64, f64)) -> Option<(f64, f64)> {
        let shown = self.panes[index].shown.as_ref()?;
        let p = self.canvas_point(index, at)?;
        (self.panes[index].viewport.contains(at)
            && p.0 >= 0.0
            && p.1 >= 0.0
            && p.0 < f64::from(shown.columns)
            && p.1 < f64::from(shown.rows))
        .then_some(p)
    }

    /// Shift+left: a point in the displayed frame; the other panes go to the physically nearest
    /// slice.
    pub fn navigate(&mut self, source: usize, canvas: (f64, f64)) {
        if self.sheet.is_some() {
            self.status =
                "The Shift point is off in the tiled view: the cells are slices of the same plane"
                    .into();
            return;
        }
        if self.is_clip(source) {
            self.status = "The Shift point is off for clips: frames are a time series and have no \
                           position"
                .into();
            return;
        }
        let Some(from) = self.shown_slice(source) else {
            return;
        };
        let Some(point) = from
            .plane
            .and_then(|p| navigation::patient_point(&p, canvas))
        else {
            return;
        };
        let frame = frame_of(from);
        let origin = self.panes[source].series;
        let mut moves = Vec::new();
        let mut foreign = false;
        for target in 0..self.panes.len() {
            let pane = &self.panes[target];
            if target == source || !pane.assigned {
                continue;
            }
            if !self.same_study_slots(origin, pane.series) {
                foreign = true;
                continue;
            }
            let Some(stack) = self
                .study
                .as_ref()
                .and_then(|s| s.stacks().get(pane.series))
                .filter(|s| s.displayable)
            else {
                continue;
            };
            let plane = |s: &'_ Slice| {
                navigation::share_coordinates(frame, frame_of(s))
                    .then_some(s.plane)
                    .flatten()
            };
            // All planes of a multi-plane card are candidates (C++ `nearestRegisteredSlice`: merged
            // series).
            let (now, planes): (usize, Vec<_>) = match self.scope_in(target) {
                Some((card, from, len)) => (
                    self.position_in(target).0,
                    (from..from + len)
                        .map(|i| {
                            let (_, stack, local) = card.locate(i);
                            self.slice_of(stack, local).and_then(plane)
                        })
                        .collect(),
                ),
                None => (pane.slice, stack.slices.iter().map(plane).collect()),
            };
            if let Some(next) =
                navigation::nearest_slice(point, planes.iter().map(Option::as_ref), now)
                && next != now
            {
                moves.push((target, next));
            }
        }
        if !moves.is_empty() {
            self.link.region = None;
        }
        for (target, next) in moves {
            self.go_to(target, next as i64);
        }
        if foreign {
            self.status = FOREIGN_STUDY.into();
        }
    }

    /// Navigation lines of the target pane. The source is the active pane; the displayed frame is
    /// used on both sides.
    pub fn overlay_in(&self, target: usize) -> Overlay {
        let none = Overlay::default();
        if self.active >= self.panes.len() || !self.visible(target) {
            return none;
        }
        let id = self.panes[self.active].id;
        let selection = self
            .link
            .region
            .filter(|r| r.pane == id)
            .map(|r| (r.first, r.second));
        if target == self.active {
            return Overlay {
                outline: selection.map(|(a, b)| link::corners(a, b)),
                ..none
            };
        }
        // The plane of another study is not drawn (the reason is in the status line and the
        // tooltips).
        if !self.same_study_slots(self.panes[self.active].series, self.panes[target].series) {
            return none;
        }
        let (Some(source), Some(to)) = (self.shown_slice(self.active), self.shown_slice(target))
        else {
            return none;
        };
        match (&source.plane, &to.plane) {
            (Some(a), Some(b)) => link::overlay(
                (a, frame_of(source)),
                (b, frame_of(to)),
                self.link.lines,
                selection,
            ),
            _ => none,
        }
    }

    /// Single click in the list: the first empty pane, otherwise the active pane.
    /// Next / previous series of the list in the active pane (card order; stops at the ends).
    pub fn step_series(&mut self, forward: bool) {
        let Some(study) = self.study.as_ref() else {
            return;
        };
        let cards = study.cards(self.plan_order);
        // The command stays within the study of the active pane; it never moves silently to another
        // date.
        let own = self
            .active_part()
            .map_or(0..study.stacks().len(), Part::slots);
        let firsts: Vec<usize> = cards
            .list
            .iter()
            .filter(|c| own.contains(&c.first()))
            .map(|c| c.first())
            .filter(|i| study.stacks().get(*i).is_some_and(|s| s.displayable))
            .collect();
        let at = self
            .panes
            .get(self.active)
            .filter(|p| p.assigned)
            .and_then(|p| cards.of(p.series))
            .and_then(|c| firsts.iter().position(|f| *f == c.first()));
        let next = match (at, forward) {
            (None, _) => Some(0),
            (Some(i), true) => Some(i + 1),
            (Some(i), false) => i.checked_sub(1),
        };
        match next.and_then(|n| firsts.get(n).copied()) {
            Some(series) => self.assign_to(self.active, series),
            None => {
                self.status = if forward {
                    "Showing the last series.".into()
                } else {
                    "Showing the first series.".into()
                }
            }
        }
    }

    pub fn select_series(&mut self, series: usize) {
        let target = self.list_target();
        self.assign_to(target, series);
    }

    /// The pane for a series chosen from the list: the pane the user selected by clicking;
    /// otherwise the C++ rule: the first empty pane starting from the active one, or the active
    /// pane if none is empty.
    fn list_target(&mut self) -> usize {
        if let Some(i) = self.picked.take().and_then(|id| self.index_of(id))
            && i == self.active
        {
            return i;
        }
        if self.maximized.is_some() {
            return self.active;
        }
        let empty: Vec<bool> = self.panes.iter().map(|p| !p.assigned).collect();
        pane::click_target(self.active, &empty)
    }

    /// "Compare Side by Side". The image in the active pane stays where it is and `series` opens
    /// next to it: a single view switches to a 1×2 layout; in a grid only an empty pane is written
    /// to, and a filled pane is never overwritten.
    pub fn compare(&mut self, series: usize) {
        self.sheet_off();
        if !self.pane().assigned {
            return self.assign_to(self.active, series);
        }
        self.restore_maximized();
        if self.panes.len() == 1 {
            self.set_grid(1, 2);
        }
        let empty: Vec<bool> = self.panes.iter().map(|p| !p.assigned).collect();
        let target = pane::click_target(self.active, &empty);
        if !empty[target] {
            self.status =
                "No empty pane: drag the card onto the pane you want, or use a larger grid".into();
            return self.redraw();
        }
        self.assign_to(target, series);
    }

    /// The series of a study to open for comparison: the first series with the same description as
    /// the one in the active pane, otherwise the first displayable series. The description is only
    /// a suggestion, not a claim about position or matching.
    pub fn compare_series_of(&self, part: u64) -> Option<usize> {
        let study = self.study.as_ref()?;
        let slots = study.part(part)?.slots();
        let firsts: Vec<usize> = study
            .order(self.plan_order)
            .into_iter()
            .filter(|i| slots.contains(i))
            .filter(|&i| study.stacks()[i].displayable && !study.stacks()[i].conflict)
            .collect();
        let title = study
            .stacks()
            .get(self.pane().series)
            .filter(|_| self.pane().assigned)
            .map(|s| s.title.clone());
        firsts
            .iter()
            .copied()
            .find(|&i| Some(&study.stacks()[i].title) == title.as_ref())
            .or_else(|| firsts.first().copied())
    }

    /// Command and shortcut: the study after the active one in the list that is not shown in any
    /// pane.
    fn compare_next(&mut self) {
        let Some(study) = self.study.clone() else {
            return;
        };
        let parts: Vec<u64> = study
            .sections(self.plan_order)
            .iter()
            .map(|s| study.parts()[s.part].id)
            .collect();
        let own = self.active_part().map(|p| p.id);
        let at = parts.iter().position(|p| Some(*p) == own).unwrap_or(0);
        let shown: Vec<u64> = (0..self.panes.len())
            .filter_map(|i| self.pane_part(i).map(|p| p.id))
            .collect();
        let next = (1..parts.len())
            .map(|k| parts[(at + k) % parts.len()])
            .find(|p| !shown.contains(p))
            .and_then(|p| self.compare_series_of(p));
        match next {
            Some(series) => self.compare(series),
            None if parts.len() < 2 => {
                self.status = "Open a second study of this patient to compare".into();
            }
            None => self.status = "All studies of this patient are already shown in panes".into(),
        }
    }

    /// Start of plane `k` of the card (same target pane as a list click); a single command.
    pub fn select_plan(&mut self, first: usize, k: usize) {
        let target = self.list_target();
        self.plan_into(target, first, k);
    }

    /// Plane `k` of the card in the given pane, from the start of the plane.
    fn plan_into(&mut self, target: usize, first: usize, k: usize) {
        let Some((stack, start, local)) = self.study.as_ref().and_then(|s| {
            let c = s.cards(self.plan_order).of(first)?;
            let p = c.plans.get(k)?;
            Some((p.stack, c.start(k), p.local(0)))
        }) else {
            return;
        };
        if self.sheet.is_some() {
            return self.sheet_series(stack, local, true);
        }
        if target >= self.panes.len() {
            return;
        }
        let held = (self.card_in(target)).filter(|c| c.holds(stack));
        if held.is_some_and(|c| c.enhanced.is_some()) {
            // At the same place in the patient, not from the start.
            self.activate(target);
            self.show_group(target, stack);
            return self.redraw();
        }
        if held.is_none() {
            self.assign_to(target, stack);
        }
        self.activate(target);
        self.stop_cine_in(target, crate::cine::Stop::Content);
        if self.card_in(target).is_some_and(|c| c.enhanced.is_some()) {
            return self.redraw();
        }
        // A row opens only that plane; the scope changes even on the same frame of the same plane.
        self.panes[target].single = false;
        self.go_to(target, start as i64);
        self.panes[target].single = true;
        self.redraw();
    }

    /// Branch key of the card. The study id is unique across patients as well and survives a
    /// rescan.
    pub fn branch_key(&self, first: usize) -> Option<(u64, i64)> {
        let study = self.study.as_ref()?;
        let part = study.part_of(first)?;
        let local = (first - part.slots().start) as i64;
        let card = study.cards(self.plan_order).of(first)?;
        // An Enhanced object can share its series number with other cards.
        let number = card.number.filter(|_| card.enhanced.is_none());
        Some((part.id, number.unwrap_or(i64::MIN + local)))
    }

    /// The plane of the frame PRESENTED in the active pane on this card.
    pub fn active_plan_of(&self, card: &crate::catalog::Card) -> Option<usize> {
        let p = self.panes.get(self.active).filter(|p| p.assigned)?;
        let s = p.shown.as_ref().filter(|_| card.holds(p.series))?.request;
        (card.grouped() && card.holds(s.series)).then_some(())?;
        Some(card.locate(card.position(s.series, s.slice)?).0)
    }

    /// Is this the second click on the same row within the double-click time? A third click starts
    /// a new sequence.
    pub fn second_tap(&mut self, first: usize, plan: Option<usize>) -> bool {
        let now = Instant::now();
        let double = self.last_tap.take().is_some_and(|(f, p, at)| {
            (f, p) == (first, plan) && now.duration_since(at) <= pane::DOUBLE_CLICK
        });
        if !double {
            self.last_tap = Some((first, plan, now));
        }
        double
    }

    fn toggle_branch(&mut self, first: usize) {
        if let Some(key) = self.branch_key(first)
            && !self.branches.remove(&key)
        {
            self.branches.insert(key);
        }
    }

    /// A multi-plane card or a plane row. A single click opens without waiting; a second click on
    /// the same row undoes the assignment of the first and only expands or collapses the branch
    /// (grid and measurements do not change).
    fn tap(&mut self, first: usize, plan: Option<usize>, double: bool) {
        if double {
            if let Some(b) = self.before_tap.take() {
                self.undo_tap(b);
            }
            return self.toggle_branch(first);
        }
        self.before_tap = Some(BeforeTap {
            grid: self.grid,
            active: self.active,
            picked: self.picked,
            panes: (self.panes.iter())
                .map(|p| (p.id, p.assigned, (p.series, p.slice, p.single), p.look))
                .collect(),
            sheet: self.sheet.as_ref().map(|s| s.spot()),
        });
        match plan {
            // A plane row opens in the active pane; it does not go to the next empty pane.
            Some(k) => self.plan_into(self.active, first, k),
            None => self.select_series(first),
        }
    }

    fn undo_tap(&mut self, b: BeforeTap) {
        let same = b.grid == self.grid
            && b.panes.len() == self.panes.len()
            && (b.sheet.is_some() || b.panes.iter().zip(&self.panes).all(|(a, p)| a.0 == p.id))
            && b.sheet.is_some() == self.sheet.is_some();
        if !same {
            return;
        }
        if let Some(spot) = b.sheet {
            let look = b.panes[b.active].3;
            self.sheet_series(spot.frame.0, spot.frame.1, spot.single);
            self.panes.iter_mut().for_each(|p| p.look = look);
            return self.sheet_place(spot.start, spot.at);
        }
        for (i, (_, assigned, (series, slice, single), look)) in b.panes.into_iter().enumerate() {
            let p = &mut self.panes[i];
            p.single = single;
            if (p.assigned, p.series, p.slice, p.look) == (assigned, series, slice, look) {
                continue;
            }
            if (p.assigned, p.series) != (assigned, series) {
                self.clear_image(i);
            }
            let p = &mut self.panes[i];
            (p.assigned, p.series, p.slice, p.look) = (assigned, series, slice, look);
            p.error.clear();
            if self.visible(i) {
                self.request_pane(i, false);
            }
        }
        self.activate(b.active);
        self.picked = b.picked;
        self.validate_measure();
    }

    /// Assigns the stack to the pane and activates the pane; other panes do not change.
    pub fn assign_to(&mut self, index: usize, series: usize) {
        // In the tiled view the selected series takes the whole grid.
        if self.sheet.is_some() {
            let Some(study) = self.study.as_ref().filter(|s| s.part_of(series).is_some()) else {
                return;
            };
            let local = study
                .cards(self.plan_order)
                .of(series)
                .and_then(|c| c.plans.iter().find(|p| p.stack == series))
                .map_or(0, |p| p.local(0));
            // On the same card only the scope widens; the actual slice stays.
            let now = self.sheet.as_ref().map(|s| s.spot());
            let cards = study.cards(self.plan_order);
            return match now {
                Some(n) if n.single && cards.of(series).is_some_and(|c| c.holds(n.frame.0)) => {
                    self.sheet_series(n.frame.0, n.frame.1, false)
                }
                _ => self.sheet_series(series, local, false),
            };
        }
        // If the pane shows the same multi-plane card, go to the start of that plane within the
        // card (a single command; the view is kept and the image is not cleared).
        if index < self.panes.len()
            && let Some(card) = self.card_in(index)
            && card.enhanced.is_some()
            && card.holds(series)
        {
            // The card itself does not say which phase: the pane stays where it is.
            let whole = card.first() == series;
            self.activate(index);
            if !whole {
                self.show_group(index, series);
            }
            return self.redraw();
        }
        if index < self.panes.len()
            && let Some(start) = self.card_in(index).and_then(|c| {
                c.holds(series)
                    .then(|| c.plans.iter().position(|p| p.stack == series))
                    .flatten()
                    .map(|k| c.start(k))
            })
        {
            self.activate(index);
            self.stop_cine_in(index, crate::cine::Stop::Content);
            self.link.group.clear();
            self.link.region = None;
            // Going back from a single plane to the whole card keeps the frame on screen.
            if !std::mem::take(&mut self.panes[index].single) {
                self.go_to(index, start as i64);
            }
            self.redraw();
            return;
        }
        if self
            .study
            .as_ref()
            .is_none_or(|s| s.part_of(series).is_none())
            || index >= self.panes.len()
        {
            return;
        }
        self.disarm_fine();
        self.activate(index);
        self.stop_cine_in(index, crate::cine::Stop::Content);
        self.link.group.clear();
        self.link.region = None;
        // A selection from the list opens at the first slice.
        if self.panes[index].assign(series, &mut self.saved_looks) {
            // The image of another series must not remain under the text of the new series.
            self.clear_image(index);
        }
        // On a multi-plane card: the start of the stack's first plane (which may not be local 0 in
        // a split stack).
        if let Some(start) = self.card_in(index).and_then(|c| {
            let k = c.plans.iter().position(|p| p.stack == series)?;
            Some(c.start(k))
        }) {
            let (_, stack, local) = self
                .card_in(index)
                .map_or((0, series, 0), |c| c.locate(start));
            if stack == series {
                self.panes[index].slice = local;
            }
        }
        self.request_pane(index, false);
        self.redraw();
        // A half-finished measurement is dropped as soon as the slice, series or view changes.
        self.validate_measure();
    }

    pub fn image_shape_in(&self, index: usize) -> Option<(f64, f64)> {
        self.panes[index]
            .shown
            .as_ref()
            .map(|s| view::shape(s.columns, s.rows, s.spacing.0, s.spacing.1))
    }

    pub fn image_shape(&self) -> Option<(f64, f64)> {
        self.image_shape_in(self.active)
    }

    pub(crate) fn quad_in(&self, index: usize) -> Option<ImageQuad> {
        let pane = &self.panes[index];
        self.image_shape_in(index).map(|shape| ImageQuad {
            rect: view::placed(pane.viewport, shape, pane.look.view),
            clip: pane.viewport,
            smooth: self.smooth && !pane.look.sharp,
            turn: pane.look.turn.matrix(),
        })
    }

    /// Image rectangle of the active pane (read by tests).
    pub fn quad(&self) -> Option<ImageQuad> {
        self.quad_in(self.active)
    }

    /// All visible panes: drawn in a single present.
    pub fn quads(&self) -> Vec<(u64, ImageQuad)> {
        (0..self.panes.len())
            .filter(|&i| self.visible(i))
            .filter_map(|i| self.quad_in(i).map(|q| (self.panes[i].id, q)))
            .collect()
    }

    pub fn act(&mut self, act: Act) {
        match act {
            // The Windows folder picker, opened directly. The selection starts the scan
            // (`poll_browse`).
            Act::Open => {
                if self.browse.is_none() {
                    self.cancel_gestures();
                    self.browse = Some(self.shell.begin_pick(self.owner_handle()));
                }
            }
            Act::OpenPath => {
                let text = self.path_text.trim().trim_matches('"');
                if !text.is_empty() {
                    // The checkbox applies to this open only; the next open starts with the default
                    // (on) again.
                    let recursive = self.recursive;
                    self.recursive = self.recursive_default;
                    self.open_paths(vec![PathBuf::from(text)], recursive);
                }
            }
            Act::CancelScan => {
                if self.scanning.is_some() {
                    self.cancel_scan();
                    self.notice = "Scan cancelled".into();
                }
            }
            Act::Tab(i) => self.activate_tab(i),
            Act::TabStep(forward) => self.step_tab(forward),
            Act::TabClose(i) => {
                self.activate_tab(i);
                if self.tab == Some(i) {
                    self.act(Act::ClosePatient);
                }
            }
            Act::TabSort => self.sort_tabs(),
            Act::OpenPicks(at) => {
                let list = std::mem::take(&mut self.picks);
                self.open_many(&list, at);
            }
            Act::ClearPicks => self.picks.clear(),
            Act::SeriesView(v) => self.keep_series_view(v),
            Act::SeriesViewNext => self.keep_series_view((self.series_view + 1) % 3),
            Act::ReopenClosed => self.reopen_closed(),
            Act::Rescan => self.rescan_active(),
            Act::Fullscreen => {
                if let Some(w) = &self.window {
                    let on = w.fullscreen().is_some();
                    w.set_fullscreen((!on).then_some(winit::window::Fullscreen::Borderless(None)));
                }
            }
            Act::Overlay => self.overlay = !self.overlay,
            Act::Diagnostics => self.diagnostics = !self.diagnostics,
            Act::ClosePatient => {
                if self.study.is_some() {
                    self.dialog = Some(Dialog::ClosePatient);
                }
            }
            Act::CloseActive => match self.active_part().map(|p| p.id) {
                Some(id) => self.act(Act::ClosePart(id)),
                None if self.study.is_some() => {
                    self.status = "Select a pane of the study you want to close first".into();
                }
                None => {}
            },
            Act::ClosePart(id) => {
                let parts = self.study.as_ref().map_or(0, |s| s.parts().len());
                if parts == 1 {
                    self.dialog = Some(Dialog::ClosePatient);
                } else if self.study.as_ref().is_some_and(|s| s.part(id).is_some()) {
                    self.dialog = Some(Dialog::ClosePart(id));
                }
            }
            Act::Fold(id) => {
                if !self.folded.remove(&id) {
                    self.folded.insert(id);
                }
            }
            Act::Compare(series) => self.compare(series),
            Act::ComparePart(id) => match self.compare_series_of(id) {
                Some(series) => self.compare(series),
                None => self.status = "This study has no displayable series".into(),
            },
            Act::CompareNext => self.compare_next(),
            Act::Tool(t) => {
                self.disarm_fine();
                self.cancel_drafts();
                self.end_move();
                if let Tool::Measure(kind) = t {
                    self.last_measure = kind;
                }
                self.tool = t;
                self.box_armed = false;
            }
            Act::BoxZoom if self.pane().shown.is_none() => {}
            Act::BoxZoom => {
                self.disarm_fine();
                self.box_armed = !self.box_armed;
                self.box_pane = self.pane().id;
            }
            Act::Reset => {
                self.disarm_fine();
                self.reset_view();
                self.request(false);
            }
            Act::Mpr => self.request_mpr(),
            Act::Mip => self.request_mip(),
            Act::Cinematic => self.request_cinematic(),
            Act::Vessel => self.request_vessel(),
            Act::Volumetry => self.request_volumetry(),
            Act::Endo => self.request_endo(),
            Act::Fit => {
                self.disarm_fine();
                let turn = self.pane().look.turn.matrix();
                match self.image_shape() {
                    Some(shape) => {
                        let pane = self.pane_mut();
                        pane.look.view = view::fit_turned(pane.viewport, shape, turn);
                    }
                    None => self.pane_mut().look.view = View::default(),
                }
            }
            Act::DicomInfo => {
                if self.dialog.is_none() {
                    self.info_text = crate::info::text(self);
                    self.info_note = "";
                    self.dialog = Some(Dialog::Info);
                }
            }
            Act::Export(kind) => self.open_export(kind),
            Act::ExportPick => self.export_pick(),
            Act::ExportSave => self.export_save(),
            Act::ExportCancel => self.export_cancel_job(),
            Act::Smooth => {
                let look = &mut self.pane_mut().look;
                look.sharp = !look.sharp;
                self.status = if look.sharp {
                    "Pixel scaling (smoothing off)"
                } else {
                    "Smooth scaling"
                }
                .into();
            }
            Act::FineRotate => {
                self.fine_armed =
                    !self.fine_armed && self.study.is_some() && self.pane().shown.is_some();
                self.fine_drag = None;
                if self.fine_armed {
                    self.cancel_drafts();
                    self.box_armed = false;
                }
            }
            Act::Turn(op) => {
                if self.study.is_some() && self.pane().shown.is_some() {
                    self.disarm_fine();
                    let t = self.pane().look.turn;
                    self.set_turn(match op {
                        TurnOp::Right => t.rotate_right(),
                        TurnOp::Left => t.rotate_left(),
                        TurnOp::MirrorH => t.mirror_horizontal(),
                        TurnOp::MirrorV => t.mirror_vertical(),
                    });
                }
            }
            Act::Native => {
                if let Some(shape) = self.image_shape() {
                    let pane = self.pane_mut();
                    pane.look.view = view::native(pane.viewport, shape);
                }
            }
            Act::Invert if self.color_in(self.active) => self.status = COLOR_GRAY.into(),
            Act::Invert => {
                self.pane_mut().look.invert ^= true;
                self.request(false);
            }
            // A gray preset is not applied in a color pane; the setting of another pane does not
            // change either.
            Act::Preset(_) if self.color_in(self.active) => self.status = COLOR_GRAY.into(),
            Act::Preset(r) => {
                if let Some(window) = presets::window(r) {
                    let look = &mut self.pane_mut().look;
                    look.preset = r;
                    look.window_level = window;
                    self.request(false);
                }
            }
            Act::ManualWindow => self.open_manual(),
            Act::ManualApply => self.apply_manual(),
            Act::Series(i) => self.select_series(i),
            Act::Layout(rows, columns) => {
                if self.study.is_some() {
                    // "Split Screen" means independent panes; leaving the tiled view returns to
                    // that layout.
                    self.sheet_off();
                    self.set_grid(rows, columns);
                }
            }
            Act::Equalize => (self.col_shares, self.row_shares) = (None, None),
            Act::Undo => self.undo_measurement(),
            Act::ClearSlice => self.clear_slice_measurements(),
            Act::ClearStudy => self.clear_active_study(),
            Act::AssignRight(tool) => self.assign_right(tool),
            Act::ReturnToScroll => self.return_to_scroll ^= true,
            Act::MeasureMenu => {}
            Act::ClickLength => {
                self.cancel_drafts();
                self.click_length ^= true;
            }
            Act::Sync => {
                self.link.sync ^= true;
                self.status = format!(
                    "Same-plane scrolling {}{}",
                    if self.link.sync { "on" } else { "off" },
                    self.clip_reason(self.active)
                );
            }
            Act::Lines => {
                self.link.lines ^= true;
                self.status = format!(
                    "Reference lines {}{}",
                    if self.link.lines { "on" } else { "off" },
                    self.clip_reason(self.active)
                );
            }
            Act::Picker => {
                if self.study.is_some() && self.picker.is_none() {
                    let grid = self.sheet.as_ref().map_or(self.grid, |s| s.normal_grid());
                    self.picker = Some(ui::Picker::new(grid));
                }
            }
            Act::Drop(series, index) => self.assign_to(index, series),
            Act::Plan(first, k) => self.select_plan(first, k),
            Act::Group(index, axis, value) => self.choose_group(index, axis, value),
            Act::Phases(index) => self.toggle_phase_cine(index),
            Act::Sheet(a) => match a {
                SheetAct::Toggle if self.sheet.is_some() => self.sheet_off(),
                SheetAct::Toggle | SheetAct::On => self.sheet_on(),
                SheetAct::Off => self.sheet_off(),
                SheetAct::Paged(on) => self.sheet_mode(on),
                SheetAct::Grid(rows, columns) => {
                    self.sheet_size = (rows.clamp(1, pane::MAX), columns.clamp(1, pane::MAX));
                    if self.sheet.is_some() {
                        self.sheet_resize(self.sheet_size.0, self.sheet_size.1);
                    } else {
                        self.sheet_on();
                    }
                }
                SheetAct::Page(n) => self.sheet_page(n),
                SheetAct::Picker => {
                    if self.study.is_some() && self.picker.is_none_or(|p| p.sheet.is_none()) {
                        let blocked = if self.sheet.is_some() {
                            None
                        } else {
                            self.sheet_blocked()
                        };
                        self.picker = Some(ui::Picker::sheet(self.sheet_size, blocked));
                    }
                }
            },
            Act::Tap(first, plan, double) => self.tap(first, plan, double),
            Act::Branch(first) => self.toggle_branch(first),
            Act::DropPlan(first, k, pane) => {
                if pane < self.panes.len() {
                    self.plan_into(pane, first, k);
                }
            }
            Act::SeriesWidth(w) => self.keep_series_width(w),
            Act::PaneSlice(index, slice) => {
                if index < self.panes.len() {
                    self.activate(index);
                    self.stop_cine_in(index, crate::cine::Stop::Navigate);
                    // The slider gives a card position (on a multi-plane card).
                    let (old, _) = self.position_in(index);
                    self.link.region = None;
                    self.go_to(index, slice as i64);
                    let (now, _) = self.position_in(index);
                    self.synchronize(index, now as i64 - old as i64);
                }
            }
            Act::Cine => self.toggle_cine(),
            Act::Media(m) => self.media(m),
            Act::CineSpeed(fps) => {
                self.cine.set_fps(fps);
                self.status = format!("Cine target: {} fps", self.cine.fps());
            }
            Act::Update(step) => self.update_step(step),
            Act::Settings => self.open_settings(),
            Act::SettingsAt(cat) => {
                self.open_settings();
                if let Some(e) = self.settings.as_mut() {
                    e.cat = cat;
                }
            }
            Act::SaveSettings => self.save_settings(false),
            Act::ApplySettings => self.save_settings(true),
            Act::TransferPick(mode) => {
                let owner = self.owner_handle();
                if let Some(e) = self.settings.as_mut()
                    && e.transfer.picking.is_none()
                {
                    e.transfer.picking = Some((mode, self.shell.begin_pick(owner)));
                }
            }
            Act::ReloadSettings => {
                self.prefs.reload();
                if !self.prefs.saved.has(self.profile) {
                    self.profile = self.prefs.saved.default_profile;
                }
                if let Some(e) = self.settings.as_mut() {
                    let (current, before, cat) = (e.current, e.before.take(), e.cat);
                    let profile = if self.prefs.saved.has(e.profile) {
                        e.profile
                    } else {
                        self.prefs.saved.default_profile
                    };
                    **e = crate::settings::Editor::new(self.prefs.saved.clone(), current, profile);
                    e.before = before;
                    e.cat = cat;
                    e.upgrade = self.prefs.upgrades();
                    e.info = Some("Settings loaded from disk; the draft was discarded.".into());
                }
            }
            Act::SeriesStep(forward) => self.step_series(forward),
            Act::Maximize => {
                if !self.panes.is_empty() {
                    self.toggle_maximize(self.active);
                }
            }
            Act::SeriesPanel => {
                self.series_hidden = !self.series_hidden;
                self.status = if self.series_hidden {
                    "Series panel hidden.".into()
                } else {
                    "Series panel shown.".into()
                };
            }
            Act::Profile(id) => self.switch_profile(id),
            Act::ProfileNext => {
                let list = &self.prefs.saved.profiles;
                if list.len() < 2 {
                    self.status =
                        "There is only one workspace profile; add more under Settings › Workspace \
                         Profiles."
                            .into();
                } else {
                    let at = self.prefs.saved.index(self.profile);
                    let next = list[(at + 1) % list.len()].id;
                    self.switch_profile(next);
                }
            }
            Act::Confirm(yes) => {
                let dialog = self.dialog.take();
                if dialog == Some(Dialog::CloseApp) && !yes {
                    self.dialog = self.under.take();
                }
                if dialog == Some(Dialog::Settings) {
                    // Cancel, Esc and the window's ×: the draft is discarded and the preview
                    // undone.
                    self.cancel_settings();
                }
                if dialog == Some(Dialog::Export) {
                    self.export_form = None;
                }
                if dialog == Some(Dialog::Usage) && yes {
                    // Kept beside the settings; a session that writes nothing is asked again.
                    if let Some(dir) = self.options.prefs_dir.as_deref() {
                        crate::usage::record(dir);
                    }
                }
                match (dialog, yes) {
                    (Some(Dialog::ClosePatient), true) => self.close_tab(),
                    (Some(Dialog::ClosePart(id)), true) => self.close_part(id),
                    (Some(Dialog::CloseApp), true) => self.exit = true,
                    _ => {}
                }
            }
        }
        self.redraw();
    }

    /// Entering the active pane's W/L as numbers (C++ "Enter value manually…").
    fn open_manual(&mut self) {
        if self.dialog.is_some() || self.pane().shown.is_none() {
            return;
        }
        if self.color_in(self.active) {
            self.status = COLOR_GRAY.into();
            return;
        }
        self.stop_cine(crate::cine::Stop::Content);
        let pane = self.pane();
        let Some((level, width)) = pane
            .look
            .window_level
            .or_else(|| pane.shown.as_ref().map(|s| s.window))
        else {
            return;
        };
        let text = |v: f64| {
            let v = (v * 100.0).round() / 100.0;
            v.to_string()
        };
        self.manual = ManualWindow {
            pane: self.pane().id,
            width: text(width),
            level: text(level),
            error: String::new(),
            fresh: true,
        };
        self.dialog = Some(Dialog::Manual);
    }

    fn apply_manual(&mut self) {
        match presets::parse_window(&self.manual.level, &self.manual.width) {
            Ok(window) => {
                self.dialog = None;
                if let Some(i) = self.index_of(self.manual.pane) {
                    let look = &mut self.panes[i].look;
                    look.preset = PresetRef::Manual;
                    look.window_level = Some(window);
                    self.request_pane(i, false);
                }
            }
            Err(e) => self.manual.error = e,
        }
    }

    fn popup_open(&self) -> bool {
        egui::Popup::is_any_open(&self.ctx) || self.picker.is_some()
    }

    /// Pointer over the image: what the left button will do (C++ `updateCursor`).
    pub fn cursor_icon(&self, index: usize) -> egui::CursorIcon {
        use egui::CursorIcon as C;
        let m = self.modifiers;
        if self.inking() || m == ModifiersState::CONTROL | ModifiersState::SHIFT {
            return C::Crosshair;
        }
        if self.fine_drag.is_some() || self.moving.is_some() {
            return C::Grabbing;
        }
        if let Some(d) = &self.drag {
            return match d.kind {
                DragKind::Pan => C::Grabbing,
                DragKind::BoxZoom => C::Crosshair,
                DragKind::Zoom => C::ZoomIn,
                DragKind::Window => C::AllScroll,
                DragKind::Scroll => C::ResizeVertical,
            };
        }
        if self.fine_armed {
            return C::Grab;
        }
        if self.box_armed_on(index) || m == ModifiersState::ALT || m == ModifiersState::SHIFT {
            return C::Crosshair;
        }
        match self.tool {
            Tool::Scroll => C::ResizeVertical,
            Tool::Window => C::AllScroll,
            Tool::Pan => C::Grab,
            Tool::Zoom => C::ZoomIn,
            Tool::Measure(_) => C::Crosshair,
        }
    }

    /// Opens several series at once into consecutive panes (C++ `dropSeriesSelection`). If there is
    /// not enough room after the pane they were dropped on, the grid switches to the smallest one
    /// that holds all of the series. Each pane receives the stored view of its own series.
    pub fn open_many(&mut self, list: &[usize], from: Option<usize>) {
        let Some(study) = self.study.as_ref() else {
            return;
        };
        let list: Vec<usize> = study
            .order(self.plan_order)
            .into_iter()
            .filter(|s| list.contains(s) && study.stacks()[*s].displayable)
            .collect();
        let limit = pane::MAX * pane::MAX;
        let n = list.len().min(limit);
        if n == 0 {
            return;
        }
        self.sheet_off();
        self.restore_maximized();
        let mut from = from.unwrap_or(0);
        if from + n > self.panes.len() {
            from = 0;
            if n > self.panes.len() {
                let (r, c) = pane::grid_for(n);
                self.set_grid(r, c);
            }
        }
        for (k, &series) in list.iter().take(n).enumerate() {
            self.assign_to(from + k, series);
        }
        self.activate(from);
        self.status = if list.len() > limit {
            format!("Opened the first {limit} series; the grid holds at most {limit} panes.")
        } else {
            format!("Opened {n} series side by side.")
        };
    }

    /// The visible pane under the pointer (when no menu or dialog is above it).
    pub fn pane_under(&self) -> Option<usize> {
        if self.dialog.is_some() {
            return None;
        }
        let ppp = self.ctx.pixels_per_point();
        let at = egui::pos2(self.cursor.0 as f32 / ppp, self.cursor.1 as f32 / ppp);
        if self
            .ctx
            .layer_id_at(at)
            .is_some_and(|l| l.order != egui::Order::Background)
        {
            return None;
        }
        (0..self.panes.len())
            .find(|&i| self.visible(i) && self.panes[i].viewport.contains(self.cursor))
    }

    pub fn press(&mut self, button: Button) {
        if self.browse.is_some() {
            return;
        }
        // Any press clears the temporary region (C++ event filter).
        self.link.region = None;
        self.redraw();
        self.validate_measure();
        if self.drag.is_some()
            || self.held.is_some()
            || self.moving.is_some()
            || self.inking()
            || self.popup_open()
        {
            return;
        }
        let Some(index) = self.pane_under() else {
            return;
        };
        // An empty cell on the last page of the tiled view cannot be selected.
        if self.sheet.is_some() && !self.panes[index].assigned {
            return;
        }
        // A click (with any button) activates the pane.
        self.activate(index);
        self.picked = Some(self.panes[index].id);
        self.redraw();
        // Armed free rotation: a left press without Shift starts the drag (C++ `mousePressEvent`).
        if self.fine_armed
            && button == Button::Left
            && self.modifiers != ModifiersState::SHIFT
            && self.panes[index].shown.is_some()
        {
            self.double.forget();
            let start = self.panes[index].look.turn.fine;
            self.fine_drag = Some((self.panes[index].id, f64::from(start), None, start));
            self.fine_step(self.cursor);
            return;
        }
        let (ctrl, shift) = (self.modifiers.control_key(), self.modifiers.shift_key());
        let armed = self.box_armed_on(index);
        let id = self.panes[index].id;
        let mods = self.modifiers;
        let left = button == Button::Left;
        let exact_ctrl = left && mods == ModifiersState::CONTROL;
        if !exact_ctrl {
            self.link.group.clear();
        }
        // Exactly Ctrl+Shift+left is the temporary pen: it comes before Shift navigation, Ctrl
        // move, group and maximise.
        if left && mods == ModifiersState::CONTROL | ModifiersState::SHIFT {
            self.double.forget();
            self.box_armed = false;
            self.ink_press(index);
            return;
        }
        let now = Instant::now();
        let plain = !ctrl && !shift && !mods.alt_key() && !armed;
        if button != Button::Left {
            self.double.forget();
        } else {
            let double = self.double.is_double(id, self.cursor, now);
            let maximize = self.double.press(id, self.cursor, now, plain);
            // A second quick press during a click-drawn measurement is not a maximise.
            if plain && self.measure_continue(index, double) {
                return;
            }
            if maximize {
                // Double-click preference (default: maximise / restore the pane).
                match self.mouse.double {
                    crate::prefs::DoubleAct::Maximize => self.toggle_maximize(index),
                    crate::prefs::DoubleAct::Fit => self.act(Act::Fit),
                    crate::prefs::DoubleAct::Nothing => {}
                }
                if self.mouse.double != crate::prefs::DoubleAct::Nothing {
                    return;
                }
            }
        }
        // Pressing on a measurement with Ctrl moves it; it does not trigger group or zoom.
        if left
            && ctrl
            && !armed
            && mods != ModifiersState::CONTROL | ModifiersState::SHIFT
            && self.begin_move(index)
        {
            return;
        }
        if exact_ctrl {
            self.link.ctrl = Some((id, self.cursor));
            return;
        }
        if left && (mods == ModifiersState::ALT || mods == ModifiersState::SHIFT) {
            if let Some(p) = self.inside_picture(index, self.cursor) {
                if mods == ModifiersState::ALT {
                    self.link.selecting = Some(Region {
                        pane: id,
                        first: p,
                        second: p,
                    });
                } else {
                    self.navigate(index, p);
                }
            }
            return;
        }
        if !(left && armed)
            && let Some(kind) = self.measure_tool(index, button)
        {
            self.measure_press(index, button, kind);
            return;
        }
        let pane = &self.panes[index];
        if pane.shown.is_none() {
            return;
        }
        let Some(kind) = (if button == Button::Middle {
            // Middle-button tool preference (default Pan).
            Some(input::middle_drag(self.mouse.middle))
        } else {
            input::drag_kind(button, ctrl, shift, (self.tool, self.right_tool), armed)
        }) else {
            return;
        };
        self.drag = Some(Drag {
            pane: id,
            kind,
            button,
            start: self.cursor,
            last: self.cursor,
            saved: (pane.look.view, pane.look.window_level, pane.look.preset),
            scroll: DragScroll::default(),
            window: WindowDrag::new(Instant::now()),
            places: self
                .panes
                .iter()
                .map(|p| (p.id, p.series, p.slice))
                .collect(),
            sheet_at: self.sheet.as_ref().map(|s| (s.start, s.at)),
        });
    }

    fn clamped_point(&self, pane: u64, at: (f64, f64)) -> Option<(f64, f64)> {
        let index = self.index_of(pane)?;
        let shown = self.panes[index].shown.as_ref()?;
        let p = self.canvas_point(index, at)?;
        Some((
            p.0.clamp(0.0, f64::from(shown.columns)),
            p.1.clamp(0.0, f64::from(shown.rows)),
        ))
    }

    fn logical_distance(&self, a: (f64, f64), b: (f64, f64)) -> f64 {
        (a.0 - b.0).hypot(a.1 - b.1) / f64::from(self.ctx.pixels_per_point())
    }

    /// Whether the pane currently shows a color frame.
    pub fn color_in(&self, index: usize) -> bool {
        self.panes
            .get(index)
            .and_then(|p| p.shown.as_ref())
            .is_some_and(|s| s.color.is_some())
    }

    /// C++ `updateRotationDrag`: a vector closer than 4 px to the image center is ignored; the
    /// angle accumulates.
    fn fine_step(&mut self, at: (f64, f64)) {
        let Some((pane, mut total, last, start)) = self.fine_drag else {
            return;
        };
        let Some(index) = self.index_of(pane) else {
            self.fine_drag = None;
            return;
        };
        let Some(quad) = self.quad_in(index) else {
            return;
        };
        let ppp = f64::from(self.ctx.pixels_per_point());
        let c = (
            quad.rect.x + quad.rect.w / 2.0,
            quad.rect.y + quad.rect.h / 2.0,
        );
        let v = ((at.0 - c.0) / ppp, (at.1 - c.1) / ppp);
        let mut next = None;
        if v.0.hypot(v.1) >= 4.0 {
            if let Some(l) = last.filter(|l| l.0.hypot(l.1) >= 4.0) {
                total += view::drag_degrees(l, v);
            }
            next = Some(v);
        }
        self.fine_drag = Some((pane, total, next, start));
        self.panes[index].look.turn.fine = view::normalized_degrees(total).clamp(-180, 180);
        self.redraw();
    }

    pub fn drag_to(&mut self, at: (f64, f64)) {
        if self.fine_drag.is_some() {
            return self.fine_step(at);
        }
        if let Some((_, start)) = self.link.ctrl
            && self.logical_distance(start, at) > link::CTRL_CLICK_SLOP
        {
            self.link.ctrl = None;
        }
        if let Some(mut region) = self.link.selecting {
            if let Some(p) = self.clamped_point(region.pane, at) {
                region.second = p;
                self.link.selecting = Some(region);
                self.redraw();
            }
            return;
        }
        self.validate_measure();
        if self.ink_drag(at) || self.measure_drag(at) {
            return;
        }
        if self.drag.is_none() {
            self.hover_labels();
        }
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        let Some(index) = self.index_of(drag.pane) else {
            return;
        };
        let (dx, dy) = (at.0 - drag.last.0, at.1 - drag.last.1);
        drag.last = at;
        match drag.kind {
            DragKind::Scroll => {
                // Sensitivities scale only the drag delta (input layer).
                let steps = drag.scroll.steps(dy * input::gains::scroll());
                if steps != 0 {
                    self.scroll_pane(index, steps);
                }
            }
            DragKind::Window if self.color_in(index) => {
                if self.status != COLOR_GRAY {
                    self.status = COLOR_GRAY.into();
                }
            }
            DragKind::Window => {
                let current = self.panes[index]
                    .look
                    .window_level
                    .or_else(|| self.panes[index].shown.as_ref().map(|s| s.window));
                if let Some(current) = current {
                    // Mouse sensitivity is defined in logical pixels (C++ Qt coordinates).
                    let ppp = f64::from(self.ctx.pixels_per_point()) / input::gains::window();
                    let look = &mut self.panes[index].look;
                    look.window_level =
                        Some(
                            drag.window
                                .apply(current, dx / ppp, dy / ppp, Instant::now()),
                        );
                    look.preset = PresetRef::Manual;
                    self.request_pane(index, false);
                }
            }
            DragKind::Pan => {
                let view = &mut self.panes[index].look.view;
                view.pan.0 += dx;
                view.pan.1 += dy;
            }
            DragKind::Zoom => {
                let pane = &mut self.panes[index];
                pane.look.view = view::zoom_at(
                    pane.look.view,
                    pane.viewport,
                    at,
                    (-dy * 0.004 * input::gains::zoom()).exp(),
                );
            }
            DragKind::BoxZoom => {}
        }
        self.drag = Some(drag);
        self.redraw();
    }

    pub fn release(&mut self, button: Button) {
        if button == Button::Left && self.fine_drag.is_some() {
            self.fine_step(self.cursor);
            (self.fine_drag, self.fine_armed) = (None, false);
            self.double.forget();
            return;
        }
        self.validate_measure();
        if button == Button::Left && self.inking() {
            self.ink_stop();
            return;
        }
        if self.measure_release(button) {
            return;
        }
        if button == Button::Left {
            if let Some((pane, start)) = self.link.ctrl.take()
                && self.modifiers == ModifiersState::CONTROL
                && self.logical_distance(start, self.cursor) <= link::CTRL_CLICK_SLOP
                && self.index_of(pane).is_some()
            {
                self.link.toggle_member(pane);
                self.redraw();
                return;
            }
            if let Some(mut region) = self.link.selecting.take() {
                if let Some(p) = self.clamped_point(region.pane, self.cursor) {
                    region.second = p;
                }
                if self.region_is_large_enough(region)
                    && self.index_of(region.pane) == Some(self.active)
                {
                    self.link.region = Some(region);
                }
                self.redraw();
                return;
            }
        }
        if self.drag.as_ref().is_none_or(|d| d.button != button) {
            return;
        }
        if let Some(d) = self.drag.take()
            && d.kind == DragKind::BoxZoom
            && let Some(index) = self.index_of(d.pane)
        {
            let pane = &mut self.panes[index];
            match view::box_zoom(pane.look.view, pane.viewport, d.start, d.last) {
                Some(v) => {
                    pane.look.view = v;
                    // C++ `areaZoomFinished`: with the preference on, return to Scroll; with it
                    // off, wait for the next area in the same pane.
                    self.box_armed = !self.return_to_scroll;
                    if self.return_to_scroll {
                        self.tool = Tool::Scroll;
                    }
                    self.double.box_zoom_done(Instant::now());
                }
                None => {
                    self.box_armed = false;
                    self.status = "The zoom area is too small; selection cancelled.".into();
                }
            }
        }
        self.redraw();
    }

    fn region_is_large_enough(&self, region: Region) -> bool {
        let Some(index) = self.index_of(region.pane) else {
            return false;
        };
        let (Some(shown), Some(quad)) = (&self.panes[index].shown, self.quad_in(index)) else {
            return false;
        };
        let ppp = f64::from(self.ctx.pixels_per_point());
        // Rotation preserves length: an extent along the source axes is the same on screen.
        let w = (region.second.0 - region.first.0).abs() / f64::from(shown.columns) * quad.rect.w;
        let h = (region.second.1 - region.first.1).abs() / f64::from(shown.rows) * quad.rect.h;
        w / ppp >= link::REGION_MIN && h / ppp >= link::REGION_MIN
    }

    /// The pane that owns the Area Zoom rectangle.
    pub fn selection_pane(&self) -> Option<u64> {
        self.drag
            .as_ref()
            .filter(|d| d.kind == DragKind::BoxZoom)
            .map(|d| d.pane)
    }

    /// Drag rectangle (Area Zoom).
    pub fn selection(&self) -> Option<((f64, f64), (f64, f64))> {
        self.drag
            .as_ref()
            .filter(|d| d.kind == DragKind::BoxZoom)
            .map(|d| (d.start, d.last))
    }

    /// A check or a measurement is driving the program. The `show` runs hand the window over to the
    /// user once their steps are done.
    fn scripted(&self) -> bool {
        let main = self.smoke.is_some() || self.local.is_some() || self.grid_check.is_some();
        (main && self.options.grid_show.is_none())
            || self.mpr_check.as_ref().is_some_and(|c| !c.shown())
            || self.slab_check.as_ref().is_some_and(|c| !c.shown())
            || self.mpr_life.is_some()
            || self.mpr_latency.is_some()
            || self.mpr_budget.is_some()
            || self.slab_latency.is_some()
            || self.slab_life.is_some()
            || self.mpr_layout.is_some()
    }

    /// Close request of the main window. `true`: exit now. If confirmation is going to be asked,
    /// the MPR is NOT touched (the confirmation may be declined). If × arrives again while the
    /// question is open (double-click), it does not count as confirmation.
    pub fn main_close_requested(&mut self) -> bool {
        if self.smoke.is_some()
            || self.grid_check.is_some()
            || self.local.is_some()
            || self.bench.is_some()
            || !self.fonts_ready
            // 12H.2: a measured run is closed from outside and is not asked.
            || self.probe.on
        {
            self.mpr.close();
            self.slab.close();
            self.cinematic.close();
            self.vessel.close();
            self.volumetry.close();
            self.endo.close();
            true
        } else {
            self.ask_close_app();
            false
        }
    }

    /// TEST: declines the open dialog.
    pub fn test_dismiss_dialog(&mut self) {
        self.dialog = None;
    }

    pub fn ask_close_app(&mut self) {
        // A drag must not continue underneath a dialog.
        self.cancel_gestures();
        if self.dialog != Some(Dialog::CloseApp) {
            self.under = self.dialog.replace(Dialog::CloseApp);
        }
        self.redraw();
    }

    pub fn focus_lost(&mut self) {
        self.stop_cine(crate::cine::Stop::Focus);
        self.cancel_gestures();
        self.modifiers = ModifiersState::empty();
        self.redraw();
    }

    /// TEST: calls the application's event handlers in a real window (NOT operating-system input).
    /// The state returns to its starting point at the end.
    pub fn interaction_checks(&mut self) -> Vec<(&'static str, bool)> {
        let mut out = Vec::new();
        let area = self.pane().viewport;
        let center = (area.x + area.w / 2.0, area.y + area.h / 2.0);
        let notch = |y| MouseScrollDelta::LineDelta(0.0, y);

        self.cursor = center;
        self.wheel_event(notch(-0.4));
        self.wheel_event(notch(-0.4));
        let early = self.pane().slice;
        self.wheel_event(notch(-0.4));
        out.push((
            "the wheel accumulates",
            early == 0 && self.pane().slice == 1,
        ));
        self.modifiers = ModifiersState::SHIFT;
        self.wheel_event(notch(-1.0));
        out.push(("Shift ×5", self.pane().slice == 6));
        self.modifiers = ModifiersState::CONTROL;
        self.wheel_event(notch(1.0));
        out.push((
            "Ctrl+wheel zoom",
            self.pane().look.view.zoom > 1.0 && self.pane().slice == 6,
        ));
        self.press(Button::Left);
        out.push(("Ctrl+drag has no effect", self.drag.is_none()));
        self.modifiers = ModifiersState::empty();
        // The wheel over the series panel does not change the image.
        self.cursor = (10.0, center.1);
        self.wheel_event(notch(-1.0));
        out.push((
            "the wheel has no effect over the panel",
            self.pane().slice == 6,
        ));

        self.cursor = center;
        let view = self.pane().look.view;
        self.press(Button::Middle);
        self.drag_to((center.0 + 30.0, center.1 + 20.0));
        let moved = self.pane().look.view.pan != view.pan;
        self.escape(false);
        out.push((
            "Esc undoes the gesture",
            moved && self.pane().look.view == view && self.drag.is_none() && self.dialog.is_none(),
        ));
        self.press(Button::Middle);
        self.focus_lost();
        self.drag_to((center.0 + 60.0, center.1));
        out.push((
            "a drag ends when focus is lost",
            self.drag.is_none() && self.pane().look.view == view,
        ));
        self.cursor = center;
        self.box_armed = true;
        self.box_pane = self.pane().id;
        self.escape(false);
        out.push((
            "Esc cancels the armed area zoom",
            !self.box_armed && self.dialog.is_none(),
        ));
        self.escape(true);
        out.push(("key repeat does not open a dialog", self.dialog.is_none()));
        self.escape(false);
        out.push((
            "Esc while idle asks for confirmation",
            self.dialog == Some(Dialog::ClosePatient),
        ));
        self.escape(true);
        out.push((
            "key repeat does not affect the confirmation",
            self.dialog == Some(Dialog::ClosePatient),
        ));
        self.escape(false);
        out.push((
            "a second Esc cancels",
            self.dialog.is_none() && self.study.is_some(),
        ));

        // Free rotation (C++ `FineRotate`): a quarter turn from the right of the center to below it
        // = +90°, and the mode turns off on release; with the mode armed a second time, Esc returns
        // the drag in progress to its starting angle.
        self.pane_mut().look.view = View::default();
        if let Some(q) = self.quad() {
            let c = (q.rect.x + q.rect.w / 2.0, q.rect.y + q.rect.h / 2.0);
            let ppp = f64::from(self.ctx.pixels_per_point());
            let r = 100.0 * ppp;
            self.act(Act::FineRotate);
            let armed = self.fine_armed;
            self.cursor = (c.0 + r, c.1);
            self.press(Button::Left);
            for k in 1..=9 {
                let a = f64::from(k) * std::f64::consts::FRAC_PI_2 / 9.0;
                self.cursor = (c.0 + r * a.cos(), c.1 + r * a.sin());
                self.drag_to(self.cursor);
            }
            self.release(Button::Left);
            out.push((
                "free rotation: a quarter turn is +90° and the mode turns off on release",
                armed && self.pane().look.turn.fine == 90 && !self.fine_armed,
            ));
            self.act(Act::FineRotate);
            self.cursor = (c.0, c.1 + r);
            self.press(Button::Left);
            self.cursor = (c.0 - r, c.1);
            self.drag_to(self.cursor);
            let mid = self.pane().look.turn.fine;
            self.escape(false);
            out.push((
                "free rotation: Esc returns to the start",
                mid == 180 && self.pane().look.turn.fine == 90 && !self.fine_armed,
            ));
            self.act(Act::Turn(TurnOp::Right));
            out.push((
                "a 90° rotation keeps the fine angle",
                self.pane().look.turn.fine == 90 && self.pane().look.turn.a == 0,
            ));
            self.act(Act::Smooth);
            let sharp = self.quad().is_some_and(|q| !q.smooth);
            self.act(Act::Reset);
            out.push((
                "Reset removes the orientation and leaves pixel scaling alone (C++)",
                self.pane().look.turn == view::Turn::default()
                    && sharp
                    && self.quad().is_some_and(|q| !q.smooth),
            ));
            self.act(Act::Smooth);
            out.push((
                "the B command turns smoothing back on",
                self.quad().is_some_and(|q| q.smooth),
            ));
            self.drag = None;
        }
        // DICOM information is a text snapshot; Esc closes it; it has no identity fields.
        self.act(Act::DicomInfo);
        let text = self.info_text.clone();
        out.push((
            "DICOM information opens (slice, UID, matrix)",
            self.dialog == Some(Dialog::Info)
                && text.contains("Slice:")
                && text.contains("Series Instance UID: ")
                && text.contains("Matrix: ")
                && text.contains("Modality: ")
                && text.contains("SOP Instance UID: "),
        ));
        self.escape(false);
        out.push(("DICOM information closes with Esc", self.dialog.is_none()));
        self.pane_mut().look.view = View::default();
        self.set_slice(0);
        out
    }

    /// TEST: clicks the named button at the level of egui input (NOT the operating-system mouse).
    /// TEST: click with Ctrl or Shift held down (egui event).
    pub fn click_held(&mut self, name: &str, modifiers: egui::Modifiers) -> bool {
        let hold = |app: &mut Self, m| {
            if let Some(s) = app.egui_state.as_mut() {
                let events = &mut s.egui_input_mut().events;
                events.push(egui::Event::ModifiersChanged(m));
            }
        };
        hold(self, modifiers);
        let done = self.click(name);
        hold(self, egui::Modifiers::NONE);
        done
    }

    pub fn click(&mut self, name: &str) -> bool {
        self.click_with(name, egui::PointerButton::Primary)
    }

    /// TEST: an egui right-click on the named area (NOT operating-system input).
    pub fn right_click(&mut self, name: &str) -> bool {
        self.click_with(name, egui::PointerButton::Secondary)
    }

    /// TEST: feeds one key event to egui and draws one frame (NOT operating-system input).
    pub fn egui_key(&mut self, key: egui::Key, pressed: bool) {
        if let Some(state) = self.egui_state.as_mut() {
            state.egui_input_mut().events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        self.draw();
    }

    /// TEST: the egui equivalent of Ctrl+C (the winit layer produces this event), then one frame.
    pub fn egui_copy(&mut self) {
        if let Some(state) = self.egui_state.as_mut() {
            state.egui_input_mut().events.push(egui::Event::Copy);
        }
        self.draw();
    }

    fn click_with(&mut self, name: &str, button: egui::PointerButton) -> bool {
        let Some(pos) = self.hits.iter().find(|h| h.0 == name).map(|h| h.1.center()) else {
            return false;
        };
        for pressed in [true, false] {
            let Some(state) = self.egui_state.as_mut() else {
                return false;
            };
            state.egui_input_mut().events.extend([
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            self.draw();
        }
        // Measurement and drawing transitions of the drop-down menu.
        self.draw();
        self.draw();
        true
    }

    /// TEST: drag with the left button (press, two moves and release in separate frames).
    pub fn egui_drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
        let ppp = f64::from(self.ctx.pixels_per_point());
        for (at, press) in [
            (from, Some(true)),
            (from + (to - from) * 0.5, None),
            (to, None),
            (to, Some(false)),
        ] {
            self.cursor = (f64::from(at.x) * ppp, f64::from(at.y) * ppp);
            if let Some(state) = self.egui_state.as_mut() {
                let events = &mut state.egui_input_mut().events;
                events.push(egui::Event::PointerMoved(at));
                if let Some(pressed) = press {
                    events.push(egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            self.draw();
        }
    }

    pub fn menu_open(&self) -> bool {
        self.popup_open()
    }

    /// TEST: destroys the device; the loss must be detected and the device rebuilt.
    pub fn destroy_device(&mut self) {
        if let Some(p) = &self.presenter {
            p.device.destroy();
        }
        self.redraw();
    }

    pub fn recoveries(&self) -> u32 {
        self.recoveries
    }

    /// TEST: later results wait until they are handed out by `release`.
    pub fn hold_results(&mut self) {
        self.hold = Some(Default::default());
    }

    pub fn held(&self) -> usize {
        self.hold
            .as_ref()
            .map_or(0, std::collections::VecDeque::len)
    }

    /// TEST: applies the oldest held result.
    pub fn release_held(&mut self) {
        if let Some(r) = self
            .hold
            .as_mut()
            .and_then(std::collections::VecDeque::pop_front)
        {
            self.frame(r);
        }
    }

    pub fn stop_holding(&mut self) {
        while self.held() > 0 {
            self.release_held();
        }
        self.hold = None;
    }

    /// TEST: direct access to the event handlers (not operating-system input).
    /// TEST: a state snapshot for finding the cause of a timeout (sequence numbers and counters).
    pub fn diagnose(&self) -> String {
        let pane = self.pane();
        format!(
            "held={} requested={:?} shown={:?} base={} last_seq={} queue={:?} drag={} menu={} \
             dialog={:?} accepted={} rejected={}",
            self.held(),
            pane.wanted.map(|r| r.seq),
            pane.shown.as_ref().map(|s| s.request.seq),
            pane.floor,
            self.seq,
            self.queue.depth(),
            self.drag.is_some(),
            self.popup_open(),
            self.dialog,
            self.accepted,
            self.rejected,
        )
    }

    pub fn start_window_drag(&mut self) {
        let area = self.pane().viewport;
        let center = (area.x + area.w / 2.0, area.y + area.h / 2.0);
        self.cursor = center;
        self.press(Button::Right);
        self.drag_to((center.0 + 90.0, center.1 + 40.0));
    }

    pub fn move_drag(&mut self, dx: f64) {
        self.drag_to((self.cursor.0 + dx, self.cursor.1));
    }

    /// TEST: the error of a request that is already in the past.
    pub fn inject_error(&mut self, request: Request) {
        self.frame(Err((request, "test: late error".into())));
    }

    pub fn escape(&mut self, repeat: bool) {
        // Settings: Esc first cancels key capture or the sub-form, then the window.
        if self.dialog == Some(Dialog::Settings) {
            if !repeat && !self.settings.as_mut().is_some_and(|e| e.escape()) {
                self.act(Act::Confirm(false));
            }
            return self.redraw();
        }
        let region = self.link.region.take().is_some() | self.link.selecting.take().is_some();
        self.link.ctrl = None;
        if region {
            return self.redraw();
        }
        if self.dialog.is_none() && !self.popup_open() && !self.picks.is_empty() {
            self.picks.clear();
            return self.redraw();
        }
        // The grid picker and a drag cancel only themselves on Esc.
        if self.picker.is_some() || self.series_drag.is_some() || self.divider.is_some() {
            (self.picker, self.series_drag, self.divider) = (None, None, None);
            return self.redraw();
        }
        // Free rotation turns off with Esc; a drag in progress returns to its starting angle.
        if self.fine_armed {
            if let Some((pane, _, _, start)) = self.fine_drag.take()
                && let Some(i) = self.index_of(pane)
            {
                self.panes[i].look.turn.fine = start;
            }
            self.fine_armed = false;
            return self.redraw();
        }
        let top = self.dialog.is_some() || self.popup_open();
        // With no menu or dialog, Esc first cancels the drawing or move in progress; the same press
        // does not open the question.
        if !top && self.escape_measure() {
            self.status = "Operation cancelled.".into();
            return self.redraw();
        }
        if !top && self.drag.is_none() && self.scanning.is_some() && !repeat {
            return self.act(Act::CancelScan);
        }
        let gesture = self.drag.is_some() || self.box_armed;
        // With no gesture in progress, Esc first stops cine; the close question comes with the next
        // press.
        if !top && !gesture && !repeat && self.cine.playing().is_some() {
            self.stop_cine(crate::cine::Stop::Escape);
            return self.redraw();
        }
        match input::escape(repeat, top, gesture, self.study.is_some()) {
            // egui closes a drop-down menu with the same Esc; only the dialog is closed here.
            Escape::CloseTop => {
                if self.dialog == Some(Dialog::Export) {
                    self.export_form = None;
                }
                self.dialog = match self.dialog {
                    Some(Dialog::CloseApp) => self.under.take(),
                    Some(Dialog::Update) => self.updates.back.take(),
                    _ => None,
                };
            }
            Escape::CancelGesture => {
                if let Some(d) = self.drag.take()
                    && let Some(index) = self.index_of(d.pane)
                {
                    if let (Some((start, at)), Some(_)) = (d.sheet_at, &self.sheet) {
                        let look = &mut self.pane_mut().look;
                        (look.view, look.window_level, look.preset) = d.saved;
                        self.sheet_share();
                        self.sheet_place(start, at);
                        self.status = "Operation cancelled.".into();
                        return self.redraw();
                    }
                    let pane = &mut self.panes[index];
                    (pane.look.view, pane.look.window_level, pane.look.preset) = d.saved;
                    for (id, series, slice) in d.places {
                        let Some(i) = self.index_of(id) else { continue };
                        let p = &mut self.panes[i];
                        if i != index && (p.series, p.slice) == (series, slice) {
                            continue;
                        }
                        (p.series, p.slice) = (series, slice);
                        // Pending results of a cancelled gesture must not make the view jump back.
                        p.floor = self.seq;
                        if self.visible(i) {
                            self.request_pane(i, false);
                        }
                    }
                }
                self.box_armed = false;
                self.status = "Operation cancelled.".into();
            }
            // C++ `closePaneSeriesWithConfirmation`: the question is about the study of the active
            // pane; the patient's other dates stay open. If an empty pane is active, the question
            // is about the patient tab.
            Escape::AskClose => match self.active_part().map(|p| p.id) {
                Some(id) => self.act(Act::ClosePart(id)),
                None => self.dialog = Some(Dialog::ClosePatient),
            },
            Escape::Nothing => {}
        }
        self.redraw();
    }

    pub fn wheel_event(&mut self, delta: MouseScrollDelta) {
        if self.browse.is_some() {
            return;
        }
        self.link.region = None;
        self.redraw();
        if self.popup_open() {
            return;
        }
        // The wheel first activates the pane under the pointer (C++ `activated`).
        let Some(index) = self.pane_under() else {
            return;
        };
        // In the tiled view the active cell advances with navigation, not with the pointer; the
        // page also turns over an empty cell or one that has not loaded yet.
        let sheet = self.sheet.is_some();
        if !sheet {
            self.activate(index);
        }
        let clip = self.is_clip(index) && !sheet;
        if (self.panes[index].shown.is_none() && !sheet && !clip) || self.box_armed_on(index) {
            return;
        }
        // The wheel direction preference is applied when the units are produced; fractional values
        // of precision wheels and touchpads are kept as they are.
        let units = input::gains::wheel_sign()
            * match delta {
                MouseScrollDelta::LineDelta(_, y) => input::wheel_units(Some(f64::from(y)), None),
                MouseScrollDelta::PixelDelta(p) => input::wheel_units(None, Some(p.y)),
            };
        let (ctrl, shift) = (self.modifiers.control_key(), self.modifiers.shift_key());
        let cursor = self.cursor;
        // What the wheel does without a modifier is a preference; Ctrl+wheel always does the other
        // job.
        let zoom = ctrl != (self.mouse.wheel == crate::prefs::WheelAct::Zoom);
        let step = if shift {
            i64::from(self.mouse.shift_step)
        } else {
            1
        };
        if self.panes[index].shown.is_none() && (zoom || shift) && !sheet {
            return;
        }
        // Over a clip, the wheel without Shift or Alt changes the clip, not the frame (the frame
        // number is kept); frames are controlled by the player below.
        if clip && !zoom && !shift && !self.modifiers.alt_key() {
            let steps = self.panes[index].wheel.turned_steps(units, 1);
            if steps != 0 {
                self.clip_step(index, steps);
            }
            return;
        }
        if let Some(s) = self.sheet.as_mut().filter(|_| !zoom) {
            // The whole grid has a single accumulator; cells do not count separately.
            let steps = s.wheel.turned_steps(units, step);
            if steps != 0 {
                self.scroll_pane(index, steps);
            }
            return;
        }
        let active = self.active;
        let pane = &mut self.panes[index];
        if zoom {
            let view = view::zoom_at(
                pane.look.view,
                pane.viewport,
                cursor,
                input::wheel_zoom_factor(units * input::gains::wheel_zoom()),
            );
            self.panes[if sheet { active } else { index }].look.view = view;
        } else {
            let delta = pane.wheel.slice_steps(units, step);
            if delta != 0 {
                self.scroll_pane(index, delta);
            }
        }
        self.redraw();
    }

    /// TEST: modifier key state.
    pub fn set_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
        // The pen stops when Ctrl or Shift is released.
        if modifiers != ModifiersState::CONTROL | ModifiersState::SHIFT {
            self.ink_stop();
        }
    }

    /// TEST: applies the held results that belong to another study; returns how many were applied.
    pub fn release_stale_thumbs(&mut self) -> usize {
        let Some(held) = self.hold_thumbs.take() else {
            return 0;
        };
        let (stale, current): (Vec<_>, Vec<_>) =
            held.into_iter().partition(|t| t.study != self.study_gen);
        let n = stale.len();
        stale.into_iter().for_each(|t| self.thumb(t));
        self.hold_thumbs = Some(current);
        n
    }

    /// TEST: `(peak, current)` depth of the worker queue.
    pub fn queue_depth(&self) -> (usize, usize) {
        self.queue.depth()
    }

    /// TEST: remaining budget, for memory pressure.
    pub fn budget_left(&self) -> u64 {
        let s = self.manager.snapshot();
        s.hard_limit
            .as_bytes()
            .saturating_sub(s.reserved.as_bytes())
    }

    pub fn hold_budget(&self, bytes: u64) -> Option<Reservation> {
        self.manager
            .try_reserve(ResourceRequest::new(
                ResourceClass::GpuTransfer,
                ResourcePriority::Critical,
                ByteCount::new(bytes),
            ))
            .ok()
    }

    /// Win32 handle of the main window (validated by the platform layer).
    fn owner_handle(&self) -> Option<isize> {
        owner_of(self.window.as_ref()?)
    }

    /// Polls the result of the folder picker without blocking. The selected folder is scanned with
    /// its subfolders; cancelling is silent, and an error is written to the status line.
    pub fn poll_browse(&mut self) {
        let Some(rx) = &self.browse else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                crate::shell::Pick::Failed("The folder picker closed unexpectedly.".into())
            }
        };
        self.browse = None;
        if self.shell.is_system()
            && let Some(w) = &self.window
        {
            w.focus_window();
        }
        match result {
            crate::shell::Pick::Chosen(path) => self.open_paths(vec![PathBuf::from(path)], true),
            crate::shell::Pick::Cancelled => {}
            crate::shell::Pick::Failed(why) => self.notice = why,
        }
        self.redraw();
    }

    pub fn key(&mut self, key: &Key, repeat: bool) {
        // While the folder picker is open (modal), no key reaches the viewer or a form.
        if self.browse.is_some() {
            return;
        }
        if matches!(key, Key::Named(NamedKey::Escape)) {
            return self.escape(repeat);
        }
        if let Some(picker) = &mut self.picker {
            match picker.key(key).map(|(r, c)| picker.choose(r, c)) {
                Some(Some(act)) if !repeat => self.act(act),
                _ => self.redraw(),
            }
            return;
        }
        // A dialog, a menu or a focused text / number box takes the key; it does not leak into a
        // viewing action.
        if self.dialog.is_some() || self.popup_open() || self.ctx.egui_wants_keyboard_input() {
            return;
        }
        self.validate_measure();
        // Canvas keys are fixed; everything else comes from the single command registry.
        let act = match key {
            Key::Named(NamedKey::Enter) if !repeat => return self.finish_polygon(),
            Key::Named(NamedKey::ArrowUp) => return self.scroll_pane(self.active, -1),
            Key::Named(NamedKey::ArrowDown) => return self.scroll_pane(self.active, 1),
            Key::Named(NamedKey::Tab) if self.modifiers.is_empty() => Act::Sync,
            // C++ Ctrl+Tab / Ctrl+Shift+Tab: next / previous patient (tab).
            Key::Named(NamedKey::Tab)
                if self.modifiers.control_key() && !self.modifiers.alt_key() =>
            {
                Act::TabStep(!self.modifiers.shift_key())
            }
            _ => match crate::commands::Chord::from_winit(key, self.modifiers)
                .and_then(|c| self.keys.lookup(c))
            {
                Some(act) => act,
                // In the tiled view these keys move a full page unless the user has assigned them
                // to another command.
                None if self.sheet.is_some() && self.modifiers.is_empty() => match key {
                    Key::Named(NamedKey::PageDown) => {
                        return self.act(Act::Sheet(SheetAct::Page(1)));
                    }
                    Key::Named(NamedKey::PageUp) => {
                        return self.act(Act::Sheet(SheetAct::Page(-1)));
                    }
                    _ => return self.jump_key(key),
                },
                None => return self.jump_key(key),
            },
        };
        if !repeat {
            self.act(act);
        }
    }

    /// Home / End, when not assigned to another command, go to the start and end of the active
    /// pane's scope.
    fn jump_key(&mut self, key: &Key) {
        let end = match key {
            Key::Named(NamedKey::Home) => false,
            Key::Named(NamedKey::End) => true,
            _ => return,
        };
        if self.modifiers.is_empty() && self.pane().assigned {
            let last = self.position_in(self.active).1.saturating_sub(1);
            self.act(Act::PaneSlice(self.active, if end { last } else { 0 }));
        }
    }

    /// Builds the interface; the returned paint list is given to the presentation or to the test
    /// capture.
    pub fn build_ui(&mut self) -> Option<UiPaint> {
        let (shapes, textures, pixels_per_point) = self.run_pass()?;
        Some(UiPaint {
            jobs: self.ctx.tessellate(shapes, pixels_per_point),
            textures,
            pixels_per_point,
        })
    }

    /// A single egui pass: paint list, texture deltas and pixels per point.
    fn run_pass(&mut self) -> Option<(Vec<egui::epaint::ClippedShape>, egui::TexturesDelta, f32)> {
        let window = self.window.clone()?;
        self.mpr_prepare_verdict();
        if !self.fonts_ready {
            return Some((Vec::new(), Default::default(), window.scale_factor() as f32));
        }
        self.validate_measure();
        let state = self.egui_state.as_mut()?;
        let input = state.take_egui_input(&window);
        self.poll_browse();
        let ctx = self.ctx.clone();
        let mut injected = self.ui_act.take();
        // Commands are applied within the pass and the pass is rebuilt: the presented text,
        // orientation and pixels belong to the same state. In the second pass egui does not repeat
        // input events, and it accumulates texture deltas.
        let out = ctx.run_ui(input, |root| {
            self.sheet_share();
            let mut acts = ui::draw(self, root);
            acts.extend(injected.take());
            if !acts.is_empty() {
                for a in acts {
                    self.act(a);
                }
                root.ctx().request_discard("command applied");
            }
        });
        if let Some(state) = self.egui_state.as_mut() {
            let mut platform = out.platform_output;
            Self::take_copy(
                (&self.shell, self.dialog, owner_of(&window)),
                &mut platform,
                &mut self.info_note,
            );
            state.handle_platform_output(&window, platform);
        }
        self.repaint_at = None;
        // While the surface is not delivering frames, the interface's "repaint now" request cannot
        // skip the back-off.
        if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT)
            && !self.backoff.waiting()
        {
            if v.repaint_delay.is_zero() {
                self.asked.set(true);
                window.request_redraw();
            } else {
                // `Duration::MAX` = no request; a sum that overflows becomes `None`.
                self.repaint_at = Instant::now().checked_add(v.repaint_delay);
            }
        }
        Some((out.shapes, out.textures_delta, out.pixels_per_point))
    }

    /// An explicit copy in the DICOM information window (Ctrl+C or "Copy") is written to the
    /// Windows clipboard. This egui-winit version keeps the text internally only. The text is not
    /// stored and not logged.
    fn take_copy(
        (shell, dialog, owner): (&crate::shell::Backend, Option<Dialog>, Option<isize>),
        platform: &mut egui::PlatformOutput,
        note: &mut &'static str,
    ) {
        if dialog != Some(Dialog::Info) {
            return;
        }
        platform.commands.retain(|c| {
            let egui::OutputCommand::CopyText(text) = c else {
                return true;
            };
            if !text.is_empty() {
                *note = match shell.copy_text(owner, text) {
                    Ok(()) => "Copied to the clipboard",
                    Err(why) => why,
                };
            }
            false
        });
    }

    pub(crate) fn draw(&mut self) {
        self.main_draws += 1;
        let size = self.window.as_ref().map(|w| w.inner_size());
        if size.is_none_or(|s| s.width == 0 || s.height == 0) || self.presenter.is_none() {
            return;
        }
        if self.presenter.as_ref().is_some_and(Presenter::lost) {
            self.recover();
            return;
        }
        let id = self.pane().shown.as_ref().map_or(0, |s| s.request.seq);
        self.trace.mark("draw", id, 0);
        self.poll_export();
        self.run_png_export();
        if let Some(e) = self.settings.as_mut() {
            e.poll_transfer();
        }
        // While Settings is open the draft is previewed; if the draft did not change, no work is
        // done.
        self.preview_settings();
        let Some(mut paint) = self.build_ui() else {
            return;
        };
        if self.fonts_ready {
            let now = self.ms();
            self.times.first_layout.get_or_insert(now);
        }
        let quads = self.quads();
        let id = self.pane().shown.as_ref().map_or(0, |s| s.request.seq);
        // Between the interface pass and the pixels, every visible pane must be in the same state.
        let torn = (0..self.panes.len()).any(|i| {
            let p = &self.panes[i];
            self.visible(i) && p.drawn != p.shown.as_ref().map(|s| s.request.seq)
        });
        self.torn += u32::from(torn);
        let Some(presenter) = &mut self.presenter else {
            return;
        };
        presenter.frame_id = id;
        let began = Instant::now();
        let presented = presenter.present(&mut paint, &quads);
        self.probe.presented(began.elapsed());
        match presented {
            Presented::Yes => {
                self.backoff.reset();
                if std::mem::take(&mut self.stalled)
                    && let Some(w) = &self.window
                {
                    w.set_title(TITLE);
                }
                self.presented_seq = id;
                self.cine_presented();
                let now = self.ms();
                if self.times.first_present.is_none() {
                    self.times.first_present = Some(now);
                    self.mark("ilk_sunum");
                }
                if self.panes.iter().any(|p| p.shown.is_some()) {
                    self.times.first_image.get_or_insert(now);
                }
                if let Some(s) = &mut self.smoke {
                    s.presented(
                        self.panes[self.active]
                            .shown
                            .as_ref()
                            .map(|s| s.request.seq),
                        now,
                    );
                }
            }
            Presented::Retry => {
                self.trace.mark("present_retry", id, 0);
                self.redraw();
            }
            Presented::Skipped => self.trace.mark("present_skip", id, 0),
            Presented::TimedOut => {
                self.trace.mark("present_timeout", id, 0);
                if let Some(delay) = self.backoff.next() {
                    let at = Instant::now() + delay;
                    self.repaint_at = Some(self.repaint_at.map_or(at, |t| t.min(at)));
                } else {
                    // Because nothing can be drawn on screen, the state is also shown in the window
                    // title.
                    self.stalled = true;
                    self.status =
                        "The display is not responding; resize or click the window".into();
                    if let Some(w) = &self.window {
                        w.set_title(&format!(
                            "{TITLE} · display not responding, click the window"
                        ));
                    }
                }
            }
        }
    }

    /// TEST: a status line whenever something changes; button centers (physical px) on the first
    /// image.
    fn print_state(&mut self) {
        let Some(shown) = &self.pane().shown else {
            return;
        };
        // No dump is written for a local study (including the folder button and drag and drop).
        if self.study.as_ref().is_some_and(|s| !s.synthetic()) {
            return;
        }
        if self.last_state.is_empty() {
            let ppp = self.ctx.pixels_per_point();
            for (name, r) in &self.hits {
                println!(
                    "hit|{name}|{}|{}",
                    (r.center().x * ppp) as i32,
                    (r.center().y * ppp) as i32
                );
            }
        }
        let line = format!(
            "state tool={:?} box={} series={} slice={} w={:.1} l={:.1} zoom={:.3} pan={:.0},{:.0} drag={} dialog={:?} menu={} side={} thumbs={} sync={} draft={} meas={}",
            self.tool,
            u8::from(self.box_armed),
            self.pane().series,
            shown.request.slice,
            shown.window.1,
            shown.window.0,
            self.pane().look.view.zoom,
            self.pane().look.view.pan.0,
            self.pane().look.view.pan.1,
            u8::from(self.drag.is_some()),
            self.dialog,
            u8::from(self.popup_open()),
            shown.right.unwrap_or('-'),
            self.thumbs_made,
            u8::from(self.link.sync),
            u8::from(self.draft_in(self.active).is_some()),
            self.measures.total(),
        );
        if line != self.last_state {
            println!("{line}");
            self.last_state = line;
        }
    }

    /// 12H.2: the first frame of a start. A hidden window is not asked to paint, so the frame is
    /// drawn here, as soon as the presenter and the font are both there; then the window is shown
    /// and the frame drawn once more, for the size the shown window really has.
    fn first_frame(&mut self) {
        if self.reveal_by.is_none()
            || self.presenter.is_none()
            || !(self.fonts_ready || self.font_failed)
        {
            return;
        }
        self.draw();
        if let (Some(p), Some(by)) = (&self.presenter, self.reveal_by) {
            p.settle(by.saturating_duration_since(Instant::now()));
        }
        self.reveal();
        if let (Some(w), Some(p)) = (&self.window, &mut self.presenter) {
            let size = w.inner_size();
            // A maximized window takes its size only when it is shown.
            p.resize(size.width, size.height);
        }
        self.draw();
    }

    /// 12H.2: the main window becomes visible, once. Also the way out of every failure: a window
    /// that cannot be drawn is still there, with the reason in its title.
    fn reveal(&mut self) {
        if self.reveal_by.take().is_none() {
            return;
        }
        if let Some(w) = &self.window {
            w.set_visible(true);
            self.asked.set(true);
            w.request_redraw();
        }
        self.times.shown = Some(self.ms());
    }

    fn spawn_gpu(&self) {
        let proxy = self.proxy.clone();
        gpu::spawn_init(self.options.present, self.manager.clone(), move |e| {
            let _ = proxy.send_event(Ev::Gpu(e));
        });
    }

    /// Device loss: the old resources are dropped and everything is rebuilt once; a second loss
    /// remains an error.
    fn recover(&mut self) {
        // The MPR surface and textures live on the old device; the window is closed so that it can
        // reopen on the new one.
        self.mpr.close();
        self.mpr.discard_parked();
        self.slab.close();
        self.slab.discard_parked();
        self.slab.set_gpu(None);
        self.vessel.close();
        self.vessel.discard_parked();
        self.volumetry.close();
        self.volumetry.discard_parked();
        self.endo.close();
        self.endo.discard_parked();
        self.endo.set_gpu(None);
        self.cinematic.close();
        self.cinematic.discard_parked();
        self.cinematic.set_gpu(None);
        for i in 0..self.panes.len() {
            self.clear_image(i);
        }
        self.clear_thumbs();
        self.presenter = None;
        let _ = self.gpu_tx.send(None);
        // The egui textures stayed on the old device: context and font are set up again.
        self.ctx = egui::Context::default();
        if let Some(window) = &self.window {
            self.egui_state = Some(ui::state(&self.ctx, window));
        }
        if let Some(font) = &self.font {
            ui::install(&self.ctx, font.clone());
        }
        self.recoveries += 1;
        if self.recoveries > 1 {
            self.fail("the graphics device was lost again; restart the application".into());
            return;
        }
        self.status = "Rebuilding the graphics device…".into();
        self.spawn_gpu();
    }

    pub fn frame(&mut self, result: Result<Output, (Request, String)>) {
        match result {
            Ok(out) => {
                self.trace
                    .mark("publish", out.request.seq, out.decodes.physical);
                self.count_decodes(out.decodes);
                self.bytes_read = out.bytes_read;
                self.peak_queue_depth = out.peak_queue_depth;
                self.gpu_uploads = out.gpu_uploads;
                self.gpu_stats = out.gpu_stats;
                self.cpu_fallbacks += u64::from(out.fallback.is_some());
                self.gpu_draws = out.gpu_draws;
                // A result is given only to the pane that asked for it, and only if that pane is
                // still waiting for the same thing.
                let target = self.index_of(out.request.pane).filter(|&i| {
                    let p = &self.panes[i];
                    p.wanted.as_ref().is_some_and(|w| {
                        accept(
                            &out.request,
                            p.shown.as_ref().map(|s| &s.request),
                            w,
                            p.floor,
                        )
                    })
                });
                let Some(index) = target else {
                    self.rejected += 1;
                    self.trace.mark("reject", out.request.seq, 0);
                    return;
                };
                if let Some(s) = &mut self.smoke {
                    s.timing(out.decode_time, out.render_time);
                }
                let Some(p) = &mut self.presenter else { return };
                let gpu_pixels = matches!(out.pixels, Pixels::Gpu(_));
                if let Err(e) = p.set_image(out.request.pane, out.pixels, out.columns, out.rows) {
                    // The presentation texture could not be allocated: the pane must not look
                    // "current" with the old image.
                    self.clear_image(index);
                    self.panes[index].error = e.clone();
                    self.fail(e);
                    return;
                }
                self.accepted += 1;
                if let Some(log) = &mut self.accept_log {
                    let p = &self.panes[index];
                    log.push(Accepted {
                        pane: p.id,
                        previous: p.shown.as_ref().map(|s| s.request.slice),
                        slice: out.request.slice,
                        target: p.slice,
                        at: Instant::now(),
                    });
                }
                self.trace
                    .mark("accept", out.request.seq, u64::from(gpu_pixels));
                self.panes[index].error.clear();
                self.panes[index].shown = Some(Shown {
                    request: out.request,
                    columns: out.columns,
                    rows: out.rows,
                    spacing: out.spacing,
                    spacing_assumed: out.spacing_assumed,
                    lossy: out.lossy,
                    lossy_recorded: out.lossy_recorded,
                    right: out.right,
                    axes: out.axes,
                    auto_window: out.auto_window,
                    window: out.window,
                    reference: out.reference.map(Arc::new),
                    gpu_pixels,
                    color: out.color,
                });
                self.status = out.fallback.map_or_else(String::new, |f| {
                    format!("The GPU pixel path failed, using the CPU: {f}")
                });
                self.validate_measure();
                self.retry_roi(index);
                if index == self.active {
                    self.refresh_info();
                }
                self.redraw();
            }
            Err((request, e)) => {
                let target = self
                    .index_of(request.pane)
                    .filter(|&i| is_current_error(&request, self.panes[i].wanted.as_ref()));
                if let Some(index) = target {
                    if self.clip_failed(index, &request, &e) {
                        return;
                    }
                    let at = self
                        .place_in(index, request.series, request.slice)
                        .map_or(request.slice, |p| p.position);
                    self.clear_image(index);
                    self.panes[index].error = e.clone();
                    let cine = self.cine.failed(request.pane, at);
                    self.fail(e.clone());
                    if cine {
                        // Playback stops and the reason is shown; the user can go to a valid frame
                        // manually.
                        self.status = format!("{}: {e}", crate::cine::Stop::Failed.text());
                    }
                } else {
                    self.trace.mark("stale_error", request.seq, 0);
                }
            }
        }
    }

    pub fn fail(&mut self, message: String) {
        eprintln!("error: {message}");
        self.status = message.clone();
        self.failures.push(message);
        self.redraw();
    }

    fn gpu_event(&mut self, event: InitEvent) {
        match event {
            InitEvent::NeedSurface(instance, reply) => {
                let now = self.ms();
                self.times.surface.get_or_insert(now);
                self.gpu_instance = Some(instance.clone());
                let surface = self
                    .window
                    .clone()
                    .ok_or_else(|| "no window".to_string())
                    .and_then(|w| instance.create_surface(w).map_err(|e| e.to_string()));
                let _ = reply.send(surface);
            }
            InitEvent::Ready(ready) => {
                let Some(window) = self.window.clone() else {
                    return;
                };
                let now = self.ms();
                self.times.device.get_or_insert(now);
                self.adapter_attempts = ready.attempts.clone();
                let size = window.inner_size();
                let software = ready.info.software;
                let (budget_mib, model_mib) =
                    auto_budget(self.options.gpu_budget_mib, &ready.info.device_type);
                self.trace.mark("gpu_budget_mib", budget_mib, model_mib);
                if let Some(m) = window.current_monitor() {
                    let hz = u64::from(m.refresh_rate_millihertz().unwrap_or(0));
                    self.trace.mark("monitor_mhz", hz, 0);
                }
                self.trace
                    .mark("client_px", u64::from(size.width), u64::from(size.height));
                self.trace
                    .mark("scale_percent", (window.scale_factor() * 100.0) as u64, 0);
                match Presenter::new(
                    *ready,
                    self.gpu_instance.take(),
                    self.manager.clone(),
                    (size.width, size.height),
                ) {
                    Ok((mut presenter, transport)) => {
                        presenter.trace = self.trace.clone();
                        presenter.keep = self.options.bench.is_some();
                        if self.options.immediate {
                            presenter.immediate();
                        }
                        // On a software adapter the Auto pixel path stays on the CPU.
                        let use_gpu = match self.options.pixels {
                            PixelPath::Gpu => !software,
                            PixelPath::Auto => !software,
                            PixelPath::Cpu => false,
                        };
                        let cache = use_gpu.then(|| {
                            std::sync::Arc::new(engine::gpu_cache(
                                transport,
                                &self.manager,
                                budget_mib,
                                model_mib,
                            ))
                        });
                        self.slab.set_gpu(cache.clone());
                        self.cinematic.set_gpu(cache.clone());
                        self.endo.set_gpu(cache.clone());
                        let _ = self.gpu_tx.send(cache);
                        if self.options.pixels == PixelPath::Gpu && software {
                            self.fail(
                                "the GPU pixel path cannot be selected with software \
                                       presentation"
                                    .into(),
                            );
                        }
                        self.presenter = Some(presenter);
                        self.status.clear();
                        let now = self.ms();
                        self.times.gpu_ready.get_or_insert(now);
                        self.request_all();
                    }
                    Err(e) => {
                        // There is no console and the interface cannot be drawn either: the reason
                        // goes into the title.
                        if let Some(w) = &self.window {
                            w.set_title(&format!("{TITLE} · {e}"));
                        }
                        self.fail(e);
                        // Nothing can be drawn: the title says why, in a window that is there.
                        self.reveal();
                    }
                }
                self.redraw();
                self.first_frame();
            }
            InitEvent::Failed(attempts) => {
                self.adapter_attempts = attempts.clone();
                self.fail(format!(
                    "The display could not be initialised: {}",
                    attempts.join("; ")
                ));
                // There is no surface to draw text into the window: the reason goes into the title
                // and to stderr.
                if let Some(w) = &self.window {
                    w.set_title(&format!("{TITLE} · the display could not be initialised"));
                }
                self.reveal();
            }
        }
    }
}

impl App {
    /// MPR eligibility of the active pane's stack (cached; reads no file).
    pub(crate) fn mpr_stack(&self) -> Option<usize> {
        let study = self.study.as_ref()?;
        let pane = self.panes.get(self.active)?;
        (pane.assigned && study.part_of(pane.series).is_some()).then_some(pane.series)
    }

    /// Toolbar: whether the MPR can open (regular spacing, or the experimental irregular-spacing
    /// path when its option is on).
    pub fn mpr_enabled(&self) -> bool {
        self.mpr_regular_enabled()
            || (self.presenter.is_some()
                && self.mpr_stack().is_some_and(|k| {
                    matches!(self.mpr.cached_irregular(self.study_gen, k), Some(Ok(_)))
                }))
    }

    /// Regular volume only: MIP, MinIP and 3D depend on this rule (the experimental irregular path
    /// does not enable them).
    pub fn mpr_regular_enabled(&self) -> bool {
        self.presenter.is_some()
            && self
                .mpr_stack()
                .is_some_and(|k| matches!(self.mpr.cached_verdict(self.study_gen, k), Some(Ok(_))))
    }

    /// The reason in the button's tooltip (while disabled).
    pub fn mpr_reason(&self) -> String {
        if self.study.is_none() {
            return "no study is open".into();
        }
        if self.presenter.is_none() {
            return "the display is not ready".into();
        }
        let Some(k) = self.mpr_stack() else {
            return "no stack is selected".into();
        };
        match (
            self.mpr.cached_verdict(self.study_gen, k),
            self.mpr.cached_irregular(self.study_gen, k),
        ) {
            (Some(Err(e)), Some(Err(i))) => format!("{e}; {i}"),
            (Some(Err(e)), _) => e.clone(),
            _ => "no stack is selected".into(),
        }
    }

    /// Before the interface pass: the eligibility of the active stack is computed once.
    fn mpr_prepare_verdict(&mut self) {
        let Some(k) = self.mpr_stack() else { return };
        let Some(study) = &self.study else { return };
        if self.mpr.cached_verdict(self.study_gen, k).is_some() {
            return;
        }
        let stack = &study.stacks()[k];
        // `Hub::verdict` also caches a negative answer: the stack is not analysed again on every
        // pass.
        match &stack.volume {
            Some(key) if stack.displayable && !stack.conflict => {
                if let Some(part) = study.part_of(k) {
                    let _ = self
                        .mpr
                        .verdict(self.study_gen, k, &part.catalog.index, key);
                }
            }
            _ => self.mpr.insert_verdict(
                self.study_gen,
                k,
                Err("MPR is not available: the stack cannot be displayed".to_string()),
            ),
        }
    }

    fn request_mpr(&mut self) {
        let Some(k) = self.mpr_stack() else { return };
        if !self.mpr_enabled() {
            self.status = self.mpr_reason();
            return;
        }
        let Some(study) = &self.study else { return };
        let stack = &study.stacks()[k];
        let Some(key) = stack.volume.clone() else {
            return;
        };
        // If a window is already open for the same series, it is not rebuilt.
        // If it is showing an error, it is closed and tried again.
        if (self.mpr.window.as_ref()).is_some_and(|w| w.series == key && w.failure().is_none()) {
            if let Some(w) = &self.mpr.window {
                w.window.focus_window();
            }
            return;
        }
        let Some(want) = self.view_want(k) else {
            return;
        };
        // A second press of the same key is not a new session but the window of the same series.
        self.mpr.close();
        self.mpr.want = Some(want);
    }

    /// The series of the active pane as a volume view opens it.
    pub(crate) fn view_want(&self, k: usize) -> Option<crate::mpr::Want> {
        let study = self.study.as_ref()?;
        let stack = &study.stacks()[k];
        let key = stack.volume.clone()?;
        let pane = &self.panes[self.active];
        let window = pane
            .look
            .window_level
            .or_else(|| pane.shown.as_ref().map(|s| s.window));
        Some(crate::mpr::Want {
            index: study.part_of(k)?.catalog.index.clone(),
            key,
            label: stack.label.clone(),
            window,
            invert: pane.look.invert,
            start: pane
                .shown
                .as_ref()
                .and_then(|s| stack.slices.get(s.request.slice))
                .and_then(|s| s.plane.as_ref())
                .map(|p| p.origin().0),
        })
    }

    fn mpr_service(&mut self, el: &ActiveEventLoop) {
        // Device loss: leaving recovery to the main window's paint is not enough (the main window
        // may be minimised or covered); it is also checked here while the MPR is open.
        if self.mpr.window.is_some() && self.presenter.as_ref().is_some_and(Presenter::lost) {
            self.recover();
        }
        if let Some(w) = self.mpr.window.as_mut() {
            w.tick();
        }
        if let Some(w) = &self.mpr.window
            && w.close_requested
        {
            self.mpr.close();
        }
        let Some(want) = self.mpr.want.take() else {
            return;
        };
        let Some(presenter) = &self.presenter else {
            self.status = "The display is not ready for MPR".into();
            return;
        };
        let kind = match crate::mpr::decide(&want.index, &want.key, self.options.irregular_mpr) {
            Ok(k) => k,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let provider = self
            .mpr
            .provider(&self.manager, self.reclaim.get().cloned());
        self.volumes.get_or_init(|| Arc::downgrade(&provider));
        let volume_id = self.mpr.next_volume_id();
        let parked = self.mpr.take_parked();
        let args = crate::mpr::OpenArgs {
            parked,
            el,
            proxy: self.proxy.clone(),
            presenter,
            manager: self.manager.clone(),
            font: self.font.clone(),
            provider,
            want,
            kind,
            reclaim: self.reclaim.get().cloned(),
            volume_id,
            size: self.options.mpr_size,
            maximized: self.window.as_ref().is_some_and(|w| w.is_maximized()),
        };
        match crate::mpr::MprWindow::open(args) {
            Ok(w) => {
                self.mpr.opens += 1;
                self.mpr.window = Some(w);
            }
            Err(e) => {
                self.mpr.last_error = e.clone();
                self.fail(e);
            }
        }
    }

    /// The active pane's series in the MIP / MinIP window; same loader conditions as MPR.
    pub fn request_mip(&mut self) {
        let Some(k) = self.mpr_stack() else { return };
        if !self.mpr_regular_enabled() {
            self.status = self.mpr_reason();
            return;
        }
        let Some(want) = self.view_want(k) else {
            return;
        };
        // A window that shows an error is closed and tried again.
        if (self.slab.window.as_ref())
            .is_some_and(|w| matches!(w.phase, crate::slab::Phase::Failed(_)))
        {
            self.slab.close();
        }
        if self
            .slab
            .window
            .as_ref()
            .is_some_and(|w| w.series == want.key)
        {
            if let Some(w) = &self.slab.window {
                w.window.focus_window();
            }
            return;
        }
        self.slab.close();
        self.slab.want = Some(crate::slab::Want {
            index: want.index,
            key: want.key,
            label: want.label,
            window: want.window,
            invert: want.invert,
            start: want.start,
        });
    }

    fn slab_service(&mut self, el: &ActiveEventLoop) {
        if self.slab.window.is_some() && self.presenter.as_ref().is_some_and(Presenter::lost) {
            self.recover();
        }
        if self.slab.window.as_ref().is_some_and(|w| w.close_requested) {
            self.slab.close();
        }
        if let Some(w) = self.slab.window.as_mut() {
            w.tick();
        }
        let Some(mut want) = self.slab.want.take() else {
            return;
        };
        let Some(presenter) = &self.presenter else {
            self.status = "The display is not ready for MIP".into();
            return;
        };
        let provider = self
            .mpr
            .provider(&self.manager, self.reclaim.get().cloned());
        self.volumes.get_or_init(|| Arc::downgrade(&provider));
        // MONOCHROME1 is drawn inverted; the values stay calibrated.
        if let Ok(plan) = lean_series_volume::assess(&want.index, &want.key) {
            want.invert ^= plan.monochrome1;
        }
        let opened = self.slab.open(
            want,
            el,
            self.proxy.clone(),
            presenter,
            self.manager.clone(),
            self.font.clone(),
            &provider,
            self.options.mpr_size,
            self.window.as_ref().is_some_and(|w| w.is_maximized()),
        );
        if let Err(e) = opened {
            self.slab.last_error = e.clone();
            self.fail(e);
        }
    }

    fn slab_poll(&mut self) {
        if let Some(w) = &mut self.slab.window
            && w.poll()
        {
            w.redraw();
        }
    }

    fn slab_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        if let Some(w) = &self.slab.window
            && !w.typing()
            && let Some(act) = self.aux_key(&event, w.winit_modifiers())
            && self.aux_command(crate::saving::Origin::Slab, &act)
        {
            return;
        }
        if let Some(w) = &mut self.slab.window {
            w.on_event(event, &mut self.slab_click);
        }
        self.slab_service(el);
    }

    /// The active pane's series in the Cinematic Render window; the classic 3D window stays as it is.
    pub fn request_cinematic(&mut self) {
        let Some(k) = self.mpr_stack() else { return };
        if !self.mpr_regular_enabled() {
            self.status = self.mpr_reason();
            return;
        }
        let Some(want) = self.view_want(k) else {
            return;
        };
        // A window that shows an error is closed and tried again.
        if (self.cinematic.window.as_ref())
            .is_some_and(|w| matches!(w.phase, crate::cinematic::Phase::Failed(_)))
        {
            self.cinematic.close();
        }
        if let Some(w) = self.cinematic.window.as_ref()
            && w.series == want.key
        {
            w.window.focus_window();
            return;
        }
        self.cinematic.close();
        self.cinematic.want = Some(crate::slab::Want {
            index: want.index,
            key: want.key,
            label: want.label,
            window: want.window,
            invert: want.invert,
            start: want.start,
        });
    }

    /// The active pane's series in the Vessel Analysis window. An open window keeps its series: a
    /// change is offered there and made by the user.
    pub fn request_vessel(&mut self) {
        let Some(k) = self.mpr_stack() else { return };
        if !self.mpr_regular_enabled() {
            self.status = self.mpr_reason();
            return;
        }
        let Some(want) = self.view_want(k) else {
            return;
        };
        // A window that shows an error is closed and tried again.
        if (self.vessel.window.as_ref())
            .is_some_and(|w| matches!(w.phase, crate::vessel::Phase::Failed(_)))
        {
            self.vessel.close();
        }
        let want = crate::slab::Want {
            index: want.index,
            key: want.key,
            label: want.label,
            window: want.window,
            invert: want.invert,
            start: want.start,
        };
        match self.vessel.window.as_mut() {
            Some(w) => {
                w.offer(want);
                w.window.focus_window();
            }
            None => self.vessel.want = Some(want),
        }
    }

    fn vessel_service(&mut self, el: &ActiveEventLoop) {
        if self.vessel.window.is_some() && self.presenter.as_ref().is_some_and(Presenter::lost) {
            self.recover();
        }
        if let Some(w) = self.vessel.window.as_mut() {
            w.tick();
            if let Some(next) = w.accepted.take() {
                self.vessel.close();
                self.vessel.want = Some(*next);
            } else if w.close_requested {
                self.vessel.close();
            }
        }
        let Some(mut want) = self.vessel.want.take() else {
            return;
        };
        let Some(presenter) = &self.presenter else {
            self.status = "The display is not ready for Vessel Analysis".into();
            return;
        };
        let provider = self
            .mpr
            .provider(&self.manager, self.reclaim.get().cloned());
        self.volumes.get_or_init(|| Arc::downgrade(&provider));
        // MONOCHROME1 is drawn inverted; the values stay calibrated.
        if let Ok(plan) = lean_series_volume::assess(&want.index, &want.key) {
            want.invert ^= plan.monochrome1;
        }
        let opened = self.vessel.open(
            want,
            el,
            self.proxy.clone(),
            presenter,
            self.manager.clone(),
            self.font.clone(),
            &provider,
            self.options.mpr_size,
            self.window.as_ref().is_some_and(|w| w.is_maximized()),
        );
        if let Err(e) = opened {
            self.vessel.last_error = e.clone();
            self.fail(e);
        }
    }

    fn vessel_poll(&mut self) {
        if let Some(w) = &mut self.vessel.window
            && w.poll()
        {
            w.redraw();
        }
    }

    fn vessel_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        if let Some(w) = &self.vessel.window
            && !w.typing()
            && let Some(act) = self.aux_key(&event, w.winit_modifiers())
            && self.aux_command(crate::saving::Origin::Vessel, &act)
        {
            return;
        }
        if let Some(w) = &mut self.vessel.window {
            w.on_event(event, &mut self.slab_click);
        }
        self.vessel_service(el);
        self.volumetry_service(el);
        self.endo_service(el);
    }

    /// The active pane's series in the Volumetry window. An open window keeps its series: a
    /// change is offered there and made by the user.
    pub fn request_volumetry(&mut self) {
        let Some(k) = self.mpr_stack() else { return };
        if !self.mpr_regular_enabled() {
            self.status = self.mpr_reason();
            return;
        }
        let Some(want) = self.view_want(k) else {
            return;
        };
        // A window that shows an error is closed and tried again.
        if (self.volumetry.window.as_ref())
            .is_some_and(|w| matches!(w.phase, crate::volumetry::Phase::Failed(_)))
        {
            self.volumetry.close();
        }
        let want = crate::slab::Want {
            index: want.index,
            key: want.key,
            label: want.label,
            window: want.window,
            invert: want.invert,
            start: want.start,
        };
        match self.volumetry.window.as_mut() {
            Some(w) => {
                w.offer(want);
                w.window.focus_window();
            }
            None => self.volumetry.want = Some(want),
        }
    }

    fn volumetry_service(&mut self, el: &ActiveEventLoop) {
        if self.volumetry.window.is_some() && self.presenter.as_ref().is_some_and(Presenter::lost) {
            self.recover();
        }
        if let Some(w) = self.volumetry.window.as_mut() {
            w.tick();
            if let Some(next) = w.accepted.take() {
                self.volumetry.close();
                self.volumetry.want = Some(*next);
            } else if w.close_requested {
                self.volumetry.close();
            }
        }
        let Some(mut want) = self.volumetry.want.take() else {
            return;
        };
        let Some(presenter) = &self.presenter else {
            self.status = "The display is not ready for Volumetry".into();
            return;
        };
        let provider = self
            .mpr
            .provider(&self.manager, self.reclaim.get().cloned());
        self.volumes.get_or_init(|| Arc::downgrade(&provider));
        // MONOCHROME1 is drawn inverted; the values stay calibrated.
        if let Ok(plan) = lean_series_volume::assess(&want.index, &want.key) {
            want.invert ^= plan.monochrome1;
        }
        if self.volumetry.plan.is_none() {
            self.volumetry.plan = self.window_dir().and_then(crate::winpos::volumetry);
        }
        let opened = self.volumetry.open(
            want,
            el,
            self.proxy.clone(),
            presenter,
            self.manager.clone(),
            self.font.clone(),
            &provider,
            self.options.mpr_size,
            self.window.as_ref().is_some_and(|w| w.is_maximized()),
        );
        if let Err(e) = opened {
            self.volumetry.last_error = e.clone();
            self.fail(e);
        }
        if let Some(w) = self.volumetry.window.as_mut() {
            w.files.shell = Some(self.shell.clone());
            w.files.owner = owner_of(&w.window);
        }
    }

    fn volumetry_poll(&mut self) {
        if let Some(w) = &mut self.volumetry.window
            && w.poll()
        {
            w.redraw();
        }
    }

    fn volumetry_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        if let Some(w) = &self.volumetry.window
            && !w.typing()
            && let Some(act) = self.aux_key(&event, w.winit_modifiers())
            && self.aux_command(crate::saving::Origin::Volumetry, &act)
        {
            return;
        }
        if let Some(w) = &mut self.volumetry.window {
            w.on_event(event, &mut self.slab_click);
        }
        self.volumetry_service(el);
        self.endo_service(el);
    }

    /// The active pane's series in the Virtual Endoscopy window. An open window keeps its series:
    /// a change is offered there and made by the user.
    pub fn request_endo(&mut self) {
        let Some(k) = self.mpr_stack() else { return };
        if !self.mpr_regular_enabled() {
            self.status = self.mpr_reason();
            return;
        }
        let Some(want) = self.view_want(k) else {
            return;
        };
        // A window that shows an error is closed and tried again.
        if (self.endo.window.as_ref())
            .is_some_and(|w| matches!(w.phase, crate::endo::Phase::Failed(_)))
        {
            self.endo.close();
        }
        let want = crate::slab::Want {
            index: want.index,
            key: want.key,
            label: want.label,
            window: want.window,
            invert: want.invert,
            start: want.start,
        };
        match self.endo.window.as_mut() {
            Some(w) => {
                w.offer(want);
                w.window.focus_window();
            }
            None => self.endo.want = Some(want),
        }
    }

    fn endo_service(&mut self, el: &ActiveEventLoop) {
        if self.endo.window.is_some() && self.presenter.as_ref().is_some_and(Presenter::lost) {
            self.recover();
        }
        if let Some(w) = self.endo.window.as_mut() {
            w.tick();
            if let Some(next) = w.accepted.take() {
                self.endo.close();
                self.endo.want = Some(*next);
            } else if w.close_requested {
                self.endo.close();
            }
        }
        let Some(want) = self.endo.want.take() else {
            return;
        };
        let Some(presenter) = &self.presenter else {
            self.status = "The display is not ready for Virtual Endoscopy".into();
            return;
        };
        let provider = self
            .mpr
            .provider(&self.manager, self.reclaim.get().cloned());
        self.volumes.get_or_init(|| Arc::downgrade(&provider));
        let opened = self.endo.open(
            want,
            el,
            self.proxy.clone(),
            presenter,
            self.manager.clone(),
            self.font.clone(),
            &provider,
            self.options.mpr_size,
            self.window.as_ref().is_some_and(|w| w.is_maximized()),
        );
        if let Err(e) = opened {
            self.endo.last_error = e.clone();
            self.fail(e);
        }
    }

    fn endo_poll(&mut self) {
        if let Some(w) = &mut self.endo.window
            && w.poll()
        {
            w.redraw();
        }
    }

    fn endo_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        if let Some(w) = &self.endo.window
            && !w.typing()
            && let Some(act) = self.aux_key(&event, w.winit_modifiers())
            && self.aux_command(crate::saving::Origin::Endo, &act)
        {
            return;
        }
        if let Some(w) = &mut self.endo.window {
            w.on_event(event, &mut self.slab_click);
        }
        self.endo_service(el);
    }

    fn cinematic_service(&mut self, el: &ActiveEventLoop) {
        if self.cinematic.window.is_some() && self.presenter.as_ref().is_some_and(Presenter::lost) {
            self.recover();
        }
        if self
            .cinematic
            .window
            .as_ref()
            .is_some_and(|w| w.close_requested)
        {
            self.cinematic.close();
        }
        if let Some(w) = self.cinematic.window.as_mut() {
            w.tick();
        }
        let Some(want) = self.cinematic.want.take() else {
            return;
        };
        let Some(presenter) = &self.presenter else {
            self.status = "The display is not ready for Cinematic Render".into();
            return;
        };
        let provider = self
            .mpr
            .provider(&self.manager, self.reclaim.get().cloned());
        self.volumes.get_or_init(|| Arc::downgrade(&provider));
        let opened = self.cinematic.open(
            want,
            el,
            self.proxy.clone(),
            presenter,
            self.font.clone(),
            &provider,
            self.options.mpr_size,
            self.window.as_ref().is_some_and(|w| w.is_maximized()),
        );
        if let Err(e) = opened {
            self.cinematic.last_error = e.clone();
            self.fail(e);
        }
    }

    fn cinematic_poll(&mut self) {
        if let Some(w) = &mut self.cinematic.window
            && w.poll()
        {
            w.redraw();
        }
    }

    fn cinematic_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        if let Some(w) = &self.cinematic.window
            && !w.typing()
            && let Some(act) = self.aux_key(&event, w.winit_modifiers())
            && self.aux_command(crate::saving::Origin::Cinematic, &act)
        {
            return;
        }
        if let Some(w) = &mut self.cinematic.window {
            w.on_event(event, &mut self.slab_click);
        }
        self.cinematic_service(el);
    }

    fn mpr_poll(&mut self) {
        if let Some(w) = &mut self.mpr.window
            && w.poll()
        {
            w.redraw();
        }
    }

    /// A save command in an auxiliary window (with the key the user assigned) goes to the view of
    /// that window; the main image is not saved.
    pub(crate) fn aux_command(&mut self, origin: crate::saving::Origin, act: &Act) -> bool {
        use crate::saving::Origin;
        let Act::Export(kind) = act else {
            return self.aux_view_command(origin, act);
        };
        let note = "DICOM copies are exported from the main window.";
        match origin {
            Origin::Mpr => {
                if let Some(w) = self.mpr.window.as_mut() {
                    match kind {
                        ExportKind::Png => w.save.asked = Some(Instant::now()),
                        ExportKind::Dicom => w.say(note.into()),
                    }
                }
            }
            Origin::Slab => {
                if let Some(w) = self.slab.window.as_mut() {
                    match kind {
                        ExportKind::Png => w.save.asked = Some(Instant::now()),
                        ExportKind::Dicom => {
                            w.save.note = note.into();
                            w.window.request_redraw();
                        }
                    }
                }
            }
            Origin::Cinematic => {
                if let Some(w) = self.cinematic.window.as_mut() {
                    match kind {
                        ExportKind::Png => w.save.asked = Some(Instant::now()),
                        ExportKind::Dicom => w.save.note = note.into(),
                    }
                    w.redraw();
                }
            }
            Origin::Vessel => {
                if let Some(w) = self.vessel.window.as_mut() {
                    match kind {
                        ExportKind::Png => w.save.asked = Some(Instant::now()),
                        ExportKind::Dicom => w.save.note = note.into(),
                    }
                    w.redraw();
                }
            }
            Origin::Volumetry => {
                if let Some(w) = self.volumetry.window.as_mut() {
                    match kind {
                        ExportKind::Png => w.save.asked = Some(Instant::now()),
                        ExportKind::Dicom => w.file(crate::volumetry::files::Do::Save),
                    }
                    w.redraw();
                }
            }
            Origin::Endo => {
                if let Some(w) = self.endo.window.as_mut() {
                    match kind {
                        ExportKind::Png => w.save.asked = Some(Instant::now()),
                        ExportKind::Dicom => w.save.note = note.into(),
                    }
                    w.redraw();
                }
            }
            Origin::Main => return false,
        }
        true
    }

    /// A key the user assigned does the job of the same name in an auxiliary window (C++: shared
    /// MPR shortcuts). A command that has no counterpart in that window returns `false`, and the
    /// key is left to the window itself.
    fn aux_view_command(&mut self, origin: crate::saving::Origin, act: &Act) -> bool {
        use crate::mpr::paint::Act as M;
        use crate::saving::Origin;
        use lean_mpr::measure::Tool as Measure;
        match origin {
            Origin::Mpr => {
                let to = match act {
                    Act::Preset(r) => M::Preset(*r),
                    Act::Tool(Tool::Scroll) => M::Tool(Measure::None),
                    Act::Tool(Tool::Measure(Kind::Length)) => M::Tool(Measure::Distance),
                    Act::Lines => M::Guides,
                    Act::Fit => M::Fit,
                    Act::Reset => M::ResetWindow,
                    Act::Invert => M::Invert,
                    Act::ClearSlice => M::ClearMeasures,
                    _ => return false,
                };
                if let Some(w) = self.mpr.window.as_mut() {
                    w.act(to);
                }
            }
            Origin::Slab => {
                let Some(w) = self.slab.window.as_mut() else {
                    return false;
                };
                match act {
                    Act::Fit => w.fit(),
                    Act::Invert if !w.page3d => w.toggle_invert(),
                    _ => return false,
                }
            }
            Origin::Cinematic => match (act, self.cinematic.window.as_mut()) {
                (Act::Fit, Some(w)) => w.fit(),
                _ => return false,
            },
            Origin::Vessel => match (act, self.vessel.window.as_mut()) {
                (Act::Fit, Some(w)) => w.fit(),
                (Act::Undo, Some(w)) => w.undo(),
                (Act::Invert, Some(w)) => w.invert(),
                (Act::Reset, Some(w)) => w.reset_window(),
                (Act::Preset(r), Some(w)) => w.preset(*r),
                _ => return false,
            },
            Origin::Volumetry => match (act, self.volumetry.window.as_mut()) {
                (Act::Fit, Some(w)) => w.fit(),
                (Act::Undo, Some(w)) => w.undo(),
                (Act::Invert, Some(w)) => w.invert(),
                (Act::Reset, Some(w)) => w.reset_window(),
                (Act::Preset(r), Some(w)) => w.preset(*r),
                _ => return false,
            },
            Origin::Endo => match (act, self.endo.window.as_mut()) {
                (Act::Undo, Some(w)) => w.undo(),
                _ => return false,
            },
            Origin::Main => return false,
        }
        true
    }

    /// The command a key event maps to (repeats and text input do not count).
    fn aux_key(&self, event: &WindowEvent, mods: ModifiersState) -> Option<Act> {
        let WindowEvent::KeyboardInput {
            event,
            is_synthetic: false,
            ..
        } = event
        else {
            return None;
        };
        if event.state != ElementState::Pressed || event.repeat {
            return None;
        }
        self.keys.lookup(crate::commands::Chord::from_winit(
            &letter(&event.logical_key),
            mods,
        )?)
    }

    fn mpr_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        if let Some(w) = &self.mpr.window
            && !w.typing()
            && let Some(act) = self.aux_key(&event, w.modifiers())
            && self.aux_command(crate::saving::Origin::Mpr, &act)
        {
            return;
        }
        let flow = match &mut self.mpr.window {
            Some(w) => w.on_event(event),
            None => return,
        };
        if matches!(flow, crate::mpr::Flow::Close) {
            self.mpr.close();
        }
        self.mpr_service(el);
    }
}

/// Events that come from a hand on the mouse or the keyboard.
fn real_input(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorEntered { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::KeyboardInput { .. }
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::Focused(_)
    )
}

impl ApplicationHandler<Ev> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // 12H.2: hidden until the first finished frame; an unpainted window is white.
        let mut attributes = Window::default_attributes()
            .with_title(TITLE)
            .with_visible(false)
            .with_inner_size(LogicalSize::new(self.options.size.0, self.options.size.1))
            .with_min_inner_size(LogicalSize::new(480.0, 320.0));
        // Last size and position (preference); a window on a display that is no longer connected
        // opens at the default position.
        if let Some(place) = self.window_dir().and_then(crate::winpos::load) {
            let screens: Vec<_> = el
                .available_monitors()
                .map(|m| {
                    let (at, size) = (m.position(), m.size());
                    (at.x, at.y, size.width, size.height)
                })
                .collect();
            if place.reachable(&screens) {
                attributes = attributes
                    .with_inner_size(winit::dpi::PhysicalSize::new(place.w, place.h))
                    .with_position(winit::dpi::PhysicalPosition::new(place.x, place.y));
            }
            attributes = attributes.with_maximized(place.maximized);
            self.place = Some(place);
        }
        match el.create_window(crate::brand::dress(attributes)) {
            Ok(w) => {
                let window = Arc::new(w);
                self.egui_state = Some(ui::state(&self.ctx, &window));
                self.window = Some(window);
                self.times.window = Some(self.ms());
                self.reveal_by = Some(Instant::now() + REVEAL_LATEST);
                self.spawn_gpu();
                if self.options.demo {
                    self.open_demo();
                } else if let Some(path) = self.options.open.take() {
                    self.open_paths(vec![path], self.recursive_default);
                }
            }
            Err(e) => {
                self.fail(format!("the window could not be opened: {e}"));
                el.exit();
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Ev) {
        match event {
            Ev::Update(e) => self.update_event(*e),
            Ev::Mpr => self.mpr_poll(),
            Ev::Slab => self.slab_poll(),
            Ev::Cinematic => self.cinematic_poll(),
            Ev::Vessel => self.vessel_poll(),
            Ev::Volumetry => self.volumetry_poll(),
            Ev::Endo => self.endo_poll(),
            Ev::Font(Ok(bytes)) => {
                self.times.font = Some(self.ms());
                ui::install(&self.ctx, bytes.clone());
                self.font = Some(bytes);
                self.fonts_ready = true;
                self.redraw();
                self.first_frame();
            }
            Ev::Font(Err(e)) => {
                self.times.font = Some(self.ms());
                self.font_failed = true;
                self.fail(format!("the font could not be read: {e}"));
                self.first_frame();
            }
            Ev::Gpu(e) => self.gpu_event(e),
            Ev::Roi(d) => match &mut self.hold_roi {
                Some(held) => held.push(*d),
                None => self.roi_done(*d),
            },
            Ev::Open(e) => self.open_event(*e),
            Ev::Thumb(t) => match &mut self.hold_thumbs {
                Some(held) => held.push(*t),
                None => self.thumb(*t),
            },
            Ev::Frame(result) => match &mut self.hold {
                Some(held) => held.push_back(*result),
                None => self.frame(*result),
            },
            Ev::Input(k) => {
                if let Some(mut bench) = self.bench.take() {
                    bench.external(self, k);
                    self.bench = Some(bench);
                }
            }
        }
        self.mpr_service(el);
        self.slab_service(el);
        self.cinematic_service(el);
        self.vessel_service(el);
        self.volumetry_service(el);
        self.endo_service(el);
        self.peak_reserved = self.peak_reserved.max(self.reserved());
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        // A scripted run feeds its own input straight to the handlers; the real mouse and keyboard
        // must not disturb the result, in the tool windows either (a pointer that crossed the MPR
        // window failed its idle-repaint counts, 14C.1).
        if self.scripted() && real_input(&event) {
            return;
        }
        if self
            .mpr
            .window
            .as_ref()
            .is_some_and(|m| m.window.id() == _id)
        {
            self.mpr_event(el, event);
            return;
        }
        if self
            .slab
            .window
            .as_ref()
            .is_some_and(|m| m.window.id() == _id)
        {
            self.slab_event(el, event);
            return;
        }
        if self
            .cinematic
            .window
            .as_ref()
            .is_some_and(|m| m.window.id() == _id)
        {
            self.cinematic_event(el, event);
            return;
        }
        if self
            .vessel
            .window
            .as_ref()
            .is_some_and(|m| m.window.id() == _id)
        {
            self.vessel_event(el, event);
            return;
        }
        if self
            .volumetry
            .window
            .as_ref()
            .is_some_and(|m| m.window.id() == _id)
        {
            self.volumetry_event(el, event);
            return;
        }
        if self
            .endo
            .window
            .as_ref()
            .is_some_and(|m| m.window.id() == _id)
        {
            self.endo_event(el, event);
            return;
        }
        if self.mpr.is_parked(_id)
            || self.slab.is_parked(_id)
            || self.cinematic.is_parked(_id)
            || self.vessel.is_parked(_id)
            || self.volumetry.is_parked(_id)
            || self.endo.is_parked(_id)
        {
            return;
        }
        // When the pointer is not really inside the window, Windows reports "left" right after a
        // posted click.
        if self.options.test_events && matches!(event, WindowEvent::CursorLeft { .. }) {
            return;
        }
        // A plain Tab belongs to the viewer; while a dialog or menu is open it remains egui's focus
        // key.
        let own_tab = self.dialog.is_none()
            && !self.popup_open()
            && self.modifiers.is_empty()
            && matches!(&event, WindowEvent::KeyboardInput { event, .. }
                if event.logical_key == Key::Named(NamedKey::Tab));
        // `--test-events`: the source of every event that may change the tool is traced.
        if self.options.test_events {
            let seen = match &event {
                WindowEvent::KeyboardInput {
                    event,
                    is_synthetic,
                    ..
                } => Some(format!(
                    "key {:?} {:?} synthetic={is_synthetic} physical={:?} mods={:?}",
                    event.logical_key, event.state, event.physical_key, self.modifiers
                )),
                WindowEvent::MouseInput { state, button, .. } => {
                    Some(format!("mouse {button:?} {state:?} at={:?}", self.cursor))
                }
                WindowEvent::Focused(on) => Some(format!("focus {on}")),
                WindowEvent::MouseWheel { delta, .. } => Some(format!("wheel {delta:?}")),
                _ => None,
            };
            if let Some(seen) = seen {
                println!("ev|{_id:?}|{seen}|tool={:?}", self.tool);
            }
        }
        // While the folder picker is open the interface receives no keys or mouse input either
        // (Windows disables the owner anyway).
        let picker_modal = self.browse.is_some()
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
            );
        if !own_tab
            && !picker_modal
            && let (Some(state), Some(window)) = (self.egui_state.as_mut(), self.window.as_ref())
            && !matches!(event, WindowEvent::RedrawRequested)
            && state.on_window_event(window, &event).repaint
        {
            self.asked.set(true);
            window.request_redraw();
        }
        match event {
            // A local folder is not opened in modes that save automatically.
            WindowEvent::DroppedFile(path)
                if self.smoke.is_none()
                    && self.grid_check.is_none()
                    && self.local.is_none()
                    && self.bench.is_none()
                    && self.options.capture.is_none() =>
            {
                self.drop_path(path);
            }
            WindowEvent::CloseRequested => {
                if self.main_close_requested() {
                    el.exit();
                }
            }
            WindowEvent::Moved(_) => {
                self.place_dirty = true;
                self.moved_at = Some(Instant::now());
                self.probe.moved += 1;
                if self.probe.stir(Instant::now()) {
                    self.mark("tasima");
                }
            }
            WindowEvent::Resized(size) if size.width == 0 || size.height == 0 => {
                // Minimised: cine pauses safely.
                self.stop_cine(crate::cine::Stop::Focus);
            }
            WindowEvent::Occluded(true) => self.stop_cine(crate::cine::Stop::Focus),
            WindowEvent::Resized(size) => {
                self.probe.resized += 1;
                if self.probe.stir(Instant::now()) {
                    self.mark("boyut");
                }
                self.place_dirty = true;
                self.backoff.reset();
                let began = self.probe.on.then(Instant::now);
                if let Some(p) = &mut self.presenter {
                    p.resize(size.width, size.height);
                }
                if let Some(t) = began {
                    self.probe.event(t.elapsed());
                }
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(false) => {
                self.probe.scaled +=
                    u64::from(matches!(event, WindowEvent::ScaleFactorChanged { .. }));
                self.backoff.reset();
                self.redraw();
            }
            WindowEvent::RedrawRequested if self.moving_exposure() => {
                self.probe.redraws += 1;
                self.probe.put_off += 1;
                self.exposed = true;
            }
            WindowEvent::RedrawRequested => {
                self.probe.redraws += 1;
                self.asked.set(false);
                self.exposed = false;
                let began = self.probe.on.then(Instant::now);
                self.draw();
                if let Some(t) = began {
                    self.probe.event(t.elapsed());
                }
            }
            WindowEvent::ModifiersChanged(m) => self.set_modifiers(m.state()),
            WindowEvent::Focused(false) => {
                // A drag or a modifier does not stay stuck when focus is lost.
                self.focus_lost();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x, position.y);
                self.drag_to(self.cursor);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    MouseButton::Right => Button::Right,
                    _ => return,
                };
                match state {
                    ElementState::Pressed => self.press(button),
                    ElementState::Released => self.release(button),
                }
            }
            WindowEvent::MouseWheel { delta, .. } => self.wheel_event(delta),
            // When focus arrives, winit synthesises a "pressed" event for keys that are held down
            // at that moment. Such a key was not pressed in this window; it does not count as a
            // command (C++/Qt does not receive a key event either).
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                let key = letter(&event.logical_key);
                self.key(&key, event.repeat);
            }
            _ => {}
        }
        if self.exit {
            el.exit();
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.probe.waits += 1;
        // 12H.2: a graphics start that hangs does not leave the program without a window.
        if self.reveal_by.is_some_and(|at| at <= Instant::now()) {
            self.reveal();
        }
        // 12H.2: the frame that was put off while the window moved.
        if self.exposed && self.moved_at.is_none_or(|t| t.elapsed() >= MOVING) {
            self.exposed = false;
            self.redraw();
        }
        if std::mem::take(&mut self.place_dirty) {
            self.track_window();
        }
        if self.browse.is_some() {
            self.poll_browse();
        }
        if self
            .settings
            .as_mut()
            .is_some_and(|e| e.transfer.picking.is_some() && e.poll_transfer())
        {
            self.redraw();
        }
        self.mpr_service(el);
        self.slab_service(el);
        self.cinematic_service(el);
        self.vessel_service(el);
        self.volumetry_service(el);
        self.endo_service(el);
        self.update_service();
        let saving = self.save_service();
        if !self.dropped.is_empty() {
            // All folders and files of one drop go into a single combined scan; open tabs are not
            // closed.
            let paths = std::mem::take(&mut self.dropped);
            self.open_paths(paths, self.recursive_default);
        }
        if self.options.test_events {
            self.print_state();
        }
        if let Some(mut bench) = self.bench.take() {
            let flow = bench.step(self);
            self.bench = Some(bench);
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        if self.repaint_at.is_some_and(|at| at <= Instant::now()) {
            self.repaint_at = None;
            self.redraw();
        }
        self.cine_service(Instant::now());
        if let Some(mut check) = self.mpr_layout.take() {
            let flow = check.step(self);
            self.mpr_layout = Some(check);
            if !self.exit {
                el.set_control_flow(flow);
                return;
            }
        }
        if let Some(mut budget) = self.mpr_budget.take() {
            let flow = budget.step(self);
            self.mpr_budget = Some(budget);
            if !self.exit {
                el.set_control_flow(flow);
                return;
            }
        }
        if let Some(mut latency) = self.mpr_latency.take() {
            let flow = latency.step(self);
            self.mpr_latency = Some(latency);
            if !self.exit {
                el.set_control_flow(flow);
                return;
            }
        }
        if let Some(mut life) = self.mpr_life.take() {
            let flow = life.step(self);
            self.mpr_life = Some(life);
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        if let Some(mut life) = self.slab_life.take() {
            let flow = life.step(self);
            self.slab_life = Some(life);
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        if let Some(mut latency) = self.slab_latency.take() {
            let flow = latency.step(self);
            self.slab_latency = Some(latency);
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        // A finished demonstration keeps its files and leaves the loop to the product.
        let scripted = self.slab_check.take_if(|c| !c.shown());
        if let Some(mut check) = scripted {
            let flow = check.step(self);
            self.slab_check = Some(check);
            // The product's own retry timer keeps running under the script.
            if let Some(w) = self.slab.window.as_mut() {
                w.tick();
            }
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        if let Some(mut check) = self.mpr_check.take() {
            let flow = check.step(self);
            self.mpr_check = Some(check);
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        if let Some(mut check) = self.grid_check.take() {
            let flow = check.step(self);
            self.grid_check = Some(check);
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        if let Some(mut local) = self.local.take() {
            let flow = local.step(self);
            self.local = Some(local);
            el.set_control_flow(flow);
            if self.exit {
                el.exit();
            }
            return;
        }
        match self.smoke.take() {
            Some(mut smoke) => {
                let flow = smoke.step(self);
                self.smoke = Some(smoke);
                el.set_control_flow(flow);
                if self.exit {
                    el.exit();
                }
            }
            // No idle paint loop: only the single timed wake-up that was requested.
            None => {
                let mpr = self.mpr.window.as_mut().and_then(|w| w.tick());
                let slab = self.slab.window.as_mut().and_then(|w| w.tick());
                let cinematic = self.cinematic.window.as_mut().and_then(|w| w.tick());
                let cine = self.cine.wake();
                let vessel = self.vessel.window.as_mut().and_then(|w| w.tick());
                let volumetry = self.volumetry.window.as_mut().and_then(|w| w.tick());
                let endo = self.endo.window.as_mut().and_then(|w| w.tick());
                let owed = self.moved_at.filter(|_| self.exposed).map(|t| t + MOVING);
                match [
                    self.repaint_at,
                    self.reveal_by,
                    owed,
                    mpr,
                    slab,
                    cinematic,
                    vessel,
                    volumetry,
                    endo,
                    cine,
                    saving,
                ]
                .into_iter()
                .flatten()
                .min()
                {
                    Some(at) => el.set_control_flow(ControlFlow::WaitUntil(at)),
                    None => el.set_control_flow(ControlFlow::Wait),
                }
            }
        }
    }
}

/// Win32 handle of the window (owner of the system dialog).
fn owner_of(window: &Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn untranslated_letter_falls_back_to_virtual_key() {
        let raw = |vk| Key::Unidentified(NativeKey::Windows(vk));
        assert_eq!(letter(&raw(0x4D)), Key::Character("m".into()));
        assert_eq!(letter(&raw(0x70)), raw(0x70));
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(letter(&tab), tab);
    }
}

/// 12A.8: logical GPU budgets (MiB) of textures and of persistent surface models. A discrete
/// adapter (own video memory) gets room for a full-resolution 512² CT of about 1900 slices and its
/// surface models; anything else keeps the earlier 192 + 128 MiB. A `--gpu-budget` always wins
/// and keeps the earlier model pool. Logical: nothing is allocated before a view needs it.
pub fn auto_budget(explicit: Option<u64>, device_type: &str) -> (u64, u64) {
    let discrete = device_type == "DiscreteGpu";
    match explicit {
        Some(mib) => (mib, 128),
        None if discrete => (1024, 512),
        None => (192, 128),
    }
}

#[cfg(test)]
mod budget_tests {
    #[test]
    fn a_discrete_adapter_gets_room_and_the_user_wins() {
        assert_eq!(super::auto_budget(None, "DiscreteGpu"), (1024, 512));
        assert_eq!(super::auto_budget(None, "IntegratedGpu"), (192, 128));
        assert_eq!(super::auto_budget(None, "Cpu"), (192, 128));
        assert_eq!(super::auto_budget(Some(256), "DiscreteGpu"), (256, 128));
    }
}
