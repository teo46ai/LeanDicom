//! The settings center: search and sections on the left, content on the right, and Apply / Save /
//! Cancel at the bottom.
//!
//! All changes are in a draft (`Editor::draft`). The appearance and interaction preferences of the
//! workspace profile being edited are previewed live (`App::preview_settings`): theme, scale,
//! toolbar, mouse, overlays. The preset library, the plane order and the file do not change until
//! Save. Apply saves and leaves the window open; Cancel, Esc and × undo the preview completely. The
//! preview does not change the open patient, the selected series, the window value, the zoom or the
//! measurements.

mod keys;
mod pages;
mod presets_page;
mod profiles;
mod toolbar_page;
pub mod transfer;

use egui::{Color32, RichText, Ui, Vec2};

use crate::app::{Act, App};
use crate::commands::{self, Chord, Slot};
use crate::prefs::{self, Prefs, Settings};
use crate::presets::{self, PresetRef, UserPreset, fold};
use crate::theme::{self, M, P};
use crate::ui::PRESETS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cat {
    Profiles,
    Look,
    Toolbar,
    Mouse,
    Keys,
    Presets,
    Overlay,
    Measure,
    Viewing,
    Volume,
    Performance,
    Transfer,
    About,
}

/// Scope of the section: written next to the heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Belongs to the workspace profile being edited.
    Profile,
    /// Shared by all profiles.
    Global,
    /// Profile and shared settings together; stated on each row.
    Mixed,
    Info,
}

/// `(section, name, one-line description, scope)`; the order is the list on the left.
pub const CATS: [(Cat, &str, &str, Scope); 13] = [
    (
        Cat::Profiles,
        "Workspace Profiles",
        "Named sets of settings: create them, copy them, switch between them.",
        Scope::Global,
    ),
    (
        Cat::Look,
        "Appearance and Theme",
        "Theme, interface scale and series panel.",
        Scope::Profile,
    ),
    (
        Cat::Toolbar,
        "Toolbar",
        "Which tools appear, in which order and group.",
        Scope::Profile,
    ),
    (
        Cat::Mouse,
        "Mouse and Navigation",
        "Button assignments, wheel, double-click and sensitivities.",
        Scope::Profile,
    ),
    (
        Cat::Keys,
        "Keyboard Shortcuts",
        "Keys for commands and window presets. A conflicting assignment is not saved.",
        Scope::Profile,
    ),
    (
        Cat::Presets,
        "Window Presets",
        "Window (W/L) presets: the built-in list and your own presets.",
        Scope::Mixed,
    ),
    (
        Cat::Overlay,
        "Overlay Text",
        "Which helper information appears in the pane and in the patient strip.",
        Scope::Profile,
    ),
    (
        Cat::Measure,
        "Measurements and Markers",
        "Color, width and behavior of measurements and pen drawings.",
        Scope::Profile,
    ),
    (
        Cat::Viewing,
        "Display",
        "Default screen layout, cine speed and plane cards.",
        Scope::Mixed,
    ),
    (
        Cat::Volume,
        "MPR and 3D",
        "Appearance of the guide lines, 3D start-up surface and rotation sensitivity.",
        Scope::Profile,
    ),
    (
        Cat::Performance,
        "Performance and Resources",
        "Graphics card, memory budgets and cache state.",
        Scope::Global,
    ),
    (
        Cat::Transfer,
        "Import / Export",
        "Write the settings to a file, or preview and import them from a file.",
        Scope::Global,
    ),
    (
        Cat::About,
        "About",
        "Version, updates, settings file, intended use and license.",
        Scope::Info,
    ),
];

fn cat_title(cat: Cat) -> &'static str {
    CATS.iter().find(|c| c.0 == cat).map_or("", |c| c.1)
}

/// The searchable settings of a section: `(title, extra search words)`. A page asks for every
/// setting with `Editor::on`; if the title is not here, a debug build stops (list and page stay
/// together).
fn rows(cat: Cat) -> &'static [(&'static str, &'static str)] {
    match cat {
        Cat::Profiles => &[(
            "Profiles",
            "profile create copy rename delete start-up default switch",
        )],
        Cat::Look => &[
            (
                "Window size and position",
                "remember maximize start-up place geometry",
            ),
            (
                "Theme",
                "original refined professional compact color dark density",
            ),
            (
                "Interface scale",
                "scale text size enlarge shrink dpi percent",
            ),
            ("Series panel width", "left panel thumbnail width"),
            ("Series list view", "large compact text preview thumbnail"),
        ],
        Cat::Toolbar => &[(
            "Toolbar layout",
            "tool hide show order move separator group drag default layout",
        )],
        Cat::Mouse => &[
            (
                "Right-button tool",
                "right click assign window pan zoom measurement",
            ),
            ("Middle-button tool", "wheel button middle click pan zoom"),
            ("Wheel", "scroll slice zoom ctrl direction reverse"),
            ("Shift+wheel step", "fast scroll skip slices"),
            ("Double-click", "maximize pane fit"),
            (
                "Sensitivity",
                "speed window level w/l zoom slice drag wheel percent",
            ),
            (
                "Mouse diagram",
                "left right middle button diagram assignments",
            ),
            ("Modifier keys", "ctrl shift alt fixed gestures pen"),
        ],
        Cat::Keys => &[(
            "Shortcut table",
            "key assign clear default conflict command",
        )],
        Cat::Presets => &[(
            "Preset list",
            "window level width w/l preset new copy order favorite shortcut delete",
        )],
        Cat::Overlay => &[
            ("Built-in layout", "standard minimal detailed user-defined"),
            (
                "Information to show",
                "patient name series date time slice window zoom acquisition parameters matrix \
                 pixel spacing",
            ),
            (
                "Warnings that are always shown",
                "orientation mirrored lossy geometry synthetic identity conflict",
            ),
        ],
        Cat::Measure => &[
            ("Measurement color", "line color red orange yellow magenta"),
            ("Measurement line width", "thin normal thick"),
            ("Pen color", "free drawing marker"),
            (
                "Pen type and width",
                "highlighter semi-transparent thick line free marker",
            ),
            ("Distance: two clicks", "length click"),
            (
                "Return to Scroll Slices after a measurement",
                "tool automatic return",
            ),
        ],
        Cat::Viewing => &[
            ("Default screen layout", "grid pane 1×1 2×2 new study"),
            ("Cine speed", "playback frame speed cine fps"),
            ("Smooth scaling", "pixel scaling blurry sharp magnification"),
            (
                "Planes with the same series number",
                "plane card acquisition order consecutive",
            ),
        ],
        Cat::Volume => &[
            (
                "MPR guide lines",
                "line width handle size visibility crosshair cursor",
            ),
            (
                "3D start-up surface",
                "shaded surface skin bone airways soft tissue",
            ),
            ("3D rotation sensitivity", "camera rotation speed"),
            ("Fixed items", "plane colors geometry bone model mip minip"),
        ],
        Cat::Performance => &[
            ("Graphics card", "gpu adapter backend directx vulkan driver"),
            ("Managed memory", "ram budget limit reservation pressure"),
            ("Caches", "decoded frame volume thumbnail"),
            ("Workers", "cpu thread decode"),
            ("Memory upper limit", "ram limit automatic mib"),
        ],
        Cat::Transfer => &[
            ("Export", "settings file backup save share"),
            ("Import", "settings file load preview undo"),
        ],
        Cat::About => &[
            ("Version", "application build"),
            (
                "Updates",
                "check for updates new version github download install",
            ),
            ("Settings file", "location format backup tercihler.txt"),
            (
                "Intended use",
                "clinical education research warning diagnosis disclaimer",
            ),
            ("License", "apache third party notice license"),
        ],
    }
}

