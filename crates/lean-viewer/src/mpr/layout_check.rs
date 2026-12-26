//! `--mpr-layout <folder>`: geometry and pixel check on the captured image. A synthetic series. For
//! every size × scale the render target is read (not what the monitor shows) and compared with the
//! in-application layout. The automatic check does not replace visual approval.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use lean_mpr::view::{Map, Rect, guides};
use winit::dpi::PhysicalSize;
use winit::event_loop::ControlFlow;

use super::paint::VIEW_COLORS;
use crate::app::{Act, App};
use crate::demo::DemoDir;
use crate::fixture;

const SIZES: [(u32, u32); 6] = [
    (640, 420),
    (1024, 768),
    (1366, 768),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
];
const SCALES: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

enum Phase {
    Start,
    Study,
    Open,
    Set(usize),
    Check(usize, Instant),
}

pub struct LayoutCheck {
    dir: PathBuf,
    fixture: Option<DemoDir>,
    phase: Phase,
    started: Instant,
    rows: Vec<String>,
    failed: usize,
}

fn near(rgba: &[u8], width: u32, height: u32, at: (f64, f64), want: [u8; 3], radius: i64) -> bool {
    let (x, y) = (at.0.round() as i64, at.1.round() as i64);
    (-radius..=radius).any(|dy| {
        (-radius..=radius).any(|dx| {
            let (px, py) = (x + dx, y + dy);
            if px < 0 || py < 0 || px >= i64::from(width) || py >= i64::from(height) {
                return false;
            }
            let o = ((py * i64::from(width) + px) * 4) as usize;
            (0..3).all(|c| (i32::from(rgba[o + c]) - i32::from(want[c])).abs() <= 60)
        })
    })
}

/// Fraction of non-black pixels in the pane rectangle.
fn lit(rgba: &[u8], width: u32, height: u32, r: Rect, ppp: f64) -> f64 {
    let clamp = |v: f64, max: u32| (v * ppp).clamp(0.0, f64::from(max)) as u32;
    let (x0, x1) = (clamp(r.x0, width), clamp(r.x1, width));
    let (y0, y1) = (clamp(r.y0, height), clamp(r.y1, height));
    let mut total = 0u64;
    let mut on = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let o = ((y * width + x) * 4) as usize;
            total += 1;
            on += u64::from(rgba[o..o + 3].iter().any(|&c| c > 24));
        }
    }
    on as f64 / total.max(1) as f64
}

fn overlap(a: Rect, b: Rect) -> bool {
    a.x0 < b.x1 - 0.5 && b.x0 < a.x1 - 0.5 && a.y0 < b.y1 - 0.5 && b.y0 < a.y1 - 0.5
}

