//! The lumen edge in a plane across the line. Rays leave the center; on each the edge is where the
//! value has gone half the way from the lumen to what lies just outside, so a neighbor of any
//! density gives its own half. Rays that never find an outside are open: a few are bridged, more
//! make the section unmeasurable. No circle or ellipse is assumed.

use std::f64::consts::TAU;

use super::curve::Frame;
use super::measure::{self, Measures, Point};
use super::sampler::Sampler;

pub const RAYS: usize = 72;

/// What bright and dark mean around this vessel, taken from the picture at the chosen points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub lumen: f64,
    pub ground: f64,
    pub noise: f64,
}

impl Level {
    pub fn contrast(&self) -> f64 {
        self.lumen - self.ground
    }
    /// Too little to tell a lumen from its surroundings.
    pub fn weak(&self) -> bool {
        let least = 70f64.max(3.0 * self.noise);
        self.contrast().is_nan() || self.contrast() < least
    }
}

/// Why a section has no numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    /// The lumen does not stand out from its surroundings.
    Contrast,
    /// Samples are missing: the edge of the volume or padding.
    OffData,
    /// The bright area goes on: a branch or a touching structure.
    Open,
    /// Smaller than the voxels can show.
    TooSmall,
    /// The closed area does not hold the line.
    OffCentre,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub contour: Vec<Point>,
    pub measures: Measures,
    /// Fewer than four voxels across: the size of a voxel decides part of the result.
    pub coarse: bool,
    /// Part of the edge is that of something denser (calcium, bone, metal).
    pub dense: bool,
    pub bridged: usize,
}

enum Ray {
    Edge(f64),
    Dense(f64),
    Open,
    Off,
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let m = v.len() / 2;
    *v.select_nth_unstable_by(m, f64::total_cmp).1
}

/// Voxel size within the plane, the larger of the two directions.
pub fn resolution(s: &Sampler, f: &Frame) -> f64 {
    s.extent(f.u).max(s.extent(f.v))
}

/// Looks for the edge around `f.p`; `guess` is a rough radius in mm.
pub fn find(s: &Sampler, f: &Frame, guess: f64, level: &Level) -> Result<Found, Issue> {
    if level.weak() {
        return Err(Issue::Contrast);
    }
    let mut centre = [0.0; 2];
    let mut guess = guess.clamp(0.3, 40.0);
    // To the middle of the lumen first, by the middles of opposite rays: their median is not
    // drawn into a side branch the way a center of area is.
    let mut cast = Cast::new(s, f, centre, guess, level)?;
    for _ in 0..5 {
        let (shift, radius) = cast.middle();
        guess = radius.unwrap_or(guess).clamp(0.3, 40.0);
        let to = [centre[0] + shift[0], centre[1] + shift[1]];
        let small = shift[0].hypot(shift[1]) < 0.06 * guess;
        // A line far outside its lumen is not silently put into another one.
        if small || to[0].hypot(to[1]) > 1.5 * guess + 1.0 {
            break;
        }
        centre = to;
        cast = Cast::new(s, f, centre, guess, level)?;
    }
    let mut found = cast.close()?;
    if !measure::inside(&found.contour, [0.0; 2]) {
        return Err(Issue::OffCentre);
    }
    let fine = resolution(s, f);
    if found.measures.feret_min < 2.0 * fine {
        return Err(Issue::TooSmall);
    }
    found.coarse = found.measures.feret_min < 4.0 * fine;
    Ok(found)
}

struct Cast {
    centre: Point,
    rays: Vec<Ray>,
    fine: f64,
}