/// Sub-form for adding / editing a preset.
#[derive(Debug, Clone)]
pub struct Form {
    /// `None`: a new preset.
    id: Option<u32>,
    name: String,
    level: String,
    width: String,
    error: Option<String>,
}

/// Sub-form for adding / copying / renaming a profile.
#[derive(Debug, Clone)]
pub struct ProfileForm {
    /// `Some`: this profile is renamed. `None`: a new profile.
    rename: Option<u32>,
    /// Source of the new profile's settings; `None` means the built-in defaults.
    copy_of: Option<u32>,
    name: String,
    error: Option<String>,
}

pub struct Editor {
    pub draft: Prefs,
    /// The settings at opening (or at the last Apply); if the draft differs from them, "unsaved
    /// change" is shown.
    baseline: Prefs,
    /// The selection last shown in the section list: when it changes it is scrolled into view.
    nav_at: Option<Cat>,
    /// The profile being edited and previewed. On Save it becomes the session's active profile.
    pub profile: u32,
    /// The session state at opening (or at the last Apply): Cancel returns to it.
    pub before: Option<(u32, Settings)>,
    /// The settings previewed last; not applied again if they did not change.
    pub previewed: Option<Settings>,
    /// The file that was read is in the old format: the first save backs it up.
    pub upgrade: bool,
    /// An import was taken into the draft: Save backs up the existing file first.
    pub imported: bool,
    /// Window of the active pane at opening `(L, W)`: "Add from the current window".
    pub current: Option<(f64, f64)>,
    pub cat: Cat,
    pub search: String,
    /// The command or preset waiting for a key.
    pub capture: Option<Slot>,
    capture_note: Option<String>,
    pub form: Option<Form>,
    pub profile_form: Option<ProfileForm>,
    selected: Option<PresetRef>,
    confirm_all: bool,
    /// The question about closing with unsaved changes is open.
    pub confirm_close: bool,
    confirm_delete: Option<u32>,
    pub error: Option<String>,
    pub info: Option<String>,
    /// Another instance changed the file: "Load Settings from Disk" is shown.
    pub conflict: bool,
    /// The row to bring into view in the shortcut table.
    jump: Option<Slot>,
    /// Filter of the shortcut table: section and "changed only".
    key_group: Option<usize>,
    key_changed: bool,
    /// Index of the selected and of the dragged item in the toolbar editor.
    pub tool_pick: Option<usize>,
    tool_drag: Option<usize>,
    pub transfer: transfer::State,
}

fn number(v: f64) -> String {
    format!("{v}")
}

/// State of a setting `(unsaved, differs from the default)`: for the mark in the heading and the
/// reset button.
macro_rules! mark {
    ($e:expr, $($field:tt)+) => {{
        let d = crate::prefs::Settings::default();
        let now = &$e.s().$($field)+;
        (
            $e.base().is_some_and(|b| b.$($field)+ != *now),
            d.$($field)+ != *now,
        )
    }};
}
pub(crate) use mark;

impl Editor {
    pub fn new(draft: Prefs, current: Option<(f64, f64)>, profile: u32) -> Self {
        let profile = draft.profile(profile).id;
        Self {
            baseline: draft.clone(),
            draft,
            profile,
            before: None,
            previewed: None,
            upgrade: false,
            imported: false,
            current,
            cat: Cat::Profiles,
            search: String::new(),
            capture: None,
            capture_note: None,
            form: None,
            profile_form: None,
            selected: None,
            confirm_all: false,
            confirm_close: false,
            confirm_delete: None,
            error: None,
            info: None,
            conflict: false,
            jump: None,
            nav_at: None,
            key_group: None,
            key_changed: false,
            tool_pick: None,
            tool_drag: None,
            transfer: transfer::State::default(),
        }
    }

    /// Settings of the profile being edited.
    pub fn s(&self) -> &Settings {
        &self.draft.profile(self.profile).s
    }

    pub fn s_mut(&mut self) -> &mut Settings {
        let id = self.profile;
        &mut self.draft.profile_mut(id).s
    }

    /// Saved state of the profile being edited; `None` if the profile was added in this session.
    fn base(&self) -> Option<&Settings> {
        self.baseline
            .has(self.profile)
            .then(|| &self.baseline.profile(self.profile).s)
    }

    /// After Apply: the draft becomes the new base, and Cancel now returns to this state.
    pub fn saved(&mut self, draft: Prefs, before: (u32, Settings), text: &str) {
        self.baseline = draft;
        self.before = Some(before);
        self.upgrade = false;
        self.imported = false;
        self.conflict = false;
        self.error = None;
        self.confirm_close = false;
        self.info = Some(text.into());
    }

    /// Are there unsaved changes (the draft or the profile being edited).
    pub fn dirty(&self) -> bool {
        self.draft != self.baseline || self.before.as_ref().is_some_and(|b| b.0 != self.profile)
    }

    /// Esc: first key capture, sub-forms and questions are cancelled. With unsaved changes the
    /// first Esc opens the close question; in the question Esc means "No": editing continues.
    /// `false`: there is no sub-state to cancel, and the window must close.
    pub fn escape(&mut self) -> bool {
        if self.capture.take().is_some() {
            self.capture_note = None;
            return true;
        }
        if self.form.take().is_some() || self.profile_form.take().is_some() {
            return true;
        }
        if std::mem::take(&mut self.confirm_all) || self.confirm_delete.take().is_some() {
            return true;
        }
        if self.tool_drag.take().is_some() {
            return true;
        }
        if std::mem::take(&mut self.confirm_close) {
            return true;
        }
        if self.dirty() {
            self.confirm_close = true;
            return true;
        }
        false
    }

    /// Visible name of a key owner (command or preset).
    fn slot_name(&self, slot: Slot) -> String {
        match slot {
            Slot::Command(i) => commands::commands()
                .get(i)
                .map_or_else(String::new, |c| c.name.clone()),
            Slot::Preset(id) => self.draft.presets.iter().find(|p| p.id == id).map_or_else(
                || "Deleted preset".into(),
                |p| format!("Preset: {}", p.name),
            ),
        }
    }

