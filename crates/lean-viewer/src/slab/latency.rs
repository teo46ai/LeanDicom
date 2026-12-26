//! `--slab-latency <out.json> --mpr-series <side>x<slices>`: handler → `present` return in the real
//! window, one interaction at a time, plus a fast scroll at a fixed input cadence. This is not
//! screen visibility: composition and scan-out are not observed.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use winit::event_loop::ControlFlow;

use super::state::{AnatomicalAxis, PointerButton, SlabEvent, SlabMode, SlabThickness};
use super::{Presentation, SlabWindow, paint, plan};
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture;

const SAMPLES: usize = 60;
const BURST: usize = 240;
const BURST_EVERY: Duration = Duration::from_millis(8);
const LIMIT: Duration = Duration::from_secs(420);

struct Scenario {
    name: &'static str,
    n: usize,
    setup: fn(&mut SlabWindow),
    step: fn(&mut SlabWindow, usize),
    end: fn(&mut SlabWindow),
}

fn nothing(_: &mut SlabWindow) {}

/// The thickness is kept per mode: set it in both, then stand in MIP.
fn both(w: &mut SlabWindow, thickness: SlabThickness) {
    w.apply(SlabEvent::SetMode(SlabMode::MinIp));
    w.apply(SlabEvent::SetThickness(thickness));
    w.apply(SlabEvent::SetMode(SlabMode::Mip));
    w.apply(SlabEvent::SetThickness(thickness));
}

fn clean(w: &mut SlabWindow) {
    base(w);
    both(w, SlabThickness::Millimeters(20.0));
}

fn full(w: &mut SlabWindow) {
    base(w);
    both(w, SlabThickness::Full);
}

fn switch_mode(w: &mut SlabWindow, i: usize) {
    w.apply(SlabEvent::SetMode(if i.is_multiple_of(2) {
        SlabMode::MinIp
    } else {
        SlabMode::Mip
    }));
}

fn full_or_20(w: &mut SlabWindow, i: usize) {
    w.apply(SlabEvent::SetThickness(if i.is_multiple_of(2) {
        SlabThickness::Full
    } else {
        SlabThickness::Millimeters(20.0)
    }));
}

fn base(w: &mut SlabWindow) {
    w.act(paint::Act::Orientation(AnatomicalAxis::Axial));
    w.apply(SlabEvent::SetMode(SlabMode::Mip));
    w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(20.0)));
    w.apply(SlabEvent::DoubleClickLeft);
    w.key(&winit::keyboard::Key::Named(
        winit::keyboard::NamedKey::Home,
    ));
    for _ in 0..3 {
        w.key(&winit::keyboard::Key::Named(
            winit::keyboard::NamedKey::PageDown,
        ));
    }
}

/// Back and forth over 20 positions.
fn wheel(w: &mut SlabWindow, i: usize) {
    w.cursor = w.image_area.center();
    w.wheel(if (i / 20).is_multiple_of(2) {
        -120.0
    } else {
        120.0
    });
}

fn hold(w: &mut SlabWindow, button: PointerButton) {
    base(w);
    w.cursor = w.image_area.center();
    w.pointer_press(button, false);
}

fn wiggle(w: &mut SlabWindow, i: usize) {
    let d = if (i / 10).is_multiple_of(2) {
        3.0
    } else {
        -3.0
    };
    w.pointer_motion((w.cursor.0 + d, w.cursor.1 + d / 2.0));
}

