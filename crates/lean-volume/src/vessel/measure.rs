//! Numbers of a closed contour in its own plane, mm. Nothing here knows a screen or a zoom.

pub type Point = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measures {
    /// mm².
    pub area: f64,
    /// Diameter of the circle of the same area, `2·√(A/π)`.
    pub equivalent: f64,
    /// Smallest distance between two parallel lines that hold the contour (minimum Feret).
    pub feret_min: f64,
    /// Greatest distance between two points of the contour (maximum Feret).
    pub feret_max: f64,
    pub centre: Point,
}

fn cross(o: Point, a: Point, b: Point) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Signed area (counter-clockwise positive) and centroid.
fn moments(p: &[Point]) -> (f64, Point) {
    let (mut a, mut x, mut y) = (0.0, 0.0, 0.0);
    let o = p[0];
    for i in 1..p.len().saturating_sub(1) {
        let c = cross(o, p[i], p[i + 1]) / 2.0;
        a += c;
        x += c * (o[0] + p[i][0] + p[i + 1][0]) / 3.0;
        y += c * (o[1] + p[i][1] + p[i + 1][1]) / 3.0;
    }
    if a.abs() < 1e-12 {
        (0.0, o)
    } else {
        (a, [x / a, y / a])
    }
}

/// How far each point lies from the center, as a ratio to the ellipse with the same moments: about
/// 1 for any ellipse, more where something leaves its side.
pub fn bulge(p: &[Point]) -> Vec<f64> {
    let (area, c) = moments(p);
    if area.abs() < 1e-9 {
        return vec![f64::MAX; p.len()];
    }
    let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
    for i in 0..p.len() {
        let q = |i: usize| [p[i % p.len()][0] - c[0], p[i % p.len()][1] - c[1]];
        let (a, b) = (q(i), q(i + 1));
        let w = (a[0] * b[1] - a[1] * b[0]) / 12.0;
        xx += w * (a[0] * a[0] + a[0] * b[0] + b[0] * b[0]);
        yy += w * (a[1] * a[1] + a[1] * b[1] + b[1] * b[1]);
        xy += w * (2.0 * a[0] * a[1] + a[0] * b[1] + b[0] * a[1] + 2.0 * b[0] * b[1]) / 2.0;
    }
    let (xx, yy, xy) = (xx / area, yy / area, xy / area);
    let det = xx * yy - xy * xy;
    if det <= 1e-12 {
        return vec![f64::MAX; p.len()];
    }
    // A point of the ellipse has qᵀ·C⁻¹·q = 4.
    p.iter()
        .map(|p| {
            let (x, y) = (p[0] - c[0], p[1] - c[1]);
            ((yy * x * x - 2.0 * xy * x * y + xx * y * y) / det / 4.0).sqrt()
        })
        .collect()
}

fn hull(p: &[Point]) -> Vec<Point> {
    let mut p = p.to_vec();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    p.dedup();
    let mut out: Vec<Point> = Vec::new();
    for pass in 0..2 {
        let base = out.len();
        let add = |q: Point, out: &mut Vec<Point>| {
            while out.len() >= base + 2 && cross(out[out.len() - 2], out[out.len() - 1], q) <= 0.0 {
                out.pop();
            }
            out.push(q);
        };
        if pass == 0 {
            p.iter().for_each(|q| add(*q, &mut out));
        } else {
            p.iter().rev().for_each(|q| add(*q, &mut out));
        }
        out.pop();
    }
    out
}

/// Whether two edges of the closed line cross.
pub fn crosses_itself(p: &[Point]) -> bool {
    let n = p.len();
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        for j in i + 2..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let (c, d) = (p[j], p[(j + 1) % n]);
            if cross(a, b, c) * cross(a, b, d) < 0.0 && cross(c, d, a) * cross(c, d, b) < 0.0 {
                return true;
            }
        }
    }
    false
}

