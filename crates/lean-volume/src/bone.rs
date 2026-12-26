//! 12A.8: the bone surface of the shaded surface method, after the C++ viewer's reconstructed
//! bone (read-only archive: `mip_bone_reconstruction.h` `reconstructMask` / `reconstruct`, used
//! by `mip_projection.cpp` `prepareFast3D` whenever the preset is bone and the CT is verified HU).
//!
//! The C++ bone model is not the plain 220 HU iso-surface of its classic selection field (that
//! path serves unverified data only). It classifies the sample grid first:
//! - cortex: values of at least the floor (114 HU at the default selectivity) that are reachable
//!   within 4 mm (city-block, physical half-millimeter steps, through floor-or-more values) from
//!   a core sample of at least 310 HU that has a 6-neighbor of at least 185 HU;
//! - weak cortex: at least 218 HU with two in-plane neighbors of that much (kept only next to
//!   medulla, so a free contrast band of the same density never becomes bone by itself);
//! - medulla: regions of a slice enclosed by cortex (at most 1450 mm², 48 mm per side, mostly
//!   valid tissue with a marrow or trabecular signal) that are confirmed by the slice above or
//!   below.
//!
//! The surface is the zero level of a signed field: cortex `max(1, v - floor)`, medulla
//! `clamp((v + 180) / 4, 3, 24)`, everything else `clamp(v - floor, -10000, -1)`. Thresholds move
//! with the user's shift the way the C++ selectivity moves them. Unlike the C++ viewer, which
//! samples a grid of at most 10.5 M cells (every second voxel of a 512² CT), this runs on the
//! grid the model is extracted from (full resolution whenever the volume is resident in full).
//!
//! No hole is closed, no component removed and nothing is joined: the medulla only fills a region
//! the cortex encloses in its own slice, which removes the inner (marrow) surface.
//!
//! The shading of the bone model is computed here too, once per model: a normal from a smoothed
//! gradient of the field, a local occlusion of the surroundings and a density tone read a few
//! millimeters inside the bone (see [`shade`]).

use std::sync::atomic::{AtomicBool, Ordering};

/// Sample classes.
pub const BACKGROUND: u8 = 0;
pub const CORTEX: u8 = 1;
pub const MEDULLA: u8 = 2;
const WEAK: u8 = 3;
/// Slice-enclosed candidate flag during the reconstruction.
const CANDIDATE: u8 = 0x80;

/// Floor of the cortex at the default selectivity (C++ `reconstructionFloor(0.5)`).
pub const FLOOR_HU: f64 = 114.0;

/// The thresholds of one shift (HU added to every threshold of the preset; the C++ selectivity
/// minus one half is `shift / 120`, clamped like its slider to 2..98 %).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    pub floor: f64,
    pub core: f64,
    pub support: f64,
    pub weak: f64,
    /// Growth radius in half millimeters.
    pub radius: u8,
}

impl Levels {
    pub fn of(shift: f64) -> Self {
        let s = if shift.is_finite() {
            (shift / 120.0).clamp(-0.48, 0.48)
        } else {
            0.0
        };
        Self {
            floor: FLOOR_HU + s * 120.0,
            core: 310.0 + s * 250.0,
            support: 185.0 + s * 140.0,
            weak: 218.0 + s * 140.0,
            radius: (8.0 - s * 5.0).round() as u8,
        }
    }
}

/// The signed field of a sample of class `class` and calibrated value `v`: material when > 0.
pub fn field(class: u8, v: f64, floor: f64) -> f64 {
    match class {
        CORTEX => (v - floor).max(1.0),
        MEDULLA => ((v + 180.0) * 0.25).clamp(3.0, 24.0),
        _ => (v - floor).clamp(-10000.0, -1.0),
    }
}

/// The class of every sample of a grid of `n` samples (x fastest).
#[derive(Clone, Debug)]
pub struct Classes {
    pub n: [usize; 3],
    pub levels: Levels,
    data: Vec<u8>,
}

impl Classes {
    pub fn class(&self, i: usize, j: usize, k: usize) -> u8 {
        self.data[(k * self.n[1] + j) * self.n[0] + i]
    }
    pub fn bytes(n: [usize; 3]) -> u64 {
        n.iter().map(|&v| v as u64).product()
    }
    /// Samples of each class: background, cortex, medulla.
    pub fn counts(&self) -> [usize; 3] {
        let mut c = [0; 3];
        for &v in &self.data {
            c[usize::from(v.min(2))] += 1;
        }
        c
    }
}

fn workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16)
}

/// Runs `job(k, slice)` for every slice of `data` (`plane` samples each) on a few threads.
fn per_slice(data: &mut [u8], plane: usize, job: &(dyn Fn(usize, &mut [u8]) + Sync)) {
    let slices = data.len() / plane.max(1);
    let per = slices.div_ceil(workers()).max(1);
    std::thread::scope(|scope| {
        for (c, chunk) in data.chunks_mut(per * plane).enumerate() {
            scope.spawn(move || {
                for (s, slice) in chunk.chunks_mut(plane).enumerate() {
                    job(c * per + s, slice);
                }
            });
        }
    });
}

