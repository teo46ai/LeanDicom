//! Updates in the viewer: the check, the dialog and the handover to `lean-update`.
//!
//! The program contacts GitHub only after "Check for Updates…" or, if the person has switched it
//! on, once a day after the first picture. Download and installation each need their own click.
//! The exchange of the files happens in `finish`, after the windows are closed.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

use lean_update::swap::{self, Place, Prepared};
use lean_update::{Error, Offer, Source, Version, keys, platform};
use winit::event_loop::EventLoopProxy;

use crate::app::{App, Dialog, Ev};
use crate::theme::{self, M, P};

/// Beside the settings and not in them: older versions keep reading their settings file.
const FILE_NAME: &str = "guncelleme.txt";
const PRIVACY: &str = "The check asks GitHub for the latest release. GitHub sees your IP address, \
                       as with any web page; no patient data, file paths or usage data are sent.";

pub fn current() -> Version {
    // A test needs two versions of the program from one source tree.
    #[cfg(feature = "update-test")]
    if let Some(v) = option_env!("LEANDICOM_TEST_VERSION").and_then(Version::parse) {
        return v;
    }
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is major.minor.patch")
}

/// The choices of this person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Choices {
    /// Look once a day. Off until the person switches it on.
    auto: bool,
    /// Day of the last automatic check, counted from 1970.
    day: u64,
    skip: Option<Version>,
}

impl Choices {
    fn read(text: &str) -> Self {
        let mut out = Self::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("auto", v)) => out.auto = v == "1",
                Some(("day", v)) => out.day = v.parse().unwrap_or(0),
                Some(("skip", v)) => out.skip = Version::parse(v),
                _ => {}
            }
        }
        out
    }

    fn text(self) -> String {
        let skip = self.skip.map_or_else(String::new, |v| v.to_string());
        format!(
            "auto={}\nday={}\nskip={skip}\n",
            u8::from(self.auto),
            self.day
        )
    }
}

pub enum State {
    Idle,
    Checking,
    UpToDate,
    Offered(Offer),
    Loading(Offer),
    Ready(Offer, Prepared),
    Failed(String, Option<Offer>),
}

pub enum Event {
    Checked {
        /// The person asked; an automatic check stays silent about problems.
        asked: bool,
        result: lean_update::Result<Option<Offer>>,
    },
    Progress,
    Loaded(Offer, lean_update::Result<Prepared>),
}

pub struct Updates {
    pub state: State,
    choices: Choices,
    file: Option<PathBuf>,
    /// The dialog below this one (Settings).
    pub back: Option<Dialog>,
    cancel: Arc<AtomicBool>,
    /// Bytes loaded and bytes in all.
    loaded: Arc<[AtomicU64; 2]>,
    /// "Restart and Install" was chosen; `finish` installs after the event loop.
    restart: bool,
    /// The first picture has been handled (start report, recovery, daily check).
    started: bool,
}

impl Updates {
    pub fn new(dir: Option<&Path>) -> Self {
        let file = dir.map(|d| d.join(FILE_NAME));
        let choices = file
            .as_ref()
            .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() <= 256))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map_or_else(Choices::default, |t| Choices::read(&t));
        Self {
            state: State::Idle,
            choices,
            file,
            back: None,
            cancel: Arc::default(),
            loaded: Arc::default(),
            restart: false,
            started: false,
        }
    }

    pub fn auto(&self) -> bool {
        self.choices.auto
    }

    pub fn can_remember(&self) -> bool {
        self.file.is_some()
    }

    /// A failure is not an error of the program: the choice then holds for this session.
    fn keep(&self) {
        let Some(path) = &self.file else { return };
        let part = path.with_extension(format!("{}.tmp", std::process::id()));
        let written = path
            .parent()
            .is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::write(&part, self.choices.text()).is_ok()
            && std::fs::rename(&part, path).is_ok();
        if !written {
            let _ = std::fs::remove_file(part);
        }
    }

    fn busy(&self) -> bool {
        matches!(self.state, State::Checking | State::Loading(_))
    }
}

fn source() -> Source {
    #[cfg(feature = "update-test")]
    if let Ok(base) = std::env::var("LEANDICOM_TEST_UPDATES") {
        return Source::local(&base);
    }
    Source::github()
}

fn today() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

/// Runs `work` on its own thread and sends what it returns to the event loop.
fn spawn(proxy: &EventLoopProxy<Ev>, work: impl FnOnce() -> Event + Send + 'static) -> bool {
    let proxy = proxy.clone();
    std::thread::Builder::new()
        .name("update".into())
        .spawn(move || {
            let _ = proxy.send_event(Ev::Update(Box::new(work())));
        })
        .is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Open the dialog and ask GitHub.
    Check,
    Auto(bool),
    Download,
    CancelDownload,
    Restart,
    Later,
    Skip,
    Page,
}