const SCENARIOS: &[Scenario] = &[
    // First Full computes of this window: once per mode.
    Scenario {
        name: "tam_ilk_hesap",
        n: 2,
        setup: clean,
        step: |w, i| {
            if i == 1 {
                w.apply(SlabEvent::SetMode(SlabMode::MinIp));
            }
            w.apply(SlabEvent::SetThickness(SlabThickness::Full));
        },
        end: nothing,
    },
    Scenario {
        name: "tam_iki_kip",
        n: SAMPLES,
        setup: full,
        step: switch_mode,
        end: nothing,
    },
    Scenario {
        name: "tam_konum_tek_yon",
        n: SAMPLES,
        setup: full,
        step: |w, _| {
            w.cursor = w.image_area.center();
            w.wheel(-120.0);
        },
        end: nothing,
    },
    Scenario {
        name: "gecis_20mm_tam_mip",
        n: SAMPLES,
        setup: clean,
        step: full_or_20,
        end: nothing,
    },
    Scenario {
        name: "gecis_20mm_tam_minip",
        n: SAMPLES,
        setup: |w| {
            clean(w);
            w.apply(SlabEvent::SetMode(SlabMode::MinIp));
        },
        step: full_or_20,
        end: nothing,
    },
    Scenario {
        name: "sicak_minip_20mm",
        n: SAMPLES,
        setup: |w| {
            clean(w);
            w.apply(SlabEvent::SetMode(SlabMode::MinIp));
        },
        step: wheel,
        end: nothing,
    },
    Scenario {
        name: "sicak_kesit_20mm",
        n: SAMPLES,
        setup: base,
        step: wheel,
        end: nothing,
    },
    Scenario {
        name: "koronal_kesit_20mm",
        n: SAMPLES,
        setup: |w| {
            base(w);
            w.act(paint::Act::Orientation(AnatomicalAxis::Coronal));
        },
        step: wheel,
        end: nothing,
    },
    Scenario {
        name: "kalinlik",
        n: SAMPLES,
        setup: base,
        step: |w, i| {
            let mm = [10.0, 30.0, 6.0, 20.0][i % 4];
            w.apply(SlabEvent::SetThickness(SlabThickness::Millimeters(mm)));
        },
        end: nothing,
    },
    Scenario {
        name: "mip_minip",
        n: SAMPLES,
        setup: base,
        step: |w, i| {
            w.apply(SlabEvent::SetMode(if i % 2 == 0 {
                SlabMode::MinIp
            } else {
                SlabMode::Mip
            }));
        },
        end: nothing,
    },
    Scenario {
        name: "eski_tam_hacim_karisik",
        n: SAMPLES,
        setup: |w| {
            base(w);
            w.apply(SlabEvent::SetThickness(SlabThickness::Full));
        },
        step: |w, i| {
            w.apply(SlabEvent::SetMode(if i % 2 == 0 {
                SlabMode::MinIp
            } else {
                SlabMode::Mip
            }));
        },
        end: nothing,
    },
    Scenario {
        name: "egik_dondurme_20mm",
        n: SAMPLES,
        setup: |w| {
            base(w);
            w.apply(SlabEvent::SetFreeRotation(true));
            w.cursor = w.image_area.center();
            w.pointer_press(PointerButton::Left, false);
        },
        step: wiggle,
        end: |w| {
            w.pointer_release(PointerButton::Left);
            w.apply(SlabEvent::SetFreeRotation(false));
        },
    },
    Scenario {
        name: "pencere_wl",
        n: SAMPLES,
        setup: |w| hold(w, PointerButton::Right),
        step: wiggle,
        end: |w| w.pointer_release(PointerButton::Right),
    },
    Scenario {
        name: "kaydirma",
        n: SAMPLES,
        setup: |w| hold(w, PointerButton::Middle),
        step: wiggle,
        end: |w| w.pointer_release(PointerButton::Middle),
    },
    Scenario {
        name: "yakinlastirma",
        n: SAMPLES,
        setup: |w| {
            base(w);
            w.set_modifiers(true, false, false);
        },
        step: |w, i| {
            w.cursor = w.image_area.center();
            w.wheel(if (i / 10) % 2 == 0 { 30.0 } else { -30.0 });
        },
        end: |w| w.set_modifiers(false, false, false),
    },
];

enum Phase {
    Start,
    Opening(Instant),
    Reopen(usize),
    Reopening(usize, Instant),
    Setup(usize),
    Step(usize, usize),
    Wait(usize, usize, Instant),
    Burst(usize, Instant),
    Drain(Instant),
    Done,
}

