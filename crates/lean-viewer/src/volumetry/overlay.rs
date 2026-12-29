//! What is drawn over the pictures: heads of the views, borders, lines in work, the crosshair and
//! the brush; and the small charts of the panels.

use egui::{Align2, Color32, FontId, Pos2, RichText, Sense, Shape, Stroke, Ui, Vec2};
use lean_mpr::view::Rect;
use lean_volumetry::contour::Point;
use lean_volumetry::doc::Mode;
use lean_volumetry::measure::Values;

use super::VolumetryWindow;
use super::panel::Act;
use super::picture::Picture;
use super::scene;
use super::state::{SEED_COLORS, State, Tool, course};
use super::views::{HEAD, View};
use crate::icons::Icon;
use crate::slab::paint::plate;
use crate::theme::{self, M, P};

pub fn area(r: Rect) -> egui::Rect {
    egui::Rect::from_min_max(pos((r.x0, r.y0)), pos((r.x1, r.y1)))
}

pub fn pos(p: (f64, f64)) -> Pos2 {
    Pos2::new(p.0 as f32, p.1 as f32)
}

/// The colors of the crosshair lines: the same for a view everywhere.
pub fn view_color(v: View) -> Color32 {
    match v {
        View::Axial => Color32::from_rgb(235, 90, 90),
        View::Coronal => Color32::from_rgb(90, 200, 110),
        View::Sagittal => Color32::from_rgb(240, 200, 70),
        View::Solid => Color32::from_rgb(120, 170, 240),
    }
}

/// The picture below the head of a view.
pub fn inside(r: Rect) -> Rect {
    Rect::new(r.x0, r.y0 + HEAD, r.x1, r.y1.max(r.y0 + HEAD + 1.0))
}

pub(super) fn head(s: &State, v: View, r: Rect, ui: &mut Ui, acts: &mut Vec<Act>) {
    let bar = area(Rect::new(r.x0, r.y0, r.x1, r.y0 + HEAD));
    let active = s.active == v;
    ui.painter()
        .rect_filled(bar, 0.0, if active { P.raised } else { P.surface });
    ui.painter().rect_filled(
        egui::Rect::from_min_size(bar.min, Vec2::new(3.0, bar.height())),
        0.0,
        view_color(v),
    );
    let builder = egui::UiBuilder::new()
        .id_salt(("volumetry-head", v.id()))
        .max_rect(bar.shrink2(Vec2::new(6.0, 1.0)))
        .layout(egui::Layout::left_to_right(egui::Align::Center));
    ui.scope_builder(builder, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().interact_size.y = 18.0;
        ui.spacing_mut().button_padding = Vec2::new(4.0, 0.0);
        egui::ComboBox::from_id_salt(("volumetry-view", v.id()))
            .selected_text(RichText::new(v.name()).size(M.font_label))
            .width(76.0)
            .show_ui(ui, |ui| {
                for x in View::ALL {
                    if ui.selectable_label(x == v, x.name()).clicked() && x != v {
                        acts.push(Act::Put(v, x));
                    }
                }
            })
            .response
            .on_hover_text("What this view shows");
        let text = if v == View::Solid {
            let n: usize = s.solids.values().map(|b| b.surface.triangles()).sum();
            if r.width() > 260.0 {
                format!("{n} triangles")
            } else {
                String::new()
            }
        } else {
            let axis = s.plane(v).axis;
            format!("{} / {}", s.cross[axis] + 1, s.source.grid.n()[axis])
        };
        if r.width() > 190.0 {
            ui.label(
                RichText::new(text)
                    .size(M.font_small)
                    .color(P.text_secondary),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let big = s.plan.big == Some(v);
            let single = s.plan.views.len() == 1;
            let size = Vec2::new(26.0, HEAD as f32 - 2.0);
            if !single {
                let icon = if big { Icon::Layout2x2 } else { Icon::Fit };
                let r = theme::button(ui, Some(icon), None, size, theme::State::on(big));
                let tip = if big {
                    "Back to the layout (double click)"
                } else {
                    "Enlarge this view (double click)"
                };
                if r.on_hover_text(tip).clicked() {
                    acts.push(Act::Big(v));
                }
            }
        });
    });
}

