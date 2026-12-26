//! `--slab-life <out.json> --mpr-series <side>x<slices>`: resource states of the real application
//! (start, 2D, MPR, MIP, both, closed, 100 open/close cycles, study closed). Process memory and
//! manager reservations are read here; every held state is stamped into `<out>.stages` so that
//! VRAM and handle counts can be sampled from outside (`tools/09h/life.ps1`).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use winit::event_loop::ControlFlow;
use winit::keyboard::{Key, NamedKey};

use super::Phase as SlabPhase;
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture;
use crate::mpr::Phase2;

const HOLD: Duration = Duration::from_secs(4);
const CYCLES: usize = 100;
const LIMIT: Duration = Duration::from_secs(420);

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Boot,
    Open,
    Prescroll,
    Mpr,
    MprOnly,
    MipOnly,
    Both,
    BothDone,
    Cycle,
    CycleWait,
    StudyClosed,
    Parked,
    Compute,
    Done,
}

pub struct SlabLife {
    out: PathBuf,
    /// Control processes: `mpr`, `mip` or `none` instead of the whole script.
    only: Option<String>,
    series: (usize, usize),
    dir: Option<DemoDir>,
    step: Step,
    began: Instant,
    /// The named state is being held; then `step` continues.
    holding: Option<Instant>,
    cycle: usize,
    slice: usize,
    rows: Vec<String>,
    rows_end: Option<String>,
    notes: Vec<String>,
    pub ok: bool,
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// MIP has its newest image, or refused.
fn mip_done(app: &App) -> Option<Result<(), String>> {
    let w = app.slab.window.as_ref()?;
    match &w.phase {
        SlabPhase::Failed(m) => Some(Err(m.clone())),
        _ => w.settled().then_some(Ok(())),
    }
}

fn mpr_done(app: &App) -> Option<Result<(), String>> {
    let w = app.mpr.window.as_ref()?;
    match &w.phase {
        Phase2::Failed(m) => Some(Err(m.clone())),
        _ => w.settled().then_some(Ok(())),
    }
}

impl SlabLife {
    pub fn new(out: PathBuf, series: (usize, usize), only: Option<String>) -> Self {
        let _ = std::fs::remove_file(out.with_extension("stages"));
        Self {
            out,
            only,
            series,
            dir: None,
            step: Step::Boot,
            began: Instant::now(),
            holding: None,
            cycle: 0,
            slice: 0,
            rows: Vec::new(),
            rows_end: None,
            notes: Vec::new(),
            ok: false,
        }
    }

    fn mark(&self, name: &str, edge: &str) {
        if let Some(dir) = self.out.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.out.with_extension("stages"))
        {
            let _ = writeln!(f, "{} {edge} {name}", unix_ms());
        }
    }

    /// Keeps the state for external sampling before going on.
    fn hold(&mut self, name: &str, next: Step) {
        self.mark(name, "basla");
        self.holding = Some(Instant::now() + HOLD);
        self.step = next;
        self.rows_end = Some(name.to_string());
    }

