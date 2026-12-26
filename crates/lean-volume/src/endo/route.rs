//! From two places to a line through the air between them.
//!
//! Voxels below the level that hang together with the first place and have walls around them are
//! collected until the second place is met; each gets its distance to the wall and the cheapest
//! way through the middle is taken. There is no way through anything else: where the air ends the
//! answer is the place it stopped at. The line is then put into the middle between opposite walls
//! and smoothed, and every piece of it is looked at again: a line that leaves the air is not
//! given out.

use std::sync::Arc;

use lean_geometry::Vec3;
use lean_resources::ResourceManager;

use super::air::{self, REACH};
use crate::vessel::Sampler;
use crate::vessel::curve;
pub use crate::vessel::search::Fail;
use crate::vessel::search::{Grid, cheapest, distances, flood, seed};

/// Half way between air and soft tissue, HU.
const HALF: f32 = -480.0;
/// Distance between the points of a leg, mm (about; the ends are kept).
pub const STEP: f64 = 0.5;

/// A line through air between two places.
#[derive(Clone, Debug, PartialEq)]
pub struct Leg {
    pub points: Vec<Vec3>,
    /// Distance to the closest wall across the line at each point, mm.
    pub radius: Vec<f64>,
    /// Voxels that were looked at.
    pub voxels: usize,
}

impl Leg {
    pub fn length(&self) -> f64 {
        self.points.windows(2).map(|w| w[0].distance(w[1])).sum()
    }
}

fn grid<'a>(s: &'a Sampler<'a>, manager: &'a Arc<ResourceManager>, level: f64) -> Grid<'a> {
    let mut g = Grid::new(s, manager, f64::NEG_INFINITY, level, false);
    g.gate = Some(REACH as f32);
    g
}

/// The way from `a` to `b` through connected air below `level`. `wall` is the level the widths
/// along the way are taken at.
pub fn plan(
    s: &Sampler,
    manager: &Arc<ResourceManager>,
    level: f64,
    wall: f64,
    a: Vec3,
    b: Vec3,
    cancel: &dyn Fn() -> bool,
) -> Result<Leg, Fail> {
    let mut g = grid(s, manager, level);
    let (Some(from), Some(to)) = (seed(&g, a), seed(&g, b)) else {
        return Err(Fail::Apart(a, b));
    };
    let pool = flood(&mut g, from, to, cancel)?;
    let world = |at: [usize; 3]| s.world(at.map(|x| x as f64));
    if !pool.met {
        let stop = world(pool.closest);
        drop(g);
        let mut g = grid(s, manager, level);
        let other = flood(&mut g, to, pool.closest, cancel)?;
        return Err(Fail::Apart(stop, world(other.closest)));
    }
    distances(&mut g, &pool.nodes, cancel)?;
    let fine = s.finest() as f32;
    let cap = pool
        .nodes
        .iter()
        .map(|id| g.cell(*id).d)
        .filter(|d| *d < f32::MAX)
        .fold(fine, f32::max)
        .min(12.0);
    let Some(way) = cheapest(&mut g, from, to, cap, (0.0, f32::INFINITY), cancel)? else {
        return Err(Fail::Apart(a, b));
    };
    let mut raw: Vec<Vec3> = way.iter().map(|id| world(g.at(*id))).collect();
    let voxels = pool.nodes.len();
    drop(g);
    if raw.len() < 2 {
        raw = vec![a, b];
    }
    let last = raw.len() - 1;
    raw[0] = a;
    raw[last] = b;
    let level = level as f32;
    let points = refine(s, level, &raw).ok_or(Fail::Apart(a, b))?;
    let radius = radii(s, wall as f32, &points);
    Ok(Leg {
        points,
        radius,
        voxels,
    })
}

/// Every piece of the line lies in air.
pub fn sound(s: &Sampler, level: f32, points: &[Vec3]) -> bool {
    points.windows(2).all(|w| air::clear(s, level, w[0], w[1]))
}

/// Unit directions across `t`, each followed half a turn later by its mirror.
fn ring(t: Vec3, pairs: usize) -> Vec<Vec3> {
    let other = if t.x.abs() < 0.8 { Vec3::X } else { Vec3::Y };
    let u = (other - t * other.dot(t))
        .try_normalize()
        .unwrap_or(Vec3::Z);
    let v = t.cross(u);
    (0..2 * pairs)
        .map(|k| {
            let a = std::f64::consts::PI * k as f64 / pairs as f64;
            u * a.cos() + v * a.sin()
        })
        .collect()
}

