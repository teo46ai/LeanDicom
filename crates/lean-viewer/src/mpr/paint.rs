//! The egui layer of the MPR window: toolbar, status bar, the text of the three views, reference
//! lines, slice bar and measurements. Image pixels are drawn in a separate pass; only overlays are
//! here. All overlays derive from the geometry of the frame uploaded to the texture
//! (`MprWindow::shown`), not from a pending request.

use egui::{Align2, Color32, FontId, Pos2, Sense, Stroke, Ui, Vec2};
use lean_mpr::labels::edge_labels;
use lean_mpr::measure::Tool as Measure;
use lean_mpr::plane::Grid;
use lean_mpr::triad::VIEW_COUNT;
use lean_mpr::view::{Map, Rect, guides};
use lean_series_volume::Phase;

use super::control::Layout;
use crate::prefs::MprLook;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// The appearance preference of the guide lines (line width, handle size, visibility at opening).
/// Only drawing reads it; hit areas, color codes and geometry are fixed.
static LOOK: [AtomicU8; 3] = [AtomicU8::new(1), AtomicU8::new(1), AtomicU8::new(1)];

pub fn set_look(look: MprLook) {
    LOOK[0].store(look.line as u8, Relaxed);
    LOOK[1].store(look.handle as u8, Relaxed);
    LOOK[2].store(u8::from(look.lines), Relaxed);
}

/// Measurement preferences shared with the main window (two clicks, navigation after a measurement,
/// color, thickness).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hand {
    pub click_length: bool,
    pub back: bool,
    pub color: Color32,
    pub width: f32,
}

static HAND: std::sync::RwLock<Hand> = std::sync::RwLock::new(Hand {
    click_length: false,
    back: false,
    color: Color32::from_rgb(255, 214, 90),
    width: 1.5,
});

pub fn set_hand(hand: Hand) {
    if let Ok(mut h) = HAND.write() {
        *h = hand;
    }
}

pub fn hand() -> Hand {
    *HAND
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn look() -> MprLook {
    MprLook {
        line: usize::from(LOOK[0].load(Relaxed)),
        handle: usize::from(LOOK[1].load(Relaxed)),
        lines: LOOK[2].load(Relaxed) != 0,
    }
}
use super::{MprWindow, Phase2};
use crate::icons::Icon;
use crate::presets;
use crate::theme::{self, M, P, State};
use crate::ui::PRESETS;

const WARN: Color32 = Color32::from_rgb(0xff, 0xb8, 0x4d);
/// Plane colors of the C++ program: axial green, sagittal red, coronal blue.
pub const VIEW_COLORS: [Color32; VIEW_COUNT] = [
    Color32::from_rgb(72, 220, 144),
    Color32::from_rgb(255, 92, 100),
    Color32::from_rgb(78, 160, 255),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Tool(Measure),
    ClearMeasures,
    Guides,
    ResetPlanes,
    Fit,
    Preset(crate::presets::PresetRef),
    ResetWindow,
    Invert,
    Save,
    Close,
}

fn frame(fill: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(6, 2))
}

fn r(rect: Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        Pos2::new(rect.x0 as f32, rect.y0 as f32),
        Pos2::new(rect.x1 as f32, rect.y1 as f32),
    )
}

fn p(v: (f64, f64)) -> Pos2 {
    Pos2::new(v.0 as f32, v.1 as f32)
}

pub fn ui(w: &mut MprWindow, root: &mut Ui, out: &mut (Layout, Rect)) -> Vec<Act> {
    let mut acts = Vec::new();
    egui::Panel::top("mpr-tools")
        .exact_size(M.toolbar)
        .frame(frame(P.surface))
        .show(root, |ui| toolbar(w, ui, &mut acts));
    egui::Panel::bottom("mpr-status")
        .exact_size(M.status)
        .frame(frame(P.surface))
        .show(root, |ui| status(w, ui));
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(root, |ui| central(w, ui, out, &mut acts));
    if w.save.layers.is_none() && w.save.form.is_some() {
        let lock = w.save_lock();
        w.save.dialog(root.ctx(), &lock);
    }
    acts
}

struct Item {
    icon: Icon,
    label: &'static str,
    tip: &'static str,
    act: Act,
    selected: bool,
    /// A small number overflows last.
    rank: u8,
}

