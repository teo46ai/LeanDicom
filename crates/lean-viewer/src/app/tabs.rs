//! Local patient tabs (behavior of C++ `PatientSession` + `rebuildPatientTabs`).
//!
//! - A tab is a patient. All studies of the patient are in the same session (`session::Study`): the
//!   list on the left shows the header and cards of each study, the panes show the series of the
//!   requested study. The same-patient rule is `session::kin`; a study with a missing, conflicting
//!   or uncertain identity stays in its own tab, and the tooltip gives the reason.
//! - Switching tabs is not closing: the grid, the panes (series, slice, W/L, zoom), the
//!   measurements and the pen strokes are kept as a light snapshot; encoded pixels and textures are
//!   not kept. On return the visible panes are requested again. `study_gen` increases: a late
//!   result of the old tab does not appear in the new tab.
//! - Adding a study to an open patient does not touch panes, measurements or open windows. Closing
//!   a single study drops only the panes, measurements and windows that belong to it; closing the
//!   patient is a separate action.
//! - If the same study also exists under another root, the combined roots are scanned again and the
//!   study's catalog is replaced by one with the complementary series (state is matched by series
//!   identity). A conflicting patient does not merge on the same UID.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use lean_index::UidKey;

use super::session::{self, Kin, Part, Study};
use super::{App, ink::Ink};
use crate::catalog::Catalog;
use crate::measure::Store;
use crate::open::Root;
use crate::open::{Opened, Source};
use crate::pane::Look;

pub struct Tab {
    /// The patient's open studies. In the active tab, the same object as `App::study`.
    pub study: Arc<Study>,
    /// Order of the last activation.
    pub used: u64,
    saved: Option<Saved>,
}

impl Tab {
    /// Test: the study whose StudyInstanceUID ends with this component.
    pub fn part_ending(&self, end: &str) -> Option<&Part> {
        self.study
            .parts()
            .iter()
            .find(|p| p.study().key.uid().is_some_and(|u| u.ends_with(end)))
    }
}

/// A closed study or patient (Ctrl+Shift+T): the roots, and only the studies to reopen.
pub(super) struct Closed {
    pub roots: Vec<Root>,
    pub keys: Vec<UidKey>,
}

/// Light view state stored when leaving a tab (C++ `PaneSnapshot` / `SeriesViewState`).
struct Saved {
    panes: Vec<SavedPane>,
    grid: (usize, usize),
    active: usize,
    col_shares: Option<Vec<f64>>,
    row_shares: Option<Vec<f64>>,
    maximized: Option<usize>,
    views: Vec<(usize, crate::view::View)>,
    looks: HashMap<usize, Look>,
    measures: Store,
    ink: Vec<(usize, Ink)>,
    /// The open tiled view; its normal grid is inside it.
    sheet: Option<super::sheet::Sheet>,
}

struct SavedPane {
    assigned: bool,
    series: usize,
    slice: usize,
    single: bool,
    look: Look,
}

impl Saved {
    /// The study was rescanned: old positions are moved to new ones; a pane without a counterpart
    /// becomes empty.
    fn remap(&mut self, old: &std::ops::Range<usize>, map: &HashMap<usize, usize>) {
        match self.sheet.take() {
            Some(s) if s.holds_any(old) => {
                let n = s.park();
                self.panes = (n.panes.into_iter())
                    .map(|(assigned, (series, slice, single), look)| SavedPane {
                        assigned,
                        series,
                        slice,
                        single,
                        look,
                    })
                    .collect();
                (self.grid, self.active) = (n.grid, n.active);
                (self.col_shares, self.row_shares) = n.shares;
                (self.maximized, self.views) = (None, Vec::new());
                self.ink.clear();
            }
            Some(mut s) => {
                s.remap(old, map);
                self.sheet = Some(s);
            }
            None => {}
        }
        for p in self.panes.iter_mut().filter(|p| p.assigned) {
            if old.contains(&p.series) {
                match map.get(&p.series) {
                    Some(&to) => p.series = to,
                    None => p.assigned = false,
                }
            }
        }
        self.looks = remap_looks(std::mem::take(&mut self.looks), old, map);
    }
}

