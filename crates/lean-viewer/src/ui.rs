//! The layout with egui. The image area is left transparent; pixels are drawn in a separate pass.

use egui::{Align2, Color32, FontId, Id, Pos2, Sense, Stroke, StrokeKind, Ui, Vec2};

use std::time::{Duration, Instant};

use winit::keyboard::{Key, NamedKey};

use crate::app::{Act, App, Dialog, Shown, TurnOp};
use crate::icons::{self, Icon as Glyph};
use crate::input::Tool;
use crate::link;
use crate::measure::Kind;
use crate::pane::{self, MAX};
use crate::presets::{self, PresetRef};
use crate::theme::{self, M, P, State};
use crate::view::{self, Rect};

/// The reference line, region and group colors of C++.
const REFERENCE: Color32 = Color32::from_rgb(80, 230, 190);
const REGION: Color32 = Color32::from_rgb(255, 184, 77);
const GROUP: Color32 = Color32::from_rgb(245, 198, 82);

pub struct Preset {
    pub name: &'static str,
    /// `(level, width)`.
    pub window: Option<(f64, f64)>,
}

macro_rules! presets {
    ($($n:literal $w:expr),*) => { &[$(Preset { name: $n, window: $w }),*] };
}

pub const PRESETS: &[Preset] = presets!(
    "DICOM / Auto" None,
    "Brain" Some((40.0, 80.0)),
    "Subdural" Some((75.0, 215.0)),
    "Stroke" Some((45.0, 60.0)),
    "Lung Parenchyma" Some((-600.0, 1500.0)),
    "Mediastinum" Some((50.0, 350.0)),
    "Bone" Some((400.0, 1800.0)),
    "Liver" Some((60.0, 150.0)),
    "Soft Tissue" Some((40.0, 400.0)),
    "MIP" Some((150.0, 500.0))
);

/// Grid picker: hovering only previews; a click or Enter applies, Esc cancels.
#[derive(Debug, Clone, Copy)]
pub struct Picker {
    pub preview: (usize, usize),
    /// `Some`: the "Tile Slices" picker; if it is not empty, the reason the series is not suitable.
    pub sheet: Option<Option<&'static str>>,
    /// The cursor entered the button or the window: from now on it can close by itself when the
    /// cursor leaves.
    entered: bool,
    left: Option<Instant>,
}

impl Picker {
    pub fn new(current: (usize, usize)) -> Self {
        Self {
            preview: current,
            sheet: None,
            entered: false,
            left: None,
        }
    }

    /// The Tile Slices picker.
    pub fn sheet(current: (usize, usize), blocked: Option<&'static str>) -> Self {
        Self {
            sheet: Some(blocked),
            ..Self::new(current)
        }
    }

    /// Command of the selected size; none if the series is not suitable.
    pub fn choose(&self, rows: usize, columns: usize) -> Option<Act> {
        match self.sheet {
            None => Some(Act::Layout(rows, columns)),
            Some(None) => Some(Act::Sheet(crate::app::SheetAct::Grid(rows, columns))),
            Some(Some(_)) => None,
        }
    }

    /// The arrow keys move the preview; Enter and Space return the grid to apply.
    pub fn key(&mut self, key: &Key) -> Option<(usize, usize)> {
        let (rows, columns) = &mut self.preview;
        match key {
            Key::Named(NamedKey::ArrowUp) => *rows = (*rows - 1).max(1),
            Key::Named(NamedKey::ArrowDown) => *rows = (*rows + 1).min(MAX),
            Key::Named(NamedKey::ArrowLeft) => *columns = (*columns - 1).max(1),
            Key::Named(NamedKey::ArrowRight) => *columns = (*columns + 1).min(MAX),
            Key::Named(NamedKey::Enter | NamedKey::Space) => return Some(self.preview),
            _ => {}
        }
        None
    }
}

/// Screen position of the picker cells (a name for test clicks only).
const PICKER_CELLS: [[&str; MAX]; MAX] = [
    ["grid-1x1", "grid-1x2", "grid-1x3"],
    ["grid-2x1", "grid-2x2", "grid-2x3"],
    ["grid-3x1", "grid-3x2", "grid-3x3"],
];

fn picker(app: &mut App, ctx: &egui::Context, acts: &mut Vec<Act>) {
    let Some(mut state) = app.picker else { return };
    let button = app.picker_button[usize::from(state.sheet.is_some())];
    // The dot is on the active layout: the normal grid or the tiled view, whichever is on screen.
    let grid = (app.sheet.is_some() == state.sheet.is_some()).then_some(app.grid);
    let blocked = state.sheet.flatten();
    let area = egui::Area::new(Id::unique("layout_picker"))
        .order(egui::Order::Foreground)
        .fixed_pos(button.left_bottom())
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                let (r, c) = state.preview;
                ui.label(if state.sheet.is_some() {
                    format!("Tile Slices · {r} × {c}")
                } else {
                    format!("{r} rows × {c} columns")
                });
                if let Some(why) = blocked {
                    let text = egui::RichText::new(why).size(M.font_small).color(P.warning);
                    ui.scope(|ui| {
                        ui.set_max_width(172.0);
                        ui.add(egui::Label::new(text).wrap());
                    });
                }
                ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                for row in 1..=MAX {
                    ui.horizontal(|ui| {
                        for column in 1..=MAX {
                            let (r, response) =
                                ui.allocate_exact_size(Vec2::splat(38.0), Sense::click());
                            if response.hovered() && blocked.is_none() {
                                state.preview = (row, column);
                            }
                            let on = blocked.is_none()
                                && row <= state.preview.0
                                && column <= state.preview.1;
                            ui.painter()
                                .rect_filled(r, 4.0, if on { P.accent } else { P.raised });
                            app.hits.push((PICKER_CELLS[row - 1][column - 1], r));
                            if Some((row, column)) == grid {
                                ui.painter().circle_filled(r.center(), 4.0, P.text);
                            }
                            if response.clicked() {
                                acts.extend(state.choose(row, column));
                            }
                        }
                    });
                }
            });
        });
    let over = ctx
        .pointer_latest_pos()
        .is_some_and(|p| button.contains(p) || area.response.rect.expand(4.0).contains(p));
    let outside_press = !over && ctx.input(|i| i.pointer.any_pressed());
    if over {
        (state.entered, state.left) = (true, None);
    } else if state.entered {
        state.left.get_or_insert_with(Instant::now);
        ctx.request_repaint_after(Duration::from_millis(160));
    }
    let expired = state
        .left
        .is_some_and(|t| t.elapsed() >= Duration::from_millis(160));
    app.picker = (!outside_press && !expired).then_some(state);
}

pub fn state(ctx: &egui::Context, window: &winit::window::Window) -> egui_winit::State {
    egui_winit::State::new(
        ctx.clone(),
        egui::ViewportId::ROOT,
        window,
        Some(window.scale_factor() as f32),
        None,
        Some(2048),
    )
}

pub fn install(ctx: &egui::Context, font: Vec<u8>) {
    let mut fonts = egui::FontDefinitions::empty();
    fonts.font_data.insert(
        "ui".into(),
        std::sync::Arc::new(egui::FontData::from_owned(font)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.insert(family, vec!["ui".into()]);
    }
    ctx.set_fonts(fonts);
    theme::install(ctx);
}

#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Chevron,
    Sep,
    Combo,
    /// The cine speed slider (1–60 frames per second).
    Speed,
    Text(&'static str),
    Open,
    Scroll,
    Window,
    Pan,
    Zoom,
    BoxZoom,
    Ruler,
    Clear,
    Reset,
    Fit,
    Invert,
    Play,
    RotateRight,
    Angle,
    RotateLeft,
    MirrorV,
    MirrorH,
    Grid,
    Sheet,
    Cross,
    Link,
    Gear,
    Info,
    /// A tool that is not on the default bar but can be added.
    Undo,
    /// The save group (picture and diskette icons; the file formats are PNG and original DICOM).
    SavePng,
    SaveDicom,
}

struct Item {
    icon: Icon,
    label: &'static str,
    /// `None`: not available (disabled).
    act: Option<Act>,
    /// A small number overflows last.
    rank: u8,
}

const fn item(icon: Icon, label: &'static str, act: Option<Act>, rank: u8) -> Item {
    Item {
        icon,
        label,
        act,
        rank,
    }
}

/// The tool order (without the institutional buttons).
const ITEMS: &[Item] = &[
    item(Icon::Open, "Open Folder", Some(Act::Open), 0),
    item(Icon::Sep, "", None, 0),
    item(
        Icon::Scroll,
        "Scroll Slices",
        Some(Act::Tool(Tool::Scroll)),
        0,
    ),
    item(
        Icon::Window,
        "Window/Level (W/L)",
        Some(Act::Tool(Tool::Window)),
        0,
    ),
    item(Icon::Pan, "Pan", Some(Act::Tool(Tool::Pan)), 0),
    item(Icon::Zoom, "Zoom", Some(Act::Tool(Tool::Zoom)), 1),
    item(Icon::BoxZoom, "Area Zoom", Some(Act::BoxZoom), 1),
    item(
        Icon::Ruler,
        "Measure",
        Some(Act::Tool(Tool::Measure(Kind::Length))),
        3,
    ),
    item(Icon::Chevron, "Measurement menu", Some(Act::MeasureMenu), 3),
    item(
        Icon::Clear,
        "Delete all measurements and markers in the study",
        Some(Act::ClearStudy),
        5,
    ),
    item(Icon::Sep, "", None, 0),
    item(Icon::Combo, "Window preset", None, 0),
    item(Icon::Reset, "Reset View", Some(Act::Reset), 0),
    item(Icon::Fit, "Fit to Window", Some(Act::Fit), 1),
    item(Icon::Invert, "Invert Grayscale", Some(Act::Invert), 2),
    item(Icon::Play, "Play / Stop Cine", Some(Act::Cine), 4),
    item(Icon::Speed, "Cine speed", None, 4),
    item(Icon::Sep, "", None, 6),
    item(
        Icon::RotateRight,
        "Rotate 90° Right",
        Some(Act::Turn(TurnOp::Right)),
        6,
    ),
    item(
        Icon::Angle,
        "Free rotation · hold the button and drag around the center",
        Some(Act::FineRotate),
        6,
    ),
    item(
        Icon::RotateLeft,
        "Rotate 90° Left",
        Some(Act::Turn(TurnOp::Left)),
        6,
    ),
    item(
        Icon::MirrorV,
        "Flip Vertical · Top / Bottom",
        Some(Act::Turn(TurnOp::MirrorV)),
        6,
    ),
    item(
        Icon::MirrorH,
        "Flip Horizontal · Left / Right",
        Some(Act::Turn(TurnOp::MirrorH)),
        6,
    ),
    item(Icon::Sep, "", None, 4),
    item(
        Icon::Grid,
        "Split Screen · choose rows and columns in the grid",
        Some(Act::Picker),
        4,
    ),
    item(
        Icon::Sheet,
        "Tile Slices · lay out the slices of the selected series in order",
        Some(Act::Sheet(crate::app::SheetAct::Picker)),
        4,
    ),
    item(Icon::Cross, "Reference Lines", Some(Act::Lines), 5),
    item(
        Icon::Link,
        "Equal slice steps in the same plane (Tab)",
        Some(Act::Sync),
        5,
    ),
    item(Icon::Sep, "", None, 3),
    item(
        Icon::Text("MPR"),
        "MPR — Multiplanar Reconstruction",
        Some(Act::Mpr),
        3,
    ),
    item(Icon::Text(MIP_TEXT), MIP_TEXT, Some(Act::Mip), 3),
    item(
        Icon::Text(VOLUMETRY_TEXT),
        VOLUMETRY_TEXT,
        Some(Act::Volumetry),
        3,
    ),
    item(
        Icon::Text(CINEMATIC_TEXT),
        CINEMATIC_TEXT,
        Some(Act::Cinematic),
        3,
    ),
    item(Icon::Text(VESSEL_TEXT), VESSEL_TEXT, Some(Act::Vessel), 3),
    item(Icon::Text(ENDO_TEXT), ENDO_TEXT, Some(Act::Endo), 3),
    item(Icon::Sep, "", None, 4),
    item(Icon::Gear, "Settings", Some(Act::Settings), 4),
    item(
        Icon::Info,
        "DICOM information of the active image",
        Some(Act::DicomInfo),
        5,
    ),
    // The save group (PNG, DICOM from left to right) is directly to the right of the last tool
    // group; it overflows last.
    item(Icon::Sep, "", None, 0),
    item(
        Icon::SavePng,
        "Save as PNG",
        Some(Act::Export(crate::app::ExportKind::Png)),
        0,
    ),
    item(
        Icon::SaveDicom,
        "Export DICOM",
        Some(Act::Export(crate::app::ExportKind::Dicom)),
        0,
    ),
];

/// Tools that are not on the default bar and can be added in Settings.
const EXTRA_ITEMS: &[Item] = &[item(
    Icon::Undo,
    "Undo Last Measurement",
    Some(Act::Undo),
    5,
)];

/// Identity of the item in the toolbar layout (`toolbar::TOOLS`). The measurement button and its
/// menu arrow are one tool.
fn tool_id(it: &Item) -> Option<&'static str> {
    Some(match it.icon {
        Icon::Sep => return None,
        Icon::SavePng | Icon::SaveDicom => crate::toolbar::SAVE,
        Icon::Open => "open",
        Icon::Scroll => "scroll",
        Icon::Window => "window",
        Icon::Pan => "pan",
        Icon::Zoom => "zoom",
        Icon::BoxZoom => "boxzoom",
        Icon::Ruler | Icon::Chevron => "measure",
        Icon::Clear => "clear",
        Icon::Combo => "preset",
        Icon::Reset => "reset",
        Icon::Fit => "fit",
        Icon::Invert => "invert",
        Icon::Play => "cine",
        Icon::Speed => "speed",
        Icon::RotateRight => "rot.right",
        Icon::Angle => "rot.fine",
        Icon::RotateLeft => "rot.left",
        Icon::MirrorV => "mirror.v",
        Icon::MirrorH => "mirror.h",
        Icon::Grid => "grid",
        Icon::Sheet => "sheet",
        Icon::Cross => "lines",
        Icon::Link => "sync",
        Icon::Text("MPR") => "mpr",
        Icon::Text(CINEMATIC_TEXT) => "cinematic",
        Icon::Text(VESSEL_TEXT) => "vessel",
        Icon::Text(VOLUMETRY_TEXT) => "volumetry",
        Icon::Text(ENDO_TEXT) => "endo",
        Icon::Text(_) => "mip",
        Icon::Gear => "settings",
        Icon::Info => "info",
        Icon::Undo => "undo",
    })
}

/// Layout separator: it overflows together with its own group.
const fn separator(rank: u8) -> Item {
    item(Icon::Sep, "", None, rank)
}
const SEPARATORS: [Item; 7] = [
    separator(0),
    separator(1),
    separator(2),
    separator(3),
    separator(4),
    separator(5),
    separator(6),
];

/// The bar items by the layout of the profile. The default layout is the original bar itself (the
/// same items, the same overflow order); in a custom layout a separator overflows together with the
/// last-overflowing tool of the group that follows it.
fn laid_out(layout: &crate::toolbar::Layout) -> Vec<&'static Item> {
    if layout.is_default() {
        return ITEMS.iter().collect();
    }
    let of = |id: &'static str| {
        ITEMS
            .iter()
            .chain(EXTRA_ITEMS)
            .filter(move |it| tool_id(it) == Some(id))
    };
    let slots = layout.slots();
    let mut out: Vec<&'static Item> = Vec::new();
    for (i, slot) in slots.iter().enumerate() {
        if *slot == crate::toolbar::SEP {
            let rank = slots[i + 1..]
                .iter()
                .take_while(|s| **s != crate::toolbar::SEP)
                .flat_map(|s| of(s))
                .map(|it| it.rank)
                .min()
                .unwrap_or(0);
            out.push(&SEPARATORS[usize::from(rank).min(SEPARATORS.len() - 1)]);
        } else {
            out.extend(of(slot));
        }
    }
    out
}

/// The items of the tools that are not on the bar (the "Hidden Tools" section of the overflow
/// menu).
fn hidden_items(layout: &crate::toolbar::Layout) -> Vec<&'static Item> {
    ITEMS
        .iter()
        .chain(EXTRA_ITEMS)
        .filter(|it| tool_id(it).is_some_and(|id| !layout.shows(id)))
        .collect()
}

/// Icon of a tool for the toolbar editor in Settings.
pub fn tool_glyph(id: &str) -> Option<Glyph> {
    ITEMS
        .iter()
        .chain(EXTRA_ITEMS)
        .find(|it| tool_id(it) == Some(id))
        .and_then(|it| glyph(it.icon, Kind::Length))
}

/// Visible name of the combined window button (the command identity `mip` does not change).
pub(crate) const MIP_TEXT: &str = "3D / MIP / MinIP";
/// A separate window, a separate button.
pub(crate) const CINEMATIC_TEXT: &str = crate::cinematic::NAME;
pub(crate) const VESSEL_TEXT: &str = crate::vessel::NAME;
pub(crate) const VOLUMETRY_TEXT: &str = crate::volumetry::NAME;
pub(crate) const ENDO_TEXT: &str = crate::endo::NAME;

/// The technical text color of C++, `QColor(80, 216, 180, 235)`.
const TECHNICAL: Color32 = Color32::from_rgba_premultiplied(74, 199, 166, 235);

/// The slider and the "30 /s" text.
const SPEED_WIDTH: f32 = 82.0;

/// Cine speed (C++ `CineSpeedSlider`; 1–60, with a "%1 /s" text and a tooltip that states the
/// target).
fn speed(app: &mut App, ui: &mut Ui, acts: &mut Vec<Act>) {
    use crate::cine::{MAX_FPS, MIN_FPS};
    let mut fps = app.cine.fps();
    let r = ui
        .scope(|ui| {
            ui.spacing_mut().slider_width = SPEED_WIDTH - 40.0;
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::Slider::new(&mut fps, MIN_FPS..=MAX_FPS)
                        .show_value(false)
                        .step_by(1.0),
                );
                ui.add_space(M.space[2]);
                ui.label(
                    egui::RichText::new(format!("{fps} fps"))
                        .size(M.font_small)
                        .color(P.muted),
                );
                r
            })
            .inner
        })
        .inner;
    app.hits.push(("Cine speed", r.rect));
    r.on_hover_text(format!(
        "Cine target: {fps} fps · {MIN_FPS}–{MAX_FPS}\nThe real speed is in the status bar \
         (presented frames)"
    ));
    if fps != app.cine.fps() {
        acts.push(Act::CineSpeed(fps));
    }
}

fn width(ui: &Ui, icon: Icon) -> f32 {
    match icon {
        Icon::Sep => M.space[3] + 1.0,
        Icon::Combo => 132.0 + 2.0 * M.space[0],
        Icon::Speed => SPEED_WIDTH + M.space[2],
        Icon::Chevron => 18.0,
        Icon::Text(t) => text_button_width(ui, t),
        _ => M.button,
    }
}

/// The width of a text button with an icon is measured with the current font (`theme::button`
/// layout: body edge 1, left padding, icon, gap, text, right padding). The name is not clipped at
/// any scale.
fn text_button_width(ui: &Ui, text: &str) -> f32 {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_string(), FontId::proportional(M.font_base), P.text);
    (2.0 + M.space[2] + M.icon + M.space[1] + galley.size().x + M.space[2]).ceil()
}

/// Design icon of a tool button. The measurement button shows the measurement tool selected last.
fn glyph(icon: Icon, last: Kind) -> Option<Glyph> {
    Some(match icon {
        Icon::Sep | Icon::Combo | Icon::Speed => return None,
        Icon::Chevron => Glyph::ChevronDown,
        Icon::Text("MPR") => Glyph::Mpr,
        Icon::Text(CINEMATIC_TEXT) => Glyph::Cinematic,
        Icon::Text(VESSEL_TEXT) => Glyph::Vessel,
        Icon::Text(VOLUMETRY_TEXT) => Glyph::Volumetry,
        Icon::Text(ENDO_TEXT) => Glyph::Endo,
        Icon::Text(_) => Glyph::Mip,
        Icon::Open => Glyph::FolderOpen,
        Icon::Scroll => Glyph::SliceScroll,
        Icon::Window => Glyph::WindowLevel,
        Icon::Pan => Glyph::Pan,
        Icon::Zoom => Glyph::Zoom,
        Icon::BoxZoom => Glyph::AreaZoom,
        Icon::Ruler => kind_glyph(last),
        Icon::Clear => Glyph::Erase,
        Icon::Reset => Glyph::Reset,
        Icon::Fit => Glyph::Fit,
        Icon::Invert => Glyph::Invert,
        Icon::Play => Glyph::Cine,
        Icon::RotateRight => Glyph::Rotate,
        Icon::Angle => Glyph::RotateFine,
        Icon::RotateLeft => Glyph::RotateLeft,
        Icon::MirrorV => Glyph::MirrorVertical,
        Icon::MirrorH => Glyph::MirrorHorizontal,
        Icon::Grid => Glyph::Layout2x2,
        Icon::Sheet => Glyph::SheetGrid,
        Icon::Cross => Glyph::ReferenceLines,
        Icon::Link => Glyph::SyncScroll,
        Icon::Gear => Glyph::Settings,
        Icon::Info => Glyph::Info,
        Icon::Undo => Glyph::Undo,
        Icon::SavePng => Glyph::ImageFile,
        Icon::SaveDicom => Glyph::SaveDisk,
    })
}

fn kind_glyph(kind: Kind) -> Glyph {
    match kind {
        Kind::Length => Glyph::MeasureLength,
        Kind::Angle => Glyph::MeasureAngle,
        Kind::Cobb => Glyph::MeasureCobb,
        Kind::Ellipse => Glyph::RoiEllipse,
        Kind::Rectangle => Glyph::RoiRectangle,
        Kind::Polygon => Glyph::RoiPolygon,
        Kind::RectMark => Glyph::MarkRect,
        Kind::OvalMark => Glyph::MarkOval,
    }
}

/// The shortcut assigned to an action: tooltip, menu and keyboard read the same mapping.
/// A count with its noun: "1 slice", "20 slices".
fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn key_text(app: &App, act: Option<Act>) -> Option<String> {
    act.and_then(|a| app.keys.chord_for(a))
        .map(|k| k.to_string())
}

/// Name and, if assigned, shortcut: "Pan (P)".
fn with_key(app: &App, name: &str, act: Option<Act>) -> String {
    match key_text(app, act) {
        Some(k) => format!("{name} ({k})"),
        None => name.to_string(),
    }
}

