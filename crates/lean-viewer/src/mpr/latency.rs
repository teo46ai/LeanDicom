//! `--mpr-latency <report>`: diagnostics of MPR input→present latency. A synthetic series; does not
//! change product behavior. Inputs are fed to the window's real mouse / wheel handlers: the
//! operating-system input queue and the monitor scan-out are NOT measured. Time zero is the handler
//! call; the end point is the return of `present`. VSync (Fifo) stays on.
//!
//! If the report name ends in `-kisa`, the short scenario runs: wheel, forward / back, crosshair
//! drag, oblique ring, zoom and pan; the 8 ms interval only; no size steps. `kare_araligi` is the
//! interval between presents that carry a NEW MPR image (overlay-only presents and old frames do
//! not count); intervals above 33/50 ms are counted separately.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use lean_mpr::view::{Map, guides};
use winit::dpi::LogicalSize;
use winit::event_loop::ControlFlow;
use winit::window::Fullscreen;

use super::{FrameLog, MprWindow, paint};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture::SeriesSpec;
use crate::input::Button;

const INTERVALS_MS: [u64; 6] = [1, 2, 4, 8, 16, 33];
const INPUTS: usize = 120;
const LIMIT: Duration = Duration::from_secs(580);

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Wheel,
    BackForth,
    Crosshair,
    Rotate,
    Window,
    Zoom,
    Pan,
}

const KINDS: [(Kind, &str, &[usize]); 7] = [
    (Kind::Wheel, "tekerlek", &[0]),
    (Kind::BackForth, "ileri_geri", &[0]),
    (Kind::Crosshair, "capraz_surukleme", &[1, 2]),
    (Kind::Rotate, "egik_dondurme", &[1, 2]),
    (Kind::Window, "sag_surukleme_wl", &[0, 1, 2]),
    (Kind::Zoom, "ctrl_tekerlek_zoom", &[]),
    (Kind::Pan, "orta_pan", &[]),
];

struct Input {
    at: Instant,
    done: Instant,
    seq_before: u64,
    seq_after: u64,
}

enum Phase {
    Start,
    Study,
    Opening { reopen: bool },
    Settle { then: usize, since: Option<Instant> },
    Run { combo: usize },
    Drain { combo: usize, since: Instant },
    Resize { step: usize, since: Instant },
    Watch,
    Done,
}

pub struct Latency {
    out: PathBuf,
    series: (usize, usize),
    prescroll: usize,
    scrolled: usize,
    fixture: Option<DemoDir>,
    phase: Phase,
    started: Instant,
    opened_at: Instant,
    inputs: Vec<Input>,
    next_input: Instant,
    superseded_before: u64,
    base: (f64, f64),
    pivot: (f64, f64),
    handle: (f64, f64),
    rows: Vec<String>,
    notes: Vec<String>,
    last_state: String,
    /// The combinations to run (interaction × interval index) and the current position.
    plan: Vec<usize>,
    at: usize,
}

