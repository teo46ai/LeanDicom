//! `--grid-smoke` and `--grid-bench`: multi-pane acceptance checks and measurement, in a real
//! window. Input is fed straight to the event handlers (NOT the operating-system mouse or
//! keyboard). Opens only the synthetic folder it generates itself. The pixel expectation is
//! computed here without calling production code.

use std::time::{Duration, Instant};

use lean_resources::Reservation;
use winit::event::MouseScrollDelta;
use winit::event_loop::ControlFlow;
use winit::keyboard::{Key, ModifiersState};

use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture::{self, read_mark};
use crate::input::{Button, Tool};
use crate::view::{self, Rect, View};

const STEP_LIMIT: Duration = Duration::from_secs(60);
/// Side lengths of the series in the experiment fixture; the 6th series (index 5) has non-square
/// pixels.
const SIDES: [usize; 9] = [256, 128, 192, 256, 128, 192, 256, 128, 256];
const ANISOTROPIC: usize = 5;
/// The scroll series (120 slices).
const LONG: usize = 3;
const WINDOWS: [(f64, f64); 4] = [
    (40.0, 400.0),
    (40.0, 80.0),
    (-600.0, 1500.0),
    (400.0, 1800.0),
];
const LAYOUTS: [(usize, usize); 4] = [(1, 1), (1, 2), (2, 2), (3, 3)];

/// HU value of marker pixel k of the fixture (an independent copy of the `fixture::pixels` rule).
fn hu(mark: usize, side: usize, x: usize, y: usize) -> f64 {
    let block = side / 8;
    let digit = x / (2 * block);
    if y < block && digit < 3 && x % (2 * block) < block {
        -160.0 + 20.0 * ((mark / 20usize.pow(digit as u32)) % 20) as f64
    } else if (x + y) % 64 < 32 && y > side / 2 {
        40.0
    } else {
        -1000.0
    }
}

/// DICOM LINEAR window, 16 bit clipping, 8 bit `>> 8`.
fn gray(x: f64, (level, width): (f64, f64)) -> u8 {
    let y = ((x - (level - 0.5)) / (width - 1.0) + 0.5).clamp(0.0, 1.0);
    ((y * 65535.0) as u16 >> 8) as u8
}

#[derive(Debug, Clone, Copy)]
struct Counters {
    decodes: u64,
    uploads: u64,
    draws: u64,
    accepted: u64,
    rejected: u64,
    presenter_uploads: u64,
}

fn counters(app: &App) -> Counters {
    Counters {
        decodes: app.physical_decodes,
        uploads: app.gpu_uploads,
        draws: app.gpu_draws,
        accepted: app.accepted,
        rejected: app.rejected,
        presenter_uploads: app.presenter.as_ref().map_or(0, |p| p.counters.cpu_uploads),
    }
}

/// Logical state of a pane; it must be preserved across a layout change.
type State = (bool, usize, usize, Option<(f64, f64)>, View, Option<u64>);

fn state(app: &App, i: usize) -> State {
    let p = &app.panes[i];
    (
        p.assigned,
        p.series,
        p.slice,
        p.look.window_level,
        p.look.view,
        p.shown.as_ref().map(|s| s.request.seq),
    )
}

struct Capture {
    w: u32,
    rgba: Vec<u8>,
}

impl Capture {
    /// Gray value by source pixel index in a 1:1 pane; `None` if clipped, under text or not gray.
    fn pixel(&self, app: &App, quad: (Rect, Rect), x: usize, y: usize) -> Option<u8> {
        let (r, v) = quad;
        let at = (r.x + x as f64, r.y + y as f64);
        if !v.contains(at) || app.overlays.iter().any(|o| o.contains(at)) {
            return None;
        }
        let o = (at.1 as usize * self.w as usize + at.0 as usize) * 4;
        let p = self.rgba.get(o..o + 3)?;
        (p[0] == p[1] && p[1] == p[2]).then_some(p[0])
    }

    /// RGB by source pixel index in a 1:1 pane; `None` if clipped or under text.
    fn rgb(&self, app: &App, quad: (Rect, Rect), x: usize, y: usize) -> Option<[u8; 3]> {
        let (r, v) = quad;
        let at = (r.x + x as f64, r.y + y as f64);
        if !v.contains(at) || app.overlays.iter().any(|o| o.contains(at)) {
            return None;
        }
        self.at(at)
    }

    /// RGB at the window position.
    fn at(&self, at: (f64, f64)) -> Option<[u8; 3]> {
        let o = (at.1 as usize * self.w as usize + at.0 as usize) * 4;
        self.rgba.get(o..o + 3).map(|p| [p[0], p[1], p[2]])
    }

    fn digest(&self, r: Rect) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for y in r.y as usize..(r.y + r.h) as usize {
            let row = (y * self.w as usize + r.x as usize) * 4;
            for &b in self.rgba.get(row..row + r.w as usize * 4).unwrap_or(&[]) {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }
}

fn capture(app: &mut App) -> Option<Capture> {
    let mut paint = app.build_ui()?;
    let quads = app.quads();
    let (w, _, rgba) = app.presenter.as_mut()?.capture(&mut paint, &quads).ok()?;
    Some(Capture { w, rgba })
}

fn quad_of(app: &App, i: usize) -> Option<(Rect, Rect)> {
    let id = app.panes[i].id;
    app.quads()
        .into_iter()
        .find(|q| q.0 == id)
        .map(|q| (q.1.rect, q.1.clip))
}

fn center(app: &App, i: usize) -> (f64, f64) {
    let v = app.panes[i].viewport;
    (v.x + v.w / 2.0, v.y + v.h / 2.0)
}

fn click(app: &mut App, button: Button) {
    app.press(button);
    app.release(button);
}

fn percentile(values: &[f64], p: f64) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    v.get(((v.len().saturating_sub(1)) as f64 * p).round() as usize)
        .copied()
        .unwrap_or(0.0)
}

