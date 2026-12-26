//! `--mpr-life <scenario>`: diagnostics of the resource life cycle. A synthetic phantom; it only
//! measures and does not change product behavior. At a checkpoint `cp_<n>.ready` is written and the
//! `cp_<n>.ack` file of the external sampler is awaited (`tools/09g1/sample.ps1`); without a
//! sampler it continues after 5 s.
//!
//! Scenarios: `main` (main window only), `study` (synthetic series), `cycles` (open / close MPR),
//! `cold` (the volume cache is dropped in every cycle too: the build thread path), `prep` (close
//! before it is ready), `switch` (change the series while MPR is open).

use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use winit::event_loop::ControlFlow;

use lean_volume::Volume;

use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture;

const POINTS: [u32; 10] = [0, 1, 2, 5, 10, 25, 50, 100, 250, 500];
const LIMIT: Duration = Duration::from_secs(900);

enum Phase {
    Start,
    Open,
    Idle,
    Cycle,
    Waiting { close_next: bool },
    CloseOne,
    Rest(u8),
    Done,
}

pub struct Life {
    scenario: String,
    dir: PathBuf,
    cycles: u32,
    fixture: Option<DemoDir>,
    phase: Phase,
    done: u32,
    seq: u32,
    pending: Option<(u32, Instant)>,
    idle_until: Option<Instant>,
    volumes: Vec<Weak<Volume>>,
    series: usize,
    started: Instant,
    pub log: Vec<String>,
}

impl Life {
    pub fn new(scenario: String, dir: PathBuf, cycles: u32) -> Self {
        Self {
            scenario,
            dir,
            cycles,
            fixture: None,
            phase: Phase::Start,
            done: 0,
            seq: 0,
            pending: None,
            idle_until: None,
            volumes: Vec::new(),
            series: 0,
            started: Instant::now(),
            log: Vec::new(),
        }
    }

    fn checkpoint(&mut self, app: &App, label: &str) {
        self.seq += 1;
        let stats = app.mpr.provider_stats();
        let line = format!(
            "{{\"seq\":{},\"senaryo\":\"{}\",\"etiket\":\"{label}\",\"dongu\":{},\"t_ms\":{},\"rezerve_bayt\":{},\
             \"mpr_acilis\":{},\"mpr_kapanis\":{},\"mpr_pencere\":{},\"ana_doku\":{},\"mpr_doku\":{},\"onbellek_hacim\":{},\
             \"yasayan_hacim\":{},\"yapi_baslayan\":{},\"onbellek_isabet\":{}}}",
            self.seq,
            self.scenario,
            self.done,
            self.started.elapsed().as_millis(),
            app.manager.snapshot().reserved.as_bytes(),
            app.mpr.opens,
            app.mpr.closes,
            u8::from(app.mpr.window.is_some()),
            app.presenter.as_ref().map_or(0, |p| p.image_textures()),
            app.mpr
                .window
                .as_ref()
                .map_or(0, |w| w.presenter.image_textures()),
            app.mpr.cached_volumes(),
            self.volumes.iter().filter(|w| w.strong_count() > 0).count(),
            stats.builds_started,
            stats.cache_hits,
        );
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = std::fs::write(self.dir.join(format!("cp_{}.ready", self.seq)), &line);
        self.log.push(line);
        self.pending = Some((self.seq, Instant::now()));
    }