fn items(w: &MprWindow) -> Vec<Item> {
    let tool = w.ctl.tool;
    let invert = w.session.as_ref().is_some_and(|s| s.requested().voi.invert);
    vec![
        Item {
            icon: Icon::Crosshair,
            label: "Navigate",
            tip: "Navigate (S)",
            act: Act::Tool(Measure::None),
            selected: tool == Measure::None,
            rank: 0,
        },
        Item {
            icon: Icon::MeasureLength,
            label: "Distance",
            tip: "Measure Distance (M)",
            act: Act::Tool(Measure::Distance),
            selected: tool == Measure::Distance,
            rank: 0,
        },
        Item {
            icon: Icon::RoiPolygon,
            label: "Area",
            tip: "Measure Freehand Area (A)",
            act: Act::Tool(Measure::Area),
            selected: tool == Measure::Area,
            rank: 0,
        },
        Item {
            icon: Icon::ReferenceLines,
            label: "Guides",
            tip: "Reference Lines (L)",
            act: Act::Guides,
            selected: w.ctl.guides,
            rank: 1,
        },
        Item {
            icon: Icon::ResetProjection,
            label: "Reset Planes",
            tip: "Return planes and cursor to the start",
            act: Act::ResetPlanes,
            selected: false,
            rank: 2,
        },
        Item {
            icon: Icon::Fit,
            label: "Fit to Window",
            tip: "Reset Zoom/Pan (F)",
            act: Act::Fit,
            selected: false,
            rank: 1,
        },
        Item {
            icon: Icon::WindowLevel,
            label: "Reset Window",
            tip: "Reset Window/Level (R)",
            act: Act::ResetWindow,
            selected: false,
            rank: 2,
        },
        Item {
            icon: Icon::Invert,
            label: "Invert",
            tip: "Invert Grayscale (I)",
            act: Act::Invert,
            selected: invert,
            rank: 1,
        },
        Item {
            icon: Icon::Erase,
            label: "Clear Measurements",
            tip: "Delete all MPR measurements (Delete)",
            act: Act::ClearMeasures,
            selected: false,
            rank: 3,
        },
        Item {
            icon: Icon::ImageFile,
            label: "PNG",
            tip: "Save the view of this window as PNG (Ctrl+Shift+S)",
            act: Act::Save,
            selected: false,
            rank: 1,
        },
    ]
}

fn toolbar(w: &MprWindow, ui: &mut Ui, acts: &mut Vec<Act>) {
    let ready = w.session.is_some();
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[0];
        let height = M.toolbar - 8.0;
        let list = items(w);
        let total = ui.available_width();
        let close = "Back to Main Window";
        // Room on the right for the close button and the overflow menu.
        let reserve = theme::labelled_width(ui, close) + 44.0;
        let combo = 150.0;
        let mut used = 0.0;
        let widths: Vec<f32> = list
            .iter()
            .map(|it| theme::labelled_width(ui, it.label))
            .collect();
        let mut shown = vec![false; list.len()];
        // The high-priority ones first (rank 0), then ascending rank; as many as fit.
        let mut order: Vec<usize> = (0..list.len()).collect();
        order.sort_by_key(|&i| list[i].rank);
        let mut combo_shown = false;
        for &i in &order {
            let need = widths[i] + M.space[0];
            if used + need + reserve <= total {
                used += need;
                shown[i] = true;
            }
        }
        if used + combo + reserve <= total {
            combo_shown = true;
        }
        // The same group slots as the main window (navigation and measurement; guides and resets).
        let mut well = None;
        for (i, it) in list.iter().enumerate() {
            if shown[i] {
                if well.is_none() {
                    well = theme::open_well(ui);
                }
                let r = theme::button(
                    ui,
                    Some(it.icon),
                    Some(it.label),
                    Vec2::new(widths[i], height),
                    State {
                        enabled: ready,
                        selected: it.selected,
                    },
                );
                let tip = if ready {
                    it.tip.to_string()
                } else {
                    format!("{}\nThe volume is not ready", it.tip)
                };
                if r.on_hover_text(tip).clicked() {
                    acts.push(it.act);
                }
            }
            // Navigation and measurements form one group; guides and resets are separate.
            if i == 2 && shown[i] {
                theme::close_well(ui, well.take(), height);
                ui.add_space(M.space[3] + 1.0);
            }
        }
        theme::close_well(ui, well.take(), height);
        ui.add_enabled_ui(ready, |ui| {
            if combo_shown {
                ui.add_space(M.space[3] + 1.0);
                preset_combo(w, ui, acts);
            }
            if shown.iter().any(|s| !*s) || !combo_shown {
                ui.menu_button("···", |ui| {
                    for (i, it) in list.iter().enumerate() {
                        if !shown[i] {
                            let b = egui::Button::new(it.label).selected(it.selected);
                            if ui.add(b).on_hover_text(it.tip).clicked() {
                                acts.push(it.act);
                                ui.close();
                            }
                        }
                    }
                    if !combo_shown {
                        preset_combo(w, ui, acts);
                    }
                })
                .response
                .on_hover_text("More Tools");
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let width = theme::labelled_width(ui, close);
            if theme::solid_button(
                ui,
                Some(Icon::Close),
                Some(close),
                Vec2::new(width, height),
                State::on(false),
            )
            .on_hover_text("Close the MPR window (Ctrl+W)")
            .clicked()
            {
                acts.push(Act::Close);
            }
        });
    });
}