impl Cast {
    fn new(s: &Sampler, f: &Frame, c: Point, guess: f64, level: &Level) -> Result<Self, Issue> {
        let fine = s.finest().min(resolution(s, f));
        let dr = (fine * 0.25).clamp(0.05, 0.4);
        let reach = (guess * 2.6 + 2.5 * resolution(s, f) + 1.5).min(60.0);
        let n = (reach / dr).ceil() as usize + 1;
        let mut raw = vec![0f32; RAYS * n];
        for (i, ray) in raw.chunks_mut(n).enumerate() {
            let (sin, cos) = (TAU * i as f64 / RAYS as f64).sin_cos();
            let from = s.index(f.point(c));
            let to = s.index(f.point([c[0] + cos * dr, c[1] + sin * dr]));
            let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
            for (k, v) in ray.iter_mut().enumerate() {
                let k = k as f64;
                *v = s.at_index([from[0] + d[0] * k, from[1] + d[1] * k, from[2] + d[2] * k]);
            }
        }
        // The lumen's own value here: contrast thins out along a vessel.
        let core = ((guess * 0.5 / dr) as usize).clamp(1, n - 1);
        let mut inner: Vec<f64> = raw
            .chunks(n)
            .step_by(3)
            .flat_map(|r| r[..=core].iter())
            .filter(|v| v.is_finite())
            .map(|v| f64::from(*v))
            .collect();
        if inner.is_empty() {
            return Err(Issue::OffData);
        }
        let lumen = median(&mut inner);
        let span = lumen - level.ground;
        if (Level { lumen, ..*level }).weak() || span < 0.3 * level.contrast() {
            return Err(Issue::Contrast);
        }
        // Neighboring rays are averaged a little against noise.
        let get = |i: usize, k: usize| -> f64 {
            let r = |i: usize| f64::from(raw[(i % RAYS) * n + k]);
            0.25 * r(i + RAYS - 1) + 0.5 * r(i) + 0.25 * r(i + 1)
        };
        let window = ((2.2 * resolution(s, f) / dr).ceil() as usize).max(3);
        let rays: Vec<Ray> = (0..RAYS)
            .map(|i| {
                let line: Vec<f64> = (0..n).map(|k| get(i, k)).collect();
                walk(&line, lumen, span, window, dr)
            })
            .collect();
        Ok(Self {
            centre: c,
            rays,
            fine,
        })
    }

    fn radii(&self) -> Vec<Option<f64>> {
        self.rays
            .iter()
            .map(|r| match r {
                Ray::Edge(r) | Ray::Dense(r) => Some(*r),
                _ => None,
            })
            .collect()
    }

    /// Median offset of the middles of opposite rays, and the median radius.
    fn middle(&self) -> (Point, Option<f64>) {
        let r = self.radii();
        let half = RAYS / 2;
        let (mut x, mut y) = (Vec::new(), Vec::new());
        for i in 0..half {
            if let (Some(a), Some(b)) = (r[i], r[i + half]) {
                let (sin, cos) = (TAU * i as f64 / RAYS as f64).sin_cos();
                // The middle's own part across the ray is unknown, so each axis is judged by the
                // rays that run along it.
                if cos.abs() > 0.7 {
                    x.push((a - b) / 2.0 * cos);
                }
                if sin.abs() > 0.7 {
                    y.push((a - b) / 2.0 * sin);
                }
            }
        }
        let mut all: Vec<f64> = r.iter().flatten().copied().collect();
        let shift = [&mut x, &mut y].map(|v| if v.is_empty() { 0.0 } else { median(v) });
        (shift, (!all.is_empty()).then(|| median(&mut all)))
    }

