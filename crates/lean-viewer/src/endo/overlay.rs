//! Marks over the pictures: where the camera is in the source slices, the route, the stops, the
//! ways at a fork. The same functions draw them on screen and into a saved picture.

use egui::{Align2, Color32, FontId, Painter, Pos2, Shape, Stroke, pos2, vec2};
use lean_geometry::Vec3;
use lean_mpr::labels;
use lean_mpr::view::Rect;

use super::EndoWindow;
use super::state::{Kind, State, Tip, Tool, V};
use super::work::Trouble;
use crate::slab::paint::{identity_plates, plate, title_at};
use crate::vessel::views::Plane;

pub const ROUTE: Color32 = Color32::from_rgb(96, 222, 154);
pub const PROPOSED: Color32 = Color32::from_rgb(255, 196, 64);
pub const CAMERA: Color32 = Color32::from_rgb(255, 120, 110);
pub const WAY: Color32 = Color32::from_rgb(128, 196, 255);
const TROUBLE: Color32 = Color32::from_rgb(255, 90, 90);
const SHADE: Color32 = Color32::from_black_alpha(170);
/// What every picture of this window says about itself.
pub const CAPTION: &str = "Virtual bronchoscopy · CT reconstruction · Experimental";
pub const COLOUR: &str = "Illustrative color · not the real tissue color";
/// Radius of the ring around the pointer while a place is chosen, mm.
const RING: f64 = 3.0;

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
    if points.len() < 2 {
        return;
    }
    p.add(Shape::line(points.clone(), Stroke::new(width + 2.0, SHADE)));
    p.add(Shape::line(points, Stroke::new(width, colour)));
}

fn dashed(p: &Painter, points: &[Pos2], width: f32, colour: Color32) {
    if points.len() < 2 {
        return;
    }
    p.extend(Shape::dashed_line(
        points,
        Stroke::new(width, colour),
        5.0,
        4.0,
    ));
}

/// What a saved picture may hold; on screen everything.
#[derive(Clone, Copy)]
pub struct Layers {
    pub marks: bool,
    pub letters: bool,
    pub texts: bool,
}

pub fn layers(w: &EndoWindow) -> Layers {
    w.save.layers.as_ref().map_or(
        Layers {
            marks: true,
            letters: true,
            texts: true,
        },
        |(l, _)| Layers {
            marks: l.guides,
            letters: l.orientation,
            texts: l.texts,
        },
    )
}

fn letters(p: &Painter, r: egui::Rect, u: Vec3, v: Vec3, size: f32) {
    let [left, right, top, bottom] = labels::edge_labels(u, v);
    let c = Color32::from_white_alpha(220);
    let pad = 6.0;
    text(
        p,
        r.left_center() + vec2(pad, 0.0),
        Align2::LEFT_CENTER,
        &left,
        size,
        c,
    );
    text(
        p,
        r.right_center() - vec2(pad, 0.0),
        Align2::RIGHT_CENTER,
        &right,
        size,
        c,
    );
    text(
        p,
        r.center_top() + vec2(0.0, 30.0),
        Align2::CENTER_TOP,
        &top,
        size,
        c,
    );
    text(
        p,
        r.center_bottom() - vec2(0.0, pad),
        Align2::CENTER_BOTTOM,
        &bottom,
        size,
        c,
    );
}

fn scale_bar(p: &Painter, r: egui::Rect, mm: f64) {
    let room = f64::from(r.width()) * 0.3 * mm;
    let Some(size) = [100.0, 50.0, 20.0, 10.0, 5.0, 2.0, 1.0]
        .into_iter()
        .find(|s| *s <= room)
    else {
        return;
    };
    let w = (size / mm) as f32;
    let b = r.right_bottom() - vec2(10.0, 10.0);
    let a = b - vec2(w, 0.0);
    let up = vec2(0.0, 4.0);
    line(p, vec![a - up, a, b, b - up], 1.5, Color32::WHITE);
    text(
        p,
        pos2((a.x + b.x) / 2.0, a.y - 4.0),
        Align2::CENTER_BOTTOM,
        &format!("{size} mm"),
        11.0,
        Color32::WHITE,
    );
}

