//! Physical slabs in patient space. No VOI, polarity or display quantization.
//! Returned slices remain usable across arbitrary window/level changes.
use super::{Error, Filter, Interactive, ProjectionScratch, SNAP, Slice, TrackedBuffer, Volume};
use lean_geometry::{ImagePlane, PixelPoint, PixelSpacing, VoxelCoord};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Mip,
    MinIp,
}
impl Mode {
    fn wins(self, x: f64, old: f64) -> bool {
        match self {
            Self::Mip => x >= old,
            Self::MinIp => x <= old,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub enum Depth {
    Full,
    Millimeters(f64),
}
#[derive(Clone, Copy)]
pub struct Settings {
    pub mode: Mode,
    pub depth: Depth,
    /// Spacing on the dominant index axis, in voxels. Inclusive range 0.25..=4.
    pub step: f64,
    pub filter: Filter,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Mip,
            depth: Depth::Millimeters(20.),
            step: 1.,
            filter: Filter::Trilinear,
        }
    }
}
#[derive(Debug)]
pub enum ProjectionError {
    Core(Error),
    InvalidSettings,
    SampleLimit,
    UnsupportedGrid,
}
use ProjectionError::{Core, InvalidSettings, SampleLimit, UnsupportedGrid};
type Result<T> = std::result::Result<T, ProjectionError>;
fn poll(stop: &dyn Fn() -> bool) -> Result<()> {
    if stop() {
        Err(Core(Error::Cancelled))
    } else {
        Ok(())
    }
}
fn xyz(v: VoxelCoord) -> [f64; 3] {
    [v.i, v.j, v.k]
}
struct Rays {
    d: [f64; 3],
    high: [f64; 3],
    half: f64,
    axis: usize,
    dt: f64,
    settings: Settings,
}
impl Rays {
    fn new(v: &Volume, plane: &ImagePlane, s: Settings) -> Result<Self> {
        let half = match s.depth {
            Depth::Full => f64::INFINITY,
            Depth::Millimeters(x) if x.is_finite() && x > 0. => x * 0.5,
            _ => return Err(InvalidSettings),
        };
        if !(0.25..=4.).contains(&s.step) {
            return Err(InvalidSettings);
        }
        let g = v.geometry();
        // Inverse linear part, retaining gantry tilt without subtracting large origins.
        let n = plane.normal().try_normalize().ok_or(InvalidSettings)?;
        let k = n.dot(g.normal()) / g.normal_spacing();
        let a = n - g.step() * k;
        let d = [
            a.dot(g.x_direction()) / g.column_spacing(),
            a.dot(g.y_direction()) / g.row_spacing(),
            k,
        ];
        let mut axis = 0;
        for i in 1..3 {
            if d[i].abs() > d[axis].abs() {
                axis = i
            }
        }
        let speed = d[axis].abs();
        if !d.iter().all(|x| x.is_finite()) || speed < 1e-12 {
            return Err(InvalidSettings);
        }
        let dt = s.step / speed;
        if !dt.is_finite() || dt <= 0. {
            return Err(InvalidSettings);
        }
        Ok(Self {
            d,
            high: [
                (g.nx() - 1) as f64,
                (g.ny() - 1) as f64,
                (g.nz() - 1) as f64,
            ],
            half,
            axis,
            dt,
            settings: s,
        })
    }
    fn span(&self, p: [f64; 3]) -> Option<(f64, f64)> {
        let (mut lo, mut hi) = (-self.half, self.half);
        for ((x, d), end) in p.into_iter().zip(self.d).zip(self.high) {
            if d.abs() < 1e-12 {
                if x < -1e-7 || x > end + 1e-7 {
                    return None;
                }
            } else {
                let a = -x / d;
                let b = (end - x) / d;
                lo = lo.max(a.min(b));
                hi = hi.min(a.max(b));
                if lo > hi + 1e-9 {
                    return None;
                }
            }
        }
        Some((lo, hi.max(lo)))
    }
    fn reduce(&self, v: &Volume, p: [f64; 3], stop: &dyn Fn() -> bool) -> Result<f64> {
        let Some((lo, hi)) = self.span(p) else {
            return Ok(f64::NAN);
        };
        let anchor = -p[self.axis] / self.d[self.axis];
        let first = ((lo - anchor) / self.dt - 1e-9).ceil();
        let last = ((hi - anchor) / self.dt + 1e-9).floor();
        let count = last - first + 1.;
        if !count.is_finite() || count > 8192. || (hi - lo) / self.dt > 8188. {
            return Err(SampleLimit);
        }
        let mut best = f64::NAN;
        let mut visit = |t: f64| {
            let q = VoxelCoord::new(
                p[0] + t * self.d[0],
                p[1] + t * self.d[1],
                p[2] + t * self.d[2],
            );
            if let Some(x) = v.sample_voxel(q, self.settings.filter)
                && (best.is_nan() || self.settings.mode.wins(x, best))
            {
                best = x
            }
        };
        visit(lo);
        for i in 0..count.max(0.) as usize {
            if i % 64 == 0 {
                poll(stop)?
            }
            let t = anchor + (first + i as f64) * self.dt;
            if t > lo + 1e-9 && t < hi - 1e-9 {
                visit(t)
            }
        }
        if hi > lo + 1e-9 {
            visit(hi)
        }
        Ok(best)
    }
}
impl Volume {
    fn projection_output(&self, plane: ImagePlane) -> Result<Slice> {
        let n = (plane.columns() as usize)
            .checked_mul(plane.rows() as usize)
            .ok_or(Core(Error::Overflow))?;
        let values =
            TrackedBuffer::new_filled(&self.manager, ProjectionScratch, Interactive, n, f64::NAN)
                .map_err(|e| Core(e.into()))?;
        Ok(Slice { plane, values })
    }
    /// The plane supplies output pixel centers and the slab midplane.
    /// NaN indicates a ray without a valid sample.
    pub fn project(
        &self,
        plane: ImagePlane,
        s: Settings,
        stop: &dyn Fn() -> bool,
    ) -> Result<Slice> {
        poll(stop)?;
        let rays = Rays::new(self, &plane, s)?;
        let mut result = self.projection_output(plane)?;
        self.project_rows(&plane, &rays, 0, result.values.as_mut_slice(), stop)?;
        poll(stop)?;
        Ok(result)
    }
    fn project_rows(
        &self,
        plane: &ImagePlane,
        rays: &Rays,
        first: usize,
        values: &mut [f64],
        stop: &dyn Fn() -> bool,
    ) -> Result<()> {
        let width = plane.columns() as usize;
        for (y, row) in values.chunks_mut(width).enumerate() {
            for (x, out) in row.iter_mut().enumerate() {
                if x % 16 == 0 {
                    poll(stop)?
                }
                let point = plane.pixel_to_patient(PixelPoint::new(x as f64, (first + y) as f64));
                let p = self
                    .g
                    .patient_to_voxel(point)
                    .ok_or(Core(Error::InvalidPlane))?;
                *out = rays.reduce(self, xyz(p), stop)?;
            }
        }
        Ok(())
    }
}

/// Incremental source-aligned slabs. Radius is a count of whole center intervals
/// on either side. Never round a physical slab to use this path.
pub struct NativeSweep<'a> {
    volume: &'a Volume,
    mode: Mode,
    radius: usize,
    previous: Option<(usize, usize)>,
    winners: TrackedBuffer<u16>,
}
impl<'a> NativeSweep<'a> {
    /// Only for stacks without shear: the drift over the whole stack must stay
    /// well inside the sampler's snapping distance, so that rounding noise on
    /// rotated sources is accepted and any real tilt is refused. Zero radius
    /// selects one native plane.
    pub fn new(
        volume: &'a Volume,
        mode: Mode,
        radius: usize,
        stop: &dyn Fn() -> bool,
    ) -> Result<Self> {
        poll(stop)?;
        let g = volume.geometry();
        let shear = g.in_plane_shear_per_slice();
        let drift = (shear.dot(g.x_direction()) / g.column_spacing())
            .abs()
            .max((shear.dot(g.y_direction()) / g.row_spacing()).abs())
            * (g.nz() - 1) as f64;
        if drift.is_nan() || drift > SNAP * 0.1 {
            return Err(UnsupportedGrid);
        }
        if radius >= g.nz() {
            return Err(InvalidSettings);
        }
        if (2 * radius).min(g.nz() - 1) > 8188 {
            return Err(SampleLimit);
        }
        let n = volume.data.len() / g.nz();
        let winners =
            TrackedBuffer::new_filled(&volume.manager, ProjectionScratch, Interactive, n, u16::MAX)
                .map_err(|e| Core(e.into()))?;
        Ok(Self {
            volume,
            mode,
            radius,
            previous: None,
            winners,
        })
    }
    /// Both directions and arbitrary jumps are supported. Dropping this object
    /// releases its index buffer. An interrupted update invalidates all indices.
    pub fn at(&mut self, k: usize, stop: &dyn Fn() -> bool) -> Result<Slice> {
        poll(stop)?;
        let v = self.volume;
        let g = v.geometry();
        if k >= g.nz() {
            return Err(InvalidSettings);
        }
        let lo = k.saturating_sub(self.radius);
        let hi = (k + self.radius).min(g.nz() - 1);
        let plane = ImagePlane::new(
            g.voxel_to_patient(VoxelCoord::new(0., 0., k as f64)),
            g.x_direction(),
            g.y_direction(),
            PixelSpacing::new(g.row_spacing(), g.column_spacing()),
            g.ny(),
            g.nx(),
        )
        .map_err(|_| Core(Error::InvalidPlane))?;
        let mut result = v.projection_output(plane)?;
        let prev = self.previous.take();
        let n = self.winners.len();
        let winners = self.winners.as_mut_slice();
        let out = result.values.as_mut_slice();
        // Keep the overlap when few winners left the window; otherwise a whole
        // slab pass is cheaper than visiting that many columns one by one.
        let gone = |w: u16| w != u16::MAX && !(lo..=hi).contains(&(w as usize));
        let prev = prev.filter(|&(a, b)| {
            a <= hi && lo <= b && winners.iter().filter(|&&w| gone(w)).count() < n / 8
        });
        let added = match prev {
            Some((a, b)) => {
                for (i, (&w, value)) in winners.iter().zip(out.iter_mut()).enumerate() {
                    if i % 4096 == 0 {
                        poll(stop)?
                    }
                    // An empty old interval has no valid samples in the overlap.
                    if w != u16::MAX && !gone(w) {
                        let (x, y) = (i % g.nx() as usize, i / g.nx() as usize);
                        *value = v.voxel(x, y, w as usize).unwrap_or(f64::NAN);
                    }
                }
                [lo..a, b + 1..hi + 1]
            }
            None => {
                winners.fill(u16::MAX);
                [lo..hi + 1, 0..0]
            }
        };
        // Expired columns first: folding would give them an in-window winner
        // and hide that the overlap was never examined.
        if prev.is_some() {
            let mut rescanned = 0usize;
            for (i, (winner, value)) in winners.iter_mut().zip(out.iter_mut()).enumerate() {
                if !gone(*winner) {
                    continue;
                }
                if rescanned.is_multiple_of(256) {
                    poll(stop)?
                }
                rescanned += 1;
                let (x, y) = (i % g.nx() as usize, i / g.nx() as usize);
                let (mut best, mut index) = (f64::NAN, u16::MAX);
                for z in lo..=hi {
                    if let Some(t) = v.voxel(x, y, z)
                        && (best.is_nan() || self.mode.wins(t, best))
                    {
                        best = t;
                        index = z as u16;
                    }
                }
                *winner = index;
                *value = best;
            }
        }
        for z in added.into_iter().flatten() {
            v.fold_slice(self.mode, z, out, winners, stop)?;
        }
        poll(stop)?;
        self.previous = Some((lo, hi));
        Ok(result)
    }
}
impl Volume {
    /// Merge native slice `z` into running extrema, in memory order.
    fn fold_slice(
        &self,
        mode: Mode,
        z: usize,
        out: &mut [f64],
        winners: &mut [u16],
        stop: &dyn Fn() -> bool,
    ) -> Result<()> {
        const BLOCK: usize = 4096;
        let n = out.len();
        let m = self.map.as_slice()[z];
        let offset = m.offset();
        let (low, high) = m.padding.unwrap_or((1, 0));
        let data = &self.data.as_slice()[z * n..(z + 1) * n];
        for ((data, out), winners) in data
            .chunks(BLOCK)
            .zip(out.chunks_mut(BLOCK))
            .zip(winners.chunks_mut(BLOCK))
        {
            poll(stop)?;
            for ((&stored, best), winner) in data.iter().zip(out).zip(winners) {
                let raw = i32::from(stored) - offset;
                if low <= raw && raw <= high {
                    continue;
                }
                let t = f64::from(raw) * m.slope + m.intercept;
                if best.is_nan() || mode.wins(t, *best) {
                    *best = t;
                    *winner = z as u16;
                }
            }
        }
        Ok(())
    }
}

pub mod pool;