/// (pane, series, window).
type Assign = (usize, usize, Option<(f64, f64)>);

mod cine;
mod codec;
mod color;
mod enhanced;
mod jpeg50;
pub(crate) mod measure;
mod nav;
mod rle;
mod settings_shots;
mod stream;
mod ui_shots;

/// Measurement points: image coordinates and their positions on screen.
type MeasurePoints = (Vec<(f64, f64)>, Vec<egui::Pos2>);

pub struct GridCheck {
    bench: Option<usize>,
    /// For screenshots: set up the layout and leave the window open.
    show: Option<String>,
    files: Option<DemoDir>,
    step: u32,
    n: usize,
    since: Instant,
    /// `true`: wait until all visible panes have settled and been presented once.
    settle: bool,
    presented: Option<u64>,
    pause: Option<Instant>,
    checks: Vec<(String, bool)>,
    /// Navigation experiments.
    pub nav: bool,
    /// Measurement checks.
    pub measure: bool,
    pub measure_bench: bool,
    /// Native / RLE comparison.
    pub rle: bool,
    /// Together with `rle`: the second series is JPEG Lossless SV1 instead of RLE. The "RLE" label
    /// in the report names changes.
    pub jpeg: bool,
    /// `.50` checks (`--jpeg50-smoke`, `--jpeg50-show`; only in the `jpeg-baseline` build).
    pub jpeg50: bool,
    /// Cine checks and measurement.
    pub cine: bool,
    pub cine_bench: bool,
    /// Color image checks and measurement.
    pub color: bool,
    pub color_bench: bool,
    /// Compressed color checks (`--codec-smoke`, `--codec-bench`).
    pub codec: bool,
    pub codec_bench: bool,
    codec_state: codec::State,
    /// The folder of `--stream-smoke` and `--stream-bench` (with `codec_bench`).
    pub stream: Option<std::path::PathBuf>,
    stream_state: stream::State,
    /// The folder in `stream` holds the Enhanced samples.
    pub enhanced: bool,
    enhanced_state: enhanced::State,
    /// Counter mark (presents or bytes read) and the frame held while paused.
    mark: u64,
    held_slice: Option<(usize, usize)>,
    play_peak: u64,
    case: usize,
    jobs: u64,
    sources: [u64; 3],
    variant: usize,
    thumbs: u64,
    probe: Option<Instant>,
    stale: std::collections::VecDeque<crate::app::FrameResult>,
    visible: Vec<f64>,
    numbers: Vec<(String, f64)>,
    before: Option<Counters>,
    /// The fake picker / clipboard provider of the folder form.
    fake_shell: Option<std::sync::Arc<std::sync::Mutex<crate::shell::Fake>>>,
    states: Vec<State>,
    digests: Vec<u64>,
    started: Instant,
    latency: Vec<f64>,
    result: Vec<f64>,
    gap: f64,
    last_present: Instant,
    pub done: bool,
    held: Option<Reservation>,
    /// The named report written to the folder (`ui_shots.json`, `settings_*.json`); rewritten with
    /// the final result at shutdown.
    /// Measurement points (image; image + screen) for the layout check.
    points: Option<Vec<(f64, f64)>>,
    screen_points: Option<MeasurePoints>,
    named: Option<String>,
    /// Mandatory outputs that could not be written (without paths).
    io: Vec<String>,
}

impl GridCheck {
    /// `bench`: `Some(side)` is a measurement, `None` the acceptance checks.
    pub fn new(bench: Option<usize>, show: Option<String>) -> Self {
        Self {
            bench,
            show,
            nav: false,
            measure: false,
            measure_bench: false,
            rle: false,
            jpeg: false,
            jpeg50: false,
            cine: false,
            cine_bench: false,
            color: false,
            color_bench: false,
            codec: false,
            codec_bench: false,
            codec_state: Default::default(),
            stream: None,
            stream_state: Default::default(),
            enhanced: false,
            enhanced_state: Default::default(),
            mark: 0,
            held_slice: None,
            play_peak: 0,
            case: 0,
            jobs: 0,
            sources: [0; 3],
            variant: 0,
            thumbs: 0,
            probe: None,
            stale: Default::default(),
            visible: Vec::new(),
            files: None,
            step: 0,
            n: 0,
            since: Instant::now(),
            settle: false,
            presented: None,
            pause: None,
            checks: Vec::new(),
            numbers: Vec::new(),
            before: None,
            fake_shell: None,
            states: Vec::new(),
            digests: Vec::new(),
            started: Instant::now(),
            latency: Vec::new(),
            result: Vec::new(),
            gap: 0.0,
            last_present: Instant::now(),
            done: false,
            held: None,
            points: None,
            screen_points: None,
            named: None,
            io: Vec::new(),
        }
    }

    fn check(&mut self, name: impl Into<String>, ok: bool) {
        let name = name.into();
        let name = if self.jpeg {
            name.replace("RLE", "JPEG-LL")
        } else {
            name
        };
        self.checks.push((name, ok));
    }

    fn number(&mut self, name: impl Into<String>, value: f64) {
        self.numbers.push((name.into(), value));
    }

    fn goto(&mut self, step: u32) {
        (self.step, self.n, self.since) = (step, 0, Instant::now());
    }

    fn next(&mut self) {
        self.goto(self.step + 1);
    }

    fn wait(&mut self) {
        (self.settle, self.presented, self.since) = (true, None, Instant::now());
    }

    fn settled(app: &App) -> bool {
        app.study.is_some()
            && app.panes.iter().enumerate().all(|(i, p)| {
                !app.visible(i)
                    || !p.assigned
                    || !p.error.is_empty()
                    || matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
            })
    }

