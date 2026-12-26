//! 12F.1: the view cube over the picture. It turns with the picture on screen and only sets the
//! camera; the lamp on the panel only sets the light. A click takes the part of a visible face
//! under the pointer: its middle is a straight view, its borders and corners are oblique ones.
//! A drag turns the model freely.

use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use lean_volume::cinematic::Vec3;
use lean_volume::dvr::Camera;
use lean_volume::orbit::Angles;

use super::panel::Act;
use crate::theme::{M, P};

/// Name, outward normal and the two directions along the face, in LPS.
type Face = (&'static str, [f64; 3], [f64; 3], [f64; 3]);
const FACES: [Face; 6] = [
    ("A", [0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ("P", [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ("R", [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
    ("L", [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
    ("H", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ("F", [0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
];
/// The middle part of a face reaches to here; the rest are borders and corners.
const INNER: f64 = 0.52;

fn dot(a: [f64; 3], b: Vec3) -> f64 {
    a[0] * b.x + a[1] * b.y + a[2] * b.z
}

/// A place on the cube (-1..1) on the screen: right, up.
fn flat(camera: &Camera, p: [f64; 3]) -> (f64, f64) {
    (dot(p, camera.right), dot(p, camera.up))
}

fn facing(camera: &Camera, face: usize) -> f64 {
    -dot(FACES[face].1, camera.forward())
}

fn on_face(face: usize, u: f64, v: f64) -> [f64; 3] {
    let (_, n, a, b) = FACES[face];
    std::array::from_fn(|i| n[i] + a[i] * u + b[i] * v)
}

/// Face and part (-1, 0, 1 along both directions) under a point given in half cube sides from the
/// middle of the cube: right, up.
fn hit(camera: &Camera, at: (f64, f64)) -> Option<(usize, i32, i32)> {
    (0..6).find_map(|face| {
        if facing(camera, face) < 0.02 {
            return None;
        }
        let (_, n, a, b) = FACES[face];
        let (o, a, b) = (flat(camera, n), flat(camera, a), flat(camera, b));
        let det = a.0 * b.1 - a.1 * b.0;
        let (x, y) = (at.0 - o.0, at.1 - o.1);
        let (u, v) = ((x * b.1 - y * b.0) / det, (a.0 * y - a.1 * x) / det);
        let part = |t: f64| i32::from(t > INNER) - i32::from(t < -INNER);
        (u.abs() <= 1.0 && v.abs() <= 1.0).then(|| (face, part(u), part(v)))
    })
}

/// The view a part stands for: the camera on that side, without roll.
fn view_of((face, u, v): (usize, i32, i32)) -> Angles {
    let d = on_face(face, f64::from(u), f64::from(v));
    let side = d[0].hypot(d[1]);
    Angles {
        azimuth: if side > 1e-9 {
            (-d[0]).atan2(-d[1]).to_degrees()
        } else {
            0.0
        },
        elevation: d[2].atan2(side).to_degrees(),
        roll: 0.0,
    }
}

/// The name of a view in words; nothing for a view between them.
pub fn view_name(a: &Angles) -> Option<String> {
    let near = |x: f64, y: f64| (x - y).abs() < 0.05;
    if near(a.elevation, 90.0) {
        return Some("Top".into());
    }
    if near(a.elevation, -90.0) {
        return Some("Bottom".into());
    }
    let side = [
        (0.0, "Front"),
        (180.0, "Back"),
        (-180.0, "Back"),
        (90.0, "Right"),
        (-90.0, "Left"),
        (45.0, "Right front"),
        (-45.0, "Left front"),
        (135.0, "Right back"),
        (-135.0, "Left back"),
    ]
    .into_iter()
    .find(|s| near(a.azimuth, s.0))?
    .1;
    Some(if near(a.elevation, 0.0) {
        side.into()
    } else if a.elevation > 0.0 {
        format!("{side}, from above")
    } else {
        format!("{side}, from below")
    })
}

/// Draws the cube into `rect` and returns what the user did with it.
pub fn show(ui: &mut Ui, rect: Rect, camera: &Camera, acts: &mut Vec<Act>) {
    let r = ui.interact(rect, ui.scope_id().with("cube"), Sense::click_and_drag());
    // The longest diagonal stays inside.
    let half = rect.width() / 2.0 / 1.76;
    let c = rect.center();
    let place = |p: [f64; 3]| -> Pos2 {
        let (x, y) = flat(camera, p);
        c + Vec2::new(x as f32, -y as f32) * half
    };
    let under = r.hover_pos().filter(|_| !r.dragged()).and_then(|p| {
        let d = (p - c) / half;
        hit(camera, (f64::from(d.x), f64::from(-d.y)))
    });
    let painter = ui.painter().with_clip_rect(rect);
    painter.circle_filled(c, rect.width() / 2.0, Color32::from_black_alpha(90));
    for (face, (name, ..)) in FACES.iter().enumerate() {
        let toward = facing(camera, face);
        if toward < 0.02 {
            continue;
        }
        let square = |u: (f64, f64), v: (f64, f64)| {
            [(u.0, v.0), (u.1, v.0), (u.1, v.1), (u.0, v.1)]
                .map(|(u, v)| place(on_face(face, u, v)))
                .to_vec()
        };
        // Nearer to the viewer is lighter; no lamp is imitated.
        let shade = 34.0 + 46.0 * toward as f32;
        let fill = Color32::from_rgb(shade as u8, (shade * 1.18) as u8, (shade * 1.34) as u8);
        painter.add(Shape::convex_polygon(
            square((-1.0, 1.0), (-1.0, 1.0)),
            fill,
            Stroke::new(1.0, P.muted),
        ));
        if let Some((f, u, v)) = under
            && f == face
        {
            let span = |part: i32| match part {
                0 => (-INNER, INNER),
                1 => (INNER, 1.0),
                _ => (-1.0, -INNER),
            };
            painter.add(Shape::convex_polygon(
                square(span(u), span(v)),
                P.accent.gamma_multiply(0.75),
                Stroke::NONE,
            ));
        }
        if toward > 0.34 {
            painter.text(
                place(on_face(face, 0.0, 0.0)),
                Align2::CENTER_CENTER,
                name,
                FontId::proportional((half * 0.50 * (0.55 + 0.45 * toward as f32)).max(8.0)),
                P.text.gamma_multiply((toward as f32 * 1.6).min(1.0)),
            );
        }
    }
    let r = r.on_hover_cursor(if under.is_some() {
        CursorIcon::PointingHand
    } else {
        CursorIcon::Grab
    });
    if r.dragged() {
        let d = r.drag_delta();
        if d != Vec2::ZERO {
            acts.push(Act::Orbit(f64::from(d.x), f64::from(d.y)));
        }
    } else if r.clicked()
        && let Some(part) = under
    {
        acts.push(Act::Point(view_of(part)));
    }
    if let Some(part) = under {
        let name = view_name(&view_of(part)).unwrap_or_default();
        r.on_hover_text(format!("Camera: {name}\nDrag: rotate freely"));
    } else {
        r.on_hover_text("Camera direction · drag: rotate freely");
    }
}

/// Space the cube takes at the corner of a picture of this size; none in a very small one.
pub fn size(area: Vec2) -> Option<f32> {
    let least = area.x.min(area.y);
    (least >= 220.0).then(|| (least * 0.2).clamp(72.0, 112.0) + M.space[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(a: Angles) -> Camera {
        let mut c = Camera::default();
        c.point(a);
        c
    }

    #[test]
    fn a_click_on_a_face_looks_at_that_face_and_never_at_a_hidden_one() {
        for start in [
            Angles::new(0.0, 0.0, 0.0),
            Angles::new(35.0, 20.0, 0.0),
            Angles::new(-128.0, -47.0, 71.0),
            Angles::new(150.0, 64.0, -160.0),
        ] {
            let c = camera(start);
            let mut seen = 0;
            for (face, &(name, _, across, along)) in FACES.iter().enumerate() {
                if facing(&c, face) < 0.05 {
                    continue;
                }
                for (u, v) in [(0, 0), (1, 0), (0, -1), (-1, 1)] {
                    let p = on_face(face, f64::from(u) * 0.8, f64::from(v) * 0.8);
                    let got = hit(&c, flat(&c, p));
                    assert_eq!(got, Some((face, u, v)), "{start:?} {name}");
                    seen += 1;
                }
                // The chosen view shows the middle of the face straight on, its name upright.
                let to = camera(view_of((face, 0, 0)));
                assert!((facing(&to, face) - 1.0).abs() < 1e-12);
                assert!(flat(&to, along).1 > 0.999, "{name}");
                assert!(flat(&to, across).0 > 0.999, "not mirrored");
            }
            assert!(seen >= 4);
            assert_eq!(hit(&c, (1.75, 1.75)), None);
        }
    }

    #[test]
    fn names_letters_and_angles_agree() {
        for (name, a, e, left, right) in [
            ("Front", 0.0, 0.0, "R", "L"),
            ("Back", 180.0, 0.0, "L", "R"),
            ("Right", 90.0, 0.0, "P", "A"),
            ("Left", -90.0, 0.0, "A", "P"),
            ("Top", 0.0, 90.0, "R", "L"),
            ("Bottom", 0.0, -90.0, "R", "L"),
            ("Right front", 45.0, 0.0, "RP", "LA"),
            ("Left back", -135.0, 0.0, "LA", "RP"),
        ] {
            let a = Angles::new(a, e, 0.0);
            assert_eq!(view_name(&a).as_deref(), Some(name));
            let letters = camera(a).letters();
            let same = |x: &str, y: &str| {
                let sort = |s: &str| {
                    let mut c: Vec<char> = s.chars().collect();
                    c.sort_unstable();
                    c
                };
                sort(x) == sort(y)
            };
            assert!(
                same(&letters[0], left) && same(&letters[1], right),
                "{name} {letters:?}"
            );
        }
        let corner = view_of((0, 1, 1));
        assert!((corner.azimuth + 45.0).abs() < 1e-9 && (corner.elevation - 35.264).abs() < 1e-3);
        assert_eq!(
            view_name(&corner).as_deref(),
            Some("Left front, from above")
        );
    }
}
