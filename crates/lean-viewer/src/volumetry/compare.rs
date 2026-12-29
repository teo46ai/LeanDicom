//! Volumes of the same structure at several examinations. The user says which segments are the same
//! structure; nothing is matched by name, and nothing is laid over each other: the same patient
//! does not mean the same coordinates. A registration would be a source of its own places beside
//! `Exam`; the volumes here do not need one.

use std::collections::BTreeMap;

use lean_geometry::Vec3;
use lean_volumetry::contour;
use lean_volumetry::doc::{Document, Id, Origin, Segment};
use lean_volumetry::export::cell;
use lean_volumetry::grid::{Block, Grid};
use lean_volumetry::image::Image;
use lean_volumetry::measure;

use egui::{Color32, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};

use super::files::Do;
use super::panel::{Act, volume_text};
use crate::theme::{self, M, P};

/// What a volume depends on besides the structure itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exam {
    /// Year, month and day as in DICOM; empty when unknown.
    pub date: String,
    pub modality: String,
    /// Voxel across, down and between the slices, millimeters.
    pub voxel: [f64; 3],
    pub thickness: Option<f64>,
    pub kvp: Option<f64>,
}

impl Exam {
    const DATE: &'static str = "study_date";
    const MODALITY: &'static str = "modality";
    const THICKNESS: &'static str = "slice_thickness_mm";
    const KVP: &'static str = "kvp";

    /// For the notes of a project.
    pub fn note(&self, notes: &mut BTreeMap<String, String>) {
        let mut put = |k: &str, v: String| {
            if !v.is_empty() {
                notes.insert(k.into(), v);
            }
        };
        let text = |v: Option<f64>| v.map_or(String::new(), |v| v.to_string());
        put(Self::DATE, self.date.clone());
        put(Self::MODALITY, self.modality.clone());
        put(Self::THICKNESS, text(self.thickness));
        put(Self::KVP, text(self.kvp));
    }

    pub fn read(notes: &BTreeMap<String, String>, g: &Grid) -> Self {
        let text = |k: &str| notes.get(k).cloned().unwrap_or_default();
        let number = |k: &str| text(k).parse().ok().filter(|v: &f64| v.is_finite());
        Self {
            date: text(Self::DATE),
            modality: text(Self::MODALITY),
            voxel: g.spacing(),
            thickness: number(Self::THICKNESS),
            kvp: number(Self::KVP),
        }
    }

    /// Days since 1970.
    pub fn day(&self) -> Option<i64> {
        let (y, m, d) = crate::info::parse_date(&self.date)?;
        // Howard Hinnant's `days_from_civil`.
        let y = i64::from(y) - i64::from(m <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * ((i64::from(m) + 9) % 12) + 2) / 5 + i64::from(d) - 1;
        Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
    }

    pub fn date_text(&self) -> String {
        match crate::info::parse_date(&self.date) {
            Some((y, m, d)) => format!("{y:04}-{m:02}-{d:02}"),
            None => "Date unknown".into(),
        }
    }

    /// What was different from another examination and may change a volume by itself.
    pub fn differs(&self, o: &Self) -> Vec<&'static str> {
        let far = |a: f64, b: f64, part: f64| (a - b).abs() > part * a.abs().max(b.abs());
        let mut out = Vec::new();
        if self.modality != o.modality {
            out.push("modality");
        }
        if (0..3).any(|a| far(self.voxel[a], o.voxel[a], 0.02)) {
            out.push("voxel size");
        }
        let two = |a: Option<f64>, b: Option<f64>| a.zip(b);
        if two(self.thickness, o.thickness).is_some_and(|(a, b)| far(a, b, 0.02)) {
            out.push("slice thickness");
        }
        if two(self.kvp, o.kvp).is_some_and(|(a, b)| far(a, b, 0.02)) {
            out.push("tube voltage");
        }
        out
    }
}

/// How the slices of a segment came about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    ByHand,
    Calculated,
    Mixed,
}

