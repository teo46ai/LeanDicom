//! Import and export of the settings.
//!
//! The exported file has the same line format as the settings file (`prefs::render_as`):
//! preferences, profile names and preset names only. No patient information, UID, folder history or
//! image data is written; the format has no field for them. The file cannot carry a command, a
//! script or a reference to an external source: every line is a bounded `key=value` pair.
//!
//! Import reads within limits (size, lines, line length), validates the version and the range of
//! every field, previews the result and takes it into the draft only when the user confirms. The
//! draft is previewed live; Save makes it permanent (the existing file is backed up first) and
//! Cancel undoes it completely. A corrupt or truncated file changes no setting. An existing file is
//! never overwritten.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use egui::{RichText, Ui};

use super::{Cat, Editor, note};
use crate::app::Act;
use crate::prefs::{self, Prefs, Status};
use crate::shell::Pick;
use crate::theme::{self, M, P};

/// Name of the exported file; if the name exists, `-2`, `-3`… is appended.
pub const EXPORT_NAME: &str = "LeanDicom-settings";
/// The name earlier versions gave their exports. Such files are still listed for import.
const OLD_EXPORT_NAME: &str = "LeanDicom-RS-ayarlar";
const HEADER: &str = "# LeanDicom settings export";
/// The most entries scanned in a folder and the most candidates listed.
const MAX_ENTRIES: usize = 4000;
const MAX_CANDIDATES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Export,
    Import,
}

/// A file that was read and validated but not yet taken into the draft.
pub struct Import {
    pub name: String,
    pub prefs: Prefs,
    /// Descriptions of the fields that were ignored or returned to their defaults.
    pub notes: Vec<String>,
    pub version: u32,
    /// Earlier versions: there is no end marker, so it cannot be told whether the file is
    /// incomplete.
    pub unmarked: bool,
}

/// The settings files in a folder.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub names: Vec<String>,
    /// The explanation given to the user if the list or the scan hit a limit.
    pub more: Option<String>,
}

#[derive(Default)]
pub struct State {
    /// The open folder picker and its purpose.
    pub picking: Option<(Mode, Receiver<Pick>)>,
    /// Result of the last operation: `(succeeded, message)`.
    pub message: Option<(bool, String)>,
    /// The folder selected for import and the names of the candidate files in it.
    pub folder: Option<PathBuf>,
    pub candidates: Vec<String>,
    /// The explanation if the list hit a limit.
    pub more: Option<String>,
    pub preview: Option<Import>,
}

fn io_text(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "access denied".into(),
        std::io::ErrorKind::NotFound => "not found".into(),
        _ => e.to_string(),
    }
}

/// Writes the settings to the folder as a new file; an existing file is not overwritten. Returns
/// the path written.
pub fn export(dir: &Path, prefs: &Prefs) -> Result<PathBuf, String> {
    let text = prefs::render_as(prefs, HEADER);
    let mut last = None;
    for n in 1..=99 {
        let name = if n == 1 {
            format!("{EXPORT_NAME}.txt")
        } else {
            format!("{EXPORT_NAME}-{n}.txt")
        };
        let path = dir.join(name);
        let made = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path);
        match made {
            Ok(mut f) => {
                return match f.write_all(text.as_bytes()).and_then(|_| f.sync_all()) {
                    Ok(()) => Ok(path),
                    Err(e) => {
                        drop(f);
                        // No truncated file is left behind; only the file created by this attempt
                        // is deleted.
                        let _ = fs::remove_file(&path);
                        Err(format!("The file could not be written: {}", io_text(&e)))
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                last = Some(e);
                break;
            }
        }
    }
    Err(match last {
        Some(e) => format!("The file could not be created: {}", io_text(&e)),
        None => "There are too many export files in this folder; choose another folder.".into(),
    })
}

/// The importable file names in a folder (subfolders are not entered; the scan is bounded).
pub fn candidates(dir: &Path) -> Result<Found, String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("The folder could not be read: {}", io_text(&e)))?;
    let mut seen = 0;
    let mut out: Vec<String> = entries
        .take(MAX_ENTRIES + 1)
        .inspect(|_| seen += 1)
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| {
            let lower = n.to_lowercase();
            lower == prefs::FILE_NAME
                || ([EXPORT_NAME, OLD_EXPORT_NAME]
                    .iter()
                    .any(|name| lower.starts_with(&name.to_lowercase()))
                    && lower.ends_with(".txt"))
        })
        .collect();
    out.sort();
    let more = if seen > MAX_ENTRIES {
        Some(format!(
            "The folder has more than {MAX_ENTRIES} items; not all of them were checked. Put the \
             file in a folder of its own."
        ))
    } else if out.len() > MAX_CANDIDATES {
        Some(format!(
            "There are {} settings files; the first {MAX_CANDIDATES} by name are shown.",
            out.len()
        ))
    } else {
        None
    };
    out.truncate(MAX_CANDIDATES);
    Ok(Found { names: out, more })
}

