//! Where the views lie in the window, and how the slices of the volume lie in the views.
//!
//! A view shows the voxels of the volume themselves, in their true shape in the patient: what is
//! marked on screen is exactly what is stored. Nothing is resampled for it.

use lean_geometry::Vec3;
use lean_mpr::view::Rect;
use lean_volumetry::contour::{self, Point};
use lean_volumetry::grid::Grid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Axial,
    Coronal,
    Sagittal,
    Solid,
}

impl View {
    pub const ALL: [Self; 4] = [Self::Axial, Self::Coronal, Self::Sagittal, Self::Solid];
    pub const FLAT: [Self; 3] = [Self::Axial, Self::Coronal, Self::Sagittal];

    pub fn name(self) -> &'static str {
        match self {
            Self::Axial => "Axial",
            Self::Coronal => "Coronal",
            Self::Sagittal => "Sagittal",
            Self::Solid => "3D",
        }
    }
    pub fn id(self) -> u64 {
        1400 + self as u64
    }
    pub fn index(self) -> usize {
        self as usize
    }
}

/// How the area is divided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tiles {
    One,
    Pair,
    Row,
    Quad,
    /// A large one and three small ones beside it.
    Large,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Four,
    Axial,
    Coronal,
    Sagittal,
    Solid,
    AxialSolid,
    CoronalSolid,
    SagittalSolid,
    Planes,
    Large,
    Custom,
}

impl Layout {
    /// All that can be chosen; `Custom` comes about by changing one of them.
    pub const ALL: [Self; 10] = [
        Self::Four,
        Self::Axial,
        Self::Coronal,
        Self::Sagittal,
        Self::Solid,
        Self::AxialSolid,
        Self::CoronalSolid,
        Self::SagittalSolid,
        Self::Planes,
        Self::Large,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Four => "Four Views",
            Self::Axial => "Axial",
            Self::Coronal => "Coronal",
            Self::Sagittal => "Sagittal",
            Self::Solid => "3D",
            Self::AxialSolid => "Axial + 3D",
            Self::CoronalSolid => "Coronal + 3D",
            Self::SagittalSolid => "Sagittal + 3D",
            Self::Planes => "Three Orthogonal Views",
            Self::Large => "Large Axial + Side Views",
            Self::Custom => "Custom Layout",
        }
    }

    fn parts(self) -> (Tiles, &'static [View]) {
        use View::{Axial, Coronal, Sagittal, Solid};
        match self {
            Self::Four | Self::Custom => (Tiles::Quad, &[Axial, Coronal, Sagittal, Solid]),
            Self::Axial => (Tiles::One, &[Axial]),
            Self::Coronal => (Tiles::One, &[Coronal]),
            Self::Sagittal => (Tiles::One, &[Sagittal]),
            Self::Solid => (Tiles::One, &[Solid]),
            Self::AxialSolid => (Tiles::Pair, &[Axial, Solid]),
            Self::CoronalSolid => (Tiles::Pair, &[Coronal, Solid]),
            Self::SagittalSolid => (Tiles::Pair, &[Sagittal, Solid]),
            Self::Planes => (Tiles::Row, &[Axial, Coronal, Sagittal]),
            Self::Large => (Tiles::Large, &[Axial, Coronal, Sagittal, Solid]),
        }
    }
}

/// A border between views that can be dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Splitter {
    pub cut: usize,
    /// It moves left and right.
    pub upright: bool,
    pub at: Rect,
    /// The stretch its place is a part of.
    pub from: f64,
    pub to: f64,
}

pub const GAP: f64 = 4.0;
/// Height of the head of a view.
pub const HEAD: f64 = 22.0;
const LEAST: f64 = 0.12;

/// The division of the area by the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub tiles: Tiles,
    pub views: Vec<View>,
    pub cuts: [f64; 3],
    /// One view over all others.
    pub big: Option<View>,
}

impl Default for Plan {
    fn default() -> Self {
        Self::of(Layout::Four)
    }
}

impl Plan {
    pub fn of(layout: Layout) -> Self {
        let (tiles, views) = layout.parts();
        Self {
            tiles,
            views: views.to_vec(),
            cuts: Self::even(tiles),
            big: None,
        }
    }

    fn even(tiles: Tiles) -> [f64; 3] {
        match tiles {
            Tiles::Row => [1.0 / 3.0, 2.0 / 3.0, 0.5],
            Tiles::Large => [0.68, 1.0 / 3.0, 2.0 / 3.0],
            _ => [0.5; 3],
        }
    }

