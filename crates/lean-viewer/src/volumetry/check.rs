//! `--volumetry-show`, `--volumetry-smoke` and `--volumetry-bench`: the Volumetry window in the
//! REAL application on a synthetic body whose structures are formulas. Input goes to the handlers
//! real events use (not OS messages); the formulas are only used to judge the result.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use lean_geometry::Vec3;
use lean_mpr::view::Rect;
use lean_volumetry::doc::Overlap;
use lean_volumetry::mask::Mask;
use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::keyboard::{Key, NamedKey};

use super::demo::{self, Body};
use super::files::{Do, Kind, Page, What};
use super::overlay::inside;
use super::state::{State, Tool};
use super::views::{Layout, View};
use super::{VolumetryWindow, panel};
use crate::app::{Act, App};
use crate::shell::{Backend, Fake, Pick};
use crate::slab::check::{Report, SlabCheck, main_ready};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Run {
    Show,
    Smoke,
    Bench,
}

const MS: f64 = 1000.0;

fn win(app: &mut App) -> Option<&mut VolumetryWindow> {
    app.volumetry.window.as_deref_mut()
}
fn state(app: &mut App) -> Option<&mut State> {
    win(app)?.state.as_deref_mut()
}

/// The main window with its toolbar.
fn main_shot(app: &mut App, ck: &mut Report, name: &str) {
    let Some(dir) = ck.shots.clone() else { return };
    let Some(mut paint) = app.build_ui() else {
        return;
    };
    let quads = app.quads();
    let grab = app
        .presenter
        .as_mut()
        .and_then(|p| p.capture(&mut paint, &quads).ok());
    let ok = grab.is_some_and(|(w, h, rgba)| {
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join(format!("{name}.png")),
            crate::smoke::png(w, h, &rgba),
        )
        .is_ok()
    });
    ck.check(format!("image written {name}"), ok);
}

fn shot(app: &mut App, ck: &mut Report, name: &str) {
    let Some(dir) = ck.shots.clone() else { return };
    let Some(w) = win(app) else { return };
    let ok = w.capture().is_ok_and(|(width, height, rgba)| {
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join(format!("{name}.png")),
            crate::smoke::png(width, height, &rgba),
        )
        .is_ok()
    });
    ck.check(format!("image written {name}"), ok);
}

// --- a user at the window ---

fn send(w: &mut VolumetryWindow, event: WindowEvent) {
    w.on_event(event, &mut crate::slab::DoubleClick::default());
}
fn hover(w: &mut VolumetryWindow, at: (f64, f64)) {
    let k = w.scale();
    let event = WindowEvent::CursorMoved {
        device_id: DeviceId::dummy(),
        position: PhysicalPosition::new(at.0 * k, at.1 * k),
    };
    send(w, event);
}
fn button(w: &mut VolumetryWindow, button: MouseButton, state: ElementState) {
    send(
        w,
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button,
        },
    );
}
fn drag(w: &mut VolumetryWindow, b: MouseButton, points: &[(f64, f64)]) {
    hover(w, points[0]);
    send(w, WindowEvent::RedrawRequested);
    button(w, b, ElementState::Pressed);
    for p in points {
        hover(w, *p);
    }
    button(w, b, ElementState::Released);
    send(w, WindowEvent::RedrawRequested);
}
fn roll(w: &mut VolumetryWindow, at: (f64, f64), notches: i64) {
    hover(w, at);
    for _ in 0..notches.abs() {
        send(
            w,
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                // Towards the user is negative; that is the next slice.
                delta: MouseScrollDelta::LineDelta(0.0, -notches.signum() as f32),
                phase: TouchPhase::Moved,
            },
        );
    }
    send(w, WindowEvent::RedrawRequested);
}

/// Presses a button of the panel by its name with the pointer.
fn press(app: &mut App, ck: &mut Report, name: &str) {
    let Some(w) = win(app) else { return };
    send(w, WindowEvent::RedrawRequested);
    let place = w
        .ctx
        .data(|d| d.get_temp::<egui::Pos2>(panel::place_id(name)));
    let Some(mut at) = place else {
        return ck.check(format!("no button: {name}"), false);
    };
    // Below the fold of the panel: the wheel over the panel brings it up, as for a user.
    let height = f64::from(w.window.inner_size().height) / w.scale();
    for _ in 0..10 {
        if f64::from(at.y) < height - 76.0 {
            break;
        }
        hover(w, (f64::from(at.x), 320.0));
        send(
            w,
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                delta: MouseScrollDelta::LineDelta(0.0, -1.0),
                phase: TouchPhase::Moved,
            },
        );
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(30));
            send(w, WindowEvent::RedrawRequested);
        }
        at = w
            .ctx
            .data(|d| d.get_temp::<egui::Pos2>(panel::place_id(name)))
            .unwrap_or(at);
    }
    // The panel glides after a wheel step or when a row appears. A user clicks where the button
    // has come to rest; the place of the frame before would be another row.
    let mut still = 0;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(10));
        send(w, WindowEvent::RedrawRequested);
        let now = w
            .ctx
            .data(|d| d.get_temp::<egui::Pos2>(panel::place_id(name)))
            .unwrap_or(at);
        still = if now == at { still + 1 } else { 0 };
        at = now;
        if still == 3 {
            break;
        }
    }
    hover(w, (f64::from(at.x), f64::from(at.y)));
    send(w, WindowEvent::RedrawRequested);
    button(w, MouseButton::Left, ElementState::Pressed);
    send(w, WindowEvent::RedrawRequested);
    button(w, MouseButton::Left, ElementState::Released);
    send(w, WindowEvent::RedrawRequested);
}

fn named(w: &mut VolumetryWindow, key: NamedKey) {
    w.key(&Key::Named(key));
    send(w, WindowEvent::RedrawRequested);
}

fn letter(w: &mut VolumetryWindow, key: &str) {
    w.key(&Key::Character(key.into()));
    send(w, WindowEvent::RedrawRequested);
}

fn place_of(w: &VolumetryWindow, v: View) -> Rect {
    let r = w.places.iter().find(|x| x.0 == v).map(|x| inside(x.1));
    r.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0))
}

/// Where a place of the patient is on screen in a view.
fn screen(w: &VolumetryWindow, v: View, p: Vec3) -> (f64, f64) {
    let s = w.state.as_ref().unwrap();
    let voxel = s.source.grid.voxel(p);
    s.screen(v, place_of(w, v), s.plane(v).flat(voxel))
}

/// Brings all views to a place.
fn go(w: &mut VolumetryWindow, p: Vec3) {
    let s = w.state.as_mut().unwrap();
    let n = s.source.grid.n();
    let q = s.source.grid.voxel(p);
    let v = [0, 1, 2].map(|i| (q[i].round().max(0.0) as usize).min(n[i] - 1));
    s.go(v);
    send(w, WindowEvent::RedrawRequested);
}

/// Drags the left button through places of the patient.
fn stroke(w: &mut VolumetryWindow, v: View, points: &[Vec3]) {
    let way: Vec<_> = points.iter().map(|p| screen(w, v, *p)).collect();
    drag(w, MouseButton::Left, &way);
}

fn alt(w: &mut VolumetryWindow, on: bool) {
    w.set_modifiers(false, false, on);
}

/// The voxels of a structure by its formula.
fn truth(s: &State, bodies: &[Body], date: usize) -> Mask {
    let g = &s.source.grid;
    let n = g.n();
    let mut bytes = vec![0u8; n[0] * n[1] * n[2]];
    for (i, b) in bytes.iter_mut().enumerate() {
        let v = [i % n[0], i / n[0] % n[1], i / (n[0] * n[1])];
        let p = g.world(v.map(|c| c as f64));
        *b = u8::from(bodies.iter().any(|b| demo::distance(*b, p, date) < 0.0));
    }
    Mask::from_bytes(n, lean_volumetry::grid::Block::whole(n), &bytes)
}

fn active(s: &State) -> Mask {
    s.current()
        .map_or_else(|| Mask::new(s.source.grid.n()), |x| x.mask.clone())
}

/// The later examination is opened first: it is the first in the list.
fn dice(s: &State, bodies: &[Body]) -> f64 {
    let (a, b) = (active(s), truth(s, bodies, 1));
    2.0 * a.and(&b).count() as f64 / (a.count() + b.count()).max(1) as f64
}

/// The part of the values that lies at or below, in place.
fn part(v: &mut [f64], p: f64) -> f64 {
    v.sort_unstable_by(f64::total_cmp);
    v.get(((v.len() as f64 * p).ceil() as usize).max(1) - 1)
        .copied()
        .unwrap_or(-1.0)
}

