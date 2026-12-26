//! Persistent user preferences (workspace profiles, format 2).
//!
//! Only explicit user preferences are stored: theme, interface scale, user window presets,
//! shortcuts, mouse / measurement preferences, toolbar layout and profile names. Patient
//! information, paths, series, measurements, images or history are NEVER written; `Prefs` has no
//! fields for them.
//!
//! A single preferences infrastructure: the file starts with application-wide fields (preset
//! library, plane order, memory upper limit, default profile), followed by profile blocks opened by
//! `profil=` lines. A profile is the full set of appearance and interaction preferences
//! (`Settings`). A format 1 file carries no profile line: all of its fields are read into a single
//! profile and give exactly the old behavior; fields added later default to the earlier behavior
//! when they are absent.
//!
//! The format is small, versioned and line-based (`key=value`); there is no dependency and no
//! general-purpose parser. The keys are Turkish words in ASCII and stay that way: files written by
//! earlier versions must remain readable. The file is read with limits on size, lines, text and
//! numbers. With a corrupt file, a future version, a file that is too large or one that cannot be
//! read, the application opens with defaults and never writes to the file on its own; if the user
//! chooses Save, the old file is backed up first. A format 1 file is also backed up before the
//! first save moves it to format 2. Writing uses a unique temporary file in the same directory,
//! `sync_all` and a replace: a failed save does not damage the previous file. A save by another
//! instance that got in between is caught by a fingerprint and is not overwritten.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use egui::Color32;
use lean_volume::dvr::Surface;

use crate::commands::{Chord, Keymap};
use crate::input::Tool;
use crate::measure::Kind;
use crate::presets::{self, PresetRef, UserPreset};
use crate::theme;
use crate::toolbar;

/// The format that is written. Format 1 is read; a newer one is neither used nor overwritten.
pub const FORMAT: u32 = 2;
pub const FILE_NAME: &str = "tercihler.txt";
const HEADER: &str = "# LeanDicom preferences";
/// The largest file that is read, the most lines, and the line length.
pub const MAX_BYTES: u64 = 256 * 1024;
const MAX_LINES: usize = 4000;
const MAX_LINE: usize = 1024;
/// The most workspace profiles and the profile name length (characters).
pub const MAX_PROFILES: usize = 12;
pub const MAX_PROFILE_NAME: usize = 32;

/// The limited color choices for measurements and the pen: `(id, name, color)`.
pub const COLORS: [(&str, &str, Color32); 4] = [
    ("kirmizi", "Red", Color32::from_rgb(0xff, 0x40, 0x40)),
    ("turuncu", "Orange", Color32::from_rgb(0xff, 0x9a, 0x3c)),
    ("sari", "Yellow", Color32::from_rgb(0xff, 0xc6, 0x4c)),
    ("eflatun", "Magenta", Color32::from_rgb(0xe0, 0x70, 0xff)),
];
/// Measurement line width (logical points).
pub const WIDTHS: [(&str, &str, f32); 3] = [
    ("ince", "Thin", 1.0),
    ("normal", "Normal", 1.5),
    ("kalin", "Thick", 2.5),
];
/// Identities of the measurement tools that can be assigned to the right button.
/// `(id, name)`; "Pen type" in C++.
pub const INK_KINDS: [(&str, &str); 3] = [
    ("normal", "Normal pen"),
    ("fosforlu", "Highlighter / semi-transparent"),
    ("kalin", "Thick pen (2×)"),
];
pub const INK_WIDTH: (u8, u8) = (1, 32);
/// Series list view (C++ `seriesViewMode`).
pub const SERIES_VIEWS: [(&str, &str); 3] = [
    ("buyuk", "Large thumbnails"),
    ("kompakt", "Compact thumbnails"),
    ("metin", "Text list"),
];

const KINDS: [(&str, Kind); 8] = [
    ("length", Kind::Length),
    ("angle", Kind::Angle),
    ("cobb", Kind::Cobb),
    ("ellipse", Kind::Ellipse),
    ("rectangle", Kind::Rectangle),
    ("polygon", Kind::Polygon),
    ("square", Kind::RectMark),
    ("oval", Kind::OvalMark),
];

/// The continuous tools that can be assigned to the right button. "yok" is how earlier files spell
/// the default (W/L).
const RIGHT_TOOLS: [(&str, Tool); 5] = [
    ("yok", Tool::Window),
    ("pencere", Tool::Window),
    ("kaydir", Tool::Scroll),
    ("pan", Tool::Pan),
    ("zoom", Tool::Zoom),
];

fn right_id(t: Tool) -> &'static str {
    match t {
        // The default keeps its old spelling so that earlier versions can read it too.
        Tool::Window => "yok",
        Tool::Scroll => "kaydir",
        Tool::Pan => "pan",
        Tool::Zoom => "zoom",
        Tool::Measure(k) => kind_id(k),
    }
}

/// The continuous tools that can be assigned to the middle button (default Pan): `(id, name,
/// tool)`.
pub const MIDDLE_TOOLS: [(&str, &str, Tool); 4] = [
    ("pan", "Pan", Tool::Pan),
    ("zoom", "Zoom", Tool::Zoom),
    ("pencere", "Window/Level (W/L)", Tool::Window),
    ("kaydir", "Scroll Slices", Tool::Scroll),
];

/// What the wheel does without a modifier. Ctrl+wheel is always the other job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelAct {
    Slice,
    Zoom,
}

/// A double-click on the image without a modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubleAct {
    /// Maximize / restore the pane (default, the earlier behavior).
    Maximize,
    Fit,
    Nothing,
}

pub const DOUBLE_ACTS: [(&str, &str, DoubleAct); 3] = [
    ("buyut", "Maximize / Restore Pane", DoubleAct::Maximize),
    ("sigdir", "Fit image to window", DoubleAct::Fit),
    ("yok", "Do nothing", DoubleAct::Nothing),
];

/// The range of a sensitivity percentage accepted in the file; 100% = the earlier behavior.
pub const SENSITIVITY: (u16, u16) = (25, 400);
/// Shift+wheel slice step (default 5).
pub const SHIFT_STEP: (u8, u8) = (2, 20);

/// Mouse and navigation. Applied only in the input layer; measurement, geometry and pixel math
/// never see these values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mouse {
    pub middle: Tool,
    pub wheel: WheelAct,
    pub wheel_reverse: bool,
    pub shift_step: u8,
    pub double: DoubleAct,
    /// Percentages: W/L drag (2D and MPR), drag zoom, drag slice, wheel zoom, 3D rotation.
    pub window: u16,
    pub zoom: u16,
    pub scroll: u16,
    pub wheel_zoom: u16,
    pub orbit: u16,
}

impl Default for Mouse {
    fn default() -> Self {
        Self {
            middle: Tool::Pan,
            wheel: WheelAct::Slice,
            wheel_reverse: false,
            shift_step: 5,
            double: DoubleAct::Maximize,
            window: 100,
            zoom: 100,
            scroll: 100,
            wheel_zoom: 100,
            orbit: 100,
        }
    }
}

/// Helper text over the image. Orientation letters, the MIRRORED mark, the lossy / experimental /
/// geometry warnings and the SYNTHETIC mark are NOT here: no preference hides them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overlay {
    /// The patient strip below the tabs (name, ID, birth date).
    pub strip: bool,
    pub name: bool,
    pub time: bool,
    pub slice: bool,
    pub window: bool,
    pub zoom: bool,
    /// Acquisition parameters (bottom left, green).
    pub technical: bool,
    pub matrix: bool,
    /// Pixel spacing (mm); off by default.
    pub spacing: bool,
}

/// `(file id, name, description)`; the same order as `Overlay::get` / `set`.
pub const OVERLAY_ITEMS: [(&str, &str, &str); 9] = [
    (
        "serit",
        "Patient strip",
        "Name, patient ID and birth date below the tabs",
    ),
    (
        "ad",
        "Series name",
        "Series description at the top left of the pane",
    ),
    (
        "zaman",
        "Date and acquisition time",
        "Below the series name",
    ),
    (
        "kesit",
        "Slice / plane position",
        "Slice 12/80 and the plane number",
    ),
    (
        "pencere",
        "Window/Level (W/L)",
        "Width and level at the bottom right",
    ),
    ("zoom", "Zoom", "Zoom percentage or 1:1 at the bottom right"),
    (
        "teknik",
        "Acquisition parameters",
        "Values such as kVp, mAs and slice thickness at the bottom left",
    ),
    (
        "matris",
        "Image matrix",
        "Columns × rows at the bottom left",
    ),
    (
        "aralik",
        "Pixel spacing",
        "Pixel size (mm) at the bottom left, if the geometry is reliable",
    ),
];

impl Overlay {
    pub const STANDARD: Self = Self {
        strip: true,
        name: true,
        time: true,
        slice: true,
        window: true,
        zoom: true,
        technical: true,
        matrix: true,
        spacing: false,
    };
    pub const MINIMAL: Self = Self {
        strip: true,
        name: false,
        time: false,
        slice: true,
        window: true,
        zoom: false,
        technical: false,
        matrix: false,
        spacing: false,
    };
    pub const DETAILED: Self = Self {
        spacing: true,
        ..Self::STANDARD
    };
    const NONE: Self = Self {
        strip: false,
        name: false,
        time: false,
        slice: false,
        window: false,
        zoom: false,
        technical: false,
        matrix: false,
        spacing: false,
    };
    pub const SETS: [(&'static str, Self); 3] = [
        ("Standard", Self::STANDARD),
        ("Minimal", Self::MINIMAL),
        ("Detailed", Self::DETAILED),
    ];

    /// Name of the built-in layout; "User-defined" if it equals none of them.
    pub fn set_name(&self) -> &'static str {
        Self::SETS
            .iter()
            .find(|s| s.1 == *self)
            .map_or("User-defined", |s| s.0)
    }

    fn fields(&mut self) -> [&mut bool; 9] {
        [
            &mut self.strip,
            &mut self.name,
            &mut self.time,
            &mut self.slice,
            &mut self.window,
            &mut self.zoom,
            &mut self.technical,
            &mut self.matrix,
            &mut self.spacing,
        ]
    }

    /// The field in `OVERLAY_ITEMS` order.
    pub fn get(mut self, i: usize) -> bool {
        self.fields().get(i).is_some_and(|f| **f)
    }

    pub fn set(&mut self, i: usize, on: bool) {
        if let Some(f) = self.fields().get_mut(i) {
            **f = on;
        }
    }

    fn render(self) -> String {
        (0..OVERLAY_ITEMS.len())
            .filter(|i| self.get(*i))
            .map(|i| OVERLAY_ITEMS[i].0)
            .collect::<Vec<_>>()
            .join(",")
    }

    fn parse(text: &str) -> Option<Self> {
        let mut o = Self::NONE;
        for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let i = OVERLAY_ITEMS.iter().position(|f| f.0 == part)?;
            if o.get(i) {
                return None;
            }
            o.set(i, true);
        }
        Some(o)
    }
}