/// Tool tooltip: name and current shortcut, and the reason if it is disabled.
fn tip(app: &App, it: &Item, on: bool) -> String {
    let what = match it.act {
        Some(Act::Mpr) => {
            "MPR — multiplanar reconstruction (including oblique) in a separate window. For 3D, \
             MIP and MinIP use the 3D / MIP / MinIP button"
        }
        Some(Act::Mip) => {
            "3D / MIP / MinIP · one window: 3D Shaded Surface (shown first), MIP and MinIP; \
             separate from MPR (MPR button)"
        }
        Some(Act::Endo) => {
            "Virtual Endoscopy (experimental) · virtual bronchoscopy: look from inside the airway \
             on CT and enter its branches"
        }
        Some(Act::Volumetry) => {
            "Volumetry (experimental) · mark structures by hand or with smart tools, see them in 3D \
             and measure their volume"
        }
        Some(Act::Vessel) => {
            "Vessel Analysis (experimental) · move along a vessel and examine cross-sections and \
             lumen measurements"
        }
        Some(Act::Cinematic) => {
            "Cinematic Render · separate window: photorealistic 3D with computed light and \
             shadow. Does not change the classic 3D settings"
        }
        _ => it.label,
    };
    let what = with_key(app, what, it.act);
    // One line of usage for a continuous tool.
    let what = match it.act {
        Some(Act::Picker) if app.sheet.is_none() && on => {
            format!("{what}\nNow: {} × {}", app.grid.0, app.grid.1)
        }
        Some(Act::Sheet(_)) if app.sheet.is_some() => {
            format!("{what}\nNow: {} × {} tiled", app.grid.0, app.grid.1)
        }
        Some(Act::Tool(Tool::Scroll)) => format!("{what}\nDrag or wheel: change the slice"),
        Some(Act::Tool(Tool::Window)) => format!("{what}\nDrag: window width and level"),
        Some(Act::Tool(Tool::Pan)) => format!("{what}\nDrag: move the image"),
        Some(Act::Tool(Tool::Zoom)) => format!("{what}\nDrag: zoom in / out"),
        _ => what,
    };
    if it.act.is_none() {
        format!("{what}\nNot available in this version")
    } else if it.act == Some(Act::Cine) && !on {
        format!(
            "{what}\nUnavailable: {}",
            app.cine_blocked().unwrap_or("Open a study first")
        )
    } else if on {
        what.to_string()
    } else if it.act == Some(Act::Invert) && app.color_in(app.active) {
        format!("{what}\nUnavailable: {}", crate::app::COLOR_GRAY)
    } else if matches!(
        it.act,
        Some(Act::Mpr | Act::Mip | Act::Volumetry | Act::Cinematic | Act::Vessel | Act::Endo)
    ) {
        format!("{what}\nUnavailable: {}", app.mpr_reason())
    } else {
        format!("{what}\nOpen a study first")
    }
}

fn selected(app: &App, act: Option<Act>) -> bool {
    match act {
        Some(Act::Tool(Tool::Measure(_))) => matches!(app.tool, Tool::Measure(_)) && !app.box_armed,
        Some(Act::Tool(t)) => app.tool == t && !app.box_armed,
        Some(Act::BoxZoom) => app.box_armed,
        Some(Act::FineRotate) => app.fine_armed,
        Some(Act::Invert) => app.pane().look.invert,
        Some(Act::Picker) => app.picker.is_some_and(|p| p.sheet.is_none()),
        Some(Act::Sheet(_)) => app.sheet.is_some() || app.picker.is_some_and(|p| p.sheet.is_some()),
        Some(Act::Sync) => app.link.sync,
        Some(Act::Lines) => app.link.lines,
        Some(Act::Mpr) => app.mpr.is_open(),
        Some(Act::Mip) => app.slab.window.is_some(),
        Some(Act::Cinematic) => app.cinematic.window.is_some(),
        Some(Act::Vessel) => app.vessel.window.is_some(),
        Some(Act::Volumetry) => app.volumetry.window.is_some(),
        Some(Act::Endo) => app.endo.window.is_some(),
        Some(Act::Cine) => app.cine.playing().is_some(),
        _ => false,
    }
}

/// Tool availability: the overflow menu and the bar use the SAME rule.
fn enabled(app: &App, act: Option<Act>) -> bool {
    match act {
        None => false,
        Some(Act::Open | Act::Settings) => true,
        Some(Act::Mpr) => app.mpr_enabled(),
        // MIP / MinIP / 3D only on a regular volume (the experimental variable-spacing path does
        // not open them).
        Some(Act::Mip | Act::Volumetry | Act::Cinematic | Act::Vessel | Act::Endo) => {
            app.mpr_regular_enabled()
        }
        // While playing it can always be stopped.
        Some(Act::Cine) => app.cine.playing().is_some() || app.cine_blocked().is_none(),
        // No gray inversion in a color pane (the reason is in the tooltip).
        Some(Act::Invert) => app.study.is_some() && !app.color_in(app.active),
        Some(_) => app.study.is_some(),
    }
}

fn combo(app: &App, ui: &mut Ui, acts: &mut Vec<Act>) {
    let color = app.color_in(app.active);
    ui.add_enabled_ui(app.study.is_some() && !color, |ui| {
        let preset = app.pane().look.preset;
        let combo = egui::ComboBox::from_id_salt("preset");
        // Gray presets are off in a color pane; the reason is in the tooltip.
        let combo = if color {
            combo.selected_text("Color")
        } else {
            combo.selected_text(presets::name(preset))
        };
        combo
            .width(132.0)
            .show_ui(ui, |ui| {
                ui.set_min_width(190.0);
                let builtins = PRESETS.len();
                let entries = presets::entries();
                // The first row of the C++ list.
                if ui.button("Enter Manually…").clicked() {
                    acts.push(Act::ManualWindow);
                    ui.close();
                }
                ui.separator();
                let mut row = |ui: &mut Ui, r: PresetRef, name: &str, star: bool| {
                    let key = key_text(app, Some(Act::Preset(r))).unwrap_or_default();
                    let text = if star {
                        format!("{name} · favorite")
                    } else {
                        name.to_string()
                    };
                    let button = egui::Button::new(text)
                        .selected(r == preset)
                        .shortcut_text(key);
                    if ui.add(button).clicked() {
                        acts.push(Act::Preset(r));
                        ui.close();
                    }
                };
                // The favorites of the profile are at the top in their own order; the list stays
                // below unchanged.
                let favorites: Vec<_> = app
                    .favorites
                    .iter()
                    .filter_map(|f| entries.iter().find(|e| e.0 == *f))
                    .collect();
                for (r, name) in &favorites {
                    row(ui, *r, name, true);
                }
                if !favorites.is_empty() {
                    ui.separator();
                }
                for (i, (r, name)) in entries.iter().enumerate() {
                    if i == builtins {
                        ui.separator();
                    }
                    row(ui, *r, name, false);
                }
            })
            .response
            .on_disabled_hover_text(crate::app::COLOR_GRAY);
    });
}

/// A tool row in the overflow menu: the same availability rule as the bar, the shortcut and the
/// right-button assignment.
fn menu_item(app: &mut App, ui: &mut Ui, it: &Item, acts: &mut Vec<Act>) {
    match it.icon {
        Icon::Sep => {
            ui.separator();
        }
        Icon::Combo => combo(app, ui, acts),
        Icon::Speed => speed(app, ui, acts),
        Icon::Chevron => {
            if enabled(app, it.act) {
                ui.menu_button(it.label, |ui| measure_menu(app, ui, acts));
            }
        }
        _ => {
            let on = enabled(app, it.act);
            let label = match it.icon {
                Icon::Text("MPR") => "MPR — Multiplanar Reconstruction",
                _ => it.label,
            };
            // The right-button state and right-click assignment are in the overflow menu too.
            let assign = right_tool_of(app, it).filter(|t| on && t.right_assignable());
            let key = key_text(app, it.act).unwrap_or_default();
            let key = match assign {
                Some(t) if right_marked(app, t) => {
                    if key.is_empty() {
                        "right button".to_string()
                    } else {
                        format!("{key} · right button")
                    }
                }
                _ => key,
            };
            let button = egui::Button::new(label)
                .selected(selected(app, it.act))
                .shortcut_text(key);
            let r = ui.add_enabled(on, button);
            let r = if on {
                r
            } else {
                r.on_disabled_hover_text(tip(app, it, on))
            };
            app.hits.push((it.label, r.rect));
            if r.clicked()
                && let Some(a) = it.act
            {
                acts.push(a);
                ui.close();
            }
            if let Some(t) = assign
                && r.secondary_clicked()
            {
                acts.push(Act::AssignRight(t));
                ui.close();
            }
        }
    }
}

/// Widths of the items. If the whole bar does not fit in `room`, "Cinematic Render" and "Vessel
/// Analysis" drop their text (as does Volumetry) and become icons only (the name is in the tooltip) and the groups move
/// closer; this way no other tool falls into the menu. If that is not enough, MPR and 3D / MIP /
/// MinIP are reduced to icons too, in that order.
fn bar_widths<'a>(ui: &Ui, items: impl Iterator<Item = &'a Item> + Clone, room: f32) -> Vec<f32> {
    let mut widths: Vec<f32> = items.clone().map(|i| width(ui, i.icon)).collect();
    if widths.iter().sum::<f32>() > room {
        for (w, i) in widths.iter_mut().zip(items.clone()) {
            match i.icon {
                Icon::Text(VOLUMETRY_TEXT | CINEMATIC_TEXT | VESSEL_TEXT | ENDO_TEXT) => {
                    *w = M.button
                }
                Icon::Sep => *w = M.space[1],
                _ => {}
            }
        }
        for name in ["MPR", MIP_TEXT] {
            if widths.iter().sum::<f32>() <= room {
                break;
            }
            for (w, i) in widths.iter_mut().zip(items.clone()) {
                if i.icon == Icon::Text(name) {
                    *w = M.button;
                }
            }
        }
    }
    widths
}

/// The button of the overflow menu, at the end of the toolbar.
pub(crate) const MORE_TEXT: &str = "···";

fn toolbar(app: &mut App, ui: &mut Ui, acts: &mut Vec<Act>) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let height = M.toolbar - 8.0;
        // The tools and their order come from the layout of the active profile; the command and
        // shortcut of a hidden tool keep working, and the tool itself stays in the overflow menu.
        let items: Vec<&Item> = laid_out(&app.toolbar);
        let hidden = hidden_items(&app.toolbar);
        // On the default bar the menu appears only when there is overflow; if the user has hidden a
        // tool it is always visible, so that the tool stays reachable.
        let hid_default = crate::toolbar::DEFAULT
            .iter()
            .any(|id| *id != crate::toolbar::SEP && !app.toolbar.shows(id));
        let room = ui.available_width();
        let widths = bar_widths(ui, items.iter().copied(), room);
        let ranks: Vec<u8> = items.iter().map(|i| i.rank).collect();
        // If the menu button will always be visible, its place is reserved from the start.
        let shown = if hid_default {
            view::visible(room - M.button, &widths, &ranks, 0.0)
        } else {
            view::visible(room, &widths, &ranks, M.button)
        };
        // Every tool group is in its own well; a gap between wells instead of a separator line.
        let mut well: Option<(egui::layers::ShapeIdx, f32)> = None;
        let placed = items.iter().zip(&widths).zip(&shown);
        for ((it, w), _) in placed.filter(|(_, s)| **s) {
            if it.icon == Icon::Sep {
                close_well(ui, well.take(), height);
                ui.add_space(*w);
                continue;
            }
            if well.is_none() {
                well = Some((ui.painter().add(egui::Shape::Noop), ui.cursor().left()));
            }
            match it.icon {
                Icon::Sep => {}
                Icon::Chevron => {
                    let on = enabled(app, it.act);
                    let response = theme::button(
                        ui,
                        glyph(it.icon, app.last_measure),
                        None,
                        Vec2::new(width(ui, it.icon), height),
                        State {
                            enabled: on,
                            selected: false,
                        },
                    );
                    app.hits.push((it.label, response.rect));
                    if on {
                        egui::Popup::menu(&response).show(|ui| measure_menu(app, ui, acts));
                    }
                    response.on_hover_text(tip(app, it, on));
                }
                Icon::Combo => {
                    ui.add_space(M.space[0]);
                    combo(app, ui, acts);
                    ui.add_space(M.space[0]);
                }
                Icon::Speed => {
                    speed(app, ui, acts);
                    ui.add_space(M.space[2]);
                }
                _ => tool_button(app, ui, it, Vec2::new(*w, height), acts),
            }
        }
        close_well(ui, well.take(), height);
        if shown.iter().any(|s| !s) || hid_default {
            ui.add_space(M.space[1]);
            let more = ui
                .menu_button(MORE_TEXT, |ui| {
                    ui.set_min_width(220.0);
                    // It fits below the menu button and scrolls. When it did not fit it used to
                    // open over the button, and a second click at the same place ran the first row
                    // (delete all measurements).
                    let room = ui.ctx().content_rect().height() - M.toolbar - 2.0 * M.space[4];
                    let list = egui::ScrollArea::vertical()
                        .max_height((room - theme::MORE_ROW).max(120.0))
                        .show(ui, |ui| {
                            for (it, _) in items.iter().zip(&shown).filter(|(_, s)| !**s) {
                                menu_item(app, ui, it, acts);
                            }
                            if hid_default {
                                if shown.iter().any(|s| !s) {
                                    ui.separator();
                                }
                                ui.label(
                                    egui::RichText::new("Hidden Tools").small().color(P.muted),
                                );
                                for it in &hidden {
                                    menu_item(app, ui, it, acts);
                                }
                                ui.separator();
                                if ui.button("Edit Toolbar…").clicked() {
                                    acts.push(Act::SettingsAt(crate::settings::Cat::Toolbar));
                                    ui.close();
                                }
                            }
                        });
                    if theme::below(&list) > 0.0 {
                        ui.label(
                            egui::RichText::new("More commands below")
                                .size(M.font_small)
                                .color(P.muted),
                        );
                    }
                })
                .response
                .on_hover_text("More Tools");
            app.hits.push((MORE_TEXT, more.rect));
            for (k, id) in ["grid", "sheet"].into_iter().enumerate() {
                let on_bar = (items.iter().zip(&shown)).any(|(i, s)| *s && tool_id(i) == Some(id));
                if !on_bar {
                    app.picker_button[k] = more.rect;
                }
            }
        }
    });
}

/// Well of a tool group (`theme::close_well`).
fn close_well(ui: &Ui, well: Option<(egui::layers::ShapeIdx, f32)>, height: f32) {
    theme::close_well(ui, well, height);
}

/// An ordinary button on the bar (icon, or icon + text): tooltip, selection, right-click assignment
/// and grid picker.
fn tool_button(app: &mut App, ui: &mut Ui, it: &Item, size: Vec2, acts: &mut Vec<Act>) {
    let on = enabled(app, it.act);
    let text = match it.icon {
        // On a narrow bar, the icon only (`bar_widths`).
        Icon::Text(t) if size.x > M.button => Some(t),
        _ => None,
    };
    let response = theme::button(
        ui,
        glyph(it.icon, app.last_measure),
        text,
        size,
        State {
            enabled: on,
            selected: selected(app, it.act),
        },
    );
    // The name does not depend on the room: a button that shows only its icon is still called what
    // its tooltip says.
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, on, selected(app, it.act), it.label)
    });
    let r = response.rect;
    app.hits.push((it.label, r));
    // The measurement button shows the tool selected last; a right-click assigns it to the right
    // button.
    let act = match it.icon {
        Icon::Ruler => Some(Act::Tool(Tool::Measure(app.last_measure))),
        _ => it.act,
    };
    // A right-click on an interaction tool button assigns that tool to the right button (it starts
    // nothing on the image). The empty bar and the save, settings, MPR / 3D and command buttons
    // take no assignment; neither does a disabled button.
    let assign = right_tool_of(app, it).filter(|t| on && t.right_assignable());
    if let Some(t) = assign
        && response.secondary_clicked()
    {
        acts.push(Act::AssignRight(t));
    }
    let on_right = assign.is_some_and(|t| right_marked(app, t));
    if on_right {
        right_marker(ui, r);
    }
    let base = if it.icon == Icon::Ruler {
        format!(
            "{} · {}",
            it.label,
            with_key(app, app.last_measure.name(), act)
        )
    } else {
        tip(app, it, on)
    };
    let tip = match assign {
        Some(_) if on_right => format!("{base}\nActive on the right button"),
        Some(_) => format!("{base}\nRight-click: assign to the right button"),
        None => base,
    };
    // The grid button also opens on hover (original behavior).
    let picker = match it.icon {
        Icon::Grid => Some(0),
        Icon::Sheet => Some(1),
        _ => None,
    };
    if let Some(k) = picker {
        app.picker_button[k] = r;
        if !response.hovered() {
            app.picker_armed[k] = true;
        } else if on && app.picker_armed[k] && app.picker.is_none() {
            app.picker_armed[k] = false;
            acts.extend(it.act);
        }
    }
    let clicked = if picker.is_some() && app.picker.is_some() {
        response.clicked()
    } else {
        response.on_hover_text(tip).clicked()
    };
    if clicked && let Some(a) = act {
        acts.push(a);
    }
}

/// The tool of a button that can be assigned to the right button. The measurement button stands for
/// the measurement selected last.
fn right_tool_of(app: &App, it: &Item) -> Option<Tool> {
    match (it.icon, it.act) {
        (Icon::Ruler, _) => Some(Tool::Measure(app.last_measure)),
        (_, Some(Act::Tool(t))) => Some(t),
        _ => None,
    }
}

/// Does the button show the tool on the right button. The measurement button is marked while any
/// measurement is on the right button (the visible icon is the measurement selected last).
fn right_marked(app: &App, t: Tool) -> bool {
    match (t, app.right_tool) {
        (Tool::Measure(_), Tool::Measure(_)) => true,
        (a, b) => a == b,
    }
}

/// The right-button indicator. A small filled triangle in the BOTTOM-RIGHT corner of the button; it
/// does not cover the icon and has no hit area (paint only). The left tool keeps its selected
/// background; a button with both roles shows both.
pub(crate) fn right_marker(ui: &Ui, r: egui::Rect) {
    let s = (r.height() * 0.28).clamp(5.0, 9.0);
    let corner = r.right_bottom() - Vec2::splat(2.0);
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            corner,
            corner - Vec2::new(s, 0.0),
            corner - Vec2::new(0.0, s),
        ],
        P.warning,
        Stroke::NONE,
    ));
}

/// The measurement tools, two preferences and the delete commands. A right-click assigns the
/// numeric measurement tools to the right button.
fn measure_menu(app: &mut App, ui: &mut Ui, acts: &mut Vec<Act>) {
    for kind in Kind::ALL {
        if kind == Kind::RectMark {
            ui.separator();
        }
        let mine = app.right_tool == Tool::Measure(kind);
        let key = key_text(app, Some(Act::Tool(Tool::Measure(kind))));
        let right = match (mine, key) {
            (true, Some(k)) => format!("{k} · right button"),
            (true, None) => "right button".into(),
            (false, k) => k.unwrap_or_default(),
        };
        let button = egui::Button::new(kind.name())
            .selected(app.tool == Tool::Measure(kind))
            .right_text(right);
        let r = ui
            .horizontal(|ui| {
                let (at, _) =
                    ui.allocate_exact_size(Vec2::splat(M.icon_small + 2.0), Sense::hover());
                icons::paint(
                    ui.painter(),
                    at,
                    kind_glyph(kind),
                    M.icon_small,
                    P.text_secondary,
                );
                ui.add(button)
            })
            .inner;
        app.hits.push((kind.name(), r.rect));
        if r.clicked() {
            acts.push(Act::Tool(Tool::Measure(kind)));
            ui.close();
        }
        if r.secondary_clicked() && kind.assignable() {
            acts.push(Act::AssignRight(Tool::Measure(kind)));
            ui.close();
        }
    }
    ui.separator();
    for (label, on, act) in [
        (
            "Return to Scroll Slices after a measurement",
            app.return_to_scroll,
            Act::ReturnToScroll,
        ),
        ("Distance: two clicks", app.click_length, Act::ClickLength),
    ] {
        let mut value = on;
        let r = ui.checkbox(&mut value, label);
        app.hits.push((label, r.rect));
        if r.changed() {
            acts.push(act);
        }
    }
    ui.separator();
    for (label, act) in [
        (
            "Delete Measurements and Markers in This Image",
            Act::ClearSlice,
        ),
        ("Undo Last Measurement", Act::Undo),
    ] {
        let r = ui.add(
            egui::Button::new(label).shortcut_text(key_text(app, Some(act)).unwrap_or_default()),
        );
        app.hits.push((label, r.rect));
        if r.clicked() {
            acts.push(act);
            ui.close();
        }
    }
}

/// If the background is `SURFACE` it is not filled; that is already the clear color of the surface.
fn frame(fill: Color32) -> egui::Frame {
    let fill = if fill == P.surface {
        Color32::TRANSPARENT
    } else {
        fill
    };
    egui::Frame::new()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(6, 2))
}