    /// Before saving: a conflicting shortcut or an open form blocks the save.
    pub fn check(&self) -> Result<(), String> {
        for p in &self.draft.profiles {
            if let Some((a, b, k)) = p.s.keys.conflicts().first() {
                let place = if p.id == self.profile {
                    String::new()
                } else {
                    format!("In profile “{}”, ", p.name)
                };
                return Err(format!(
                    "{place}{k} is assigned to both “{}” and “{}”. Change or clear one of them.",
                    self.slot_name(*a),
                    self.slot_name(*b)
                ));
            }
        }
        if self.form.is_some() {
            return Err("Close the open preset form with OK or Cancel first.".into());
        }
        if self.profile_form.is_some() {
            return Err("Close the open profile form with OK or Cancel first.".into());
        }
        Ok(())
    }

    /// The section that blocks Save (the link in the bottom row leads there).
    fn blocker(&self) -> Option<(Cat, &'static str)> {
        if self
            .draft
            .profiles
            .iter()
            .any(|p| !p.s.keys.conflicts().is_empty())
        {
            Some((Cat::Keys, "Save is disabled: shortcut conflict"))
        } else if self.form.is_some() {
            Some((Cat::Presets, "Save is disabled: open preset form"))
        } else if self.profile_form.is_some() {
            Some((Cat::Profiles, "Save is disabled: open profile form"))
        } else {
            None
        }
    }

    /// Does the section have unsaved changes (for the mark in the section list).
    fn changed(&self, cat: Cat) -> bool {
        let (d, b) = (&self.draft, &self.baseline);
        let now = self.s();
        let Some(was) = self.base() else {
            // A new profile: its content is entirely new; the mark stays on the profiles section.
            return match cat {
                Cat::Profiles => true,
                Cat::Presets => d.presets != b.presets,
                Cat::Viewing => d.plan_order != b.plan_order,
                Cat::Performance => d.memory_cap != b.memory_cap,
                Cat::Look => d.window_memory != b.window_memory,
                _ => false,
            };
        };
        match cat {
            Cat::Profiles => {
                let ids = |p: &Prefs| -> Vec<(u32, String)> {
                    p.profiles.iter().map(|x| (x.id, x.name.clone())).collect()
                };
                ids(d) != ids(b)
                    || d.default_profile != b.default_profile
                    || self.before.as_ref().is_some_and(|x| x.0 != self.profile)
            }
            Cat::Look => {
                (
                    now.theme,
                    now.scale,
                    now.series_width,
                    (now.series_view, d.window_memory),
                ) != (
                    was.theme,
                    was.scale,
                    was.series_width,
                    (was.series_view, b.window_memory),
                )
            }
            Cat::Toolbar => now.toolbar != was.toolbar,
            Cat::Mouse => {
                let rest = |m: prefs::Mouse| prefs::Mouse { orbit: 100, ..m };
                now.right_tool != was.right_tool || rest(now.mouse) != rest(was.mouse)
            }
            Cat::Keys => now.keys != was.keys,
            Cat::Presets => d.presets != b.presets || now.favorites != was.favorites,
            Cat::Overlay => now.overlay != was.overlay,
            Cat::Measure => {
                (
                    now.measure_color,
                    now.measure_width,
                    now.ink_color,
                    (now.ink_kind, now.ink_width),
                    now.click_length,
                    now.return_to_scroll,
                ) != (
                    was.measure_color,
                    was.measure_width,
                    was.ink_color,
                    (was.ink_kind, was.ink_width),
                    was.click_length,
                    was.return_to_scroll,
                )
            }
            Cat::Viewing => {
                (now.layout, now.cine_fps, now.smooth, d.plan_order)
                    != (was.layout, was.cine_fps, was.smooth, b.plan_order)
            }
            Cat::Volume => {
                (now.mpr, now.surface, now.mouse.orbit) != (was.mpr, was.surface, was.mouse.orbit)
            }
            Cat::Performance => d.memory_cap != b.memory_cap,
            Cat::Transfer | Cat::About => false,
        }
    }

    /// Section name and state: a conflict is "!" (blocks Save), a change is "●".
    fn cat_label(&self, cat: Cat, name: &str) -> String {
        if self.blocker().is_some_and(|b| b.0 == cat) {
            format!("{name}  !")
        } else if self.changed(cat) {
            format!("{name}  ●")
        } else {
            name.to_string()
        }
    }

    fn searching(&self) -> bool {
        !self.search.trim().is_empty()
    }

    fn hit(&self, text: &str) -> bool {
        let q = fold(self.search.trim());
        q.is_empty() || fold(text).contains(&q)
    }

    /// The section title or description matches the search: all of its settings are visible.
    fn title_hit(&self, cat: Cat) -> bool {
        CATS.iter()
            .find(|c| c.0 == cat)
            .is_some_and(|c| self.hit(c.1) || self.hit(c.2))
    }

    fn cat_hit(&self, cat: Cat) -> bool {
        self.title_hit(cat)
            || rows(cat).iter().any(|r| self.hit(r.0) || self.hit(r.1))
            || texts(self, cat).iter().any(|t| self.hit(t))
    }

    /// Should this setting be shown: always without a search; with one, if its title, its extra
    /// words or the section name match. Compared with Turkish letter folding.
    fn on(&self, cat: Cat, label: &str) -> bool {
        let row = rows(cat).iter().find(|r| r.0 == label);
        debug_assert!(
            row.is_some(),
            "not in the searchable settings list: {label}"
        );
        if !self.searching() || self.title_hit(cat) {
            return true;
        }
        row.is_some_and(|r| self.hit(r.0) || self.hit(r.1))
    }

    /// OK of the preset form: validates, adds to the draft or updates; returns the identity.
    pub fn submit(
        &mut self,
        id: Option<u32>,
        name: &str,
        level: &str,
        width: &str,
    ) -> Result<u32, String> {
        let (name, level, width) = presets::validate(&self.draft.presets, id, name, level, width)?;
        let id = match id {
            Some(id) => {
                let p = self
                    .draft
                    .presets
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or("Preset not found")?;
                (p.name, p.level, p.width) = (name, level, width);
                id
            }
            None => {
                let id = self.draft.next_id;
                self.draft.next_id += 1;
                self.draft.presets.push(UserPreset {
                    id,
                    name,
                    level,
                    width,
                });
                id
            }
        };
        self.selected = Some(PresetRef::User(id));
        Ok(id)
    }

    /// "Add from the current window": fills the form with the W/L value of the active pane without
    /// rounding. If the value is outside the accepted range it is not corrected silently; the form
    /// states the reason.
    pub fn begin_from_current(&mut self) {
        let Some((l, w)) = self.current else { return };
        let mut why = Vec::new();
        if !l.is_finite() || l.abs() > presets::MAX_LEVEL {
            why.push(format!(
                "level L={} is outside the accepted range (±{})",
                number(l),
                number(presets::MAX_LEVEL)
            ));
        }
        if !w.is_finite() || !(presets::MIN_WIDTH..=presets::MAX_WIDTH).contains(&w) {
            why.push(format!(
                "width W={} is outside the accepted range ({}…{})",
                number(w),
                number(presets::MIN_WIDTH),
                number(presets::MAX_WIDTH)
            ));
        }
        self.form = Some(Form {
            id: None,
            name: format!("Preset {}", self.draft.next_id),
            level: number(l),
            width: number(w),
            error: (!why.is_empty()).then(|| {
                format!(
                    "In the active window, {}; correct the value by hand.",
                    why.join(", ")
                )
            }),
        });
    }

