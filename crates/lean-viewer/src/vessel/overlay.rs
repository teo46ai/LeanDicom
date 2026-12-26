//! Marks over the pictures. The same functions draw them on screen and into a saved picture.

use egui::{Align2, Color32, FontId, Painter, Pos2, Shape, Stroke, pos2, vec2};
use lean_geometry::Vec3;
use lean_mpr::labels;
use lean_mpr::view::Rect;
use lean_volume::vessel::measure::Point;

use super::VesselWindow;
use super::compare::fixed;
use super::state::{Drag, Lumen, Page, Standing, State, Value};
use super::views::{Plane, V};
use crate::slab::paint::{identity_plates, plate, title_at};

pub const SUGGESTED: Color32 = Color32::from_rgb(255, 196, 64);
pub const APPROVED: Color32 = Color32::from_rgb(96, 222, 154);
pub const HAND: Color32 = Color32::from_rgb(128, 196, 255);
pub const HERE: Color32 = Color32::from_rgb(255, 120, 110);
pub const ESTIMATED: Color32 = Color32::from_rgb(230, 150, 255);
const SHADE: Color32 = Color32::from_black_alpha(170);
/// How far from a slice the vessel is still drawn, dotted.
pub const NEAR_MM: f64 = 10.0;

pub fn colour(s: Standing) -> Color32 {
    match s {
        Standing::Suggested => SUGGESTED,
        Standing::Edited => HAND,
        Standing::Approved => APPROVED,
        Standing::Estimated => ESTIMATED,
        Standing::None => HERE,
    }
}

pub fn area(r: Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        pos2(r.x0 as f32, r.y0 as f32),
        pos2(r.x1 as f32, r.y1 as f32),
    )
}
fn dot(p: (f64, f64)) -> Pos2 {
    pos2(p.0 as f32, p.1 as f32)
}

fn text(p: &Painter, at: Pos2, anchor: Align2, t: &str, size: f32, colour: Color32) {
    let font = FontId::proportional(size);
    p.text(at + vec2(1.0, 1.0), anchor, t, font.clone(), SHADE);
    p.text(at, anchor, t, font, colour);
}

fn line(p: &Painter, points: Vec<Pos2>, width: f32, colour: Color32) {
    p.add(Shape::line(points.clone(), Stroke::new(width + 2.0, SHADE)));
    p.add(Shape::line(points, Stroke::new(width, colour)));
}

/// Unverified ways are dashed as well as colored.
fn way(p: &Painter, points: Vec<Pos2>, solid: bool, width: f32, colour: Color32) {
    if solid || points.len() < 2 {
        return line(p, points, width, colour);
    }
    p.add(Shape::line(points.clone(), Stroke::new(width + 2.0, SHADE)));
    p.extend(Shape::dashed_line(
        &points,
        Stroke::new(width, colour),
        6.0,
        4.0,
    ));
}

/// What a saved picture may hold; on screen everything.
#[derive(Clone, Copy)]
pub struct Layers {
    pub marks: bool,
    pub measures: bool,
    pub letters: bool,
    pub texts: bool,
}

pub fn layers(w: &VesselWindow) -> Layers {
    w.save.layers.as_ref().map_or(
        Layers {
            marks: true,
            measures: true,
            letters: true,
            texts: true,
        },
        |(l, _)| Layers {
            marks: l.guides,
            measures: l.measures,
            letters: l.orientation,
            texts: l.texts,
        },
    )
}

fn letters(p: &Painter, r: egui::Rect, u: Vec3, v: Vec3) {
    let [left, right, top, bottom] = labels::edge_labels(u, v);
    let size = 14.0;
    let c = Color32::WHITE;
    text(
        p,
        r.left_center() + vec2(6.0, 0.0),
        Align2::LEFT_CENTER,
        &left,
        size,
        c,
    );
    text(
        p,
        r.right_center() - vec2(6.0, 0.0),
        Align2::RIGHT_CENTER,
        &right,
        size,
        c,
    );
    // In a small view the title reaches the middle: the letter stands below it.
    let down = if r.width() < 260.0 { 30.0 } else { 6.0 };
    text(
        p,
        r.center_top() + vec2(0.0, down),
        Align2::CENTER_TOP,
        &top,
        size,
        c,
    );
    text(
        p,
        r.center_bottom() - vec2(0.0, 6.0),
        Align2::CENTER_BOTTOM,
        &bottom,
        size,
        c,
    );
}