pub fn draw(app: &mut App, root: &mut Ui) -> Vec<Act> {
    let mut acts = Vec::new();
    app.hits.clear();
    egui::Panel::top("tools")
        .exact_size(M.toolbar)
        .frame(frame(P.surface))
        .show(root, |ui| {
            theme::edge(ui, true);
            toolbar(app, ui, &mut acts);
        });
    egui::Panel::top("tabs")
        .exact_size(M.tabs)
        .frame(frame(P.bg))
        .show(root, |ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                study_tab(app, ui, &mut acts)
            });
        });
    // The patient strip is an overlay preference (on by default). Hiding it does not de-identify
    // the DICOM data; the tab name and the DICOM Information window do not change.
    if app.overlay_set.strip {
        egui::Panel::top("info")
            .exact_size(M.info)
            .frame(frame(P.surface))
            .show(root, |ui| {
                theme::edge(ui, true);
                info_strip(app, ui);
            });
    }
    egui::Panel::bottom("status")
        .exact_size(M.status)
        .frame(frame(P.surface))
        .show(root, |ui| {
            theme::edge(ui, false);
            status_bar(app, ui, &mut acts);
        });
    let narrow = root.available_width() < 700.0;
    // In a wide window the series panel is widened by dragging its right edge; thumbnails use the
    // same texture and are not decoded again. In a narrow window the width is fixed. The width is
    // stored in the preferences (logical points) and limited by the theme and the window. The fixed
    // width of a narrow window does not change the preference.
    let limits = (M.series_wide * 0.8, M.series_wide * 1.9);
    let wide = if app.series_width == 0 {
        M.series_wide
    } else {
        f32::from(app.series_width)
    }
    .clamp(limits.0, limits.1)
    .min((root.available_width() * 0.4).max(limits.0));
    // The panel can be hidden with a command (for the session); series are navigated with commands
    // and shortcuts.
    let series_panel = egui::Panel::left("series")
        .exact_size(if narrow { M.series_narrow } else { wide })
        .resizable(false)
        .frame(frame(P.surface));
    if !app.series_hidden {
        series_panel.show(root, |ui| {
            series_list(app, ui, narrow, &mut acts);
            if !narrow {
                let edge = ui.max_rect().expand2(Vec2::new(6.0, 2.0));
                let grip = egui::Rect::from_min_max(
                    Pos2::new(edge.right() - 5.0, edge.top()),
                    Pos2::new(edge.right() + 1.0, edge.bottom()),
                );
                let r = ui
                    .interact(grip, Id::unique("series-grip"), Sense::click_and_drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                if r.dragged() {
                    // In memory only while dragging; written to disk once on release.
                    let w = (wide + r.drag_delta().x).clamp(limits.0, limits.1);
                    app.series_width = w.round() as u16;
                }
                if r.drag_stopped() {
                    acts.push(Act::SeriesWidth(app.series_width));
                }
                if r.double_clicked() {
                    acts.push(Act::SeriesWidth(0));
                }
                let r = r.on_hover_text("Drag: panel width · double-click: default");
                if r.hovered() || r.dragged() {
                    ui.painter().vline(
                        grip.right() - 1.0,
                        grip.y_range(),
                        Stroke::new(2.0, P.active),
                    );
                }
            }
        });
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(root, |ui| image_area(app, ui, &mut acts));
    picker(app, root.ctx(), &mut acts);
    drag_series(app, root.ctx(), &mut acts);
    dialog(app, root.ctx(), &mut acts);
    acts
}

/// The single control of the tiled grid, in its own row at the top right of the image area: the
/// visible range ("2–10 / 127") and the wheel mode. It is outside the cells; it does not cover the
/// image, mouse input does not go to the cells, and it is not part of a PNG.
fn sheet_strip(app: &mut App, ui: &mut Ui, strip: egui::Rect, acts: &mut Vec<Act>) {
    use crate::app::SheetAct;
    ui.painter().rect_filled(strip, 0.0, P.surface);
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("sheet-strip")
            .max_rect(strip.shrink2(Vec2::new(M.space[2], 2.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let ui = &mut ui;
    ui.spacing_mut().item_spacing.x = 2.0;
    let short = strip.width() < 330.0;
    for (paged, name, brief, tip, hit) in [
        (
            false,
            "Slice by Slice",
            "Slice",
            "Wheel: all images scroll together by one slice",
            "tekerlek-kesit",
        ),
        (
            true,
            "Page by Page",
            "Page",
            "Wheel: every notch brings the next page",
            "tekerlek-sayfa",
        ),
    ] {
        let on = app.sheet_paged == paged;
        let text = egui::RichText::new(if short { brief } else { name })
            .size(M.font_label)
            .color(if on { P.text } else { P.text_secondary });
        let r = ui
            .add(
                egui::Button::new(text)
                    .selected(on)
                    .min_size(Vec2::new(0.0, strip.height() - 6.0)),
            )
            .on_hover_text(tip);
        app.hits.push((hit, r.rect));
        if r.clicked() && !on {
            acts.push(Act::Sheet(SheetAct::Paged(paged)));
        }
    }
    if let Some((a, b, n)) = app.sheet_range() {
        let text = if a == b {
            format!("{a} / {n}")
        } else {
            format!("{a}–{b} / {n}")
        };
        ui.add_space(M.space[3]);
        ui.label(egui::RichText::new(text).size(M.font_label).color(P.text));
    }
}

/// The player of a multi-frame clip, in its own row below the image area. It controls only the clip
/// in the active pane (`App::clip_bar`); buttons, timeline and counter follow the scope.
fn player(app: &mut App, ui: &mut Ui, strip: egui::Rect, acts: &mut Vec<Act>) {
    use crate::app::clips::Media;
    let Some(clip) = app.clip_bar() else { return };
    ui.painter().rect_filled(strip, 0.0, P.surface);
    ui.painter()
        .hline(strip.x_range(), strip.top(), Stroke::new(1.0, P.border));
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("player")
            .max_rect(strip.shrink2(Vec2::new(M.space[2], 2.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut ui;
    ui.spacing_mut().item_spacing.x = 2.0;
    let wide = strip.width() >= 760.0;
    let size = Vec2::new(M.button - 2.0, strip.height() - 6.0);
    let key = key_text(app, Some(Act::Cine)).map_or_else(String::new, |k| format!(" ({k})"));
    let scope = if clip.single { "the clip" } else { "the clips" };
    let play = if clip.playing {
        (Glyph::MediaPause, format!("Pause{key}"))
    } else {
        (Glyph::MediaPlay, format!("Play{key}"))
    };
    let last = clip.total.saturating_sub(1);
    for (hit, icon, tip, a, on) in [
        (
            "klip-ilk",
            Glyph::MediaFirst,
            format!("Go to the start: first frame of {scope}"),
            Act::Media(Media::First),
            true,
        ),
        (
            "clip-prev",
            Glyph::MediaPrev,
            "Previous Frame".into(),
            Act::Media(Media::Prev),
            clip.position > 0,
        ),
        ("klip-oynat", play.0, play.1, Act::Cine, true),
        (
            "klip-dur",
            Glyph::MediaStop,
            format!("Stop and return to the first frame of {scope}"),
            Act::Media(Media::Stop),
            true,
        ),
        (
            "klip-sonraki",
            Glyph::MediaNext,
            "Next Frame".into(),
            Act::Media(Media::Next),
            clip.position < last,
        ),
        (
            "klip-son",
            Glyph::MediaLast,
            format!("Go to the end: last frame of {scope}"),
            Act::Media(Media::Last),
            true,
        ),
    ] {
        let state = State {
            enabled: on,
            selected: hit == "klip-oynat" && clip.playing,
        };
        let size = if hit == "klip-oynat" {
            size + Vec2::new(8.0, 0.0)
        } else {
            size
        };
        let r = if hit == "klip-oynat" {
            theme::solid_button(ui, Some(icon), None, size, state)
        } else {
            theme::button(ui, Some(icon), None, size, state)
        };
        app.hits.push((hit, r.rect));
        if r.on_hover_text(tip).clicked() && on {
            acts.push(a);
        }
    }
    // The choices on the right are laid out first; the timeline takes the remaining width.
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let looping = app.cine.looping;
        let tip = if looping {
            "Loop on: playback returns to the start after the last frame"
        } else {
            "Loop off: playback stops at the last frame"
        };
        let small = |ui: &mut Ui, icon, selected| {
            let state = State {
                enabled: true,
                selected,
            };
            theme::button(ui, Some(icon), None, size, state)
        };
        if wide {
            let r = small(ui, Glyph::MediaLoop, looping);
            app.hits.push(("clip-loop", r.rect));
            if r.on_hover_text(tip).clicked() {
                acts.push(Act::Media(Media::Loop));
            }
        }
        let menu = |ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>| {
            for (single, name) in [(false, "All Clips"), (true, "Single Clip")] {
                let r = ui.radio(clip.single == single, name);
                let hit = if single { "kapsam-tek" } else { "scope-all" };
                app.hits.push((hit, r.rect));
                if r.clicked() {
                    acts.push(Act::Media(Media::Scope(single)));
                    ui.close();
                }
            }
            if !wide {
                ui.separator();
                let mut on = looping;
                let r = ui.checkbox(&mut on, "Loop");
                app.hits.push(("clip-loop", r.rect));
                if r.changed() {
                    acts.push(Act::Media(Media::Loop));
                    ui.close();
                }
            }
        };
        if clip.of > 1 {
            let name = match (wide, clip.single) {
                (false, _) => "···",
                (true, true) => "Single Clip",
                (true, false) => "All Clips",
            };
            let text = egui::RichText::new(name).size(M.font_label);
            let r = ui.add(egui::Button::new(text).min_size(Vec2::new(0.0, size.y)));
            app.hits.push(("klip-kapsam", r.rect));
            egui::Popup::menu(&r).show(|ui| menu(ui, app, acts));
            r.on_hover_text("Playback scope: the timeline, start and end follow it");
            // Clip picker: index and name of the clip on screen.
            let text = if wide {
                format!("Clip {}/{} · {}", clip.at + 1, clip.of, clip.name)
            } else {
                format!("{}/{}", clip.at + 1, clip.of)
            };
            let text = egui::RichText::new(text).size(M.font_label);
            let most = (strip.width() * 0.24).clamp(34.0, 260.0);
            let r = ui
                .scope(|ui| {
                    ui.set_max_width(most);
                    ui.add(egui::Button::new(text).truncate())
                })
                .inner;
            app.hits.push(("clip-picker", r.rect));
            let names: Vec<String> = app.card_in(app.active).map_or_else(Vec::new, |c| {
                (c.plans.iter().enumerate())
                    .map(|(k, p)| format!("Clip {}: {} · {} frames", k + 1, p.shown(), p.len))
                    .collect()
            });
            egui::Popup::menu(&r).show(|ui| {
                for (k, name) in names.into_iter().enumerate() {
                    if ui.selectable_label(k == clip.at, name).clicked() {
                        acts.push(Act::Media(Media::Clip(k)));
                        ui.close();
                    }
                }
            });
            r.on_hover_text(format!(
                "{}\nWheel: the other clip at the same frame number. Frames are matched by their \
                 number in the file; this does not mean the same moment or the same position.",
                clip.name
            ));
        } else if !wide {
            let r = small(ui, Glyph::MediaLoop, looping);
            app.hits.push(("clip-loop", r.rect));
            if r.on_hover_text(tip).clicked() {
                acts.push(Act::Media(Media::Loop));
            }
        }
        if clip.of < 2 && wide {
            let text = egui::RichText::new(&clip.name)
                .size(M.font_label)
                .color(P.text_secondary);
            ui.scope(|ui| {
                ui.set_max_width(200.0);
                ui.add(egui::Label::new(text).truncate());
            });
        }
        ui.add_space(M.space[1]);
        // The counter belongs to the PRESENTED frame.
        let frame = format!("{}/{}", clip.frame + 1, clip.frames);
        let text = match (wide, clip.of > 1 && !clip.single) {
            (true, true) => {
                let shown = clip.position_shown + 1;
                format!("Frame {frame} · Total {shown}/{}", clip.total)
            }
            (true, false) => format!("Frame {frame}"),
            (false, _) => frame,
        };
        ui.label(egui::RichText::new(text).size(M.font_label).color(P.text));
        ui.add_space(M.space[1]);
        let room = ui.available_rect_before_wrap();
        timeline(app, ui, &clip, room, acts);
    });
}

/// Timeline: a press goes to that frame, holding follows the cursor (only the last target is
/// requested), and on release playback continues if it was running at the start. The handle is on
/// the TARGET frame; clip boundaries are thin notches.
fn timeline(
    app: &mut App,
    ui: &mut Ui,
    clip: &crate::app::clips::Clip,
    room: egui::Rect,
    acts: &mut Vec<Act>,
) {
    use crate::app::clips::Media;
    if room.width() < 24.0 {
        return;
    }
    let r = ui.interact(room, Id::unique("clip-track"), Sense::click_and_drag());
    app.hits.push(("clip-track", room));
    let track = egui::Rect::from_center_size(room.center(), Vec2::new(room.width() - 16.0, 4.0));
    let last = clip.total.saturating_sub(1).max(1) as f32;
    let x = |at: usize| track.left() + track.width() * at as f32 / last;
    let painter = ui.painter();
    painter.rect_filled(track, 2.0, P.raised);
    let done = egui::Rect::from_min_max(track.min, Pos2::new(x(clip.position), track.bottom()));
    painter.rect_filled(done, 2.0, P.accent);
    if !clip.single
        && let Some(card) = app.card_in(app.active)
    {
        for k in 1..card.plans.len() {
            let at = (x(card.start(k) - 1) + x(card.start(k))) / 2.0;
            painter.vline(
                at,
                (track.top() - 4.0)..=(track.bottom() + 4.0),
                Stroke::new(1.0, P.text_secondary),
            );
        }
    }
    let knob = if r.hovered() || app.scrub.is_some() {
        7.0
    } else {
        5.5
    };
    painter.circle_filled(
        Pos2::new(x(clip.position), track.center().y),
        knob,
        P.accent,
    );
    if r.has_focus() {
        painter.rect_stroke(
            room.shrink(1.0),
            M.radius_sm,
            Stroke::new(1.5, P.active),
            StrokeKind::Inside,
        );
    }
    let at = |p: Pos2| {
        let f = ((p.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
        (f * last).round() as usize
    };
    if r.is_pointer_button_down_on() {
        if let Some(to) = r.interact_pointer_pos().map(at)
            && (app.scrub.is_none() || to != clip.position)
        {
            acts.push(Act::Media(Media::Seek(to)));
        }
    } else if app.scrub.is_some() {
        acts.push(Act::Media(Media::SeekEnd));
    }
    if let Some(p) = r.hover_pos() {
        let to = at(p);
        r.on_hover_text_at_pointer(format!("Frame {} / {}", to + 1, clip.total));
    }
}

/// Patient tabs (C++ `rebuildPatientTabs`). Every tab is a patient; its studies are in the list on
/// the left under their own headings. The order is kept from left to right; on overflow there is
/// horizontal scrolling, and all patients are listed at the far right. The name is only a label:
/// the identity fields determine the patient (`session::kin`), and the reason for keeping patients
/// apart is in the tooltip.
fn study_tab(app: &App, ui: &mut Ui, acts: &mut Vec<Act>) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[1];
        if app.tabs.is_empty() {
            ui.add_space(M.space[2]);
            let text = if app.scanning.is_some() {
                "Scanning…"
            } else {
                "No study"
            };
            ui.label(egui::RichText::new(text).color(P.muted).size(M.font_label));
            return;
        }
        let names = patient_labels(app);
        let active = app.tab;
        let titles = |i: usize| -> Vec<String> {
            let study = &app.tabs[i].study;
            let heads = study.headings();
            study
                .sections(app.plan_order)
                .iter()
                .map(|s| heads[s.part].title.clone())
                .collect()
        };
        // Right-to-left layout: the rightmost item first. The order of the tabs themselves stays
        // left to right in the inner row.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = M.space[1];
            // A drawn list icon instead of "☰", which the font does not have.
            let list = theme::solid_button(
                ui,
                Some(Glyph::StudyList),
                None,
                Vec2::new(M.tabs, M.tabs - 2.0),
                State::on(false),
            );
            egui::Popup::menu(&list).show(|ui| {
                ui.label(
                    egui::RichText::new("Open Patients")
                        .size(M.font_small)
                        .strong()
                        .color(P.muted),
                );
                for (i, name) in names.iter().enumerate() {
                    if ui
                        .selectable_label(active == Some(i), name.as_str())
                        .clicked()
                    {
                        acts.push(Act::Tab(i));
                        ui.close();
                    }
                    for t in titles(i) {
                        ui.label(
                            egui::RichText::new(format!("    {t}"))
                                .size(M.font_small)
                                .color(P.muted),
                        );
                    }
                    if let Some(note) = app.tab_note(i) {
                        ui.label(
                            egui::RichText::new(format!("    ! {note}"))
                                .size(M.font_small)
                                .color(P.warning),
                        );
                    }
                }
            });
            list.on_hover_text("Open patients and their studies");
            let room = ui.available_width().max(80.0);
            // When the active tab changes it is scrolled into view; manual scrolling is kept until
            // the next selection.
            let seen = Id::unique("study-tabs-active");
            let changed = ui.data(|d| d.get_temp::<Option<usize>>(seen)) != Some(active);
            egui::ScrollArea::horizontal()
                .id_salt("study-tabs")
                .max_width(room)
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = M.space[1];
                        for (i, name) in names.iter().enumerate() {
                            let on = active == Some(i);
                            let mut tip = titles(i).join("\n");
                            if let Some(note) = app.tab_note(i) {
                                tip.push_str(&format!("\n! {note}"));
                            }
                            let (clicked, close, rect, menu) = tab_button(ui, name, &tip, on);
                            if menu.middle_clicked() {
                                acts.push(Act::TabClose(i));
                            }
                            menu.context_menu(|ui| {
                                if ui.button("Close Patient").clicked() {
                                    acts.push(Act::TabClose(i));
                                    ui.close();
                                }
                                let sort = ui.add_enabled(
                                    names.len() > 1,
                                    egui::Button::new("Sort Tabs by Patient Name"),
                                );
                                if sort.clicked() {
                                    acts.push(Act::TabSort);
                                    ui.close();
                                }
                            });
                            if on && changed {
                                ui.scroll_to_rect(rect, None);
                            }
                            if close {
                                acts.push(Act::ClosePatient);
                            } else if clicked && !on {
                                acts.push(Act::Tab(i));
                            }
                        }
                    });
                });
            ui.data_mut(|d| d.insert_temp(seen, active));
        });
    });
}

/// Patient tab label: the DICOM PatientName (the same formatter as the top strip); "Patient n" if
/// there is none. If different patients carry the same name, a neutral index separator is added;
/// the name plays no part in merging.
pub(crate) fn patient_labels(app: &App) -> Vec<String> {
    let raw: Vec<Option<String>> = app
        .tabs
        .iter()
        .map(|t| {
            if t.study.synthetic() {
                return Some("SAMPLE PHANTOM".to_string());
            }
            t.study
                .parts()
                .iter()
                .find_map(|p| crate::info::patient_name(&p.study().demographics))
        })
        .collect();
    label_patients(raw)
}

/// An empty name → "Patient n"; the same visible name on several patients → "name · k" (in tab
/// order).
fn label_patients(raw: Vec<Option<String>>) -> Vec<String> {
    let mut out: Vec<String> = raw
        .into_iter()
        .enumerate()
        .map(|(n, name)| {
            name.filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| format!("Patient {}", n + 1))
        })
        .collect();
    let copy = out.clone();
    for (i, label) in out.iter_mut().enumerate() {
        if copy.iter().filter(|o| *o == label).count() > 1 {
            let k = copy[..=i].iter().filter(|o| *o == label).count();
            *label = format!("{label} · {k}");
        }
    }
    out
}

/// A single tab: the active one is highlighted and has a close button. A long name is shortened
/// with an ellipsis; the full name is in the tooltip. Returns (clicked, close clicked, tab area).
fn tab_button(
    ui: &mut Ui,
    title: &str,
    tip: &str,
    active: bool,
) -> (bool, bool, egui::Rect, egui::Response) {
    let font = FontId::proportional(M.font_label);
    let galley = ui
        .painter()
        .layout(title.to_string(), font, P.text, f32::INFINITY);
    let wide = galley.size().x.min(320.0);
    let close_w = if active {
        M.icon_small + M.space[3]
    } else {
        0.0
    };
    let height = M.tabs - 4.0;
    // Equal padding on both sides of the text; the right edge of an inactive tab does not stick to
    // the text.
    let (tab, response) = ui.allocate_exact_size(
        Vec2::new(wide + 2.0 * M.space[4] + close_w, height),
        Sense::click(),
    );
    let tab = tab.translate(Vec2::new(0.0, 2.0));
    // 12A.7: the active tab is its own surface with an accent line and full-strength text; an
    // inactive tab keeps a thin outline and readable secondary text; hover lifts it; keyboard
    // focus draws the focus ring.
    let corners = egui::CornerRadius {
        nw: M.radius_md as u8,
        ne: M.radius_md as u8,
        sw: 0,
        se: 0,
    };
    let hovered = response.hovered();
    let fill = if active {
        P.surface
    } else if hovered {
        P.raised_hover
    } else {
        P.raised
    };
    ui.painter().rect_filled(tab, corners, fill);
    if active {
        ui.painter()
            .hline(tab.x_range(), tab.top() + 1.0, Stroke::new(2.0, P.accent));
    } else {
        ui.painter().rect_stroke(
            tab,
            corners,
            Stroke::new(1.0, P.border_subtle),
            StrokeKind::Inside,
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            tab.shrink(1.0),
            corners,
            Stroke::new(1.5, P.active),
            StrokeKind::Inside,
        );
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        title.to_string(),
        FontId::proportional(M.font_label),
        if active || hovered {
            P.text
        } else {
            P.text_secondary
        },
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(wide);
    let text = ui.painter().layout_job(job);
    ui.painter().galley(
        Pos2::new(
            tab.left() + M.space[4],
            tab.center().y - text.size().y / 2.0,
        ),
        text,
        P.text,
    );
    let clicked = response.clicked();
    let response = response.on_hover_text(format!("{title}\n{tip}"));
    let mut close = false;
    if active {
        let rect = egui::Rect::from_center_size(
            Pos2::new(
                tab.right() - M.space[2] - M.icon_small / 2.0,
                tab.center().y,
            ),
            Vec2::splat(M.icon_small + 4.0),
        );
        let r = ui.interact(
            rect,
            ui.make_persistent_id(("close_study", title)),
            Sense::click(),
        );
        let (fill, ink) = theme::colors(State::on(false), &r);
        ui.painter().rect_filled(rect, M.radius_sm, fill);
        icons::paint(ui.painter(), rect, Glyph::Close, M.icon_small - 4.0, ink);
        close = r
            .on_hover_text("Close the patient (all studies in the tab)")
            .clicked();
    }
    (clicked, close, tab, response)
}

/// The patient / study strip.
fn info_strip(app: &App, ui: &mut Ui) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[5];
        // The information comes from the study of the active pane; the study itself is written with
        // its name too.
        let part = app.strip_part();
        let heading = app
            .study
            .as_ref()
            .zip(part)
            .and_then(|(s, p)| Some(s.headings().swap_remove(s.index_of(p.id)?)));
        let (first, second, third, warn) = match &app.study {
            Some(s) if s.synthetic() => (
                "SAMPLE PHANTOM".to_string(),
                "Sample ID: SAMPLE-001".to_string(),
                "Synthetic data; contains no patient information".to_string(),
                false,
            ),
            // User decision: as in C++, the name, the patient ID and the birth date / sex are
            // shown.
            Some(_) if part.is_some() => {
                let [a, b, c] = part.map_or_else(Default::default, |p| {
                    crate::info::strip(&p.study().demographics, crate::info::today())
                });
                (a, b, c, false)
            }
            _ => (
                "No patient selected".into(),
                String::new(),
                String::new(),
                false,
            ),
        };
        // Without a name, a faint note instead of a dash; a pair without a value is not written at
        // all.
        let unnamed = first.trim() == "—";
        let lead = egui::RichText::new(if unnamed {
            "No patient name".to_string()
        } else {
            first
        })
        .size(M.font_heading);
        ui.add(
            egui::Label::new(if warn {
                lead.color(P.warning)
            } else if unnamed {
                lead.color(P.muted)
            } else {
                lead.color(P.text)
            })
            .truncate(),
        );
        // In a "label: value" pair the label is faint and the value is readable; the same text,
        // only the emphasis differs.
        let study = heading.map_or_else(String::new, |h| match h.note.is_empty() {
            true => format!("Study: {}", h.title),
            false => format!("Study: {} · {}", h.title, h.note),
        });
        for text in [second, third, study] {
            if text.is_empty() {
                continue;
            }
            let mut job = egui::text::LayoutJob::default();
            let plain = |color| egui::TextFormat {
                font_id: FontId::proportional(M.font_label),
                color,
                ..Default::default()
            };
            match text.split_once(": ") {
                Some((_, value)) if value.trim() == "—" => continue,
                Some((label, value)) => {
                    job.append(&format!("{label}: "), 0.0, plain(P.muted));
                    job.append(value, 0.0, plain(P.text));
                }
                None => job.append(&text, 0.0, plain(P.text_secondary)),
            }
            ui.add(egui::Label::new(job).truncate());
        }
        // Shown when the PRESENTED frame in the active pane is lossy `.50` (visible even with
        // corner text off). A (0028,2110) = 01 declaration, including on Native, is written
        // separately; the method is unknown, so it is not called JPEG.
        if let Some(text) = app.pane().shown.as_ref().and_then(|s| lossy_text(s, false)) {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(M.font_label)
                        .color(P.warning),
                )
                .truncate(),
            );
        }
    });
}