pub struct Latency {
    out: PathBuf,
    series: (usize, usize),
    dir: Option<DemoDir>,
    phase: Phase,
    began: Instant,
    samples: Vec<Sample>,
    raw: Vec<String>,
    last_seq: u64,
    noops: usize,
    rows: Vec<String>,
    reopen: Vec<f64>,
    sent: Vec<(u64, Instant)>,
    pub ok: bool,
}

struct Sample {
    /// Mode and chosen thickness: the populations that must not be mixed.
    class: String,
    total: f64,
    compute: f64,
    /// A new request was computed (not the same result presented again).
    fresh: bool,
    lane: String,
}

fn kernel_name(r: &plan::Request) -> String {
    match r.kernel {
        plan::Kernel::Source(s) => {
            format!("source {:?} {:?} {}..{}", s.mode, s.axis, s.first, s.last)
        }
        plan::Kernel::Single => "single plane".into(),
        plan::Kernel::Slab(mode, None) => format!("reference {mode:?} whole volume"),
        plan::Kernel::Slab(mode, Some(_)) => format!("reference {mode:?} thickness"),
    }
}

fn quantile(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(((v.len().saturating_sub(1)) as f64 * q).round() as usize)
        .copied()
        .unwrap_or(f64::NAN)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

impl Latency {
    pub fn new(out: PathBuf, series: (usize, usize)) -> Self {
        Self {
            out,
            series,
            dir: None,
            phase: Phase::Start,
            began: Instant::now(),
            samples: Vec::new(),
            raw: Vec::new(),
            last_seq: 0,
            noops: 0,
            rows: Vec::new(),
            reopen: Vec::new(),
            sent: Vec::new(),
            ok: false,
        }
    }

    fn sample(&mut self, name: &str, i: usize, p: &Presentation, total: f64) {
        let fresh = p.seq != self.last_seq && p.lane != super::compute::REUSED;
        self.last_seq = p.seq;
        let thickness = match p.request.asked {
            SlabThickness::Full => "tam".to_string(),
            SlabThickness::Millimeters(mm) => format!("{mm}mm"),
            SlabThickness::OneSlice => "1kesit".to_string(),
        };
        let lane = p.lane.split(" (").next().unwrap_or_default().to_string();
        self.raw.push(format!(
            "  [\"{name}\", {i}, \"{:?}\", \"{thickness}\", \"{}\", {}, {fresh}, {lane:?}, {total:.3}, {:.3}, {:.3}, {}]",
            p.mode,
            kernel_name(&p.request),
            p.seq,
            ms(p.compute),
            ms(p.queued),
            p.uploaded
        ));
        self.samples.push(Sample {
            class: format!("{:?}/{thickness}", p.mode),
            total,
            compute: ms(p.compute),
            fresh,
            lane,
        });
    }

    /// One summary row per (mode, thickness). Re-presented results are counted apart from computes.
    fn row(&mut self, name: &str) {
        let samples = std::mem::take(&mut self.samples);
        let mut classes: Vec<&str> = samples.iter().map(|s| s.class.as_str()).collect();
        classes.sort_unstable();
        classes.dedup();
        for class in classes {
            let of: Vec<&Sample> = samples.iter().filter(|s| s.class == class).collect();
            let fresh = of.iter().filter(|s| s.fresh).count();
            let mut total: Vec<f64> = of.iter().map(|s| s.total).collect();
            let mut compute: Vec<f64> = of.iter().filter(|s| s.fresh).map(|s| s.compute).collect();
            let mut lanes = std::collections::BTreeMap::<&str, usize>::new();
            for s in &of {
                *lanes.entry(s.lane.as_str()).or_default() += 1;
            }
            self.rows.push(format!(
                "  {{\"senaryo\": \"{name}\", \"sinif\": \"{class}\", \"n\": {}, \"yeni_hesap\": {fresh}, \"islemsiz\": {}, \"p50_ms\": {:.2}, \"p95_ms\": {:.2}, \"enkotu_ms\": {:.2}, \"hesap_p50_ms\": {:.2}, \"hesap_p95_ms\": {:.2}, \"serit\": {lanes:?}}}",
                of.len(),
                self.noops,
                quantile(&mut total, 0.5),
                quantile(&mut total, 0.95),
                quantile(&mut total, 1.0),
                quantile(&mut compute, 0.5),
                quantile(&mut compute, 0.95),
            ).replace("NaN", "null"));
        }
        self.noops = 0;
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        let soon = |t: u64| ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(t));
        if self.began.elapsed() > LIMIT && !matches!(self.phase, Phase::Done) {
            self.finish(app, false);
            return ControlFlow::Poll;
        }
        match self.phase {
            Phase::Start => {
                if self.dir.is_none() {
                    if app.presenter.is_none() || !app.fonts_ready() {
                        return soon(5);
                    }
                    let Ok(dir) = fixture::volume(self.series.1, self.series.0) else {
                        self.finish(app, false);
                        return ControlFlow::Poll;
                    };
                    app.path_text = dir.path().display().to_string();
                    self.dir = Some(dir);
                    app.act(Act::OpenPath);
                    return soon(5);
                }
                let p = app.pane();
                if app.scanning.is_some()
                    || !matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
                    || !app.mpr_enabled()
                {
                    app.redraw();
                    return soon(5);
                }
                self.phase = Phase::Opening(Instant::now());
                app.act(Act::Mip);
                ControlFlow::Poll
            }
            Phase::Opening(at) => {
                let Some(w) = app.slab.window.as_deref_mut().filter(|w| w.settled()) else {
                    return soon(1);
                };
                let hacim = w.volume_after.map_or(f64::NAN, ms);
                let lane = w
                    .presented
                    .as_ref()
                    .map_or_else(String::new, |p| p.lane.clone());
                self.rows.push(format!(
                    "  {{\"senaryo\": \"ilk_acilis\", \"n\": 1, \"p50_ms\": {:.2}, \"hacim_ms\": {hacim:.2}, \"serit\": {lane:?}}}",
                    ms(at.elapsed())
                ));
                self.phase = Phase::Reopen(0);
                ControlFlow::Poll
            }
            Phase::Reopen(n) => {
                app.slab.close();
                if n == 10 {
                    let mut t = std::mem::take(&mut self.reopen);
                    self.rows.push(format!(
                        "  {{\"senaryo\": \"hazir_hacimle_acilis\", \"n\": {}, \"p50_ms\": {:.2}, \"p95_ms\": {:.2}}}",
                        t.len(),
                        quantile(&mut t, 0.5),
                        quantile(&mut t, 0.95)
                    ));
                    app.act(Act::Mip);
                    self.phase = Phase::Setup(0);
                } else {
                    let at = Instant::now();
                    app.act(Act::Mip);
                    self.phase = Phase::Reopening(n, at);
                }
                soon(30)
            }
            Phase::Reopening(n, at) => {
                let Some(p) = app
                    .slab
                    .window
                    .as_deref_mut()
                    .filter(|w| w.settled())
                    .and_then(|w| w.presented.clone())
                else {
                    return soon(1);
                };
                self.reopen.push(ms(p.at - at));
                self.phase = Phase::Reopen(n + 1);
                ControlFlow::Poll
            }
            Phase::Setup(k) => {
                let Some(w) = app.slab.window.as_deref_mut().filter(|w| w.settled()) else {
                    return soon(1);
                };
                match SCENARIOS.get(k) {
                    Some(s) => {
                        (s.setup)(w);
                        w.redraw();
                        self.phase = Phase::Step(k, 0);
                    }
                    None => {
                        clean(w);
                        w.log = Some(Vec::new());
                        self.phase = Phase::Burst(0, Instant::now());
                    }
                }
                soon(30)
            }
            Phase::Step(k, i) => {
                let Some(w) = app.slab.window.as_deref_mut().filter(|w| w.settled()) else {
                    return soon(1);
                };
                if i == SCENARIOS[k].n {
                    (SCENARIOS[k].end)(w);
                    self.row(SCENARIOS[k].name);
                    self.phase = Phase::Setup(k + 1);
                    return soon(30);
                }
                if i == 0 {
                    self.last_seq = w.presented.as_ref().map_or(0, |p| p.seq);
                }
                let at = Instant::now();
                (SCENARIOS[k].step)(w, i);
                w.redraw();
                self.phase = Phase::Wait(k, i, at);
                ControlFlow::Poll
            }
            Phase::Wait(k, i, at) => {
                let Some(w) = app.slab.window.as_deref_mut() else {
                    return soon(1);
                };
                // Only a present made after the input answers it.
                let p = w.presented.clone().filter(|p| w.settled() && p.at >= at);
                match p {
                    Some(p) => {
                        self.sample(SCENARIOS[k].name, i, &p, ms(p.at - at));
                    }
                    None if at.elapsed() < Duration::from_secs(5) => return soon(1),
                    None => self.noops += 1,
                }
                self.phase = Phase::Step(k, i + 1);
                // Idle between inputs, as a user would.
                soon(20)
            }
            Phase::Burst(i, next) => {
                let Some(w) = app.slab.window.as_deref_mut() else {
                    return soon(1);
                };
                if Instant::now() < next {
                    return ControlFlow::WaitUntil(next);
                }
                if i == BURST {
                    self.phase = Phase::Drain(Instant::now());
                    return soon(1);
                }
                let at = Instant::now();
                wheel(w, i);
                w.redraw();
                if let Some((seq, _)) = w.requested {
                    self.sent.push((seq, at));
                }
                self.phase = Phase::Burst(i + 1, next + BURST_EVERY);
                ControlFlow::Poll
            }
            Phase::Drain(at) => {
                let Some(w) = app.slab.window.as_deref_mut() else {
                    return soon(1);
                };
                if !w.settled() {
                    return soon(1);
                }
                // Each presented image: age of the input it answers.
                let log = w.log.take().unwrap_or_default();
                let mut last = 0;
                for p in &log {
                    if p.seq == last {
                        continue;
                    }
                    last = p.seq;
                    if let Some((_, t)) = self.sent.iter().find(|s| s.0 == p.seq) {
                        let total = ms(p.at.saturating_duration_since(*t));
                        self.sample("hizli_kaydirma", p.seq as usize, p, total);
                    }
                }
                let tail = ms(at.elapsed());
                self.row("hizli_kaydirma_8ms_240_girdi");
                self.rows
                    .push(format!("  {{\"senaryo\": \"hizli_kaydirma_son_kare\", \"n\": 1, \"p50_ms\": {tail:.2}}}"));
                self.finish(app, true);
                ControlFlow::Poll
            }
            Phase::Done => ControlFlow::Poll,
        }
    }

    fn finish(&mut self, app: &mut App, ok: bool) {
        self.ok = ok;
        let mut out = format!(
            "{{\n \"seri\": \"{}x{}x{}\",\n \"tamam\": {ok},\n \"satirlar\": [\n",
            self.series.0, self.series.0, self.series.1
        );
        let _ = write!(
            out,
            "{}\n ],\n \"ornek_alanlari\": [\"senaryo\", \"i\", \"kip\", \"kalinlik\", \"cekirdek\", \"istek\", \"yeni_hesap\", \"serit\", \"toplam_ms\", \"hesap_ms\", \"kuyruk_ms\", \"yuklenen_bayt\"],\n \"ornekler\": [\n{}\n ]\n}}\n",
            self.rows.join(",\n"),
            self.raw.join(",\n")
        );
        if let Some(dir) = self.out.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&self.out, out) {
            eprintln!("the report could not be written: {e}");
            self.ok = false;
        }
        app.slab.close();
        app.close_study();
        self.phase = Phase::Done;
        app.exit = true;
    }
}
