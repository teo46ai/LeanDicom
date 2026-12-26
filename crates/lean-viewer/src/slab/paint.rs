//! Turkish control panel and the labels of the shown image. Selections come from the state;
//! everything written over the image comes from the image that is actually shown.

use super::state::SeriesKind;
use super::volume3d::{self, Settings, Tool, View3d};
use egui::{Align2, FontId, Panel, RichText, Sense, Stroke, Ui, Vec2};
use lean_volume::dvr::{MAX_CUTS, Method, Preset, Surface, Tissue, View};

use super::plan::{Kernel, Request};
use super::state::{
    ActivePreset, AnatomicalAxis, CtPreset, QUICK_THICKNESS_PRESETS_MM, SlabEvent, SlabMode,
    SlabSnapshot, SlabThickness, WindowPreset,
};
use super::{Phase, SlabWindow};
use crate::icons::Icon;
use crate::theme::{self, M, P, State};

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Invert,
    /// Slice index (1-based).
    Slice(u64),
    Event(SlabEvent),
    Orientation(AnatomicalAxis),
    /// Save this view as PNG.
    Save,
    Close,
    /// The 3D tab (`true`) or back to the slab.
    Page3d(bool),
    Volume(Settings),
    Look(View),
    Edit(Edit),
}

/// A 3D panel button.
#[derive(Clone, Copy, PartialEq)]
pub enum Edit {
    Fit,
    Reset,
    Auto,
    Oblique,
    /// View memory: store the slot, recall it.
    Keep(usize),
    Recall(usize),
    Tool(Tool),
    Arm(bool),
    Undo,
    Clear,
}

fn preset_name(p: ActivePreset) -> &'static str {
    match p {
        ActivePreset::DefaultCtMinIp => "CT MinIP Default",
        ActivePreset::SeriesWindow => "Series Window",
        ActivePreset::AutoContrast => "Auto Contrast",
        ActivePreset::Custom => "Custom Window",
        ActivePreset::Ct(c) => ct_name(c),
    }
}

/// The titles of C++ `MipSlabView::buildPresets` (`mip_slab_view.cpp:284-291`).
fn ct_name(c: CtPreset) -> &'static str {
    match c {
        CtPreset::LungNodule => "Chest · Lung Nodule",
        CtPreset::Angio => "CT Angio · Vessels",
        CtPreset::Mediastinum => "Mediastinum / Soft Tissue",
        CtPreset::Bone => "Bone",
        CtPreset::Airways => "Airways",
        CtPreset::Emphysema => "Emphysema / Lung Parenchyma",
        CtPreset::Thorax => "Chest · Lung Window",
        CtPreset::BilePancreas => "Biliary Tree / Pancreatic Duct",
    }
}

/// The four CT presets of each mode, in a fixed order (the C++ list).
pub(super) const CT_CARDS: [[CtPreset; 4]; 2] = [
    [
        CtPreset::LungNodule,
        CtPreset::Angio,
        CtPreset::Mediastinum,
        CtPreset::Bone,
    ],
    [
        CtPreset::Airways,
        CtPreset::Emphysema,
        CtPreset::Thorax,
        CtPreset::BilePancreas,
    ],
];

/// Preset cards. The whole rectangle of a card (padding, edges, title, values) is a single click
/// area: the body applies W/L (C++ `applyPresetRow`); "Apply with N mm" applies W/L and the
/// recommended thickness in one logical operation. User decision: on the lung nodule card the body
/// applies W/L + 20 mm too, and there is no separate button. The body's sense is registered BEFORE
/// the children (`UiBuilder::sense`): the button stays on top, and one press produces one command.
/// The gap between cards takes no clicks. If HU is not verified the cards are not hidden; they are
/// shown disabled with the reason (no region produces a command). The card and "apply with mm"
/// areas are returned (test: a click through the real egui hit test).
fn preset_cards(
    ui: &mut Ui,
    s: &SlabSnapshot,
    acts: &mut Vec<Act>,
) -> Vec<(CtPreset, egui::Rect, Option<egui::Rect>)> {
    let mut rects = Vec::new();
    let mode = s.active_mode_state();
    let reason = match s.series_kind {
        SeriesKind::VerifiedHuCt => None,
        SeriesKind::UnverifiedCt => {
            Some("HU is not verified (RescaleType/ImageType): CT presets are off")
        }
        SeriesKind::NonCt => Some("Not a CT series: CT presets are off"),
    };
    let cards = CT_CARDS[usize::from(s.active_mode == SlabMode::MinIp)];
    let columns = if ui.available_width() >= 300.0 { 2 } else { 1 };
    let width = (ui.available_width() - M.space[1] * (columns as f32 - 1.0)) / columns as f32;
    egui::Grid::new(("slab-cards", mode_name(s.active_mode)))
        .num_columns(columns)
        .spacing(Vec2::splat(M.space[1]))
        .show(ui, |ui| {
            for (i, c) in cards.into_iter().enumerate() {
                let selected = mode.preset == ActivePreset::Ct(c);
                let combined = c == CtPreset::LungNodule;
                let sense = if reason.is_none() {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let card = ui.scope_builder(egui::UiBuilder::new().sense(sense), |ui| {
                    let hovered = reason.is_none() && inside(&ui.response());
                    let frame = egui::Frame::NONE
                        .fill(if selected || hovered {
                            P.raised
                        } else {
                            P.surface
                        })
                        .stroke(Stroke::new(
                            if selected { 2.0 } else { 1.0 },
                            if selected || hovered {
                                P.active
                            } else {
                                P.border
                            },
                        ))
                        .corner_radius(M.radius_md)
                        .inner_margin(egui::Margin::same(6));
                    frame
                        .show(ui, |ui| {
                            // The grid cell is horizontal; the card content is stacked vertically.
                            ui.vertical(|ui| {
                                ui.set_width(width - 14.0);
                                if reason.is_some() {
                                    ui.disable();
                                }
                                let title = RichText::new(ct_name(c)).strong().color(P.text);
                                ui.add(egui::Label::new(title).selectable(false).truncate());
                                let values = format!(
                                    "L {:.0} · W {:.0} · {:.0} mm",
                                    c.level(),
                                    c.width(),
                                    c.suggested_thickness_mm()
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(values).size(M.font_small).color(P.muted),
                                    )
                                    .selectable(false),
                                );
                                if combined {
                                    ui.label(
                                        RichText::new("Card: window and thickness together")
                                            .size(M.font_small)
                                            .color(P.muted),
                                    );
                                    None
                                } else {
                                    let full = ui
                                        .small_button(format!(
                                            "Apply with {:.0} mm",
                                            c.suggested_thickness_mm()
                                        ))
                                        .on_hover_text(
                                            "Apply the window and the recommended thickness in \
                                             one click",
                                        );
                                    Some((full.clicked(), full.rect))
                                }
                            })
                            .inner
                        })
                        .inner
                });
                let tip = format!(
                    "{}\nLevel {:.0} · width {:.0}\n{}{}",
                    ct_name(c),
                    c.level(),
                    c.width(),
                    if combined {
                        format!(
                            "A click applies W/L and the {:.0} mm thickness together",
                            c.suggested_thickness_mm()
                        )
                    } else {
                        format!(
                            "Card: window only · recommended thickness {:.0} mm",
                            c.suggested_thickness_mm()
                        )
                    },
                    reason.map_or(String::new(), |r| format!("\n{r}"))
                );
                let body = if reason.is_none() && inside(&card.response) {
                    card.response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                } else {
                    card.response
                };
                let body = body.on_hover_text(tip);
                let full = card.inner;
                rects.push((c, body.rect, full.map(|f| f.1)));
                // The egui hit test also gives a gap as close as `interact_radius` to the nearest
                // card; the press point must be inside the card so that the gap between cards
                // produces no command.
                let clicked = body.clicked()
                    && body
                        .interact_pointer_pos()
                        .is_some_and(|p| body.rect.contains(p));
                if reason.is_none() {
                    if full.is_some_and(|f| f.0) || (combined && clicked) {
                        acts.push(Act::Event(SlabEvent::ApplyPresetAndThickness(c)));
                    } else if clicked {
                        acts.push(Act::Event(SlabEvent::SelectPreset(WindowPreset::Ct(c))));
                    }
                }
                if (i + 1) % columns == 0 {
                    ui.end_row();
                }
            }
        });
    if let Some(r) = reason {
        warn(ui, r);
    }
    rects
}

/// Is the cursor in the response's own rectangle (the proximity radius does not count).
fn inside(r: &egui::Response) -> bool {
    r.hover_pos().is_some_and(|p| r.rect.contains(p))
}

fn choice_name(p: WindowPreset) -> &'static str {
    match p {
        WindowPreset::SeriesWindow => "Series Window",
        WindowPreset::AutoContrast => "Auto Contrast",
        WindowPreset::Custom => "Custom Window",
        WindowPreset::Ct(c) => ct_name(c),
    }
}

fn thickness_name(t: SlabThickness) -> String {
    match t {
        SlabThickness::OneSlice => "1 slice".into(),
        SlabThickness::Millimeters(mm) => format!("{mm:.1} mm"),
        SlabThickness::Full => "Whole volume".into(),
    }
}

