//! `--stream-volume FOLDER r.json`: the first three series of the folder (Native, JPEG-LS `.80`,
//! JPEG 2000 `.90` of the same pictures) in the real MPR, MIP, MinIP and 3D windows. The images read
//! back from the presented frames of the compressed series must be those of the Native one, byte by
//! byte.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use super::saves::{picture, shot_slab};
use super::*;
use crate::slab::paint::Act as SlabAct;
use crate::slab::state::{SlabEvent, SlabMode};

const NAMES: [&str; 3] = ["Native", "JPEG-LS .80", "JPEG 2000 .90"];
const VIEWS: [&str; 5] = ["MPR", "3D", "MIP", "MinIP", "3D again"];

type Images = Rc<RefCell<Vec<Vec<Vec<u8>>>>>;

fn idle(app: &mut App) -> bool {
    app.redraw();
    app.scanning.is_none() && app.study.is_some()
}

impl MprCheck {
    pub fn streams(shots: Option<PathBuf>, dir: PathBuf) -> Self {
        let mut s = Self {
            name: "streams",
            steps: Vec::new(),
            at: 0,
            since: Instant::now(),
            ck: Ck {
                shots,
                ..Ck::default()
            },
            done: false,
            show: false,
            turn: false,
        };
        let images: Images = Rc::default();
        let mut asked = false;
        s.push("open the folder", move |app, _| {
            if !asked {
                asked = true;
                app.drop_path(dir.clone());
                return false;
            }
            idle(app)
        });
        for (series, name) in NAMES.into_iter().enumerate() {
            s.one_series(series, name, images.clone());
        }
        s.push("compare", move |_, ck| {
            let all = images.borrow();
            for (name, got) in NAMES.iter().zip(all.iter()).skip(1) {
                for ((view, a), b) in VIEWS.iter().zip(&all[0]).zip(got) {
                    let differ = a.iter().zip(b).filter(|(a, b)| a != b).count();
                    let lit = a.chunks(4).filter(|p| p[0] > 40).count();
                    ck.check(
                        format!(
                            "{name} {view}: {} bytes, {differ} differ, {lit} lit pixels",
                            a.len()
                        ),
                        a.len() == b.len() && differ == 0 && lit > 1000,
                    );
                }
                ck.check(
                    format!("{name}: every view was compared"),
                    got.len() == VIEWS.len(),
                );
            }
            // The views themselves are different pictures.
            let n = &all[0];
            ck.check(
                "MIP, MinIP and 3D differ from each other",
                n[1] != n[2] && n[2] != n[3],
            );
            true
        });
        s
    }

    fn one_series(&mut self, series: usize, name: &'static str, images: Images) {
        let (mut asked, mut assigned) = (false, false);
        let mut since = Instant::now();
        let own = images.clone();
        self.push(name, move |app, ck| {
            if !asked {
                if !assigned {
                    assigned = true;
                    app.assign_to(0, series);
                    app.active = 0;
                }
                if !idle(app)
                    || app.panes[0]
                        .shown
                        .as_ref()
                        .is_none_or(|s| s.request.series != series)
                {
                    return false;
                }
                asked = true;
                since = Instant::now();
                app.act(Act::Mpr);
                return false;
            }
            app.redraw();
            if let Some(w) = win(app) {
                w.window.request_redraw();
            }
            if !win(app).is_some_and(|w| w.settled()) {
                return false;
            }
            ck.numbers.push((
                format!("{name}: MPR ready ms"),
                since.elapsed().as_secs_f64() * 1000.0,
            ));
            // The whole window; only the series name may differ, so it is made the same.
            let pixels = win(app).and_then(|w| {
                w.label = "series".into();
                w.capture().ok()
            });
            own.borrow_mut()
                .push(vec![pixels.map_or(Vec::new(), |p| p.2)]);
            shot(
                app,
                ck,
                ["14b_mpr_native", "14b_mpr_80", "14b_mpr_90"][series],
            );
            app.mpr.close();
            true
        });
        for (view, name) in VIEWS.iter().enumerate().skip(1) {
            let own = images.clone();
            let mut sent = false;
            self.push(name, move |app, ck| {
                app.redraw();
                if view == 1 && !sent {
                    sent = true;
                    app.active = 0;
                    app.act(Act::Mip);
                    return false;
                }
                let Some(w) = app.slab.window.as_mut() else {
                    return false;
                };
                w.window.request_redraw();
                if !sent {
                    sent = true;
                    match view {
                        2 => w.act(SlabAct::Page3d(false)),
                        3 => w.apply(SlabEvent::SetMode(SlabMode::MinIp)),
                        4 => w.act(SlabAct::Page3d(true)),
                        _ => {}
                    }
                    return false;
                }
                let solid = view == 1 || view == 4;
                // A thin volume opens on the slab page.
                if view == 1 && !w.page3d && w.settled() {
                    w.act(SlabAct::Page3d(true));
                    return false;
                }
                if w.page3d != solid || !(if solid { w.settled_3d() } else { w.settled() }) {
                    return false;
                }
                // The series name on the picture is the only text that may differ.
                w.label = "series".into();
                let pixels = picture(app);
                own.borrow_mut()[series].push(pixels);
                if series == 2 {
                    shot_slab(
                        app,
                        ck,
                        ["", "14b_3d_90", "14b_mip_90", "14b_minip_90", ""][view],
                    );
                }
                if view == 4 {
                    app.slab.close();
                }
                true
            });
        }
    }
}