/// Classifies the grid. `value(i, j, k)` is the calibrated value of a sample, `None` for padding
/// or a value the HU filter drops; `mm` is the physical length of one sample step per axis.
/// Returns `None` when cancelled.
pub fn reconstruct(
    n: [usize; 3],
    mm: [f64; 3],
    levels: Levels,
    value: &(dyn Fn(usize, usize, usize) -> Option<f64> + Sync),
    cancel: &AtomicBool,
) -> Option<Classes> {
    let [nx, ny, nz] = n;
    let row = nx;
    let plane = nx * ny;
    let total = plane * nz;
    let stop = || cancel.load(Ordering::Relaxed);
    let low = levels.floor;
    const BLOCKED: u8 = 255;
    const WEAK_DIST: u8 = 254;
    let radius = i32::from(levels.radius);
    let cost = |v: f64| (2.0 * v - 1e-9).ceil().clamp(1.0, 255.0) as i32;
    let (dx, dy, dz) = (cost(mm[0]), cost(mm[1]), cost(mm[2]));
    let mut d = vec![BLOCKED; total];
    if plane == 0 || nz == 0 {
        return Some(Classes {
            n,
            levels,
            data: d.iter().map(|_| BACKGROUND).collect(),
        });
    }
    // Seeds: floor-or-more samples are reachable, supported cores are the sources.
    per_slice(&mut d, plane, &|k, slice| {
        if stop() {
            return;
        }
        let supported =
            |i: usize, j: usize, k: usize| value(i, j, k).is_some_and(|v| v >= levels.support);
        for j in 0..ny {
            for i in 0..nx {
                let Some(v) = value(i, j, k) else { continue };
                if v < low {
                    continue;
                }
                let at = j * row + i;
                slice[at] = WEAK_DIST;
                if v < levels.core {
                    continue;
                }
                if (i > 0 && supported(i - 1, j, k))
                    || (i + 1 < nx && supported(i + 1, j, k))
                    || (j > 0 && supported(i, j - 1, k))
                    || (j + 1 < ny && supported(i, j + 1, k))
                    || (k > 0 && supported(i, j, k - 1))
                    || (k + 1 < nz && supported(i, j, k + 1))
                {
                    slice[at] = 0;
                }
            }
        }
    });
    if stop() {
        return None;
    }
    // Bounded growth: one forward and one backward raster pass (as the C++ viewer).
    for backwards in [false, true] {
        for zz in 0..nz {
            if stop() {
                return None;
            }
            let z = if backwards { nz - 1 - zz } else { zz };
            for yy in 0..ny {
                let y = if backwards { ny - 1 - yy } else { yy };
                for xx in 0..nx {
                    let x = if backwards { nx - 1 - xx } else { xx };
                    let i = (z * ny + y) * row + x;
                    let here = d[i];
                    if here == 0 || here == BLOCKED {
                        continue;
                    }
                    let mut best = i32::from(here);
                    let mut grow = |j: usize, step: i32| {
                        let v = i32::from(d[j]) + step;
                        if v <= radius {
                            best = best.min(v);
                        }
                    };
                    if backwards {
                        if x + 1 < nx {
                            grow(i + 1, dx);
                        }
                        if y + 1 < ny {
                            grow(i + row, dy);
                        }
                        if z + 1 < nz {
                            grow(i + plane, dz);
                        }
                    } else {
                        if x > 0 {
                            grow(i - 1, dx);
                        }
                        if y > 0 {
                            grow(i - row, dy);
                        }
                        if z > 0 {
                            grow(i - plane, dz);
                        }
                    }
                    d[i] = best as u8;
                }
            }
        }
    }
    let shaped = nx >= 3 && ny >= 3 && nz >= 2;
    // Cortex and weak cortex.
    per_slice(&mut d, plane, &|k, slice| {
        if stop() {
            return;
        }
        let strong = |i: usize, j: usize| value(i, j, k).is_some_and(|v| v >= levels.weak);
        for j in 0..ny {
            for i in 0..nx {
                let at = j * row + i;
                if i32::from(slice[at]) <= radius {
                    slice[at] = CORTEX;
                    continue;
                }
                slice[at] = BACKGROUND;
                if !shaped || !strong(i, j) {
                    continue;
                }
                let planar = usize::from(i > 0 && strong(i - 1, j))
                    + usize::from(i + 1 < nx && strong(i + 1, j))
                    + usize::from(j > 0 && strong(i, j - 1))
                    + usize::from(j + 1 < ny && strong(i, j + 1));
                if planar >= 2 {
                    slice[at] = WEAK;
                }
            }
        }
    });
    if stop() {
        return None;
    }
    if !shaped {
        return Some(Classes { n, levels, data: d });
    }
    // Regions of a slice enclosed by cortex: candidates.
    per_slice(&mut d, plane, &|k, slice| {
        if stop() || slice.iter().all(|&c| c == BACKGROUND) {
            return;
        }
        let barrier = |c: u8| c == CORTEX || c == WEAK;
        let mut visited = vec![false; plane];
        let mut queue: Vec<u32> = Vec::new();
        let neighbours = |i: usize, out: &mut [usize; 4]| -> usize {
            let (x, y) = (i % row, i / row);
            let mut n = 0;
            if x > 0 {
                out[n] = i - 1;
                n += 1;
            }
            if x + 1 < nx {
                out[n] = i + 1;
                n += 1;
            }
            if y > 0 {
                out[n] = i - row;
                n += 1;
            }
            if y + 1 < ny {
                out[n] = i + row;
                n += 1;
            }
            n
        };
        let flood = |queue: &mut Vec<u32>, visited: &mut [bool], from: usize, slice: &[u8]| {
            let mut head = from;
            let mut around = [0usize; 4];
            while head < queue.len() {
                let i = queue[head] as usize;
                head += 1;
                let m = neighbours(i, &mut around);
                for &j in &around[..m] {
                    if !visited[j] && !barrier(slice[j]) {
                        visited[j] = true;
                        queue.push(j as u32);
                    }
                }
            }
        };
        let seed = |i: usize, queue: &mut Vec<u32>, visited: &mut [bool], slice: &[u8]| {
            if !visited[i] && !barrier(slice[i]) {
                visited[i] = true;
                queue.push(i as u32);
            }
        };
        for x in 0..nx {
            seed(x, &mut queue, &mut visited, slice);
            seed((ny - 1) * row + x, &mut queue, &mut visited, slice);
        }
        for y in 0..ny {
            seed(y * row, &mut queue, &mut visited, slice);
            seed(y * row + row - 1, &mut queue, &mut visited, slice);
        }
        flood(&mut queue, &mut visited, 0, slice);
        for start in 0..plane {
            if visited[start] || barrier(slice[start]) {
                continue;
            }
            queue.clear();
            seed(start, &mut queue, &mut visited, slice);
            flood(&mut queue, &mut visited, 0, slice);
            let (mut x0, mut y0, mut x1, mut y1) = (nx, ny, 0, 0);
            let (mut usable, mut signal) = (0usize, 0usize);
            for &i in &queue {
                let i = i as usize;
                let (x, y) = (i % row, i / row);
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
                if let Some(v) = value(x, y, k)
                    && v >= -170.0
                {
                    usable += 1;
                    signal += usize::from(v <= -20.0 || v >= 85.0);
                }
            }
            let count = queue.len();
            let area = count as f64 * mm[0] * mm[1];
            if area > 1450.0
                || (x1 - x0 + 1) as f64 * mm[0] > 48.0
                || (y1 - y0 + 1) as f64 * mm[1] > 48.0
                || usable * 5 < count * 4
                || signal * 4 < count
            {
                continue;
            }
            for &i in &queue {
                let i = i as usize;
                if value(i % row, i / row, k).is_some_and(|v| v >= -170.0) {
                    slice[i] |= CANDIDATE;
                }
            }
        }
    });
    if stop() {
        return None;
    }
    // Medulla: a candidate confirmed by the slice above or below (candidate or cortex there).
    let confirmed: Vec<usize> = (0..total)
        .filter(|&i| {
            if d[i] & CANDIDATE == 0 {
                return false;
            }
            let z = i / plane;
            let near = |j: usize| d[j] & CANDIDATE != 0 || d[j] & !CANDIDATE == CORTEX;
            (z > 0 && near(i - plane)) || (z + 1 < nz && near(i + plane))
        })
        .collect();
    for &i in &confirmed {
        d[i] = MEDULLA | CANDIDATE;
    }
    // Weak cortex counts only next to medulla in its slice.
    per_slice(&mut d, plane, &|_, slice| {
        let mut around = [0usize; 4];
        for i in 0..plane {
            if slice[i] & !CANDIDATE != MEDULLA {
                continue;
            }
            let (x, y) = (i % row, i / row);
            let mut m = 0;
            if x > 0 {
                around[m] = i - 1;
                m += 1;
            }
            if x + 1 < nx {
                around[m] = i + 1;
                m += 1;
            }
            if y > 0 {
                around[m] = i - row;
                m += 1;
            }
            if y + 1 < ny {
                around[m] = i + row;
                m += 1;
            }
            for &j in &around[..m] {
                if slice[j] & !CANDIDATE == WEAK {
                    slice[j] = CORTEX | (slice[j] & CANDIDATE);
                }
            }
        }
        for c in slice.iter_mut() {
            *c = match *c & !CANDIDATE {
                WEAK => BACKGROUND,
                other => other,
            };
        }
    });
    if stop() {
        return None;
    }
    Some(Classes { n, levels, data: d })
}

