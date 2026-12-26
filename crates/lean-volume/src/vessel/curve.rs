//! A center line held by arc length, with a frame that turns as little as the line allows.

use lean_geometry::Vec3;

/// Distance between stored points, mm. A chord this long differs from an arc of 5 mm radius by
/// less than 0.002 mm.
pub const STEP: f64 = 0.25;
/// Distance between the places a section can be asked for, mm.
pub const STATION: f64 = 0.5;

/// A place on the line: `t` along it, `u` and `v` across it, all of length one and at right angles.
/// `u` is drawn to the right and `v` downwards. The side a section is seen from stays the same
/// along the whole line and starts as that of ordinary source slices, whichever way the line runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub p: Vec3,
    pub t: Vec3,
    pub u: Vec3,
    pub v: Vec3,
}

impl Frame {
    /// The point `x` along `u` and `y` along `v`, mm.
    pub fn point(&self, [x, y]: [f64; 2]) -> Vec3 {
        self.p + self.u * x + self.v * y
    }

    pub fn flat(&self, p: Vec3) -> [f64; 2] {
        let d = p - self.p;
        [d.dot(self.u), d.dot(self.v)]
    }
}

#[derive(Clone, Debug, Default)]
pub struct Curve {
    frames: Vec<Frame>,
    step: f64,
    side: f64,
}

fn unit(v: Vec3) -> Option<Vec3> {
    v.try_normalize()
}

/// The part of `v` across `t`, of length one.
fn across(v: Vec3, t: Vec3) -> Option<Vec3> {
    unit(v - t * v.dot(t))
}

/// Right and down of the first section: those of the axial, coronal or sagittal slice closest to
/// it. The second value is the sign of `t × u` that points down.
fn first_across(t: Vec3) -> (Vec3, f64) {
    let (x, y, z) = (t.x.abs(), t.y.abs(), t.z.abs());
    let (right, down) = if z >= x && z >= y {
        (Vec3::X, Vec3::Y)
    } else if y >= x {
        (Vec3::X, -Vec3::Z)
    } else {
        (Vec3::Y, -Vec3::Z)
    };
    let u = across(right, t).unwrap_or(right);
    (
        u,
        if t.cross(u).dot(down) < 0.0 {
            -1.0
        } else {
            1.0
        },
    )
}

/// Drops repeated points; `None` when nothing is left to follow.
fn distinct(points: &[Vec3]) -> Option<Vec<Vec3>> {
    let mut out: Vec<Vec3> = Vec::with_capacity(points.len());
    for p in points {
        if !p.is_finite() {
            return None;
        }
        if out.last().is_none_or(|l| l.distance(*p) > 1e-6) {
            out.push(*p);
        }
    }
    (out.len() > 1).then_some(out)
}

/// Points at equal distance along a polyline, both ends kept; the distance comes back rounded so
/// that it fits a whole number of times.
pub fn resample(points: &[Vec3], step: f64) -> Option<(Vec<Vec3>, f64)> {
    let points = distinct(points)?;
    let length: f64 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
    let n = (length / step).round().clamp(1.0, 200_000.0) as usize;
    let step = length / n as f64;
    let mut out = Vec::with_capacity(n + 1);
    out.push(points[0]);
    let (mut i, mut before) = (0, 0.0);
    for k in 1..n {
        let want = k as f64 * step;
        loop {
            let d = points[i].distance(points[i + 1]);
            if before + d >= want || i + 2 >= points.len() {
                let f = ((want - before) / d).clamp(0.0, 1.0);
                out.push(points[i] + (points[i + 1] - points[i]) * f);
                break;
            }
            before += d;
            i += 1;
        }
    }
    out.push(points[points.len() - 1]);
    Some((out, step))
}

impl Curve {
    /// A line through the given points as they are. `None` when they do not span any length.
    pub fn new(points: &[Vec3]) -> Option<Self> {
        // Twice: equal steps along chords are not quite equal steps along the resampled line.
        let (once, _) = resample(points, STEP)?;
        let (points, step) = resample(&once, STEP)?;
        let n = points.len();
        let reach = ((0.5 / step).round() as usize).max(1);
        let mut frames = Vec::with_capacity(n);
        let mut last_t = unit(points[1] - points[0])?;
        for i in 0..n {
            let (a, b) = (i.saturating_sub(reach), (i + reach).min(n - 1));
            let t = unit(points[b] - points[a]).unwrap_or(last_t);
            last_t = t;
            frames.push(Frame {
                p: points[i],
                t,
                u: Vec3::X,
                v: Vec3::Y,
            });
        }
        let (mut u, side) = first_across(frames[0].t);
        for i in 0..n {
            if i > 0 {
                u = carried(&frames[i - 1], u, &frames[i]);
            }
            let t = frames[i].t;
            u = across(u, t).unwrap_or_else(|| first_across(t).0);
            frames[i].u = u;
            frames[i].v = t.cross(u) * side;
        }
        Some(Self { frames, step, side })
    }