    pub fn layout(&self) -> Layout {
        Layout::ALL
            .into_iter()
            .find(|l| {
                let (tiles, views) = l.parts();
                tiles == self.tiles && views == self.views
            })
            .unwrap_or(Layout::Custom)
    }

    /// Puts another view into a place. Two views change places when it is shown already.
    pub fn put(&mut self, place: View, view: View) {
        let Some(i) = self.views.iter().position(|v| *v == place) else {
            return;
        };
        if let Some(j) = self.views.iter().position(|v| *v == view) {
            self.views[j] = place;
        }
        self.views[i] = view;
        if self.big == Some(place) {
            self.big = Some(view);
        }
    }

    pub fn toggle_big(&mut self, v: View) {
        self.big = match self.big {
            Some(_) => None,
            None => (self.views.len() > 1).then_some(v),
        };
    }

    /// The whole places of the views, heads included.
    pub fn places(&self, area: Rect) -> Vec<(View, Rect)> {
        if let Some(v) = self.big {
            return vec![(v, area)];
        }
        let c = self.cuts;
        let half = GAP / 2.0;
        let x = |t: f64| area.x0 + area.width() * t;
        let y = |t: f64| area.y0 + area.height() * t;
        let (x0, x1, y0, y1) = (area.x0, area.x1, area.y0, area.y1);
        let r = Rect::new;
        let rects = match self.tiles {
            Tiles::One => vec![area],
            Tiles::Pair => vec![r(x0, y0, x(c[0]) - half, y1), r(x(c[0]) + half, y0, x1, y1)],
            Tiles::Row => vec![
                r(x0, y0, x(c[0]) - half, y1),
                r(x(c[0]) + half, y0, x(c[1]) - half, y1),
                r(x(c[1]) + half, y0, x1, y1),
            ],
            Tiles::Quad => vec![
                r(x0, y0, x(c[0]) - half, y(c[1]) - half),
                r(x(c[0]) + half, y0, x1, y(c[1]) - half),
                r(x0, y(c[1]) + half, x(c[0]) - half, y1),
                r(x(c[0]) + half, y(c[1]) + half, x1, y1),
            ],
            Tiles::Large => vec![
                r(x0, y0, x(c[0]) - half, y1),
                r(x(c[0]) + half, y0, x1, y(c[1]) - half),
                r(x(c[0]) + half, y(c[1]) + half, x1, y(c[2]) - half),
                r(x(c[0]) + half, y(c[2]) + half, x1, y1),
            ],
        };
        self.views.iter().copied().zip(rects).collect()
    }

    pub fn splitters(&self, area: Rect) -> Vec<Splitter> {
        if self.big.is_some() {
            return Vec::new();
        }
        let c = self.cuts;
        let half = GAP / 2.0;
        let upright = |cut: usize| {
            let x = area.x0 + area.width() * c[cut];
            Splitter {
                cut,
                upright: true,
                at: Rect::new(x - half, area.y0, x + half, area.y1),
                from: area.x0,
                to: area.x1,
            }
        };
        let flat = |cut: usize, x0: f64| {
            let y = area.y0 + area.height() * c[cut];
            Splitter {
                cut,
                upright: false,
                at: Rect::new(x0, y - half, area.x1, y + half),
                from: area.y0,
                to: area.y1,
            }
        };
        match self.tiles {
            Tiles::One => Vec::new(),
            Tiles::Pair => vec![upright(0)],
            Tiles::Row => vec![upright(0), upright(1)],
            Tiles::Quad => vec![upright(0), flat(1, area.x0)],
            Tiles::Large => {
                let x = area.x0 + area.width() * c[0] + half;
                vec![upright(0), flat(1, x), flat(2, x)]
            }
        }
    }

    pub fn drag(&mut self, s: &Splitter, to: (f64, f64)) {
        let at = if s.upright { to.0 } else { to.1 };
        let t = (at - s.from) / (s.to - s.from).max(1.0);
        // Neighbouring borders on the same stretch do not pass each other.
        let (lo, hi) = match (self.tiles, s.cut) {
            (Tiles::Row, 0) | (Tiles::Large, 1) => (LEAST, self.cuts[s.cut + 1] - LEAST),
            (Tiles::Row, 1) | (Tiles::Large, 2) => (self.cuts[s.cut - 1] + LEAST, 1.0 - LEAST),
            _ => (LEAST, 1.0 - LEAST),
        };
        self.cuts[s.cut] = t.clamp(lo, hi.max(lo));
    }