    /// The contour, once enough of the edge is known.
    fn close(&self) -> Result<Found, Issue> {
        let (c, rays, fine) = (self.centre, &self.rays, self.fine);
        let off = rays.iter().filter(|r| matches!(r, Ray::Off)).count();
        if off > 0 {
            return Err(Issue::OffData);
        }
        let mut radius = self.radii();
        // A ray far beyond its surroundings has slipped into a branch.
        let mut all: Vec<f64> = radius.iter().flatten().copied().collect();
        if all.is_empty() {
            return Err(Issue::Open);
        }
        let usual = median(&mut all);
        for r in &mut radius {
            *r = r.filter(|r| *r <= 1.9 * usual + 0.5 * fine);
        }
        let open = radius.iter().filter(|r| r.is_none()).count();
        let longest = run(|i| radius[i].is_none());
        // Up to about 50° in one place can be bridged without inventing a shape.
        if longest > RAYS / 7 || open > RAYS / 5 {
            return Err(Issue::Open);
        }
        let dense = rays.iter().filter(|r| matches!(r, Ray::Dense(_))).count() > RAYS / 12;
        let mut contour = shape(c, &radius, usual);
        let past = |contour: &[Point]| -> Vec<bool> {
            let limit = 1.09 + 0.1 * fine / usual;
            measure::bulge(contour).iter().map(|b| *b > limit).collect()
        };
        let mut out = past(&contour);
        // A narrow spike that ends on something dense is the crevice between two touching walls.
        // One that ends where the lumen ends is lumen: the horn between a calcification and the
        // wall is as real as the rest.
        let crevice = |i: usize| {
            (0..3).any(|k| {
                let at = (i + RAYS + k - 1) % RAYS;
                out[at] && matches!(rays[at], Ray::Dense(_))
            })
        };
        let gone: Vec<bool> = (0..RAYS).map(crevice).collect();
        if (1..=RAYS / 14).contains(&run(|i| out[i])) && gone.contains(&true) {
            for (r, _) in radius.iter_mut().zip(&gone).filter(|x| *x.1) {
                *r = None;
            }
            contour = shape(c, &radius, usual);
            out = past(&contour);
        }
        let measures = measure::of(&contour).ok_or(Issue::OffCentre)?;
        // One lumen cut across is close to an ellipse. Where a branch leaves, the area is long
        // with straight sides (it fills more of its box than an ellipse), or longer still.
        let long = measures.feret_max / measures.feret_min;
        let full =
            measures.area / (std::f64::consts::FRAC_PI_4 * measures.feret_min * measures.feret_max);
        // Beside something dense a dent is expected and an ellipse says nothing: that holds for
        // a whole wall of it and for the few rays that meet the tip of a calcification.
        let beside =
            |i: usize| (0..9).any(|k| matches!(rays[(i + RAYS + k - 4) % RAYS], Ray::Dense(_)));
        // Where a branch leaves, the area stays rounded outwards and reaches beyond the usual
        // radius. A bite out of the lumen (soft plaque) leaves horns that stand out from the
        // fitted ellipse too, but the line bends inwards between them and stays within the vessel.
        let bitten = measure::bulge(&contour).iter().any(|b| *b < 0.8);
        // With a branch the area is more than the circle of the usual radius, with a bite less.
        let more = measures.area > 1.05 * std::f64::consts::PI * usual * usual;
        // A short horn is what is left beside a shallow bite.
        let horn = bitten || run(|i| out[i]) <= RAYS / 14;
        // Rays that found no edge nearby went into something.
        let lost = |i: usize| (0..9).any(|k| radius[(i + RAYS + k - 4) % RAYS].is_none());
        let branch =
            !dense && (0..RAYS).any(|i| out[i] && !beside(i) && (more || lost(i) || !horn));
        if long > 2.5 || (long > 1.5 && full > 1.07) || branch {
            return Err(Issue::Open);
        }
        Ok(Found {
            contour,
            measures,
            coarse: false,
            dense,
            bridged: radius.iter().filter(|r| r.is_none()).count(),
        })
    }
}

/// Distance from `c` to the outline in direction `d`.
fn reach(contour: &[Point], c: Point, d: Point) -> Option<f64> {
    let n = contour.len();
    (0..n)
        .filter_map(|i| {
            let rel = |p: Point| [p[0] - c[0], p[1] - c[1]];
            let (a, b) = (rel(contour[i]), rel(contour[(i + 1) % n]));
            let side = |p: Point| p[0] * d[1] - p[1] * d[0];
            let (x, y) = (side(a), side(b));
            if (x > 0.0) == (y > 0.0) {
                return None;
            }
            let f = x / (x - y);
            let along = (a[0] + (b[0] - a[0]) * f) * d[0] + (a[1] + (b[1] - a[1]) * f) * d[1];
            (along > 0.0).then_some(along)
        })
        .reduce(f64::max)
}

/// An outline that is a guess, and how many of its rays the picture itself carried.
#[derive(Clone, Debug, PartialEq)]
pub struct Guess {
    pub contour: Vec<Point>,
    pub carried: usize,
}

