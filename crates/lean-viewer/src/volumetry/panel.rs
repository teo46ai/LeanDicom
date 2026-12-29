//! The bars and panels around the views. They read the state and answer with commands; nothing is
//! changed here.

use egui::{Color32, Panel, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use lean_volumetry::doc::{Id, Mode, Origin, Overlap, Segment};
use lean_volumetry::mask::Mask;

use super::files::{Do, Kind, What};
use super::ops::{Inside, Op, Scope, Together};
use super::state::{Context, Facts, LineChange, Method, Options, Pick, RADIUS, State, Tool};
use super::views::{Layout, View};
use super::{NAME, VolumetryWindow};
use crate::icons::{self, Icon};
use crate::presets::PresetRef;
use crate::slab::paint::{note, warn};
use crate::slab::state::SeriesKind;
use crate::theme::{self, M, P};

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Close,
    /// The present view as a picture.
    Picture,
    Left,
    Right,
    Layout(Layout),
    Put(View, View),
    Big(View),
    Tool(Tool),
    Options(Box<Options>),
    Undo,
    Redo,
    Fit,
    Preset(PresetRef),
    Window(f64, f64),
    ResetWindow,
    Invert,
    Add,
    Select(Id),
    Name(Id, String),
    Group(Id, String),
    Color(Id, [u8; 3]),
    Opacity(Id, f32),
    Visible(Id, bool),
    Lock(Id, bool),
    Delete(Id),
    Copy(Id),
    Shift(Id, i32),
    Merge(Id, Id),
    AcceptSlices,
    Command(Op),
    With(Id, Together),
    Apply,
    Cancel,
    Lines(LineChange),
    Carry(i64),
    ClearSeeds,
    CloseLine,
    ShowSegment,
    Context(Context),
    Clip(usize, i8),
    Outline,
    Wire,
    Camera(lean_volume::dvr::View),
    Orbit(f64, f64),
    Point(lean_volume::orbit::Angles),
    Go([usize; 3]),
    Change,
    Keep,
    File(Do),
    /// The fields of the dialog for writing.
    Fill(Kind, What, String, bool),
    /// This segment is that one of another examination.
    Pair(Id, String, Option<Id>),
    Unvisit(String),
}

/// Groups of tools that share a button on the bar.
const CONTOURS: [Tool; 8] = [
    Tool::Freehand,
    Tool::Polygon,
    Tool::Spline,
    Tool::Wire,
    Tool::Circle,
    Tool::Ellipse,
    Tool::Rectangle,
    Tool::Points,
];
const FILLS: [Tool; 2] = [Tool::Bucket, Tool::SmartFill];
const BRUSHES: [Tool; 2] = [Tool::Brush, Tool::Restore];
const CUTS: [Tool; 2] = [Tool::Scissors, Tool::Part];

fn group(t: Tool) -> &'static [Tool] {
    [&CONTOURS[..], &FILLS, &BRUSHES, &CUTS]
        .into_iter()
        .find(|g| g.contains(&t))
        .unwrap_or(&[])
}

pub(super) fn place_id(name: &str) -> egui::Id {
    egui::Id::unique(("volumetry-button", name))
}

/// Where a button is, for the tests of the window.
pub(super) fn placed(ui: &Ui, name: &str, r: &egui::Response) {
    let at = r.rect.center();
    ui.ctx().data_mut(|d| d.insert_temp(place_id(name), at));
}

fn pressed(ui: &Ui, name: &str, r: egui::Response, tip: &str) -> bool {
    placed(ui, name, &r);
    r.on_hover_text(tip).clicked()
}

fn choice(ui: &mut Ui, name: &str, on: bool, width: f32, tip: &str) -> bool {
    let r = ui.add(
        egui::Button::new(RichText::new(name).size(M.font_label))
            .selected(on)
            .min_size(Vec2::new(width, 26.0))
            .truncate(),
    );
    pressed(ui, name, r, tip)
}

/// Buttons of equal width, `across` in a line. Gives the one that was clicked.
fn grid(ui: &mut Ui, across: usize, items: &[(&str, bool, bool, &str)]) -> Option<usize> {
    let mut hit = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(M.space[1]);
        ui.spacing_mut().button_padding.x = 3.0;
        let w = (ui.available_width() - M.space[1] * (across as f32 - 1.0)) / across as f32;
        for (l, line) in items.chunks(across).enumerate() {
            ui.horizontal(|ui| {
                for (i, (name, on, able, tip)) in line.iter().enumerate() {
                    ui.add_enabled_ui(*able, |ui| {
                        if choice(ui, name, *on, w, tip) {
                            hit = Some(l * across + i);
                        }
                    });
                }
            });
        }
    });
    hit
}

fn line(ui: &mut Ui, name: &str, value: &str, tip: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(name)
                .size(M.font_label)
                .color(P.text_secondary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(
                egui::Label::new(RichText::new(value).size(M.font_label).color(P.text)).truncate(),
            );
        });
    })
    .response
    .on_hover_text(tip);
}

fn slider(ui: &mut Ui, name: &str, v: &mut f64, range: (f64, f64), unit: &str, tip: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(name)
                .size(M.font_label)
                .color(P.text_secondary),
        );
    });
    let decimals = if range.1 <= 5.0 { 2 } else { 1 };
    ui.spacing_mut().slider_width = (ui.available_width() - 74.0).max(60.0);
    let r = ui.add(
        egui::Slider::new(v, range.0..=range.1)
            .logarithmic(range.0 > 0.0 && range.1 / range.0 > 50.0)
            .max_decimals(decimals)
            .suffix(unit),
    );
    r.on_hover_text(tip);
}

fn combo<T: PartialEq + Copy>(ui: &mut Ui, name: &str, v: &mut T, items: &[(T, &str)], tip: &str) {
    let text = items.iter().find(|i| i.0 == *v).map_or("", |i| i.1);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(name)
                .size(M.font_label)
                .color(P.text_secondary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::ComboBox::from_id_salt(("volumetry", name))
                .selected_text(RichText::new(text).size(M.font_label))
                .width((ui.available_width() - 8.0).clamp(60.0, 170.0))
                .show_ui(ui, |ui| {
                    for (x, t) in items {
                        ui.selectable_value(v, *x, *t);
                    }
                })
                .response
                .on_hover_text(tip);
        });
    });
}

fn fold(ui: &mut Ui, name: &str, open: bool, add: impl FnOnce(&mut Ui)) {
    let r = egui::CollapsingHeader::new(RichText::new(name).size(M.font_label).strong())
        .id_salt(("volumetry-fold", name))
        .default_open(open)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = M.space[1];
            add(ui);
        });
    let at = r.header_response.rect.center();
    ui.ctx().data_mut(|d| d.insert_temp(place_id(name), at));
}

// --- numbers ---

/// A volume with no more digits than it deserves.
pub fn volume_text(mm3: f64) -> String {
    if mm3 >= 1e6 {
        format!("{:.3} L", mm3 / 1e6)
    } else if mm3 >= 1e5 {
        format!("{:.1} mL", mm3 / 1e3)
    } else if mm3 >= 1e3 {
        format!("{:.2} mL", mm3 / 1e3)
    } else {
        format!("{mm3:.1} mm³")
    }
}

pub fn area_text(mm2: f64) -> String {
    if mm2 >= 1000.0 {
        format!("{:.2} cm²", mm2 / 100.0)
    } else {
        format!("{mm2:.1} mm²")
    }
}

fn grouped(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

pub fn unit(kind: SeriesKind) -> &'static str {
    if kind == SeriesKind::VerifiedHuCt {
        "HU"
    } else {
        ""
    }
}

fn number(v: f64) -> String {
    if v.abs() >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

// --- the bar on top ---

fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    text: Option<&str>,
    name: &str,
    state: theme::State,
    tip: &str,
) -> bool {
    let slim = ui.spacing().interact_size.x;
    let w = text.map_or(slim, |t| theme::labelled_width(ui, t));
    let r = theme::button(ui, Some(icon), text, Vec2::new(w, 32.0), state);
    pressed(ui, name, r, tip)
}

const fn able(enabled: bool) -> theme::State {
    theme::State {
        enabled,
        selected: false,
    }
}

