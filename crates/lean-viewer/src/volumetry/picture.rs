//! The picture of a slice: gray values with the marked voxels over them.

use lean_volumetry::contour::{self, Point};
use lean_volumetry::grid::{Block, Grid};
use lean_volumetry::image::Image;
use lean_volumetry::mask::Mask;

use super::views::Plane;

/// How the voxels of a layer are filled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fill {
    Plain,
    /// Not agreed to yet, or only a preview.
    Striped,
    /// Taken away by a preview.
    Dotted,
}

#[derive(Clone)]
pub struct Layer {
    pub mask: Mask,
    pub color: [u8; 3],
    pub alpha: f32,
    pub fill: Fill,
    /// Width of the border line, points; 0: none.
    pub line: f32,
}

/// The border of a layer, in cells of the picture.
pub struct Border {
    pub color: [u8; 3],
    pub width: f32,
    pub dashed: bool,
    /// There are too many corners to draw.
    pub hidden: bool,
    pub lines: Vec<Vec<[f64; 2]>>,
}

impl Border {
    fn corners(&self) -> usize {
        self.lines.iter().map(Vec::len).sum()
    }
}

/// More corners than this are not drawn as lines: the picture of such a slice is filled anyway.
const MOST_CORNERS: usize = 60_000;
/// Longest side of a picture with slices of unequal distance.
const MOST_PIXELS: usize = 4096;

pub struct Picture {
    pub at: usize,
    /// Pixels of the texture.
    pub size: [usize; 2],
    /// The cell of each column and row of pixels. Not the same only for uneven slices.
    cells: [Vec<u32>; 2],
    /// One value for each cell.
    pub values: Vec<f32>,
    n: [usize; 2],
    /// One for each layer.
    pub borders: Vec<Border>,
    /// State of the marks and the look these pixels were made for.
    pub shown: Option<(u64, Tone)>,
    /// Four bytes for each cell, as they were made for these layers.
    rgba: Vec<u8>,
    layers: Vec<Layer>,
    tone: Option<Tone>,
}

/// Which pixels changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Fresh {
    None,
    /// Columns and rows; the bytes are those of [`Picture::part`].
    Part([std::ops::Range<usize>; 2]),
    All,
}

impl Layer {
    fn looks_like(&self, o: &Self) -> bool {
        (self.color, self.alpha, self.fill, self.line) == (o.color, o.alpha, o.fill, o.line)
    }
}

/// Window, inversion and the range that is highlighted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    pub window: (f64, f64),
    pub invert: bool,
    pub range: Option<(f64, f64, [u8; 3])>,
}

/// Where the bytes of a block of one slice lie in rows of the picture.
struct Lie {
    /// Columns and rows of the picture that the block covers.
    x: std::ops::Range<usize>,
    y: std::ops::Range<usize>,
    first: isize,
    step: [isize; 2],
}

impl Lie {
    fn new(p: &Plane, b: Block) -> Self {
        let stride = [1, b.n[0] as isize, (b.n[0] * b.n[1]) as isize];
        let mut first = 0;
        let mut step = [0; 2];
        let [x, y] = std::array::from_fn(|side| {
            let a = [p.across, p.down][side];
            let (lo, n) = (b.lo[a], b.n[a]);
            if p.flip[side] {
                first += (n as isize - 1) * stride[a];
                step[side] = -stride[a];
                p.n[side] - lo - n..p.n[side] - lo
            } else {
                step[side] = stride[a];
                lo..lo + n
            }
        });
        Self { x, y, first, step }
    }

    /// The index in the block of the first cell of a row; the next cell is `step[0]` further.
    fn row(&self, y: usize) -> isize {
        self.first + (y - self.y.start) as isize * self.step[1]
    }
}

/// From the order of [`contour::slice`] to rows of the picture.
fn turned(p: &Plane, from: &[f32], slice: Block) -> Vec<f32> {
    let l = Lie::new(p, slice);
    let mut out = Vec::with_capacity(from.len());
    for y in l.y.clone() {
        let first = l.row(y);
        out.extend((0..l.x.len() as isize).map(|x| from[(first + x * l.step[0]) as usize]));
    }
    out
}

