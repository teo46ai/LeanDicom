//! Command registry of the main window and the shortcut mapping.
//!
//! Keyboard, tooltips and menus read the same `Keymap`: a key assigned to a command looks the same
//! everywhere and works through the same path. Ids are stored in the persistent settings and never
//! change. Esc, Enter, the arrows and Tab without modifiers are not here: they are reserved for the
//! canvas and synchronisation.

use std::sync::OnceLock;

use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::app::{Act, TurnOp};
use crate::input::Tool;
use crate::measure::Kind;
use crate::pane;
use crate::presets::PresetRef;

/// Names of assignable keys; a key outside the table cannot be a shortcut.
const KEYS: &[&str] = &[
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "H",
    "I",
    "J",
    "K",
    "L",
    "M",
    "N",
    "O",
    "P",
    "Q",
    "R",
    "S",
    "T",
    "U",
    "V",
    "W",
    "X",
    "Y",
    "Z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "Delete",
    "Insert",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Space",
    "Backspace",
    ",",
    ".",
    "-",
];

/// Commands with a default key that were added after settings format 1 was published. An explicit
/// assignment in an old file takes precedence over their default (see
/// `Keymap::from_overrides_noting`).
const LATER_DEFAULTS: &[&str] = &["cine"];

/// A single key sequence: modifiers plus one key from the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: &'static str,
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.shift, "Shift+"),
            (self.alt, "Alt+"),
        ] {
            if on {
                f.write_str(name)?;
            }
        }
        f.write_str(self.key)
    }
}

fn key_name(name: &str) -> Option<&'static str> {
    KEYS.iter().copied().find(|k| k.eq_ignore_ascii_case(name))
}

impl Chord {
    /// The "Ctrl+Shift+E" form; an unknown key or modifier is an error.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts: Vec<&str> = text.split('+').collect();
        let key = key_name(parts.pop()?.trim())?;
        let mut c = Chord {
            ctrl: false,
            shift: false,
            alt: false,
            key,
        };
        for m in parts {
            let flag = match m.trim().to_ascii_lowercase().as_str() {
                "ctrl" => &mut c.ctrl,
                "shift" => &mut c.shift,
                "alt" => &mut c.alt,
                _ => return None,
            };
            if *flag {
                return None;
            }
            *flag = true;
        }
        Some(c)
    }

    fn with(key: &'static str, ctrl: bool, shift: bool, alt: bool) -> Self {
        Chord {
            ctrl,
            shift,
            alt,
            key,
        }
    }

    /// A key received by the viewer. Letters are converted to upper case independently of the
    /// keyboard layout.
    pub fn from_winit(key: &Key, m: ModifiersState) -> Option<Self> {
        let name = match key {
            Key::Character(c) => {
                let c = c.to_lowercase();
                let mut chars = c.chars();
                let (Some(ch), None) = (chars.next(), chars.next()) else {
                    return None;
                };
                if !ch.is_ascii() {
                    return None;
                }
                key_name(&ch.to_ascii_uppercase().to_string())?
            }
            Key::Named(n) => named(*n)?,
            _ => return None,
        };
        Some(Self::with(
            name,
            m.control_key(),
            m.shift_key(),
            m.alt_key(),
        ))
    }

    /// Capture in Settings: an egui key. For reserved keys the `Err` reason is returned.
    pub fn from_egui(key: egui::Key, m: egui::Modifiers) -> Result<Self, &'static str> {
        use egui::Key as K;
        if matches!(
            key,
            K::Escape
                | K::Enter
                | K::Tab
                | K::ArrowUp
                | K::ArrowDown
                | K::ArrowLeft
                | K::ArrowRight
        ) || key == K::Quote
        {
            return Err("This key is reserved (Esc, Enter, Tab, arrows, \")");
        }
        let name = match key {
            K::Comma => Some(","),
            K::Period => Some("."),
            K::Minus => Some("-"),
            K::PageUp => Some("PageUp"),
            K::PageDown => Some("PageDown"),
            _ => key_name(key.name()),
        }
        .ok_or("This key cannot be used as a shortcut")?;
        Ok(Self::with(name, m.ctrl || m.command, m.shift, m.alt))
    }
}

