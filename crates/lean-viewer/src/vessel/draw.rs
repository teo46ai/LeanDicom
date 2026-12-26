//! Lines drawn by hand on a section, in its own millimeters.

use lean_volume::vessel::measure;

use super::state::closed;

type Point = [f64; 2];

fn gap(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn length(p: &[Point]) -> f64 {
    p.windows(2).map(|w| gap(w[0], w[1])).sum()
}

/// The line in equal steps: fast pointer moves leave no long straight pieces behind, and
/// trembling within a step is gone. The first point is exactly the first one given.
pub fn tidy(line: &[Point], step: f64) -> Vec<Point> {
    let real: Vec<Point> = line
        .iter()
        .copied()
        .filter(|p| p[0].is_finite() && p[1].is_finite())
        .collect();
    let Some(first) = real.first().copied() else {
        return Vec::new();
    };
    let step = step.max(1e-3);
    let mut out = vec![first];
    let mut left = step;
    for w in real.windows(2) {
        let d = gap(w[0], w[1]);
        let mut done = 0.0;
        while d - done >= left {
            done += left;
            let f = done / d;
            out.push([
                w[0][0] + (w[1][0] - w[0][0]) * f,
                w[0][1] + (w[1][1] - w[0][1]) * f,
            ]);
            left = step;
        }
        left -= d - done;
    }
    out
}

/// What a finished stroke is.
#[derive(Clone, Debug, PartialEq)]
pub enum Stroke {
    /// A new outline.
    Loop(Vec<Point>),
    /// The old outline with one stretch drawn again.
    Arc(Vec<Point>),
    /// Nothing: the old outline stays. The text says why.
    No(&'static str),
}

pub const SHORT: &str = "The line is too short; go around the lumen.";
pub const OPEN: &str = "The line did not close; its ends are far apart. The old contour was kept.";
pub const FLAT: &str = "The line does not enclose an area. The old contour was kept.";
pub const BESIDE: &str = "The line does not enclose the centerline. The old contour was kept.";
pub const CROSSED: &str = "The line intersects itself. The old contour was kept.";

fn nearest(old: &[Point], p: Point) -> (usize, f64) {
    old.iter()
        .enumerate()
        .map(|(i, q)| (i, gap(*q, p)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((0, f64::MAX))
}

/// The join from the end of a stroke back to its start: leaves along the direction the stroke
/// ended with and arrives along the one it began with.
pub fn join(p: &[Point]) -> Vec<Point> {
    let n = p.len();
    if n < 3 {
        return Vec::new();
    }
    let (a, b) = (p[n - 1], p[0]);
    let d = gap(a, b);
    let unit = |from: Point, to: Point| {
        let l = gap(from, to).max(1e-9);
        [(to[0] - from[0]) / l * d, (to[1] - from[1]) / l * d]
    };
    let k = (n / 8).clamp(1, 6);
    let (out, into) = (unit(p[n - 1 - k], a), unit(b, p[k]));
    (1..8)
        .map(|i| {
            let t = f64::from(i) / 8.0;
            let (t2, t3) = (t * t, t * t * t);
            let h = [
                2.0 * t3 - 3.0 * t2 + 1.0,
                t3 - 2.0 * t2 + t,
                -2.0 * t3 + 3.0 * t2,
                t3 - t2,
            ];
            [
                h[0] * a[0] + h[1] * out[0] + h[2] * b[0] + h[3] * into[0],
                h[0] * a[1] + h[1] * out[1] + h[2] * b[1] + h[3] * into[1],
            ]
        })
        .collect()
}

/// Reads a stroke. `reach` is how near to the old outline counts as on it and `fine` the size of
/// a voxel in the section, both in mm.
pub fn read(line: &[Point], old: Option<&[Point]>, reach: f64, fine: f64) -> Stroke {
    let p = tidy(line, (fine * 0.25).clamp(0.05, 0.3));
    let total = length(&p);
    if p.len() < 4 || total < (3.0 * fine).max(1.0) {
        return Stroke::No(SHORT);
    }
    let (first, last) = (p[0], p[p.len() - 1]);
    let ends = gap(first, last);
    // From the old outline back to it, and not a round of its own: one stretch drawn again.
    if let Some(old) = old.filter(|o| o.len() >= 8) {
        let (a, b) = (nearest(old, first), nearest(old, last));
        if a.1 <= reach && b.1 <= reach && ends > 0.3 * total && a.0 != b.0 {
            let n = old.len();
            let ahead = (b.0 + n - a.0) % n;
            // The shorter way round is the one that was drawn again.
            let mut out: Vec<Point> = Vec::new();
            if ahead <= n / 2 {
                out.extend((0..=n - ahead).map(|k| old[(b.0 + k) % n]));
                out.extend(p.iter().copied());
            } else {
                out.extend((0..=ahead).map(|k| old[(a.0 + k) % n]));
                out.extend(p.iter().rev().copied());
            }
            // Drawn more than twice as long as what it replaces: a jump, not a correction.
            let gone: f64 = {
                let m = ahead.min(n - ahead);
                let from = if ahead <= n / 2 { a.0 } else { b.0 };
                (0..m)
                    .map(|k| gap(old[(from + k) % n], old[(from + k + 1) % n]))
                    .sum()
            };
            if total > 2.5 * gone + 4.0 * reach {
                return Stroke::No(
                    "The new part is much longer than the part it replaces. The old \
                                   contour was kept.",
                );
            }
            return match closed(&out) {
                Some(c) if measure::crosses_itself(&c) => Stroke::No(CROSSED),
                Some(c) if !measure::inside(&c, [0.0; 2]) => Stroke::No(BESIDE),
                Some(c) => Stroke::Arc(c),
                None => Stroke::No(CROSSED),
            };
        }
    }
    // Closed by the user or nearly so. A wide gap is not bridged.
    if ends > (0.25 * total).max(reach) {
        return Stroke::No(OPEN);
    }
    let mut all = p.clone();
    if ends > reach {
        all.extend(join(&p));
    }
    let Some(c) = closed(&all) else {
        return Stroke::No(SHORT);
    };
    if measure::crosses_itself(&c) {
        return Stroke::No(CROSSED);
    }
    // A stroke there and back, or a straight one, has length and no inside.
    let area = measure::of(&c).map_or(0.0, |m| m.area);
    let round = length(&c) + gap(c[0], c[c.len() - 1]);
    if area < (2.0 * fine).powi(2) || 4.0 * std::f64::consts::PI * area < 0.2 * round * round {
        return Stroke::No(FLAT);
    }
    // The lumen is the one the center line runs through.
    if !measure::inside(&c, [0.0; 2]) {
        return Stroke::No(BESIDE);
    }
    Stroke::Loop(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(r: f64, from: f64, to: f64, n: usize) -> Vec<Point> {
        (0..=n)
            .map(|i| {
                let a = from + (to - from) * i as f64 / n as f64;
                [r * a.cos(), r * a.sin()]
            })
            .collect()
    }

    const TAU: f64 = std::f64::consts::TAU;

    #[test]
    fn a_fast_stroke_has_no_breaks_and_starts_where_it_was_pressed() {
        // Twelve pointer places for a whole round: 2 mm apart.
        let fast = ring(4.0, 0.3, 0.3 + TAU, 12);
        let p = tidy(&fast, 0.15);
        assert_eq!(p[0], fast[0]);
        assert!(p.windows(2).all(|w| gap(w[0], w[1]) < 0.16));
        assert!(p.iter().all(|q| q[0].is_finite() && q[1].is_finite()));
        let Stroke::Loop(c) = read(&fast, None, 0.5, 0.6) else {
            panic!()
        };
        let m = measure::of(&c).unwrap();
        // A twelve-sided ring of radius 4: 48 mm² less the corners.
        assert!((m.area - 48.0).abs() < 1.0, "{}", m.area);
        // Not a number, and the (0,0) of an empty buffer, do not get in.
        let mut dirty = fast.clone();
        dirty.insert(3, [f64::NAN, 0.0]);
        assert_eq!(tidy(&dirty, 0.15).len(), p.len());
        assert!(tidy(&[], 0.15).is_empty());
    }

    #[test]
    fn what_is_not_an_outline_does_not_become_one() {
        let (reach, fine) = (0.5, 0.6);
        assert_eq!(read(&[[1.0, 1.0]], None, reach, fine), Stroke::No(SHORT));
        // A click with a trembling hand.
        let tremble: Vec<Point> = (0..30)
            .map(|i| [1.0 + 0.02 * f64::from(i % 3), 1.0 - 0.02 * f64::from(i % 2)])
            .collect();
        assert_eq!(read(&tremble, None, reach, fine), Stroke::No(SHORT));
        // A straight stroke.
        let straight: Vec<Point> = (0..40).map(|i| [f64::from(i) * 0.2, 0.0]).collect();
        assert_eq!(read(&straight, None, reach, fine), Stroke::No(OPEN));
        // There and back along the same line.
        let mut back = straight.clone();
        back.extend(straight.iter().rev().map(|p| [p[0], 0.05]));
        assert!(matches!(read(&back, None, reach, fine), Stroke::No(_)));
        // A figure of eight.
        let eight: Vec<Point> = (0..=80)
            .map(|i| {
                let a = TAU * f64::from(i) / 80.0;
                [4.0 * a.sin(), 3.0 * (2.0 * a).sin()]
            })
            .collect();
        assert_eq!(read(&eight, None, reach, fine), Stroke::No(CROSSED));
        // Three quarters of a round: the gap is too wide to be closed for the user.
        let open = ring(4.0, 0.0, 0.7 * TAU, 60);
        assert_eq!(read(&open, None, reach, fine), Stroke::No(OPEN));
    }

    #[test]
    fn a_small_gap_is_closed_along_the_ends_of_the_stroke() {
        // 330° of a ring: a gap of 2.1 mm in a round of 25 mm.
        let most = ring(4.0, 0.0, TAU * 330.0 / 360.0, 80);
        let Stroke::Loop(c) = read(&most, None, 0.5, 0.6) else {
            panic!()
        };
        let m = measure::of(&c).unwrap();
        // The join follows the curve: close to the full circle, not a chord cut off.
        assert!((m.area - 50.27).abs() < 0.8, "{}", m.area);
    }

    #[test]
    fn a_stretch_between_two_places_of_the_old_outline_is_drawn_again() {
        let old = measure::ellipse([0.0; 2], 4.0, 4.0, 0.0, 96);
        // A dent drawn from 20° to 70°: inwards to radius 3.
        let dent: Vec<Point> = (0..=40)
            .map(|i| {
                let t = f64::from(i) / 40.0;
                let a = (20.0 + 50.0 * t).to_radians();
                let r = 4.0 - (std::f64::consts::PI * t).sin();
                [r * a.cos(), r * a.sin()]
            })
            .collect();
        let Stroke::Arc(c) = read(&dent, Some(&old), 0.5, 0.6) else {
            panic!()
        };
        let m = measure::of(&c).unwrap();
        // Smaller than the circle by the dent, and the far side untouched.
        assert!((46.0..49.5).contains(&m.area), "{}", m.area);
        let far = c
            .iter()
            .map(|p| gap(*p, [-4.0, 0.0]))
            .fold(f64::MAX, f64::min);
        assert!(far < 0.15, "{far}");
        // The same stroke the other way round gives the same outline.
        let turned: Vec<Point> = dent.iter().rev().copied().collect();
        let Stroke::Arc(d) = read(&turned, Some(&old), 0.5, 0.6) else {
            panic!()
        };
        assert!((measure::of(&d).unwrap().area - m.area).abs() < 0.2);
        // A stroke that starts on the outline and runs across the lumen and far around is refused.
        let wild: Vec<Point> = (0..=60)
            .map(|i| {
                let t = f64::from(i) / 60.0;
                let a = (20.0 + 40.0 * t).to_radians();
                let r = 4.0 + 9.0 * (std::f64::consts::PI * t).sin();
                [r * a.cos(), r * a.sin()]
            })
            .collect();
        assert!(matches!(read(&wild, Some(&old), 0.5, 0.6), Stroke::No(_)));
    }
}