/// A guess for a section that gave no outline, from two measured outlines around it; `t` runs
/// from 0 at `before` to 1 at `after`, both in the millimeters of their own sections. Each ray
/// starts from the radius in between and takes the edge the picture shows near it, so a short
/// narrowing between two wide neighbors is not smoothed away. Where the picture shows no edge
/// (the opening of a branch, a touching vessel) the radius in between stays. Never a measurement.
pub fn suggest(
    s: &Sampler,
    f: &Frame,
    before: &[Point],
    after: &[Point],
    t: f64,
    level: &Level,
) -> Option<Guess> {
    if level.weak() || before.len() < 3 || after.len() < 3 {
        return None;
    }
    let mid = |p: &[Point]| {
        let n = p.len() as f64;
        p.iter()
            .fold([0.0; 2], |a, q| [a[0] + q[0] / n, a[1] + q[1] / n])
    };
    let (ca, cb) = (mid(before), mid(after));
    let t = t.clamp(0.0, 1.0);
    let c = [ca[0] + (cb[0] - ca[0]) * t, ca[1] + (cb[1] - ca[1]) * t];
    let fine = s.finest().min(resolution(s, f));
    let dr = (fine * 0.25).clamp(0.05, 0.4);
    let value = |r: f64, d: Point| f64::from(s.at(f.point([c[0] + d[0] * r, c[1] + d[1] * r])));
    let dirs: Vec<Point> = (0..RAYS)
        .map(|i| {
            let (sin, cos) = (TAU * i as f64 / RAYS as f64).sin_cos();
            [cos, sin]
        })
        .collect();
    let between: Vec<f64> = dirs
        .iter()
        .map(|d| Some(reach(before, ca, *d)? * (1.0 - t) + reach(after, cb, *d)? * t))
        .collect::<Option<_>>()?;
    // The lumen's own value here, as in `Cast`.
    let mut inner: Vec<f64> = dirs
        .iter()
        .zip(&between)
        .step_by(3)
        .flat_map(|(d, r)| (0..4).map(move |k| value(r * 0.1 * f64::from(k), *d)))
        .filter(|v| v.is_finite())
        .collect();
    if inner.is_empty() {
        return None;
    }
    let lumen = median(&mut inner);
    let span = lumen - level.ground;
    if (Level { lumen, ..*level }).weak() || span < 0.3 * level.contrast() {
        return None;
    }
    let half = lumen - 0.5 * span;
    let mut carried = 0;
    let radius: Vec<Option<f64>> = dirs
        .iter()
        .zip(&between)
        .map(|(d, r0)| {
            let (from, to) = (0.35 * r0, 1.5 * r0 + fine);
            let mut last = value(from, *d);
            // Already outside at the inner end: this ray says nothing.
            if !last.is_finite() || last < half || last > lumen + 0.6 * span {
                return None;
            }
            let mut r = from + dr;
            while r <= to {
                let v = value(r, *d);
                if !v.is_finite() {
                    return None;
                }
                if v < half {
                    carried += 1;
                    return Some(r - dr + dr * ((last - half) / (last - v)).clamp(0.0, 1.0));
                }
                if v > lumen + 0.6 * span {
                    carried += 1;
                    return Some(r - dr);
                }
                last = v;
                r += dr;
            }
            None
        })
        .collect();
    let radius: Vec<Option<f64>> = radius
        .iter()
        .zip(&between)
        .map(|(r, r0)| Some(r.unwrap_or(*r0)))
        .collect();
    let mut all: Vec<f64> = radius.iter().flatten().copied().collect();
    let contour = shape(c, &radius, median(&mut all));
    (!measure::crosses_itself(&contour) && measure::inside(&contour, [0.0; 2]))
        .then_some(Guess { contour, carried })
}

/// Longest run of rays for which `is` holds, around the circle.
fn run(is: impl Fn(usize) -> bool) -> usize {
    let (mut most, mut run) = (0, 0);
    for i in 0..2 * RAYS {
        run = if is(i % RAYS) { run + 1 } else { 0 };
        most = most.max(run);
    }
    most.min(RAYS)
}

/// The closed line through the known radii; unknown ones follow their neighbors.
fn shape(c: Point, radius: &[Option<f64>], usual: f64) -> Vec<Point> {
    let filled: Vec<f64> = (0..RAYS)
        .map(|i| {
            radius[i].unwrap_or_else(|| {
                let find = |sign: isize| {
                    (1..RAYS as isize).find_map(|k| {
                        let at = (i as isize + sign * k).rem_euclid(RAYS as isize) as usize;
                        radius[at].map(|r| (k as f64, r))
                    })
                };
                match (find(-1), find(1)) {
                    (Some((a, x)), Some((b, y))) => (x * b + y * a) / (a + b),
                    _ => usual,
                }
            })
        })
        .collect();
    (0..RAYS)
        .map(|i| {
            let near = |k: usize| filled[(i + RAYS + k - 2) % RAYS];
            // A single stray ray does not make a spike.
            let mut five = [near(0), near(1), near(2), near(3), near(4)];
            five.sort_by(f64::total_cmp);
            let mid = five[2];
            let r = near(2).clamp(mid * 0.85, mid * 1.15);
            let r = 0.25 * near(1).clamp(mid * 0.85, mid * 1.15)
                + 0.5 * r
                + 0.25 * near(3).clamp(mid * 0.85, mid * 1.15);
            let (sin, cos) = (TAU * i as f64 / RAYS as f64).sin_cos();
            [c[0] + r * cos, c[1] + r * sin]
        })
        .collect()
}