/// From cells of a picture to the screen; on even grids with two multiplications.
struct Lay<'a> {
    s: &'a State,
    v: View,
    r: Rect,
    even: Option<[(f64, f64); 3]>,
}

impl<'a> Lay<'a> {
    fn new(s: &'a State, v: View, r: Rect) -> Self {
        let mut out = Self {
            s,
            v,
            r,
            even: None,
        };
        if s.source.grid.is_even() {
            let o = out.cell([0.0, 0.0]);
            let (x, y) = (out.cell([1.0, 0.0]), out.cell([0.0, 1.0]));
            out.even = Some([o, (x.0 - o.0, x.1 - o.1), (y.0 - o.0, y.1 - o.1)]);
        }
        out
    }
    fn cell(&self, c: [f64; 2]) -> (f64, f64) {
        match self.even {
            Some([o, x, y]) => (o.0 + c[0] * x.0 + c[1] * y.0, o.1 + c[0] * x.1 + c[1] * y.1),
            None => {
                let p = self.s.plane(self.v);
                self.s
                    .map(self.v, self.r)
                    .screen(p.mm(&self.s.source.grid, c))
            }
        }
    }
    fn point(&self, p: Point) -> Pos2 {
        pos(self.cell(self.s.plane(self.v).cell(p)))
    }
    fn line(&self, p: &[Point]) -> Vec<Pos2> {
        p.iter().map(|q| self.point(*q)).collect()
    }
}

/// Everything over the gray picture of a slice.
pub(super) fn slice(
    w: &VolumetryWindow,
    s: &State,
    v: View,
    r: Rect,
    pic: Option<&Picture>,
    ui: &Ui,
) {
    let clip = area(r);
    let painter = ui.painter().with_clip_rect(clip);
    let lay = Lay::new(s, v, r);
    for b in pic.iter().flat_map(|p| &p.borders).filter(|b| !b.hidden) {
        let color = Color32::from_rgb(b.color[0], b.color[1], b.color[2]);
        let stroke = Stroke::new(b.width, color);
        for l in &b.lines {
            let mut points: Vec<Pos2> = l.iter().map(|c| pos(lay.cell(*c))).collect();
            if points.iter().all(|p| !clip.expand(2.0).contains(*p)) && points.len() < 200 {
                // Far outside; a very large outline may still pass through the view.
                let bounds = egui::Rect::from_points(&points);
                if !bounds.intersects(clip) {
                    continue;
                }
            }
            if b.dashed && points.len() < 2000 {
                points.extend(points.first().copied());
                painter.extend(Shape::dashed_line(&points, stroke, 5.0, 3.0));
            } else {
                painter.add(Shape::closed_line(points, stroke));
            }
        }
    }
    let saving = w.save.layers.is_some();
    if s.options.guides && !saving {
        guides(s, v, r, &lay, &painter);
    }
    if !saving {
        work(w, s, v, r, &lay, &painter);
    }
    if w.save.layers.as_ref().is_none_or(|(l, _)| l.orientation) {
        let (x, y) = s.plane(v).basis();
        let [left, right, top, bottom] = lean_mpr::labels::edge_labels(x, y);
        let inner = clip.shrink(6.0);
        for (at, align, text) in [
            (inner.left_center(), Align2::LEFT_CENTER, left),
            (inner.right_center(), Align2::RIGHT_CENTER, right),
            (inner.center_top(), Align2::CENTER_TOP, top),
            (inner.center_bottom(), Align2::CENTER_BOTTOM, bottom),
        ] {
            painter.text(
                at + Vec2::splat(1.0),
                align,
                &text,
                FontId::proportional(13.0),
                Color32::BLACK,
            );
            painter.text(
                at,
                align,
                &text,
                FontId::proportional(13.0),
                Color32::from_gray(225),
            );
        }
    }
    ruler(s, v, r, &painter);
}