    pub fn length(&self) -> f64 {
        self.step * (self.frames.len().saturating_sub(1)) as f64
    }

    pub fn is_empty(&self) -> bool {
        self.frames.len() < 2
    }

    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    /// The frame at arc length `s`, held to the ends.
    pub fn at(&self, s: f64) -> Frame {
        let last = self.frames.len() - 1;
        let x = if s.is_finite() { s / self.step } else { 0.0 }.clamp(0.0, last as f64);
        let i = (x as usize).min(last.saturating_sub(1));
        let f = x - i as f64;
        let (a, b) = (&self.frames[i], &self.frames[i + 1]);
        let mix = |a: Vec3, b: Vec3| a * (1.0 - f) + b * f;
        let t = unit(mix(a.t, b.t)).unwrap_or(a.t);
        let u = across(mix(a.u, b.u), t).unwrap_or(a.u);
        Frame {
            p: mix(a.p, b.p),
            t,
            u,
            v: t.cross(u) * self.side,
        }
    }

    /// Number of places a section can be asked for: every `STATION` from the start, and the end.
    pub fn stations(&self) -> usize {
        (self.length() / STATION - 1e-6).ceil().max(0.0) as usize + 1
    }

    pub fn station_s(&self, station: usize) -> f64 {
        (station as f64 * STATION).min(self.length())
    }

    pub fn station_of(&self, s: f64) -> usize {
        let last = self.stations() - 1;
        let k = ((s / STATION).round().max(0.0) as usize).min(last);
        // The last place may lie closer than a full step.
        if last > 0 && (self.length() - s).abs() < (self.station_s(k) - s).abs() {
            last
        } else {
            k
        }
    }

    /// Arc length of the closest point and its distance, mm.
    pub fn nearest(&self, p: Vec3) -> (f64, f64) {
        let mut best = (0.0, f64::MAX);
        for (i, w) in self.frames.windows(2).enumerate() {
            let d = w[1].p - w[0].p;
            let f = ((p - w[0].p).dot(d) / d.length_squared().max(1e-12)).clamp(0.0, 1.0);
            let away = p.distance(w[0].p + d * f);
            if away < best.1 {
                best = ((i as f64 + f) * self.step, away);
            }
        }
        best
    }

    pub fn points(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.frames.iter().map(|f| f.p)
    }
}

/// Double reflection (Wang et al. 2008): `u` of one frame carried to the next without twist.
fn carried(from: &Frame, u: Vec3, to: &Frame) -> Vec3 {
    let d = to.p - from.p;
    let c = d.length_squared();
    if c < 1e-18 {
        return u;
    }
    let ul = u - d * (2.0 / c * d.dot(u));
    let tl = from.t - d * (2.0 / c * d.dot(from.t));
    let e = to.t - tl;
    let c = e.length_squared();
    if c < 1e-18 {
        return ul;
    }
    ul - e * (2.0 / c * e.dot(ul))
}

/// Gaussian smoothing by arc length that keeps the ends and `held` points, and does not shorten
/// bends: what the first pass takes away in curvature the second gives back.
pub fn smooth(points: &[Vec3], step: f64, sigma: f64, held: &[usize]) -> Vec<Vec3> {
    let residue = |source: &[Vec3], blurred: &[Vec3]| -> Vec<Vec3> {
        source.iter().zip(blurred).map(|(a, b)| *a - *b).collect()
    };
    let once = blur(points, step, sigma);
    let lost = blur(&residue(points, &once), step, sigma);
    let mut out: Vec<Vec3> = once.iter().zip(&lost).map(|(a, b)| *a + *b).collect();
    // The held points stay; what they are off is spread over their surroundings.
    let n = points.len();
    for &h in held.iter().chain(&[0, n - 1]) {
        let off = points[h] - out[h];
        let reach = (3.0 * sigma / step).ceil() as usize + 1;
        for (i, p) in out
            .iter_mut()
            .enumerate()
            .take((h + reach).min(n - 1) + 1)
            .skip(h.saturating_sub(reach))
        {
            let x = i.abs_diff(h) as f64 * step / sigma.max(1e-6);
            *p += off * (-0.5 * x * x).exp();
        }
        out[h] = points[h];
    }
    out
}

