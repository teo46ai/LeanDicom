//! Where every picture of the window lies and what it shows. A picture is computed for the pixels
//! it fills, so one description serves the image, the marks over it and the way back from a click.

use lean_geometry::Vec3;
use lean_mpr::view::Rect;
use lean_volume::vessel::sampler::Slab;
use lean_volume::vessel::{Curve, Sampler};

use super::doc::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum V {
    Axial,
    Sagittal,
    Coronal,
    Overview,
    CprA,
    CprB,
    Section,
    Before,
    After,
}

impl V {
    pub const SOURCE: [Self; 3] = [Self::Axial, Self::Coronal, Self::Sagittal];
    pub const ALL: [Self; 9] = [
        Self::Axial,
        Self::Sagittal,
        Self::Coronal,
        Self::Overview,
        Self::CprA,
        Self::CprB,
        Self::Section,
        Self::Before,
        Self::After,
    ];

    pub fn id(self) -> u64 {
        self as u64
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Axial => "Axial",
            Self::Sagittal => "Sagittal",
            Self::Coronal => "Coronal",
            Self::Overview => "Overview",
            Self::CprA | Self::CprB => "Straightened Vessel",
            Self::Section | Self::Before | Self::After => "Cross-sectional View",
        }
    }
    /// Right and down of a source plane.
    pub fn basis(self) -> Option<(Vec3, Vec3)> {
        match self {
            Self::Axial => Some((Vec3::X, Vec3::Y)),
            Self::Sagittal => Some((Vec3::Y, -Vec3::Z)),
            Self::Coronal => Some((Vec3::X, -Vec3::Z)),
            _ => None,
        }
    }
    pub fn is_source(self) -> bool {
        self.basis().is_some()
    }
    pub fn is_cpr(self) -> bool {
        matches!(self, Self::CprA | Self::CprB)
    }
}

/// A flat picture around `centre`; `mm` is the size of one logical point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub centre: Vec3,
    pub u: Vec3,
    pub v: Vec3,
    pub mm: f64,
}

impl Plane {
    pub fn at(&self, r: Rect, p: (f64, f64)) -> Vec3 {
        let c = r.center();
        self.centre + self.u * ((p.0 - c.0) * self.mm) + self.v * ((p.1 - c.1) * self.mm)
    }
    pub fn screen(&self, r: Rect, q: Vec3) -> (f64, f64) {
        let (c, d) = (r.center(), q - self.centre);
        (c.0 + d.dot(self.u) / self.mm, c.1 + d.dot(self.v) / self.mm)
    }
    pub fn normal(&self) -> Vec3 {
        self.u.cross(self.v)
    }
    pub fn depth(&self, q: Vec3) -> f64 {
        (q - self.centre).dot(self.normal())
    }
}

/// Room left of the start of the vessel for the numbers of the graph, points.
pub const LEFT: f64 = 46.0;
const RIGHT: f64 = 14.0;

/// Arc length along the screen, the same for the straightened pictures and the graph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Along {
    pub zoom: f64,
    /// Arc length at the left end of the scale.
    pub from: f64,
}

impl Default for Along {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            from: 0.0,
        }
    }
}

impl Along {
    pub fn mm(&self, r: Rect, length: f64) -> f64 {
        length.max(1.0) / (r.width() - LEFT - RIGHT).max(20.0) / self.zoom
    }
    pub fn s(&self, r: Rect, length: f64, x: f64) -> f64 {
        self.from + (x - r.x0 - LEFT) * self.mm(r, length)
    }
    pub fn x(&self, r: Rect, length: f64, s: f64) -> f64 {
        r.x0 + LEFT + (s - self.from) / self.mm(r, length)
    }
    pub fn pan(&mut self, r: Rect, length: f64, points: f64) {
        self.from -= points * self.mm(r, length);
        self.hold(length);
    }
    pub fn zoom_at(&mut self, r: Rect, length: f64, x: f64, factor: f64) {
        let s = self.s(r, length, x);
        self.zoom = (self.zoom * factor).clamp(1.0, 40.0);
        self.from += s - self.s(r, length, x);
        self.hold(length);
    }
    fn hold(&mut self, length: f64) {
        self.from = self
            .from
            .clamp(0.0, (length.max(1.0) * (1.0 - 1.0 / self.zoom)).max(0.0));
    }
}

