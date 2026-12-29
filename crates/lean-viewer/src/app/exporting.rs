//! Local PNG and DICOM export (C++ `ViewerWindow` `ExportView` Ctrl+Shift+S, `SaveDicom` Ctrl+S).
//!
//! - PNG: size selection and rendering at the target size live in `crate::saving`; the MPR and the
//!   3D / MIP / MinIP windows open the same dialog for their own views (`save_service`).
//! - PNG: the image presented at the moment of the save action (locked when the dialog opens: study
//!   generation + pane id + presented job sequence). If the lock is broken the save is cancelled;
//!   it never switches to another study. Layers are redrawn from an allow list (`ExportLayers`); no
//!   screenshot of the window is taken. Identity text is included only if the user selects and
//!   confirms it separately every time; it is not stored as a preference.
//! - DICOM: the indexed original files of the active study (or the active series), byte for byte;
//!   no re-encoding, no UID generation, no anonymisation. A multi-frame file is copied once. Target
//!   names are neutral.
//! - Writing happens on a worker thread; the UI does not wait. Success is shown once publishing has
//!   finished.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::{App, Dialog};
use crate::export::{self, Copied, Progress, Source};
use crate::saving::{self, Origin, Pending, Shot, Size, Step};
use crate::shell::Pick;

/// Layers drawn into the PNG (allow list). The image, "MIRRORED", the lossy / experimental and unit
/// warnings, W/L and zoom are always drawn; the others depend on the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportLayers {
    pub measures: bool,
    pub orientation: bool,
    /// Slice, W/L and scale text.
    pub texts: bool,
    /// Guide lines (MPR only).
    pub guides: bool,
    /// Series name, date / time, acquisition parameters and patient name / ID / birth date (with
    /// explicit consent only).
    pub identity: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind {
    Png,
    Dicom,
}

pub struct ExportForm {
    pub kind: ExportKind,
    pub folder: Option<String>,
    pub name: String,
    /// PNG: the whole grid (otherwise the active pane). DICOM: the active series only (otherwise
    /// the study).
    pub wide: bool,
    pub measures: bool,
    pub orientation: bool,
    pub texts: bool,
    pub guides: bool,
    pub identity: bool,
    /// The warning about identity text (PNG) or personal data in the original files (DICOM) was
    /// acknowledged.
    pub confirmed: bool,
    pub error: String,
    pub picking: Option<Receiver<Pick>>,
    /// Long edge of the output; on-screen pixels of the narrow and the wide scope; the device
    /// limit.
    pub size: Size,
    pub pixels: [(f64, f64); 2],
    pub most: u32,
    /// Name of the window being saved and its scope options (the second is empty for a single
    /// view).
    pub source: &'static str,
    pub scopes: [String; 2],
    pub has_measures: bool,
    pub has_guides: bool,
    /// Auxiliary window: the patient and series lines that are written if consent is given.
    pub identity_text: String,
    /// Open source folders; the target must not be inside any of them.
    roots: Vec<PathBuf>,
    shell: crate::shell::Backend,
    owner: Option<isize>,
    lock: Lock,
}

impl ExportForm {
    pub fn layers(&self) -> ExportLayers {
        ExportLayers {
            measures: self.measures,
            orientation: self.orientation,
            texts: self.texts,
            guides: self.guides,
            identity: self.identity && self.confirmed,
        }
    }

    pub fn lock(&self) -> &Lock {
        &self.lock
    }

    pub fn panes(&self) -> &[(u64, u64)] {
        &self.lock.panes
    }

    /// The source changed: the chosen target and the consent are dropped; it never moves silently
    /// to another image.
    pub fn changed(&mut self, panes: &[(u64, u64)]) {
        self.error = "The image changed; the export was cancelled. Try again.".into();
        self.lock.panes = panes.to_vec();
        self.confirmed = false;
        self.folder = None;
    }

    pub fn pick(&mut self) {
        if self.picking.is_none() {
            self.picking = Some(self.shell.begin_pick(self.owner));
        }
    }

