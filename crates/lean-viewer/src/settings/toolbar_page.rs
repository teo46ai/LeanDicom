//! Settings: the toolbar editor. The bar itself is previewed live behind the window; here items are
//! moved by dragging or with the buttons, hidden, and divided into groups.

use egui::{RichText, Sense, Stroke, Ui, Vec2};

use super::{Cat, Editor, mark, note, title};
use crate::theme::{self, M, P};
use crate::toolbar::{self, Layout, SEP};

/// The box of an item in the editor: an icon or a short name.
fn chip(ui: &mut Ui, slot: &str, selected: bool, dragged: bool) -> egui::Response {
    let separator = slot == SEP;
    let size = if separator {
        Vec2::new(14.0, 30.0)
    } else {
        Vec2::splat(30.0)
    };
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter();
    let fill = if selected {
        theme::selected_fill()
    } else if response.hovered() {
        P.raised_hover
    } else {
        P.raised
    };
    if separator {
        painter.vline(
            rect.center().x,
            rect.shrink2(Vec2::new(0.0, 4.0)).y_range(),
            Stroke::new(
                if selected { 2.0 } else { 1.0 },
                if selected { P.accent } else { P.border },
            ),
        );
    } else {
        painter.rect(
            rect,
            M.radius_sm,
            fill,
            Stroke::new(1.0, if selected { P.accent } else { P.border_subtle }),
            egui::StrokeKind::Inside,
        );
        let color = if dragged { P.disabled } else { P.text };
        match crate::ui::tool_glyph(slot) {
            Some(g) => crate::icons::paint(painter, rect, g, M.icon, color),
            None => {
                // Tools without an icon (preset list, cine speed) are drawn with a short name.
                let text = match slot {
                    "preset" => "W/L",
                    "speed" => "fps",
                    _ => "?",
                };
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    text,
                    egui::FontId::proportional(M.font_small),
                    color,
                );
            }
        }
    }
    response
}

fn name_of(slot: &str) -> &'static str {
    if slot == SEP {
        "Group separator"
    } else {
        toolbar::find(slot).map_or("", |t| t.name)
    }
}