/// Which cell every pixel along one side shows, with pixels of equal height.
fn spread(g: &Grid, p: &Plane, side: usize) -> Vec<u32> {
    let n = p.n[side];
    let axis = [p.across, p.down][side];
    if g.is_even() || axis != 2 {
        return (0..n as u32).collect();
    }
    let place = |c: f64| {
        let mm = p.mm(g, if side == 0 { [c, 0.0] } else { [0.0, c] });
        if side == 0 { mm.0 } else { mm.1 }
    };
    let (lo, hi) = (place(-0.5), place(n as f64 - 0.5));
    let least = (1..n)
        .map(|i| place(i as f64) - place(i as f64 - 1.0))
        .fold(f64::INFINITY, f64::min)
        .max(1e-3);
    let pixels = (((hi - lo) / least * 2.0).ceil() as usize).clamp(n, MOST_PIXELS);
    (0..pixels)
        .map(|i| {
            let mm = lo + (hi - lo) * (i as f64 + 0.5) / pixels as f64;
            let c = p.cell_at(g, if side == 0 { (mm, 0.0) } else { (0.0, mm) });
            c[side].round().clamp(0.0, n as f64 - 1.0) as u32
        })
        .collect()
}

impl Picture {
    pub fn new(i: Image<'_>, g: &Grid, p: &Plane, at: usize) -> Self {
        let cells = [0, 1].map(|s| spread(g, p, s));
        Self {
            at,
            size: [cells[0].len(), cells[1].len()],
            cells,
            values: turned(p, &i.slice(p.axis, at), contour::slice(g.n(), p.axis, at)),
            n: p.n,
            borders: Vec::new(),
            shown: None,
            rgba: Vec::new(),
            layers: Vec::new(),
            tone: None,
        }
    }

    pub fn value(&self, cell: [f64; 2]) -> Option<f32> {
        let c = cell.map(f64::round);
        let inside = c[0] >= 0.0 && c[1] >= 0.0;
        (inside && c[0] < self.n[0] as f64 && c[1] < self.n[1] as f64)
            .then(|| self.values[c[1] as usize * self.n[0] + c[0] as usize])
    }

    /// Brings the pixels and the borders up to date. Only tiles whose voxels changed are painted
    /// again: under a brush that is a small part of the slice.
    pub fn paint(&mut self, p: &Plane, tone: Tone, layers: Vec<Layer>) -> Fresh {
        let whole = |l: &Layer| contour::slice(l.mask.n(), p.axis, self.at);
        let same = self.tone == Some(tone)
            && self.layers.len() == layers.len()
            && self.layers.iter().zip(&layers).all(|(a, b)| a.looks_like(b))
            // With too many corners the lines depend on all layers before.
            && self.borders.iter().map(Border::corners).sum::<usize>() <= MOST_CORNERS;
        if !same {
            self.borders.clear();
            let mut corners = 0;
            for l in &layers {
                let b = border(p, l, self.at);
                corners += b.corners();
                self.borders.push(b);
                if corners > MOST_CORNERS
                    && let Some(b) = self.borders.last_mut()
                {
                    b.hidden = true;
                }
            }
            self.rgba = vec![255; self.values.len() * 4];
            (self.layers, self.tone) = (layers, Some(tone));
            self.fill(p, tone, [0..self.n[0], 0..self.n[1]]);
            return Fresh::All;
        }
        let mut fresh: Option<[std::ops::Range<usize>; 2]> = None;
        for (i, new) in layers.iter().enumerate() {
            let slice = whole(new);
            let b = cut(self.layers[i].mask.changed(&new.mask), slice);
            if b.is_empty() || self.layers[i].mask.read(b) == new.mask.read(b) {
                continue;
            }
            self.borders[i] = border(p, new, self.at);
            let l = Lie::new(p, b);
            fresh = Some(match fresh {
                None => [l.x, l.y],
                Some([x, y]) => [
                    x.start.min(l.x.start)..x.end.max(l.x.end),
                    y.start.min(l.y.start)..y.end.max(l.y.end),
                ],
            });
        }
        self.layers = layers;
        let mut corners = 0;
        for b in &mut self.borders {
            corners += b.corners();
            b.hidden = corners > MOST_CORNERS;
        }
        let Some(part) = fresh else {
            return Fresh::None;
        };
        self.fill(p, tone, part.clone());
        // Uneven slices have more pixels than cells.
        if self.size == self.n {
            Fresh::Part(part)
        } else {
            Fresh::All
        }
    }