    /// Fields of the open form (name, L, W): the test and the screen read the same text.
    pub fn form_fields(&self) -> Option<(String, String, String)> {
        self.form
            .as_ref()
            .map(|f| (f.name.clone(), f.level.clone(), f.width.clone()))
    }

    /// OK of the form: validates with the text in the form and saves; an error stays in the form.
    pub fn confirm_form(&mut self) -> Result<u32, String> {
        let Some(f) = self.form.clone() else {
            return Err("No form is open".into());
        };
        match self.submit(f.id, &f.name, &f.level, &f.width) {
            Ok(id) => {
                self.form = None;
                Ok(id)
            }
            Err(err) => {
                if let Some(f) = self.form.as_mut() {
                    f.error = Some(err.clone());
                }
                Err(err)
            }
        }
    }

    /// Deletes from the draft; the bound shortcut and favorites are removed from all profiles.
    /// Until Save, Cancel brings it back.
    pub fn delete(&mut self, id: u32) {
        if let Some(p) = self.draft.presets.iter().find(|p| p.id == id) {
            self.info = Some(format!(
                "“{}” was deleted from the draft; until you save, Cancel brings it back.",
                p.name
            ));
        }
        self.draft.presets.retain(|q| q.id != id);
        self.draft.forget_preset(id);
        self.selected = None;
    }

    /// Copies a preset (built-in or custom) as a new custom preset; the values are carried over
    /// unchanged.
    pub fn copy_preset(&mut self, source: PresetRef) -> Result<u32, String> {
        if self.draft.presets.len() >= presets::MAX_USER {
            return Err(format!(
                "At most {} custom presets can be kept",
                presets::MAX_USER
            ));
        }
        let (base, level, width) = match source {
            PresetRef::Builtin(i) => {
                let p = PRESETS.get(i).ok_or("Preset not found")?;
                let (l, w) = p.window.ok_or(
                    "The automatic (DICOM) preset has no fixed value; it cannot be copied",
                )?;
                (p.name.to_string(), l, w)
            }
            PresetRef::User(id) => {
                let p = self
                    .draft
                    .presets
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or("Preset not found")?;
                (p.name.clone(), p.level, p.width)
            }
            PresetRef::Manual => return Err("No preset is selected".into()),
        };
        // Numbered until the name is unique; shortened so that a long name does not exceed the
        // limit.
        let stem: String = base.chars().take(28).collect();
        let name = (1..200)
            .map(|n| {
                if n == 1 {
                    format!("{stem} (copy)")
                } else {
                    format!("{stem} (copy {n})")
                }
            })
            .find(|n| {
                presets::validate(&self.draft.presets, None, n, &number(level), &number(width))
                    .is_ok()
            })
            .ok_or("No name could be found for the copy")?;
        let id = self.draft.next_id;
        self.draft.next_id += 1;
        self.draft.presets.push(UserPreset {
            id,
            name: presets::clean_name(&name)?,
            level,
            width,
        });
        self.selected = Some(PresetRef::User(id));
        Ok(id)
    }

    /// Moves a custom preset one up (`-1`) or down (`1`) in the list; identities do not change.
    pub fn move_preset(&mut self, id: u32, by: isize) {
        let list = &mut self.draft.presets;
        let Some(at) = list.iter().position(|p| p.id == id) else {
            return;
        };
        let to = at as isize + by;
        if to >= 0 && (to as usize) < list.len() {
            list.swap(at, to as usize);
        }
    }

    /// Makes the preset a favorite in the profile being edited, or removes it from the favorites.
    pub fn set_favorite(&mut self, r: PresetRef, on: bool) {
        let f = &mut self.s_mut().favorites;
        f.retain(|x| *x != r);
        if on {
            f.push(r);
        }
    }

    /// Changes the profile being edited (the preview switches to that profile too).
    pub fn edit_profile(&mut self, id: u32) {
        if self.draft.has(id) {
            self.profile = id;
            self.capture = None;
            self.tool_pick = None;
        }
    }

    /// OK of the profile form: a new profile, a copy or a rename.
    pub fn confirm_profile(&mut self) -> Result<u32, String> {
        let Some(f) = self.profile_form.clone() else {
            return Err("No form is open".into());
        };
        let done = match f.rename {
            Some(id) => self
                .draft
                .clean_profile_name(&f.name, Some(id))
                .map(|name| {
                    self.draft.profile_mut(id).name = name;
                    id
                }),
            None => {
                let from = match f.copy_of {
                    Some(id) => self.draft.profile(id).s.clone(),
                    None => Settings::default(),
                };
                self.draft.add_profile(&f.name, from)
            }
        };
        match done {
            Ok(id) => {
                self.profile_form = None;
                if f.rename.is_none() {
                    self.edit_profile(id);
                }
                Ok(id)
            }
            Err(err) => {
                if let Some(f) = self.profile_form.as_mut() {
                    f.error = Some(err.clone());
                }
                Err(err)
            }
        }
    }

    /// Opens the new-profile form. `copy_of`: the profile whose settings are copied.
    pub fn begin_profile(&mut self, copy_of: Option<u32>) {
        let name = match copy_of {
            Some(id) => {
                let stem: String = self.draft.profile(id).name.chars().take(22).collect();
                format!("{stem} (copy)")
            }
            None => format!("Profile {}", self.draft.next_profile),
        };
        self.profile_form = Some(ProfileForm {
            rename: None,
            copy_of,
            name,
            error: None,
        });
    }

    pub fn begin_rename(&mut self, id: u32) {
        self.profile_form = Some(ProfileForm {
            rename: Some(id),
            copy_of: None,
            name: self.draft.profile(id).name.clone(),
            error: None,
        });
    }

    pub fn set_profile_name(&mut self, name: &str) {
        if let Some(f) = self.profile_form.as_mut() {
            f.name = name.into();
        }
    }

    /// Deletes the profile from the draft; if the profile being edited was deleted, the start-up
    /// profile is selected.
    pub fn delete_profile(&mut self, id: u32) -> Result<(), String> {
        self.draft.remove_profile(id)?;
        if self.profile == id {
            self.profile = self.draft.default_profile;
        }
        self.confirm_delete = None;
        Ok(())
    }