    /// Read at the end of the hold: releases that run off the UI thread have finished by then.
    fn record(&mut self, app: &App, name: &str) {
        // Releases are only effective once the submitted work has completed.
        if let Some(p) = app.presenter.as_ref() {
            p.wait_idle();
        }
        let (private, working) = lean_platform_windows::query_process()
            .map_or((0, 0), |p| (p.private_bytes, p.working_set));
        let stats = app.mpr.provider_stats();
        self.rows.push(format!(
            "  {{\"durum\": \"{name}\", \"rezerve\": {}, \"gpu_rezerve\": {}, \"ozel\": {private}, \"calisma\": {working}, \"hacim_kuruldu\": {}, \"onbellekte_hacim\": {}, \"mpr_acik\": {}, \"mip_acik\": {}}}",
            app.reserved(),
            app.gpu_reserved(),
            stats.volumes_built,
            app.mpr.cached_volumes(),
            app.mpr.window.is_some(),
            app.slab.window.is_some(),
        ));
        self.mark(name, "bitti");
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        let soon = |ms| ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms));
        if self.began.elapsed() > LIMIT && self.step != Step::Done {
            self.notes.push("time limit".into());
            self.finish(app, false);
            return ControlFlow::Poll;
        }
        if let Some(until) = self.holding {
            if Instant::now() < until {
                return ControlFlow::WaitUntil(until);
            }
            self.holding = None;
            if let Some(name) = self.rows_end.take() {
                self.record(app, &name);
            }
        }
        match self.step {
            Step::Boot => {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return soon(5);
                }
                self.hold("baslangic", Step::Open);
            }
            Step::Open => {
                if self.dir.is_none() {
                    let Ok(dir) = fixture::volume(self.series.1, self.series.0) else {
                        self.notes.push("the fixture could not be written".into());
                        self.finish(app, false);
                        return ControlFlow::Poll;
                    };
                    app.path_text = dir.path().display().to_string();
                    self.dir = Some(dir);
                    app.act(Act::OpenPath);
                }
                let p = app.pane();
                if app.scanning.is_some()
                    || !matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
                    || !app.mpr_enabled()
                {
                    app.redraw();
                    return soon(5);
                }
                self.step = Step::Prescroll;
            }
            Step::Prescroll => {
                if self.slice < self.series.1.min(200) {
                    app.set_slice(self.slice as i64);
                    app.redraw();
                    self.slice += 1;
                    return soon(5);
                }
                let next = match self.only.as_deref() {
                    Some("none") => Step::StudyClosed,
                    Some("mip") => Step::MipOnly,
                    _ => Step::Mpr,
                };
                self.hold("yalniz_2b", next);
            }
            Step::Mpr => {
                app.act(Act::Mpr);
                self.step = Step::MprOnly;
            }
            Step::MprOnly => {
                let Some(done) = mpr_done(app) else {
                    return soon(5);
                };
                if let Err(m) = done {
                    self.notes.push(format!("MPR: {m}"));
                }
                let next = if self.only.is_some() {
                    Step::StudyClosed
                } else {
                    Step::MipOnly
                };
                self.hold("yalniz_mpr", next);
            }
            Step::MipOnly => {
                // The control process has no MPR window to close first.
                if app.mpr.window.is_some() || app.slab.window.is_none() {
                    app.mpr.close();
                    app.act(Act::Mip);
                    return soon(5);
                }
                let Some(done) = mip_done(app) else {
                    return soon(5);
                };
                if let Err(m) = done {
                    self.notes.push(format!("MIP: {m}"));
                    if let Some(w) = app.slab.window.as_deref_mut()
                        && let Ok((width, height, rgba)) = w.capture()
                    {
                        let png = crate::smoke::png(width, height, &rgba);
                        let _ = std::fs::write(self.out.with_extension("butce_reddi.png"), png);
                    }
                }
                if let Some(w) = app.slab.window.as_deref_mut() {
                    w.key(&Key::Named(NamedKey::PageDown));
                }
                let next = if self.only.is_some() {
                    Step::StudyClosed
                } else {
                    Step::Both
                };
                self.hold("yalniz_mip", next);
            }
            Step::Both => {
                app.act(Act::Mpr);
                self.step = Step::BothDone;
            }
            Step::BothDone => {
                let (Some(_), Some(_)) = (mpr_done(app), mip_done(app)) else {
                    return soon(5);
                };
                self.hold("mpr_ve_mip", Step::Cycle);
            }
            Step::Cycle => {
                // Cycles always leave both closed: only the first entry finds them open.
                if app.slab.window.is_some() || app.mpr.window.is_some() {
                    app.mpr.close();
                    app.slab.close();
                    self.hold("ikisi_kapali", Step::Cycle);
                    return soon(5);
                }
                app.act(Act::Mip);
                app.act(Act::Mpr);
                app.set_slice((self.cycle % self.series.1) as i64);
                self.step = Step::CycleWait;
            }
            Step::CycleWait => {
                // Every fourth cycle closes while the windows are still working.
                let cancel = self.cycle % 4 == 3;
                if app.slab.window.is_none() || app.mpr.window.is_none() {
                    return soon(2);
                }
                if !cancel && (mip_done(app).is_none() || mpr_done(app).is_none()) {
                    return soon(2);
                }
                app.slab.close();
                app.mpr.close();
                self.cycle += 1;
                if [1, 10, 25, 50, 75, CYCLES].contains(&self.cycle) {
                    let name = format!("dongu_{}", self.cycle);
                    let next = if self.cycle == CYCLES {
                        Step::StudyClosed
                    } else {
                        Step::Cycle
                    };
                    self.hold(&name, next);
                } else {
                    self.step = Step::Cycle;
                }
                return soon(5);
            }
            Step::StudyClosed => {
                app.mpr.close();
                app.slab.close();
                app.close_study();
                self.hold("tetkik_kapali", Step::Parked);
            }
            // Diagnostics only: the hidden (already blanked) Vulkan surfaces are released.
            Step::Parked => {
                app.mpr.discard_parked();
                app.slab.discard_parked();
                self.hold("gizli_yuzey_birakildi", Step::Compute);
            }
            // The per-device projection service and its GPU sessions.
            Step::Compute => {
                app.release_slab_compute();
                self.hold("hesap_birakildi", Step::Done);
            }
            Step::Done => self.finish(app, true),
        }
        ControlFlow::Poll
    }

    fn finish(&mut self, app: &mut App, ok: bool) {
        self.ok = ok;
        let mut out = format!(
            "{{\n \"seri\": \"{0}x{0}x{1}\",\n \"tamam\": {ok},\n \"dongu\": {2},\n \"ana_goruntu\": {3},\n \"notlar\": {4:?},\n \"durumlar\": [\n",
            self.series.0,
            self.series.1,
            self.cycle,
            app.failures.is_empty(),
            self.notes
        );
        let _ = write!(out, "{}\n ]\n}}\n", self.rows.join(",\n"));
        if let Err(e) = std::fs::write(&self.out, out) {
            eprintln!("the report could not be written: {e}");
            self.ok = false;
        }
        app.slab.close();
        app.mpr.close();
        self.step = Step::Done;
        app.exit = true;
    }
}