fn badge(p: &Painter, at: Pos2, name: &str, c: Color32, filled: bool) {
    p.circle_filled(at, 9.5, SHADE);
    if filled {
        p.circle_filled(at, 8.0, c);
        p.text(
            at,
            Align2::CENTER_CENTER,
            name,
            FontId::proportional(11.0),
            Color32::BLACK,
        );
    } else {
        p.circle_stroke(at, 8.0, Stroke::new(1.5, c));
        p.text(
            at,
            Align2::CENTER_CENTER,
            name,
            FontId::proportional(11.0),
            c,
        );
    }
}

/// How far from the slice a place still counts as lying in it, mm.
fn in_slice(s: &State, v: V) -> f64 {
    (0.6 * s.slice_step(v)).max(0.8)
}

fn route(s: &State, p: &Painter, v: V, r: Rect, plane: &Plane) {
    let Some(path) = &s.path else { return };
    let near = in_slice(s, v);
    let limit = s.limit();
    let n = (path.length() / 0.5).ceil().max(1.0) as usize;
    // Runs of one kind: in the slice or only projected on it, flown or proposed.
    let mut run: Vec<Pos2> = Vec::new();
    let mut kind = (false, false);
    let flush = |run: &mut Vec<Pos2>, kind: (bool, bool)| {
        let c = if kind.1 { PROPOSED } else { ROUTE };
        match kind {
            (true, false) => line(p, std::mem::take(run), 2.0, c),
            (true, true) => {
                p.add(Shape::line(run.clone(), Stroke::new(4.0, SHADE)));
                dashed(p, run, 2.0, c);
                run.clear();
            }
            (false, _) => {
                dashed(p, run, 1.0, c.gamma_multiply(0.55));
                run.clear();
            }
        }
    };
    for k in 0..=n {
        let at = path.length() * k as f64 / n as f64;
        let q = path.curve.at(at).p;
        let now = (plane.depth(q).abs() <= near, at > limit + 1e-6);
        let here = dot(plane.screen(r, q));
        if now != kind && !run.is_empty() {
            run.push(here);
            flush(&mut run, kind);
        }
        kind = now;
        run.push(here);
    }
    flush(&mut run, kind);
}

fn stops(s: &State, p: &Painter, v: V, r: Rect, plane: &Plane) {
    let near = in_slice(s, v);
    let mut guide = 0;
    for stop in &s.doc.stops {
        let at = dot(plane.screen(r, stop.p));
        let on = plane.depth(stop.p).abs() <= near;
        match stop.kind {
            Kind::Auto | Kind::Branch => {
                if on {
                    p.circle_filled(at, 2.5, ROUTE);
                }
                continue;
            }
            Kind::Guide => guide += 1,
            _ => {}
        }
        // Where the user pointed and where the place was put: both stay to be seen.
        if stop.clicked.distance(stop.p) > 0.3 {
            let from = dot(plane.screen(r, stop.clicked));
            p.line_segment([from, at], Stroke::new(1.0, Color32::from_white_alpha(170)));
            p.circle_stroke(from, 3.0, Stroke::new(1.0, Color32::from_white_alpha(200)));
        }
        let (name, c) = match stop.kind {
            Kind::Start => ("A".to_string(), ROUTE),
            Kind::Target => ("B".to_string(), PROPOSED),
            _ => (guide.to_string(), WAY),
        };
        badge(p, at, &name, c, on);
    }
}

