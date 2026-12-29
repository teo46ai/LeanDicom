//! Layout of the main toolbar (which tool, in which order, in which group).
//!
//! The layout determines the appearance only: the command, the shortcut and the place in the
//! overflow menu of a hidden tool remain. The identities are stored in the settings file and are
//! never changed. The default layout is the original bar; an (old) file without the setting opens
//! with that layout.

/// A tool that can be put on the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    /// Persistent id.
    pub id: &'static str,
    pub name: &'static str,
    /// Cannot be removed from the bar (so that access to Settings is never lost).
    pub locked: bool,
}

/// The PNG and DICOM save buttons; moved and hidden as a single item.
pub const SAVE: &str = "save";

/// The file entry that says the save group is hidden. If neither is present the file predates the
/// save group: the group was always visible in that version, so it is added at the end and the
/// personal order does not change.
const SAVE_HIDDEN: &str = "-save";

/// Tiled slices. If it is not hidden (`-sheet`) and not in the file, the file predates the tool:
/// the button is added once to the right of "Split Screen"; the personal order does not change.
const SHEET: &str = "sheet";
const SHEET_HIDDEN: &str = "-sheet";
/// Cinematic Render. The same rule: in an old file it is added once to the right of "3D / MIP /
/// MinIP".
const CINEMATIC: &str = "cinematic";
const CINEMATIC_HIDDEN: &str = "-cinematic";

/// 12G: Vessel Analysis. The same rule: an older file gains the button once, right of Cinematic Render.
const VESSEL: &str = "vessel";
const VESSEL_HIDDEN: &str = "-vessel";

/// 14D: Volumetry. The same rule: an older file gains the button once, right of 3D / MIP / MinIP.
const VOLUMETRY: &str = "volumetry";
const VOLUMETRY_HIDDEN: &str = "-volumetry";

/// 12H: Virtual Endoscopy. The same rule: an older file gains the button once, right of Vessel
/// Analysis.
const ENDO: &str = "endo";
const ENDO_HIDDEN: &str = "-endo";

/// Spelling of the group separator in the file and in the layout.
pub const SEP: &str = "|";

const fn tool(id: &'static str, name: &'static str) -> Tool {
    Tool {
        id,
        name,
        locked: false,
    }
}

/// All tools. The order is that of the "tools that can be added" list in Settings.
pub const TOOLS: &[Tool] = &[
    tool("open", "Open Folder"),
    tool("scroll", "Scroll Slices"),
    tool("window", "Window/Level (W/L)"),
    tool("pan", "Pan"),
    tool("zoom", "Zoom"),
    tool("boxzoom", "Area Zoom"),
    tool("measure", "Measure and Measurement Menu"),
    tool("clear", "Delete All Measurements and Markers"),
    tool("preset", "Window Preset List"),
    tool("reset", "Reset View"),
    tool("fit", "Fit to Window"),
    tool("invert", "Invert Grayscale"),
    tool("cine", "Play / Stop Cine"),
    tool("speed", "Cine Speed Slider"),
    tool("rot.right", "Rotate 90° Right"),
    tool("rot.fine", "Free Rotate"),
    tool("rot.left", "Rotate 90° Left"),
    tool("mirror.v", "Flip Vertical"),
    tool("mirror.h", "Flip Horizontal"),
    tool("grid", "Split Screen"),
    tool(SHEET, "Tile Slices"),
    tool("lines", "Reference Lines"),
    tool("sync", "Synchronized Scrolling"),
    tool("mpr", "MPR"),
    tool("mip", "3D / MIP / MinIP"),
    tool(VOLUMETRY, crate::volumetry::NAME),
    tool(CINEMATIC, "Cinematic Render"),
    tool(VESSEL, crate::vessel::NAME),
    tool(ENDO, crate::endo::NAME),
    Tool {
        id: "settings",
        name: "Settings",
        locked: true,
    },
    tool("info", "DICOM Information"),
    tool(SAVE, "Save Group (PNG, DICOM)"),
    // Tools that are not on the default bar but can be added.
    tool("undo", "Undo Last Measurement"),
];

