//! The part of saving a view as PNG that is shared by the three windows (main, MPR, 3D / MIP /
//! MinIP).
//!
//! - Size: screen pixels or a long edge of 1024 / 2048 / 4096 (the options of C++
//!   `ImageExport::saveView`). Aspect ratio and framing are the same as on screen.
//! - The image is sampled from its source at the target size, and text and drawings are laid out
//!   again at the target scale (`Presenter::shoot`); a 3D scene is computed again at the target
//!   size. A screenshot is never enlarged.
//! - Memory is reserved first; the GPU read-back and the file write do not make the UI wait, and
//!   the time is bounded.
//! - Identity text is off by default and is confirmed separately for every save; it is not
//!   remembered.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use egui::{Id, Ui};

use crate::app::{ExportForm, ExportJob, ExportKind, ExportLayers, Lock};
use crate::export::{self, Progress};
use crate::gpu::{Grab, ImageQuad, Scene};
use crate::shell::Pick;
use crate::theme::{self, M, P};
use crate::view::Rect;

/// Upper limit for reading the image back from the GPU.
const READ_LIMIT: Duration = Duration::from_secs(20);
/// The time allowed for the image to reach its final state once a save is requested.
pub const SETTLE_LIMIT: Duration = Duration::from_secs(6);

/// Long edge of the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Screen,
    Edge(u32),
}

pub const SIZES: [Size; 4] = [
    Size::Screen,
    Size::Edge(1024),
    Size::Edge(2048),
    Size::Edge(4096),
];

/// The last selected size (for the session, shared by the three windows). The first value is the
/// same as C++: 2048.
static LAST: AtomicU8 = AtomicU8::new(2);

impl Size {
    pub fn last() -> Self {
        SIZES[usize::from(LAST.load(Ordering::Relaxed)).min(SIZES.len() - 1)]
    }
    pub fn remember(self) {
        if let Some(i) = SIZES.iter().position(|s| *s == self) {
            LAST.store(i as u8, Ordering::Relaxed);
        }
    }
    /// Output size and scale for an on-screen area of `w`×`h` pixels.
    pub fn target(self, w: f64, h: f64) -> ((u32, u32), f64) {
        let scale = match self {
            Self::Screen => 1.0,
            Self::Edge(edge) => f64::from(edge) / w.max(h).max(1.0),
        };
        let px = |v: f64| (v * scale).round().max(1.0) as u32;
        ((px(w), px(h)), scale)
    }
}

/// Bounding box of the areas (physical pixels).
pub fn bounds(frames: &[Rect]) -> Option<Rect> {
    let x0 = frames.iter().map(|f| f.x).reduce(f64::min)?;
    let y0 = frames.iter().map(|f| f.y).reduce(f64::min)?;
    let x1 = frames.iter().map(|f| f.x + f.w).reduce(f64::max)?;
    let y1 = frames.iter().map(|f| f.y + f.h).reduce(f64::max)?;
    // Snapped to whole pixels: at screen size the image is not resampled.
    let (x0, y0) = (x0.round(), y0.round());
    (x1 - x0 >= 1.0 && y1 - y0 >= 1.0).then(|| Rect {
        x: x0,
        y: y0,
        w: (x1 - x0).round(),
        h: (y1 - y0).round(),
    })
}

/// Carries the window's draw list over to the target size.
pub fn scene(
    ctx: &egui::Context,
    shapes: Vec<egui::epaint::ClippedShape>,
    points: f32,
    quads: &[(u64, ImageQuad)],
    frames: &[Rect],
    size: Size,
) -> Option<(Scene, (u32, u32))> {
    let all = bounds(frames)?;
    let (target, scale) = size.target(all.w, all.h);
    let to = |r: Rect| Rect {
        x: (r.x - all.x) * scale,
        y: (r.y - all.y) * scale,
        w: r.w * scale,
        h: r.h * scale,
    };
    Some((
        Scene {
            shapes,
            fonts: ctx.fonts(|f| f.definitions().clone()),
            points: points * scale as f32,
            origin: egui::vec2(all.x as f32, all.y as f32) / points,
            quads: quads
                .iter()
                .map(|&(id, q)| {
                    let q = ImageQuad {
                        rect: to(q.rect),
                        clip: to(q.clip),
                        ..q
                    };
                    (id, q)
                })
                .collect(),
            frames: frames.iter().map(|f| to(*f)).collect(),
        },
        target,
    ))
}