fn camera(s: &State, p: &Painter, v: V, r: Rect, plane: &Plane) {
    let Some(pose) = s.pose() else { return };
    let at = dot(plane.screen(r, pose.eye));
    let on = plane.depth(pose.eye).abs() <= in_slice(s, v);
    // The direction as it lies in this plane; short when the camera looks through the slice.
    let flat = vec2(
        pose.forward.dot(plane.u) as f32,
        pose.forward.dot(plane.v) as f32,
    );
    let length = flat.length();
    if length > 0.12 {
        let dir = flat / length;
        let tip = at + dir * (10.0 + 16.0 * length);
        let half = (s.fov.to_radians() / 2.0) as f32;
        let turn = |a: f32| {
            vec2(
                dir.x * a.cos() - dir.y * a.sin(),
                dir.x * a.sin() + dir.y * a.cos(),
            )
        };
        let reach = 34.0 * length;
        let cone = vec![at + turn(-half) * reach, at, at + turn(half) * reach];
        p.add(Shape::line(
            cone,
            Stroke::new(1.0, CAMERA.gamma_multiply(0.6)),
        ));
        line(p, vec![at, tip], 2.0, CAMERA);
        let back = tip - dir * 6.0;
        let side = vec2(-dir.y, dir.x) * 3.5;
        p.add(Shape::convex_polygon(
            vec![tip, back + side, back - side],
            CAMERA,
            Stroke::NONE,
        ));
    }
    p.circle_filled(at, 6.0, SHADE);
    if on {
        p.circle_filled(at, 4.5, CAMERA);
    } else {
        p.circle_stroke(at, 4.5, Stroke::new(1.5, CAMERA));
    }
}

fn ways(s: &State, p: &Painter, r: Rect, plane: &Plane) {
    let Tip::Fork(i) = s.tip else { return };
    let Some(f) = s.doc.forks.get(i) else { return };
    for (k, w) in f.ways.iter().enumerate() {
        let at = dot(plane.screen(r, w.target));
        badge(p, at, &(k + 1).to_string(), WAY, !f.seen[k]);
    }
}

fn trouble(s: &State, p: &Painter, r: Rect, plane: &Plane, texts: bool) {
    let Some(Trouble::Apart(_, at, other)) = &s.trouble else {
        return;
    };
    let a = dot(plane.screen(r, *at));
    let d = vec2(5.0, 5.0);
    let e = vec2(5.0, -5.0);
    for (x, y) in [(a - d, a + d), (a - e, a + e)] {
        p.line_segment([x, y], Stroke::new(4.0, SHADE));
        p.line_segment([x, y], Stroke::new(2.0, TROUBLE));
    }
    p.circle_stroke(dot(plane.screen(r, *other)), 5.0, Stroke::new(1.5, TROUBLE));
    if texts {
        plate(
            p,
            a + vec2(10.0, -10.0),
            Align2::LEFT_BOTTOM,
            "The path could not be verified here",
            220.0,
        );
    }
}

fn source(w: &EndoWindow, s: &State, p: &Painter, v: V, r: Rect, l: Layers) {
    let Some(plane) = s.plane(v, r) else { return };
    let rect = area(r);
    if l.marks {
        route(s, p, v, r, &plane);
        stops(s, p, v, r, &plane);
        ways(s, p, r, &plane);
        trouble(s, p, r, &plane, l.texts);
        camera(s, p, v, r, &plane);
    }
    if l.letters {
        letters(p, rect, plane.u, plane.v, 12.0);
    }
    if l.texts {
        scale_bar(p, rect, plane.mm);
    }
    // The ring of the pointer has a size in the patient: it says how large the lumen is.
    if w.save.layers.is_none() && s.tool != Tool::None && r.contains(w.cursor) && w.drag.is_none() {
        let at = dot(w.cursor);
        let ring = (RING / plane.mm) as f32;
        p.circle_stroke(at, ring, Stroke::new(3.0, SHADE));
        p.circle_stroke(at, ring, Stroke::new(1.2, Color32::WHITE));
        for d in [vec2(1.0, 0.0), vec2(0.0, 1.0)] {
            p.line_segment(
                [at - d * (ring + 5.0), at - d * 2.0],
                Stroke::new(1.0, Color32::WHITE),
            );
            p.line_segment(
                [at + d * 2.0, at + d * (ring + 5.0)],
                Stroke::new(1.0, Color32::WHITE),
            );
        }
        // Towards the middle of the picture: the word stays inside it.
        let left = w.cursor.0 > r.center().0;
        text(
            p,
            at + vec2(if left { -ring - 6.0 } else { ring + 6.0 }, ring + 4.0),
            if left {
                Align2::RIGHT_TOP
            } else {
                Align2::LEFT_TOP
            },
            &format!("ring diameter {} mm", RING * 2.0),
            11.0,
            Color32::WHITE,
        );
    }
}