    pub fn poll_pick(&mut self) {
        let Some(rx) = &self.picking else { return };
        match rx.try_recv() {
            Ok(p) => {
                self.picking = None;
                saving::picked(self, p);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.picking = None,
        }
    }

    /// Checks the target, the name and the consents; if something is missing, writes the reason to
    /// `error`.
    pub fn check(&mut self) -> Option<(PathBuf, String)> {
        let checked = (|| {
            let folder = self.folder.clone().ok_or("Choose a target folder first.")?;
            let dir = export::check_target(std::path::Path::new(&folder), &self.roots)?;
            let png = self.kind == ExportKind::Png;
            let name = export::file_name(&self.name, if png { "png" } else { "" })?;
            if !png && !self.confirmed {
                return Err("Acknowledge the personal data warning.".to_string());
            }
            if png && self.identity && !self.confirmed {
                return Err("Select the check box to include identity text.".to_string());
            }
            Ok((dir, name))
        })();
        match checked {
            Ok(v) => Some(v),
            Err(e) => {
                self.error = e;
                None
            }
        }
    }
}

/// The source at the time the dialog opened: study generation and the list of visible panes (id,
/// presented job).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Lock {
    study: u64,
    /// The study of the active pane; the DICOM scope depends on it.
    part: Option<u64>,
    pub panes: Vec<(u64, u64)>,
}

pub struct ExportJob {
    pub kind: ExportKind,
    pub origin: Origin,
    pub total: u64,
    pub progress: Arc<Progress>,
    rx: Receiver<Result<String, String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ExportJob {
    pub fn spawn(
        kind: ExportKind,
        origin: Origin,
        total: u64,
        name: &str,
        work: impl FnOnce(&Arc<Progress>) -> Result<String, String> + Send + 'static,
    ) -> Option<Self> {
        let progress = Arc::new(Progress::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let p = progress.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _ = tx.send(work(&p));
            })
            .ok()?;
        Some(Self {
            kind,
            origin,
            total,
            progress,
            rx,
            thread: Some(thread),
        })
    }
}

/// When the application closes, the job is cancelled and is expected to delete its own partial
/// file; copying and compression check for cancellation chunk by chunk.
impl Drop for ExportJob {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl App {
    fn lock(&self) -> Lock {
        Lock {
            study: self.study_gen,
            part: self.active_part().map(|p| p.id),
            panes: (0..self.panes.len())
                .filter(|&i| self.visible(i))
                .map(|i| {
                    let p = &self.panes[i];
                    (p.id, p.shown.as_ref().map_or(0, |s| s.request.seq))
                })
                .collect(),
        }
    }

    /// Ctrl+Shift+S / Ctrl+S: opens the dialog. With no image, or with a job in progress, shows an
    /// explanation.
    pub(super) fn open_export(&mut self, kind: ExportKind) {
        if self.dialog.is_some() {
            return;
        }
        if self.export_busy() {
            self.notice = "The previous save or export has not finished yet.".into();
            return;
        }
        let has_image =
            (0..self.panes.len()).any(|i| self.visible(i) && self.panes[i].shown.is_some());
        if self.study.is_none() || (kind == ExportKind::Png && !has_image) {
            self.notice = "There is no image to save.".into();
            return;
        }
        // With several studies open, the scope comes from the active pane; it is never guessed.
        if kind == ExportKind::Dicom && self.active_part().is_none() {
            self.notice =
                "The active pane is empty: select a pane of the study you want to export.".into();
            return;
        }
        self.stop_cine(crate::cine::Stop::Content);
        let shown = (0..self.panes.len()).filter(|&i| self.visible(i)).count();
        let edge =
            |wide: bool| saving::bounds(&self.save_frames(wide)).map_or((1.0, 1.0), |b| (b.w, b.h));
        self.export_form = Some(ExportForm {
            kind,
            folder: self.save_folder[usize::from(kind == ExportKind::Dicom)].clone(),
            name: export::neutral_name(match kind {
                ExportKind::Png => "LeanDicom",
                ExportKind::Dicom => "LeanDicom_DICOM",
            }),
            wide: false,
            measures: true,
            orientation: true,
            // If overlay text is hidden (T), the export also starts without text, as on screen.
            texts: self.overlay,
            guides: false,
            identity: false,
            confirmed: false,
            error: String::new(),
            picking: None,
            size: Size::last(),
            pixels: [edge(false), edge(true)],
            most: self.presenter.as_ref().map_or(4096, |p| p.longest_edge()),
            source: "Main window",
            scopes: [
                format!("Active pane ({})", self.active + 1),
                if shown > 1 {
                    format!("Whole view ({shown} panes)")
                } else {
                    String::new()
                },
            ],
            has_measures: true,
            has_guides: false,
            identity_text: String::new(),
            roots: self.source_roots(),
            shell: self.shell.clone(),
            owner: self.owner_handle(),
            lock: self.lock(),
        });
        self.dialog = Some(Dialog::Export);
    }