pub(super) fn bar(w: &VolumetryWindow, s: &State, root: &mut Ui, acts: &mut Vec<Act>) {
    Panel::top("volumetry-bar")
        .exact_size(40.0)
        .resizable(false)
        .frame(egui::Frame::new().fill(P.surface).inner_margin(egui::Margin::symmetric(8, 4)))
        .show(root, |ui| {
            ui.horizontal_centered(|ui| {
                let room = ui.available_width();
                let wide = room >= 1500.0;
                // What does not fit goes into one menu at the end.
                let full = room >= 890.0;
                ui.spacing_mut().interact_size.x = if room < 720.0 { 27.0 } else { 32.0 };
                ui.spacing_mut().item_spacing.x = if room < 720.0 { 1.0 } else { 3.0 };
                let on = theme::State::on;
                if icon_button(ui, Icon::PanelLeft, None, "Tool Panel", on(w.left), "Show or hide the tool panel (P)") {
                    acts.push(Act::Left);
                }
                let layout = s.plan.layout();
                egui::ComboBox::from_id_salt("volumetry-layout")
                    .selected_text(RichText::new(layout.name()).size(M.font_label))
                    .width(if wide { 170.0 } else if full { 118.0 } else { 92.0 })
                    .height(420.0)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for l in Layout::ALL {
                            if ui.selectable_label(layout == l, l.name()).clicked() {
                                acts.push(Act::Layout(l));
                            }
                        }
                        if layout == Layout::Custom {
                            let _ = ui.selectable_label(true, Layout::Custom.name());
                        }
                    })
                    .response
                    .on_hover_text("Layout of the views. The head of a view changes what it shows; a double click enlarges it.");
                if full {
                    window_menu(s, ui, acts);
                }
                ui.separator();
                let label = |t: &'static str| wide.then_some(t);
                let tool = |ui: &mut Ui, icon, name: &'static str, short, tools: &[Tool], tip: &str, acts: &mut Vec<Act>| {
                    let chosen = tools.contains(&s.tool);
                    if icon_button(ui, icon, label(short), name, on(chosen), tip) && !chosen {
                        let last = w.last_tools.iter().rev().find(|t| tools.contains(t));
                        acts.push(Act::Tool(*last.unwrap_or(&tools[0])));
                    }
                };
                tool(ui, Icon::Crosshair, "Navigate", "Navigate", &[Tool::Look], "Navigate: a click moves the crosshair (N)", acts);
                tool(ui, Icon::Brush, "Brush", "Brush", &BRUSHES, "Paint Brush (B). Alt erases, Ctrl + Shift + wheel changes the size.", acts);
                tool(ui, Icon::Eraser, "Eraser", "Eraser", &[Tool::Eraser], "Eraser (E)", acts);
                tool(ui, Icon::SmartBrush, "Smart Brush", "Smart Brush", &[Tool::Smart], "Smart Brush: paints only the tissue under the pointer and stops at its border (S)", acts);
                tool(ui, Icon::Contour, "Contour", "Contour", &CONTOURS, "Contours: freehand, polygon, spline, live wire, shapes; editing by points (C)", acts);
                tool(ui, Icon::Bucket, "Fill", "Fill", &FILLS, "Fill a closed region, or like values around a click (F)", acts);
                tool(ui, Icon::Threshold, "Threshold", "Threshold", &[Tool::Threshold], "Threshold: all voxels in a range of values (T)", acts);
                tool(ui, Icon::RegionGrow, "Region Growing", "Region", &[Tool::Grow], "Region Growing: connected voxels of like value around seeds (R)", acts);
                tool(ui, Icon::Seeds, "Grow from Seeds", "Seeds", &[Tool::Seeds], "Grow from Seeds: mark the structure and its surroundings with a few strokes (G)", acts);
                tool(ui, Icon::Scissors, "Scissors", "Cut", &CUTS, "Scissors through the slices; select a connected part (X)", acts);
                ui.separator();
                let undo = s.history.can_undo().map_or("Undo".into(), |t| format!("Undo: {t}"));
                let redo = s.history.can_redo().map_or("Redo".into(), |t| format!("Redo: {t}"));
                let undoable = s.history.can_undo().is_some() || s.draft.is_some();
                if icon_button(ui, Icon::Undo, None, "Undo", able(undoable), &format!("{undo} (Ctrl+Z)")) {
                    acts.push(Act::Undo);
                }
                if icon_button(ui, Icon::Redo, None, "Redo", able(s.history.can_redo().is_some()), &format!("{redo} (Ctrl+Y)")) {
                    acts.push(Act::Redo);
                }
                ui.separator();
                let shown = s.options.shown;
                let eye = if shown { Icon::Eye } else { Icon::EyeOff };
                if icon_button(ui, eye, None, "Segments", on(shown), "Show or hide the segments on the slices (H)") {
                    let mut o = s.options.clone();
                    o.shown ^= true;
                    acts.push(Act::Options(Box::new(o)));
                }
                if full {
                    if icon_button(ui, Icon::Fit, None, "Fit", able(true), "Fit all views to their windows (Ctrl+0)") {
                        acts.push(Act::Fit);
                    }
                    solid_menu(s, ui, acts);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Icon::PanelRight, None, "Results", on(w.shows_right()), "Show or hide measurements, statistics and properties (M)") {
                        acts.push(Act::Right);
                    }
                    if full {
                        file_menu(ui, acts);
                    } else {
                        more_menu(s, ui, acts);
                    }
                });
            });
        });
}

fn window_menu(s: &State, ui: &mut Ui, acts: &mut Vec<Act>) {
    let text = format!("L {:.0}  W {:.0}", s.window.0, s.window.1);
    egui::ComboBox::from_id_salt("volumetry-window")
        .selected_text(RichText::new(text).size(M.font_label))
        .width(116.0)
        .height(420.0)
        .truncate()
        .show_ui(ui, |ui| windows(s, ui, acts))
        .response
        .on_hover_text(
            "Window level and width. Drag with the right mouse button on a slice to change them.",
        );
}

fn windows(s: &State, ui: &mut Ui, acts: &mut Vec<Act>) {
    if ui.button("As Opened").clicked() {
        acts.push(Act::ResetWindow);
    }
    if s.kind == SeriesKind::VerifiedHuCt {
        for (r, name) in crate::presets::entries() {
            if ui.button(name).clicked() {
                acts.push(Act::Preset(r));
            }
        }
    } else if ui
        .button("Full Range")
        .on_hover_text("From the 1st to the 99th percentile of all voxels")
        .clicked()
    {
        let (lo, hi) = (f64::from(s.range.2[0]), f64::from(s.range.2[4]));
        acts.push(Act::Window((lo + hi) / 2.0, (hi - lo).max(1.0)));
    }
    if ui.selectable_label(s.invert, "Invert").clicked() {
        acts.push(Act::Invert);
    }
}

/// Of a narrow window: what the bar has no room for.
fn more_menu(s: &State, ui: &mut Ui, acts: &mut Vec<Act>) {
    let r = theme::button(
        ui,
        None,
        Some("…"),
        Vec2::new(ui.spacing().interact_size.x, 32.0),
        theme::State::on(false),
    );
    let at = r.rect.center();
    ui.ctx().data_mut(|d| d.insert_temp(place_id("More"), at));
    let r = r.on_hover_text("Files, window, 3D view");
    egui::Popup::menu(&r)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(210.0);
            if ui.button("Fit Views").clicked() {
                acts.push(Act::Fit);
            }
            ui.menu_button("File", |ui| files(ui, acts));
            ui.menu_button("Window", |ui| windows(s, ui, acts));
            ui.menu_button("3D View", |ui| solids(s, ui, acts));
        });
}

fn file_menu(ui: &mut Ui, acts: &mut Vec<Act>) {
    let r = theme::button(
        ui,
        Some(Icon::SaveDisk),
        None,
        Vec2::new(32.0, 32.0),
        theme::State::on(false),
    );
    placed(ui, "File", &r);
    let r = r.on_hover_text("Open, save and export");
    egui::Popup::menu(&r).show(|ui| files(ui, acts));
}