/// The window that requested the save: the result text goes there too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Main,
    Mpr,
    Slab,
    Cinematic,
    Vessel,
    Volumetry,
    Endo,
}

/// A save confirmed in the dialog; it is captured at the window's next draw.
pub struct Pending {
    pub layers: ExportLayers,
    pub wide: bool,
    pub size: Size,
    pub dir: PathBuf,
    pub name: String,
    /// The confirmed image; if another one has arrived at draw time, nothing is saved.
    pub lock: Lock,
}

/// The image being read back from the GPU.
pub struct Shot {
    grab: Grab,
    frames: Vec<Rect>,
    dir: PathBuf,
    name: String,
    origin: Origin,
    since: Instant,
}

pub enum Step {
    Wait(Box<Shot>),
    Failed(Origin, String),
    Writing(ExportJob),
}

impl Shot {
    pub fn new(grab: Grab, frames: Vec<Rect>, save: Pending, origin: Origin) -> Self {
        Self {
            grab,
            frames,
            dir: save.dir,
            name: save.name,
            origin,
            since: Instant::now(),
        }
    }

    /// Does not wait. When the read finishes it starts the worker that writes the file.
    pub fn step(self) -> Step {
        match self.grab.ready() {
            None if self.since.elapsed() > READ_LIMIT => Step::Failed(
                self.origin,
                "the graphics card did not respond in time".into(),
            ),
            None => Step::Wait(Box::new(self)),
            Some(false) => Step::Failed(
                self.origin,
                "the image could not be read from the \
                                                      graphics card"
                    .into(),
            ),
            Some(true) => {
                let origin = self.origin;
                match ExportJob::spawn(ExportKind::Png, origin, 1, "png-kayit", move |progress| {
                    self.write(progress)
                }) {
                    Some(job) => Step::Writing(job),
                    None => Step::Failed(origin, "the save could not be started".into()),
                }
            }
        }
    }

    fn write(self, progress: &Arc<Progress>) -> Result<String, String> {
        let (w, h) = self.grab.size;
        let rgb = self.grab.rgb(&self.frames)?;
        let cancelled = || "cancelled; no file was written".to_string();
        let bytes = export::png_rgb(w, h, rgb, &progress.cancel).ok_or_else(cancelled)?;
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        export::publish_file(&self.dir, &self.name, &bytes)?;
        Ok(format!("{} ({w}×{h} pixels)", self.name))
    }
}

/// Save state of an auxiliary window (MPR, 3D / MIP / MinIP). The dialog opens in its own window;
/// file writing is in the single queue of the main application.
#[derive(Default)]
pub struct Saver {
    /// A save was requested; the dialog opens once the image has reached its final state.
    pub asked: Option<Instant>,
    pub form: Option<ExportForm>,
    pub pending: Option<(Pending, String)>,
    pub shot: Option<Box<Shot>>,
    /// The layers to draw in the capture pass and (if confirmed) the identity rows.
    pub layers: Option<(ExportLayers, String)>,
    /// In the capture pass: the output pixels of one logical point (the "mm/px" text refers to the
    /// output).
    pub scale: f64,
    pub note: String,
    /// The last confirmed target folder; remembered for the session and shared by the three
    /// windows.
    pub folder: Option<String>,
}

/// The view an auxiliary window reports for saving.
pub struct View {
    pub source: &'static str,
    /// Active plane / whole view; the second is empty for a single view.
    pub scopes: [String; 2],
    pub pixels: [(f64, f64); 2],
    pub lock: Vec<(u64, u64)>,
    /// Are the guide lines on (`None`: this window has none).
    pub guides: Option<bool>,
    pub measures: bool,
    pub most: u32,
}

/// The image changed between "Save" and the draw.
pub const CHANGED: &str = "the image changed; try again";

impl Saver {
    /// While a dialog or a pending save exists, the window's own input is off.
    pub fn modal(&self) -> bool {
        self.form.is_some() || self.pending.is_some()
    }