fn named(n: NamedKey) -> Option<&'static str> {
    use NamedKey as N;
    Some(match n {
        N::F1 => "F1",
        N::F2 => "F2",
        N::F3 => "F3",
        N::F4 => "F4",
        N::F5 => "F5",
        N::F6 => "F6",
        N::F7 => "F7",
        N::F8 => "F8",
        N::F9 => "F9",
        N::F10 => "F10",
        N::F11 => "F11",
        N::F12 => "F12",
        N::Delete => "Delete",
        N::Insert => "Insert",
        N::Home => "Home",
        N::End => "End",
        N::PageUp => "PageUp",
        N::PageDown => "PageDown",
        N::Space => "Space",
        N::Backspace => "Backspace",
        _ => return None,
    })
}

pub struct Command {
    /// Persistent id.
    pub id: &'static str,
    pub name: String,
    pub act: Act,
    pub default: Option<Chord>,
}

/// The implemented main window commands; the order is the list in Settings.
pub fn commands() -> &'static [Command] {
    static LIST: OnceLock<Vec<Command>> = OnceLock::new();
    LIST.get_or_init(|| {
        let c = |id, name: &str, act, key: Option<&str>| Command {
            id,
            name: name.to_string(),
            act,
            default: key.map(|k| Chord::parse(k).expect("default shortcut")),
        };
        let m = |kind| Act::Tool(Tool::Measure(kind));
        let p = |i| Act::Preset(PresetRef::Builtin(i));
        let mut v = vec![
            c("open", "Open Folder", Act::Open, Some("Ctrl+O")),
            c("settings", "Settings", Act::Settings, Some("Ctrl+,")),
            c(
                "updates",
                "Check for Updates",
                Act::Update(crate::update::Step::Check),
                None,
            ),
            // Local shortcuts of the C++ program (`viewer_window.cpp:787, 806-817`).
            c("open.t", "Open Patient", Act::Open, Some("Ctrl+T")),
            c(
                "open.n",
                "Open Patient (Alternative)",
                Act::Open,
                Some("Ctrl+N"),
            ),
            c(
                "patient.close",
                "Close Patient (Alternative)",
                Act::ClosePatient,
                Some("Ctrl+Shift+W"),
            ),
            // A single study and the patient group are separate actions.
            c("study.close", "Close Active Study", Act::CloseActive, None),
            c(
                "study.compare",
                "Open Next Study Side by Side",
                Act::CompareNext,
                None,
            ),
            c(
                "patient.reopen",
                "Reopen Last Closed Patient or Study",
                Act::ReopenClosed,
                Some("Ctrl+Shift+T"),
            ),
            c(
                "folder.rescan",
                "Rescan Active Local Folder",
                Act::Rescan,
                Some("Ctrl+Shift+R"),
            ),
            c("fullscreen", "Full Screen", Act::Fullscreen, Some("F11")),
            // C++ `transform:*`, no default key (`viewer_window.cpp:658-689`).
            c(
                "transform.right",
                "Rotate 90° Right",
                Act::Turn(TurnOp::Right),
                None,
            ),
            c("info.open", "DICOM Information", Act::DicomInfo, None),
            c(
                "export.png",
                "Save View as PNG",
                Act::Export(crate::app::ExportKind::Png),
                Some("Ctrl+Shift+S"),
            ),
            c(
                "export.dicom",
                "Export Study as DICOM",
                Act::Export(crate::app::ExportKind::Dicom),
                Some("Ctrl+S"),
            ),
            c("smooth", "Smooth / Pixel Scaling", Act::Smooth, None),
            c("transform.fine", "Free Rotate", Act::FineRotate, None),
            c(
                "transform.left",
                "Rotate 90° Left",
                Act::Turn(TurnOp::Left),
                None,
            ),
            c(
                "transform.mirror_h",
                "Flip Horizontal · Left / Right",
                Act::Turn(TurnOp::MirrorH),
                None,
            ),
            c(
                "transform.mirror_v",
                "Flip Vertical · Top / Bottom",
                Act::Turn(TurnOp::MirrorV),
                None,
            ),
            c(
                "tool.scroll",
                "Scroll Slices",
                Act::Tool(Tool::Scroll),
                Some("S"),
            ),
            c(
                "tool.window",
                "Window/Level (W/L)",
                Act::Tool(Tool::Window),
                Some("W"),
            ),
            c("tool.pan", "Pan", Act::Tool(Tool::Pan), Some("P")),
            c("tool.zoom", "Zoom", Act::Tool(Tool::Zoom), None),
            c("boxzoom", "Area Zoom", Act::BoxZoom, Some("Z")),
            c("measure.length", "Distance", m(Kind::Length), Some("M")),
            c("measure.angle", "Angle", m(Kind::Angle), None),
            c("measure.cobb", "Cobb Angle", m(Kind::Cobb), None),
            c(
                "measure.ellipse",
                "Ellipse ROI",
                m(Kind::Ellipse),
                Some("H"),
            ),
            c(
                "measure.rectangle",
                "Rectangle ROI",
                m(Kind::Rectangle),
                None,
            ),
            c("measure.polygon", "Polygon ROI", m(Kind::Polygon), None),
            c(
                "mark.square",
                "Rectangle Marker",
                m(Kind::RectMark),
                Some("Ctrl+X"),
            ),
            c(
                "mark.oval",
                "Ellipse Marker",
                m(Kind::OvalMark),
                Some("Ctrl+C"),
            ),
            c(
                "clear.slice",
                "Delete Measurements and Markers in This Image",
                Act::ClearSlice,
                Some("Delete"),
            ),
            c(
                "clear.study",
                "Delete All Measurements and Markers in Active Study",
                Act::ClearStudy,
                None,
            ),
            c("undo", "Undo Last Measurement", Act::Undo, Some("Ctrl+Z")),
            c("reset", "Reset View", Act::Reset, Some("R")),
            c("fit", "Fit to Window", Act::Fit, Some("F")),
            c("fit.o", "Fit to Window (Second Key)", Act::Fit, Some("O")),
            c("fit.0", "Fit to Window (Third Key)", Act::Fit, Some("0")),
            c("invert", "Invert Grayscale", Act::Invert, Some("I")),
            c(
                "window.manual",
                "Enter W/L Manually",
                Act::ManualWindow,
                None,
            ),
            c("native", "Actual Pixels (1:1)", Act::Native, Some("1")),
            c("lines", "Reference Lines", Act::Lines, Some("L")),
            c("cine", "Play / Stop Cine", Act::Cine, Some("Space")),
            c(
                "equalize",
                "Sync Panes",
                Act::Equalize,
                Some("Ctrl+Shift+E"),
            ),
            c("overlay", "Overlay Text", Act::Overlay, Some("T")),
            c(
                "diagnostics",
                "Diagnostic Info",
                Act::Diagnostics,
                Some("D"),
            ),
            c("mpr", "MPR — Multiplanar Reconstruction", Act::Mpr, None),
            c("mip", "3D / MIP / MinIP Window", Act::Mip, None),
            c("cinematic", "Cinematic Render Window", Act::Cinematic, None),
            c("volumetry", "Volumetry Window", Act::Volumetry, None),
            c("vessel", "Vessel Analysis Window", Act::Vessel, None),
            c("endo", "Virtual Endoscopy Window", Act::Endo, None),
            c("preset.auto", "Preset: DICOM / Auto", p(0), None),
            c("preset.brain", "Preset: Brain", p(1), Some("F4")),
            c("preset.subdural", "Preset: Subdural", p(2), None),
            c("preset.stroke", "Preset: Stroke", p(3), Some("F3")),
            c("preset.lung", "Preset: Lung", p(4), Some("F7")),
            c("preset.mediastinum", "Preset: Mediastinum", p(5), None),
            c("preset.bone", "Preset: Bone", p(6), Some("F5")),
            c("preset.liver", "Preset: Liver", p(7), None),
            c("preset.soft", "Preset: Soft Tissue", p(8), Some("F6")),
            c("preset.mip", "Preset: MIP", p(9), None),
            // Tiled slices; no default key.
            c(
                "sheet.toggle",
                "Tile Slices (On / Off)",
                Act::Sheet(crate::app::SheetAct::Toggle),
                None,
            ),
            // Newer commands without a default key (they cannot collide with old settings files).
            c("series.next", "Next Series", Act::SeriesStep(true), None),
            c(
                "series.prev",
                "Previous Series",
                Act::SeriesStep(false),
                None,
            ),
            c("tab.next", "Next Patient Tab", Act::TabStep(true), None),
            c(
                "tab.prev",
                "Previous Patient Tab",
                Act::TabStep(false),
                None,
            ),
            c(
                "pane.maximize",
                "Maximize / Restore Pane",
                Act::Maximize,
                None,
            ),
            c("picker", "Split Screen (Grid Picker)", Act::Picker, None),
            c("sync", "Synchronized Scrolling", Act::Sync, None),
            c(
                "panel.series",
                "Show / Hide Series Panel",
                Act::SeriesPanel,
                None,
            ),
            c(
                "panel.view",
                "Series List View (Large / Compact / Text)",
                Act::SeriesViewNext,
                None,
            ),
            c("tabs.sort", "Sort Tabs by Patient Name", Act::TabSort, None),
            c(
                "profile.next",
                "Next Workspace Profile",
                Act::ProfileNext,
                None,
            ),
        ];
        const LAYOUT_IDS: [&str; 9] = [
            "layout.1", "layout.2", "layout.3", "layout.4", "layout.5", "layout.6", "layout.7",
            "layout.8", "layout.9",
        ];
        for (n, id) in (1..=9).zip(LAYOUT_IDS) {
            let (r, col) = pane::layout_of(n).expect("1-9");
            let key = format!("Ctrl+{n}");
            v.push(c(
                id,
                &format!("Grid {r}×{col}"),
                Act::Layout(r, col),
                Some(&key),
            ));
        }
        v
    })
}