fn files(ui: &mut Ui, acts: &mut Vec<Act>) {
    ui.set_width(210.0);
    let mut item = |ui: &mut Ui, name: &str, tip: &str, act: Act| {
        let r = ui.add(egui::Button::new(name).min_size(Vec2::new(200.0, 24.0)));
        if pressed(ui, name, r, tip) {
            acts.push(act);
            ui.close();
        }
    };
    let open = "Open a LeanDicom project, a DICOM Segmentation or a NIfTI label map (Ctrl+O)";
    item(ui, "Open Segmentation…", open, Act::File(Do::Open));
    let save = "Save all segments as a LeanDicom project (Ctrl+S)";
    item(ui, "Save Project", save, Act::File(Do::Save));
    let other = "Save the project under another name";
    item(ui, "Save Project As…", other, Act::File(Do::SaveAs));
    ui.separator();
    let seg = "DICOM Segmentation, NIfTI, STL, OBJ or PLY";
    item(
        ui,
        "Export Segments…",
        seg,
        Act::File(Do::Export(Kind::Seg)),
    );
    let time = "Volumes of the same structure at several examinations";
    item(ui, "Compare over Time…", time, Act::File(Do::Compare));
    ui.separator();
    let table = "Volumes and statistics as CSV or JSON";
    item(
        ui,
        "Export Measurements…",
        table,
        Act::File(Do::Export(Kind::Csv)),
    );
    item(
        ui,
        "Save Image…",
        "The view as PNG (Ctrl+Shift+S)",
        Act::Picture,
    );
}

fn solid_menu(s: &State, ui: &mut Ui, acts: &mut Vec<Act>) {
    let r = theme::button(
        ui,
        Some(Icon::Volume3d),
        None,
        Vec2::new(32.0, 32.0),
        theme::State::on(false),
    );
    let at = r.rect.center();
    ui.ctx()
        .data_mut(|d| d.insert_temp(place_id("3D View"), at));
    let r = r.on_hover_text("3D view: directions, clipping, surroundings");
    egui::Popup::menu(&r)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            solids(s, ui, acts);
        });
}

fn solids(s: &State, ui: &mut Ui, acts: &mut Vec<Act>) {
    ui.set_width(210.0);
    use lean_volume::dvr::View as D;
    let views = [
        ("Front", D::Anterior),
        ("Back", D::Posterior),
        ("Left", D::Left),
        ("Right", D::Right),
        ("Top", D::Superior),
        ("Bottom", D::Inferior),
    ];
    let items = views.map(|v| (v.0, false, true, "Camera direction"));
    if let Some(i) = grid(ui, 3, &items) {
        acts.push(Act::Camera(views[i].1));
    }
    theme::section(ui, "SURFACE");
    if ui.selectable_label(s.outline, "Dark Outlines").clicked() {
        acts.push(Act::Outline);
    }
    if ui.selectable_label(s.wire, "Wireframe").clicked() {
        acts.push(Act::Wire);
    }
    theme::section(ui, "CUT AT THE CROSSHAIR");
    for v in View::FLAT {
        let i = v.index();
        ui.horizontal(|ui| {
            ui.add_sized([64.0, 22.0], egui::Label::new(v.name()));
            for (side, text) in [(0, "Off"), (1, "◀"), (-1, "▶")] {
                if ui.selectable_label(s.clip[i] == side, text).clicked() {
                    acts.push(Act::Clip(i, side));
                }
            }
        });
    }
    theme::section(ui, "SURROUNDINGS");
    let mut items = vec![(Context::None, "None"), (Context::Body, "Body Surface")];
    if s.kind == SeriesKind::VerifiedHuCt {
        items.push((Context::Bone, "Bone"));
    }
    for (c, name) in items {
        if ui.selectable_label(s.context == c, name).clicked() {
            acts.push(Act::Context(c));
        }
    }
}

// --- the panel on the left ---

/// Which of the four steps the user is at.
fn step(s: &State) -> usize {
    if s.proposal.is_some() || s.current().is_some_and(|x| x.open() > 0) {
        2
    } else if s.doc().segments.iter().any(|x| !x.mask.is_empty()) {
        3
    } else if s.tool == Tool::Look {
        0
    } else {
        1
    }
}

const STEPS: [&str; 4] = [
    "Select a tool",
    "Mark the structure",
    "Review the segmentation",
    "Measure or export",
];

/// Name, first width and limits of a side panel. Its border can be dragged; wide and narrow
/// windows keep a width of their own.
fn side(name: &str, wide: f32, slim: f32, root: &Ui) -> (egui::Id, f32, egui::Rangef) {
    let all = root.ctx().content_rect().width();
    let first = if all >= 1500.0 { wide } else { slim };
    let most = (all * 0.3).clamp(first, 460.0);
    let id = egui::Id::unique(("volumetry", name, all >= 1500.0));
    (id, first, egui::Rangef::new(slim.min(first), most))
}

pub(super) fn left(w: &VolumetryWindow, s: &State, root: &mut Ui, acts: &mut Vec<Act>) {
    if !w.left {
        return;
    }
    let (id, width, range) = side("left", 292.0, 252.0, root);
    Panel::left(id)
        .default_size(width)
        .size_range(range)
        .resizable(true)
        .frame(egui::Frame::new().fill(P.surface).inner_margin(M.space[2]))
        .show(root, |ui| {
            title(w, ui, acts);
            // The bar has its own place: numbers end beside it, not under it.
            ui.spacing_mut().scroll.floating_allocated_width = M.space[2];
            egui::ScrollArea::vertical()
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = M.space[1];
                    let now = step(s);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (i, t) in STEPS.iter().enumerate() {
                            let color = if i == now { P.accent } else { P.border };
                            let (r, resp) =
                                ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 8.5, color);
                            ui.painter().text(
                                r.center(),
                                egui::Align2::CENTER_CENTER,
                                (i + 1).to_string(),
                                egui::FontId::proportional(M.font_small),
                                if i == now {
                                    P.accent_text
                                } else {
                                    P.text_secondary
                                },
                            );
                            resp.on_hover_text(*t);
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(STEPS[now]).size(M.font_label).color(P.text),
                            )
                            .truncate(),
                        );
                    });
                    segments(s, ui, acts);
                    let mut o = s.options.clone();
                    tool(s, &mut o, ui, acts);
                    edit(s, &mut o, ui, acts);
                    view_options(s, &mut o, ui);
                    if o != s.options {
                        acts.push(Act::Options(Box::new(o)));
                    }
                    ui.add_space(M.space[4]);
                });
        });
}

fn title(w: &VolumetryWindow, ui: &mut Ui, acts: &mut Vec<Act>) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(NAME)
                .size(M.font_heading)
                .strong()
                .color(P.text),
        );
        ui.label(
            RichText::new("experimental")
                .size(M.font_small)
                .color(P.warning),
        )
        .on_hover_text(crate::usage::MODULE);
    });
    let text = RichText::new(&w.label)
        .size(M.font_small)
        .color(P.text_secondary);
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(&w.label);
    if let Some(next) = &w.offered {
        warn(
            ui,
            &format!(
                "Another series is selected in the main window: {}",
                next.label
            ),
        );
        let items = [
            (
                "Switch Series",
                false,
                true,
                "Close this series and open the other one",
            ),
            ("Stay", false, true, "Go on with this series"),
        ];
        match grid(ui, 2, &items) {
            Some(0) => acts.push(Act::Change),
            Some(_) => acts.push(Act::Keep),
            None => {}
        }
    }
}

fn swatch(ui: &mut Ui, color: [u8; 3], size: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let c = Color32::from_rgb(color[0], color[1], color[2]);
    ui.painter().rect_filled(r.shrink(2.0), 3.0, c);
    resp
}

fn small_icon(ui: &mut Ui, icon: Icon, ink: Color32, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(20.0, 22.0), Sense::click());
    let ink = if resp.hovered() { P.text } else { ink };
    icons::paint(ui.painter(), r, icon, 15.0, ink);
    resp.on_hover_text(tip).clicked()
}

fn segments(s: &State, ui: &mut Ui, acts: &mut Vec<Act>) {
    theme::section(ui, "SEGMENTS");
    let doc = s.doc();
    if doc.segments.is_empty() {
        note(ui, "The first segment is made when you start to draw.");
    }
    let mut group = "";
    for x in &doc.segments {
        if x.group != group {
            group = &x.group;
            if !group.is_empty() {
                note(ui, group);
            }
        }
        row(s, x, doc.active == Some(x.id), ui, acts);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let free = s.proposal.is_none() && !s.busy();
        let r = theme::solid_button(
            ui,
            Some(Icon::Plus),
            Some("Add"),
            Vec2::new(70.0, 28.0),
            able(free),
        );
        if pressed(ui, "Add Segment", r, "New segment") {
            acts.push(Act::Add);
        }
        let id = doc.active;
        let mut b = |icon, name: &str, on: bool, tip: &str, act: Option<Act>| {
            if icon_button(ui, icon, None, name, able(on && free && act.is_some()), tip) {
                acts.extend(act);
            }
        };
        b(
            Icon::Copy,
            "Copy Segment",
            true,
            "Duplicate the segment",
            id.map(Act::Copy),
        );
        b(
            Icon::Trash,
            "Delete Segment",
            true,
            "Delete the segment. Undo brings it back.",
            id.map(Act::Delete),
        );
        b(
            Icon::Crosshair,
            "Go to Segment",
            true,
            "Go to the middle of the segment",
            id.map(|_| Act::ShowSegment),
        );
    });
}