/// Milliseconds of images: our own work, and with the wait for the display.
#[derive(Default)]
struct Times {
    work: Vec<f64>,
    all: Vec<f64>,
    /// Sums of the parts: interface, slices, 3D view.
    parts: [f64; 3],
}

impl Times {
    fn draw(&mut self, w: &mut VolumetryWindow) {
        self.draw_from(w, Instant::now());
    }
    fn draw_from(&mut self, w: &mut VolumetryWindow, began: Instant) {
        w.draw();
        let all = began.elapsed().as_secs_f64() * MS;
        self.work.push(all - w.timing.present);
        self.all.push(all);
        let t = &w.timing;
        for (sum, v) in self
            .parts
            .iter_mut()
            .zip([t.interface, t.pictures, t.solid])
        {
            *sum += v;
        }
    }
    fn write(mut self, ck: &mut Report, name: &str) {
        for (sum, part) in self.parts.iter().zip(["interface", "slices", "solid"]) {
            let mean = sum / self.all.len().max(1) as f64;
            ck.num(&format!("{name}_{part}_mean_ms"), mean);
        }
        for p in [0.5, 0.95] {
            let n = (p * 100.0) as u32;
            ck.num(&format!("{name}_work_p{n}_ms"), part(&mut self.work, p));
            ck.num(&format!("{name}_image_p{n}_ms"), part(&mut self.all, p));
        }
    }
}

impl SlabCheck {
    pub fn volumetry(run: Run, size: (usize, usize), shots: Option<PathBuf>) -> Self {
        let mut check = Self::empty(run == Run::Show);
        check.report.shots = shots;
        let began = Instant::now();
        let fix = if run == Run::Bench {
            demo::large(size.0, size.1)
        } else {
            demo::studies()
        };
        let fix = fix.map_err(|e| eprintln!("volumetry fixture: {e}")).ok();
        check
            .report
            .num("fixture_ms", began.elapsed().as_secs_f64() * MS);
        check.open_chest(fix);
        match run {
            Run::Show => check.push("open", |app, _| {
                app.act(Act::Volumetry);
                true
            }),
            Run::Smoke => check.volumetry_smoke(),
            Run::Bench => check.volumetry_bench(),
        }
        check
    }

    /// How long a user waits, on a volume of any size. Judges nothing: the numbers are the result.
    fn volumetry_bench(&mut self) {
        let began = Instant::now();
        self.push("open", move |app, _| {
            if !main_ready(app) {
                app.redraw();
                return false;
            }
            app.act(Act::Volumetry);
            true
        });
        self.vol(
            "ready",
            |_, _| {},
            move |app, ck| {
                ck.num("until_settled_ms", began.elapsed().as_secs_f64() * MS);
                let reserved = app.reserved();
                let w = win(app).unwrap();
                let after = w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * MS);
                ck.num("volume_ms", after);
                ck.num("reserved_mib_open", reserved as f64 / 1048576.0);
                w.act(panel::Act::Options(Box::new(super::state::Options {
                    follow: false,
                    ..w.state.as_ref().unwrap().options.clone()
                })));
                go(w, Vec3::new(-68.0, -6.0, 14.0));
                for (name, v) in [("axial", View::Axial), ("coronal", View::Coronal)] {
                    let mut t = Times::default();
                    for i in 0..90 {
                        let s = w.state.as_mut().unwrap();
                        s.scroll(v, if i % 60 < 30 { 1 } else { -1 });
                        t.draw(w);
                    }
                    t.write(ck, &format!("navigation_{name}"));
                }
            },
        );
        for (name, radius, solid) in [
            ("brush_8mm", 8.0, false),
            ("brush_25mm", 25.0, false),
            ("brush_12mm_3d", 12.0, true),
        ] {
            self.bench_stroke(name, Tool::Brush, radius, solid);
        }
        for (name, radius, solid) in [
            ("smart_8mm", 8.0, false),
            ("smart_15mm", 15.0, false),
            ("smart_10mm_3d", 10.0, true),
        ] {
            self.bench_stroke(name, Tool::Smart, radius, solid);
        }
        type Make = fn(&mut State) -> super::ops::Op;
        let commands: [(&'static str, Make); 6] = [
            ("threshold_volume", |_| super::ops::Op::Threshold {
                lo: 130.0,
                hi: 3000.0,
            }),
            ("largest_part", |_| super::ops::Op::Largest),
            ("fill_holes", |_| super::ops::Op::Holes { mm3: None }),
            ("smooth_2mm", |_| super::ops::Op::Smooth {
                mm: 2.0,
                keep_volume: true,
            }),
            ("expand_3mm", |_| super::ops::Op::Expand { mm: 3.0 }),
            ("region_growing", |s| {
                let g = &s.source.grid;
                let at = g.voxel(Vec3::new(-80.0, 20.0, 20.0));
                super::ops::Op::Grow {
                    plus: vec![at.map(|v| v.round().max(0.0) as usize)],
                    minus: Vec::new(),
                    limits: s.limits(),
                }
            }),
        ];
        for (name, op) in commands {
            let mut stage = 0;
            let mut began = Instant::now();
            self.push(name, move |app, ck| {
                let Some(w) = win(app) else { return true };
                w.poll();
                let s = w.state.as_mut().unwrap();
                match stage {
                    0 => {
                        if !s.idle() {
                            return false;
                        }
                        if name == "region_growing" || name == "threshold_volume" {
                            s.add_segment();
                        }
                        let op = op(s);
                        began = Instant::now();
                        s.command(op, true);
                        stage = 1;
                    }
                    1 if !s.busy() => {
                        ck.num(&format!("{name}_ms"), began.elapsed().as_secs_f64() * MS);
                        if s.proposal.is_some() {
                            s.accept();
                        }
                        began = Instant::now();
                        stage = 2;
                    }
                    2 if s.solid_done() => {
                        let t = began.elapsed().as_secs_f64() * MS;
                        ck.num(&format!("{name}_surface_ms"), t);
                        stage = 3;
                    }
                    3 if s.idle() => {
                        let t = began.elapsed().as_secs_f64() * MS;
                        ck.num(&format!("{name}_all_numbers_ms"), t);
                        return true;
                    }
                    _ => {}
                }
                false
            });
        }
        self.vol(
            "camera",
            |app, _| {
                let w = win(app).unwrap();
                w.act(panel::Act::Big(View::Solid));
            },
            |app, ck| {
                let w = win(app).unwrap();
                let sends = w.scene.as_ref().unwrap().sends;
                let mut t = Times::default();
                let mut gpu = Vec::new();
                for _ in 0..90 {
                    w.act(panel::Act::Orbit(6.0, 2.0));
                    t.draw(w);
                    let began = Instant::now();
                    let _ = w.presenter.device.poll(wgpu::PollType::wait_indefinitely());
                    gpu.push(began.elapsed().as_secs_f64() * MS);
                }
                t.write(ck, "camera");
                ck.num("camera_wait_for_gpu_p95_ms", part(&mut gpu, 0.95));
                let again = w.scene.as_ref().unwrap().sends - sends;
                ck.num("camera_surfaces_sent", again as f64);
                let s = w.state.as_mut().unwrap();
                let triangles: usize = s.solids.values().map(|x| x.surface.triangles()).sum();
                ck.num("triangles", triangles as f64);
                ck.num("undo_steps", s.history.steps() as f64);
                ck.num("undo_mib", s.history.bytes() as f64 / 1048576.0);
                let began = Instant::now();
                s.undo();
                ck.num("undo_ms", began.elapsed().as_secs_f64() * MS);
            },
        );
        let mut since: Option<(Instant, u64)> = None;
        self.push("idle", move |app, ck| {
            let Some(w) = win(app) else { return true };
            if since.is_none() {
                if w.settled() {
                    // What the last command still asked for is drawn first.
                    since = Some((Instant::now(), 0));
                }
                return false;
            }
            let (at, first) = since.as_mut().unwrap();
            if at.elapsed() < Duration::from_millis(1500) {
                *first = w.presents;
                return false;
            }
            if at.elapsed() < Duration::from_millis(4500) {
                return false;
            }
            ck.num("idle_draws_in_3_s", (w.presents - *first) as f64);
            let reserved = app.reserved();
            ck.num("reserved_mib_end", reserved as f64 / 1048576.0);
            app.volumetry.close();
            true
        });
    }

