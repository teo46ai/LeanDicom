//! `--tissue-smoke`: "4 Soft Tissue" on three paths with the same phantom, camera, size and
//! sampling: the opaque surface, the volumetric curve of the first prototypes, and the new layered
//! view. Pixels are read from the GPU.

use std::time::Instant;

use lean_volume::dvr::{Method, Preset, Surface, View};

use super::*;
use crate::slab::SlabWindow;
use crate::slab::paint::Act as SAct;
use crate::slab::state::PointerButton;
use crate::slab::volume3d::{Settings, uploads};

/// (name, camera direction, extra rotation: horizontal and vertical degrees)
const VIEWS: [(&str, View, (f64, f64)); 3] = [
    ("on", View::Anterior, (0.0, 0.0)),
    ("yan", View::Left, (0.0, 0.0)),
    ("egik", View::Anterior, (38.0, 14.0)),
];
const LOOKS: [&str; 3] = ["12d_yuzey", "ilk_prototip", "12e_katmanli"];

fn slab(app: &mut App) -> Option<&mut SlabWindow> {
    app.slab.window.as_deref_mut()
}

fn look(mut s: Settings, k: usize) -> Settings {
    let t = &mut s.transfer;
    t.surface = Surface::Soft;
    t.method = Method::Surface;
    t.tissue.layered = k == 2;
    if k == 1 {
        t.method = Method::Volume;
        t.preset = Preset::SoftTissue;
    }
    s
}

fn differs(a: &[u8], b: &[u8]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    let n = a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .filter(|(x, y)| (0..3).any(|i| x[i].abs_diff(y[i]) > 8))
        .count();
    n as f64 * 4.0 / a.len() as f64
}

/// Number of different color tones in the image (channels in 16 steps): a uniform surface gives few
/// tones.
fn tones(a: &[u8]) -> usize {
    a.as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 24)
        .map(|p| [p[0] >> 4, p[1] >> 4, p[2] >> 4])
        .collect::<std::collections::HashSet<_>>()
        .len()
}

impl MprCheck {
    pub fn tissue(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "soft tissue",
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
        s.open_tissue();
        s.compare_looks();
        s.tissue_tools();
        s
    }

