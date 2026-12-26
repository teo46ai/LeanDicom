//! What air is at a chosen place. A very low value alone is not an airway: the place has to lie
//! in air that walls enclose, and the level between air and wall comes from the picture there.

use lean_geometry::Vec3;

use crate::vessel::Sampler;

/// The surroundings of a chosen place have to be below this, HU.
pub const AIR_MOST: f64 = -880.0;
/// The level between air and wall never comes closer to lung tissue than this, HU.
const LEVEL_MOST: f64 = -865.0;
/// How far a wall is looked for, mm. An airway is narrower than this.
pub const REACH: f64 = 40.0;

/// Wall sensitivity: how faint a wall may be and still count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sense {
    Low,
    #[default]
    Normal,
    High,
}

impl Sense {
    pub const ALL: [Self; 3] = [Self::Low, Self::Normal, Self::High];

    /// How far above the air of the chosen place a voxel of the way may lie, HU.
    pub fn margin(self) -> f64 {
        match self {
            Self::Low => 130.0,
            Self::Normal => 90.0,
            Self::High => 60.0,
        }
    }
    /// The value at which the inner view draws the wall, HU.
    pub fn wall(self) -> f64 {
        match self {
            Self::Low => -600.0,
            Self::Normal => -700.0,
            Self::High => -800.0,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Normal => "Normal",
            Self::High => "High",
        }
    }
}

/// A chosen place after it was looked at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seed {
    /// Where the user pointed.
    pub clicked: Vec3,
    /// The middle of the lumen near it, or the same place.
    pub p: Vec3,
    /// Distance to the closest wall, mm.
    pub radius: f64,
    /// Values below this are air of this lumen, HU.
    pub level: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Outside the data.
    Outside,
    /// No air here.
    NotAir,
    /// Air without walls around it: outside the body, or a space too wide for an airway.
    Open,
}

/// How a ray ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    Wall(f64),
    /// The data ended here: nothing is known beyond.
    Edge(f64),
    Far,
}

impl End {
    pub fn wall(self) -> Option<f64> {
        match self {
            Self::Wall(t) => Some(t),
            _ => None,
        }
    }
    /// How far the ray went through air.
    pub fn free(self, most: f64) -> f64 {
        match self {
            Self::Wall(t) | Self::Edge(t) => t,
            Self::Far => most,
        }
    }
}