fn row(s: &State, x: &Segment, active: bool, ui: &mut Ui, acts: &mut Vec<Act>) {
    let width = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
    let fill = if active {
        theme::selected_fill()
    } else if resp.hovered() {
        P.raised_hover
    } else {
        P.raised
    };
    ui.painter().rect_filled(r, M.radius_md, fill);
    if active {
        ui.painter().rect_stroke(
            r,
            M.radius_md,
            Stroke::new(1.0, P.accent),
            StrokeKind::Inside,
        );
    }
    let at = r.center();
    ui.ctx()
        .data_mut(|d| d.insert_temp(place_id(&format!("segment {}", x.name)), at));
    let mut inner = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r.shrink2(Vec2::new(4.0, 2.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut inner;
    ui.spacing_mut().item_spacing.x = 2.0;
    let eye = if x.visible { Icon::Eye } else { Icon::EyeOff };
    if small_icon(
        ui,
        eye,
        if x.visible {
            P.text_secondary
        } else {
            P.disabled
        },
        "Show or hide",
    ) {
        acts.push(Act::Visible(x.id, !x.visible));
    }
    if swatch(ui, x.color, 18.0)
        .on_hover_text("Color and opacity: see “Properties” on the right")
        .clicked()
    {
        acts.push(Act::Select(x.id));
    }
    let lock = if x.locked { Icon::Lock } else { Icon::LockOpen };
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if small_icon(
            ui,
            lock,
            if x.locked { P.warning } else { P.disabled },
            "Lock against changes",
        ) {
            acts.push(Act::Lock(x.id, !x.locked));
        }
        let volume = s.facts.get(&x.id).filter(|_| !x.mask.is_empty());
        let volume = volume
            .and_then(|f| f.shape.as_ref())
            .map_or(String::new(), |f| volume_text(f.mm3));
        ui.label(
            RichText::new(volume)
                .size(M.font_small)
                .color(P.text_secondary),
        );
        if x.open() > 0 {
            ui.label(RichText::new("●").size(M.font_small).color(P.warning))
                .on_hover_text("Has results that were not accepted yet");
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let color = if x.visible { P.text } else { P.muted };
            ui.add(
                egui::Label::new(RichText::new(&x.name).size(M.font_label).color(color))
                    .truncate()
                    .selectable(false),
            );
        });
    });
    if resp.clicked() {
        acts.push(Act::Select(x.id));
    }
    resp.context_menu(|ui| {
        let doc = s.doc();
        for (t, act) in [
            ("Move Up", Act::Shift(x.id, -1)),
            ("Move Down", Act::Shift(x.id, 1)),
            ("Duplicate", Act::Copy(x.id)),
            ("Delete", Act::Delete(x.id)),
        ] {
            if ui.button(t).clicked() {
                acts.push(act);
                ui.close();
            }
        }
        let others: Vec<&Segment> = doc.segments.iter().filter(|o| o.id != x.id).collect();
        if !others.is_empty() {
            ui.menu_button("Merge into", |ui| {
                for o in others {
                    if ui.button(&o.name).clicked() {
                        acts.push(Act::Merge(o.id, x.id));
                        ui.close();
                    }
                }
            });
        }
    });
}

const MODES: [(Mode, &str, &str); 4] = [
    (
        Mode::Add,
        "Add",
        "The tool adds to the segment. Alt turns it around for one stroke.",
    ),
    (
        Mode::Subtract,
        "Subtract",
        "The tool takes away from the segment",
    ),
    (
        Mode::Replace,
        "Replace",
        "What the tool marks becomes the segment, within the slice or scope",
    ),
    (
        Mode::Intersect,
        "Intersect",
        "Only what the tool marks stays, within the slice or scope",
    ),
];

fn modes(o: &mut Options, ui: &mut Ui, few: bool) {
    let n = if few { 2 } else { 4 };
    let items: Vec<_> = MODES[..n]
        .iter()
        .map(|m| (m.1, o.mode == m.0, true, m.2))
        .collect();
    if let Some(i) = grid(ui, n, &items) {
        o.mode = MODES[i].0;
    }
}

fn overlap(o: &mut Options, ui: &mut Ui) {
    let items = [
        (Overlap::Protect, "Keep other segments"),
        (Overlap::Take, "Take from others"),
        (Overlap::Allow, "Allow overlap"),
    ];
    combo(
        ui,
        "Overlap",
        &mut o.overlap,
        &items,
        "What happens where another segment already is. Locked segments are never changed.",
    );
}

fn size(s: &State, o: &mut Options, ui: &mut Ui) {
    let (axis, _) = s.slice();
    let g = &s.source.grid;
    let [a, b] = lean_volumetry::contour::plane(axis);
    let pixel = (g.step(a).length() * g.step(b).length()).sqrt();
    let k = if o.pixels { pixel / 2.0 } else { 0.5 };
    let mut size = o.radius_mm / k;
    let unit = if o.pixels { " px" } else { " mm" };
    let range = (RADIUS.0 / k, RADIUS.1 / k);
    slider(
        ui,
        "Diameter",
        &mut size,
        range,
        unit,
        "Size in the patient, the same in every view and at every zoom. Ctrl + Shift + wheel, or the [ and ] keys.",
    );
    if (size - o.radius_mm / k).abs() > 1e-9 {
        o.radius_mm = (size * k).clamp(RADIUS.0, RADIUS.1);
    }
    let items = [
        ("2D", !o.solid, true, "Only the slice under the pointer"),
        (
            "3D",
            o.solid,
            true,
            "A ball: neighbouring slices as well, by their real distance",
        ),
    ];
    if let Some(i) = grid(ui, 2, &items) {
        o.solid = i == 1;
    }
    ui.checkbox(&mut o.pixels, "Show the size in pixels");
}

fn variants(s: &State, tools: &[Tool], ui: &mut Ui, acts: &mut Vec<Act>) {
    let short = |t: &Tool| match t {
        Tool::Freehand => (
            "Freehand",
            "Drag around the structure. The line closes when you let go.",
        ),
        Tool::Polygon => (
            "Polygon",
            "Click the corners. Double click, Enter or a click on the first corner closes it.",
        ),
        Tool::Spline => (
            "Spline",
            "Click points on the border: a smooth closed curve goes through them.",
        ),
        Tool::Wire => (
            "Live Wire",
            "Click along the border: the line follows the edge of the picture between the clicks.",
        ),
        Tool::Circle => ("Circle", "Drag from the middle"),
        Tool::Ellipse => ("Ellipse", "Drag from corner to corner. Shift: a circle."),
        Tool::Rectangle => ("Rectangle", "Drag from corner to corner. Shift: a square."),
        Tool::Points => ("Edit", "Change the outline on this slice by its points"),
        Tool::Bucket => (
            "Closed Region",
            "Fills an empty region that the segment goes around",
        ),
        Tool::SmartFill => (
            "Like Values",
            "Fills connected voxels of like value on this slice",
        ),
        Tool::Brush => ("Paint", "Paints every voxel under the brush"),
        Tool::Restore => ("Restore", "Brings back voxels the segment had before"),
        Tool::Scissors => (
            "Scissors",
            "Draw around a part. It is cut through the slices of the scope.",
        ),
        Tool::Part => ("Select Part", "Click a connected part to keep or remove it"),
        _ => ("", ""),
    };
    let items: Vec<_> = tools
        .iter()
        .map(|t| (short(t).0, s.tool == *t, true, short(t).1))
        .collect();
    if let Some(i) = grid(ui, if tools.len() > 4 { 4 } else { 2 }, &items) {
        acts.push(Act::Tool(tools[i]));
    }
}