/// A line of a round length, so sizes can be judged without a number.
fn ruler(s: &State, v: View, r: Rect, painter: &egui::Painter) {
    let scale = s.map(v, r).scale;
    let most = r.height() * 0.4;
    let mm = [200.0, 100.0, 50.0, 20.0, 10.0, 5.0, 2.0, 1.0]
        .into_iter()
        .find(|mm| mm * scale <= most)
        .unwrap_or(1.0);
    let (x, y1) = ((r.x1 - 10.0) as f32, (r.y1 - 26.0) as f32);
    let y0 = y1 - (mm * scale) as f32;
    let stroke = Stroke::new(1.5, Color32::from_gray(210));
    painter.vline(x, y0..=y1, stroke);
    for y in [y0, y1] {
        painter.hline(x - 4.0..=x, y, stroke);
    }
    painter.text(
        Pos2::new(x - 7.0, y1),
        Align2::RIGHT_BOTTOM,
        format!("{mm:.0} mm"),
        FontId::proportional(M.font_small),
        Color32::from_gray(210),
    );
}

fn guides(s: &State, v: View, r: Rect, lay: &Lay<'_>, painter: &egui::Painter) {
    let plane = s.plane(v);
    let at = plane.cell(plane.flat(s.cross.map(|c| c as f64)));
    let c = pos(lay.cell(at));
    for other in View::FLAT.into_iter().filter(|o| *o != v) {
        let axis = s.plane(other).axis;
        // The other plane is seen as a line along the remaining direction.
        let upright = axis == plane.across;
        let far = |t: f64| {
            let mut q = at;
            q[usize::from(upright)] = t;
            pos(lay.cell(q))
        };
        let n = plane.n[usize::from(upright)] as f64;
        let (a, b) = (far(-0.5), far(n - 0.5));
        let color = view_color(other).gamma_multiply(0.75);
        // The crossing itself stays free, so the voxel under it is seen.
        for end in [a, b] {
            let d = end - c;
            if d.length() > 14.0 {
                painter.line_segment([c + d.normalized() * 12.0, end], Stroke::new(1.0, color));
            }
        }
    }
    let _ = r;
}