fn remap_looks(
    looks: HashMap<usize, Look>,
    old: &std::ops::Range<usize>,
    map: &HashMap<usize, usize>,
) -> HashMap<usize, Look> {
    looks
        .into_iter()
        .filter_map(|(s, l)| match old.contains(&s) {
            true => Some((*map.get(&s)?, l)),
            false => Some((s, l)),
        })
        .collect()
}

impl App {
    /// The study of the active pane: the owner of the stack in the pane. With an empty pane it is
    /// known only for a patient with a single study.
    pub fn active_part(&self) -> Option<&Part> {
        self.pane_part(self.active).or_else(|| {
            let s = self.study.as_ref()?;
            (s.parts().len() == 1).then(|| &s.parts()[0])
        })
    }

    pub fn pane_part(&self, index: usize) -> Option<&Part> {
        let pane = self.panes.get(index).filter(|p| p.assigned)?;
        self.study.as_ref()?.part_of(pane.series)
    }

    /// The study whose details are shown on screen: that of the active pane, otherwise the first
    /// study in the list (the patient is the same).
    pub fn strip_part(&self) -> Option<&Part> {
        self.active_part().or_else(|| {
            let s = self.study.as_ref()?;
            s.sections(self.plan_order)
                .first()
                .map(|x| &s.parts()[x.part])
        })
    }