    fn open_tissue(&mut self) {
        let mut phase = 0;
        let mut _dir = None;
        self.push("fantom", move |app, ck| {
            app.redraw();
            match phase {
                0 => {
                    if app.presenter.is_none() || !app.fonts_ready() {
                        return false;
                    }
                    let Ok(d) = fixture::muscles(256, 160) else {
                        ck.check("fixture", false);
                        return true;
                    };
                    app.slab.default_surface = Surface::Soft;
                    app.drop_path(d.path().to_path_buf());
                    _dir = Some(d);
                }
                1 => {
                    if app.scanning.is_some() || app.study.is_none() || app.panes[0].shown.is_none()
                    {
                        return false;
                    }
                    app.act(Act::Mip);
                }
                2 => {
                    let Some(w) = slab(app) else { return false };
                    w.window.request_redraw();
                    if !w.page3d {
                        if w.settled() {
                            w.act(SAct::Page3d(true));
                        }
                        return false;
                    }
                    if !w.settled_3d() {
                        return false;
                    }
                    let v = w.volume3d.as_ref().unwrap();
                    ck.check(
                        "start-up profile Soft Tissue: opens with the layered view",
                        v.settings.transfer.layered(),
                    );
                    let status = v.model_status().unwrap_or_default();
                    ck.check(
                        "the panel states the real method and source",
                        status.contains("volumetric accumulation")
                            && status.contains("full source"),
                    );
                    ck.notes.push(status);
                    super::saves::shot_slab(app, ck, "12e_panel");
                    return true;
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    fn compare_looks(&mut self) {
        let mut at = 0;
        let mut asked = false;
        let mut first = Vec::new();
        let mut loaded = 0;
        self.push("three paths", move |app, ck| {
            let n = VIEWS.len() * LOOKS.len();
            if at == n {
                ck.check(
                    "changing view and camera does not upload the volume again",
                    uploads() == loaded,
                );
                return true;
            }
            let (name, view, turn) = VIEWS[at / LOOKS.len()];
            let k = at % LOOKS.len();
            let Some(w) = slab(app) else { return false };
            w.window.request_redraw();
            let v = w.volume3d.as_mut().unwrap();
            if !asked {
                if at == 0 {
                    loaded = uploads();
                }
                v.look(view);
                v.turn(turn.0, turn.1);
                let s = look(v.settings, k);
                v.set(s);
                asked = true;
                return false;
            }
            if !w.settled_3d() {
                return false;
            }
            let pixels = super::saves::picture(app);
            let t = tones(&pixels);
            ck.notes.push(format!("{name} {}: {t} tones", LOOKS[k]));
            if k == 0 {
                first = pixels;
            } else {
                ck.check(
                    format!(
                        "{name} · {}: different from the opaque surface and with more tones",
                        LOOKS[k]
                    ),
                    differs(&first, &pixels) > 0.05 && t > tones(&first),
                );
            }
            super::saves::shot_slab(app, ck, &format!("{name}_{}", LOOKS[k]));
            at += 1;
            asked = false;
            false
        });
    }

    /// Cut, undo, R, HU limit, slab, view memory, opacity and motion in the new view.
    fn tissue_tools(&mut self) {
        let mut phase = 0;
        let mut base: Option<(Settings, Vec<u8>)> = None;
        let mut loaded = 0;
        self.push("tools", move |app, ck| {
            let Some(w) = slab(app) else { return false };
            w.window.request_redraw();
            if !w.settled_3d() {
                return false;
            }
            let pixels = super::saves::picture(app);
            let w = slab(app).unwrap();
            let r = w.image_area;
            let v = w.volume3d.as_mut().unwrap();
            match phase {
                0 => {
                    loaded = uploads();
                    v.look(View::Anterior);
                    let s = look(v.settings, 2);
                    v.set(s);
                }
                1 => {
                    base = Some((v.settings, pixels));
                    // A closed cut in the middle region: through the real pointer path.
                    v.arm(false);
                    let c = r.center();
                    let path = [(-70.0, -60.0), (70.0, -60.0), (70.0, 60.0), (-70.0, 60.0)];
                    w.pointer_motion((c.0 + path[0].0, c.1 + path[0].1));
                    w.pointer_press(PointerButton::Left, false);
                    for q in path {
                        w.pointer_motion((c.0 + q.0, c.1 + q.1));
                    }
                    w.pointer_release(PointerButton::Left);
                }
                2 => {
                    let b = base.as_ref().unwrap();
                    ck.check(
                        "Remove cuts the layered view",
                        v.cuts() == 1 && differs(&b.1, &pixels) > 0.02,
                    );
                    v.undo();
                }
                3 => {
                    let b = base.as_ref().unwrap();
                    ck.check("undo brings back the same image", pixels == b.1);
                    let mut s = b.0;
                    s.lower = crate::slab::volume3d::Limit {
                        on: true,
                        hu: 150.0,
                    };
                    v.set(s);
                }
                4 => {
                    let b = base.as_ref().unwrap();
                    ck.check(
                        "the lower HU limit hides muscle, and bone and vessel stay",
                        differs(&b.1, &pixels) > 0.1
                            && pixels.as_chunks::<4>().0.iter().any(|p| p[0] > 120),
                    );
                    let mut s = b.0;
                    s.slab.full = false;
                    v.set(s);
                }
                5 => {
                    ck.check(
                        "the slab limits the layered view",
                        differs(&base.as_ref().unwrap().1, &pixels) > 0.02,
                    );
                    v.keep(0);
                    v.set(base.as_ref().unwrap().0);
                }
                6 => {
                    ck.check(
                        "the image is bit-identical when the setting comes back",
                        pixels == base.as_ref().unwrap().1,
                    );
                    v.recall(0);
                    ck.check(
                        "view memory brings back the layered view and the slab",
                        v.settings.transfer.layered() && !v.settings.slab.full,
                    );
                    let mut s = base.as_ref().unwrap().0;
                    s.transfer.tissue.opacity = 0.5;
                    v.set(s);
                }
                7 => {
                    ck.check(
                        "opacity changes the image",
                        differs(&base.as_ref().unwrap().1, &pixels) > 0.05,
                    );
                    super::saves::shot_slab(app, ck, "on_opaklik_050");
                    let v = slab(app).unwrap().volume3d.as_mut().unwrap();
                    let mut s = base.as_ref().unwrap().0;
                    s.transfer.tissue.opacity = 2.0;
                    v.set(s);
                }
                8 => {
                    super::saves::shot_slab(app, ck, "on_opaklik_200");
                    let w = slab(app).unwrap();
                    w.volume3d.as_mut().unwrap().set(base.as_ref().unwrap().0);
                    // The R key: preset, opacity and view stay.
                    w.key(&Key::Character("r".into()));
                }
                9 => {
                    let b = base.as_ref().unwrap();
                    ck.check(
                        "R keeps the preset and the view",
                        v.settings.transfer == b.0.transfer && v.cuts() == 0,
                    );
                    // Motion: the frame presented while dragging is full quality too.
                    w.pointer_motion(r.center());
                    w.pointer_press(PointerButton::Left, false);
                    w.pointer_motion((r.center().0 + 60.0, r.center().1 + 10.0));
                }
                10 => {
                    let moving = v.interactive_shown();
                    w.pointer_release(PointerButton::Left);
                    ck.check(
                        "the moving frame is full quality; the same frame after stopping",
                        !moving && !pixels.is_empty(),
                    );
                    base = Some((base.take().unwrap().0, pixels));
                }
                _ => {
                    ck.check(
                        "the image does not change when the drag ends",
                        pixels == base.as_ref().unwrap().1,
                    );
                    ck.check(
                        "the tools did not upload the volume again",
                        uploads() == loaded,
                    );
                    app.slab.close();
                    app.close_study();
                    return true;
                }
            }
            phase += 1;
            false
        });
    }
}