/// Reads the file within the limits and validates it. An error changes no setting; the message
/// states the reason.
pub fn read(path: &Path) -> Result<Import, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = fs::File::open(path)
        .map_err(|e| format!("The file could not be opened: {}", io_text(&e)))?;
    let mut bytes = Vec::new();
    file.take(prefs::MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("The file could not be read: {}", io_text(&e)))?;
    if bytes.len() as u64 > prefs::MAX_BYTES {
        return Err(format!(
            "The file is too large (limit {} KiB); it is not a settings file.",
            prefs::MAX_BYTES / 1024
        ));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "The file is not text (UTF-8); it is not a settings file.".to_string())?;
    let ending = prefs::ending(text);
    if let prefs::Ending::Cut { profiles, found } = ending {
        return Err(format!(
            "The file is truncated ({found} of {profiles} profiles are present); it is not \
             imported. Copy or export the file again."
        ));
    }
    match prefs::parse_versioned(text) {
        Ok((prefs, notes, version)) => Ok(Import {
            name,
            prefs,
            notes,
            version,
            unmarked: ending == prefs::Ending::Unmarked,
        }),
        Err(Status::Future(v)) => Err(format!(
            "The file is from a newer version (format {v}); this version reads only format {} and \
             earlier.",
            prefs::FORMAT
        )),
        Err(Status::Corrupt(why)) => Err(format!("The file is not a valid settings file: {why}.")),
        Err(other) => Err(other
            .message()
            .unwrap_or_else(|| "The file could not be read.".into())),
    }
}