/// A bar of a round length in the lower right corner.
fn scale_bar(p: &Painter, r: egui::Rect, mm: f64) {
    let room = f64::from(r.width()) * 0.3 * mm;
    let Some(size) = [100.0, 50.0, 20.0, 10.0, 5.0, 2.0, 1.0]
        .into_iter()
        .find(|s| *s <= room)
    else {
        return;
    };
    let w = (size / mm) as f32;
    let b = r.right_bottom() - vec2(12.0, 12.0);
    let a = b - vec2(w, 0.0);
    let up = vec2(0.0, 5.0);
    line(p, vec![a - up, a, b, b - up], 1.5, Color32::WHITE);
    text(
        p,
        pos2((a.x + b.x) / 2.0, a.y - 4.0),
        Align2::CENTER_BOTTOM,
        &format!("{size} mm"),
        12.0,
        Color32::WHITE,
    );
}

/// `seen`: the marks already drawn here; two at one place get their names under each other.
fn guide_mark(
    p: &Painter,
    seen: &mut Vec<Pos2>,
    at: Pos2,
    name: &str,
    far: bool,
    on: bool,
    c: Color32,
) {
    let under = seen.iter().filter(|q| q.distance(at) < 14.0).count() as f32;
    seen.push(at);
    let r = if on { 8.0 } else { 6.0 };
    p.circle_stroke(at, r, Stroke::new(4.0, SHADE));
    p.circle_stroke(at, r, Stroke::new(if far { 1.0 } else { 2.0 }, c));
    if !far {
        p.circle_filled(at, 1.6, c);
    }
    let name = if far {
        format!("({name})")
    } else {
        name.into()
    };
    let place = at + vec2(r + 3.0, under * 15.0 - r);
    text(p, place, Align2::LEFT_CENTER, &name, 14.0, c);
}

fn way_colour(s: &State) -> Color32 {
    if s.path().approved {
        APPROVED
    } else {
        SUGGESTED
    }
}

/// The path on a source slice: solid where it passes through the slice, dotted where it lies
/// close to it, nothing beyond.
fn path_on_slice(p: &Painter, s: &State, v: V, plane: &Plane, r: Rect) {
    let c = way_colour(s);
    if let Some(t) = s.track() {
        let half = (s.slice_step(v) * 0.5).max(0.4);
        let frames = t.line.curve.frames();
        let mut run: Vec<Pos2> = Vec::new();
        let mut count = 0;
        for f in frames {
            let d = plane.depth(f.p).abs();
            let at = dot(plane.screen(r, f.p));
            if d <= half {
                run.push(at);
                continue;
            }
            if !run.is_empty() {
                through(p, std::mem::take(&mut run), c);
            }
            if d <= NEAR_MM {
                count += 1;
                if count % 5 == 0 {
                    let fade = 1.0 - 0.7 * (d / NEAR_MM) as f32;
                    p.circle_filled(at, 1.3, c.gamma_multiply(fade));
                }
            }
        }
        if !run.is_empty() {
            through(p, run, c);
        }
    }
    let mut seen = Vec::new();
    for i in 0..s.path().guides.len() {
        let q = s.guide_place(i);
        let d = plane.depth(q).abs();
        if d <= NEAR_MM {
            let far = d > (s.slice_step(v) * 0.75).max(0.6);
            let name = s.path().name(i);
            let at = dot(plane.screen(r, q));
            guide_mark(p, &mut seen, at, &name, far, s.selected == Some(i), c);
        }
    }
    // Where the chain broke.
    if let Some(super::work::Problem::Apart(_, a, b)) = s.problem() {
        for q in [a, b] {
            if plane.depth(*q).abs() <= NEAR_MM {
                let at = dot(plane.screen(r, *q));
                for (dx, dy) in [(5.0, 5.0), (5.0, -5.0)] {
                    line(p, vec![at - vec2(dx, dy), at + vec2(dx, dy)], 2.0, HERE);
                }
            }
        }
    }
}