fn mode_name(m: SlabMode) -> &'static str {
    match m {
        SlabMode::Mip => "MIP",
        SlabMode::MinIp => "MinIP",
    }
}

/// Section heading: small, faint and with a thin separator above it.
fn section(ui: &mut Ui, title: &str) {
    theme::section(ui, title);
}

pub(crate) fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(M.font_small).color(P.muted));
}

pub(crate) fn warn(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(M.font_small).color(P.warning));
}

/// Buttons with icons that span the panel width.
pub(crate) fn row(ui: &mut Ui, items: &[(Option<Icon>, &str, State, &str)]) -> Option<usize> {
    let mut hit = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[1];
        let n = items.len() as f32;
        let width = (ui.available_width() - M.space[1] * (n - 1.0)) / n;
        for (i, (icon, text, state, tip)) in items.iter().enumerate() {
            let r = theme::solid_button(ui, *icon, Some(text), Vec2::new(width, 30.0), *state);
            if r.on_hover_text(*tip).clicked() {
                hit = Some(i);
            }
        }
    });
    hit
}

fn controls(ui: &mut Ui, w: &SlabWindow, s: &SlabSnapshot, acts: &mut Vec<Act>) {
    let mode = s.active_mode_state();
    section(ui, "Presets");
    preset_cards(ui, s, acts);
    let mut send_invert = false;
    let mut send = |e: SlabEvent| acts.push(Act::Event(e));
    section(ui, "Window");
    for &p in s.available_presets() {
        if matches!(p, WindowPreset::Ct(_)) {
            continue;
        }
        let selected = choice_name(p) == preset_name(mode.preset);
        if ui
            .add(egui::Button::new(choice_name(p)).selected(selected))
            .clicked()
        {
            send(SlabEvent::SelectPreset(p));
        }
    }
    // C++ "Custom Window": level and width can be entered as numbers too.
    let (mut level, mut width) = (mode.window.level(), mode.window.width());
    let changed = ui
        .horizontal(|ui| {
            let speed = (width / 400.0).max(0.01);
            let field = |ui: &mut Ui, name: &str, v: &mut f64, low: f64, high: f64| {
                ui.label(RichText::new(name).color(P.muted));
                ui.add(
                    egui::DragValue::new(v)
                        .range(low..=high)
                        .speed(speed)
                        .max_decimals(2),
                )
                .on_hover_text("Click and type, or drag")
                .changed()
            };
            use crate::presets::{MAX_LEVEL, MAX_WIDTH, MIN_WIDTH};
            let l = field(ui, "L", &mut level, -MAX_LEVEL, MAX_LEVEL);
            let low = MIN_WIDTH.min(mode.window.width());
            field(ui, "W", &mut width, low, MAX_WIDTH) || l
        })
        .inner;
    if changed {
        send(SlabEvent::SetCustomWindow { level, width });
    }
    if ui
        .add(egui::Button::new("Invert").selected(w.inverted()))
        .on_hover_text("Invert Grayscale (I)")
        .clicked()
    {
        send_invert = true;
    }
    if let Some(mm) = mode.suggested_thickness_mm {
        ui.horizontal(|ui| {
            ui.label(format!("Recommended thickness {mm:.0} mm"));
            if ui
                .button("Apply")
                .on_hover_text("Select the thickness recommended by the preset")
                .clicked()
            {
                send(SlabEvent::ApplySuggestedThickness);
            }
        });
    }
    section(ui, "Thickness");
    ui.horizontal_wrapped(|ui| {
        let mut chip = |ui: &mut Ui, name: String, t: SlabThickness| {
            if ui
                .add(egui::Button::new(name).selected(mode.thickness == t))
                .clicked()
            {
                send(SlabEvent::SetThickness(t));
            }
        };
        chip(ui, "1 slice".into(), SlabThickness::OneSlice);
        for mm in QUICK_THICKNESS_PRESETS_MM {
            chip(ui, format!("{mm:.0} mm"), SlabThickness::Millimeters(mm));
        }
        chip(ui, "Max".into(), SlabThickness::Full);
    });
    let mut mm = match mode.thickness {
        SlabThickness::Millimeters(mm) => mm,
        SlabThickness::OneSlice => s.bounds.min_mm(),
        SlabThickness::Full => s.bounds.max_mm(),
    };
    let slider = egui::Slider::new(&mut mm, s.bounds.min_mm()..=s.bounds.max_mm())
        .suffix(" mm")
        .fixed_decimals(1);
    // The widget also reports "changed" when it merely rounds a value it was given, which would
    // turn "1 slice" and "Max" into millimeters.
    let slider = ui.add(slider);
    if slider.changed() && (slider.dragged() || slider.clicked() || slider.has_focus()) {
        send(SlabEvent::SetThickness(SlabThickness::Millimeters(mm)));
    }
    // Rows wrap instead of a fixed two-column grid: a narrow panel must not cut the value off.
    let fact = |ui: &mut Ui, key: &str, value: String| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = M.space[2];
            ui.label(RichText::new(key).color(P.muted));
            ui.label(value);
        })
        .response
    };
    // When the requested thickness is shortened at the volume boundary, both are written.
    let wanted = if mode.preferred_thickness.same_effective(mode.thickness) {
        String::new()
    } else {
        format!(" (requested {})", thickness_name(mode.preferred_thickness))
    };
    // Two short rows. "Selected" is the thickness the user asked for; "Used" is the slices that the
    // image on screen really covers (not those of the last selection).
    fact(
        ui,
        "Selected",
        format!("{}{wanted}", thickness_name(mode.thickness)),
    )
    .on_hover_text(format!(
        "This thickness corresponds to about {} source slices.",
        s.approx_source_slices()
    ));
    if let Some(shown) = &w.shown {
        let (text, clipped) = used(&shown.done.request);
        let r = fact(ui, "Used", text);
        if clipped {
            r.on_hover_text(
                "The thickness extends past the edge of the volume, so only the slices inside the \
                 volume were used.",
            );
        }
        let (at, of) = w.position(&shown.done.request);
        fact(ui, "Position", format!("{at}/{of}"));
    }
    if send_invert {
        acts.push(Act::Invert);
    }
    if let Some((now, count)) = w.position_now().filter(|p| p.1 > 1) {
        let mut at = now;
        let r = ui
            .add(egui::Slider::new(&mut at, 1..=count).text("Slab"))
            .on_hover_text("Position through the volume (wheel, arrow keys, Page Up / Down)");
        if at != now && (r.dragged() || r.clicked() || r.has_focus() || r.changed()) {
            acts.push(Act::Slice(at));
        }
    }
    section(ui, "Orientation");
    ui.horizontal(|ui| {
        for (axis, name) in [
            (AnatomicalAxis::Axial, "Axial"),
            (AnatomicalAxis::Coronal, "Coronal"),
            (AnatomicalAxis::Sagittal, "Sagittal"),
        ] {
            if ui
                .add(
                    egui::Button::new(name)
                        .selected(s.orientation == axis && !s.has_free_rotation_offset),
                )
                .clicked()
            {
                acts.push(Act::Orientation(axis));
            }
        }
    });
    let mut free = s.free_rotation;
    if ui.checkbox(&mut free, "Free Rotation").changed() {
        acts.push(Act::Event(SlabEvent::SetFreeRotation(free)));
    }
    if row(
        ui,
        &[(
            Some(Icon::Fit),
            "Fit to Window",
            State::on(false),
            "Reset zoom and pan (left double-click)",
        )],
    )
    .is_some()
    {
        acts.push(Act::Event(SlabEvent::DoubleClickLeft));
    }
}

/// `3D  MIP  MinIP`, the reference order.
fn tabs(ui: &mut Ui, w: &SlabWindow, s: &SlabSnapshot, acts: &mut Vec<Act>) {
    let three = w.has_3d();
    let items = [
        (
            Some(Icon::Volume3d),
            "3D",
            State {
                enabled: three,
                selected: w.page3d,
            },
            if three {
                "3D volume view"
            } else {
                "3D is not available for this series"
            },
        ),
        (
            Some(Icon::Mip),
            "MIP",
            State::on(!w.page3d && s.active_mode == SlabMode::Mip),
            "Maximum intensity projection",
        ),
        (
            Some(Icon::Minip),
            "MinIP",
            State::on(!w.page3d && s.active_mode == SlabMode::MinIp),
            "Minimum intensity projection",
        ),
    ];
    match row(ui, &items) {
        Some(0) => acts.push(Act::Page3d(true)),
        Some(i) => {
            let m = [SlabMode::Mip, SlabMode::MinIp][i - 1];
            acts.push(Act::Page3d(false));
            acts.push(Act::Event(SlabEvent::SetMode(m)));
        }
        None => {}
    }
}