    /// Why this tab was not merged with other tabs (short, without identity).
    pub fn tab_note(&self, i: usize) -> Option<&'static str> {
        let own = self.tabs.get(i)?;
        let mine = own.study.parts();
        self.tabs
            .iter()
            .enumerate()
            .filter(|(k, t)| *k != i && t.study.synthetic() == own.study.synthetic())
            .flat_map(|(_, t)| t.study.parts())
            .find_map(|p| {
                mine.iter()
                    .find_map(|m| match session::kin(m.study(), p.study()) {
                        Kin::Apart(why) => why,
                        Kin::Same => None,
                    })
            })
            .or_else(|| mine.iter().find_map(Part::identity_note))
    }

    /// New inputs. If the roots of open tabs cover the input and all studies of those roots are
    /// still open, nothing is scanned and the matching tab is activated. A scan in progress is not
    /// cancelled: its roots are merged and a single scan starts again (the first patients are not
    /// lost).
    pub(super) fn open_paths(&mut self, paths: Vec<PathBuf>, recursive: bool) {
        self.wanted_file = match &paths[..] {
            [one] if one.is_file() => Some(crate::open::canonical(one)),
            _ => None,
        };
        // C++ `localDicomScanRoot`: a single file opened from a broad folder such as the desktop or
        // downloads does not cause all subfolders to be scanned.
        let folder = self.wanted_file.as_ref().and_then(|f| f.parent());
        let broad = recursive && folder.is_some_and(crate::open::broad);
        if broad {
            self.status =
                "The file is in a broad folder: subfolders were not scanned. Open the folder to \
                 load everything."
                    .into();
        }
        let deep = recursive && !broad;
        self.open_roots(paths.into_iter().map(|path| Root { path, deep }).collect());
    }

    fn open_roots(&mut self, mut all: Vec<Root>) {
        let wanted: Vec<Root> = all
            .iter()
            .map(|r| Root {
                path: match r.path.parent() {
                    Some(dir) if r.path.is_file() => crate::open::canonical(dir),
                    _ => crate::open::canonical(&r.path),
                },
                deep: r.deep,
            })
            .collect();
        // A file added later to an open folder: instead of reporting "already open", the folder is
        // scanned again.
        let known = self
            .wanted_file
            .as_ref()
            .is_none_or(|f| self.find_file(f).is_some());
        if self.scanning.is_none()
            && known
            && let Some(i) = self.already_open(&wanted)
        {
            self.notice = "The folder is already open; switched to its patient".into();
            self.activate_tab(i);
            self.show_wanted_file();
            return;
        }
        if self.scanning.is_some() {
            for r in std::mem::take(&mut self.scan_roots) {
                if !all.contains(&r) {
                    all.push(r);
                }
            }
        }
        self.scan_roots = all.clone();
        self.open(Source::Folder(all));
    }

    fn already_open(&self, wanted: &[Root]) -> Option<usize> {
        let mut first = None;
        for w in wanted {
            let (tab, root) = self.tabs.iter().enumerate().find_map(|(i, t)| {
                t.study
                    .parts()
                    .iter()
                    .filter(|p| p.files.is_none())
                    .find_map(|p| p.roots.iter().find(|r| r.covers(w)))
                    .map(|r| (i, r))
            })?;
            let expected = self.root_studies.get(root)?;
            let open = |k: &UidKey| {
                self.tabs
                    .iter()
                    .flat_map(|t| t.study.parts())
                    .any(|p| p.study().key == *k)
            };
            if !expected.iter().all(open) {
                return None;
            }
            first.get_or_insert(tab);
        }
        first
    }

    /// Scan result: every displayable study goes into the tab of its patient; if the patient is not
    /// open, a new tab is created. A study that collides with an open study replaces its catalog
    /// if the scan covers the roots of that study; otherwise the combined roots are scanned again.
    /// If there is no active tab, the first new tab opens (C++: an open patient stays active).
    pub(super) fn install(&mut self, opened: Opened) {
        let Opened {
            catalog,
            files,
            roots,
            skipped,
        } = opened;
        let reopened = self.reopening.take();
        let catalog = Arc::new(catalog);
        let keys: Vec<UidKey> = catalog.studies.iter().map(|s| s.key.clone()).collect();
        for r in &roots {
            if self.root_studies.len() >= 64 && !self.root_studies.contains_key(r) {
                self.root_studies.clear();
            }
            self.root_studies.insert(r.clone(), keys.clone());
        }
        let mut rescan: Vec<Root> = Vec::new();
        let mut first_new = None;
        let mut joined = 0;
        let mut joined_tab = None;
        let mut note = None;
        for (at, s) in catalog.studies.iter().enumerate() {
            if s.images() == 0 {
                continue;
            }
            let mut part = Part::new(0, catalog.clone(), at, files.clone());
            part.roots = roots.clone();
            let known = self.tabs.iter().enumerate().find_map(|(t, tab)| {
                tab.study
                    .parts()
                    .iter()
                    .find(|p| session::same_study(p.study(), s))
                    .map(|p| (t, p))
            });
            if let Some((t, old)) = known {
                let covered = old.roots.iter().all(|r| roots.iter().any(|n| n.covers(r)));
                if covered && files.is_none() && old.files.is_none() {
                    for r in &old.roots {
                        if !part.roots.contains(r) {
                            part.roots.push(r.clone());
                        }
                    }
                    let id = old.id;
                    self.replace_part(t, id, part);
                } else {
                    for r in &old.roots {
                        if !rescan.contains(r) {
                            rescan.push(r.clone());
                        }
                    }
                }
                continue;
            }
            // When the last closed item is reopened, other closed studies from the same folder do
            // not come back.
            if let Some(only) = &reopened
                && s.key.uid().is_some()
                && !only.contains(&s.key)
            {
                continue;
            }
            self.next_part += 1;
            part.id = self.next_part;
            let mut home = None;
            for (t, tab) in self.tabs.iter().enumerate() {
                if tab.study.synthetic() || files.is_some() {
                    continue;
                }
                let kin: Vec<Kin> = tab
                    .study
                    .parts()
                    .iter()
                    .map(|p| session::kin(p.study(), s))
                    .collect();
                if home.is_none() && !kin.is_empty() && kin.iter().all(|k| *k == Kin::Same) {
                    home = Some(t);
                } else if let Some(why) = kin.iter().find_map(|k| match k {
                    Kin::Apart(why) => *why,
                    Kin::Same => None,
                }) {
                    note.get_or_insert(why);
                }
            }
            match home {
                Some(t) => {
                    joined += 1;
                    joined_tab = Some(t);
                    self.set_session(t, |s| s.with(part));
                }
                None => {
                    self.tabs.push(Tab {
                        study: Arc::new(Study::new(part)),
                        used: 0,
                        saved: None,
                    });
                    first_new.get_or_insert(self.tabs.len() - 1);
                }
            }
        }
        if let Some(why) = note {
            self.notice = why.into();
        } else if joined > 0 && first_new.is_none() {
            self.notice = match joined {
                1 => {
                    "Study added to this patient: see its own header in the list on the left".into()
                }
                n => format!(
                    "{n} studies added to this patient: see their own headers in the \
                              list on the left"
                ),
            };
        }
        if let Some(e) = skipped {
            self.notice = format!("Some inputs were skipped: {e}");
        }
        if !rescan.is_empty() {
            for r in roots {
                if !rescan.contains(&r) {
                    rescan.push(r);
                }
            }
            self.scan_roots = rescan.clone();
            self.open(Source::Folder(rescan));
            self.notice =
                "The same study also exists in another folder: scanning the folders together again"
                    .into();
        }
        if reopened.is_some()
            && let Some(i) = first_new.or(joined_tab)
        {
            // The user asked for what they closed: its patient comes to the front.
            self.activate_tab(i);
        }
        if self.tab.is_none()
            && let Some(i) = first_new
        {
            self.enter(i);
        }
        if self.scanning.is_none() {
            let shown = |s: &crate::catalog::Study| s.stacks.iter().any(|s| s.displayable);
            let file = self.wanted_file.as_deref();
            self.wanted_refusal = crate::catalog::refusals(&catalog.index, file);
            if file.is_none()
                && !catalog.studies.iter().any(shown)
                && let Some(why) = self.wanted_refusal.take()
            {
                self.notice = format!("No image can be shown: {why}.");
            }
            self.show_wanted_file();
        }
        self.redraw();
    }

    /// Replaces the tab's session with a new one (together with `App::study` in the active tab).
    /// Because positions do not change, panes, measurements, thumbnails and pending jobs remain
    /// valid.
    fn set_session(&mut self, t: usize, f: impl FnOnce(&Study) -> Study) {
        let next = Arc::new(f(&self.tabs[t].study));
        let old = std::mem::replace(&mut self.tabs[t].study, next.clone());
        if self.tab == Some(t) {
            let shown = self.study.replace(next);
            self.retire(shown);
        }
        self.retire(Some(old));
    }

    /// A rescanned study. If the content is the same, no pane, measurement or window is affected;
    /// only frames and thumbnails that could not be shown before are tried again.
    fn replace_part(&mut self, t: usize, id: u64, mut part: Part) {
        let Some(old) = self.tabs[t].study.part(id).cloned() else {
            return;
        };
        let active = self.tab == Some(t);
        if session::same_content(old.study(), part.study()) {
            if active {
                self.retry_failed();
            }
            let roots = part.roots;
            self.set_session(t, |s| s.with_roots(id, &roots));
            return;
        }
        part.id = id;
        let slots = old.slots();
        let (next, map) = self.tabs[t].study.replaced(id, part);
        if active {
            self.leave_part(&old, &slots, Some(&map));
        } else if let Some(saved) = &mut self.tabs[t].saved {
            saved.remap(&slots, &map);
        }
        self.set_session(t, |_| next);
        if active {
            for i in 0..self.panes.len() {
                let p = &self.panes[i];
                if p.assigned && p.wanted.is_none() && self.visible(i) {
                    let last = self.slices_in(i).saturating_sub(1);
                    self.panes[i].slice = self.panes[i].slice.min(last);
                    self.request_pane(i, false);
                }
            }
        }
        self.drop_index(old.catalog.index.uid);
    }

    /// When a study leaves the session (close or rescan): only the pane images, measurements, pen
    /// strokes, thumbnails and MPR / 3D windows that belong to it. With `map`, a pane is moved to
    /// its new position.
    fn leave_part(
        &mut self,
        part: &Part,
        slots: &std::ops::Range<usize>,
        map: Option<&HashMap<usize, usize>>,
    ) {
        self.cancel_gestures();
        self.clear_links();
        self.before_tap = None;
        self.sheet_leave_part(slots, map.unwrap_or(&HashMap::new()));
        for i in 0..self.panes.len() {
            let p = &self.panes[i];
            if !p.assigned || !slots.contains(&p.series) {
                continue;
            }
            self.stop_cine_in(i, crate::cine::Stop::Content);
            let floor = self.seq;
            self.clear_image(i);
            let p = &mut self.panes[i];
            p.wanted = None;
            p.floor = floor;
            p.error.clear();
            match map.and_then(|m| m.get(&p.series)) {
                Some(&to) => p.series = to,
                None => {
                    p.assigned = false;
                    p.slice = 0;
                    p.look = Look::default();
                }
            }
        }
        if map.is_none() {
            self.clear_measurements_of(part);
            let ids: Vec<u64> = self
                .panes
                .iter()
                .filter(|p| !p.assigned)
                .map(|p| p.id)
                .collect();
            self.ink.retain(|id, _| !ids.contains(id));
        }
        let empty = HashMap::new();
        self.picks.clear();
        self.saved_looks = remap_looks(
            std::mem::take(&mut self.saved_looks),
            slots,
            map.unwrap_or(&empty),
        );
        self.thumbs
            .retain(|s, _| !slots.contains(&super::thumb_stack(*s)));
        self.wanted_thumbs.clear();
        self.queue.put_idle([]);
        let (uid, key) = (part.catalog.index.uid, &part.study().key);
        let own = |r: &lean_series_volume::SeriesRef| r.index == uid && r.study == *key;
        self.mpr.close_series(own);
        self.slab.close_series(own);
        self.cinematic.close_series(own);
        self.vessel.close_series(own);
        self.volumetry.close_series(own);
        self.endo.close_series(own);
        if self.dialog == Some(super::Dialog::Info) {
            self.dialog = None;
        }
        self.info_text.clear();
    }

    /// If no open study uses the index any more, its cached volumes are dropped.
    fn drop_index(&mut self, uid: u64) {
        let used = self
            .tabs
            .iter()
            .flat_map(|t| t.study.parts())
            .any(|p| p.catalog.index.uid == uid);
        if !used {
            self.mpr.drop_index(uid);
        }
    }

    /// When a rescan finds the same content: panes showing an error and thumbnails that could not
    /// be produced are tried again.
    fn retry_failed(&mut self) {
        self.thumbs.retain(|_, e| e.texture.is_some());
        self.wanted_thumbs.clear();
        for i in 0..self.panes.len() {
            if self.visible(i) && !self.panes[i].error.is_empty() {
                self.request_pane(i, false);
            }
        }
    }

    /// Switch to a tab. Same tab: nothing happens.
    pub fn activate_tab(&mut self, i: usize) {
        if i >= self.tabs.len() || self.tab == Some(i) {
            return;
        }
        if let Some(cur) = self.tab.take() {
            let saved = self.save_view();
            self.detach();
            if let Some(t) = self.tabs.get_mut(cur) {
                t.saved = Some(saved);
            }
        }
        self.enter(i);
    }

    fn remember_closed(&mut self, parts: &[Part]) {
        let mut roots: Vec<Root> = Vec::new();
        let mut keys = Vec::new();
        for p in parts.iter().filter(|p| p.files.is_none()) {
            for r in &p.roots {
                if !roots.contains(r) {
                    roots.push(r.clone());
                }
            }
            keys.push(p.study().key.clone());
        }
        if roots.is_empty() {
            return;
        }
        if self.closed_roots.len() >= 16 {
            self.closed_roots.remove(0);
        }
        self.closed_roots.push(Closed { roots, keys });
    }

    /// The new smoothing default is also applied to the stored panes of the other tabs.
    pub(super) fn sharpen_tabs(&mut self, sharp: bool) {
        for saved in self.tabs.iter_mut().filter_map(|t| t.saved.as_mut()) {
            for p in &mut saved.panes {
                p.look.sharp = sharp;
            }
            for l in saved.looks.values_mut() {
                l.sharp = sharp;
            }
        }
    }

    /// A close question belongs to the tab that asked it: if a scan ends and another patient comes
    /// to the front, the question is dropped and "Yes" cannot close the new patient.
    fn drop_close_question(&mut self) {
        let asks = |d: &Option<super::Dialog>| {
            matches!(
                d,
                Some(super::Dialog::ClosePatient | super::Dialog::ClosePart(_))
            )
        };
        if asks(&self.dialog) {
            self.dialog = None;
        }
        if asks(&self.under) {
            self.under = None;
        }
    }

    /// Closes the active patient (with all studies); the neighboring tab opens.
    pub fn close_tab(&mut self) {
        let Some(cur) = self.tab.take() else {
            return self.close_study();
        };
        self.detach();
        let tab = self.tabs.remove(cur);
        self.remember_closed(tab.study.parts());
        self.retire(Some(tab.study));
        if self.tabs.is_empty() {
            return;
        }
        let next = cur.min(self.tabs.len() - 1);
        self.enter(next);
    }

    /// Closes a single study of the active patient. Panes, measurements and windows of the other
    /// studies stay in place. If it is the last study, the patient tab closes.
    pub fn close_part(&mut self, id: u64) {
        let Some(t) = self.tab else { return };
        let Some(part) = self.tabs[t].study.part(id).cloned() else {
            return;
        };
        if self.tabs[t].study.parts().len() == 1 {
            return self.close_tab();
        }
        self.remember_closed(std::slice::from_ref(&part));
        self.leave_part(&part, &part.slots(), None);
        self.set_session(t, |s| s.without(id));
        self.drop_index(part.catalog.index.uid);
        self.notice =
            "Study closed; the patient's other studies stay open (Ctrl+Shift+T reopens it)".into();
        // If no pane has an image left, the first remaining study opens.
        if self.panes.iter().all(|p| !p.assigned)
            && let Some(first) = self
                .study
                .as_ref()
                .and_then(|s| s.first_displayable(self.plan_order))
        {
            self.assign_to(0, first);
        }
        self.redraw();
    }

    /// Next / previous tab, cyclic (C++ `viewer_window.cpp:818-819`).
    /// Tabs are ordered by patient name and, for the same name, by the date of the newest study
    /// (C++ tab menu).
    /// The active patient and the panes do not change.
    pub fn sort_tabs(&mut self) {
        let active = self
            .tab
            .and_then(|t| self.tabs.get(t))
            .map(|t| t.study.clone());
        let key = |t: &Tab| {
            let parts = t.study.parts();
            let name = parts
                .first()
                .and_then(|p| crate::info::patient_name(&p.study().demographics));
            let date = parts.iter().filter_map(|p| p.study().date.clone()).max();
            (
                name.is_none(),
                name.map(|n| crate::presets::fold(&n)),
                std::cmp::Reverse(date),
            )
        };
        self.tabs.sort_by_cached_key(key);
        self.tab = active.and_then(|a| self.tabs.iter().position(|t| Arc::ptr_eq(&t.study, &a)));
        self.redraw();
    }

    /// Where this file is in the open tabs: tab, stack, slice.
    fn find_file(&self, file: &std::path::Path) -> Option<(usize, usize, usize)> {
        self.tabs.iter().enumerate().find_map(|(t, tab)| {
            let stacks = tab.study.stacks().iter().enumerate();
            stacks
                .filter(|(_, stack)| stack.displayable)
                .find_map(|(k, stack)| {
                    let at = stack.slices.iter().position(|s| *s.key.path == *file)?;
                    Some((t, k, at))
                })
        })
    }

    /// If a single file was opened, the patient, series and slice of that image come to the active
    /// pane.
    fn show_wanted_file(&mut self) {
        let Some(file) = self.wanted_file.take() else {
            return;
        };
        let Some((t, stack, at)) = self.find_file(&file) else {
            self.notice = match self.wanted_refusal.take() {
                Some(why) => format!("The selected file cannot be shown: {why}."),
                None => "No displayable DICOM image was found in the selected file.".into(),
            };
            return;
        };
        self.activate_tab(t);
        if self.tab == Some(t) {
            if self.sheet.is_some() {
                return self.sheet_series(stack, at, false);
            }
            self.assign_to(self.active, stack);
            self.set_slice_in(self.active, at as i64);
        }
    }

    pub fn step_tab(&mut self, forward: bool) {
        let n = self.tabs.len();
        if n < 2 {
            return;
        }
        let cur = self.tab.unwrap_or(0);
        self.activate_tab(if forward {
            (cur + 1) % n
        } else {
            (cur + n - 1) % n
        });
    }

    /// The last closed patient or study (C++ `closedDirectories_`, `viewer_window.cpp:817`).
    pub fn reopen_closed(&mut self) {
        if let Some(c) = self.closed_roots.pop() {
            // If the scan in progress is merged with other folders, the filter is not applied.
            let merged = self.scanning.is_some();
            self.wanted_file = None;
            self.open_roots(c.roots);
            if self.scanning.is_some() && !merged {
                self.reopening = Some(c.keys);
            }
        }
    }

    /// The local folder of the active study is scanned again; the result replaces the catalog of
    /// the same study (C++ Ctrl+Shift+R, `viewer_window.cpp:806-812`). With an empty active pane,
    /// all folders of the patient.
    pub fn rescan_active(&mut self) {
        if self.scanning.is_some() {
            return;
        }
        let Some(study) = self.study.as_ref() else {
            return;
        };
        let parts: Vec<&Part> = match self.active_part() {
            Some(p) => vec![p],
            None => study.parts().iter().collect(),
        };
        let mut roots: Vec<Root> = Vec::new();
        for p in parts.iter().filter(|p| p.files.is_none()) {
            for r in &p.roots {
                if !roots.contains(r) {
                    roots.push(r.clone());
                }
            }
        }
        if roots.is_empty() {
            return;
        }
        for r in &roots {
            self.root_studies.remove(r);
        }
        self.scan_roots = roots.clone();
        self.open(Source::Folder(roots));
        self.notice = "Rescanning the folder".into();
    }

    fn enter(&mut self, i: usize) {
        self.drop_close_question();
        self.use_clock += 1;
        let tab = &mut self.tabs[i];
        tab.used = self.use_clock;
        let saved = tab.saved.take();
        let study = tab.study.clone();
        self.tab = Some(i);
        self.install_study(study, saved);
    }

    fn install_study(&mut self, study: Arc<Study>, saved: Option<Saved>) {
        self.picks.clear();
        let first = study.first_displayable(self.plan_order);
        let conflict = study.stacks().iter().any(|s| s.conflict);
        self.study = Some(study);
        self.times.study_ready.get_or_insert(self.ms());
        if let Some(saved) = saved
            && self.restore_view(saved)
        {
            return self.redraw();
        }
        // The default screen layout applies only to a newly opened patient (1×1 keeps the old
        // behavior).
        let (rows, columns) = (
            usize::from(self.default_layout.0),
            usize::from(self.default_layout.1),
        );
        if (rows, columns) != (1, 1) && self.grid != (rows, columns) {
            self.set_grid(rows, columns);
        }
        match first {
            Some(first) => self.assign_to(0, first),
            None if conflict => {
                self.notice = "There is an identity conflict: select the stack from the list \
                               yourself"
                    .into()
            }
            None => self.notice = "No displayable stack".into(),
        }
        self.redraw();
    }

    fn save_view(&mut self) -> Saved {
        self.stop_cine(crate::cine::Stop::Content);
        self.cancel_gestures();
        let ids: Vec<u64> = self.panes.iter().map(|p| p.id).collect();
        let index = |id: u64| ids.iter().position(|&x| x == id);
        let mut measures = std::mem::take(&mut self.measures);
        self.cancel_drafts();
        self.moving = None;
        self.roi.cancel_all();
        measures.requeue_pending();
        let ink = std::mem::take(&mut self.ink)
            .into_iter()
            .filter_map(|(id, ink)| Some((index(id)?, ink)))
            .collect();
        self.inking = None;
        Saved {
            panes: self
                .panes
                .iter()
                .map(|p| SavedPane {
                    assigned: p.assigned,
                    series: p.series,
                    slice: p.slice,
                    single: p.single,
                    look: p.look,
                })
                .collect(),
            grid: self.grid,
            active: self.active,
            col_shares: self.col_shares.clone(),
            row_shares: self.row_shares.clone(),
            maximized: self.maximized,
            views: self
                .saved_views
                .iter()
                .filter_map(|(id, v)| Some((index(*id)?, *v)))
                .collect(),
            looks: self.saved_looks.clone(),
            measures,
            ink,
            sheet: self.sheet.take(),
        }
    }

    /// Restores the stored view; returns `false` if the pane count is inconsistent (default
    /// opening).
    fn restore_view(&mut self, saved: Saved) -> bool {
        let Some(study) = self.study.clone() else {
            return false;
        };
        let n = saved.grid.0 * saved.grid.1;
        if saved.panes.len() != n || n == 0 || saved.active >= n {
            return false;
        }
        let mut panes = Vec::with_capacity(n);
        for sp in &saved.panes {
            let mut p = self.new_pane();
            if sp.assigned && study.part_of(sp.series).is_some() {
                let slices = study.stacks()[sp.series].slices.len();
                p.assigned = true;
                p.series = sp.series;
                p.slice = sp.slice.min(slices.saturating_sub(1));
                p.single = sp.single;
                p.look = sp.look;
            }
            panes.push(p);
        }
        if let Some(p) = &mut self.presenter {
            self.panes.iter().for_each(|x| p.clear_image(x.id));
        }
        self.panes = panes;
        self.grid = saved.grid;
        self.active = saved.active;
        (self.col_shares, self.row_shares) = (saved.col_shares, saved.row_shares);
        self.maximized = saved.maximized.filter(|&m| m < n);
        self.saved_views = saved
            .views
            .into_iter()
            .filter_map(|(i, v)| Some((self.panes.get(i)?.id, v)))
            .collect();
        self.saved_looks = saved.looks;
        self.measures = saved.measures;
        self.sheet = saved.sheet;
        self.ink = saved
            .ink
            .into_iter()
            .filter_map(|(i, ink)| Some((self.panes.get(i)?.id, ink)))
            .collect();
        for i in 0..self.panes.len() {
            if self.panes[i].assigned && self.visible(i) {
                self.request_pane(i, false);
            }
        }
        true
    }

    /// A scan result that is only going to be discarded (late or empty): files are deleted outside
    /// the UI thread.
    pub(super) fn discarded(
        catalog: Catalog,
        files: Option<Arc<crate::demo::DemoDir>>,
    ) -> Option<Arc<Study>> {
        (!catalog.studies.is_empty())
            .then(|| Arc::new(Study::new(Part::new(0, Arc::new(catalog), 0, files))))
    }
}