    /// Resets the section to its defaults (in the draft).
    fn reset_section(&mut self, cat: Cat) {
        let d = Settings::default();
        match cat {
            Cat::Presets => {
                let ids: Vec<u32> = self.draft.presets.iter().map(|p| p.id).collect();
                self.draft.presets.clear();
                for id in ids {
                    self.draft.forget_preset(id);
                }
                self.s_mut().favorites.clear();
                self.form = None;
                self.selected = None;
            }
            Cat::Keys => {
                self.s_mut().keys.reset_commands();
                self.capture = None;
            }
            Cat::Look => {
                let s = self.s_mut();
                (s.theme, s.scale, s.series_width) = (d.theme, d.scale, d.series_width);
                s.series_view = d.series_view;
                self.draft.window_memory = true;
            }
            Cat::Toolbar => {
                self.s_mut().toolbar = d.toolbar;
                self.tool_pick = None;
            }
            Cat::Mouse => {
                let s = self.s_mut();
                s.right_tool = d.right_tool;
                s.mouse = prefs::Mouse {
                    orbit: s.mouse.orbit,
                    ..d.mouse
                };
            }
            Cat::Overlay => self.s_mut().overlay = d.overlay,
            Cat::Measure => {
                let s = self.s_mut();
                s.measure_color = d.measure_color;
                s.measure_width = d.measure_width;
                s.ink_color = d.ink_color;
                (s.ink_kind, s.ink_width) = (d.ink_kind, d.ink_width);
                s.click_length = d.click_length;
                s.return_to_scroll = d.return_to_scroll;
            }
            Cat::Viewing => {
                self.draft.plan_order = Prefs::default().plan_order;
                let s = self.s_mut();
                (s.layout, s.cine_fps, s.smooth) = (d.layout, d.cine_fps, d.smooth);
            }
            Cat::Volume => {
                let s = self.s_mut();
                (s.mpr, s.surface, s.mouse.orbit) = (d.mpr, d.surface, d.mouse.orbit);
            }
            Cat::Performance => self.draft.memory_cap = 0,
            Cat::Profiles | Cat::Transfer | Cat::About => {}
        }
    }

    fn resettable(cat: Cat) -> bool {
        !matches!(cat, Cat::Profiles | Cat::Transfer | Cat::About)
    }
}

/// The variable row texts the search scans (name lists).
fn texts(e: &Editor, cat: Cat) -> Vec<String> {
    match cat {
        Cat::Presets => PRESETS
            .iter()
            .map(|p| p.name.to_string())
            .chain(e.draft.presets.iter().map(|p| p.name.clone()))
            .collect(),
        Cat::Keys => commands::commands()
            .iter()
            .enumerate()
            .flat_map(|(i, c)| {
                [
                    c.name.clone(),
                    e.s().keys.get(i).map(|k| k.to_string()).unwrap_or_default(),
                ]
            })
            .chain(commands::GROUPS.iter().map(|g| g.to_string()))
            .collect(),
        Cat::Profiles => e.draft.profiles.iter().map(|p| p.name.clone()).collect(),
        Cat::Toolbar => crate::toolbar::TOOLS
            .iter()
            .map(|t| t.name.to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// A wide table: in a narrow window it scrolls horizontally inside itself instead of overflowing
/// the window.
fn wide(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::horizontal()
        .id_salt(ui.next_auto_id())
        .auto_shrink([false, true])
        .show(ui, add);
}

fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(M.font_small).color(P.muted));
}

/// Heading of a setting: the unsaved-change mark and (if it differs from the default) the reset
/// link. Returns: "Default" was clicked.
fn title(ui: &mut Ui, text: &str, (unsaved, custom): (bool, bool)) -> bool {
    ui.add_space(M.space[2]);
    ui.horizontal(|ui| {
        ui.label(RichText::new(text).color(P.text));
        if unsaved {
            ui.label(RichText::new("●").size(M.font_small).color(P.warning))
                .on_hover_text("Unsaved change");
        }
        custom
            && ui
                .add(
                    egui::Label::new(RichText::new("Default").size(M.font_small).color(P.accent))
                        .sense(egui::Sense::click()),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Reset this setting to the built-in default")
                .clicked()
    })
    .inner
}

/// Small label of a row that does not belong to a single profile.
fn global_tag(ui: &mut Ui) {
    ui.label(
        RichText::new("Shared by all profiles")
            .size(M.font_small)
            .color(P.muted),
    );
}

fn swatch(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 2.0, color);
}

/// The live information the performance page reads (collected only while Settings is open).
pub struct Perf {
    pub adapter: Option<crate::gpu::AdapterInfo>,
    pub gpu_budget: (u64, u64),
    pub gpu_explicit: bool,
    pub snapshot: lean_resources::ResourceSnapshot,
    pub cpus: usize,
    /// The upper limit in effect and whether it came from the command line.
    pub limit: Option<u32>,
    pub limit_from_cli: bool,
}

fn perf(app: &App) -> Perf {
    let adapter = app.presenter.as_ref().map(|p| crate::gpu::AdapterInfo {
        name: p.info.name.clone(),
        backend: p.info.backend.clone(),
        device_type: p.info.device_type.clone(),
        driver: p.info.driver.clone(),
        software: p.info.software,
    });
    let device = adapter.as_ref().map_or("", |a| a.device_type.as_str());
    Perf {
        gpu_budget: crate::app::auto_budget(app.options.gpu_budget_mib, device),
        gpu_explicit: app.options.gpu_budget_mib.is_some(),
        adapter,
        snapshot: app.manager_snapshot(),
        cpus: std::thread::available_parallelism().map_or(1, |n| n.get()),
        limit: app.memory_limit,
        limit_from_cli: app.options.memory_mib.is_some(),
    }
}

/// The settings dialog. `acts`: Save, Apply, Cancel and reload go to the main loop.
pub fn show(app: &mut App, ctx: &egui::Context, acts: &mut Vec<Act>) {
    let status = app.prefs.status.message();
    let path = app.prefs.path();
    let windows = ctx.native_pixels_per_point().unwrap_or(1.0);
    let perf = perf(app);
    let Some(e) = app.settings.as_deref_mut() else {
        return;
    };
    capture_key(e, ctx);
    let screen = ctx.content_rect();
    let size = Vec2::new(
        (screen.width() - 24.0).clamp(280.0, 900.0),
        (screen.height() - 24.0).clamp(220.0, 640.0),
    );
    egui::Modal::new(egui::Id::unique("settings")).show(ctx, |ui| {
        ui.set_width(size.x);
        ui.set_height(size.y);
        // The bottom row first, laid out from the bottom: however long the content is, Save and
        // Cancel stay visible and the message does not collide with the buttons.
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            footer_row(e, ui, acts, path.as_deref(), size.x < 600.0);
            // The reason that blocks Save is written once in the bottom row; the same text is not
            // shown here a second time.
            if let Some(err) = e
                .error
                .as_ref()
                .filter(|err| e.check().err().as_ref() != Some(*err))
            {
                ui.add(
                    egui::Label::new(RichText::new(err).color(P.danger).size(M.font_label)).wrap(),
                );
            } else if let Some(info) = &e.info {
                ui.add(
                    egui::Label::new(
                        RichText::new(info)
                            .color(P.text_secondary)
                            .size(M.font_label),
                    )
                    .wrap(),
                );
            }
            ui.separator();
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                // Two columns only if the widest content (the shortcut table) fits; otherwise the
                // sections move to a drop-down list and the content uses the full width.
                let narrow = size.x < 840.0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Settings").size(M.font_heading).color(P.text));
                    // The profile being edited is visible in every section and is changed from
                    // here.
                    ui.add_space(M.space[3]);
                    ui.label(RichText::new("Profile").size(M.font_small).color(P.muted));
                    let mut chosen = e.profile;
                    egui::ComboBox::from_id_salt("settings-profile")
                        .width(if size.x < 600.0 { 110.0 } else { 170.0 })
                        .selected_text(e.draft.profile(e.profile).name.clone())
                        .show_ui(ui, |ui| {
                            for p in &e.draft.profiles {
                                ui.selectable_value(&mut chosen, p.id, p.name.as_str());
                            }
                        })
                        .response
                        .on_hover_text(
                            "The workspace profile being edited. The selected profile is \
                             previewed; Save switches to it.",
                        );
                    if chosen != e.profile {
                        e.edit_profile(chosen);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let close = theme::button(
                            ui,
                            Some(crate::icons::Icon::Close),
                            None,
                            Vec2::splat(24.0),
                            theme::State::on(false),
                        );
                        if close
                            .on_hover_text("Close · changes are discarded (Esc)")
                            .clicked()
                        {
                            close_or_ask(e, acts);
                        }
                    });
                });
                if let Some(s) = &status {
                    ui.label(RichText::new(s).size(M.font_small).color(P.warning));
                }
                if e.upgrade {
                    ui.label(
                        RichText::new(
                            "The settings file is in the format of the previous version. At the \
                             first save the old file is backed up and your settings are carried \
                             over unchanged to the new format.",
                        )
                        .size(M.font_small)
                        .color(P.text_secondary),
                    );
                }
                let body = (ui.available_height() - M.space[2]).max(80.0);
                if narrow {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Section").size(M.font_small).color(P.muted));
                        egui::ComboBox::from_id_salt("settings-cat")
                            .width((size.x * 0.5).min(220.0))
                            .height(screen.height())
                            .selected_text(e.cat_label(e.cat, cat_title(e.cat)))
                            .show_ui(ui, |ui| {
                                for (c, name, _, _) in CATS {
                                    let label = e.cat_label(c, name);
                                    ui.selectable_value(&mut e.cat, c, label);
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut e.search)
                                .hint_text("Search settings…")
                                .desired_width(ui.available_width()),
                        );
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("settings-body")
                        .max_height(body - 30.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            content(e, ui, windows, &perf, path.as_deref(), &app.updates, acts)
                        });
                } else {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(196.0);
                            ui.set_min_height(body);
                            ui.add(
                                egui::TextEdit::singleline(&mut e.search)
                                    .hint_text("Search settings…")
                                    .desired_width(192.0),
                            );
                            ui.add_space(M.space[2]);
                            let searching = e.searching();
                            // In a low window the rows get denser; a section that still does not
                            // fit is announced in text, and the selected section comes into view.
                            let gap = ui.spacing().item_spacing.y;
                            let room = body - 34.0;
                            let row = (room / CATS.len() as f32 - gap).clamp(22.0, 28.0);
                            let fits = (row + gap) * CATS.len() as f32 <= room + gap;
                            let moved = e.nav_at != Some(e.cat);
                            e.nav_at = Some(e.cat);
                            let list = egui::ScrollArea::vertical()
                                .id_salt("settings-cats")
                                .max_height(if fits { room } else { room - theme::MORE_ROW })
                                .show(ui, |ui| {
                                    for (c, name, _, _) in CATS {
                                        let dim = searching && !e.cat_hit(c);
                                        let label = e.cat_label(c, name);
                                        let text = if dim {
                                            RichText::new(label).color(P.disabled)
                                        } else {
                                            RichText::new(label)
                                        };
                                        // Section names are left-aligned; the list reads like a
                                        // navigation column.
                                        let r = ui
                                            .allocate_ui_with_layout(
                                                Vec2::new(188.0, row),
                                                egui::Layout::top_down_justified(egui::Align::Min),
                                                |ui| {
                                                    ui.add(
                                                        egui::Button::selectable(
                                                            e.cat == c && !searching,
                                                            text,
                                                        )
                                                        .min_size(Vec2::new(188.0, row)),
                                                    )
                                                },
                                            )
                                            .inner;
                                        if moved && e.cat == c {
                                            r.scroll_to_me(None);
                                        }
                                        if r.clicked() {
                                            e.cat = c;
                                            e.search.clear();
                                        }
                                    }
                                });
                            let more = (theme::below(&list) / (row + gap)).ceil();
                            if more >= 1.0 {
                                note(ui, &format!("{more:.0} more sections below"));
                            }
                        });
                        ui.separator();
                        ui.vertical(|ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("settings-body")
                                .max_height(body)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    content(
                                        e,
                                        ui,
                                        windows,
                                        &perf,
                                        path.as_deref(),
                                        &app.updates,
                                        acts,
                                    )
                                });
                        });
                    });
                }
            });
        });
    });
}