    /// Frames of the panes to save (physical pixels).
    fn save_frames(&self, wide: bool) -> Vec<crate::view::Rect> {
        (0..self.panes.len())
            .filter(|&i| self.visible(i) && (wide || i == self.active))
            .map(|i| self.panes[i].frame)
            .collect()
    }

    /// One export at a time (C++ `writing`): an image being read back or a file being written.
    pub(crate) fn export_busy(&self) -> bool {
        self.export_job.is_some() || self.png_shot.is_some() || self.png_pending.is_some()
    }

    /// Open source roots (the target must not be inside them).
    fn source_roots(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .tabs
            .iter()
            .flat_map(|t| t.study.parts())
            .flat_map(|p| p.roots.iter().map(|r| r.path.clone()))
            .collect();
        out.extend(self.scan_roots.iter().map(|r| r.path.clone()));
        out
    }

    pub(super) fn export_pick(&mut self) {
        if let Some(f) = &mut self.export_form {
            f.pick();
        }
    }

    /// Every frame: folder picker result, lock check, job result.
    pub(super) fn poll_export(&mut self) {
        let lock = self.lock();
        if let Some(f) = &mut self.export_form {
            f.poll_pick();
            // The source changed (tab, series, frame): the locked image no longer exists; it never
            // moves silently to another study.
            if f.kind == ExportKind::Png && f.lock != lock && self.dialog == Some(Dialog::Export) {
                f.changed(&lock.panes);
                f.lock = lock.clone();
            }
            if f.kind == ExportKind::Dicom && (f.lock.study, f.lock.part) != (lock.study, lock.part)
            {
                self.export_form = None;
                if self.dialog == Some(Dialog::Export) {
                    self.dialog = None;
                }
                self.notice = "The study changed; the DICOM export was cancelled.".into();
            }
        }
        if self.export_busy() {
            self.redraw();
        }
    }