/// DVR presets (shown only while the volume method is selected). For a series without verified HU
/// (MR), signal presets as in C++, relative to the window at the moment of selection.
fn dvr_presets(
    ui: &mut Ui,
    s: &mut volume3d::Settings,
    hu: bool,
    window: Option<(f64, f64)>,
    cell: Vec2,
) {
    let list: &[Preset] = if hu {
        &[
            Preset::Bone,
            Preset::Vessel,
            Preset::SoftTissue,
            Preset::Generic,
        ]
    } else {
        &[Preset::Bright, Preset::Middle, Preset::Generic]
    };
    egui::Grid::new("presets3d")
        .num_columns(2)
        .spacing([M.space[1], M.space[1]])
        .show(ui, |ui| {
            for (i, &p) in list.iter().enumerate() {
                let button = egui::Button::new(preset3d_name(p))
                    .selected(s.transfer.preset == p)
                    .min_size(cell)
                    .truncate();
                if ui.add(button).on_hover_text(preset3d_tip(p)).clicked() {
                    s.transfer.preset = p;
                    s.transfer.window = matches!(p, Preset::Bright | Preset::Middle)
                        .then_some(window)
                        .flatten();
                    if p.relative() {
                        s.transfer.shift = 0.0;
                    }
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    if s.transfer.preset == Preset::Vessel {
        note(ui, "Based on intensity; it does not separate vessels.");
    }
}

fn preset3d_name(p: Preset) -> &'static str {
    match p {
        Preset::Bone => "Bone",
        Preset::Vessel => "Contrast Vessels",
        Preset::SoftTissue => "Soft Tissue",
        Preset::Generic => "General Density",
        Preset::Bright => "Bright Signal",
        Preset::Middle => "Medium Signal",
    }
}

fn preset3d_tip(p: Preset) -> &'static str {
    match p {
        Preset::Bright => "Bright structures relative to the current MIP window",
        Preset::Middle => "The middle band of the current MIP window",
        Preset::Generic => "Relative to the whole value range of the data",
        other => preset3d_name(other),
    }
}

fn surface_name(p: Surface) -> &'static str {
    match p {
        Surface::Skin => "1 Skin",
        Surface::Bone => "2 Bone",
        Surface::Airway => "3 Airways",
        Surface::Soft => "4 Soft Tissue",
    }
}

fn surface_tip(p: Surface) -> &'static str {
    match p {
        Surface::Skin => "Skin / body surface: above -380 HU (classic surface threshold)",
        Surface::Bone => "Bone: above 220 HU (classic surface threshold)",
        Surface::Airway => {
            "Airways · experimental: below -950 HU inside the body; outside air and padding do \
             not count as a surface"
        }
        Surface::Soft => {
            "Soft tissue · experimental: semi-transparent volumetric accumulation; optionally the \
             classic 5–115 HU surface"
        }
    }
}

/// Right below "4 Soft Tissue": layered / classic view and bounded opacity.
fn tissue_controls(ui: &mut Ui, s: &mut volume3d::Settings, hu: bool) {
    let cell = Vec2::new((ui.available_width() - M.space[1]) / 2.0 - 1.0, 24.0);
    let t = &mut s.transfer.tissue;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[1];
        for (layered, name, tip) in [
            (
                true,
                "Layered",
                "Semi-transparent: muscle, the fat range and the structure behind accumulate \
                 together; boundaries are lit matte",
            ),
            (
                false,
                "Classic Surface",
                "The earlier view: the first surface of the 5–115 HU band, opaque",
            ),
        ] {
            let button = egui::Button::new(name)
                .selected(t.layered == layered)
                .min_size(cell)
                .truncate();
            if ui.add_enabled(hu, button).on_hover_text(tip).clicked() {
                t.layered = layered;
            }
        }
    });
    if t.layered {
        ui.horizontal(|ui| {
            icon(ui, Icon::Opacity);
            ui.add_enabled(
                hu,
                egui::Slider::new(&mut t.opacity, Tissue::OPACITY).fixed_decimals(2),
            )
            .on_hover_text("Opacity (layered soft tissue only)");
            if t.opacity != Tissue::default().opacity
                && ui
                    .small_button("1.00")
                    .on_hover_text("Default Opacity")
                    .clicked()
            {
                t.opacity = Tissue::default().opacity;
            }
        });
    }
}