fn preset_combo(w: &MprWindow, ui: &mut Ui, acts: &mut Vec<Act>) {
    // If the window was changed with a right-drag, the name of the old preset is not shown.
    let voi = w.session.as_ref().map(|s| s.requested().voi);
    let current = presets::window(w.preset)
        .filter(|window| {
            voi.is_some_and(|v| {
                let want = window.unwrap_or((w.initial_voi.center, w.initial_voi.width));
                (v.center, v.width) == want
            })
        })
        .map_or_else(|| "Custom".to_string(), |_| presets::name(w.preset));
    egui::ComboBox::from_id_salt("mpr-preset")
        .width(132.0)
        .selected_text(current)
        .show_ui(ui, |ui| {
            ui.set_min_width(160.0);
            for (i, (r, name)) in presets::entries().into_iter().enumerate() {
                if i == PRESETS.len() {
                    ui.separator();
                }
                if ui.selectable_label(r == w.preset, name).clicked() {
                    acts.push(Act::Preset(r));
                }
            }
        });
}

fn status(w: &MprWindow, ui: &mut Ui) {
    let small = |text: String| {
        egui::Label::new(egui::RichText::new(text).size(M.font_small).color(P.muted)).truncate()
    };
    ui.horizontal_centered(|ui| {
        if w.experimental {
            // Permanent warning; visible in all of the preparing, error and ready phases.
            ui.add(egui::Label::new(
                egui::RichText::new(super::IRREGULAR_BANNER)
                    .size(M.font_small)
                    .strong()
                    .color(P.warning),
            ));
        }
        let mut parts = vec![w.label.clone()];
        match &w.phase {
            Phase2::Preparing => parts.push("preparing the volume".into()),
            Phase2::Failed(e) => parts.push(e.clone()),
            Phase2::Ready => {
                if let Some(s) = &w.session {
                    let g = s.geo();
                    if g.is_irregular() {
                        // There is no single slice spacing; the median is for information only.
                        parts.push(format!(
                            "{}×{}×{} · {:.2}×{:.2} mm · varying slice spacing (median {:.2} mm)",
                            g.nx(),
                            g.ny(),
                            g.nz(),
                            g.column_spacing(),
                            g.row_spacing(),
                            g.normal_spacing()
                        ));
                    } else {
                        parts.push(format!(
                            "{}×{}×{} · {:.2}×{:.2}×{:.2} mm",
                            g.nx(),
                            g.ny(),
                            g.nz(),
                            g.column_spacing(),
                            g.row_spacing(),
                            g.normal_spacing()
                        ));
                    }
                    // The window of the published frame (not the requested one).
                    if let Some(f) = &w.shown[s.active()] {
                        let v = f.meta.voi;
                        parts.push(format!("L {:.0} W {:.0}", v.center, v.width));
                    }
                    if w.busy() {
                        parts.push("updating…".into());
                    }
                }
            }
        }
        if let Some((m, at)) = &w.ctl.message
            && let Some(left) = std::time::Duration::from_secs(4).checked_sub(at.elapsed())
        {
            // It must be cleared when the time is up, even without input.
            ui.ctx().request_repaint_after(left);
            parts.push(m.clone());
        }
        ui.add(small(parts.join("    ")));
    });
}