impl Default for Overlay {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// Appearance of the MPR guide lines. Colors (anatomical codes), hit areas and geometry do not
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MprLook {
    /// Order of `MPR_LINES` and `MPR_HANDLES`.
    pub line: usize,
    pub handle: usize,
    /// The guide lines are visible when the window opens.
    pub lines: bool,
}

impl Default for MprLook {
    fn default() -> Self {
        Self {
            line: 1,
            handle: 1,
            lines: true,
        }
    }
}

impl MprLook {
    pub fn line_width(&self) -> f32 {
        MPR_LINES[self.line.min(MPR_LINES.len() - 1)].2
    }
    pub fn handle_radius(&self) -> f32 {
        MPR_HANDLES[self.handle.min(MPR_HANDLES.len() - 1)].2
    }
}

/// `(id, name, line width)`; "normal" is the earlier value.
pub const MPR_LINES: [(&str, &str, f32); 3] = [
    ("ince", "Thin", 1.0),
    ("normal", "Normal", 1.25),
    ("kalin", "Thick", 2.0),
];
/// `(id, name, handle radius)`; the hit area (12 px) does not change.
pub const MPR_HANDLES: [(&str, &str, f32); 3] = [
    ("kucuk", "Small", 6.0),
    ("normal", "Normal", 8.0),
    ("buyuk", "Large", 11.0),
];

/// The surface the 3D window first opens with: `(id, name, surface)`.
pub const SURFACES: [(&str, &str, Surface); 4] = [
    ("cilt", "1 Skin", Surface::Skin),
    ("kemik", "2 Bone", Surface::Bone),
    ("hava", "3 Airways", Surface::Airway),
    ("yumusak", "4 Soft Tissue", Surface::Soft),
];

/// Content of a workspace profile: appearance and interaction preferences.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub theme: &'static str,
    pub scale: u16,
    pub keys: Keymap,
    /// The right-button tool (default Window/Level). An old `sag_tus=yok` is read as Window/Level.
    pub right_tool: Tool,
    pub click_length: bool,
    pub return_to_scroll: bool,
    /// Order of `COLORS` and `WIDTHS`.
    pub measure_color: usize,
    pub measure_width: usize,
    pub ink_color: usize,
    /// Order of `INK_KINDS`, and the width (logical points).
    pub ink_kind: usize,
    pub ink_width: u8,
    /// Smooth scaling; if off, all panes open with pixel scaling.
    pub smooth: bool,
    /// Cine target, frames per second (`cine::MIN_FPS..=cine::MAX_FPS`). No frame, patient, clip or
    /// path is stored.
    pub cine_fps: u32,
    /// Series panel width, logical points; 0 = the theme default. When used it is limited by the
    /// window and the theme.
    pub series_width: u16,
    /// Order of `SERIES_VIEWS`.
    pub series_view: u8,
    /// Fields added with workspace profiles. The default of each is the earlier behavior.
    pub toolbar: toolbar::Layout,
    pub mouse: Mouse,
    pub overlay: Overlay,
    /// Grid of a newly opened study `(rows, columns)`; open studies do not change.
    pub layout: (u8, u8),
    /// Presets moved to the top of the preset list, in order.
    pub favorites: Vec<PresetRef>,
    pub mpr: MprLook,
    pub surface: Surface,
}

impl Default for Settings {
    /// Built-in defaults: the same as the earlier behavior.
    fn default() -> Self {
        Self {
            theme: theme::ORIGINAL.name,
            scale: 100,
            keys: Keymap::default(),
            right_tool: Tool::Window,
            click_length: false,
            return_to_scroll: true,
            measure_color: 0,
            measure_width: 1,
            ink_color: 2,
            ink_kind: 0,
            ink_width: 3,
            smooth: true,
            cine_fps: crate::cine::DEFAULT_FPS,
            series_width: 0,
            series_view: 0,
            toolbar: toolbar::Layout::default(),
            mouse: Mouse::default(),
            overlay: Overlay::default(),
            layout: (1, 1),
            favorites: Vec::new(),
            mpr: MprLook::default(),
            surface: Surface::Bone,
        }
    }
}

impl Settings {
    pub fn measure_color(&self) -> Color32 {
        COLORS[self.measure_color.min(COLORS.len() - 1)].2
    }
    pub fn measure_width(&self) -> f32 {
        WIDTHS[self.measure_width.min(WIDTHS.len() - 1)].2
    }
    pub fn ink_color(&self) -> Color32 {
        COLORS[self.ink_color.min(COLORS.len() - 1)].2
    }
}

/// A named workspace profile. The identity is permanent; the default selection does not shift when
/// the name changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub id: u32,
    pub name: String,
    pub s: Settings,
}

/// The whole settings file: application-wide fields and profiles.
#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    /// The preset library is shared by all profiles; the identity is permanent.
    pub presets: Vec<UserPreset>,
    /// Identity of the next user preset; a deleted identity is not handed out again.
    pub next_id: u32,
    /// Planes with the same series number in acquisition order (ON by default; also for an old file
    /// without the key). Application-wide: it determines the cards of the open study, and a profile
    /// change does not touch the study.
    pub plan_order: bool,
    /// User upper limit for managed memory, MiB; 0 = automatic. It only NARROWS the limit
    /// (`memory::policy`) and takes effect at the next start.
    pub memory_cap: u32,
    /// The size and position of the main window are remembered (`winpos`).
    pub window_memory: bool,
    /// At least one profile.
    pub profiles: Vec<Profile>,
    /// The profile used at start-up.
    pub default_profile: u32,
    pub next_profile: u32,
}

pub const FIRST_PROFILE: &str = "General";
/// The memory upper limits that can be selected, MiB (0 = automatic).
pub const MEMORY_CAPS: [u32; 6] = [0, 512, 1024, 2048, 4096, 8192];

impl Default for Prefs {
    fn default() -> Self {
        Self {
            presets: Vec::new(),
            next_id: 1,
            plan_order: true,
            memory_cap: 0,
            window_memory: true,
            profiles: vec![Profile {
                id: 1,
                name: FIRST_PROFILE.into(),
                s: Settings::default(),
            }],
            default_profile: 1,
            next_profile: 2,
        }
    }
}

impl Prefs {
    /// Position of the profile in the list; an identity that is not found falls back to the default
    /// profile, and to the first one if that does not exist either.
    pub fn index(&self, id: u32) -> usize {
        self.profiles
            .iter()
            .position(|p| p.id == id)
            .or_else(|| {
                self.profiles
                    .iter()
                    .position(|p| p.id == self.default_profile)
            })
            .unwrap_or(0)
    }

    pub fn has(&self, id: u32) -> bool {
        self.profiles.iter().any(|p| p.id == id)
    }

    pub fn profile(&self, id: u32) -> &Profile {
        &self.profiles[self.index(id)]
    }

    pub fn profile_mut(&mut self, id: u32) -> &mut Profile {
        let i = self.index(id);
        &mut self.profiles[i]
    }

    /// Settings of the start-up profile.
    pub fn s(&self) -> &Settings {
        &self.profile(self.default_profile).s
    }

    pub fn s_mut(&mut self) -> &mut Settings {
        let id = self.default_profile;
        &mut self.profile_mut(id).s
    }

    /// Visible and safe text for a profile name; it cannot collide with profiles other than
    /// `except`.
    pub fn clean_profile_name(&self, name: &str, except: Option<u32>) -> Result<String, String> {
        let n = name.trim();
        if n.is_empty() {
            return Err("The profile name cannot be empty".into());
        }
        if n.chars().count() > MAX_PROFILE_NAME {
            return Err(format!(
                "The profile name can have at most {MAX_PROFILE_NAME} characters"
            ));
        }
        if n.chars().any(|c| c.is_control() || c == ';' || c == '=') {
            return Err("The profile name cannot contain control characters, ';' or '='".into());
        }
        let key = presets::fold(n);
        if self
            .profiles
            .iter()
            .any(|p| Some(p.id) != except && presets::fold(&p.name) == key)
        {
            return Err(format!("A profile named “{n}” already exists"));
        }
        Ok(n.to_string())
    }

    /// Adds a new profile (`from`: the settings to copy). Returns the new identity.
    pub fn add_profile(&mut self, name: &str, from: Settings) -> Result<u32, String> {
        if self.profiles.len() >= MAX_PROFILES {
            return Err(format!("At most {MAX_PROFILES} profiles can be kept"));
        }
        let name = self.clean_profile_name(name, None)?;
        let id = self.next_profile;
        self.next_profile += 1;
        self.profiles.push(Profile { id, name, s: from });
        Ok(id)
    }

    /// Deletes the profile. The last profile is not deleted; if the deleted one was the default,
    /// the first profile becomes the default.
    pub fn remove_profile(&mut self, id: u32) -> Result<(), String> {
        if self.profiles.len() <= 1 {
            return Err("The last profile cannot be deleted".into());
        }
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        if self.profiles.len() == before {
            return Err("The profile was not found".into());
        }
        if self.default_profile == id {
            self.default_profile = self.profiles[0].id;
        }
        Ok(())
    }

    /// When a preset is deleted, the favorites and shortcuts bound to it are removed from all
    /// profiles.
    pub fn forget_preset(&mut self, id: u32) {
        for p in &mut self.profiles {
            p.s.favorites.retain(|f| *f != PresetRef::User(id));
            p.s.keys.set_preset(id, None);
        }
    }
}

pub fn kind_id(kind: Kind) -> &'static str {
    KINDS.iter().find(|k| k.1 == kind).map_or("length", |k| k.0)
}

/// Result of reading; shown to the user in the Settings window.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// No persistent settings are used in this session (a test run or `--no-prefs`).
    Memory,
    Missing,
    /// Read; `notes` are the fields that were ignored or returned to their defaults.
    Loaded(Vec<String>),
    Corrupt(String),
    Future(u32),
    TooLarge(u64),
    Unreadable(String),
}

impl Status {
    /// The file exists but its content was not used, in whole or in part: it is never overwritten
    /// on its own and is backed up before a save (ignored fields and the profiles of a truncated
    /// file stay in the backup).
    fn keep_aside(&self) -> bool {
        match self {
            Status::Corrupt(_) | Status::Future(_) | Status::TooLarge(_) => true,
            Status::Loaded(notes) => !notes.is_empty(),
            _ => false,
        }
    }