    /// "Save": if target, name and confirmations are valid, the save happens at the next draw.
    pub fn accept(&mut self) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Some((dir, name)) = form.check() else {
            return;
        };
        form.size.remember();
        self.folder = form.folder.clone();
        let layers = form.layers();
        let identity = if layers.identity {
            form.identity_text.clone()
        } else {
            String::new()
        };
        self.pending = Some((
            Pending {
                layers,
                wide: form.wide,
                size: form.size,
                dir,
                name,
                lock: form.lock().clone(),
            },
            identity,
        ));
        self.form = None;
    }

    /// Draws the dialog and applies its result. `lock`: identity of the current image.
    pub fn dialog(&mut self, ctx: &egui::Context, lock: &[(u64, u64)]) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        form.poll_pick();
        if form.panes() != lock {
            form.changed(lock);
        }
        let mut done = None;
        egui::Modal::new(Id::unique("export")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            png_options(ui, form);
            done = target_rows(ui, form);
        });
        match done {
            Some(Done::Pick) => form.pick(),
            Some(Done::Save) => self.accept(),
            Some(Done::Cancel) => self.form = None,
            None => {}
        }
        if self.form.is_some() || self.pending.is_some() {
            // The folder picker's answer and a pending save must be processed without input too.
            ctx.request_repaint_after(Duration::from_millis(if self.pending.is_some() {
                0
            } else {
                60
            }));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    Pick,
    Save,
    Cancel,
}

/// PNG options: which window, which scope, how many pixels, which text.
pub fn png_options(ui: &mut Ui, f: &mut ExportForm) {
    let head = |ui: &mut Ui, text: &str| {
        ui.add_space(M.space[1]);
        ui.label(egui::RichText::new(text).color(P.text_secondary));
    };
    let small = |text: &str| {
        egui::Label::new(egui::RichText::new(text).size(M.font_small).color(P.muted)).wrap()
    };
    theme::dialog_title(ui, "Save View as PNG");
    ui.label(egui::RichText::new(format!("Source: {}", f.source)).color(P.text));
    head(ui, "Scope");
    let scopes = f.scopes.clone();
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(&mut f.wide, false, scopes[0].as_str());
        if !scopes[1].is_empty() {
            ui.radio_value(&mut f.wide, true, scopes[1].as_str());
        }
    });
    head(ui, "Size (long edge)");
    let (w, h) = f.pixels[usize::from(f.wide)];
    ui.horizontal_wrapped(|ui| {
        for size in SIZES {
            let text = match size {
                Size::Screen => "Screen".to_string(),
                Size::Edge(e) => e.to_string(),
            };
            let ((tw, th), _) = size.target(w, h);
            let able = tw.max(th) <= f.most;
            let r = ui.add_enabled(able, egui::RadioButton::new(f.size == size, text));
            let r = r.on_disabled_hover_text(format!(
                "This graphics card can draw a long edge of at most {} pixels",
                f.most
            ));
            if r.clicked() {
                f.size = size;
            }
        }
    });
    let ((tw, th), scale) = f.size.target(w, h);
    ui.label(
        egui::RichText::new(format!("Output: {tw} × {th} pixels, lossless PNG")).color(P.text),
    );
    ui.add(small(if scale > 1.0 {
        "Redrawn from the source at this size; the screen is not enlarged. A larger size adds no \
         new anatomical detail."
    } else {
        "Framing, W/L, zoom, rotation and flip are as on screen."
    }));
    head(ui, "Text and Drawings");
    if f.has_measures {
        ui.checkbox(&mut f.measures, "Measurements and drawings");
    }
    ui.checkbox(&mut f.orientation, "Orientation letters");
    if f.has_guides {
        ui.checkbox(&mut f.guides, "Guide lines");
    }
    ui.checkbox(&mut f.texts, "Slice, W/L and scale text");
    ui.checkbox(
        &mut f.identity,
        "Patient and series information (name, ID, birth date, date, series name)",
    );
    if f.identity {
        ui.checkbox(
            &mut f.confirmed,
            egui::RichText::new(
                "I confirm that an image containing identifying information will \
                                 be created (not remembered)",
            )
            .color(P.warning),
        );
    }
    ui.add(small(
        "Accuracy warnings and the MIRRORED mark are always drawn.",
    ));
    // A plain statement that gives no false assurance; confirmation and checks are the same.
    ui.add(
        egui::Label::new(
            egui::RichText::new(
                "! Text burned into the image pixels (for example ultrasound or scanned film) \
                 stays in the PNG: this export is not de-identification.",
            )
            .color(P.text_secondary)
            .size(M.font_small),
        )
        .wrap(),
    );
}

