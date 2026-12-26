//! The course of a size along the vessel. A section without a number leaves a gap.

use egui::{Align2, FontId, Painter, Shape, Stroke, pos2, vec2};
use lean_mpr::view::Rect;

use super::overlay::{self, HAND, HERE};
use super::state::{Standing, State};
use crate::theme::P;

/// The end of the scale: a round number above the greatest value.
fn top_of(max: f64) -> f64 {
    let want = (max * 1.12).max(1.0);
    let base = 10f64.powf(want.log10().floor());
    [1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0]
        .into_iter()
        .map(|k| k * base)
        .find(|t| *t >= want)
        .unwrap_or(want)
}

/// `range`: a stretch being chosen with the right button, as two arc lengths.
pub fn paint(s: &State, painter: &Painter, r: Rect, range: Option<(f64, f64)>) {
    let rect = overlay::area(r);
    let p = painter.with_clip_rect(rect);
    p.rect_filled(rect, 0.0, P.surface);
    let Some(t) = s.track() else { return };
    let length = t.line.curve.length();
    let font = |size| FontId::proportional(size);
    // Against the reference in percent, when asked for and while the reference holds. The raw
    // course is one press away and is what every number is taken from.
    let base = s
        .path()
        .reference
        .filter(|_| s.percent)
        .and_then(|r| s.trusted(r).ok())
        .map(|m| s.value.of(&m))
        .filter(|v| *v > 1e-6);
    let name = match base {
        Some(_) => format!(
            "{} · reduction relative to the reference (%)",
            s.value.name()
        ),
        None => s.value.name().to_string(),
    };
    let title = p.text(
        rect.left_top() + vec2(8.0, 4.0),
        Align2::LEFT_TOP,
        name,
        font(12.0),
        P.text_secondary,
    );
    if !s.path().approved {
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "The graph is computed once the path is confirmed.",
            font(13.0),
            P.text_secondary,
        );
        return;
    }
    let inner = egui::Rect::from_min_max(
        pos2(rect.left(), title.bottom() + 6.0),
        pos2(rect.right(), rect.bottom() - 18.0),
    );
    let shown = |v: f64| base.map_or(v, |b| 100.0 * (1.0 - v / b));
    let values: Vec<Option<f64>> = (0..t.stations())
        .map(|i| s.sample(t, i).ok().map(shown))
        .collect();
    let max = values.iter().flatten().fold(0.0f64, |a, b| a.max(*b));
    let min = values.iter().flatten().fold(0.0f64, |a, b| a.min(*b));
    let top = top_of(max);
    // Below zero only in percent: sections wider than the reference.
    let low = if min < 0.0 { -top_of(-min) } else { 0.0 };
    let x = |at: f64| s.along.x(r, length, at) as f32;
    let y = |v: f64| inner.bottom() - ((v - low) / (top - low)) as f32 * inner.height();
    let left = rect.left() + super::views::LEFT as f32;
    let grid = Stroke::new(1.0, P.border_subtle);
    for k in 0..=2 {
        let v = low + (top - low) * f64::from(k) / 2.0;
        p.line_segment([pos2(left, y(v)), pos2(rect.right(), y(v))], grid);
        p.text(
            pos2(left - 6.0, y(v)),
            Align2::RIGHT_CENTER,
            super::compare::fixed(v, if top < 10.0 { 1 } else { 0 }),
            font(11.0),
            P.text_secondary,
        );
    }
    let step = overlay::ticks(s.along.mm(r, length), 46.0);
    let mut at = 0.0;
    while at <= length + 1e-6 {
        let px = x(at);
        if px >= left - 1.0 && px <= rect.right() {
            p.line_segment(
                [pos2(px, inner.bottom()), pos2(px, inner.bottom() + 4.0)],
                grid,
            );
            let label = if step < 1.0 {
                format!("{at:.1}")
            } else {
                format!("{at:.0}")
            };
            p.text(
                pos2(px, rect.bottom() - 2.0),
                Align2::CENTER_BOTTOM,
                label,
                font(11.0),
                P.text_secondary,
            );
        }
        at += step;
    }
    let p = p.with_clip_rect(egui::Rect::from_min_max(
        pos2(left - 1.0, rect.top()),
        rect.right_bottom(),
    ));
    // The stretch chosen for the search, or being chosen.
    let chosen = range.or_else(|| match s.path().marks {
        [Some(a), Some(b)] => Some((s.s_of(a), s.s_of(b))),
        _ => None,
    });
    if let Some((a, b)) = chosen {
        p.rect_filled(
            egui::Rect::from_min_max(
                pos2(x(a.min(b)), inner.top()),
                pos2(x(a.max(b)), inner.bottom()),
            ),
            0.0,
            HAND.gamma_multiply(0.12),
        );
    }
    // Stretches that were computed and gave nothing: hatched at the foot, never a zero. A guess
    // has its own mark there and no place on the curve.
    for (i, v) in values.iter().enumerate() {
        let why = s.sample(t, i).err();
        if v.is_none() && why != Some(super::doc::Why::Waiting) {
            let px = x(t.line.curve.station_s(i));
            let foot = inner.bottom();
            if why == Some(super::doc::Why::Estimated) {
                let c = overlay::ESTIMATED;
                p.line_segment([pos2(px, foot), pos2(px, foot - 10.0)], Stroke::new(1.0, c));
                p.circle_stroke(pos2(px, foot - 12.0), 2.5, Stroke::new(1.2, c));
                continue;
            }
            p.line_segment(
                [pos2(px - 1.5, foot), pos2(px + 1.5, foot - 6.0)],
                Stroke::new(1.0, HERE),
            );
        }
    }
    let mut run = Vec::new();
    let flush = |run: &mut Vec<egui::Pos2>| {
        if run.len() > 1 {
            p.add(Shape::line(std::mem::take(run), Stroke::new(1.8, P.accent)));
        } else if let Some(q) = run.pop() {
            p.circle_filled(q, 1.5, P.accent);
        }
    };
    for (i, v) in values.iter().enumerate() {
        match v {
            Some(v) => run.push(pos2(x(t.line.curve.station_s(i)), y(*v))),
            None => flush(&mut run),
        }
    }
    flush(&mut run);
    for &i in s.path().edits.keys() {
        if let Some(v) = values.get(i).copied().flatten() {
            let at = pos2(x(t.line.curve.station_s(i)), y(v));
            let c = overlay::colour(s.lumen(i).standing);
            p.rect_filled(egui::Rect::from_center_size(at, vec2(7.0, 7.0)), 0.0, c);
        }
    }
    for (station, name, row) in overlay::rows(overlay::marks(s), |n| x(s.s_of(n))) {
        let px = x(s.s_of(station));
        p.extend(Shape::dashed_line(
            &[pos2(px, inner.top()), pos2(px, inner.bottom())],
            Stroke::new(1.2, HAND),
            4.0,
            3.0,
        ));
        // A shape of its own for each kind, not only a color: reference a triangle, the seen
        // section a square, the candidate a ring.
        let down = 14.0 * row as f32;
        let at = pos2(px, inner.top() + 7.0 + down);
        match name {
            "Ref" => {
                let tri = [vec2(0.0, -5.0), vec2(5.0, 4.0), vec2(-5.0, 4.0)];
                p.add(Shape::convex_polygon(
                    tri.map(|d| at + d).to_vec(),
                    overlay::APPROVED,
                    Stroke::new(1.0, P.text),
                ));
            }
            "Tgt" => {
                let sq = egui::Rect::from_center_size(at, vec2(9.0, 9.0));
                p.rect_filled(sq, 0.0, HAND);
                p.rect_stroke(sq, 0.0, Stroke::new(1.0, P.text), egui::StrokeKind::Inside);
            }
            "Cand" => {
                p.circle_stroke(at, 5.0, Stroke::new(1.8, overlay::SUGGESTED));
            }
            _ => {}
        }
        p.text(
            pos2(px + 8.0, inner.top() + down),
            Align2::LEFT_TOP,
            name,
            font(12.0),
            P.text,
        );
    }
    let px = x(s.s());
    p.line_segment(
        [pos2(px, inner.top()), pos2(px, inner.bottom())],
        Stroke::new(1.6, HERE),
    );
    let l = s.lumen(s.station);
    let text = match &l.result {
        Ok(m) => {
            p.circle_filled(pos2(px, y(shown(s.value.of(m)))), 3.6, HERE);
            overlay::value_text(s.value, s.value.of(m))
        }
        Err(super::doc::Why::Estimated) => Standing::Estimated.name().into(),
        Err(_) => Standing::None.name().into(),
    };
    let right = px > rect.center().x;
    p.text(
        pos2(px + if right { -6.0 } else { 6.0 }, rect.top() + 4.0),
        if right {
            Align2::RIGHT_TOP
        } else {
            Align2::LEFT_TOP
        },
        format!("{} mm: {text}", super::compare::fixed(s.s(), 1)),
        font(12.0),
        P.text,
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_scale_ends_at_a_round_number_above_the_curve() {
        for (max, top) in [
            (8.0, 10.0),
            (4.2, 5.0),
            (52.0, 60.0),
            (0.0, 1.0),
            (110.0, 150.0),
        ] {
            assert!((super::top_of(max) - top).abs() < 1e-9, "{max}");
        }
    }
}
