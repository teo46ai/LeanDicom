//! Settings: workspace profiles. A profile is a named set of appearance and interaction
//! preferences; it carries no patient, study, path or measurement result.

use egui::{RichText, Ui};

use super::{Cat, Editor, note};
use crate::prefs::{self, Settings};
use crate::theme::{self, M, P};

pub fn page(e: &mut Editor, ui: &mut Ui) {
    if !e.on(Cat::Profiles, "Profiles") && !e.searching() {
        return;
    }
    let title_hit = e.title_hit(Cat::Profiles) || !e.searching();
    let list: Vec<(u32, String)> = e
        .draft
        .profiles
        .iter()
        .map(|p| (p.id, p.name.clone()))
        .collect();
    super::wide(ui, |ui| {
        egui::Grid::new("profiles-table")
            .num_columns(3)
            .striped(true)
            .spacing([M.space[4], M.space[1]])
            .show(ui, |ui| {
                for h in ["Profile", "State", ""] {
                    ui.label(RichText::new(h).color(P.muted).size(M.font_label));
                }
                ui.end_row();
                for (id, name) in &list {
                    if !title_hit && !e.hit(name) {
                        continue;
                    }
                    let editing = e.profile == *id;
                    if ui
                        .selectable_label(editing, name)
                        .on_hover_text("Edit and preview this profile")
                        .clicked()
                    {
                        e.edit_profile(*id);
                    }
                    let mut tags = Vec::new();
                    if editing {
                        tags.push("editing");
                    }
                    if e.draft.default_profile == *id {
                        tags.push("start-up profile");
                    }
                    if !e.baseline.has(*id) {
                        tags.push("yeni");
                    } else if e.baseline.profile(*id).s != e.draft.profile(*id).s
                        || e.baseline.profile(*id).name != *name
                    {
                        tags.push("changed");
                    }
                    ui.label(
                        RichText::new(tags.join(" · "))
                            .size(M.font_small)
                            .color(P.text_secondary),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                e.draft.default_profile != *id,
                                egui::Button::new("Make Start-up Profile"),
                            )
                            .on_hover_text("The application starts with this profile")
                            .clicked()
                        {
                            e.draft.default_profile = *id;
                        }
                    });
                    ui.end_row();
                }
            });
    });
    ui.add_space(M.space[2]);
    let id = e.profile;
    let room = e.draft.profiles.len() < prefs::MAX_PROFILES;
    let full = format!("At most {} profiles can be kept", prefs::MAX_PROFILES);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(room, egui::Button::new("New Profile…"))
            .on_hover_text("An empty profile with the built-in defaults")
            .on_disabled_hover_text(&full)
            .clicked()
        {
            e.begin_profile(None);
        }
        if ui
            .add_enabled(room, egui::Button::new("Copy…"))
            .on_hover_text("A new profile with all settings of the profile being edited")
            .on_disabled_hover_text(&full)
            .clicked()
        {
            e.begin_profile(Some(id));
        }
        if ui.button("Rename…").clicked() {
            e.begin_rename(id);
        }
        if ui
            .button("Reset Profile to Defaults")
            .on_hover_text(
                "All settings of the profile being edited return to the built-in \
                            defaults (in the draft)",
            )
            .clicked()
        {
            e.draft.profile_mut(id).s = Settings::default();
            e.tool_pick = None;
            e.capture = None;
        }
        if ui
            .add_enabled(
                e.draft.profiles.len() > 1,
                egui::Button::new("Delete Profile…"),
            )
            .on_disabled_hover_text("The last profile cannot be deleted")
            .clicked()
        {
            e.confirm_delete = Some(id);
        }
    });
    if let Some(target) = e.confirm_delete {
        let name = e.draft.profile(target).name.clone();
        egui::Frame::new()
            .fill(theme::mix(P.surface, P.warning, 0.10))
            .corner_radius(M.radius_md)
            .inner_margin(M.space[2])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "Delete the profile “{name}”? Until you save, Cancel brings it back."
                    ));
                    let tips = (
                        "Delete the profile from the draft",
                        "Keep the profile (Esc)",
                    );
                    match theme::yes_no(ui, "profil-sil", tips) {
                        Some(true) => {
                            if let Err(why) = e.delete_profile(target) {
                                e.info = Some(why);
                                e.confirm_delete = None;
                            }
                        }
                        Some(false) => e.confirm_delete = None,
                        None => {}
                    }
                });
            });
    }
    form(e, ui);
    ui.add_space(M.space[2]);
    ui.label(RichText::new("What a profile covers").color(P.text));
    note(
        ui,
        "Theme and scale, toolbar layout, mouse assignments and sensitivities, keyboard \
         shortcuts, favorite window presets and preset keys, measurement appearance, overlay \
         text, series panel width, default screen layout, cine speed, MPR line appearance and the \
         3D start-up surface.",
    );
    ui.label(RichText::new("Shared by all profiles").color(P.text));
    note(
        ui,
        "The window preset library, the plane card order and the memory upper limit. Graphics \
         card and cache budgets are set automatically from the hardware.",
    );
    ui.label(RichText::new("Switching").color(P.text));
    note(
        ui,
        "With more than one profile, the profile name appears at the right of the status bar; \
         switch there or with the “Next Workspace Profile” command (a shortcut can be assigned). \
         Switching does not change the open patient, the selected series, the slice, the window \
         value, the zoom or the measurements, and it writes nothing to the file. The application \
         always starts with the start-up profile. This version does not switch profiles \
         automatically by study type.",
    );
    note(
        ui,
        "Profiles store no patient information, DICOM content, UIDs, folder paths, last opened \
         patient, measurement results or work history. Profile names are written to the settings \
         file; do not put patient information in a name.",
    );
}

fn form(e: &mut Editor, ui: &mut Ui) {
    let Some(f) = e.profile_form.as_mut() else {
        return;
    };
    let mut done = None;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(match (f.rename, f.copy_of) {
            (Some(_), _) => "Rename Profile",
            (None, Some(_)) => "Copy Profile",
            (None, None) => "New Profile",
        });
        ui.horizontal(|ui| {
            ui.label("Name");
            let r = ui.add(
                egui::TextEdit::singleline(&mut f.name)
                    .desired_width(220.0)
                    .char_limit(prefs::MAX_PROFILE_NAME),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                done = Some(true);
            }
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
            let _ = e.confirm_profile();
        }
        Some(false) => e.profile_form = None,
        None => {}
    }
}