/// Everything the values of a picture depend on; the size is in pixels of the target.
#[derive(Clone, Debug, PartialEq)]
pub enum Recipe {
    Flat {
        origin: Vec3,
        right: Vec3,
        down: Vec3,
        size: (usize, usize),
    },
    Straight {
        key: Key,
        angle: f64,
        from: f64,
        mm: f64,
        size: (usize, usize),
        slab: Slab,
    },
}

impl Recipe {
    /// `k`: pixels for each point.
    pub fn flat(p: &Plane, r: Rect, k: f64) -> Self {
        let size = pixels(r, k);
        let step = p.mm / k;
        let half = |n: usize| (n as f64 - 1.0) / 2.0 * step;
        Self::Flat {
            origin: p.centre - p.u * half(size.0) - p.v * half(size.1),
            right: p.u * step,
            down: p.v * step,
            size,
        }
    }
    pub fn size(&self) -> (usize, usize) {
        match self {
            Self::Flat { size, .. } | Self::Straight { size, .. } => *size,
        }
    }
    pub fn render(&self, s: &Sampler, curve: Option<&Curve>) -> Vec<f32> {
        match self {
            Self::Flat {
                origin,
                right,
                down,
                size,
            } => s.plane(*origin, *right, *down, size.0, size.1),
            Self::Straight {
                angle,
                from,
                mm,
                size,
                slab,
                ..
            } => match curve {
                Some(c) => s.straight(c, *angle, *from, *mm, size.0, size.1, *slab),
                None => vec![f32::NAN; size.0 * size.1],
            },
        }
    }
}

pub fn pixels(r: Rect, k: f64) -> (usize, usize) {
    let n = |v: f64| (v * k).round().max(1.0) as usize;
    (n(r.width()), n(r.height()))
}

/// Screen gray; places without data are black, also in an inverted picture.
pub fn grey(values: &[f32], (centre, width): (f64, f64), invert: bool) -> Vec<u8> {
    let (low, k) = (centre - width / 2.0, 255.0 / width.max(1.0));
    values
        .iter()
        .map(|v| {
            if v.is_nan() {
                return 0;
            }
            let g = ((f64::from(*v) - low) * k).clamp(0.0, 255.0).round() as u8;
            if invert { 255 - g } else { g }
        })
        .collect()
}

/// The greatest values through the whole volume and how its pixels lie in the patient.
pub struct Overview {
    pub values: Vec<f32>,
    pub size: (usize, usize),
    /// Center of the first pixel, and the steps to the right and down.
    pub origin: Vec3,
    pub right: Vec3,
    pub down: Vec3,
}

impl Overview {
    pub fn new(s: &Sampler) -> Self {
        // Seen from the front, or along the rows when these run front to back.
        let steps = s.steps();
        let axis = usize::from(steps[1].y.abs() >= steps[0].y.abs());
        let (mut values, w, h, a, z) = s.overview(axis, 1024);
        let (mut origin, mut right, mut down) =
            (s.world([0.0; 3]), steps[1 - axis] * a, steps[2] * z);
        // Head at the top, and the patient's right on the left of the screen.
        let up = |d: Vec3| {
            if d.z.abs() >= d.y.abs() && d.z.abs() >= d.x.abs() {
                d.z > 0.0
            } else {
                d.x + d.y < 0.0
            }
        };
        if up(down) {
            origin += down * (h as f64 - 1.0);
            down = -down;
            let mut rows: Vec<&[f32]> = values.chunks(w).collect();
            rows.reverse();
            values = rows.concat();
        }
        if right.x + right.y - right.z < 0.0 {
            origin += right * (w as f64 - 1.0);
            right = -right;
            for row in values.chunks_mut(w) {
                row.reverse();
            }
        }
        Self {
            values,
            size: (w, h),
            origin,
            right,
            down,
        }
    }

    /// The part of `r` the picture fills, true to scale.
    pub fn place(&self, r: Rect) -> Rect {
        let (w, h) = (
            self.size.0 as f64 * self.right.length(),
            self.size.1 as f64 * self.down.length(),
        );
        let k = (r.width() / w).min(r.height() / h);
        let c = r.center();
        let (hw, hh) = (w * k / 2.0, h * k / 2.0);
        Rect::new(c.0 - hw, c.1 - hh, c.0 + hw, c.1 + hh)
    }

    pub fn screen(&self, r: Rect, p: Vec3) -> (f64, f64) {
        let at = self.place(r);
        let d = p - self.origin;
        let along = |e: Vec3| d.dot(e) / e.length_squared() + 0.5;
        (
            at.x0 + along(self.right) / self.size.0 as f64 * at.width(),
            at.y0 + along(self.down) / self.size.1 as f64 * at.height(),
        )
    }
}