/// Picture place of a patient point seen by the camera, when it lies in front of it.
fn seen(s: &State, r: Rect, q: Vec3) -> Option<(Pos2, f64)> {
    let pose = s.pose()?;
    let tan = s.look().tan();
    let (x, y, z) = pose.project(q, tan, r.width() / r.height().max(1.0))?;
    let c = r.center();
    Some((
        pos2(
            (c.0 + x * r.width() / 2.0) as f32,
            (c.1 + y * r.height() / 2.0) as f32,
        ),
        z,
    ))
}

/// A place in the picture and, for a mark at its edge, the direction out of it.
pub(super) type Mark = ((f64, f64), Option<(f64, f64)>);

/// Where the mark of a way stands in the inner view: on the way, or at the edge of the picture
/// towards it when the way lies outside what the camera sees (then with the direction to it).
pub(super) fn way_mark(s: &State, r: Rect, target: Vec3) -> Option<Mark> {
    let pose = s.pose()?;
    let tan = s.look().tan();
    let c = r.center();
    let inside = r.adjusted(22.0, 60.0, -22.0, -96.0);
    if let Some((x, y, _)) = pose.project(target, tan, r.width() / r.height().max(1.0)) {
        let q = (c.0 + x * r.width() / 2.0, c.1 + y * r.height() / 2.0);
        if inside.contains(q) {
            return Some((q, None));
        }
    }
    let d = target - pose.eye;
    let (x, y) = (d.dot(pose.right()), -d.dot(pose.up));
    let n = x.hypot(y);
    if n < 1e-9 {
        return None;
    }
    let (x, y) = (x / n, y / n);
    // Along that direction from the middle to the edge of the room for marks.
    let reach = [
        if x > 0.0 {
            (inside.x1 - c.0) / x
        } else {
            f64::MAX
        },
        if x < 0.0 {
            (inside.x0 - c.0) / x
        } else {
            f64::MAX
        },
        if y > 0.0 {
            (inside.y1 - c.1) / y
        } else {
            f64::MAX
        },
        if y < 0.0 {
            (inside.y0 - c.1) / y
        } else {
            f64::MAX
        },
    ]
    .into_iter()
    .fold(f64::MAX, f64::min);
    Some(((c.0 + x * reach, c.1 + y * reach), Some((x, y))))
}