    /// For the settings: a short line of text.
    pub fn text(&self) -> String {
        let tiles = ["one", "pair", "row", "quad", "large"][self.tiles as usize];
        let views: String = self
            .views
            .iter()
            .map(|v| ["a", "c", "s", "3"][v.index()])
            .collect();
        let c = self.cuts.map(|c| (c * 1000.0).round() as i64);
        format!("{tiles} {views} {} {} {}", c[0], c[1], c[2])
    }

    pub fn read(text: &str) -> Option<Self> {
        let mut parts = text.split(' ');
        let (tiles, count) = match parts.next()? {
            "one" => (Tiles::One, 1),
            "pair" => (Tiles::Pair, 2),
            "row" => (Tiles::Row, 3),
            "quad" => (Tiles::Quad, 4),
            "large" => (Tiles::Large, 4),
            _ => return None,
        };
        let views = parts
            .next()?
            .chars()
            .map(|c| "acs3".find(c).map(|i| View::ALL[i]))
            .collect::<Option<Vec<_>>>()?;
        let twice = (1..views.len()).any(|i| views[..i].contains(&views[i]));
        let mut cuts = [0.0; 3];
        for c in &mut cuts {
            let v: f64 = parts.next()?.parse().ok()?;
            *c = v / 1000.0;
            if !(LEAST..=1.0 - LEAST).contains(c) {
                return None;
            }
        }
        let ordered = match tiles {
            Tiles::Row => cuts[0] < cuts[1],
            Tiles::Large => cuts[1] < cuts[2],
            _ => true,
        };
        (views.len() == count && !twice && ordered && parts.next().is_none()).then_some(Self {
            tiles,
            views,
            cuts,
            big: None,
        })
    }
}

/// How the slices across one axis of the volume are shown.
#[derive(Clone, Debug)]
pub struct Plane {
    /// The axis the slices lie across.
    pub axis: usize,
    /// The axes that run to the right and down, and whether they run backwards.
    pub across: usize,
    pub down: usize,
    pub flip: [bool; 2],
    /// Screen right and screen down in the patient.
    right: Vec3,
    under: Vec3,
    /// Voxels to the right and down.
    pub n: [usize; 2],
    /// Millimeters of the picture, borders of the outer voxels included.
    pub size: (f64, f64),
    /// One voxel to the right and one down, in millimeters on the screen.
    along: (f64, f64),
    below: (f64, f64),
    even: bool,
}

/// Which axis of the volume the slices of each view lie across.
fn assign(g: &Grid) -> [usize; 3] {
    let normal = [0, 1, 2].map(|a| {
        let [u, v] = contour::plane(a);
        let c = g.step(u).cross(g.step(v));
        c / c.length()
    });
    let want = [
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(1.0, 0.0, 0.0),
    ];
    let fits = |p: &[usize; 3]| -> f64 { (0..3).map(|v| normal[p[v]].dot(want[v]).abs()).sum() };
    [
        [2, 1, 0],
        [2, 0, 1],
        [1, 2, 0],
        [1, 0, 2],
        [0, 1, 2],
        [0, 2, 1],
    ]
    .into_iter()
    .max_by(|a, b| fits(a).total_cmp(&fits(b)))
    .unwrap_or([2, 1, 0])
}

pub fn planes(g: &Grid) -> [Plane; 3] {
    let axes = assign(g);
    View::FLAT.map(|v| Plane::new(g, v, axes[v.index()]))
}