    fn fill(&mut self, p: &Plane, tone: Tone, [xs, ys]: [std::ops::Range<usize>; 2]) {
        let w = self.n[0];
        for y in ys.clone() {
            let row = y * w + xs.start..y * w + xs.end;
            let out = &mut self.rgba[row.start * 4..row.end * 4];
            gray(&self.values[row], tone, out.as_chunks_mut::<4>().0);
        }
        // The voxels of these cells.
        let mut b = Block::default();
        b.lo[p.axis] = self.at;
        b.n[p.axis] = 1;
        for (side, r) in [&xs, &ys].into_iter().enumerate() {
            let a = [p.across, p.down][side];
            b.n[a] = r.len();
            b.lo[a] = if p.flip[side] {
                self.n[side] - r.end
            } else {
                r.start
            };
        }
        let lie = Lie::new(p, b);
        for l in self.layers.iter().filter(|l| l.alpha > 0.0) {
            let set = l.mask.read(b);
            if !set.contains(&1) {
                continue;
            }
            for y in ys.clone() {
                let row = &mut self.rgba[(y * w + xs.start) * 4..(y * w + xs.end) * 4];
                let mut at = lie.row(y);
                for (x, px) in xs.clone().zip(row.as_chunks_mut::<4>().0) {
                    let on = set[at as usize];
                    at += lie.step[0];
                    if on == 0 {
                        continue;
                    }
                    let part = match l.fill {
                        Fill::Plain => 1.0,
                        Fill::Striped => [1.0, 1.0, 0.25, 0.25][(x + y) % 4],
                        Fill::Dotted => [1.0, 0.0][(x + y) % 2],
                    };
                    mix(px, l.color, l.alpha * part);
                }
            }
        }
    }

    /// Four bytes for each pixel.
    pub fn pixels(&self) -> std::borrow::Cow<'_, [u8]> {
        if self.size == self.n {
            return (&self.rgba).into();
        }
        let mut wide = Vec::with_capacity(self.size[0] * self.size[1] * 4);
        for y in &self.cells[1] {
            for x in &self.cells[0] {
                let at = (*y as usize * self.n[0] + *x as usize) * 4;
                wide.extend_from_slice(&self.rgba[at..at + 4]);
            }
        }
        wide.into()
    }

    /// The bytes of some columns and rows.
    pub fn part(&self, [xs, ys]: &[std::ops::Range<usize>; 2]) -> Vec<u8> {
        let mut out = Vec::with_capacity(xs.len() * ys.len() * 4);
        for y in ys.clone() {
            let row = y * self.n[0];
            out.extend_from_slice(&self.rgba[(row + xs.start) * 4..(row + xs.end) * 4]);
        }
        out
    }
}

/// What two blocks have in common.
fn cut(a: Block, b: Block) -> Block {
    let lo: [usize; 3] = std::array::from_fn(|i| a.lo[i].max(b.lo[i]));
    let (x, y) = (a.end(), b.end());
    Block {
        lo,
        n: std::array::from_fn(|i| x[i].min(y[i]).saturating_sub(lo[i])),
    }
}