fn status_bar(app: &App, ui: &mut Ui, acts: &mut Vec<Act>) {
    let small = |text: String| {
        egui::Label::new(egui::RichText::new(text).size(M.font_small).color(P.muted)).truncate()
    };
    // The mouse assignments (left and right button tool) are always visible on the right; messages
    // stay on the left.
    let name = |t: Tool| {
        t.right_name()
            .split(" · ")
            .next()
            .unwrap_or_default()
            .to_string()
    };
    let mouse = (ui.available_width() >= 700.0 && app.study.is_some())
        .then(|| (name(app.tool), name(app.right_tool)));
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        // With more than one workspace profile: the active profile and a quick switch (writes
        // nothing to the file).
        if app.prefs.saved.profiles.len() > 1 && ui.available_width() >= 520.0 {
            let text = egui::RichText::new(format!("Profile: {}", app.profile_name()))
                .size(M.font_small)
                .color(P.text_secondary);
            let menu = ui.menu_button(text, |ui| {
                ui.set_min_width(200.0);
                for p in &app.prefs.saved.profiles {
                    let star = if p.id == app.prefs.saved.default_profile {
                        "start-up"
                    } else {
                        ""
                    };
                    let button = egui::Button::new(p.name.as_str())
                        .selected(p.id == app.profile)
                        .shortcut_text(star);
                    if ui.add(button).clicked() {
                        acts.push(Act::Profile(p.id));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Manage Profiles…").clicked() {
                    acts.push(Act::SettingsAt(crate::settings::Cat::Profiles));
                    ui.close();
                }
            });
            menu.response.on_hover_text(with_key(
                app,
                "Workspace profile · switching does not change the open patient, the measurements \
                 or the view",
                Some(Act::ProfileNext),
            ));
            ui.add_space(M.space[3]);
        }
        if let Some((left, right)) = &mouse {
            let mut job = egui::text::LayoutJob::default();
            let f = |color| egui::TextFormat {
                font_id: FontId::proportional(M.font_small),
                color,
                ..Default::default()
            };
            job.append("Left button  ", 0.0, f(P.muted));
            job.append(left, 0.0, f(P.text_secondary));
            job.append("      Right button  ", 0.0, f(P.muted));
            job.append(right, 0.0, f(P.text_secondary));
            ui.add(egui::Label::new(job).selectable(false))
                .on_hover_text("Right-click a tool button: assign the tool to the right button");
            ui.add_space(M.space[3]);
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            // A save in progress: progress and cancel (the UI does not wait).
            if let Some(job) = &app.export_job {
                if ui.small_button("Cancel the save").clicked() {
                    acts.push(Act::ExportCancel);
                }
                let done = job
                    .progress
                    .files
                    .load(std::sync::atomic::Ordering::Relaxed);
                ui.add(small(match job.kind {
                    crate::app::ExportKind::Dicom => {
                        format!("Saving DICOM: {done}/{} files", job.total)
                    }
                    crate::app::ExportKind::Png => "Writing PNG…".to_string(),
                }));
                return;
            }
            if let Some(s) = &app.scanning {
                if ui.small_button("Cancel").clicked() {
                    acts.push(Act::CancelScan);
                }
                ui.add(small(format!(
                    "Scanning: {} files found, {} processed",
                    s.discovered, s.processed
                )));
                return;
            }
            let mut parts = Vec::new();
            if let Some(why) = app
                .study
                .as_ref()
                .and_then(|s| s.parts().iter().find_map(|p| p.catalog.partial))
            {
                parts.push(format!("PARTIAL SCAN ({why}): the list may be incomplete"));
            }
            // Files that are not shown stay visible as long as the study is open.
            if let Some(counts) = app.strip_part().map(|p| p.catalog.counts.summary())
                && !counts.is_empty()
            {
                parts.push(format!("Not shown: {counts}"));
            }
            if !app.link.group.is_empty() {
                parts.push(format!(
                    "Ctrl selection: {} panes · reset with a normal click",
                    app.link.group.len()
                ));
            }
            // The target speed and the real one (presented cine frames) are written separately.
            if app.cine.playing().is_some() {
                let actual = app
                    .cine
                    .actual_fps(std::time::Instant::now())
                    .map_or("measuring".to_string(), |f| format!("{f:.0} fps"));
                parts.push(format!(
                    "Cine: target {} fps · actual {actual}",
                    app.cine.fps()
                ));
            }
            if let Some(why) = app.foreign_note() {
                parts.push(why.to_string());
            }
            parts.extend([app.notice.clone(), app.status.clone()]);
            if app.diagnostics {
                parts.push(app.presenter.as_ref().map_or_else(
                    || "Presentation: preparing".to_string(),
                    |p| {
                        format!(
                            "Presentation: {} {}{}  ·  Pixels: {}",
                            p.info.backend,
                            p.info.name,
                            if p.info.software { " (SOFTWARE)" } else { "" },
                            app.pane().shown.as_ref().map_or("—", |s| if s.gpu_pixels {
                                "GPU"
                            } else {
                                "CPU"
                            }),
                        )
                    },
                ));
            }
            parts.retain(|p| !p.is_empty());
            ui.add(small(parts.join("   ·   ")));
        });
    });
}