impl Editor {
    /// Polls the picker result without waiting. `true`: the state changed (a redraw is needed).
    pub fn poll_transfer(&mut self) -> bool {
        let Some((mode, rx)) = &self.transfer.picking else {
            return false;
        };
        let mode = *mode;
        let pick = match rx.try_recv() {
            Ok(p) => p,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                Pick::Failed("The folder picker closed unexpectedly.".into())
            }
        };
        self.transfer.picking = None;
        match pick {
            Pick::Cancelled => {}
            Pick::Failed(why) => self.transfer.message = Some((false, why)),
            Pick::Chosen(dir) => match mode {
                Mode::Export => self.export_to(Path::new(&dir)),
                Mode::Import => self.list_imports(PathBuf::from(dir)),
            },
        }
        true
    }

    /// Writes the settings in the draft to the folder (validation is the same as for Save).
    pub fn export_to(&mut self, dir: &Path) {
        self.transfer.message = Some(match self.check().and_then(|_| export(dir, &self.draft)) {
            Ok(path) => (true, format!("Exported: {}", path.display())),
            Err(why) => (false, why),
        });
    }

    /// An import folder was selected: the candidates are listed; a single candidate is previewed at
    /// once.
    pub fn list_imports(&mut self, dir: PathBuf) {
        // The list of the previous folder never stands in for the new selection.
        self.transfer.preview = None;
        self.transfer.candidates.clear();
        self.transfer.folder = None;
        self.transfer.more = None;
        self.transfer.message = None;
        match candidates(&dir) {
            Ok(found) if found.names.is_empty() => {
                let more = found.more.map(|m| format!(" {m}")).unwrap_or_default();
                self.transfer.message = Some((
                    false,
                    format!(
                        "No settings file was found in this folder (names searched: \
                         {EXPORT_NAME}*.txt or {}).{more}",
                        prefs::FILE_NAME
                    ),
                ));
            }
            Ok(found) => {
                let only = (found.names.len() == 1).then(|| found.names[0].clone());
                self.transfer.candidates = found.names;
                self.transfer.more = found.more;
                self.transfer.folder = Some(dir);
                if let Some(name) = only {
                    self.preview_import(&name);
                }
            }
            Err(why) => self.transfer.message = Some((false, why)),
        }
    }

    /// Reads the candidate and takes it into the preview; an error does not change the settings.
    pub fn preview_import(&mut self, name: &str) {
        let Some(dir) = &self.transfer.folder else {
            return;
        };
        // Only a listed name: a name that carries a path component is not accepted.
        if !self.transfer.candidates.iter().any(|c| c == name) {
            return;
        }
        match read(&dir.join(name)) {
            Ok(import) => {
                self.transfer.message = None;
                self.transfer.preview = Some(import);
            }
            Err(why) => {
                self.transfer.preview = None;
                self.transfer.message = Some((false, format!("“{name}”: {why}")));
            }
        }
    }

    /// Takes the previewed file into the draft. Nothing is written to the file until Save; Cancel
    /// undoes it.
    pub fn take_import(&mut self) {
        let Some(import) = self.transfer.preview.take() else {
            return;
        };
        self.draft = import.prefs;
        self.profile = self.draft.default_profile;
        self.imported = true;
        self.form = None;
        self.profile_form = None;
        self.capture = None;
        self.selected = None;
        self.tool_pick = None;
        self.transfer.candidates.clear();
        self.transfer.more = None;
        self.transfer.folder = None;
        self.transfer.message = Some((
            true,
            format!(
                "“{}” was taken into the draft and is being previewed. Save makes it permanent \
                 (the current settings file is backed up first); Cancel undoes everything.",
                import.name
            ),
        ));
    }
}

