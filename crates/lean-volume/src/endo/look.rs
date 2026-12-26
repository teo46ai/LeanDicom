//! The camera: where it stands and looks along a way, and which openings lie ahead of it.

use lean_geometry::Vec3;

use super::air::{self, End};
use crate::vessel::{Curve, Sampler};

/// Vertical angle of view the window starts with, degrees.
pub const FOV: f64 = 75.0;
pub const FOV_RANGE: (f64, f64) = (45.0, 110.0);
/// How far a ray of the inner view is followed, mm.
pub const FAR: f64 = 400.0;

/// A camera: unit vectors, `up` across `forward`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub eye: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
}

fn across(v: Vec3, t: Vec3) -> Option<Vec3> {
    (v - t * v.dot(t)).try_normalize()
}

impl Pose {
    pub fn new(eye: Vec3, forward: Vec3, up: Vec3) -> Option<Self> {
        let forward = forward.try_normalize()?;
        Some(Self {
            eye,
            forward,
            up: across(up, forward)?,
        })
    }

    /// Looking along `forward` with the patient's front at the top where that means something,
    /// the head otherwise.
    pub fn upright(eye: Vec3, forward: Vec3) -> Option<Self> {
        let forward = forward.try_normalize()?;
        let front = -Vec3::Y;
        let up = if forward.dot(front).abs() < 0.9 {
            front
        } else {
            Vec3::Z
        };
        Self::new(eye, forward, up)
    }

    /// The picture's right. Looking from the head towards the feet with the front at the top it
    /// is the patient's right, as through an endoscope.
    pub fn right(&self) -> Vec3 {
        self.forward.cross(self.up)
    }

    /// Turned by `yaw` to the right and `pitch` upwards, radians, on the spot.
    pub fn turned(&self, yaw: f64, pitch: f64) -> Self {
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        let forward = (self.forward * cy + self.right() * sy) * cp + self.up * sp;
        let up = self.up * cp - (self.forward * cy + self.right() * sy) * sp;
        Self {
            eye: self.eye,
            forward,
            up,
        }
    }

    pub fn back(&self) -> Self {
        Self {
            eye: self.eye,
            forward: -self.forward,
            up: self.up,
        }
    }

    /// Direction through the picture place `x`, `y` (−1…1, to the right and down); `tan` is the
    /// tangent of half the vertical angle, `aspect` width by height.
    pub fn ray(&self, x: f64, y: f64, tan: f64, aspect: f64) -> Vec3 {
        let d = self.forward + self.right() * (x * tan * aspect) - self.up * (y * tan);
        d * (1.0 / d.length())
    }

    /// Picture place and distance along the view of a point in front of the camera.
    pub fn project(&self, p: Vec3, tan: f64, aspect: f64) -> Option<(f64, f64, f64)> {
        let d = p - self.eye;
        let z = d.dot(self.forward);
        (z > 1e-6).then(|| {
            (
                d.dot(self.right()) / (z * tan * aspect),
                -d.dot(self.up) / (z * tan),
                z,
            )
        })
    }
}

/// A way with what the camera needs along it.
#[derive(Clone)]
pub struct Path {
    pub curve: Curve,
    /// Distance to the wall at every [`super::route::STEP`] of the points the curve was made of.
    radius: Vec<f64>,
    /// Turn of the picture's top against the curve's own frame, radians.
    twist: f64,
}

impl Path {
    pub fn new(points: &[Vec3], radius: &[f64]) -> Option<Self> {
        let curve = Curve::new(points)?;
        let first = curve.at(0.0);
        let twist = Pose::upright(first.p, first.t)
            .map_or(0.0, |p| p.up.dot(first.v).atan2(p.up.dot(first.u)));
        Some(Self {
            curve,
            radius: radius.to_vec(),
            twist,
        })
    }

    pub fn length(&self) -> f64 {
        self.curve.length()
    }

    pub fn radius(&self, s: f64) -> f64 {
        if self.radius.is_empty() {
            return 3.0;
        }
        let x = (s / self.length().max(1e-9)).clamp(0.0, 1.0) * (self.radius.len() - 1) as f64;
        let i = (x as usize).min(self.radius.len().saturating_sub(2));
        let f = x - i as f64;
        self.radius[i] * (1.0 - f) + self.radius[(i + 1).min(self.radius.len() - 1)] * f
    }

    /// The camera at arc length `s`: on the line, looking at the line a little ahead (further in a
    /// wide lumen), the top carried along without rolling. The same `s` gives the same view.
    pub fn pose(&self, s: f64) -> Pose {
        let s = s.clamp(0.0, self.length());
        let f = self.curve.at(s);
        let ahead = (1.5 * self.radius(s)).clamp(3.0, 14.0);
        let to = if s + ahead <= self.length() {
            self.curve.at(s + ahead).p
        } else {
            let end = self.curve.at(self.length());
            end.p + end.t * (s + ahead - self.length())
        };
        let forward = (to - f.p).try_normalize().unwrap_or(f.t);
        let (sin, cos) = self.twist.sin_cos();
        let top = f.u * cos + f.v * sin;
        Pose::new(f.p, forward, top).unwrap_or(Pose {
            eye: f.p,
            forward: f.t,
            up: f.u,
        })
    }
}

/// A way on through the air, seen from the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opening {
    /// Towards its deepest place.
    pub dir: Vec3,
    /// How far the air goes there, mm.
    pub depth: f64,
    /// The ray ended where the data ends.
    pub edge: bool,
    /// Share of the looked-at field it fills.
    pub share: f64,
}

impl Opening {
    /// A place in it to go to: most of the way, never further than `most`.
    pub fn target(&self, eye: Vec3, most: f64) -> Vec3 {
        eye + self.dir * (0.8 * self.depth).min(most)
    }
}