impl App {
    pub fn update_step(&mut self, step: Step) {
        match step {
            Step::Check => {
                if self.dialog != Some(Dialog::Update) {
                    self.updates.back = self.dialog.replace(Dialog::Update);
                }
                if !self.updates.busy() && !matches!(self.updates.state, State::Ready(..)) {
                    self.update_check(true);
                }
            }
            Step::Auto(on) => {
                self.updates.choices.auto = on;
                self.updates.keep();
            }
            Step::Download => self.update_download(),
            Step::CancelDownload => self.updates.cancel.store(true, Ordering::Relaxed),
            Step::Restart => {
                if matches!(self.updates.state, State::Ready(..)) && !self.export_busy() {
                    self.updates.restart = true;
                    self.exit = true;
                }
            }
            Step::Skip | Step::Later => {
                if let (Step::Skip, State::Offered(o)) = (step, &self.updates.state) {
                    self.updates.choices.skip = Some(o.version);
                    self.updates.keep();
                }
                self.dialog = self.updates.back.take();
            }
            Step::Page => {
                let page = match &self.updates.state {
                    State::Offered(o)
                    | State::Loading(o)
                    | State::Ready(o, _)
                    | State::Failed(_, Some(o)) => o.page(),
                    _ => format!("{}/releases", lean_update::REPOSITORY),
                };
                // The browser may take a moment; the window does not wait for it.
                std::thread::spawn(move || platform::open_page(&page));
            }
        }
        self.redraw();
    }

    fn update_check(&mut self, asked: bool) {
        self.updates.state = State::Checking;
        self.updates.cancel = Arc::default();
        let cancel = self.updates.cancel.clone();
        if !spawn(&self.proxy, move || Event::Checked {
            asked,
            result: lean_update::check(&source(), current(), &|| cancel.load(Ordering::Relaxed)),
        }) {
            self.updates.state = State::Failed("The check could not be started.".into(), None);
        }
    }

    fn update_download(&mut self) {
        let offer = match &self.updates.state {
            State::Offered(o) | State::Failed(_, Some(o)) => o.clone(),
            _ => return,
        };
        let Some(place) = Place::of_this_program() else {
            return;
        };
        self.updates.cancel = Arc::default();
        self.updates.loaded = Arc::default();
        let (cancel, loaded) = (self.updates.cancel.clone(), self.updates.loaded.clone());
        self.updates.state = State::Loading(offer.clone());
        let progress = self.proxy.clone();
        let work = move || {
            let shown = std::cell::Cell::new(u64::MAX);
            let result = swap::prepare(
                &source(),
                &offer,
                current(),
                &place,
                &|| cancel.load(Ordering::Relaxed),
                &|done, all| {
                    loaded[0].store(done, Ordering::Relaxed);
                    loaded[1].store(all, Ordering::Relaxed);
                    // One redraw per percent.
                    let percent = done * 100 / all.max(1);
                    if shown.replace(percent) != percent {
                        let _ = progress.send_event(Ev::Update(Box::new(Event::Progress)));
                    }
                },
            );
            Event::Loaded(offer, result)
        };
        if !spawn(&self.proxy, work) {
            self.updates.state = State::Failed("The download could not be started.".into(), None);
        }
    }

    pub fn update_event(&mut self, event: Event) {
        let open = self.dialog == Some(Dialog::Update);
        match event {
            Event::Progress => {}
            Event::Checked { asked, result } => {
                self.updates.state = match result {
                    Ok(Some(o)) => {
                        if !asked && self.updates.choices.skip != Some(o.version) {
                            self.status = format!(
                                "LeanDicom {} is available: Settings › About › Check for Updates…",
                                o.version
                            );
                        }
                        State::Offered(o)
                    }
                    Ok(None) | Err(Error::NoRelease) => State::UpToDate,
                    // An automatic check that fails (no network) says nothing.
                    Err(_) if !asked && !open => State::Idle,
                    Err(Error::Cancelled) => State::Idle,
                    Err(e) => State::Failed(format!("The check failed: {e}."), None),
                };
            }
            Event::Loaded(offer, result) => {
                self.updates.state = match result {
                    Ok(p) => {
                        self.status = format!("LeanDicom {} is ready to install.", offer.version);
                        State::Ready(offer, p)
                    }
                    Err(Error::Cancelled) => State::Offered(offer),
                    Err(e) => State::Failed(
                        format!("The update was not installed: {e}. Nothing was changed."),
                        Some(offer),
                    ),
                };
            }
        }
        #[cfg(feature = "update-test")]
        self.update_drive();
        self.redraw();
    }