impl Plane {
    fn new(g: &Grid, view: View, axis: usize) -> Self {
        let (right, down) = match view {
            View::Axial | View::Solid => (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
            View::Coronal => (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, -1.0)),
            View::Sagittal => (Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, -1.0)),
        };
        let [p, q] = contour::plane(axis);
        let unit = |a: usize| g.step(a) / g.step(a).length();
        let straight = unit(p).dot(right).abs() + unit(q).dot(down).abs();
        let swapped = unit(q).dot(right).abs() + unit(p).dot(down).abs();
        let (across, below) = if straight >= swapped { (p, q) } else { (q, p) };
        let flip = [unit(across).dot(right) < 0.0, unit(below).dot(down) < 0.0];
        let turn = |v: Vec3, back: bool| if back { -v } else { v };
        let r = turn(unit(across), flip[0]);
        let d = turn(g.step(below), flip[1]);
        // Down on the screen is perpendicular to right; a sheared volume stays sheared.
        let u = d - r * d.dot(r);
        let u = u / u.length();
        let n = [g.n()[across], g.n()[below]];
        let mut out = Self {
            axis,
            across,
            down: below,
            flip,
            right: r,
            under: u,
            n,
            size: (0.0, 0.0),
            along: (g.step(across).length(), 0.0),
            below: (d.dot(r), d.dot(u)),
            even: g.is_even(),
        };
        let ends = [-0.5, n[0] as f64 - 0.5, n[1] as f64 - 0.5];
        let last = out.raw(g, [ends[1], ends[2]]);
        let first = out.raw(g, [ends[0], ends[0]]);
        out.size = (
            n[0] as f64 * out.along.0,
            if out.even {
                n[1] as f64 * out.below.1
            } else {
                last.1 - first.1
            },
        );
        out
    }

    /// Patient directions of screen right and screen down.
    pub fn basis(&self) -> (Vec3, Vec3) {
        (self.right, self.under)
    }

    /// A place on the slice, first axis of [`contour::plane`] first, to columns and rows of the
    /// picture, counted from the center of its first pixel.
    pub fn cell(&self, p: Point) -> [f64; 2] {
        let [u, _] = contour::plane(self.axis);
        let c = if self.across == u { p } else { [p[1], p[0]] };
        [0, 1].map(|i| {
            if self.flip[i] {
                self.n[i] as f64 - 1.0 - c[i]
            } else {
                c[i]
            }
        })
    }

    /// The other way round; it is its own inverse but for the order of the axes.
    pub fn point(&self, cell: [f64; 2]) -> Point {
        let c = [0, 1].map(|i| {
            if self.flip[i] {
                self.n[i] as f64 - 1.0 - cell[i]
            } else {
                cell[i]
            }
        });
        let [u, _] = contour::plane(self.axis);
        if self.across == u { c } else { [c[1], c[0]] }
    }

    /// The voxel coordinates of a place on slice `at`.
    pub fn voxel(&self, p: Point, at: usize) -> [f64; 3] {
        let [u, v] = contour::plane(self.axis);
        let mut out = [at as f64; 3];
        out[u] = p[0];
        out[v] = p[1];
        out
    }

    pub fn flat(&self, voxel: [f64; 3]) -> Point {
        contour::plane(self.axis).map(|a| voxel[a])
    }

    fn raw(&self, g: &Grid, cell: [f64; 2]) -> (f64, f64) {
        if self.even {
            return (
                cell[0] * self.along.0 + cell[1] * self.below.0,
                cell[1] * self.below.1,
            );
        }
        let d = g.offset(self.voxel(self.point(cell), 0))
            - g.offset(self.voxel(self.point([0.0, 0.0]), 0));
        (d.dot(self.right), d.dot(self.under))
    }

    /// Millimeters on the screen from the middle of the picture.
    pub fn mm(&self, g: &Grid, cell: [f64; 2]) -> (f64, f64) {
        let c = self.raw(g, cell);
        let m = self.middle(g);
        (c.0 - m.0, c.1 - m.1)
    }

    fn middle(&self, g: &Grid) -> (f64, f64) {
        let end = [self.n[0] as f64 - 0.5, self.n[1] as f64 - 0.5];
        let (a, b) = (self.raw(g, [-0.5; 2]), self.raw(g, end));
        ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
    }

    pub fn cell_at(&self, g: &Grid, mm: (f64, f64)) -> [f64; 2] {
        let m = self.middle(g);
        let (x, y) = (mm.0 + m.0, mm.1 + m.1);
        if self.even {
            let row = y / self.below.1;
            return [(x - row * self.below.0) / self.along.0, row];
        }
        let base = g.offset(self.voxel(self.point([0.0, 0.0]), 0));
        let v = g.voxel(g.origin() + base + self.right * x + self.under * y);
        self.cell(self.flat(v))
    }

    /// Shape of the picture as a matrix from a rectangle of its size to the screen.
    pub fn slant(&self) -> [f64; 4] {
        if self.below.0.abs() < 1e-9 * self.below.1 {
            [1.0, 0.0, 0.0, 1.0]
        } else {
            [1.0, self.below.0 / self.below.1, 0.0, 1.0]
        }
    }
}