fn through(p: &Painter, run: Vec<Pos2>, c: Color32) {
    let size = run
        .iter()
        .map(|q| q.distance(run[0]))
        .fold(0.0f32, f32::max);
    if size < 5.0 {
        // The vessel crosses the slice: one point.
        let at = run[run.len() / 2];
        p.circle_filled(at, 5.0, SHADE);
        p.circle_filled(at, 3.4, c);
    } else {
        line(p, run, 2.2, c);
    }
}

fn source(w: &VesselWindow, s: &State, p: &Painter, v: V, r: Rect, l: Layers) {
    let Some(plane) = s.plane(v, r) else { return };
    let rect = area(r);
    if l.marks {
        // The other two planes, short pieces at the edge so that nothing is covered.
        if !s.plan.inspect {
            let at = dot(plane.screen(r, s.cursor));
            let faint = Color32::from_rgba_unmultiplied(150, 190, 230, 110);
            for (a, b) in [
                (pos2(at.x, rect.top()), pos2(at.x, at.y - 34.0)),
                (pos2(at.x, at.y + 34.0), pos2(at.x, rect.bottom())),
                (pos2(rect.left(), at.y), pos2(at.x - 34.0, at.y)),
                (pos2(at.x + 34.0, at.y), pos2(rect.right(), at.y)),
            ] {
                if (b - a).x >= 0.0 && (b - a).y >= 0.0 {
                    p.line_segment([a, b], Stroke::new(1.0, faint));
                }
            }
        }
        path_on_slice(p, s, v, &plane, r);
        if let Some(f) = s.frame().filter(|_| s.plan.inspect) {
            // The plane of the section where it cuts this slice.
            if let Some(d) = plane.normal().cross(f.t).try_normalize() {
                let half = 0.5 * s.field / s.section.zoom.max(1.0);
                let [a, b] = [-1.0, 1.0].map(|k| dot(plane.screen(r, f.p + d * (k * half))));
                line(p, vec![a, b], 1.6, HERE);
            }
            p.circle_stroke(dot(plane.screen(r, f.p)), 5.0, Stroke::new(2.0, HERE));
        }
        if let Some(Drag::Guide {
            index,
            view,
            to,
            moved: true,
            ..
        }) = &w.drag
            && *view == v
        {
            let name = s.path().name(*index);
            guide_mark(
                p,
                &mut Vec::new(),
                dot(plane.screen(r, *to)),
                &name,
                false,
                true,
                HAND,
            );
        }
    }
    if l.letters {
        letters(p, rect, plane.u, plane.v);
    }
    if l.texts {
        scale_bar(p, rect, plane.mm);
    }
}

fn overview(s: &State, p: &Painter, r: Rect, l: Layers) {
    let Some(o) = &s.overview else {
        text(
            p,
            area(r).center(),
            Align2::CENTER_CENTER,
            "Preparing the overview…",
            13.0,
            Color32::WHITE,
        );
        return;
    };
    let c = way_colour(s);
    if l.marks {
        if let Some(t) = s.track() {
            let points: Vec<Pos2> = t
                .line
                .curve
                .frames()
                .iter()
                .step_by(4)
                .map(|f| dot(o.screen(r, f.p)))
                .collect();
            way(p, points, s.path().approved, 1.6, c);
        }
        let mut seen = Vec::new();
        for i in 0..s.path().guides.len() {
            let at = dot(o.screen(r, s.guide_place(i)));
            let on = s.selected == Some(i);
            guide_mark(p, &mut seen, at, &s.path().name(i), false, on, c);
        }
        let at = s
            .frame()
            .map_or(s.cursor, |f| if s.plan.inspect { f.p } else { s.cursor });
        p.circle_stroke(dot(o.screen(r, at)), 4.0, Stroke::new(1.5, HERE));
    }
    if l.letters {
        let unit = |v: Vec3| v.try_normalize().unwrap_or(Vec3::X);
        letters(p, area(r), unit(o.right), unit(o.down));
    }
}