fn controls3d(ui: &mut Ui, w: &SlabWindow, view: &View3d, acts: &mut Vec<Act>) {
    let mut s = view.settings;
    // CT thresholds are Hounsfield values: offered only when those are verified.
    let hu = w.kind == SeriesKind::VerifiedHuCt;
    let cell = Vec2::new((ui.available_width() - M.space[1]) / 2.0 - 1.0, 24.0);
    // The first page is Shaded Surface with four surfaces; volume rendering (DVR) is a secondary
    // switch at the very bottom of the panel. The heading always states the real method; drawing
    // the panel does not change the method.
    if s.transfer.method == Method::Surface {
        // The layered view of soft tissue is a volumetric accumulation, not a surface; the heading
        // says so.
        section(
            ui,
            if s.transfer.layered() {
                "Soft Tissue · Volumetric"
            } else {
                "Shaded Surface"
            },
        );
        egui::Grid::new("surfaces3d")
            .num_columns(2)
            .spacing([M.space[1], M.space[1]])
            .show(ui, |ui| {
                for (i, p) in volume3d::SURFACES.into_iter().enumerate() {
                    let button = egui::Button::new(surface_name(p))
                        .selected(s.transfer.surface == p)
                        .min_size(cell)
                        .truncate();
                    let r = ui
                        .add_enabled(hu, button)
                        .on_hover_text(surface_tip(p))
                        .on_disabled_hover_text("A verified HU series is required");
                    if r.clicked() {
                        s.transfer.surface = p;
                    }
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        if s.transfer.surface == Surface::Soft {
            tissue_controls(ui, &mut s, hu);
        }
        if matches!(s.transfer.surface, Surface::Airway | Surface::Soft) {
            note(ui, "Experimental preset.");
        }
    } else {
        section(ui, "Volume Rendering (DVR)");
        let window = w.display_window();
        dvr_presets(ui, &mut s, hu, window, cell);
        if ui
            .add_enabled(
                hu,
                egui::Button::new("Back to Shaded Surface").min_size(cell),
            )
            .on_hover_text("Opaque surface rendering (surface presets 1-4)")
            .on_disabled_hover_text("A verified HU series is required")
            .clicked()
        {
            s.transfer.method = Method::Surface;
        }
    }
    let range = view.volume().map_or((0.0, 1.0), |v| v.range);
    let span = if s.transfer.preset.relative() {
        let range = s.transfer.window.unwrap_or(range);
        (range.1 - range.0).max(1.0) / 2.0
    } else {
        600.0
    };
    section(
        ui,
        if hu {
            "Threshold and HU Range"
        } else {
            "Threshold"
        },
    );
    ui.label(if hu {
        "Threshold shift (HU)"
    } else {
        "Threshold shift"
    });
    ui.add(egui::Slider::new(&mut s.transfer.shift, -span..=span).fixed_decimals(0));
    if hu {
        for (limit, name) in [
            (&mut s.lower, "Filter below"),
            (&mut s.upper, "Filter above"),
        ] {
            ui.horizontal(|ui| {
                ui.checkbox(&mut limit.on, name);
                ui.add(
                    egui::DragValue::new(&mut limit.hu)
                        .range(-1024.0..=3071.0)
                        .speed(5.0)
                        .max_decimals(0)
                        .suffix(" HU"),
                );
            });
        }
        if s.lower.on && s.upper.on && s.lower.hu > s.upper.hu {
            warn(
                ui,
                "The lower limit is above the upper one: no value is visible.",
            );
        }
    }
    section(ui, "Opacity and Brightness");
    ui.horizontal(|ui| {
        icon(ui, Icon::Opacity);
        ui.add_enabled(
            s.transfer.method == Method::Volume,
            egui::Slider::new(&mut s.transfer.opacity, 0.1..=1.4).fixed_decimals(2),
        )
        .on_hover_text("Opacity")
        .on_disabled_hover_text(if s.transfer.layered() {
            "The opacity of layered soft tissue is below its own buttons"
        } else {
            "Shaded Surface is opaque; opacity applies to volume rendering (DVR) only"
        });
    });
    ui.horizontal(|ui| {
        icon(ui, Icon::Brightness);
        ui.add(egui::Slider::new(&mut s.transfer.brightness, 0.4..=1.6).fixed_decimals(2))
            .on_hover_text("Gloss");
    });
    section(ui, "Light");
    ui.checkbox(&mut s.shading, "Lighting");
    ui.add_enabled(
        s.shading,
        egui::Checkbox::new(&mut s.smooth, "Surface smoothing"),
    )
    .on_hover_text(
        "Smooths the light direction only; values and opacity do not change. In the \
                    full frame.",
    );
    section(ui, "Tool and Slice");
    match row(
        ui,
        &[
            (
                Some(Icon::Rotate),
                "Rotate",
                State::on(view.tool == Tool::Rotate),
                "Left drag: rotate",
            ),
            (
                Some(Icon::SlabThickness),
                "Thickness",
                State::on(view.tool == Tool::Thickness),
                "Left drag: slice thickness (Ctrl+Shift+left in any tool)",
            ),
        ],
    ) {
        Some(0) => acts.push(Act::Edit(Edit::Tool(Tool::Rotate))),
        Some(_) => acts.push(Act::Edit(Edit::Tool(Tool::Thickness))),
        None => {}
    }
    slab_controls(ui, view, &mut s);
    section(ui, "Cuts");
    let full = view.cuts() >= MAX_CUTS;
    let arm = |keep: bool| State {
        enabled: !full,
        selected: view.armed == Some(keep),
    };
    match row(
        ui,
        &[
            (
                Some(Icon::SelectionRemove),
                "Remove",
                arm(false),
                if full {
                    "All 16 cuts are in use: Undo or Clear"
                } else {
                    "Alt + left drag: hides the inside of the drawing through the whole depth"
                },
            ),
            (
                Some(Icon::SelectionKeep),
                "Keep",
                arm(true),
                if full {
                    "All 16 cuts are in use: Undo or Clear"
                } else {
                    "Shift + left drag: hides the outside of the drawing through the whole depth"
                },
            ),
        ],
    ) {
        Some(0) => acts.push(Act::Edit(Edit::Arm(false))),
        Some(_) => acts.push(Act::Edit(Edit::Arm(true))),
        None => {}
    }
    let any = view.cuts() > 0;
    match row(
        ui,
        &[
            (
                Some(Icon::Undo),
                "Undo",
                State {
                    enabled: any,
                    selected: false,
                },
                "Undo the last cut",
            ),
            (
                Some(Icon::Erase),
                "Clear",
                State {
                    enabled: any,
                    selected: false,
                },
                "Remove all cuts; the camera stays in place",
            ),
        ],
    ) {
        Some(0) => acts.push(Act::Edit(Edit::Undo)),
        Some(_) => acts.push(Act::Edit(Edit::Clear)),
        None => {}
    }
    note(
        ui,
        &format!(
            "{}/{MAX_CUTS} cuts · a selection affects the whole depth of the visible volume · 3D \
             only",
            view.cuts()
        ),
    );
    if !view.note.is_empty() {
        warn(ui, &view.note);
    }
    section(ui, "Quality");
    if let Some(v) = view.volume() {
        let [x, y, z] = v.texels.size;
        if v.stride == [1; 3] {
            ui.label(format!("Source texture: full ({x}×{y}×{z})"));
        } else {
            ui.label(format!("Source texture: preview {x}×{y}×{z}"));
            warn(
                ui,
                "Low-resolution volume: the voxels in between are not read; fine structures and \
                 the outermost edge may not be visible, and cuts are at this resolution too. \
                 “Full” rendering does not change this.",
            );
        }
    }
    if let Some(text) = view.model_status() {
        note(ui, &text);
    }
    ui.horizontal(|ui| {
        ui.label("Rendering");
        for (value, name) in [(false, "Automatic"), (true, "Full")] {
            if ui
                .add(egui::Button::new(name).selected(s.always_full == value))
                .clicked()
            {
                s.always_full = value;
            }
        }
    });
    section(ui, "Camera");
    egui::Grid::new("views")
        .spacing([M.space[1], M.space[1]])
        .show(ui, |ui| {
            for (i, (name, v, tip)) in VIEWS.into_iter().enumerate() {
                if ui
                    .add(egui::Button::new(name).min_size(Vec2::new(54.0, 24.0)))
                    .on_hover_text(tip)
                    .clicked()
                {
                    acts.push(Act::Look(v));
                }
                if i % 3 == 2 {
                    ui.end_row();
                }
            }
            if ui
                .add(egui::Button::new("Oblique").min_size(Vec2::new(54.0, 24.0)))
                .on_hover_text("From the front, 35° to the side and 20° up")
                .clicked()
            {
                acts.push(Act::Edit(Edit::Oblique));
            }
        });
    match row(
        ui,
        &[
            (
                Some(Icon::Fit),
                "Fit to Window",
                State::on(false),
                "Reset zoom and pan",
            ),
            (
                Some(Icon::ResetProjection),
                "Reset (R)",
                State::on(false),
                "Camera, full volume and 20 mm; all cuts and the undo history are deleted",
            ),
        ],
    ) {
        Some(0) => acts.push(Act::Edit(Edit::Fit)),
        Some(_) => acts.push(Act::Edit(Edit::Reset)),
        None => {}
    }
    if ui
        .button("Auto Adjust")
        .on_hover_text("Defaults for camera, slice, preset, light and quality; cuts stay")
        .clicked()
    {
        acts.push(Act::Edit(Edit::Auto));
    }
    section(ui, "View Memory");
    egui::Grid::new("kept-views")
        .spacing([M.space[1], M.space[1]])
        .show(ui, |ui| {
            for (name, recall) in [("Store", false), ("Recall", true)] {
                ui.label(name);
                for (k, kept) in view.kept.iter().enumerate() {
                    let b = egui::Button::new((k + 1).to_string()).min_size(Vec2::new(40.0, 24.0));
                    let r = ui
                        .add_enabled(!recall || kept.is_some(), b)
                        .on_hover_text(if recall {
                            "Stored camera, zoom, slice and view settings"
                        } else {
                            "Store the current camera, zoom, slice and view settings for this \
                             window; cuts are not included"
                        })
                        .on_disabled_hover_text("Empty");
                    if r.clicked() {
                        acts.push(Act::Edit(if recall {
                            Edit::Recall(k)
                        } else {
                            Edit::Keep(k)
                        }));
                    }
                }
                ui.end_row();
            }
        });
    section(ui, "Volume Rendering");
    let dvr = s.transfer.method == Method::Volume;
    if ui
        .add_enabled(
            hu || !dvr,
            egui::Button::new("Volume Rendering (DVR)")
                .selected(dvr)
                .min_size(Vec2::new(ui.available_width(), 24.0)),
        )
        .on_hover_text(if dvr {
            "Active: semi-transparent volume. Click to return to Shaded Surface"
        } else {
            "Optional semi-transparent volume rendering; a technique separate from Shaded Surface"
        })
        .on_disabled_hover_text("This series opens with volume rendering only (HU is not verified)")
        .clicked()
    {
        s.transfer.method = if dvr { Method::Surface } else { Method::Volume };
    }
    if s != view.settings {
        acts.push(Act::Volume(s));
    }
}

/// Two short rows of 3D state: from which volume (full source / reduced preview) and what the frame
/// on screen is (preparing / motion frame / full frame / error). Details are in the "Quality"
/// section.
pub(super) fn status3d_lines(view: &View3d) -> [(String, bool); 2] {
    let source = match view.volume() {
        Some(v) if v.stride != [1; 3] => {
            let [x, y, z] = v.texels.size;
            (format!("Preview · reduced volume {x}×{y}×{z}"), true)
        }
        Some(v) => {
            let [x, y, z] = v.texels.size;
            (format!("Full source · {x}×{y}×{z}"), false)
        }
        None => ("Loading…".to_string(), false),
    };
    let model = view.model_status().unwrap_or_default();
    let frame = if view.failure().is_some() {
        ("Error · the image could not be rendered".to_string(), true)
    } else if view.shown().is_none() || model.contains("preparing") {
        ("Preparing…".to_string(), false)
    } else if !view.error.is_empty() {
        ("Ready · warning (shown on the image)".to_string(), true)
    } else if view.interactive_shown() {
        ("Ready · motion frame".to_string(), false)
    } else {
        ("Ready · full-size frame".to_string(), false)
    };
    [source, frame]
}

fn status3d(ui: &mut Ui, view: &View3d) {
    let lines = status3d_lines(view);
    egui::Grid::new("status3d")
        .num_columns(2)
        .spacing([M.space[3], M.space[0]])
        .show(ui, |ui| {
            for (label, (text, alert)) in ["Source", "Image"].into_iter().zip(lines) {
                ui.label(RichText::new(label).size(M.font_label).color(P.muted));
                let (mark, color) = if alert {
                    ("! ", P.warning)
                } else {
                    ("", P.text)
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{mark}{text}"))
                            .size(M.font_label)
                            .color(color),
                    )
                    .truncate(),
                )
                .on_hover_text(text);
                ui.end_row();
            }
        });
    ui.add_space(M.space[0]);
}

fn icon(ui: &mut Ui, icon: Icon) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(M.icon), egui::Sense::hover());
    crate::icons::paint(ui.painter(), r, icon, M.icon_small, P.text_secondary);
}

fn slab_controls(ui: &mut Ui, view: &View3d, s: &mut Settings) {
    ui.checkbox(&mut s.slab.full, "Whole model");
    if s.slab.full {
        return;
    }
    let (Some(volume), Some(key)) = (view.volume(), view.shown()) else {
        return;
    };
    let ahead = s.camera.forward();
    let half = volume.grid.half_depth(ahead);
    let least = volume.grid.step_along(ahead);
    ui.horizontal(|ui| {
        ui.label("Slice thickness");
        ui.add(
            egui::DragValue::new(&mut s.slab.thickness)
                .range(least..=2.0 * half + least)
                .speed(least * 0.25)
                .max_decimals(1)
                .suffix(" mm"),
        );
    });
    let mut offset = s.slab.offset(&volume.grid, ahead);
    ui.label(format!("Position {offset:+.1} mm  (±{half:.0} mm)"));
    let changed = ui
        .add(egui::Slider::new(&mut offset, -half..=half).show_value(false))
        .changed();
    if changed && key.settings.camera == s.camera {
        s.slab.move_to(&volume.grid, ahead, offset);
    }
}