    fn bench_stroke(&mut self, name: &'static str, tool: Tool, radius: f64, solid: bool) {
        self.vol(
            name,
            move |app, ck| {
                let w = win(app).unwrap();
                w.act(panel::Act::Tool(tool));
                let s = w.state.as_ref().unwrap();
                let mut o = s.options.clone();
                o.radius_mm = radius;
                o.solid = solid;
                // Otherwise the segments of the strokes before this one keep it from painting.
                o.overlap = Overlap::Allow;
                w.act(panel::Act::Options(Box::new(o)));
                w.state.as_mut().unwrap().add_segment();
                let c = Vec3::new(-68.0, -6.0, 14.0);
                go(w, c);
                let at = |w: &VolumetryWindow, i: usize| {
                    let a = i as f64 * 0.12;
                    let p = c + Vec3::new(a.cos() * 14.0, a.sin() * 14.0, 0.0);
                    screen(w, View::Axial, p)
                };
                let p = at(w, 0);
                hover(w, p);
                button(w, MouseButton::Left, ElementState::Pressed);
                let mut t = Times::default();
                let mut seen = Vec::new();
                for i in 1..60 {
                    let began = Instant::now();
                    let p = at(w, i);
                    hover(w, p);
                    t.draw_from(w, began);
                    // Until the touch itself is on screen; the interface never waits for it.
                    while !w.state.as_ref().unwrap().stroke_done() {
                        std::thread::sleep(Duration::from_micros(200));
                        w.poll();
                    }
                    w.poll();
                    let s = w.state.as_ref().unwrap();
                    if w.presented != Some(s.version) {
                        w.draw();
                    }
                    seen.push(began.elapsed().as_secs_f64() * MS);
                }
                t.write(ck, name);
                ck.num(&format!("{name}_on_screen_p50_ms"), part(&mut seen, 0.5));
                ck.num(&format!("{name}_on_screen_p95_ms"), part(&mut seen, 0.95));
                let began = Instant::now();
                button(w, MouseButton::Left, ElementState::Released);
                while !w.state.as_ref().unwrap().solid_done()
                    && began.elapsed() < Duration::from_secs(20)
                {
                    std::thread::sleep(Duration::from_micros(500));
                    w.poll();
                }
                w.draw();
                ck.num(
                    &format!("{name}_surface_after_ms"),
                    began.elapsed().as_secs_f64() * MS,
                );
                let s = w.state.as_ref().unwrap();
                let painted = s.doc().segments.last().unwrap().mask.count();
                let mm3 = painted as f64 * s.source.grid.voxel_mm3(0);
                ck.num(&format!("{name}_painted_ml"), mm3 / 1000.0);
                ck.check(format!("{name} paints"), painted > 500);
            },
            |_, _| {},
        );
    }

    /// Acts once, waits until nothing is computed and the newest state is on screen, then checks.
    fn vol(
        &mut self,
        name: &'static str,
        mut act: impl FnMut(&mut App, &mut Report) + 'static,
        mut verify: impl FnMut(&mut App, &mut Report) + 'static,
    ) {
        let mut acted = false;
        self.push(name, move |app, ck| {
            ck.quiet = true;
            if !acted {
                acted = true;
                act(app, ck);
                if let Some(w) = win(app) {
                    w.redraw();
                }
                return false;
            }
            if !win(app).is_some_and(|w| w.settled()) {
                return false;
            }
            verify(app, ck);
            true
        });
    }

    fn volumetry_smoke(&mut self) {
        self.vol_open();
        self.vol_navigation();
        self.vol_brush();
        self.vol_smart();
        self.vol_grow();
        self.vol_contours();
        self.vol_edit();
        self.vol_files();
        self.vol_views();
        self.vol_sizes();
        self.vol_panels();
        self.vol_others();
        self.vol_cycles();
    }

    fn vol_open(&mut self) {
        self.push("toolbar", |app, ck| {
            app.redraw();
            if !main_ready(app) {
                return false;
            }
            main_shot(app, ck, "00_toolbar");
            true
        });
        self.vol(
            "open",
            |app, _| app.act(Act::Volumetry),
            |app, ck| {
                let Some(w) = win(app) else { return };
                let after = w.volume_after.map_or(-1.0, |d| d.as_secs_f64() * MS);
                ck.num("volume_ms", after);
                let s = w.state.as_ref().unwrap();
                ck.check("four views", w.places.len() == 4);
                ck.check("verified HU CT", panel::unit(s.kind) == "HU");
                ck.check("empty at first", s.doc().segments.is_empty());
                let share = std::sync::Arc::strong_count(&s.source.volume);
                ck.check("the volume of the provider is used, not a copy", share >= 2);
                shot(app, ck, "01_open");
            },
        );
    }