/// Cancel and ×: with unsaved changes a question comes first.
fn close_or_ask(e: &mut Editor, acts: &mut Vec<Act>) {
    if e.dirty() && !e.confirm_close {
        e.confirm_close = true;
    } else {
        acts.push(Act::Confirm(false));
    }
}

fn footer_row(
    e: &mut Editor,
    ui: &mut Ui,
    acts: &mut Vec<Act>,
    path: Option<&std::path::Path>,
    narrow: bool,
) {
    ui.horizontal(|ui| {
        if e.confirm_close {
            ui.label(RichText::new("Discard unsaved changes?").color(P.warning));
            match theme::yes_no(
                ui,
                "ayar-birak",
                (
                    "Discard the changes and close; the preview is undone",
                    "Back to editing (Esc)",
                ),
            ) {
                Some(true) => acts.push(Act::Confirm(false)),
                Some(false) => e.confirm_close = false,
                None => {}
            }
        } else if e.confirm_all {
            ui.label(
                RichText::new("Delete all profiles and custom presets and return to the defaults?")
                    .color(P.warning),
            );
            match theme::yes_no(
                ui,
                "ayar-sifirla",
                ("Reset the draft to the defaults", "Keep the draft (Esc)"),
            ) {
                Some(true) => {
                    e.draft = Prefs::default();
                    e.profile = e.draft.default_profile;
                    e.form = None;
                    e.profile_form = None;
                    e.capture = None;
                    e.selected = None;
                    e.tool_pick = None;
                    e.confirm_all = false;
                    e.info = Some(
                        "All settings were reset to their defaults in the draft; Save applies them.".into(),
                    );
                }
                Some(false) => e.confirm_all = false,
                None => {}
            }
        } else {
            let can = Editor::resettable(e.cat) && !e.searching();
            if ui
                .add_enabled(can, egui::Button::new("Reset Section to Defaults"))
                .on_hover_text("Only the open section and the profile being edited; stays in the \
                                draft until Save")
                .clicked()
            {
                e.reset_section(e.cat);
            }
            if !narrow && ui.button("Reset All…").clicked() {
                e.confirm_all = true;
            }
            if e.conflict && ui.button("Load Settings from Disk").clicked() {
                acts.push(Act::ReloadSettings);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let blocked = e.check().err();
            let dirty = e.dirty();
            let save = ui.add_enabled(
                blocked.is_none(),
                egui::Button::new(RichText::new("Save").color(P.accent_text)).fill(P.accent),
            );
            let save = match &blocked {
                Some(why) => save.on_disabled_hover_text(why),
                None => save.on_hover_text(match path {
                    Some(p) => format!("Save and close: {}", p.display()),
                    None => "Apply to this session and close (nothing is written to disk)".into(),
                }),
            };
            if save.clicked() {
                acts.push(Act::SaveSettings);
            }
            let apply = ui
                .add_enabled(blocked.is_none() && dirty, egui::Button::new("Apply"))
                .on_hover_text("Save and keep the window open")
                .on_disabled_hover_text(match &blocked {
                    Some(why) => why.as_str(),
                    None => "There are no changes to save",
                });
            if apply.clicked() {
                acts.push(Act::ApplySettings);
            }
            if ui
                .button("Cancel")
                .on_hover_text("Discard the changes and undo the preview (Esc)")
                .clicked()
            {
                close_or_ask(e, acts);
            }
            // A single piece of feedback: if Save is disabled, the reason (and the link that leads
            // there); otherwise the unsaved-change mark.
            if let Some((cat, why)) = e.blocker() {
                let r = ui
                    .add(
                        egui::Label::new(RichText::new(why).size(M.font_small).color(P.danger))
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text("Show the reason");
                if r.clicked() {
                    e.cat = cat;
                    e.search.clear();
                }
            } else if dirty && !narrow && !e.confirm_close {
                ui.label(
                    RichText::new("● Unsaved changes")
                        .size(M.font_small)
                        .color(P.warning),
                )
                .on_hover_text("Apply or Save makes them permanent; Cancel discards them");
            }
        });
    });
}

/// Key capture: read from the egui event, and no viewer command runs (the main window takes no keys
/// while the dialog is open). Ctrl+C and Ctrl+X arrive in egui as copy / cut events.
fn capture_key(e: &mut Editor, ctx: &egui::Context) {
    let Some(slot) = e.capture else { return };
    let got = ctx.input(|inp| {
        inp.events.iter().find_map(|ev| match ev {
            egui::Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } => Some((*key, *modifiers)),
            egui::Event::Copy => Some((egui::Key::C, egui::Modifiers::CTRL)),
            egui::Event::Cut => Some((egui::Key::X, egui::Modifiers::CTRL)),
            _ => None,
        })
    });
    let Some((key, mods)) = got else { return };
    if key == egui::Key::Escape {
        return;
    }
    match Chord::from_egui(key, mods) {
        Ok(chord) => {
            e.assign(slot, Some(chord));
            e.capture = None;
            e.capture_note = None;
        }
        Err(why) => e.capture_note = Some(why.into()),
    }
}