/// Tone of the bone model: dense cortex light ivory, low density warm cream. The tone is a
/// display aid for reading the surface, not a tissue classification.
pub const TONE_LOW: [f64; 3] = [0.93, 0.85, 0.74];
/// Densities of the tone ends (HU, read inside the surface).
pub const TONE_HU: (f64, f64) = (150.0, 800.0);
/// Depths inside the surface the tone reads (mm).
pub const TONE_MM: [f64; 2] = [1.0, 2.0];

/// The tone factor (0 low density, 1 dense) of the mean value inside the surface.
pub fn tone(hu: f64) -> f64 {
    let t = ((hu - TONE_HU.0) / (TONE_HU.1 - TONE_HU.0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Directions (unit, in the frame of the normal: x, y tangent, z along it) and distances (mm) of
/// the local occlusion: the share of these points that are bone.
pub const OCCLUSION_MM: [f64; 4] = [1.5, 3.0, 6.0, 12.0];

pub fn occlusion_directions() -> [[f64; 3]; 9] {
    let mut out = [[0.0, 0.0, 1.0]; 9];
    for (i, o) in out.iter_mut().enumerate().skip(1) {
        let a = (i - 1) as f64 * std::f64::consts::FRAC_PI_4;
        // Alternate 35° and 65° from the normal.
        let tilt: f64 = if i % 2 == 1 { 35f64 } else { 65f64 }.to_radians();
        *o = [tilt.sin() * a.cos(), tilt.sin() * a.sin(), tilt.cos()];
    }
    out
}

/// Light rig of the bone model, as the C++ viewer's mesh shader (`mip_gpu_canvas.cpp`): a key
/// from the upper right front, a weaker fill from the lower left front, ambient 0.22, a narrow
/// weak highlight; the C++ default opacity (0.55) scales the color by 0.75 + 0.55 * 0.28.
pub const KEY: [f64; 3] = [0.4, 0.45, 0.79];
pub const FILL: [f64; 3] = [-0.5, -0.3, 0.65];
pub const SCALE: f64 = 0.75 + 0.55 * 0.28;

/// How much of the new bone look is on (comparison pictures). Bits: 1 the reconstructed model
/// with its own normals, 2 the density tone, 4 the C++ light rig, 8 the local occlusion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Look {
    /// 12A.7: the 220 HU threshold surface with the reference's shading (no reconstruction).
    Classic,
    Geometry,
    Material,
    /// 12A.9: the reconstructed model with the C++ viewer's base tint and light rig only (its
    /// `brightness = 0.22 + 0.62 key + 0.16 fill`, highlight and opacity scale); no density tone
    /// and no local occlusion, which the C++ viewer does not have. The grid, the triangulation
    /// and the smoothed normal still differ from C++: a near-C++ look, not its picture.
    Cpp,
    #[default]
    Full,
}

impl Look {
    pub fn bits(self) -> u32 {
        match self {
            Look::Classic => 0,
            Look::Geometry => 1,
            Look::Material => 3,
            Look::Cpp => 5,
            Look::Full => 15,
        }
    }
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-12 {
        v.map(|c| c / l)
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The color of a bone model point (the GPU's `mesh.wgsl` `bone_colour` computes the same).
/// `n` is the model normal, `right`, `up`, `forward` the camera (forward into the screen),
/// `tint` the bone color (with the user's brightness), `light` the 12A.7 key light (used when the
/// light rig is off), `tone` and `ao` the vertex values.
#[allow(clippy::too_many_arguments)]
pub fn shade(
    look: Look,
    tint: [f64; 3],
    n: [f64; 3],
    right: [f64; 3],
    up: [f64; 3],
    forward: [f64; 3],
    light: [f64; 3],
    tone: f64,
    ao: f64,
) -> [f64; 3] {
    let bits = look.bits();
    let toward = forward.map(|c| -c);
    let n = unit(n);
    let nv = if dot(n, forward) > 0.0 {
        n.map(|c| -c)
    } else {
        n
    };
    let rgb = if bits & 2 != 0 {
        std::array::from_fn(|c| tint[c] * (TONE_LOW[c] + (1.0 - TONE_LOW[c]) * tone))
    } else {
        tint
    };
    if bits & 4 == 0 {
        // 12A.7 matte light (`crate::dvr::lit`).
        let facing = dot(n, forward).abs().min(1.0);
        let key = dot(nv, light).max(0.0);
        let half = unit(std::array::from_fn(|c| light[c] - forward[c]));
        let shine = 0.05 * dot(nv, half).max(0.0).powf(12.0);
        let k = 0.18 + 0.28 * facing + 0.50 * key;
        return rgb.map(|c| (c * k + shine).min(1.0));
    }
    let along = |w: [f64; 3]| {
        unit(std::array::from_fn(|c| {
            right[c] * w[0] + up[c] * w[1] + toward[c] * w[2]
        }))
    };
    let (key_dir, fill_dir) = (along(KEY), along(FILL));
    let key = dot(nv, key_dir).max(0.0);
    let fill = dot(nv, fill_dir).max(0.0);
    let half = unit(std::array::from_fn(|c| key_dir[c] + toward[c]));
    let ao = if bits & 8 != 0 {
        ao.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let shine = 0.10 * dot(nv, half).max(0.0).powf(24.0) * ao;
    let k = (0.22 + 0.16 * fill) * ao + 0.62 * key * (0.45 + 0.55 * ao);
    rgb.map(|c| (c * k * SCALE + shine).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 12A.9: the near-C++ look is the C++ shader's formula, whatever the vertex carries:
    /// `tint * (0.22 + 0.62 key + 0.16 fill) * 0.904 + 0.10 (n·h)^24`.
    #[test]
    fn the_cpp_look_is_the_cpp_formula_without_tone_or_occlusion() {
        let tint = [238.0 / 255.0, 226.0 / 255.0, 198.0 / 255.0];
        let (right, up, forward) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);
        let n = unit([0.3, 0.2, 0.9]);
        let key_dir = unit(KEY);
        let fill_dir = unit(FILL);
        let half = unit([key_dir[0], key_dir[1], key_dir[2] + 1.0]);
        let k = 0.22 + 0.62 * dot(n, key_dir).max(0.0) + 0.16 * dot(n, fill_dir).max(0.0);
        let shine = 0.10 * dot(n, half).max(0.0).powf(24.0);
        for (tone, ao) in [(1.0, 1.0), (0.0, 0.35), (0.4, 0.7)] {
            let got = shade(
                Look::Cpp,
                tint,
                n,
                right,
                up,
                forward,
                [0.0, 0.0, 1.0],
                tone,
                ao,
            );
            for c in 0..3 {
                let want = (tint[c] * k * SCALE + shine).clamp(0.0, 1.0);
                assert!((got[c] - want).abs() < 1e-12, "{got:?} {want}");
            }
        }
        // The full look differs once the vertex is occluded or of low density.
        let full = shade(
            Look::Full,
            tint,
            n,
            right,
            up,
            forward,
            [0.0, 0.0, 1.0],
            0.0,
            0.35,
        );
        let cpp = shade(
            Look::Cpp,
            tint,
            n,
            right,
            up,
            forward,
            [0.0, 0.0, 1.0],
            0.0,
            0.35,
        );
        assert!(full[0] < cpp[0] - 0.05);
    }

    /// A synthetic grid: `f(x, y, z)` in samples gives the value.
    fn run(
        n: [usize; 3],
        mm: [f64; 3],
        f: impl Fn(f64, f64, f64) -> Option<f64> + Sync,
    ) -> Classes {
        reconstruct(
            n,
            mm,
            Levels::of(0.0),
            &|i, j, k| f(i as f64, j as f64, k as f64),
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    #[test]
    fn levels_follow_the_cpp_selectivity() {
        let l = Levels::of(0.0);
        assert_eq!(
            (l.floor, l.core, l.support, l.weak, l.radius),
            (114.0, 310.0, 185.0, 218.0, 8)
        );
        let hi = Levels::of(48.0);
        assert_eq!((hi.floor, hi.core, hi.radius), (162.0, 410.0, 6));
        assert_eq!(Levels::of(1e9), Levels::of(57.6));
        assert_eq!(Levels::of(f64::NAN), l);
    }

    /// A hollow tube (thin cortex around fatty marrow), anisotropic samples: the marrow becomes
    /// medulla (no inner surface); a thin low-density rim next to the cortex is cortex; a free
    /// band of contrast density without a core is not bone.
    #[test]
    fn a_hollow_bone_is_filled_and_a_free_band_is_not_bone() {
        let n = [48, 48, 10];
        let c = run(n, [0.6, 0.6, 1.5], |x, y, _| {
            let r = (x - 20.0).hypot(y - 20.0);
            Some(if r <= 6.0 {
                -40.0 // fatty marrow
            } else if r <= 7.5 {
                900.0
            } else if r <= 8.5 {
                150.0 // partial volume rim
            } else if (40.0..43.0).contains(&x) {
                260.0 // contrast band, no core
            } else {
                40.0
            })
        });
        for k in 1..9 {
            assert_eq!(c.class(20, 20, k), MEDULLA, "marrow at slice {k}");
        }
        assert_eq!(c.class(20 + 7, 20, 5), CORTEX);
        assert_eq!(
            c.class(20 + 8, 20, 5),
            CORTEX,
            "the rim grows from the cortex"
        );
        assert_eq!(c.class(41, 20, 5), BACKGROUND, "the free band");
        assert_eq!(c.class(2, 2, 5), BACKGROUND);
        // A single slice has no confirmation from a neighbor slice.
        let one = run([48, 48, 1], [0.6, 0.6, 1.5], |x, y, _| {
            let r = (x - 20.0).hypot(y - 20.0);
            Some(if r <= 6.0 {
                -40.0
            } else if r <= 7.5 {
                900.0
            } else {
                40.0
            })
        });
        assert_eq!(one.class(20, 20, 0), BACKGROUND);
    }

    /// Two bones 2 mm apart stay apart (the growth stops at soft tissue); an opening through a
    /// plate stays open; padding is never bone.
    #[test]
    fn a_gap_and_an_opening_stay_open() {
        let n = [40, 40, 6];
        let c = run(n, [0.5, 0.5, 1.0], |x, y, _| {
            if x < 1.0 {
                return None;
            }
            let plate = (10.0..14.0).contains(&y) && (5.0..35.0).contains(&x);
            let hole = (x - 20.0).hypot(y - 12.0) < 4.0;
            let other = (18.0..22.0).contains(&y) && (5.0..35.0).contains(&x);
            Some(if (plate && !hole) || other {
                700.0
            } else {
                30.0
            })
        });
        assert_eq!(c.class(20, 12, 3), BACKGROUND, "the opening");
        assert_eq!(c.class(8, 12, 3), CORTEX);
        assert_eq!(c.class(8, 16, 3), BACKGROUND, "the gap between the bones");
        assert_eq!(c.class(0, 12, 3), BACKGROUND, "padding");
    }

    /// 12A.9: surface formation apart from lighting. Two parallel oblique shells (partial
    /// volume, 520 HU in 40 HU tissue) 2.5 mm apart, the first with a round opening of 3 mm
    /// radius, in 0.5 mm voxels. Returns what the columns across the first shell show:
    /// (columns, broken in the reconstruction, broken at 220 HU, opening columns, closed ones,
    /// gap samples, bridged ones, connected parts of the bone).
    fn shells(thick: f64) -> [usize; 8] {
        let n = [48usize, 48, 48];
        let mm = 0.5;
        let normal = unit([0.35, 0.25, 0.9]);
        let centre = [12.0, 12.0, 11.0];
        let (apart, hole) = (2.5, 3.0);
        // Signed distance (mm) to the first shell's mid-plane and distance to the opening's axis.
        let place = move |x: f64, y: f64, z: f64| {
            let p = [x * mm - centre[0], y * mm - centre[1], z * mm - centre[2]];
            let d = dot(p, normal);
            let axis = (dot(p, p) - d * d).max(0.0).sqrt();
            (d, axis)
        };
        // Box-filter coverage of a shell at distance `d` from the sample.
        let half = 0.5 * mm * (normal[0].abs() + normal[1].abs() + normal[2].abs());
        let cover = move |d: f64| {
            ((d + half).min(thick / 2.0) - (d - half).max(-thick / 2.0)).max(0.0) / (2.0 * half)
        };
        let value = move |x: f64, y: f64, z: f64| {
            let (d, axis) = place(x, y, z);
            let first = if axis < hole { 0.0 } else { cover(d) };
            40.0 + 480.0 * (first + cover(d - apart)).min(1.0)
        };
        let c = run(n, [mm; 3], move |x, y, z| Some(value(x, y, z)));
        let bone = |i: usize, j: usize, k: usize| c.class(i, j, k) != BACKGROUND;
        let (mut columns, mut broken, mut threshold_broken) = (0, 0, 0);
        let (mut open, mut closed, mut gap, mut bridged) = (0, 0, 0, 0);
        for j in 6..n[1] - 6 {
            for i in 6..n[0] - 6 {
                let near: Vec<usize> = (0..n[2])
                    .filter(|&k| place(i as f64, j as f64, k as f64).0.abs() <= 0.5)
                    .collect();
                let axis = near
                    .iter()
                    .map(|&k| place(i as f64, j as f64, k as f64).1)
                    .fold(f64::MAX, f64::min);
                if near.is_empty() {
                    continue;
                }
                if axis > hole + 1.5 {
                    columns += 1;
                    broken += usize::from(!near.iter().any(|&k| bone(i, j, k)));
                    threshold_broken += usize::from(
                        !near
                            .iter()
                            .any(|&k| value(i as f64, j as f64, k as f64) >= 220.0),
                    );
                } else if axis < hole - 1.0 {
                    open += 1;
                    closed += usize::from(near.iter().any(|&k| bone(i, j, k)));
                }
                for k in 0..n[2] {
                    let (d, _) = place(i as f64, j as f64, k as f64);
                    if (d - apart / 2.0).abs() <= 0.3 {
                        gap += 1;
                        bridged += usize::from(bone(i, j, k));
                    }
                }
            }
        }
        // Connected components of the bone samples (6 neighbors).
        let at = |i: usize, j: usize, k: usize| (k * n[1] + j) * n[0] + i;
        let mut seen = vec![false; n[0] * n[1] * n[2]];
        let mut parts = 0;
        for k in 0..n[2] {
            for j in 0..n[1] {
                for i in 0..n[0] {
                    if seen[at(i, j, k)] || !bone(i, j, k) {
                        continue;
                    }
                    parts += 1;
                    let mut stack = vec![[i, j, k]];
                    seen[at(i, j, k)] = true;
                    while let Some(p) = stack.pop() {
                        for a in 0..3 {
                            for step in [-1isize, 1] {
                                let mut q = p;
                                let v = q[a] as isize + step;
                                if v < 0 || v >= n[a] as isize {
                                    continue;
                                }
                                q[a] = v as usize;
                                if !seen[at(q[0], q[1], q[2])] && bone(q[0], q[1], q[2]) {
                                    seen[at(q[0], q[1], q[2])] = true;
                                    stack.push(q);
                                }
                            }
                        }
                    }
                }
            }
        }
        println!(
            "{thick} mm: columns {columns}: reconstruction broken {broken}, 220 HU broken \
             {threshold_broken}; opening {open}: closed {closed}; gap samples {gap}: bridged \
             {bridged}; parts {parts}"
        );
        [
            columns,
            broken,
            threshold_broken,
            open,
            closed,
            gap,
            bridged,
            parts,
        ]
    }

    /// A 0.5 mm shell (one voxel, cores along it): the reconstruction keeps it continuous,
    /// keeps the opening open and does not bridge the two shells 2.5 mm apart (the 4 mm growth
    /// only passes samples at or above the floor). The 220 HU threshold is continuous here too.
    #[test]
    fn a_thin_oblique_shell_is_continuous_and_separate_with_its_opening() {
        let [columns, broken, _, open, closed, gap, bridged, parts] = shells(0.5);
        assert!(columns > 500 && open > 20 && gap > 1000);
        assert_eq!(broken, 0, "the shell is continuous");
        assert_eq!(closed, 0, "the opening stays open");
        assert_eq!(bridged, 0, "the shells are not bridged");
        assert_eq!(parts, 2, "two separate surfaces");
    }

    /// 12A.9: the classes against the C++ viewer's own `Mip::Bone::reconstructMask` on one
    /// synthetic grid (anisotropic, noisy: a hollow bone with marrow, a thin oblique shell, a
    /// plate with an opening, a contrast vessel, specks). `LEAN_CPP_MASK_DIR` names a scratch
    /// folder: the test writes `in.f32` (and `in.txt`: sizes, spacing, selectivity) there, and
    /// compares `mask_<selectivity>.u8` written by the harness `tools/12a9/cpp_mask` when it is
    /// there. Without the variable, or before the harness ran, it only writes or does nothing.
    #[test]
    #[ignore = "C++ comparison requires LEAN_CPP_MASK_DIR and tools/12a9/cpp_mask"]
    fn the_classes_match_the_cpp_mask() {
        let Some(dir) = std::env::var_os("LEAN_CPP_MASK_DIR").map(std::path::PathBuf::from) else {
            println!("LEAN_CPP_MASK_DIR not set: skipped");
            return;
        };
        let n = [96usize, 88, 40];
        let mm = [0.7, 0.7, 1.25];
        let noise = |x: usize, y: usize, z: usize| {
            let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
                ^ (z as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
            h ^= h >> 29;
            h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
            h ^= h >> 32;
            (h % 2001) as f64 / 1000.0 - 1.0
        };
        let value = |i: usize, j: usize, k: usize| -> f32 {
            let (x, y, z) = (i as f64 * mm[0], j as f64 * mm[1], k as f64 * mm[2]);
            let mut v: f64 = if (x - 33.0).hypot(y - 30.0) < 30.0 {
                40.0
            } else {
                -1000.0
            };
            // A hollow long bone along z: cortex 1.6 mm, marrow -60 HU.
            let r = (x - 20.0).hypot(y - 24.0);
            if r < 7.0 {
                v = if r > 5.4 { 900.0 } else { -60.0 };
            }
            // A thin oblique shell (0.9 mm) and a plate with a round opening.
            let d = (x - 40.0) * 0.5 + (y - 30.0) * 0.3 + (z - 25.0) * 0.81;
            if d.abs() < 0.45 && (x - 44.0).hypot(y - 34.0) < 12.0 {
                v = 520.0;
            }
            if (44.0..47.0).contains(&y)
                && (12.0..54.0).contains(&x)
                && (x - 30.0).hypot(z - 25.0) > 4.0
            {
                v = 700.0;
            }
            // A contrast vessel (260 HU) and two specks.
            if (x - 50.0).hypot(y - 16.0) < 3.0 {
                v = 260.0;
            }
            if (i, j, k) == (70, 20, 10) || (i, j) == (75, 60) && (18..20).contains(&k) {
                v = 450.0;
            }
            (v + 35.0 * noise(i, j, k)) as f32
        };
        let mut hu = Vec::with_capacity(n[0] * n[1] * n[2]);
        for k in 0..n[2] {
            for j in 0..n[1] {
                for i in 0..n[0] {
                    hu.push(value(i, j, k));
                }
            }
        }
        std::fs::create_dir_all(&dir).unwrap();
        let bytes: Vec<u8> = hu.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(dir.join("in.f32"), bytes).unwrap();
        // Shifts (HU) and the C++ selectivity they stand for: the default and both limits.
        let cases = [(0.0, 0.5), (-57.6, 0.02), (57.6, 0.98)];
        let list: Vec<String> = cases.iter().map(|c| format!("{}", c.1)).collect();
        std::fs::write(
            dir.join("in.txt"),
            format!(
                "{} {} {} {} {} {} {}\n",
                n[0],
                n[1],
                n[2],
                mm[0],
                mm[1],
                mm[2],
                list.join(" ")
            ),
        )
        .unwrap();
        let at = |i: usize, j: usize, k: usize| (k * n[1] + j) * n[0] + i;
        let mut compared = 0;
        for (shift, selectivity) in cases {
            let Ok(cpp) = std::fs::read(dir.join(format!("mask_{selectivity}.u8"))) else {
                println!("mask_{selectivity}.u8 not found: input written, waiting for C++ run");
                continue;
            };
            assert_eq!(cpp.len(), hu.len());
            let levels = Levels::of(shift);
            let c = reconstruct(
                n,
                mm,
                levels,
                &|i, j, k| Some(f64::from(hu[at(i, j, k)])),
                &AtomicBool::new(false),
            )
            .unwrap();
            // counts[rust][cpp]
            let mut counts = [[0usize; 3]; 3];
            for k in 0..n[2] {
                for j in 0..n[1] {
                    for i in 0..n[0] {
                        counts[usize::from(c.class(i, j, k))]
                            [usize::from(cpp[at(i, j, k)].min(2))] += 1;
                    }
                }
            }
            let differ: usize = (0..3)
                .flat_map(|a| (0..3).map(move |b| (a, b)))
                .filter(|(a, b)| a != b)
                .map(|(a, b)| counts[a][b])
                .sum();
            println!(
                "selectivity {selectivity} (shift {shift} HU, floor {:.1}): rust x cpp \
                 [background, cortex, medulla] {counts:?}; differing samples {differ} of {}",
                levels.floor,
                hu.len()
            );
            assert!(
                counts[1][1] > 1000 && counts[2][2] > 100,
                "the fixture has cortex and marrow"
            );
            assert_eq!(differ, 0, "the classes are the C++ viewer's");
            compared += 1;
        }
        println!("selectivities compared: {compared}/3");
    }

    /// The rule of the C++ reconstruction, kept: a structure that never reaches a supported
    /// 310 HU core is not bone. A 0.3 mm shell peaks at 232 HU here: the 220 HU threshold
    /// shows all of it, the reconstruction none of it. Nothing is invented to fill it.
    #[test]
    fn a_shell_without_a_core_is_not_bone() {
        let [columns, broken, threshold_broken, _, _, _, bridged, parts] = shells(0.3);
        assert!(columns > 500);
        assert_eq!(threshold_broken, 0, "220 HU shows the whole shell");
        assert_eq!(broken, columns, "the reconstruction shows none of it");
        assert_eq!((bridged, parts), (0, 0));
    }

    #[test]
    fn the_field_is_signed_by_class() {
        assert_eq!(field(CORTEX, 120.0, 114.0), 6.0);
        assert_eq!(field(CORTEX, 50.0, 114.0), 1.0);
        assert_eq!(field(MEDULLA, -40.0, 114.0), 35.0f64.clamp(3.0, 24.0));
        assert_eq!(field(BACKGROUND, 900.0, 114.0), -1.0);
        assert_eq!(field(BACKGROUND, -1000.0, 114.0), -1000.0 - 114.0);
    }

    #[test]
    fn shading_stays_in_range_and_darkens_with_occlusion() {
        let (r, u, f) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let tint = [0.93, 0.89, 0.78];
        let lit = |n, tone, ao| shade(Look::Full, tint, n, r, u, f, [0.0, 0.0, -1.0], tone, ao);
        let open = lit([0.3, 0.4, -0.86], 1.0, 1.0);
        let closed = lit([0.3, 0.4, -0.86], 1.0, 0.3);
        assert!(open.iter().all(|c| (0.0..=1.0).contains(c)));
        assert!(closed.iter().zip(open).all(|(a, b)| *a < b));
        let warm = lit([0.3, 0.4, -0.86], 0.0, 1.0);
        assert!(warm[2] < open[2] && warm[0] < open[0]);
        // Two-sided: the flipped normal shades the same.
        assert_eq!(
            lit([0.3, 0.4, -0.86], 1.0, 1.0),
            lit([-0.3, -0.4, 0.86], 1.0, 1.0)
        );
        assert_eq!(tone(0.0), 0.0);
        assert_eq!(tone(5000.0), 1.0);
    }
}
