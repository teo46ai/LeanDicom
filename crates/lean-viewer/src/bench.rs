//! `--bench`: workloads with a stage trace. The inputs are application commands, not the
//! operating-system mouse. Closed loop: the next input when the previous one has been presented.
//! Timed: a separate thread, independent of presentation.

use std::time::{Duration, Instant};

use winit::event_loop::{ControlFlow, EventLoopProxy};

use crate::app::{App, Ev};

const ROUNDS: u64 = 3;
const SLICES: u64 = 40;
const BURST: u64 = 100;
const STATIC_FRAMES: u64 = 120;
const IDLE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Work {
    /// Warm-up: the cache fills; not part of the samples.
    Warm,
    SliceClosed,
    /// Interval (ms).
    SlicePaced(u64),
    WlClosed,
    WlPaced(u64),
    /// Presenting an unchanged image again: whether `(interface, image)` are drawn.
    Static(bool, bool),
    /// Static frame: `(series, whether the same bytes are rewritten to the texture on every
    /// present)`.
    Hold(usize, bool),
    Idle,
}

impl Work {
    /// Phase number in the trace; the analyser uses this table.
    fn code(self) -> u64 {
        match self {
            Work::Warm => 1,
            Work::SliceClosed => 2,
            Work::SlicePaced(_) => 3,
            Work::WlClosed => 4,
            Work::WlPaced(1) => 5,
            Work::WlPaced(_) => 6,
            Work::Static(true, true) => 7,
            Work::Static(false, true) => 8,
            Work::Static(true, false) => 9,
            Work::Static(false, false) => 10,
            Work::Idle => 11,
            Work::Hold(0, false) => 12,
            Work::Hold(0, true) => 13,
            Work::Hold(_, false) => 14,
            Work::Hold(_, true) => 15,
        }
    }

    fn series(self) -> usize {
        match self {
            Work::Hold(series, _) => series,
            _ => usize::from(matches!(self, Work::WlClosed | Work::WlPaced(_))),
        }
    }

    fn total(self) -> u64 {
        match self {
            Work::Warm => SLICES,
            Work::SliceClosed | Work::SlicePaced(_) | Work::WlClosed => ROUNDS * SLICES,
            Work::WlPaced(_) => BURST,
            Work::Static(..) | Work::Hold(..) => STATIC_FRAMES,
            Work::Idle => 0,
        }
    }
}

pub struct Bench {
    plan: Vec<Work>,
    at: usize,
    sent: u64,
    /// Present count at the start of the phase.
    base: u64,
    started: bool,
    since: Instant,
    /// The moment the last input arrived in a timed phase.
    drained: Option<Instant>,
    proxy: EventLoopProxy<Ev>,
}

impl Bench {
    pub fn new(scenario: &str, proxy: EventLoopProxy<Ev>) -> Self {
        let mut plan = vec![Work::Warm];
        for name in scenario.split(',') {
            match name {
                "slice" => plan.extend([Work::SliceClosed, Work::SlicePaced(33)]),
                "wl" => plan.extend([Work::WlClosed, Work::WlPaced(1), Work::WlPaced(16)]),
                "static" => plan.extend([
                    Work::Static(true, true),
                    Work::Static(false, true),
                    Work::Static(true, false),
                    Work::Static(false, false),
                ]),
                "upload" => plan.extend([
                    Work::Hold(0, false),
                    Work::Hold(0, true),
                    Work::Hold(1, false),
                    Work::Hold(1, true),
                ]),
                "idle" => plan.push(Work::Idle),
                _ => {}
            }
        }
        Self {
            plan,
            at: 0,
            sent: 0,
            base: 0,
            started: false,
            since: Instant::now(),
            drained: None,
            proxy,
        }
    }

    /// Applies input number `k` (from 0 in every phase).
    fn input(&mut self, app: &mut App, k: u64) {
        let work = self.plan[self.at];
        match work {
            Work::Warm | Work::SliceClosed | Work::SlicePaced(_) => {
                // In a state that starts at 0, the first step must be a change too.
                app.set_slice(((k + 1) % SLICES) as i64);
            }
            Work::WlClosed | Work::WlPaced(_) => {
                app.pane_mut().look.window_level = Some((40.0 + k as f64, 400.0 + 2.0 * k as f64));
                app.request(k + 1 == work.total());
            }
            Work::Static(..) | Work::Hold(..) | Work::Idle => {}
        }
        app.trace
            .mark("apply", k, app.pane().wanted.map_or(0, |w| w.seq));
    }

    pub fn external(&mut self, app: &mut App, k: u64) {
        app.trace.mark("recv", k, 0);
        self.input(app, k);
        self.sent = k + 1;
        if self.sent == self.plan[self.at].total() {
            self.drained = Some(Instant::now());
        }
    }