/// What of a picture is seen: its enlargement over the fitted one, and the place in the middle of
/// the view, millimeters from the middle of the picture. Both stay when the view changes its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub zoom: f64,
    pub center: (f64, f64),
}

impl Default for Look {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            center: (0.0, 0.0),
        }
    }
}

pub const ZOOM: (f64, f64) = (0.25, 40.0);

/// From millimeters of a plane to the screen, in points.
#[derive(Clone, Copy, Debug)]
pub struct Map {
    pub area: Rect,
    pub scale: f64,
    look: Look,
}

impl Map {
    pub fn new(area: Rect, p: &Plane, look: Look) -> Self {
        let fit = (area.width() / p.size.0).min(area.height() / p.size.1);
        Self {
            area,
            scale: (fit * look.zoom).max(1e-6),
            look,
        }
    }

    pub fn screen(&self, mm: (f64, f64)) -> (f64, f64) {
        let c = self.area.center();
        (
            c.0 + (mm.0 - self.look.center.0) * self.scale,
            c.1 + (mm.1 - self.look.center.1) * self.scale,
        )
    }

    pub fn mm(&self, at: (f64, f64)) -> (f64, f64) {
        let c = self.area.center();
        (
            (at.0 - c.0) / self.scale + self.look.center.0,
            (at.1 - c.1) / self.scale + self.look.center.1,
        )
    }

    /// Enlarges around a place that stays where it is.
    pub fn zoomed(&self, at: (f64, f64), factor: f64) -> Look {
        let mm = self.mm(at);
        let zoom = (self.look.zoom * factor).clamp(ZOOM.0, ZOOM.1);
        let k = self.look.zoom / zoom;
        Look {
            zoom,
            center: (
                mm.0 + (self.look.center.0 - mm.0) * k,
                mm.1 + (self.look.center.1 - mm.1) * k,
            ),
        }
    }