/// Follows a ray through values below `level` to the first one that is not.
pub fn cast(s: &Sampler, level: f32, from: Vec3, dir: Vec3, most: f64) -> End {
    let step = 0.5 * s.finest();
    let o = s.index(from);
    // Voxel indices are linear in the place: one step of the ray is one step of the index.
    let unit = {
        let (a, b) = (s.index(Vec3::ZERO), s.index(dir));
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
    };
    let at = |t: f64| s.at_index([o[0] + unit[0] * t, o[1] + unit[1] * t, o[2] + unit[2] * t]);
    let mut t = 0.0;
    while t < most {
        let next = (t + step).min(most);
        let v = at(next);
        if v.is_nan() {
            return End::Edge(t);
        }
        if v >= level {
            let (mut lo, mut hi) = (t, next);
            for _ in 0..7 {
                let mid = 0.5 * (lo + hi);
                if at(mid) >= level {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return End::Wall(0.5 * (lo + hi));
        }
        t = next;
    }
    End::Far
}

/// Whether the straight way from `a` to `b` lies in air, looked at every fifth of a millimeter or
/// finer.
pub fn clear(s: &Sampler, level: f32, a: Vec3, b: Vec3) -> bool {
    let n = (a.distance(b) / (0.3 * s.finest()).min(0.2))
        .ceil()
        .max(1.0) as usize;
    (0..=n).all(|k| s.at(a + (b - a) * (k as f64 / n as f64)) < level)
}

/// Directions spread evenly over the sphere; the second half mirrors the first.
pub fn sphere(pairs: usize) -> Vec<Vec3> {
    let golden = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    let mut out: Vec<Vec3> = (0..pairs)
        .map(|k| {
            let z = (k as f64 + 0.5) / pairs as f64;
            let r = (1.0 - z * z).sqrt();
            let a = golden * k as f64;
            Vec3::new(r * a.cos(), r * a.sin(), z)
        })
        .collect();
    let mirrored: Vec<Vec3> = out.iter().map(|d| -*d).collect();
    out.extend(mirrored);
    out
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}

/// Solves `a·x = b` for a symmetric positive matrix.
fn solve(a: [[f64; 3]; 3], b: Vec3) -> Option<Vec3> {
    let col = |k: usize| Vec3::new(a[0][k], a[1][k], a[2][k]);
    let det = col(0).dot(col(1).cross(col(2)));
    if det.abs() < 1e-12 {
        return None;
    }
    Some(
        Vec3::new(
            b.dot(col(1).cross(col(2))),
            col(0).dot(b.cross(col(2))),
            col(0).dot(col(1).cross(b)),
        ) * (1.0 / det),
    )
}

/// The place off the middle between opposite walls, from the rays that met one on both sides.
/// `d` holds a direction and then its mirror for every pair.
pub(crate) fn off_middle(dirs: &[Vec3], met: &[Option<f64>]) -> Option<Vec3> {
    let pairs = dirs.len() / 2;
    let mut both: Vec<f64> = (0..pairs)
        .filter_map(|k| Some(met[k]?.max(met[k + pairs]?)))
        .collect();
    let most = 2.5 * median(&mut both)?;
    let (mut a, mut b, mut n) = ([[0.0; 3]; 3], Vec3::ZERO, 0usize);
    for k in 0..pairs {
        let (Some(x), Some(y)) = (met[k], met[k + pairs]) else {
            continue;
        };
        if x > most || y > most {
            continue;
        }
        let d = dirs[k];
        let e = [d.x, d.y, d.z];
        for i in 0..3 {
            for j in 0..3 {
                a[i][j] += e[i] * e[j];
            }
        }
        b += d * (0.5 * (x - y));
        n += 1;
    }
    if n * 4 < pairs {
        return None;
    }
    // Along the lumen no pair meets a wall: nothing is known there and nothing moves.
    for (i, row) in a.iter_mut().enumerate() {
        row[i] += 0.05 * n as f64;
    }
    solve(a, b)
}

/// Distance from `p` to the closest wall, mm; at most [`REACH`].
pub fn inscribed(s: &Sampler, level: f32, p: Vec3) -> f64 {
    sphere(40)
        .into_iter()
        .map(|d| cast(s, level, p, d, REACH).free(REACH))
        .fold(REACH, f64::min)
}

/// Looks at a chosen place. With `snap` the place moves into the middle of the lumen around it,
/// never further than about its width and never through anything that is not air.
pub fn probe(s: &Sampler, p: Vec3, sense: Sense, snap: bool) -> Result<Seed, Refusal> {
    if s.at(p).is_nan() {
        return Err(Refusal::Outside);
    }
    let fine = s.finest();
    let low = |q: Vec3| f64::from(s.at(q)) < AIR_MOST - 30.0;
    let mut at = p;
    if !low(p) {
        // A press on the rim of the wall: the air right beside it is meant.
        let n = (2.0 / (0.5 * fine)).ceil() as i32;
        let mut best: Option<(f64, Vec3)> = None;
        for z in -n..=n {
            for y in -n..=n {
                for x in -n..=n {
                    let o = Vec3::new(f64::from(x), f64::from(y), f64::from(z)) * (0.5 * fine);
                    let d = o.length();
                    if d <= 2.0 && low(p + o) && best.is_none_or(|b| d < b.0) {
                        best = Some((d, p + o));
                    }
                }
            }
        }
        at = best.ok_or(Refusal::NotAir)?.1;
    }
    let mut near = Vec::new();
    let n = (1.2 / (0.75 * fine)).ceil().max(1.0) as i32;
    for z in -n..=n {
        for y in -n..=n {
            for x in -n..=n {
                let o = Vec3::new(f64::from(x), f64::from(y), f64::from(z)) * (0.75 * fine);
                let v = s.at(at + o);
                if o.length() <= 1.2f64.max(fine) && v.is_finite() {
                    near.push(f64::from(v));
                }
            }
        }
    }
    let air = median(&mut near).ok_or(Refusal::Outside)?;
    if air > AIR_MOST {
        return Err(Refusal::NotAir);
    }
    let level = (air + sense.margin()).min(LEVEL_MOST);
    let dirs = sphere(48);
    let look = |c: Vec3| -> Vec<Option<f64>> {
        dirs.iter()
            .map(|d| cast(s, level as f32, c, *d, REACH).wall())
            .collect()
    };
    // The lumen runs where the walls are furthest on both sides; a place is put into the middle
    // across that direction and stays where it is along it.
    let along = |met: &[Option<f64>]| -> Vec3 {
        let pairs = dirs.len() / 2;
        let free = |k: usize| met[k].unwrap_or(REACH);
        (0..pairs)
            .max_by(|a, b| {
                let of = |k: usize| free(k).min(free(k + pairs));
                of(*a).total_cmp(&of(*b))
            })
            .map_or(Vec3::Z, |k| dirs[k])
    };
    let mut met = look(at);
    if met.iter().flatten().count() * 2 < dirs.len() {
        return Err(Refusal::Open);
    }
    if snap {
        let mut walls: Vec<f64> = met.iter().flatten().copied().collect();
        let most = (1.5 * median(&mut walls).unwrap_or(3.0)).clamp(3.0, 12.0);
        let mut c = at;
        for _ in 0..6 {
            let Some(mut off) = off_middle(&dirs, &met) else {
                break;
            };
            let axis = along(&met);
            off -= axis * off.dot(axis);
            let closest = met.iter().flatten().fold(REACH, |m, x| m.min(*x));
            let far = off.length();
            if far > 0.8 * closest {
                off = off * (0.8 * closest / far);
            }
            let next = c + off;
            if next.distance(at) > most || !clear(s, level as f32, c, next) {
                break;
            }
            c = next;
            met = look(c);
            if far < 0.05 {
                break;
            }
        }
        at = c;
    }
    let radius = met.iter().flatten().fold(REACH, |m, x| m.min(*x));
    Ok(Seed {
        clicked: p,
        p: at,
        radius,
        level,
    })
}