    /// Once, after the first presented picture.
    pub fn update_service(&mut self) {
        if self.updates.started || self.presents() == 0 {
            return;
        }
        self.updates.started = true;
        let place = Place::of_this_program();
        #[cfg(feature = "update-test")]
        if std::env::var_os("LEANDICOM_TEST_HANG").is_some() && self.options.after_update.is_some()
        {
            return;
        }
        if let Some(token) = self.options.after_update.take() {
            if let Some(place) = place {
                swap::report_started(&place, &token);
                let rest = std::thread::spawn(move || swap::settle(&place, current()));
                #[cfg(feature = "update-test")]
                let _ = rest.join();
                #[cfg(not(feature = "update-test"))]
                drop(rest);
            }
            self.status = format!("LeanDicom was updated to version {}.", current());
            #[cfg(feature = "update-test")]
            self.update_log("started after the update");
        } else if self.options.first_notice {
            if self.options.update_failed {
                self.notice =
                    "The update did not start, so the previous version was put back.".into();
            }
            if let Some(place) = place {
                std::thread::spawn(move || swap::recover(&place, current()));
            }
            #[cfg(feature = "update-test")]
            if self.options.update_failed {
                self.update_log("started again after a failure");
            } else if std::env::var_os("LEANDICOM_TEST_LOG").is_some() {
                self.update_step(Step::Check);
            }
            let day = today();
            if self.updates.choices.auto && self.updates.choices.day != day {
                self.updates.choices.day = day;
                self.updates.keep();
                self.update_check(false);
            }
        }
        self.redraw();
    }

    /// TEST: takes every step a person would click, through the same entry points.
    #[cfg(feature = "update-test")]
    fn update_drive(&mut self) {
        if std::env::var_os("LEANDICOM_TEST_LOG").is_none() {
            return;
        }
        match &self.updates.state {
            State::Offered(_) => self.update_step(Step::Download),
            State::Ready(..) => self.update_step(Step::Restart),
            State::UpToDate => self.update_log("up to date"),
            State::Failed(why, _) => {
                let why = why.clone();
                self.update_log(&why);
            }
            _ => {}
        }
    }

    /// TEST: one line for the driver of the test; then the program ends.
    #[cfg(feature = "update-test")]
    fn update_log(&mut self, line: &str) {
        use std::io::Write;
        if let Some(path) = std::env::var_os("LEANDICOM_TEST_LOG")
            && let Ok(mut f) = std::fs::File::options()
                .append(true)
                .create(true)
                .open(path)
        {
            let _ = writeln!(f, "{} {line}", current());
            self.exit = true;
        }
    }

    /// Takes the prepared update out for `finish`; `None` when the program just ends.
    pub fn take_update(&mut self) -> Option<Prepared> {
        self.updates.cancel.store(true, Ordering::Relaxed);
        match std::mem::replace(&mut self.updates.state, State::Idle) {
            State::Ready(_, p) if self.updates.restart => Some(p),
            _ => None,
        }
    }
}

/// After the windows are closed: replaces the files and starts the new version, or the old one
/// again if that failed.
pub fn finish(prepared: Prepared) -> bool {
    match prepared.apply() {
        Ok(()) => true,
        Err(e) => {
            eprintln!("update: {e}");
            Prepared::start_again();
            false
        }
    }
}

/// The part of the About page.
pub fn about(updates: &Updates, ui: &mut egui::Ui, acts: &mut Vec<crate::app::Act>) {
    use crate::app::Act;
    ui.add_space(M.space[2]);
    ui.label(egui::RichText::new("Updates").color(P.text));
    let text = match &updates.state {
        State::Offered(o) => format!("Version {} is available…", o.version),
        State::Loading(_) => "Downloading…".into(),
        State::Ready(o, _) => format!("Install Version {}…", o.version),
        _ => "Check for Updates…".to_owned(),
    };
    if ui.add(theme::secondary(&text)).clicked() {
        acts.push(Act::Update(Step::Check));
    }
    let mut auto = updates.auto();
    let box_ = egui::Checkbox::new(&mut auto, "Look for a new version once a day");
    if ui.add_enabled(updates.can_remember(), box_).changed() {
        acts.push(Act::Update(Step::Auto(auto)));
    }
    let hint = format!(
        "Off by default. {PRIVACY} Nothing is downloaded or installed without a click. This choice \
         is kept at once."
    );
    ui.label(egui::RichText::new(hint).size(M.font_small).color(P.muted));
}