/// The 3D image area: the picture is already on the GPU; only text is added here.
fn central3d(w: &SlabWindow, view: &View3d, root: &mut Ui) {
    let area = root.max_rect();
    let painter = root.painter();
    // Settings the user asked for may be newer than the picture: the labels describe the picture.
    let shown = view.shown().copied();
    let message = view
        .failure()
        .map(str::to_owned)
        .or_else(|| (shown.is_none() && !view.error.is_empty()).then(|| view.error.clone()))
        .or_else(|| {
            shown
                .is_none()
                .then(|| "Uploading the 3D volume to the GPU…".into())
        });
    if let Some(m) = message {
        let galley = painter.layout(
            m,
            FontId::proportional(14.0),
            egui::Color32::WHITE,
            (area.width() - 40.0).max(60.0),
        );
        let rect = Align2::CENTER_CENTER.anchor_size(area.center(), galley.size());
        painter.galley(rect.min, galley, egui::Color32::WHITE);
        return;
    }
    let Some(shown) = shown else {
        return;
    };
    let inner = area.shrink(8.0);
    let wide = inner.width();
    let save = w.save.layers.as_ref();
    let texts = save.is_none_or(|(l, _)| l.texts);
    if save.is_none() {
        plate(painter, inner.left_top(), Align2::LEFT_TOP, &w.label, wide);
    }
    // A Shaded Surface image is named after its surface; the name of the volume preset is not
    // written.
    let transfer = &shown.settings.transfer;
    let title = match transfer.method {
        Method::Surface => format!(
            "3D · {}",
            surface_name(transfer.surface)
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ')
        ),
        _ => format!("3D · {}", preset3d_name(transfer.preset)),
    };
    let under = title_at(save, inner);
    if texts {
        plate(painter, under, Align2::LEFT_TOP, &title, wide);
    }
    identity_plates(painter, save, under, wide);
    if let Some(v) = view.volume()
        && v.stride != [1; 3]
    {
        let [x, y, z] = v.texels.size;
        plate(
            painter,
            inner.left_bottom(),
            Align2::LEFT_BOTTOM,
            &format!("Low-resolution preview: {x}×{y}×{z}"),
            wide,
        );
    }
    if !view.error.is_empty() {
        plate(
            painter,
            inner.left_top() + egui::vec2(0.0, 48.0),
            Align2::LEFT_TOP,
            &view.error,
            wide,
        );
    }
    let mut state = Vec::new();
    let set = &shown.settings;
    if !set.slab.full
        && let Some((offset, ..)) = view.slab_of(&shown)
    {
        state.push(format!(
            "Slab {:.1} mm · {offset:+.1} mm",
            set.slab.thickness
        ));
    }
    if set.lower.on {
        state.push(format!("HU ≥ {:.0}", set.lower.hu));
    }
    if set.upper.on {
        state.push(format!("HU ≤ {:.0}", set.upper.hu));
    }
    if shown.cuts > 0 {
        state.push(format!("Cut {}", shown.cuts));
    }
    if let Some(step) = view.long_step(&shown) {
        state.push(format!("Long ray: step {step:.2} mm"));
    }
    if !state.is_empty() && texts {
        plate(
            painter,
            inner.left_bottom() + egui::vec2(0.0, -24.0),
            Align2::LEFT_BOTTOM,
            &state.join(" · "),
            wide,
        );
    }
    if save.is_some_and(|(l, _)| !l.orientation) {
        return;
    }
    let ppp = w.scale() as f32;
    if let Some((points, keep)) = view.outline().filter(|_| save.is_none()) {
        let line: Vec<egui::Pos2> = points
            .iter()
            .map(|p| egui::pos2(p.0 as f32 / ppp, p.1 as f32 / ppp))
            .collect();
        let colour = if keep {
            egui::Color32::from_rgb(109, 235, 195)
        } else {
            egui::Color32::from_rgb(255, 146, 140)
        };
        painter
            .with_clip_rect(area)
            .add(outline_shape(line, egui::Stroke::new(2.0, colour)));
        plate(
            painter,
            inner.center_bottom() + egui::vec2(0.0, -48.0),
            Align2::CENTER_BOTTOM,
            if keep {
                "Keep · applied on release · Esc: cancel"
            } else {
                "Remove · applied on release · Esc: cancel"
            },
            wide,
        );
    } else if let Some(keep) = view.armed.filter(|_| save.is_none()) {
        plate(
            painter,
            inner.center_bottom() + egui::vec2(0.0, -48.0),
            Align2::CENTER_BOTTOM,
            if keep {
                "Keep: outline the area to keep · Esc: cancel"
            } else {
                "Remove: outline the area to cut away · Esc: cancel"
            },
            wide,
        );
    }
    if shown.interactive {
        plate(
            painter,
            inner.right_top(),
            Align2::RIGHT_TOP,
            "motion quality",
            wide,
        );
    }
    let [left, right, top, bottom] = shown.settings.camera.letters();
    for (at, align, text) in [
        (inner.left_center(), Align2::LEFT_CENTER, left),
        (inner.right_center(), Align2::RIGHT_CENTER, right),
        (
            inner.center_top() + egui::vec2(0.0, 48.0),
            Align2::CENTER_TOP,
            top,
        ),
        (inner.center_bottom(), Align2::CENTER_BOTTOM, bottom),
    ] {
        plate(painter, at, align, &text, wide);
    }
}

/// 12E: the outline while it is drawn is the open path the pointer took; it is closed only when the
/// cut is made. epaint joins the corners of a closed line without a limit, so a nearly straight
/// stroke with its way back drew spikes across the whole picture.
pub(crate) fn outline_shape(line: Vec<egui::Pos2>, stroke: egui::Stroke) -> egui::Shape {
    egui::Shape::line(line, stroke)
}

/// Chosen thickness and, on the source grid, the slices really used.
fn describe(request: &Request) -> String {
    let chosen = match request.asked {
        SlabThickness::OneSlice => return "1 slice".into(),
        SlabThickness::Millimeters(mm) => format!("{mm:.0} mm"),
        SlabThickness::Full => "Whole volume".into(),
    };
    match request.kernel {
        Kernel::Source(s) => {
            let used = s.last - s.first + 1;
            let edge = if request.clipped {
                " (at the edge)"
            } else {
                ""
            };
            format!("{chosen} · {used} slices{edge}")
        }
        // Interpolated planes: how many source slices contribute is not a single number.
        _ => format!("{chosen} · intermediate plane"),
    }
}

/// Panel row: the extent the image on screen really uses and whether it was shortened at the edge.
fn used(request: &Request) -> (String, bool) {
    if request.asked == SlabThickness::OneSlice {
        return ("1 slice".into(), false);
    }
    match request.kernel {
        Kernel::Source(s) => {
            let n = s.last - s.first + 1;
            if request.clipped {
                (format!("{n} slices · shortened at the volume edge"), true)
            } else {
                (format!("{n} slices"), false)
            }
        }
        _ => {
            use AnatomicalAxis::{Axial, Coronal, Sagittal};
            let straight = [Axial, Coronal, Sagittal]
                .iter()
                .any(|&a| request.plane.basis == super::plan::base_basis(a));
            let text = if straight {
                "between slices (interpolated)"
            } else {
                "intermediate plane (oblique)"
            };
            (text.into(), false)
        }
    }
}

/// Lines written over the image; they describe the computed image, not the newest selection.
pub(super) fn overlay_lines(w: &SlabWindow) -> [String; 3] {
    let Some(shown) = &w.shown else {
        return Default::default();
    };
    let request = shown.done.request;
    let mode = super::mode_of(&request).map_or("Slab", mode_name);
    let thickness = describe(&request);
    let (at, of) = w.position(&request);
    let wl = w.window_of_shown().map_or(String::new(), |v| {
        format!("L {:.0}  W {:.0}", v.level(), v.width())
    });
    [
        format!("{mode} · {thickness}"),
        format!("Position {at}/{of}"),
        wl,
    ]
}

/// White text on its own dark plate, cut with an ellipsis rather than running off the image.
pub(crate) fn plate(
    painter: &egui::Painter,
    at: egui::Pos2,
    anchor: Align2,
    text: &str,
    width: f32,
) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        FontId::proportional(14.0),
        egui::Color32::WHITE,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(40.0));
    let galley = painter.layout_job(job);
    let rect = anchor.anchor_size(at, galley.size());
    painter.rect_filled(rect.expand(3.0), 3.0, egui::Color32::from_black_alpha(190));
    painter.galley(rect.min, galley, egui::Color32::WHITE);
}

type SaveLayers = (crate::app::ExportLayers, String);