fn central(w: &mut MprWindow, ui: &mut Ui, out: &mut (Layout, Rect), acts: &mut Vec<Act>) {
    let rect = ui.max_rect();
    let area = Rect::new(
        f64::from(rect.min.x),
        f64::from(rect.min.y),
        f64::from(rect.max.x),
        f64::from(rect.max.y),
    );
    let layout = Layout::split(area, w.ctl.maximized, true);
    *out = (layout, area);
    let painter = ui.painter_at(rect);
    match &w.phase {
        Phase2::Preparing => {
            painter.rect_filled(rect, 0.0, Color32::BLACK);
            let progress = w.progress();
            let (done, total) = progress.map_or((0, 0), |p| (p.done, p.total));
            let text = match progress.map(|p| p.phase) {
                Some(Phase::Allocating) => "Reserving memory…".to_string(),
                Some(Phase::Finalizing) => "Finishing the volume…".to_string(),
                Some(Phase::Queued) | None => "Waiting in the queue…".to_string(),
                _ => format!("Preparing the volume: {done}/{total} slices"),
            };
            let c = rect.center();
            painter.text(
                c - Vec2::new(0.0, 28.0),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(16.0),
                P.text,
            );
            let bar = egui::Rect::from_center_size(c, Vec2::new(280.0, 8.0));
            painter.rect_filled(bar, 4.0, P.raised);
            if total > 0 {
                let f = (done as f32 / total as f32).clamp(0.0, 1.0);
                let mut fill = bar;
                fill.set_width(bar.width() * f);
                painter.rect_filled(fill, 4.0, P.active);
            }
            let button =
                egui::Rect::from_center_size(c + Vec2::new(0.0, 36.0), Vec2::new(96.0, 28.0));
            if ui
                .put(button, egui::Button::new("Cancel"))
                .on_hover_text("Cancel the preparation and close the MPR window")
                .clicked()
            {
                acts.push(Act::Close);
            }
            // The progress bar must stay live while preparation is running.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        Phase2::Failed(message) => {
            painter.rect_filled(rect, 0.0, Color32::BLACK);
            let c = rect.center();
            // The reason (in the warning color) and below it the real next step; both fit the area.
            let wrap = (rect.width() - 48.0).clamp(120.0, 560.0);
            let reason = painter.layout(message.clone(), FontId::proportional(15.0), WARN, wrap);
            let step = painter.layout(
                theme::next_step(message).to_string(),
                FontId::proportional(M.font_label),
                P.text_secondary,
                wrap,
            );
            let total = reason.size().y + 8.0 + step.size().y + 16.0 + 28.0;
            let mut y = c.y - total / 2.0;
            let (rw, rh) = (reason.size().x, reason.size().y);
            painter.galley(Pos2::new(c.x - rw / 2.0, y), reason, WARN);
            y += rh + 8.0;
            let (sw, sh) = (step.size().x, step.size().y);
            painter.galley(Pos2::new(c.x - sw / 2.0, y), step, P.text_secondary);
            y += sh + 16.0;
            let button =
                egui::Rect::from_center_size(Pos2::new(c.x, y + 14.0), Vec2::new(150.0, 28.0));
            if ui
                .put(button, egui::Button::new("Back to Main Window"))
                .on_hover_text("Close the MPR Window")
                .clicked()
            {
                acts.push(Act::Close);
            }
        }
        Phase2::Ready => {
            for view in 0..VIEW_COUNT {
                if layout.visible[view] {
                    paint_view(w, ui, &layout, view);
                }
            }
        }
    }
}