/// Distance between numbers on a scale: at least `room` points apart.
pub fn ticks(mm: f64, room: f64) -> f64 {
    [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0]
        .into_iter()
        .find(|t| t / mm >= room)
        .unwrap_or(500.0)
}

fn straight(s: &State, p: &Painter, v: V, r: Rect, l: Layers) {
    let Some(t) = s.track() else { return };
    let (rect, length) = (area(r), t.line.curve.length());
    let x = |at: f64| s.along.x(r, length, at) as f32;
    let mm = s.along.mm(r, length);
    let mid = rect.center().y;
    let angle = s.angle_of(v).to_radians();
    if l.measures && s.contour && s.path().approved {
        // The edge of every section seen in this direction.
        for side in [1.0, -1.0] {
            let d = [side * angle.cos(), side * angle.sin()];
            for i in 0..t.stations() {
                let at = x(t.line.curve.station_s(i));
                if at < rect.left() || at > rect.right() {
                    continue;
                }
                let edited = s.path().edits.get(&i);
                let reach = match edited {
                    Some(e) => reach(&e.contour, d),
                    None => t
                        .ready(i)
                        .and_then(|f| f.as_ref().ok())
                        .and_then(|f| reach(&f.contour, d)),
                };
                if let Some(e) = reach {
                    let y = mid + (side * e / mm) as f32;
                    let c = if edited.is_some() { HAND } else { SUGGESTED };
                    p.circle_filled(pos2(at, y), 1.1, c);
                }
            }
        }
    }
    if l.marks {
        for (at, name) in [(0.0, "A"), (length, "B")] {
            let at = x(at);
            if rect.x_range().contains(at) {
                line(
                    p,
                    vec![pos2(at, rect.top() + 46.0), pos2(at, rect.bottom() - 18.0)],
                    1.0,
                    Color32::WHITE,
                );
                text(
                    p,
                    pos2(at, rect.top() + 45.0),
                    Align2::CENTER_BOTTOM,
                    name,
                    13.0,
                    Color32::WHITE,
                );
            }
        }
        for d in &t.line.doubts {
            let y = rect.bottom() - 17.0;
            p.line_segment(
                [
                    pos2(x(d.from).max(rect.left()), y),
                    pos2((x(d.to) + 2.0).min(rect.right()), y),
                ],
                Stroke::new(3.0, HERE),
            );
        }
        let at = x(s.s());
        // Broken in the middle: the vessel itself stays free.
        let gap = ((s.field * 0.12 / mm) as f32).clamp(10.0, rect.height() * 0.3);
        for (a, b) in [
            (rect.top() + 24.0, mid - gap),
            (mid + gap, rect.bottom() - 18.0),
        ] {
            line(p, vec![pos2(at, a), pos2(at, b)], 1.6, HERE);
        }
        for (station, name, row) in rows(marks(s), |n| x(s.s_of(n))) {
            let at = x(s.s_of(station));
            if rect.x_range().contains(at) {
                text(
                    p,
                    pos2(at, rect.bottom() - 20.0 - 14.0 * row as f32),
                    Align2::CENTER_BOTTOM,
                    name,
                    12.0,
                    Color32::WHITE,
                );
            }
        }
    }
    if l.texts {
        ruler(p, rect, s, r, length);
    }
    if l.letters
        && let Some(f) = s.frame()
    {
        let down = f.u * angle.cos() + f.v * angle.sin();
        let c = Color32::WHITE;
        let left = rect.left() + 8.0;
        text(
            p,
            pos2(left, mid - 26.0),
            Align2::LEFT_CENTER,
            &labels::direction_label(-down),
            13.0,
            c,
        );
        text(
            p,
            pos2(left, mid + 26.0),
            Align2::LEFT_CENTER,
            &labels::direction_label(down),
            13.0,
            c,
        );
    }
}

/// Reference, seen and the two marks of a length.
pub fn marks(s: &State) -> Vec<(usize, &'static str)> {
    let p = s.path();
    [
        (p.reference, "Ref"),
        (p.seen, "Tgt"),
        // On a section that already has a name the candidate needs none.
        (
            s.candidate()
                .map(|c| c.station)
                .filter(|c| p.seen != Some(*c) && p.reference != Some(*c)),
            "Cand",
        ),
        (p.marks[0], "1"),
        (p.marks[1], "2"),
    ]
    .into_iter()
    .filter_map(|(at, name)| at.map(|at| (at, name)))
    .collect()
}