fn win(app: &mut App) -> Option<&mut MprWindow> {
    app.mpr.window.as_deref_mut()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// p50, p95, p99, maximum (ms). `null` if empty.
fn dist(mut v: Vec<f64>) -> String {
    if v.is_empty() {
        return "null".into();
    }
    v.sort_by(f64::total_cmp);
    let p = |q: f64| v[(((v.len() - 1) as f64) * q).round() as usize];
    format!(
        "{{\"n\":{},\"p50\":{:.3},\"p95\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
        v.len(),
        p(0.5),
        p(0.95),
        p(0.99),
        v[v.len() - 1]
    )
}

/// A one-line summary of the MPR state (pane and crosshair positions in physical client pixels).
fn state_line(app: &mut App) -> String {
    let Some(w) = win(app) else {
        return "{\"mpr\":false}".into();
    };
    let k = w.window.scale_factor();
    let layout = w.layout();
    let Some(s) = &w.session else {
        return "{\"mpr\":true,\"hazir\":false}".into();
    };
    let r = s.requested();
    let mut panes = String::new();
    for v in 0..3 {
        let rect = layout.rects[v];
        let pivot = w.shown[v]
            .as_ref()
            .and_then(|f| {
                Map::new(layout.area(v), &f.meta.plane, &s.views[v])
                    .map(|m| (m.screen_of(f.meta.cursor), f.meta.clone()))
            })
            .map(|(p, meta)| {
                let widget = rect;
                let m = Map::new(layout.area(v), &meta.plane, &s.views[v]);
                let handle = m
                    .and_then(|m| {
                        guides(&m, v, meta.cursor, &meta.triad, widget, layout.rail)
                            .first()
                            .map(|g| g.p1)
                    })
                    .unwrap_or(p);
                (p, handle)
            });
        let (p, h) = pivot.unwrap_or_default();
        let _ = write!(
            panes,
            "{}{{\"rect\":[{:.0},{:.0},{:.0},{:.0}],\"carpi\":[{:.0},{:.0}],\"tutamak\":[{:.0},{:.0}],\"zoom\":{:.4},\"pan\":[{:.1},{:.1}],\"olcum\":{}}}",
            if v > 0 { "," } else { "" },
            rect.x0 * k,
            rect.y0 * k,
            rect.x1 * k,
            rect.y1 * k,
            p.0 * k,
            p.1 * k,
            h.0 * k,
            h.1 * k,
            s.views[v].zoom,
            s.views[v].pan.0,
            s.views[v].pan.1,
            s.measurements.list(v).len(),
        );
    }
    let c = r.cursor;
    let u = r.triad.planes[1].u;
    format!(
        "{{\"mpr\":true,\"carpi_mm\":[{:.3},{:.3},{:.3}],\"sagittal_u\":[{:.4},{:.4},{:.4}],\"wl\":[{:.1},{:.1}],\"taslak\":{},\"etkin\":{},\"uzerinde\":\"{:?}\",\"ileti\":\"{}\",\"arac\":\"{:?}\",\"degistirici\":\"{:?}\",\"surukluyor\":{},\"bolmeler\":[{panes}]}}",
        c.x,
        c.y,
        c.z,
        u.x,
        u.y,
        u.z,
        r.voi.center,
        r.voi.width,
        s.measurements.draft().is_some(),
        s.active(),
        w.ctl.hover,
        w.ctl.message.as_ref().map_or("", |m| m.0.as_str()),
        w.ctl.tool,
        w.modifiers,
        w.ctl.dragging(),
    )
}

impl Latency {
    pub fn new(out: PathBuf, series: (usize, usize), prescroll: usize) -> Self {
        let now = Instant::now();
        Self {
            out,
            series,
            prescroll,
            scrolled: 0,
            fixture: None,
            phase: Phase::Start,
            started: now,
            opened_at: now,
            inputs: Vec::new(),
            next_input: now,
            superseded_before: 0,
            base: (0.0, 0.0),
            pivot: (0.0, 0.0),
            handle: (0.0, 0.0),
            rows: Vec::new(),
            notes: Vec::new(),
            last_state: String::new(),
            plan: Vec::new(),
            at: 0,
        }
    }

    fn quick(&self) -> bool {
        self.out
            .file_stem()
            .is_some_and(|n| n.to_string_lossy().ends_with("-kisa"))
    }

    fn make_plan(&mut self) {
        let all = 0..KINDS.len() * INTERVALS_MS.len();
        self.plan = if self.quick() {
            let eight = INTERVALS_MS.iter().position(|&m| m == 8).unwrap_or(0);
            all.filter(|c| {
                c % INTERVALS_MS.len() == eight && KINDS[c / INTERVALS_MS.len()].0 != Kind::Window
            })
            .collect()
        } else {
            all.collect()
        };
    }

    fn finish(&mut self, app: &mut App) {
        let adapter = app.presenter.as_ref().map_or_else(String::new, |p| {
            format!("{} {}", p.info.backend, p.info.name)
        });
        let json = format!(
            "{{\"seri\":\"{}x{}\",\"bagdastirici\":\"{adapter}\",\"notlar\":[{}],\"satirlar\":[\n{}\n]}}\n",
            self.series.0,
            self.series.1,
            self.notes.join(","),
            self.rows.join(",\n")
        );
        if std::fs::write(&self.out, json).is_err() {
            eprintln!("the latency report could not be written");
        }
        app.mpr.close();
        app.exit = true;
        self.phase = Phase::Done;
    }

    /// Measurement setup: view scale / window are reset, and the start points of the interaction
    /// are computed.
    fn prepare(&mut self, w: &mut MprWindow, kind: Kind) -> bool {
        let layout = w.layout();
        let (Some(f), Some(s)) = (&w.shown[0], &w.session) else {
            return false;
        };
        let Some(m) = Map::new(layout.area(0), &f.meta.plane, &s.views[0]) else {
            return false;
        };
        let widget = layout.rects[0];
        self.base = widget.center();
        self.pivot = m.screen_of(f.meta.cursor);
        let lines = guides(&m, 0, f.meta.cursor, &f.meta.triad, widget, true);
        self.handle = lines.first().map_or(self.base, |g| g.p1);
        w.set_mods(kind == Kind::Zoom, false);
        let (start, button) = match kind {
            Kind::Crosshair => (self.pivot, Some(Button::Left)),
            Kind::Rotate => (self.handle, Some(Button::Left)),
            Kind::Window => (self.base, Some(Button::Right)),
            Kind::Pan => (self.base, Some(Button::Middle)),
            _ => (self.base, None),
        };
        w.cursor = start;
        w.pointer_motion();
        if let Some(b) = button {
            w.pointer_press(b);
        }
        true
    }

    fn emit(&mut self, w: &mut MprWindow, kind: Kind, i: usize) {
        // Triangle wave: -1..1, with a period of 40 inputs.
        let tri = |i: usize| (((i + 10) % 40) as f64 - 20.0).abs() / 10.0 - 1.0;
        let before = w.session.as_ref().map_or(0, |s| s.last_seq());
        let at = Instant::now();
        match kind {
            Kind::Wheel => w.wheel(if (i / 20).is_multiple_of(2) {
                120.0
            } else {
                -120.0
            }),
            Kind::BackForth => w.wheel(if i.is_multiple_of(2) { 120.0 } else { -120.0 }),
            Kind::Zoom => w.wheel(if (i / 10).is_multiple_of(2) {
                120.0
            } else {
                -120.0
            }),
            Kind::Crosshair => {
                let d = tri(i) * 60.0;
                w.cursor = (self.pivot.0 + d, self.pivot.1 + d * 0.7);
                w.pointer_motion();
            }
            Kind::Rotate => {
                let a = tri(i) * 0.5;
                let (dx, dy) = (self.handle.0 - self.pivot.0, self.handle.1 - self.pivot.1);
                let (c, s) = (a.cos(), a.sin());
                w.cursor = (
                    self.pivot.0 + dx * c - dy * s,
                    self.pivot.1 + dx * s + dy * c,
                );
                w.pointer_motion();
            }
            Kind::Window | Kind::Pan => {
                let d = tri(i) * 80.0;
                w.cursor = (self.base.0 + d, self.base.1 + d * 0.5);
                w.pointer_motion();
            }
        }
        let done = Instant::now();
        let after = w.session.as_ref().map_or(0, |s| s.last_seq());
        self.inputs.push(Input {
            at,
            done,
            seq_before: before,
            seq_after: after,
        });
    }

    fn report(&mut self, w: &mut MprWindow, combo: usize) {
        let kind_at = combo / INTERVALS_MS.len();
        let (_, name, affected) = KINDS[kind_at];
        let interval = INTERVALS_MS[combo % INTERVALS_MS.len()];
        let log: Vec<FrameLog> = w.stats.log.as_mut().map(std::mem::take).unwrap_or_default();
        let mut all = Vec::new();
        let mut any = Vec::new();
        let mut call = Vec::new();
        let mut frames = std::collections::BTreeSet::new();
        let mut effective: usize = 0;
        let mut unresolved = 0;
        for input in &self.inputs {
            // An input that produces no work (wheel at the limit) does not change the image: it is
            // not counted.
            if !affected.is_empty() && input.seq_after == input.seq_before {
                continue;
            }
            effective += 1;
            call.push(ms(input.done - input.at));
            let later = log
                .iter()
                .enumerate()
                .filter(|(_, f)| f.presented >= input.at);
            let hit = |f: &FrameLog, need_all: bool| {
                if affected.is_empty() {
                    f.draw_start >= input.done
                } else if need_all {
                    affected.iter().all(|&v| f.seq[v] > input.seq_before)
                } else {
                    affected.iter().any(|&v| f.seq[v] > input.seq_before)
                }
            };
            match later.clone().find(|(_, f)| hit(f, true)) {
                Some((n, f)) => {
                    all.push(ms(f.presented - input.at));
                    frames.insert(n);
                }
                None => unresolved += 1,
            }
            if let Some((_, f)) = later.clone().find(|(_, f)| hit(f, false)) {
                any.push(ms(f.presented - input.at));
            }
        }
        // Stage times: every image that reaches the screen for the first time is one sample.
        let mut stages: [Vec<f64>; 6] = Default::default();
        let mut seen = [0u64; 3];
        let mut gaps = Vec::new();
        let mut last_new: Option<Instant> = None;
        let mut images = 0;
        for f in &log {
            let mut fresh = false;
            for v in 0..3 {
                if f.seq[v] == seen[v] {
                    continue;
                }
                seen[v] = f.seq[v];
                fresh = true;
                if let Some(t) = f.timing[v]
                    && self.inputs.first().is_some_and(|i| t.enqueued >= i.at)
                {
                    images += 1;
                    stages[0].push(ms(t.started.saturating_duration_since(t.enqueued)));
                    stages[1].push(ms(t.resliced.saturating_duration_since(t.started)));
                    stages[2].push(ms(t.windowed.saturating_duration_since(t.resliced)));
                    stages[3].push(ms(t.received.saturating_duration_since(t.windowed)));
                    stages[4].push(ms(f.draw_start.saturating_duration_since(t.received)));
                    stages[5].push(ms(f.presented.saturating_duration_since(f.draw_start)));
                }
            }
            if fresh || affected.is_empty() {
                if let Some(p) = last_new {
                    gaps.push(ms(f.presented - p));
                }
                last_new = Some(f.presented);
            }
        }
        let superseded = w
            .session
            .as_ref()
            .map_or(0, |s| s.counters().superseded)
            .saturating_sub(self.superseded_before);
        let span = match (self.inputs.first(), self.inputs.last()) {
            (Some(a), Some(b)) => ms(b.at - a.at) / (self.inputs.len().max(2) - 1) as f64,
            _ => 0.0,
        };
        let [queue, reslice, window, to_ui, to_draw, draw] = stages;
        let over = |limit: f64| gaps.iter().filter(|&&g| g > limit).count();
        let (over33, over50) = (over(33.0), over(50.0));
        let mut row = String::new();
        let _ = write!(
            row,
            "{{\"etkilesim\":\"{name}\",\"aralik_ms\":{interval},\"gercek_aralik_ms\":{span:.2},\
             \"girdi\":{},\"etkili\":{effective},\"gorunmeyen\":{unresolved},\"sunum\":{},\
             \"ayri_kare\":{},\"yeni_goruntu\":{images},\"birlestirilen\":{},\"asilan_sonuc\":{superseded},\
             \"son_girdi_ms\":{},\"gecikme_uc\":{},\"gecikme_ilk\":{},\"cagri\":{},\"kuyruk\":{},\
             \"reslice\":{},\"pencereleme\":{},\"arayuze\":{},\"cizime\":{},\"cizim_sunum\":{},\
             \"kare_araligi\":{},\"aralik_33_ustu\":{over33},\"aralik_50_ustu\":{over50}}}",
            self.inputs.len(),
            log.len(),
            frames.len(),
            effective.saturating_sub(frames.len()),
            all.last()
                .map_or_else(|| "null".into(), |v| format!("{v:.3}")),
            dist(all.clone()),
            dist(any),
            dist(call),
            dist(queue),
            dist(reslice),
            dist(window),
            dist(to_ui),
            dist(to_draw),
            dist(draw),
            dist(gaps),
        );
        self.rows.push(row);
        self.inputs.clear();
    }

    /// The stages inside `present` (acquire the surface, encode, submit, present), from the
    /// presenter trace.
    fn present_stages(&mut self, w: &mut MprWindow) {
        let csv = w.presenter.trace.csv();
        let mut marks: std::collections::BTreeMap<u64, [Option<f64>; 5]> = Default::default();
        const KIND: [&str; 5] = ["acquire", "acquired", "encoded", "submitted", "presented"];
        for line in csv.lines().skip(1) {
            let mut f = line.split(',');
            let (Some(us), Some(kind), Some(id)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            if let (Ok(us), Some(k), Ok(id)) = (
                us.parse::<f64>(),
                KIND.iter().position(|x| *x == kind),
                id.parse::<u64>(),
            ) {
                marks.entry(id).or_default()[k] = Some(us / 1e3);
            }
        }
        let step = |a: usize| {
            dist(
                marks
                    .values()
                    .filter_map(|m| Some(m[a + 1]? - m[a]?))
                    .collect(),
            )
        };
        self.notes.push(format!(
            "{{\"yuzey_alma\":{},\"kodlama\":{},\"gonderme\":{},\"sunma\":{},\"yukleme_ort_us\":{},\"yukleme_en_cok_us\":{},\"ui_ort_us\":{}}}",
            step(0),
            step(1),
            step(2),
            step(3),
            w.stats.upload_us_total / w.stats.uploads.max(1),
            w.stats.upload_us_max,
            w.stats.ui_us_total / w.stats.draws.max(1),
        ));
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        let soon = |ms| ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms));
        if self.started.elapsed() > LIMIT && !matches!(self.phase, Phase::Done) {
            self.notes.push("\"zaman asimi\"".into());
            self.finish(app);
            return soon(5);
        }
        match self.phase {
            Phase::Start => {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return soon(5);
                }
                let (side, slices) = self.series;
                let made = DemoDir::empty("lean-viewer-latency").and_then(|mut dir| {
                    SeriesSpec::axial(1, 1, slices, side).write(&mut dir, "", 1)?;
                    Ok(dir)
                });
                let Ok(dir) = made else {
                    self.notes.push("\"fikstur yazilamadi\"".into());
                    self.finish(app);
                    return soon(5);
                };
                app.path_text = dir.path().display().to_string();
                self.fixture = Some(dir);
                app.act(Act::OpenPath);
                self.phase = Phase::Study;
            }
            Phase::Study => {
                if crate::mpr::life::Life::study_ready(app) {
                    if self.scrolled < self.prescroll.min(self.series.1) {
                        app.set_slice(self.scrolled as i64);
                        app.redraw();
                        self.scrolled += 1;
                        return soon(2);
                    }
                    if self.prescroll > 0 {
                        self.notes.push(format!(
                            "{{\"on_kaydirma\":{},\"rezerve_bayt\":{}}}",
                            self.scrolled,
                            app.manager.snapshot().reserved.as_bytes()
                        ));
                    }
                    self.opened_at = Instant::now();
                    app.act(Act::Mpr);
                    self.phase = Phase::Opening { reopen: false };
                }
            }
            Phase::Opening { reopen } => {
                let Some(w) = win(app) else {
                    self.notes.push("\"MPR acilamadi\"".into());
                    self.finish(app);
                    return soon(5);
                };
                if let Some(text) = w.failure() {
                    let text = text.replace('"', "'");
                    self.notes.push(format!("\"{text}\""));
                    self.finish(app);
                    return soon(5);
                }
                if !(w.settled() && w.first_frames.is_some()) {
                    return soon(1);
                }
                let tag = if reopen {
                    "yeniden_acilis"
                } else {
                    "ilk_acilis"
                };
                self.notes.push(format!(
                    "{{\"{tag}_ms\":{:.2},\"hacim_hazir_ms\":{:.2},\"uc_goruntu_ms\":{:.2}}}",
                    ms(self.opened_at.elapsed()),
                    w.ready_after.map_or(0.0, ms),
                    w.first_frames.map_or(0.0, ms),
                ));
                // If the report name ends in `-kabul`, only series admission is measured.
                if self
                    .out
                    .file_stem()
                    .is_some_and(|n| n.to_string_lossy().ends_with("-kabul"))
                {
                    self.notes.push("\"kabul\"".into());
                    self.finish(app);
                    return soon(5);
                }
                // If the report name ends in `-girdi`, a state log is kept; the input comes from
                // outside as Windows messages (`tools/09g1/input.ps1`).
                if self
                    .out
                    .file_stem()
                    .is_some_and(|n| n.to_string_lossy().ends_with("-girdi"))
                {
                    self.phase = Phase::Watch;
                    return soon(5);
                }
                if reopen {
                    w.presenter.trace = crate::trace::Trace::on(Instant::now());
                    w.stats.log = Some(Vec::new());
                    self.phase = Phase::Settle {
                        then: 0,
                        since: None,
                    };
                } else {
                    app.mpr.close();
                    self.opened_at = Instant::now();
                    app.act(Act::Mpr);
                    self.phase = Phase::Opening { reopen: true };
                }
            }
            Phase::Settle { then, since } => {
                let Some(w) = win(app) else { return soon(5) };
                if !w.settled() {
                    self.phase = Phase::Settle { then, since: None };
                    return soon(2);
                }
                let Some(since) = since else {
                    self.phase = Phase::Settle {
                        then,
                        since: Some(Instant::now()),
                    };
                    return soon(2);
                };
                if since.elapsed() < Duration::from_millis(120) {
                    return soon(5);
                }
                if self.plan.is_empty() {
                    self.make_plan();
                }
                if then >= self.plan.len() {
                    self.present_stages(w);
                    if self.quick() {
                        self.finish(app);
                        return soon(5);
                    }
                    self.phase = Phase::Resize {
                        step: 0,
                        since: Instant::now(),
                    };
                    return soon(5);
                }
                self.at = then;
                let then = self.plan[then];
                w.act(paint::Act::Fit);
                w.act(paint::Act::ResetWindow);
                let kind = KINDS[then / INTERVALS_MS.len()].0;
                if !self.prepare(w, kind) {
                    return soon(5);
                }
                if let Some(log) = &mut w.stats.log {
                    log.clear();
                }
                self.superseded_before = w.session.as_ref().map_or(0, |s| s.counters().superseded);
                self.next_input = Instant::now() + Duration::from_millis(20);
                self.phase = Phase::Run { combo: then };
            }
            Phase::Run { combo } => {
                if Instant::now() < self.next_input {
                    return ControlFlow::WaitUntil(self.next_input);
                }
                let kind = KINDS[combo / INTERVALS_MS.len()].0;
                let interval = Duration::from_millis(INTERVALS_MS[combo % INTERVALS_MS.len()]);
                let count = self.inputs.len();
                let Some(w) = win(app) else { return soon(5) };
                self.next_input = Instant::now() + interval;
                self.emit(w, kind, count);
                if self.inputs.len() >= INPUTS {
                    self.phase = Phase::Drain {
                        combo,
                        since: Instant::now(),
                    };
                    return soon(1);
                }
                return ControlFlow::WaitUntil(self.next_input);
            }
            Phase::Drain { combo, since } => {
                let Some(w) = win(app) else { return soon(5) };
                if !w.settled() || since.elapsed() < Duration::from_millis(150) {
                    return soon(2);
                }
                for b in [Button::Left, Button::Right, Button::Middle] {
                    w.pointer_release(b);
                }
                w.set_mods(false, false);
                self.report(w, combo);
                self.phase = Phase::Settle {
                    then: self.at + 1,
                    since: None,
                };
            }
            Phase::Resize { step, since } => {
                // 0: shrink, 1: old size, 2: full screen, 3: windowed.
                let Some(w) = win(app) else { return soon(5) };
                let size = w.window.inner_size();
                let shown = w.stats.log.as_ref().and_then(|l| {
                    l.iter()
                        .find(|f| f.presented > since && f.size == (size.width, size.height))
                        .map(|f| f.presented)
                });
                let waiting = since.elapsed() < Duration::from_millis(600);
                if step > 0 && waiting {
                    return soon(5);
                }
                if step > 0 {
                    let names = ["kucultme", "buyutme", "tam_ekran", "pencereye_donus"];
                    let value =
                        shown.map_or_else(|| "null".into(), |t| format!("{:.2}", ms(t - since)));
                    self.notes.push(format!(
                        "{{\"{}_ms\":{value},\"boyut\":\"{}x{}\"}}",
                        names[step - 1],
                        size.width,
                        size.height
                    ));
                }
                if step >= 4 {
                    self.finish(app);
                    return soon(5);
                }
                if let Some(log) = &mut w.stats.log {
                    log.clear();
                }
                let since = Instant::now();
                match step {
                    0 => {
                        let _ = w.window.request_inner_size(LogicalSize::new(900.0, 600.0));
                    }
                    1 => {
                        let _ = w.window.request_inner_size(LogicalSize::new(1280.0, 800.0));
                    }
                    2 => w.window.set_fullscreen(Some(Fullscreen::Borderless(None))),
                    _ => w.window.set_fullscreen(None),
                }
                self.phase = Phase::Resize {
                    step: step + 1,
                    since,
                };
            }
            Phase::Watch => {
                let line = state_line(app);
                if line != self.last_state {
                    use std::io::Write;
                    if let Ok(mut file) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&self.out)
                    {
                        let _ = writeln!(file, "{line}");
                    }
                    self.last_state = line;
                }
                return soon(15);
            }
            Phase::Done => {}
        }
        soon(2)
    }
}
