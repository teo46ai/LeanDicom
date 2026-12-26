//! Diagnostics (`--mpr-budget <report.json>`, `--mpr-series SIDExSLICES`, `--mpr-prescroll N`,
//! `--memory-mib`): the budget decision in the real viewer. The 2D cache is filled; a build is
//! started and cancelled; 2D is scrolled while it is opened again; it is closed; opened again; and
//! another study is selected. Process memory is sampled from inside (VRAM from outside:
//! `tools/09g2/budget.ps1`). Synthetic data only.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use lean_resources::ResourceClass;
use winit::event_loop::ControlFlow;

use super::life::Life;
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture::SeriesSpec;

const LIMIT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Start,
    Study,
    Cancel,
    Cancelled,
    Open,
    Closed,
    Reopen,
    Other,
    Done,
}

pub struct BudgetRun {
    out: PathBuf,
    series: (usize, usize),
    prescroll: usize,
    scrolled: usize,
    fixtures: Vec<DemoDir>,
    phase: Phase,
    started: Instant,
    at: Instant,
    last_step: Instant,
    longest_gap_ms: f64,
    browsed: u64,
    peak_private: u64,
    peak_ws: u64,
    fields: Vec<String>,
}

fn process() -> (u64, u64) {
    lean_platform_windows::query_process().map_or((0, 0), |p| (p.private_bytes, p.working_set))
}

impl BudgetRun {
    pub fn new(out: PathBuf, series: (usize, usize), prescroll: usize) -> Self {
        let now = Instant::now();
        Self {
            out,
            series,
            prescroll,
            scrolled: 0,
            fixtures: Vec::new(),
            phase: Phase::Start,
            started: now,
            at: now,
            last_step: now,
            longest_gap_ms: 0.0,
            browsed: 0,
            peak_private: 0,
            peak_ws: 0,
            fields: Vec::new(),
        }
    }

    fn put(&mut self, name: &str, value: impl std::fmt::Display) {
        self.fields.push(format!("\"{name}\":{value}"));
    }

    fn text(&mut self, name: &str, value: &str) {
        self.put(name, format!("\"{}\"", value.replace(['"', '\\'], "'")));
    }

    fn memory(&mut self, app: &App, tag: &str) {
        let s = app.manager.snapshot();
        let (private, ws) = process();
        self.put(&format!("{tag}_rezerve"), s.reserved.as_bytes());
        self.put(
            &format!("{tag}_hacim"),
            s.by_class[ResourceClass::Volume.index()].as_bytes(),
        );
        self.put(&format!("{tag}_ozel"), private);
        self.put(&format!("{tag}_calisma"), ws);
    }

    fn fixture(&mut self, app: &mut App, side: usize, slices: usize) -> bool {
        let made = DemoDir::empty("lean-viewer-budget").and_then(|mut dir| {
            SeriesSpec::axial(1, 1, slices, side).write(&mut dir, "", 1)?;
            Ok(dir)
        });
        let Ok(dir) = made else {
            return false;
        };
        app.path_text = dir.path().display().to_string();
        self.fixtures.push(dir);
        app.act(Act::OpenPath);
        true
    }