/// Owner of a key: a command (list order) or a user window preset (persistent id).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    Command(usize),
    Preset(u32),
}

/// Shortcut sections in Settings; the order is the order of the list.
pub const GROUPS: [&str; 9] = [
    "File and Patient",
    "Tools",
    "Measurements and Markers",
    "Image",
    "Rotate and Flip",
    "Window Presets",
    "Layout and Navigation",
    "MPR and 3D",
    "Application",
];

/// Position of the command in `GROUPS` (from the id prefix).
pub fn group_of(id: &str) -> usize {
    let head = id.split('.').next().unwrap_or(id);
    match head {
        "open" | "patient" | "folder" | "export" | "info" => 0,
        "tool" | "boxzoom" => 1,
        "measure" | "mark" | "clear" | "undo" => 2,
        "reset" | "fit" | "invert" | "native" | "smooth" | "cine" | "overlay" => 3,
        "transform" => 4,
        "preset" => 5,
        "layout" | "equalize" | "lines" | "series" | "tab" | "pane" | "picker" | "sync"
        | "panel" => 6,
        "mpr" | "mip" | "volumetry" | "cinematic" | "vessel" | "endo" => 7,
        _ => 8,
    }
}

/// Keys assigned in command order, and the keys of user presets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    keys: Vec<Option<Chord>>,
    /// `(preset id, key)`, in id order. It does not shift when the name or order of a preset
    /// changes.
    presets: Vec<(u32, Chord)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            keys: commands().iter().map(|c| c.default).collect(),
            presets: Vec::new(),
        }
    }
}