    pub fn message(&self) -> Option<String> {
        Some(match self {
            Status::Memory => {
                "Settings are not written to disk in this session; Save applies to this session \
                 only."
                    .into()
            }
            Status::Missing => return None,
            Status::Loaded(notes) if notes.is_empty() => return None,
            Status::Loaded(notes) => {
                format!(
                    "Some settings returned to their defaults: {}. The file was not touched; Save \
                     makes a backup first.",
                    notes.join("; ")
                )
            }
            Status::Corrupt(why) => format!(
                "The settings file could not be read ({why}); defaults are in use. The file was \
                 not touched; Save makes a backup first."
            ),
            Status::Future(v) => format!(
                "The settings file is from a newer version (format {v}); defaults are in use. The \
                 file was not touched; Save makes a backup first."
            ),
            Status::TooLarge(n) => format!(
                "The settings file is too large ({n} bytes); defaults are in use. The file was \
                 not touched; Save makes a backup first."
            ),
            Status::Unreadable(why) => {
                format!("The settings file could not be opened ({why}); defaults are in use.")
            }
        })
    }
}

/// Fingerprint of the file content (FNV-1a and length).
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^ (bytes.len() as u64).rotate_left(32)
}

/// The range of the series panel width accepted in the file (logical points).
pub const SERIES_WIDTH: (u16, u16) = (120, 640);

/// A profile during parsing: its shortcuts are validated together when the block ends.
struct Block {
    id: u32,
    name: String,
    /// Opened by a `profil=` line (not the implicit profile of format 1).
    named: bool,
    s: Settings,
    keys: Vec<(String, String)>,
    preset_keys: Vec<(u32, String)>,
    favorites: Vec<String>,
}

impl Block {
    fn new(id: u32, name: String, named: bool) -> Self {
        Self {
            id,
            name,
            named,
            s: Settings::default(),
            keys: Vec::new(),
            preset_keys: Vec::new(),
            favorites: Vec::new(),
        }
    }
}