    pub(super) fn study_ready(app: &mut App) -> bool {
        let p = app.pane();
        let shown = app.scanning.is_none()
            && matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq);
        if !shown || !app.mpr_enabled() {
            app.redraw();
            return false;
        }
        true
    }

    fn mpr_settled(&mut self, app: &App) -> bool {
        let Some(w) = app.mpr.window.as_deref() else {
            return false;
        };
        if !w.is_ready() || !w.settled() {
            return false;
        }
        if let Some(v) = w.session.as_ref().and_then(|s| s.test_volume()) {
            let weak = Arc::downgrade(v);
            if !self.volumes.iter().any(|x| x.ptr_eq(&weak)) {
                self.volumes.push(weak);
            }
        }
        true
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        let soon = |ms| ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms));
        if let Some((seq, at)) = self.pending {
            let ack = self.dir.join(format!("cp_{seq}.ack"));
            if !ack.exists() && at.elapsed() < Duration::from_secs(5) {
                return soon(5);
            }
            self.pending = None;
        }
        if let Some(t) = self.idle_until {
            if Instant::now() < t {
                return soon(5);
            }
            self.idle_until = None;
        }
        if self.started.elapsed() > LIMIT {
            self.log.push("{\"hata\":\"zaman aşımı\"}".into());
            app.exit = true;
            return soon(5);
        }
        match self.phase {
            Phase::Start => {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return soon(5);
                }
                if self.scenario == "main" {
                    self.phase = Phase::Idle;
                    return soon(5);
                }
                let Ok(fix) = fixture::mpr() else {
                    self.log.push("{\"hata\":\"fikstür\"}".into());
                    app.exit = true;
                    return soon(5);
                };
                app.path_text = fix.path().display().to_string();
                self.fixture = Some(fix);
                app.act(Act::OpenPath);
                self.phase = Phase::Open;
            }
            Phase::Open => {
                if Self::study_ready(app) {
                    self.phase = if self.scenario == "study" {
                        Phase::Idle
                    } else {
                        self.checkpoint(app, "once");
                        Phase::Cycle
                    };
                }
            }
            Phase::Idle => {
                // Idle after opening: 0, 2 and 10 s.
                self.checkpoint(app, "bosta_0s");
                self.phase = Phase::Rest(0);
            }
            Phase::Cycle => {
                if self.done >= self.cycles {
                    if app.mpr.window.is_some() {
                        app.mpr.close();
                    }
                    self.checkpoint(app, "kapanis_hemen");
                    self.phase = Phase::Rest(0);
                    return soon(5);
                }
                if !Self::study_ready(app) {
                    return soon(5);
                }
                app.act(Act::Mpr);
                self.phase = Phase::Waiting {
                    close_next: self.scenario != "switch",
                };
            }
            Phase::Waiting { close_next } => {
                if app.mpr.window.is_none() {
                    return soon(5);
                }
                // `prep`: close without waiting for it to be ready.
                if self.scenario != "prep" && !self.mpr_settled(app) {
                    return soon(2);
                }
                self.done += 1;
                let point = POINTS.contains(&self.done) || self.done == self.cycles;
                if point && app.mpr.window.is_some() {
                    self.checkpoint(app, "acik");
                }
                if close_next {
                    // The close happens in the next step: the window must not close while the
                    // sampler is reading the "open" point.
                    self.phase = Phase::CloseOne;
                } else {
                    self.series ^= 1;
                    app.act(Act::Series(self.series));
                    if point {
                        self.checkpoint(app, "degistirildi");
                    }
                    self.phase = Phase::Cycle;
                }
            }
            Phase::CloseOne => {
                let uid = app.active_part().map(|p| p.catalog.index.uid);
                app.mpr.close();
                if matches!(self.scenario.as_str(), "cold" | "prep")
                    && let Some(uid) = uid
                {
                    app.mpr.drop_cache(uid);
                }
                if POINTS.contains(&self.done) || self.done == self.cycles {
                    app.redraw();
                    self.checkpoint(app, "kapali");
                }
                self.phase = Phase::Cycle;
            }
            // After the close (or after idle opening), wait 2 s and 10 s and measure again.
            Phase::Rest(stage) => {
                if stage > 0 {
                    lean_mpr::reaper::wait_idle(Duration::from_secs(10));
                    self.checkpoint(app, if stage == 1 { "sonra_2s" } else { "sonra_10s" });
                }
                if stage == 2 {
                    self.phase = Phase::Done;
                } else {
                    let wait = if stage == 0 { 2 } else { 8 };
                    self.idle_until = Some(Instant::now() + Duration::from_secs(wait));
                    app.redraw();
                    self.phase = Phase::Rest(stage + 1);
                }
            }
            Phase::Done => {
                app.exit = true;
            }
        }
        soon(2)
    }
}