/// Plain Gaussian mean. Beyond an end the line is continued point-symmetrically.
fn blur(points: &[Vec3], step: f64, sigma: f64) -> Vec<Vec3> {
    let n = points.len() as isize;
    let reach = (3.0 * sigma / step).ceil() as isize;
    if reach < 1 || n < 3 {
        return points.to_vec();
    }
    let weights: Vec<f64> = (0..=reach)
        .map(|i| (-0.5 * (i as f64 * step / sigma).powi(2)).exp())
        .collect();
    let get = |i: isize| -> Vec3 {
        if i < 0 {
            points[0] * 2.0 - points[(-i).min(n - 1) as usize]
        } else if i >= n {
            points[(n - 1) as usize] * 2.0 - points[(2 * (n - 1) - i).max(0) as usize]
        } else {
            points[i as usize]
        }
    };
    (0..n)
        .map(|i| {
            let (mut sum, mut total) = (points[i as usize] * weights[0], weights[0]);
            for (k, w) in weights.iter().enumerate().skip(1) {
                sum += (get(i - k as isize) + get(i + k as isize)) * *w;
                total += 2.0 * w;
            }
            sum / total
        })
        .collect()
}

/// A round line through hand-set points (centripetal Catmull–Rom), for stretches the picture
/// cannot carry.
pub fn through(points: &[Vec3]) -> Vec<Vec3> {
    let Some(p) = distinct(points) else {
        return points.to_vec();
    };
    if p.len() == 2 {
        return p;
    }
    let mut out = vec![p[0]];
    for i in 0..p.len() - 1 {
        let (b, c) = (p[i], p[i + 1]);
        let a = if i == 0 { b * 2.0 - c } else { p[i - 1] };
        let d = p.get(i + 2).copied().unwrap_or(c * 2.0 - b);
        let knot = |x: Vec3, y: Vec3| x.distance(y).sqrt().max(1e-6);
        let (t1, t2, t3) = {
            let t1 = knot(a, b);
            let t2 = t1 + knot(b, c);
            (t1, t2, t2 + knot(c, d))
        };
        let n = (b.distance(c) / STEP).ceil().max(1.0) as usize;
        for k in 1..=n {
            let t = t1 + (t2 - t1) * k as f64 / n as f64;
            let mix = |x: Vec3, y: Vec3, s: f64, e: f64| {
                let f = (t - s) / (e - s);
                x * (1.0 - f) + y * f
            };
            let (l, m, r) = (mix(a, b, 0.0, t1), mix(b, c, t1, t2), mix(c, d, t2, t3));
            let (l, r) = (mix(l, m, 0.0, t2), mix(m, r, t1, t3));
            out.push(mix(l, r, t1, t2));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    fn arc(radius: f64, turn: f64, n: usize) -> Vec<Vec3> {
        (0..=n)
            .map(|i| {
                let a = turn * i as f64 / n as f64;
                Vec3::new(radius * a.cos(), radius * a.sin(), 0.0)
            })
            .collect()
    }

    #[test]
    fn length_and_direction_of_a_half_circle() {
        let c = Curve::new(&arc(12.0, PI, 400)).unwrap();
        assert!((c.length() - 12.0 * PI).abs() < 0.01, "{}", c.length());
        for k in 0..=50 {
            let s = c.length() * k as f64 / 50.0;
            let f = c.at(s);
            let a = s / 12.0;
            assert!(f.p.distance(Vec3::new(12.0 * a.cos(), 12.0 * a.sin(), 0.0)) < 0.02);
            // One-sided at the ends, so a little off there.
            let want = Vec3::new(-a.sin(), a.cos(), 0.0);
            assert!(f.t.dot(want) > 0.9997, "{k}");
            for (x, y) in [(f.t, f.u), (f.t, f.v), (f.u, f.v)] {
                assert!(x.dot(y).abs() < 1e-9);
            }
            assert!(f.t.cross(f.u).dot(f.v).abs() > 0.999_999);
        }
        assert!(c.at(-5.0).p == c.at(0.0).p && c.at(1e9).p == c.at(c.length()).p);
        assert!(c.at(f64::NAN).p == c.at(0.0).p);
    }

    #[test]
    fn the_frame_never_jumps_even_where_the_bend_changes_side() {
        // An S in one plane, then a turn out of it. A frame built on curvature would flip.
        let mut p = arc(10.0, PI, 300);
        p.extend((1..=300).map(|i| {
            let a = PI * i as f64 / 300.0;
            Vec3::new(-20.0 + 10.0 * a.cos(), -10.0 * a.sin(), 0.0)
        }));
        let end = *p.last().unwrap();
        p.extend((1..100).map(|i| end + Vec3::new(0.0, 0.0, 0.3 * i as f64)));
        let c = Curve::new(&p).unwrap();
        for w in c.frames().windows(2) {
            // No faster than the line itself turns, and never seen from the other side.
            assert!(w[0].u.dot(w[1].u) >= w[0].t.dot(w[1].t) - 1e-9);
            assert!(w[0].v.dot(w[1].v) >= w[0].t.dot(w[1].t) - 1e-9);
        }
        // In a planar line the direction across the plane stays across it.
        let flat = Curve::new(&arc(10.0, 1.9 * PI, 600)).unwrap();
        let (a, b) = (flat.at(0.0), flat.at(flat.length()));
        assert!((a.u.z - b.u.z).abs() < 1e-6 && (a.v.z - b.v.z).abs() < 1e-6);
    }

    #[test]
    fn a_section_looks_like_a_source_slice_whichever_way_the_line_runs() {
        for (t, right, down) in [
            (Vec3::Z, Vec3::X, Vec3::Y),
            (Vec3::Y, Vec3::X, -Vec3::Z),
            (Vec3::X, Vec3::Y, -Vec3::Z),
        ] {
            for t in [t, -t] {
                let f = Curve::new(&[Vec3::ZERO, t * 20.0]).unwrap().at(7.0);
                assert!(
                    f.u.dot(right) > 0.999 && f.v.dot(down) > 0.999,
                    "{t:?} {f:?}"
                );
            }
        }
    }

    #[test]
    fn poor_input_gives_no_line_or_a_sound_one() {
        let p = Vec3::new(1.0, 2.0, 3.0);
        assert!(Curve::new(&[]).is_none() && Curve::new(&[p]).is_none());
        assert!(Curve::new(&[p, p, p]).is_none());
        assert!(Curve::new(&[p, Vec3::new(f64::NAN, 0.0, 0.0)]).is_none());
        let short = Curve::new(&[p, p, p + Vec3::X * 0.1]).unwrap();
        assert!((short.length() - 0.1).abs() < 1e-9);
        assert_eq!(short.stations(), 2);
        // There and back again: the tangent vanishes at the turn.
        let back = Curve::new(&[p, p + Vec3::X * 5.0, p]).unwrap();
        for f in back.frames() {
            assert!(f.t.is_finite() && (f.u.length() - 1.0).abs() < 1e-9);
        }
        // A hand-set line passes through its points.
        let set = [p, p + Vec3::X * 9.0, p + Vec3::Y * 9.0, p + Vec3::Z * 9.0];
        let c = Curve::new(&through(&set)).unwrap();
        for q in set {
            assert!(c.nearest(q).1 < 0.03, "{}", c.nearest(q).1);
        }
    }

    #[test]
    fn stations_cover_the_line_once() {
        let c = Curve::new(&[Vec3::ZERO, Vec3::X * 10.2]).unwrap();
        assert_eq!(c.stations(), 22);
        assert_eq!(c.station_s(3), 1.5);
        assert!((c.station_s(21) - 10.2).abs() < 1e-9);
        for k in 0..c.stations() {
            assert_eq!(c.station_of(c.station_s(k)), k);
        }
        assert_eq!(c.station_of(-3.0), 0);
        assert_eq!(c.station_of(99.0), 21);
    }

    #[test]
    fn smoothing_removes_steps_without_cutting_bends() {
        let mut p = arc(8.0, PI, 100);
        for (i, q) in p.iter_mut().enumerate() {
            q.z += if i % 2 == 0 { 0.4 } else { -0.4 };
        }
        let (r, step) = resample(&arc(8.0, PI, 100), 0.25).unwrap();
        let rough: Vec<Vec3> = r
            .iter()
            .enumerate()
            .map(|(i, q)| *q + Vec3::Z * if i % 2 == 0 { 0.4 } else { -0.4 })
            .collect();
        let s = smooth(&rough, step, 1.5, &[40]);
        assert!(s[40].distance(rough[40]) < 1e-9 && s[0] == rough[0]);
        for (i, q) in s.iter().enumerate().skip(60).take(30) {
            let radius = (q.x * q.x + q.y * q.y).sqrt();
            assert!((radius - 8.0).abs() < 0.02, "{i} {radius}");
            assert!(q.z.abs() < 0.03, "{i} {}", q.z);
        }
    }
}