/// Stack cards: only the visible rows are built, and thumbnails are requested only for them (and
/// their neighbors).
fn series_list(app: &mut App, ui: &mut Ui, narrow: bool, acts: &mut Vec<Act>) {
    let Some(study) = app.study.clone() else {
        return;
    };
    let study = &*study;
    // A row = a card; a multi-plane card gathers the planes with the same number in one row.
    let cards = study.cards(app.plan_order);
    // Large thumbnails, compact thumbnails, text list; in a narrow window large is compact too.
    let text_only = app.series_view == 2;
    let small = narrow || app.series_view > 0;
    let thumb = match (text_only, small) {
        (true, _) => Vec2::ZERO,
        (_, true) => Vec2::new(46.0, 34.0),
        _ => Vec2::new(88.0, 64.0),
    };
    let height = thumb.y.max(34.0) + M.space[3];
    // The heading of every study with its own cards below it. Only the visible rows are built.
    let heads = study.headings();
    let several = study.parts().len() > 1;
    let gap = ui.spacing().item_spacing.y;
    let mut rows: Vec<(f32, f32, ListRow)> = Vec::new();
    let mut listed: Vec<usize> = Vec::new();
    // Thumbnail requests: cards and open plane rows, in order of appearance.
    let mut wanted: Vec<usize> = Vec::new();
    let plan_thumb = if text_only {
        Vec2::ZERO
    } else {
        Vec2::new(38.0, 28.0)
    };
    let plan_height = if text_only { 36.0 } else { 38.0 };
    let mut total_height = 0.0;
    for (n, section) in study.sections(app.plan_order).iter().enumerate() {
        let h = heading_height(&heads[section.part], narrow, several);
        rows.push((total_height, h, ListRow::Head(n)));
        total_height += h + gap;
        if several && app.folded.contains(&study.parts()[section.part].id) {
            continue;
        }
        for row in section.cards.clone() {
            let card = &cards.list[row];
            let first = card.first();
            rows.push((total_height, height, ListRow::Card(row, wanted.len())));
            listed.push(first);
            wanted.push(first);
            total_height += height + gap;
            if !card.grouped()
                || !app
                    .branch_key(first)
                    .is_some_and(|k| app.branches.contains(&k))
            {
                continue;
            }
            for (k, p) in card.plans.iter().enumerate() {
                rows.push((
                    total_height,
                    plan_height,
                    ListRow::Plan(row, k, wanted.len()),
                ));
                wanted.push(if p.slices.is_some() && k > 0 {
                    crate::app::plan_thumb(p.stack, k)
                } else {
                    p.stack
                });
                total_height += plan_height + gap;
            }
        }
    }
    let shown_parts: Vec<u64> = (0..app.panes.len())
        .filter_map(|i| app.pane_part(i).map(|p| p.id))
        .collect();
    let active_part = app.active_part().map(|p| p.id);
    let mut visible: Option<(usize, usize)> = None;
    let mut hits = Vec::new();
    let current = app.pane().assigned.then(|| app.pane().series);
    let mut dragged = None;
    let mut picked = None;
    let mut tapped: Option<(usize, Option<usize>)> = None;
    ui.add_space(M.space[1]);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        // Dragging a card does not scroll the list; the card is carried to a pane.
        .scroll_source(
            egui::scroll_area::ScrollSource::SCROLL_BAR
                | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
        )
        .show_viewport(ui, |ui, view| {
            ui.set_height(total_height);
            let origin = ui.max_rect().min;
            let width = ui.available_width();
            for &(y, h, what) in rows
                .iter()
                .filter(|r| r.0 + r.1 >= view.min.y && r.0 <= view.max.y)
            {
                let r = egui::Rect::from_min_size(origin + Vec2::new(0.0, y), Vec2::new(width, h));
                let row = match what {
                    ListRow::Head(n) => {
                        let section = &study.sections(app.plan_order)[n];
                        let part = &study.parts()[section.part];
                        hits.push((["tetkik-1", "tetkik-2", "tetkik"][n.min(2)], r));
                        let state = HeadState {
                            narrow,
                            several,
                            folded: several && app.folded.contains(&part.id),
                            active: several && active_part == Some(part.id),
                            comparable: several && !shown_parts.contains(&part.id),
                            id: part.id,
                            cards: section.cards.len(),
                        };
                        study_heading(ui, r, &heads[section.part], state, &mut hits, acts);
                        continue;
                    }
                    ListRow::Card(row, at) => {
                        visible = Some((visible.map_or(at, |v| v.0), at + 1));
                        row
                    }
                    ListRow::Plan(row, k, at) => {
                        visible = Some((visible.map_or(at, |v| v.0), at + 1));
                        let card = &cards.list[row];
                        let p = &card.plans[k];
                        let spec = PlanRow {
                            first: card.first(),
                            k,
                            last: k + 1 == card.plans.len(),
                            name: p.shown(),
                            detail: if card.clip {
                                let first = study.stacks()[p.stack].slices.first();
                                first.and_then(|s| s.time_s).and_then(crate::info::time)
                            } else {
                                p.extra_side(crate::catalog::plan_side(&study.stacks()[p.stack], p))
                                    .map(Into::into)
                            },
                            clip: card.clip,
                            part: card.enhanced.as_ref().map(|e| e.part.0),
                            only: app.pane().single,
                            slices: p.len,
                            active: app.active_plan_of(card) == Some(k),
                            thumb: plan_thumb,
                            texture: (app.thumbs.get(&wanted[at])).and_then(|e| e.texture.clone()),
                        };
                        if k < 2 {
                            hits.push((["plan-1", "plan-2"][k], r));
                        }
                        if plan_row(app, ui, r, &spec, &mut tapped, acts) {
                            dragged = Some(p.stack);
                            app.plan_drag = Some((spec.first, k));
                        }
                        continue;
                    }
                };
                // The row is in presentation order; `i` is the stack identity (selection, dragging,
                // thumbnail).
                let entry = &cards.list[row];
                let i = entry.first();
                let stack = &study.stacks()[i];
                let group = entry.grouped();
                // If the active pane is on a plane of this card, the name of that plane (from the
                // presented frame).
                let active_plan = app.active_plan_of(entry).unwrap_or(0);
                let open = group && app.branch_key(i).is_some_and(|k| app.branches.contains(&k));
                let response =
                    ui.interact(r, ui.scope_id().with(("kart", i)), Sense::click_and_drag());
                let mut on_chip = false;
                let painter = ui.painter();
                let selected = current.is_some_and(|c| entry.holds(c));
                let card = r.shrink2(Vec2::new(M.space[1], 1.0));
                // 12A.7: the selected card is its own surface with an accent edge on the left.
                if selected {
                    painter.rect_filled(card, M.radius_md, P.raised);
                    let edge = egui::Rect::from_min_max(
                        card.min,
                        Pos2::new(card.left() + 3.0, card.bottom()),
                    );
                    painter.rect_filled(
                        edge,
                        egui::CornerRadius {
                            nw: M.radius_md as u8,
                            sw: M.radius_md as u8,
                            ne: 0,
                            se: 0,
                        },
                        P.accent,
                    );
                } else if response.hovered() {
                    painter.rect_filled(card, M.radius_md, P.raised.gamma_multiply(0.6));
                }
                // Series selected with Ctrl / Shift are shown with a frame and a mark (not by color
                // alone).
                if app.picks.contains(&i) {
                    painter.rect_stroke(
                        card,
                        M.radius_md,
                        Stroke::new(1.5, P.accent),
                        StrokeKind::Inside,
                    );
                    let at = card.right_bottom() - Vec2::splat(12.0);
                    painter.circle_filled(at, 8.0, P.accent);
                    let mark =
                        [(-3.6, 0.2), (-1.0, 2.8), (3.8, -2.6)].map(|(x, y)| at + Vec2::new(x, y));
                    painter.line(mark.to_vec(), Stroke::new(1.8, P.accent_text));
                }
                if response.has_focus() {
                    painter.rect_stroke(
                        card,
                        M.radius_md,
                        Stroke::new(1.5, P.active),
                        StrokeKind::Inside,
                    );
                }
                let frame = egui::Rect::from_min_size(
                    card.min + Vec2::new(M.space[2], (card.height() - thumb.y) / 2.0),
                    thumb,
                );
                if !text_only {
                    painter.rect_filled(frame, M.radius_sm, Color32::BLACK);
                }
                if text_only {
                } else if let Some(texture) = app.thumbs.get(&i).and_then(|e| e.texture.as_ref()) {
                    let size = texture.resolution_vec2();
                    let fit = size * (thumb.x / size.x).min(thumb.y / size.y);
                    painter.image(
                        texture.id(),
                        egui::Rect::from_center_size(frame.center(), fit),
                        egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else if !stack.displayable
                    || app.thumbs.get(&i).is_some_and(|e| e.texture.is_none())
                {
                    // A thumbnail that cannot be produced is not left as an empty black box.
                    painter.text(
                        frame.center(),
                        Align2::CENTER_CENTER,
                        "yok",
                        FontId::proportional(M.font_small),
                        P.muted,
                    );
                }
                let left = frame.right() + M.space[2];
                // On a multi-plane card the plane button is there at every width (short in a narrow
                // panel).
                let plan_chip = group;
                let room = (card.right() - left - M.space[1]).max(20.0);
                let clip = painter.with_clip_rect(card);
                let line = |text: String, size: f32, color: Color32, width: f32| {
                    let mut job = egui::text::LayoutJob::simple_singleline(
                        text,
                        FontId::proportional(size),
                        color,
                    );
                    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
                    painter.layout_job(job)
                };
                // The real series name takes at most two rows; below it the plain series number and
                // the slice / frame count.
                let title = match (group && entry.enhanced.is_none(), entry.number) {
                    _ if entry.enhanced.is_some() => stack.title.clone(),
                    (true, Some(n)) => format!("Series {n}"),
                    _ => stack.label.clone(),
                };
                let mut job = egui::text::LayoutJob::simple(
                    title.clone(),
                    FontId::proportional(if small { M.font_label } else { M.font_base }),
                    if stack.displayable { P.text } else { P.muted },
                    room,
                );
                job.wrap = egui::text::TextWrapping {
                    max_width: room,
                    max_rows: if small || group { 1 } else { 2 },
                    break_anywhere: false,
                    overflow_character: Some('…'),
                };
                let name = painter.layout_job(job);
                let mut y = card.top() + M.space[2];
                let elided = name.elided;
                let name_height = name.size().y;
                clip.galley(Pos2::new(left, y), name, P.text);
                y += name_height + 1.0;
                if group && !small {
                    // Name of the active plane: secondary, a single row. The scope of the active
                    // pane is written before the name.
                    let plan = (entry.enhanced.as_ref())
                        .map_or_else(|| entry.plans[active_plan].shown(), |e| e.count.clone());
                    let plan = line(
                        match (
                            selected && entry.enhanced.is_none(),
                            app.pane().single,
                            entry.clip,
                        ) {
                            (false, ..) => plan,
                            (_, true, true) => format!("Single clip · {plan}"),
                            (_, true, false) => format!("Single plane · {plan}"),
                            (_, false, true) => format!("All clips · {plan}"),
                            (_, false, false) => format!("All planes · {plan}"),
                        },
                        M.font_small,
                        P.text_secondary,
                        room,
                    );
                    let h = plan.size().y;
                    clip.galley(Pos2::new(left, y), plan, P.text);
                    y += h + 1.0;
                }
                let warnings = stack.warnings();
                let unit = if stack.clip { "frame" } else { "slice" };
                let (part, parts) = match (&entry.enhanced, entry.clip) {
                    (Some(e), _) => e.part,
                    (None, true) => ("clip", "clips"),
                    (None, false) => ("plane", "planes"),
                };
                let part_title = match (&entry.enhanced, entry.clip) {
                    (Some(_), _) => "",
                    (None, true) => "Clip ",
                    (None, false) => "Plane ",
                };
                let counted_parts = || format!("{} {parts}", entry.plans.len());
                let count = match (group, stack.number.filter(|_| stack.named)) {
                    // The size is in the row above; here the group on screen.
                    _ if entry.enhanced.is_some() => entry.plans[active_plan].shown(),
                    (true, _) => counted(entry.total, unit),
                    (false, Some(n)) => {
                        format!("Series {n} · {}", counted(stack.slices.len(), unit))
                    }
                    (false, None) => counted(stack.slices.len(), unit),
                };
                // 12A.7: the card keeps a calm count; any warning is a mark, its text in the tip.
                let chip_label = |selected: bool| match (selected, small) {
                    _ if entry.enhanced.is_some() => {
                        format!("{}/{}", active_plan + 1, entry.plans.len())
                    }
                    (true, true) => format!("{}/{}", active_plan + 1, entry.plans.len()),
                    (true, false) => {
                        format!("{}/{}", active_plan + 1, counted_parts())
                    }
                    (false, true) => entry.plans.len().to_string(),
                    (false, false) => counted_parts(),
                };
                // The plane button is at the start of the count row; the title and the plane name
                // keep the full width.
                let chip_at = Pos2::new(left, y - 2.0);
                let chip_width = if plan_chip {
                    painter
                        .layout_no_wrap(
                            chip_label(selected),
                            FontId::proportional(M.font_small),
                            P.text,
                        )
                        .size()
                        .x
                        + M.icon_small
                        + 12.0
                } else {
                    0.0
                };
                let left = left + chip_width;
                // The count fits into the space left after the button; the part that does not fit
                // is in the tooltip. Instead of half a word ("20 s…"), the longest complete form
                // that fits: the full text, number and unit only, or the number only. The full text
                // is always in the tooltip.
                let avail = room - chip_width - 10.0;
                let total = if group {
                    entry.total
                } else {
                    stack.slices.len()
                };
                let fits = |text: &str| {
                    painter
                        .layout_no_wrap(
                            text.to_string(),
                            FontId::proportional(M.font_small),
                            P.muted,
                        )
                        .size()
                        .x
                        <= avail
                };
                let whole = if entry.enhanced.is_some() {
                    String::new()
                } else {
                    counted(total, unit)
                };
                let count = [count, whole, total.to_string()]
                    .into_iter()
                    .filter(|c| !c.is_empty())
                    // The name of a group is cut rather than replaced by a number.
                    .find(|c| entry.enhanced.is_some() || fits(c))
                    .unwrap_or_default();
                let slices = line(count, M.font_small, P.muted, avail.max(1.0));
                let slices_width = slices.size().x;
                clip.galley(Pos2::new(left, y), slices, P.text);
                if !warnings.is_empty() {
                    clip.text(
                        Pos2::new(left + slices_width + M.space[1], y),
                        Align2::LEFT_TOP,
                        "!",
                        FontId::proportional(M.font_small),
                        P.warning,
                    );
                }
                hits.push((
                    match row {
                        0 => "seri-1",
                        1 => "seri-2",
                        _ => "seri",
                    },
                    r,
                ));
                // In which panes the card is shown (information only).
                let panes: Vec<String> = app
                    .panes
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        app.panes.len() > 1
                            && app.sheet.is_none()
                            && p.assigned
                            && entry.holds(p.series)
                    })
                    .map(|(n, _)| (n + 1).to_string())
                    .collect();
                if !panes.is_empty() && !small {
                    // Numbers of the assigned panes: small framed badges.
                    let mut right = card.right() - M.space[1];
                    for n in panes.iter().rev() {
                        let g = painter.layout_no_wrap(
                            n.clone(),
                            FontId::proportional(M.font_small),
                            P.active,
                        );
                        let chip = egui::Rect::from_min_max(
                            Pos2::new(right - g.size().x - 6.0, card.bottom() - 16.0),
                            Pos2::new(right, card.bottom() - 3.0),
                        );
                        clip.rect_stroke(
                            chip,
                            M.radius_sm,
                            Stroke::new(1.0, P.active),
                            StrokeKind::Inside,
                        );
                        clip.galley(chip.center() - g.size() / 2.0, g, P.active);
                        right = chip.left() - 2.0;
                    }
                }
                if plan_chip {
                    // Plane button: "active / total" on the active card, the plane count on the
                    // others.
                    let g = painter.layout_no_wrap(
                        chip_label(selected),
                        FontId::proportional(M.font_small),
                        P.text_secondary,
                    );
                    let chip = egui::Rect::from_min_size(
                        chip_at,
                        Vec2::new(chip_width - 6.0, g.size().y + 4.0),
                    );
                    let cr =
                        ui.interact(chip, ui.scope_id().with(("plan-chip", i)), Sense::click());
                    // A click on the button does not select the card and does not change the active
                    // image.
                    on_chip = ui
                        .ctx()
                        .pointer_interact_pos()
                        .is_some_and(|p| chip.expand(1.0).contains(p));
                    if row == 0 {
                        hits.push(("plane-button", chip));
                    }
                    clip.rect_filled(
                        chip,
                        M.radius_sm,
                        if cr.hovered() {
                            P.raised_hover
                        } else {
                            theme::mix(P.surface, P.raised, 0.6)
                        },
                    );
                    clip.rect_stroke(
                        chip,
                        M.radius_sm,
                        Stroke::new(1.0, P.border),
                        StrokeKind::Inside,
                    );
                    // Arrow: points right when closed and down when open.
                    let c = Pos2::new(chip.left() + 2.0 + M.icon_small / 2.0, chip.center().y);
                    let arrow = if open {
                        [(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]
                    } else {
                        [(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]
                    };
                    clip.line(
                        arrow.map(|(x, y)| c + Vec2::new(x, y)).to_vec(),
                        Stroke::new(1.6, P.text_secondary),
                    );
                    clip.galley(
                        Pos2::new(
                            chip.left() + M.icon_small + 4.0,
                            chip.center().y - g.size().y / 2.0,
                        ),
                        g,
                        P.text_secondary,
                    );
                    // The button opens / closes the plane branch; a double-click on the body of the
                    // card does the same.
                    if cr.clicked() {
                        acts.push(Act::Branch(i));
                    }
                    let what = if open { "Collapse" } else { "Expand" };
                    cr.on_hover_text(format!("{what} {parts}"));
                }
                if response.drag_started_by(egui::PointerButton::Primary) {
                    dragged = Some(i);
                    app.plan_drag = None;
                }
                // The second click of a double-click is not a separate selection: the same series
                // does not go to a second empty pane. On a multi-plane card the second click opens
                // / closes the plane branch (`App::tap`); a quick third and fourth click are a new
                // pair.
                if response.clicked() && !on_chip && (group || !response.double_clicked()) {
                    let m = ui.input(|i| i.modifiers);
                    if m.ctrl || m.shift {
                        picked = Some((i, m.shift));
                    } else if group {
                        tapped = Some((i, None));
                    } else {
                        acts.push(Act::ClearPicks);
                        acts.push(Act::Series(i));
                    }
                }
                let mut tip = Vec::new();
                if group {
                    // Planes in acquisition order; the right-click menu goes directly to a plane.
                    tip.push(format!(
                        "{title} · {} · {}",
                        counted_parts(),
                        counted(entry.total, unit)
                    ));
                    for (k, p) in entry.plans.iter().enumerate() {
                        tip.push(format!(
                            "{part_title}{}: {} · {}",
                            k + 1,
                            p.shown(),
                            counted(p.len, unit)
                        ));
                    }
                    tip.push(if entry.enhanced.is_some() {
                        format!(
                            "Click: open · the selectors over the image change the {part} · \
                             double-click or arrow: expand / collapse"
                        )
                    } else if entry.clip {
                        "Click: all clips one after another · double-click or arrow: expand / \
                         collapse the clips"
                            .into()
                    } else {
                        "Click: all planes one after another · double-click or arrow: expand / \
                         collapse the planes"
                            .into()
                    });
                } else if elided || small {
                    tip.push(format!(
                        "{} · {}",
                        stack.label,
                        counted(stack.slices.len(), unit)
                    ));
                }
                if !warnings.is_empty() {
                    tip.push(warnings.join(", "));
                }
                if !panes.is_empty() && small {
                    tip.push(format!("Pane: {}", panes.join(", ")));
                }
                {
                    let compare = app.pane().assigned && !selected;
                    let many = app.picks.len();
                    response.context_menu(|ui| {
                        if many > 1 {
                            if ui
                                .button(format!("Open the {many} selected series side by side"))
                                .clicked()
                            {
                                acts.push(Act::OpenPicks(None));
                                ui.close();
                            }
                            ui.separator();
                        }
                        let b = ui.add_enabled(
                            compare && stack.displayable,
                            egui::Button::new("Compare Side by Side"),
                        );
                        let b = b
                            .on_hover_text(
                                "The active image stays in place; this series opens in an empty \
                                 pane",
                            )
                            .on_disabled_hover_text("This series is already in the active pane");
                        if b.clicked() {
                            acts.push(Act::Compare(i));
                            ui.close();
                        }
                        ui.menu_button("List view", |ui| {
                            for (v, (_, name)) in crate::prefs::SERIES_VIEWS.iter().enumerate() {
                                if ui
                                    .selectable_label(usize::from(app.series_view) == v, *name)
                                    .clicked()
                                {
                                    acts.push(Act::SeriesView(v as u8));
                                    ui.close();
                                }
                            }
                        });
                        if group {
                            ui.separator();
                        }
                        for (k, p) in entry.plans.iter().enumerate().filter(|_| group) {
                            if ui
                                .button(format!(
                                    "Only {part} {}: {} · {}",
                                    k + 1,
                                    p.shown(),
                                    counted(p.len, unit)
                                ))
                                .clicked()
                            {
                                acts.push(Act::Plan(i, k));
                                ui.close();
                            }
                        }
                    });
                }
                if !tip.is_empty() {
                    response.on_hover_text(tip.join("\n"));
                }
            }
        });
    app.hits.extend(hits);
    if let Some((i, range)) = picked {
        pick_series(app, &listed, i, range);
    }
    if let Some((first, plan)) = tapped {
        let double = app.second_tap(first, plan);
        if !double {
            acts.push(Act::ClearPicks);
        }
        acts.push(Act::Tap(first, plan, double));
    }
    if dragged.is_some() {
        app.series_drag = dragged;
    }
    if text_only {
        return;
    }
    let (from, to) = visible.unwrap_or((0, 0));
    app.want_thumbs(&wanted, from..to);
}

/// A plane row of an open card.
struct PlanRow {
    first: usize,
    k: usize,
    last: bool,
    name: String,
    /// The orientation if the name does not say it; the acquisition time for a clip.
    detail: Option<String>,
    clip: bool,
    /// What a row of an Enhanced object is ("phase").
    part: Option<&'static str>,
    /// Is the scope of the active pane this plane only (on the active row).
    only: bool,
    slices: usize,
    active: bool,
    thumb: Vec2,
    texture: Option<egui::TextureHandle>,
}

/// Plane row: indent, connecting line, small thumbnail, name and below it "Coronal · 8 slices".
/// Returns: the row started to be dragged.
fn plan_row(
    app: &App,
    ui: &mut Ui,
    r: egui::Rect,
    p: &PlanRow,
    tapped: &mut Option<(usize, Option<usize>)>,
    acts: &mut Vec<Act>,
) -> bool {
    let response = ui.interact(
        r,
        ui.scope_id().with(("plan", p.first, p.k)),
        Sense::click_and_drag(),
    );
    let trunk = r.left() + M.space[1] + 10.0;
    let card = egui::Rect::from_min_max(
        Pos2::new(trunk + 10.0, r.top() + 1.0),
        Pos2::new(r.right() - M.space[1], r.bottom() - 1.0),
    );
    let painter = ui.painter();
    let thread = Stroke::new(1.0, P.border);
    let bottom = if p.last {
        r.center().y
    } else {
        r.bottom() + 4.0
    };
    painter.vline(trunk, (r.top() - 4.0)..=bottom, thread);
    painter.hline(trunk..=card.left(), r.center().y, thread);
    if p.active {
        painter.rect_filled(card, M.radius_sm, P.raised);
        // The accent bar only in single-plane scope: while the whole card is navigated the row is
        // only marked.
        if p.only {
            let edge =
                egui::Rect::from_min_max(card.min, Pos2::new(card.left() + 3.0, card.bottom()));
            painter.rect_filled(edge, 0.0, P.accent);
        }
    } else if response.hovered() {
        painter.rect_filled(card, M.radius_sm, P.raised.gamma_multiply(0.6));
    }
    if response.has_focus() {
        painter.rect_stroke(
            card,
            M.radius_sm,
            Stroke::new(1.5, P.active),
            StrokeKind::Inside,
        );
    }
    let mut left = card.left() + M.space[2];
    if p.thumb.x > 0.0 {
        let frame =
            egui::Rect::from_min_size(Pos2::new(left, card.center().y - p.thumb.y / 2.0), p.thumb);
        painter.rect_filled(frame, M.radius_sm, Color32::BLACK);
        if let Some(t) = &p.texture {
            let size = t.resolution_vec2();
            let fit = size * (p.thumb.x / size.x).min(p.thumb.y / size.y);
            painter.image(
                t.id(),
                egui::Rect::from_center_size(frame.center(), fit),
                egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        left = frame.right() + M.space[2];
    }
    let room = (card.right() - left - M.space[1]).max(20.0);
    let line = |text: String, color: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(
            text,
            FontId::proportional(M.font_small),
            color,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        painter.layout_job(job)
    };
    let clip = painter.with_clip_rect(card);
    let name = line(
        p.name.clone(),
        if p.active { P.text } else { P.text_secondary },
    );
    let count = counted(p.slices, if p.clip { "frame" } else { "slice" });
    let word = (p.part).unwrap_or(if p.clip { "clip" } else { "plane" });
    let word_title = match (p.part, p.clip) {
        (Some(_), _) => "",
        (None, true) => "Clip ",
        (None, false) => "Plane ",
    };
    let mut detail = line(
        p.detail
            .as_ref()
            .map_or_else(|| count.clone(), |s| format!("{s} · {count}")),
        P.muted,
    );
    if detail.elided {
        detail = line(count.clone(), P.muted);
    }
    let top = card.center().y - (name.size().y + detail.size().y) / 2.0;
    let below = top + name.size().y;
    clip.galley(Pos2::new(left, top), name, P.text);
    clip.galley(Pos2::new(left, below), detail, P.text);
    if response.clicked() {
        *tapped = Some((p.first, Some(p.k)));
    }
    let started = response.drag_started_by(egui::PointerButton::Primary);
    response.context_menu(|ui| {
        if ui
            .button(format!("Only this {word}: open in the active pane"))
            .clicked()
        {
            acts.push(Act::DropPlan(p.first, p.k, app.active));
            ui.close();
        }
        if ui.button("Collapse the branch").clicked() {
            acts.push(Act::Branch(p.first));
            ui.close();
        }
    });
    let side = (p.detail.as_ref()).map_or_else(String::new, |s| format!(" · {s}"));
    response.on_hover_text(format!(
        "{word_title}{}: {}{side} · {count}\nClick: only this {word} · double-click: collapse the \
         branch",
        p.k + 1,
        p.name
    ));
    started
}

/// Ctrl+click adds the series to the selection or removes it; Shift+click selects from the last
/// selected one up to here. At the first Ctrl+click the series of the active pane is selected too
/// (in the C++ list that row is already selected).
fn pick_series(app: &mut App, listed: &[usize], i: usize, range: bool) {
    let current = app
        .pane()
        .assigned
        .then(|| app.pane().series)
        .and_then(|s| {
            let study = app.study.as_ref()?;
            Some(study.cards(app.plan_order).of(s)?.first())
        });
    if app.picks.is_empty() {
        app.picks.extend(current.filter(|&c| c != i || range));
        app.pick_from = current;
    }
    let at = |s: usize| listed.iter().position(|&x| x == s);
    match (range, app.pick_from.and_then(at), at(i)) {
        (true, Some(a), Some(b)) => {
            app.picks = listed[a.min(b)..=a.max(b)].to_vec();
        }
        _ => {
            match app.picks.iter().position(|&x| x == i) {
                Some(p) => {
                    app.picks.remove(p);
                }
                None => app.picks.push(i),
            }
            app.pick_from = Some(i);
        }
    }
    app.status = match app.picks.len() {
        0 | 1 => String::new(),
        n => format!(
            "{n} series selected: drag them to a pane, or right-click and open them side \
                      by side"
        ),
    };
    app.redraw();
}

/// A row of the series list: a study heading (`sections` index) or a card (card index, position in
/// the thumbnail list).
#[derive(Clone, Copy)]
enum ListRow {
    Head(usize),
    Card(usize, usize),
    /// A plane of an open card: (card index, plane, position in the thumbnail list).
    Plan(usize, usize, usize),
}

struct HeadState {
    narrow: bool,
    several: bool,
    folded: bool,
    active: bool,
    /// Not visible in any pane: "Side by Side" is offered.
    comparable: bool,
    id: u64,
    cards: usize,
}

fn heading_height(h: &crate::app::session::Heading, narrow: bool, several: bool) -> f32 {
    match (narrow, h.note.is_empty() && !several) {
        (true, _) => 22.0,
        (false, true) => 26.0,
        (false, false) => 40.0,
    }
}

/// Study heading. Date, time and modality; below them the study description. With more than one
/// study a click expands / collapses the heading (the image selection does not change), and the
/// "Side by Side" and close buttons are visible.
fn study_heading(
    ui: &mut Ui,
    r: egui::Rect,
    h: &crate::app::session::Heading,
    s: HeadState,
    hits: &mut Vec<(&'static str, egui::Rect)>,
    acts: &mut Vec<Act>,
) {
    let sense = if s.several {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(r, ui.scope_id().with(("tetkik", s.id)), sense);
    let body = r.shrink2(Vec2::new(M.space[1], 1.0));
    let fill = if s.several && response.hovered() {
        P.raised_hover
    } else {
        theme::mix(P.surface, P.raised, 0.7)
    };
    ui.painter().rect_filled(body, M.radius_sm, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            body,
            M.radius_sm,
            Stroke::new(1.5, P.active),
            StrokeKind::Inside,
        );
    }
    let mut left = body.left() + M.space[2];
    let line = body.top() + if s.narrow { 10.0 } else { 12.0 };
    if s.several {
        // Triangle pointing down when open and right when closed.
        let c = Pos2::new(left + 4.0, line);
        let points = if s.folded {
            vec![
                c + Vec2::new(-2.5, -4.0),
                c + Vec2::new(-2.5, 4.0),
                c + Vec2::new(3.5, 0.0),
            ]
        } else {
            vec![
                c + Vec2::new(-4.0, -2.5),
                c + Vec2::new(4.0, -2.5),
                c + Vec2::new(0.0, 3.5),
            ]
        };
        ui.painter().add(egui::Shape::convex_polygon(
            points,
            P.text_secondary,
            Stroke::NONE,
        ));
        left += 13.0;
    }
    let mut right = body.right() - M.space[1];
    // Right limit of the second row: the description does not go under the "Side by Side" button.
    let mut note_right = right;
    let mut taken = false;
    if s.several && !s.narrow {
        let at = egui::Rect::from_center_size(Pos2::new(right - 9.0, line), Vec2::splat(18.0));
        let x = ui.interact(
            at,
            ui.scope_id().with(("tetkik-kapat", s.id)),
            Sense::click(),
        );
        let (fill, ink) = theme::colors(State::on(false), &x);
        ui.painter().rect_filled(at, M.radius_sm, fill);
        icons::paint(ui.painter(), at, Glyph::Close, M.icon_small - 5.0, ink);
        taken |= x.contains_pointer();
        if x.on_hover_text("Close this study only").clicked() {
            acts.push(Act::ClosePart(s.id));
        }
        right = at.left() - 2.0;
        if s.comparable {
            let g = ui.painter().layout_no_wrap(
                "Side by Side".into(),
                FontId::proportional(M.font_small),
                P.text,
            );
            let at = egui::Rect::from_center_size(
                Pos2::new(note_right - g.size().x / 2.0 - 6.0, line + 16.0),
                g.size() + Vec2::new(12.0, 4.0),
            );
            let c = ui.interact(at, ui.scope_id().with(("yan-yana", s.id)), Sense::click());
            hits.push(("yan-yana", at));
            taken |= c.contains_pointer();
            let fill = if c.hovered() {
                P.raised_hover
            } else {
                P.surface
            };
            ui.painter().rect_filled(at, M.radius_sm, fill);
            ui.painter().rect_stroke(
                at,
                M.radius_sm,
                Stroke::new(1.0, if c.has_focus() { P.active } else { P.border }),
                StrokeKind::Inside,
            );
            ui.painter().galley(at.center() - g.size() / 2.0, g, P.text);
            if c.on_hover_text(
                "Compare side by side: the active image stays in place and this study opens in an \
                 empty pane",
            )
            .clicked()
            {
                acts.push(Act::ComparePart(s.id));
            }
            note_right = at.left() - 3.0;
        }
    }
    let text = |t: &str, size: f32, color: Color32, width: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(
            t.to_string(),
            FontId::proportional(size),
            color,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
        ui.painter().layout_job(job)
    };
    let title = text(
        if s.narrow { &h.short } else { &h.title },
        if s.narrow { M.font_small } else { M.font_label },
        if s.active { P.active } else { P.text },
        right - left,
    );
    let size = title.size();
    ui.painter()
        .galley(Pos2::new(left, line - size.y / 2.0), title, P.text);
    if !s.narrow && !h.note.is_empty() {
        let note = text(&h.note, M.font_small, P.text_secondary, note_right - left);
        ui.painter()
            .galley(Pos2::new(left, line + 9.0), note, P.text_secondary);
    }
    if !s.several {
        response.on_hover_text(format!("{}\n{}", h.title, h.note).trim_end().to_string());
        return;
    }
    if response.clicked() && !taken {
        acts.push(Act::Fold(s.id));
    }
    response.context_menu(|ui| {
        if ui
            .add_enabled(s.comparable, egui::Button::new("Compare Side by Side"))
            .on_disabled_hover_text("This study is already in a pane")
            .clicked()
        {
            acts.push(Act::ComparePart(s.id));
            ui.close();
        }
        if ui
            .button(if s.folded {
                "Show Series"
            } else {
                "Hide Series"
            })
            .clicked()
        {
            acts.push(Act::Fold(s.id));
            ui.close();
        }
        ui.separator();
        if ui.button("Close This Study…").clicked() {
            acts.push(Act::ClosePart(s.id));
            ui.close();
        }
    });
    if !taken {
        let mut tip = h.title.clone();
        if !h.note.is_empty() {
            tip.push_str(&format!("\n{}", h.note));
        }
        tip.push_str(&format!("\n{} series · click: expand / collapse", s.cards));
        if s.narrow {
            // A narrow list has no room for the buttons; the same actions are in the menu.
            tip.push_str(" · right-click: compare side by side, close the study");
        }
        response.on_hover_text(tip);
    }
}

/// A dragged card changes a pane only if it is dropped on that pane.
fn drag_series(app: &mut App, ctx: &egui::Context, acts: &mut Vec<Act>) {
    let Some(series) = app.series_drag else {
        return;
    };
    if ctx.input(|i| i.pointer.primary_down()) {
        if let Some(at) = ctx.pointer_latest_pos() {
            let label = app
                .study
                .as_ref()
                .and_then(|s| s.stacks().get(series))
                .map_or_else(String::new, |s| s.label.clone());
            let plan = app.plan_drag.and_then(|(first, k)| {
                let study = app.study.as_ref()?;
                Some(study.cards(app.plan_order).of(first)?.plans.get(k)?.shown())
            });
            let label = match app.picks.len() {
                _ if plan.is_some() => plan.unwrap_or(label),
                n if n > 1 && app.picks.contains(&series) => format!("{n} series"),
                _ => label,
            };
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                Id::unique("series_drag"),
            ))
            .text(
                at + Vec2::new(12.0, 8.0),
                Align2::LEFT_TOP,
                label,
                FontId::proportional(12.0),
                P.active,
            );
        }
        return;
    }
    app.series_drag = None;
    let plan = app.plan_drag.take();
    if let Some(target) = app.pane_under() {
        acts.push(if let Some((first, k)) = plan {
            Act::DropPlan(first, k, target)
        } else if app.picks.len() > 1 && app.picks.contains(&series) {
            Act::OpenPicks(Some(target))
        } else {
            Act::Drop(series, target)
        });
    }
}

/// Slice slider of a pane: the first slice is at the top. The counter comes from the image on
/// screen.
fn rail(app: &App, ui: &mut Ui, index: usize, area: egui::Rect, acts: &mut Vec<Act>) {
    ui.painter().rect_filled(area, 0.0, P.bg);
    // On a multi-plane card the slider is the position in the card.
    let (at, count) = app.position_in(index);
    if count == 0 {
        return;
    }
    let pane = &app.panes[index];
    let wide = area.width() >= 20.0;
    if let Some(s) = pane.shown.as_ref().filter(|_| wide) {
        // In the tiled grid the number is the position of the window (the page); in a maximized
        // cell it is the slice.
        let shown = match &app.sheet {
            Some(_) => at,
            None => app
                .place_in(index, s.request.series, s.request.slice)
                .map_or(s.request.slice, |p| p.position),
        };
        ui.painter().text(
            Pos2::new(area.center().x, area.top() + 8.0),
            Align2::CENTER_CENTER,
            format!("{}", shown + 1),
            FontId::proportional(M.font_small),
            P.text_secondary,
        );
    }
    let response = ui.interact(area, Id::unique(("rail", pane.id)), Sense::click_and_drag());
    let track = egui::Rect::from_min_max(
        Pos2::new(area.center().x - 3.0, area.top() + 24.0),
        Pos2::new(area.center().x + 3.0, area.bottom() - 10.0),
    );
    let last = (count - 1).max(1) as f32;
    let y = track.top() + track.height() * at as f32 / last;
    ui.painter().rect_filled(track, 3.0, P.raised);
    ui.painter().circle_filled(
        Pos2::new(track.center().x, y),
        if wide { 7.0 } else { 5.0 },
        P.accent,
    );
    if let Some(at) = response.interact_pointer_pos() {
        let f = ((at.y - track.top()) / track.height().max(1.0)).clamp(0.0, 1.0);
        acts.push(Act::PaneSlice(
            index,
            (f * (count - 1) as f32).round() as usize,
        ));
    }
    // The C++ counter tooltip: the image number in the file can differ from the display order.
    let number = pane.shown.as_ref().and_then(|s| {
        let stack = app.study.as_ref()?.stacks().get(s.request.series)?;
        stack.slices.get(s.request.slice)?.instance_number
    });
    let sheet = app.sheet.as_ref().filter(|_| app.maximized.is_none());
    response.on_hover_text(match number {
        _ if sheet.is_some_and(|s| s.paged) => format!("Page {}/{count}", at + 1),
        _ if sheet.is_some() => format!("Slice in the first cell: {}", at + 1),
        Some(n) => format!("Display order {}/{count} · DICOM image number {n}", at + 1),
        None => format!("Display order {}/{count}", at + 1),
    });
}

/// Grid: rows share the column boundaries; the computation is in physical pixels (difference
/// between panes ≤1 px).
fn image_area(app: &mut App, ui: &mut Ui, acts: &mut Vec<Act>) {
    let mut area = ui.max_rect();
    let ppp = ui.ctx().pixels_per_point();
    let px = |v: f32| f64::from((v * ppp).round());
    app.overlays.clear();
    if app.sheet.is_some() {
        let strip =
            egui::Rect::from_min_max(area.min, Pos2::new(area.right(), area.top() + M.tabs));
        area.min.y = strip.bottom();
        sheet_strip(app, ui, strip, acts);
    } else if app.clip_bar().is_some() {
        let strip = egui::Rect::from_min_max(
            Pos2::new(area.left(), area.bottom() - M.button - 4.0),
            area.max,
        );
        area.max.y = strip.top();
        player(app, ui, strip, acts);
    }
    if app.sheet.is_some() && app.maximized.is_none() {
        let strip =
            egui::Rect::from_min_max(Pos2::new(area.right() - M.rail, area.top()), area.max);
        area.max.x = strip.left();
        rail(app, ui, app.active, strip, acts);
    }
    let full = Rect {
        x: px(area.left()),
        y: px(area.top()),
        w: px(area.width()),
        h: px(area.height()),
    };
    let points = |r: Rect| {
        egui::Rect::from_min_size(
            Pos2::new(r.x as f32 / ppp, r.y as f32 / ppp),
            Vec2::new(r.w as f32 / ppp, r.h as f32 / ppp),
        )
    };
    let (rows, columns) = app.grid;
    let handle = (M.divider * ppp).round() as i64;
    let widths = pane::sizes(full.w as i64, columns, handle, app.col_shares.as_deref());
    let heights = pane::sizes(full.h as i64, rows, handle, app.row_shares.as_deref());
    let cells = pane::cells(full, &widths, &heights, handle);
    if let Some(m) = app.maximized {
        draw_pane(app, ui, m, full, points(full), acts);
        return;
    }
    for (index, cell) in cells.iter().enumerate().take(app.panes.len()) {
        draw_pane(app, ui, index, *cell, points(*cell), acts);
    }
    for (vertical, sizes) in [(true, &widths), (false, &heights)] {
        let mut at = if vertical { full.x } else { full.y };
        for (i, size) in sizes.iter().enumerate().take(sizes.len() - 1) {
            at += *size as f64;
            let r = if vertical {
                Rect {
                    x: at,
                    w: handle as f64,
                    ..full
                }
            } else {
                Rect {
                    y: at,
                    h: handle as f64,
                    ..full
                }
            };
            at += handle as f64;
            divider(app, ui, (vertical, i), points(r), sizes, acts);
        }
    }
}

/// As in the original, only the line is visible while dragging; the size is applied on release.
/// The dimensions of an Enhanced object at the top right of the image: one selector for each that
/// has a choice, nothing for a classic series. Every selector is a layer of its own, so that a click
/// or the wheel on it does not reach the image. Returns the height it takes.
fn group_selectors(
    app: &App,
    ui: &Ui,
    index: usize,
    inner: egui::Rect,
    acts: &mut Vec<Act>,
) -> f32 {
    let ctx = ui.ctx();
    let sheet = app.sheet.is_some() && app.maximized.is_none();
    // One place for the tiled view: all its cells show the same group.
    let last_column = app
        .sheet
        .as_ref()
        .map_or(0, |_| app.grid.1.saturating_sub(1));
    if app.export_layers.is_some() || sheet && index != last_column {
        return 0.0;
    }
    let choices = app.choices(index);
    if choices.is_empty() || inner.width() < 120.0 || inner.height() < 90.0 {
        return 0.0;
    }
    // In a small pane the captions of the steps are left out; the list has every value.
    let compact = inner.width() < 420.0;
    let height: f32 = 24.0;
    let mut y = inner.top() + 4.0;
    for c in &choices {
        let kind = c.dimension.kind;
        let values = &c.dimension.values;
        let phase = kind == lean_index::AxisKind::Phase;
        let playing = phase && app.phases_playing(index);
        let area = egui::Area::new(egui::Id::unique(("group", app.panes[index].id, c.axis)))
            .order(egui::Order::Middle)
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(Pos2::new(inner.right() - 4.0, y))
            .constrain_to(inner)
            .sense(Sense::hover());
        let mut to = None;
        let shown = area.show(ctx, |ui| {
            egui::Frame::new()
                .fill(P.surface.gamma_multiply(0.92))
                .stroke(Stroke::new(1.0, P.border))
                .corner_radius(M.radius_sm)
                .inner_margin(egui::Margin::symmetric(3, 1))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.spacing_mut().button_padding = Vec2::new(4.0, 1.0);
                        let noun = crate::dims::nouns(kind).0;
                        let step = |ui: &mut Ui, text: &str, tip: String, on: bool| {
                            ui.add_enabled(on, egui::Button::new(text).small().frame(false))
                                .on_hover_text(tip)
                                .clicked()
                        };
                        if !compact && step(ui, "‹", format!("Previous {noun}"), c.now > 0) {
                            to = Some(c.now - 1);
                        }
                        let mut text = crate::dims::value_short(c.dimension, c.now);
                        if !compact {
                            text.push_str(&format!("  {}/{}", c.now + 1, values.len()));
                        }
                        let room = (inner.width() - 90.0).clamp(60.0, 260.0);
                        let label = egui::RichText::new(text).size(M.font_small).color(P.text);
                        let button = egui::Button::new(label).truncate().frame(false);
                        ui.scope(|ui| {
                            ui.set_max_width(room);
                            egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(320.0)
                                    .show(ui, |ui| {
                                        for (k, v) in values.iter().enumerate() {
                                            let mut text = crate::dims::value_long(kind, v);
                                            if let Some(t) =
                                                crate::dims::after_first(c.dimension, k)
                                            {
                                                text.push_str(&format!("   {t}"));
                                            }
                                            if ui.selectable_label(k == c.now, text).clicked() {
                                                to = Some(k);
                                                ui.close();
                                            }
                                        }
                                    });
                            })
                        });
                        let more = c.now + 1 < values.len();
                        if !compact && step(ui, "›", format!("Next {noun}"), more) {
                            to = Some(c.now + 1);
                        }
                        if phase && !sheet {
                            let name = if playing { "Stop" } else { "Play" };
                            let play = ui.add(
                                egui::Button::new(egui::RichText::new(name).size(M.font_small))
                                    .small()
                                    .selected(playing),
                            );
                            if play
                                .on_hover_text(
                                    "Plays the phases of this slice. The speed is a display speed, \
                                     not the acquisition time. Space plays through the slices.",
                                )
                                .clicked()
                            {
                                acts.push(Act::Phases(index));
                            }
                        }
                    });
                });
        });
        // The wheel over a selector changes its value; over the image it changes the slice.
        if shown.response.contains_pointer() && to.is_none() {
            let steps = ctx.input(|i| {
                (i.events.iter())
                    .map(|e| match e {
                        egui::Event::MouseWheel { delta, .. } if delta.y > 0.0 => -1,
                        egui::Event::MouseWheel { delta, .. } if delta.y < 0.0 => 1,
                        _ => 0i64,
                    })
                    .sum::<i64>()
            });
            let next = (c.now as i64 + steps.signum()).clamp(0, values.len() as i64 - 1) as usize;
            to = (next != c.now).then_some(next);
        }
        if let Some(value) = to {
            acts.push(Act::Group(index, c.axis, value));
        }
        y += height.max(shown.response.rect.height()) + 2.0;
        if y + height > inner.bottom() - 40.0 {
            break;
        }
    }
    y - inner.top() - 4.0
}