fn bool_of(v: &str) -> Option<bool> {
    match v {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn flag(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

fn percent(v: &str) -> Option<u16> {
    v.parse::<u16>()
        .ok()
        .filter(|n| (SENSITIVITY.0..=SENSITIVITY.1).contains(n))
}

/// Reads a profile field. `false`: the key is not a profile field.
fn profile_key(b: &mut Block, key: &str, value: &str, notes: &mut Vec<String>) -> bool {
    let index = |list: &[&str], v: &str| list.iter().position(|x| *x == v);
    let mut invalid: Option<&str> = None;
    let mut bad = |what: &'static str| invalid = Some(what);
    let p = &mut b.s;
    match key {
        "tema" => match theme::THEMES.iter().find(|t| t.name == value) {
            Some(t) => p.theme = t.name,
            None => bad("tema"),
        },
        "olcek" => match value.parse::<u16>() {
            Ok(s) if theme::SCALES.contains(&s) => p.scale = s,
            _ => bad("interface scale"),
        },
        "sag_tus" => match RIGHT_TOOLS.iter().find(|t| t.0 == value) {
            Some(t) => p.right_tool = t.1,
            None => match KINDS.iter().find(|k| k.0 == value && k.1.assignable()) {
                Some(k) => p.right_tool = Tool::Measure(k.1),
                None => bad("right-button tool"),
            },
        },
        "iki_tikla_mesafe" => match bool_of(value) {
            Some(v) => p.click_length = v,
            None => bad("two-click distance"),
        },
        "olcumden_sonra_kaydir" => match bool_of(value) {
            Some(v) => p.return_to_scroll = v,
            None => bad("scroll after a measurement"),
        },
        "olcum_rengi" => match index(&COLORS.map(|c| c.0), value) {
            Some(i) => p.measure_color = i,
            None => bad("measurement color"),
        },
        "olcum_kalinligi" => match index(&WIDTHS.map(|c| c.0), value) {
            Some(i) => p.measure_width = i,
            None => bad("measurement line width"),
        },
        "kalem_rengi" => match index(&COLORS.map(|c| c.0), value) {
            Some(i) => p.ink_color = i,
            None => bad("pen color"),
        },
        "seri_gorunumu" => match index(&SERIES_VIEWS.map(|c| c.0), value) {
            Some(i) => p.series_view = i as u8,
            None => bad("series list view"),
        },
        "kalem_turu" => match index(&INK_KINDS.map(|c| c.0), value) {
            Some(i) => p.ink_kind = i,
            None => bad("pen type"),
        },
        "kalem_kalinligi" => match value.parse::<u8>() {
            Ok(v) if (INK_WIDTH.0..=INK_WIDTH.1).contains(&v) => p.ink_width = v,
            _ => bad("pen width"),
        },
        "yumusak_olcek" => match bool_of(value) {
            Some(v) => p.smooth = v,
            None => bad("smooth scaling"),
        },
        // If absent in an old file the default is 12; a value out of range returns to the default
        // (it is not clamped).
        "sine_hizi" => match value.parse::<u32>() {
            Ok(v) if (crate::cine::MIN_FPS..=crate::cine::MAX_FPS).contains(&v) => p.cine_fps = v,
            _ => bad("cine speed"),
        },
        // Absent in old files; a value out of range returns to the default.
        "seri_paneli" => match value.parse::<u16>() {
            Ok(v) if v == 0 || (SERIES_WIDTH.0..=SERIES_WIDTH.1).contains(&v) => p.series_width = v,
            _ => bad("series panel width"),
        },
        "kisayol" => {
            let (id, chord) = value.split_once(';').unwrap_or((value, ""));
            b.keys
                .push((id.trim().to_string(), chord.trim().to_string()));
        }
        // --- 12C ---
        "sablon_tusu" => match value
            .split_once(';')
            .and_then(|(id, chord)| Some((id.trim().parse::<u32>().ok()?, chord.trim())))
        {
            Some((id, chord)) => b.preset_keys.push((id, chord.to_string())),
            None => bad("preset shortcut"),
        },
        "favori" => b.favorites.extend(
            value
                .split(',')
                .map(|f| f.trim().to_string())
                .filter(|f| !f.is_empty()),
        ),
        "arac_cubugu" => match toolbar::Layout::parse(value) {
            Ok(l) => p.toolbar = l,
            Err(e) => notes.push(format!("the toolbar returned to its default ({e})")),
        },
        "yazilar" => match Overlay::parse(value) {
            Some(o) => p.overlay = o,
            None => bad("image overlays"),
        },
        "duzen" => match value
            .split_once('x')
            .and_then(|(r, c)| Some((r.parse::<u8>().ok()?, c.parse::<u8>().ok()?)))
        {
            Some((r, c))
                if (1..=crate::pane::MAX as u8).contains(&r)
                    && (1..=crate::pane::MAX as u8).contains(&c) =>
            {
                p.layout = (r, c)
            }
            _ => bad("default screen layout"),
        },
        "orta_tus" => match MIDDLE_TOOLS.iter().find(|t| t.0 == value) {
            Some(t) => p.mouse.middle = t.2,
            None => bad("middle-button tool"),
        },
        "tekerlek" => match value {
            "kesit" => p.mouse.wheel = WheelAct::Slice,
            "zoom" => p.mouse.wheel = WheelAct::Zoom,
            _ => bad("wheel action"),
        },
        "tekerlek_ters" => match bool_of(value) {
            Some(v) => p.mouse.wheel_reverse = v,
            None => bad("wheel direction"),
        },
        "shift_adim" => match value.parse::<u8>() {
            Ok(v) if (SHIFT_STEP.0..=SHIFT_STEP.1).contains(&v) => p.mouse.shift_step = v,
            _ => bad("Shift+wheel step"),
        },
        "cift_tik" => match DOUBLE_ACTS.iter().find(|d| d.0 == value) {
            Some(d) => p.mouse.double = d.2,
            None => bad("double-click"),
        },
        "has_pencere" => match percent(value) {
            Some(v) => p.mouse.window = v,
            None => bad("W/L sensitivity"),
        },
        "has_zoom" => match percent(value) {
            Some(v) => p.mouse.zoom = v,
            None => bad("zoom sensitivity"),
        },
        "has_kaydir" => match percent(value) {
            Some(v) => p.mouse.scroll = v,
            None => bad("slice drag sensitivity"),
        },
        "has_tekerlek_zoom" => match percent(value) {
            Some(v) => p.mouse.wheel_zoom = v,
            None => bad("wheel zoom sensitivity"),
        },
        "has_3b" => match percent(value) {
            Some(v) => p.mouse.orbit = v,
            None => bad("3D rotation sensitivity"),
        },
        "mpr_cizgi" => match index(&MPR_LINES.map(|c| c.0), value) {
            Some(i) => p.mpr.line = i,
            None => bad("MPR line width"),
        },
        "mpr_tutamac" => match index(&MPR_HANDLES.map(|c| c.0), value) {
            Some(i) => p.mpr.handle = i,
            None => bad("MPR handle size"),
        },
        "mpr_cizgiler" => match bool_of(value) {
            Some(v) => p.mpr.lines = v,
            None => bad("MPR guide lines"),
        },
        "ucb_yuzey" => match SURFACES.iter().find(|s| s.0 == value) {
            Some(s) => p.surface = s.2,
            None => bad("3D start-up surface"),
        },
        _ => return false,
    }
    if let Some(what) = invalid {
        notes.push(format!("{what} is invalid"));
    }
    true
}

fn preset_ref(text: &str, presets: &[UserPreset]) -> Option<PresetRef> {
    let (kind, n) = text.split_at_checked(1)?;
    match kind {
        "b" => n
            .parse::<usize>()
            .ok()
            .filter(|i| *i < crate::ui::PRESETS.len())
            .map(PresetRef::Builtin),
        "u" => n
            .parse::<u32>()
            .ok()
            .filter(|id| presets.iter().any(|p| p.id == *id))
            .map(PresetRef::User),
        _ => None,
    }
}

fn preset_ref_text(r: PresetRef) -> Option<String> {
    match r {
        PresetRef::Builtin(i) => Some(format!("b{i}")),
        PresetRef::User(id) => Some(format!("u{id}")),
        PresetRef::Manual => None,
    }
}

/// Parses the text within the limits.
#[cfg(test)]
pub fn parse(text: &str) -> Result<(Prefs, Vec<String>), Status> {
    parse_versioned(text).map(|(p, notes, _)| (p, notes))
}

/// `parse`, and the format version of the file (1 or 2).
pub fn parse_versioned(text: &str) -> Result<(Prefs, Vec<String>, u32), Status> {
    let mut p = Prefs::default();
    p.profiles.clear();
    let mut notes: Vec<String> = Vec::new();
    let ending = ending(text);
    let mut text = text;
    if let Ending::Cut { profiles, found } = ending {
        // A truncated last line does not invalidate the whole file; the profiles that were read are
        // kept.
        if !text.ends_with('\n') {
            text = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
        }
        notes.push(format!(
            "the file is truncated ({found} of {profiles} profiles were read; missing fields are \
             at their defaults)"
        ));
    }
    let mut version = None;
    let mut blocks: Vec<Block> = Vec::new();
    let mut default_profile = None;
    let mut next_profile = 0u32;
    let mut lines = 0;
    for (n, line) in text.lines().enumerate() {
        lines += 1;
        if lines > MAX_LINES {
            return Err(Status::Corrupt(format!("longer than {MAX_LINES} lines")));
        }
        if line.len() > MAX_LINE {
            return Err(Status::Corrupt(format!("line {} is too long", n + 1)));
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(Status::Corrupt(format!("no '=' on line {}", n + 1)));
        };
        let (key, value) = (key.trim(), value.trim());
        if version.is_none() {
            if key != "surum" {
                return Err(Status::Corrupt("no version line".into()));
            }
            let v: u32 = value
                .parse()
                .map_err(|_| Status::Corrupt("the version could not be read".into()))?;
            if v > FORMAT {
                return Err(Status::Future(v));
            }
            if v == 0 {
                return Err(Status::Corrupt(format!("unknown version {v}")));
            }
            version = Some(v);
            continue;
        }
        match key {
            "ayni_numara_cekim_sirasi" => match bool_of(value) {
                Some(b) => p.plan_order = b,
                None => notes.push("the order of planes with the same number is invalid".into()),
            },
            "sonraki_kimlik" => match value.parse::<u32>() {
                Ok(v) if v > 0 && v < u32::MAX / 2 => p.next_id = p.next_id.max(v),
                _ => notes.push("the preset counter is invalid".into()),
            },
            "sablon" => match parse_preset(value, &p.presets) {
                Ok(u) if p.presets.len() < presets::MAX_USER => {
                    p.next_id = p.next_id.max(u.id.saturating_add(1));
                    p.presets.push(u);
                }
                Ok(_) => notes.push("an extra preset is invalid".into()),
                Err(e) => notes.push(format!("a preset was ignored ({e})")),
            },
            "bellek_siniri" => match value.parse::<u32>() {
                Ok(v) if MEMORY_CAPS.contains(&v) => p.memory_cap = v,
                _ => notes.push("the memory upper limit is invalid".into()),
            },
            "pencere_hatirla" => match bool_of(value) {
                Some(b) => p.window_memory = b,
                None => notes.push("the remember-window-position setting is invalid".into()),
            },
            "varsayilan_profil" => match value.parse::<u32>() {
                Ok(v) if v > 0 => default_profile = Some(v),
                _ => notes.push("the default profile is invalid".into()),
            },
            "sonraki_profil" => match value.parse::<u32>() {
                Ok(v) if v > 0 && v < u32::MAX / 2 => next_profile = v,
                _ => notes.push("the profile counter is invalid".into()),
            },
            "profil" => {
                let parsed = value.split_once(';').and_then(|(id, name)| {
                    let id = id.trim().parse::<u32>().ok()?;
                    (id > 0 && id < u32::MAX / 2).then(|| (id, name.trim().to_string()))
                });
                match parsed {
                    Some((id, _)) if blocks.iter().any(|b| b.id == id) => {
                        return Err(Status::Corrupt(format!(
                            "profile identity {id} appears twice"
                        )));
                    }
                    Some(_) if blocks.len() >= MAX_PROFILES => {
                        return Err(Status::Corrupt(format!(
                            "more than {MAX_PROFILES} profiles"
                        )));
                    }
                    Some((id, name)) => blocks.push(Block::new(id, name, true)),
                    None => {
                        return Err(Status::Corrupt(format!(
                            "the profile on line {} could not be read",
                            n + 1
                        )));
                    }
                }
            }
            END_KEY => {}
            _ => {
                // A profile field before any profile line: the single (implicit) profile of format
                // 1. An unknown general line, however, opens no profile (otherwise a following
                // `profil=1` would be counted a second time).
                if blocks.is_empty() {
                    let mut first = Block::new(1, FIRST_PROFILE.into(), false);
                    if !profile_key(&mut first, key, value, &mut Vec::new()) {
                        notes.push(format!("unknown “{key}” was ignored"));
                        continue;
                    }
                    blocks.push(Block::new(1, FIRST_PROFILE.into(), false));
                }
                let at = blocks.len() - 1;
                let before = notes.len();
                if !profile_key(&mut blocks[at], key, value, &mut notes) {
                    notes.push(format!("unknown “{key}” was ignored"));
                } else if blocks[at].named {
                    for note in &mut notes[before..] {
                        *note = format!("{}: {note}", blocks[at].name);
                    }
                }
            }
        }
    }
    let Some(version) = version else {
        return Err(Status::Corrupt("empty or without a version".into()));
    };
    if blocks.is_empty() {
        blocks.push(Block::new(1, FIRST_PROFILE.into(), false));
    }
    for mut b in blocks {
        let label = b.named.then(|| b.name.clone());
        let tag = |note: String| match &label {
            Some(name) => format!("{name}: {note}"),
            None => note,
        };
        match Keymap::from_overrides_noting(&b.keys) {
            Ok((k, yielded)) => {
                b.s.keys = k;
                notes.extend(yielded.into_iter().map(&tag));
            }
            Err(e) => notes.push(tag(format!("shortcuts returned to their defaults ({e})"))),
        }
        // Preset shortcut: an unknown preset, or a key that cannot be read or is taken, drops only
        // that assignment.
        for (id, chord) in std::mem::take(&mut b.preset_keys) {
            let known = p.presets.iter().any(|u| u.id == id);
            match Chord::parse(&chord) {
                Some(c) if known && b.s.keys.owner(c).is_none() => b.s.keys.set_preset(id, Some(c)),
                _ => notes.push(tag("a preset shortcut was ignored".into())),
            }
        }
        for f in std::mem::take(&mut b.favorites) {
            match preset_ref(&f, &p.presets) {
                Some(r) if !b.s.favorites.contains(&r) => b.s.favorites.push(r),
                _ => notes.push(tag(format!("favorite “{f}” was ignored"))),
            }
        }
        // If the name is not safe or collides, a name based on the identity is given; the profile
        // is not lost.
        let name = match p.clean_profile_name(&b.name, None) {
            Ok(n) => n,
            Err(_) => {
                notes.push(format!("a profile name was corrected ({})", b.id));
                let mut n = format!("Profile {}", b.id);
                while p.clean_profile_name(&n, None).is_err() {
                    n.push('*');
                }
                n
            }
        };
        p.profiles.push(Profile {
            id: b.id,
            name,
            s: b.s,
        });
    }
    let highest = p.profiles.iter().map(|x| x.id).max().unwrap_or(1);
    p.next_profile = next_profile.max(highest.saturating_add(1));
    p.default_profile = match default_profile {
        Some(id) if p.has(id) => id,
        Some(_) => {
            notes.push("the default profile was not found; the first profile is used".into());
            p.profiles[0].id
        }
        None => p.profiles[0].id,
    };
    Ok((p, notes, version))
}

fn parse_preset(value: &str, existing: &[UserPreset]) -> Result<UserPreset, String> {
    let mut f = value.splitn(4, ';');
    let (Some(id), Some(l), Some(w), Some(name)) = (f.next(), f.next(), f.next(), f.next()) else {
        return Err("a field is missing".into());
    };
    let id: u32 = id.parse().map_err(|_| "kimlik".to_string())?;
    if id == 0 || id >= u32::MAX / 2 || existing.iter().any(|p| p.id == id) {
        return Err("kimlik".into());
    }
    let (name, level, width) = presets::validate(existing, None, name, l, w)?;
    Ok(UserPreset {
        id,
        name,
        level,
        width,
    })
}

/// The text to save. Numbers round-trip exactly with `{}`. Fields added with workspace profiles are
/// written only if they differ from the default: an untouched profile keeps the same lines as a
/// file of the earlier format.
pub fn render(p: &Prefs) -> String {
    render_as(p, HEADER)
}

/// Whether the file was written to its end. The comment line at the top states the profile count
/// and the last line (`tamam=`) marks the end; a file cut at a line boundary is recognized this
/// way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Whole,
    Cut {
        profiles: usize,
        found: usize,
    },
    /// Earlier versions: no marker, so a truncation cannot be detected.
    Unmarked,
}

// The marker keeps its first wording, like the keys of the file: earlier versions of the
// program look for exactly this line, and files written by them carry it.
const COUNT_MARK: &str = "# Profil sayısı: ";
const END_KEY: &str = "tamam";

pub fn ending(text: &str) -> Ending {
    let Some(profiles) = text
        .lines()
        .take(8)
        .find_map(|l| l.strip_prefix(COUNT_MARK)?.trim().parse::<usize>().ok())
    else {
        return Ending::Unmarked;
    };
    let found = text.lines().filter(|l| l.starts_with("profil=")).count();
    let end = text.lines().any(|l| {
        l.split_once('=')
            .is_some_and(|(k, v)| k == END_KEY && v.trim() == profiles.to_string())
    });
    if end && found >= profiles {
        Ending::Whole
    } else {
        Ending::Cut { profiles, found }
    }
}

/// `render` with a given header line (export writes its own header).
pub fn render_as(p: &Prefs, header: &str) -> String {
    let mut s = format!(
        "{header}\n# Written by the Settings window.\n{COUNT_MARK}{}\nsurum={FORMAT}\n",
        p.profiles.len()
    );
    let mut put = |k: &str, v: &str| {
        s.push_str(k);
        s.push('=');
        s.push_str(v);
        s.push('\n');
    };
    put("ayni_numara_cekim_sirasi", flag(p.plan_order));
    if p.memory_cap != 0 {
        put("bellek_siniri", &p.memory_cap.to_string());
    }
    put("sonraki_kimlik", &p.next_id.to_string());
    for u in &p.presets {
        put(
            "sablon",
            &format!("{};{};{};{}", u.id, u.level, u.width, u.name),
        );
    }
    put("varsayilan_profil", &p.default_profile.to_string());
    put("sonraki_profil", &p.next_profile.to_string());
    let d = Settings::default();
    for profile in &p.profiles {
        let x = &profile.s;
        put("profil", &format!("{};{}", profile.id, profile.name));
        put("tema", x.theme);
        put("olcek", &x.scale.to_string());
        put("sag_tus", right_id(x.right_tool));
        put("iki_tikla_mesafe", flag(x.click_length));
        put("olcumden_sonra_kaydir", flag(x.return_to_scroll));
        put("olcum_rengi", COLORS[x.measure_color.min(3)].0);
        put("olcum_kalinligi", WIDTHS[x.measure_width.min(2)].0);
        put("kalem_rengi", COLORS[x.ink_color.min(3)].0);
        if x.series_view != 0 {
            put(
                "seri_gorunumu",
                SERIES_VIEWS[usize::from(x.series_view.min(2))].0,
            );
        }
        if x.ink_kind != d.ink_kind {
            put("kalem_turu", INK_KINDS[x.ink_kind.min(2)].0);
        }
        if x.ink_width != d.ink_width {
            put("kalem_kalinligi", &x.ink_width.to_string());
        }
        if !x.smooth {
            put("yumusak_olcek", "0");
        }
        put("sine_hizi", &x.cine_fps.to_string());
        if x.series_width != 0 {
            put("seri_paneli", &x.series_width.to_string());
        }
        if x.toolbar != d.toolbar {
            put("arac_cubugu", &x.toolbar.render());
        }
        if x.overlay != d.overlay {
            put("yazilar", &x.overlay.render());
        }
        if x.layout != d.layout {
            put("duzen", &format!("{}x{}", x.layout.0, x.layout.1));
        }
        let m = &x.mouse;
        if m.middle != d.mouse.middle {
            let id = MIDDLE_TOOLS
                .iter()
                .find(|t| t.2 == m.middle)
                .map_or("pan", |t| t.0);
            put("orta_tus", id);
        }
        if m.wheel != d.mouse.wheel {
            put("tekerlek", "zoom");
        }
        if m.wheel_reverse {
            put("tekerlek_ters", "1");
        }
        if m.shift_step != d.mouse.shift_step {
            put("shift_adim", &m.shift_step.to_string());
        }
        if m.double != d.mouse.double {
            let id = DOUBLE_ACTS
                .iter()
                .find(|a| a.2 == m.double)
                .map_or("buyut", |a| a.0);
            put("cift_tik", id);
        }
        for (key, value) in [
            ("has_pencere", m.window),
            ("has_zoom", m.zoom),
            ("has_kaydir", m.scroll),
            ("has_tekerlek_zoom", m.wheel_zoom),
            ("has_3b", m.orbit),
        ] {
            if value != 100 {
                put(key, &value.to_string());
            }
        }
        if x.mpr.line != d.mpr.line {
            put("mpr_cizgi", MPR_LINES[x.mpr.line.min(2)].0);
        }
        if x.mpr.handle != d.mpr.handle {
            put("mpr_tutamac", MPR_HANDLES[x.mpr.handle.min(2)].0);
        }
        if !x.mpr.lines {
            put("mpr_cizgiler", "0");
        }
        if x.surface != d.surface {
            let id = SURFACES
                .iter()
                .find(|v| v.2 == x.surface)
                .map_or("kemik", |v| v.0);
            put("ucb_yuzey", id);
        }
        let favorites: Vec<String> = x
            .favorites
            .iter()
            .filter_map(|f| preset_ref_text(*f))
            .collect();
        if !favorites.is_empty() {
            put("favori", &favorites.join(","));
        }
        for (id, chord) in x.keys.overrides() {
            put(
                "kisayol",
                &format!("{id};{}", chord.map(|c| c.to_string()).unwrap_or_default()),
            );
        }
        for (id, chord) in x.keys.presets() {
            put("sablon_tusu", &format!("{id};{chord}"));
        }
    }
    // General fields added later are written after the profiles: a previous version only ignores a
    // line it does not know and keeps reading the profiles.
    if !p.window_memory {
        put("pencere_hatirla", "0");
    }
    put(END_KEY, &p.profiles.len().to_string());
    s
}

/// Default location: `%LOCALAPPDATA%\LeanDicom-RS`. Nothing is written to the settings of the C++
/// program.
pub fn default_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let base = PathBuf::from(base);
    base.is_absolute().then(|| base.join("LeanDicom-RS"))
}

pub struct Store {
    /// `None`: in memory (not persistent).
    dir: Option<PathBuf>,
    pub status: Status,
    /// The file at the time of reading: `None` absent, `Some(fingerprint)` present.
    seen: Option<u64>,
    /// Format of the file that was read; `FORMAT` if there is no file or it was not used.
    version: u32,
    pub saved: Prefs,
    /// TEST: runs right after the version check (reproduces the race without timing).
    #[cfg(test)]
    after_check: Option<Box<dyn FnMut()>>,
}

fn read_bounded(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

impl Store {
    pub fn memory() -> Self {
        Self {
            dir: None,
            status: Status::Memory,
            seen: None,
            version: FORMAT,
            saved: Prefs::default(),
            #[cfg(test)]
            after_check: None,
        }
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(FILE_NAME))
    }

    /// The file that was read was in the old format: the first save backs it up and moves it to the
    /// new format.
    pub fn upgrades(&self) -> bool {
        self.version < FORMAT && self.seen.is_some()
    }

    /// Reads the settings in the directory; never returns an error and never writes to the file.
    pub fn open(dir: PathBuf) -> Self {
        let mut s = Self {
            dir: Some(dir),
            status: Status::Missing,
            seen: None,
            version: FORMAT,
            saved: Prefs::default(),
            #[cfg(test)]
            after_check: None,
        };
        s.reload();
        s
    }

    pub fn reload(&mut self) {
        let Some(path) = self.path() else { return };
        self.saved = Prefs::default();
        self.seen = None;
        self.version = FORMAT;
        self.status = match read_bounded(&path) {
            Ok(None) => Status::Missing,
            Err(e) => Status::Unreadable(io_text(&e)),
            Ok(Some(bytes)) => {
                self.seen = Some(fingerprint(&bytes));
                if bytes.len() as u64 > MAX_BYTES {
                    Status::TooLarge(fs::metadata(&path).map_or(bytes.len() as u64, |m| m.len()))
                } else {
                    match std::str::from_utf8(&bytes) {
                        Err(_) => Status::Corrupt("not UTF-8".into()),
                        Ok(text) => match parse_versioned(text) {
                            Ok((p, notes, version)) => {
                                self.saved = p;
                                self.version = version;
                                Status::Loaded(notes)
                            }
                            Err(st) => st,
                        },
                    }
                }
            }
        };
    }

    /// Makes the preferences persistent. `Ok(false)`: an in-memory session, nothing was written to
    /// disk.
    ///
    /// A non-blocking exclusive lock is taken on the fixed file `tercihler.lock` in the same
    /// directory and held while the version is read again, the conflict is checked, the backup is
    /// made, and the file is written and replaced. If another instance holds the lock, there is no
    /// waiting; the draft stays with the caller. The existence of the lock file does not count as a
    /// lock; the operating system releases the lock when the handle closes (also when the process
    /// ends). This closes the race between LeanDicom instances; it does not prevent concurrent
    /// writes by external editors that do not honor the lock.
    pub fn save(&mut self, prefs: &Prefs) -> Result<bool, String> {
        self.save_with(prefs, false)
    }

    /// `keep_old`: the existing file is backed up before writing in every case (when imported
    /// settings are saved: so that the user can also go back to the old settings from a file).
    pub fn save_with(&mut self, prefs: &Prefs, keep_old: bool) -> Result<bool, String> {
        let Some(dir) = self.dir.clone() else {
            self.saved = prefs.clone();
            return Ok(false);
        };
        let path = dir.join(FILE_NAME);
        fs::create_dir_all(&dir).map_err(|e| {
            format!(
                "The settings directory could not be created: {}",
                io_text(&e)
            )
        })?;
        let _lock = lock(&dir)?;
        let now = read_bounded(&path)
            .map_err(|e| format!("The settings file could not be read: {}", io_text(&e)))?
            .map(|b| fingerprint(&b));
        // Nothing is written either if a file that could not be read has become readable since
        // (`seen` absent, `now` present): the current file must be loaded first.
        if now != self.seen {
            return Err(
                "The settings file was changed by another LeanDicom instance, or became readable \
                 again, after this window opened. Your draft is kept; use “Load Settings from \
                 Disk” to get the current file."
                    .into(),
            );
        }
        #[cfg(test)]
        if let Some(hook) = self.after_check.as_mut() {
            hook();
        }
        // A file in the old format is also backed up once before moving to the new format (an old
        // version cannot read the new file; if the user goes back, the settings are in the backup).
        if (keep_old || self.status.keep_aside() || self.version < FORMAT) && now.is_some() {
            backup(&dir, &path)?;
        }
        let text = render(prefs);
        write_atomic(&dir, &path, text.as_bytes())?;
        self.seen = Some(fingerprint(text.as_bytes()));
        self.saved = prefs.clone();
        self.version = FORMAT;
        self.status = Status::Loaded(Vec::new());
        Ok(true)
    }
}

pub const LOCK_NAME: &str = "tercihler.lock";

/// A non-blocking exclusive lock; the lock is released when the returned handle is dropped.
fn lock(dir: &Path) -> Result<fs::File, String> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_NAME))
        .map_err(|e| format!("The settings lock could not be opened: {}", io_text(&e)))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(
            "The settings are being saved by another LeanDicom window right now. Your draft is \
             kept; try again in a moment or load the settings from disk."
                .into(),
        ),
        Err(fs::TryLockError::Error(e)) => Err(format!(
            "The settings lock could not be taken: {}",
            io_text(&e)
        )),
    }
}