impl LayoutCheck {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            fixture: None,
            phase: Phase::Start,
            started: Instant::now(),
            rows: Vec::new(),
            failed: 0,
        }
    }

    fn finish(&mut self, app: &mut App) {
        let json = format!(
            "{{\"basarisiz\":{},\"satirlar\":[\n{}\n]}}\n",
            self.failed,
            self.rows.join(",\n")
        );
        let _ = std::fs::create_dir_all(&self.dir);
        if std::fs::write(self.dir.join("layout.json"), json).is_err() {
            eprintln!("the layout report could not be written");
        }
        app.mpr.close();
        app.exit = true;
    }

    fn check(&mut self, app: &mut App, n: usize) -> bool {
        let (want_w, want_h) = SIZES[n / SCALES.len()];
        let scale = SCALES[n % SCALES.len()];
        let Some(w) = app.mpr.window.as_deref_mut() else {
            return false;
        };
        let Ok((width, height, rgba)) = w.capture() else {
            return false;
        };
        let ppp = f64::from(w.ctx.pixels_per_point());
        let layout = w.layout();
        let mut problems: Vec<String> = Vec::new();
        let (lw, lh) = (f64::from(width) / ppp, f64::from(height) / ppp);
        for v in 0..3 {
            let r = layout.rects[v];
            if r.x0 < -0.5 || r.y0 < -0.5 || r.x1 > lw + 0.5 || r.y1 > lh + 0.5 {
                problems.push(format!("pane{v} outside the window"));
            }
            if r.width() < 40.0 || r.height() < 40.0 {
                problems.push(format!(
                    "pane{v} too small {:.0}x{:.0}",
                    r.width(),
                    r.height()
                ));
            }
            if overlap(r, layout.rects[(v + 1) % 3]) {
                problems.push(format!("bolme{v} cakisiyor"));
            }
            if lit(&rgba, width, height, r, ppp) < 0.02 {
                problems.push(format!("bolme{v} siyah"));
            }
        }
        let mut samples = 0;
        for view in 0..3 {
            let (Some(f), Some(s)) = (&w.shown[view], &w.session) else {
                problems.push(format!("pane{view} has no frame"));
                continue;
            };
            let widget = layout.rects[view];
            let Some(map) = Map::new(layout.area(view), &f.meta.plane, &s.views[view]) else {
                continue;
            };
            let pivot = map.screen_of(f.meta.cursor);
            for g in guides(
                &map,
                view,
                f.meta.cursor,
                &f.meta.triad,
                widget,
                layout.rail,
            ) {
                // The line must pass through the crosshair point.
                let (dx, dy) = (g.p2.0 - g.p1.0, g.p2.1 - g.p1.1);
                let off = (dx * (pivot.1 - g.p1.1) - dy * (pivot.0 - g.p1.0)).abs()
                    / dx.hypot(dy).max(1e-9);
                if off > 0.5 {
                    problems.push(format!("bolme{view} cizgi carpidan {off:.2} uzak"));
                }
                let c = VIEW_COLORS[g.other];
                let want = [c.r(), c.g(), c.b()];
                for end in [g.p1, g.p2] {
                    // A point 60% of the way to the end: away from the crosshair ring and from the
                    // end ring.
                    let at = (
                        pivot.0 + (end.0 - pivot.0) * 0.6,
                        pivot.1 + (end.1 - pivot.1) * 0.6,
                    );
                    if (at.0 - pivot.0).hypot(at.1 - pivot.1) < 20.0 {
                        continue;
                    }
                    samples += 1;
                    if !near(&rgba, width, height, (at.0 * ppp, at.1 * ppp), want, 2) {
                        problems.push(format!("pane{view} has no line color (plane {})", g.other));
                    }
                }
            }
        }
        // The gray on screen must equal the frame pixel that falls on that point (a wrong place or
        // scale shows up here).
        let mut grays = 0;
        for view in 0..3 {
            let (Some(f), Some(s)) = (&w.shown[view], &w.session) else {
                continue;
            };
            let Some(map) = Map::new(layout.area(view), &f.meta.plane, &s.views[view]) else {
                continue;
            };
            let widget = layout.rects[view];
            let (cols, rows) = (f.meta.plane.width as i64, f.meta.plane.height as i64);
            let gray = f.image.gray.as_slice();
            let (mut total, mut bad) = (0, 0);
            for gy in 1..12 {
                for gx in 1..12 {
                    let at = (
                        widget.x0 + widget.width() * f64::from(gx) / 12.0,
                        widget.y0 + widget.height() * f64::from(gy) / 12.0,
                    );
                    let q = map.image_point(at);
                    let (px, py) = (q.0.round() as i64, q.1.round() as i64);
                    let inside = px >= 2 && py >= 2 && px < cols - 2 && py < rows - 2;
                    let outside = q.0 < -3.0
                        || q.1 < -3.0
                        || q.0 > cols as f64 + 2.0
                        || q.1 > rows as f64 + 2.0;
                    let want = if inside {
                        let v = gray[(py * cols + px) as usize];
                        // Flat regions only: smoothing and edge uncertainty are left out.
                        let flat = (-2..=2).all(|dy| {
                            (-2..=2).all(|dx| gray[((py + dy) * cols + px + dx) as usize] == v)
                        });
                        if !flat {
                            continue;
                        }
                        v
                    } else if outside {
                        0
                    } else {
                        continue;
                    };
                    let (x, y) = ((at.0 * ppp) as i64, (at.1 * ppp) as i64);
                    if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) {
                        continue;
                    }
                    let o = ((y * i64::from(width) + x) * 4) as usize;
                    let c = &rgba[o..o + 3];
                    // Colored pixels are overlay (line, text, bar); only grays are compared.
                    let neutral = c[0].abs_diff(c[1]) < 4 && c[1].abs_diff(c[2]) < 4;
                    if !neutral {
                        continue;
                    }
                    total += 1;
                    bad += i32::from(c[0].abs_diff(want) > 12);
                }
            }
            grays += total;
            // A small allowance for gray text edges.
            if bad * 50 > total {
                problems.push(format!("pane{view} image not in place {bad}/{total}"));
            }
        }
        let png = (scale == 1.0) || (want_w, want_h) == (1920, 1080);
        if png {
            let bytes = crate::smoke::png(width, height, &rgba);
            let name = format!(
                "{want_w}x{want_h}_olcek{}.png",
                (scale * 100.0).round() as u32
            );
            let _ = std::fs::create_dir_all(&self.dir);
            if std::fs::write(self.dir.join(name), bytes).is_err() {
                problems.push("goruntu yazilamadi".into());
            }
        }
        self.failed += usize::from(!problems.is_empty());
        let list: Vec<String> = problems.iter().map(|p| format!("\"{p}\"")).collect();
        self.rows.push(format!(
            "{{\"istenen\":\"{want_w}x{want_h}\",\"olcek\":{scale},\"hedef\":\"{width}x{height}\",\
             \"mantiksal\":\"{lw:.0}x{lh:.0}\",\"ppp\":{ppp:.3},\"cizgi_ornegi\":{samples},\"gri_ornegi\":{grays},\
             \"sorunlar\":[{}]}}",
            list.join(",")
        ));
        true
    }

    pub fn step(&mut self, app: &mut App) -> ControlFlow {
        let soon = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(10));
        if self.started.elapsed() > Duration::from_secs(300) {
            self.failed += 1;
            self.finish(app);
            return soon;
        }
        match self.phase {
            Phase::Start => {
                if app.presenter.is_none() || !app.fonts_ready() {
                    return soon;
                }
                let Ok(dir) = fixture::mpr() else {
                    self.failed += 1;
                    self.finish(app);
                    return soon;
                };
                app.path_text = dir.path().display().to_string();
                self.fixture = Some(dir);
                app.act(Act::OpenPath);
                self.phase = Phase::Study;
            }
            Phase::Study => {
                if crate::mpr::life::Life::study_ready(app) {
                    app.act(Act::Mpr);
                    self.phase = Phase::Open;
                }
            }
            Phase::Open => {
                if app.mpr.window.as_ref().is_some_and(|w| w.settled()) {
                    self.phase = Phase::Set(0);
                }
            }
            Phase::Set(n) => {
                if n >= SIZES.len() * SCALES.len() {
                    self.finish(app);
                    return soon;
                }
                let Some(w) = app.mpr.window.as_deref_mut() else {
                    return soon;
                };
                let (width, height) = SIZES[n / SCALES.len()];
                let scale = SCALES[n % SCALES.len()];
                w.ctx
                    .set_zoom_factor(scale / w.window.scale_factor() as f32);
                let _ = w
                    .window
                    .request_inner_size(PhysicalSize::new(width, height));
                w.redraw();
                self.phase = Phase::Check(n, Instant::now());
            }
            Phase::Check(n, since) => {
                let Some(w) = app.mpr.window.as_deref_mut() else {
                    return soon;
                };
                w.redraw();
                if since.elapsed() < Duration::from_millis(350) || !w.settled() {
                    return soon;
                }
                if self.check(app, n) {
                    self.phase = Phase::Set(n + 1);
                }
            }
        }
        soon
    }
}