fn paint_view(w: &MprWindow, ui: &Ui, layout: &Layout, view: usize) {
    let Some(s) = &w.session else { return };
    let widget = layout.rects[view];
    let painter = ui.painter_at(r(widget));
    let active = s.active() == view;
    let Some(frame) = &w.shown[view] else {
        painter.rect_filled(r(widget), 0.0, Color32::BLACK);
        let (text, color) = match s.view_error(view) {
            Some(e) => (format!("The view could not be computed: {e}"), WARN),
            None => ("Calculating…".to_string(), P.muted),
        };
        painter.text(
            r(widget).center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(14.0),
            color,
        );
        return;
    };
    let color = VIEW_COLORS[view];
    // Only the selected layers go into the PNG export; selection indicators and the slice bar are
    // not drawn.
    let save = w.save.layers.as_ref();
    let layers = save.map(|(l, _)| *l);
    // Title and the active view indicator.
    if layers.is_none_or(|l| l.texts) {
        painter.text(
            p((widget.x0 + 12.0, widget.y0 + 8.0)),
            Align2::LEFT_TOP,
            &frame.meta.title,
            FontId::proportional(12.5),
            if active || save.is_some() {
                P.text
            } else {
                P.muted
            },
        );
    }
    if active && save.is_none() {
        painter.rect_stroke(
            r(widget).shrink(0.75),
            0.0,
            Stroke::new(1.5, color),
            egui::StrokeKind::Inside,
        );
    }
    let area = layout.area(view);
    let Some(map) = Map::new(area, &frame.meta.plane, &s.views[view]) else {
        return;
    };
    // Orientation labels: at the edge midpoints of the visible image area, from the real vectors.
    let [left, right, top, bottom] =
        edge_labels(frame.meta.plane.basis.u, frame.meta.plane.basis.v);
    let c = area.center();
    let font = FontId::proportional(13.0);
    let letters = layers.is_none_or(|l| l.orientation);
    for (text, at, align) in [
        (left, (area.x0 + 6.0, c.1), Align2::LEFT_CENTER),
        (right, (area.x1 - 6.0, c.1), Align2::RIGHT_CENTER),
        (top, (c.0, area.y0 + 4.0), Align2::CENTER_TOP),
        (bottom, (c.0, area.y1 - 4.0), Align2::CENTER_BOTTOM),
    ] {
        if letters {
            painter.text(p(at), align, text, font.clone(), color);
        }
    }
    if let Some((_, identity)) = save {
        let mut y = area.y0 + 24.0;
        if w.experimental {
            // The experimental warning is part of the image in an export; it cannot be turned off.
            let g = painter.layout(
                super::IRREGULAR_BANNER.into(),
                FontId::proportional(12.0),
                P.warning,
                (area.width() - 24.0).max(60.0) as f32,
            );
            let high = f64::from(g.size().y);
            painter.galley(p((widget.x0 + 12.0, y)), g, P.warning);
            y += high + 4.0;
        }
        if !identity.is_empty() {
            painter.text(
                p((widget.x0 + 12.0, y)),
                Align2::LEFT_TOP,
                identity,
                FontId::proportional(12.0),
                P.text,
            );
        }
    }
    // Bottom row: window and physical scale.
    let voi = frame.meta.voi;
    if layers.is_none_or(|l| l.texts) {
        painter.text(
            p((widget.x0 + 12.0, widget.y1 - 8.0)),
            Align2::LEFT_BOTTOM,
            format!(
                "L {:.0} W {:.0}{} · {:.3} mm/px",
                voi.center,
                voi.width,
                if voi.invert { " · inverted" } else { "" },
                map.mm_per_pixel() / if save.is_some() { w.save.scale } else { 1.0 }
            ),
            FontId::proportional(11.5),
            P.muted,
        );
    }
    if let Some(e) = s.view_error(view) {
        painter.text(
            p((area.center().0, area.y0 + 22.0)),
            Align2::CENTER_TOP,
            format!("The view could not be updated; showing the last valid image: {e}"),
            FontId::proportional(12.5),
            Color32::from_rgb(255, 120, 110),
        );
    }
    // Measurements (only those visible in this plane) and the draft.
    let mut labels = Vec::new();
    let measures = layers.is_none_or(|l| l.measures);
    for m in s.measurements.list(view).iter().filter(|_| measures) {
        if m.visible_on(&frame.meta.plane)
            && let Some(at) = paint_measure(&painter, &map, m, false)
        {
            labels.push((at, m, false));
        }
    }
    if let Some((v, m)) = s.measurements.draft()
        && save.is_none()
        && v == view
        && m.visible_on(&frame.meta.plane)
        && let Some(at) = paint_measure(&painter, &map, m, true)
    {
        labels.push((at, m, true));
    }
    // Reference lines, rotation rings and the focus ring.
    if layers.map_or(w.ctl.guides, |l| l.guides) {
        let pivot = map.screen_of(frame.meta.cursor);
        let gs = guides(
            &map,
            view,
            frame.meta.cursor,
            &frame.meta.triad,
            widget,
            layout.rail,
        );
        let hover = w.ctl.hover.filter(|(v, _)| *v == view).map(|(_, h)| h);
        // Width and handle size are preferences (defaults 1.25 and 8); the colors are an anatomical
        // code.
        let style = look();
        let (line, radius) = (style.line_width(), style.handle_radius());
        for g in &gs {
            let col = VIEW_COLORS[g.other];
            painter.line_segment([p(g.p1), p(g.p2)], Stroke::new(line, col));
            for end in [g.p1, g.p2] {
                let hot = hover == Some(lean_mpr::view::Hit::Rotate);
                painter.circle_stroke(
                    p(end),
                    radius,
                    Stroke::new(if hot { line + 0.75 } else { line }, col),
                );
            }
        }
        painter.circle_stroke(p(pivot), radius * 0.75, Stroke::new(line, P.text));
    }
    // Slice bar.
    if layout.rail && save.is_none() {
        let rail = layout.rail_rect(view);
        let rr = r(rail);
        painter.rect_filled(rr, 3.0, P.raised);
        if let Some((fraction, _, _)) = s.rail_at(view, &frame.meta.triad, frame.meta.cursor) {
            let y = rail.y0 + fraction * rail.height();
            let thumb = egui::Rect::from_center_size(
                Pos2::new(rr.center().x, y as f32),
                Vec2::new(rr.width(), 6.0),
            );
            painter.rect_filled(thumb, 3.0, if active { color } else { P.muted });
            // The number is the slice of the PUBLISHED frame: a new number is never shown next to
            // the old image.
            if let Some((n, total)) = frame.meta.source_slice {
                painter.text(
                    Pos2::new(rr.right(), rr.bottom() + 4.0),
                    Align2::RIGHT_TOP,
                    format!("{n}/{total}"),
                    FontId::proportional(11.0),
                    P.muted,
                );
            }
        }
    }
    // On top and outside the slice bar.
    paint_labels(&painter, r(area), &labels);
}