/// How the window is divided.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// Looking along the vessel rather than choosing its way.
    pub inspect: bool,
    pub dual: bool,
    pub neighbours: bool,
    pub graph: bool,
    pub graph_share: f64,
    pub column_share: f64,
    pub source: V,
    pub big: Option<V>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            inspect: false,
            dual: false,
            neighbours: false,
            graph: true,
            graph_share: 0.3,
            column_share: 0.58,
            source: V::Coronal,
            big: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Places {
    pub views: Vec<(V, Rect)>,
    pub graph: Option<Rect>,
    /// Lines that can be dragged: between the columns, and above the graph.
    pub column: Option<f64>,
    pub row: Option<f64>,
}

const GAP: f64 = 4.0;

fn columns(r: Rect, share: f64) -> [Rect; 2] {
    let x = r.x0 + (r.width() - GAP) * share;
    [
        Rect::new(r.x0, r.y0, x, r.y1),
        Rect::new(x + GAP, r.y0, r.x1, r.y1),
    ]
}
fn rows(r: Rect, share: f64) -> [Rect; 2] {
    let y = r.y0 + (r.height() - GAP) * share;
    [
        Rect::new(r.x0, r.y0, r.x1, y),
        Rect::new(r.x0, y + GAP, r.x1, r.y1),
    ]
}

impl Plan {
    pub fn places(&self, area: Rect) -> Places {
        let mut out = Places::default();
        if area.width() < 40.0 || area.height() < 40.0 {
            return out;
        }
        if !self.inspect {
            if let Some(v) = self.big.filter(|v| v.is_source() || *v == V::Overview) {
                out.views.push((v, area));
                return out;
            }
            let [top, bottom] = rows(area, 0.5);
            let ([a, b], [c, d]) = (columns(top, 0.5), columns(bottom, 0.5));
            out.views = vec![
                (V::Axial, a),
                (V::Coronal, b),
                (V::Sagittal, c),
                (V::Overview, d),
            ];
            return out;
        }
        let cprs = |r: Rect, out: &mut Places| {
            if self.dual {
                let [a, b] = rows(r, 0.5);
                out.views.extend([(V::CprA, a), (V::CprB, b)]);
            } else {
                out.views.push((V::CprA, r));
            }
        };
        match self.big {
            Some(v) if v.is_cpr() => {
                let mut r = area;
                if self.graph {
                    let [a, b] = rows(area, 1.0 - self.graph_share);
                    (r, out.graph) = (a, Some(b));
                    out.row = Some(b.y0);
                }
                out.views.push((v, r));
                return out;
            }
            Some(v) if v == V::Section || v == self.source => {
                out.views.push((v, area));
                return out;
            }
            _ => {}
        }
        // Too narrow for two columns: the section above, the length of the vessel below.
        if area.width() < 560.0 {
            let [section, rest] = rows(area, if self.graph { 0.44 } else { 0.55 });
            out.views.push((V::Section, section));
            if self.graph {
                let [a, b] = rows(rest, 0.52);
                cprs(a, &mut out);
                out.graph = Some(b);
            } else {
                cprs(rest, &mut out);
            }
            return out;
        }
        let [left, right] = columns(area, self.column_share);
        out.column = Some(right.x0);
        if self.graph {
            let [a, b] = rows(left, 1.0 - self.graph_share);
            cprs(a, &mut out);
            out.graph = Some(b);
            out.row = Some(b.y0);
        } else {
            cprs(left, &mut out);
        }
        let [section, rest] = rows(right, if self.neighbours { 0.5 } else { 0.58 });
        out.views.push((V::Section, section));
        let source = if self.neighbours {
            let [small, rest] = rows(rest, 0.42);
            let [a, b] = columns(small, 0.5);
            out.views.extend([(V::Before, a), (V::After, b)]);
            rest
        } else {
            rest
        };
        out.views.push((self.source, source));
        out
    }
}

#[cfg(test)]
mod tests {
    use lean_volume::vessel::phantom::{Scene, Shape};

    use super::*;

