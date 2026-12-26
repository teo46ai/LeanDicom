//! Settings: keyboard shortcuts. Commands are divided into sections; the user's window presets take
//! keys in the same table. A conflict is shown on a single row and resolved directly.

use egui::{RichText, Ui};

use super::{Cat, Editor, note};
use crate::commands::{self, GROUPS, Slot, group_of};
use crate::theme::{self, M, P};

/// Position of the window presets section in `GROUPS` (user presets are added here).
const PRESET_GROUP: usize = 5;

pub fn page(e: &mut Editor, ui: &mut Ui) {
    if !e.on(Cat::Keys, "Shortcut table") && !e.searching() {
        return;
    }
    let list = commands::commands();
    // Every conflict is a single row: the key, the two owners (clicking one goes to its row in the
    // table) and a direct resolution. There is no need to scan the long list by hand.
    let conflicts = e.s().keys.conflicts();
    let clashing: Vec<Slot> = conflicts.iter().flat_map(|c| [c.0, c.1]).collect();
    for (a, b, k) in conflicts {
        egui::Frame::new()
            .fill(theme::mix(P.surface, P.danger, 0.12))
            .stroke(egui::Stroke::new(
                1.0,
                theme::mix(P.surface, P.danger, 0.55),
            ))
            .corner_radius(M.radius_md)
            .inner_margin(M.space[2])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = M.space[2];
                    ui.label(RichText::new(format!("! {k} is assigned twice:")).color(P.text));
                    for slot in [a, b] {
                        if ui
                            .link(e.slot_name(slot))
                            .on_hover_text("Show the row in the table")
                            .clicked()
                        {
                            e.jump = Some(slot);
                            (e.key_group, e.key_changed) = (None, false);
                        }
                    }
                    for slot in [a, b] {
                        if ui
                            .button(format!("Remove the shortcut of “{}”", e.slot_name(slot)))
                            .clicked()
                        {
                            e.assign(slot, None);
                        }
                    }
                });
            });
        ui.add_space(M.space[1]);
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Command group")
                .size(M.font_small)
                .color(P.muted),
        );
        egui::ComboBox::from_id_salt("key-group")
            .width(210.0)
            .selected_text(e.key_group.map_or("All", |g| GROUPS[g]))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut e.key_group, None, "All");
                for (i, g) in GROUPS.iter().enumerate() {
                    ui.selectable_value(&mut e.key_group, Some(i), *g);
                }
            });
        ui.checkbox(&mut e.key_changed, "Changed only");
        if ui
            .button("Reset All Shortcuts to Defaults")
            .on_hover_text("Command keys; preset keys that do not conflict are kept")
            .clicked()
        {
            e.s_mut().keys.reset_commands();
            e.capture = None;
        }
    });
    if let Some(n) = &e.capture_note {
        ui.label(RichText::new(n).color(P.warning));
    }
    let title_hit = e.title_hit(Cat::Keys) || !e.searching();
    // Rows: commands in section order, user presets at the end of "Window Presets".
    let mut rows: Vec<(usize, Slot, String, Option<crate::commands::Chord>)> = list
        .iter()
        .enumerate()
        .map(|(i, c)| (group_of(c.id), Slot::Command(i), c.name.clone(), c.default))
        .collect();
    rows.extend(e.draft.presets.iter().map(|p| {
        (
            PRESET_GROUP,
            Slot::Preset(p.id),
            format!("Preset: {} (custom)", p.name),
            None,
        )
    }));
    rows.sort_by_key(|r| r.0);
    let mut shown = 0;
    // In a narrow window the default key column moves into the button's tooltip: "Assign" always
    // stays visible.
    let full = ui.available_width() >= 620.0;
    super::wide(ui, |ui| {
        egui::Grid::new("keys-table")
            .num_columns(if full { 4 } else { 3 })
            .striped(true)
            .spacing([M.space[3], M.space[1]])
            .show(ui, |ui| {
                for h in ["Command", "Key", "Default", ""] {
                    if h == "Default" && !full {
                        continue;
                    }
                    ui.label(RichText::new(h).color(P.muted).size(M.font_label));
                }
                ui.end_row();
                let mut group = usize::MAX;
                for (g, slot, name, default) in &rows {
                    let chord = e.s().keys.of(*slot);
                    let text = chord.map(|k| k.to_string()).unwrap_or_default();
                    let jumping = e.jump == Some(*slot);
                    if !jumping {
                        if e.key_group.is_some_and(|x| x != *g)
                            || (e.key_changed && chord == *default)
                        {
                            continue;
                        }
                        if !title_hit
                            && !e.hit(name)
                            && !e.hit(GROUPS[*g])
                            && !(e.hit(&text) && !text.is_empty())
                        {
                            continue;
                        }
                    }
                    if *g != group {
                        group = *g;
                        ui.label(RichText::new(GROUPS[*g]).size(M.font_label).color(P.accent));
                        ui.end_row();
                    }
                    shown += 1;
                    let clash = clashing.contains(slot);
                    let label = ui.label(if clash {
                        // On a striped row the danger red does not reach 4.5:1: a mark + the
                        // warning color.
                        RichText::new(format!("! {name}")).color(P.warning)
                    } else {
                        RichText::new(name)
                    });
                    if jumping {
                        label.scroll_to_me(Some(egui::Align::Center));
                        e.jump = None;
                    }
                    let waiting = e.capture == Some(*slot);
                    let key = if waiting {
                        RichText::new("Press a key… (Esc: cancel)").color(P.active)
                    } else if text.is_empty() {
                        RichText::new("—").color(P.muted)
                    } else if clash {
                        RichText::new(&text).monospace().color(P.warning)
                    } else if chord != *default {
                        RichText::new(&text).monospace().color(P.text)
                    } else {
                        RichText::new(&text).monospace().color(P.text_secondary)
                    };
                    ui.label(key);
                    let own = default.map_or("—".to_string(), |k| k.to_string());
                    if full {
                        ui.label(
                            RichText::new(&own)
                                .monospace()
                                .size(M.font_small)
                                .color(P.muted),
                        );
                    }
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::Button::new("Assign").selected(waiting));
                        if r.clicked() {
                            e.capture = Some(*slot);
                            e.capture_note = None;
                            // Space / Enter must not trigger the focused button again.
                            r.surrender_focus();
                        }
                        if ui
                            .add_enabled(chord.is_some(), egui::Button::new("Clear"))
                            .clicked()
                        {
                            e.assign(*slot, None);
                        }
                        if ui
                            .add_enabled(chord != *default, egui::Button::new("Default"))
                            .on_hover_text(format!("Default key: {own}"))
                            .on_disabled_hover_text(format!("Default key: {own}"))
                            .clicked()
                        {
                            e.assign(*slot, *default);
                        }
                    });
                    ui.end_row();
                }
            });
    });
    if shown == 0 {
        note(ui, "No command matches this filter.");
    }
    ui.add_space(M.space[2]);
    note(
        ui,
        "Fixed keys cannot be assigned: Esc (cancel / close), Enter (finish polygon), Up / Down \
         (slice), Tab (synchronized scrolling), Ctrl+Tab (patient tab). The shortcuts of hidden \
         toolbar buttons keep working. Letter keys match the letter that is typed, also on a \
         Turkish Q keyboard.",
    );
    egui::CollapsingHeader::new("Keys of the MPR and 3D / MIP / MinIP windows (fixed)")
        .id_salt("fixed-window-keys")
        .show(ui, |ui| {
            note(
                ui,
                "These windows work in their own scope: the same key can be assigned to another \
                 command in the main window, and it does not count as a conflict.",
            );
            super::wide(ui, |ui| {
                egui::Grid::new("fixed-keys")
                    .num_columns(2)
                    .striped(true)
                    .spacing([M.space[4], M.space[1]])
                    .show(ui, |ui| {
                        for (keys, what) in [
                            ("MPR  S / M / A", "Cursor · distance · area"),
                            (
                                "MPR  L / F / R / I",
                                "Guide lines · fit · reset window · invert",
                            ),
                            (
                                "MPR  Delete / Esc",
                                "Delete measurements · cancel the operation in \
                                               progress",
                            ),
                            ("3D  Arrows", "Rotate the camera (fine steps with Ctrl)"),
                            ("3D  + / -", "Zoom in / out"),
                            ("3D  1 - 4", "Surface: skin, bone, airways, soft tissue"),
                            ("3D  R / Esc", "Reset view · cancel the gesture in progress"),
                            ("MIP  Arrows", "Previous / next slice"),
                            ("MIP  PageUp / PageDown", "Skip ten slices"),
                            ("MIP  Home / End", "First / last slice"),
                        ] {
                            ui.label(RichText::new(keys).monospace());
                            ui.label(what);
                            ui.end_row();
                        }
                    });
            });
        });
}