/// Position of the view name: below the series name on screen, at the top in a save (no series
/// name).
pub(crate) fn title_at(save: Option<&SaveLayers>, inner: egui::Rect) -> egui::Pos2 {
    let down = if save.is_some() { 0.0 } else { 24.0 };
    inner.left_top() + egui::vec2(0.0, down)
}

/// The patient and series rows confirmed for a save, below the view name.
pub(crate) fn identity_plates(
    painter: &egui::Painter,
    save: Option<&SaveLayers>,
    under: egui::Pos2,
    wide: f32,
) {
    let Some((_, identity)) = save else { return };
    for (k, line) in identity.lines().enumerate() {
        let at = under + egui::vec2(0.0, 24.0 * (k + 1) as f32);
        plate(painter, at, Align2::LEFT_TOP, line, wide);
    }
}

fn central(w: &SlabWindow, root: &mut Ui) {
    let area = root.max_rect();
    let painter = root.painter();
    let message = match &w.phase {
        Phase::Preparing => Some(match w.progress() {
            Some(p) => format!("Preparing volume… {}/{}", p.done, p.total),
            None => "Preparing volume…".into(),
        }),
        Phase::Failed(e) => Some(e.clone()),
        Phase::Ready if !w.visible_error().is_empty() => Some(w.visible_error().into()),
        Phase::Ready if w.shown.is_none() => Some("Calculating…".into()),
        Phase::Ready => None,
    };
    if let Some(m) = message {
        let galley = painter.layout(
            m,
            FontId::proportional(14.0),
            egui::Color32::WHITE,
            (area.width() - 40.0).max(60.0),
        );
        let rect = Align2::CENTER_CENTER.anchor_size(area.center(), galley.size());
        painter.galley(rect.min, galley, egui::Color32::WHITE);
        // Below an error (not while preparing or waiting for a computation): the real next step.
        let failed = matches!(w.phase, Phase::Failed(_)) || !w.visible_error().is_empty();
        if failed {
            let reason = match &w.phase {
                Phase::Failed(e) => e.as_str(),
                _ => w.visible_error(),
            };
            let step = painter.layout(
                theme::next_step(reason).to_string(),
                FontId::proportional(M.font_label),
                P.text_secondary,
                (area.width() - 40.0).max(60.0),
            );
            let at = egui::pos2(area.center().x - step.size().x / 2.0, rect.bottom() + 8.0);
            painter.galley(at, step, P.text_secondary);
        }
        return;
    }
    let [title, position, wl] = overlay_lines(w);
    let inner = area.shrink(8.0);
    let wide = inner.width();
    let save = w.save.layers.as_ref();
    let under = title_at(save, inner);
    identity_plates(painter, save, under, wide);
    if save.is_none() {
        plate(painter, inner.left_top(), Align2::LEFT_TOP, &w.label, wide);
    }
    if save.is_none_or(|(l, _)| l.texts) {
        plate(painter, under, Align2::LEFT_TOP, &title, wide);
        let at = (inner.left_bottom(), Align2::LEFT_BOTTOM);
        plate(painter, at.0, at.1, &position, wide / 2.0);
        let at = (inner.right_bottom(), Align2::RIGHT_BOTTOM);
        plate(painter, at.0, at.1, &wl, wide / 2.0);
    }
    // The panel already shows the newest choice; the image says when it is still behind it.
    let behind = w.shown.as_ref().map(|s| s.seq) != w.requested.map(|r| r.0);
    if behind {
        plate(
            painter,
            inner.right_top(),
            Align2::RIGHT_TOP,
            "updating…",
            wide,
        );
    }
    if let Some(shown) = w
        .shown
        .as_ref()
        .filter(|_| save.is_none_or(|(l, _)| l.orientation))
    {
        let b = shown.done.request.plane.basis;
        let [left, right, top, bottom] = lean_mpr::labels::edge_labels(b.u, b.v);
        plate(
            painter,
            inner.left_center(),
            Align2::LEFT_CENTER,
            &left,
            wide,
        );
        plate(
            painter,
            inner.right_center(),
            Align2::RIGHT_CENTER,
            &right,
            wide,
        );
        let top_at = inner.center_top() + egui::vec2(0.0, 48.0);
        plate(painter, top_at, Align2::CENTER_TOP, &top, wide);
        plate(
            painter,
            inner.center_bottom(),
            Align2::CENTER_BOTTOM,
            &bottom,
            wide,
        );
    }
}

/// Panel width: 280–320 in a wide window; in a narrow window the image has priority.
pub(crate) fn panel_width(window: f32) -> f32 {
    let (least, most) = M.panel;
    if window >= 1100.0 {
        (window * 0.2).clamp(least, most)
    } else if window >= 800.0 {
        240.0
    } else {
        210.0
    }
}