impl How {
    pub fn of(s: &Segment) -> Self {
        let hand = s.marks.values().any(|m| m.origin == Origin::Manual);
        let other = s.marks.values().any(|m| m.origin != Origin::Manual);
        match (hand, other) {
            (true, true) => Self::Mixed,
            (false, true) => Self::Calculated,
            _ => Self::ByHand,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::ByHand => "by hand",
            Self::Calculated => "calculated",
            Self::Mixed => "calculated and by hand",
        }
    }
}

/// The largest section of a segment with what surrounds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub n: [usize; 2],
    /// Millimeters for a pixel across and down.
    pub mm: [f64; 2],
    /// Without a picture when only the segment is known.
    pub gray: Option<Vec<u8>>,
    /// Outlines in pixels.
    pub lines: Vec<Vec<[f64; 2]>>,
}

impl Section {
    fn of(s: &Segment, g: &Grid, picture: Option<(Image<'_>, (f64, f64))>) -> Option<Self> {
        let counts = s.mask.slice_counts();
        let z = (0..counts.len()).max_by_key(|z| (counts[*z], usize::MAX - *z))?;
        let n = g.n();
        let flat = s.mask.read(contour::slice(n, 2, z));
        let (mut lo, mut hi) = ([usize::MAX; 2], [0; 2]);
        for (i, _) in flat.iter().enumerate().filter(|x| *x.1 != 0) {
            for (a, v) in [i % n[0], i / n[0]].into_iter().enumerate() {
                lo[a] = lo[a].min(v);
                hi[a] = hi[a].max(v);
            }
        }
        if lo[0] > hi[0] {
            return None;
        }
        // Some of the surroundings: a centimeter.
        let mm = [g.step(0).length(), g.step(1).length()];
        for a in 0..2 {
            let more = (10.0 / mm[a]).ceil() as usize;
            lo[a] = lo[a].saturating_sub(more);
            hi[a] = (hi[a] + more).min(n[a] - 1);
        }
        let size = [hi[0] - lo[0] + 1, hi[1] - lo[1] + 1];
        let lines = contour::trace(&flat, [n[0], n[1]])
            .into_iter()
            .map(|l| {
                l.into_iter()
                    .map(|p| [p[0] - lo[0] as f64, p[1] - lo[1] as f64])
                    .collect()
            })
            .collect();
        let gray = picture.map(|(image, (level, width))| {
            let b = Block {
                lo: [lo[0], lo[1], z],
                n: [size[0], size[1], 1],
            };
            let tone = |v: &f32| {
                if v.is_nan() {
                    return 0;
                }
                let t = (f64::from(*v) - level) / width.max(1e-9) + 0.5;
                (t.clamp(0.0, 1.0) * 255.0) as u8
            };
            image.read(b).iter().map(tone).collect()
        });
        Some(Self {
            n: size,
            mm,
            gray,
            lines,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Structure {
    pub id: Id,
    pub name: String,
    pub color: [u8; 3],
    pub mm3: f64,
    pub how: How,
    /// Slices nobody has agreed to.
    pub open: usize,
    pub section: Option<Section>,
}

impl Structure {
    pub fn of(s: &Segment, g: &Grid, picture: Option<(Image<'_>, (f64, f64))>) -> Self {
        Self {
            id: s.id,
            name: s.name.clone(),
            color: s.color,
            mm3: measure::volume_mm3(&s.mask, g),
            how: How::of(s),
            open: s.open(),
            section: Section::of(s, g, picture),
        }
    }
}

/// One examination with its segments.
#[derive(Clone, Debug, PartialEq)]
pub struct Visit {
    /// Which series; the same one is not taken twice.
    pub series: String,
    pub label: String,
    pub exam: Exam,
    pub structures: Vec<Structure>,
    /// Nothing proves that it is the same patient.
    pub doubtful: bool,
}

impl Visit {
    pub fn of(
        doc: &Document,
        g: &Grid,
        picture: Option<(Image<'_>, (f64, f64))>,
        (series, label, exam): (String, String, Exam),
        doubtful: bool,
    ) -> Self {
        let filled = doc.segments.iter().filter(|s| !s.mask.is_empty());
        Self {
            series,
            label,
            exam,
            structures: filled.map(|s| Structure::of(s, g, picture)).collect(),
            doubtful,
        }
    }
}

/// The other examinations of a window and which of their segments the user matched.
#[derive(Clone, Default)]
pub struct Follow {
    pub visits: Vec<Visit>,
    /// Of a segment here: for a series the segment there.
    pairs: BTreeMap<(Id, String), Id>,
}

/// A volume at a date.
#[derive(Clone, Debug)]
pub struct Point<'a> {
    pub visit: &'a Visit,
    pub structure: &'a Structure,
    /// The examination that is open.
    pub here: bool,
    /// Against the point before and against the first one.
    pub before: Option<Change>,
    pub first: Option<Change>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub mm3: f64,
    /// `None`: nothing was there, a percentage would mean nothing.
    pub percent: Option<f64>,
}

impl Change {
    pub fn between(from: f64, to: f64) -> Self {
        Self {
            mm3: to - from,
            percent: (from > 0.0).then(|| (to - from) / from * 100.0),
        }
    }
}

impl Follow {
    pub fn add(&mut self, v: Visit) {
        self.visits.retain(|x| x.series != v.series);
        self.visits.push(v);
        self.visits.sort_by_key(order);
    }

    pub fn remove(&mut self, series: &str) {
        self.visits.retain(|v| v.series != series);
        self.pairs.retain(|k, _| k.1 != series);
    }

    pub fn pair(&mut self, here: Id, series: &str, there: Option<Id>) {
        let key = (here, series.to_owned());
        match there {
            Some(t) => self.pairs.insert(key, t),
            None => self.pairs.remove(&key),
        };
    }

    pub fn paired<'a>(&self, here: Id, v: &'a Visit) -> Option<&'a Structure> {
        let id = self.pairs.get(&(here, v.series.clone()))?;
        v.structures.iter().find(|s| s.id == *id)
    }

    /// The matched volumes in the order of their dates; unknown dates come last and have no
    /// change, because nobody knows from what to what.
    pub fn course<'a>(&'a self, here: &'a Visit, id: Id) -> Vec<Point<'a>> {
        let mut all: Vec<Point<'a>> = (self.visits.iter())
            .filter_map(|v| Some(point(v, self.paired(id, v)?, false)))
            .collect();
        all.extend((here.structures.iter().find(|s| s.id == id)).map(|s| point(here, s, true)));
        all.sort_by_key(|p| order(p.visit));
        let known = all.iter().filter(|p| p.visit.exam.day().is_some()).count();
        for i in 1..known {
            let to = all[i].structure.mm3;
            all[i].before = Some(Change::between(all[i - 1].structure.mm3, to));
            all[i].first = Some(Change::between(all[0].structure.mm3, to));
        }
        all
    }
}

fn point<'a>(visit: &'a Visit, structure: &'a Structure, here: bool) -> Point<'a> {
    Point {
        visit,
        structure,
        here,
        before: None,
        first: None,
    }
}

fn order(v: &Visit) -> (bool, Option<i64>) {
    let day = v.exam.day();
    (day.is_none(), day)
}

/// What the user must know before trusting a change.
pub fn doubts(course: &[Point<'_>]) -> Vec<String> {
    let mut out = Vec::new();
    let Some(first) = course.first() else {
        return out;
    };
    let mut what: Vec<&str> = (course.iter())
        .flat_map(|p| p.visit.exam.differs(&first.visit.exam))
        .collect();
    what.sort_unstable();
    what.dedup();
    if !what.is_empty() {
        out.push(format!(
            "The examinations differ in {}. That alone can change a measured volume.",
            what.join(", ")
        ));
    }
    if course
        .iter()
        .any(|p| p.structure.how != first.structure.how)
    {
        out.push(
            "The segments were made in different ways; part of the change may come from that."
                .into(),
        );
    }
    let open: usize = course.iter().map(|p| p.structure.open).sum();
    if open > 0 {
        out.push(format!("{open} slices were calculated and not accepted."));
    }
    if course.iter().any(|p| p.visit.doubtful) {
        out.push(
            "A project file does not say whose images it belongs to. Check that it is the same \
             patient."
                .into(),
        );
    }
    if course.iter().any(|p| p.visit.exam.day().is_none()) {
        out.push("Without a date there is no change to calculate.".into());
    }
    out
}

pub fn csv(course: &[Point<'_>]) -> String {
    use std::fmt::Write;
    let mut out = String::from(
        "Examination date,Segment,Volume (mL),Change since previous (mL),Change since previous \
         (%),Change since first (mL),Change since first (%),Modality,Voxel X (mm),Voxel Y (mm),\
         Voxel Z (mm),Slice thickness (mm),Tube voltage (kVp),Made,Slices not accepted\r\n",
    );
    for p in course {
        let ml = |c: Option<Change>| c.map_or(String::new(), |c| format!("{:.4}", c.mm3 / 1000.0));
        let part = |c: Option<Change>| {
            c.and_then(|c| c.percent)
                .map_or(String::new(), |v| format!("{v:.2}"))
        };
        let opt = |v: Option<f64>| v.map_or(String::new(), |v| v.to_string());
        let (s, e) = (p.structure, &p.visit.exam);
        let date = if e.day().is_some() {
            e.date_text()
        } else {
            String::new()
        };
        let _ = write!(
            out,
            "{date},{},{:.4},{},{},{},{},{},{:.4},{:.4},{:.4},{},{},{},{}\r\n",
            cell(&s.name),
            s.mm3 / 1000.0,
            ml(p.before),
            part(p.before),
            ml(p.first),
            part(p.first),
            cell(&e.modality),
            e.voxel[0],
            e.voxel[1],
            e.voxel[2],
            opt(e.thickness),
            opt(e.kvp),
            s.how.name(),
            s.open,
        );
    }
    out
}

/// The grid of a project whose images are not open: enough for volumes.
pub fn grid_of(key: &lean_volumetry::project::Key) -> Option<Grid> {
    let v = |a: [f64; 3]| Vec3::new(a[0], a[1], a[2]);
    let (x, y) = (v(key.x), v(key.y));
    let across = x.cross(y);
    let normal = across * (1.0 / across.length());
    let first = v(*key.at.first()?);
    let mut heights: Vec<f64> = (key.at.iter())
        .map(|a| (v(*a) - first).dot(normal))
        .collect();
    let mut normal = normal;
    if heights.last().is_some_and(|h| *h < 0.0) {
        normal = normal * -1.0;
        heights.iter_mut().for_each(|h| *h = -*h);
    }
    let grows = heights.windows(2).all(|w| w[1] > w[0]);
    let n = [key.n[0], key.n[1], key.at.len()];
    (grows && heights.len() > 1 && normal.length().is_finite())
        .then(|| Grid::uneven(n, first, x, y, normal, heights))
}

// --- the dialog ---

fn signed(mm3: f64) -> String {
    let sign = if mm3 > 0.0 {
        "+"
    } else if mm3 < 0.0 {
        "−"
    } else {
        ""
    };
    format!("{sign}{}", volume_text(mm3.abs()))
}

fn percent(c: Change) -> String {
    match c.percent {
        Some(v) if v < 0.0 => format!("−{:.1} %", -v),
        Some(v) => format!("+{v:.1} %"),
        None => "from 0".into(),
    }
}

fn ink(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn text(ui: &mut Ui, t: &str, color: Color32) -> egui::Response {
    ui.label(RichText::new(t).size(M.font_label).color(color))
}

pub(super) fn page(f: &Follow, here: &Visit, active: Option<Id>, ui: &mut Ui, acts: &mut Vec<Act>) {
    theme::dialog_title(ui, "Compare over Time");
    let now = here.structures.iter().find(|s| Some(s.id) == active);
    ui.horizontal(|ui| {
        text(ui, "Segment", P.text_secondary);
        egui::ComboBox::from_id_salt("follow-segment")
            .selected_text(now.map_or("choose one", |s| s.name.as_str()))
            .width(220.0)
            .show_ui(ui, |ui| {
                for s in &here.structures {
                    if ui.selectable_label(Some(s.id) == active, &s.name).clicked() {
                        acts.push(Act::Select(s.id));
                    }
                }
            });
        text(
            ui,
            &format!("in {} ({})", here.label, here.exam.date_text()),
            P.muted,
        );
    });
    if f.visits.is_empty() {
        text(
            ui,
            "No other examination yet. Segment another examination of this patient in this window, \
             or add a project that was saved from one.",
            P.text_secondary,
        );
    } else {
        text(
            ui,
            "Choose in every examination the segment that is the same structure.",
            P.text_secondary,
        );
    }
    let most = (ui.ctx().content_rect().height() - 250.0).max(160.0);
    egui::ScrollArea::vertical()
        .max_height(most)
        .min_scrolled_height(most)
        .show(ui, |ui| {
            let Some(now) = now else { return };
            egui::Grid::new("follow-table")
                .num_columns(5)
                .spacing(vec2(14.0, 5.0))
                .show(ui, |ui| {
                    for t in ["Date", "Segment", "Volume", "Change", ""] {
                        text(ui, t, P.muted);
                    }
                    ui.end_row();
                    let course = f.course(here, now.id);
                    let row = |ui: &mut Ui, v: &Visit| {
                        let p = course.iter().find(|p| p.visit.series == v.series);
                        let volume = p.map_or(String::new(), |p| volume_text(p.structure.mm3));
                        text(ui, &volume, P.text);
                        let change = p
                            .and_then(|p| p.before)
                            .map(|c| format!("{}  ({})", signed(c.mm3), percent(c)));
                        text(ui, change.as_deref().unwrap_or("–"), P.text)
                            .on_hover_text("Since the examination before");
                    };
                    let mut all: Vec<&Visit> = f.visits.iter().chain([here]).collect();
                    all.sort_by_key(|v| order(v));
                    for v in all {
                        text(ui, &v.exam.date_text(), P.text).on_hover_text(&v.label);
                        if v.series == here.series {
                            text(ui, &now.name, P.text);
                            row(ui, v);
                            ui.end_row();
                            continue;
                        }
                        let there = f.paired(now.id, v);
                        egui::ComboBox::from_id_salt(("follow", &v.series))
                            .selected_text(there.map_or("not matched", |s| s.name.as_str()))
                            .width(170.0)
                            .show_ui(ui, |ui| {
                                let pair = |id| Act::Pair(now.id, v.series.clone(), id);
                                if ui
                                    .selectable_label(there.is_none(), "not matched")
                                    .clicked()
                                {
                                    acts.push(pair(None));
                                }
                                for s in &v.structures {
                                    let on = there.is_some_and(|t| t.id == s.id);
                                    if ui.selectable_label(on, &s.name).clicked() {
                                        acts.push(pair(Some(s.id)));
                                    }
                                }
                            });
                        row(ui, v);
                        if ui
                            .small_button("Remove")
                            .on_hover_text("Leave this examination out")
                            .clicked()
                        {
                            acts.push(Act::Unvisit(v.series.clone()));
                        }
                        ui.end_row();
                    }
                });
            let course = f.course(here, now.id);
            if course.len() < 2 {
                return;
            }
            if course.len() > 2
                && let Some(c) = course.iter().rev().find_map(|p| p.first)
            {
                text(
                    ui,
                    &format!(
                        "Since the first examination: {}  ({})",
                        signed(c.mm3),
                        percent(c)
                    ),
                    P.text,
                );
            }
            chart(&course, ui);
            sections(&course, ui);
            for d in doubts(&course) {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("! {d}"))
                            .size(M.font_label)
                            .color(P.warning),
                    )
                    .wrap(),
                );
            }
        });
    let ready = now.is_some_and(|s| f.course(here, s.id).len() > 1);
    theme::dialog_footer(ui, |ui| {
        super::files::button(ui, "Close", true, Do::Cancel, acts);
        ui.add_enabled_ui(ready, |ui| {
            super::files::button(ui, "Export Table…", false, Do::ExportCourse, acts);
        });
        super::files::button(ui, "Add Project…", false, Do::AddVisit, acts);
    });
}

/// Volumes over real time, from zero on: a bend is as large as it is.
fn chart(course: &[Point<'_>], ui: &mut Ui) {
    let dated: Vec<(i64, &Point<'_>)> = course
        .iter()
        .filter_map(|p| Some((p.visit.exam.day()?, p)))
        .collect();
    if dated.len() < 2 {
        return;
    }
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 116.0), Sense::hover());
    let paint = ui.painter();
    paint.rect_filled(r, M.radius_sm, P.bg);
    let area = egui::Rect::from_min_max(r.min + vec2(48.0, 24.0), r.max - vec2(48.0, 24.0));
    let most = dated.iter().map(|d| d.1.structure.mm3).fold(1e-9, f64::max);
    let (from, to) = (dated[0].0, dated[dated.len() - 1].0);
    let at = |day: i64, mm3: f64| {
        let x = (day - from) as f32 / (to - from).max(1) as f32;
        pos2(
            egui::lerp(area.left()..=area.right(), x),
            egui::lerp(area.bottom()..=area.top(), (mm3 / most) as f32),
        )
    };
    paint.hline(area.x_range(), area.bottom(), Stroke::new(1.0, P.border));
    let color = ink(course
        .iter()
        .find(|p| p.here)
        .map_or([200; 3], |p| p.structure.color));
    let points: Vec<egui::Pos2> = dated.iter().map(|(d, p)| at(*d, p.structure.mm3)).collect();
    paint.line(points.clone(), Stroke::new(2.0, color));
    let font = egui::FontId::proportional(M.font_small);
    let mut last = f32::MIN;
    for ((_, p), q) in dated.iter().zip(points) {
        paint.circle_filled(q, 4.0, color);
        // Examinations close to each other: the labels would cover each other.
        if q.x - last < 74.0 {
            continue;
        }
        last = q.x;
        let mid = egui::Align2::CENTER_BOTTOM;
        paint.text(
            q - vec2(0.0, 7.0),
            mid,
            volume_text(p.structure.mm3),
            font.clone(),
            P.text,
        );
        let low = pos2(q.x, area.bottom() + 4.0);
        paint.text(
            low,
            egui::Align2::CENTER_TOP,
            p.visit.exam.date_text(),
            font.clone(),
            P.muted,
        );
    }
}

/// The largest section of every examination, side by side at the same scale.
fn sections(course: &[Point<'_>], ui: &mut Ui) {
    let all: Vec<(&Point<'_>, &Section)> = course
        .iter()
        .filter_map(|p| Some((p, p.structure.section.as_ref()?)))
        .collect();
    if all.is_empty() {
        return;
    }
    let side = ((ui.available_width() + 8.0) / all.len() as f32 - 8.0).clamp(90.0, 150.0);
    let reach = |s: &Section| (s.n[0] as f64 * s.mm[0]).max(s.n[1] as f64 * s.mm[1]);
    let scale = f64::from(side) / all.iter().map(|x| reach(x.1)).fold(1.0, f64::max);
    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal(|ui| {
            for (p, s) in &all {
                ui.vertical(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                    let paint = ui.painter().with_clip_rect(r);
                    paint.rect_filled(r, 0.0, Color32::BLACK);
                    let size = vec2(
                        (s.n[0] as f64 * s.mm[0] * scale) as f32,
                        (s.n[1] as f64 * s.mm[1] * scale) as f32,
                    );
                    let place = egui::Rect::from_center_size(r.center(), size);
                    if let Some(t) = texture(ui.ctx(), &p.visit.series, p.structure, s) {
                        let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        paint.image(t.id(), place, uv, Color32::WHITE);
                    }
                    let to = |q: &[f64; 2]| {
                        place.min
                            + vec2(
                                ((q[0] + 0.5) * s.mm[0] * scale) as f32,
                                ((q[1] + 0.5) * s.mm[1] * scale) as f32,
                            )
                    };
                    for l in &s.lines {
                        let l: Vec<egui::Pos2> = l.iter().map(to).collect();
                        paint.add(egui::Shape::closed_line(
                            l,
                            Stroke::new(1.5, ink(p.structure.color)),
                        ));
                    }
                    text(ui, &p.visit.exam.date_text(), P.muted);
                });
            }
        });
    });
    text(
        ui,
        "The largest section of each examination, at the same scale. They are not aligned to each other.",
        P.muted,
    );
}

fn texture(
    ctx: &egui::Context,
    series: &str,
    s: &Structure,
    x: &Section,
) -> Option<egui::TextureHandle> {
    let gray = x.gray.as_ref()?;
    let id = egui::Id::unique(("follow-section", series, s.id, s.mm3.to_bits(), x.n));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t);
    }
    let image = egui::ColorImage::from_gray(x.n, gray);
    let t = ctx.load_texture("follow-section", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(series: &str, date: &str, volumes: &[(Id, f64)]) -> Visit {
        Visit {
            series: series.into(),
            label: series.into(),
            exam: Exam {
                date: date.into(),
                modality: "CT".into(),
                voxel: [0.7, 0.7, 2.0],
                thickness: Some(2.0),
                kvp: Some(120.0),
            },
            structures: volumes
                .iter()
                .map(|(id, mm3)| Structure {
                    id: *id,
                    name: format!("=s{id}"),
                    color: [1, 2, 3],
                    mm3: *mm3,
                    how: How::ByHand,
                    open: 0,
                    section: None,
                })
                .collect(),
            doubtful: false,
        }
    }

    #[test]
    fn changes_follow_the_dates_and_only_what_was_matched() {
        let mut f = Follow::default();
        let here = visit("now", "20250915", &[(1, 56_400.0), (2, 5.0)]);
        f.add(visit("mid", "20250601", &[(4, 0.0), (7, 50_000.0)]));
        f.add(visit("old", "20250310", &[(1, 42_800.0)]));
        assert_eq!(f.course(&here, 1).len(), 1, "nothing is matched by itself");
        f.pair(1, "old", Some(1));
        let c = f.course(&here, 1);
        let change = c[1].before.unwrap();
        assert!((change.mm3 - 13_600.0).abs() < 1e-9);
        assert!((change.percent.unwrap() - 31.775_700_93).abs() < 1e-6);
        f.pair(1, "mid", Some(4));
        let c = f.course(&here, 1);
        let days: Vec<_> = c.iter().map(|p| p.visit.exam.date_text()).collect();
        assert_eq!(days, ["2025-03-10", "2025-06-01", "2025-09-15"]);
        assert_eq!(c[1].before.unwrap().percent, Some(-100.0));
        assert_eq!(
            c[2].before.unwrap().percent,
            None,
            "from nothing there is no percentage"
        );
        assert!(c[2].first.unwrap().percent.unwrap() > 31.0);
        assert!(doubts(&c).is_empty());
        let text = csv(&c);
        assert!(text.contains("2025-09-15,'=s1,56.4000,56.4000,,13.6000,31.78,CT"));
        assert_eq!(text.lines().count(), 4);
        f.remove("mid");
        assert_eq!(f.course(&here, 1).len(), 2);
    }

    #[test]
    fn other_protocols_and_missing_dates_are_named() {
        let mut f = Follow::default();
        let here = visit("now", "20250915", &[(1, 10.0)]);
        let mut old = visit("old", "", &[(1, 8.0)]);
        old.exam.voxel[2] = 5.0;
        old.exam.kvp = Some(80.0);
        old.structures[0].how = How::Calculated;
        old.structures[0].open = 3;
        old.doubtful = true;
        f.add(old);
        f.pair(1, "old", Some(1));
        let c = f.course(&here, 1);
        assert!(c.iter().all(|p| p.before.is_none()), "no date, no change");
        let d = doubts(&c).join(" ");
        for t in [
            "tube voltage, voxel size",
            "different ways",
            "3 slices",
            "whose",
            "date",
        ] {
            assert!(d.contains(t), "{t}: {d}");
        }
    }

    #[test]
    fn days_are_counted_right() {
        let day = |d: &str| visit("", d, &[]).exam.day().unwrap();
        assert_eq!(day("19700101"), 0);
        assert_eq!(day("20000301") - day("20000228"), 2);
        assert_eq!(day("20250915") - day("20250310"), 189);
        assert_eq!(crate::info::civil_date(day("20250915")), (2025, 9, 15));
    }
}
