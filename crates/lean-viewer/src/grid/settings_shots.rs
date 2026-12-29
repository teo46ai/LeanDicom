//! `--settings-smoke FOLDER --settings-phase write|read|broken --prefs-dir DIR`: the Settings and
//! persistence test. `write` is the first process: it changes preferences and saves them. `read` is
//! a second, separate process started with the same directory: it really uses what was saved.
//! `broken` opens with a corrupt or future file, runs with defaults and does not touch the file.
//! Inputs are application commands and the viewer key path (not the operating-system keyboard);
//! images are in-application captures.
//!
//! `write` also tests live preview and Cancel, the workspace profile (creating, switching,
//! preserving the scene), preset shortcuts, the toolbar layout and settings import / export; `read`
//! confirms that these persist in the second process. `old` opens with a file in the previous
//! format (no profiles) and shows that the first save makes a backup and moves to the new format.
//! `pages` produces an image of every settings section.

use std::time::Duration;

use winit::dpi::LogicalSize;
use winit::event_loop::ControlFlow;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{GridCheck, counters};
use crate::app::{Act, App, Dialog};
use crate::commands::{Chord, Slot, commands};
use crate::fixture;
use crate::input::Tool;
use crate::measure::Kind;
use crate::prefs;
use crate::presets::{self, PresetRef};
use crate::settings::transfer::{self, Mode};
use crate::settings::{CATS, Cat};
use crate::shell::{Backend, Fake, Pick};

const SERIES: [(usize, i64); 4] = [(0, 10), (2, 16), (3, 12), (1, 2)];
const MANUAL: (f64, f64) = (123.0, 456.0);

fn open_target(app: &App) -> Option<std::path::PathBuf> {
    let out = app.options.ui_shots.clone()?;
    let target = out.join("Sentetik klasör ğüşİı 01");
    Some(std::path::absolute(&target).unwrap_or(target))
}

/// A decimal window that must not be rounded.
const DECIMAL: (f64, f64) = (-42.75, 351.25);

fn resize(app: &App, w: f64, h: f64) {
    if let Some(window) = &app.window {
        let _ = window.request_inner_size(LogicalSize::new(w, h));
    }
}

fn press(app: &mut App, mods: ModifiersState, key: Key) {
    app.set_modifiers(mods);
    app.key(&key, false);
    app.set_modifiers(ModifiersState::empty());
}

fn command(id: &str) -> usize {
    commands()
        .iter()
        .position(|c| c.id == id)
        .unwrap_or_default()
}

fn file(app: &App) -> Option<Vec<u8>> {
    std::fs::read(app.prefs.path()?).ok()
}

/// The scene that settings, preview and profile changes must not touch: the active pane, and each
/// pane's series, slice, view (zoom, pan, rotation, W/L, preset) and measurement count.
fn scene(app: &App) -> String {
    let panes: Vec<String> = app
        .panes
        .iter()
        .map(|p| format!("{}/{}/{}/{:?}", p.assigned, p.series, p.slice, p.look))
        .collect();
    format!(
        "{} {:?} {} {}",
        app.active,
        panes,
        app.measures.total(),
        app.tabs.len()
    )
}

/// Test profile and layout.
const PROFILE: &str = "Nöbet BT";
/// The layout from before "Tile Slices" and "Cinematic Render" existed. When read, each is added
/// once; because "3D / MIP / MinIP" is hidden in this layout, the second one goes to the end.
const OLD_BAR: &str = "measure,open,|,scroll,window,zoom,|,preset,reset,|,grid,settings,|,save";
const BAR: &str = "measure,open,|,scroll,window,zoom,|,preset,reset,|,grid,sheet,settings,|,save,cinematic,vessel,endo,volumetry";

fn profile_id(app: &App) -> Option<u32> {
    app.prefs
        .saved
        .profiles
        .iter()
        .find(|p| p.name == PROFILE)
        .map(|p| p.id)
}

fn user_preset(name: &str) -> Option<u32> {
    presets::user()
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.id)
}

fn transfer_dir(app: &App, name: &str) -> std::path::PathBuf {
    let out = app.options.ui_shots.clone().unwrap_or_default();
    let dir = out.join(name);
    std::path::absolute(&dir).unwrap_or(dir)
}