    fn finish(&mut self, app: &mut App) {
        self.done = true;
        app.exit = true;
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        let tick = ControlFlow::wait_duration(Duration::from_millis(1));
        if self.done {
            return ControlFlow::Wait;
        }
        if self.since.elapsed() > STEP_LIMIT {
            for (i, p) in app.panes.iter().enumerate() {
                eprintln!(
                    "DIAG pane {i}: assigned {} series {} slice {} requested {:?} shown {:?} \
                     error {:?} visible {} presents {} settle {} dialog {}",
                    p.assigned,
                    p.series,
                    p.slice,
                    p.wanted.as_ref().map(|w| (w.series, w.slice, w.seq)),
                    p.shown
                        .as_ref()
                        .map(|s| (s.request.series, s.request.slice, s.request.seq)),
                    p.error,
                    app.visible(i),
                    app.presents(),
                    self.settle,
                    app.dialog.is_some()
                );
            }
            let name = format!("step {} timed out", self.step);
            self.check(name, false);
            self.finish(app);
            return tick;
        }
        if let Some(until) = self.pause {
            if Instant::now() < until {
                return tick;
            }
            self.pause = None;
        }
        if self.settle {
            if !Self::settled(app) {
                return tick;
            }
            match self.presented {
                None => {
                    self.presented = Some(app.presents());
                    app.redraw();
                    return tick;
                }
                Some(mark) if app.presents() <= mark => return tick,
                Some(_) => self.settle = false,
            }
        }
        if app.presenter.is_none() || !app.fonts_ready() {
            return tick;
        }
        if self.show.is_some() {
            return if self.jpeg50 {
                self.jpeg50_show(app)
            } else if self.rle {
                self.rle_show(app)
            } else if self.measure {
                self.measure_show(app)
            } else if self.nav {
                self.nav_show(app)
            } else {
                self.show_step(app)
            };
        }
        match self.bench {
            Some(side) if !self.rle => self.bench_step(app, side),
            Some(_) => self.check_step(app),
            None => self.check_step(app),
        }
        tick
    }

    fn open(&mut self, app: &mut App, dir: std::io::Result<DemoDir>) {
        match dir {
            Ok(dir) => {
                app.path_text = dir.path().display().to_string();
                self.files = Some(dir);
                app.act(Act::OpenPath);
                self.wait();
                self.next();
            }
            Err(e) => {
                self.check(format!("the fixture could not be written: {e}"), false);
                self.finish(app);
            }
        }
    }

    /// Compares a pane set to 1:1 with the independent expectation: (compared, different).
    fn parity(
        app: &App,
        shot: &Capture,
        i: usize,
        mark: usize,
        side: usize,
        window: (f64, f64),
    ) -> (u64, u64) {
        let (mut compared, mut wrong) = (0, 0);
        let Some(quad) = quad_of(app, i) else {
            return (0, 0);
        };
        for y in 0..side {
            for x in 0..side {
                if let Some(seen) = shot.pixel(app, quad, x, y) {
                    compared += 1;
                    wrong += u64::from(seen != gray(hu(mark, side, x, y), window));
                }
            }
        }
        (compared, wrong)
    }

    fn native(app: &mut App, i: usize) {
        if let Some(shape) = app.image_shape_in(i) {
            app.panes[i].look.view = view::native(app.panes[i].viewport, shape);
        }
    }

    /// Requests the given panes at the same time (without a one-by-one assignment order).
    fn show(app: &mut App, list: &[Assign]) {
        for &(i, series, window) in list {
            let p = &mut app.panes[i];
            (p.assigned, p.series, p.slice) = (true, series, 0);
            p.look = Default::default();
            p.look.window_level = window;
            p.shown = None;
        }
        for &(i, ..) in list {
            app.request_pane(i, false);
        }
    }