/// Lines in work, points, seeds and the brush.
fn work(w: &VolumetryWindow, s: &State, v: View, r: Rect, lay: &Lay<'_>, painter: &egui::Painter) {
    let color = s.current().map_or(P.accent, |x| {
        Color32::from_rgb(x.color[0], x.color[1], x.color[2])
    });
    let (axis, at) = (s.plane(v).axis, s.cross[s.plane(v).axis]);
    let dark = Stroke::new(3.5, Color32::from_black_alpha(150));
    if let Some(d) = s
        .draft
        .as_ref()
        .filter(|d| d.axis == axis && d.at == at && d.view == v)
    {
        let figure = matches!(d.tool, Tool::Circle | Tool::Ellipse | Tool::Rectangle);
        let mut points = if figure { Vec::new() } else { d.points.clone() };
        points.extend(
            d.loose
                .iter()
                .skip(usize::from(d.tool == Tool::Wire))
                .copied(),
        );
        if d.tool == Tool::Spline && points.len() > 2 {
            points = lean_volumetry::contour::spline(&points, 0.5);
            points.extend(points.first().copied());
        }
        let line = lay.line(&points);
        for stroke in [dark, Stroke::new(1.8, color)] {
            painter.add(if figure {
                Shape::closed_line(line.clone(), stroke)
            } else {
                Shape::line(line.clone(), stroke)
            });
        }
        if !d.tool.is_dragged_line() && d.tool != Tool::Wire {
            for q in &d.points {
                painter.circle(lay.point(*q), 3.5, color, Stroke::new(1.0, Color32::WHITE));
            }
        }
        if !d.tool.is_dragged_line() {
            // The first point closes the line.
            let near = s.closes(v, r, w.cursor);
            let first = lay.point(d.points[0]);
            painter.circle(
                first,
                if near { 7.0 } else { 4.5 },
                Color32::from_black_alpha(120),
                Stroke::new(2.0, if near { Color32::WHITE } else { color }),
            );
        }
    }
    if s.tool == Tool::Points && s.active == v {
        for (l, line) in s.handles.lines.iter().enumerate() {
            let c = lay.line(&course(line));
            for stroke in [dark, Stroke::new(1.8, color)] {
                painter.add(Shape::closed_line(c.clone(), stroke));
            }
            for (i, q) in line.points.iter().enumerate() {
                let chosen = s.handles.chosen == Some((l, i));
                painter.circle(
                    lay.point(*q),
                    if chosen { 5.0 } else { 3.2 },
                    if chosen { P.accent } else { Color32::WHITE },
                    Stroke::new(1.0, Color32::BLACK),
                );
            }
        }
        if let Some(way) = s.redrawn() {
            painter.add(Shape::line(lay.line(way), Stroke::new(2.0, Color32::WHITE)));
        }
    }
    if s.tool == Tool::Grow {
        for (list, c) in [(&s.plus, SEED_COLORS[0]), (&s.minus, SEED_COLORS[1])] {
            for q in list {
                let p = lay.point(s.plane(v).flat(q.map(|c| c as f64)));
                let near = q[axis] == at;
                let c = Color32::from_rgb(c[0], c[1], c[2]).gamma_multiply(if near {
                    1.0
                } else {
                    0.4
                });
                painter.circle(p, 5.0, c, Stroke::new(1.5, Color32::WHITE));
            }
        }
    }
    if s.tool.is_brush() && w.hovers(v) {
        let radius = (s.radius() * s.map(v, r).scale) as f32;
        let mode = s.mode_now(w.alt());
        let c = match s.tool {
            Tool::Seeds => {
                let c = SEED_COLORS[s.options.seed.min(2)];
                Color32::from_rgb(c[0], c[1], c[2])
            }
            _ => color,
        };
        let at = pos(w.cursor);
        painter.circle_stroke(at, radius, Stroke::new(3.0, Color32::from_black_alpha(130)));
        painter.circle_stroke(at, radius, Stroke::new(1.5, c));
        painter.circle_filled(at, 1.5, c);
        let sign = if mode == Mode::Subtract { "−" } else { "+" };
        let k = radius.max(6.0) * std::f32::consts::FRAC_1_SQRT_2;
        painter.text(
            at + Vec2::new(k + 3.0, -k - 3.0),
            Align2::LEFT_BOTTOM,
            sign,
            FontId::proportional(14.0),
            c,
        );
    }
}

/// Over the 3D picture: the crosshair, and what is missing.
pub(super) fn solid(w: &VolumetryWindow, s: &State, r: Rect, ui: &Ui) {
    let painter = ui.painter().with_clip_rect(area(r));
    let any = s
        .doc()
        .segments
        .iter()
        .any(|x| x.visible && !x.mask.is_empty());
    if let Some(e) = &w.solid_error {
        plate(
            &painter,
            area(r).shrink(8.0).left_top(),
            Align2::LEFT_TOP,
            e,
            (r.width() - 16.0) as f32,
        );
    } else if !any && s.context == super::state::Context::None {
        painter.text(
            area(r).center(),
            Align2::CENTER_CENTER,
            "The segments appear here in 3D",
            FontId::proportional(M.font_base),
            P.muted,
        );
        return;
    }
    if s.options.guides && w.save.layers.is_none() {
        let g = &s.source.grid;
        let n = g.n();
        let scale = w.solid_scale(s, r);
        let c = area(r).center();
        let place = |v: [f64; 3]| {
            let (x, y, _) = scene::project(&s.camera, w.center(), g.world(v));
            c + Vec2::new((x * scale) as f32, (y * scale) as f32)
        };
        let cross = s.cross.map(|c| c as f64);
        for v in View::FLAT {
            let axis = s.plane(v).axis;
            let (mut a, mut b) = (cross, cross);
            (a[axis], b[axis]) = (0.0, n[axis] as f64 - 1.0);
            let color = view_color(v).gamma_multiply(0.45);
            painter.line_segment([place(a), place(b)], Stroke::new(1.0, color));
        }
        painter.circle_stroke(place(cross), 4.0, Stroke::new(1.5, Color32::WHITE));
    }
}