impl Editor {
    /// Assigns a key in the profile being edited (capture and tests take the same path).
    pub fn assign(&mut self, slot: Slot, chord: Option<Chord>) {
        self.s_mut().keys.assign(slot, chord);
    }
}

fn content(
    e: &mut Editor,
    ui: &mut Ui,
    windows: f32,
    perf: &Perf,
    path: Option<&std::path::Path>,
    updates: &crate::update::Updates,
    acts: &mut Vec<Act>,
) {
    let searching = e.searching();
    let cats: Vec<Cat> = if searching {
        CATS.iter().map(|c| c.0).filter(|c| e.cat_hit(*c)).collect()
    } else {
        vec![e.cat]
    };
    if cats.is_empty() {
        note(ui, "No setting matches the search.");
    }
    for cat in cats {
        let (_, name, about, scope) = CATS.iter().find(|c| c.0 == cat).copied().unwrap_or(CATS[0]);
        ui.add_space(M.space[2]);
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::Label::new(RichText::new(name).size(M.font_heading).color(P.text))
                    .sense(egui::Sense::click()),
            );
            // Clicking a heading in the search results opens the section.
            if searching && r.on_hover_text("Open the section").clicked() {
                e.cat = cat;
                e.search.clear();
            }
            let tag = match scope {
                Scope::Profile => format!("Profile: {}", e.draft.profile(e.profile).name),
                Scope::Global => "Shared by all profiles".to_string(),
                Scope::Mixed => format!(
                    "Profile: {} · shared settings are marked on their rows",
                    e.draft.profile(e.profile).name
                ),
                Scope::Info => String::new(),
            };
            if !tag.is_empty() {
                ui.label(RichText::new(tag).size(M.font_small).color(P.muted));
            }
        });
        note(ui, about);
        ui.add_space(M.space[1]);
        match cat {
            Cat::Profiles => profiles::page(e, ui),
            Cat::Look => pages::look(e, ui, windows),
            Cat::Toolbar => toolbar_page::page(e, ui),
            Cat::Mouse => pages::mouse(e, ui),
            Cat::Keys => keys::page(e, ui),
            Cat::Presets => presets_page::page(e, ui),
            Cat::Overlay => pages::overlay(e, ui),
            Cat::Measure => pages::measure(e, ui),
            Cat::Viewing => pages::viewing(e, ui),
            Cat::Volume => pages::volume(e, ui),
            Cat::Performance => pages::performance(e, ui, perf),
            Cat::Transfer => transfer::page(e, ui, acts),
            Cat::About => pages::about(e, ui, path, updates, acts),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(current: Option<(f64, f64)>) -> Editor {
        Editor::new(Prefs::default(), current, 1)
    }

    #[test]
    fn current_window_fills_the_form_without_rounding() {
        let mut e = editor(Some((-42.75, 351.25)));
        e.begin_from_current();
        let (_, l, w) = e.form_fields().unwrap();
        assert_eq!((l.as_str(), w.as_str()), ("-42.75", "351.25"));
        assert!(e.form.as_ref().unwrap().error.is_none());
        let id = e.confirm_form().unwrap();
        let p = e.draft.presets.iter().find(|p| p.id == id).unwrap();
        assert_eq!((p.level, p.width), (-42.75, 351.25));
        assert!(e.form.is_none());
    }

    #[test]
    fn an_out_of_range_window_is_explained_not_corrected() {
        let mut e = editor(Some((70_000.5, 0.5)));
        e.begin_from_current();
        let f = e.form.clone().unwrap();
        assert_eq!((f.level.as_str(), f.width.as_str()), ("70000.5", "0.5"));
        let why = f.error.unwrap();
        assert!(why.contains("L=70000.5") && why.contains("W=0.5"), "{why}");
        assert!(e.confirm_form().is_err(), "validation rejects it too");
        assert!(e.draft.presets.is_empty());
    }

    /// The shortcut, favorite and position of a preset are bound to its identity: renaming and
    /// moving do not break the binding; deleting removes it from all profiles.
    #[test]
    fn preset_links_follow_identity_not_name_or_order() {
        let mut e = editor(None);
        let a = e.submit(None, "Kafa", "40,5", "80,25").unwrap();
        let b = e.submit(None, "Lung", "-600", "1500").unwrap();
        let key = Chord::parse("F9").unwrap();
        e.assign(Slot::Preset(a), Some(key));
        e.set_favorite(PresetRef::User(a), true);
        e.submit(Some(a), "Beyin (benim)", "40,5", "80,25").unwrap();
        e.move_preset(a, 1);
        assert_eq!(
            e.draft.presets.iter().map(|p| p.id).collect::<Vec<_>>(),
            [b, a]
        );
        assert_eq!(e.s().keys.preset(a), Some(key));
        assert_eq!(e.s().favorites, [PresetRef::User(a)]);
        assert_eq!(
            e.s().keys.lookup(key),
            Some(Act::Preset(PresetRef::User(a)))
        );
        // A copy carries the values over unchanged, gets a new identity and carries no bindings.
        let c = e.copy_preset(PresetRef::User(a)).unwrap();
        let copy = e.draft.presets.iter().find(|p| p.id == c).unwrap().clone();
        assert_eq!((copy.level, copy.width), (40.5, 80.25));
        assert!(copy.name.contains("copy") && e.s().keys.preset(c).is_none());
        assert!(e.copy_preset(PresetRef::Builtin(0)).is_err(), "Automatic");
        let d = e.copy_preset(PresetRef::Builtin(6)).unwrap();
        let bone = e.draft.presets.iter().find(|p| p.id == d).unwrap();
        assert_eq!(Some((bone.level, bone.width)), PRESETS[6].window);
        // Deleting: the bindings go, and the identity and position of the other preset do not
        // change.
        e.delete(a);
        assert!(e.s().keys.preset(a).is_none() && e.s().favorites.is_empty());
        assert_eq!(e.draft.presets[0].id, b);
        assert!(e.check().is_ok());
    }

    /// A conflicting assignment blocks Save; a command–preset conflict is caught too, and the
    /// message says in which profile it is.
    #[test]
    fn a_shortcut_conflict_blocks_saving_in_any_profile() {
        let mut e = editor(None);
        let id = e.submit(None, "Kafa", "40", "80").unwrap();
        assert!(e.check().is_ok());
        // W is already the key of the "Window/Level (W/L)" tool.
        e.assign(Slot::Preset(id), Chord::parse("W"));
        let why = e.check().unwrap_err();
        assert!(
            why.contains("Preset: Kafa") && why.contains("Window"),
            "{why}"
        );
        assert_eq!(e.blocker().map(|b| b.0), Some(Cat::Keys));
        // The block stays after switching to another profile and is reported with the profile name.
        e.begin_profile(None);
        e.set_profile_name("BT");
        let other = e.confirm_profile().unwrap();
        assert_eq!(e.profile, other);
        let why = e.check().unwrap_err();
        assert!(why.contains("In profile “General”"), "{why}");
        e.edit_profile(1);
        e.assign(Slot::Preset(id), None);
        assert!(e.check().is_ok());
    }

    #[test]
    fn profiles_are_managed_in_the_draft() {
        let mut e = editor(None);
        e.s_mut().theme = "compact";
        e.begin_profile(Some(1));
        let copy = e.confirm_profile().unwrap();
        assert_eq!(e.s().theme, "compact", "a copy carries the settings");
        assert_eq!(e.profile, copy);
        e.begin_rename(copy);
        e.set_profile_name("General");
        assert!(e.confirm_profile().is_err(), "same name");
        assert!(e.check().is_err(), "an open form blocks saving");
        e.set_profile_name("Nöbet");
        assert_eq!(e.confirm_profile(), Ok(copy));
        assert_eq!(e.draft.profile(copy).name, "Nöbet");
        e.draft.default_profile = copy;
        e.delete_profile(copy).unwrap();
        assert_eq!((e.profile, e.draft.default_profile), (1, 1));
        assert!(e.delete_profile(1).is_err(), "last profile");
        assert!(e.dirty());
    }

    /// With unsaved changes the first Esc asks and the second withdraws the question; without
    /// changes it closes at once.
    #[test]
    fn escape_asks_once_before_dropping_changes() {
        let mut e = editor(None);
        e.before = Some((1, e.s().clone()));
        assert!(!e.escape(), "no changes: close");
        e.s_mut().scale = 125;
        assert!(e.escape() && e.confirm_close);
        // In the question Esc means "No"; editing continues and the changes stay.
        assert!(
            e.escape() && !e.confirm_close,
            "the second Esc closes the question"
        );
        assert!(e.dirty());
    }

    /// The search folds Turkish letters and finds at least one setting of every section; every
    /// title on the pages is in the searchable list (`on` checks it in debug builds).
    #[test]
    fn search_folds_turkish_letters_and_reaches_every_section() {
        let mut e = editor(None);
        for (query, cat) in [
            // The search folds case, and Turkish letters in names, the same way.
            ("HİDE", Some(Cat::Toolbar)),
            ("dpı", Some(Cat::Look)),
            ("SCALE", Some(Cat::Look)),
            ("CONFLİCT", Some(Cat::Keys)),
            ("WHEEL", Some(Cat::Mouse)),
            ("preset", Some(Cat::Presets)),
            ("needle", None),
            ("mınıp", Some(Cat::Volume)),
            ("import", Some(Cat::Transfer)),
            ("LİMİT", Some(Cat::Performance)),
        ] {
            e.search = query.into();
            let hits: Vec<Cat> = CATS.iter().map(|c| c.0).filter(|c| e.cat_hit(*c)).collect();
            match cat {
                Some(c) => assert!(hits.contains(&c), "{query}: {hits:?}"),
                None => assert!(hits.is_empty(), "{query}: {hits:?}"),
            }
        }
        for (cat, ..) in CATS {
            assert!(!rows(cat).is_empty());
            for (label, _) in rows(cat) {
                e.search = label.to_string();
                assert!(e.cat_hit(cat) && e.on(cat, label), "{label}");
            }
        }
    }

    /// All pages are drawn in a headless egui context: every title asked for with `on` is in the
    /// list, and no page crashes with an empty search or in a narrow area.
    #[test]
    fn every_page_draws_headless_with_and_without_a_search() {
        let ctx = egui::Context::default();
        let snapshot = lean_resources::ResourceManager::from_provider(
            crate::memory::policy(None),
            std::sync::Arc::new(lean_resources::MockProvider::new(
                lean_resources::MemorySnapshot::new(
                    lean_resources::ByteCount::gib(16),
                    lean_resources::ByteCount::gib(8),
                ),
            )),
        )
        .snapshot();
        let perf = Perf {
            adapter: None,
            gpu_budget: (192, 128),
            gpu_explicit: false,
            snapshot,
            cpus: 8,
            limit: None,
            limit_from_cli: false,
        };
        let mut e = editor(Some((40.0, 400.0)));
        let updates = crate::update::Updates::new(None);
        e.submit(None, "Kafa", "40", "80").unwrap();
        for search in ["", "a", "zzzz"] {
            for (cat, ..) in CATS {
                e.cat = cat;
                e.search = search.into();
                let mut acts = Vec::new();
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    content(&mut e, ui, 1.0, &perf, None, &updates, &mut acts);
                });
                output.textures_delta.clear();
            }
        }
    }
}