/// Follows one ray outwards. `span` is lumen minus surroundings.
fn walk(line: &[f64], lumen: f64, span: f64, window: usize, dr: f64) -> Ray {
    let smooth = |k: usize| {
        let a = line[k.saturating_sub(1)];
        let b = line[(k + 1).min(line.len() - 1)];
        0.25 * a + 0.5 * line[k] + 0.25 * b
    };
    let crossing = |from: usize, half: f64, falling: bool| -> f64 {
        // Backwards from a place beyond the edge to the first sample before it.
        let mut k = from;
        while k > 0
            && (if falling {
                smooth(k - 1) < half
            } else {
                smooth(k - 1) > half
            })
        {
            k -= 1;
        }
        if k == 0 {
            return 0.0;
        }
        let (a, b) = (smooth(k - 1), smooth(k));
        (k as f64 - 1.0 + ((a - half) / (a - b)).clamp(0.0, 1.0)) * dr
    };
    for k in 0..line.len() {
        let v = smooth(k);
        if !v.is_finite() {
            return Ray::Off;
        }
        if v < lumen - 0.4 * span {
            // Down to the bottom of the slope, not into whatever lies further out.
            let mut low = k;
            let mut j = k;
            while j + 1 < line.len() && j < k + window {
                j += 1;
                let next = smooth(j);
                if !next.is_finite() {
                    break;
                }
                if next < smooth(low) {
                    low = j;
                } else if next > smooth(low) + 0.12 * span {
                    break;
                }
            }
            let half = (lumen + smooth(low)) / 2.0;
            return Ray::Edge(crossing(low, half, true));
        }
        if v > lumen + 0.6 * span {
            let mut top = k;
            for j in k + 1..(k + window).min(line.len()) {
                if smooth(j) > smooth(top) {
                    top = j;
                }
            }
            let half = (lumen + smooth(top)) / 2.0;
            return Ray::Dense(crossing(top, half, false));
        }
    }
    Ray::Open
}

#[cfg(test)]
mod tests {
    use lean_geometry::Vec3;

    use super::super::curve::Curve;
    use super::super::phantom::{Scene, Shape, Tube};
    use super::*;

    const LEVEL: Level = Level {
        lumen: 350.0,
        ground: 45.0,
        noise: 0.0,
    };

    fn scene(shapes: Vec<Shape>, spacing: [f64; 3], noise: f64) -> Scene {
        let n = |mm: f64, s: f64| (mm / s).round() as usize;
        Scene {
            size: [
                n(48.0, spacing[0]),
                n(48.0, spacing[1]),
                n(30.0, spacing[2]),
            ],
            spacing,
            background: 45.0,
            noise,
            shapes,
        }
    }

    fn tube(t: Vec3, a: f64, b: f64) -> Tube {
        let t = t.try_normalize().unwrap();
        Tube::new(t * -40.0, t, 80.0, Vec3::Y, 350.0).radii(move |_| [a, b])
    }

    fn cut(s: &Scene, t: Vec3, off: Vec3) -> Result<Found, Issue> {
        let v = s.volume();
        let t = t.try_normalize().unwrap();
        let c = Curve::new(&[t * -8.0 + off, t * 8.0 + off]).unwrap();
        find(&Sampler::new(&v), &c.at(8.0), 2.5, &LEVEL)
    }

