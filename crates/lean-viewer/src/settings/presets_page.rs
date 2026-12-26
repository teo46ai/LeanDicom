//! Settings: window (W/L) presets. The built-in list is fixed; custom presets are added, taken from
//! the active window, copied, ordered, made favorites and given shortcuts. The bindings hold on to
//! the permanent identity of the preset: they do not shift when the name or the order changes.

use egui::{RichText, Ui};

use super::{Cat, Editor, Form, note, number};
use crate::app::Act;
use crate::commands::{self, Slot};
use crate::presets::{self, PresetRef};
use crate::theme::{M, P};
use crate::ui::PRESETS;

/// Shortcut owner of a preset: the own command of a built-in preset, the identity of a custom one.
fn slot_of(r: PresetRef) -> Option<Slot> {
    match r {
        PresetRef::Builtin(_) => commands::commands()
            .iter()
            .position(|c| c.act == Act::Preset(r))
            .map(Slot::Command),
        PresetRef::User(id) => Some(Slot::Preset(id)),
        PresetRef::Manual => None,
    }
}

pub fn page(e: &mut Editor, ui: &mut Ui) {
    if !e.on(Cat::Presets, "Preset list") && !e.searching() {
        return;
    }
    let title_hit = e.title_hit(Cat::Presets) || !e.searching();
    let row =
        |e: &mut Editor, ui: &mut Ui, r: PresetRef, name: &str, values: Option<(f64, f64)>| {
            if ui
                .selectable_label(e.selected == Some(r), name)
                .on_hover_text("Select: the buttons below apply to this preset")
                .clicked()
            {
                e.selected = Some(r);
            }
            match values {
                Some((l, w)) => {
                    ui.label(number(l));
                    ui.label(number(w));
                }
                None => {
                    ui.label("—");
                    ui.label("—");
                }
            }
            match r {
                PresetRef::Builtin(0) => {
                    ui.label(RichText::new("Automatic (DICOM)").color(P.muted))
                }
                PresetRef::Builtin(_) => ui.label(RichText::new("Built-in").color(P.muted)),
                _ => ui.label(RichText::new("Custom").color(P.accent)),
            };
            let slot = slot_of(r);
            let chord = slot.and_then(|s| e.s().keys.of(s));
            let waiting = slot.is_some() && e.capture == slot;
            ui.label(if waiting {
                RichText::new("Press a key…").color(P.active)
            } else {
                match chord {
                    Some(k) => RichText::new(k.to_string()).monospace(),
                    None => RichText::new("—").color(P.muted),
                }
            });
            let mut favorite = e.s().favorites.contains(&r);
            if ui
                .checkbox(&mut favorite, "")
                .on_hover_text("Favorite: shown at the top of the preset list (in this profile)")
                .changed()
            {
                e.set_favorite(r, favorite);
            }
            ui.end_row();
        };
    super::wide(ui, |ui| {
        egui::Grid::new("presets-table")
            .num_columns(6)
            .striped(true)
            .spacing([M.space[4], M.space[1]])
            .show(ui, |ui| {
                // On a striped row an empty check box must not have the same tone as the
                // background.
                ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0, P.border);
                for h in [
                    "Name",
                    "Level (L)",
                    "Width (W)",
                    "Type",
                    "Shortcut",
                    "Favorite",
                ] {
                    ui.label(RichText::new(h).color(P.muted).size(M.font_label));
                }
                ui.end_row();
                for (i, p) in PRESETS.iter().enumerate() {
                    if !title_hit && !e.hit(p.name) {
                        continue;
                    }
                    row(e, ui, PresetRef::Builtin(i), p.name, p.window);
                }
                let list = e.draft.presets.clone();
                for p in &list {
                    if !title_hit && !e.hit(&p.name) {
                        continue;
                    }
                    row(
                        e,
                        ui,
                        PresetRef::User(p.id),
                        &p.name,
                        Some((p.level, p.width)),
                    );
                }
            });
    });
    ui.add_space(M.space[2]);
    let chosen = e.selected;
    let user = match chosen {
        Some(PresetRef::User(id)) => e.draft.presets.iter().find(|p| p.id == id).cloned(),
        _ => None,
    };
    let none = "Select a preset in the list first";
    let own = "Select a custom preset first (built-in presets are fixed; you can copy one and edit the \
         copy)";
    ui.horizontal_wrapped(|ui| {
        let room = e.draft.presets.len() < presets::MAX_USER;
        if ui.add_enabled(room, egui::Button::new("New")).clicked() {
            e.form = Some(Form {
                id: None,
                name: String::new(),
                level: "40".into(),
                width: "400".into(),
                error: None,
            });
        }
        let from = ui.add_enabled(
            room && e.current.is_some(),
            egui::Button::new("Add from Current Window"),
        );
        let from = if e.current.is_none() {
            from.on_disabled_hover_text("The active pane has no image")
        } else {
            from.on_hover_text("The W/L value of the active pane is taken without rounding")
        };
        if from.clicked() {
            e.begin_from_current();
        }
        if ui
            .add_enabled(room && chosen.is_some(), egui::Button::new("Copy"))
            .on_hover_text("A new custom preset with the values of the selected preset")
            .on_disabled_hover_text(none)
            .clicked()
            && let Some(r) = chosen
            && let Err(why) = e.copy_preset(r)
        {
            e.info = Some(why);
        }
        if ui
            .add_enabled(user.is_some(), egui::Button::new("Edit"))
            .on_disabled_hover_text(own)
            .clicked()
            && let Some(p) = &user
        {
            e.form = Some(Form {
                id: Some(p.id),
                name: p.name.clone(),
                level: number(p.level),
                width: number(p.width),
                error: None,
            });
        }
        for (text, by) in [("Up", -1), ("Down", 1)] {
            if ui
                .add_enabled(user.is_some(), egui::Button::new(text))
                .on_hover_text(
                    "Change the order in the list; shortcut and favorite bindings are \
                                kept",
                )
                .on_disabled_hover_text(own)
                .clicked()
                && let Some(p) = &user
            {
                e.move_preset(p.id, by);
            }
        }
        if ui
            .add_enabled(user.is_some(), egui::Button::new("Delete"))
            .on_disabled_hover_text(own)
            .clicked()
            && let Some(p) = &user
        {
            e.delete(p.id);
        }
    });
    ui.horizontal_wrapped(|ui| {
        let slot = chosen.and_then(slot_of);
        let has = slot.is_some_and(|s| e.s().keys.of(s).is_some());
        let r = ui
            .add_enabled(
                slot.is_some(),
                egui::Button::new("Assign Shortcut").selected(slot.is_some() && e.capture == slot),
            )
            .on_hover_text("Press the button, then press a key (Esc: cancel)")
            .on_disabled_hover_text(none);
        if r.clicked() {
            e.capture = slot;
            e.capture_note = None;
            r.surrender_focus();
        }
        if ui
            .add_enabled(has, egui::Button::new("Remove Shortcut"))
            .clicked()
            && let Some(s) = slot
        {
            e.assign(s, None);
        }
        if let Some(n) = &e.capture_note {
            ui.label(RichText::new(n).color(P.warning));
        }
    });
    form(e, ui);
    note(
        ui,
        "The preset library is shared by all profiles; shortcuts and favorites belong to the \
         profile being edited. Custom presets appear in the preset list of the main window and of \
         MPR. Values are stored as entered, without rounding; a comma or a point can be used for \
         decimals. Deleting and editing stay in the draft until you save. A pane that uses a \
         deleted preset keeps its numeric W/L and becomes \"Custom\"; its shortcut and favorite \
         are removed from all profiles.",
    );
}

fn form(e: &mut Editor, ui: &mut Ui) {
    let Some(f) = e.form.as_mut() else { return };
    let mut done = None;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(if f.id.is_some() {
            "Edit Preset"
        } else {
            "New Preset"
        });
        super::wide(ui, |ui| {
            egui::Grid::new("preset-form")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut f.name).desired_width(200.0));
                    ui.end_row();
                    ui.label("Level (L)");
                    ui.add(egui::TextEdit::singleline(&mut f.level).desired_width(100.0));
                    ui.end_row();
                    ui.label("Width (W)");
                    ui.add(egui::TextEdit::singleline(&mut f.width).desired_width(100.0));
                    ui.end_row();
                });
        });
        if let Some(err) = &f.error {
            ui.label(RichText::new(err).color(P.danger));
        }
        ui.horizontal(|ui| {
            if ui.button("OK").clicked() {
                done = Some(true);
            }
            if ui.button("Cancel").on_hover_text("Esc").clicked() {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            let _ = e.confirm_form();
        }
        Some(false) => e.form = None,
        None => {}
    }
}