/// Target folder, name, error and buttons (shared by PNG and DICOM).
pub fn target_rows(ui: &mut Ui, f: &mut ExportForm) -> Option<Done> {
    let mut done = None;
    ui.add_space(M.space[2]);
    // Target and name are in the same label column; "Choose Folder…" is next to the target.
    let label = |ui: &mut Ui, text: &str| {
        ui.add_sized(
            [84.0, 24.0],
            egui::Label::new(egui::RichText::new(text).color(P.text_secondary))
                .halign(egui::Align::Min),
        );
    };
    ui.horizontal(|ui| {
        label(ui, "Target folder");
        if ui
            .add_enabled(f.picking.is_none(), egui::Button::new("Choose Folder…"))
            .clicked()
        {
            done = Some(Done::Pick);
        }
        let (text, color) = match (&f.folder, &f.picking) {
            (_, Some(_)) => ("choosing…".to_string(), P.muted),
            (Some(p), None) => (p.clone(), P.text),
            (None, None) => ("not selected".to_string(), P.muted),
        };
        ui.add(egui::Label::new(egui::RichText::new(text.as_str()).color(color)).truncate())
            .on_hover_text(text);
    });
    ui.horizontal(|ui| {
        label(
            ui,
            if f.kind == ExportKind::Png {
                "File name"
            } else {
                "Folder name"
            },
        );
        ui.add(egui::TextEdit::singleline(&mut f.name).desired_width(260.0));
    });
    if !f.error.is_empty() {
        ui.label(egui::RichText::new(f.error.as_str()).color(P.warning));
    }
    let ready = f.folder.is_some()
        && f.picking.is_none()
        && match f.kind {
            ExportKind::Png => !f.identity || f.confirmed,
            ExportKind::Dicom => f.confirmed,
        };
    // Why Save is disabled: the missing step is stated explicitly.
    let missing = if f.folder.is_none() {
        "Choose a target folder."
    } else if !ready && f.picking.is_none() {
        "To save, tick the confirmation box above."
    } else {
        ""
    };
    theme::dialog_footer(ui, |ui| {
        let save = ui.add_enabled(ready, theme::primary("Save"));
        let save = if ready || missing.is_empty() {
            save
        } else {
            save.on_disabled_hover_text(missing)
        };
        if save.clicked() {
            done = Some(Done::Save);
        }
        if ui
            .add(theme::secondary("Cancel"))
            .on_hover_text("Cancel · Esc")
            .clicked()
        {
            done = Some(Done::Cancel);
        }
        if !missing.is_empty() {
            ui.label(
                egui::RichText::new(missing)
                    .size(M.font_small)
                    .color(P.muted),
            );
        }
    });
    done
}

/// The folder picker's answer.
pub fn picked(form: &mut ExportForm, pick: Pick) {
    match pick {
        Pick::Chosen(p) => {
            form.folder = Some(p);
            form.error.clear();
        }
        Pick::Cancelled => {}
        Pick::Failed(e) => form.error = e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_keep_the_aspect_and_the_long_edge() {
        assert_eq!(
            Size::Screen.target(1200.0, 700.0),
            ((1200, 700), 1.0),
            "screen size unchanged"
        );
        for edge in [1024, 2048, 4096] {
            let ((w, h), s) = Size::Edge(edge).target(1200.0, 700.0);
            assert_eq!((w, h), (edge, (700.0 * s).round() as u32));
            let ((w, h), _) = Size::Edge(edge).target(333.0, 777.0);
            assert_eq!(h, edge);
            assert!((f64::from(w) / f64::from(h) - 333.0 / 777.0).abs() < 1e-3);
        }
    }

    #[test]
    fn bounds_cover_the_frames_and_reject_nothing() {
        let r = |x: f64, y: f64, w: f64, h: f64| Rect { x, y, w, h };
        assert!(bounds(&[]).is_none());
        assert!(bounds(&[r(5.0, 5.0, 0.0, 0.0)]).is_none());
        let b = bounds(&[r(10.0, 20.0, 30.0, 40.0), r(44.0, 20.0, 30.0, 40.0)]).unwrap();
        assert_eq!((b.x, b.y, b.w, b.h), (10.0, 20.0, 64.0, 40.0));
    }
}