fn inner(w: &EndoWindow, s: &State, p: &Painter, r: Rect, l: Layers) {
    let rect = area(r);
    let saving = w.save.layers.is_some();
    let Some(pose) = s.pose() else {
        if !saving {
            let t = if s.seeking > 0 {
                "Examining the clicked position…"
            } else {
                "Set Start: click inside the trachea in one of the slices on the right"
            };
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                t,
                FontId::proportional(15.0),
                Color32::from_white_alpha(200),
            );
        }
        return;
    };
    if l.marks {
        if s.line
            && let Some(path) = &s.path
        {
            // The route a little ahead: where the flight goes.
            let (from, to) = (s.s + 2.0, (s.s + 60.0).min(path.length()));
            let mut run = Vec::new();
            let n = ((to - from) / 1.0).ceil().max(0.0) as usize;
            for k in 0..=n {
                let at = from + (to - from) * k as f64 / n.max(1) as f64;
                match seen(s, r, path.curve.at(at).p) {
                    Some((q, z)) if z > 1.0 && rect.expand(40.0).contains(q) => run.push(q),
                    _ => {
                        dashed(p, &run, 1.5, ROUTE.gamma_multiply(0.75));
                        run.clear();
                    }
                }
            }
            if n > 0 && !s.back {
                dashed(p, &run, 1.5, ROUTE.gamma_multiply(0.75));
            }
        }
        if let Tip::Fork(i) = s.tip
            && let Some(f) = s.doc.forks.get(i)
        {
            for (k, way) in f.ways.iter().enumerate() {
                if let Some((q, off)) = way_mark(s, r, way.target) {
                    let q = dot(q);
                    if let Some((x, y)) = off {
                        // An arrow out of the picture: the way is beside the camera.
                        let d = vec2(x as f32, y as f32);
                        let side = vec2(-d.y, d.x);
                        p.add(Shape::convex_polygon(
                            vec![
                                q + d * 26.0,
                                q + d * 17.0 + side * 7.0,
                                q + d * 17.0 - side * 7.0,
                            ],
                            WAY,
                            Stroke::new(1.0, SHADE),
                        ));
                    }
                    p.circle_filled(q, 15.0, SHADE);
                    p.circle_stroke(q, 13.0, Stroke::new(2.0, WAY));
                    let name = if f.seen[k] {
                        format!("{} ✓", k + 1)
                    } else {
                        (k + 1).to_string()
                    };
                    p.text(
                        q,
                        Align2::CENTER_CENTER,
                        name,
                        FontId::proportional(14.0),
                        WAY,
                    );
                }
            }
        }
        if let Some(b) = s.doc.stops.last().filter(|b| b.kind == Kind::Target)
            && let Some((q, z)) = seen(s, r, b.p)
            && rect.contains(q)
            && z > 3.0
        {
            badge(p, q, "B", PROPOSED, false);
        }
    }
    if l.letters {
        // Which side of the patient the edges of the picture look at.
        letters(p, rect, pose.right(), -pose.up, 13.0);
    }
    let pad = rect.shrink(8.0);
    if l.texts {
        let at = format!(
            "{:.1} / {:.1} mm · field of view {:.0}°{}",
            s.s,
            s.length(),
            s.fov,
            if s.back { " · backward" } else { "" }
        );
        plate(p, pad.right_bottom(), Align2::RIGHT_BOTTOM, &at, 260.0);
    }
    // These two lines belong to the picture: they stay in a saved one.
    plate(
        p,
        pad.left_bottom(),
        Align2::LEFT_BOTTOM,
        COLOUR,
        pad.width(),
    );
    if let Some(t) = w.inner_preview() {
        plate(
            p,
            pad.left_bottom() - vec2(0.0, 24.0),
            Align2::LEFT_BOTTOM,
            &t,
            pad.width(),
        );
    }
    if saving {
        return;
    }
    let word = match s.tip {
        _ if s.limit() - s.s > 0.6 => None,
        Tip::End => Some("The path could not be verified here · Set a target in a source slice"),
        Tip::Edge => Some("The image ends here"),
        Tip::Fork(_) => Some("Branch point · select a branch (click a marker or press 1, 2, …)"),
        Tip::Target => Some("Target reached"),
        Tip::Proposal => Some("The suggested route is waiting for approval"),
        _ => None,
    };
    if let Some(t) = word {
        plate(
            p,
            pad.center_bottom() - vec2(0.0, 30.0),
            Align2::CENTER_BOTTOM,
            t,
            pad.width(),
        );
    }
}

fn title(s: &State, v: V) -> String {
    match v {
        V::Inner => CAPTION.into(),
        _ if s.follow => format!("{} · with the camera", v.name()),
        _ => format!("{} · free", v.name()),
    }
}