/// Links the unused old file to a backup name. An existing backup is not overwritten (`create_new`
/// or the hard link fails when the target exists). A hard link copies no content; if it is not
/// supported, only a file within the limit is copied, and a very large file is not copied without
/// limit.
fn backup(dir: &Path, path: &Path) -> Result<(), String> {
    let base = format!("{FILE_NAME}.yedek-{}", stamp());
    let mut last = None;
    for n in 0..16 {
        let name = if n == 0 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let target = dir.join(name);
        match fs::hard_link(path, &target) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => last = Some(e),
        }
        // Without hard links: a bounded copy to a new file.
        let bytes = read_bounded(path)
            .map_err(|e| format!("The old settings file could not be read: {}", io_text(&e)))?
            .unwrap_or_default();
        if bytes.len() as u64 > MAX_BYTES {
            return Err(format!(
                "The old settings file is too large and could not be backed up ({}). Move the \
                 file by hand and try again.",
                last.as_ref().map_or_else(String::new, io_text)
            ));
        }
        let made = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut f| f.write_all(&bytes).and_then(|_| f.sync_all()));
        match made {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => last = Some(e),
        }
    }
    Err(format!(
        "The old settings file could not be backed up: {}",
        last.as_ref()
            .map_or_else(|| "no free backup name".into(), io_text)
    ))
}

fn stamp() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{:09}", d.as_secs(), d.subsec_nanos())
}

fn io_text(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "access denied".into(),
        std::io::ErrorKind::NotFound => "not found".into(),
        _ => e.to_string(),
    }
}

/// A unique temporary file in the same directory, a complete write, `sync_all`, then a replace. On
/// Windows `fs::rename` replaces an existing target (MoveFileEx, REPLACE_EXISTING). On the error
/// path only the temporary file created by this attempt is deleted.
fn write_atomic(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = dir.join(format!(
        "{FILE_NAME}.{}-{}.tmp",
        std::process::id(),
        stamp()
    ));
    write_via(&tmp, path, bytes)
}