    fn check_step(&mut self, app: &mut App) {
        if self.enhanced {
            return self.enhanced_step(app);
        }
        if self.stream.is_some() && !self.codec_bench {
            return self.stream_step(app);
        }
        if self.codec {
            return if self.codec_bench {
                self.codec_bench_step(app)
            } else {
                self.codec_step(app)
            };
        }
        if self.color {
            return self.color_step(app);
        }
        if self.cine {
            return self.cine_step(app);
        }
        if self.measure_bench {
            return self.measure_bench_step(app);
        }
        if self.measure {
            return self.measure_step(app);
        }
        if self.nav {
            return self.nav_step(app);
        }
        if self.jpeg50 {
            return self.jpeg50_step(app);
        }
        if self.rle {
            if let Some(side) = self.bench {
                return self.rle_bench(app, side);
            }
            return self.rle_step(app);
        }
        match self.step {
            0 => {
                let dir = fixture::grid(&SIDES, LONG, ANISOTROPIC);
                self.open(app, dir);
            }
            // Experiment 1: same series and slice, four panes, four windows.
            1 => {
                // Thumbnail decodes must not get mixed into the counters.
                if app.thumbs_pending() {
                    return;
                }
                app.set_grid(2, 2);
                app.request_pane(0, false);
                self.wait();
                self.next();
            }
            2 => {
                self.before = Some(counters(app));
                let list: Vec<_> = (0..4).map(|i| (i, 6, Some(WINDOWS[i]))).collect();
                Self::show(app, &list);
                self.wait();
                self.next();
            }
            3 => {
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                let gpu = app.panes[0].shown.as_ref().is_some_and(|s| s.gpu_pixels);
                self.number("dort_bolme_fiziksel_decode", (b.decodes - a.decodes) as f64);
                self.number("dort_bolme_ham_gpu_yukleme", (b.uploads - a.uploads) as f64);
                self.number("dort_bolme_gpu_cizim", (b.draws - a.draws) as f64);
                self.check(
                    "same slice: a single physical decode",
                    b.decodes - a.decodes == 1,
                );
                if gpu {
                    self.check(
                        "same slice: a single raw GPU upload",
                        b.uploads - a.uploads == 1,
                    );
                    self.check("four windows: four GPU draws", b.draws - a.draws == 4);
                }
                (0..4).for_each(|i| Self::native(app, i));
                self.before = Some(b);
                app.redraw();
                self.wait();
                self.next();
            }
            4 => {
                let Some(shot) = capture(app) else { return };
                for (i, window) in WINDOWS.iter().enumerate() {
                    let (compared, wrong) = Self::parity(app, &shot, i, 6 * 400, SIDES[6], *window);
                    self.check(
                        format!(
                            "the window of pane {} matches the independent expectation \
                                 ({compared} px, {wrong} different)",
                            i + 1
                        ),
                        compared > 10_000 && wrong == 0,
                    );
                }
                let now = counters(app);
                let a = self.before.unwrap_or(now);
                self.check(
                    "zoom / pan cause no raw pixel work",
                    now.decodes == a.decodes && now.uploads == a.uploads && now.draws == a.draws,
                );
                self.states = (0..4).map(|i| state(app, i)).collect();
                self.digests = (1..4).map(|i| shot.digest(app.panes[i].viewport)).collect();
                self.before = Some(now);
                self.next();
            }
            // Experiment 2: only one pane changes, 100 times.
            5 => {
                if self.n < 100 {
                    app.panes[0].look.window_level = Some((40.0 + self.n as f64, 400.0));
                    app.request_pane(0, false);
                    self.n += 1;
                    self.since = Instant::now();
                    self.wait();
                    return;
                }
                let Some(shot) = capture(app) else { return };
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.check(
                    "100 windows: the identity of the other three panes is unchanged",
                    (1..4).all(|i| state(app, i) == self.states[i]),
                );
                self.check(
                    "100 windows: the pixels of the other three panes are unchanged",
                    (1..4).all(|i| shot.digest(app.panes[i].viewport) == self.digests[i - 1]),
                );
                self.check(
                    "100 windows: no new decode and no raw upload",
                    b.decodes == a.decodes && b.uploads == a.uploads,
                );
                self.check(
                    "100 windows: results only for the pane that changes",
                    b.accepted - a.accepted == 100 && b.draws - a.draws <= 100,
                );
                self.number("yuz_pencere_gpu_cizim", (b.draws - a.draws) as f64);
                self.next();
            }
            // Experiment 3: nine panes, nine series with markers.
            6 => {
                app.set_grid(3, 3);
                let list: Vec<_> = (0..9).map(|i| (i, i, None)).collect();
                Self::show(app, &list);
                self.wait();
                self.next();
            }
            7 => {
                (0..9)
                    .filter(|&i| i != ANISOTROPIC)
                    .for_each(|i| Self::native(app, i));
                app.redraw();
                self.wait();
                self.next();
            }
            8 => {
                let Some(shot) = capture(app) else { return };
                for i in (0..9).filter(|&i| i != ANISOTROPIC) {
                    let side = SIDES[i];
                    let Some(quad) = quad_of(app, i) else {
                        self.check(format!("pane {} has no image", i + 1), false);
                        continue;
                    };
                    let mut plane = vec![0; side * side];
                    let block = side / 8;
                    let readable = (0..3).all(|d| {
                        let (x, y) = (d * 2 * block + block / 2, block / 2);
                        shot.pixel(app, quad, x, y)
                            .map(|v| plane[y * side + x] = v)
                            .is_some()
                    });
                    let mark = read_mark(&plane, side);
                    let (compared, wrong) = Self::parity(app, &shot, i, i * 400, side, WINDOWS[0]);
                    self.check(
                        format!(
                            "3×3 pane {}: series marker {mark}, {compared} px, {wrong} different",
                            i + 1
                        ),
                        (!readable || mark == i * 400) && compared > 5_000 && wrong == 0,
                    );
                }
                let cells: Vec<Rect> = app.panes.iter().map(|p| p.cell).collect();
                let spread = |f: fn(&Rect) -> f64| {
                    cells.iter().map(f).fold(0.0, f64::max)
                        - cells.iter().map(f).fold(f64::MAX, f64::min)
                };
                self.check(
                    "3×3 panes differ by at most 1 px",
                    spread(|r| r.w) <= 1.0 && spread(|r| r.h) <= 1.0,
                );
                let apart = cells.iter().enumerate().all(|(i, a)| {
                    cells[i + 1..].iter().all(|b| {
                        a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y
                    })
                });
                let inside = app.panes.iter().all(|p| {
                    let (v, c) = (p.viewport, p.cell);
                    v.x >= c.x && v.y >= c.y && v.x + v.w <= c.x + c.w && v.y + v.h <= c.y + c.h
                });
                self.check(
                    "panes do not overlap, and the image area is inside the cell",
                    apart && inside,
                );
                self.states = (0..9).map(|i| state(app, i)).collect();
                app.accept_log = Some(Vec::new());
                self.before = Some(counters(app));
                self.next();
            }
            // 100 forward, 100 back and a jump in one pane.
            9 => {
                let target = match self.n {
                    0..100 => self.n + 1,
                    100..200 => 199 - self.n,
                    200 => 119,
                    201 => 5,
                    _ => {
                        self.next();
                        return;
                    }
                };
                app.set_slice_in(LONG, target as i64);
                self.n += 1;
                self.since = Instant::now();
                self.wait();
            }
            // Fast direction changes: requests without waiting for results.
            10 => {
                let target = match self.n {
                    0..80 => 5 + self.n,
                    80..130 => 84 - (self.n - 80),
                    130..180 => 35 + (self.n - 130),
                    _ => {
                        self.wait();
                        self.next();
                        return;
                    }
                };
                app.set_slice_in(LONG, target as i64);
                self.n += 1;
                self.since = Instant::now();
                self.pause = Some(Instant::now() + Duration::from_millis(1));
            }
            11 => {
                let log = app.accept_log.take().unwrap_or_default();
                let id = app.panes[LONG].id;
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.check(
                    "no result arrived at another pane",
                    log.iter().all(|e| e.pane == id),
                );
                self.check(
                    "the state of the other eight panes is unchanged",
                    (0..9)
                        .filter(|&i| i != LONG)
                        .all(|i| state(app, i) == self.states[i]),
                );
                // Every result moves from what is on screen toward the target, or is the target
                // itself.
                let onward = log.iter().all(|e| {
                    e.slice == e.target
                        || e.previous.is_some_and(|p| {
                            (p < e.slice && e.slice < e.target)
                                || (e.target < e.slice && e.slice < p)
                        })
                });
                self.check(
                    "intermediate frames go in the right direction, with no jump back",
                    onward,
                );
                self.check(
                    "the final target is right",
                    app.panes[LONG]
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.request.slice == app.panes[LONG].slice),
                );
                self.check(
                    "only the scrolled series was read",
                    b.decodes - a.decodes <= 120,
                );
                // A frame evicted from the cache can be loaded again: a measurement, not a limit.
                self.number("kaydirma_ham_gpu_yukleme", (b.uploads - a.uploads) as f64);
                self.number("kaydirma_sonuc", log.len() as f64);
                self.number("kaydirma_reddedilen", (b.rejected - a.rejected) as f64);
                self.number("kaydirma_decode", (b.decodes - a.decodes) as f64);
                self.number("kaydirma_gpu_cizim", (b.draws - a.draws) as f64);
                self.next();
            }
            // Layout changes.
            12 => {
                app.set_grid(1, 1);
                self.wait();
                self.next();
            }
            13 => {
                app.set_grid(2, 2);
                self.check(
                    "new panes are empty when the grid grows",
                    (1..4).all(|i| !app.panes[i].assigned),
                );
                Self::show(
                    app,
                    &[(1, 1, Some(WINDOWS[1])), (2, 2, None), (3, LONG, None)],
                );
                self.wait();
                self.next();
            }
            14 => {
                app.panes[2].look.view = View {
                    zoom: 1.7,
                    pan: (12.0, -8.0),
                };
                app.set_slice_in(3, 7);
                self.wait();
                self.next();
            }
            15 => {
                self.states = (0..4).map(|i| state(app, i)).collect();
                self.before = Some(counters(app));
                self.digests = vec![app.panes[1].viewport.w as u64];
                app.toggle_maximize(1);
                self.wait();
                self.next();
            }
            16 => {
                self.check(
                    "the maximized pane is wider",
                    app.panes[1].viewport.w as u64 > self.digests[0] && app.quads().len() == 1,
                );
                self.check(
                    "hidden panes are unchanged while one is maximized",
                    (0..4).all(|i| state(app, i) == self.states[i]),
                );
                app.panes[1].look.view.zoom = 3.0;
                app.toggle_maximize(1);
                self.wait();
                self.next();
            }
            17 => {
                let (a, b) = (self.before.unwrap_or(counters(app)), counters(app));
                self.check(
                    "all states are the same on return",
                    (0..4).all(|i| state(app, i) == self.states[i]),
                );
                self.check(
                    "maximize / restore does no new pixel work",
                    a.decodes == b.decodes && a.uploads == b.uploads && a.draws == b.draws,
                );
                app.set_grid(3, 3);
                self.wait();
                self.next();
            }
            18 => {
                self.check(
                    "the first four stay when growing to 3×3",
                    (0..4).all(|i| state(app, i) == self.states[i])
                        && (4..9).all(|i| !app.panes[i].assigned),
                );
                app.set_grid(1, 1);
                self.wait();
                self.next();
            }
            19 => {
                self.check(
                    "the first pane stays when shrinking to 1×1",
                    app.panes.len() == 1 && state(app, 0) == self.states[0],
                );
                // Ctrl+1…9 ve Ctrl+Shift+E.
                let mut ok = true;
                app.set_modifiers(ModifiersState::CONTROL);
                for digit in 1..=9u32 {
                    app.key(&Key::Character(digit.to_string().as_str().into()), false);
                    ok &= app.grid == ((digit as usize - 1) / 3 + 1, (digit as usize - 1) % 3 + 1);
                }
                self.check("order of Ctrl+1…9", ok);
                app.col_shares = Some(vec![5.0, 1.0, 1.0]);
                app.set_modifiers(ModifiersState::CONTROL | ModifiersState::SHIFT);
                app.key(&Key::Character("E".into()), false);
                self.check("Ctrl+Shift+E equalizes", app.col_shares.is_none());
                app.set_modifiers(ModifiersState::empty());
                // A delayed job and a cell that was set up again.
                app.set_grid(2, 2);
                Self::show(app, &[(3, 1, None)]);
                self.wait();
                self.next();
            }
            20 => {
                app.hold_results();
                app.set_slice_in(3, 1);
                self.next();
            }
            21 => {
                if app.held() < 1 {
                    return;
                }
                let before = app.rejected;
                app.set_grid(1, 1);
                app.set_grid(2, 2);
                app.stop_holding();
                self.check(
                    "a cell that was set up again does not receive the old result",
                    app.rejected > before && app.panes[3].shown.is_none() && !app.panes[3].assigned,
                );
                app.assign_to(3, 2);
                self.wait();
                self.next();
            }
            // A problem series: the file disappears after the scan.
            22 => {
                self.check(
                    "a reused cell shows the new series",
                    app.panes[3]
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.request.series == 2),
                );
                app.assign_to(2, 8);
                self.wait();
                self.next();
            }
            23 => {
                let removed = self.files.as_ref().is_some_and(|f| {
                    std::fs::remove_file(f.path().join("s1-9-1-00002.dcm")).is_ok()
                });
                self.check("the test file was removed", removed);
                self.states = [0, 3].map(|i| state(app, i)).to_vec();
                app.set_slice_in(2, 5);
                self.wait();
                self.next();
            }
            24 => {
                self.check(
                    "a corrupt slice is an error only in its own pane",
                    !app.panes[2].error.is_empty() && app.panes[2].shown.is_none(),
                );
                self.check(
                    "other panes are not affected",
                    [0, 3].map(|i| state(app, i)).to_vec() == self.states,
                );
                app.set_slice_in(2, 0);
                self.wait();
                self.next();
            }
            // Drag and drop.
            25 => {
                self.check(
                    "the pane with the error recovers on another slice",
                    app.panes[2].shown.is_some() && app.panes[2].error.is_empty(),
                );
                self.states = (0..4).map(|i| state(app, i)).collect();
                app.series_drag = Some(4);
                app.cursor = center(app, 1);
                app.redraw();
                self.pause = Some(Instant::now() + Duration::from_millis(100));
                self.next();
            }
            26 => {
                self.wait();
                self.next();
            }
            27 => {
                self.check(
                    "a drop changes only the target",
                    app.panes[1].series == 4
                        && app.panes[1].assigned
                        && app.active == 1
                        && [0, 2, 3].iter().all(|&i| state(app, i) == self.states[i]),
                );
                self.states = (0..4).map(|i| state(app, i)).collect();
                app.series_drag = Some(5);
                app.cursor = (5.0, 5.0);
                app.redraw();
                self.pause = Some(Instant::now() + Duration::from_millis(100));
                self.next();
            }
            28 => {
                self.check(
                    "an invalid drop changes no pane",
                    app.series_drag.is_none() && (0..4).all(|i| state(app, i) == self.states[i]),
                );
                app.series_drag = Some(5);
                app.escape(false);
                app.cursor = center(app, 0);
                app.redraw();
                self.pause = Some(Instant::now() + Duration::from_millis(100));
                self.next();
            }
            29 => {
                self.check(
                    "Esc cancels the drag",
                    app.series_drag.is_none()
                        && app.dialog.is_none()
                        && (0..4).all(|i| state(app, i) == self.states[i]),
                );
                app.set_grid(1, 1);
                app.set_grid(2, 2);
                app.activate(0);
                app.select_series(2);
                self.check(
                    "a selection from the list goes to the first empty pane",
                    app.active == 1 && app.panes[1].series == 2 && app.panes[0].series == 0,
                );
                Self::show(app, &[(2, 1, None), (3, LONG, None)]);
                self.wait();
                self.next();
            }
            30 => {
                self.mouse(app);
                self.next();
            }
            // The 800 ms limit after Area Zoom.
            31 => {
                app.activate(1);
                app.cursor = center(app, 1);
                app.act(Act::BoxZoom);
                let c = app.cursor;
                app.press(Button::Left);
                app.drag_to((c.0 + 60.0, c.1 + 60.0));
                app.release(Button::Left);
                app.cursor = c;
                click(app, Button::Left);
                click(app, Button::Left);
                self.check(
                    "does not maximize within 800 ms after Area Zoom",
                    app.maximized.is_none(),
                );
                self.pause = Some(Instant::now() + Duration::from_millis(850));
                self.next();
            }
            32 => {
                // The real mouse pointer may have moved during the wait.
                app.cursor = center(app, 1);
                click(app, Button::Left);
                click(app, Button::Left);
                self.check(
                    "maximizes once 800 ms have passed",
                    app.maximized == Some(1),
                );
                app.toggle_maximize(1);
                self.wait();
                self.next();
            }
            // Memory pressure: the remaining budget is held, and one pane requests a new slice.
            33 => {
                let left = app.budget_left();
                let hold = app.hold_budget(left);
                self.check("the budget was held", hold.is_some());
                let others = [1, 2, 3].map(|i| state(app, i));
                app.set_slice_in(0, 7);
                self.check(
                    "other panes do not change under pressure",
                    [1, 2, 3].map(|i| state(app, i)) == others,
                );
                self.states = others.to_vec();
                self.held = hold;
                self.wait();
                self.next();
            }
            34 => {
                self.check(
                    "other panes keep their image under pressure",
                    (1..4).all(|i| app.panes[i].shown.is_some()),
                );
                let served = app.panes[0].error.is_empty();
                self.number(
                    "baski_altinda_yeni_kesit_gosterildi",
                    f64::from(u8::from(served)),
                );
                self.held = None;
                app.set_slice_in(0, 6);
                self.wait();
                self.next();
            }
            35 => {
                if !app.panes[0].error.is_empty() {
                    let error = app.panes[0].error.clone();
                    self.check(format!("error after the pressure: {error}"), false);
                }
                self.check(
                    "recovers when the pressure is gone",
                    app.panes[0]
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.request.slice == 6),
                );
                app.hold_thumbs = Some(Vec::new());
                // Opening the same root again does not scan it (the tab is activated); for a fresh
                // open it is closed first.
                app.close_study();
                app.act(Act::OpenPath);
                self.wait();
                self.next();
            }
            // A late thumbnail: A's is held, B is opened (same list order), then it is released.
            36 | 38 => {
                if app.hold_thumbs.as_ref().is_none_or(Vec::is_empty) {
                    return;
                }
                self.before = Some(counters(app));
                let dir = if self.step == 36 {
                    fixture::volume(4, 64)
                } else {
                    fixture::grid(&SIDES, LONG, ANISOTROPIC)
                };
                self.digests = vec![app.study_gen];
                self.open(app, dir);
            }
            37 | 39 => {
                // Wait until the new study has been applied (while the old one is open the list
                // looks "settled"). A new folder becomes a new tab and the open tab stays active
                // (as in C++); the test switches to the new tab as a user would.
                if app.study_gen == self.digests[0] {
                    if app.scanning.is_none() && app.tabs.len() > 1 {
                        app.act(Act::Tab(app.tabs.len() - 1));
                    }
                    return;
                }
                let made = app.thumbs_made;
                let stale = app.release_stale_thumbs();
                self.check(
                    format!("{stale} thumbnails of the old study are not applied to the new study"),
                    stale > 0 && app.thumbs_made == made,
                );
                self.next();
            }
            40 => {
                // After closing: no held result is applied.
                if app.hold_thumbs.as_ref().is_none_or(Vec::is_empty) {
                    return;
                }
                app.close_study();
                app.release_stale_thumbs();
                self.check(
                    "a thumbnail of the closed study is not applied",
                    app.thumbs.is_empty(),
                );
                app.hold_thumbs = None;
                // Scan cancellation: the pending job and the reservation are released.
                app.act(Act::OpenPath);
                app.act(Act::CancelScan);
                self.check(
                    "a cancelled scan opens no study",
                    app.study.is_none() && app.scanning.is_none(),
                );
                self.number("iptal_sonrasi_kuyruk", app.queue_depth().1 as f64);
                self.number("iptal_sonrasi_rezervasyon_bayt", app.reserved() as f64);
                app.act(Act::OpenPath);
                self.wait();
                self.next();
            }
            41 => {
                self.check("opens again after the cancellation", app.study.is_some());
                // Shutdown: exit while nine panes are waiting for work.
                app.set_grid(3, 3);
                let list: Vec<_> = (0..9).map(|i| (i, i % 8, Some(WINDOWS[i % 4]))).collect();
                Self::show(app, &list);
                self.finish(app);
            }
            _ => self.finish(app),
        }
    }

    /// Double-click, wheel target, drag limit and focus loss.
    fn mouse(&mut self, app: &mut App) {
        app.act(Act::Tool(Tool::Scroll));
        app.activate(0);
        app.cursor = center(app, 1);
        click(app, Button::Left);
        click(app, Button::Left);
        self.check(
            "a left double-click maximizes",
            app.maximized == Some(1) && app.active == 1,
        );
        click(app, Button::Left);
        click(app, Button::Left);
        self.check("a second double-click restores", app.maximized.is_none());
        for (name, button, modifiers) in [
            ("right", Button::Right, ModifiersState::empty()),
            ("orta", Button::Middle, ModifiersState::empty()),
            ("Ctrl", Button::Left, ModifiersState::CONTROL),
            ("Shift", Button::Left, ModifiersState::SHIFT),
        ] {
            app.set_modifiers(modifiers);
            app.cursor = center(app, 1);
            click(app, button);
            click(app, button);
            self.check(
                format!("a {name} double-click does not maximize"),
                app.maximized.is_none(),
            );
            app.set_modifiers(ModifiersState::empty());
        }
        let notch = |y| MouseScrollDelta::LineDelta(0.0, y);
        app.activate(0);
        let before: Vec<usize> = (0..4).map(|i| app.panes[i].slice).collect();
        app.cursor = center(app, 3);
        app.wheel_event(notch(-1.0));
        self.check(
            "the wheel goes to the pane under the pointer and activates it",
            app.active == 3
                && app.panes[3].slice == before[3] + 1
                && (0..3).all(|i| app.panes[i].slice == before[i]),
        );
        app.wheel_event(notch(-0.6));
        app.cursor = center(app, 2);
        app.wheel_event(notch(-0.6));
        self.check(
            "the wheel remainder is not carried between panes",
            app.panes[2].slice == before[2] && app.panes[3].slice == before[3] + 1,
        );
        let views: Vec<View> = (0..4).map(|i| app.panes[i].look.view).collect();
        app.cursor = center(app, 0);
        app.press(Button::Middle);
        app.drag_to(center(app, 1));
        app.release(Button::Middle);
        self.check(
            "a drag that crosses the border stays in its own pane",
            app.panes[0].look.view != views[0]
                && (1..4).all(|i| app.panes[i].look.view == views[i]),
        );
        app.cursor = center(app, 0);
        app.press(Button::Middle);
        app.focus_lost();
        let view = app.panes[0].look.view;
        app.drag_to(center(app, 2));
        self.check(
            "focus loss ends the drag",
            app.panes[0].look.view == view && app.panes[2].look.view == views[2],
        );
        app.act(Act::DicomInfo);
        let slice = app.panes[0].slice;
        app.cursor = center(app, 0);
        app.wheel_event(notch(-1.0));
        click(app, Button::Left);
        click(app, Button::Left);
        self.check(
            "no pane input while a modal is open",
            app.panes[0].slice == slice && app.maximized.is_none(),
        );
        app.escape(false);
        // Ctrl+drag over an empty area has no effect.
        app.set_modifiers(ModifiersState::CONTROL);
        app.cursor = center(app, 0);
        app.press(Button::Left);
        app.drag_to(center(app, 1));
        app.release(Button::Left);
        app.set_modifiers(ModifiersState::empty());
        self.check("Ctrl+drag has no effect", app.panes[0].look.view == view);
    }

    /// Sets up the layout and idles; the window is captured and closed from outside.
    fn show_step(&mut self, app: &mut App) -> ControlFlow {
        let name = self.show.clone().unwrap_or_default();
        match self.step {
            0 => self.open(app, fixture::grid(&SIDES, LONG, ANISOTROPIC)),
            1 => {
                if app.thumbs_pending() {
                    return ControlFlow::wait_duration(Duration::from_millis(5));
                }
                let (rows, columns) = match name.as_str() {
                    "1x2" => (1, 2),
                    "3x3" => (3, 3),
                    _ => (2, 2),
                };
                app.set_grid(rows, columns);
                let list: Vec<_> = (0..app.panes.len()).map(|i| (i, i, None)).collect();
                Self::show(app, &list);
                self.wait();
                self.next();
            }
            2 => {
                if name == "max" {
                    app.toggle_maximize(1);
                }
                self.wait();
                self.next();
            }
            3 => {
                println!("ready");
                self.next();
            }
            _ => return ControlFlow::Wait,
        }
        ControlFlow::wait_duration(Duration::from_millis(5))
    }

    /// Measurement: a cold fill and 100 slices in the active pane for every layout.
    fn bench_step(&mut self, app: &mut App, side: usize) {
        let layout = (self.step.saturating_sub(1) / 3) as usize;
        if self.step == 0 {
            let slices = if side > 1024 { 40 } else { 90 };
            let dir = fixture::volume(slices, side);
            self.open(app, dir);
            return;
        }
        let Some(&(rows, columns)) = LAYOUTS.get(layout) else {
            self.finish(app);
            return;
        };
        let tag = format!("{rows}x{columns}");
        let slices = app.slices_in(0);
        match (self.step - 1) % 3 {
            0 => {
                // New paths: the frames of the previous layout must not come from the cache (equal
                // cold conditions).
                app.close_study();
                let slices = if side > 1024 { 40 } else { 90 };
                self.open(app, fixture::volume(slices, side));
            }
            1 => {
                if app.study.is_none() {
                    return;
                }
                app.set_grid(rows, columns);
                let panes = app.panes.len();
                let same = app.options.bench_same;
                self.started = Instant::now();
                for i in 0..panes {
                    let p = &mut app.panes[i];
                    (p.assigned, p.series) = (true, 0);
                    // The active pane scrolls through the same first half in every layout; the
                    // others wait in the second half.
                    p.slice = if i == 0 {
                        0
                    } else if same {
                        slices / 2
                    } else {
                        slices / 2 + (i - 1) * (slices - slices / 2) / 8
                    };
                    app.request_pane(i, false);
                }
                self.wait();
                self.next();
                self.latency.clear();
                self.result.clear();
                self.gap = 0.0;
            }
            _ => {
                if self.n == 0 {
                    self.number(
                        format!("{tag}_dolum_ms"),
                        self.started.elapsed().as_secs_f64() * 1000.0,
                    );
                    self.before = Some(counters(app));
                    self.last_present = Instant::now();
                    app.activate(0);
                } else {
                    let now = Instant::now();
                    self.latency
                        .push(now.duration_since(self.started).as_secs_f64() * 1000.0);
                    self.gap = self
                        .gap
                        .max(now.duration_since(self.last_present).as_secs_f64() * 1000.0);
                    self.last_present = now;
                    if let Some(at) = app.accept_log.as_ref().and_then(|l| l.last()).map(|e| e.at) {
                        self.result
                            .push(at.duration_since(self.started).as_secs_f64() * 1000.0);
                    }
                }
                if self.n < 100 {
                    // 1…top…1: forward and back under the same conditions.
                    let span = slices / 2 - 1;
                    let at = self.n % (2 * span);
                    let target = if at < span { at + 1 } else { 2 * span - at - 1 };
                    app.accept_log = Some(Vec::new());
                    self.started = Instant::now();
                    app.set_slice_in(0, target as i64);
                    self.n += 1;
                    self.since = Instant::now();
                    self.wait();
                    return;
                }
                let b = counters(app);
                let a = self.before.unwrap_or(b);
                let (latency, result, gap) = (
                    std::mem::take(&mut self.latency),
                    std::mem::take(&mut self.result),
                    self.gap,
                );
                for (name, value) in [
                    ("sunum_p50_ms", percentile(&latency, 0.5)),
                    ("sunum_p95_ms", percentile(&latency, 0.95)),
                    ("sonuc_p50_ms", percentile(&result, 0.5)),
                    ("sonuc_p95_ms", percentile(&result, 0.95)),
                    ("en_uzun_sunum_araligi_ms", gap),
                    ("ornek", latency.len() as f64),
                    ("decode", (b.decodes - a.decodes) as f64),
                    ("gpu_yukleme", (b.uploads - a.uploads) as f64),
                    ("gpu_cizim", (b.draws - a.draws) as f64),
                    (
                        "cpu_sunum_yuklemesi",
                        (b.presenter_uploads - a.presenter_uploads) as f64,
                    ),
                    ("rezervasyon_bayt", app.reserved() as f64),
                    ("kuyruk_tepe", app.queue_depth().0 as f64),
                    ("kuyruk_son", app.queue_depth().1 as f64),
                    (
                        "gpu_tepe_bayt",
                        app.gpu_stats.map_or(0.0, |s| s.gpu_peak as f64),
                    ),
                    (
                        "gpu_tahliye",
                        app.gpu_stats.map_or(0.0, |s| s.evictions as f64),
                    ),
                    ("gpu_giris", app.gpu_stats.map_or(0.0, |s| s.entries as f64)),
                    ("gpu_ret", app.gpu_stats.map_or(0.0, |s| s.rejected as f64)),
                    ("cpu_geri_donus", app.cpu_fallbacks as f64),
                    (
                        "hatali_bolme",
                        app.panes.iter().filter(|p| !p.error.is_empty()).count() as f64,
                    ),
                ] {
                    self.number(format!("{tag}_{name}"), value);
                }
                self.next();
            }
        }
    }

    /// Final verdict of the run: finished, all checks passed, the mandatory outputs were written,
    /// and at shutdown there is no reservation left and no torn frame.
    pub fn verdict(&self, app: &App, leaked: u64) -> bool {
        self.done
            && self.checks.iter().all(|c| c.1)
            && self.io.is_empty()
            && leaked == 0
            && app.torn == 0
    }

    /// Interactive `--*-show` mode: no report target; the user closes the window.
    pub fn interactive(&self, app: &App) -> bool {
        !self.done && app.options.ui_shots.is_none()
    }

    /// Mandatory outputs that could not be written.
    pub fn io_errors(&self) -> &[String] {
        &self.io
    }

    pub fn report(&self, app: &App, adapter: &str, leaked: u64) -> (String, bool) {
        let pass = self.verdict(app, leaked);
        let checks: Vec<String> = self
            .checks
            .iter()
            .map(|(n, ok)| format!("    [{n:?}, {ok}]"))
            .collect();
        let numbers: Vec<String> = self
            .numbers
            .iter()
            .map(|(n, v)| format!("    {n:?}: {}", (v * 1000.0).round() / 1000.0))
            .collect();
        (
            format!(
                "{{\n  \"pass\": {pass},\n  \"adapter\": {adapter:?},\n  \"leaked_bytes\": {leaked},\n  \"peak_reserved_bytes\": {},\n  \"torn\": {},\n  \"checks\": [\n{}\n  ],\n  \"numbers\": {{\n{}\n  }}\n}}\n",
                app.peak_reserved,
                app.torn,
                checks.join(",\n"),
                numbers.join(",\n")
            ),
            pass,
        )
    }
}