impl Keymap {
    pub fn get(&self, i: usize) -> Option<Chord> {
        self.keys.get(i).copied().flatten()
    }

    pub fn set(&mut self, i: usize, chord: Option<Chord>) {
        if let Some(k) = self.keys.get_mut(i) {
            *k = chord;
        }
    }

    pub fn lookup(&self, chord: Chord) -> Option<Act> {
        match self.owner(chord)? {
            Slot::Command(i) => Some(commands()[i].act),
            Slot::Preset(id) => Some(Act::Preset(PresetRef::User(id))),
        }
    }

    /// Owner of the key (first match).
    pub fn owner(&self, chord: Chord) -> Option<Slot> {
        self.keys
            .iter()
            .position(|k| *k == Some(chord))
            .map(Slot::Command)
            .or_else(|| {
                self.presets
                    .iter()
                    .find(|p| p.1 == chord)
                    .map(|p| Slot::Preset(p.0))
            })
    }

    pub fn of(&self, slot: Slot) -> Option<Chord> {
        match slot {
            Slot::Command(i) => self.get(i),
            Slot::Preset(id) => self.preset(id),
        }
    }

    pub fn assign(&mut self, slot: Slot, chord: Option<Chord>) {
        match slot {
            Slot::Command(i) => self.set(i, chord),
            Slot::Preset(id) => self.set_preset(id, chord),
        }
    }