    fn settled(app: &App) -> bool {
        matches!((&app.pane().wanted, &app.pane().shown), (Some(w), Some(s))
            if s.request.seq == w.seq && app.presented_seq == w.seq)
    }

    fn next(&mut self, app: &mut App) {
        if matches!(self.plan[self.at], Work::WlPaced(_)) {
            self.verify(app);
        }
        app.trace.mark("end", self.plan[self.at].code(), 0);
        app.layers(true, true);
        app.reupload(false);
        self.at += 1;
        self.started = false;
        self.since = Instant::now();
    }

    /// After the measurement window has closed: the last window value and the pixels against the
    /// CPU reference (waits).
    fn verify(&mut self, app: &mut App) {
        let k = BURST - 1;
        let want = (40.0 + k as f64, 400.0 + 2.0 * k as f64);
        let window_ok = app.pane().shown.as_ref().is_some_and(|s| s.window == want);
        app.trace.mark("final_window", u64::from(window_ok), 0);
        match crate::smoke::parity(app) {
            Some((compared, mismatched)) => app.trace.mark("final_parity", compared, mismatched),
            None => app.trace.mark("final_parity", 0, 0),
        }
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        if self.at >= self.plan.len() {
            app.exit = true;
            return ControlFlow::Poll;
        }
        if self.since.elapsed() > Duration::from_secs(120) || !app.failures.is_empty() {
            app.fail(format!(
                "the bench phase did not complete: {:?}",
                self.plan[self.at]
            ));
            app.exit = true;
            return ControlFlow::Poll;
        }
        let work = self.plan[self.at];
        if !self.started {
            if app.study.is_none() || app.presenter.is_none() || !app.fonts_ready() {
                return ControlFlow::wait_duration(Duration::from_millis(5));
            }
            if app.pane().series != work.series() {
                app.select_series(work.series());
            }
            if !Self::settled(app) {
                if app.pane().wanted.is_none() {
                    app.request(false);
                }
                return ControlFlow::wait_duration(Duration::from_millis(5));
            }
            // Silence between phases: let the presentation of the previous phase finish.
            if self.since.elapsed() < Duration::from_millis(300) {
                return ControlFlow::wait_duration(Duration::from_millis(20));
            }
            self.started = true;
            self.since = Instant::now();
            self.sent = 0;
            self.drained = None;
            self.base = app.presents();
            app.trace.mark("begin", work.code(), self.base);
            match work {
                Work::SlicePaced(ms) | Work::WlPaced(ms) => {
                    self.spawn_driver(app, ms, work.total())
                }
                Work::Static(ui, image) => {
                    app.layers(ui, image);
                    app.redraw();
                }
                Work::Hold(_, again) => {
                    app.reupload(again);
                    app.redraw();
                }
                _ => {}
            }
        }
        match work {
            Work::Warm | Work::SliceClosed | Work::WlClosed => {
                if Self::settled(app) {
                    if self.sent == work.total() {
                        self.next(app);
                    } else {
                        let k = self.sent;
                        self.sent += 1;
                        app.trace.mark("gen", k, 0);
                        app.trace.mark("recv", k, 0);
                        self.input(app, k);
                    }
                }
            }
            Work::SlicePaced(_) | Work::WlPaced(_) => {
                if self
                    .drained
                    .is_some_and(|t| t.elapsed() > Duration::from_millis(500))
                    && Self::settled(app)
                {
                    self.next(app);
                }
            }
            Work::Static(..) | Work::Hold(..) => {
                if app.presents() != self.sent {
                    self.sent = app.presents();
                    app.redraw();
                }
                if app.presents() >= self.base + STATIC_FRAMES {
                    self.next(app);
                }
            }
            Work::Idle => {
                let left = IDLE.saturating_sub(self.since.elapsed());
                if left.is_zero() {
                    self.next(app);
                } else {
                    return ControlFlow::wait_duration(left);
                }
            }
        }
        ControlFlow::wait_duration(Duration::from_millis(5))
    }

    fn spawn_driver(&self, app: &App, interval_ms: u64, total: u64) {
        let proxy = self.proxy.clone();
        let trace = app.trace.clone();
        let _ = std::thread::Builder::new()
            .name("bench-input".into())
            .spawn(move || {
                let start = Instant::now();
                for k in 0..total {
                    let at = Duration::from_millis(interval_ms * (k + 1));
                    std::thread::sleep(at.saturating_sub(start.elapsed()));
                    trace.mark("gen", k, 0);
                    if proxy.send_event(Ev::Input(k)).is_err() {
                        return;
                    }
                }
            });
    }
}