fn size(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

pub fn dialog(app: &App, ctx: &egui::Context, acts: &mut Vec<crate::app::Act>) {
    let u = &app.updates;
    let mut step = None;
    egui::Modal::new(egui::Id::unique("update")).show(ctx, |ui| {
        ui.set_width(440.0);
        theme::dialog_title(ui, "Updates");
        let line = |ui: &mut egui::Ui, t: String| {
            ui.add(egui::Label::new(egui::RichText::new(t).color(P.text)).wrap());
        };
        let small = |ui: &mut egui::Ui, t: &str| {
            let t = egui::RichText::new(t).size(M.font_small).color(P.muted);
            ui.add(egui::Label::new(t).wrap());
        };
        line(ui, format!("Installed version: {}", current()));
        let can_install = !keys::trusted().is_empty();
        // (label, step, main button)
        let mut buttons: Vec<(&str, Step, bool)> = Vec::new();
        match &u.state {
            State::Idle => {
                small(ui, PRIVACY);
                buttons.push(("Check Now", Step::Check, true));
            }
            State::Checking => line(ui, "Asking GitHub for the latest release…".into()),
            State::UpToDate => line(ui, "No newer version has been published.".into()),
            State::Offered(o) => {
                line(
                    ui,
                    format!("New version: {} · download {}", o.version, size(o.size)),
                );
                if !o.news.trim().is_empty() {
                    ui.add_space(M.space[1]);
                    egui::ScrollArea::vertical()
                        .max_height(180.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let news = egui::RichText::new(o.news.trim()).color(P.text_secondary);
                            ui.add(egui::Label::new(news).wrap());
                        });
                    ui.add_space(M.space[1]);
                }
                if can_install && o.installable {
                    small(
                        ui,
                        "The signature and every file are checked before anything is replaced. \
                         Your settings are kept.",
                    );
                    buttons.push(("Download and Install", Step::Download, true));
                } else {
                    small(
                        ui,
                        "This version cannot be installed from here; use the release page.",
                    );
                }
                buttons.push(("View Release", Step::Page, false));
                buttons.push(("Skip This Version", Step::Skip, false));
            }
            State::Loading(o) => {
                let [done, all] = [0, 1].map(|i| u.loaded[i].load(Ordering::Relaxed));
                line(
                    ui,
                    format!(
                        "Downloading version {}: {} of {}",
                        o.version,
                        size(done),
                        size(all)
                    ),
                );
                ui.add(egui::ProgressBar::new(done as f32 / all.max(1) as f32));
                small(
                    ui,
                    "You can keep working; closing this window does not stop the download.",
                );
                buttons.push(("Cancel Download", Step::CancelDownload, false));
            }
            State::Ready(o, _) => {
                line(
                    ui,
                    format!("Version {} is downloaded and verified.", o.version),
                );
                line(
                    ui,
                    "LeanDicom closes, replaces its files and starts again. Open studies are \
                     closed; measurements, drawings and unsaved settings are not kept."
                        .into(),
                );
                if app.export_busy() {
                    small(
                        ui,
                        "A save is in progress. Installing is possible when it is finished.",
                    );
                } else {
                    buttons.push(("Restart and Install", Step::Restart, true));
                }
            }
            State::Failed(why, offer) => {
                line(ui, why.clone());
                small(
                    ui,
                    "You can also download the ZIP from the release page and unpack it over the \
                     program folder while LeanDicom is closed.",
                );
                buttons.push(match offer {
                    Some(_) => ("Try Again", Step::Download, true),
                    None => ("Try Again", Step::Check, true),
                });
                buttons.push(("View Release", Step::Page, false));
            }
        }
        theme::dialog_footer(ui, |ui| {
            let later = match u.state {
                State::Offered(_) | State::Ready(..) => "Later",
                _ => "Close",
            };
            for (label, s, main) in buttons {
                let b = if main {
                    theme::primary(label)
                } else {
                    theme::secondary(label)
                };
                if ui.add(b).clicked() {
                    step = Some(s);
                }
            }
            if ui.add(theme::secondary(later)).clicked() {
                step = Some(Step::Later);
            }
        });
    });
    if let Some(s) = step {
        acts.push(crate::app::Act::Update(s));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choices_are_kept_and_off_by_default() {
        assert_eq!(Choices::read(""), Choices::default());
        assert!(!Choices::default().auto);
        let c = Choices {
            auto: true,
            day: 20_000,
            skip: Some(Version(0, 1, 2)),
        };
        assert_eq!(Choices::read(&c.text()), c);
        assert_eq!(
            Choices::read("auto=yes\nday=x\nskip=1\n\0"),
            Choices::default()
        );
    }

    #[test]
    fn the_program_version_can_be_compared() {
        assert_eq!(current().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