    #[test]
    fn a_point_comes_back_through_zoom_pan_and_place() {
        let r = Rect::new(210.0, 33.0, 733.0, 502.0);
        for v in V::SOURCE {
            let (u, d) = v.basis().unwrap();
            let p = Plane {
                centre: Vec3::new(12.0, -40.0, 3.0),
                u,
                v: d,
                mm: 0.173,
            };
            let q = p.at(r, (301.0, 440.0));
            let (x, y) = p.screen(r, q);
            assert!((x - 301.0).abs() < 1e-9 && (y - 440.0).abs() < 1e-9);
            assert!(p.depth(q).abs() < 1e-9);
        }
        // Seen from the patient's feet, from the left and from the front.
        assert!(Vec3::X.cross(Vec3::Y).z > 0.0);
    }

    #[test]
    fn the_picture_is_sampled_where_the_marks_say() {
        let scene = Scene {
            size: [40, 40, 40],
            spacing: [1.0; 3],
            background: 0.0,
            noise: 0.0,
            shapes: vec![Shape::Ball {
                centre: Vec3::new(6.0, -4.0, 5.0),
                r: 3.0,
                value: 1000.0,
            }],
        };
        let volume = scene.volume();
        let s = Sampler::new(&volume);
        let r = Rect::new(100.0, 50.0, 300.0, 210.0);
        for v in V::SOURCE {
            let (u, d) = v.basis().unwrap();
            let p = Plane {
                centre: Vec3::new(6.0, -4.0, 5.0) + u * 5.0 - d * 3.0,
                u,
                v: d,
                mm: 0.2,
            };
            for k in [1.0, 1.75, 3.0] {
                let recipe = Recipe::flat(&p, r, k);
                let (w, h) = recipe.size();
                let values = recipe.render(&s, None);
                let (mut sum, mut x, mut y) = (0.0, 0.0, 0.0);
                for (i, v) in values.iter().enumerate() {
                    let v = f64::from(v.max(0.0));
                    sum += v;
                    x += v * ((i % w) as f64 + 0.5);
                    y += v * ((i / w) as f64 + 0.5);
                }
                assert_eq!(h, (160.0 * k).round() as usize);
                let want = p.screen(r, Vec3::new(6.0, -4.0, 5.0));
                let got = (r.x0 + x / sum / k, r.y0 + y / sum / k);
                assert!((got.0 - want.0).abs() < 0.4 && (got.1 - want.1).abs() < 0.4);
            }
        }
        let o = Overview::new(&s);
        let at = o.screen(r, Vec3::new(6.0, -4.0, 5.0));
        let place = o.place(r);
        // To the patient's left is right on the screen, towards the head is up.
        assert!(at.0 > place.center().0 && at.1 < place.center().1);
    }

    #[test]
    fn the_scale_along_the_vessel_keeps_the_place_under_the_pointer() {
        let r = Rect::new(20.0, 0.0, 820.0, 200.0);
        let mut a = Along::default();
        assert!((a.x(r, 150.0, 0.0) - 66.0).abs() < 1e-9);
        assert!((a.x(r, 150.0, 150.0) - 806.0).abs() < 1e-9);
        let s = a.s(r, 150.0, 500.0);
        a.zoom_at(r, 150.0, 500.0, 3.0);
        assert!((a.s(r, 150.0, 500.0) - s).abs() < 1e-9);
        a.pan(r, 150.0, 1e6);
        assert_eq!(a.from, 0.0);
        a.zoom_at(r, 150.0, 500.0, 0.01);
        assert_eq!(a, Along::default());
    }

    #[test]
    fn no_views_overlap_in_any_arrangement() {
        for area in [
            Rect::new(0.0, 0.0, 420.0, 500.0),
            Rect::new(240.0, 0.0, 1600.0, 900.0),
        ] {
            for n in 0..64 {
                let bit = |b: u32| n & (1 << b) != 0;
                let plan = Plan {
                    inspect: bit(0),
                    dual: bit(1),
                    neighbours: bit(2),
                    graph: bit(3),
                    big: bit(4).then_some(if bit(5) { V::CprB } else { V::Section }),
                    ..Plan::default()
                };
                let p = plan.places(area);
                let all: Vec<Rect> = p.views.iter().map(|v| v.1).chain(p.graph).collect();
                assert!(!p.views.is_empty());
                for (i, a) in all.iter().enumerate() {
                    assert!(a.width() > 60.0 && a.height() > 40.0, "{plan:?} {a:?}");
                    for b in &all[i + 1..] {
                        let apart = a.x1 <= b.x0 || b.x1 <= a.x0 || a.y1 <= b.y0 || b.y1 <= a.y0;
                        assert!(apart, "{plan:?}");
                    }
                }
            }
        }
    }
}