/// What to do now, in one sentence.
pub fn hint(s: &State) -> &'static str {
    match s.tool {
        Tool::Look => {
            "Click: move the crosshair. Wheel: slices. Right drag: window. Middle drag: move."
        }
        Tool::Brush => "Drag to paint. Alt erases.",
        Tool::Eraser => "Drag to erase. Alt paints.",
        Tool::Restore => "Drag over a place where voxels were removed.",
        Tool::Smart => {
            "Drag inside the structure. The striped area shows what a press would take. Alt erases."
        }
        Tool::Freehand => "Drag around the structure.",
        Tool::Circle => "Drag from the middle to the border.",
        Tool::Ellipse | Tool::Rectangle => "Drag from corner to corner.",
        Tool::Polygon | Tool::Spline => {
            "Click points. Enter or double click closes, Backspace takes the last one back."
        }
        Tool::Wire => "Click the border here and there. Enter or double click closes it.",
        Tool::Points => {
            "Drag points or the inside. Click the line: new point. Alt+click: delete it. Shift+drag: redraw a part."
        }
        Tool::Bucket => "Click an empty place that the segment goes around.",
        Tool::SmartFill => "Click a structure of like brightness.",
        Tool::Threshold => "Set the range, then apply it.",
        Tool::Grow => "Click inside the structure. Alt+click marks what does not belong to it.",
        Tool::Seeds => "Paint a few strokes on the structure, then on the background.",
        Tool::Scissors => "Draw around the part to cut.",
        Tool::Part => "Click a connected part.",
    }
}

fn tool(s: &State, o: &mut Options, ui: &mut Ui, acts: &mut Vec<Act>) {
    theme::section(ui, &s.tool.name().to_uppercase());
    let tools = group(s.tool);
    if !tools.is_empty() {
        variants(s, tools, ui, acts);
    }
    note(ui, hint(s));
    match s.tool {
        Tool::Look => {}
        Tool::Brush | Tool::Eraser | Tool::Restore => {
            size(s, o, ui);
            if s.tool == Tool::Brush {
                modes(o, ui, false);
                overlap(o, ui);
            }
        }
        Tool::Smart => smart(s, o, ui),
        Tool::Freehand
        | Tool::Polygon
        | Tool::Spline
        | Tool::Wire
        | Tool::Circle
        | Tool::Ellipse
        | Tool::Rectangle => {
            if s.draft
                .as_ref()
                .is_some_and(|d| d.points.len() > 2 && !d.tool.is_dragged_line())
            {
                let items = [(
                    "Close Contour",
                    false,
                    true,
                    "Close the line and fill it (Enter)",
                )];
                if grid(ui, 1, &items).is_some() {
                    acts.push(Act::CloseLine);
                }
            }
            modes(o, ui, false);
            overlap(o, ui);
            between(s, ui, acts);
        }
        Tool::Points => {
            let mm = o.amount_mm.min(5.0);
            let items = [
                (
                    "Shrink",
                    false,
                    true,
                    "Move the outlines of this slice inwards",
                ),
                (
                    "Expand",
                    false,
                    true,
                    "Move the outlines of this slice outwards",
                ),
                ("Smooth", false, true, "Smooth the outlines of this slice"),
            ];
            match grid(ui, 3, &items) {
                Some(0) => acts.push(Act::Lines(LineChange::Move(-mm))),
                Some(1) => acts.push(Act::Lines(LineChange::Move(mm))),
                Some(2) => acts.push(Act::Lines(LineChange::Smooth)),
                _ => {}
            }
            slider(
                ui,
                "Distance",
                &mut o.amount_mm,
                (0.1, 20.0),
                " mm",
                "How far the outline moves",
            );
            between(s, ui, acts);
        }
        Tool::Bucket => overlap(o, ui),
        Tool::SmartFill => {
            tolerance(o, ui);
            modes(o, ui, true);
            overlap(o, ui);
        }
        Tool::Threshold => threshold(s, o, ui, acts),
        Tool::Grow => {
            let items = [
                ("Structure", !o.minus, true, "Clicks mark the structure"),
                (
                    "Background",
                    o.minus,
                    true,
                    "Clicks mark what does not belong to it (Alt+click)",
                ),
            ];
            match grid(ui, 2, &items) {
                Some(0) => o.minus = false,
                Some(1) => o.minus = true,
                _ => {}
            }
            note(
                ui,
                &format!("Seeds: {} inside, {} outside", s.plus.len(), s.minus.len()),
            );
            tolerance(o, ui);
            slider(
                ui,
                "Greatest Distance",
                &mut o.reach_mm,
                (2.0, 400.0),
                " mm",
                "The region ends this far from a seed",
            );
            ui.checkbox(&mut o.corners, "Across corners").on_hover_text("Voxels that touch only at a corner or an edge belong together (26 neighbours instead of 6)");
            ui.checkbox(&mut o.grow_flat, "This slice only");
            modes(o, ui, true);
            overlap(o, ui);
            if grid(
                ui,
                1,
                &[(
                    "Clear Seeds",
                    false,
                    !s.plus.is_empty() || !s.minus.is_empty(),
                    "Take all seeds away",
                )],
            )
            .is_some()
            {
                acts.push(Act::ClearSeeds);
            }
        }
        Tool::Seeds => seeds(s, o, ui, acts),
        Tool::Scissors => {
            let items = [
                (
                    "Remove",
                    o.inside == Inside::Remove,
                    true,
                    "Take the part inside the line away",
                ),
                (
                    "Keep",
                    o.inside == Inside::Keep,
                    true,
                    "Keep only the part inside the line",
                ),
                (
                    "Separate",
                    o.inside == Inside::Separate,
                    true,
                    "Make the part inside the line a segment of its own",
                ),
            ];
            match grid(ui, 3, &items) {
                Some(0) => o.inside = Inside::Remove,
                Some(1) => o.inside = Inside::Keep,
                Some(2) => o.inside = Inside::Separate,
                _ => {}
            }
            scope(s, o, ui);
        }
        Tool::Part => {
            let items = [
                (
                    "Keep It",
                    o.pick == Pick::Keep,
                    true,
                    "Everything else is removed. Alt: the other way round.",
                ),
                (
                    "Remove It",
                    o.pick == Pick::Remove,
                    true,
                    "The clicked part is removed. Alt: the other way round.",
                ),
            ];
            match grid(ui, 2, &items) {
                Some(0) => o.pick = Pick::Keep,
                Some(1) => o.pick = Pick::Remove,
                _ => {}
            }
        }
    }
}

fn tolerance(o: &mut Options, ui: &mut Ui) {
    slider(
        ui,
        "Tolerance",
        &mut o.spread,
        (0.5, 8.0),
        "",
        "How far values may lie from those at the seed, in units of the noise there",
    );
    slider(
        ui,
        "Edge Sensitivity",
        &mut o.grow_edge,
        (0.0, 1.0),
        "",
        "How early a border stops the growth",
    );
}

fn smart(s: &State, o: &mut Options, ui: &mut Ui) {
    let all = [Method::Smart, Method::Edges, Method::Region];
    let tips = [
        "Learns the tissue under the pointer and its neighbours, and finds the border between them",
        "Follows the borders of the picture, whatever the values are",
        "Connected voxels of like value under the brush",
    ];
    let items: Vec<_> = all
        .iter()
        .zip(tips)
        .map(|(m, t)| (m.name(), o.method == *m, true, t))
        .collect();
    if let Some(i) = grid(ui, 3, &items) {
        o.method = all[i];
    }
    let items = [
        (
            "Smart Add",
            o.mode != Mode::Subtract,
            true,
            "Adds the tissue under the brush",
        ),
        (
            "Smart Erase",
            o.mode == Mode::Subtract,
            true,
            "Takes the tissue under the brush away",
        ),
    ];
    match grid(ui, 2, &items) {
        Some(0) => o.mode = Mode::Add,
        Some(1) => o.mode = Mode::Subtract,
        _ => {}
    }
    size(s, o, ui);
    slider(
        ui,
        "Tolerance",
        &mut o.tolerance,
        (0.0, 1.0),
        "",
        "How different voxels of the same tissue may be",
    );
    slider(
        ui,
        "Edge Sensitivity",
        &mut o.edge,
        (0.0, 1.0),
        "",
        "How strongly borders stop the brush",
    );
    overlap(o, ui);
    fold(ui, "More Settings", false, |ui| {
        slider(
            ui,
            "Smoothing",
            &mut o.smoothing,
            (0.0, 5.0),
            " mm",
            "Smooths each stroke when you let go. The volume stays.",
        );
        ui.checkbox(&mut o.hover, "Preview under the pointer")
            .on_hover_text("Shows what a press would take");
        let mut p = f64::from(o.preview);
        slider(
            ui,
            "Preview Opacity",
            &mut p,
            (0.1, 1.0),
            "",
            "How strongly previews are drawn",
        );
        o.preview = p as f32;
    });
}

