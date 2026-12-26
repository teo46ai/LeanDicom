//! Icon drawings prepared in advance (`tools/10a/icons.py`). No SVG, file or font glyph is read at
//! run time; each frame only paints fixed points.

mod data;

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, epaint::Mesh};

pub use data::Icon;

/// An icon on the 24×24 design grid.
pub struct Glyph {
    /// Strokes: the points and whether the stroke is closed.
    pub lines: &'static [(&'static [[f32; 2]], bool)],
    /// Round cap and sharp join points.
    pub joints: &'static [[f32; 2]],
    /// Fill triangles (three points each).
    pub fills: &'static [[f32; 2]],
}

/// Stroke width of the design, in 24 units.
const STROKE: f32 = 1.7;

/// An icon with a side of `size` points, centered in `rect`. The edge is snapped to physical
/// pixels.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, size: f32, color: Color32) {
    let ppp = painter.pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp;
    let side = (size * ppp).round() / ppp;
    let origin = Pos2::new(
        snap(rect.center().x - side / 2.0),
        snap(rect.center().y - side / 2.0),
    );
    let k = side / 24.0;
    let at = |p: [f32; 2]| Pos2::new(origin.x + p[0] * k, origin.y + p[1] * k);
    // At a small size the stroke must not drop below one physical pixel.
    let width = (STROKE * k).max(1.0 / ppp);
    let glyph = icon.glyph();
    if !glyph.fills.is_empty() {
        let mut mesh = Mesh::default();
        for p in glyph.fills {
            let i = mesh.vertices.len() as u32;
            mesh.colored_vertex(at(*p), color);
            mesh.indices.push(i);
        }
        painter.add(Shape::mesh(mesh));
    }
    let stroke = Stroke::new(width, color);
    for (points, closed) in glyph.lines {
        let points: Vec<Pos2> = points.iter().map(|p| at(*p)).collect();
        painter.add(if *closed {
            Shape::closed_line(points, stroke)
        } else {
            Shape::line(points, stroke)
        });
    }
    for p in glyph.joints {
        painter.circle_filled(at(*p), width / 2.0, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_stays_inside_its_grid_and_draws_something() {
        for &icon in Icon::ALL {
            let g = icon.glyph();
            assert!(
                !g.lines.is_empty() || !g.fills.is_empty(),
                "{icon:?} is empty"
            );
            assert_eq!(g.fills.len() % 3, 0, "{icon:?} triangle");
            let all = g
                .lines
                .iter()
                .flat_map(|l| l.0.iter())
                .chain(g.joints)
                .chain(g.fills);
            for p in all {
                assert!(
                    (1.0..=23.0).contains(&p[0]) && (1.0..=23.0).contains(&p[1]),
                    "{icon:?} {p:?} is outside the grid"
                );
            }
        }
    }
}
