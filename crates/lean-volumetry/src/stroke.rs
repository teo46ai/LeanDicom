//! The plain brush: a ball, or a disc in one slice, moved along the way of the pointer.
//!
//! Its size is millimeters in the patient. On a grid with thick slices it is therefore an ellipsoid
//! of voxels, and on every screen the same.

use lean_geometry::Vec3;

use crate::grid::{Block, Grid};
use crate::mask::Edit;

/// Sets all voxels whose center comes within `radius` of the way from `from` to `to`. `flat`: only
/// the slice (axis, number). The voxel under the pointer always belongs to it. Gives the box that
/// was looked at.
pub fn sweep(
    e: &mut Edit,
    g: &Grid,
    from: Vec3,
    to: Vec3,
    radius: f64,
    flat: Option<(usize, usize)>,
) -> Block {
    let least = g.spacing().iter().copied().fold(f64::INFINITY, f64::min);
    // Balls this close to each other leave notches below a hundredth of a voxel.
    let each = (radius / 8.0).max(least * 0.5);
    let way = to - from;
    let steps = ((way.length() / each).ceil() as usize).min(100_000);
    let mut all = ball(e, g, to, radius, flat);
    for i in 0..steps {
        let at = from + way * (i as f64 / steps as f64);
        all = all.union(&ball(e, g, at, radius, flat));
    }
    all
}

fn ball(e: &mut Edit, g: &Grid, at: Vec3, r: f64, flat: Option<(usize, usize)>) -> Block {
    let n = g.n();
    let v = g.voxel(at);
    let by = g.reach(r);
    let mut lo = [0i64; 3];
    let mut hi = [0i64; 3];
    for a in 0..3 {
        lo[a] = v[a].floor() as i64 - by[a] as i64;
        hi[a] = v[a].ceil() as i64 + by[a] as i64;
    }
    if let Some((a, s)) = flat {
        (lo[a], hi[a]) = (s as i64, s as i64);
    }
    let b = Block::between(lo, hi, n);
    if b.is_empty() {
        return b;
    }
    let step = g.step(0);
    let square = step.dot(step);
    let end = b.end();
    let base = at - g.origin();
    for z in b.lo[2]..end[2] {
        for y in b.lo[1]..end[1] {
            // The row is a line through the ball.
            let d = g.offset([0.0, y as f64, z as f64]) - base;
            let half = d.dot(step);
            let inside = half * half - square * (d.dot(d) - r * r);
            if inside < 0.0 {
                continue;
            }
            let root = inside.sqrt();
            let first = ((-half - root) / square - 1e-9).ceil().max(b.lo[0] as f64);
            let last = ((-half + root) / square + 1e-9)
                .floor()
                .min(end[0] as f64 - 1.0);
            if first <= last {
                e.span(first as usize, last as usize + 1, y, z, true);
            }
        }
    }
    let near = [0, 1, 2].map(|a| match flat {
        Some((f, s)) if f == a => s as f64,
        _ => v[a].round(),
    });
    if (0..3).all(|a| near[a] >= 0.0 && near[a] < n[a] as f64) {
        e.set(near.map(|c| c as usize), true);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask::Mask;

    fn painted(g: &Grid, from: Vec3, to: Vec3, r: f64, flat: Option<(usize, usize)>) -> Mask {
        let mut e = Edit::new(&Mask::new(g.n()));
        sweep(&mut e, g, from, to, r, flat);
        e.finish()
    }

    /// The same by asking every voxel for its distance from the way.
    fn asked(g: &Grid, a: Vec3, b: Vec3, r: f64) -> u64 {
        let n = g.n();
        let way = b - a;
        let mut count = 0;
        for z in 0..n[2] {
            for y in 0..n[1] {
                for x in 0..n[0] {
                    let p = g.world([x as f64, y as f64, z as f64]) - a;
                    let t = (p.dot(way) / way.dot(way).max(1e-12)).clamp(0.0, 1.0);
                    count += u64::from((p - way * t).length() <= r);
                }
            }
        }
        count
    }

    fn turned() -> Grid {
        let u = Vec3::new(0.8, 0.6, 0.0);
        let v = Vec3::new(-0.6, 0.8, 0.0) * 0.7;
        Grid::even(
            [60, 70, 24],
            Vec3::new(-10.0, 30.0, 5.0),
            u * 0.9,
            v,
            Vec3::new(0.1, 0.0, 2.5),
        )
    }

    #[test]
    fn a_fast_stroke_has_no_gaps_and_the_size_is_millimeters() {
        let g = turned();
        let (a, b) = (g.world([10.0, 12.0, 6.0]), g.world([50.0, 55.0, 15.0]));
        for r in [1.5, 4.0, 7.5] {
            let got = painted(&g, a, b, r, None).count();
            let want = asked(&g, a, b, r);
            // Only the shallow notches between the balls are missing.
            assert!(
                got <= want + 1 && got as f64 > want as f64 * 0.985,
                "{r}: {got} of {want}"
            );
        }
    }

    #[test]
    fn a_flat_brush_stays_in_its_slice_and_a_small_one_still_paints_a_voxel() {
        let g = turned();
        for (axis, at) in [(0, 30), (1, 35), (2, 12)] {
            let mut p = [30.0, 35.0, 12.0];
            p[axis] = at as f64;
            let m = painted(&g, g.world(p), g.world(p), 6.0, Some((axis, at)));
            let b = m.bounds();
            assert!(b.n[axis] == 1 && b.lo[axis] == at && m.count() > 8);
            let m = painted(&g, g.world(p), g.world(p), 0.01, Some((axis, at)));
            assert_eq!(m.count(), 1);
        }
        // Outside of the volume nothing is painted, and nothing breaks.
        let far = g.world([-500.0, 0.0, 0.0]);
        assert_eq!(painted(&g, far, far, 5.0, None).count(), 0);
    }
}