/// Everything over the pictures.
pub fn paint(w: &EndoWindow, s: &State, painter: &Painter) {
    let l = layers(w);
    for &(v, r) in &w.places.views {
        let rect = area(r);
        let p = painter.with_clip_rect(rect);
        match v {
            V::Inner => inner(w, s, &p, r, l),
            _ => source(w, s, &p, v, r, l),
        }
        let pad = rect.shrink(8.0);
        // The inner view always says what it is; the names of the slices are texts.
        if l.texts || v == V::Inner {
            plate(
                &p,
                pad.left_top(),
                Align2::LEFT_TOP,
                &title(s, v),
                pad.width(),
            );
        }
        if w.save.layers.is_some() && w.places.views.first().is_some_and(|f| f.0 == v) {
            let under = title_at(w.save.layers.as_ref(), pad);
            identity_plates(&p, w.save.layers.as_ref(), under, pad.width());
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
}

/// The strip under the pictures: the width of the lumen along the route, the stops, the forks and
/// the camera. Returns the arc length under `x`.
pub fn strip(s: &State, p: &Painter, r: egui::Rect) {
    p.rect_filled(r, 3.0, Color32::from_black_alpha(90));
    let Some(path) = &s.path else {
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            "No route",
            FontId::proportional(12.0),
            crate::theme::P.muted,
        );
        return;
    };
    let length = path.length().max(1e-6);
    let x = |at: f64| r.left() + 6.0 + (at / length) as f32 * (r.width() - 12.0);
    let mid = r.center().y;
    let n = (r.width() / 2.0).max(2.0) as usize;
    let most = (0..=n)
        .map(|k| path.radius(length * k as f64 / n as f64))
        .fold(4.0, f64::max);
    let half = |at: f64| (path.radius(at) / most) as f32 * (r.height() / 2.0 - 3.0);
    let limit = s.limit();
    for k in 0..n {
        let (a, b) = (
            length * k as f64 / n as f64,
            length * (k + 1) as f64 / n as f64,
        );
        let c = if a >= limit - 1e-6 { PROPOSED } else { ROUTE };
        p.add(Shape::convex_polygon(
            vec![
                pos2(x(a), mid - half(a)),
                pos2(x(b), mid - half(b)),
                pos2(x(b), mid + half(b)),
                pos2(x(a), mid + half(a)),
            ],
            c.gamma_multiply(0.35),
            Stroke::NONE,
        ));
    }
    for (stop, at) in s.doc.stops.iter().zip(&s.ends) {
        let c = match stop.kind {
            Kind::Start => ROUTE,
            Kind::Target => PROPOSED,
            Kind::Guide => WAY,
            Kind::Branch => WAY,
            Kind::Auto => continue,
        };
        p.line_segment(
            [pos2(x(*at), r.top() + 2.0), pos2(x(*at), r.bottom() - 2.0)],
            Stroke::new(1.5, c),
        );
    }
    for f in &s.doc.forks {
        if let Some(at) = s.ends.get(f.stop) {
            let q = pos2(x(*at), r.top() + 6.0);
            p.add(Shape::convex_polygon(
                vec![
                    q + vec2(-4.0, -4.0),
                    q + vec2(4.0, -4.0),
                    q + vec2(0.0, 3.0),
                ],
                WAY,
                Stroke::NONE,
            ));
        }
    }
    let at = x(s.s);
    p.line_segment(
        [pos2(at, r.top()), pos2(at, r.bottom())],
        Stroke::new(2.0, CAMERA),
    );
    p.circle_filled(pos2(at, mid), 4.0, CAMERA);
}

/// Arc length under `x` of the strip.
pub fn strip_s(s: &State, r: egui::Rect, x: f32) -> f64 {
    f64::from(((x - r.left() - 6.0) / (r.width() - 12.0).max(1.0)).clamp(0.0, 1.0)) * s.length()
}