/// The question whether a previewed result is taken, over the lower edge of the views.
pub(super) fn question(s: &State, r: Rect, ui: &Ui, acts: &mut Vec<Act>) {
    let Some(p) = &s.proposal else { return };
    let g = &s.source.grid;
    let volume = |m| super::panel::volume_text(lean_volumetry::measure::volume_mm3(m, g));
    let mut text = format!("{} preview:", p.order.op.name());
    if !p.answer.added.is_empty() {
        text += &format!("  +{}", volume(&p.answer.added));
    }
    if !p.answer.removed.is_empty() {
        text += &format!("  −{}", volume(&p.answer.removed));
    }
    let whole = area(r);
    egui::Area::new(egui::Id::unique("volumetry-question"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(whole.center_bottom() - Vec2::new(0.0, 14.0))
        .constrain_to(whole)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(P.raised)
                .stroke(Stroke::new(1.0, P.accent))
                .corner_radius(M.radius_lg)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_max_width((whole.width() - 40.0).clamp(200.0, 560.0));
                    ui.vertical(|ui| {
                        ui.label(RichText::new(text).size(M.font_base).strong().color(P.text));
                        if !p.answer.note.is_empty() {
                            ui.label(
                                RichText::new(&p.answer.note)
                                    .size(M.font_label)
                                    .color(P.text_secondary),
                            );
                        }
                        if let Some((lo, hi)) = p.answer.range {
                            let u = super::panel::unit(s.kind);
                            ui.label(
                                RichText::new(format!("Accepted values: {lo:.0} … {hi:.0} {u}"))
                                    .size(M.font_label)
                                    .color(P.text_secondary),
                            );
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let r = ui.add(theme::primary("Apply"));
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(super::panel::place_id("Apply"), r.rect.center())
                            });
                            if r.on_hover_text("Take the result into the segment (Enter)")
                                .clicked()
                            {
                                acts.push(Act::Apply);
                            }
                            let r = ui.add(theme::secondary("Cancel"));
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(super::panel::place_id("Cancel"), r.rect.center())
                            });
                            if r.on_hover_text("Leave the segment as it is (Esc)")
                                .clicked()
                            {
                                acts.push(Act::Cancel);
                            }
                        });
                    });
                });
        });
}

// --- small charts ---

fn chart(ui: &mut Ui, height: f32, sense: Sense) -> (egui::Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), sense);
    ui.painter().rect_filled(r, 3.0, P.bg);
    (r, resp)
}

/// Histogram of the volume with the two borders of the range, which can be dragged.
pub fn histogram(ui: &mut Ui, s: &State, range: &mut (f64, f64)) {
    let Some(h) = &s.histogram else { return };
    let (r, resp) = chart(ui, 78.0, Sense::click_and_drag());
    let (lo, hi) = (h.from, h.to);
    let x_of = |v: f64| r.left() + ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32 * r.width();
    // Air is most of many volumes: the height follows the root of the count.
    let most = h.counts.iter().skip(1).copied().max().unwrap_or(1).max(1) as f32;
    let w = r.width() / h.counts.len() as f32;
    let color = s.current().map_or(P.accent, |x| {
        Color32::from_rgb(x.color[0], x.color[1], x.color[2])
    });
    for (i, c) in h.counts.iter().enumerate() {
        let v = lo + (hi - lo) * (i as f64 + 0.5) / h.counts.len() as f64;
        let on = v >= range.0 && v <= range.1;
        let tall = (*c as f32 / most).min(1.0).sqrt() * (r.height() - 6.0);
        let x = r.left() + i as f32 * w;
        let bar = egui::Rect::from_min_max(
            Pos2::new(x, r.bottom() - tall),
            Pos2::new(x + w.max(1.0), r.bottom()),
        );
        ui.painter().rect_filled(
            bar,
            0.0,
            if on {
                color
            } else {
                P.muted.gamma_multiply(0.6)
            },
        );
    }
    for v in [range.0, range.1] {
        ui.painter()
            .vline(x_of(v), r.y_range(), Stroke::new(2.0, P.text));
    }
    let id = resp.id.with("end");
    if resp.drag_started() || resp.clicked() {
        let x = resp.interact_pointer_pos().map_or(r.left(), |p| p.x);
        let near = (x - x_of(range.0)).abs() <= (x - x_of(range.1)).abs();
        ui.data_mut(|d| d.insert_temp(id, near));
    }
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let v = lo + (hi - lo) * f64::from(((p.x - r.left()) / r.width()).clamp(0.0, 1.0));
        let low = ui.data(|d| d.get_temp(id)).unwrap_or(true);
        if low {
            range.0 = v.min(range.1);
        } else {
            range.1 = v.max(range.0);
        }
    }
    resp.on_hover_text("All voxels of the volume by their value. Drag the two lines.");
}

