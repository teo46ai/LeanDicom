//! `--save-smoke`: PNG export in four views (main window, MPR, MIP, 3D). The real file that was
//! written is opened with the independent reader: size, framing, a real redraw at the target size,
//! identity text left out by default, no overwrite, cancellation when the source changes, and an
//! export that continues when the window closes.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::*;
use crate::app::{ExportForm, ExportKind};
use crate::export::check::read_png;
use crate::saving::{Origin, Saver, Size};

/// State carried between steps.
#[derive(Default)]
struct Bag {
    fixture: Option<DemoDir>,
    out: PathBuf,
    /// `export_done` before saving.
    seen: u64,
    before: Vec<u8>,
    /// On-screen pixels of the saved scope.
    area: (f64, f64),
}
type Shared = Rc<RefCell<Bag>>;

struct Picture {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

fn read(dir: &Path, name: &str) -> Option<Picture> {
    let bytes = std::fs::read(dir.join(format!("{name}.png"))).ok()?;
    let (w, h, _, rgb) = read_png(&bytes).ok()?;
    Some(Picture {
        w: w as usize,
        h: h as usize,
        rgb,
    })
}

impl Picture {
    fn at(&self, x: usize, y: usize) -> f64 {
        let i = (y * self.w + x) * 3;
        f64::from(self.rgb[i]) * 0.3
            + f64::from(self.rgb[i + 1]) * 0.6
            + f64::from(self.rgb[i + 2]) * 0.1
    }

    /// Number of hard transitions between two neighboring pixels. In an enlarged screenshot the
    /// transitions spread over several pixels and this number does not grow.
    fn edges(&self) -> usize {
        (0..self.h)
            .map(|y| {
                (1..self.w)
                    .filter(|&x| (self.at(x, y) - self.at(x - 1, y)).abs() > 110.0)
                    .count()
            })
            .sum()
    }

    /// Comparison baseline: the bilinearly enlarged version of the same image.
    fn enlarged(&self, w: usize, h: usize) -> Self {
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            let v = ((y as f64 + 0.5) * self.h as f64 / h as f64 - 0.5).max(0.0);
            let (y0, fy) = (v as usize, v.fract());
            let y1 = (y0 + 1).min(self.h - 1);
            for x in 0..w {
                let u = ((x as f64 + 0.5) * self.w as f64 / w as f64 - 0.5).max(0.0);
                let (x0, fx) = (u as usize, u.fract());
                let x1 = (x0 + 1).min(self.w - 1);
                for c in 0..3 {
                    let p = |x: usize, y: usize| f64::from(self.rgb[(y * self.w + x) * 3 + c]);
                    let top = p(x0, y0) * (1.0 - fx) + p(x1, y0) * fx;
                    let low = p(x0, y1) * (1.0 - fx) + p(x1, y1) * fx;
                    rgb.push((top * (1.0 - fy) + low * fy).round() as u8);
                }
            }
        }
        Self { w, h, rgb }
    }

    /// Mean absolute difference (0–255) of the version reduced to size `small` by box averaging.
    fn differs(&self, small: &Self) -> f64 {
        let (kx, ky) = (
            self.w as f64 / small.w as f64,
            self.h as f64 / small.h as f64,
        );
        let span = |a: usize, k: f64, n: usize| {
            let from = (a as f64 * k) as usize;
            from..(((a + 1) as f64 * k) as usize).max(from + 1).min(n)
        };
        let mut sum = 0.0;
        for y in 0..small.h {
            for x in 0..small.w {
                let (mut s, mut n) = (0.0, 0.0f64);
                for v in span(y, ky, self.h) {
                    for u in span(x, kx, self.w) {
                        s += self.at(u, v);
                        n += 1.0;
                    }
                }
                sum += (s / n.max(1.0) - small.at(x, y)).abs();
            }
        }
        sum / (small.w * small.h) as f64
    }

    /// Fraction of non-black pixels.
    fn lit(&self) -> f64 {
        let n = self.rgb.chunks(3).filter(|p| p[0] > 40).count();
        n as f64 / (self.w * self.h) as f64
    }
}

fn main_idle(app: &mut App) -> bool {
    app.redraw();
    app.scanning.is_none()
        && app.study.is_some()
        && app.panes.iter().all(|p| {
            !p.assigned
                || matches!((&p.wanted, &p.shown), (Some(w), Some(s)) if s.request.seq == w.seq)
        })
}