    pub fn moved(&self, by: (f64, f64)) -> Look {
        Look {
            center: (
                self.look.center.0 - by.0 / self.scale,
                self.look.center.1 - by.1 / self.scale,
            ),
            ..self.look
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grids() -> Vec<Grid> {
        let v = Vec3::new;
        vec![
            // Axial, coronal and sagittal acquisitions, a turned one and a sheared one.
            Grid::even(
                [40, 50, 30],
                v(-9.0, 4.0, 2.0),
                v(0.7, 0.0, 0.0),
                v(0.0, 0.7, 0.0),
                v(0.0, 0.0, 3.0),
            ),
            Grid::even(
                [40, 50, 30],
                v(-9.0, 4.0, 2.0),
                v(0.7, 0.0, 0.0),
                v(0.0, 0.0, -0.8),
                v(0.0, 3.0, 0.0),
            ),
            Grid::even(
                [40, 50, 30],
                v(-9.0, 4.0, 2.0),
                v(0.0, 0.7, 0.0),
                v(0.0, 0.0, -0.8),
                v(-2.0, 0.0, 0.0),
            ),
            Grid::even(
                [40, 50, 30],
                v(1.0, 4.0, 2.0),
                v(0.6, 0.3, 0.0),
                v(-0.3, 0.6, 0.0),
                v(0.0, 0.0, 2.0),
            ),
            Grid::even(
                [40, 50, 30],
                v(1.0, 4.0, 2.0),
                v(0.6, 0.0, 0.0),
                v(0.0, 0.6, 0.0),
                v(0.0, 0.5, 2.0),
            ),
            Grid::uneven(
                [40, 50, 5],
                v(1.0, 4.0, 2.0),
                v(0.6, 0.0, 0.0),
                v(0.0, 0.6, 0.0),
                v(0.0, 0.0, 1.0),
                vec![0.0, 2.0, 5.0, 6.0, 9.5],
            ),
        ]
    }

    #[test]
    fn the_views_show_the_patient_the_usual_way_whatever_was_acquired() {
        for (i, g) in grids().iter().enumerate() {
            let all = planes(g);
            let mut axes = all.clone().map(|p| p.axis);
            axes.sort_unstable();
            assert_eq!(axes, [0, 1, 2]);
            for (view, p) in View::FLAT.into_iter().zip(&all) {
                let (r, d) = p.basis();
                let labels = lean_mpr::labels::edge_labels(r, d);
                let first = labels.map(|l| l.chars().next().unwrap());
                let want = match view {
                    View::Axial => ['R', 'L', 'A', 'P'],
                    View::Coronal => ['R', 'L', 'S', 'I'],
                    _ => ['A', 'P', 'S', 'I'],
                };
                assert_eq!(first, want, "grid {i} {view:?}");
            }
        }
    }

    #[test]
    fn places_on_screen_and_voxels_belong_to_each_other_in_true_millimeters() {
        for g in &grids() {
            for p in &planes(g) {
                let look = Look {
                    zoom: 3.0,
                    center: (4.0, -2.0),
                };
                let map = Map::new(Rect::new(10.0, 20.0, 510.0, 420.0), p, look);
                let at = 2;
                let mut before: Option<((f64, f64), Vec3)> = None;
                for q in [[0.0, 0.0], [7.25, 3.5], [30.0, 1.0], [12.0, 3.9]] {
                    let voxel = p.voxel(q, at);
                    let s = map.screen(p.mm(g, p.cell(q)));
                    let back = p.point(p.cell_at(g, map.mm(s)));
                    assert!((back[0] - q[0]).abs() < 1e-9 && (back[1] - q[1]).abs() < 1e-9);
                    let w = g.world(voxel);
                    if let Some((s0, w0)) = before {
                        // Distances on screen are distances in the patient.
                        let seen = (s.0 - s0.0).hypot(s.1 - s0.1) / map.scale;
                        assert!((seen - (w - w0).length()).abs() < 1e-9);
                    }
                    before = Some((s, w));
                }
            }
        }
    }

    #[test]
    fn zooming_keeps_the_place_under_the_pointer_and_a_new_size_keeps_the_middle() {
        let g = &grids()[0];
        let p = &planes(g)[0];
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let map = Map::new(area, p, Look::default());
        let at = (77.0, 210.0);
        let next = Map::new(area, p, map.zoomed(at, 2.5));
        let (a, b) = (map.mm(at), next.mm(at));
        assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
        let other = Rect::new(50.0, 0.0, 900.0, 700.0);
        let wide = Map::new(other, p, next.look);
        let (a, b) = (next.mm(area.center()), wide.mm(other.center()));
        assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
    }

    #[test]
    fn every_layout_fills_the_area_and_survives_the_settings() {
        let area = Rect::new(0.0, 0.0, 1000.0, 800.0);
        for l in Layout::ALL {
            let mut p = Plan::of(l);
            assert_eq!(p.layout(), l);
            let sum: f64 = p
                .places(area)
                .iter()
                .map(|r| r.1.width() * r.1.height())
                .sum();
            assert!(sum > 0.98 * 800_000.0 && sum <= 800_000.0, "{l:?}");
            for s in p.splitters(area) {
                for to in [(-50.0, -50.0), (5000.0, 5000.0), (431.0, 377.0)] {
                    p.drag(&s, to);
                    assert!(
                        p.places(area)
                            .iter()
                            .all(|r| r.1.width() > 60.0 && r.1.height() > 60.0)
                    );
                }
            }
            let back = Plan::read(&p.text()).expect("the text is read again");
            assert_eq!(back.text(), p.text());
            assert_eq!(back.views, p.views);
        }
        for bad in [
            "",
            "quad acs3",
            "quad aacs 500 500 500",
            "one ac 500 500 500",
            "row acs 700 300 500",
            "quad acs3 1 2 3",
        ] {
            assert!(Plan::read(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_view_put_where_another_was_changes_places_with_it() {
        let mut p = Plan::default();
        p.put(View::Axial, View::Solid);
        assert_eq!(
            p.views,
            [View::Solid, View::Coronal, View::Sagittal, View::Axial]
        );
        assert_eq!(p.layout(), Layout::Custom);
        p.toggle_big(View::Coronal);
        assert_eq!(p.places(Rect::new(0.0, 0.0, 9.0, 9.0)).len(), 1);
        p.toggle_big(View::Coronal);
        assert_eq!(p.places(Rect::new(0.0, 0.0, 900.0, 900.0)).len(), 4);
        let mut one = Plan::of(Layout::Axial);
        one.put(View::Axial, View::Coronal);
        assert_eq!(one.layout(), Layout::Coronal);
    }
}