    /// Every event round (even with the main window minimised): export requests of auxiliary
    /// windows, the GPU read-back and the writer's result. While work is in progress, returns the
    /// next wake-up.
    pub(super) fn save_service(&mut self) -> Option<Instant> {
        self.aux_saves();
        if let Some(shot) = self.png_shot.take() {
            match (*shot).step() {
                Step::Wait(s) => self.png_shot = Some(s),
                Step::Writing(job) => self.export_job = Some(job),
                Step::Failed(origin, why) => {
                    self.export_done += 1;
                    self.save_note(origin, format!("Save failed: {why}."));
                }
            }
        }
        if let Some(job) = &self.export_job {
            let done = match job.rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("the writer stopped unexpectedly".into()))
                }
            };
            if let Some(r) = done {
                let (kind, origin) = (job.kind, job.origin);
                self.export_job = None;
                self.export_done += 1;
                self.save_note(
                    origin,
                    match (kind, r) {
                        (ExportKind::Png, Ok(m)) => format!("Image saved: {m}"),
                        (ExportKind::Dicom, Ok(m)) => format!("DICOM export finished: {m}"),
                        (ExportKind::Png, Err(e)) => format!("Save failed: {e}"),
                        (ExportKind::Dicom, Err(e)) => format!("Export failed: {e}"),
                    },
                );
            }
        }
        let form = |s: &saving::Saver| {
            s.form.as_ref().is_some_and(|f| f.picking.is_some())
                || s.asked.is_some()
                || s.pending.is_some()
                || s.shot.is_some()
        };
        let waiting = !(self.mpr.shots.is_empty()
            && self.slab.shots.is_empty()
            && self.cinematic.shots.is_empty()
            && self.vessel.shots.is_empty()
            && self.volumetry.shots.is_empty()
            && self.endo.shots.is_empty())
            || self.mpr.window.as_ref().is_some_and(|w| form(&w.save))
            || self.slab.window.as_ref().is_some_and(|w| form(&w.save))
            || self
                .cinematic
                .window
                .as_ref()
                .is_some_and(|w| form(&w.save))
            || self.vessel.window.as_ref().is_some_and(|w| form(&w.save))
            || self
                .volumetry
                .window
                .as_ref()
                .is_some_and(|w| form(&w.save))
            || self.endo.window.as_ref().is_some_and(|w| form(&w.save))
            || self
                .export_form
                .as_ref()
                .is_some_and(|f| f.picking.is_some());
        (self.export_busy() || waiting).then(|| Instant::now() + Duration::from_millis(15))
    }

    /// The result is shown both in the main window and in the window that requested the export.
    fn save_note(&mut self, origin: Origin, text: String) {
        match origin {
            Origin::Mpr => {
                if let Some(w) = self.mpr.window.as_mut() {
                    w.say(text.clone());
                }
            }
            Origin::Slab => {
                if let Some(w) = self.slab.window.as_mut() {
                    w.save.note = text.clone();
                    w.window.request_redraw();
                }
            }
            Origin::Cinematic => {
                if let Some(w) = self.cinematic.window.as_mut() {
                    w.save.note = text.clone();
                    w.redraw();
                }
            }
            Origin::Vessel => {
                if let Some(w) = self.vessel.window.as_mut() {
                    w.save.note = text.clone();
                    w.redraw();
                }
            }
            Origin::Volumetry => {
                if let Some(w) = self.volumetry.window.as_mut() {
                    w.save.note = text.clone();
                    w.redraw();
                }
            }
            Origin::Endo => {
                if let Some(w) = self.endo.window.as_mut() {
                    w.save.note = text.clone();
                    w.redraw();
                }
            }
            Origin::Main => {}
        }
        self.notice = text;
        self.redraw();
    }

    fn aux_saves(&mut self) {
        for save in [
            self.mpr.window.as_mut().map(|w| &mut w.save),
            self.slab.window.as_mut().map(|w| &mut w.save),
            self.cinematic.window.as_mut().map(|w| &mut w.save),
            self.vessel.window.as_mut().map(|w| &mut w.save),
            self.volumetry.window.as_mut().map(|w| &mut w.save),
            self.endo.window.as_mut().map(|w| &mut w.save),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(folder) = save.folder.take() {
                self.save_folder[0] = Some(folder);
            }
        }
        // An export that has started completes even if the window closes: reading and writing
        // continue here.
        let lost = [
            self.mpr.lost_save.take(),
            self.slab.lost_save.take(),
            self.cinematic.lost_save.take(),
            self.vessel.lost_save.take(),
            self.volumetry.lost_save.take(),
            self.endo.lost_save.take(),
        ];
        for why in lost.into_iter().flatten() {
            self.export_done += 1;
            self.save_note(Origin::Main, format!("Save failed: {why}."));
        }
        if !self.export_busy() {
            let closed = (self.mpr.shots.pop())
                .or_else(|| self.slab.shots.pop())
                .or_else(|| self.cinematic.shots.pop())
                .or_else(|| self.vessel.shots.pop())
                .or_else(|| self.volumetry.shots.pop())
                .or_else(|| self.endo.shots.pop());
            self.png_shot = (closed.map(Box::new))
                .or_else(|| self.mpr.window.as_mut().and_then(|w| w.save.shot.take()))
                .or_else(|| self.slab.window.as_mut().and_then(|w| w.save.shot.take()))
                .or_else(|| {
                    self.cinematic
                        .window
                        .as_mut()
                        .and_then(|w| w.save.shot.take())
                })
                .or_else(|| self.vessel.window.as_mut().and_then(|w| w.save.shot.take()))
                .or_else(|| {
                    self.volumetry
                        .window
                        .as_mut()
                        .and_then(|w| w.save.shot.take())
                })
                .or_else(|| self.endo.window.as_mut().and_then(|w| w.save.shot.take()));
        }
        let busy = self.export_busy();
        for origin in [
            Origin::Mpr,
            Origin::Slab,
            Origin::Cinematic,
            Origin::Vessel,
            Origin::Volumetry,
            Origin::Endo,
        ] {
            let (save, view, series, handle) = match origin {
                Origin::Mpr => match self.mpr.window.as_mut() {
                    Some(w) => {
                        let view = w.save.asked.and_then(|_| w.save_view());
                        (
                            &mut w.save,
                            view,
                            w.series.clone(),
                            super::owner_of(&w.window),
                        )
                    }
                    None => continue,
                },
                Origin::Vessel => match self.vessel.window.as_mut() {
                    Some(w) => {
                        let view = w.save.asked.and_then(|_| w.save_view());
                        (
                            &mut w.save,
                            view,
                            w.series.clone(),
                            super::owner_of(&w.window),
                        )
                    }
                    None => continue,
                },
                Origin::Volumetry => match self.volumetry.window.as_mut() {
                    Some(w) => {
                        let view = w.save.asked.and_then(|_| w.save_view());
                        (
                            &mut w.save,
                            view,
                            w.series.clone(),
                            super::owner_of(&w.window),
                        )
                    }
                    None => continue,
                },
                Origin::Endo => match self.endo.window.as_mut() {
                    Some(w) => {
                        let view = w.save.asked.and_then(|_| w.save_view());
                        (
                            &mut w.save,
                            view,
                            w.series.clone(),
                            super::owner_of(&w.window),
                        )
                    }
                    None => continue,
                },
                Origin::Cinematic => match self.cinematic.window.as_mut() {
                    Some(w) => {
                        let view = w.save.asked.and_then(|_| w.save_view());
                        (
                            &mut w.save,
                            view,
                            w.series.clone(),
                            super::owner_of(&w.window),
                        )
                    }
                    None => continue,
                },
                _ => match self.slab.window.as_mut() {
                    Some(w) => {
                        let view = w.save.asked.and_then(|_| w.save_view());
                        (
                            &mut w.save,
                            view,
                            w.series.clone(),
                            super::owner_of(&w.window),
                        )
                    }
                    None => continue,
                },
            };
            let Some(asked) = save.asked else { continue };
            if save.form.is_some() || save.pending.is_some() {
                save.asked = None;
                continue;
            }
            if busy {
                save.asked = None;
                self.save_note(
                    origin,
                    "The previous save or export has not finished yet.".into(),
                );
                continue;
            }
            let Some(view) = view else {
                if asked.elapsed() > saving::SETTLE_LIMIT {
                    save.asked = None;
                    self.save_note(
                        origin,
                        "The image is not ready yet; try again when the computation has finished."
                            .into(),
                    );
                }
                continue;
            };
            save.asked = None;
            let form = ExportForm {
                kind: ExportKind::Png,
                folder: self.save_folder[0].clone(),
                name: export::neutral_name("LeanDicom"),
                wide: !view.scopes[1].is_empty(),
                measures: view.measures,
                orientation: true,
                texts: true,
                guides: view.guides == Some(true),
                identity: false,
                confirmed: false,
                error: String::new(),
                picking: None,
                size: Size::last(),
                pixels: view.pixels,
                most: view.most,
                source: view.source,
                scopes: view.scopes,
                has_measures: view.measures,
                has_guides: view.guides.is_some(),
                identity_text: self.aux_identity(&series),
                roots: self.source_roots(),
                shell: self.shell.clone(),
                owner: handle,
                lock: Lock {
                    study: 0,
                    part: None,
                    panes: view.lock,
                },
            };
            match origin {
                Origin::Mpr => {
                    if let Some(w) = self.mpr.window.as_mut() {
                        w.release();
                        w.save.form = Some(form);
                        w.ask();
                    }
                }
                Origin::Vessel => {
                    if let Some(w) = self.vessel.window.as_mut() {
                        w.release();
                        w.save.form = Some(form);
                        w.redraw();
                    }
                }
                Origin::Volumetry => {
                    if let Some(w) = self.volumetry.window.as_mut() {
                        w.release();
                        w.save.form = Some(form);
                        w.redraw();
                    }
                }
                Origin::Endo => {
                    if let Some(w) = self.endo.window.as_mut() {
                        w.release();
                        w.save.form = Some(form);
                        w.redraw();
                    }
                }
                Origin::Cinematic => {
                    if let Some(w) = self.cinematic.window.as_mut() {
                        w.release();
                        w.save.form = Some(form);
                        w.redraw();
                    }
                }
                _ => {
                    if let Some(w) = self.slab.window.as_mut() {
                        w.release();
                        w.save.form = Some(form);
                        w.window.request_redraw();
                    }
                }
            }
        }
    }

    /// Patient and series lines for the series of an auxiliary window (drawn only with consent).
    fn aux_identity(&self, series: &lean_series_volume::SeriesRef) -> String {
        let part = self.tabs.iter().flat_map(|t| t.study.parts()).find(|p| {
            p.study()
                .stacks
                .iter()
                .any(|s| s.volume.as_ref() == Some(series))
        });
        let Some(part) = part else {
            return String::new();
        };
        let record = part.study();
        let [name, number, birth] = crate::info::strip(&record.demographics, crate::info::today());
        let label = record
            .stacks
            .iter()
            .find(|s| s.volume.as_ref() == Some(series))
            .map_or(String::new(), |s| s.label.clone());
        let when = crate::info::when(record.date.as_deref(), None, record.time.as_deref());
        [name, number, birth, when, label]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The dialog's "Save" button: validates; a PNG is captured on the next paint, a DICOM export
    /// is handed to the worker.
    pub(super) fn export_save(&mut self) {
        let (lock, busy) = (self.lock(), self.export_busy());
        let Some(f) = &mut self.export_form else {
            return;
        };
        let Some((dir, name)) = f.check() else {
            return;
        };
        // Another window's export may have started while the dialog was open: the export in
        // progress is not dropped.
        if busy {
            f.error =
                "The previous save or export has not finished yet; try again when it is done."
                    .into();
            return;
        }
        if f.kind == ExportKind::Png && f.lock != lock {
            f.error = "The image changed; the export was cancelled. Try again.".into();
            return;
        }
        // The folder is remembered for the session; it is not written to the preferences file.
        self.save_folder[usize::from(f.kind == ExportKind::Dicom)] = f.folder.clone();
        match f.kind {
            ExportKind::Png => {
                f.size.remember();
                self.png_pending = Some(Pending {
                    layers: f.layers(),
                    wide: f.wide,
                    size: f.size,
                    dir,
                    name,
                    lock,
                });
                self.export_form = None;
                self.dialog = None;
                self.redraw();
            }
            ExportKind::Dicom => {
                let wide = f.wide;
                self.export_form = None;
                self.dialog = None;
                self.start_dicom(dir, name, wide);
            }
        }
    }

    pub(super) fn export_cancel_job(&mut self) {
        if let Some(job) = &self.export_job {
            job.progress.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// The validated source list for a DICOM copy: only the study or the series of the active pane.
    /// Other studies of the patient are not included.
    pub(crate) fn dicom_sources(&self, series_only: bool) -> Vec<Source> {
        let Some(part) = self.active_part() else {
            return Vec::new();
        };
        let own = part.slots();
        let wanted = self
            .pane()
            .assigned
            .then(|| self.pane().series)
            .filter(|s| own.contains(s))
            .map(|s| s - own.start);
        if series_only && wanted.is_none() {
            return Vec::new();
        }
        sources_of(&part.study().stacks, wanted.filter(|_| series_only))
    }

    fn start_dicom(&mut self, dir: PathBuf, name: String, series_only: bool) {
        let sources = self.dicom_sources(series_only);
        if sources.is_empty() {
            self.notice = "There are no DICOM files to export.".into();
            return;
        }
        let total = sources.len() as u64;
        self.export_job = ExportJob::spawn(
            ExportKind::Dicom,
            Origin::Main,
            total,
            "dicom-kayit",
            move |p| match export::copy_sources(&dir, &name, &sources, p) {
                Ok(Copied::Done { files, bytes }) => Ok(format!(
                    "{files} files, {:.1} MB",
                    bytes as f64 / 1_048_576.0
                )),
                Ok(Copied::Cancelled) => Err("cancelled; no partial file was left behind".into()),
                Err(e) => Err(e),
            },
        );
        if self.export_job.is_none() {
            self.notice = "The export could not be started.".into();
        }
    }

    /// The pending PNG: built from the allow-listed layers and drawn at the target size. Reading
    /// and writing continue in `save_service` without the UI waiting.
    pub(super) fn run_png_export(&mut self) {
        let Some(save) = self.png_pending.take() else {
            return;
        };
        self.export_layers = Some(save.layers);
        let pass = self.run_pass();
        self.export_layers = None;
        // The normal interface is rebuilt on the next frame.
        self.redraw();
        let quads = self.quads();
        let frames = self.save_frames(save.wide);
        let changed = self.lock() != save.lock;
        let (Some((shapes, textures, points)), Some(p)) = (pass, self.presenter.as_mut()) else {
            self.notice = "Save failed: the interface is not ready.".into();
            return;
        };
        p.take_textures(textures);
        // If the image changed during drawing (a late result), nothing is saved.
        let shot = if changed {
            Err(saving::CHANGED.to_string())
        } else {
            saving::scene(&self.ctx, shapes, points, &quads, &frames, save.size)
                .ok_or("the image area is empty".to_string())
                .and_then(|(scene, size)| {
                    let kept = scene.frames.clone();
                    Ok(Shot::new(p.shoot(scene, size)?, kept, save, Origin::Main))
                })
        };
        match shot {
            Ok(s) => self.png_shot = Some(Box::new(s)),
            Err(e) => {
                self.export_done += 1;
                self.notice = format!("Save failed: {e}.");
            }
        }
    }
}

/// Source list: in stack order, and in file order within each stack; the same file (a single
/// multi-frame SOP) once.
/// Target names are neutral: `S{stack}/I{n}.dcm` (sources with the same name in different folders
/// do not collide).
pub(crate) fn sources_of(
    stacks: &[Arc<crate::catalog::Stack>],
    only: Option<usize>,
) -> Vec<Source> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    // An object of many frames is exported whole, also when its parts are several files and the
    // chosen group lies in one of them.
    let object = |k: usize| {
        let s = stacks.get(k)?;
        let many = s.slices.iter().any(|s| s.key.frame > 0);
        s.group.as_ref().filter(|_| many).map(|g| g.object)
    };
    for (k, stack) in stacks.iter().enumerate() {
        if only.is_some_and(|o| o != k && (object(o).is_none() || object(o) != object(k))) {
            continue;
        }
        let mut n = 0;
        for s in &stack.slices {
            if !seen.insert(s.key.path.clone()) {
                continue;
            }
            n += 1;
            out.push(Source {
                path: s.key.path.clone(),
                revision: s.key.revision,
                relative: PathBuf::from(format!("S{:03}", k + 1)).join(format!("I{n:05}.dcm")),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// A single multi-frame source is copied once, not once per frame; a series selection covers
    /// only that stack.
    #[test]
    fn multiframe_source_is_listed_once() {
        let dir = crate::fixture::mf().expect("fixture");
        let token = lean_index::CancellationToken::new();
        let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        let stacks = &c.studies[0].stacks;
        let all = super::sources_of(stacks, None);
        let files: std::collections::HashSet<_> = stacks
            .iter()
            .flat_map(|s| s.slices.iter().map(|x| x.key.path.clone()))
            .collect();
        assert_eq!(all.len(), files.len());
        let clip = stacks
            .iter()
            .position(|s| s.clip && s.slices.len() == 9)
            .unwrap();
        let one = super::sources_of(stacks, Some(clip));
        assert_eq!(one.len(), 1);
        assert_eq!(
            one[0].relative,
            std::path::Path::new(&format!("S{:03}", clip + 1)).join("I00001.dcm")
        );
    }
}