pub fn page(e: &mut Editor, ui: &mut Ui) {
    if !e.on(Cat::Toolbar, "Toolbar layout") && !e.searching() {
        return;
    }
    if title(ui, "Toolbar layout", mark!(e, toolbar)) {
        e.s_mut().toolbar = Layout::default();
        e.tool_pick = None;
    }
    note(
        ui,
        "Drag and drop an item, or select it and use the buttons. The toolbar behind shows the \
         change at once; Cancel returns to the old layout.",
    );
    let slots: Vec<&'static str> = e.s().toolbar.slots().to_vec();
    if e.tool_pick.is_some_and(|i| i >= slots.len()) {
        e.tool_pick = None;
    }
    let pointer = ui.ctx().pointer_interact_pos();
    let mut rects = Vec::with_capacity(slots.len());
    let mut dropped = false;
    egui::Frame::new()
        .fill(P.bg)
        .stroke(Stroke::new(1.0, P.border_subtle))
        .corner_radius(M.radius_md)
        .inner_margin(M.space[2])
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(3.0, 4.0);
                for (i, slot) in slots.iter().enumerate() {
                    let r = chip(ui, slot, e.tool_pick == Some(i), e.tool_drag == Some(i));
                    rects.push(r.rect);
                    if r.clicked() {
                        e.tool_pick = Some(i);
                    }
                    if r.drag_started() {
                        e.tool_drag = Some(i);
                        e.tool_pick = Some(i);
                    }
                    if r.drag_stopped() {
                        dropped = true;
                    }
                    r.on_hover_text(name_of(slot));
                }
            });
        });
    // While dragging, the drop position is marked; on release the item moves there.
    if let (Some(from), Some(at)) = (e.tool_drag, pointer) {
        let target = rects
            .iter()
            .position(|r| r.expand(2.0).contains(at))
            .map(|i| if at.x > rects[i].center().x { i + 1 } else { i });
        if let Some(to) = target {
            let (x, y) = if to < rects.len() {
                (rects[to].left() - 1.5, rects[to].y_range())
            } else {
                (rects[to - 1].right() + 1.5, rects[to - 1].y_range())
            };
            ui.painter().vline(x, y, Stroke::new(2.0, P.active));
        }
        if dropped {
            if let Some(to) = target {
                let moved = slots[from];
                e.s_mut().toolbar.place(from, to);
                e.tool_pick = (moved != SEP)
                    .then(|| e.s().toolbar.slots().iter().position(|s| *s == moved))
                    .flatten();
            }
            e.tool_drag = None;
        }
    } else if dropped || !ui.input(|i| i.pointer.any_down()) {
        e.tool_drag = None;
    }
    ui.add_space(M.space[2]);
    let picked = e.tool_pick.and_then(|i| slots.get(i).map(|s| (i, *s)));
    ui.horizontal_wrapped(|ui| {
        let label = match picked {
            Some((_, slot)) => format!("Selected: {}", name_of(slot)),
            None => "Select an item".to_string(),
        };
        ui.label(RichText::new(label).color(P.text_secondary));
    });
    ui.horizontal_wrapped(|ui| {
        let some = picked.is_some();
        for (text, by) in [("Move Left", -1), ("Move Right", 1)] {
            if ui.add_enabled(some, egui::Button::new(text)).clicked()
                && let Some((i, _)) = picked
            {
                e.tool_pick = Some(e.s_mut().toolbar.nudge(i, by));
            }
        }
        if ui
            .add_enabled(
                picked.is_some_and(|(i, s)| i > 0 && s != SEP),
                egui::Button::new("Add Separator Before"),
            )
            .on_hover_text("Starts a new group at the selected tool")
            .clicked()
            && let Some((i, slot)) = picked
        {
            e.s_mut().toolbar.split(i);
            e.tool_pick = e.s().toolbar.slots().iter().position(|s| *s == slot);
        }
        let locked = picked.is_some_and(|(_, s)| toolbar::find(s).is_some_and(|t| t.locked));
        let hide = ui
            .add_enabled(
                some && !locked,
                egui::Button::new(match picked {
                    Some((_, SEP)) => "Remove Separator",
                    _ => "Hide from Toolbar",
                }),
            )
            .on_disabled_hover_text(if locked {
                "The Settings button cannot be hidden, so that access to the settings is never lost"
            } else {
                "Select an item first"
            });
        if hide.clicked()
            && let Some((i, _)) = picked
        {
            e.s_mut().toolbar.remove(i);
            e.tool_pick = None;
        }
    });
    let hidden: Vec<&'static str> = e.s().toolbar.hidden().iter().map(|t| t.id).collect();
    ui.add_space(M.space[2]);
    ui.label(RichText::new("Tools not on the toolbar").color(P.text));
    if hidden.is_empty() {
        note(ui, "All tools are on the toolbar.");
    } else {
        ui.horizontal_wrapped(|ui| {
            for id in &hidden {
                if ui
                    .button(format!("+ {}", name_of(id)))
                    .on_hover_text("Add to the end of the toolbar")
                    .clicked()
                {
                    e.s_mut().toolbar.set_shown(id, true);
                    e.tool_pick = e.s().toolbar.slots().iter().position(|s| s == id);
                }
            }
        });
    }
    ui.add_space(M.space[2]);
    note(
        ui,
        "The command and shortcut of a hidden tool keep working; the tool is also listed under \
         “Hidden Tools” in the “···” menu at the end of the toolbar. The Settings button cannot \
         be hidden. The PNG and DICOM buttons are moved and hidden as one group. When the window \
         gets narrow, tools that do not fit still move to the “···” menu. The right-button \
         assignment and the triangle mark in the corner work independently of the layout.",
    );
}