fn seeds(s: &State, o: &mut Options, ui: &mut Ui, acts: &mut Vec<Act>) {
    let items = [
        (
            "Structure",
            o.seed == 0,
            true,
            "Red marks: this belongs to the segment",
        ),
        ("Background", o.seed == 1, true, "Blue marks: this does not"),
        (
            "Other",
            o.seed == 2,
            true,
            "Green marks: another structure next to it",
        ),
    ];
    if let Some(i) = grid(ui, 3, &items) {
        o.seed = i;
    }
    size(s, o, ui);
    slider(
        ui,
        "Edge Sensitivity",
        &mut o.seed_edge,
        (0.0, 1.0),
        "",
        "How much borders count against distance",
    );
    slider(
        ui,
        "Margin",
        &mut o.margin_mm,
        (2.0, 200.0),
        " mm",
        "The region that is looked at reaches this far beyond the marks",
    );
    overlap(o, ui);
    let any = s.marks.iter().any(|m| !m.is_empty());
    if grid(ui, 1, &[("Clear Marks", false, any, "Take all marks away")]).is_some() {
        acts.push(Act::ClearSeeds);
    }
}

/// Starting values, not limits of a tissue: they have to be adapted to every examination.
const HU: [(&str, f64, f64); 7] = [
    ("Lung", -950.0, -500.0),
    ("Fat", -150.0, -30.0),
    ("Fluid", -10.0, 25.0),
    ("Soft tissue", 20.0, 90.0),
    ("Muscle", 35.0, 80.0),
    ("Enhanced vessels", 150.0, 500.0),
    ("Bone", 200.0, 3000.0),
];

fn threshold(s: &State, o: &mut Options, ui: &mut Ui, acts: &mut Vec<Act>) {
    super::overlay::histogram(ui, s, &mut o.threshold);
    let (lo, hi) = (f64::from(s.range.0), f64::from(s.range.1));
    ui.horizontal(|ui| {
        let speed = ((hi - lo) / 1000.0).max(0.01);
        ui.label(
            RichText::new("From")
                .size(M.font_label)
                .color(P.text_secondary),
        );
        ui.add(
            egui::DragValue::new(&mut o.threshold.0)
                .speed(speed)
                .max_decimals(2),
        );
        ui.label(
            RichText::new("to")
                .size(M.font_label)
                .color(P.text_secondary),
        );
        ui.add(
            egui::DragValue::new(&mut o.threshold.1)
                .speed(speed)
                .max_decimals(2),
        );
        ui.label(
            RichText::new(unit(s.kind))
                .size(M.font_label)
                .color(P.muted),
        );
    });
    o.threshold.1 = o.threshold.1.max(o.threshold.0);
    if s.kind == SeriesKind::VerifiedHuCt {
        egui::ComboBox::from_id_salt("volumetry-hu")
            .selected_text(RichText::new("CT Presets").size(M.font_label))
            .width(ui.available_width() - 8.0)
            .show_ui(ui, |ui| {
                for (name, a, b) in HU {
                    if ui.button(format!("{name}  {a:.0} … {b:.0} HU")).clicked() {
                        o.threshold = (a, b);
                    }
                }
            })
            .response
            .on_hover_text("Starting values. Contrast medium, tube voltage and noise shift them: adapt the range to the picture.");
    } else {
        let q = &s.range.2;
        let items = [
            (
                "Brightest 5 %",
                false,
                true,
                "From the 95th percentile of all voxels",
            ),
            ("Upper Half", false, true, "From the median of all voxels"),
            (
                "Darkest 5 %",
                false,
                true,
                "Up to the 5th percentile of all voxels",
            ),
        ];
        match grid(ui, 3, &items) {
            Some(0) => o.threshold = (f64::from(q[3]), hi),
            Some(1) => o.threshold = (f64::from(q[2]), hi),
            Some(2) => o.threshold = (lo, f64::from(q[1])),
            _ => {}
        }
        note(
            ui,
            "These values have no unit: they compare only within this series.",
        );
    }
    scope(s, o, ui);
    modes(o, ui, false);
    overlap(o, ui);
    let (lo, hi) = o.threshold;
    let r = ui
        .horizontal(|ui| {
            ui.add(
                theme::primary("Apply Threshold").min_size(Vec2::new(ui.available_width(), 30.0)),
            )
        })
        .inner;
    if pressed(
        ui,
        "Apply Threshold",
        r,
        "All voxels of the scope within the range",
    ) {
        acts.push(Act::Command(Op::Threshold { lo, hi }));
    }
}

/// Copying to neighbours and filling between drawn slices.
fn between(s: &State, ui: &mut Ui, acts: &mut Vec<Act>) {
    let (axis, _) = s.slice();
    let drawn = s.current().map_or(0, |x| x.drawn(axis).len());
    let some = s.current().is_some();
    let items = [
        (
            "Copy to Previous",
            false,
            some,
            "Copy the outline to the previous slice and go there (Ctrl+Page Up)",
        ),
        (
            "Copy to Next",
            false,
            some,
            "Copy the outline to the next slice and go there (Ctrl+Page Down)",
        ),
    ];
    match grid(ui, 2, &items) {
        Some(0) => acts.push(Act::Carry(-1)),
        Some(1) => acts.push(Act::Carry(1)),
        _ => {}
    }
    let tip = "Calculates the slices between the drawn ones by their real distance. Drawn slices stay as they are.";
    if grid(
        ui,
        1,
        &[("Interpolate Between Slices", false, drawn > 1, tip)],
    )
    .is_some()
    {
        acts.push(Act::Command(Op::Interpolate));
    }
    note(ui, &format!("{drawn} slices drawn by hand in this view"));
}

fn scope(s: &State, o: &mut Options, ui: &mut Ui) {
    let (axis, at) = s.slice();
    let n = s.source.grid.n()[axis];
    let range = matches!(o.scope, Scope::Range(..));
    let items = [
        (
            "Slice",
            o.scope == Scope::Slice,
            true,
            "Only the present slice of the active view",
        ),
        (
            "Range",
            range,
            true,
            "Slices of the active view, from and to",
        ),
        ("Volume", o.scope == Scope::Volume, true, "All slices"),
    ];
    match grid(ui, 3, &items) {
        Some(0) => o.scope = Scope::Slice,
        Some(1) if !range => o.scope = Scope::Range(at.saturating_sub(5), (at + 5).min(n - 1)),
        Some(2) => o.scope = Scope::Volume,
        _ => {}
    }
    if let Scope::Range(a, b) = &mut o.scope {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Slices")
                    .size(M.font_label)
                    .color(P.text_secondary),
            );
            let mut ends = [*a + 1, *b + 1];
            ui.add(egui::DragValue::new(&mut ends[0]).range(1..=n));
            ui.label("–");
            ui.add(egui::DragValue::new(&mut ends[1]).range(1..=n));
            (*a, *b) = (ends[0].min(ends[1]) - 1, ends[0].max(ends[1]) - 1);
        });
    }
}