fn tangent(points: &[Vec3], i: usize) -> Option<Vec3> {
    let (a, b) = (
        points[i.saturating_sub(2)],
        points[(i + 2).min(points.len() - 1)],
    );
    (b - a).try_normalize()
}

/// Moves each point towards the middle between the walls across the line. A point whose walls
/// are not met on both sides (the mouth of a branch) stays.
fn middle(s: &Sampler, level: f32, points: &[Vec3]) -> Vec<Vec3> {
    const PAIRS: usize = 8;
    let mut out = points.to_vec();
    for i in 1..points.len().saturating_sub(1) {
        let Some(t) = tangent(points, i) else {
            continue;
        };
        let dirs = ring(t, PAIRS);
        let met: Vec<Option<f64>> = dirs
            .iter()
            .map(|d| air::cast(s, level, points[i], *d, REACH).wall())
            .collect();
        let Some(mut off) = air::off_middle(&dirs, &met) else {
            continue;
        };
        off -= t * off.dot(t);
        let far = off.length();
        if far > 1.0 {
            off = off * (1.0 / far);
        }
        if air::clear(s, level, points[i], points[i] + off) {
            out[i] = points[i] + off;
        }
    }
    out
}

fn refine(s: &Sampler, level: f32, raw: &[Vec3]) -> Option<Vec<Vec3>> {
    let (even, step) = curve::resample(raw, STEP)?;
    if even.len() < 4 {
        return sound(s, level, &even).then_some(even);
    }
    let mut line = even.clone();
    // The stairs of the voxels go first, so that "across the line" means something.
    let calm = curve::smooth(&line, step, 1.5, &[]);
    if sound(s, level, &calm) {
        line = calm;
    }
    for _ in 0..2 {
        let moved = middle(s, level, &line);
        if sound(s, level, &moved) {
            line = moved;
        }
    }
    for sigma in [2.0, 1.0, 0.5] {
        let smooth = curve::smooth(&line, step, sigma, &[]);
        if sound(s, level, &smooth) {
            line = smooth;
            break;
        }
    }
    let (line, _) = curve::resample(&line, STEP)?;
    if sound(s, level, &line) {
        return Some(line);
    }
    // A passage one voxel wide: the way through the voxels themselves, if that holds.
    sound(s, level, &even).then_some(even)
}

/// Distance to the closest wall across the line at each point.
pub fn radii(s: &Sampler, level: f32, points: &[Vec3]) -> Vec<f64> {
    (0..points.len())
        .map(|i| {
            let Some(t) = tangent(points, i) else {
                return air::inscribed(s, level, points[i]);
            };
            ring(t, 8)
                .into_iter()
                .map(|d| {
                    let near = air::cast(s, level, points[i], d, REACH).free(REACH);
                    // The wall is where the values are half way up; where it is too thin to
                    // come that far, where they start to rise.
                    let on = points[i] + d * near;
                    match air::cast(s, HALF, on, d, 1.5) {
                        air::End::Wall(more) => near + more,
                        _ => near,
                    }
                })
                .fold(REACH, f64::min)
        })
        .collect()
}

/// Legs one after the other as one line. The joints are rounded where the rounded line still lies
/// in air.
pub fn join(s: &Sampler, level: f32, wall: f32, legs: &[&Leg]) -> Option<Leg> {
    let mut points: Vec<Vec3> = Vec::new();
    let mut held = Vec::new();
    for leg in legs {
        let skip = usize::from(!points.is_empty());
        points.extend(leg.points.iter().skip(skip));
        held.push(points.len().saturating_sub(1));
    }
    held.pop();
    let (even, step) = curve::resample(&points, STEP)?;
    let mut line = even;
    if !held.is_empty() && line.len() > 8 {
        let smooth = curve::smooth(&line, step, 1.2, &[]);
        if sound(s, level, &smooth) {
            line = smooth;
        }
    }
    let radius = radii(s, wall, &line);
    Some(Leg {
        points: line,
        radius,
        voxels: legs.iter().map(|l| l.voxels).sum(),
    })
}