fn saver(app: &mut App, origin: Origin) -> Option<&mut Saver> {
    match origin {
        Origin::Mpr => app.mpr.window.as_deref_mut().map(|w| &mut w.save),
        _ => app.slab.window.as_mut().map(|w| &mut w.save),
    }
}

fn wake(app: &App) {
    app.redraw();
    if let Some(w) = &app.mpr.window {
        w.window.request_redraw();
    }
    if let Some(w) = &app.slab.window {
        w.window.request_redraw();
    }
}

fn sized(size: Size) -> impl FnMut(&mut ExportForm) + 'static {
    move |f| f.size = size
}

impl MprCheck {
    pub fn saves(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "export",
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
        let bag: Shared = Rc::default();
        s.open_volume(bag.clone());
        s.main_window(&bag);
        s.mpr_window(&bag);
        s.slab_window(&bag);
        s.push("finish", move |app, ck| {
            let mut b = bag.borrow_mut();
            let odd = std::fs::read_dir(&b.out)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().extension().is_none_or(|x| x != "png"))
                .count();
            ck.check("no partial or temporary file in the target", odd == 0);
            // Only this test's own temporary target folder is deleted.
            let _ = std::fs::remove_dir_all(&b.out);
            app.close_study();
            b.fixture = None;
            true
        });
        s
    }

    fn open_volume(&mut self, bag: Shared) {
        let mut asked = false;
        self.push("synthetic CT", move |app, ck| {
            if asked {
                return main_idle(app);
            }
            asked = true;
            let Ok(dir) = crate::fixture::anatomy(192, 128) else {
                ck.check("fixture", false);
                return true;
            };
            let mut b = bag.borrow_mut();
            b.out = std::env::temp_dir().join(format!("lean-viewer-png-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&b.out);
            app.drop_path(dir.path().to_path_buf());
            b.fixture = Some(dir);
            false
        });
    }

    /// Main window export: set up, save, wait for the file, check with `then`.
    fn save_main(
        &mut self,
        bag: &Shared,
        name: &'static str,
        size: Size,
        mut then: impl FnMut(&mut App, &mut Ck, &Bag) + 'static,
    ) {
        let bag = bag.clone();
        let mut sent = false;
        self.push(name, move |app, ck| {
            wake(app);
            let mut b = bag.borrow_mut();
            if !sent {
                if !main_idle(app) || app.export_busy() {
                    return false;
                }
                sent = true;
                b.seen = app.export_done;
                app.act(Act::Export(ExportKind::Png));
                if let Some(f) = app.export_form.as_mut() {
                    f.folder = Some(b.out.display().to_string());
                    f.name = name.into();
                    f.wide = true;
                    f.size = size;
                    b.area = f.pixels[1];
                }
                if size == Size::Edge(2048) {
                    shot_main(app, ck, "12d_kayit_ana_diyalog");
                }
                app.act(Act::ExportSave);
                return false;
            }
            if app.export_done == b.seen {
                return false;
            }
            then(app, ck, &b);
            true
        });
    }

    fn main_window(&mut self, bag: &Shared) {
        let mut set = false;
        self.push("1×2 grid", move |app, _| {
            if !set {
                set = true;
                app.set_grid(1, 2);
                app.assign_to(0, 0);
                app.assign_to(1, 1);
                return false;
            }
            main_idle(app)
        });
        self.save_main(bag, "ana_ekran", Size::Screen, |app, ck, b| {
            let p = read(&b.out, "ana_ekran");
            ck.check(
                "main window, screen size: as many pixels as the box of the two panes",
                p.is_some_and(|p| (p.w as f64, p.h as f64) == b.area && p.lit() > 0.02),
            );
            ck.check("result text", app.notice.starts_with("Image saved"));
        });
        for (name, edge) in [("ana_2048", 2048u32), ("ana_4096", 4096)] {
            self.save_main(bag, name, Size::Edge(edge), move |app, ck, b| {
                let (Some(big), Some(small)) = (read(&b.out, name), read(&b.out, "ana_ekran"))
                else {
                    ck.check(
                        format!("{name}: the file can be read ({})", app.notice),
                        false,
                    );
                    return;
                };
                let ((w, h), _) = Size::Edge(edge).target(b.area.0, b.area.1);
                ck.check(
                    format!("{name}: long edge {edge}, same aspect ratio"),
                    (big.w, big.h) == (w as usize, h as usize) && w.max(h) == edge,
                );
                let enlarged = small.enlarged(big.w, big.h).edges();
                let (d, e0, e1) = (big.differs(&small), enlarged, big.edges());
                ck.notes.push(format!(
                    "{name}: difference {d:.2}, hard transitions: enlarged screen {e0}, output {e1}"
                ));
                ck.check(
                    format!("{name}: framing and content are the same as on screen"),
                    d < 6.0,
                );
                ck.check(
                    format!("{name}: redrawn at the target size, and the screen was not enlarged"),
                    e1 as f64 > e0 as f64 * 1.5,
                );
            });
        }
        self.save_main(bag, "ana_buyuk", Size::Edge(60_000), |app, ck, b| {
            ck.check(
                "a size beyond the device limit: an explicit reason, no file, no silent downscaling",
                app.notice.starts_with("Save failed") && read(&b.out, "ana_buyuk").is_none(),
            );
            ck.notes.push(app.notice.clone());
        });
        self.save_main(bag, "ana_ekran", Size::Edge(1024), |app, ck, b| {
            ck.check(
                "an existing file is not overwritten",
                app.notice.contains("was not overwritten")
                    && read(&b.out, "ana_ekran").is_some_and(|p| p.w as f64 == b.area.0),
            );
        });
        self.cancel_while_writing(bag.clone());
    }

    /// Cancel as soon as the writer starts.
    fn cancel_while_writing(&mut self, bag: Shared) {
        let mut phase = 0;
        self.push("iptal", move |app, ck| {
            wake(app);
            let mut b = bag.borrow_mut();
            match phase {
                0 => {
                    if !main_idle(app) || app.export_busy() {
                        return false;
                    }
                    b.seen = app.export_done;
                    app.act(Act::Export(ExportKind::Png));
                    if let Some(f) = app.export_form.as_mut() {
                        f.folder = Some(b.out.display().to_string());
                        f.name = "iptal".into();
                        f.size = Size::Edge(4096);
                    }
                    app.act(Act::ExportSave);
                    phase = 1;
                }
                1 => {
                    if app.export_job.is_some() {
                        app.act(Act::ExportCancel);
                        phase = 2;
                    } else if app.export_done > b.seen {
                        phase = 2;
                    }
                }
                _ => {
                    if app.export_busy() {
                        return false;
                    }
                    let whole = b.out.join("iptal.png").exists();
                    ck.notes.push(format!("cancel: {}", app.notice));
                    ck.check(
                        "cancel: either there is no file at all or the job had already finished",
                        whole == app.notice.starts_with("Image saved")
                            && (!whole || read(&b.out, "iptal").is_some()),
                    );
                    return true;
                }
            }
            false
        });
    }

    /// Auxiliary window export; `edit` fills in the dialog, `then` checks the file.
    fn save_aux(
        &mut self,
        bag: &Shared,
        origin: Origin,
        name: &'static str,
        mut edit: impl FnMut(&mut ExportForm) + 'static,
        mut then: impl FnMut(&mut App, &mut Ck, &Bag) + 'static,
    ) {
        let bag = bag.clone();
        let mut phase = 0;
        self.push(name, move |app, ck| {
            wake(app);
            let mut b = bag.borrow_mut();
            match phase {
                0 => {
                    if app.export_busy() {
                        return false;
                    }
                    b.seen = app.export_done;
                    let went = app.aux_command(origin, &Act::Export(ExportKind::Png));
                    ck.check(
                        format!(
                            "{name}: the command goes to its own window, and the main dialog \
                                 does not open"
                        ),
                        went && app.export_form.is_none(),
                    );
                    phase = 1;
                }
                1 => {
                    let Some(f) = saver(app, origin).and_then(|s| s.form.as_mut()) else {
                        return false;
                    };
                    ck.check(
                        format!("{name}: identity and confirmation are off by default"),
                        !f.identity && !f.confirmed && !f.identity_text.is_empty(),
                    );
                    f.folder = Some(b.out.display().to_string());
                    f.name = name.into();
                    edit(f);
                    b.area = f.pixels[usize::from(f.wide)];
                    phase = 2;
                }
                2 => {
                    // The dialog is drawn in its own window (the first frame only measures).
                    for _ in 0..2 {
                        match name {
                            "mpr_2048" => shot(app, ck, "12d_kayit_mpr_diyalog"),
                            "uc_2048" => {
                                shot_slab(app, ck, "12d_kayit_3b_diyalog");
                            }
                            _ => {}
                        }
                    }
                    let Some(s) = saver(app, origin) else {
                        return true;
                    };
                    s.accept();
                    ck.check(
                        format!("{name}: the form was accepted"),
                        s.pending.is_some() && s.form.is_none(),
                    );
                    phase = 3;
                }
                _ => {
                    if app.export_done == b.seen {
                        return false;
                    }
                    then(app, ck, &b);
                    return true;
                }
            }
            false
        });
    }

    fn mpr_window(&mut self, bag: &Shared) {
        let mut asked = false;
        self.push("open MPR", move |app, _| {
            if !asked {
                if !main_idle(app) {
                    return false;
                }
                asked = true;
                app.active = 0;
                app.act(Act::Mpr);
                return false;
            }
            wake(app);
            win(app).is_some_and(|w| w.settled())
        });
        let screen = sized(Size::Screen);
        self.save_aux(bag, Origin::Mpr, "mpr_ekran", screen, |app, ck, b| {
            let p = read(&b.out, "mpr_ekran");
            ck.check(
                format!(
                    "MPR screen size: the box of the three planes ({})",
                    app.notice
                ),
                p.is_some_and(|p| (p.w as f64, p.h as f64) == b.area && p.lit() > 0.02),
            );
            // The series name is free text: an export with a different name must stay the same.
            if let Some(w) = win(app) {
                w.label = "GİZLİ SERİ ADI ALANI".into();
            }
        });
        let other = |f: &mut ExportForm| {
            f.size = Size::Screen;
            f.identity_text = "BAŞKA^KİMLİK\n99999999999".into();
        };
        self.save_aux(bag, Origin::Mpr, "mpr_baska_kimlik", other, |_, ck, b| {
            let (x, y) = (
                std::fs::read(b.out.join("mpr_ekran.png")).ok(),
                std::fs::read(b.out.join("mpr_baska_kimlik.png")).ok(),
            );
            ck.check(
                "MPR: different identity and series name, same pixels: the files are byte for \
                 byte equal",
                x.is_some() && x == y,
            );
        });
        let named = |f: &mut ExportForm| {
            f.size = Size::Screen;
            f.identity = true;
            f.confirmed = true;
        };
        self.save_aux(bag, Origin::Mpr, "mpr_kimlikli", named, |_, ck, b| {
            let (x, y) = (read(&b.out, "mpr_ekran"), read(&b.out, "mpr_kimlikli"));
            ck.check(
                "MPR: the confirmed identity text is drawn",
                matches!((x, y), (Some(x), Some(y)) if x.rgb != y.rgb),
            );
        });
        let big = sized(Size::Edge(2048));
        self.save_aux(bag, Origin::Mpr, "mpr_2048", big, |app, ck, b| {
            let (Some(p), Some(s)) = (read(&b.out, "mpr_2048"), read(&b.out, "mpr_ekran")) else {
                ck.check(format!("MPR 2048 can be read ({})", app.notice), false);
                return;
            };
            let (d, e0, e1) = (p.differs(&s), s.edges(), p.edges());
            ck.notes.push(format!(
                "MPR 2048: difference {d:.2}, hard transitions {e0} → {e1}"
            ));
            ck.check(
                "MPR 2048: long edge 2048, same framing",
                p.w.max(p.h) == 2048 && d < 6.0,
            );
        });
        let one = |f: &mut ExportForm| {
            f.size = Size::Edge(1024);
            f.wide = false;
        };
        self.save_aux(bag, Origin::Mpr, "mpr_duzlem", one, |_, ck, b| {
            ck.check(
                "MPR active plane: the aspect ratio of that plane only",
                read(&b.out, "mpr_duzlem").is_some_and(|p| {
                    p.w.max(p.h) == 1024
                        && (p.w as f64 / p.h as f64 - b.area.0 / b.area.1).abs() < 0.01
                }),
            );
        });
        self.changed_source();
        self.closed_while_saving(bag.clone());
    }

    /// If the plane changes while the dialog is open, nothing is saved; folder and confirmation are
    /// dropped.
    fn changed_source(&mut self) {
        let mut phase = 0;
        self.push("the MPR source changed", move |app, ck| {
            wake(app);
            if phase == 0 {
                app.aux_command(Origin::Mpr, &Act::Export(ExportKind::Png));
                phase = 1;
                return false;
            }
            let Some(w) = win(app) else {
                ck.check("MPR window", false);
                return true;
            };
            let Some(f) = w.save.form.as_mut() else {
                return false;
            };
            if phase == 1 {
                f.folder = Some("C:/".into());
                f.confirmed = true;
                if let Some(s) = &mut w.session {
                    let v = s.active();
                    s.step(v, -3);
                }
                phase = 2;
                return false;
            }
            if !f.error.contains("The image changed") {
                return false;
            }
            ck.check(
                "when the image changes, target and confirmation are dropped and the reason is \
                 shown",
                f.folder.is_none() && !f.confirmed,
            );
            w.save.form = None;
            true
        });
    }

    /// The window closes right after the export has started: the file is still completed.
    fn closed_while_saving(&mut self, bag: Shared) {
        let mut phase = 0;
        self.push("MPR closes while saving", move |app, ck| {
            wake(app);
            let mut b = bag.borrow_mut();
            match phase {
                0 => {
                    if app.export_busy() || !win(app).is_some_and(|w| w.settled()) {
                        return false;
                    }
                    b.seen = app.export_done;
                    app.aux_command(Origin::Mpr, &Act::Export(ExportKind::Png));
                    phase = 1;
                }
                1 => {
                    let Some(s) = saver(app, Origin::Mpr) else {
                        return false;
                    };
                    let Some(f) = s.form.as_mut() else {
                        return false;
                    };
                    f.folder = Some(b.out.display().to_string());
                    f.name = "mpr_kapanis".into();
                    f.size = Size::Edge(2048);
                    s.accept();
                    phase = 2;
                }
                2 => {
                    if !app.export_busy() && app.export_done == b.seen {
                        return false;
                    }
                    app.mpr.close();
                    phase = 3;
                }
                _ => {
                    if app.export_done == b.seen {
                        return false;
                    }
                    ck.check(
                        "an export that has started is completed even if the window closes",
                        read(&b.out, "mpr_kapanis").is_some() && app.mpr.window.is_none(),
                    );
                    return true;
                }
            }
            false
        });
    }

    fn slab_window(&mut self, bag: &Shared) {
        let mut asked = false;
        self.push("open 3D", move |app, _| {
            if !asked {
                if !main_idle(app) {
                    return false;
                }
                asked = true;
                app.active = 0;
                app.act(Act::Mip);
                return false;
            }
            wake(app);
            let w = app.slab.window.as_ref();
            w.is_some_and(|w| w.page3d && w.settled_3d())
        });
        let own = bag.clone();
        self.push("3D screen frame (before)", move |app, _| {
            own.borrow_mut().before = picture(app);
            true
        });
        for (name, size) in [
            ("uc_ekran", Size::Screen),
            ("uc_2048", Size::Edge(2048)),
            ("uc_4096", Size::Edge(4096)),
        ] {
            self.save_slab(bag, name, "uc_ekran", size);
        }
        let own = bag.clone();
        let mut frames = 0;
        self.push("3D screen frame (after)", move |app, ck| {
            wake(app);
            frames += 1;
            let ready = app.slab.window.as_ref().is_some_and(|w| w.settled_3d());
            if frames < 4 || !ready {
                return false;
            }
            let now = picture(app);
            ck.check(
                "after the export the 3D window returns to its own frame (same pixels)",
                !now.is_empty() && now == own.borrow().before,
            );
            if let Some(w) = app.slab.window.as_mut() {
                w.act(crate::slab::paint::Act::Page3d(false));
            }
            true
        });
        self.push("MIP ready", |app, _| {
            wake(app);
            let w = app.slab.window.as_ref();
            w.is_some_and(|w| !w.page3d && w.settled())
        });
        self.save_slab(bag, "mip_ekran", "mip_ekran", Size::Screen);
        self.save_slab(bag, "mip_2048", "mip_ekran", Size::Edge(2048));
        let own = bag.clone();
        self.push("store the samples", move |_, ck| {
            if let Some(dir) = ck.shots.clone() {
                let _ = std::fs::create_dir_all(&dir);
                for name in [
                    "ana_2048",
                    "ana_4096",
                    "uc_4096",
                    "mpr_2048",
                    "mpr_kimlikli",
                    "uc_2048",
                    "mip_2048",
                    "uc_ekran",
                ] {
                    let from = own.borrow().out.join(format!("{name}.png"));
                    let _ = std::fs::copy(from, dir.join(format!("12d_png_{name}.png")));
                }
            }
            true
        });
        self.second_save_waits(bag.clone());
        self.closed_before_drawing(bag.clone(), Origin::Slab, "uc_kapanis");
        let mut asked = false;
        self.push("MPR again", move |app, _| {
            if !asked {
                asked = true;
                app.act(Act::Mpr);
                return false;
            }
            wake(app);
            win(app).is_some_and(|w| w.settled())
        });
        self.drag_and_lock();
        self.closed_before_drawing(bag.clone(), Origin::Mpr, "mpr_erken_kapanis");
    }

    /// An export of another window is running while the main save dialog is open: a second "Save"
    /// does not drop it.
    fn second_save_waits(&mut self, bag: Shared) {
        let mut phase = 0;
        self.push("two exports at the same time", move |app, ck| {
            // Nothing is saved before the main window has been drawn; the other window, which is
            // drawn continuously, does not make it lose its turn.
            if phase < 3 {
                wake(app);
            } else {
                app.redraw();
            }
            let mut b = bag.borrow_mut();
            let out = Some(b.out.display().to_string());
            match phase {
                0 => {
                    if app.export_busy() || !main_idle(app) {
                        return false;
                    }
                    b.seen = app.export_done;
                    app.act(Act::Export(ExportKind::Png));
                    if let Some(s) = saver(app, Origin::Slab) {
                        s.asked = Some(Instant::now());
                    }
                    phase = 1;
                }
                1 => {
                    let Some(s) = saver(app, Origin::Slab).filter(|s| s.form.is_some()) else {
                        return false;
                    };
                    if let Some(f) = s.form.as_mut() {
                        f.folder = out;
                        f.name = "ikili_uc".into();
                        f.size = Size::Edge(4096);
                    }
                    s.accept();
                    phase = 2;
                }
                2 => {
                    if !app.export_busy() {
                        return app.export_done > b.seen;
                    }
                    if let Some(f) = app.export_form.as_mut() {
                        f.folder = out;
                        f.name = "ikili_ana".into();
                    }
                    app.act(Act::ExportSave);
                    ck.check(
                        "Save waits while an export is running: the reason is shown, and form and \
                         choices stay",
                        app.export_form.as_ref().is_some_and(|f| {
                            f.error.contains("The previous save") && f.folder.is_some()
                        }),
                    );
                    phase = 3;
                }
                3 => {
                    if app.export_busy() {
                        return false;
                    }
                    ck.check(
                        "the first export completed",
                        read(&b.out, "ikili_uc").is_some(),
                    );
                    b.seen = app.export_done;
                    app.act(Act::ExportSave);
                    phase = 4;
                }
                _ => {
                    if app.export_done == b.seen {
                        return false;
                    }
                    ck.check(
                        "once it is done a second export is made from the same form",
                        read(&b.out, "ikili_ana").is_some(),
                    );
                    return true;
                }
            }
            false
        });
    }

    /// The window closes after "Save" before a single frame is drawn: the confirmed export is still
    /// written.
    fn closed_before_drawing(&mut self, bag: Shared, origin: Origin, name: &'static str) {
        let mut phase = 0;
        self.push(name, move |app, ck| {
            wake(app);
            let mut b = bag.borrow_mut();
            if phase == 0 {
                if app.export_busy() {
                    return false;
                }
                b.seen = app.export_done;
                app.aux_command(origin, &Act::Export(ExportKind::Png));
                phase = 1;
                return false;
            }
            if phase == 1 {
                let Some(s) = saver(app, origin).filter(|s| s.form.is_some()) else {
                    return false;
                };
                if let Some(f) = s.form.as_mut() {
                    f.folder = Some(b.out.display().to_string());
                    f.name = name.into();
                    f.size = Size::Edge(2048);
                }
                s.accept();
                let waiting = s.pending.is_some() && s.modal();
                match origin {
                    Origin::Mpr => app.mpr.close(),
                    _ => app.slab.close(),
                }
                ck.check(format!("{name}: closed with a pending export"), waiting);
                phase = 2;
                return false;
            }
            if app.export_done == b.seen {
                return false;
            }
            ck.check(
                format!("{name}: the file was written ({})", app.notice),
                read(&b.out, name).is_some_and(|p| p.w.max(p.h) == 2048 && p.lit() > 0.02),
            );
            true
        });
    }

    /// If the dialog opens during a drag, the drag ends; an image that changes after confirmation
    /// is not written.
    fn drag_and_lock(&mut self) {
        let mut phase = 0;
        self.push("export while dragging", move |app, ck| {
            wake(app);
            let Some(w) = win(app) else { return false };
            match phase {
                0 => {
                    let Some(at) = map(w, 0).map(|m| m.rect) else {
                        return false;
                    };
                    let p = (at.x0 + at.width() * 0.5, at.y0 + at.height() * 0.5);
                    mv(w, p);
                    w.pointer_press(Button::Right);
                    ck.check("the drag is in progress", w.ctl.dragging());
                    app.aux_command(Origin::Mpr, &Act::Export(ExportKind::Png));
                    phase = 1;
                }
                1 => {
                    if w.save.form.is_none() {
                        return false;
                    }
                    ck.check("the save dialog ends the drag", !w.ctl.dragging());
                    if let Some(f) = w.save.form.as_mut() {
                        f.folder = Some(std::env::temp_dir().display().to_string());
                        f.name = "yazilmamali".into();
                    }
                    w.save.accept();
                    // Another image arrived before the draw.
                    if let Some((p, _)) = w.save.pending.as_mut() {
                        p.lock.panes.clear();
                    }
                    phase = 2;
                }
                _ => {
                    if w.save.pending.is_some() {
                        return false;
                    }
                    let shot = w.save.shot.is_some();
                    ck.check(
                        "no image other than the confirmed one is saved",
                        !shot && !app.export_busy(),
                    );
                    return true;
                }
            }
            false
        });
    }

    fn save_slab(&mut self, bag: &Shared, name: &'static str, screen: &'static str, size: Size) {
        self.save_aux(bag, Origin::Slab, name, sized(size), move |app, ck, b| {
            let ((w, h), _) = size.target(b.area.0, b.area.1);
            let Some(p) = read(&b.out, name) else {
                ck.check(
                    format!("{name}: the file can be read ({})", app.notice),
                    false,
                );
                return;
            };
            ck.check(
                format!("{name}: size"),
                (p.w, p.h) == (w as usize, h as usize) && p.lit() > 0.02,
            );
            if size != Size::Screen
                && let Some(s) = read(&b.out, screen)
            {
                let (d, e0, e1) = (p.differs(&s), s.edges(), p.edges());
                ck.notes.push(format!(
                    "{name}: difference {d:.2}, hard transitions {e0} → {e1}"
                ));
                ck.check(
                    format!("{name}: view and framing are the same as on screen"),
                    d < 6.0,
                );
            }
        });
    }
}

pub(super) fn shot_slab(app: &mut App, ck: &mut Ck, name: &str) {
    let (Some(dir), Some(w)) = (ck.shots.clone(), app.slab.window.as_mut()) else {
        return;
    };
    let ok = w.capture().is_ok_and(|(w, h, rgba)| {
        let _ = std::fs::create_dir_all(&dir);
        let bytes = crate::smoke::png(w, h, &rgba);
        std::fs::write(dir.join(format!("{name}.png")), bytes).is_ok()
    });
    ck.check(format!("image written {name}"), ok);
}

/// Pixels of the image area of the 3D / MIP window (the panel excluded).
pub(super) fn picture(app: &mut App) -> Vec<u8> {
    let Some(w) = app.slab.window.as_mut() else {
        return Vec::new();
    };
    let area = w.physical_image_area();
    let Ok((width, _, rgba)) = w.capture() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for y in area.y0 as usize..area.y1 as usize {
        let row = y * width as usize;
        out.extend_from_slice(&rgba[(row + area.x0 as usize) * 4..(row + area.x1 as usize) * 4]);
    }
    out
}