fn edit(s: &State, o: &mut Options, ui: &mut Ui, acts: &mut Vec<Act>) {
    ui.add_space(M.space[1]);
    let some = s.current().is_some_and(|x| !x.mask.is_empty() && !x.locked)
        && s.proposal.is_none()
        && !s.busy();
    fold(ui, "Edit Segment", false, |ui| {
        scope(s, o, ui);
        ui.checkbox(&mut o.flat, "Every slice on its own")
            .on_hover_text("Works in the plane of the active view instead of in 3D");
        ui.checkbox(&mut o.ask, "Show the result before applying it");
        slider(
            ui,
            "Distance",
            &mut o.amount_mm,
            (0.1, 20.0),
            " mm",
            "For the commands below, in the patient",
        );
        let mm = o.amount_mm;
        let mut commands = |ui: &mut Ui, across, list: &[(&str, &str, Op)]| {
            let items: Vec<_> = list.iter().map(|c| (c.0, false, some, c.1)).collect();
            if let Some(i) = grid(ui, across, &items) {
                acts.push(Act::Command(list[i].2.clone()));
            }
        };
        commands(
            ui,
            2,
            &[
                ("Expand", "Grow outwards by the distance", Op::Expand { mm }),
                ("Shrink", "Shrink by the distance", Op::Shrink { mm }),
                (
                    "Opening",
                    "Take away what is thinner than twice the distance",
                    Op::Open { mm },
                ),
                (
                    "Closing",
                    "Close gaps narrower than twice the distance",
                    Op::Close { mm },
                ),
                (
                    "Smooth",
                    "Smooth the border; the volume stays",
                    Op::Smooth {
                        mm,
                        keep_volume: true,
                    },
                ),
                (
                    "Median",
                    "Every voxel takes the side of most of its surroundings: corners get round",
                    Op::Smooth {
                        mm,
                        keep_volume: false,
                    },
                ),
                (
                    "Refine Border",
                    "Move the border to the nearest edge of the picture, at most by the distance",
                    Op::Refine { mm },
                ),
                (
                    "Remove Leakage",
                    "Take away what hangs on by a neck thinner than twice the distance",
                    Op::Leaks { mm },
                ),
            ],
        );
        slider(
            ui,
            "Smallest Part",
            &mut o.islands_mm3,
            (1.0, 100_000.0),
            " mm³",
            "Smaller separate parts are removed, and holes up to this size filled",
        );
        let mm3 = o.islands_mm3;
        commands(
            ui,
            2,
            &[
                (
                    "Fill Holes",
                    "Fill holes up to this size",
                    Op::Holes { mm3: Some(mm3) },
                ),
                (
                    "Fill All Holes",
                    "Fill every hole, whatever its size",
                    Op::Holes { mm3: None },
                ),
                (
                    "Remove Islands",
                    "Remove separate parts below this size",
                    Op::Islands { mm3 },
                ),
                (
                    "Keep Largest",
                    "Keep only the largest connected part",
                    Op::Largest,
                ),
                (
                    "Split Parts",
                    "Separate parts, and touching bodies at their neck, become segments of their own",
                    Op::Split,
                ),
                ("Invert", "Everything else within the scope", Op::Invert),
            ],
        );
        commands(
            ui,
            1,
            &[("Clear", "Empty the segment within the scope", Op::Clear)],
        );
    });
    let others: Vec<&Segment> = s
        .doc()
        .segments
        .iter()
        .filter(|x| Some(x.id) != s.doc().active)
        .collect();
    if !others.is_empty() {
        fold(ui, "Combine with Another Segment", false, |ui| {
            for x in others {
                ui.horizontal(|ui| {
                    swatch(ui, x.color, 16.0);
                    ui.add(egui::Label::new(RichText::new(&x.name).size(M.font_label)).truncate());
                });
                let items = [
                    ("Union", false, some, "Add its voxels to the active segment"),
                    (
                        "Subtract",
                        false,
                        some,
                        "Take its voxels away from the active segment",
                    ),
                    (
                        "Intersect",
                        false,
                        some,
                        "Keep only common voxels in the active segment",
                    ),
                ];
                let how = [Together::Union, Together::Subtract, Together::Intersect];
                ui.push_id(x.id, |ui| {
                    if let Some(i) = grid(ui, 3, &items) {
                        acts.push(Act::With(x.id, how[i]));
                    }
                });
            }
        });
    }
}

fn view_options(s: &State, o: &mut Options, ui: &mut Ui) {
    let _ = s;
    fold(ui, "Views", false, |ui| {
        ui.checkbox(&mut o.lines, "Outlines");
        ui.checkbox(&mut o.guides, "Crosshair lines");
        ui.checkbox(&mut o.follow, "Other views follow the tools")
            .on_hover_text("They go to the place where a stroke begins");
        ui.checkbox(&mut o.link_zoom, "Same zoom in all views");
    });
}

// --- the panel on the right ---

pub(super) fn right(w: &VolumetryWindow, s: &State, root: &mut Ui, acts: &mut Vec<Act>) {
    if !w.shows_right() {
        return;
    }
    let (id, width, range) = side("right", 280.0, 236.0, root);
    Panel::right(id)
        .default_size(width)
        .size_range(range)
        .resizable(true)
        .frame(egui::Frame::new().fill(P.surface).inner_margin(M.space[2]))
        .show(root, |ui| {
            // The bar has its own place: numbers end beside it, not under it.
            ui.spacing_mut().scroll.floating_allocated_width = M.space[2];
            egui::ScrollArea::vertical()
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = M.space[0].max(2.0);
                    let Some(x) = s.current() else {
                        theme::section(ui, "MEASUREMENTS");
                        note(ui, "There is no segment yet.");
                        return;
                    };
                    let f = s.facts.get(&x.id);
                    let fresh = f.is_some_and(|f| f.mask.changed(&x.mask).is_empty());
                    fold(ui, "Measurements", true, |ui| {
                        measurements(s, x, f, fresh, ui)
                    });
                    fold(ui, "Statistics", true, |ui| statistics(s, f, ui));
                    fold(ui, "Histogram", false, |ui| {
                        match f.and_then(|f| f.values.as_ref()) {
                            Some(v) => super::overlay::bars(ui, v, x.color, unit(s.kind)),
                            None => note(ui, "No values yet."),
                        }
                    });
                    fold(ui, "Area by Slice", false, |ui| {
                        let (axis, at) = s.slice();
                        if let Some(f) = f
                            && let Some(to) =
                                super::overlay::areas(ui, &f.sections[axis], at, x.color)
                        {
                            let mut c = s.cross;
                            c[axis] = to;
                            acts.push(Act::Go(c));
                        }
                    });
                    fold(ui, "Segments Compared", false, |ui| compared(s, ui));
                    fold(ui, "Properties", true, |ui| properties(s, x, ui, acts));
                    ui.add_space(M.space[4]);
                });
        });
}

fn measurements(s: &State, x: &Segment, f: Option<&Facts>, fresh: bool, ui: &mut Ui) {
    let Some(shape) = f.and_then(|f| f.shape.as_ref()) else {
        note(
            ui,
            if x.mask.is_empty() {
                "The segment is empty."
            } else {
                "Calculating…"
            },
        );
        return;
    };
    let ink = if fresh { P.text } else { P.muted };
    ui.label(RichText::new(volume_text(shape.mm3)).size(22.0).color(ink))
        .on_hover_text("Number of voxels times the volume of a voxel from the positions of the slices. The first and the last slice count with their full thickness.");
    let (state, tip) = standing(x);
    ui.label(
        RichText::new(state)
            .size(M.font_small)
            .color(if x.open() > 0 { P.warning } else { P.muted }),
    )
    .on_hover_text(tip);
    line(
        ui,
        "mm³",
        &grouped(shape.mm3.round() as u64),
        "Cubic millimeters",
    );
    line(
        ui,
        "cm³ = mL",
        &format!("{:.3}", shape.mm3 / 1e3),
        "Cubic centimeters, the same as milliliters",
    );
    line(ui, "L", &format!("{:.5}", shape.mm3 / 1e6), "Liters");
    line(
        ui,
        "Voxels",
        &grouped(shape.voxels),
        "Number of marked voxels",
    );
    line(
        ui,
        "Surface",
        &area_text(shape.area_mm2),
        "Estimated from crossings along 13 directions (Crofton). About 2 % for smooth bodies of a few voxels and more.",
    );
    let d = shape.size_mm;
    line(
        ui,
        "Box",
        &format!("{:.1} × {:.1} × {:.1} mm", d[0], d[1], d[2]),
        "Size of the box along the axes of the volume, whole voxels included",
    );
    line(
        ui,
        "Longest Diameter",
        &format!("{:.1} mm", shape.longest_mm),
        "Largest distance between two voxels of the segment",
    );
    line(
        ui,
        "Sphere of this Volume",
        &format!("{:.1} mm", shape.sphere_mm()),
        "Diameter of the sphere with the same volume",
    );
    // Never “-0.0”.
    let c =
        [shape.center.x, shape.center.y, shape.center.z].map(|v| (v * 10.0).round() / 10.0 + 0.0);
    line(
        ui,
        "Center",
        &format!("{:.1}, {:.1}, {:.1}", c[0], c[1], c[2]),
        "Center of mass in patient coordinates (left, posterior, head), mm",
    );
    if let Some(f) = f {
        let (axis, at) = s.slice();
        let all = &f.sections[axis];
        line(
            ui,
            "Area on this Slice",
            &area_text(all[at]),
            "Area of the segment on the present slice of the active view",
        );
        let most = all.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1));
        if let Some((i, a)) = most {
            line(
                ui,
                "Largest Section",
                &format!("{} (slice {})", area_text(*a), i + 1),
                "Largest area across the slices of the active view",
            );
        }
    }
}