    /// Limits were written before the first run: 0.35 voxel in diameter for lumens of six voxels
    /// and more, with noise of 20 HU.
    #[test]
    fn round_and_flat_lumens_have_their_size() {
        for (t, a, b, sp) in [
            (Vec3::Z, 4.0, 4.0, [0.6, 0.6, 1.0]),
            (Vec3::Z, 2.0, 2.0, [0.6, 0.6, 1.0]),
            (Vec3::Z, 5.0, 2.5, [0.6, 0.6, 1.0]),
            (Vec3::new(1.0, 0.3, 0.8), 4.0, 4.0, [0.7, 0.7, 0.8]),
            (Vec3::new(1.0, 0.0, 0.0), 4.0, 2.5, [0.7, 0.7, 0.8]),
            (Vec3::new(0.2, 1.0, 1.0), 3.0, 3.0, [0.5, 0.8, 1.2]),
        ] {
            let s = scene(vec![Shape::Tube(tube(t, a, b))], sp, 20.0);
            let m = cut(&s, t, Vec3::ZERO).unwrap().measures;
            let limit = 0.35 * sp[0].max(sp[1]).max(sp[2]);
            let want = 2.0 * (a * b).sqrt();
            println!(
                "{t:?} {a}x{b}: D {:.2}/{want:.2} F {:.2}..{:.2}",
                m.equivalent, m.feret_min, m.feret_max
            );
            assert!(
                (m.equivalent - want).abs() < limit,
                "{} {want}",
                m.equivalent
            );
            assert!((m.feret_min - 2.0 * a.min(b)).abs() < 2.0 * limit);
            assert!((m.feret_max - 2.0 * a.max(b)).abs() < 2.0 * limit);
        }
    }

    #[test]
    fn a_guess_between_two_measured_sections_follows_the_picture() {
        // A wide side branch: no outline at its height, outlines 4 mm before and after.
        let branch = Tube::new(Vec3::ZERO, Vec3::X, 22.0, Vec3::Y, 350.0).round(2.6);
        let sc = scene(
            vec![Shape::Tube(tube(Vec3::Z, 3.0, 3.0)), Shape::Tube(branch)],
            [0.6, 0.6, 1.0],
            15.0,
        );
        let v = sc.volume();
        let s = Sampler::new(&v);
        let c = Curve::new(&[Vec3::Z * -8.0, Vec3::Z * 8.0]).unwrap();
        assert_eq!(find(&s, &c.at(8.0), 3.0, &LEVEL), Err(Issue::Open));
        let a = find(&s, &c.at(3.5), 3.0, &LEVEL).unwrap();
        let b = find(&s, &c.at(12.5), 3.0, &LEVEL).unwrap();
        let g = suggest(&s, &c.at(8.0), &a.contour, &b.contour, 0.5, &LEVEL).unwrap();
        let m = measure::of(&g.contour).unwrap();
        println!(
            "branch ostium: estimate D {:.2} (6.00), image {}/{RAYS}",
            m.equivalent, g.carried
        );
        assert!((m.equivalent - 6.0).abs() < 0.5, "{}", m.equivalent);
        // The rays into the branch found no edge and say so.
        assert!(g.carried < RAYS && g.carried > RAYS / 2, "{}", g.carried);

        // A short narrowing between two wide neighbors is not averaged away.
        let narrow = Tube::new(Vec3::Z * -40.0, Vec3::Z, 80.0, Vec3::Y, 350.0).radii(|at| {
            let r = if (at - 40.0).abs() < 2.0 { 2.0 } else { 4.0 };
            [r, r]
        });
        let sc = scene(vec![Shape::Tube(narrow)], [0.6, 0.6, 1.0], 15.0);
        let v = sc.volume();
        let s = Sampler::new(&v);
        let wide = measure::ellipse([0.0; 2], 4.0, 4.0, 0.0, RAYS);
        let g = suggest(&s, &c.at(8.0), &wide, &wide, 0.5, &LEVEL).unwrap();
        let m = measure::of(&g.contour).unwrap();
        println!(
            "short stenosis: estimate D {:.2} (4.00), neighbors 8.00",
            m.equivalent
        );
        assert!((m.equivalent - 4.0).abs() < 0.6, "{}", m.equivalent);
        assert_eq!(g.carried, RAYS);

        // Where the vessel is gone there is no guess.
        let sc = scene(vec![], [0.6, 0.6, 1.0], 15.0);
        let v = sc.volume();
        assert_eq!(
            suggest(&Sampler::new(&v), &c.at(8.0), &wide, &wide, 0.5, &LEVEL),
            None
        );
    }