fn divider(
    app: &mut App,
    ui: &mut Ui,
    (vertical, index): (bool, usize),
    r: egui::Rect,
    sizes: &[i64],
    acts: &mut Vec<Act>,
) {
    let response = ui
        .interact(
            r,
            Id::unique(("divider", vertical, index)),
            Sense::click_and_drag(),
        )
        .on_hover_and_drag_cursor(if vertical {
            egui::CursorIcon::ResizeHorizontal
        } else {
            egui::CursorIcon::ResizeVertical
        });
    ui.painter().rect_filled(r, 0.0, P.bg);
    if response.double_clicked() {
        acts.push(Act::Equalize);
        return;
    }
    let ppp = f64::from(ui.ctx().pixels_per_point());
    let pointer = response
        .interact_pointer_pos()
        .map(|p| f64::from(if vertical { p.x } else { p.y }) * ppp);
    if response.drag_started() {
        app.divider = pointer.map(|p| (vertical, index, p));
    }
    let Some((_, _, start)) = app.divider.filter(|d| (d.0, d.1) == (vertical, index)) else {
        return;
    };
    if let Some(now) = pointer.filter(|_| response.dragged()) {
        let shift = ((now - start) / ppp) as f32;
        let line = r.translate(if vertical {
            Vec2::new(shift, 0.0)
        } else {
            Vec2::new(0.0, shift)
        });
        ui.painter().rect_filled(line, 0.0, P.active);
    }
    if response.drag_stopped() {
        app.divider = None;
        if let Some(end) = response
            .interact_pointer_pos()
            .map(|p| f64::from(if vertical { p.x } else { p.y }) * ppp)
        {
            let shares = pane::move_divider(sizes, index, (end - start) as i64, 80);
            if vertical {
                app.col_shares = Some(shares);
            } else {
                app.row_shares = Some(shares);
            }
            ui.ctx().request_discard("pane size");
        }
    }
}