/// Where the voxels come from, and whether somebody has looked at them.
fn standing(x: &Segment) -> (String, &'static str) {
    let count = |o: Origin| x.marks.values().filter(|m| m.origin == o).count();
    let open = x.open();
    if open > 0 {
        return (
            format!("Estimated: {open} slices not accepted"),
            "These slices were calculated. Check them, then accept them under “Properties”.",
        );
    }
    let made = count(Origin::Automatic) + count(Origin::Interpolated);
    match (made, count(Origin::Manual), count(Origin::Imported)) {
        (0, _, 0) => (
            "Drawn or brushed".into(),
            "All slices were drawn, brushed or corrected by the user",
        ),
        (0, 0, _) => ("Imported".into(), "Read from a file"),
        (0, ..) => (
            "Imported and corrected".into(),
            "Read from a file and changed here",
        ),
        (_, 0, _) => (
            "Calculated and accepted".into(),
            "Calculated slices that were accepted",
        ),
        _ => (
            "Calculated, corrected, accepted".into(),
            "Calculated slices, some of them corrected by hand",
        ),
    }
}

fn statistics(s: &State, f: Option<&Facts>, ui: &mut Ui) {
    let Some(v) = f.and_then(|f| f.values.as_ref()) else {
        return note(ui, "No values yet.");
    };
    let u = unit(s.kind);
    let n = |v: f64| format!("{} {u}", number(v));
    line(
        ui,
        "Mean",
        &n(v.mean),
        "Mean of the calibrated values. Every slice uses its own calibration.",
    );
    line(
        ui,
        "Standard Deviation",
        &n(v.deviation),
        "Spread of the values around the mean",
    );
    line(
        ui,
        "Median",
        &n(v.median),
        "Half of the voxels lie at or below",
    );
    line(
        ui,
        "Minimum … Maximum",
        &format!("{} … {}", number(v.min), n(v.max)),
        "Smallest and largest value",
    );
    line(
        ui,
        "5 % … 95 %",
        &format!("{} … {}", number(v.percentiles[0]), n(v.percentiles[3])),
        "Percentiles",
    );
    line(
        ui,
        "25 % … 75 %",
        &format!("{} … {}", number(v.percentiles[1]), n(v.percentiles[2])),
        "Percentiles",
    );
    if v.padding > 0 {
        warn(
            ui,
            &format!(
                "{} voxels are padding and have no value. They count for the volume.",
                grouped(v.padding)
            ),
        );
    }
    if s.kind != SeriesKind::VerifiedHuCt {
        note(
            ui,
            "Values without a unit, comparable only within this series.",
        );
    }
}

fn compared(s: &State, ui: &mut Ui) {
    let doc = s.doc();
    if doc.segments.len() < 2 {
        return note(ui, "Shown when there is more than one segment.");
    }
    let volume = |x: &Segment| {
        s.facts
            .get(&x.id)
            .and_then(|f| f.shape.as_ref())
            .map(|f| f.mm3)
    };
    let sum = s.totals.map(|t| t.1.union_mm3).filter(|v| *v > 0.0);
    for x in &doc.segments {
        ui.horizontal(|ui| {
            swatch(ui, x.color, 14.0);
            ui.add(egui::Label::new(RichText::new(&x.name).size(M.font_label)).truncate());
        });
        let v = volume(x).unwrap_or(0.0);
        let part = sum.map_or(String::new(), |t| format!("  {:.1} %", v / t * 100.0));
        line(
            ui,
            "",
            &format!("{}{part}", volume_text(v)),
            "Volume, and its part of all segments together",
        );
    }
    if let Some((_, t)) = s.totals {
        line(
            ui,
            "Together",
            &volume_text(t.union_mm3),
            "Every voxel counts once",
        );
        line(
            ui,
            "In more than one",
            &volume_text(t.shared_mm3),
            "Voxels that belong to several segments",
        );
    }
}

fn properties(s: &State, x: &Segment, ui: &mut Ui, acts: &mut Vec<Act>) {
    let mut name = x.name.clone();
    ui.label(
        RichText::new("Name")
            .size(M.font_label)
            .color(P.text_secondary),
    );
    if ui
        .add(
            egui::TextEdit::singleline(&mut name)
                .char_limit(64)
                .desired_width(f32::INFINITY),
        )
        .changed()
    {
        acts.push(Act::Name(x.id, name));
    }
    let mut group = x.group.clone();
    ui.label(
        RichText::new("Group")
            .size(M.font_label)
            .color(P.text_secondary),
    );
    let r = ui.add(
        egui::TextEdit::singleline(&mut group)
            .char_limit(64)
            .hint_text("None")
            .desired_width(f32::INFINITY),
    );
    if r.changed() {
        acts.push(Act::Group(x.id, group));
    }
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Color")
                .size(M.font_label)
                .color(P.text_secondary),
        );
        let mut c = x.color;
        if ui.color_edit_button_srgb(&mut c).changed() {
            acts.push(Act::Color(x.id, c));
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(1.0);
        for c in lean_volumetry::doc::COLORS {
            if swatch(ui, c, 18.0).clicked() {
                acts.push(Act::Color(x.id, c));
            }
        }
    });
    let mut a = f64::from(x.opacity);
    slider(
        ui,
        "Opacity",
        &mut a,
        (0.05, 1.0),
        "",
        "On the slices and in 3D",
    );
    if (a - f64::from(x.opacity)).abs() > 1e-6 {
        acts.push(Act::Opacity(x.id, a as f32));
    }
    if x.open() > 0 {
        let r = ui.add(theme::primary("Accept Calculated Slices"));
        if pressed(
            ui,
            "Accept Calculated Slices",
            r,
            "You have checked the calculated slices",
        ) {
            acts.push(Act::AcceptSlices);
        }
    }
    let kept = |m: &Mask| grouped(m.count());
    if !x.keep.is_empty() || !x.veto.is_empty() {
        note(
            ui,
            &format!(
                "Corrections by hand: {} voxels kept, {} kept out. Automatic tools respect them.",
                kept(&x.keep),
                kept(&x.veto)
            ),
        );
    }
    let bytes = s.history.bytes() as f64 / 1048576.0;
    note(
        ui,
        &format!("{} steps can be undone ({bytes:.1} MB)", s.history.steps()),
    );
}

// --- the bar at the bottom ---

pub(super) fn status(w: &VolumetryWindow, s: &State, root: &mut Ui) {
    Panel::bottom("volumetry-status")
        .exact_size(24.0)
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(P.surface)
                .inner_margin(egui::Margin::symmetric(8, 2)),
        )
        .show(root, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let say = |ui: &mut Ui, t: String, c: Color32| {
                    ui.add(
                        egui::Label::new(RichText::new(t).size(M.font_small).color(c))
                            .selectable(false),
                    );
                };
                let (axis, at) = s.slice();
                let n = s.source.grid.n()[axis];
                say(
                    ui,
                    format!("{} {}/{n}", s.last_flat.name(), at + 1),
                    P.text_secondary,
                );
                if let Some((place, value)) = w.under_pointer(s) {
                    say(
                        ui,
                        format!("{:.1}, {:.1}, {:.1} mm", place.x, place.y, place.z),
                        P.text_secondary,
                    );
                    say(
                        ui,
                        value.map_or("padding".into(), |v| {
                            format!("{} {}", number(f64::from(v)), unit(s.kind))
                        }),
                        P.text,
                    );
                }
                if let Some(x) = s.current() {
                    say(
                        ui,
                        x.name.clone(),
                        Color32::from_rgb(x.color[0], x.color[1], x.color[2]),
                    );
                }
                let mut tool = s.tool.name().to_string();
                if s.tool.is_brush() {
                    tool += &format!(
                        " · {:.1} mm {}",
                        s.radius() * 2.0,
                        if s.options.solid { "3D" } else { "2D" }
                    );
                }
                say(ui, tool, P.text_secondary);
                if s.busy() {
                    say(ui, "Calculating… Esc stops it".into(), P.accent);
                } else if !s.note.is_empty() {
                    let c = if s.trouble { P.warning } else { P.text };
                    ui.add(
                        egui::Label::new(RichText::new(&s.note).size(M.font_small).color(c))
                            .truncate(),
                    )
                    .on_hover_text(&s.note);
                }
            });
        });
}