pub fn inside(p: &[Point], at: Point) -> bool {
    let mut odd = false;
    for (i, a) in p.iter().enumerate() {
        let b = p[(i + 1) % p.len()];
        if (a[1] > at[1]) != (b[1] > at[1])
            && at[0] < (b[0] - a[0]) * (at[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            odd = !odd;
        }
    }
    odd
}

/// `None` for a contour that does not enclose one area.
pub fn of(p: &[Point]) -> Option<Measures> {
    if p.len() < 3 || p.iter().flatten().any(|x| !x.is_finite()) || crosses_itself(p) {
        return None;
    }
    let (area, centre) = moments(p);
    let area = area.abs();
    let h = hull(p);
    if area < 1e-6 || h.len() < 3 {
        return None;
    }
    let mut most: f64 = 0.0;
    for (i, a) in h.iter().enumerate() {
        for b in &h[i + 1..] {
            most = most.max((a[0] - b[0]).hypot(a[1] - b[1]));
        }
    }
    // The narrowest pair of lines always lies along an edge of the hull.
    let mut least = f64::MAX;
    for i in 0..h.len() {
        let (a, b) = (h[i], h[(i + 1) % h.len()]);
        let edge = (a[0] - b[0]).hypot(a[1] - b[1]);
        if edge > 1e-9 {
            let far = h.iter().map(|q| cross(a, b, *q) / edge).fold(0.0, f64::max);
            least = least.min(far);
        }
    }
    Some(Measures {
        area,
        equivalent: 2.0 * (area / std::f64::consts::PI).sqrt(),
        feret_min: least,
        feret_max: most,
        centre,
    })
}

/// Percentage by which `seen` is smaller than `reference`; negative when it is larger.
pub fn reduction(seen: f64, reference: f64) -> Option<f64> {
    (seen.is_finite() && seen >= 0.0 && reference.is_finite() && reference > 1e-6)
        .then(|| 100.0 * (1.0 - seen / reference))
}

pub fn ellipse(centre: Point, a: f64, b: f64, turn: f64, n: usize) -> Vec<Point> {
    let (sin, cos) = turn.sin_cos();
    (0..n)
        .map(|i| {
            let (s, c) = (std::f64::consts::TAU * i as f64 / n as f64).sin_cos();
            let (x, y) = (a * c, b * s);
            [centre[0] + x * cos - y * sin, centre[1] + x * sin + y * cos]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    #[test]
    fn two_ideal_circles_give_half_the_diameter_and_a_quarter_of_the_area() {
        let of = |d: f64| of(&ellipse([1.0, -2.0], d / 2.0, d / 2.0, 0.0, 720)).unwrap();
        let (big, small) = (of(8.0), of(4.0));
        assert!((big.area - 16.0 * PI).abs() < 0.01 && (big.equivalent - 8.0).abs() < 0.001);
        assert!((big.feret_min - 8.0).abs() < 0.001 && (big.feret_max - 8.0).abs() < 0.001);
        let d = reduction(small.equivalent, big.equivalent).unwrap();
        let a = reduction(small.area, big.area).unwrap();
        assert!(
            (d - 50.0).abs() < 0.01 && (a - 75.0).abs() < 0.01,
            "{d} {a}"
        );
        // Growth is told as it is, and nothing is told without a reference.
        assert!((reduction(8.0, 4.0).unwrap() + 100.0).abs() < 1e-9);
        assert!(reduction(4.0, 0.0).is_none() && reduction(f64::NAN, 4.0).is_none());
    }

    #[test]
    fn a_turned_ellipse_shows_its_axes_as_feret_diameters() {
        for turn in [0.0, 0.4, 1.1, 2.9] {
            let m = of(&ellipse([3.0, 3.0], 5.0, 2.0, turn, 720)).unwrap();
            assert!((m.feret_max - 10.0).abs() < 0.002 && (m.feret_min - 4.0).abs() < 0.002);
            assert!((m.area - 10.0 * PI).abs() < 0.01);
            assert!((m.equivalent - 2.0 * 10f64.sqrt()).abs() < 0.001);
            assert!((m.centre[0] - 3.0).abs() < 1e-6 && (m.centre[1] - 3.0).abs() < 1e-6);
            let b = bulge(&ellipse([3.0, 3.0], 5.0, 2.0, turn, 720));
            assert!(b.iter().all(|b| (b - 1.0).abs() < 1e-3), "{b:?}");
        }
        // The direction of drawing does not matter; a dent does not widen the Feret diameters.
        let mut p = ellipse([0.0, 0.0], 5.0, 5.0, 0.0, 100);
        p.reverse();
        p[25] = [0.0, 1.0];
        let m = of(&p).unwrap();
        assert!(m.area > 0.0 && m.feret_min > 9.9);
    }

    #[test]
    fn a_line_that_encloses_nothing_has_no_numbers() {
        assert!(of(&[[0.0, 0.0], [1.0, 0.0]]).is_none());
        assert!(of(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]]).is_none());
        let eight = [[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0]];
        assert!(crosses_itself(&eight) && of(&eight).is_none());
        assert!(inside(&ellipse([0.0, 0.0], 2.0, 1.0, 0.0, 50), [1.5, 0.0]));
        assert!(!inside(&ellipse([0.0, 0.0], 2.0, 1.0, 0.0, 50), [0.0, 1.5]));
    }
}