fn write_via(tmp: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: &std::io::Error| {
        format!(
            "The settings could not be saved: {}. The previous settings file was kept.",
            io_text(e)
        )
    };
    // If `create_new` fails the file is not ours: it is not deleted.
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)
        .map_err(|e| fail(&e))?;
    let result = f.write_all(bytes).and_then(|_| f.sync_all()).and_then(|_| {
        drop(f);
        fs::rename(tmp, path)
    });
    result.map_err(|e| {
        let _ = fs::remove_file(tmp);
        fail(&e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Chord;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "lean-prefs-test-{name}-{}-{}",
            std::process::id(),
            stamp()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> Prefs {
        let mut p = Prefs {
            plan_order: false,
            next_id: 3,
            presets: vec![UserPreset {
                id: 2,
                name: "Benim beyin; değil".replace(';', ","),
                level: -600.5,
                width: 1500.25,
            }],
            ..Prefs::default()
        };
        let s = p.s_mut();
        s.theme = "compact";
        s.scale = 115;
        s.right_tool = Tool::Measure(Kind::Angle);
        s.click_length = true;
        s.return_to_scroll = false;
        s.measure_color = 3;
        s.measure_width = 2;
        s.ink_color = 0;
        s.cine_fps = 27;
        let i = crate::commands::commands()
            .iter()
            .position(|c| c.id == "tool.zoom")
            .unwrap();
        s.keys.set(i, Chord::parse("Y"));
        p
    }

    fn themed(theme: &'static str) -> Prefs {
        let mut p = Prefs::default();
        p.s_mut().theme = theme;
        p
    }

    /// An example with two profiles in which every profile field differs from the default.
    fn rich() -> Prefs {
        let mut p = sample();
        p.memory_cap = 2048;
        p.presets.push(UserPreset {
            id: 7,
            name: "Kulak".into(),
            level: 400.125,
            width: 4000.0625,
        });
        p.next_id = 8;
        let s = p.s_mut();
        s.series_width = 300;
        s.toolbar = toolbar::Layout::parse("open,|,pan,zoom,|,settings,undo").unwrap();
        s.mouse = Mouse {
            middle: Tool::Zoom,
            wheel: WheelAct::Zoom,
            wheel_reverse: true,
            shift_step: 10,
            double: DoubleAct::Fit,
            window: 50,
            zoom: 150,
            scroll: 200,
            wheel_zoom: 75,
            orbit: 125,
        };
        s.overlay = Overlay::MINIMAL;
        s.layout = (2, 3);
        s.favorites = vec![PresetRef::User(7), PresetRef::Builtin(6)];
        s.mpr = MprLook {
            line: 2,
            handle: 0,
            lines: false,
        };
        s.surface = Surface::Skin;
        s.keys.set_preset(7, Chord::parse("Ctrl+F9"));
        s.keys.set_preset(2, Chord::parse("F9"));
        let from = p.s().clone();
        let id = p.add_profile("Nöbet · BT", from).unwrap();
        p.profile_mut(id).s.theme = "professional";
        p.profile_mut(id).s.keys.set_preset(2, None);
        p.default_profile = id;
        p
    }

    #[test]
    fn every_field_round_trips_through_the_file() {
        let p = sample();
        let (q, notes) = parse(&render(&p)).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(q, p);
        assert_eq!(
            parse(&render(&Prefs::default())).unwrap().0,
            Prefs::default()
        );
        let r = rich();
        let (q, notes) = parse(&render(&r)).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(q, r);
    }

    #[test]
    fn broken_future_and_oversized_inputs_fall_back_without_panicking() {
        assert!(matches!(parse(""), Err(Status::Corrupt(_))));
        assert!(matches!(parse("tema=compact"), Err(Status::Corrupt(_))));
        assert!(matches!(parse("surum=1\nsatir"), Err(Status::Corrupt(_))));
        assert_eq!(parse("surum=7\ntema=x"), Err(Status::Future(7)));
        assert!(matches!(parse("surum=0"), Err(Status::Corrupt(_))));
        let long = format!("surum=1\ntema={}", "x".repeat(1100));
        assert!(matches!(parse(&long), Err(Status::Corrupt(_))));
        let many = format!("surum=1\n{}", "# x\n".repeat(4100));
        assert!(matches!(parse(&many), Err(Status::Corrupt(_))));
        // An error in a single field returns only that field to its default.
        let (p, notes) = parse("surum=1\ntema=mor\nolcek=300\nolcek=115\nyeni_alan=1\nsablon=5;1e9;1;X\nsablon=6;40;80;Kafa").unwrap();
        assert_eq!(p.s().theme, "original");
        assert_eq!(p.s().scale, 115);
        assert_eq!(p.presets.len(), 1);
        assert_eq!(p.next_id, 7);
        assert_eq!(notes.len(), 4, "{notes:?}");
    }

    #[test]
    fn an_invalid_shortcut_set_resets_only_the_shortcuts() {
        let text = "surum=1\ntema=professional\nkisayol=tool.zoom;Ctrl+X\nkisayol=tool.pan;Q";
        let (p, notes) = parse(text).unwrap();
        assert_eq!(p.s().theme, "professional");
        assert_eq!(
            p.s().keys,
            Keymap::default(),
            "the Q assignment came back too"
        );
        assert!(notes.iter().any(|n| n.contains("shortcuts")), "{notes:?}");
    }

    #[test]
    fn store_saves_atomically_and_refuses_to_overwrite_a_newer_file() {
        let dir = temp("store");
        let mut a = Store::open(dir.clone());
        assert_eq!(a.status, Status::Missing);
        let mut b = Store::open(dir.clone());
        assert_eq!(a.save(&sample()), Ok(true));
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        // A second instance cannot write with an old view; the draft stays with the caller.
        let err = b.save(&Prefs::default()).unwrap_err();
        assert!(err.contains("another LeanDicom"), "{err}");
        assert_eq!(Store::open(dir.clone()).saved, sample());
        b.reload();
        assert_eq!(b.saved, sample());
        assert_eq!(b.save(&Prefs::default()), Ok(true));
        assert_eq!(Store::open(dir.clone()).saved, Prefs::default());
        let _ = fs::remove_dir_all(dir);
    }

    /// Barrier: after A has checked the version and before it writes, B saves with the same old
    /// version. It does not rely on timing; the order is set up with a hook on the same thread.
    #[test]
    fn a_racing_save_cannot_overwrite_the_other_instance() {
        use std::{cell::RefCell, rc::Rc};
        let dir = temp("race");
        let mut a = Store::open(dir.clone());
        let b = Rc::new(RefCell::new(Store::open(dir.clone())));
        let b_result = Rc::new(RefCell::new(None));
        let (bh, rh) = (b.clone(), b_result.clone());
        let mut theirs = sample();
        theirs.s_mut().theme = "professional";
        let theirs2 = theirs.clone();
        a.after_check = Some(Box::new(move || {
            let r = bh.borrow_mut().save(&theirs2);
            *rh.borrow_mut() = Some(r);
        }));
        let mine = Prefs::default();
        let ra = a.save(&mine);
        let rb = b_result.borrow_mut().take().unwrap();
        // Only one wins; the winner's content is on disk, and the loser keeps its draft.
        assert!(ra.is_ok() != rb.is_ok(), "A {ra:?} B {rb:?}");
        let on_disk = Store::open(dir.clone()).saved;
        if ra.is_ok() {
            assert_eq!(on_disk, mine);
            assert!(rb.unwrap_err().contains("being saved"));
        } else {
            assert_eq!(on_disk, theirs);
        }
        // Even if the loser retries, it cannot write with the old version.
        a.after_check = None;
        let mut b = Rc::try_unwrap(b).ok().unwrap().into_inner();
        let again = b.save(&theirs).unwrap_err();
        assert!(again.contains("another LeanDicom"), "{again}");
        assert_eq!(Store::open(dir.clone()).saved, mine);
        let _ = fs::remove_dir_all(dir);
    }

    /// Real concurrency: two threads save at the same time with the same old version.
    #[test]
    fn concurrent_saves_never_both_succeed() {
        use std::sync::{Arc, Barrier};
        for round in 0..40 {
            let dir = temp(&format!("conc{round}"));
            let gate = Arc::new(Barrier::new(2));
            let run = |theme: &'static str| {
                let (dir, gate) = (dir.clone(), gate.clone());
                std::thread::spawn(move || {
                    let mut s = Store::open(dir);
                    let p = themed(theme);
                    gate.wait();
                    (s.save(&p), theme)
                })
            };
            let (a, b) = (run("compact"), run("professional"));
            let (ra, ta) = a.join().unwrap();
            let (rb, tb) = b.join().unwrap();
            assert!(!(ra.is_ok() && rb.is_ok()), "{round}: both wrote");
            let disk = Store::open(dir.clone()).saved.s().theme;
            match (ra.is_ok(), rb.is_ok()) {
                (true, false) => assert_eq!(disk, ta),
                (false, true) => assert_eq!(disk, tb),
                _ => panic!("{round}: neither wrote: {ra:?} {rb:?}"),
            }
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_file_that_became_readable_is_reloaded_before_saving() {
        let dir = temp("unread");
        fs::create_dir_all(dir.join(FILE_NAME)).unwrap();
        let mut s = Store::open(dir.clone());
        assert!(matches!(s.status, Status::Unreadable(_)));
        fs::remove_dir_all(dir.join(FILE_NAME)).unwrap();
        fs::write(dir.join(FILE_NAME), render(&sample())).unwrap();
        let e = s.save(&Prefs::default()).unwrap_err();
        assert!(e.contains("readable again"), "{e}");
        assert_eq!(Store::open(dir.clone()).saved, sample());
        s.reload();
        assert_eq!(s.save(&Prefs::default()), Ok(true));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backups_never_overwrite_and_failed_writes_only_remove_their_own_temp() {
        let dir = temp("backup");
        let path = dir.join(FILE_NAME);
        fs::write(&path, b"ilk").unwrap();
        backup(&dir, &path).unwrap();
        // The second backup goes to a separate name; the first stays the same.
        let first: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".yedek-"))
            .map(|e| e.path())
            .collect();
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"ikinci").unwrap();
        backup(&dir, &path).unwrap();
        let all: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".yedek-"))
            .map(|e| fs::read(e.path()).unwrap())
            .collect();
        assert_eq!(all.len(), 2);
        assert_eq!(fs::read(&first[0]).unwrap(), b"ilk");
        // An existing temporary file (someone else's): create_new fails, and the file is not
        // deleted.
        let tmp = dir.join("baskasinin.tmp");
        fs::write(&tmp, b"dokunma").unwrap();
        assert!(write_via(&tmp, &path, b"yeni").is_err());
        assert_eq!(fs::read(&tmp).unwrap(), b"dokunma");
        assert_eq!(fs::read(&path).unwrap(), b"ikinci");
        // The replace fails (the target is a directory): its own temporary file is cleaned up.
        let target = dir.join("hedef");
        fs::create_dir_all(target.join("ic")).unwrap();
        let mine = dir.join("benim.tmp");
        assert!(write_via(&mine, &target, b"yeni").is_err());
        assert!(!mine.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_broken_file_is_not_touched_until_save_and_then_backed_up() {
        let dir = temp("broken");
        let path = dir.join(FILE_NAME);
        fs::write(&path, b"\xff\xfe bozuk").unwrap();
        let mut s = Store::open(dir.clone());
        assert!(matches!(s.status, Status::Corrupt(_)));
        assert_eq!(s.saved, Prefs::default());
        assert_eq!(fs::read(&path).unwrap(), b"\xff\xfe bozuk");
        assert_eq!(s.save(&sample()), Ok(true));
        let backups = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".yedek-"))
            .count();
        assert_eq!(backups, 1);
        assert_eq!(Store::open(dir.clone()).saved, sample());
        // A future version is backed up too, without being overwritten.
        fs::write(&path, "surum=9\n").unwrap();
        assert_eq!(Store::open(dir.clone()).status, Status::Future(9));
        // A file that is too large.
        fs::write(&path, vec![b'#'; (MAX_BYTES + 10) as usize]).unwrap();
        assert!(matches!(
            Store::open(dir.clone()).status,
            Status::TooLarge(_)
        ));
        let _ = fs::remove_dir_all(dir);
    }

    /// A file cut at any line boundary or in the middle of a line is reported as "truncated", the
    /// profiles that were read are kept, nothing is written to the file at start-up, and the first
    /// save makes a backup first.
    #[test]
    fn a_cut_file_is_reported_and_backed_up_before_the_first_save() {
        let whole = render(&rich());
        assert_eq!(ending(&whole), Ending::Whole);
        let (all, notes) = parse(&whole).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let after = whole.find("surum=").unwrap() + "surum=2\n".len();
        for at in (after..whole.len() - 1).filter(|i| whole.is_char_boundary(*i)) {
            let part = &whole[..at];
            // If only the end of the final line is missing, the content is complete.
            if part.lines().last().is_some_and(|l| l == "tamam=2") {
                continue;
            }
            let (p, notes) = parse(part).unwrap_or_else(|e| panic!("{at}: {e:?}"));
            assert!(notes[0].contains("truncated"), "{at}: {notes:?}");
            assert!(p.profiles.len() <= all.profiles.len());
        }
        let second = whole.rfind("profil=").unwrap();
        let dir = temp("cut");
        fs::write(dir.join(FILE_NAME), &whole[..second]).unwrap();
        let mut s = Store::open(dir.clone());
        assert!(s.status.message().unwrap().contains("1 of 2 profiles"));
        assert_eq!(s.saved.profiles.len(), 1);
        assert_eq!(
            fs::read_to_string(dir.join(FILE_NAME)).unwrap(),
            whole[..second],
            "start-up does not write"
        );
        let next = s.saved.clone();
        assert_eq!(s.save(&next), Ok(true));
        let kept = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| fs::read_to_string(e.ok()?.path()).ok())
            .filter(|t| *t == whole[..second])
            .count();
        assert_eq!(kept, 1, "the truncated file is in the backup");
        assert_eq!(Store::open(dir.clone()).status, Status::Loaded(Vec::new()));
        let _ = fs::remove_dir_all(dir);
    }

    /// A file of the previous version has no marker but is valid; an unknown general line before
    /// the profiles only drops itself.
    #[test]
    fn an_unmarked_file_and_an_unknown_global_line_keep_every_profile() {
        let whole = render(&rich());
        let old: String = whole
            .lines()
            .filter(|l| !l.starts_with(COUNT_MARK) && !l.starts_with("tamam="))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(ending(&old), Ending::Unmarked);
        let (p, notes) = parse(&old).unwrap();
        assert_eq!((p, notes.len()), (rich(), 0));
        let odd = whole.replacen("surum=2\n", "surum=2\ngelecek_alani=5\n", 1);
        let (p, notes) = parse(&odd).unwrap();
        assert_eq!((p, notes.len()), (rich(), 1));
    }

    #[test]
    fn a_failed_save_keeps_the_previous_file() {
        let dir = temp("fail");
        let mut s = Store::open(dir.clone());
        assert_eq!(s.save(&sample()), Ok(true));
        let before = fs::read(dir.join(FILE_NAME)).unwrap();
        // The target directory cannot be written: there is a file in place of the directory.
        let blocked = dir.join("engel");
        fs::write(&blocked, b"x").unwrap();
        let mut t = Store::open(blocked.join("alt"));
        assert!(
            t.save(&Prefs::default())
                .unwrap_err()
                .contains("could not be created")
        );
        assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), before);
        // An unreadable location (a directory instead of a file): the application opens with
        // defaults.
        let odd = temp("odd");
        fs::create_dir_all(odd.join(FILE_NAME)).unwrap();
        let u = Store::open(odd.clone());
        assert!(matches!(u.status, Status::Unreadable(_)), "{:?}", u.status);
        assert_eq!(u.saved, Prefs::default());
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(odd);
    }

    /// The right button is a single-type choice. Earlier files (`yok`, a measurement id) are read
    /// as they are; continuous tools are written and read back; a marker is not assigned to the
    /// right button; the default is spelled as before (`yok`).
    #[test]
    fn right_tool_reads_old_files_and_round_trips() {
        for (v, want) in [
            ("yok", Tool::Window),
            ("pencere", Tool::Window),
            ("angle", Tool::Measure(Kind::Angle)),
            ("rectangle", Tool::Measure(Kind::Rectangle)),
            ("pan", Tool::Pan),
            ("zoom", Tool::Zoom),
            ("kaydir", Tool::Scroll),
        ] {
            let (p, notes) = parse(&format!("surum=1\nsag_tus={v}\n")).unwrap();
            assert_eq!((p.s().right_tool, notes.len()), (want, 0), "{v}");
        }
        for v in ["square", "oval", "tasi"] {
            let (p, notes) = parse(&format!("surum=1\nsag_tus={v}\n")).unwrap();
            assert_eq!((p.s().right_tool, notes.len()), (Tool::Window, 1), "{v}");
        }
        assert!(render(&Prefs::default()).contains("sag_tus=yok"));
        let dir = temp("right");
        let mut store = Store::open(dir.clone());
        let mut pan = Prefs::default();
        pan.s_mut().right_tool = Tool::Pan;
        store.save(&pan).expect("kaydet");
        assert_eq!(
            Store::open(dir.clone()).saved.s().right_tool,
            Tool::Pan,
            "open again"
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// In an old file without the key, the order of planes with the same number is ON; a value that
    /// was turned off is saved and read back exactly; an invalid value leaves only this field at
    /// its default.
    /// The series panel width is optional; the default is not written to the file, a value out of
    /// range returns to the default, and an old file is read as it is.
    #[test]
    fn series_panel_width_is_optional_bounded_and_round_trips() {
        let mut p = Prefs::default();
        assert_eq!(p.s().series_width, 0);
        assert!(!render(&p).contains("seri_paneli"));
        p.s_mut().series_width = 300;
        let text = render(&p);
        assert!(text.contains("seri_paneli=300\n"));
        let (back, notes) = parse(&text).unwrap();
        assert_eq!(back.s().series_width, 300);
        assert!(notes.is_empty());
        for bad in ["seri_paneli=5", "seri_paneli=9000", "seri_paneli=geniş"] {
            let (q, notes) = parse(&format!("{}{bad}\n", render(&Prefs::default()))).unwrap();
            assert_eq!(q.s().series_width, 0, "{bad}");
            assert_eq!(notes.len(), 1, "{bad}");
        }
    }

    /// Later fields: not written to the file while at their defaults, they round-trip, and a
    /// corrupt value resets only itself.
    #[test]
    fn the_12d_fields_round_trip_and_stay_out_of_a_default_file() {
        let keys = [
            "pencere_hatirla",
            "seri_gorunumu",
            "kalem_turu",
            "kalem_kalinligi",
            "yumusak_olcek",
        ];
        let plain = render(&Prefs::default());
        assert!(keys.iter().all(|k| !plain.contains(k)));
        let mut p = Prefs {
            window_memory: false,
            ..Prefs::default()
        };
        let s = p.s_mut();
        (s.series_view, s.ink_kind, s.ink_width, s.smooth) = (2, 1, 9, false);
        let text = render(&p);
        assert!(keys.iter().all(|k| text.contains(k)));
        assert_eq!(parse(&text).expect("geri").0, p);
        for k in keys {
            let (q, notes) = parse(&format!("surum=1\n{k}=bozuk\n")).expect("corrupt value");
            assert_eq!((q, notes.len()), (Prefs::default(), 1), "{k}");
        }
    }

    #[test]
    fn plan_order_defaults_on_and_round_trips() {
        let (p, notes) = parse("surum=1\ntema=compact\n").expect("old file");
        assert!(p.plan_order && notes.is_empty());
        let off = Prefs {
            plan_order: false,
            ..Prefs::default()
        };
        let text = render(&off);
        assert!(text.contains("ayni_numara_cekim_sirasi=0"));
        assert_eq!(parse(&text).expect("geri").0, off);
        let (p, notes) = parse("surum=1\nayni_numara_cekim_sirasi=belki\n").expect("corrupt value");
        assert!(p.plan_order && notes.len() == 1);
    }

    /// An old file without a cine speed is read with the default of 12; a value out of range
    /// returns only that field to its default (with a note), and the other fields are kept.
    #[test]
    fn cine_speed_is_optional_and_bounded() {
        let old = "surum=1\ntema=compact\nolcek=125\n";
        let (p, notes) = parse(old).expect("old file");
        assert_eq!((p.s().cine_fps, p.s().scale, notes.len()), (12, 125, 0));
        for (v, want) in [
            ("1", 1),
            ("60", 60),
            ("0", 12),
            ("61", 12),
            ("12.5", 12),
            ("", 12),
        ] {
            let (p, notes) = parse(&format!("surum=1\nolcek=125\nsine_hizi={v}\n")).unwrap();
            assert_eq!((p.s().cine_fps, p.s().scale), (want, 125), "{v}");
            assert_eq!(notes.is_empty(), want != 12 || v == "12", "{v}: {notes:?}");
        }
    }

    /// The file contains preference keys only: there is no field for a patient, path, UID, series
    /// or history.
    #[test]
    fn the_file_holds_only_preference_keys() {
        const KEYS: [&str; 45] = [
            "surum",
            "tema",
            "olcek",
            "sag_tus",
            "iki_tikla_mesafe",
            "olcumden_sonra_kaydir",
            "olcum_rengi",
            "olcum_kalinligi",
            "kalem_rengi",
            "sine_hizi",
            "ayni_numara_cekim_sirasi",
            "sonraki_kimlik",
            "sablon",
            "kisayol",
            "seri_paneli",
            "bellek_siniri",
            "varsayilan_profil",
            "sonraki_profil",
            "profil",
            "arac_cubugu",
            "yazilar",
            "duzen",
            "orta_tus",
            "tekerlek",
            "tekerlek_ters",
            "shift_adim",
            "cift_tik",
            "has_pencere",
            "has_zoom",
            "has_kaydir",
            "has_tekerlek_zoom",
            "has_3b",
            "mpr_cizgi",
            "mpr_tutamac",
            "mpr_cizgiler",
            "ucb_yuzey",
            "favori",
            "sablon_tusu",
            "pencere_hatirla",
            "seri_gorunumu",
            "kalem_turu",
            "kalem_kalinligi",
            "yumusak_olcek",
            "tamam",
            "",
        ];
        let mut p = rich();
        p.window_memory = false;
        let x = p.s_mut();
        (x.series_view, x.ink_kind, x.ink_width, x.smooth) = (1, 1, 9, false);
        let text = render(&p);
        let mut seen = std::collections::HashSet::new();
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let key = line.split('=').next().unwrap();
            assert!(KEYS.contains(&key), "{line}");
            seen.insert(key.to_string());
        }
        // The example really writes every profile field (the list is not vacuous).
        for key in KEYS.iter().filter(|k| !k.is_empty()) {
            assert!(seen.contains(*key), "{key} was not written");
        }
    }

    /// A file written by a version whose interface was Turkish: the header lines are comments,
    /// and the stored profile names are the user's content. They are shown and written back as
    /// they are, including the name that the old version gave to the first profile.
    #[test]
    fn a_file_of_the_turkish_version_keeps_its_profile_names() {
        let now = render(&rich());
        let first = format!("profil=1;{FIRST_PROFILE}\n");
        assert!(now.starts_with(HEADER) && now.contains(&first));
        let lines: Vec<&str> = now.lines().collect();
        let old = format!(
            "# LeanDicom-RS tercihleri\n# Bu dosya Ayarlar penceresinden yazılır.\n{}\n",
            lines[2..].join("\n")
        )
        .replace(&first, "profil=1;Genel\n");
        let (p, notes) = parse(&old).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(p.profiles[0].name, "Genel");
        assert_eq!(p.presets, rich().presets);
        let again = render(&p);
        assert!(again.contains("profil=1;Genel\n") && !again.contains(&first));
        assert_eq!(
            again.replace("profil=1;Genel\n", &first),
            now,
            "nothing else changes when the old file is written again"
        );
    }

    /// A format 1 file is read into a single profile with the built-in first name; no field is
    /// lost, and the later fields take the defaults of the old behavior.
    #[test]
    fn a_format_one_file_becomes_one_profile_with_the_old_behaviour() {
        let old = "# LeanDicom-RS tercihleri\nsurum=1\ntema=compact\nolcek=115\nsag_tus=pan\n\
iki_tikla_mesafe=1\nolcumden_sonra_kaydir=0\nolcum_rengi=eflatun\nolcum_kalinligi=kalin\n\
kalem_rengi=kirmizi\nsine_hizi=27\nayni_numara_cekim_sirasi=0\nseri_paneli=300\n\
sonraki_kimlik=3\nsablon=2;-600.5;1500.25;Benim beyin\nkisayol=tool.zoom;Y\n";
        let (p, notes, version) = parse_versioned(old).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(version, 1);
        assert_eq!(p.profiles.len(), 1);
        assert_eq!(
            (p.profiles[0].id, p.profiles[0].name.as_str()),
            (1, "General")
        );
        assert_eq!((p.default_profile, p.next_profile), (1, 2));
        let s = p.s();
        assert_eq!(
            (s.theme, s.scale, s.right_tool),
            ("compact", 115, Tool::Pan)
        );
        assert!(s.click_length && !s.return_to_scroll && !p.plan_order);
        assert_eq!((s.measure_color, s.measure_width, s.ink_color), (3, 2, 0));
        assert_eq!((s.cine_fps, s.series_width), (27, 300));
        assert_eq!((p.presets[0].level, p.presets[0].width), (-600.5, 1500.25));
        let zoom = crate::commands::commands()
            .iter()
            .position(|c| c.id == "tool.zoom")
            .unwrap();
        assert_eq!(s.keys.get(zoom), Chord::parse("Y"));
        // Later fields: the old behavior.
        let d = Settings::default();
        assert_eq!(
            (&s.toolbar, s.mouse, s.overlay, s.layout, s.mpr, s.surface),
            (&d.toolbar, d.mouse, d.overlay, d.layout, d.mpr, d.surface)
        );
        assert!(s.favorites.is_empty() && s.keys.presets().is_empty());
        assert!(s.toolbar.is_default() && p.memory_cap == 0);
    }

    /// A format 1 file is backed up at the first save; the new file is format 2 and carries the
    /// same settings.
    #[test]
    fn saving_over_a_format_one_file_backs_it_up_first() {
        let dir = temp("upgrade");
        let path = dir.join(FILE_NAME);
        let old = "surum=1\ntema=professional\nolcek=125\n";
        fs::write(&path, old).unwrap();
        let mut s = Store::open(dir.clone());
        assert!(s.upgrades());
        assert_eq!(s.status, Status::Loaded(Vec::new()));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            old,
            "reading does not write"
        );
        let kept = s.saved.clone();
        assert_eq!(s.save(&kept), Ok(true));
        assert!(!s.upgrades());
        let backups: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".yedek-"))
            .map(|e| fs::read_to_string(e.path()).unwrap())
            .collect();
        assert_eq!(backups, [old.to_string()]);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("surum=2\n") && text.contains("profil=1;General\n"));
        let again = Store::open(dir.clone());
        assert_eq!(again.saved, kept);
        assert_eq!(again.saved.s().theme, "professional");
        // A second save produces no new backup.
        let mut again = again;
        assert_eq!(again.save(&kept), Ok(true));
        let count = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".yedek-"))
            .count();
        assert_eq!(count, 1);
        let _ = fs::remove_dir_all(dir);
    }

    /// Window values are not rounded in the file: decimals come back bit for bit.
    #[test]
    fn window_values_keep_every_decimal() {
        let mut p = Prefs::default();
        for (id, level, width) in [
            (1, 40.1, 80.3),
            (2, -1_023.999_999_9, 0.1 + 0.2),
            (3, 1e-3, 131_071.999_9),
        ] {
            p.presets.push(UserPreset {
                id,
                name: format!("S{id}"),
                level,
                width: f64::max(width, 1.0),
            });
        }
        p.next_id = 4;
        let (q, notes) = parse(&render(&p)).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        for (a, b) in p.presets.iter().zip(&q.presets) {
            assert_eq!(a.level.to_bits(), b.level.to_bits(), "{}", a.name);
            assert_eq!(a.width.to_bits(), b.width.to_bits(), "{}", a.name);
        }
    }

    #[test]
    fn profiles_are_created_copied_renamed_and_deleted_by_identity() {
        let mut p = Prefs::default();
        let a = p.add_profile("BT", p.s().clone()).unwrap();
        assert_eq!((a, p.next_profile), (2, 3));
        assert!(
            p.add_profile("bt", Settings::default()).is_err(),
            "same name"
        );
        assert!(p.add_profile("  ", Settings::default()).is_err());
        assert!(p.add_profile("a;b", Settings::default()).is_err());
        assert!(p.clean_profile_name("BT", Some(a)).is_ok(), "its own name");
        p.profile_mut(a).s.theme = "compact";
        p.default_profile = a;
        assert_eq!(p.s().theme, "compact");
        // A deleted default: the first profile becomes the default; the identity is not handed out
        // again.
        p.remove_profile(a).unwrap();
        assert_eq!(p.default_profile, 1);
        assert_eq!(p.add_profile("MR", Settings::default()).unwrap(), 3);
        p.remove_profile(3).unwrap();
        assert!(p.remove_profile(1).is_err(), "last profile");
        // An unknown identity falls back to the default profile (if the session profile is
        // deleted).
        assert_eq!(p.profile(99).id, 1);
        for n in 0..MAX_PROFILES - 1 {
            p.add_profile(&format!("P{n}"), Settings::default())
                .unwrap();
        }
        assert!(p.add_profile("fazla", Settings::default()).is_err());
    }

    #[test]
    fn broken_profile_lines_never_take_the_other_settings_down() {
        // An unknown default profile, a key for an unknown preset, a preset on a taken key, a
        // corrupt favorite.
        let text = "surum=2\nsablon=4;40;80;Kafa\nvarsayilan_profil=9\nprofil=3;BT\ntema=compact\n\
sablon_tusu=5;F9\nsablon_tusu=4;W\nsablon_tusu=4;F10\nfavori=u4,u8,b2,b99,u4\narac_cubugu=open,uzay\n\
has_zoom=5000\nprofil=4;BT\ntema=professional\n";
        let (p, notes) = parse(text).unwrap();
        assert_eq!(p.profiles.len(), 2);
        assert_eq!(p.default_profile, 3, "fell back to the first profile");
        assert_eq!(p.next_profile, 5);
        let s = &p.profile(3).s;
        assert_eq!(s.theme, "compact");
        assert_eq!(s.keys.presets(), [(4, Chord::parse("F10").unwrap())]);
        assert_eq!(s.favorites, [PresetRef::User(4), PresetRef::Builtin(2)]);
        assert!(s.toolbar.is_default());
        assert_eq!(s.mouse.zoom, 100);
        // A second profile with the same name is not lost; its name is corrected.
        assert_eq!(p.profile(4).s.theme, "professional");
        assert_ne!(p.profile(4).name, p.profile(3).name);
        assert_eq!(notes.len(), 9, "{notes:?}");
        assert!(notes.iter().all(|n| !n.is_empty()));
        // A duplicate profile identity and too many profiles make the file unusable (not
        // overwritten, backed up).
        assert!(matches!(
            parse("surum=2\nprofil=1;A\nprofil=1;B\n"),
            Err(Status::Corrupt(_))
        ));
        let many: String = (1..=MAX_PROFILES + 1)
            .map(|i| format!("profil={i};P{i}\n"))
            .collect();
        assert!(matches!(
            parse(&format!("surum=2\n{many}")),
            Err(Status::Corrupt(_))
        ));
        assert_eq!(parse("surum=3\n"), Err(Status::Future(3)));
    }

    /// When a preset is deleted, the keys and favorites bound to it are removed from all profiles;
    /// the others do not shift.
    #[test]
    fn forgetting_a_preset_clears_its_links_in_every_profile() {
        let mut p = rich();
        p.forget_preset(7);
        for profile in &p.profiles {
            assert!(!profile.s.favorites.contains(&PresetRef::User(7)));
            assert!(profile.s.keys.preset(7).is_none());
            assert!(profile.s.favorites.contains(&PresetRef::Builtin(6)));
        }
        assert_eq!(p.profile(1).s.keys.preset(2), Chord::parse("F9"));
    }

    #[test]
    fn overlay_sets_round_trip_and_name_themselves() {
        for (name, set) in Overlay::SETS {
            assert_eq!(set.set_name(), name);
            assert_eq!(Overlay::parse(&set.render()), Some(set));
        }
        let mut o = Overlay::STANDARD;
        o.set(1, false);
        assert_eq!(o.set_name(), "User-defined");
        assert!(!o.name && o.get(0) && !o.get(1));
        assert_eq!(Overlay::parse(""), Some(Overlay::NONE));
        assert_eq!(Overlay::parse("kesit,kesit"), None);
        assert_eq!(Overlay::parse("kesit,hasta_adi"), None);
    }
}