pub fn page(e: &mut Editor, ui: &mut Ui, acts: &mut Vec<Act>) {
    let busy = e.transfer.picking.is_some();
    if e.on(Cat::Transfer, "Export") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Export").color(P.text));
        let blocked = e.check().err();
        let r = ui
            .add_enabled(
                !busy && blocked.is_none(),
                egui::Button::new("Choose Folder and Export…"),
            )
            .on_hover_text(format!(
                "{EXPORT_NAME}.txt is written to the selected folder; if the name exists it is \
                 numbered, and no file is overwritten"
            ));
        let r = match &blocked {
            Some(why) => r.on_disabled_hover_text(why),
            None => r,
        };
        if r.clicked() {
            acts.push(Act::TransferPick(Mode::Export));
        }
        note(
            ui,
            "The settings shown in this window right now (including unsaved changes) are written: \
             all profiles, shortcuts, toolbar layouts and custom window presets.",
        );
        ui.label(
            RichText::new(
                "Check before sharing: the file contains profile and preset names as you typed \
                 them (including any personal or institution name you used). No patient \
                 information, UID, folder history or image data is written.",
            )
            .size(M.font_small)
            .color(P.text_secondary),
        );
    }
    if e.on(Cat::Transfer, "Import") {
        ui.add_space(M.space[3]);
        ui.label(RichText::new("Import").color(P.text));
        if ui
            .add_enabled(!busy, egui::Button::new("Choose Folder…"))
            .on_hover_text(
                "The settings files in the folder are listed; nothing is applied automatically",
            )
            .clicked()
        {
            acts.push(Act::TransferPick(Mode::Import));
        }
        if e.transfer.candidates.len() > 1 {
            ui.label("Files found:");
            let list = e.transfer.candidates.clone();
            let chosen = e.transfer.preview.as_ref().map(|p| p.name.clone());
            ui.horizontal_wrapped(|ui| {
                for name in &list {
                    if ui
                        .add(egui::Button::new(name).selected(chosen.as_ref() == Some(name)))
                        .clicked()
                    {
                        e.preview_import(name);
                    }
                }
            });
        }
        if let Some(more) = &e.transfer.more {
            note(ui, more);
        }
        let mut take = false;
        let mut drop_preview = false;
        if let Some(p) = &e.transfer.preview {
            egui::Frame::new()
                .fill(theme::mix(P.surface, P.accent, 0.08))
                .stroke(egui::Stroke::new(1.0, P.border_subtle))
                .corner_radius(M.radius_md)
                .inner_margin(M.space[2])
                .show(ui, |ui| {
                    ui.label(RichText::new(format!("Preview: {}", p.name)).color(P.text));
                    let names: Vec<&str> =
                        p.prefs.profiles.iter().map(|x| x.name.as_str()).collect();
                    super::wide(ui, |ui| {
                        egui::Grid::new("import-preview")
                            .num_columns(2)
                            .spacing([M.space[4], M.space[1]])
                            .show(ui, |ui| {
                                ui.label("Format");
                                ui.label(if p.version < prefs::FORMAT {
                                    format!(
                                        "{} (previous version; imported into a single profile)",
                                        p.version
                                    )
                                } else {
                                    p.version.to_string()
                                });
                                ui.end_row();
                                ui.label("Profiles");
                                ui.add(
                                    egui::Label::new(format!(
                                        "{} · {}",
                                        names.len(),
                                        names.join(", ")
                                    ))
                                    .wrap(),
                                );
                                ui.end_row();
                                ui.label("Start-up profile");
                                ui.label(p.prefs.profile(p.prefs.default_profile).name.as_str());
                                ui.end_row();
                                ui.label("Custom window presets");
                                ui.label(p.prefs.presets.len().to_string());
                                ui.end_row();
                            });
                    });
                    if p.unmarked {
                        note(
                            ui,
                            "The file is from a previous version: it has no end marker, so \
                             missing lines cannot be detected. Check the profile count.",
                        );
                    }
                    if p.notes.is_empty() {
                        note(ui, "All fields that were read are valid.");
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{} fields are invalid; their built-in defaults will be used:",
                                p.notes.len()
                            ))
                            .color(P.warning),
                        );
                        for n in p.notes.iter().take(12) {
                            note(ui, &format!("· {n}"));
                        }
                        if p.notes.len() > 12 {
                            note(ui, &format!("… and {} more", p.notes.len() - 12));
                        }
                    }
                    ui.label(
                        RichText::new(
                            "When taken into the draft, it replaces all settings in this window \
                             (including profiles and presets).",
                        )
                        .size(M.font_small)
                        .color(P.text_secondary),
                    );
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary("Take into Draft")).clicked() {
                            take = true;
                        }
                        if ui.button("Cancel").clicked() {
                            drop_preview = true;
                        }
                    });
                });
        }
        if take {
            e.take_import();
        }
        if drop_preview {
            e.transfer.preview = None;
        }
        note(
            ui,
            "The file is read within limits and every field is validated; a file that is corrupt, \
             truncated, too large or from a newer version changes no setting. Imported settings \
             are only previewed at first: Save makes them permanent and backs up the current \
             settings file, and Cancel returns to the old settings.",
        );
    }
    if busy {
        note(ui, "The folder picker is open…");
    }
    if let Some((ok, text)) = &e.transfer.message {
        ui.add_space(M.space[2]);
        ui.add(
            egui::Label::new(RichText::new(text).color(if *ok { P.text } else { P.danger })).wrap(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{Chord, Slot};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "lean-transfer-test-{name}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn editor() -> Editor {
        let mut e = Editor::new(Prefs::default(), None, 1);
        e.before = Some((1, e.s().clone()));
        let id = e.submit(None, "Kafa", "40,5", "80,25").unwrap();
        e.assign(Slot::Preset(id), Chord::parse("F9"));
        e.s_mut().theme = "compact";
        e.begin_profile(Some(1));
        e.set_profile_name("Nöbet");
        e.confirm_profile().unwrap();
        e.s_mut().mouse.window = 150;
        e
    }

    /// An export does not overwrite an existing file, and reading it back gives exactly the draft.
    #[test]
    fn export_never_overwrites_and_round_trips() {
        let dir = temp("export");
        let mut e = editor();
        e.export_to(&dir);
        assert!(
            e.transfer.message.as_ref().unwrap().0,
            "{:?}",
            e.transfer.message
        );
        let first = dir.join(format!("{EXPORT_NAME}.txt"));
        let before = fs::read(&first).unwrap();
        e.s_mut().scale = 125;
        e.export_to(&dir);
        assert_eq!(
            fs::read(&first).unwrap(),
            before,
            "the first file is unchanged"
        );
        let second = dir.join(format!("{EXPORT_NAME}-2.txt"));
        let back = read(&second).unwrap();
        assert!(back.notes.is_empty(), "{:?}", back.notes);
        assert_eq!(back.prefs, e.draft);
        assert_eq!(back.version, prefs::FORMAT);
        assert_eq!(
            candidates(&dir).unwrap().names,
            [format!("{EXPORT_NAME}-2.txt"), format!("{EXPORT_NAME}.txt")]
        );
        // With a conflicting shortcut there is no export either.
        e.assign(Slot::Preset(1), Chord::parse("W"));
        e.export_to(&dir);
        assert!(!e.transfer.message.as_ref().unwrap().0);
        assert_eq!(candidates(&dir).unwrap().names.len(), 2);
        let _ = fs::remove_dir_all(dir);
    }

    /// The exported file has preference keys only; no path, user name or UID.
    #[test]
    fn the_exported_file_holds_no_paths_or_patient_fields() {
        let dir = temp("private");
        let path = export(&dir, &editor().draft).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(HEADER));
        let folder = dir.to_string_lossy().to_string();
        assert!(!text.contains(&folder));
        for needle in [
            ":\\",
            "/Users",
            "1.2.840",
            "PatientName",
            "hasta_",
            "uid",
            "yol=",
            "klasor",
        ] {
            assert!(
                !text.to_lowercase().contains(&needle.to_lowercase()),
                "{needle}"
            );
        }
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            assert!(line.contains('='), "{line}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    /// A corrupt, truncated, too large or future file is explained; draft and preview do not
    /// change.
    #[test]
    fn a_bad_import_changes_nothing_and_says_why() {
        let dir = temp("bad");
        let good = prefs::render_as(&editor().draft, HEADER);
        let cases: [(&str, Vec<u8>, &str); 6] = [
            (
                "LeanDicom-RS-ayarlar-bos.txt",
                Vec::new(),
                "not a valid settings file",
            ),
            (
                "LeanDicom-RS-ayarlar-yarim.txt",
                good.as_bytes()[..good.len() / 2].to_vec(),
                "truncated",
            ),
            (
                "LeanDicom-RS-ayarlar-ikili.txt",
                vec![0xff, 0xfe, 0x00, 0x01],
                "UTF-8",
            ),
            (
                "LeanDicom-RS-ayarlar-buyuk.txt",
                vec![b'#'; prefs::MAX_BYTES as usize + 10],
                "too large",
            ),
            (
                "LeanDicom-RS-ayarlar-yeni.txt",
                b"surum=9\ntema=compact\n".to_vec(),
                "newer",
            ),
            (
                "LeanDicom-RS-ayarlar-komut.txt",
                b"surum=2\nprofil=1;A\nprofil=1;B\n".to_vec(),
                "not a valid settings file",
            ),
        ];
        for (name, bytes, _) in &cases {
            fs::write(dir.join(name), bytes).unwrap();
        }
        let mut e = editor();
        let before = e.draft.clone();
        e.list_imports(dir.clone());
        assert_eq!(e.transfer.candidates.len(), cases.len());
        for (name, _, why) in &cases {
            e.preview_import(name);
            assert!(e.transfer.preview.is_none(), "{name}");
            let (ok, text) = e.transfer.message.clone().unwrap();
            assert!(!ok && text.contains(why), "{name}: {text}");
            assert_eq!(e.draft, before, "{name}: the draft did not change");
        }
        // A name that is not in the list (a path component) is not read.
        e.transfer.message = None;
        e.preview_import("..\\LeanDicom-RS-ayarlar-yeni.txt");
        assert!(e.transfer.preview.is_none() && e.transfer.message.is_none());
        // A folder without a settings file.
        let empty = temp("empty");
        fs::write(empty.join("notlar.txt"), "surum=2\n").unwrap();
        e.list_imports(empty.clone());
        assert!(e.transfer.candidates.is_empty() && !e.transfer.message.as_ref().unwrap().0);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(empty);
    }

    /// An inaccessible second folder does not leave the list of the first folder on screen; a list
    /// that hit the limit is announced.
    #[test]
    fn a_failed_folder_clears_the_old_list_and_limits_are_told() {
        let dir = temp("stale");
        for n in 0..MAX_CANDIDATES + 3 {
            fs::write(dir.join(format!("{EXPORT_NAME}-{n:03}.txt")), "surum=2\n").unwrap();
        }
        let mut e = editor();
        e.list_imports(dir.clone());
        assert_eq!(e.transfer.candidates.len(), MAX_CANDIDATES);
        assert!(e.transfer.more.as_ref().unwrap().contains("43 settings"));
        e.preview_import(&format!("{EXPORT_NAME}-001.txt"));
        assert!(e.transfer.preview.as_ref().unwrap().unmarked);
        let before = e.draft.clone();
        e.list_imports(dir.join("yok"));
        let t = &e.transfer;
        assert!(t.candidates.is_empty() && t.folder.is_none() && t.preview.is_none());
        assert!(t.more.is_none() && !t.message.as_ref().unwrap().0);
        assert_eq!(e.draft, before);
        let _ = fs::remove_dir_all(dir);
    }

    /// Invalid fields are explained and valid ones are taken; the imported draft is only a draft
    /// until Cancel, and the old format is imported into a single profile.
    #[test]
    fn a_valid_import_is_previewed_then_taken_into_the_draft() {
        let dir = temp("take");
        fs::write(
            dir.join("LeanDicom-RS-ayarlar.txt"),
            "surum=2\nsablon=3;40.5;80.25;Kafa\nprofil=4;BT\ntema=professional\nolcek=999\n\
             has_zoom=7\nsablon_tusu=3;F9\nfavori=u3\narac_cubugu=open,|,pan\n",
        )
        .unwrap();
        fs::write(dir.join("tercihler.txt"), "surum=1\ntema=compact\n").unwrap();
        let mut e = editor();
        let before = e.draft.clone();
        e.list_imports(dir.clone());
        assert_eq!(e.transfer.candidates.len(), 2);
        assert!(
            e.transfer.preview.is_none(),
            "two candidates: the user chooses"
        );
        e.preview_import("tercihler.txt");
        assert_eq!(e.transfer.preview.as_ref().unwrap().version, 1);
        assert_eq!(e.transfer.preview.as_ref().unwrap().prefs.profiles.len(), 1);
        e.preview_import("LeanDicom-RS-ayarlar.txt");
        let p = e.transfer.preview.as_ref().unwrap();
        assert_eq!(p.notes.len(), 2, "{:?}", p.notes);
        assert_eq!(e.draft, before, "the preview does not change the draft");
        e.take_import();
        assert!(e.imported && e.dirty());
        assert_eq!((e.profile, e.draft.profiles.len()), (4, 1));
        let s = e.s();
        assert_eq!((s.theme, s.scale, s.mouse.zoom), ("professional", 100, 100));
        assert_eq!(s.keys.preset(3), Chord::parse("F9"));
        // An old file does not list the save group or the later tools: the personal order is
        // kept, and the tools that came later are added once.
        assert_eq!(
            s.toolbar.slots(),
            [
                "open",
                "|",
                "pan",
                "|",
                "settings",
                "sheet",
                "cinematic",
                "vessel",
                "endo",
                "volumetry",
                "|",
                "save"
            ]
        );
        assert_eq!(
            (e.draft.presets[0].level, e.draft.presets[0].width),
            (40.5, 80.25)
        );
        assert!(e.check().is_ok());
        let _ = fs::remove_dir_all(dir);
    }
}