    #[test]
    fn a_line_beside_the_middle_measures_the_same_lumen() {
        let s = scene(
            vec![Shape::Tube(tube(Vec3::Z, 4.0, 4.0))],
            [0.6, 0.6, 1.0],
            10.0,
        );
        for off in [0.0, 1.0, 2.0, 2.8] {
            let f = cut(&s, Vec3::Z, Vec3::X * off).unwrap();
            assert!((f.measures.equivalent - 8.0).abs() < 0.25, "{off}");
            assert!(
                (f.measures.centre[0] + off).abs() < 0.2,
                "{off} {:?}",
                f.measures.centre
            );
        }
    }

    #[test]
    fn neighbours_of_any_density_do_not_join_the_lumen() {
        let bone = |x: f64| Shape::Bone {
            from: Vec3::new(x, 0.0, 0.0),
            t: Vec3::Z,
            r: 9.0,
            shell: 2.0,
            hard: 1200.0,
            soft: 330.0,
        };
        let beside = |x: f64| {
            Shape::Tube(
                Tube::new(Vec3::new(x, 0.0, -40.0), Vec3::Z, 80.0, Vec3::Y, 380.0).round(4.0),
            )
        };
        for (what, shape, limit) in [
            ("vein, 2 mm spacing", beside(9.0), 0.5),
            ("bone, 1.5 mm spacing", bone(13.5), 0.5),
            ("x2(vessel.rs:391) bone, adjacent", bone(12.0), 0.7),
        ] {
            let s = scene(
                vec![shape, Shape::Tube(tube(Vec3::Z, 3.0, 3.0))],
                [0.6, 0.6, 1.0],
                15.0,
            );
            let m = cut(&s, Vec3::Z, Vec3::ZERO).unwrap().measures;
            println!("{what}: {:.2}", m.equivalent);
            assert!(
                (m.equivalent - 6.0).abs() < limit,
                "{what} {}",
                m.equivalent
            );
        }
    }

    #[test]
    fn what_cannot_be_measured_says_why() {
        let one = |s: Vec<Shape>| scene(s, [0.6, 0.6, 1.0], 15.0);
        // A wide side branch at the height of the section.
        let branch = Tube::new(Vec3::ZERO, Vec3::X, 22.0, Vec3::Y, 350.0).round(3.0);
        let s = one(vec![
            Shape::Tube(tube(Vec3::Z, 3.0, 3.0)),
            Shape::Tube(branch),
        ]);
        assert_eq!(cut(&s, Vec3::Z, Vec3::ZERO).unwrap_err(), Issue::Open);
        let s = one(vec![Shape::Tube(tube(Vec3::Z, 0.5, 0.5))]);
        assert!(matches!(
            cut(&s, Vec3::Z, Vec3::ZERO),
            Err(Issue::TooSmall | Issue::Contrast)
        ));
        let s = one(vec![]);
        assert_eq!(cut(&s, Vec3::Z, Vec3::ZERO).unwrap_err(), Issue::Contrast);
        // Beside the volume.
        let s = one(vec![Shape::Tube(
            Tube::new(Vec3::new(22.0, 0.0, -40.0), Vec3::Z, 80.0, Vec3::Y, 350.0).round(3.0),
        )]);
        assert_eq!(
            cut(&s, Vec3::Z, Vec3::X * 22.0).unwrap_err(),
            Issue::OffData
        );
    }

    /// The comparison above notices a wrong scale: the same picture read with a row distance ten
    /// per cent too large is outside the limit.
    #[test]
    fn a_wrong_spacing_would_be_seen() {
        let mut s = scene(
            vec![Shape::Tube(tube(Vec3::Z, 4.0, 4.0))],
            [0.6, 0.6, 1.0],
            0.0,
        );
        let values = s.render();
        s.spacing[1] *= 1.1;
        let v = s.volume_of(&values);
        let c = Curve::new(&[Vec3::Z * -8.0, Vec3::Z * 8.0]).unwrap();
        let m = find(&Sampler::new(&v), &c.at(8.0), 2.5, &LEVEL)
            .unwrap()
            .measures;
        assert!((m.equivalent - 8.0).abs() > 0.35 * 0.6, "{}", m.equivalent);
        assert!((m.feret_max - 8.8).abs() < 0.3, "{}", m.feret_max);
    }
}