    fn vol_navigation(&mut self) {
        self.vol(
            "navigation",
            |app, ck| {
                let w = win(app).unwrap();
                let p = Vec3::new(-68.0, -6.0, 14.0);
                go(w, p);
                let q = p + Vec3::new(14.0, 7.0, 0.0);
                letter(w, "n");
                stroke(w, View::Axial, &[q]);
                let s = w.state.as_ref().unwrap();
                let at = s.source.grid.world(s.cross.map(|c| c as f64));
                ck.check("a click moves the crosshair there", at.distance(q) < 1.6);
                let before = s.cross;
                let r = place_of(w, View::Coronal);
                roll(w, r.center(), 3);
                let s = w.state.as_ref().unwrap();
                let axis = s.plane(View::Coronal).axis;
                ck.check(
                    "the wheel turns the slices of the view under it",
                    s.cross[axis] == before[axis] + 3,
                );
                let level = s.window;
                let c = place_of(w, View::Axial).center();
                drag(w, MouseButton::Right, &[c, (c.0 + 30.0, c.1 - 20.0)]);
                ck.check(
                    "right drag changes the window",
                    w.state.as_ref().unwrap().window != level,
                );
                w.reset_window();
                let look = w.state.as_ref().unwrap().looks[0];
                drag(w, MouseButton::Middle, &[c, (c.0 + 25.0, c.1 + 10.0)]);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "middle drag moves one view only",
                    s.looks[0] != look && s.looks[1] == Default::default(),
                );
                w.set_modifiers(true, false, false);
                let under = |w: &VolumetryWindow| {
                    let s = w.state.as_ref().unwrap();
                    s.spot(
                        View::Axial,
                        place_of(w, View::Axial),
                        (c.0 + 40.0, c.1 + 30.0),
                    )
                    .world
                };
                let fixed = under(w);
                roll(w, (c.0 + 40.0, c.1 + 30.0), -4);
                alt(w, false);
                ck.check(
                    "Ctrl and wheel enlarge around the pointer",
                    under(w).distance(fixed) < 1e-6,
                );
                ck.check("enlarged", w.state.as_ref().unwrap().looks[0].zoom > 1.2);
            },
            |app, ck| {
                shot(app, ck, "02_navigation");
                win(app).unwrap().fit();
            },
        );
    }

    fn vol_brush(&mut self) {
        let kept = Rc::new(RefCell::new(None::<Mask>));
        let (first, second) = (kept.clone(), kept);
        self.vol(
            "paint brush",
            |app, _| {
                let w = win(app).unwrap();
                let c = Vec3::new(88.0, 14.0, 26.0);
                go(w, c);
                letter(w, "b");
                // Two far places without anything between them: a very quick mouse.
                stroke(
                    w,
                    View::Axial,
                    &[c - Vec3::new(8.0, 16.0, 0.0), c + Vec3::new(6.0, 18.0, 0.0)],
                );
            },
            move |app, ck| {
                let s = state(app).unwrap();
                let m = active(s);
                ck.check(
                    "a segment is made by the first stroke",
                    s.doc().segments.len() == 1,
                );
                let parts = lean_volumetry::edit::parts(&m, &s.source.grid, None, &|| false);
                ck.check(
                    "a quick stroke has no gap",
                    parts.is_ok_and(|p| p.2.len() == 1),
                );
                let axis = s.plane(View::Axial).axis;
                ck.check("2D: one slice only", m.bounds().n[axis] == 1);
                let area = lean_volumetry::measure::volume_mm3(&m, &s.source.grid) / 2.0;
                let way = (14.0f64).hypot(34.0);
                let want = way * 16.0 + std::f64::consts::PI * 64.0;
                ck.num("brush_area_ratio", area / want);
                ck.check(
                    "the area of the stroke is the size of the brush in mm",
                    (area / want - 1.0).abs() < 0.03,
                );
                ck.check("one step to undo", s.history.steps() == 1);
                *first.borrow_mut() = Some(m);
                shot(app, ck, "03_brush");
                let w = win(app).unwrap();
                w.set_modifiers(true, false, false);
                letter(w, "z");
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "Ctrl+Z takes the whole stroke back",
                    active(s).is_empty() && s.history.can_undo().is_none(),
                );
                letter(w, "y");
                alt(w, false);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "Ctrl+Y brings exactly the same voxels back",
                    second
                        .borrow()
                        .as_ref()
                        .is_some_and(|m| m.changed(&active(s)).is_empty()),
                );
            },
        );
        self.vol(
            "eraser",
            |app, _| {
                let w = win(app).unwrap();
                alt(w, true);
                stroke(w, View::Axial, &[Vec3::new(88.0, 14.0, 26.0)]);
                alt(w, false);
            },
            |app, ck| {
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                let v = s.source.grid.voxel(Vec3::new(88.0, 14.0, 26.0));
                let v = v.map(|c| c.round() as usize);
                ck.check(
                    "Alt erases with the brush",
                    !active(s).get(v) && !active(s).is_empty(),
                );
                // A stroke broken off leaves nothing.
                let before = active(s);
                let c = screen(w, View::Axial, Vec3::new(70.0, 0.0, 26.0));
                hover(w, c);
                button(w, MouseButton::Left, ElementState::Pressed);
                hover(w, (c.0 + 30.0, c.1));
                w.escape(false);
                button(w, MouseButton::Left, ElementState::Released);
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "Esc during a stroke leaves the segment as it was",
                    before.changed(&active(s)).is_empty() && s.stroke.is_none(),
                );
                let id = s.doc().active.unwrap();
                w.act(panel::Act::Delete(id));
            },
        );
    }

    fn vol_smart(&mut self) {
        self.vol(
            "smart brush hover",
            |app, _| {
                let w = win(app).unwrap();
                let c = Vec3::new(-68.0, -6.0, 14.0);
                go(w, c);
                let s = w.state.as_mut().unwrap();
                let mut o = s.options.clone();
                (o.solid, o.radius_mm) = (true, 9.0);
                s.set_options(o);
                letter(w, "s");
                w.act(panel::Act::Add);
                hover(w, screen(w, View::Axial, c + Vec3::new(10.0, 8.0, 0.0)));
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "the preview shows what a press would take",
                    s.hover.as_ref().is_some_and(|m| !m.is_empty()),
                );
                ck.check("the preview changes nothing", active(s).is_empty());
                shot(app, ck, "04_smart_hover");
            },
        );
        self.vol(
            "smart brush",
            |app, _| {
                let w = win(app).unwrap();
                let c = Vec3::new(-68.0, -6.0, 14.0);
                for dz in [-8.0, 0.0, 8.0] {
                    go(w, c + Vec3::new(0.0, 0.0, dz));
                    let at = |x: f64, y: f64| c + Vec3::new(x * 1.5, y * 1.8, dz);
                    stroke(
                        w,
                        View::Axial,
                        &[
                            at(-9.0, 0.0),
                            at(-3.0, 4.0),
                            at(3.0, 4.0),
                            at(9.0, 0.0),
                            at(12.0, -7.0),
                            at(3.0, -4.0),
                            at(-5.0, -5.0),
                        ],
                    );
                }
                go(w, c);
            },
            |app, ck| {
                let s = state(app).unwrap();
                let d = dice(s, &[Body::Mass]);
                ck.num("smart_brush_dice", d);
                ck.check("three quick strokes mark the irregular mass", d > 0.85);
                ck.check("one step for each stroke", s.history.steps() >= 4);
                shot(app, ck, "05_smart_brush");
                let id = state(app).unwrap().doc().active.unwrap();
                let w = win(app).unwrap();
                w.act(panel::Act::Name(id, "Liver lesion".into()));
            },
        );
    }

    fn vol_grow(&mut self) {
        self.vol(
            "region growing",
            |app, _| {
                let w = win(app).unwrap();
                w.act(panel::Act::Add);
                let c = Vec3::new(88.0, -6.0, 14.0);
                go(w, c);
                letter(w, "r");
                stroke(w, View::Axial, &[c]);
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "the result is only shown at first",
                    s.proposal.is_some() && active(s).is_empty(),
                );
                shot(app, ck, "06_region_growing");
                let w = win(app).unwrap();
                named(w, NamedKey::Enter);
                let s = w.state.as_ref().unwrap();
                let d = dice(s, &[Body::Spleen]);
                ck.num("region_growing_dice", d);
                ck.check(
                    "Enter takes the result",
                    s.proposal.is_none() && !active(s).is_empty(),
                );
                let id = s.doc().active.unwrap();
                w.act(panel::Act::Name(id, "Spleen".into()));
            },
        );
        self.vol(
            "grow from seeds",
            |app, _| {
                let w = win(app).unwrap();
                w.act(panel::Act::Add);
                let c = Vec3::new(66.0, 46.0, -14.0);
                go(w, c);
                letter(w, "g");
                let s = w.state.as_mut().unwrap();
                let mut o = s.options.clone();
                (o.radius_mm, o.solid, o.seed) = (3.0, false, 0);
                s.set_options(o.clone());
                let at = |x: f64, y: f64| c + Vec3::new(x, y, 0.0);
                stroke(
                    w,
                    View::Axial,
                    &[at(-6.0, 12.0), at(4.0, 8.0), at(6.0, -8.0)],
                );
                o.seed = 1;
                w.state.as_mut().unwrap().set_options(o);
                stroke(
                    w,
                    View::Axial,
                    &[
                        at(26.0, -34.0),
                        at(-14.0, -38.0),
                        at(-38.0, -14.0),
                        at(-38.0, 12.0),
                        at(-20.0, 32.0),
                        at(10.0, 34.0),
                        at(30.0, 10.0),
                    ],
                );
                let s = w.state.as_mut().unwrap();
                s.set_options(super::state::Options {
                    seed: 1,
                    ..s.options.clone()
                });
                go(w, Vec3::new(88.0, 14.0, 26.0));
                stroke(
                    w,
                    View::Axial,
                    &[Vec3::new(80.0, 0.0, 26.0), Vec3::new(92.0, 30.0, 26.0)],
                );
                go(w, c);
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check("a preview from the marks", s.proposal.is_some());
                shot(app, ck, "07_seeds");
                press(app, ck, "Apply");
                let s = state(app).unwrap();
                let d = dice(s, &[Body::Kidney, Body::Cyst]);
                ck.num("seeds_dice", d);
                let id = s.doc().active.unwrap();
                win(app).unwrap().act(panel::Act::Name(id, "Kidney".into()));
            },
        );
    }

    fn vol_contours(&mut self) {
        // Outlines of the vessel on a few slices, the rest calculated.
        fn ring(w: &mut VolumetryWindow, z: f64, r: f64) {
            let c = Vec3::new(6.0, 34.0, z);
            go(w, c);
            let points: Vec<Vec3> = (0..=40)
                .map(|i| {
                    let (s, k) = (f64::from(i) / 40.0 * std::f64::consts::TAU).sin_cos();
                    c + Vec3::new(k * r, s * r, 0.0)
                })
                .collect();
            stroke(w, View::Axial, &points);
        }
        self.vol(
            "freehand contours",
            |app, _| {
                let w = win(app).unwrap();
                w.act(panel::Act::Add);
                letter(w, "c");
                for z in [-60.0, -30.0, 0.0] {
                    ring(w, z, 9.5);
                }
            },
            |app, ck| {
                let s = state(app).unwrap();
                let axis = s.plane(View::Axial).axis;
                ck.check(
                    "three slices drawn",
                    s.current().unwrap().drawn(axis).len() == 3,
                );
                shot(app, ck, "08_contours");
                press(app, ck, "Interpolate Between Slices");
            },
        );
        self.vol(
            "interpolation",
            |_, _| {},
            |app, ck| {
                let s = state(app).unwrap();
                ck.check("shown before it is taken", s.proposal.is_some());
                let w = win(app).unwrap();
                go(w, Vec3::new(6.0, 34.0, -15.0));
                shot(app, ck, "09_interpolation");
                let w = win(app).unwrap();
                named(w, NamedKey::Enter);
                let s = w.state.as_mut().unwrap();
                let open = s.current().unwrap().open();
                ck.check("calculated slices are marked as not accepted", open > 20);
                s.accept_slices();
                ck.check("accepted", s.current().unwrap().open() == 0);
                let id = s.doc().active.unwrap();
                w.act(panel::Act::Name(id, "Aorta".into()));
                w.act(panel::Act::Tool(Tool::Points));
            },
        );
        self.vol(
            "contour points",
            |app, _| {
                let w = win(app).unwrap();
                go(w, Vec3::new(6.0, 34.0, -30.0));
            },
            |app, ck| {
                shot(app, ck, "10_contour_points");
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "the drawn outline can be edited by its points",
                    !s.handles.lines.is_empty(),
                );
                let Some(q) = s.handles.lines.first().map(|l| l.points[0]) else {
                    return;
                };
                let before = active(s);
                let r = place_of(w, View::Axial);
                let at = s.screen(View::Axial, r, q);
                let c = screen(w, View::Axial, Vec3::new(6.0, 34.0, -30.0));
                let far = (at.0 + (at.0 - c.0) * 0.6, at.1 + (at.1 - c.1) * 0.6);
                drag(
                    w,
                    MouseButton::Left,
                    &[at, ((at.0 + far.0) / 2.0, (at.1 + far.1) / 2.0), far],
                );
                let s = w.state.as_ref().unwrap();
                ck.check(
                    "dragging a point outwards adds to the slice",
                    active(s).count() > before.count(),
                );
                w.undo();
                let s = w.state.as_ref().unwrap();
                ck.check("and is one step", before.changed(&active(s)).is_empty());
            },
        );
    }

    fn vol_edit(&mut self) {
        self.vol(
            "threshold",
            |app, ck| {
                let w = win(app).unwrap();
                w.act(panel::Act::Add);
                letter(w, "t");
                let s = w.state.as_mut().unwrap();
                let mut o = s.options.clone();
                (o.threshold, o.scope) = ((300.0, 2000.0), super::ops::Scope::Volume);
                s.set_options(o);
                go(w, Vec3::new(0.0, 60.0, 20.0));
                shot(app, ck, "11_threshold");
                press(app, ck, "Apply Threshold");
            },
            |app, ck| {
                let s = state(app).unwrap();
                let g = &s.source.grid;
                let n = g.n();
                let mut bytes = vec![0u8; n[0] * n[1] * n[2]];
                for (i, b) in bytes.iter_mut().enumerate() {
                    let v = [i % n[0], i / n[0] % n[1], i / (n[0] * n[1])];
                    let value = demo::value(g.world(v.map(|c| c as f64)), 1);
                    *b = u8::from(value >= 300.0);
                }
                let bone = Mask::from_bytes(n, lean_volumetry::grid::Block::whole(n), &bytes);
                let both = 2.0 * bone.and(&active(s)).count() as f64;
                let d = both / (bone.count() + active(s).count()) as f64;
                ck.num("threshold_dice", d);
                ck.check("all voxels above the threshold", d > 0.95);
                let id = s.doc().active.unwrap();
                let w = win(app).unwrap();
                w.act(panel::Act::Name(id, "Spine".into()));
                w.act(panel::Act::Command(super::ops::Op::Largest));
            },
        );
        self.vol(
            "keep largest",
            |_, _| {},
            |app, ck| {
                let s = state(app).unwrap();
                ck.check("asks first", s.proposal.is_some());
                let w = win(app).unwrap();
                w.act(panel::Act::Cancel);
                let s = w.state.as_ref().unwrap();
                ck.check("Cancel leaves it", s.proposal.is_none());
                w.act(panel::Act::Command(super::ops::Op::Largest));
            },
        );
        self.vol(
            "apply",
            |app, _| {
                // Stop a command while it runs: nothing of it may arrive later.
                let w = win(app).unwrap();
                w.escape(false);
                let s = w.state.as_ref().unwrap();
                assert!(!s.busy());
                w.act(panel::Act::Command(super::ops::Op::Holes { mm3: None }));
            },
            |app, ck| {
                let w = win(app).unwrap();
                w.act(panel::Act::Apply);
                let s = w.state.as_ref().unwrap();
                ck.check("five segments", s.doc().segments.len() == 5);
                let all = s.facts.len();
                ck.check("all are measured", all == 5);
            },
        );
        self.vol(
            "several segments",
            |app, _| {
                let w = win(app).unwrap();
                letter(w, "n");
                go(w, Vec3::new(62.0, 34.0, -4.0));
            },
            |app, ck| {
                let s = state(app).unwrap();
                ck.check("volumes of all segments together", s.totals.is_some());
                shot(app, ck, "12_segments");
                press(app, ck, "Statistics");
                press(app, ck, "Histogram");
                press(app, ck, "Area by Slice");
                // The folds open within a few images.
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(15));
                    send(win(app).unwrap(), WindowEvent::RedrawRequested);
                }
                shot(app, ck, "12_histogram");
                for name in ["Area by Slice", "Histogram", "Statistics"] {
                    press(app, ck, name);
                }
            },
        );
    }

    fn vol_files(&mut self) {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lean-vol-{}-{n}", std::process::id()));
        let fake = std::sync::Arc::new(std::sync::Mutex::new(Fake::default()));
        let chosen = |fake: &std::sync::Mutex<Fake>, p: &std::path::Path| {
            let tx = fake.lock().unwrap().pending.take();
            tx.is_some_and(|tx| {
                tx.send(Pick::Chosen(p.to_string_lossy().into_owned()))
                    .is_ok()
            })
        };
        let note = |app: &mut App| state(app).map_or(String::new(), |s| s.note.clone());
        let page = |w: &VolumetryWindow| match &w.files.page {
            Some(Page::Write(f)) => format!("write {}", f.error),
            Some(Page::Take(x)) => format!("take {}", x.off.unwrap_or(-1.0)),
            Some(Page::Leave) => "leave".into(),
            Some(Page::Compare(_)) => "compare".into(),
            None => String::new(),
        };
        // Fills the dialog as a user would and writes.
        let write = |w: &mut VolumetryWindow, kind: Kind, name: &str, patient: bool| {
            w.act(panel::Act::File(Do::Export(kind)));
            let fill = panel::Act::Fill(kind, What::All, name.into(), patient);
            w.act(fill);
            w.act(panel::Act::File(Do::Write));
        };

        let (d, f) = (dir.clone(), fake.clone());
        self.vol(
            "save project",
            move |app, ck| {
                let _ = std::fs::create_dir_all(&d);
                let w = win(app).unwrap();
                w.files.shell = Some(Backend::Fake(f.clone()));
                ck.check(
                    "not saved yet",
                    !w.state.as_ref().unwrap().history.is_saved(),
                );
                press(app, ck, "File");
                shot(app, ck, "21_file_menu");
                press(app, ck, "Save Project");
                let w = win(app).unwrap();
                ck.check("asks for a place", page(w) == "write ");
                w.act(panel::Act::File(Do::Folder));
                ck.check("the folder is chosen", chosen(&f, &d));
                w.poll();
                let fill = (Kind::Project, What::All, "work".to_owned(), false);
                w.act(panel::Act::Fill(fill.0, fill.1, fill.2, fill.3));
                send(w, WindowEvent::RedrawRequested);
                shot(app, ck, "22_save_project");
                press(app, ck, "file:Save");
            },
            {
                let d = dir.clone();
                move |app, ck| {
                    let w = win(app).unwrap();
                    ck.check("the dialog is gone", page(w).is_empty());
                    let s = w.state.as_mut().unwrap();
                    ck.check("saved", s.history.is_saved());
                    ck.check("the project is there", d.join("work.ldseg").is_file());
                    let id = s.doc().active.unwrap();
                    w.act(panel::Act::Name(id, "Vertebrae".into()));
                    let s = w.state.as_ref().unwrap();
                    ck.check("a new name is not saved yet", !s.history.is_saved());
                }
            },
        );
        let d = dir.clone();
        let old = Rc::new(RefCell::new(Vec::new()));
        let kept = old.clone();
        self.vol(
            "save again",
            move |app, _| {
                *kept.borrow_mut() = std::fs::read(d.join("work.ldseg")).unwrap_or_default();
                let w = win(app).unwrap();
                w.set_modifiers(true, false, false);
                letter(w, "s");
                alt(w, false);
            },
            {
                let (d, old) = (dir.clone(), old.clone());
                move |app, ck| {
                    let now = std::fs::read(d.join("work.ldseg")).unwrap_or_default();
                    let told = note(app);
                    let s = state(app).unwrap();
                    if !s.history.is_saved() {
                        eprintln!("not saved: {told}");
                    }
                    ck.check(
                        "Ctrl+S replaces the own file",
                        s.history.is_saved() && now != *old.borrow() && !now.is_empty(),
                    );
                    *old.borrow_mut() = now;
                    // Somebody else changes the file.
                    let _ = std::fs::write(d.join("work.ldseg"), b"something else");
                    win(app).unwrap().act(panel::Act::File(Do::Save));
                }
            },
        );
        let (d, o) = (dir.clone(), old.clone());
        self.vol(
            "changed by others",
            |_, _| {},
            move |app, ck| {
                let there = std::fs::read(d.join("work.ldseg")).unwrap_or_default();
                ck.check(
                    "a file changed by others is not replaced",
                    there == b"something else" && note(app).contains("another program"),
                );
                let _ = std::fs::write(d.join("work.ldseg"), &*o.borrow());
            },
        );
        for (kind, name, patient) in [
            (Kind::Seg, "plain", false),
            (Kind::Seg, "named", true),
            (Kind::Nifti, "mask", false),
            (Kind::Stl, "surface", false),
            (Kind::Obj, "surface", false),
            (Kind::Ply, "surface", false),
            (Kind::Csv, "table", false),
            (Kind::Json, "table", false),
        ] {
            self.vol(
                "export",
                move |app, _| write(win(app).unwrap(), kind, name, patient),
                move |app, ck| {
                    let said = note(app);
                    let ok = said.starts_with("Saved: ") && page(win(app).unwrap()).is_empty();
                    ck.check(format!("{} is written: {said}", kind.name()), ok);
                },
            );
        }
        let d = dir.clone();
        self.vol(
            "existing name",
            move |app, _| write(win(app).unwrap(), Kind::Csv, "table", false),
            move |app, ck| {
                let w = win(app).unwrap();
                ck.check(
                    "an export replaces nothing and says so",
                    page(w).contains("was not overwritten"),
                );
                shot(app, ck, "23_export");
                win(app).unwrap().act(panel::Act::File(Do::Cancel));
                let all = std::fs::read_dir(&d).map_or(0, |r| r.count());
                // Project, 2 SEG, NIfTI, 5 STL, OBJ, PLY, CSV, JSON; no temporary file is left.
                ck.check(format!("13 files, no rest of one: {all}"), all == 13);
                let has = |name: &str, what: &str| {
                    let b = std::fs::read(d.join(name)).unwrap_or_default();
                    b.windows(what.len()).any(|w| w == what.as_bytes())
                };
                let s = win(app).unwrap();
                let p = s.files.passport.clone().unwrap();
                let (name, id) = (&p.source.patient_name, &p.source.patient_id);
                ck.check(
                    "the images name a patient",
                    !name.is_empty() && !id.is_empty(),
                );
                ck.check(
                    "patient texts only on request",
                    has("named.dcm", name)
                        && has("named.dcm", id)
                        && ![
                            "plain.dcm",
                            "work.ldseg",
                            "table.csv",
                            "table.json",
                            "mask.nii.gz",
                        ]
                        .iter()
                        .any(|f| has(f, name) || has(f, id)),
                );
            },
        );
        for (file, format) in [
            ("plain.dcm", "DICOM Segmentation"),
            ("mask.nii.gz", "NIfTI"),
        ] {
            let (d, f) = (dir.clone(), fake.clone());
            self.vol(
                "open",
                move |app, ck| {
                    let w = win(app).unwrap();
                    w.act(panel::Act::File(Do::Open));
                    ck.check("the file is chosen", chosen(&f, &d.join(file)));
                    w.poll();
                },
                move |app, ck| {
                    let w = win(app).unwrap();
                    ck.check(format!("{file} fits voxel for voxel"), page(w) == "take -1");
                    let right = matches!(&w.files.page, Some(Page::Take(x)) if x.format == format);
                    ck.check(format!("{file} is known as {format}"), right);
                    shot(app, ck, &format!("24_open_{}", &file[..4]));
                    press(app, ck, "file:Add to Segments");
                    let s = state(app).unwrap();
                    let all = &s.doc().segments;
                    ck.check("five more segments", all.len() == 10);
                    // One number for each voxel in NIfTI: only the last segment is sure to be whole.
                    let from = if format == "NIfTI" { 4 } else { 0 };
                    let same =
                        (from..5).all(|i| all.get(i + 5).is_some_and(|x| x.mask == all[i].mask));
                    ck.check(format!("{file}: the same voxels came back"), same);
                    let marked = all[9].marks.values().all(|m| !m.accepted);
                    ck.check("they wait for a review", marked);
                    win(app).unwrap().undo();
                },
            );
        }
        let d = dir.clone();
        let before = Rc::new(RefCell::new(None));
        let kept = before.clone();
        self.vol(
            "open project",
            move |app, ck| {
                let w = win(app).unwrap();
                let s = w.state.as_ref().unwrap();
                ck.check("one step back takes them away", s.doc().segments.len() == 5);
                *kept.borrow_mut() = Some(s.doc().clone());
                let id = s.doc().segments[0].id;
                w.act(panel::Act::Delete(id));
                send(w, WindowEvent::DroppedFile(d.join("work.ldseg")));
            },
            move |app, ck| {
                press(app, ck, "file:Replace All");
                let s = state(app).unwrap();
                let want = before.borrow_mut().take().unwrap();
                let same = s.doc().segments == want.segments;
                ck.check("the project is as it was saved", same);
                ck.check("and counts as saved", s.history.is_saved());
            },
        );
        let d = dir.clone();
        self.vol(
            "damaged project",
            move |app, _| {
                let mut b = std::fs::read(d.join("work.ldseg")).unwrap_or_default();
                let mid = b.len() / 2;
                b[mid] ^= 0x55;
                let _ = std::fs::write(d.join("broken.ldseg"), b);
                send(
                    win(app).unwrap(),
                    WindowEvent::DroppedFile(d.join("broken.ldseg")),
                );
            },
            move |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "a damaged project is refused",
                    s.note.contains("damaged") && s.trouble && s.doc().segments.len() == 5,
                );
            },
        );
        let d = dir.clone();
        self.vol(
            "other voxels",
            move |app, _| {
                // The spleen on slices of another size and place.
                let s = state(app).unwrap();
                let g = &s.source.grid;
                let n = g.n().map(|n| n * 2 / 3);
                let at = g.world([0.3, 0.2, 0.4]);
                let step = |a: usize| g.step(a) * 1.5;
                let far = lean_volumetry::grid::Grid::even(n, at, step(0), step(1), step(2));
                let mut bytes = vec![0u8; n[0] * n[1] * n[2]];
                for (i, b) in bytes.iter_mut().enumerate() {
                    let v = [i % n[0], i / n[0] % n[1], i / (n[0] * n[1])];
                    let p = far.world(v.map(|c| c as f64));
                    *b = u8::from(demo::distance(Body::Spleen, p, 1) < 0.0);
                }
                let m = Mask::from_bytes(n, lean_volumetry::grid::Block::whole(n), &bytes);
                let mut out = Vec::new();
                let _ = lean_volumetry::nifti::write(&mut out, &[&m], &far, true, |_| true);
                let _ = std::fs::write(d.join("far.nii.gz"), out);
                let w = win(app).unwrap();
                send(w, WindowEvent::DroppedFile(d.join("far.nii.gz")));
            },
            move |app, ck| {
                let w = win(app).unwrap();
                let off = matches!(&w.files.page, Some(Page::Take(x)) if x.off > Some(0.3));
                ck.check("other voxels are not fitted silently", off);
                shot(app, ck, "25_other_voxels");
                press(app, ck, "file:Fit to This Series");
            },
        );
        self.vol(
            "fitted",
            |_, _| {},
            |app, ck| {
                press(app, ck, "file:Add to Segments");
                let s = state(app).unwrap();
                let d = dice(s, &[Body::Spleen]);
                ck.num("fitted_dice", d);
                ck.check("fitted to the voxels of the series", d > 0.95);
                win(app).unwrap().undo();
            },
        );
        self.vol(
            "close unsaved",
            move |app, ck| {
                let w = win(app).unwrap();
                let id = w.state.as_ref().unwrap().doc().segments[0].id;
                w.act(panel::Act::Name(id, "Lesion".into()));
                send(w, WindowEvent::CloseRequested);
                ck.check(
                    "closing asks first",
                    page(w) == "leave" && !w.close_requested,
                );
                ck.check("the program knows of it", app.volumetry.unsaved(|_| true));
            },
            move |app, ck| {
                shot(app, ck, "26_close");
                press(app, ck, "file:Cancel");
                let w = win(app).unwrap();
                ck.check("Cancel stays", page(w).is_empty() && !w.close_requested);
                send(w, WindowEvent::CloseRequested);
                w.act(panel::Act::File(Do::SaveFirst));
            },
        );
        let d = dir.clone();
        self.push("saved and closed", move |app, ck| {
            if app.volumetry.window.is_some() {
                return false;
            }
            ck.check(
                "saved, then closed",
                !app.volumetry.unsaved(|_| true) && d.join("work.ldseg").is_file(),
            );
            true
        });
        self.vol(
            "back",
            |app, _| app.act(Act::Volumetry),
            |app, ck| {
                let s = state(app).unwrap();
                ck.check(
                    "the saved segments are still there",
                    s.doc().segments.len() == 5 && s.history.is_saved(),
                );
            },
        );
        self.vol_compare(dir);
    }

    /// Shows another series in the main window and changes to it here, as the user does.
    fn change_series(&mut self, name: &'static str) {
        let mut stage = 0;
        self.push("change series", move |app, ck| {
            match stage {
                0 => {
                    let all = app.study.as_ref().map_or(0, |s| s.stacks().len());
                    let fits =
                        |k: &usize| app.view_want(*k).is_some_and(|w| w.label.contains(name));
                    let Some(k) = (0..all).find(fits) else {
                        ck.check(format!("no series {name}"), false);
                        return true;
                    };
                    app.assign_to(0, k);
                    app.redraw();
                    stage = 1;
                }
                // The button wakes with the next image of the main window.
                1 if app.mpr_regular_enabled() => {
                    app.act(Act::Volumetry);
                    press(app, ck, "Switch Series");
                    stage = 2;
                }
                1 => app.redraw(),
                _ => return win(app).is_some_and(|w| w.label.contains(name) && w.settled()),
            }
            false
        });
    }

    /// The first examination of the patient beside the later one.
    fn vol_compare(&mut self, dir: PathBuf) {
        let d = dir.clone();
        self.change_series("first");
        self.vol(
            "other examination",
            |_, _| {},
            move |app, ck| {
                let s = state(app).unwrap();
                ck.check("empty at first", s.doc().segments.is_empty());
                s.add_segment();
                let m = truth(s, &[Body::Mass], 0);
                let mut doc = s.doc().clone();
                doc.segments[0].mask = m;
                s.commit("Mass", doc);
                let w = win(app).unwrap();
                let id = w.state.as_ref().unwrap().doc().segments[0].id;
                w.act(panel::Act::Name(id, "Mass in March".into()));
                w.act(panel::Act::File(Do::Compare));
                send(w, WindowEvent::RedrawRequested);
                let f = &w.files.follow;
                ck.check("the later examination is offered", f.visits.len() == 1);
                let v = f.visits[0].clone();
                ck.check("nothing is matched by itself", f.paired(id, &v).is_none());
                let lesion = v.structures[0].id;
                w.act(panel::Act::Pair(id, v.series.clone(), Some(lesion)));
                send(w, WindowEvent::RedrawRequested);
                let Some(Page::Compare(here)) = &w.files.page else {
                    return ck.check("the comparison is open", false);
                };
                let c = w.files.follow.course(here, id);
                let days: Vec<String> = c.iter().map(|p| p.visit.exam.date_text()).collect();
                ck.check(
                    "in the order of the dates",
                    days == ["2025-03-10", "2025-09-15"],
                );
                let grown = c[1].before.and_then(|c| c.percent).unwrap_or(0.0);
                let real = demo::volume(Body::Mass, 1) / demo::volume(Body::Mass, 0);
                ck.num("growth_percent", grown);
                ck.num("growth_percent_of_the_formula", (real - 1.0) * 100.0);
                // The later segment is a quick one by brush; it is compared as it is.
                let want = (c[1].structure.mm3 / c[0].structure.mm3 - 1.0) * 100.0;
                ck.check(
                    "the change is that of the volumes",
                    (grown - want).abs() < 1e-9,
                );
                let doubts = |c: &[super::compare::Point<'_>]| super::compare::doubts(c).join(" ");
                ck.check(
                    "two painted segments: nothing to say",
                    doubts(&c).is_empty(),
                );
                let mut other = w.files.follow.clone();
                other.pair(id, &v.series, Some(v.structures[1].id));
                let c = other.course(here, id);
                ck.check(
                    "a grown one beside a painted one is named",
                    doubts(&c).contains("different ways") && doubts(&c).contains("not accepted"),
                );
                // The dialog finds its size within a few images.
                for _ in 0..4 {
                    send(win(app).unwrap(), WindowEvent::RedrawRequested);
                }
                shot(app, ck, "27_compare");
                let w = win(app).unwrap();
                w.act(panel::Act::File(Do::ExportCourse));
                let folder = d.to_string_lossy().into_owned();
                if let Some(Page::Write(f)) = &mut w.files.page {
                    f.folder = Some(folder);
                }
                let fill = panel::Act::Fill(Kind::Course, What::All, "course".into(), false);
                w.act(fill);
                w.act(panel::Act::File(Do::Write));
            },
        );
        let d = dir.clone();
        self.vol(
            "project of the other examination",
            |_, _| {},
            move |app, ck| {
                let t = std::fs::read_to_string(d.join("course.csv")).unwrap_or_default();
                ck.check(
                    "the table is written",
                    t.lines().count() == 3 && t.contains("2025-09-15,Lesion,"),
                );
                let w = win(app).unwrap();
                w.act(panel::Act::File(Do::Compare));
                let s = w.files.follow.visits[0].series.clone();
                w.act(panel::Act::Unvisit(s));
                ck.check("taken out", w.files.follow.visits.is_empty());
                let wake = super::wake(&w.proxy);
                let read = w.files.read_visit(d.join("work.ldseg"), wake);
                ck.check("a project can be added", read.is_ok());
            },
        );
        self.vol(
            "added",
            |_, _| {},
            |app, ck| {
                let w = win(app).unwrap();
                let v = w.files.follow.visits.first().cloned();
                let right = v.is_some_and(|v| {
                    v.doubtful
                        && v.structures.len() == 5
                        && v.exam.date == "20250915"
                        && v.structures[0]
                            .section
                            .as_ref()
                            .is_some_and(|s| s.gray.is_none())
                });
                ck.check("with its date, its volumes and a warning", right);
                let open = matches!(w.files.page, Some(Page::Compare(_)));
                ck.check("the comparison is open again", open);
                w.escape(false);
                w.act(panel::Act::File(Do::Cancel));
            },
        );
        self.change_series("later");
        self.vol(
            "back to the later one",
            |_, _| {},
            move |app, ck| {
                let s = state(app).unwrap();
                ck.check("its segments are there", s.doc().segments.len() == 5);
                let v = &win(app).unwrap().files.follow.visits;
                let right = v.len() == 1 && v[0].structures.len() == 1;
                ck.check("the first examination is offered here", right);
                let _ = std::fs::remove_dir_all(&dir);
            },
        );
    }

    fn vol_views(&mut self) {
        for (i, l) in Layout::ALL.into_iter().enumerate() {
            self.vol(
                "layout",
                move |app, _| win(app).unwrap().act(panel::Act::Layout(l)),
                move |app, ck| {
                    let w = win(app).unwrap();
                    let least = w.places.iter().map(|p| p.1.width().min(p.1.height()));
                    ck.check(
                        format!("{}: every view has room", l.name()),
                        least.fold(f64::MAX, f64::min) > 90.0,
                    );
                    shot(app, ck, &format!("13_layout_{i:02}"));
                },
            );
        }
        self.vol(
            "splitter",
            |app, ck| {
                let w = win(app).unwrap();
                w.act(panel::Act::Layout(Layout::ALL[0]));
                send(w, WindowEvent::RedrawRequested);
                let before = place_of(w, View::Axial);
                let count = w.state.as_ref().unwrap().doc().segments.len();
                let at = (before.x1 + 1.5, before.center().1);
                drag(w, MouseButton::Left, &[at, (at.0 + 60.0, at.1)]);
                let now = place_of(w, View::Axial);
                ck.check(
                    "the border between views can be dragged",
                    now.width() > before.width() + 40.0,
                );
                ck.check(
                    "segments stay",
                    w.state.as_ref().unwrap().doc().segments.len() == count,
                );
                w.act(panel::Act::Layout(Layout::ALL[0]));
            },
            |_, _| {},
        );
        self.vol(
            "3D",
            |app, ck| {
                let w = win(app).unwrap();
                w.act(panel::Act::Big(View::Solid));
                w.act(panel::Act::Context(super::state::Context::Body));
                let sends = w.scene.as_ref().map_or(0, |s| s.sends);
                ck.num("surfaces_sent", sends as f64);
            },
            |app, ck| {
                shot(app, ck, "14_solid");
                let w = win(app).unwrap();
                let c = place_of(w, View::Solid).center();
                let sends = w.scene.as_ref().unwrap().sends;
                for _ in 0..20 {
                    drag(w, MouseButton::Left, &[c, (c.0 + 6.0, c.1 + 2.0)]);
                }
                ck.check(
                    "turning sends no surface again",
                    w.scene.as_ref().unwrap().sends == sends,
                );
                w.act(panel::Act::Clip(View::Coronal.index(), 1));
            },
        );
        self.vol(
            "3D cut",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "15_solid_cut");
                let w = win(app).unwrap();
                w.act(panel::Act::Clip(View::Coronal.index(), 0));
                w.act(panel::Act::Context(super::state::Context::None));
                w.act(panel::Act::Wire);
            },
        );
        self.vol(
            "wireframe",
            |_, _| {},
            |app, ck| {
                shot(app, ck, "16_wireframe");
                let w = win(app).unwrap();
                w.act(panel::Act::Wire);
                w.act(panel::Act::Big(View::Solid));
            },
        );
    }

    /// The border of a side panel is dragged like one between two views.
    fn vol_panels(&mut self) {
        self.vol(
            "side panels",
            |_, _| {},
            |app, ck| {
                let w = win(app).unwrap();
                let old = w.image_area;
                let y = old.y0 + old.height() * 0.5;
                for (from, to) in [(old.x0, old.x0 + 70.0), (old.x1, old.x1 - 60.0)] {
                    hover(w, (from, y));
                    send(w, WindowEvent::RedrawRequested);
                    button(w, MouseButton::Left, ElementState::Pressed);
                    send(w, WindowEvent::RedrawRequested);
                    for i in 1..=4 {
                        hover(w, (from + (to - from) * f64::from(i) / 4.0, y));
                        send(w, WindowEvent::RedrawRequested);
                    }
                    button(w, MouseButton::Left, ElementState::Released);
                    send(w, WindowEvent::RedrawRequested);
                }
                let new = w.image_area;
                ck.num("panel_left_moved", new.x0 - old.x0);
                ck.num("panel_right_moved", old.x1 - new.x1);
                ck.check(
                    "the left panel is wider",
                    (new.x0 - old.x0 - 70.0).abs() < 8.0,
                );
                ck.check(
                    "the right panel is wider",
                    (old.x1 - new.x1 - 60.0).abs() < 8.0,
                );
                let doc = w.state.as_ref().unwrap();
                ck.check("nothing was drawn by that", doc.history.is_saved());
            },
        );
    }

    fn vol_sizes(&mut self) {
        for (name, w0, h0) in [
            ("17_narrow", 760.0, 520.0),
            ("18_small_screen", 1366.0, 768.0),
            ("19_large", 1900.0, 1000.0),
        ] {
            self.vol(
                "size",
                move |app, _| {
                    let w = win(app).unwrap();
                    let size = winit::dpi::LogicalSize::new(w0, h0);
                    let _ = w.window.request_inner_size(size);
                },
                move |app, ck| {
                    shot(app, ck, name);
                    let w = win(app).unwrap();
                    let least = w.places.iter().map(|p| p.1.width().min(p.1.height()));
                    ck.num(
                        &format!("{name}_least_view"),
                        least.fold(f64::MAX, f64::min),
                    );
                },
            );
        }
        let first = crate::theme::current().name;
        for name in ["professional", "compact", first] {
            self.vol(
                "theme",
                move |app, _| {
                    crate::theme::select(name);
                    app.volumetry.restyle();
                },
                move |app, ck| shot(app, ck, &format!("20_theme_{name}")),
            );
        }
    }

    /// Commands that are called off, other windows, a lost device, too little memory, another kind
    /// of series.
    fn vol_others(&mut self) {
        let mut before = 0;
        self.vol(
            "called off",
            |app, _| {
                let s = state(app).unwrap();
                s.select(s.doc().segments[0].id);
                s.command(super::ops::Op::Expand { mm: 12.0 }, false);
                assert!(s.busy());
                win(app).unwrap().escape(false);
            },
            move |app, ck| {
                let s = state(app).unwrap();
                ck.check("Esc calls a command off", s.proposal.is_none() && !s.busy());
                ck.check("and changes nothing", s.history.is_saved());
                // Something that is in no file yet, for the next step.
                let c = Vec3::new(-100.0, -6.0, 14.0);
                let w = win(app).unwrap();
                w.act(panel::Act::Tool(Tool::Brush));
                go(w, c);
                let a = screen(w, View::Axial, c);
                hover(w, a);
                button(w, MouseButton::Left, ElementState::Pressed);
                button(w, MouseButton::Left, ElementState::Released);
            },
        );
        let mut phase = 0;
        let mut count = 0;
        self.push("other windows at the same time", move |app, ck| {
            match phase {
                0 => {
                    count = state(app).map_or(0, |s| s.doc().segments[0].mask.count());
                    let more = state(app).is_some_and(|s| !s.history.is_saved());
                    ck.check("a stroke in a free place", more);
                    before = app.recoveries();
                    app.act(Act::Mpr);
                    app.act(Act::Mip);
                }
                1 => {
                    let open = app.mpr.window.is_some() && app.slab.window.is_some();
                    if !open || !main_ready(app) || !win(app).is_some_and(|w| w.settled()) {
                        app.redraw();
                        return false;
                    }
                    let w = win(app).unwrap();
                    let c = Vec3::new(-100.0, 16.0, 14.0);
                    let a = screen(w, View::Axial, c);
                    hover(w, a);
                    button(w, MouseButton::Left, ElementState::Pressed);
                    button(w, MouseButton::Left, ElementState::Released);
                    let s = w.state.as_mut().unwrap();
                    let more = s.doc().segments[0].mask.count();
                    ck.check("painting goes on beside MPR and MIP", more > count);
                    count = more;
                    if let Some(p) = app.presenter.as_ref() {
                        p.test_mark_lost();
                    }
                }
                2 => {
                    if app.recoveries() == before {
                        app.redraw();
                        return false;
                    }
                    ck.check(
                        "closed when the device is lost",
                        app.volumetry.window.is_none(),
                    );
                    ck.check(
                        "the program still knows of the work",
                        app.volumetry.unsaved(|_| true),
                    );
                }
                3 => {
                    if !main_ready(app) || !app.mpr_regular_enabled() {
                        app.redraw();
                        return false;
                    }
                    app.act(Act::Volumetry);
                }
                _ => {
                    if !win(app).is_some_and(|w| w.settled()) {
                        return false;
                    }
                    let s = state(app).unwrap();
                    let same = s.doc().segments[0].mask.count() == count;
                    ck.check("nothing painted is lost with the device", same);
                    ck.check("it can still be undone", s.history.can_undo().is_some());
                    ck.check("and is still not saved", !s.history.is_saved());
                    s.undo();
                    s.undo();
                    return true;
                }
            }
            phase += 1;
            false
        });
        let mut hog = Vec::new();
        let mut phase = 0;
        self.push("too little memory", move |app, ck| {
            match phase {
                0 => {
                    let all = app.study.as_ref().map_or(0, |s| s.stacks().len());
                    let mr = |k: &usize| {
                        app.view_want(*k)
                            .is_some_and(|w| !w.label.contains("abdomen"))
                    };
                    let Some(k) = (0..all).find(mr) else {
                        ck.check("the MR series is there", false);
                        return true;
                    };
                    app.volumetry.close();
                    app.assign_to(0, k);
                    app.redraw();
                }
                1 => {
                    if !main_ready(app) || !app.mpr_regular_enabled() {
                        app.redraw();
                        return false;
                    }
                    let mut size = 1u64 << 36;
                    while size >= 4096 {
                        let r = lean_resources::ResourceRequest::new(
                            lean_resources::ResourceClass::Volume,
                            lean_resources::ResourcePriority::Interactive,
                            lean_resources::ByteCount::new(size),
                        );
                        match app.manager.try_reserve(r) {
                            Ok(x) => hog.push(x),
                            Err(_) => size /= 2,
                        }
                    }
                    app.act(Act::Volumetry);
                }
                2 => {
                    let Some(w) = win(app) else { return false };
                    if matches!(w.phase, super::Phase::Preparing) {
                        return false;
                    }
                    let told = match &w.phase {
                        super::Phase::Failed(e) => e.contains("memory"),
                        _ => false,
                    };
                    ck.check("refused, with the reason", told);
                    send(w, WindowEvent::RedrawRequested);
                    shot(app, ck, "28_no_memory");
                    hog.clear();
                    app.volumetry.close();
                    app.act(Act::Volumetry);
                }
                _ => {
                    if !win(app).is_some_and(|w| w.settled()) {
                        return false;
                    }
                    let w = win(app).unwrap();
                    ck.check("opens when there is room again", w.state.is_some());
                    ck.check("no HU for MR", panel::unit(w.kind).is_empty());
                    shot(app, ck, "29_mr");
                    return true;
                }
            }
            phase += 1;
            false
        });
        self.change_series("later");
    }

    fn vol_cycles(&mut self) {
        let mut closed: Option<Instant> = None;
        let mut base = None;
        let mut rounds = 0;
        self.push("open and close", move |app, ck| {
            if let Some(at) = closed {
                let now = app.reserved();
                let was = *base.get_or_insert(now);
                if now > was && at.elapsed() < Duration::from_secs(5) {
                    return false;
                }
                ck.check(
                    format!("nothing reserved is left at close ({rounds})"),
                    now <= was,
                );
                closed = None;
                rounds += 1;
                return rounds == 5;
            }
            if app.volumetry.window.is_none() {
                app.act(Act::Volumetry);
                return false;
            }
            let early = rounds % 2 == 1;
            let Some(w) = win(app) else { return false };
            if early || w.settled() {
                if !early {
                    let kept = w
                        .state
                        .as_ref()
                        .is_some_and(|s| s.doc().segments.len() == 5);
                    ck.check(format!("the segments came back ({rounds})"), kept);
                }
                w.close_requested = true;
                w.redraw();
                closed = Some(Instant::now());
            }
            false
        });
    }
}