fn paint_measure(
    painter: &egui::Painter,
    map: &Map,
    m: &lean_mpr::measure::Measurement,
    draft: bool,
) -> Option<Pos2> {
    let Hand { color, width, .. } = hand();
    let stroke = Stroke::new(if draft { 1.0 } else { width }, color);
    let to = |v| p(map.screen_of(v));
    let label_at = match m.tool {
        Measure::Distance => {
            let (a, b) = (to(m.a), to(m.b));
            painter.line_segment([a, b], stroke);
            painter.circle_filled(a, width + 1.0, color);
            painter.circle_filled(b, width + 1.0, color);
            Pos2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
        }
        Measure::Area => {
            let pts: Vec<Pos2> = m.points.iter().map(|v| to(*v)).collect();
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(pts.clone(), stroke));
                if !draft || pts.len() > 2 {
                    painter.line_segment(
                        [pts[pts.len() - 1], pts[0]],
                        Stroke::new(1.0, color.gamma_multiply(0.6)),
                    );
                }
            }
            let n = pts.len().max(1) as f32;
            let (sx, sy) = pts.iter().fold((0.0, 0.0), |a, q| (a.0 + q.x, a.1 + q.y));
            Pos2::new(sx / n, sy / n)
        }
        Measure::None => return None,
    };
    Some(label_at + Vec2::new(6.0, -8.0))
}

/// Measurement labels stay inside the pane and do not overlap each other (the same placer as 2D).
fn paint_labels(
    painter: &egui::Painter,
    area: egui::Rect,
    labels: &[(Pos2, &lean_mpr::measure::Measurement, bool)],
) {
    let galleys: Vec<_> = labels
        .iter()
        .map(|(_, m, _)| {
            let text = format!("{:.2} {}", m.value(), m.unit());
            painter.layout_no_wrap(text, FontId::proportional(12.0), Color32::BLACK)
        })
        .collect();
    let asks: Vec<_> = labels
        .iter()
        .zip(&galleys)
        .map(|((at, _, draft), g)| crate::label::Ask {
            anchor: *at,
            size: g.size() + Vec2::new(8.0, 4.0),
            manual: false,
            first: *draft,
        })
        .collect();
    let color = hand().color;
    for (placed, galley) in crate::label::place(&asks, area, &[]).iter().zip(galleys) {
        painter.rect_filled(placed.rect, 3.0, color);
        if placed.full {
            painter.galley(
                placed.rect.min + Vec2::new(4.0, 2.0),
                galley,
                Color32::BLACK,
            );
        }
    }
}

#[allow(dead_code)]
fn _sense() -> Sense {
    Sense::hover()
}