/// What lies ahead of a camera.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ahead {
    /// Deepest first.
    pub openings: Vec<Opening>,
    /// With more than one opening: direction and distance of the ridge between them.
    pub ridge: Option<(Vec3, f64)>,
}

const SIDE: usize = 81;
/// Half angle of the field that is looked at, radians: a branch that leaves to the side is seen
/// from beside its mouth. Equal angles are equal steps in the field.
const FIELD: f64 = 1.5;

/// Openings ahead of `pose`: places the air reaches deeper than around them. Two openings are
/// two when a wall between them comes clearly closer than both (by an eighth of the shallower
/// one's depth and by 2.5 mm).
pub fn ahead(s: &Sampler, level: f32, pose: &Pose, radius: f64) -> Ahead {
    let most = 150.0;
    let mid = (SIDE as f64 - 1.0) / 2.0;
    let right = pose.right();
    let dir = |k: usize| -> Option<Vec3> {
        let (x, y) = ((k % SIDE) as f64 / mid - 1.0, (k / SIDE) as f64 / mid - 1.0);
        let r = x.hypot(y);
        if r > 1.0 {
            return None;
        }
        if r < 1e-9 {
            return Some(pose.forward);
        }
        let (sin, cos) = (r * FIELD).sin_cos();
        Some(pose.forward * cos + (right * x - pose.up * y) * (sin / r))
    };
    let mut cells: Vec<Option<End>> = vec![None; SIDE * SIDE];
    {
        let mut rows: Vec<&mut [Option<End>]> = cells.chunks_mut(SIDE).collect();
        crate::vessel::each(&mut rows, |y, row| {
            for (x, c) in row.iter_mut().enumerate() {
                *c = dir(y * SIDE + x).map(|d| air::cast(s, level, pose.eye, d, most));
            }
        });
    }
    let depth = |k: usize| cells[k].map(|e| e.free(most));
    let mut order: Vec<usize> = (0..cells.len()).filter(|k| cells[*k].is_some()).collect();
    let field = order.len().max(1) as f64;
    order.sort_by(|a, b| {
        depth(*b)
            .partial_cmp(&depth(*a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    // Water falling from the deepest place: a basin that meets a deeper one is its own opening
    // when the ridge between them is high enough.
    const NONE: usize = usize::MAX;
    let mut root = vec![NONE; cells.len()];
    fn find(root: &mut [usize], mut k: usize) -> usize {
        while root[k] != k {
            root[k] = root[root[k]];
            k = root[k];
        }
        k
    }
    let mut count = vec![0usize; cells.len()];
    let floor = (1.8 * radius).max(6.0);
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut ridge: Option<(usize, f64)> = None;
    for &k in &order {
        let h = depth(k).unwrap_or(0.0);
        root[k] = k;
        count[k] = 1;
        let (x, y) = ((k % SIDE) as isize, (k / SIDE) as isize);
        for (dx, dy) in [
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (1, -1),
            (-1, 1),
            (1, 1),
        ] {
            let (nx, ny) = (x + dx, y + dy);
            if nx < 0 || ny < 0 || nx >= SIDE as isize || ny >= SIDE as isize {
                continue;
            }
            let n = ny as usize * SIDE + nx as usize;
            if root[n] == NONE {
                continue;
            }
            let (a, b) = (find(&mut root, k), find(&mut root, n));
            if a == b {
                continue;
            }
            // The root of a basin is its deepest place.
            let (deep, shallow) = if depth(a) >= depth(b) { (a, b) } else { (b, a) };
            let peak = depth(shallow).unwrap_or(0.0);
            if peak >= floor && peak - h >= (0.12 * peak).max(2.5) && count[shallow] >= 8 {
                found.push((shallow, count[shallow]));
                if ridge.is_none_or(|r| h < r.1) {
                    ridge = Some((k, h));
                }
            }
            root[shallow] = deep;
            count[deep] += count[shallow];
        }
    }
    if let Some(&first) = order.first() {
        let top = find(&mut root, first);
        if depth(top).unwrap_or(0.0) >= floor {
            found.push((
                top,
                count[top] - found.iter().map(|f| f.1).sum::<usize>().min(count[top]),
            ));
        }
    }
    let mut openings: Vec<Opening> = found
        .into_iter()
        .filter_map(|(k, n)| {
            Some(Opening {
                dir: dir(k)?,
                depth: depth(k)?,
                edge: matches!(cells[k], Some(End::Edge(_))),
                share: n as f64 / field,
            })
        })
        .collect();
    openings.sort_by(|a, b| {
        b.depth
            .partial_cmp(&a.depth)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let ridge = (openings.len() > 1)
        .then_some(ridge)
        .flatten()
        .and_then(|(k, h)| Some((dir(k)?, h)));
    Ahead { openings, ridge }
}

/// The direction the air reaches furthest from `p`, and the furthest one in the half away from
/// it: the two ways along a lumen.
pub fn axis(s: &Sampler, level: f32, p: Vec3) -> Option<(Vec3, Vec3)> {
    let dirs = air::sphere(150);
    let free: Vec<f64> = dirs
        .iter()
        .map(|d| air::cast(s, level, p, *d, 150.0).free(150.0))
        .collect();
    let best = |keep: &dyn Fn(Vec3) -> bool| {
        (0..dirs.len()).filter(|k| keep(dirs[*k])).max_by(|a, b| {
            free[*a]
                .partial_cmp(&free[*b])
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    };
    let one = dirs[best(&|_| true)?];
    let other = dirs[best(&|d| d.dot(one) < -0.3)?];
    Some((one, other))
}
