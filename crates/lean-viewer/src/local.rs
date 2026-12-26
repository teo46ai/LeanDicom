//! `--local-smoke`: runs the synthetic folder IT GENERATES ITSELF through the real local open path
//! (scan, selection, decode, preview) in a window, checks it and writes the times. It accepts no
//! user folder. The times are request → present call measured on the UI thread; they include
//! waiting for the display refresh.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use winit::event_loop::ControlFlow;

use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture::{self, MATRIX};

const STEP_LIMIT: Duration = Duration::from_secs(120);
const SCROLL: usize = 40;

#[derive(Clone, Copy)]
enum Step {
    Start,
    Choose,
    Pick(usize),
    Slice(usize, usize),
    Thumbs,
    Cancel,
    AfterCancel,
    CloseWhileScanning,
    BadPath,
    Recursive,
    Changed,
    ChangedResult,
    Conflict,
    ConflictResult,
    FirstImage,
    MeasureThumbs,
    Scroll(usize),
    Done,
}

pub struct LocalCheck {
    name: String,
    files: Option<DemoDir>,
    other: Option<DemoDir>,
    step: Step,
    since: Instant,
    checks: Vec<(String, bool)>,
    numbers: Vec<(&'static str, f64)>,
    scroll: Vec<f64>,
    opened_at: Instant,
    generation: u64,
    restore: Option<(PathBuf, Vec<u8>)>,
}

fn settled(app: &App) -> bool {
    app.scanning.is_none()
        && matches!((&app.pane().wanted, &app.pane().shown), (Some(w), Some(s))
            if s.request.seq == w.seq && app.presented_seq == w.seq)
}

impl LocalCheck {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            files: None,
            other: None,
            step: Step::Start,
            since: Instant::now(),
            checks: Vec::new(),
            numbers: Vec::new(),
            scroll: Vec::new(),
            opened_at: Instant::now(),
            generation: 0,
            restore: None,
        }
    }

    fn check(&mut self, name: impl Into<String>, ok: bool) {
        self.checks.push((name.into(), ok));
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.since = Instant::now();
    }

    fn open(&mut self, app: &mut App, path: PathBuf) {
        app.path_text = path.display().to_string();
        self.opened_at = Instant::now();
        app.act(Act::OpenPath);
    }

    fn dir(&self) -> PathBuf {
        self.files
            .as_ref()
            .map(|d| d.path().to_path_buf())
            .unwrap_or_default()
    }

    fn ms(&self) -> f64 {
        self.opened_at.elapsed().as_secs_f64() * 1000.0
    }

    /// The slices to check in stack `i` of the matrix.
    fn picks(i: usize) -> [usize; 3] {
        let n = MATRIX.get(i).map_or(3, |m| m.1);
        [0, n / 2, n - 1]
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        if self.since.elapsed() > STEP_LIMIT {
            self.check("step timed out", false);
            self.finish(app);
            return ControlFlow::Poll;
        }
        let matrix = self.name == "matrix";
        match self.step {
            Step::Start if app.presenter.is_some() && app.fonts_ready() => {
                match fixture::by_name(&self.name) {
                    Some(Ok(dir)) => {
                        self.files = Some(dir);
                        self.check("no demo at start-up, an empty screen", app.study.is_none());
                        // Subfolders are on by default; the box is turned off for this open (this
                        // open only).
                        app.recursive = false;
                        let path = self.dir();
                        self.open(app, path);
                        self.go(if matrix {
                            Step::Choose
                        } else {
                            Step::FirstImage
                        });
                    }
                    _ => {
                        self.check("fixture written", false);
                        self.finish(app);
                    }
                }
            }
            Step::Choose if app.scanning.is_none() && !app.tabs.is_empty() => {
                // Two studies become two tabs, and the first opens on its own (no selection
                // dialog).
                self.check(
                    "two studies, two tabs, the first one open",
                    app.tabs.len() == 2 && app.tab == Some(0) && app.study.is_some(),
                );
                self.check(
                    "the subfolder box returns to the default after the open",
                    app.recursive,
                );
                let pending = app.tabs.first();
                self.check(
                    "two corrupt files are counted",
                    pending.is_some_and(|p| {
                        let c = p.study.parts()[0].catalog.counts;
                        c.unsupported + c.invalid + c.failed + c.skipped == 2
                    }),
                );
                self.check(
                    "a compressed series shows as a card that cannot be displayed",
                    pending.is_some_and(|p| {
                        p.study
                            .stacks()
                            .iter()
                            .any(|s| !s.displayable && s.notes == ["unsupported pixel format"])
                    }),
                );
                app.act(Act::Tab(0));
                self.go(Step::Pick(0));
            }
            Step::Pick(0) if settled(app) => {
                let stacks: Vec<(String, usize, bool)> =
                    app.study.as_ref().map_or_else(Vec::new, |s| {
                        s.stacks()
                            .iter()
                            .map(|s| (s.label.clone(), s.slices.len(), s.displayable))
                            .collect()
                    });
                let shown: Vec<_> = stacks.iter().filter(|s| s.2).collect();
                self.check("ten displayable stacks", shown.len() == 10);
                for (i, (name, slices, _)) in MATRIX.iter().enumerate().take(8) {
                    self.check(
                        format!("{name}: card name and slice count"),
                        stacks
                            .get(i)
                            .is_some_and(|s| s.0 == *name && s.1 == *slices),
                    );
                }
                self.check(
                    "two frames of reference are separate cards",
                    stacks.get(8).is_some_and(|s| s.0 == "Series 9 · 1")
                        && stacks.get(9).is_some_and(|s| s.0 == "Series 9 · 2"),
                );
                self.go(Step::Slice(0, 0));
                app.set_slice(0);
                app.request(true);
            }
            Step::Pick(i) if app.pane().series == i && settled(app) => {
                self.go(Step::Slice(i, 0));
                app.request(true);
            }
            Step::Slice(i, n) if settled(app) => {
                let want = Self::picks(i)[n];
                if app.pane().slice != want {
                    app.set_slice(want as i64);
                    app.request(true);
                } else if app
                    .pane()
                    .shown
                    .as_ref()
                    .is_some_and(|s| s.reference.is_some())
                {
                    self.verify_slice(app, i, want);
                    if n < 2 {
                        self.go(Step::Slice(i, n + 1));
                    } else if i + 1 < MATRIX.len() {
                        app.select_series(i + 1);
                        self.go(Step::Pick(i + 1));
                    } else {
                        app.select_series(0);
                        self.go(Step::Thumbs);
                    }
                } else {
                    app.request(true);
                }
            }
            Step::Thumbs if settled(app) && !app.thumbs_pending() && app.thumbs_made > 0 => {
                self.check(
                    "the visible stacks have previews",
                    app.thumbs.values().filter(|t| t.texture.is_some()).count() >= 5,
                );
                self.generation = app.study_gen;
                let path = self.dir();
                self.open(app, path);
                app.act(Act::CancelScan);
                self.go(Step::Cancel);
            }
            Step::Cancel if self.since.elapsed() > Duration::from_millis(800) => {
                self.go(Step::AfterCancel);
            }
            Step::AfterCancel => {
                self.check(
                    "a cancelled scan is not applied, and the previous study stays open",
                    app.study_gen == self.generation
                        && app.tabs.len() == 2
                        && app.scanning.is_none()
                        && app.pane().shown.is_some()
                        && app.notice.contains("cancelled"),
                );
                let path = self.dir();
                self.open(app, path.clone());
                self.open(app, path);
                app.close_study();
                self.go(Step::CloseWhileScanning);
            }
            Step::CloseWhileScanning if self.since.elapsed() > Duration::from_millis(1500) => {
                self.check(
                    "close during a scan: the late result does not appear",
                    app.study.is_none()
                        && app.pane().shown.is_none()
                        && app.tabs.is_empty()
                        && app.dialog.is_none()
                        && app.scanning.is_none(),
                );
                let path = self.dir().join("yok");
                self.open(app, path);
                self.go(Step::BadPath);
            }
            Step::BadPath if app.scanning.is_none() => {
                self.check(
                    "a missing folder gives a clear message without the path",
                    app.notice.contains("not found") && !app.notice.contains("yok\\"),
                );
                app.recursive = true;
                let path = self.dir();
                self.open(app, path);
                self.go(Step::Recursive);
            }
            Step::Recursive if app.scanning.is_none() && !app.tabs.is_empty() => {
                let with_sub = app
                    .tabs
                    .first()
                    .is_some_and(|p| p.study.stacks().iter().any(|s| s.label == "Series 30"));
                self.check(
                    "a subfolder is scanned only while the preference is on",
                    with_sub,
                );
                app.act(Act::Tab(0));
                self.go(Step::Changed);
            }
            Step::Changed if settled(app) => {
                // Change the file of a slice that has not been displayed, after indexing.
                let path = self.dir().join("s1-1-1-00000.dcm");
                let other = std::fs::read(self.dir().join("s1-2-1-00000.dcm"));
                match (std::fs::read(&path), other) {
                    (Ok(original), Ok(other)) if std::fs::write(&path, &other).is_ok() => {
                        self.restore = Some((path, original));
                        app.set_slice(6);
                        self.go(Step::ChangedResult);
                    }
                    _ => {
                        self.check("the changed source could be prepared", false);
                        self.go(Step::Conflict);
                    }
                }
            }
            Step::ChangedResult if !app.failures.is_empty() => {
                self.check(
                    "a source changed after indexing is not shown",
                    app.pane().shown.is_none(),
                );
                app.failures.clear();
                if let Some((path, original)) = self.restore.take() {
                    let _ = std::fs::write(path, original);
                }
                self.go(Step::Conflict);
            }
            Step::Conflict => match fixture::conflict() {
                Ok(dir) => {
                    let path = dir.path().to_path_buf();
                    self.other = Some(dir);
                    // A new folder does not replace the open tab (as in C++); the conflict opens on
                    // its own.
                    app.close_study();
                    self.open(app, path);
                    self.go(Step::ConflictResult);
                }
                Err(_) => {
                    self.check("the conflict fixture was written", false);
                    self.finish(app);
                }
            },
            Step::ConflictResult if app.scanning.is_none() && app.study.is_some() => {
                let conflicted = app
                    .study
                    .as_ref()
                    .is_some_and(|s| s.stacks().iter().any(|s| s.conflict));
                self.check(
                    "an identity conflict does not open on its own",
                    conflicted && app.pane().wanted.is_none() && app.pane().shown.is_none(),
                );
                self.finish(app);
            }
            Step::FirstImage if settled(app) => {
                self.numbers.push(("first_image_ms", self.ms()));
                if let Some(at) = app.times.study_ready {
                    let asked = self.opened_at.duration_since(app.start).as_secs_f64() * 1000.0;
                    self.numbers.push(("scan_ms", at - asked));
                }
                self.numbers
                    .push(("decodes_at_first_image", app.physical_decodes as f64));
                self.go(Step::MeasureThumbs);
            }
            Step::MeasureThumbs if !app.thumbs_pending() && app.thumbs_made > 0 => {
                self.numbers.push(("thumbs_ms", self.ms()));
                self.numbers.push(("thumbs_made", app.thumbs_made as f64));
                self.go(Step::Scroll(0));
                self.opened_at = Instant::now();
            }
            Step::Scroll(n) if settled(app) => {
                if n > 0 {
                    self.scroll.push(self.ms());
                }
                let slices = app.slices();
                if n < SCROLL && slices > 1 {
                    self.opened_at = Instant::now();
                    let next = (n + 1) % slices;
                    app.set_slice(next as i64);
                    self.go(Step::Scroll(n + 1));
                } else {
                    self.finish(app);
                }
            }
            Step::Done => return ControlFlow::Wait,
            _ => {}
        }
        ControlFlow::wait_duration(Duration::from_millis(2))
    }

    fn verify_slice(&mut self, app: &App, i: usize, k: usize) {
        let Some(shown) = &app.pane().shown else {
            return;
        };
        let name = app
            .study
            .as_ref()
            .and_then(|s| s.stacks().get(i))
            .map_or_else(String::new, |s| s.label.clone());
        let mark = shown
            .reference
            .as_ref()
            .map(|g| fixture::read_mark(g, shown.columns as usize));
        let right = MATRIX.get(i).map_or(Some('L'), |m| m.2);
        let mut ok = shown.request.slice == k && shown.request.series == i && shown.right == right;
        if i == 7 {
            // A series without a window: the gray value depends on the automatic window, so the
            // marker is not read.
            ok &= shown.auto_window;
        } else {
            ok &= mark == Some(k) && !shown.auto_window;
        }
        if i == 5 {
            ok &= shown.spacing == (0.4, 0.8);
        }
        self.check(
            format!("{name} slice {}: pixels, orientation, identity", k + 1),
            ok,
        );
    }

    fn finish(&mut self, app: &mut App) {
        self.numbers
            .push(("physical_decodes", app.physical_decodes as f64));
        self.numbers
            .push(("peak_reserved_bytes", app.peak_reserved as f64));
        self.scroll.sort_by(f64::total_cmp);
        let n = self.scroll.len();
        if n > 0 {
            self.numbers.push(("scroll_samples", n as f64));
            self.numbers.push(("scroll_p50_ms", self.scroll[n / 2]));
            self.numbers
                .push(("scroll_p95_ms", self.scroll[(n * 95 / 100).min(n - 1)]));
        }
        app.close_study();
        self.go(Step::Done);
        app.exit = true;
    }

    /// (JSON, did it pass).
    pub fn report(&self, app: &App, adapter: &str, leaked: u64) -> (String, bool) {
        let pass = self.checks.iter().all(|c| c.1) && app.failures.is_empty() && leaked == 0;
        let mut out = format!(
            "{{\n \"fixture\": \"{}\",\n \"adapter\": \"{adapter}\",\n \"pass\": {pass},\n \"leaked_bytes\": {leaked},\n",
            self.name
        );
        for (name, value) in &self.numbers {
            let _ = writeln!(out, " \"{name}\": {value:.3},");
        }
        let checks: Vec<_> = self
            .checks
            .iter()
            .map(|(n, ok)| format!("  [\"{n}\", {ok}]"))
            .collect();
        let _ = write!(
            out,
            " \"failures\": {},\n \"checks\": [\n{}\n ]\n}}\n",
            app.failures.len(),
            checks.join(",\n")
        );
        (out, pass)
    }
}