    fn finish(&mut self, app: &mut App) {
        self.memory(app, "son");
        let m = app.manager.snapshot();
        self.put("tepe_rezerve", m.metrics.peak_reserved.as_bytes());
        self.put("tepe_ozel", self.peak_private);
        self.put("tepe_calisma", self.peak_ws);
        let json = format!("{{{}}}\n", self.fields.join(","));
        if std::fs::write(&self.out, json).is_err() {
            eprintln!("the budget report could not be written");
        }
        app.mpr.close();
        app.exit = true;
        self.phase = Phase::Done;
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        let soon = |ms| ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms));
        let (private, ws) = process();
        self.peak_private = self.peak_private.max(private);
        self.peak_ws = self.peak_ws.max(ws);
        let gap = self.last_step.elapsed().as_secs_f64() * 1e3;
        self.last_step = Instant::now();
        if self.started.elapsed() > LIMIT && self.phase != Phase::Done {
            self.text("hata", "zaman asimi");
            self.finish(app);
            return soon(5);
        }
        match self.phase {
            Phase::Start => {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return soon(5);
                }
                let (side, slices) = self.series;
                self.text("seri", &format!("{side}x{slices}"));
                self.put("istenen_hacim", (side * side * 2 * slices) as u64);
                let e = app.manager.effective_limits();
                self.put("sert", e.hard_limit.as_bytes());
                self.put("yumusak", e.soft_target.as_bytes());
                self.text("baski", &format!("{:?}", e.pressure));
                if !self.fixture(app, side, slices) {
                    self.text("hata", "the fixture could not be written");
                    self.finish(app);
                }
                self.phase = if self.phase == Phase::Done {
                    Phase::Done
                } else {
                    Phase::Study
                };
            }
            Phase::Study => {
                if !Life::study_ready(app) {
                    return soon(5);
                }
                if self.scrolled < self.prescroll.min(self.series.1) {
                    app.set_slice(self.scrolled as i64);
                    app.redraw();
                    self.scrolled += 1;
                    return soon(2);
                }
                self.memory(app, "once");
                app.act(Act::Mpr);
                self.at = Instant::now();
                self.phase = Phase::Cancel;
            }
            Phase::Cancel => {
                // Close right after preparation has started.
                if self.at.elapsed() < Duration::from_millis(30) {
                    return soon(1);
                }
                let preparing = app
                    .mpr
                    .window
                    .as_deref()
                    .is_some_and(|w| !w.is_ready() && w.failure().is_none());
                self.put("iptal_hazirlikta", preparing);
                app.mpr.close();
                self.at = Instant::now();
                self.phase = Phase::Cancelled;
            }
            Phase::Cancelled => {
                if self.at.elapsed() < Duration::from_millis(1500) {
                    return soon(20);
                }
                self.memory(app, "iptal");
                app.act(Act::Mpr);
                self.at = Instant::now();
                self.last_step = Instant::now();
                self.phase = Phase::Open;
            }
            Phase::Open => {
                let Some(w) = app.mpr.window.as_deref() else {
                    self.text("karar", "no window");
                    self.finish(app);
                    return soon(5);
                };
                let failure = w.failure().map(str::to_string);
                let done = w.settled() && w.first_frames.is_some();
                if failure.is_none() && !done {
                    // 2D navigation while the build is running; the longest gap between steps shows
                    // a UI stall.
                    self.longest_gap_ms = self.longest_gap_ms.max(gap);
                    let n = self.series.1 as u64;
                    app.set_slice((self.browsed % n) as i64);
                    app.redraw();
                    self.browsed += 1;
                    return soon(8);
                }
                match failure {
                    Some(reason) => {
                        self.text("karar", "ret");
                        self.text("gerekce", &reason);
                    }
                    None => {
                        self.text("karar", "acildi");
                        self.put("acilis_ms", self.at.elapsed().as_millis() as u64);
                    }
                }
                self.put("gezinme_adimi", self.browsed);
                self.put("en_uzun_bosluk_ms", format!("{:.1}", self.longest_gap_ms));
                self.memory(app, "acik");
                app.mpr.close();
                self.at = Instant::now();
                self.phase = Phase::Closed;
            }
            Phase::Closed => {
                if self.at.elapsed() < Duration::from_millis(1500) {
                    return soon(20);
                }
                self.memory(app, "kapali");
                app.act(Act::Mpr);
                self.at = Instant::now();
                self.phase = Phase::Reopen;
            }
            Phase::Reopen => {
                let Some(w) = app.mpr.window.as_deref() else {
                    self.text("yeniden", "no window");
                    self.finish(app);
                    return soon(5);
                };
                if w.failure().is_none() && !(w.settled() && w.first_frames.is_some()) {
                    return soon(5);
                }
                let ok = w.failure().is_none();
                self.text("yeniden", if ok { "acildi" } else { "ret" });
                self.put("yeniden_ms", self.at.elapsed().as_millis() as u64);
                app.mpr.close();
                if !self.fixture(app, 256, 40) {
                    self.finish(app);
                    return soon(5);
                }
                self.at = Instant::now();
                self.phase = Phase::Other;
            }
            Phase::Other => {
                if self.at.elapsed() < Duration::from_millis(5000) || !Life::study_ready(app) {
                    return soon(20);
                }
                app.set_slice(20);
                app.redraw();
                self.memory(app, "baska_tetkik");
                self.put("ana_goruntu", app.pane().shown.is_some());
                self.finish(app);
            }
            Phase::Done => {}
        }
        soon(5)
    }
}