fn draw_pane(
    app: &mut App,
    ui: &mut Ui,
    index: usize,
    cell_px: Rect,
    cell: egui::Rect,
    acts: &mut Vec<Act>,
) {
    let ppp = ui.ctx().pixels_per_point();
    let single = app.panes.len() == 1 || app.maximized.is_some();
    // In the tiled view the whole page has a single slider (`image_area`).
    let sheet = app.sheet.is_some() && app.maximized.is_none();
    let rail_width = if sheet {
        0.0
    } else if cell.width() >= 200.0 {
        M.rail
    } else {
        M.rail_narrow
    };
    let body = egui::Rect::from_min_max(cell.min, cell.max - Vec2::new(rail_width, 0.0));
    let strip = egui::Rect::from_min_max(Pos2::new(body.right(), cell.top()), cell.max);
    // The active frame is 2 points; at a fractional scale its antialiased edge must not overlap the
    // image.
    let inner = body.shrink(3.0);
    // In a single large pane a strip is reserved so that the corner text does not overlap the
    // image; in a grid no space is spent.
    let band = if single && app.overlay && (inner.width() < 700.0 || inner.height() < 500.0) {
        38.0
    } else {
        0.0
    };
    // The image area is snapped to the pixel grid; the strips start from the same rectangle and
    // cover no row.
    let asked = inner.shrink2(Vec2::new(0.0, band));
    let snap = |v: f32| f64::from((v * ppp).round());
    let (left, top) = (snap(asked.left()), snap(asked.top()));
    let viewport = Rect {
        x: left,
        y: top,
        w: (snap(asked.right()) - left).max(1.0),
        h: (snap(asked.bottom()) - top).max(1.0),
    };
    let picture = egui::Rect::from_min_max(
        Pos2::new(viewport.x as f32 / ppp, viewport.y as f32 / ppp),
        Pos2::new(
            (viewport.x + viewport.w) as f32 / ppp,
            (viewport.y + viewport.h) as f32 / ppp,
        ),
    );
    let pane = &mut app.panes[index];
    (pane.cell, pane.viewport) = (cell_px, viewport);
    pane.frame = Rect {
        x: snap(inner.left()),
        y: snap(inner.top()),
        w: (snap(inner.right()) - snap(inner.left())).max(1.0),
        h: (snap(inner.bottom()) - snap(inner.top())).max(1.0),
    };
    pane.drawn = pane.shown.as_ref().map(|s| s.request.seq);
    let painter = ui.painter().with_clip_rect(cell);
    let active = index == app.active;
    let drop_target = app.series_drag.is_some() && app.pane_under() == Some(index);
    let border = if drop_target {
        Stroke::new(3.0, P.accent)
    } else if active {
        Stroke::new(1.5, P.active)
    } else {
        Stroke::new(1.0, P.border_subtle)
    };
    painter.rect_stroke(body, 0.0, border, StrokeKind::Inside);
    if band > 0.0 {
        // The strips are black too: the image area stays a single color.
        for strip in [
            egui::Rect::from_min_max(inner.min, Pos2::new(inner.right(), picture.top())),
            egui::Rect::from_min_max(Pos2::new(inner.left(), picture.bottom()), inner.max),
        ] {
            painter.rect_filled(strip, 0.0, Color32::BLACK);
        }
    }
    if !sheet {
        rail(app, ui, index, strip, acts);
    }
    // Temporary Ctrl group: a separate yellow frame inside the blue active frame.
    if app.link.member(app.panes[index].id) && app.export_layers.is_none() {
        painter.rect_stroke(
            body.shrink(3.0),
            5.0,
            Stroke::new(3.0, GROUP),
            StrokeKind::Inside,
        );
    }
    let pane = &app.panes[index];
    let Some(shown) = pane.shown.clone() else {
        painter.rect_filled(inner, 0.0, Color32::BLACK);
        if app.sheet.is_some() && !pane.assigned {
            return;
        }
        let stack = app
            .study
            .as_ref()
            .filter(|_| pane.assigned)
            .and_then(|s| s.stacks().get(pane.series));
        let mut color = P.text_secondary;
        let roomy = inner.width() >= 300.0 && inner.height() >= 180.0;
        let (head, detail) = match (&app.study, stack) {
            // The first screen: what the program is, how to begin, and what it is not for.
            (None, _) if single && roomy => (
                "LeanDicom".to_string(),
                "Explore DICOM images and 3D reconstructions.".to_string(),
            ),
            (None, _) => (
                "No study is open".to_string(),
                "Open Folder (Ctrl+O), or drag a folder onto the window".to_string(),
            ),
            // The reason + the real next step. In a small pane only the reason is written (no
            // overflow).
            _ if !pane.error.is_empty() => {
                color = Color32::from_rgb(0xff, 0x8a, 0x80);
                let step = if roomy {
                    "\nGo to another slice and come back, or rescan the folder (Ctrl+Shift+R)."
                } else {
                    ""
                };
                (
                    "The image could not be displayed".to_string(),
                    format!("{}{step}", pane.error),
                )
            }
            (Some(_), Some(s)) if !s.displayable => (
                "This series cannot be displayed".to_string(),
                format!(
                    "{}{}",
                    if s.notes.is_empty() {
                        "No readable slice".to_string()
                    } else {
                        s.notes.join(", ")
                    },
                    if roomy {
                        "\nUnsupported or unreadable data. Select another series on the left."
                    } else {
                        ""
                    }
                ),
            ),
            (Some(_), None) if single && !app.notice.is_empty() => {
                (app.notice.clone(), String::new())
            }
            (Some(_), None) => (
                "Empty pane".to_string(),
                "Click a series card or drag it here".to_string(),
            ),
            _ => ("Loading the image…".to_string(), String::new()),
        };
        let wrap = (inner.width() - 24.0).max(50.0);
        let first = painter.layout(
            head,
            FontId::proportional(if single { 18.0 } else { M.font_heading }),
            color,
            wrap,
        );
        let second = painter.layout(detail, FontId::proportional(M.font_label), P.muted, wrap);
        let total = first.size().y + M.space[2] + second.size().y;
        let mut at = Pos2::new(inner.center().x, inner.center().y - total / 2.0);
        if app.study.is_none() && single && inner.height() > total + 200.0 {
            let badge = egui::Rect::from_center_size(
                Pos2::new(at.x, at.y - M.space[5] - 28.0),
                Vec2::splat(56.0),
            );
            painter.circle(badge.center(), 28.0, P.surface, Stroke::new(1.0, P.border));
            icons::paint(&painter, badge, Glyph::FolderOpen, 26.0, P.accent);
        }
        let below = at.y + total + M.space[4];
        let first_height = first.size().y;
        painter.galley(at - Vec2::new(first.size().x / 2.0, 0.0), first, color);
        at.y += first_height + M.space[2];
        painter.galley(at - Vec2::new(second.size().x / 2.0, 0.0), second, P.muted);
        if app.study.is_none() && inner.height() > total + 80.0 {
            let row = egui::Rect::from_center_size(
                Pos2::new(inner.center().x, below + 14.0),
                Vec2::new(132.0, 32.0),
            );
            if ui
                .put(
                    row,
                    egui::Button::new(egui::RichText::new("Open Folder…").color(P.accent_text))
                        .fill(P.accent),
                )
                .clicked()
            {
                acts.push(Act::Open);
            }
            if single {
                // Under the button: the other way to begin, then the short intended-use line. In
                // little room only the part of it that must stay visible.
                let mut y = row.bottom() + M.space[2];
                let lines: &[(&str, Color32)] = if roomy {
                    &[
                        ("or drag a folder here", P.muted),
                        (crate::usage::SHORT, P.text_secondary),
                    ]
                } else {
                    &[(crate::usage::NOT_CLINICAL, P.text_secondary)]
                };
                for &(text, color) in lines {
                    let line = painter.layout(
                        text.to_string(),
                        FontId::proportional(M.font_label),
                        color,
                        wrap,
                    );
                    if y + line.size().y > inner.bottom() - M.space[2] {
                        break;
                    }
                    let height = line.size().y;
                    painter.galley(
                        Pos2::new(inner.center().x - line.size().x / 2.0, y),
                        line,
                        color,
                    );
                    y += height + M.space[3];
                }
            }
        }
        return;
    };
    let pane_id = app.panes[index].id;
    let selectors = group_selectors(app, ui, index, inner, acts);
    // In a PNG capture the layers follow the allow list (no navigation lines, selection box or
    // hints).
    let export = app.export_layers;
    let (tag, reference_lines) = if export.is_some() {
        (None, Vec::new())
    } else {
        navigation_overlay(app, ui, index, &shown, viewport, ppp)
    };
    if export.is_none_or(|l| l.measures) {
        app.paint_ink(&painter, index);
    }
    if export.is_none() && app.pane_under() == Some(index) {
        ui.ctx().set_cursor_icon(app.cursor_icon(index));
    }
    let dragging = app.selection_pane() == Some(pane_id);
    // In a save the choice of text comes from the dialog; warnings and confirmed identity are drawn
    // even with the text off.
    if !app.overlay && export.is_none() {
        if let Some(([a, b], clip)) = tag {
            painter.with_clip_rect(clip).text(
                a + (b - a) * 0.12 + Vec2::new(5.0, -5.0),
                Align2::LEFT_BOTTOM,
                format!("P{}", app.active + 1),
                FontId::proportional(12.0),
                REFERENCE,
            );
        }
        app.label_obstacles.remove(&pane_id);
        app.paint_measurements(&painter, index);
        if dragging {
            selection_box(app, &painter, ppp);
        }
        return;
    }
    // In a small pane the low-priority text is shortened; orientation, slice and window stay.
    let compact = !single && (picture.width() < 360.0 || picture.height() < 260.0);
    // A very small pane (3×3 in a narrow window): only the shortest forms.
    let tiny = !single && (picture.width() < 210.0 || picture.height() < 150.0);
    let size = if compact { M.font_small } else { M.font_label };
    // The pane texts are placed together. The order is the priority: orientation, mirror, warnings,
    // slice / plane, window, then secondary information. Every text tries its forms from long to
    // short; the first form that does not collide with the earlier ones, fits the pane and does not
    // cover a measurement handle is written. If a mandatory text fits in no form, it is still
    // written in its shortest form; a secondary text is skipped. Measurements, reference lines and
    // the image do not move; the font size is not reduced.
    let handles = if export.is_none() {
        app.measure_points_on_screen(index)
    } else {
        Vec::new()
    };
    let mut overlays: Vec<egui::Rect> = Vec::new();
    let mut put = |anchors: &[(Pos2, Align2)], variants: &[String], color: Color32, must: bool| {
        let font = FontId::proportional(size);
        let mut chosen = None;
        'search: for text in variants.iter().filter(|t| !t.is_empty()) {
            let galley = painter.layout_no_wrap(text.clone(), font.clone(), color);
            for &(pos, align) in anchors {
                let r = align.anchor_size(pos, galley.size());
                let fits = inner.expand(0.5).contains_rect(r);
                let clear = overlays.iter().all(|o| !o.intersects(r.expand(2.0)));
                let off_handles = handles.iter().all(|p| !r.expand(6.0).contains(*p));
                if fits && clear && off_handles {
                    chosen = Some((r, galley));
                    break 'search;
                }
            }
        }
        if chosen.is_none() && must {
            // The shortest form, if possible in the corner where it collides with no other text.
            let text = variants.iter().rfind(|t| !t.is_empty())?;
            let galley = painter.layout_no_wrap(text.clone(), font, color);
            let at = anchors
                .iter()
                .map(|&(pos, align)| align.anchor_size(pos, galley.size()))
                .find(|r| overlays.iter().all(|o| !o.intersects(r.expand(2.0))))
                .or_else(|| {
                    anchors
                        .first()
                        .map(|&(pos, align)| align.anchor_size(pos, galley.size()))
                })?;
            chosen = Some((at, galley));
        }
        let (r, galley) = chosen?;
        // If a reference line passes under the text, the background gets darker; the line is not
        // moved.
        let crossed = reference_lines
            .iter()
            .any(|l| segment_meets(r.expand(1.0), l[0], l[1]));
        let alpha = if crossed { 232 } else { 140 };
        painter.rect_filled(r.expand(1.0), 0.0, Color32::from_black_alpha(alpha));
        painter.galley(r.min, galley, color);
        overlays.push(r.expand(2.0).intersect(cell));
        Some(r)
    };
    let stack = app
        .study
        .as_ref()
        .and_then(|s| s.stacks().get(shown.request.series));
    let (mut name, total) = stack.map_or((String::new(), 0), |s| (s.label.clone(), s.slices.len()));
    // In a clip the frames are a time sequence; they are not called "slices". The user-facing
    // number is 1-based.
    let unit = if stack.is_some_and(|s| s.clip) {
        "Frame"
    } else {
        "Slice"
    };
    let mut count = format!("{}/{total}", shown.request.slice + 1);
    let mut plan_long = String::new();
    let mut plan_short = String::new();
    // Consecutive planes on a single card: the counter is the position in the card, and the name
    // and plane information come from the plane of the PRESENTED frame (not from InstanceNumber).
    let place = (shown.request.study == app.study_gen)
        .then(|| app.place_in(index, shown.request.series, shown.request.slice))
        .flatten();
    // The counter is within the scope of the pane: the total of the plane in single-plane scope, of
    // the card in card scope. In the tiled grid it is the same as the "10–18 / 127" at the top.
    if let Some(sheet) = &app.sheet
        && let Some(at) = sheet.place(shown.request.series, shown.request.slice)
    {
        count = format!("{}/{}", at + 1, sheet.count());
    } else if let Some(p) = place.as_ref().filter(|p| !p.clip) {
        count = format!("{}/{}", p.position + 1, p.total);
    }
    if let Some(place) = place.as_ref().filter(|p| p.clip) {
        // In a clip the frame counter is that of the file itself; the total is written only while
        // all clips play.
        name = place.name.clone();
        plan_long = format!("\nClip {}/{}", place.plan + 1, place.plans);
        plan_short = format!(" · C{}/{}", place.plan + 1, place.plans);
        if !place.single {
            plan_long.push_str(&format!(" · Total {}/{}", place.position + 1, place.total));
        }
    } else if let Some(place) = place.as_ref().filter(|p| p.enhanced) {
        // The values of the PRESENTED frame's group, whatever the selectors say.
        name = stack.map_or_else(String::new, |s| s.title.clone());
        plan_long = format!("\n{}", place.name);
        plan_short = format!(" · {}", place.name);
    } else if let Some(place) = place {
        name = place.name.clone();
        plan_long = if place.single {
            format!("\nPlane {}/{} only", place.plan + 1, place.plans)
        } else {
            format!(
                "\nPlane {}/{} · {}/{}",
                place.plan + 1,
                place.plans,
                place.within + 1,
                place.plan_len
            )
        };
        // In a small pane the plane position is not lost; it is shortened.
        plan_short = format!(" · P{}/{}", place.plan + 1, place.plans);
    }
    let slice = format!("{unit} {count}");
    // C++ `updateSliceOverlay`: series, date + acquisition time, image index; acquisition
    // parameters at the bottom left. Only information that matches the study generation of the
    // presented frame is written (no text of the previous patient remains).
    let current = shown.request.study == app.study_gen;
    let record = app
        .study
        .as_ref()
        .filter(|_| current)
        .and_then(|s| s.part_of(shown.request.series))
        .map(|p| p.study());
    // If several studies of the patient are open, every pane says which date its image is from.
    let dated = app
        .study
        .as_ref()
        .filter(|s| current && s.parts().len() > 1)
        .and_then(|s| {
            let at = s.index_of(s.part_of(shown.request.series)?.id)?;
            Some(s.headings().swap_remove(at).short)
        });
    let frame = stack
        .filter(|_| current)
        .and_then(|s| s.slices.get(shown.request.slice));
    let when = crate::info::when(
        record.and_then(|r| r.date.as_deref()),
        frame.and_then(|f| f.time_s),
        record.and_then(|r| r.time.as_deref()),
    );
    let identity = export.is_none_or(|l| l.identity);
    let top_left = (inner.left_top() + Vec2::new(6.0, 4.0), Align2::LEFT_TOP);
    // The selectors of an Enhanced object are at the top right; the text goes below them.
    let below = if export.is_none() { selectors } else { 0.0 };
    let top_right = (
        inner.right_top() + Vec2::new(-6.0, 4.0 + below),
        Align2::RIGHT_TOP,
    );
    let bottom_left = (
        inner.left_bottom() + Vec2::new(6.0, -4.0),
        Align2::LEFT_BOTTOM,
    );
    let bottom_right = (
        inner.right_bottom() - Vec2::new(6.0, 4.0),
        Align2::RIGHT_BOTTOM,
    );
    // 1. Orientation. Only if the geometry is reliable; otherwise a note instead of the marker.
    //    With rotation / flip the marker turns together with the orientation (C++
    //    `updateDirection`).
    let turn = app.panes[index].look.turn;
    let right = if turn == crate::view::Turn::default() {
        shown.right
    } else {
        shown
            .axes
            .and_then(|(x, y)| crate::catalog::right_label_turned(x, y, turn.matrix()))
    };
    if let Some(right) = right.filter(|_| export.is_none_or(|l| l.orientation)) {
        let left = if right == 'L' { "R" } else { "L" };
        put(
            &[(
                inner.left_center() + Vec2::new(6.0, 0.0),
                Align2::LEFT_CENTER,
            )],
            &[left.to_string()],
            P.text,
            true,
        );
        put(
            &[(
                inner.right_center() - Vec2::new(6.0, 0.0),
                Align2::RIGHT_CENTER,
            )],
            &[right.to_string()],
            P.text,
            true,
        );
    }
    // 2. As in C++: "MIRRORED" at the top center in a mirrored orientation.
    if i32::from(turn.a) * i32::from(turn.d) - i32::from(turn.b) * i32::from(turn.c) < 0 {
        put(
            &[(inner.center_top() + Vec2::new(0.0, 4.0), Align2::CENTER_TOP)],
            &["MIRRORED".to_string()],
            P.warning,
            true,
        );
    }
    // 3. Warnings (bottom left): not hidden at any pane size, only shortened.
    let mut warn_long: Vec<String> = Vec::new();
    let mut warn_short: Vec<String> = Vec::new();
    for w in stack.map(|s| s.warnings()).unwrap_or_default() {
        warn_long.push(w.to_string());
        warn_short.push(
            match w {
                "unsupported pixel format" => "pixel format not supported",
                "identity conflict" => "identity conflict",
                "US calibration not applied (pixels)" => "no US calibration",
                "frame limit exceeded" => "frame limit",
                crate::catalog::REAL_WORLD => "no real world values",
                crate::catalog::STORED_ONLY => "stored values only",
                lean_index::model::COLOR_MARKED_GRAY => "color marked as gray",
                w if stack.and_then(|s| s.group.as_ref()?.refused) == Some(w) => "uncertain group",
                other => other,
            }
            .to_string(),
        );
    }
    if right.is_none() {
        warn_long.push("no right/left marker".to_string());
        warn_short.push("no orientation".to_string());
    }
    if let Some(note) = app.place_note(index) {
        warn_short.push(note.clone());
        warn_long.push(note);
    }
    if shown.spacing_assumed {
        warn_long.push("no pixel spacing: square pixels assumed".to_string());
        warn_short.push("spacing assumed".to_string());
    }
    // The label comes from the record of the frame on screen itself (it stays with the frame even
    // if the series / pane changes).
    if let Some(text) = lossy_text(&shown, false) {
        warn_long.push(text.to_string());
    }
    if let Some(text) = lossy_text(&shown, true) {
        warn_short.push(text.to_string());
    }
    let synthetic = app.study.as_ref().is_some_and(|s| s.synthetic());
    // Helper text is a preference (`prefs::Overlay`). Orientation, MIRRORED, the lossy / geometry /
    // identity warnings and the SYNTHETIC mark are independent of the preference: they are hidden
    // in no set.
    let set = app.overlay_set;
    let mut detail: Vec<String> = Vec::new();
    if set.matrix {
        detail.push(format!("{}×{}", shown.columns, shown.rows));
    }
    if set.spacing && !shown.spacing_assumed {
        detail.push(format!("{:.3}×{:.3} mm", shown.spacing.0, shown.spacing.1));
    }
    let detail = detail.join(" · ");
    if synthetic {
        warn_long.push("SYNTHETIC".to_string());
        warn_short.push("SYNTHETIC".to_string());
    }
    let warnings = if compact {
        vec![warn_short.join("\n"), warn_short.join(" · ")]
    } else {
        vec![
            warn_long.join("\n"),
            warn_short.join("\n"),
            warn_short.join(" · "),
        ]
    };
    // The bottom-left corner from the bottom up: the matrix (fixed position), right above it the
    // acquisition information of the PRESENTED frame itself, and the warnings at the top. The place
    // of the warnings is reserved before the acquisition rows; an acquisition row that does not fit
    // is dropped, a warning is not.
    let line = ui
        .fonts_mut(|f| f.row_height(&FontId::proportional(size)))
        .max(1.0);
    let matrix = [detail.clone(), format!("{}×{}", shown.columns, shown.rows)];
    let matrix = if detail.is_empty() || tiny {
        None
    } else {
        put(&[bottom_left], &matrix, P.text_secondary, false)
    };
    let above = |r: Option<egui::Rect>| {
        // 5 points: the smallest gap larger than the collision margin of the texts (2 + 2).
        let at = r.map_or(bottom_left.0, |r| r.left_top() - Vec2::new(0.0, 5.0));
        (at, Align2::LEFT_BOTTOM)
    };
    let mut technical = Vec::new();
    let mut stacked = matrix;
    if let Some(f) = frame.filter(|_| identity && set.technical) {
        // A narrow but tall pane (1×3) has room: full rows.
        let brief = compact && inner.height() < 420.0;
        let rows = crate::info::technical_rows(&f.acquisition, brief);
        let warned = warnings
            .iter()
            .map(|w| w.lines().count())
            .find(|n| !compact || *n <= 2)
            .unwrap_or(1) as f32;
        // At most four rows of slice information stay at the top, and the orientation letter in the
        // middle.
        let room = inner.height() * if brief { 0.5 } else { 0.6 } - (warned + 1.0) * line;
        let most = ((room / line).floor().max(0.0) as usize).min(if tiny {
            1
        } else if brief {
            2
        } else {
            9
        });
        let wide = inner.width() * 0.55;
        technical = crate::info::technical_lines(&rows, most, |t| {
            painter
                .layout_no_wrap(t.to_string(), FontId::proportional(size), TECHNICAL)
                .size()
                .x
                <= wide
        });
        // A block that would fall on a measurement handle is tried in shorter forms.
        let tries: Vec<String> = (1..=technical.len())
            .rev()
            .map(|n| technical[..n].join("\n"))
            .collect();
        let done = put(&[above(matrix)], &tries, TECHNICAL, false);
        match done {
            Some(r) => {
                let n = (r.height() / line).round() as usize;
                technical.truncate(n);
                stacked = done;
            }
            None => technical.clear(),
        }
    }
    app.technical_drawn.insert(pane_id, technical);
    put(&[above(stacked)], &warnings, P.accent, true);
    // 4. If the identity layer was selected explicitly: patient name, patient ID and birth date
    //    (the text of the top strip) at the top right.
    let mut right_top_free = true;
    if export.is_some_and(|l| l.identity)
        && let Some(r) = record
    {
        let [a, b, c] = crate::info::strip(&r.demographics, crate::info::today());
        put(&[top_right], &[format!("{a}\n{b}\n{c}")], P.text, true);
        right_top_free = false;
    }
    let armed = app.box_armed_on(index) && export.is_none();
    if armed {
        put(
            &[top_right],
            &[
                "Area Zoom · Esc: cancel".to_string(),
                "Area Zoom".to_string(),
            ],
            P.active,
            true,
        );
        right_top_free = false;
    }
    // 5. Slice and plane position (top left); name and date are secondary and are dropped if there
    //    is no room. A hidden row stays empty; the remaining rows are written with the same layout.
    let lines = |parts: &[&str]| {
        parts
            .iter()
            .filter(|p| !p.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    };
    let texts = export.is_none_or(|l| l.texts);
    let name = if set.name { name } else { String::new() };
    let when = match &dated {
        // The same spelling as the heading in the list. Studies of the same day are already told
        // apart by time or index; with a single date the acquisition time of the frame is added.
        Some(d) => match when.split_once("  ") {
            Some((_, clock)) if set.time && d.chars().count() <= 10 => format!("{d}  {clock}"),
            _ => d.clone(),
        },
        _ if set.time => when,
        _ => String::new(),
    };
    let (long, short, shortest) = if set.slice && texts {
        (
            format!("{slice}{plan_long}"),
            format!("{slice}{plan_short}"),
            format!("{count}{plan_short}"),
        )
    } else {
        Default::default()
    };
    let mut top: Vec<String> = Vec::new();
    if identity && !tiny {
        if !compact {
            let mut full = lines(&[&name, &when, &long]);
            // The warnings are at the bottom left too; in a wide pane they are also written
            // together with the name.
            let w = stack.map(|s| s.warnings()).unwrap_or_default();
            if !w.is_empty() {
                if !full.is_empty() {
                    full.push('\n');
                }
                full.push_str(&w.join(", "));
            }
            top.push(full);
            top.push(lines(&[&name, dated.as_deref().unwrap_or(""), &long]));
        } else if picture.width() >= 240.0 {
            if !when.is_empty() {
                top.push(lines(&[&name, &when, &short]));
            }
            top.push(lines(&[&name, dated.as_deref().unwrap_or(""), &short]));
        }
    }
    if let Some(d) = dated.as_deref().filter(|_| identity) {
        // The date is not dropped in a small pane either; the name is shortened first, then the
        // slice counter.
        top.push(lines(&[d, &short]));
        top.push(lines(&[d, &shortest]));
        top.push(d.to_string());
    }
    top.push(short);
    top.push(shortest);
    let slice_anchors: &[(Pos2, Align2)] = if right_top_free {
        &[top_left, top_right]
    } else {
        &[top_left]
    };
    put(slice_anchors, &top, P.text, true);
    // 6. Window and zoom (bottom right; the empty top-right corner if a handle is below).
    let view = app.panes[index].look.view;
    let native = app
        .image_shape_in(index)
        .is_some_and(|shape| view == view::native(viewport, shape));
    let zoom_short = if native {
        "1:1".to_string()
    } else {
        format!("{:.0}%", view.zoom * 100.0)
    };
    let zoom_long = if native {
        "1:1 pixels".to_string()
    } else {
        format!("Zoom {:.0}% (fit)", view.zoom * 100.0)
    };
    // A color frame has no W/L; the source layout is written.
    let (window_long, window_short, window_shortest) = match shown.color {
        Some(c) => (
            format!("Color · {c}"),
            "Color".to_string(),
            "Color".to_string(),
        ),
        None => {
            let plain = format!("W {:.0} L {:.0}", shown.window.1, shown.window.0);
            (
                format!("{plain}{}", if shown.auto_window { " (auto)" } else { "" }),
                plain,
                format!("W{:.0} L{:.0}", shown.window.1, shown.window.0),
            )
        }
    };
    let (window_long, window_short, window_shortest) = if set.window && texts {
        (window_long, window_short, window_shortest)
    } else {
        Default::default()
    };
    let (zoom_long, zoom_short) = if set.zoom && texts {
        (zoom_long, zoom_short)
    } else {
        Default::default()
    };
    let mut window_text: Vec<String> = Vec::new();
    if !compact {
        window_text.push(lines(&[&window_long, &zoom_long]));
    }
    if !tiny {
        window_text.push(lines(&[&window_short, &zoom_short]));
    }
    window_text.push(if window_short.is_empty() {
        zoom_short
    } else {
        window_short
    });
    window_text.push(window_shortest);
    let window_anchors: &[(Pos2, Align2)] = if right_top_free {
        &[bottom_right, top_right]
    } else {
        &[bottom_right]
    };
    put(window_anchors, &window_text, P.text, true);
    // The name of a reference line (P5) is written along the line, at the first place that touches
    // neither the corner text nor the pane edge. The line stays in place; the corner text is fixed
    // while scrolling.
    let reference = tag.and_then(|([a, b], clip)| {
        let galley = painter.layout_no_wrap(
            format!("P{}", app.active + 1),
            FontId::proportional(12.0),
            REFERENCE,
        );
        let visible = clip.intersect(inner).shrink(2.0);
        let spots = [0.12_f32, 0.3, 0.5, 0.7, 0.88].into_iter().flat_map(|t| {
            let at = a + (b - a) * t;
            [
                Align2::LEFT_BOTTOM.anchor_size(at + Vec2::new(5.0, -5.0), galley.size()),
                Align2::LEFT_TOP.anchor_size(at + Vec2::new(5.0, 5.0), galley.size()),
            ]
        });
        let r = spots.into_iter().find(|r| {
            visible.contains_rect(*r) && overlays.iter().all(|o| !o.intersects(r.expand(2.0)))
        })?;
        painter.galley(r.min, galley, REFERENCE);
        Some(r.expand(2.0))
    });
    // Measurement labels are placed after the corner text, in the space it leaves.
    app.label_obstacles
        .insert(pane_id, overlays.iter().copied().chain(reference).collect());
    if export.is_none_or(|l| l.measures) {
        app.paint_measurements(&painter, index);
    }
    app.overlays.extend(overlays.into_iter().map(|r| Rect {
        x: f64::from(r.left() * ppp),
        y: f64::from(r.top() * ppp),
        w: f64::from(r.width() * ppp),
        h: f64::from(r.height() * ppp),
    }));
    if dragging && export.is_none() {
        selection_box(app, &painter, ppp);
    }
}

/// The reference line whose label is drawn and the clip area of the pane.
type TaggedLine = ([Pos2; 2], egui::Rect);

/// Reference lines and the Alt region: paint only; they do not touch the image or the pixel work.
fn navigation_overlay(
    app: &App,
    ui: &Ui,
    index: usize,
    shown: &Shown,
    viewport: Rect,
    ppp: f32,
) -> (Option<TaggedLine>, Vec<[Pos2; 2]>) {
    let mut lines = Vec::new();
    let overlay = app.overlay_in(index);
    let pane = &app.panes[index];
    let selecting = app
        .link
        .selecting
        .filter(|r| r.pane == pane.id)
        .map(|r| link::corners(r.first, r.second));
    if overlay == link::Overlay::default() && selecting.is_none() {
        return (None, lines);
    }
    let mut named = None;
    let Some(quad) = app.quad_in(index) else {
        return (None, lines);
    };
    let size = (f64::from(shown.columns), f64::from(shown.rows));
    let screen = |p: (f64, f64)| quad.to_screen(p, size);
    let r = quad.bounds();
    let pos = |p: (f64, f64)| Pos2::new(p.0 as f32 / ppp, p.1 as f32 / ppp);
    let rect =
        |x: f64, y: f64, w: f64, h: f64| egui::Rect::from_min_max(pos((x, y)), pos((x + w, y + h)));
    // Image area ∩ image: no overflow into a neighboring pane, the slider or the text strip.
    let clip =
        rect(viewport.x, viewport.y, viewport.w, viewport.h).intersect(rect(r.x, r.y, r.w, r.h));
    let painter = ui.painter().with_clip_rect(clip);
    for quad in [overlay.outline, selecting].into_iter().flatten() {
        painter.add(egui::Shape::convex_polygon(
            quad.iter().map(|&p| pos(screen(p))).collect(),
            Color32::from_rgba_unmultiplied(255, 184, 77, 22),
            Stroke::new(1.8, REGION),
        ));
    }
    let device = |l: [(f64, f64); 2]| link::stable_line(l.map(screen)).map(pos);
    if let Some(line) = overlay.line {
        let [a, b] = device(line);
        painter.line_segment([a, b], Stroke::new(1.2, REFERENCE));
        lines.push([a, b]);
        // The name label is written after the corner text, in the space it leaves (`draw_pane`).
        named = Some(([a, b], clip));
    }
    if let Some(line) = overlay.highlight {
        let l = device(line);
        painter.line_segment(l, Stroke::new(3.2, REGION));
        lines.push(l);
    }
    (named, lines)
}

/// Does the line segment touch the rectangle (Liang–Barsky). Only for the text background decision.
fn segment_meets(r: egui::Rect, a: Pos2, b: Pos2) -> bool {
    let d = b - a;
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [
        (-d.x, a.x - r.left()),
        (d.x, r.right() - a.x),
        (-d.y, a.y - r.top()),
        (d.y, r.bottom() - a.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

fn selection_box(app: &App, painter: &egui::Painter, ppp: f32) {
    if let Some((a, b)) = app.selection() {
        let p = |v: (f64, f64)| Pos2::new(v.0 as f32 / ppp, v.1 as f32 / ppp);
        painter.rect_stroke(
            egui::Rect::from_two_pos(p(a), p(b)),
            0.0,
            Stroke::new(1.0, P.active),
            StrokeKind::Inside,
        );
    }
}

fn dialog(app: &mut App, ctx: &egui::Context, acts: &mut Vec<Act>) {
    let Some(kind) = app.dialog else { return };
    if kind == Dialog::Settings {
        return crate::settings::show(app, ctx, acts);
    }
    if kind == Dialog::Info {
        return info_dialog(app, ctx, acts);
    }
    if kind == Dialog::Export {
        return export_dialog(app, ctx, acts);
    }
    if kind == Dialog::Manual {
        return manual_dialog(app, ctx, acts);
    }
    if kind == Dialog::Usage {
        return usage_dialog(ctx, acts);
    }
    if kind == Dialog::Update {
        return crate::update::dialog(app, ctx, acts);
    }
    egui::Modal::new(Id::unique("confirm")).show(ctx, |ui| {
        ui.set_max_width(360.0);
        match kind {
            Dialog::ClosePatient | Dialog::ClosePart(_) | Dialog::CloseApp => {
                confirm_dialog(app, kind, ui, acts)
            }
            Dialog::Update
            | Dialog::Settings
            | Dialog::Info
            | Dialog::Export
            | Dialog::Manual
            | Dialog::Usage => {}
        }
    });
}

/// The usage text at the first ordinary start. One button; Esc closes it for this session
/// only, so an unanswered text comes again at the next start.
fn usage_dialog(ctx: &egui::Context, acts: &mut Vec<Act>) {
    egui::Modal::new(Id::unique("usage")).show(ctx, |ui| {
        ui.set_max_width(440.0);
        theme::dialog_title(ui, crate::usage::TITLE);
        ui.label(egui::RichText::new(crate::usage::TEXT).color(P.text));
        ui.add_space(M.space[2]);
        ui.label(
            egui::RichText::new("This text is also on the Settings › About page.")
                .size(M.font_small)
                .color(P.muted),
        );
        theme::dialog_footer(ui, |ui| {
            let ok = ui.add(theme::primary("I Understand"));
            if !ok.has_focus() && ui.memory(|m| m.focused().is_none()) {
                ok.request_focus();
            }
            if ok.clicked() {
                acts.push(Act::Confirm(true));
            }
        });
    });
}

/// C++ "manual window setting": the W/L value of the active pane is entered as numbers. Enter
/// applies.
fn manual_dialog(app: &mut App, ctx: &egui::Context, acts: &mut Vec<Act>) {
    let m = &mut app.manual;
    egui::Modal::new(Id::unique("manual-window")).show(ctx, |ui| {
        ui.set_max_width(320.0);
        theme::dialog_title(ui, "Enter Window / Level");
        let mut field = |ui: &mut Ui, label: &str, text: &mut String, first: bool| {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [110.0, 24.0],
                    egui::Label::new(egui::RichText::new(label).color(P.text_secondary))
                        .halign(egui::Align::Min),
                );
                let mut out = egui::TextEdit::singleline(text)
                    .desired_width(120.0)
                    .show(ui);
                if first && m.fresh {
                    m.fresh = false;
                    out.response.request_focus();
                    let end = egui::text::CCursor::new(text.chars().count());
                    out.state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            end,
                        )));
                    out.state.store(ui.ctx(), out.response.id);
                }
            });
        };
        field(ui, "Width (W)", &mut m.width, true);
        field(ui, "Level (L)", &mut m.level, false);
        if m.error.is_empty() {
            ui.label(
                egui::RichText::new(
                    "Applies to the active pane only. Use a comma or a point for decimals.",
                )
                .size(M.font_small)
                .color(P.muted),
            );
        } else {
            ui.label(egui::RichText::new(m.error.as_str()).color(P.warning));
        }
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        theme::dialog_footer(ui, |ui| {
            let apply = ui.add(theme::primary("Apply")).clicked();
            let cancel = ui
                .add(theme::secondary("Cancel"))
                .on_hover_text("Cancel · Esc");
            // Enter belongs to the focused button: on "Cancel" it does not apply.
            if cancel.clicked() || (enter && cancel.has_focus()) {
                acts.push(Act::Confirm(false));
            } else if apply || enter {
                acts.push(Act::ManualApply);
            }
        });
    });
}