pub(super) fn ui(w: &mut SlabWindow, root: &mut Ui) -> Vec<Act> {
    let mut acts = Vec::new();
    let snapshot = w.slab.as_ref().map(super::SlabState::snapshot);
    let frame = |fill| egui::Frame::new().fill(fill).inner_margin(M.space[3]);
    let width = panel_width(root.available_width());
    Panel::left("slab-controls")
        .exact_size(width)
        .resizable(false)
        .frame(frame(P.surface))
        .show(root, |ui| {
            ui.spacing_mut().slider_width = (width - 110.0).max(80.0);
            // Tabs and close are outside the scrolled part: always reachable.
            if let Some(s) = &snapshot {
                tabs(ui, w, s, &mut acts);
            }
            // Source and preparation state are visible without scrolling.
            if let Some(v) = &w.volume3d
                && w.page3d
            {
                status3d(ui, v);
            }
            let close = 34.0;
            egui::ScrollArea::vertical()
                .max_height((ui.available_height() - close).max(40.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if let Some(s) = &snapshot {
                        match &w.volume3d {
                            Some(v) if w.page3d => controls3d(ui, w, v, &mut acts),
                            _ => controls(ui, w, s, &mut acts),
                        }
                    } else {
                        ui.label(match w.phase {
                            Phase::Failed(_) => "The image could not be rendered.",
                            _ => "Preparing volume…",
                        });
                    }
                    for text in [&w.notice, &w.save.note] {
                        if !text.is_empty() {
                            ui.separator();
                            note(ui, text);
                        }
                    }
                });
            ui.separator();
            // The full name does not fit beside Close when the interface scale is high.
            let roomy = ui.available_width() >= 240.0;
            match row(
                ui,
                &[
                    (
                        Some(Icon::ImageFile),
                        if roomy { "Save as PNG" } else { "PNG" },
                        State {
                            enabled: snapshot.is_some(),
                            selected: false,
                        },
                        "Save this view as PNG (Ctrl+Shift+S)",
                    ),
                    (
                        Some(Icon::Close),
                        "Close",
                        State::on(false),
                        "Close the window (Ctrl+W)",
                    ),
                ],
            ) {
                Some(0) => acts.push(Act::Save),
                Some(_) => acts.push(Act::Close),
                None => {}
            }
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(root, |ui| {
            let r = ui.max_rect();
            w.image_area = lean_mpr::view::Rect::new(
                f64::from(r.min.x),
                f64::from(r.min.y),
                f64::from(r.max.x),
                f64::from(r.max.y),
            );
            match &w.volume3d {
                Some(v) if w.page3d => central3d(w, v, ui),
                _ => central(w, ui),
            }
        });
    if w.save.layers.is_none() && w.save.form.is_some() {
        let lock = w.save_lock();
        w.save.dialog(root.ctx(), &lock);
    }
    acts
}

/// Buttons of the camera section: name, side the camera stands on, tooltip. The same names and
/// sides as in Cinematic Render.
const VIEWS: [(&str, View, &str); 6] = [
    ("Front", View::Anterior, "Camera in front of the patient"),
    ("Back", View::Posterior, "Camera behind the patient"),
    (
        "Top",
        View::Superior,
        "Camera at the head end, looking down",
    ),
    ("Right", View::Right, "Camera at the patient's right side"),
    ("Left", View::Left, "Camera at the patient's left side"),
    (
        "Bottom",
        View::Inferior,
        "Camera at the feet end, looking up",
    ),
];

#[cfg(test)]
mod view_names {
    use super::*;

    #[test]
    fn every_view_button_puts_the_camera_on_the_side_it_names() {
        for (name, view, _) in VIEWS {
            // Where the camera stands, seen from the patient (LPS).
            let f = lean_volume::dvr::Camera::looking(view).forward();
            let side = match name {
                "Front" => f.y,
                "Back" => -f.y,
                "Top" => -f.z,
                "Bottom" => f.z,
                "Left" => -f.x,
                _ => f.x,
            };
            assert_eq!(side, 1.0, "{name}: looks along {f:?}");
        }
    }
}

#[cfg(test)]
mod outline_tests {
    use super::*;

    /// How far the tessellated line reaches beyond its own points.
    fn overshoot(shape: egui::Shape, points: &[egui::Pos2]) -> f32 {
        let own = egui::Rect::from_points(points);
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let clipped = egui::epaint::ClippedShape {
            clip_rect: egui::Rect::EVERYTHING,
            shape,
            transform_after_tessellation: Default::default(),
        };
        ctx.tessellate(vec![clipped], 1.75)
            .iter()
            .filter_map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => Some(m),
                _ => None,
            })
            .flat_map(|m| &m.vertices)
            .map(|v| {
                let d = (own.min - v.pos).max(v.pos - own.max);
                if d.any_nan() {
                    f32::INFINITY
                } else {
                    d.max_elem()
                }
            })
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_short_first_stroke_draws_no_spike() {
        let stroke = egui::Stroke::new(2.0, egui::Color32::WHITE);
        let strokes: [&[(f32, f32)]; 5] = [
            &[(400.0, 300.0), (403.0, 300.0)],
            &[(400.0, 300.0), (405.0, 300.0), (411.0, 300.1)],
            &[(400.0, 300.0), (400.0, 304.0), (400.1, 312.0)],
            &[(400.0, 300.0), (404.0, 304.0), (409.0, 309.1)],
            &[(400.0, 300.0), (408.0, 300.0), (402.0, 300.1)],
        ];
        let mut closed: f32 = 0.0;
        for s in strokes {
            let line: Vec<_> = s.iter().map(|p| egui::pos2(p.0, p.1)).collect();
            let open = overshoot(outline_shape(line.clone(), stroke), &line);
            assert!(open <= 4.0, "{s:?}: {open}");
            closed = closed.max(overshoot(
                egui::Shape::closed_line(line.clone(), stroke),
                &line,
            ));
        }
        // The cause of the 12D line: the same strokes as a closed line leave the picture.
        assert!(closed > 100.0, "{closed}");
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;
    use crate::slab::plan::common::{Spec, manager};
    use lean_mpr::plane::Geo;

    #[test]
    fn the_panel_gives_the_image_priority_in_a_narrow_window() {
        assert_eq!(panel_width(1920.0), 320.0);
        assert_eq!(panel_width(1366.0), 280.0);
        assert_eq!(panel_width(900.0), 240.0);
        assert_eq!(panel_width(640.0), 210.0);
        // 640×420: the image area is at least twice as wide as the panel.
        assert!(640.0 - panel_width(640.0) >= 2.0 * panel_width(640.0));
    }

    #[test]
    fn a_clipped_slab_shows_the_choice_and_the_slices_really_used() {
        let p = Spec::axial((4, 4, 24), (1.0, 1.0, 2.0));
        let volume = p.build(&manager());
        let g = Geo(volume.geometry());
        let at = |k: f64, t| {
            describe(&crate::slab::plan::request(
                &g,
                AnatomicalAxis::Axial,
                crate::slab::plan::base_basis(AnatomicalAxis::Axial),
                p.world(1.0, 1.0, k),
                t,
                SlabMode::Mip,
            ))
        };
        let mm = SlabThickness::Millimeters(20.0);
        assert_eq!(at(12.0, mm), "20 mm · 11 slices");
        assert_eq!(at(23.0, mm), "20 mm · 6 slices (at the edge)");
        assert_eq!(at(0.0, mm), "20 mm · 6 slices (at the edge)");
        assert_eq!(at(23.0, SlabThickness::Full), "Whole volume · 24 slices");
        assert_eq!(at(23.0, SlabThickness::OneSlice), "1 slice");
        assert_eq!(at(12.5, mm), "20 mm · intermediate plane");
    }

    /// The "Used" row of the panel states the same request briefly and plainly.
    #[test]
    fn the_used_row_says_how_many_slices_and_whether_the_edge_cut_it() {
        let p = Spec::axial((4, 4, 24), (1.0, 1.0, 2.0));
        let volume = p.build(&manager());
        let g = Geo(volume.geometry());
        let at = |k: f64, t| {
            used(&crate::slab::plan::request(
                &g,
                AnatomicalAxis::Axial,
                crate::slab::plan::base_basis(AnatomicalAxis::Axial),
                p.world(1.0, 1.0, k),
                t,
                SlabMode::Mip,
            ))
        };
        let mm = SlabThickness::Millimeters(20.0);
        assert_eq!(at(12.0, mm), ("11 slices".to_string(), false));
        assert_eq!(
            at(23.0, mm),
            ("6 slices · shortened at the volume edge".to_string(), true)
        );
        assert_eq!(
            at(23.0, SlabThickness::OneSlice),
            ("1 slice".to_string(), false)
        );
        // A flat axial plane between two slices is not oblique; a rotated plane is.
        assert_eq!(at(12.5, mm).0, "between slices (interpolated)");
        let base = crate::slab::plan::base_basis(AnatomicalAxis::Axial);
        let tilted = crate::slab::plan::request(
            &g,
            AnatomicalAxis::Axial,
            base.rotated(base.u, 0.3),
            p.world(1.0, 1.0, 12.0),
            mm,
            SlabMode::Mip,
        );
        assert_eq!(used(&tilted).0, "intermediate plane (oblique)");
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use crate::slab::state::{ProjectionDemand, SlabConfig, SlabState};

    /// Eight CT presets, the user table and C++ `buildPresets` (L, W, mm; W/L not swapped). User
    /// decision: lung nodule 20 mm.
    #[test]
    fn eight_ct_presets_match_the_table() {
        let want = [
            (CtPreset::LungNodule, SlabMode::Mip, -600.0, 1500.0, 20.0),
            (CtPreset::Angio, SlabMode::Mip, 200.0, 700.0, 15.0),
            (CtPreset::Mediastinum, SlabMode::Mip, 40.0, 400.0, 5.0),
            (CtPreset::Bone, SlabMode::Mip, 500.0, 2000.0, 10.0),
            (CtPreset::Airways, SlabMode::MinIp, -700.0, 1000.0, 10.0),
            (CtPreset::Emphysema, SlabMode::MinIp, -850.0, 700.0, 5.0),
            (CtPreset::Thorax, SlabMode::MinIp, -600.0, 1500.0, 5.0),
            (CtPreset::BilePancreas, SlabMode::MinIp, 50.0, 300.0, 10.0),
        ];
        let cards: Vec<CtPreset> = CT_CARDS.iter().flatten().copied().collect();
        assert_eq!(cards, want.iter().map(|w| w.0).collect::<Vec<_>>(), "order");
        for (c, mode, level, width, mm) in want {
            assert_eq!(
                (c.mode(), c.level(), c.width(), c.suggested_thickness_mm()),
                (mode, level, width, mm),
                "{c:?}"
            );
        }
    }

    type Cards = Vec<(CtPreset, egui::Rect, Option<egui::Rect>)>;

    fn frame(ctx: &egui::Context, s: &SlabSnapshot, events: Vec<egui::Event>) -> (Vec<Act>, Cards) {
        frame_at(ctx, s, events, 420.0)
    }

    fn frame_at(
        ctx: &egui::Context,
        s: &SlabSnapshot,
        events: Vec<egui::Event>,
        width: f32,
    ) -> (Vec<Act>, Cards) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(width, 700.0),
            )),
            events,
            ..Default::default()
        };
        let mut acts = Vec::new();
        let mut rects = Vec::new();
        let mut out = ctx.run_ui(input, |root| rects = preset_cards(root, s, &mut acts));
        out.textures_delta.clear();
        (acts, rects)
    }

    fn click(ctx: &egui::Context, s: &SlabSnapshot, at: egui::Pos2) -> Vec<Act> {
        click_at(ctx, s, at, 420.0)
    }

    fn click_at(ctx: &egui::Context, s: &SlabSnapshot, at: egui::Pos2, width: f32) -> Vec<Act> {
        let press = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame_at(ctx, s, vec![egui::Event::PointerMoved(at)], width);
        let mut acts = frame_at(ctx, s, vec![press(true)], width).0;
        acts.extend(frame_at(ctx, s, vec![press(false)], width).0);
        // The frame after the mouse has left produces no command either (one press, one command).
        acts.extend(frame_at(ctx, s, vec![egui::Event::PointerGone], width).0);
        acts
    }

    fn mip_state(max_mm: f64) -> SlabState {
        let mut st = SlabState::new(SlabConfig::new(
            SeriesKind::VerifiedHuCt,
            40.0,
            400.0,
            1.0,
            max_mm,
        ))
        .expect("durum");
        st.apply(SlabEvent::SetMode(SlabMode::Mip)).expect("mod");
        st
    }

    /// Every region of a card (inside a corner, padding, left / right edge, title, value, between
    /// rows) is one command; "apply with mm" is one combined command; the gap between cards has no
    /// command. 2 columns and 1 column, the last row and resizing.
    #[test]
    fn every_point_of_a_card_is_one_command_and_gaps_are_none() {
        let ctx = egui::Context::default();
        let st = mip_state(300.0);
        let snap = st.snapshot();
        for width in [420.0_f32, 280.0, 420.0] {
            let _ = frame_at(&ctx, &snap, Vec::new(), width);
            let (_, rects) = frame_at(&ctx, &snap, Vec::new(), width);
            assert_eq!(rects.len(), 4);
            let two = rects[1].1.top() == rects[0].1.top();
            assert_eq!(two, width >= 400.0, "{width}: column count");
            for &(c, card, full) in &rects {
                let combined = c == CtPreset::LungNodule;
                assert_eq!(full.is_none(), combined, "{c:?}: separate button");
                let body_event = if combined {
                    SlabEvent::ApplyPresetAndThickness(c)
                } else {
                    SlabEvent::SelectPreset(WindowPreset::Ct(c))
                };
                let inset = card.shrink(2.0);
                let mut points = vec![
                    ("inside the top-left corner", inset.left_top()),
                    ("inside the top-right corner", inset.right_top()),
                    ("left edge", inset.left_center()),
                    ("right edge", inset.right_center()),
                    ("inside the bottom-left corner", inset.left_bottom()),
                    (
                        "title",
                        card.left_top() + Vec2::new(card.width() / 2.0, 12.0),
                    ),
                    ("value", card.left_top() + Vec2::new(30.0, 28.0)),
                    (
                        "between rows",
                        card.left_top() + Vec2::new(card.width() - 8.0, 21.0),
                    ),
                ];
                if let Some(f) = full {
                    // The space to the right of the button is the body.
                    points.push((
                        "right of the button",
                        f.right_center() + Vec2::new(6.0, 0.0),
                    ));
                } else {
                    points.push(("inside the bottom-right corner", inset.right_bottom()));
                }
                for (name, at) in points {
                    let got = events(click_at(&ctx, &snap, at, width));
                    assert_eq!(got, vec![body_event], "{width} {c:?} {name} {at:?}");
                }
                if let Some(f) = full {
                    let got = events(click_at(&ctx, &snap, f.center(), width));
                    assert_eq!(
                        got,
                        vec![SlabEvent::ApplyPresetAndThickness(c)],
                        "{width} {c:?} button"
                    );
                }
            }
            // Gap between cards: horizontal (2 columns) and vertical.
            let gap_v = egui::Pos2::new(
                rects[0].1.center().x,
                (rects[0].1.bottom() + rects[if two { 2 } else { 1 }].1.top()) / 2.0,
            );
            let got = events(click_at(&ctx, &snap, gap_v, width));
            assert!(
                got.is_empty(),
                "{width} vertical gap {gap_v:?} {rects:?} {got:?}"
            );
            if two {
                let gap_h = egui::Pos2::new(
                    (rects[0].1.right() + rects[1].1.left()) / 2.0,
                    rects[0].1.center().y,
                );
                assert!(
                    events(click_at(&ctx, &snap, gap_h, width)).is_empty(),
                    "horizontal gap"
                );
            }
        }
    }

    /// The lung nodule card applies W/L -600/1500 and 20 mm in one operation; a thickness changed
    /// by hand stays, and clicking the same card again returns to 20 mm; if the volume is shorter
    /// than 20 mm, the requested 20 and the effective value are kept apart; the MinIP thickness
    /// does not change; MinIP Chest is 5 mm.
    #[test]
    fn the_lung_nodule_card_applies_twenty_millimetres_at_once() {
        let ctx = egui::Context::default();
        let mut st = mip_state(300.0);
        // The starting thickness must differ from 20 mm so that the projection of the single
        // operation can be seen.
        st.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(5.0)))
            .expect("start");
        let minip_before = st.snapshot().min_ip.thickness;
        let apply = |st: &mut SlabState, ctx: &egui::Context| {
            let snap = st.snapshot();
            let _ = frame(ctx, &snap, Vec::new());
            let (_, rects) = frame(ctx, &snap, Vec::new());
            let card = rects[0].1;
            let before = snap.active_mode_state().thickness;
            let got = events(click(ctx, &snap, card.center()));
            assert_eq!(got.len(), 1, "one command");
            let effects = st.apply(got[0]).expect("olay");
            let after = st.snapshot().active_mode_state().thickness;
            assert_eq!(
                matches!(effects.projection, ProjectionDemand::Required(_)),
                !before.same_effective(after),
                "a projection request when the thickness changes (and only then)"
            );
        };
        apply(&mut st, &ctx);
        let m = st.snapshot().active_mode_state();
        assert_eq!(m.preset, ActivePreset::Ct(CtPreset::LungNodule));
        assert_eq!((m.window.level(), m.window.width()), (-600.0, 1500.0));
        assert_eq!(m.thickness, SlabThickness::Millimeters(20.0));
        st.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(7.0)))
            .expect("elle");
        assert_eq!(
            st.snapshot().active_mode_state().thickness,
            SlabThickness::Millimeters(7.0),
            "a manual selection stays (not forced to 20 at every draw)"
        );
        let snap = st.snapshot();
        let _ = frame(&ctx, &snap, Vec::new());
        assert_eq!(
            st.snapshot().active_mode_state().thickness,
            SlabThickness::Millimeters(7.0)
        );
        apply(&mut st, &ctx);
        assert_eq!(
            st.snapshot().active_mode_state().thickness,
            SlabThickness::Millimeters(20.0)
        );
        assert_eq!(
            st.snapshot().min_ip.thickness,
            minip_before,
            "MinIP does not change"
        );
        // A 12 mm volume: 20 requested, the limit effective.
        let mut short = mip_state(12.0);
        apply(&mut short, &ctx);
        let m = short.snapshot().active_mode_state();
        assert_eq!(m.preferred_thickness, SlabThickness::Millimeters(20.0));
        assert!(!m.thickness.same_effective(SlabThickness::Millimeters(20.0)));
        assert_eq!(CtPreset::Thorax.suggested_thickness_mm(), 5.0);
        assert_eq!(CtPreset::Bone.suggested_thickness_mm(), 10.0);
    }

    fn events(acts: Vec<Act>) -> Vec<SlabEvent> {
        acts.into_iter()
            .filter_map(|a| match a {
                Act::Event(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    /// A click through the real panel hit test. Card: W/L only (the thickness does not change);
    /// "apply with mm": W/L + recommended thickness. MIP and MinIP are separate; without verified
    /// HU the cards are disabled.
    #[test]
    fn clicking_a_card_applies_window_and_the_full_button_also_thickness() {
        let mut st = SlabState::new(SlabConfig::new(
            SeriesKind::VerifiedHuCt,
            40.0,
            400.0,
            1.0,
            300.0,
        ))
        .expect("durum");
        st.apply(SlabEvent::SetMode(SlabMode::Mip)).expect("mod");
        let ctx = egui::Context::default();
        let snap = st.snapshot();
        let _ = frame(&ctx, &snap, Vec::new());
        let (_, rects) = frame(&ctx, &snap, Vec::new());
        assert_eq!(rects.len(), 4);
        let before = st.snapshot().active_mode_state().thickness;
        let (_, card, _) = rects[1];
        assert_eq!(rects[1].0, CtPreset::Angio);
        assert!(card.right() <= 420.0, "the card fits the window: {card:?}");
        for e in events(click(&ctx, &snap, card.left_top() + Vec2::new(8.0, 8.0))) {
            st.apply(e).expect("olay");
        }
        let m = st.snapshot().active_mode_state();
        assert_eq!(m.preset, ActivePreset::Ct(CtPreset::Angio));
        assert_eq!((m.window.level(), m.window.width()), (200.0, 700.0));
        assert_eq!(
            m.thickness, before,
            "a click on the card does not change the thickness"
        );

        st.apply(SlabEvent::SetMode(SlabMode::MinIp)).expect("mod");
        let snap = st.snapshot();
        let _ = frame(&ctx, &snap, Vec::new());
        let (_, rects) = frame(&ctx, &snap, Vec::new());
        let (c, _, full) = rects[1];
        assert_eq!(c, CtPreset::Emphysema);
        for e in events(click(&ctx, &snap, full.expect("button").center())) {
            st.apply(e).expect("olay");
        }
        let m = st.snapshot().active_mode_state();
        assert_eq!(m.preset, ActivePreset::Ct(CtPreset::Emphysema));
        assert_eq!((m.window.level(), m.window.width()), (-850.0, 700.0));
        assert_eq!(m.thickness, SlabThickness::Millimeters(5.0));
        let mip = st.snapshot();
        assert_eq!(
            mip.mip.preset,
            ActivePreset::Ct(CtPreset::Angio),
            "the MIP setting is independent of MinIP"
        );

        let un = SlabState::new(SlabConfig::new(
            SeriesKind::UnverifiedCt,
            40.0,
            400.0,
            1.0,
            300.0,
        ))
        .expect("durum");
        let snap = un.snapshot();
        let ctx = egui::Context::default();
        let _ = frame(&ctx, &snap, Vec::new());
        let (_, rects) = frame(&ctx, &snap, Vec::new());
        assert_eq!(
            rects.len(),
            4,
            "the cards are visible without verified HU too"
        );
        for (_, card, full) in &rects {
            for at in [
                card.center(),
                card.shrink(2.0).left_top(),
                card.shrink(2.0).right_bottom(),
                card.left_top() + Vec2::new(30.0, 12.0),
            ]
            .into_iter()
            .chain(full.map(|f| f.center()))
            {
                assert!(events(click(&ctx, &snap, at)).is_empty(), "disabled {at:?}");
            }
        }
    }
}