/// The lines around a layer in a slice. Only the box around its voxels is looked at.
fn border(p: &Plane, l: &Layer, at: usize) -> Border {
    let mut out = Border {
        color: l.color,
        width: l.line,
        dashed: l.fill != Fill::Plain,
        hidden: false,
        lines: Vec::new(),
    };
    if l.line <= 0.0 {
        return out;
    }
    let b = (l.mask)
        .within(contour::slice(l.mask.n(), p.axis, at))
        .bounds();
    if b.is_empty() {
        return out;
    }
    let [u, v] = contour::plane(p.axis);
    let from = [b.lo[u] as f64, b.lo[v] as f64];
    let place = |q: Point| p.cell([q[0] + from[0], q[1] + from[1]]);
    out.lines = contour::trace(&l.mask.read(b), [b.n[u], b.n[v]])
        .into_iter()
        .map(|l| l.into_iter().map(place).collect())
        .collect();
    out
}

fn mix(px: &mut [u8; 4], color: [u8; 3], a: f32) {
    for i in 0..3 {
        px[i] = (f32::from(px[i]) + (f32::from(color[i]) - f32::from(px[i])) * a) as u8;
    }
}

fn gray(values: &[f32], tone: Tone, out: &mut [[u8; 4]]) {
    let (level, width) = (tone.window.0 as f32, tone.window.1.max(1e-6) as f32);
    let low = level - width / 2.0;
    let k = 255.0 / width;
    for (px, v) in out.iter_mut().zip(values) {
        // Padding stays black, also when inverted.
        let g = if v.is_nan() {
            0
        } else {
            let g = ((v - low) * k).clamp(0.0, 255.0) as u8;
            if tone.invert { 255 - g } else { g }
        };
        *px = [g, g, g, 255];
    }
    if let Some((lo, hi, color)) = tone.range {
        for (px, v) in out.iter_mut().zip(values) {
            if f64::from(*v) >= lo && f64::from(*v) <= hi {
                mix(px, color, 0.55);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::views::planes;
    use super::*;
    use lean_geometry::Vec3;
    use lean_volume::Mapping;
    use lean_volumetry::mask::Edit;

    const PLAIN: Tone = Tone {
        window: (128.0, 256.0),
        invert: false,
        range: None,
    };

    fn mapping() -> Mapping {
        Mapping {
            slope: 1.0,
            intercept: 0.0,
            signed: false,
            padding: None,
        }
    }

    #[test]
    fn a_marked_voxel_is_colored_at_the_place_where_it_is_drawn() {
        let v = Vec3::new;
        let n = [9, 7, 5];
        let grids = [
            Grid::even(
                n,
                v(0.0, 0.0, 0.0),
                v(1.0, 0.0, 0.0),
                v(0.0, 1.0, 0.0),
                v(0.0, 0.0, 2.0),
            ),
            Grid::even(
                n,
                v(0.0, 0.0, 0.0),
                v(0.0, 1.0, 0.0),
                v(0.0, 0.0, -1.0),
                v(-2.0, 0.0, 0.0),
            ),
            Grid::uneven(
                n,
                v(0.0, 0.0, 0.0),
                v(1.0, 0.0, 0.0),
                v(0.0, 1.0, 0.0),
                v(0.0, 0.0, 1.0),
                vec![0.0, 1.0, 3.0, 7.0, 8.0],
            ),
        ];
        let codes = vec![0u16; 9 * 7 * 5];
        let maps = vec![mapping(); 5];
        let image = Image::new(n, &codes, &maps);
        let voxel = [6, 2, 3];
        let mut e = Edit::new(&Mask::new(n));
        e.set(voxel, true);
        let mask = e.finish();
        for g in &grids {
            for p in &planes(g) {
                let mut pic = Picture::new(image, g, p, voxel[p.axis]);
                let layer = Layer {
                    mask: mask.clone(),
                    color: [255, 0, 0],
                    alpha: 1.0,
                    fill: Fill::Plain,
                    line: 1.0,
                };
                assert_eq!(pic.paint(p, PLAIN, vec![layer]), Fresh::All);
                let rgba = pic.pixels();
                let cell = p.cell(p.flat(voxel.map(|c| c as f64)));
                let mut hits = 0;
                for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
                    if px[0] == 255 {
                        hits += 1;
                        // The pixel lies over the voxel, in millimeters.
                        let part = [
                            ((i % pic.size[0]) as f64 + 0.5) / pic.size[0] as f64,
                            ((i / pic.size[0]) as f64 + 0.5) / pic.size[1] as f64,
                        ];
                        let mm = ((part[0] - 0.5) * p.size.0, (part[1] - 0.5) * p.size.1);
                        let c = p.cell_at(g, mm);
                        for s in 0..2 {
                            assert!((c[s] - cell[s]).abs() <= 0.5 + 1e-6, "{c:?} {cell:?}");
                        }
                    }
                }
                assert!(hits > 0);
                assert_eq!(pic.borders[0].lines.len(), 1);
                for q in &pic.borders[0].lines[0] {
                    assert!((q[0] - cell[0]).abs() <= 0.51 && (q[1] - cell[1]).abs() <= 0.51);
                }
            }
        }
    }

    /// Painting only what changed gives the pixels and lines of a picture made at once.
    #[test]
    fn a_part_painted_again_is_like_the_whole() {
        let v = Vec3::new;
        let n = [150, 90, 21];
        let mut seed = 5u64;
        let mut pick = |most: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % most
        };
        let codes: Vec<u16> = (0..n.iter().product()).map(|_| pick(256) as u16).collect();
        let maps = vec![mapping(); n[2]];
        let image = Image::new(n, &codes, &maps);
        let heights = (0..n[2]).map(|i| i as f64 + (i % 3) as f64 * 0.2).collect();
        let (o, x, y) = (v(0.0, 0.0, 0.0), v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0));
        let grids = [
            Grid::even(n, o, x, y, v(0.0, 0.0, 2.0)),
            Grid::even(n, o, v(0.0, 1.0, 0.0), v(0.0, 0.0, -1.0), v(-2.0, 0.0, 0.0)),
            Grid::uneven(n, o, x, y, v(0.0, 0.0, 1.0), heights),
        ];
        let tone = Tone {
            range: Some((20.0, 60.0, [0, 0, 255])),
            ..PLAIN
        };
        let (mut parts, mut none) = (0, 0);
        for g in &grids {
            for p in &planes(g) {
                let at = n[p.axis] / 2;
                let mut pic = Picture::new(image, g, p, at);
                let layer = |fill, color| Layer {
                    mask: Mask::new(n),
                    color,
                    alpha: 0.4,
                    fill,
                    line: 1.0,
                };
                let mut layers = vec![
                    layer(Fill::Plain, [255, 0, 0]),
                    layer(Fill::Striped, [0, 255, 0]),
                    layer(Fill::Dotted, [9, 200, 255]),
                ];
                pic.paint(p, tone, layers.clone());
                for step in 0..25 {
                    let l = &mut layers[pick(3)];
                    let mut e = Edit::new(&l.mask);
                    let from: [usize; 3] = std::array::from_fn(|a| pick(n[a]));
                    for _ in 0..200 {
                        let q = std::array::from_fn(|a| (from[a] + pick(9)).min(n[a] - 1));
                        e.set(q, step % 4 != 3);
                    }
                    l.mask = e.finish();
                    let before = pic.pixels().into_owned();
                    let fresh = pic.paint(p, tone, layers.clone());
                    let mut whole = Picture::new(image, g, p, at);
                    whole.paint(p, tone, layers.clone());
                    assert!(pic.pixels() == whole.pixels(), "step {step}");
                    for (a, b) in pic.borders.iter().zip(&whole.borders) {
                        assert_eq!(a.lines, b.lines);
                    }
                    match &fresh {
                        Fresh::None => {
                            none += 1;
                            assert!(before == *pic.pixels());
                        }
                        Fresh::Part(r) => {
                            parts += 1;
                            // The bytes of the part, put into the old picture, give the new one.
                            let mut old = before;
                            for (row, y) in pic.part(r).chunks(r[0].len() * 4).zip(r[1].clone()) {
                                let at = (y * pic.size[0] + r[0].start) * 4;
                                old[at..at + row.len()].copy_from_slice(row);
                            }
                            assert!(old == *pic.pixels());
                        }
                        Fresh::All => assert!(!g.is_even()),
                    }
                }
            }
        }
        assert!(parts > 20 && none > 20, "{parts} {none}");
    }
}