/// The PNG dialog (C++ "PNG save options") and the DICOM export dialog. Scope, layers, target and
/// name are shown explicitly; identity text and the personal information in the original file
/// require a separate confirmation.
fn export_dialog(app: &mut App, ctx: &egui::Context, acts: &mut Vec<Act>) {
    use crate::app::ExportKind;
    let (study_files, series_files) = (
        app.dicom_sources(false).len(),
        app.dicom_sources(true).len(),
    );
    // The scope is the active study; series of the patient's other studies are not counted.
    // The groups of an Enhanced object are one series.
    let series_count = app.active_part().map_or(0, |p| {
        let stacks = &p.study().stacks;
        let mut objects = std::collections::HashSet::new();
        (stacks.iter())
            .filter(|s| (s.group.as_ref()).is_none_or(|g| objects.insert(g.object)))
            .count()
    });
    // With consecutive planes on a single card, a series export is the real stack; the scope is
    // written explicitly.
    let scope = app.card_in(app.active).and_then(|c| {
        let series = app.pane().series;
        let stack = app.study.as_ref()?.stacks().get(series)?;
        let whole = c.plans.iter().all(|p| p.stack == series);
        let others = c.plans.iter().filter(|p| p.stack != series).count();
        Some(if let Some(e) = &c.enhanced {
            if stack.slices.iter().any(|s| s.key.frame > 0) {
                format!(
                    "The files hold the whole object ({}), not only \"{}\". They are copied as \
                     they are: nothing is taken out and nothing is anonymised.",
                    e.count,
                    crate::dims::group_name(stack.group.as_ref()?)
                )
            } else {
                format!(
                    "Only the files of \"{}\" ({} slices).",
                    stack.label,
                    stack.slices.len()
                )
            }
        } else if c.clip {
            format!(
                "The real clip that is saved: \"{}\" (one file, {} frames). The other {others} \
                 clips on the card are separate files and are not part of this selection.",
                stack.label,
                stack.slices.len()
            )
        } else if whole {
            format!(
                "Card: {} planes, all in the same real series stack ({} slices).",
                c.plans.len(),
                stack.slices.len()
            )
        } else {
            format!(
                "The real stack that is saved: \"{}\" ({} slices). The other {others} planes on \
                 the card are separate stacks and are not part of this selection.",
                stack.label,
                stack.slices.len()
            )
        })
    });
    let Some(f) = app.export_form.as_mut() else {
        return;
    };
    egui::Modal::new(Id::unique("export")).show(ctx, |ui| {
        ui.set_max_width(460.0);
        match f.kind {
            ExportKind::Png => crate::saving::png_options(ui, f),
            ExportKind::Dicom => {
                theme::dialog_title(ui, "Export Study as DICOM");
                ui.label(egui::RichText::new("Scope").color(P.text_secondary));
                ui.radio_value(
                    &mut f.wide,
                    false,
                    format!("Active study: {series_count} series, {study_files} files"),
                );
                ui.radio_value(
                    &mut f.wide,
                    true,
                    format!("Active series only: {series_files} files"),
                );
                if let Some(scope) = &scope {
                    ui.label(egui::RichText::new(scope).color(P.muted).size(M.font_small));
                }
                ui.label(
                    egui::RichText::new(
                        "The original files are copied byte for byte (no re-encoding, no new \
                         UIDs, no de-identification). Other studies, other tabs, and unrelated or \
                         non-displayable files in the source folder are not included. A new \
                         folder is created in the target: S001/I00001.dcm …",
                    )
                    .color(P.muted)
                    .size(M.font_small),
                );
                ui.checkbox(
                    &mut f.confirmed,
                    egui::RichText::new(
                        "I understand that the original DICOM files contain the patient's \
                         identity and other personal information",
                    )
                    .color(P.warning),
                );
            }
        }
        match crate::saving::target_rows(ui, f) {
            Some(crate::saving::Done::Pick) => acts.push(Act::ExportPick),
            Some(crate::saving::Done::Save) => acts.push(Act::ExportSave),
            Some(crate::saving::Done::Cancel) => acts.push(Act::Confirm(false)),
            None => {}
        }
    });
}

/// C++ `showDicomInfo`: at most 640 × 560, a title, close (Esc) and scrollable plain text.
fn info_dialog(app: &mut App, ctx: &egui::Context, acts: &mut Vec<Act>) {
    let screen = ctx.content_rect();
    let size = Vec2::new(
        640.0_f32.min(screen.width() - 24.0),
        560.0_f32.min(screen.height() - 48.0),
    );
    egui::Modal::new(Id::unique("dicom-info")).show(ctx, |ui| {
        ui.set_width(size.x);
        theme::dialog_title(ui, crate::info::TITLE);
        egui::ScrollArea::vertical()
            .max_height(size.y - 116.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if let Some([value, copy]) = info_rows(ui, app.info_text.as_str()).first() {
                    app.hits.push(("info-value", *value));
                    app.hits.push(("bilgi-kopyala", *copy));
                }
            });
        let note = if app.info_note.is_empty() {
            "Ctrl+C or the copy button writes the text to the Windows clipboard; it may contain \
             patient information."
        } else {
            app.info_note
        };
        ui.label(egui::RichText::new(note).size(M.font_small).color(P.muted));
        theme::dialog_footer(ui, |ui| {
            if ui
                .add(theme::secondary("Close"))
                .on_hover_text("Close · Esc")
                .clicked()
            {
                acts.push(Act::Confirm(false));
            }
        });
    });
}

/// The close questions. Yes on the left (first focus), No on the right; Esc and × mean No. The text
/// states the scope: a single study, the whole patient or the whole application.
fn confirm_dialog(app: &mut App, kind: Dialog, ui: &mut Ui, acts: &mut Vec<Act>) {
    let study = app.study.as_ref();
    let parts = study.map_or(0, |s| s.parts().len());
    let patient = app
        .tab
        .and_then(|t| patient_labels(app).into_iter().nth(t))
        .unwrap_or_default();
    let (title, ask, mut lines) = match kind {
        Dialog::ClosePart(id) => {
            let name = study
                .and_then(|s| Some(s.headings().swap_remove(s.index_of(id)?).title))
                .unwrap_or_default();
            (
                "Close Study",
                "Do you want to close this study?",
                vec![
                    format!("{patient} · {name}"),
                    match parts.saturating_sub(1) {
                        1 => "The patient's other study stays open.".to_string(),
                        n => format!("The patient's other {n} studies stay open."),
                    },
                ],
            )
        }
        Dialog::ClosePatient if parts > 1 => (
            "Close Patient",
            "Do you want to close this patient?",
            vec![
                patient,
                format!("All {parts} studies in this tab will be closed."),
            ],
        ),
        Dialog::ClosePatient => (
            "Close Study",
            "Do you want to close this study?",
            vec![patient],
        ),
        _ => {
            let open: usize = app.tabs.iter().map(|t| t.study.parts().len()).sum();
            (
                "Exit LeanDicom",
                "Do you want to exit LeanDicom?",
                match (app.tabs.len(), open) {
                    (0, _) => Vec::new(),
                    (1, 1) => vec!["The open study will be closed.".into()],
                    (t, n) => vec![format!(
                        "The {t} open patient tabs ({n} studies) will be closed."
                    )],
                },
            )
        }
    };
    if parts > 0 || !app.tabs.is_empty() {
        lines.push("Measurements and drawings are not kept.".into());
    }
    let going: Vec<u64> = match kind {
        Dialog::CloseApp => Vec::new(),
        _ => (study.iter().flat_map(|s| s.parts()))
            .filter(|p| !matches!(kind, Dialog::ClosePart(id) if p.id != id))
            .map(|p| p.catalog.index.uid)
            .collect(),
    };
    let lost =
        |k: &lean_series_volume::SeriesRef| kind == Dialog::CloseApp || going.contains(&k.index);
    if app.volumetry.unsaved(lost) {
        lines.push(
            "Segments of the Volumetry window are not saved; they will be lost. To keep them, \
             save the project there first."
                .into(),
        );
    }
    if kind == Dialog::CloseApp && app.settings.as_ref().is_some_and(|e| e.dirty()) {
        lines.push("The Settings window has unsaved changes; they will be lost too.".into());
    }
    if kind == Dialog::CloseApp && app.export_busy() {
        lines
            .push("The save in progress will be cancelled; no partial file is left behind.".into());
    }
    ui.set_min_width(300.0);
    let top = ui.cursor().top();
    theme::dialog_title(ui, title);
    // The × of the window: No. It is not a focus stop; Tab moves only between the two answers.
    let at = egui::Pos2::new(ui.max_rect().right() - 11.0, top + 10.0);
    let r = egui::Rect::from_center_size(at, Vec2::splat(22.0));
    let x = ui.interact(r, ui.scope_id().with("x"), Sense::CLICK);
    app.hits.push(("onay-x", r));
    if x.hovered() {
        ui.painter().rect_filled(r, M.radius_sm, P.raised_hover);
    }
    crate::icons::paint(ui.painter(), r, Glyph::Close, 14.0, P.text_secondary);
    let mut answer = x.on_hover_text("No (Esc)").clicked().then_some(false);
    ui.label(egui::RichText::new(ask).color(P.text));
    for l in lines {
        ui.label(egui::RichText::new(l).color(P.text_secondary));
    }
    theme::dialog_footer(ui, |ui| {
        answer = theme::yes_no(ui, "kapat", ("Close", "Keep open (Esc)")).or(answer);
    });
    if let Some(yes) = answer {
        acts.push(Act::Confirm(yes));
    }
}

/// The DICOM information text: section headings (`info::SECTION`), below them "label: value" rows
/// in two columns (the label faint, the values aligned), other rows plain. The first section (the
/// active frame) stands out. Values are not clipped; rows wrap and can be selected and copied
/// (including a long UID). Returns: the position of the value and of the copy button on "label:
/// value" rows.
fn info_rows(ui: &mut Ui, text: &str) -> Vec<[egui::Rect; 2]> {
    let mut placed = Vec::new();
    let width = ui.available_width();
    let label = (width * 0.34).clamp(120.0, 220.0);
    let mut first = true;
    let mut lead = false;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix(crate::info::SECTION) {
            if !first {
                ui.add_space(M.space[2]);
            }
            lead = first;
            first = false;
            theme::section(ui, name);
            continue;
        }
        match line.split_once(": ") {
            Some((k, v)) if !k.is_empty() && k.chars().count() <= 40 => {
                ui.horizontal_top(|ui| {
                    // The label column is left-aligned with a fixed width.
                    ui.allocate_ui_with_layout(
                        Vec2::new(label, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_min_width(label);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(k).size(M.font_label).color(P.muted),
                                )
                                .wrap(),
                            );
                        },
                    );
                    let value = egui::RichText::new(v).color(P.text);
                    let value = if lead {
                        value.size(M.font_heading)
                    } else {
                        value
                    };
                    // The copy button keeps its own place on the right; the value wraps
                    // accordingly. The measure is the width of the section, not of the row itself:
                    // an overflowing row must not widen the next one.
                    let room = (width - label - 2.0 * ui.spacing().item_spacing.x - 30.0).max(60.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(room, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_min_width(room);
                            let r = ui.add(egui::Label::new(value).wrap().selectable(true));
                            placed.push([r.rect; 2]);
                        },
                    );
                    let size = Vec2::new(22.0, 18.0);
                    let copy = theme::button(
                        ui,
                        Some(Glyph::Copy),
                        None,
                        size,
                        State {
                            enabled: true,
                            selected: false,
                        },
                    );
                    if let Some(p) = placed.last_mut() {
                        p[1] = copy.rect;
                    }
                    if copy.on_hover_text(format!("Copy: {k}")).clicked() {
                        ui.ctx().copy_text(v.to_string());
                    }
                });
            }
            _ if line.trim().is_empty() => ui.add_space(M.space[2]),
            _ => {
                ui.add(
                    egui::Label::new(egui::RichText::new(line).color(P.text_secondary))
                        .wrap()
                        .selectable(true),
                );
            }
        }
    }
    placed
}

/// The lossy text of the presented frame. A `.50` decode is "Lossy JPEG"; only a (0028,2110) = 01
/// declaration is "Lossy compression history" (the method is unknown). Without either there is no
/// text: this is not a claim of losslessness.
pub fn lossy_text(shown: &crate::app::Shown, compact: bool) -> Option<&'static str> {
    use lean_dicom::PixelCodec as C;
    match (shown.lossy, shown.lossy_recorded, compact) {
        (Some(C::JpegLsNear), ..) => Some("Lossy JPEG-LS"),
        // The file does not say which of the two it is.
        (Some(C::Jpeg2000), ..) => Some("JPEG 2000 · may be lossy"),
        (Some(_), _, true) => Some("Lossy JPEG"),
        // Color `.50` is on by default; only the gray profile is experimental.
        (Some(_), _, false) if shown.color.is_some() => Some("Lossy JPEG"),
        (Some(_), _, false) => Some("Lossy JPEG · Experimental"),
        (None, true, true) => Some("Lossy history"),
        (None, true, false) => Some("Lossy compression history"),
        (None, false, _) => None,
    }
}

#[cfg(test)]
mod tests {

    /// Without a name "Patient n"; the same name on different people gets an index separator; a
    /// long Turkish name is not damaged.
    #[test]
    fn patient_tab_labels_follow_the_name_rules() {
        let long = "ÇAĞLAYANGİL ŞÜKRÜYE ÖZGÜRSOYADI UZUNİSİMLİOĞLU".to_string();
        let got = super::label_patients(vec![
            Some("SENTETIK AYNI".into()),
            Some("SENTETIK BASKA".into()),
            None,
            Some("SENTETIK AYNI".into()),
            Some(long.clone()),
            Some("  ".into()),
        ]);
        assert_eq!(
            got,
            vec![
                "SENTETIK AYNI · 1".to_string(),
                "SENTETIK BASKA".into(),
                "Patient 3".into(),
                "SENTETIK AYNI · 2".into(),
                long,
                "Patient 6".into(),
            ]
        );
    }
    use super::*;

    /// Selection + Ctrl+C gives only the selected text, the button gives the whole value. In a
    /// narrow window no line break is added to a long UID that wraps, and Turkish letters and
    /// decimals are not damaged.
    #[test]
    fn info_values_copy_exactly_what_was_chosen() {
        let uid = "1.2.840.113619.2.55.3.604688119.971.1700000000.123456789.987654321";
        let name = "ÇAĞLAYANGİL ŞÜKRÜYE ÖĞÜN 1,25 mm";
        let text = format!(
            "{}Technical\nPatient: {name}\nSOP Instance UID: {uid}",
            crate::info::SECTION
        );
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let mut placed = Vec::new();
            let size = Vec2::new(300.0, 400.0);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |ui| placed = info_rows(ui, &text),
            );
            out.textures_delta.clear();
            let copied: Vec<String> = (out.platform_output.commands.into_iter())
                .filter_map(|c| match c {
                    egui::OutputCommand::CopyText(t) => Some(t),
                    _ => None,
                })
                .collect();
            (placed, copied)
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let moved = egui::Event::PointerMoved;
        frame(vec![]);
        let (placed, copied) = frame(vec![]);
        assert_eq!(placed.len(), 2);
        assert!(copied.is_empty(), "no copy without an action");
        let [value, _] = placed[1];
        let (a, b) = (placed[0][1], placed[1][1]);
        assert!(
            (a.left() - b.left()).abs() < 0.5 && b.right() <= 300.0,
            "the buttons are in the same column and inside: {a:?} {b:?}"
        );
        assert!(value.height() > 28.0, "the UID must wrap: {value:?}");
        // The whole UID: from the first letter to the end of the last row.
        let (from, to) = (
            value.left_top() + Vec2::new(0.5, 4.0),
            value.right_bottom() - Vec2::new(0.5, 3.0),
        );
        frame(vec![moved(from)]);
        frame(vec![button(from, true)]);
        frame(vec![moved(to)]);
        frame(vec![button(to, false)]);
        let (_, copied) = frame(vec![egui::Event::Copy]);
        assert_eq!(copied, [uid]);
        // A part: up to the middle of the first row.
        let part = Pos2::new(value.center().x, from.y);
        frame(vec![moved(from)]);
        frame(vec![button(from, true)]);
        frame(vec![moved(part)]);
        frame(vec![button(part, false)]);
        let (_, copied) = frame(vec![egui::Event::Copy]);
        assert!(copied.len() == 1 && uid.starts_with(&copied[0]) && copied[0].len() < 40);
        assert!(copied[0].len() > 3, "{copied:?}");
        // Copy button: the whole value.
        for (row, want) in [(0, name), (1, uid)] {
            let at = placed[row][1].center();
            frame(vec![moved(at)]);
            frame(vec![button(at, true)]);
            let (_, copied) = frame(vec![button(at, false)]);
            assert_eq!(copied, [want]);
        }
    }

    fn with_ui<R>(f: impl FnOnce(&Ui) -> R) -> R {
        let ctx = egui::Context::default();
        let mut f = Some(f);
        let mut out = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            if let Some(f) = f.take() {
                out = Some(f(ui));
            }
        });
        output.textures_delta.clear();
        out.expect("one pass")
    }

    /// The name of the combined window fits the measured width; the save buttons have icons, not
    /// text.
    #[test]
    fn the_mip_button_fits_its_name_and_save_buttons_are_icons() {
        with_ui(|ui| {
            let text = ui
                .painter()
                .layout_no_wrap(MIP_TEXT.into(), FontId::proportional(M.font_base), P.text)
                .size()
                .x;
            assert!(width(ui, Icon::Text(MIP_TEXT)) >= text + M.icon + 2.0 * M.space[2]);
            let icons = [
                MIP_TEXT,
                VOLUMETRY_TEXT,
                CINEMATIC_TEXT,
                VESSEL_TEXT,
                ENDO_TEXT,
            ]
            .map(|t| glyph(Icon::Text(t), Kind::Length));
            let own = [
                Glyph::Mip,
                Glyph::Volumetry,
                Glyph::Cinematic,
                Glyph::Vessel,
                Glyph::Endo,
            ];
            assert_eq!(icons, own.map(Some));
        });
        assert_eq!(glyph(Icon::SavePng, Kind::Length), Some(Glyph::ImageFile));
        assert_eq!(glyph(Icon::SaveDicom, Kind::Length), Some(Glyph::SaveDisk));
        // On the default bar the last group, with its own separator: PNG on the left, DICOM on the
        // right.
        let last: Vec<_> = ITEMS[ITEMS.len() - 3..].iter().map(|i| i.label).collect();
        assert_eq!(last, ["", "Save as PNG", "Export DICOM"]);
        // The fixed item list and the layout identities state the same order; the group is two
        // buttons in a custom layout too.
        let mut ids: Vec<_> = ITEMS
            .iter()
            .map(|i| tool_id(i).unwrap_or(crate::toolbar::SEP))
            .collect();
        ids.dedup();
        assert_eq!(ids, crate::toolbar::DEFAULT);
        let own = laid_out(&crate::toolbar::Layout::parse("save,|,open,settings").unwrap());
        let own: Vec<_> = own.iter().map(|i| i.icon).collect();
        assert!(own[..3] == [Icon::SavePng, Icon::SaveDicom, Icon::Sep]);
    }

    /// A separator of the default bar leaves the bar together with the group at its right: its rank
    /// is the smallest rank of that group, the rule `laid_out` applies to a custom layout. With a
    /// smaller rank the separator stays when its whole group is in the overflow menu, and the next
    /// group stands two gaps away from the previous one.
    #[test]
    fn a_default_separator_overflows_with_the_group_at_its_right() {
        for (i, it) in ITEMS.iter().enumerate() {
            if it.icon != Icon::Sep {
                continue;
            }
            let group = ITEMS[i + 1..]
                .iter()
                .take_while(|next| next.icon != Icon::Sep)
                .map(|next| next.rank)
                .min();
            assert_eq!(Some(it.rank), group, "separator at index {i}");
        }
        // The narrow window: every gap between two visible groups is one separator wide.
        let ranks: Vec<u8> = ITEMS.iter().map(|i| i.rank).collect();
        let widths: Vec<f32> = ITEMS
            .iter()
            .map(|i| if i.icon == Icon::Sep { 4.0 } else { 32.0 })
            .collect();
        let shown = view::visible(400.0, &widths, &ranks, 28.0);
        assert!(shown.iter().any(|s| !s), "the row overflows");
        let visible: Vec<&Item> = (ITEMS.iter().zip(&shown))
            .filter(|(_, s)| **s)
            .map(|(i, _)| i)
            .collect();
        assert!(
            visible
                .windows(2)
                .all(|w| w[0].icon != Icon::Sep || w[1].icon != Icon::Sep),
            "two separators side by side"
        );
    }

    /// The toolbar is laid out without overflow at the three main widths; the main actions always
    /// stay on the bar.
    #[test]
    fn the_toolbar_fits_and_keeps_the_main_actions() {
        // The width of a text button is measured with the font (the egui default font in the test).
        let ranks: Vec<u8> = ITEMS.iter().map(|i| i.rank).collect();
        // The window minus the frame margin (6 + 6); the save group is among the items.
        for window in [640.0_f32, 1366.0, 1920.0] {
            let room = window - 12.0;
            let widths = with_ui(|ui| bar_widths(ui, ITEMS.iter(), room));
            let shown = view::visible(room, &widths, &ranks, M.button);
            let overflow = shown.iter().any(|s| !s);
            let used: f32 = widths
                .iter()
                .zip(&shown)
                .filter(|p| *p.1)
                .map(|p| p.0)
                .sum::<f32>()
                + if overflow { M.button } else { 0.0 };
            assert!(used <= room, "{window}: {used} > {room}");
            for (it, s) in ITEMS.iter().zip(&shown) {
                if it.rank == 0 && it.icon != Icon::Sep {
                    assert!(*s, "{window}: {} is not on the bar", it.label);
                }
            }
            assert_eq!(overflow, window < 1366.0, "{window}: overflow menu");
        }
    }

    #[test]
    fn every_command_has_a_design_icon_or_is_a_layout_slot() {
        for it in ITEMS {
            let slot = matches!(it.icon, Icon::Sep | Icon::Combo | Icon::Speed);
            assert_eq!(glyph(it.icon, Kind::Length).is_none(), slot, "{}", it.label);
        }
        for kind in Kind::ALL {
            let _ = kind_glyph(kind);
        }
    }

    #[test]
    fn picker_arrows_preview_and_only_enter_or_space_choose() {
        let mut p = Picker::new((1, 1));
        let key = Key::Named;
        for k in [NamedKey::ArrowUp, NamedKey::ArrowLeft] {
            assert_eq!(p.key(&key(k)), None);
        }
        assert_eq!(p.preview, (1, 1), "stays at the edge");
        for k in [NamedKey::ArrowDown; 5] {
            assert_eq!(p.key(&key(k)), None);
        }
        p.key(&key(NamedKey::ArrowRight));
        assert_eq!(p.preview, (3, 2));
        assert_eq!(p.key(&key(NamedKey::Enter)), Some((3, 2)));
        assert_eq!(p.key(&key(NamedKey::Space)), Some((3, 2)));
    }
}