    /// Key of a user preset.
    pub fn preset(&self, id: u32) -> Option<Chord> {
        self.presets.iter().find(|p| p.0 == id).map(|p| p.1)
    }

    pub fn set_preset(&mut self, id: u32, chord: Option<Chord>) {
        self.presets.retain(|p| p.0 != id);
        if let Some(c) = chord {
            self.presets.push((id, c));
            self.presets.sort_by_key(|p| p.0);
        }
    }

    pub fn presets(&self) -> &[(u32, Chord)] {
        &self.presets
    }

    /// Command keys return to their defaults; of the preset keys only those without a conflict
    /// remain.
    pub fn reset_commands(&mut self) {
        let presets = std::mem::take(&mut self.presets);
        *self = Self::default();
        for (id, c) in presets {
            if self.owner(c).is_none() {
                self.presets.push((id, c));
            }
        }
    }

    /// For tooltips and menus: the first key assigned to this action.
    pub fn chord_for(&self, act: Act) -> Option<Chord> {
        if let Act::Preset(PresetRef::User(id)) = act {
            return self.preset(id);
        }
        commands()
            .iter()
            .zip(&self.keys)
            .find(|(c, k)| c.act == act && k.is_some())
            .and_then(|(_, k)| *k)
    }

    /// Pairs of owners that share a key (commands and presets together).
    pub fn conflicts(&self) -> Vec<(Slot, Slot, Chord)> {
        let all: Vec<(Slot, Chord)> = self
            .keys
            .iter()
            .enumerate()
            .filter_map(|(i, k)| k.map(|c| (Slot::Command(i), c)))
            .chain(self.presets.iter().map(|p| (Slot::Preset(p.0), p.1)))
            .collect();
        let mut out = Vec::new();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                if a.1 == b.1 {
                    out.push((a.0, b.0, a.1));
                }
            }
        }
        out
    }

    /// Pairs of commands that share a key (for the file reading rule).
    fn command_conflicts(&self) -> Vec<(usize, usize, Chord)> {
        let mut out = Vec::new();
        for (i, a) in self.keys.iter().enumerate() {
            for (j, b) in self.keys.iter().enumerate().skip(i + 1) {
                if let (Some(a), Some(b)) = (a, b)
                    && a == b
                {
                    out.push((i, j, *a));
                }
            }
        }
        out
    }

    /// Assignments that differ from the default: `(id, key or empty)`.
    pub fn overrides(&self) -> Vec<(&'static str, Option<Chord>)> {
        commands()
            .iter()
            .zip(&self.keys)
            .filter(|(c, k)| c.default != **k)
            .map(|(c, k)| (c.id, *k))
            .collect()
    }

    /// Stored assignments. With an unknown id, an unreadable key, a repetition or a conflict the
    /// whole set is rejected; the caller returns all shortcuts to their defaults.
    /// Compatibility: if a key EXPLICITLY assigned in the file collides with the default of a
    /// command that is not named in the file and was added AFTER format 1 was published
    /// (`LATER_DEFAULTS`, for example `cine` = Space), the user's assignment stays and that default
    /// is cleared. All other conflicts are rejected as before.
    #[cfg(test)]
    pub fn from_overrides(list: &[(String, String)]) -> Result<Self, String> {
        Self::from_overrides_noting(list).map(|(k, _)| k)
    }

    /// `from_overrides` plus the command names of the newer defaults that were cleared (for the
    /// settings note).
    pub fn from_overrides_noting(list: &[(String, String)]) -> Result<(Self, Vec<String>), String> {
        let mut map = Self::default();
        let mut seen = std::collections::HashSet::new();
        for (id, key) in list {
            let i = commands()
                .iter()
                .position(|c| c.id == id)
                .ok_or_else(|| format!("unknown command “{id}”"))?;
            if !seen.insert(i) {
                return Err(format!("“{id}” is assigned twice"));
            }
            let chord = if key.is_empty() {
                None
            } else {
                Some(Chord::parse(key).ok_or_else(|| format!("“{key}” could not be read"))?)
            };
            map.keys[i] = chord;
        }
        let mut yielded = Vec::new();
        for (a, b, k) in map.command_conflicts() {
            let loser = match (seen.contains(&a), seen.contains(&b)) {
                (true, false) => b,
                (false, true) => a,
                _ => continue,
            };
            if !LATER_DEFAULTS.contains(&commands()[loser].id) {
                continue;
            }
            if map.keys[loser] == Some(k) {
                map.keys[loser] = None;
                yielded.push(format!(
                    "The {} shortcut ({k}) was left to the stored assignment",
                    commands()[loser].name
                ));
            }
        }
        if let Some((a, b, k)) = map.command_conflicts().first() {
            return Err(format!(
                "{k}: {} and {} conflict",
                commands()[*a].name,
                commands()[*b].name
            ));
        }
        Ok((map, yielded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_have_no_conflicts_and_keep_the_documented_keys() {
        let k = Keymap::default();
        assert!(k.conflicts().is_empty());
        let ids: std::collections::HashSet<_> = commands().iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), commands().len(), "identities are unique");
        let at = |s: &str| k.lookup(Chord::parse(s).unwrap());
        assert_eq!(at("Ctrl+O"), Some(Act::Open));
        assert_eq!(at("Ctrl+X"), Some(Act::Tool(Tool::Measure(Kind::RectMark))));
        assert_eq!(at("Ctrl+C"), Some(Act::Tool(Tool::Measure(Kind::OvalMark))));
        assert_eq!(at("F3"), Some(Act::Preset(PresetRef::Builtin(3))));
        assert_eq!(at("F7"), Some(Act::Preset(PresetRef::Builtin(4))));
        assert_eq!(at("Ctrl+2"), Some(Act::Layout(1, 2)));
        assert_eq!(at("Ctrl+4"), Some(Act::Layout(2, 1)));
        assert_eq!(at("Ctrl+Shift+E"), Some(Act::Equalize));
        assert_eq!(at("0"), Some(Act::Fit));
        assert_eq!(at("Ctrl+,"), Some(Act::Settings));
        // Local shortcuts of the C++ program.
        assert_eq!(at("Ctrl+T"), Some(Act::Open));
        assert_eq!(at("Ctrl+N"), Some(Act::Open));
        assert_eq!(at("Ctrl+Shift+W"), Some(Act::ClosePatient));
        assert_eq!(at("Ctrl+Shift+T"), Some(Act::ReopenClosed));
        assert_eq!(at("Ctrl+Shift+R"), Some(Act::Rescan));
        assert_eq!(at("F11"), Some(Act::Fullscreen));
        assert_eq!(at("Shift+M"), None, "the modifier must match exactly");
        // Configured keys are not in the list.
        for reserved in ["Escape", "Enter", "Tab", "ArrowUp", "\""] {
            assert!(Chord::parse(reserved).is_none(), "{reserved}");
        }
    }

    /// The default for Space is cine; if an old file assigns Space to another command, that
    /// assignment stays and the shortcuts are not all reset (only cine is left without a key).
    #[test]
    fn an_old_file_that_took_space_keeps_it_and_only_cine_yields() {
        let k = Keymap::default();
        assert_eq!(k.lookup(Chord::parse("Space").unwrap()), Some(Act::Cine));
        let (k, notes) =
            Keymap::from_overrides_noting(&[("fit".into(), "Space".into())]).expect("uyumlu");
        assert_eq!(k.lookup(Chord::parse("Space").unwrap()), Some(Act::Fit));
        assert_eq!(k.chord_for(Act::Cine), None);
        assert_eq!(k.lookup(Chord::parse("Ctrl+O").unwrap()), Some(Act::Open));
        assert_eq!(notes.len(), 1, "{notes:?}");
        // If two explicit assignments conflict, the set is still rejected as a whole.
        assert!(
            Keymap::from_overrides(&[
                ("fit".into(), "Space".into()),
                ("cine".into(), "Space".into())
            ])
            .is_err()
        );
    }

    #[test]
    fn chords_round_trip_and_reject_garbage() {
        for s in [
            "Ctrl+Shift+E",
            "F3",
            "Delete",
            "Ctrl+,",
            "Alt+PageDown",
            "Shift+-",
        ] {
            assert_eq!(Chord::parse(s).unwrap().to_string(), s);
        }
        for s in ["", "Ctrl+", "Hyper+A", "Ctrl+Ctrl+A", "AB", "Ctrl+Escape"] {
            assert!(Chord::parse(s).is_none(), "{s}");
        }
        assert_eq!(
            Chord::parse("ctrl+shift+e").unwrap().to_string(),
            "Ctrl+Shift+E"
        );
    }

    #[test]
    fn winit_and_egui_name_the_same_chord() {
        let w = Chord::from_winit(&Key::Character("x".into()), ModifiersState::CONTROL);
        let e = Chord::from_egui(egui::Key::X, egui::Modifiers::CTRL);
        assert_eq!(w, e.ok());
        assert_eq!(
            Chord::from_winit(&Key::Named(NamedKey::F5), ModifiersState::empty()),
            Chord::from_egui(egui::Key::F5, egui::Modifiers::NONE).ok()
        );
        assert_eq!(
            Chord::from_winit(&Key::Character(",".into()), ModifiersState::CONTROL),
            Chord::from_egui(egui::Key::Comma, egui::Modifiers::CTRL).ok()
        );
        assert!(Chord::from_egui(egui::Key::Escape, egui::Modifiers::NONE).is_err());
        assert!(Chord::from_egui(egui::Key::Tab, egui::Modifiers::NONE).is_err());
        assert!(Chord::from_egui(egui::Key::Enter, egui::Modifiers::CTRL).is_err());
        assert!(Chord::from_winit(&Key::Character("ş".into()), ModifiersState::empty()).is_none());
    }

    #[test]
    fn a_saved_set_with_a_conflict_or_unknown_id_is_rejected_whole() {
        let ok = Keymap::from_overrides(&[("tool.zoom".into(), "Y".into())]).unwrap();
        assert_eq!(
            ok.lookup(Chord::parse("Y").unwrap()),
            Some(Act::Tool(Tool::Zoom))
        );
        assert_eq!(ok.overrides(), vec![("tool.zoom", Chord::parse("Y"))]);
        let cleared = Keymap::from_overrides(&[("open".into(), String::new())]).unwrap();
        assert_eq!(cleared.lookup(Chord::parse("Ctrl+O").unwrap()), None);
        let clash = Keymap::from_overrides(&[("tool.zoom".into(), "Ctrl+X".into())]);
        let e = clash.unwrap_err();
        assert!(e.contains("Rectangle Marker") && e.contains("Zoom"), "{e}");
        assert!(Keymap::from_overrides(&[("yok".into(), "Y".into())]).is_err());
        assert!(Keymap::from_overrides(&[("open".into(), "Ctrl+Hyper".into())]).is_err());
        assert!(
            Keymap::from_overrides(&[("open".into(), "Y".into()), ("open".into(), "U".into())])
                .is_err()
        );
    }
}