/// Names of marks that lie close together go one above the other instead of over each other.
pub fn rows(
    mut marks: Vec<(usize, &'static str)>,
    x: impl Fn(usize) -> f32,
) -> Vec<(usize, &'static str, usize)> {
    marks.sort_by_key(|m| m.0);
    let mut out: Vec<(usize, &'static str, usize)> = Vec::new();
    for (station, name) in marks {
        let row = match out.last() {
            Some(l) if (x(station) - x(l.0)).abs() < 44.0 => l.2 + 1,
            _ => 0,
        };
        out.push((station, name, row));
    }
    out
}

pub fn ruler(p: &Painter, rect: egui::Rect, s: &State, r: Rect, length: f64) {
    let step = ticks(s.along.mm(r, length), 46.0);
    let mut at = 0.0;
    while at <= length + 1e-6 {
        let x = s.along.x(r, length, at) as f32;
        if rect.x_range().contains(x) {
            p.line_segment(
                [pos2(x, rect.bottom()), pos2(x, rect.bottom() - 5.0)],
                Stroke::new(1.0, Color32::WHITE),
            );
            let label = if step < 1.0 {
                format!("{at:.1}")
            } else {
                format!("{at:.0}")
            };
            text(
                p,
                pos2(x, rect.bottom() - 5.0),
                Align2::CENTER_BOTTOM,
                &label,
                11.0,
                Color32::WHITE,
            );
        }
        at += step;
    }
}

/// Distance from the middle to the outline in direction `d`.
fn reach(contour: &[Point], d: Point) -> Option<f64> {
    let n = contour.len();
    (0..n)
        .filter_map(|i| {
            let (a, b) = (contour[i], contour[(i + 1) % n]);
            let side = |p: Point| p[0] * d[1] - p[1] * d[0];
            let (x, y) = (side(a), side(b));
            if (x > 0.0) == (y > 0.0) {
                return None;
            }
            let f = x / (x - y);
            let q = [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f];
            let along = q[0] * d[0] + q[1] * d[1];
            (along > 0.0).then_some(along)
        })
        .reduce(f64::max)
}

/// Digits that the voxels of the source can carry.
pub fn mm_text(v: f64) -> String {
    fixed(v, 1)
}
pub fn area_text(v: f64) -> String {
    fixed(v, if v < 20.0 { 1 } else { 0 })
}
pub fn value_text(kind: Value, v: f64) -> String {
    match kind {
        Value::Area => format!("{} mm²", area_text(v)),
        _ => format!("{} mm", mm_text(v)),
    }
}

fn section(w: &VesselWindow, s: &State, p: &Painter, v: V, r: Rect, l: Layers) {
    let rect = area(r);
    let Some(plane) = s.plane(v, r) else {
        text(
            p,
            rect.center(),
            Align2::CENTER_CENTER,
            "Off the path",
            13.0,
            Color32::GRAY,
        );
        return;
    };
    let main = v == V::Section;
    // The frame of the section this view shows: beside the main one it may be another place.
    let shown = s.station_in(v);
    let f = match (shown, s.track()) {
        (Some(n), Some(t)) => Some(t.line.curve.at(t.line.curve.station_s(n))),
        _ => s.frame(),
    };
    let screen =
        |q: Point| -> Pos2 { f.map_or(rect.center(), |f| dot(plane.screen(r, f.point(q)))) };
    if let (false, Some(n), true) = (main, shown, l.measures) {
        // One of the two sections of the comparison, at the same scale as the other.
        let lumen = s.lumen(n);
        if s.contour {
            outline(p, &lumen, &screen, false);
        }
        if let Some([a, b]) = s.path().lines.get(&n) {
            line(p, vec![screen(*a), screen(*b)], 1.4, HAND);
        }
    }
    if main && l.measures {
        let drawn = w.drag.as_ref().and_then(Drag::outline);
        let lumen = s.lumen(s.station);
        let (reach, fine) = w.hand();
        let saving = w.save.layers.is_some();
        // What the picture itself suggested stays in sight under a correction.
        if let (false, true, Some(Ok(auto))) = (
            saving,
            s.contour && s.path().edits.contains_key(&s.station),
            s.track().and_then(|t| t.ready(s.station)),
        ) {
            let mut points: Vec<Pos2> = auto.contour.iter().map(|q| screen(*q)).collect();
            points.extend(points.first().copied());
            p.add(Shape::line(
                points,
                Stroke::new(1.0, SUGGESTED.gamma_multiply(0.45)),
            ));
        }
        if let Some(o) = &drawn {
            let stroke = matches!(w.drag, Some(Drag::Line(_)));
            let old = lumen.contour.as_ref().filter(|_| s.contour);
            let mut points: Vec<Pos2> = if stroke {
                // Equal steps: a fast hand leaves no corners.
                super::draw::tidy(o, (fine * 0.25).clamp(0.05, 0.3))
                    .iter()
                    .map(|q| screen(*q))
                    .collect()
            } else {
                o.iter().map(|q| screen(*q)).collect()
            };
            if !stroke {
                points.extend(points.first().copied());
            }
            if stroke {
                if let Some(old) = old {
                    outline_of(
                        p,
                        old,
                        &screen,
                        1.0,
                        colour(lumen.standing).gamma_multiply(0.5),
                    );
                }
                // What a release now would give: the join, or the old outline with this stretch.
                match super::draw::read(o, old.map(|c| c.as_slice()), reach, fine) {
                    super::draw::Stroke::Loop(c) | super::draw::Stroke::Arc(c) => {
                        let mut all: Vec<Pos2> = c.iter().map(|q| screen(*q)).collect();
                        all.extend(all.first().copied());
                        p.extend(Shape::dashed_line(&all, Stroke::new(1.2, HAND), 3.0, 4.0));
                    }
                    super::draw::Stroke::No(_) => {}
                }
            }
            line(p, points, 1.8, HAND);
        } else if s.contour {
            // Under the pointer the outline answers: it can be taken hold of here.
            let near = !saving
                && s.tool == super::state::Tool::Look
                && w.over_image()
                && w.on_section(r, w.cursor).is_some_and(|q| {
                    lumen.contour.as_ref().is_some_and(|c| {
                        c.iter().any(|a| (a[0] - q[0]).hypot(a[1] - q[1]) <= reach)
                    })
                });
            outline(p, &lumen, &screen, near);
        }
        let ruler = match &w.drag {
            Some(Drag::Ruler(a, b)) => Some([*a, *b]),
            _ => s.path().lines.get(&s.station).copied(),
        };
        if let Some([a, b]) = ruler {
            let (x, y) = (screen(a), screen(b));
            line(p, vec![x, y], 1.6, HAND);
            for q in [x, y] {
                p.circle_filled(q, 3.0, HAND);
            }
            let d = (a[0] - b[0]).hypot(a[1] - b[1]);
            // Beside the end with room for all of it, else under the line.
            let end = if x.x > y.x { x } else { y };
            let at = if rect.right() - end.x > 120.0 {
                end + vec2(8.0, 8.0)
            } else {
                pos2((rect.right() - 120.0).max(rect.left() + 8.0), end.y + 14.0)
            };
            let t = format!("Manual diameter {} mm", mm_text(d));
            plate(p, at, Align2::LEFT_TOP, &t, rect.right() - at.x);
        }
        if s.page == Page::Measure || !l.texts || w.save.layers.is_some() {
            numbers(p, s, &lumen, rect);
        }
        ratio(p, s, rect, saving);
    }
    if main && l.marks {
        let c = screen([0.0; 2]);
        for d in [vec2(4.0, 0.0), vec2(0.0, 4.0)] {
            p.line_segment([c - d, c + d], Stroke::new(1.2, HERE));
        }
    }
    if main && l.letters {
        letters(p, rect, plane.u, plane.v);
    }
    if l.texts && main {
        scale_bar(p, rect, plane.mm);
    }
    if !main && l.texts {
        let off = match (shown, v) {
            (Some(n), V::Before) => format!("Reference · {} mm", fixed(s.s_of(n), 1)),
            (Some(n), _) if s.path().seen == Some(n) && !s.live => {
                format!("Target · {} mm", fixed(s.s_of(n), 1))
            }
            (Some(n), _) => format!("Preview · {} mm", fixed(s.s_of(n), 1)),
            (None, V::Before) => "−5 mm".into(),
            (None, _) => "+5 mm".into(),
        };
        plate(
            p,
            rect.left_top() + vec2(8.0, 8.0),
            Align2::LEFT_TOP,
            &off,
            rect.width() - 16.0,
        );
    }
}

fn outline_of(
    p: &Painter,
    contour: &[Point],
    screen: &dyn Fn(Point) -> Pos2,
    width: f32,
    colour: Color32,
) {
    let mut points: Vec<Pos2> = contour.iter().map(|q| screen(*q)).collect();
    points.extend(points.first().copied());
    p.add(Shape::line(points, Stroke::new(width, colour)));
}

/// Each standing has its own line as well as its own color: a suggestion is dashed, a guess is
/// dotted with ticks across it, what the user shaped or approved is solid.
fn outline(p: &Painter, l: &Lumen, screen: &dyn Fn(Point) -> Pos2, near: bool) {
    let Some(contour) = &l.contour else { return };
    let mut points: Vec<Pos2> = contour.iter().map(|q| screen(*q)).collect();
    points.extend(points.first().copied());
    let c = colour(l.standing);
    let width = if near { 2.6 } else { 1.6 };
    if l.standing == Standing::Estimated {
        p.add(Shape::line(points.clone(), Stroke::new(width + 2.0, SHADE)));
        p.extend(Shape::dashed_line(&points, Stroke::new(width, c), 2.0, 5.0));
        for w in points.windows(2).step_by(6) {
            let d = w[1] - w[0];
            let across = vec2(-d.y, d.x).normalized() * 4.0;
            p.line_segment([w[0] - across, w[0] + across], Stroke::new(1.2, c));
        }
    } else {
        way(
            p,
            points.clone(),
            l.standing != Standing::Suggested,
            width,
            c,
        );
    }
    if near {
        // Places to take hold of.
        for q in points.iter().step_by(8) {
            p.circle_filled(*q, 2.6, c);
        }
    }
}

/// The comparison over the section. A saved picture gets it only when it is fixed and valid;
/// a preview is never written into one.
fn ratio(p: &Painter, s: &State, rect: egui::Rect, saving: bool) {
    let path = s.path();
    if path.reference.is_none() || s.page != Page::Measure && !saving {
        return;
    }
    // A small view gets one short line: the picture is not covered.
    let small = rect.width() < 420.0 || rect.height() < 300.0;
    let mut lines: Vec<String> = Vec::new();
    if path.seen.is_some()
        && let Ok(x) = s.comparison()
    {
        if small {
            let [d, a] = x.short();
            lines.push(format!("Diameter {d} · area {a}"));
        } else {
            lines.extend(x.lines());
        }
    }
    if !saving
        && (path.seen.is_none() || s.live)
        && let Ok((x, open)) = s.preview()
    {
        let head = if open {
            "Preview · contour not confirmed"
        } else {
            "Preview"
        };
        if small {
            let [d, a] = x.short();
            lines.push(format!("{head}: diameter {d} · area {a}"));
        } else {
            let [d, a] = x.lines();
            lines.push(format!("{head}: {d}"));
            lines.push(format!("{head}: {a}"));
        }
    }
    for (i, t) in lines.iter().rev().enumerate() {
        plate(
            p,
            rect.left_bottom() + vec2(8.0, -56.0 - 24.0 * i as f32),
            Align2::LEFT_BOTTOM,
            t,
            rect.width() - 16.0,
        );
    }
}

/// The numbers belong to the outline drawn in the same pass.
fn numbers(p: &Painter, s: &State, l: &Lumen, rect: egui::Rect) {
    let t = match &l.result {
        // A small view keeps the numbers and drops the words.
        Ok(m) if rect.width() < 300.0 => format!(
            "{}: {} mm² · diameter {} mm",
            l.standing.name(),
            area_text(m.area),
            mm_text(m.equivalent)
        ),
        Ok(m) => format!(
            "{}: area {} mm² · equivalent diameter {} mm",
            l.standing.name(),
            area_text(m.area),
            mm_text(m.equivalent)
        ),
        Err(_) if !s.path().approved => return,
        Err(super::doc::Why::Estimated) => "Estimated boundary · no measurement is given".into(),
        Err(_) => Standing::None.name().into(),
    };
    plate(
        p,
        rect.left_bottom() + vec2(8.0, -30.0),
        Align2::LEFT_BOTTOM,
        &t,
        rect.width() - 16.0,
    );
}

fn title(s: &State, v: V) -> String {
    let state = if s.path().approved {
        ""
    } else {
        " · Suggestion"
    };
    match v {
        V::CprA | V::CprB => {
            let slab = match s.slab {
                lean_volume::vessel::sampler::Slab::Thin => String::new(),
                lean_volume::vessel::sampler::Slab::Mean(mm) => format!(" · average {mm:.0} mm"),
                lean_volume::vessel::sampler::Slab::Max(mm) => format!(" · MIP {mm:.0} mm"),
            };
            format!(
                "{} · {:.0}°{slab}{state}",
                v.name(),
                s.angle_of(v).rem_euclid(360.0)
            )
        }
        V::Section => format!("{} · {:.1} mm{state}", v.name(), s.s()),
        V::Overview => format!("{} (MIP)", v.name()),
        // The source follows the section, or is moved on its own while the points are chosen.
        _ if s.plan.inspect => format!("{} · linked to the cross-section", v.name()),
        _ if s.track().is_some() => format!("{} · independent", v.name()),
        _ => v.name().into(),
    }
}

/// Everything over the pictures.
pub fn paint(w: &VesselWindow, s: &State, painter: &Painter) {
    let l = layers(w);
    for &(v, r) in &w.places.views {
        let rect = area(r);
        let p = painter.with_clip_rect(rect);
        match v {
            _ if v.is_source() => source(w, s, &p, v, r, l),
            V::Overview => overview(s, &p, r, l),
            _ if v.is_cpr() => straight(s, &p, v, r, l),
            _ => section(w, s, &p, v, r, l),
        }
        let inner = rect.shrink(8.0);
        if l.texts && !matches!(v, V::Before | V::After) {
            plate(
                &p,
                inner.left_top(),
                Align2::LEFT_TOP,
                &title(s, v),
                inner.width(),
            );
        }
        if w.save.layers.is_some() && w.places.views.first().is_some_and(|f| f.0 == v) {
            let under = title_at(w.save.layers.as_ref(), inner);
            identity_plates(&p, w.save.layers.as_ref(), under, inner.width());
        }
        if w.save.layers.is_none() && w.places.views.len() > 1 && v == s.active {
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0, crate::theme::P.active),
                egui::StrokeKind::Inside,
            );
        }
    }
    if w.save.layers.is_none() {
        hint(w, s, painter);
    }
}

/// A word about fast moving beside the pointer: while Shift is held, while a scan runs, and for
/// a moment after a fast step.
fn hint(w: &VesselWindow, s: &State, p: &Painter) {
    let text = match (&w.drag, &w.flash) {
        (Some(Drag::Scan { .. }), _) => format!("Fast navigation · {} mm", fixed(s.s(), 1)),
        (Some(_), _) => return,
        (None, Some((at, t))) if at.elapsed() < super::FLASH => t.clone(),
        (None, _) if w.modifiers.shift && w.over_image() && s.track().is_some() => {
            format!("Fast navigation ×{} · wheel or drag", s.fast)
        }
        _ => return,
    };
    let r = area(w.image_area);
    let at = pos2(
        (w.cursor.0 as f32 + 16.0).clamp(r.left() + 8.0, (r.right() - 300.0).max(r.left() + 8.0)),
        (w.cursor.1 as f32 + 20.0).clamp(r.top() + 8.0, r.bottom() - 30.0),
    );
    plate(p, at, Align2::LEFT_TOP, &text, 300.0);
}