/// The original bar: tools and group separators.
pub const DEFAULT: &[&str] = &[
    "open",
    SEP,
    "scroll",
    "window",
    "pan",
    "zoom",
    "boxzoom",
    "measure",
    "clear",
    SEP,
    "preset",
    "reset",
    "fit",
    "invert",
    "cine",
    "speed",
    SEP,
    "rot.right",
    "rot.fine",
    "rot.left",
    "mirror.v",
    "mirror.h",
    SEP,
    "grid",
    SHEET,
    "lines",
    "sync",
    SEP,
    "mpr",
    "mip",
    VOLUMETRY,
    CINEMATIC,
    VESSEL,
    ENDO,
    SEP,
    "settings",
    "info",
    SEP,
    SAVE,
];

pub fn find(id: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.id == id)
}

/// The items on the bar, from left to right. `SEP` is the group separator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    slots: Vec<&'static str>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            slots: DEFAULT.to_vec(),
        }
    }
}

impl Layout {
    pub fn slots(&self) -> &[&'static str] {
        &self.slots
    }

    pub fn is_default(&self) -> bool {
        self.slots == DEFAULT
    }

    pub fn shows(&self, id: &str) -> bool {
        self.slots.contains(&id)
    }

    /// Tools that are not on the bar (the "hidden tools" section of the overflow menu).
    pub fn hidden(&self) -> Vec<&'static Tool> {
        TOOLS.iter().filter(|t| !self.shows(t.id)).collect()
    }

    /// The comma-separated list in the file. An unknown or repeated identity is `Err` (the field
    /// returns to its default). A locked tool that is missing from the list is added at the end.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut slots: Vec<&'static str> = Vec::new();
        let (mut save_hidden, mut sheet_hidden, mut cinematic_hidden) = (false, false, false);
        let (mut vessel_hidden, mut endo_hidden, mut volumetry_hidden) = (false, false, false);
        for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            if part == SEP {
                slots.push(SEP);
                continue;
            }
            if part == SAVE_HIDDEN {
                save_hidden = true;
                continue;
            }
            if part == SHEET_HIDDEN {
                sheet_hidden = true;
                continue;
            }
            if part == CINEMATIC_HIDDEN {
                cinematic_hidden = true;
                continue;
            }
            if part == VESSEL_HIDDEN {
                vessel_hidden = true;
                continue;
            }
            if part == VOLUMETRY_HIDDEN {
                volumetry_hidden = true;
                continue;
            }
            if part == ENDO_HIDDEN {
                endo_hidden = true;
                continue;
            }
            let t = find(part).ok_or_else(|| format!("unknown tool “{part}”"))?;
            if slots.contains(&t.id) {
                return Err(format!("“{part}” is listed twice"));
            }
            slots.push(t.id);
        }
        let mut l = Self { slots };
        l.normalize();
        for (id, beside, hidden) in [
            (SHEET, &["grid"][..], sheet_hidden),
            (CINEMATIC, &[VOLUMETRY, "mip", "mpr"], cinematic_hidden),
            (VESSEL, &[CINEMATIC, "mip"], vessel_hidden),
            (ENDO, &[VESSEL, CINEMATIC], endo_hidden),
            // Last, so it comes between 3D / MIP / MinIP and Cinematic Render.
            (VOLUMETRY, &["mip", "mpr"], volumetry_hidden),
        ] {
            if !hidden && !l.shows(id) {
                // If its neighbors are hidden, it is added at the end.
                let place = |b: &&str| l.slots.iter().position(|s| s == b);
                let at = beside.iter().find_map(place);
                l.slots.insert(at.map_or(l.slots.len(), |k| k + 1), id);
            }
        }
        if !save_hidden && !l.shows(SAVE) {
            l.slots.extend([SEP, SAVE]);
        }
        Ok(l)
    }

    pub fn render(&self) -> String {
        let mut text = self.slots.join(",");
        for (id, hidden) in [
            (SHEET, SHEET_HIDDEN),
            (VOLUMETRY, VOLUMETRY_HIDDEN),
            (CINEMATIC, CINEMATIC_HIDDEN),
            (VESSEL, VESSEL_HIDDEN),
            (ENDO, ENDO_HIDDEN),
            (SAVE, SAVE_HIDDEN),
        ] {
            if !self.shows(id) {
                text.push(',');
                text.push_str(hidden);
            }
        }
        text
    }

    /// Leading, trailing and consecutive separators are dropped; locked tools stay in place.
    fn normalize(&mut self) {
        let mut out: Vec<&'static str> = Vec::with_capacity(self.slots.len());
        for s in self.slots.drain(..) {
            if s == SEP && out.last().is_none_or(|l| *l == SEP) {
                continue;
            }
            out.push(s);
        }
        while out.last() == Some(&SEP) {
            out.pop();
        }
        for t in TOOLS.iter().filter(|t| t.locked) {
            if !out.contains(&t.id) {
                if !out.is_empty() {
                    out.push(SEP);
                }
                out.push(t.id);
            }
        }
        self.slots = out;
    }

    /// Shows the tool (adds it at the end) or hides it. A locked tool is not hidden.
    pub fn set_shown(&mut self, id: &str, shown: bool) {
        let Some(t) = find(id) else { return };
        match (self.shows(id), shown) {
            (false, true) => self.slots.push(t.id),
            (true, false) if !t.locked => self.slots.retain(|s| *s != id),
            _ => {}
        }
        self.normalize();
    }

    /// Moves the item at index `at` one to the left (`-1`) or right (`1`). Separators are moved
    /// too.
    pub fn nudge(&mut self, at: usize, by: isize) -> usize {
        let to = at as isize + by;
        if at >= self.slots.len() || to < 0 || to as usize >= self.slots.len() {
            return at;
        }
        self.slots.swap(at, to as usize);
        let moved = self.slots[to as usize];
        self.normalize();
        // If the separator reached an edge or another separator and dissolved, the index may have
        // changed.
        self.slots
            .iter()
            .position(|s| *s == moved && moved != SEP)
            .unwrap_or((to as usize).min(self.slots.len().saturating_sub(1)))
    }

    /// Drag and drop: the item at index `from` goes before index `to`.
    pub fn place(&mut self, from: usize, to: usize) {
        if from >= self.slots.len() || to > self.slots.len() || from == to {
            return;
        }
        let item = self.slots.remove(from);
        let to = if to > from { to - 1 } else { to };
        self.slots.insert(to.min(self.slots.len()), item);
        self.normalize();
    }

    /// Puts a separator before index `at`.
    pub fn split(&mut self, at: usize) {
        if at == 0 || at >= self.slots.len() {
            return;
        }
        self.slots.insert(at, SEP);
        self.normalize();
    }

    /// Removes the item at index `at` from the bar (a separator or a tool that is not locked).
    pub fn remove(&mut self, at: usize) {
        let Some(id) = self.slots.get(at).copied() else {
            return;
        };
        if find(id).is_some_and(|t| t.locked) {
            return;
        }
        self.slots.remove(at);
        self.normalize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_the_default_names_only_known_tools() {
        let ids: std::collections::HashSet<_> = TOOLS.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), TOOLS.len());
        for id in DEFAULT.iter().filter(|s| **s != SEP) {
            assert!(find(id).is_some(), "{id}");
        }
        assert!(Layout::default().is_default());
        assert_eq!(
            Layout::parse(&Layout::default().render()).unwrap(),
            Layout::default()
        );
    }

    #[test]
    fn settings_can_never_leave_the_bar() {
        let mut l = Layout::default();
        l.set_shown("settings", false);
        assert!(l.shows("settings"));
        let at = l.slots().iter().position(|s| *s == "settings").unwrap();
        l.remove(at);
        assert!(l.shows("settings"));
        // If it is not in the file, it is added at the end.
        let l = Layout::parse("open,|,pan").unwrap();
        assert_eq!(
            l.slots(),
            [
                "open", SEP, "pan", SEP, "settings", SHEET, CINEMATIC, VESSEL, ENDO, VOLUMETRY,
                SEP, "save"
            ]
        );
        assert_eq!(
            Layout::parse("").unwrap().slots(),
            [
                "settings", SHEET, CINEMATIC, VESSEL, ENDO, VOLUMETRY, SEP, "save"
            ]
        );
    }

    /// An old file does not list the save group and the personal order is kept; hiding is
    /// permanent.
    #[test]
    fn an_older_file_keeps_its_order_and_gains_the_save_group() {
        let old = Layout::parse("zoom,open,|,settings,pan").unwrap();
        assert_eq!(
            old.slots(),
            [
                "zoom", "open", SEP, "settings", "pan", SHEET, CINEMATIC, VESSEL, ENDO, VOLUMETRY,
                SEP, SAVE
            ]
        );
        // A new file keeps the group in its own place.
        let moved =
            Layout::parse("save,|,open,settings,-sheet,-volumetry,-cinematic,-vessel,-endo")
                .unwrap();
        assert_eq!(moved.slots(), [SAVE, SEP, "open", "settings"]);
        assert_eq!(Layout::parse(&moved.render()).unwrap(), moved);
        let mut hidden = moved;
        hidden.set_shown(SAVE, false);
        assert_eq!(
            hidden.render(),
            "open,settings,-sheet,-volumetry,-cinematic,-vessel,-endo,-save"
        );
        assert_eq!(Layout::parse(&hidden.render()).unwrap(), hidden);
        assert!(hidden.hidden().iter().any(|t| t.id == SAVE));
    }

    /// A file from before the tool gets the button once next to "Split Screen"; moving and hiding
    /// are permanent.
    #[test]
    fn an_older_file_gains_the_sheet_button_once_beside_the_grid() {
        let old = Layout::parse("zoom,grid,mpr,|,settings,|,save").unwrap();
        assert_eq!(
            old.slots(),
            [
                "zoom", "grid", SHEET, "mpr", VOLUMETRY, CINEMATIC, VESSEL, ENDO, SEP, "settings",
                SEP, SAVE
            ]
        );
        assert_eq!(
            Layout::parse(&old.render()).unwrap(),
            old,
            "not added a second time"
        );
        let mut moved = old.clone();
        moved.place(2, 0);
        assert_eq!(moved.slots()[..3], [SHEET, "zoom", "grid"]);
        assert_eq!(Layout::parse(&moved.render()).unwrap(), moved);
        let mut hidden = old;
        hidden.set_shown(SHEET, false);
        let again = Layout::parse(&hidden.render()).unwrap();
        assert!(!again.shows(SHEET) && again == hidden);
        // The earlier default bar turns into the new default (it does not count as a custom
        // layout).
        let before: Vec<_> = DEFAULT.iter().filter(|s| **s != SHEET).copied().collect();
        assert!(Layout::parse(&before.join(",")).unwrap().is_default());
    }

    /// A file from before Cinematic Render gets the button once to the right of "3D / MIP / MinIP";
    /// the order of the other tools and later moving and hiding remain.
    #[test]
    fn an_older_file_gains_the_cinematic_button_once_beside_the_classic_one() {
        let old = Layout::parse("mip,zoom,|,sheet,mpr,|,settings,|,save").unwrap();
        assert_eq!(
            old.slots(),
            [
                "mip", VOLUMETRY, CINEMATIC, VESSEL, ENDO, "zoom", SEP, SHEET, "mpr", SEP,
                "settings", SEP, SAVE
            ]
        );
        assert_eq!(Layout::parse(&old.render()).unwrap(), old);
        let mut moved = old.clone();
        moved.place(2, 0);
        assert_eq!(
            moved.slots()[..6],
            [CINEMATIC, "mip", VOLUMETRY, VESSEL, ENDO, "zoom"]
        );
        assert_eq!(Layout::parse(&moved.render()).unwrap(), moved);
        let mut hidden = old;
        hidden.set_shown(CINEMATIC, false);
        let again = Layout::parse(&hidden.render()).unwrap();
        assert!(!again.shows(CINEMATIC) && again == hidden);
        let before: Vec<_> = DEFAULT
            .iter()
            .filter(|s| **s != CINEMATIC)
            .copied()
            .collect();
        assert!(Layout::parse(&before.join(",")).unwrap().is_default());
    }

    /// 12H: a 12G file gains the button once, right of Vessel Analysis; its own order, a later move
    /// and hiding stay, and the default bar has the five windows side by side.
    #[test]
    fn an_older_file_gains_the_endoscopy_button_once_beside_vessel() {
        let old =
            Layout::parse("vessel,zoom,|,cinematic,mip,mpr,|,settings,|,save,-sheet").unwrap();
        assert_eq!(
            old.slots(),
            [
                VESSEL, ENDO, "zoom", SEP, CINEMATIC, "mip", VOLUMETRY, "mpr", SEP, "settings",
                SEP, SAVE
            ]
        );
        // Written and read again: once, not twice.
        let again = Layout::parse(&old.render()).unwrap();
        assert_eq!(again, old);
        assert_eq!(again.slots().iter().filter(|s| **s == ENDO).count(), 1);
        let mut moved = old.clone();
        moved.place(1, 3);
        assert_eq!(Layout::parse(&moved.render()).unwrap(), moved);
        let mut hidden = old;
        hidden.set_shown(ENDO, false);
        let again = Layout::parse(&hidden.render()).unwrap();
        assert!(!again.shows(ENDO) && again == hidden);
        // Vessel Analysis hidden: beside Cinematic Render.
        let alone =
            Layout::parse("mip,cinematic,mpr,settings,-sheet,-volumetry,-vessel,-save").unwrap();
        assert_eq!(alone.slots(), ["mip", CINEMATIC, ENDO, "mpr", "settings"]);
        let before: Vec<_> = DEFAULT.iter().filter(|s| **s != ENDO).copied().collect();
        assert!(Layout::parse(&before.join(",")).unwrap().is_default());
        let at = |id| DEFAULT.iter().position(|s| *s == id).unwrap();
        assert_eq!(at(ENDO), at(VESSEL) + 1);
    }

    /// 12G: a 12F.1 file gains the button once, right of Cinematic Render; the order of the others, a
    /// later move and hiding stay.
    #[test]
    fn an_older_file_gains_the_vessel_button_once_beside_cinematic() {
        let old = Layout::parse("cinematic,zoom,|,sheet,mip,mpr,|,settings,|,save").unwrap();
        assert_eq!(
            old.slots(),
            [
                CINEMATIC, VESSEL, ENDO, "zoom", SEP, SHEET, "mip", VOLUMETRY, "mpr", SEP,
                "settings", SEP, SAVE
            ]
        );
        assert_eq!(Layout::parse(&old.render()).unwrap(), old);
        let mut moved = old.clone();
        moved.place(1, 0);
        assert_eq!(moved.slots()[..4], [VESSEL, CINEMATIC, ENDO, "zoom"]);
        assert_eq!(Layout::parse(&moved.render()).unwrap(), moved);
        let mut hidden = old;
        hidden.set_shown(VESSEL, false);
        let again = Layout::parse(&hidden.render()).unwrap();
        assert!(!again.shows(VESSEL) && again == hidden);
        // Cinematic hidden: beside the classic window's button.
        let alone =
            Layout::parse("mip,mpr,settings,-sheet,-volumetry,-cinematic,-endo,-save").unwrap();
        assert_eq!(alone.slots(), ["mip", VESSEL, "mpr", "settings"]);
        let before: Vec<_> = DEFAULT.iter().filter(|s| **s != VESSEL).copied().collect();
        assert!(Layout::parse(&before.join(",")).unwrap().is_default());
        // MPR, 3D, Volumetry, Cinematic Render, Vessel Analysis: next to each other in this order.
        let at = |id| DEFAULT.iter().position(|s| *s == id).unwrap();
        assert_eq!(
            [at("mip"), at(VOLUMETRY), at(CINEMATIC), at(VESSEL)],
            [1, 2, 3, 4].map(|k| at("mpr") + k)
        );
    }

    /// 14D: a file of 0.2 gains the button once, right of 3D / MIP / MinIP; the order of the others,
    /// a later move and hiding stay.
    #[test]
    fn an_older_file_gains_the_volumetry_button_once_beside_the_3d_window() {
        let old =
            Layout::parse("zoom,mpr,mip,|,settings,cinematic,endo,vessel,|,sheet,save").unwrap();
        assert_eq!(
            old.slots(),
            [
                "zoom", "mpr", "mip", VOLUMETRY, SEP, "settings", CINEMATIC, ENDO, VESSEL, SEP,
                SHEET, SAVE
            ]
        );
        assert_eq!(Layout::parse(&old.render()).unwrap(), old);
        let mut moved = old.clone();
        moved.place(3, 0);
        assert_eq!(moved.slots()[..2], [VOLUMETRY, "zoom"]);
        assert_eq!(Layout::parse(&moved.render()).unwrap(), moved);
        let mut hidden = old;
        hidden.set_shown(VOLUMETRY, false);
        let again = Layout::parse(&hidden.render()).unwrap();
        assert!(!again.shows(VOLUMETRY) && again == hidden);
        assert!(again.hidden().iter().any(|t| t.id == VOLUMETRY));
        // The default bar of 0.2 becomes the default bar of today.
        let before: Vec<_> = DEFAULT
            .iter()
            .filter(|s| **s != VOLUMETRY)
            .copied()
            .collect();
        assert!(Layout::parse(&before.join(",")).unwrap().is_default());
    }

    #[test]
    fn hiding_showing_and_moving_keep_the_list_well_formed() {
        let mut l = Layout::default();
        l.set_shown("pan", false);
        assert!(!l.shows("pan"));
        assert!(l.hidden().iter().any(|t| t.id == "pan"));
        l.set_shown("pan", true);
        assert_eq!(l.slots().last(), Some(&"pan"));
        // Hiding a group of one tool leaves no double separator.
        let mut l = Layout::parse(
            "open,|,pan,|,zoom,|,settings,-sheet,-volumetry,-cinematic,-vessel,-endo,-save",
        )
        .unwrap();
        l.set_shown("pan", false);
        assert_eq!(l.slots(), ["open", SEP, "zoom", SEP, "settings"]);
        // Moving.
        let mut l = Layout::parse(
            "open,pan,zoom,settings,-sheet,-volumetry,-cinematic,-vessel,-endo,-save",
        )
        .unwrap();
        assert_eq!(l.nudge(1, 1), 2);
        assert_eq!(l.slots(), ["open", "zoom", "pan", "settings"]);
        assert_eq!(l.nudge(0, -1), 0, "stays at the end");
        l.place(3, 0);
        assert_eq!(l.slots(), ["settings", "open", "zoom", "pan"]);
        l.split(2);
        assert_eq!(l.slots(), ["settings", "open", SEP, "zoom", "pan"]);
        l.remove(2);
        assert_eq!(l.slots(), ["settings", "open", "zoom", "pan"]);
    }

    #[test]
    fn unknown_and_repeated_ids_are_rejected() {
        assert!(Layout::parse("open,uzay").is_err());
        assert!(Layout::parse("open,pan,open").is_err());
        assert!(Layout::parse("open, | ,pan").is_ok());
    }
}