impl GridCheck {
    fn editor<'a>(&mut self, app: &'a mut App) -> Option<&'a mut crate::settings::Editor> {
        app.settings.as_deref_mut()
    }

    fn open_settings(&mut self, app: &mut App) -> bool {
        // Opened with the shortcut itself (a single command path).
        press(app, ModifiersState::CONTROL, Key::Character(",".into()));
        app.dialog == Some(Dialog::Settings) && app.settings.is_some()
    }

    fn settle_ui(&mut self, app: &mut App) {
        app.redraw();
        self.pause = Some(std::time::Instant::now() + Duration::from_millis(350));
    }

    pub(super) fn settings_shots(&mut self, app: &mut App, phase: &str) -> ControlFlow {
        let tick = ControlFlow::wait_duration(Duration::from_millis(1));
        match phase {
            "write" => self.settings_write(app),
            "read" => self.settings_read(app),
            "open" => self.settings_open(app),
            "old" => self.settings_old(app),
            "pages" => self.settings_pages(app),
            _ => self.settings_broken(app),
        }
        tick
    }

    /// Common setup: 1366×768, the plane fixture, 2×2.
    fn settings_scene(&mut self, app: &mut App) -> bool {
        match self.step {
            0 => {
                resize(app, 1366.0, 768.0);
                self.number(
                    "windows_olcegi",
                    app.window.as_ref().map_or(1.0, |w| w.scale_factor()),
                );
                self.open(app, fixture::planes());
            }
            1 => {
                if app.thumbs_pending() {
                    return false;
                }
                app.act(Act::Layout(2, 2));
                for (i, &(series, slice)) in SERIES.iter().enumerate() {
                    app.assign_to(i, series);
                    app.set_slice_in(i, slice);
                }
                app.activate(0);
                self.wait();
                self.next();
            }
            _ => return true,
        }
        false
    }

    fn settings_write(&mut self, app: &mut App) {
        if self.step < 2 {
            self.settings_scene(app);
            return;
        }
        match self.step {
            2 => {
                self.check("write: no file at the start", file(app).is_none());
                // The active pane has a manually set "Custom" window; the second pane is on Bone.
                app.activate(1);
                app.act(Act::Preset(PresetRef::Builtin(6)));
                app.activate(0);
                let look = &mut app.panes[0].look;
                (look.window_level, look.preset) = (Some(MANUAL), PresetRef::Manual);
                app.request(false);
                self.before = Some(counters(app));
                self.wait();
                self.next();
            }
            3 => {
                let opened = self.open_settings(app);
                self.check("Ctrl+, opens Settings", opened);
                press(app, ModifiersState::CONTROL, Key::Character(",".into()));
                app.act(Act::Settings);
                self.check(
                    "a second open does not open a new copy",
                    app.dialog == Some(Dialog::Settings) && app.active == 0,
                );
                // Viewer keys do not work while the dialog is open (Ctrl+X is not the rectangle
                // marker).
                let tool = app.tool;
                press(app, ModifiersState::CONTROL, Key::Character("x".into()));
                press(app, ModifiersState::empty(), Key::Named(NamedKey::Delete));
                self.check(
                    "Ctrl+X and Delete do not leak into the image while Settings is open",
                    app.tool == tool && app.measures.total() == 0,
                );
                self.settle_ui(app);
                self.next();
            }
            4 => {
                self.shot(app, "01_ayarlar_ana_ekran");
                // The draft is previewed live (theme, scale, toolbar, mouse); the scene does not
                // change, no decode starts and no file is written.
                let (was, a) = (scene(app), counters(app));
                if let Some(e) = self.editor(app) {
                    e.s_mut().theme = "compact";
                    e.s_mut().scale = 125;
                    e.s_mut().toolbar.set_shown("pan", false);
                    e.s_mut().mouse.middle = Tool::Zoom;
                    e.s_mut().overlay = prefs::Overlay::MINIMAL;
                }
                app.draw();
                let b = counters(app);
                self.check(
                    "preview: Compact, 125%, toolbar, middle button and overlays are applied \
                     without saving",
                    crate::theme::current().name == "compact"
                        && crate::theme::scale() == 125
                        && !app.toolbar.shows("pan")
                        && app.mouse.middle == Tool::Zoom
                        && app.overlay_set == prefs::Overlay::MINIMAL,
                );
                self.check(
                    "preview: image, series, slice, W/L, zoom and measurements are the same; no \
                     decode; no file",
                    scene(app) == was && a.decodes == b.decodes && file(app).is_none(),
                );
                self.shot(app, "01b_canli_onizleme_compact");
                // Cancel undoes the preview completely: theme, scale, toolbar, mouse, overlays.
                app.act(Act::Confirm(false));
                app.draw();
                self.check(
                    "Cancel: theme and scale did not change, and no file was written",
                    crate::theme::current().name == "original"
                        && app.ctx.zoom_factor() == 1.0
                        && file(app).is_none()
                        && app.settings.is_none(),
                );
                self.check(
                    "Cancel: toolbar, middle button and overlays are as before the preview; the \
                     scene is the same",
                    app.toolbar.is_default()
                        && app.mouse.middle == Tool::Pan
                        && app.overlay_set == prefs::Overlay::STANDARD
                        && scene(app) == was,
                );
                // Esc first cancels key capture; if there are unsaved changes the second Esc asks,
                // and the third closes the window (an accidental close does not swallow changes).
                self.open_settings(app);
                if let Some(e) = self.editor(app) {
                    e.capture = Some(Slot::Command(command("tool.zoom")));
                    e.s_mut().theme = "compact";
                }
                press(app, ModifiersState::empty(), Key::Named(NamedKey::Escape));
                let first = app.settings.as_ref().is_some_and(|e| e.capture.is_none())
                    && app.dialog == Some(Dialog::Settings);
                press(app, ModifiersState::empty(), Key::Named(NamedKey::Escape));
                let asked = app.settings.as_ref().is_some_and(|e| e.confirm_close)
                    && app.dialog == Some(Dialog::Settings);
                press(app, ModifiersState::empty(), Key::Named(NamedKey::Escape));
                let kept = app
                    .settings
                    .as_ref()
                    .is_some_and(|e| !e.confirm_close && e.dirty())
                    && app.dialog == Some(Dialog::Settings);
                // "Yes" in the question: the changes are discarded.
                app.act(Act::Confirm(false));
                self.check(
                    "Esc: key capture first, then the unsaved changes question, No in the \
                     question; Yes discards and nothing is applied",
                    first
                        && asked
                        && kept
                        && app.dialog.is_none()
                        && crate::theme::current().name == "original",
                );
                // With no changes a single Esc closes.
                self.open_settings(app);
                press(app, ModifiersState::empty(), Key::Named(NamedKey::Escape));
                self.check(
                    "Esc: with no changes the window closes without a question",
                    app.dialog.is_none(),
                );
                self.check(
                    "the active pane is preserved when Settings closes",
                    app.active == 0,
                );
                self.next();
            }
            5 => {
                // The first user preset is added while the active pane is on a manual "Custom"
                // window.
                self.open_settings(app);
                let Some(e) = self.editor(app) else {
                    self.check("Settings is open", false);
                    return self.finish(app);
                };
                let errors = [
                    e.submit(None, "", "1", "2"),
                    e.submit(None, "bone", "1", "2"),
                    e.submit(None, "X", "abc", "1"),
                    e.submit(None, "Y", "0", "0"),
                    e.submit(None, "Z", "99999999", "10"),
                    e.submit(None, "Q", "1.500,5", "10"),
                ];
                self.check(
                    "preset: empty name, duplicate name, non-number, zero W, extreme L and mixed \
                     separators are rejected",
                    errors.iter().all(|r| r.is_err()),
                );
                let id = e.submit(None, "Benim akciğer", "-600,5", "1500");
                self.check(
                    "preset: a value with a Turkish decimal comma is accepted",
                    id.is_ok(),
                );
                // `next()` resets the counter field; the identity is carried in `case`.
                self.case = id.unwrap_or_default() as usize;
                app.act(Act::SaveSettings);
                let p0 = &app.panes[0].look;
                let p1 = &app.panes[1].look;
                self.check(
                    "the first user preset does not change the W/L of the active Custom pane",
                    p0.preset == PresetRef::Manual && p0.window_level == Some(MANUAL),
                );
                self.check(
                    "the other pane is not windowed again",
                    p1.preset == PresetRef::Builtin(6) && p1.window_level == Some((400.0, 1800.0)),
                );
                let listed = presets::entries()
                    .iter()
                    .any(|(r, n)| *r == PresetRef::User(self.case as u32) && n == "Benim akciğer");
                self.check("the saved preset is in the main list", listed);
                self.check("saved: the file exists", file(app).is_some());
                app.act(Act::Preset(PresetRef::User(self.case as u32)));
                self.check(
                    "the user preset is applied to the active pane",
                    app.panes[0].look.window_level == Some((-600.5, 1500.0)),
                );
                self.wait();
                self.next();
            }
            6 => {
                let shown = app.panes[0].shown.as_ref().map(|s| s.window);
                self.check(
                    "the user preset is in the drawn image",
                    shown == Some((-600.5, 1500.0)),
                );
                // The preset of the active pane is deleted: the numeric W/L stays and it becomes
                // "Custom".
                self.open_settings(app);
                let id = self.case as u32;
                if let Some(e) = self.editor(app) {
                    e.delete(id);
                }
                app.act(Act::SaveSettings);
                let p0 = &app.panes[0].look;
                self.check(
                    "when the active preset is deleted the W/L is kept and it switches to Custom",
                    p0.preset == PresetRef::Manual && p0.window_level == Some((-600.5, 1500.0)),
                );
                self.check(
                    "the deletion does not shift the other pane",
                    app.panes[1].look.window_level == Some((400.0, 1800.0)),
                );
                // Conflict: the same key on two commands; Save is blocked.
                self.open_settings(app);
                let before = file(app);
                if let Some(e) = self.editor(app) {
                    e.cat = Cat::Keys;
                    e.s_mut()
                        .keys
                        .set(command("tool.zoom"), Chord::parse("Ctrl+X"));
                }
                app.act(Act::SaveSettings);
                let blocked = app
                    .settings
                    .as_ref()
                    .and_then(|e| e.error.clone())
                    .is_some_and(|m| m.contains("Rectangle Marker") && m.contains("Zoom"));
                self.check(
                    "the conflict shows both commands by name and blocks Save",
                    blocked && file(app) == before && app.dialog == Some(Dialog::Settings),
                );
                self.settle_ui(app);
                self.next();
            }
            7 => {
                self.shot(app, "03_kisayol_cakismasi");
                // A decimal active window: the real "Add from Current Window" form does not round.
                app.act(Act::Confirm(false));
                let look = &mut app.panes[0].look;
                (look.window_level, look.preset) = (Some(DECIMAL), PresetRef::Manual);
                app.request(false);
                self.open_settings(app);
                let mut form = None;
                if let Some(e) = self.editor(app) {
                    e.begin_from_current();
                    let fields = e.form_fields();
                    form = Some((fields, e.confirm_form()));
                }
                let ((fields, saved), ok) = match form {
                    Some((f, r)) => ((f, r.is_ok()), true),
                    None => ((None, false), false),
                };
                self.check(
                    "Add from Current Window: L=-42.75 W=351.25 are filled in without rounding \
                     and accepted",
                    ok && saved
                        && fields
                            .as_ref()
                            .is_some_and(|(_, l, w)| l == "-42.75" && w == "351.25"),
                );
                // The main preferences: custom W/L, shortcut, right button, theme, scale and
                // measurement.
                if let Some(e) = self.editor(app) {
                    e.s_mut().keys.set(command("tool.zoom"), Chord::parse("Y"));
                    e.error = None;
                    let _ = e.submit(None, "Benim akciğer", "-600,5", "1500");
                    let _ = e.submit(None, "Beyin geniş", "40", "120");
                    let s = e.s_mut();
                    s.theme = "professional";
                    s.scale = 115;
                    s.right_tool = Tool::Measure(Kind::Angle);
                    s.click_length = true;
                    s.measure_color = 1;
                    s.measure_width = 2;
                    s.ink_color = 3;
                    e.cat = Cat::Presets;
                }
                self.settle_ui(app);
                self.next();
            }
            8 => {
                self.shot(app, "02_ozel_sablon");
                self.before = Some(counters(app));
                app.act(Act::SaveSettings);
                self.check(
                    "Save: the Professional theme was applied and the window closed",
                    crate::theme::current().name == "professional" && app.dialog.is_none(),
                );
                self.wait();
                self.next();
            }
            9 => {
                let exact = |list: &[presets::UserPreset]| {
                    list.iter()
                        .any(|p| p.name.starts_with("Preset ") && (p.level, p.width) == DECIMAL)
                };
                self.check(
                    "the saved decimal preset is lossless",
                    exact(&presets::user()),
                );
                self.open_settings(app);
                let reopened = app
                    .settings
                    .as_ref()
                    .is_some_and(|e| exact(&e.draft.presets));
                app.act(Act::Confirm(false));
                self.check(
                    "the decimal preset is the same when Settings is opened again",
                    reopened,
                );
                // The egui scale takes effect on the next frame.
                self.check(
                    "Save: interface scale 115%",
                    (app.ctx.zoom_factor() - 1.15).abs() < 1e-6,
                );
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.number("tema_kaydi_decode_farki", (b.decodes - a.decodes) as f64);
                self.check(
                    "the theme and scale change started no decode",
                    a.decodes == b.decodes,
                );
                self.check(
                    "theme: image W/L and view did not change",
                    app.panes[1].look.window_level == Some((400.0, 1800.0)),
                );
                self.shot(app, "04_tema_professional_2x2");
                // The saved file contains preferences only.
                let text = file(app)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                let leaks = [
                    "ORNEK", "sentetik", "Series", "Study", "\\", ":/", "UID", "1.2.", "lean-",
                ];
                let clean = !text.is_empty() && leaks.iter().all(|l| !text.contains(l));
                self.check(
                    "the settings file contains no identity, path, series or UID",
                    clean,
                );
                if let Some(dir) = &app.options.ui_shots {
                    let _ = std::fs::write(dir.join("tercihler_kopya.txt"), &text);
                }
                // Narrow window: a category picker and scrollable content.
                resize(app, 640.0, 420.0);
                self.pause = Some(std::time::Instant::now() + Duration::from_millis(900));
                self.next();
            }
            10 => {
                self.open_settings(app);
                if let Some(e) = self.editor(app) {
                    e.cat = Cat::Look;
                }
                self.settle_ui(app);
                self.next();
            }
            11 => {
                self.shot(app, "05_ayarlar_dar_640x420");
                app.act(Act::Confirm(false));
                // A 1366×768 physical area on Windows at 175%.
                let scale = app.window.as_ref().map_or(1.0, |w| w.scale_factor());
                resize(app, 1366.0 / scale, 768.0 / scale);
                self.pause = Some(std::time::Instant::now() + Duration::from_millis(900));
                self.next();
            }
            12 => {
                self.open_settings(app);
                self.settle_ui(app);
                self.next();
            }
            13 => {
                self.shot(app, "06_ayarlar_fiziksel_1366x768");
                app.act(Act::Confirm(false));
                // Series panel width. Nothing is written to disk while dragging; it is written once
                // on release, and the other saved settings stay exactly the same.
                let before = file(app);
                app.series_width = 280;
                app.series_width = 300;
                self.check(
                    "series panel: no file is written during the drag",
                    file(app) == before,
                );
                let saved = app.prefs.saved.clone();
                app.act(Act::SeriesWidth(300));
                let text = file(app)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                let mut want = saved;
                want.s_mut().series_width = 300;
                self.check(
                    "series panel: the width is stored on release, and the other settings are the \
                     same",
                    text.contains("seri_paneli=300\n") && app.prefs.saved == want,
                );
                resize(app, 1366.0, 768.0);
                self.pause = Some(std::time::Instant::now() + Duration::from_millis(900));
                self.next();
            }
            _ => self.settings_write_12c(app),
        }
    }

    /// Workspace profile, toolbar, preset shortcut, import / export (step 14 onward).
    fn settings_write_12c(&mut self, app: &mut App) {
        match self.step {
            14 => {
                // The scene to preserve: one ROI measurement, a decimal window, Bone in the second
                // pane.
                app.act(Act::Tool(Tool::Measure(Kind::Ellipse)));
                super::measure::draw(app, 0, (20.0, 30.0), (100.0, 90.0));
                app.act(Act::Tool(Tool::Scroll));
                self.check("scene: there is one measurement", app.measures.total() == 1);
                self.wait();
                self.next();
            }
            15 => {
                let (was, a) = (scene(app), counters(app));
                let before = file(app);
                self.open_settings(app);
                let lung = user_preset("Benim akciğer").unwrap_or_default();
                let mut made = None;
                if let Some(e) = self.editor(app) {
                    e.cat = Cat::Profiles;
                    e.begin_profile(Some(1));
                    e.set_profile_name("general");
                    let duplicate = e.confirm_profile().is_err();
                    e.set_profile_name(PROFILE);
                    made = e.confirm_profile().ok().map(|id| (id, duplicate));
                    if let Ok(layout) = crate::toolbar::Layout::parse(OLD_BAR) {
                        e.s_mut().toolbar = layout;
                    }
                    let s = e.s_mut();
                    s.theme = "original";
                    s.scale = 100;
                    s.mouse.middle = Tool::Zoom;
                    s.mouse.wheel = prefs::WheelAct::Zoom;
                    s.mouse.window = 150;
                    s.overlay = prefs::Overlay::MINIMAL;
                    s.right_tool = Tool::Pan;
                    e.assign(Slot::Preset(lung), Chord::parse("F9"));
                    e.set_favorite(PresetRef::User(lung), true);
                }
                self.check(
                    "profile: a second profile with the same name is rejected, and a new profile \
                     is created by copying",
                    made.is_some_and(|(id, duplicate)| id != 1 && duplicate),
                );
                app.draw();
                self.check(
                    "the profile draft is previewed; the scene is the same and the file did not \
                     change",
                    app.toolbar.render() == BAR
                        && crate::theme::current().name == "original"
                        && scene(app) == was
                        && file(app) == before,
                );
                // If a preset key conflicts with a command, Save is blocked and both owners are
                // named.
                if let Some(e) = self.editor(app) {
                    e.s_mut().keys.set_preset(lung, Chord::parse("W"));
                }
                app.act(Act::SaveSettings);
                let blocked = app
                    .settings
                    .as_ref()
                    .and_then(|e| e.error.clone())
                    .is_some_and(|m| m.contains("Benim akciğer") && m.contains("W is assigned"));
                self.check(
                    "a preset shortcut conflict blocks Save; it is shown with the key and the \
                     preset name",
                    blocked && file(app) == before && app.dialog == Some(Dialog::Settings),
                );
                if let Some(e) = self.editor(app) {
                    e.assign(Slot::Preset(lung), Chord::parse("F9"));
                    e.error = None;
                    e.cat = Cat::Toolbar;
                }
                self.before = Some(a);
                self.settle_ui(app);
                self.next();
            }
            16 => {
                self.shot(app, "14_profil_arac_cubugu_onizleme");
                let was = scene(app);
                app.act(Act::SaveSettings);
                app.draw();
                let id = profile_id(app).unwrap_or_default();
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.check(
                    "the profile was saved and became the session profile; the start-up profile \
                     stayed General",
                    app.dialog.is_none()
                        && id != 0
                        && app.profile == id
                        && app.prefs.saved.default_profile == 1
                        && app.prefs.saved.profiles.len() == 2,
                );
                self.check(
                    "profile: toolbar layout, middle button, wheel, right button and overlays \
                     were applied",
                    app.toolbar.render() == BAR
                        && app.mouse.middle == Tool::Zoom
                        && app.mouse.wheel == prefs::WheelAct::Zoom
                        && app.right_tool == Tool::Pan
                        && app.overlay_set == prefs::Overlay::MINIMAL,
                );
                self.check(
                    "profile save: open study, series, slice, W/L, zoom and measurement are the \
                     same; no decode",
                    scene(app) == was && a.decodes == b.decodes,
                );
                self.number("profil_kaydi_decode_farki", (b.decodes - a.decodes) as f64);
                // The shortcut of a hidden tool works (Pan is not on the toolbar).
                press(app, ModifiersState::empty(), Key::Character("p".into()));
                self.check(
                    "the shortcut of a hidden tool works (P → Pan), and the Settings button is on \
                     the toolbar",
                    app.tool == Tool::Pan
                        && !app.toolbar.shows("pan")
                        && app.toolbar.shows("settings"),
                );
                app.act(Act::Tool(Tool::Scroll));
                // A preset shortcut through the real key path: F9 → Benim akciğer.
                press(app, ModifiersState::empty(), Key::Named(NamedKey::F9));
                self.check(
                    "preset shortcut: F9 applies the custom preset with its decimals",
                    app.panes[0].look.window_level == Some((-600.5, 1500.0)),
                );
                // In the profile the wheel zooms and Ctrl+wheel changes the slice (the reverse in
                // General).
                let (slice, view) = (app.panes[0].slice, format!("{:?}", app.panes[0].look.view));
                super::measure::wheel(app, 0, 1);
                let zoomed =
                    app.panes[0].slice == slice && format!("{:?}", app.panes[0].look.view) != view;
                let view = format!("{:?}", app.panes[0].look.view);
                app.set_modifiers(ModifiersState::CONTROL);
                super::measure::wheel(app, 0, 1);
                app.set_modifiers(ModifiersState::empty());
                self.check(
                    "profile: the wheel zooms, and Ctrl+wheel changes the slice",
                    zoomed
                        && app.panes[0].slice != slice
                        && format!("{:?}", app.panes[0].look.view) == view,
                );
                let look = &mut app.panes[0].look;
                (look.window_level, look.preset) = (Some(DECIMAL), PresetRef::Manual);
                app.request(false);
                self.wait();
                self.next();
            }
            17 => {
                self.shot(app, "15_profil_nobet_2x2");
                // Profile switch: writes no file, does not change the scene and starts no decode.
                let (was, a, bytes) = (scene(app), counters(app), file(app));
                let id = profile_id(app).unwrap_or_default();
                app.act(Act::Profile(1));
                app.draw();
                self.check(
                    "profile switch (General): Professional, 115%, default toolbar, right button \
                     Angle",
                    app.profile == 1
                        && crate::theme::current().name == "professional"
                        && crate::theme::scale() == 115
                        && app.toolbar.is_default()
                        && app.mouse.middle == Tool::Pan
                        && app.right_tool == Tool::Measure(Kind::Angle),
                );
                press(app, ModifiersState::empty(), Key::Named(NamedKey::F9));
                self.check(
                    "the preset shortcut belongs to the profile: F9 is unassigned in General",
                    app.panes[0].look.window_level == Some(DECIMAL),
                );
                app.act(Act::ProfileNext);
                app.draw();
                let b = counters(app);
                self.check(
                    "profile switch: the next-profile command returns to Nöbet",
                    app.profile == id && app.toolbar.render() == BAR,
                );
                self.check(
                    "profile switch: open study, series, slice, W/L, zoom and measurement are the \
                     same; no decode and no file write",
                    scene(app) == was && a.decodes == b.decodes && file(app) == bytes,
                );
                self.number("profil_gecisi_decode_farki", (b.decodes - a.decodes) as f64);
                // The right-button assignment (from the toolbar) stays for the session and is not
                // silently written to the file.
                let right = app.right_click("Zoom") && app.right_tool == Tool::Zoom;
                self.check(
                    "the right-button assignment also works with a custom toolbar and is not \
                     written to the file",
                    right && file(app) == bytes,
                );
                app.act(Act::Profile(id));
                self.check(
                    "when the profile is applied again, the saved right-button tool (Pan) comes \
                     back",
                    app.right_tool == Tool::Pan,
                );
                // Two-instance protection: the file was changed from outside after this window
                // opened.
                self.open_settings(app);
                if let (Some(path), Some(bytes)) = (app.prefs.path(), bytes.clone()) {
                    let mut other = bytes.clone();
                    other.extend_from_slice(b"# baska ornek\n");
                    let _ = std::fs::write(&path, &other);
                    if let Some(e) = self.editor(app) {
                        e.s_mut().cine_fps = 20;
                    }
                    app.act(Act::SaveSettings);
                    let kept = std::fs::read(&path).ok() == Some(other);
                    let told = app.settings.as_ref().is_some_and(|e| e.conflict);
                    self.check(
                        "if another instance changed the file, Save does not overwrite it and the \
                         draft is kept",
                        kept && told && app.dialog == Some(Dialog::Settings),
                    );
                    let _ = std::fs::write(&path, &bytes);
                }
                app.act(Act::Confirm(false));
                self.check(
                    "Cancel after the conflict: the window closed, and the file is as it was",
                    app.dialog.is_none() && file(app) == bytes,
                );
                self.next();
            }
            18 => {
                // Export: a fake folder picker; no real system dialog opens.
                let fake = std::sync::Arc::new(std::sync::Mutex::new(Fake::default()));
                app.shell = Backend::Fake(fake.clone());
                self.fake_shell = Some(fake);
                let dir = transfer_dir(app, "aktarim");
                let _ = std::fs::remove_dir_all(&dir);
                let _ = std::fs::create_dir_all(&dir);
                self.open_settings(app);
                if let Some(e) = self.editor(app) {
                    e.cat = Cat::Transfer;
                }
                app.act(Act::TransferPick(Mode::Export));
                app.act(Act::TransferPick(Mode::Export));
                self.check(
                    "export: a single folder picker opens",
                    self.fake(|f| f.picks) == 1,
                );
                self.answer(Pick::Chosen(dir.display().to_string()));
                app.draw();
                let path = dir.join(format!("{}.txt", transfer::EXPORT_NAME));
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let ok = app
                    .settings
                    .as_ref()
                    .and_then(|e| e.transfer.message.clone())
                    .is_some_and(|m| m.0);
                self.check(
                    "export: the file was written, with two profiles and the custom presets in it",
                    ok && text.contains(PROFILE)
                        && text.contains("Benim akciğer")
                        && text.contains("sablon_tusu="),
                );
                let leaks = [
                    "ORNEK", "sentetik", "Series", "Study", "\\", ":/", "UID", "1.2.", "lean-",
                ];
                self.check(
                    "the exported file contains no identity, path, series or UID",
                    !text.is_empty() && leaks.iter().all(|l| !text.contains(l)),
                );
                // A second export does not overwrite the existing one.
                app.act(Act::TransferPick(Mode::Export));
                self.answer(Pick::Chosen(dir.display().to_string()));
                app.draw();
                self.check(
                    "export: the existing file is not overwritten, and the new one is numbered",
                    std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str())
                        && dir
                            .join(format!("{}-2.txt", transfer::EXPORT_NAME))
                            .exists(),
                );
                // A corrupt file: no setting changes, and the reason is stated.
                let bad = transfer_dir(app, "aktarim_bozuk");
                let _ = std::fs::remove_dir_all(&bad);
                let _ = std::fs::create_dir_all(&bad);
                let _ = std::fs::write(
                    bad.join(format!("{}.txt", transfer::EXPORT_NAME)),
                    "surum=2\nprofil=1;A\nprofil=1;B\n",
                );
                let draft = app.settings.as_ref().map(|e| e.draft.clone());
                let (theme, bytes) = (crate::theme::current().name, file(app));
                app.act(Act::TransferPick(Mode::Import));
                self.answer(Pick::Chosen(bad.display().to_string()));
                app.draw();
                let refused = app.settings.as_ref().is_some_and(|e| {
                    e.transfer.preview.is_none()
                        && e.transfer.message.as_ref().is_some_and(|m| !m.0)
                        && Some(&e.draft) == draft.as_ref()
                        && !e.imported
                });
                self.check(
                    "corrupt import: rejected; draft, theme and file do not change",
                    refused && crate::theme::current().name == theme && file(app) == bytes,
                );
                self.settle_ui(app);
                self.next();
            }
            19 => {
                self.shot(app, "16_ice_aktarim_bozuk_dosya");
                // A valid file: a preview first, then into the draft on confirmation; Cancel undoes
                // everything.
                let good = transfer_dir(app, "aktarim_gecerli");
                let _ = std::fs::remove_dir_all(&good);
                let _ = std::fs::create_dir_all(&good);
                let _ = std::fs::write(
                    good.join(format!("{}.txt", transfer::EXPORT_NAME)),
                    "surum=2\nsablon=7;35.5;90.25;Deneme\nprofil=5;Aktarilan\ntema=compact\n\
                     arac_cubugu=open,|,pan\nolcek=999\n",
                );
                let (was, bytes, a) = (scene(app), file(app), counters(app));
                let look = (
                    crate::theme::current().name,
                    app.toolbar.render(),
                    app.profile,
                );
                app.act(Act::TransferPick(Mode::Import));
                self.answer(Pick::Chosen(good.display().to_string()));
                app.draw();
                let previewed = app.settings.as_ref().is_some_and(|e| {
                    e.transfer.preview.as_ref().is_some_and(|p| {
                        p.notes.len() == 1 && p.prefs.profiles.len() == 1 && p.version == 2
                    }) && !e.imported
                });
                self.check(
                    "import: a single file is previewed, an invalid field is explained, and \
                     nothing is applied yet",
                    previewed && crate::theme::current().name == look.0,
                );
                if let Some(e) = self.editor(app) {
                    e.take_import();
                }
                app.draw();
                self.check(
                    "import: after confirmation it is previewed in the draft (Compact, short \
                     toolbar); no file is written",
                    crate::theme::current().name == "compact"
                        && app.toolbar.render()
                            == "open,|,pan,|,settings,sheet,cinematic,vessel,endo,volumetry,|,save"
                        && file(app) == bytes
                        && scene(app) == was,
                );
                self.case = usize::from(counters(app).decodes == a.decodes);
                self.settle_ui(app);
                self.next();
            }
            20 => {
                self.shot(app, "17_ice_aktarim_taslakta");
                let bytes = file(app);
                let id = profile_id(app).unwrap_or_default();
                app.act(Act::Confirm(false));
                app.draw();
                self.check(
                    "import Cancel: profile, theme, toolbar and presets are as before; the file \
                     is the same; no decode",
                    app.dialog.is_none()
                        && app.profile == id
                        && crate::theme::current().name == "original"
                        && app.toolbar.render() == BAR
                        && presets::user().len() == 3
                        && file(app) == bytes
                        && self.case == 1,
                );
                // A saved import backs up the current file; this is tested here and then undone.
                let dir = app
                    .prefs
                    .path()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                    .unwrap_or_default();
                let backups = |dir: &std::path::Path| {
                    std::fs::read_dir(dir).map_or(0, |d| {
                        d.filter_map(|e| e.ok())
                            .filter(|e| e.file_name().to_string_lossy().contains(".yedek-"))
                            .count()
                    })
                };
                let had = backups(&dir);
                self.open_settings(app);
                app.act(Act::TransferPick(Mode::Import));
                self.answer(Pick::Chosen(
                    transfer_dir(app, "aktarim").display().to_string(),
                ));
                app.draw();
                let name = format!("{}.txt", transfer::EXPORT_NAME);
                if let Some(e) = self.editor(app) {
                    e.preview_import(&name);
                    e.take_import();
                }
                app.act(Act::SaveSettings);
                self.check(
                    "import save: the current file is backed up first, and the exported settings \
                     come back",
                    app.dialog.is_none()
                        && backups(&dir) == had + 1
                        && app.prefs.saved.profiles.len() == 2
                        && presets::user().len() == 3
                        && profile_id(app).is_some(),
                );
                self.check(
                    "after the import the session is on the start-up profile (General)",
                    app.profile == app.prefs.saved.default_profile,
                );
                self.write_named(app, "settings_write.json");
                self.finish(app);
            }
            _ => {}
        }
    }

    fn settings_read(&mut self, app: &mut App) {
        if self.step < 2 {
            self.settings_scene(app);
            return;
        }
        match self.step {
            2 => {
                self.check(
                    "second process: the file was read",
                    matches!(app.prefs.status, prefs::Status::Loaded(ref n) if n.is_empty()),
                );
                self.check(
                    "second process: series panel width 300",
                    app.series_width == 300,
                );
                // The second profile and its settings persist; the application starts with the
                // start-up profile.
                let id = profile_id(app).unwrap_or_default();
                self.check(
                    "second process: there are two profiles, and it started with the start-up \
                     profile General",
                    app.prefs.saved.profiles.len() == 2 && id != 0 && app.profile == 1,
                );
                let (was, a) = (scene(app), counters(app));
                app.act(Act::Profile(id));
                app.draw();
                let nobet = app.prefs.saved.profile(id).s.clone();
                self.check(
                    "second process: the toolbar order is the same after the restart",
                    app.toolbar.render() == BAR && nobet.toolbar.render() == BAR,
                );
                self.check(
                    "second process: the profile's middle button, wheel, W/L sensitivity, right \
                     button and overlays",
                    app.mouse.middle == Tool::Zoom
                        && app.mouse.wheel == prefs::WheelAct::Zoom
                        && app.mouse.window == 150
                        && app.right_tool == Tool::Pan
                        && app.overlay_set == prefs::Overlay::MINIMAL,
                );
                let lung = user_preset("Benim akciğer").unwrap_or_default();
                self.check(
                    "second process: the preset shortcut (F9) and the favorite persist",
                    nobet.keys.preset(lung) == Chord::parse("F9")
                        && nobet.favorites == [PresetRef::User(lung)],
                );
                press(app, ModifiersState::empty(), Key::Named(NamedKey::F9));
                self.check(
                    "second process: F9 applies the custom preset",
                    app.panes[0].look.window_level == Some((-600.5, 1500.0)),
                );
                app.panes[0].look = Default::default();
                self.shot(app, "07b_ikinci_surec_profil_nobet");
                app.act(Act::Profile(1));
                app.draw();
                let b = counters(app);
                self.check(
                    "second process: a profile switch does not disturb the scene and starts no \
                     decode",
                    scene(app) == was && a.decodes == b.decodes,
                );
                self.check(
                    "second process: Professional and 115%",
                    crate::theme::current().name == "professional"
                        && (app.ctx.zoom_factor() - 1.15).abs() < 1e-6,
                );
                // The saved shortcut works through the real key path; the old one is free.
                press(app, ModifiersState::empty(), Key::Character("y".into()));
                self.check("second process: Y → Zoom", app.tool == Tool::Zoom);
                self.check(
                    "second process: right button Angle, two-click distance",
                    app.right_tool == Tool::Measure(Kind::Angle) && app.click_length,
                );
                self.check(
                    "second process: measurement color Orange, thick; pen Magenta",
                    app.measure_color == prefs::COLORS[1].2
                        && app.measure_width == prefs::WIDTHS[2].2
                        && app.ink_style.color == prefs::COLORS[3].2,
                );
                let user = presets::user();
                let lung = user
                    .iter()
                    .find(|p| p.name == "Benim akciğer")
                    .map(|p| p.id);
                self.check(
                    "second process: three custom presets in order",
                    user.len() == 3 && user[2].name == "Beyin geniş",
                );
                if let Some(id) = lung {
                    app.act(Act::Preset(PresetRef::User(id)));
                }
                // The decimal preset is applied to the second pane.
                if let Some(d) = user.iter().find(|p| p.name.starts_with("Preset ")) {
                    app.activate(1);
                    app.act(Act::Preset(PresetRef::User(d.id)));
                    app.activate(0);
                }
                // A distance with the saved measurement color and thickness.
                app.act(Act::Tool(Tool::Measure(Kind::Length)));
                app.act(Act::ReturnToScroll);
                super::measure::draw(app, 0, (20.0, 30.0), (100.0, 90.0));
                self.wait();
                self.next();
            }
            3 => {
                self.check(
                    "second process: the custom W/L is in the drawn image",
                    app.panes[0].shown.as_ref().map(|s| s.window) == Some((-600.5, 1500.0)),
                );
                self.check(
                    "second process: the decimal preset (-42.75 / 351.25) is in the drawn image",
                    app.panes[1].shown.as_ref().map(|s| s.window) == Some(DECIMAL),
                );
                self.shot(app, "07_ikinci_surec_professional");
                // Compact and 100%: the main window and the narrow menu.
                self.open_settings(app);
                if let Some(e) = self.editor(app) {
                    e.s_mut().theme = "compact";
                    e.s_mut().scale = 100;
                }
                self.before = Some(counters(app));
                app.act(Act::SaveSettings);
                self.check(
                    "second process: Compact was saved",
                    crate::theme::current().name == "compact",
                );
                self.wait();
                self.next();
            }
            4 => {
                self.check("second process: scale 100%", app.ctx.zoom_factor() == 1.0);
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.check("Compact: started no decode", a.decodes == b.decodes);
                self.shot(app, "08_tema_compact_2x2");
                resize(app, 640.0, 420.0);
                self.pause = Some(std::time::Instant::now() + Duration::from_millis(900));
                self.next();
            }
            5 => {
                let opened = app.click("···") && app.menu_open();
                self.check("Compact narrow: the overflow menu opens", opened);
                self.shot(app, "09_compact_dar_menu");
                app.click("···");
                self.write_named(app, "settings_read.json");
                self.finish(app);
            }
            _ => {}
        }
    }

    /// "Open Folder" opens the picker directly; the selection is scanned with its subfolders. A
    /// fake picker is used, and no real system dialog opens.
    fn settings_open(&mut self, app: &mut App) {
        match self.step {
            0 => {
                resize(app, 1366.0, 768.0);
                let Some(target) = open_target(app) else {
                    return self.finish(app);
                };
                // The synthetic fixture is copied two levels below a folder whose name contains
                // Turkish letters and spaces.
                let deep = target.join("sub 1").join("sub 2");
                let _ = std::fs::create_dir_all(target.join("sub 1"));
                let made = fixture::planes()
                    .map_err(|e| e.to_string())
                    .and_then(|d| crate::copy_new(d.path(), &deep).map_err(|e| e.to_string()));
                self.check(
                    "the synthetic folder with Unicode and spaces was written",
                    made.is_ok(),
                );
                let fake = std::sync::Arc::new(std::sync::Mutex::new(Fake::default()));
                app.shell = Backend::Fake(fake.clone());
                self.fake_shell = Some(fake);
                press(app, ModifiersState::CONTROL, Key::Character("o".into()));
                let first = self.fake(|f| f.picks) == 1 && app.browse.is_some();
                self.check(
                    "Ctrl+O opens the folder picker directly; there is no intermediate form",
                    first && app.dialog.is_none(),
                );
                // While the picker is open, keys and a second command do not reach the viewer.
                press(app, ModifiersState::CONTROL, Key::Character("o".into()));
                press(app, ModifiersState::empty(), Key::Named(NamedKey::Escape));
                press(app, ModifiersState::empty(), Key::Named(NamedKey::Delete));
                app.act(Act::Open);
                self.check(
                    "a single picker at a time; keys do not leak",
                    self.fake(|f| f.picks) == 1 && app.browse.is_some() && app.dialog.is_none(),
                );
                self.answer(Pick::Cancelled);
                self.next();
            }
            1 => {
                self.check(
                    "picker cancelled: no study opens, no scan starts, and no error is shown",
                    app.browse.is_none()
                        && app.study.is_none()
                        && app.scanning.is_none()
                        && app.notice.is_empty(),
                );
                app.act(Act::Open);
                self.answer(Pick::Failed(
                    "The folder picker could not be used (0x80004005).".into(),
                ));
                self.next();
            }
            2 => {
                self.check(
                    "the picker error is in the status line, and no scan starts",
                    app.notice.contains("0x80004005") && app.scanning.is_none(),
                );
                app.recursive = false;
                app.act(Act::Open);
                let target = open_target(app).unwrap_or_default();
                self.answer(Pick::Chosen(target.display().to_string()));
                self.next();
            }
            3 => {
                if app.thumbs_pending() || app.study.is_none() {
                    if self.rest(20_000) {
                        self.check(
                            format!(
                                "the Unicode folder did not open within 20 s · dialog {:?} · \
                                 status {} · notice {}",
                                app.dialog, app.status, app.notice
                            ),
                            false,
                        );
                        self.write_named(app, "settings_open.json");
                        self.finish(app);
                    }
                    return;
                }
                let series = app.study.as_ref().map_or(0, |s| s.stacks().len());
                self.number("unicode_klasor_seri", series as f64);
                self.check(
                    "the selection starts the scan immediately; the series two levels down are \
                     always found",
                    series > 0 && app.dialog.is_none(),
                );
                self.shot(app, "12_unicode_klasor_acildi");
                self.write_named(app, "settings_open.json");
                self.finish(app);
            }
            _ => {}
        }
    }

    fn fake<T>(&self, read: impl FnOnce(&Fake) -> T) -> T {
        let fake = self.fake_shell.as_ref().expect("fake provider");
        read(&fake.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn answer(&self, pick: Pick) {
        if let Some(tx) = self
            .fake_shell
            .as_ref()
            .and_then(|f| f.lock().unwrap_or_else(|e| e.into_inner()).pending.take())
        {
            let _ = tx.send(pick);
        }
    }

    /// A file in the previous format (no profiles, `surum=1`) is read and moved into a single
    /// profile, and the first save backs up the old file and moves it to the new format.
    fn settings_old(&mut self, app: &mut App) {
        match self.step {
            0 => {
                let old = file(app);
                let text = old
                    .as_ref()
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                self.check(
                    "old file: version 1 was read and loaded without a warning",
                    text.contains("\nsurum=1\n")
                        && matches!(app.prefs.status, prefs::Status::Loaded(ref n) if n.is_empty())
                        && app.prefs.upgrades(),
                );
                let s = app.prefs.saved.s();
                let chord = commands()
                    .iter()
                    .position(|c| c.id == "tool.zoom")
                    .and_then(|i| s.keys.get(i));
                self.check(
                    "old file: theme, scale, shortcut, right button, measurement and preset were \
                     moved into a single profile",
                    app.prefs.saved.profiles.len() == 1
                        && app.prefs.saved.profiles[0].name == prefs::FIRST_PROFILE
                        && s.theme == "professional"
                        && s.scale == 115
                        && chord == Chord::parse("Y")
                        && s.right_tool == Tool::Measure(Kind::Angle)
                        && s.click_length
                        && s.series_width == 300
                        && s.measure_color == 1
                        && s.measure_width == 2
                        && s.ink_color == 3
                        && app.prefs.saved.plan_order
                        && presets::user().len() == 3
                        && (presets::user()[0].level, presets::user()[0].width) == DECIMAL
                        && user_preset("Benim akciğer") == Some(3),
                );
                self.check(
                    "old file: the new settings start with the old behavior (default toolbar, \
                     mouse, overlays)",
                    crate::theme::current().name == "professional"
                        && app.toolbar.is_default()
                        && app.mouse == prefs::Mouse::default()
                        && app.overlay_set == prefs::Overlay::STANDARD
                        && app.default_layout == (1, 1),
                );
                self.check(
                    "old file: it was not rewritten on its own at start-up",
                    file(app) == old,
                );
                self.case = old.as_ref().map_or(0, |b| b.len());
                self.open_settings(app);
                self.settle_ui(app);
                self.next();
            }
            1 => {
                self.shot(app, "18_eski_dosya_gecis_bildirimi");
                let old = file(app);
                if let Some(e) = self.editor(app) {
                    e.s_mut().cine_fps = 15;
                }
                app.act(Act::SaveSettings);
                let dir = app
                    .prefs
                    .path()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                    .unwrap_or_default();
                let kept = std::fs::read_dir(&dir).is_ok_and(|d| {
                    d.filter_map(|e| e.ok())
                        .filter(|e| e.file_name().to_string_lossy().contains(".yedek-"))
                        .any(|e| std::fs::read(e.path()).ok() == old)
                });
                let text = file(app)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                self.check(
                    "old file: the first save made a backup and moved to the new format",
                    kept && text.contains(&format!("\nsurum={}\n", prefs::FORMAT))
                        && text.contains("profil=1;")
                        && !app.prefs.upgrades(),
                );
                self.write_named(app, "settings_old.json");
                self.finish(app);
            }
            _ => {}
        }
    }

    /// An image of every settings section (1366×768, then 640×420 and 125% scale). The settings are
    /// not saved; a profile and a preset are added to the draft so that the sections fill with real
    /// content.
    fn settings_pages(&mut self, app: &mut App) {
        if self.step < 2 {
            self.settings_scene(app);
            return;
        }
        // Round: 0 = 1366×768, 1 = 640×420, 2 = 125% scale (1366×768).
        const ROUNDS: [&str; 3] = ["", "_dar", "_olcek125"];
        let pages = CATS.len();
        match self.step {
            2 => {
                self.open_settings(app);
                if let Some(e) = self.editor(app) {
                    let id = e
                        .submit(None, "Benim akciğer", "-600,5", "1500")
                        .unwrap_or_default();
                    let _ = e.submit(None, "Beyin geniş", "40", "120");
                    e.assign(Slot::Preset(id), Chord::parse("F9"));
                    e.set_favorite(PresetRef::User(id), true);
                    e.set_favorite(PresetRef::Builtin(6), true);
                    e.s_mut().mouse.window = 150;
                    e.begin_profile(Some(1));
                    e.set_profile_name(PROFILE);
                    let _ = e.confirm_profile();
                    if let Ok(layout) = crate::toolbar::Layout::parse(OLD_BAR) {
                        e.s_mut().toolbar = layout;
                    }
                    e.tool_pick = Some(4);
                    e.cat = CATS[0].0;
                }
                self.case = 0;
                self.settle_ui(app);
                self.next();
            }
            3 => {
                let (round, page) = (self.case / pages, self.case % pages);
                let cat = CATS[page].0;
                self.check(
                    format!("settings page is open: {}{}", CATS[page].1, ROUNDS[round]),
                    app.dialog == Some(Dialog::Settings)
                        && app.settings.as_ref().is_some_and(|e| e.cat == cat),
                );
                self.shot(
                    app,
                    &format!("s{:02}_{:?}{}", page + 1, cat, ROUNDS[round]).to_lowercase(),
                );
                self.case += 1;
                if self.case == pages * ROUNDS.len() {
                    self.goto(5);
                    return;
                }
                let (next_round, next_page) = (self.case / pages, self.case % pages);
                if next_round != round {
                    match next_round {
                        1 => resize(app, 640.0, 420.0),
                        _ => {
                            resize(app, 1366.0, 768.0);
                            if let Some(e) = self.editor(app) {
                                e.s_mut().scale = 125;
                            }
                        }
                    }
                    self.pause = Some(std::time::Instant::now() + Duration::from_millis(900));
                }
                if let Some(e) = self.editor(app) {
                    e.cat = CATS[next_page].0;
                }
                self.goto(4);
            }
            4 => {
                // The section changed: let one frame be drawn, then take the image.
                self.settle_ui(app);
                self.goto(3);
            }
            5 => {
                // Search: the settings that match with Turkish letter folding, in a single list.
                if let Some(e) = self.editor(app) {
                    e.s_mut().scale = 100;
                    e.search = "teker".into();
                }
                self.settle_ui(app);
                self.next();
            }
            6 => {
                self.shot(app, "s14_arama_teker");
                // `next()` resets the counter; the starting present count is written after it.
                let mark = app.presents() as usize;
                self.next();
                self.n = mark;
            }
            7 => {
                if !self.rest(1500) {
                    return;
                }
                // While Settings is open and the draft is not changing, the preview produces no
                // work and the window is not repainted.
                let extra = app.presents() as usize - self.n;
                self.number("ayarlar_acik_1_5_saniye_sunum", extra as f64);
                self.check(
                    "no continuous idle repaint while Settings is open",
                    extra <= 2,
                );
                let bytes = file(app);
                app.act(Act::Confirm(false));
                app.draw();
                self.check(
                    "page round: profile, theme and file did not change after Cancel",
                    app.dialog.is_none()
                        && app.prefs.saved.profiles.len() == 1
                        && crate::theme::scale() == 100
                        && file(app) == bytes,
                );
                self.write_named(app, "settings_pages.json");
                self.finish(app);
            }
            _ => {}
        }
    }

    fn settings_broken(&mut self, app: &mut App) {
        match self.step {
            0 => {
                let before = file(app);
                self.check(
                    "corrupt / future file: the application opened with the defaults",
                    matches!(
                        app.prefs.status,
                        prefs::Status::Corrupt(_)
                            | prefs::Status::Future(_)
                            | prefs::Status::TooLarge(_)
                    ) && crate::theme::current().name == "original"
                        && app.keys == crate::commands::Keymap::default(),
                );
                self.case = before.as_ref().map_or(0, |b| b.len());
                self.open_settings(app);
                self.settle_ui(app);
                self.next();
            }
            1 => {
                self.shot(app, "10_bozuk_dosya_uyarisi");
                app.act(Act::Confirm(false));
                self.check(
                    "corrupt / future file: it was not overwritten on its own",
                    file(app).is_some_and(|b| b.len() == self.case),
                );
                self.write_named(app, "settings_broken.json");
                self.finish(app);
            }
            _ => {}
        }
    }
}