/// Histogram of a segment.
pub fn bars(ui: &mut Ui, v: &Values, color: [u8; 3], unit: &str) {
    let (r, resp) = chart(ui, 90.0, Sense::hover());
    let most = v.histogram.iter().copied().max().unwrap_or(1).max(1) as f32;
    let w = r.width() / v.histogram.len().max(1) as f32;
    let c = Color32::from_rgb(color[0], color[1], color[2]);
    for (i, n) in v.histogram.iter().enumerate() {
        let tall = *n as f32 / most * (r.height() - 6.0);
        let x = r.left() + i as f32 * w;
        let bar = egui::Rect::from_min_max(
            Pos2::new(x, r.bottom() - tall),
            Pos2::new(x + w.max(1.0), r.bottom()),
        );
        ui.painter().rect_filled(bar, 0.0, c);
    }
    let span = (v.max - v.min).max(1e-9);
    let x = r.left() + ((v.mean - v.min) / span) as f32 * r.width();
    ui.painter().vline(x, r.y_range(), Stroke::new(1.5, P.text));
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{:.0}", v.min))
                .size(M.font_small)
                .color(P.muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{:.0} {unit}", v.max))
                    .size(M.font_small)
                    .color(P.muted),
            );
        });
    });
    let text = resp.hover_pos().map(|p| {
        let i = (((p.x - r.left()) / w) as usize).min(v.histogram.len() - 1);
        let at = |i: usize| v.min + span * i as f64 / v.histogram.len() as f64;
        format!(
            "{:.0} … {:.0} {unit}: {} voxels",
            at(i),
            at(i + 1),
            v.histogram[i]
        )
    });
    if let Some(t) = text {
        resp.on_hover_text(t);
    }
}

/// Area of every section. A click goes to the slice.
pub fn areas(ui: &mut Ui, all: &[f64], at: usize, color: [u8; 3]) -> Option<usize> {
    let first = all.iter().position(|a| *a > 0.0)?;
    let last = all.iter().rposition(|a| *a > 0.0)?;
    let (r, resp) = chart(ui, 80.0, Sense::click());
    let most = all.iter().copied().fold(0.0, f64::max).max(1e-9);
    let n = last - first + 1;
    let w = r.width() / n as f32;
    let c = Color32::from_rgb(color[0], color[1], color[2]);
    for (i, a) in all[first..=last].iter().enumerate() {
        let tall = (a / most) as f32 * (r.height() - 6.0);
        let x = r.left() + i as f32 * w;
        let bar = egui::Rect::from_min_max(
            Pos2::new(x, r.bottom() - tall),
            Pos2::new(x + w.max(1.0), r.bottom()),
        );
        ui.painter().rect_filled(bar, 0.0, c);
    }
    if (first..=last).contains(&at) {
        let x = r.left() + (at - first) as f32 * w + w / 2.0;
        ui.painter().vline(x, r.y_range(), Stroke::new(1.5, P.text));
    }
    let i = resp
        .hover_pos()
        .map(|p| first + (((p.x - r.left()) / w) as usize).min(n - 1));
    let clicked = resp.clicked();
    if let Some(i) = i {
        resp.on_hover_text(format!(
            "Slice {}: {}",
            i + 1,
            super::panel::area_text(all[i])
        ));
    }
    i.filter(|_| clicked)
}
