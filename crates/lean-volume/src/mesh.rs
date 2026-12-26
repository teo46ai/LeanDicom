//! 12A: persistent geometry of the shaded surface method.
//!
//! The surface of one preset is extracted once on a worker thread and then drawn with a depth test
//! for every camera; the old per-pixel search (`dvr::first_hit`) stays the reference and the
//! fallback. The extraction is an independent marching-tetrahedra variant: every cube of the
//! sample grid is split into six tetrahedra along its main diagonal (the Kuhn subdivision, so the
//! split of a shared face is the same in both cubes and the surface has no cracks); a tetrahedron
//! with mixed signs gives one triangle or a quad. No case table is involved.
//!
//! The material decision of a grid point is the reference's `material` at that point: data, kept
//! by the HU filter, inside the body for interior surfaces, kept by every cut, on the material side
//! of the threshold. Continuous parts (threshold, HU filter) are interpolated along an edge;
//! binary parts (padding, body extents, cuts) put the vertex half way, which is where the
//! reference's trilinear weight and bisection put it within half a sample. One virtual layer of
//! non-material points around the grid closes the surface at the box faces; vertices there are
//! flagged as caps, which the reference draws flat-lit when a ray enters material at the box.
//!
//! Vertices on an edge are shared between all tetrahedra and cubes that use the edge (two rolling
//! planes of edge ids per worker, seams between workers stitched), so indexed triangles share
//! their corners. Triangles face out of the material; the renderer draws a back face that is the
//! first thing on a ray as a cap, which is the reference's cap of a slab or box entry.
//!
//! Positions are patient millimeters relative to the center of the full-resolution grid; normals
//! are the value gradient of the reference (central differences of one sample, interpolated along
//! the edge exactly as the trilinear gradient of the reference is), in patient space.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use lean_geometry::Vec3;
use lean_resources::{
    ByteCount, Reservation, ResourceClass::ProjectionScratch, ResourcePriority::Interactive,
    ResourceRequest,
};

use crate::bone::{self, Classes};
use crate::dvr::{Body, Cut, Grid, Iso};
use crate::{Mapping, Volume};

/// Default triangle limit of one model; a larger surface is refused (the caller samples coarser
/// or keeps the reference renderer).
pub const MAX_TRIANGLES: usize = 6_000_000;
/// Bytes of one vertex on the GPU: position in the model's bounding box and the cap flag
/// (4 × unorm16; 1/65535 of the box, under 0.01 mm for a 600 mm box), the normal
/// (octahedral, 2 × snorm16) and the bone shading values: local occlusion and density tone
/// (2 × unorm16). 12A.8: the bone model shades with its own normal; the other models with the
/// reference's gradient of the volume.
pub const VERTEX_BYTES: u64 = 16;
pub const INDEX_BYTES: u64 = 4;
/// Where a rim vertex sits outside the last sample, in samples (C++ keeps it under half a voxel).
const RIM: f32 = 1e-3;
const NONE: u32 = u32::MAX;
/// Not material for a binary reason (padding, body, cut).
const NEG: f32 = f32::NEG_INFINITY;
/// The virtual layer outside the grid.
const OUT: f32 = f32::MIN;
/// Scratch reservations grow in steps of this size.
const STEP: u64 = 8 << 20;
/// Rolling scratch of all workers together, at most. 12A.8: 64 MiB held a 512² grid to three
/// workers (two with the bone gradients); the scratch is reserved before the workers start and
/// fewer workers run when the budget refuses it.
const SCRATCH: u64 = 160 << 20;
/// The six tetrahedra of a cube: corner bits x = 1, y = 2, z = 4 added in this axis order.
const PATHS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

/// 12A: presets drawn from persistent geometry. Skin and bone met the thresholds fixed before
/// the comparison with the reference (`lean-gpu/tests/ssd.rs`, docs/12A.md). The airway surface
/// did not (95th percentile depth 1.2–1.5 mm against 1.24 mm at walls seen at grazing angles), and
/// soft tissue depends on the ray direction (`SOFT_MIN_MM` along the ray): both keep the reference
/// renderer.
pub fn persistent(surface: crate::dvr::Surface) -> bool {
    matches!(
        surface,
        crate::dvr::Surface::Skin | crate::dvr::Surface::Bone
    )
}

/// What decides the surface.
pub struct Spec<'a> {
    pub iso: Iso,
    /// Kept calibrated values (the HU filter).
    pub values: Option<(f64, f64)>,
    pub cuts: &'a [Arc<Cut>],
    /// Built on the grid of `stride` (only interior surfaces read it).
    pub body: Option<&'a Body>,
    /// Sampling level: every `stride`-th voxel, as the GPU texture of the same stride.
    pub stride: [u32; 3],
    pub max_triangles: usize,
    /// 12A.8: the reconstructed bone of the C++ viewer ([`crate::bone`]) instead of `iso.side`.
    pub bone: Option<bone::Levels>,
}

#[derive(Debug)]
pub struct Mesh {
    /// Patient position the positions are relative to (center of the full-resolution grid).
    pub centre: Vec3,
    pub stride: [u32; 3],
    pub positions: Vec<[f32; 3]>,
    /// Unit patient gradient (zero where flat) and the cap flag (`i16::MAX`), snorm16.
    pub normals: Vec<[i16; 4]>,
    /// Outward-facing triangles.
    pub indices: Vec<u32>,
    /// 12A.8: local occlusion and density tone of each vertex (unorm16; 1 and 1 off bone).
    pub shade: Vec<[u16; 2]>,
    /// 12A.8: samples of each bone class (background, cortex, medulla) of a bone model.
    pub bone: Option<[usize; 3]>,
    /// 12A.8: the cortex floor (HU) of a bone model.
    pub floor: Option<f64>,
    _held: Vec<Reservation>,
}

impl Mesh {
    pub fn triangles(&self) -> usize {
        self.indices.len() / 3
    }
    pub fn vertices(&self) -> usize {
        self.positions.len()
    }
    /// Bytes of the GPU buffers, `None` on overflow.
    pub fn gpu_bytes(&self) -> Option<(u64, u64)> {
        let v = u64::try_from(self.positions.len())
            .ok()?
            .checked_mul(VERTEX_BYTES)?;
        let i = u64::try_from(self.indices.len())
            .ok()?
            .checked_mul(INDEX_BYTES)?;
        Some((v, i))
    }
    /// The bounding box of the positions: low corner and extent (at least 1e-3 mm per axis).
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for p in &self.positions {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
        if self.positions.is_empty() {
            return ([0.0; 3], [1.0; 3]);
        }
        (lo, std::array::from_fn(|a| (hi[a] - lo[a]).max(1e-3)))
    }
    /// Vertices `range` as GPU bytes (see [`VERTEX_BYTES`]) in the box `bounds`.
    pub fn packed(&self, range: std::ops::Range<usize>, bounds: ([f32; 3], [f32; 3])) -> Vec<u8> {
        let (lo, ext) = bounds;
        let mut out = Vec::with_capacity(range.len() * VERTEX_BYTES as usize);
        for i in range {
            let p = self.positions[i];
            for a in 0..3 {
                let u = ((p[a] - lo[a]) / ext[a] * 65535.0)
                    .round()
                    .clamp(0.0, 65535.0) as u16;
                out.extend_from_slice(&u.to_le_bytes());
            }
            let n = self.normals[i];
            let cap: u16 = if n[3] == i16::MAX { 65535 } else { 0 };
            out.extend_from_slice(&cap.to_le_bytes());
            for v in octahedral([n[0], n[1], n[2]].map(|c| f64::from(c) / f64::from(i16::MAX))) {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for v in self.shade[i] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out
    }
}

/// A unit vector in octahedral snorm16 (zero stays zero).
fn octahedral(n: [f64; 3]) -> [i16; 2] {
    let l1 = n[0].abs() + n[1].abs() + n[2].abs();
    if l1 < 1e-9 {
        return [0, 0];
    }
    let (x, y, z) = (n[0] / l1, n[1] / l1, n[2] / l1);
    let (u, v) = if z >= 0.0 {
        (x, y)
    } else {
        ((1.0 - y.abs()) * x.signum(), (1.0 - x.abs()) * y.signum())
    };
    [snorm(u), snorm(v)]
}

#[derive(Debug, Clone, PartialEq)]
pub enum MeshError {
    Cancelled,
    /// More triangles than the limit.
    TooLarge(usize),
    /// The resource manager refused the scratch or the result.
    Budget(String),
    Geometry,
}

/// Grows reservations of the resource manager as memory is really used.
struct Meter<'a> {
    volume: &'a Volume,
    held: Vec<Reservation>,
    bytes: u64,
}

impl Meter<'_> {
    fn need(&mut self, bytes: u64) -> Result<(), MeshError> {
        while self.bytes < bytes {
            let step = STEP.max(bytes - self.bytes);
            let r = self
                .volume
                .manager
                .try_reserve(ResourceRequest::new(
                    ProjectionScratch,
                    Interactive,
                    ByteCount::new(step),
                ))
                .map_err(|e| MeshError::Budget(format!("{e:?}")))?;
            self.held.push(r);
            self.bytes += step;
        }
        Ok(())
    }
}

/// Values and material of the sample grid.
struct Field<'a> {
    codes: &'a [u16],
    maps: &'a [Mapping],
    /// Voxels per row and per slice of the source.
    sw: usize,
    plane: usize,
    /// Samples per axis and the stride.
    n: [usize; 3],
    stride: [usize; 3],
    spec: &'a Spec<'a>,
    texels: Grid,
    bone: Option<&'a Classes>,
}

impl Field<'_> {
    /// Calibrated value of sample (i, j, k), `None` for padding.
    fn value(&self, i: usize, j: usize, k: usize) -> Option<f64> {
        let z = k * self.stride[2];
        let m = self.maps.get(z)?;
        let at = z * self.plane + j * self.stride[1] * self.sw + i * self.stride[0];
        let c = i32::from(*self.codes.get(at)?);
        let offset = if m.signed { 32768 } else { 0 };
        if let Some((a, b)) = m.padding
            && c >= a + offset
            && c <= b + offset
        {
            return None;
        }
        Some(f64::from(c - offset) * m.slope + m.intercept)
    }

    /// Material field of a shifted point (real sample + 1); negative means not material.
    fn at(&self, p: [usize; 3]) -> f32 {
        if (0..3).any(|a| p[a] == 0 || p[a] > self.n[a]) {
            return OUT;
        }
        let (i, j, k) = (p[0] - 1, p[1] - 1, p[2] - 1);
        let Some(v) = self.value(i, j, k) else {
            return NEG;
        };
        let mut f = match self.bone {
            Some(b) => bone::field(b.class(i, j, k), v, b.levels.floor),
            None => self.spec.iso.side.field(v),
        };
        if let Some((lo, hi)) = self.spec.values {
            f = f.min(v - lo).min(hi - v);
        }
        if f < 0.0 {
            return (f as f32).min(-f32::MIN_POSITIVE);
        }
        let q = [i as f64, j as f64, k as f64];
        if self.spec.iso.interior && !self.spec.body.is_some_and(|b| b.contains(q)) {
            return NEG;
        }
        if !self.spec.cuts.is_empty() {
            let p = self.patient(q);
            if !self.spec.cuts.iter().all(|c| c.shows(p)) {
                return NEG;
            }
        }
        f as f32
    }

    fn patient(&self, q: [f64; 3]) -> Vec3 {
        let g = &self.texels;
        Vec3::new(
            g.origin.x + g.axis[0].x * q[0] + g.axis[1].x * q[1] + g.axis[2].x * q[2],
            g.origin.y + g.axis[0].y * q[0] + g.axis[1].y * q[1] + g.axis[2].y * q[2],
            g.origin.z + g.axis[0].z * q[0] + g.axis[1].z * q[1] + g.axis[2].z * q[2],
        )
    }

    /// The reference's gradient at a sample: central differences of one sample, clamped to the
    /// grid, a missing neighbor replaced by the value itself.
    fn gradient(&self, i: usize, j: usize, k: usize) -> [f64; 3] {
        if self.bone.is_some() {
            return self.smoothed(i, j, k);
        }
        let v = self.value(i, j, k).unwrap_or(0.0);
        let p = [i, j, k];
        std::array::from_fn(|a| {
            let side = |up: bool| {
                let mut q = p;
                q[a] = if up {
                    (q[a] + 1).min(self.n[a] - 1)
                } else {
                    q[a].saturating_sub(1)
                };
                self.value(q[0], q[1], q[2]).unwrap_or(v)
            };
            (side(true) - side(false)) / 2.0
        })
    }

    /// 12A.8: the bone field at a sample (`None` for padding).
    fn level(&self, i: usize, j: usize, k: usize) -> Option<f64> {
        let v = self.value(i, j, k)?;
        Some(match self.bone {
            Some(b) => bone::field(b.class(i, j, k), v, b.levels.floor),
            None => v,
        })
    }

    /// 12A.8: gradient of the bone field, central differences averaged over the 3 × 3
    /// neighbors across each axis (weights 1-2-1): a normal without the sample noise of one
    /// voxel, the geometry untouched.
    fn smoothed(&self, i: usize, j: usize, k: usize) -> [f64; 3] {
        let p = [i, j, k].map(|c| c as isize);
        let v = self.level(i, j, k).unwrap_or(0.0);
        let at = |q: [isize; 3]| {
            let r: [usize; 3] =
                std::array::from_fn(|a| q[a].clamp(0, self.n[a] as isize - 1) as usize);
            self.level(r[0], r[1], r[2]).unwrap_or(v)
        };
        std::array::from_fn(|a| {
            let (b, c) = ((a + 1) % 3, (a + 2) % 3);
            let mut sum = 0.0;
            for ob in -1isize..=1 {
                for oc in -1isize..=1 {
                    let w = ((2 - ob.abs()) * (2 - oc.abs())) as f64;
                    let mut hi = p;
                    let mut lo = p;
                    hi[a] += 1;
                    lo[a] -= 1;
                    hi[b] += ob;
                    lo[b] += ob;
                    hi[c] += oc;
                    lo[c] += oc;
                    sum += w * (at(hi) - at(lo));
                }
            }
            sum / 32.0
        })
    }

    /// 12A.8: the calibrated value at sample coordinates `q` (trilinear over the samples that are
    /// data), `None` outside the grid or in padding.
    fn sample(&self, q: [f64; 3]) -> Option<f64> {
        if (0..3).any(|a| !(q[a] > -0.5 && q[a] < self.n[a] as f64 - 0.5)) {
            return None;
        }
        let c: [f64; 3] = std::array::from_fn(|a| q[a].clamp(0.0, self.n[a] as f64 - 1.0));
        let base = c.map(|v| v.floor());
        let (mut sum, mut weight) = (0.0, 0.0);
        for corner in 0..8usize {
            let mut w = 1.0;
            let mut at = [0usize; 3];
            for a in 0..3 {
                let up = corner >> a & 1 == 1;
                let f = c[a] - base[a];
                w *= if up { f } else { 1.0 - f };
                at[a] = ((base[a] as usize) + usize::from(up)).min(self.n[a] - 1);
            }
            if w > 0.0
                && let Some(v) = self.value(at[0], at[1], at[2])
            {
                sum += w * v;
                weight += w;
            }
        }
        (weight >= 0.5).then(|| sum / weight)
    }
}

/// 12A.8: local occlusion and density tone of each bone vertex ([`crate::bone`]); caps and
/// vertices without a normal keep 1 and 1.
fn bone_shade(
    field: &Field,
    classes: &Classes,
    centre: Vec3,
    positions: &[[f32; 3]],
    normals: &[[i16; 4]],
    cancel: &AtomicBool,
) -> Result<Vec<[u16; 2]>, MeshError> {
    let directions = bone::occlusion_directions();
    let grid = &field.texels;
    let unorm = |v: f64| (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
    let one = |i: usize| -> [u16; 2] {
        let n = normals[i];
        if n[3] == i16::MAX || (n[0] == 0 && n[1] == 0 && n[2] == 0) {
            return [65535, 65535];
        }
        // The gradient points into the bone.
        let inward = {
            let v = [n[0], n[1], n[2]].map(f64::from);
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            v.map(|c| c / l)
        };
        let out = inward.map(|c| -c);
        let p = positions[i];
        let p = [
            centre.x + f64::from(p[0]),
            centre.y + f64::from(p[1]),
            centre.z + f64::from(p[2]),
        ];
        let at = |d: [f64; 3], mm: f64| {
            grid.voxel_of(Vec3::new(
                p[0] + d[0] * mm,
                p[1] + d[1] * mm,
                p[2] + d[2] * mm,
            ))
        };
        // Tangent frame around the outward normal.
        let helper = if out[0].abs() < 0.8 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let t = {
            let v = cross(out, helper);
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            v.map(|c| c / l)
        };
        let b = cross(out, t);
        let (mut hit, mut all) = (0usize, 0usize);
        for d in directions {
            let w: [f64; 3] = std::array::from_fn(|c| t[c] * d[0] + b[c] * d[1] + out[c] * d[2]);
            for mm in bone::OCCLUSION_MM {
                let q = at(w, mm);
                all += 1;
                let r: [isize; 3] = q.map(|v| v.round() as isize);
                if (0..3).all(|a| r[a] >= 0 && r[a] < field.n[a] as isize)
                    && classes.class(r[0] as usize, r[1] as usize, r[2] as usize)
                        != bone::BACKGROUND
                {
                    hit += 1;
                }
            }
        }
        let occluded = hit as f64 / all as f64;
        let ao = (1.0 - 1.2 * occluded).clamp(0.35, 1.0);
        let (mut sum, mut count) = (0.0, 0);
        for mm in bone::TONE_MM {
            if let Some(v) = field.sample(at(inward, mm)) {
                sum += v;
                count += 1;
            }
        }
        let tone = if count > 0 {
            bone::tone(sum / f64::from(count))
        } else {
            1.0
        };
        [unorm(ao), unorm(tone)]
    };
    let mut out = vec![[65535u16; 2]; positions.len()];
    let per = positions.len().div_ceil(16).max(1);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for (c, chunk) in out.chunks_mut(per).enumerate() {
            let (one, stop) = (&one, &stop);
            scope.spawn(move || {
                for (k, v) in chunk.iter_mut().enumerate() {
                    if k % 4096 == 0
                        && (cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed))
                    {
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                    *v = one(c * per + k);
                }
            });
        }
    });
    if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
        return Err(MeshError::Cancelled);
    }
    Ok(out)
}

/// Output of one worker: its own vertices, and the edge ids of its first and last point plane
/// (edges without a z step) for stitching.
struct Part {
    positions: Vec<[f32; 3]>,
    normals: Vec<[i16; 4]>,
    indices: Vec<u32>,
    bottom: Vec<u32>,
    top: Vec<u32>,
}

struct Shared<'a> {
    field: &'a Field<'a>,
    centre: Vec3,
    cancel: &'a AtomicBool,
    triangles: &'a AtomicUsize,
    limit: usize,
}

fn snorm(v: f64) -> i16 {
    (v.clamp(-1.0, 1.0) * f64::from(i16::MAX)).round() as i16
}

/// Where the trilinear field of a cube's corners `c` crosses zero on the edge from corner `u` along
/// the corner bits `m`; `fa` and `fb` (the end values) have opposite signs.
fn trilinear_root(c: &[f32; 8], u: usize, m: usize, fa: f32, fb: f32) -> f64 {
    let at = |t: f64| -> f64 {
        let q: [f64; 3] = std::array::from_fn(|a| {
            f64::from((u >> a & 1) as u8) + f64::from((m >> a & 1) as u8) * t
        });
        (0..8)
            .map(|k| {
                let w: f64 = (0..3)
                    .map(|a| if k >> a & 1 == 1 { q[a] } else { 1.0 - q[a] })
                    .product();
                w * f64::from(c[k])
            })
            .sum()
    };
    let inside_low = fa >= 0.0;
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if (at(mid) >= 0.0) == inside_low {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let _ = fb;
    (lo + hi) / 2.0
}

/// Cube layers `z0..z1` (shifted coordinates).
fn layers(s: &Shared, z0: usize, z1: usize, meter: &mut Meter) -> Result<Part, MeshError> {
    let f = s.field;
    let (nx, ny) = (f.n[0] + 2, f.n[1] + 2);
    let plane = nx * ny;
    let mut fields = [vec![0f32; plane], vec![0f32; plane]];
    let mut ids = [vec![NONE; 7 * plane], vec![NONE; 7 * plane]];
    // 12A.8: the bone model's smoothed gradients of the two point planes, computed once a point
    // (NaN: not yet); a point ends up to fourteen edges.
    let cached = if f.bone.is_some() { plane } else { 0 };
    let mut grads = [vec![[f32::NAN; 3]; cached], vec![[f32::NAN; 3]; cached]];
    let fill = |values: &mut [f32], z: usize| {
        for y in 0..ny {
            for x in 0..nx {
                values[y * nx + x] = f.at([x, y, z]);
            }
        }
    };
    fill(&mut fields[0], z0);
    let mut part = Part {
        positions: Vec::new(),
        normals: Vec::new(),
        indices: Vec::new(),
        bottom: Vec::new(),
        top: Vec::new(),
    };
    let axis = f.texels.axis;
    let mut counted = 0usize;
    for z in z0..z1 {
        if s.cancel.load(Ordering::Relaxed) {
            return Err(MeshError::Cancelled);
        }
        fill(&mut fields[1], z + 1);
        for y in 0..ny - 1 {
            for x in 0..nx - 1 {
                let corner =
                    |c: usize| -> f32 { fields[c >> 2][(y + (c >> 1 & 1)) * nx + x + (c & 1)] };
                let c: [f32; 8] = std::array::from_fn(corner);
                let inside = c.iter().filter(|v| **v >= 0.0).count();
                if inside == 0 || inside == 8 {
                    continue;
                }
                for path in PATHS {
                    let v = [0, 1 << path[0], (1 << path[0]) | (1 << path[1]), 7usize];
                    let inn: [bool; 4] = std::array::from_fn(|i| c[v[i]] >= 0.0);
                    let count = inn.iter().filter(|b| **b).count();
                    if count == 0 || count == 4 {
                        continue;
                    }
                    // Vertex id of the edge between tetrahedron corners a < b (bit subsets).
                    let mut edge = |a: usize, b: usize, part: &mut Part| -> u32 {
                        let (u, w) = (v[a.min(b)], v[a.max(b)]);
                        let m = w ^ u;
                        let level = u >> 2 & 1;
                        let (ex, ey) = (x + (u & 1), y + (u >> 1 & 1));
                        let slot = (m - 1) * plane + ey * nx + ex;
                        let id = ids[level][slot];
                        if id != NONE {
                            return id;
                        }
                        let (fa, fb) = (c[u], c[w]);
                        let (t, cap) = if fa >= 0.0 {
                            match fb {
                                OUT => (RIM, true),
                                NEG => (0.5, false),
                                _ => (fa / (fa - fb), false),
                            }
                        } else {
                            match fa {
                                OUT => (1.0 - RIM, true),
                                NEG => (0.5, false),
                                _ => (fa / (fa - fb), false),
                            }
                        };
                        let mut t = f64::from(t);
                        // Diagonal edges: the crossing of the reference's trilinear field along
                        // the diagonal (a face diagonal only reads its face, so both cubes agree).
                        // 12A.8: the bone model is the piecewise-linear surface of its field on
                        // these tetrahedra (edge-linear crossings, as the C++ mesh).
                        if !cap
                            && f.bone.is_none()
                            && m.count_ones() > 1
                            && c.iter().all(|v| v.is_finite())
                        {
                            t = trilinear_root(&c, u, m, fa, fb);
                        }
                        let pa = [ex as f64 - 1.0, ey as f64 - 1.0, (z + level) as f64 - 1.0];
                        let d = [
                            f64::from(m as u8 & 1),
                            f64::from(m as u8 >> 1 & 1),
                            f64::from(m as u8 >> 2 & 1),
                        ];
                        let q: [f64; 3] = std::array::from_fn(|i| pa[i] + d[i] * t);
                        let p = f.patient(q);
                        let normal = if cap {
                            [0, 0, 0, i16::MAX]
                        } else {
                            let mut real = |r: [f64; 3], up: [usize; 3]| {
                                let slot = (ey + up[1]) * nx + ex + up[0];
                                if let Some(g) = grads[level + up[2]].get(slot)
                                    && !g[0].is_nan()
                                {
                                    return g.map(f64::from);
                                }
                                let r = r.map(|x| x.max(0.0) as usize);
                                let g = f.gradient(
                                    r[0].min(f.n[0] - 1),
                                    r[1].min(f.n[1] - 1),
                                    r[2].min(f.n[2] - 1),
                                );
                                if let Some(c) = grads[level + up[2]].get_mut(slot) {
                                    *c = g.map(|v| v as f32);
                                }
                                g
                            };
                            let pb: [f64; 3] = std::array::from_fn(|i| pa[i] + d[i]);
                            let ga = real(pa, [0; 3]);
                            let gb = real(pb, [m & 1, m >> 1 & 1, m >> 2 & 1]);
                            let g: [f64; 3] = std::array::from_fn(|i| ga[i] + (gb[i] - ga[i]) * t);
                            let n = f.texels.patient_gradient(g);
                            let len = (n.x * n.x + n.y * n.y + n.z * n.z).sqrt();
                            if len > 1e-6 {
                                [snorm(n.x / len), snorm(n.y / len), snorm(n.z / len), 0]
                            } else {
                                [0, 0, 0, 0]
                            }
                        };
                        let id = part.positions.len() as u32;
                        part.positions.push([
                            (p.x - s.centre.x) as f32,
                            (p.y - s.centre.y) as f32,
                            (p.z - s.centre.z) as f32,
                        ]);
                        part.normals.push(normal);
                        ids[level][slot] = id;
                        id
                    };
                    // Outward: from the material corners towards the others.
                    let mut out = [0.0; 3];
                    for (i, &b) in inn.iter().enumerate() {
                        let w = if b {
                            -1.0 / count as f64
                        } else {
                            1.0 / (4 - count) as f64
                        };
                        for (a, o) in out.iter_mut().enumerate() {
                            *o += w * f64::from((v[i] >> a & 1) as u8);
                        }
                    }
                    let outward = [
                        axis[0].x * out[0] + axis[1].x * out[1] + axis[2].x * out[2],
                        axis[0].y * out[0] + axis[1].y * out[1] + axis[2].y * out[2],
                        axis[0].z * out[0] + axis[1].z * out[1] + axis[2].z * out[2],
                    ];
                    let tri = |a: u32, b: u32, c: u32, part: &mut Part| {
                        let pos = |i: u32| part.positions[i as usize].map(f64::from);
                        let (p0, p1, p2) = (pos(a), pos(b), pos(c));
                        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
                        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
                        let n = [
                            e1[1] * e2[2] - e1[2] * e2[1],
                            e1[2] * e2[0] - e1[0] * e2[2],
                            e1[0] * e2[1] - e1[1] * e2[0],
                        ];
                        let area = n[0] * n[0] + n[1] * n[1] + n[2] * n[2];
                        if area <= 1e-14 {
                            return;
                        }
                        let facing = n[0] * outward[0] + n[1] * outward[1] + n[2] * outward[2];
                        if facing >= 0.0 {
                            part.indices.extend_from_slice(&[a, b, c]);
                        } else {
                            part.indices.extend_from_slice(&[a, c, b]);
                        }
                    };
                    if count == 1 || count == 3 {
                        let lone = (0..4).find(|&i| inn[i] == (count == 1)).unwrap_or(0);
                        let o: Vec<usize> = (0..4).filter(|&i| i != lone).collect();
                        let a = edge(lone, o[0], &mut part);
                        let b = edge(lone, o[1], &mut part);
                        let c2 = edge(lone, o[2], &mut part);
                        tri(a, b, c2, &mut part);
                    } else {
                        let i: Vec<usize> = (0..4).filter(|&k| inn[k]).collect();
                        let o: Vec<usize> = (0..4).filter(|&k| !inn[k]).collect();
                        let ac = edge(i[0], o[0], &mut part);
                        let ad = edge(i[0], o[1], &mut part);
                        let bd = edge(i[1], o[1], &mut part);
                        let bc = edge(i[1], o[0], &mut part);
                        tri(ac, ad, bd, &mut part);
                        tri(ac, bd, bc, &mut part);
                    }
                }
            }
        }
        // Account the output and the shared triangle limit.
        let tris = part.indices.len() / 3;
        let total = s.triangles.fetch_add(tris - counted, Ordering::Relaxed) + tris - counted;
        counted = tris;
        if total > s.limit {
            return Err(MeshError::TooLarge(total));
        }
        let bytes = (part.positions.capacity() as u64)
            .checked_mul(20)
            .and_then(|v| v.checked_add(part.indices.capacity() as u64 * 4))
            .ok_or(MeshError::Geometry)?;
        meter.need(bytes)?;
        if z == z0 {
            part.bottom = ids[0][..3 * plane].to_vec();
        }
        if z + 1 == z1 {
            part.top = ids[1][..3 * plane].to_vec();
        }
        fields.swap(0, 1);
        ids.swap(0, 1);
        ids[1].fill(NONE);
        grads.swap(0, 1);
        grads[1].fill([f32::NAN; 3]);
    }
    Ok(part)
}

/// Extracts the surface of `spec` from `volume`. Blocking and parallel; call it off the UI thread.
/// `grid` is the full-resolution grid (the camera's), whose center the positions are relative to.
pub fn extract(
    volume: &Volume,
    grid: &Grid,
    spec: &Spec,
    cancel: &AtomicBool,
) -> Result<Mesh, MeshError> {
    let texels = grid.strided(spec.stride).ok_or(MeshError::Geometry)?;
    let g = volume.geometry();
    let (sw, sh) = (g.nx() as usize, g.ny() as usize);
    let base = Field {
        codes: volume.biased_codes(),
        maps: volume.slice_mappings(),
        sw,
        plane: sw * sh,
        n: texels.size.map(|n| n as usize),
        stride: spec.stride.map(|s| s.max(1) as usize),
        spec,
        texels,
        bone: None,
    };
    // 12A.8: the bone classes, on the sample grid (one byte a sample, held until the shading).
    let mut scratch = Meter {
        volume,
        held: Vec::new(),
        bytes: 0,
    };
    let classes = match spec.bone {
        Some(levels) => {
            scratch.need(Classes::bytes(base.n))?;
            let mm = base
                .texels
                .axis
                .map(|a| (a.x * a.x + a.y * a.y + a.z * a.z).sqrt());
            let kept = |v: &f64| spec.values.is_none_or(|(lo, hi)| (lo..=hi).contains(v));
            let value = |i: usize, j: usize, k: usize| base.value(i, j, k).filter(kept);
            Some(
                bone::reconstruct(base.n, mm, levels, &value, cancel)
                    .ok_or(MeshError::Cancelled)?,
            )
        }
        None => None,
    };
    let field = Field {
        bone: classes.as_ref(),
        ..base
    };
    let layers_total = field.n[2] + 1;
    let (nx, ny) = (field.n[0] + 2, field.n[1] + 2);
    // Two field planes and two planes of seven edge ids per worker (bone: and two planes of
    // gradients).
    let per_point = 2 * 4 + 2 * 7 * 4 + if classes.is_some() { 2 * 12 } else { 0 };
    let per_worker = u64::try_from(nx * ny)
        .ok()
        .and_then(|p| p.checked_mul(per_point))
        .ok_or(MeshError::Geometry)?;
    let mut workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8)
        .min((SCRATCH / per_worker.max(1)).max(1) as usize)
        .min(layers_total)
        .max(1);
    let rolling = loop {
        let mut meter = Meter {
            volume,
            held: Vec::new(),
            bytes: 0,
        };
        match meter.need(per_worker * workers as u64) {
            Ok(()) => break meter,
            Err(e) if workers == 1 => return Err(e),
            Err(_) => workers -= 1,
        }
    };
    let triangles = AtomicUsize::new(0);
    let shared = Shared {
        field: &field,
        centre: grid.center(),
        cancel,
        triangles: &triangles,
        limit: spec.max_triangles,
    };
    let bounds: Vec<(usize, usize)> = (0..workers)
        .map(|w| (layers_total * w / workers, layers_total * (w + 1) / workers))
        .filter(|(a, b)| b > a)
        .collect();
    let stop = AtomicBool::new(false);
    let results: Vec<Result<(Part, Vec<Reservation>), MeshError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = bounds
            .iter()
            .map(|&(a, b)| {
                let shared = &shared;
                let stop = &stop;
                scope.spawn(move || {
                    let mut meter = Meter {
                        volume,
                        held: Vec::new(),
                        bytes: 0,
                    };
                    let r = layers(shared, a, b, &mut meter);
                    if r.is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    r.map(|p| (p, meter.held))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(Err(MeshError::Geometry)))
            .collect()
    });
    let mut parts = Vec::with_capacity(results.len());
    let mut held = Vec::new();
    for r in results {
        let (p, h) = r?;
        parts.push(p);
        held.extend(h);
    }
    // Stitch: a worker's first plane repeats the previous worker's last plane.
    let mut keep = Vec::with_capacity(parts.len());
    let mut vertices = 0usize;
    let mut indices = 0usize;
    let mut previous_top: Vec<u32> = Vec::new();
    for (n, part) in parts.iter().enumerate() {
        let mut map = vec![NONE; part.positions.len()];
        if n > 0 {
            for (slot, &id) in part.bottom.iter().enumerate() {
                if id != NONE
                    && let Some(&g) = previous_top.get(slot)
                    && g != NONE
                {
                    map[id as usize] = g;
                }
            }
        }
        for m in &mut map {
            if *m == NONE {
                *m = u32::try_from(vertices).map_err(|_| MeshError::TooLarge(vertices))?;
                vertices += 1;
            }
        }
        previous_top = part
            .top
            .iter()
            .map(|&id| if id == NONE { NONE } else { map[id as usize] })
            .collect();
        indices += part.indices.len();
        keep.push(map);
    }
    let bytes = (vertices as u64)
        .checked_mul(20)
        .and_then(|v| v.checked_add((indices as u64).checked_mul(4)?))
        .ok_or(MeshError::Geometry)?;
    let mut meter = Meter {
        volume,
        held: Vec::new(),
        bytes: 0,
    };
    meter.need(bytes)?;
    let mut positions = vec![[0f32; 3]; vertices];
    let mut normals = vec![[0i16; 4]; vertices];
    let mut out = Vec::with_capacity(indices);
    for (part, map) in parts.into_iter().zip(keep) {
        for (local, &g) in map.iter().enumerate() {
            positions[g as usize] = part.positions[local];
            normals[g as usize] = part.normals[local];
        }
        out.extend(part.indices.iter().map(|&i| map[i as usize]));
    }
    drop(held);
    drop(rolling);
    let shade = match &classes {
        Some(c) => {
            meter.need(bytes + vertices as u64 * 4)?;
            bone_shade(&field, c, grid.center(), &positions, &normals, cancel)?
        }
        None => vec![[65535; 2]; vertices],
    };
    drop(scratch);
    Ok(Mesh {
        centre: grid.center(),
        stride: spec.stride,
        positions,
        normals,
        indices: out,
        shade,
        floor: classes.as_ref().map(|c| c.levels.floor),
        bone: classes.map(|c| c.counts()),
        _held: meter.held,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvr::{Side, Surface};
    use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing};
    use lean_resources::{ResourceLimits, ResourceManager};
    use std::collections::HashMap;

    /// A ball of `radius` voxels (value 1000 inside, -1000 outside) in an `n`³ volume of 1 mm.
    fn ball(n: usize, radius: f64, centre: f64) -> Volume {
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
        let planes: Vec<ImagePlane> = (0..n)
            .map(|k| {
                ImagePlane::new(
                    PatientPoint::new(0.0, 0.0, k as f64),
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    PixelSpacing::new(1.0, 1.0),
                    n as u32,
                    n as u32,
                )
                .unwrap()
            })
            .collect();
        let mut b = crate::Builder::new(&manager, &planes, &|| false).unwrap();
        while let Some(k) = b.next_index() {
            let pixels: Vec<i16> = (0..n * n)
                .map(|at| {
                    let (i, j) = (at % n, at / n);
                    let d = ((i as f64 - centre).powi(2)
                        + (j as f64 - centre).powi(2)
                        + (k as f64 - centre).powi(2))
                    .sqrt();
                    if d <= radius { 1000 } else { -1000 }
                })
                .collect();
            let map = Mapping {
                signed: true,
                slope: 1.0,
                intercept: 0.0,
                padding: None,
            };
            b.push(k, &pixels, map, &|| false).unwrap();
        }
        b.finish().unwrap()
    }

    fn spec(iso: Iso) -> Spec<'static> {
        Spec {
            iso,
            values: None,
            cuts: &[],
            body: None,
            stride: [1, 1, 1],
            max_triangles: MAX_TRIANGLES,
            bone: None,
        }
    }

    /// Every edge is used by exactly two triangles in opposite directions: closed, crack-free and
    /// consistently oriented.
    fn watertight(m: &Mesh) -> bool {
        let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
        for t in m.indices.as_chunks::<3>().0 {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *edges.entry((a, b)).or_default() += 1;
            }
        }
        edges
            .iter()
            .all(|(&(a, b), &n)| n == 1 && edges.get(&(b, a)) == Some(&1))
    }

    #[test]
    fn a_ball_is_closed_round_and_faces_out() {
        let v = ball(24, 7.0, 11.5);
        let grid = Grid::of(v.geometry()).unwrap();
        let iso = Surface::Bone.iso(0.0, 1.0);
        let m = extract(&v, &grid, &spec(iso), &AtomicBool::new(false)).unwrap();
        assert!(m.triangles() > 100, "{}", m.triangles());
        assert!(watertight(&m), "closed and consistently oriented");
        // The threshold (220) between 1000 and -1000 lies 0.39 of a voxel outside the last inside
        // sample: radius within a voxel of 7.
        let c = grid.center();
        let centre = [11.5 - c.x, 11.5 - c.y, 11.5 - c.z];
        for p in &m.positions {
            let d = ((f64::from(p[0]) - centre[0]).powi(2)
                + (f64::from(p[1]) - centre[1]).powi(2)
                + (f64::from(p[2]) - centre[2]).powi(2))
            .sqrt();
            assert!((6.0..8.0).contains(&d), "{d}");
        }
        // Outward: the normal of each triangle points away from the center.
        let mut outward = 0;
        for t in m.indices.as_chunks::<3>().0 {
            let p: Vec<[f64; 3]> = t
                .iter()
                .map(|&i| m.positions[i as usize].map(f64::from))
                .collect();
            let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
            let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
            let n = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            let r = [
                p[0][0] - centre[0],
                p[0][1] - centre[1],
                p[0][2] - centre[2],
            ];
            if n[0] * r[0] + n[1] * r[1] + n[2] * r[2] > 0.0 {
                outward += 1;
            }
        }
        assert_eq!(outward, m.triangles());
        // Normals are unit gradients and nothing is a cap inside the box.
        assert!(m.normals.iter().all(|n| n[3] == 0));
    }

    #[test]
    fn material_at_the_box_is_closed_by_caps_and_workers_stitch() {
        // The ball is cut by the box: the surface is still closed, the cut face is cap.
        let v = ball(20, 9.0, 4.0);
        let grid = Grid::of(v.geometry()).unwrap();
        let iso = Surface::Skin.iso(0.0, 1.0);
        let m = extract(&v, &grid, &spec(iso), &AtomicBool::new(false)).unwrap();
        assert!(watertight(&m));
        let caps = m.normals.iter().filter(|n| n[3] == i16::MAX).count();
        assert!(caps > 10, "{caps}");
        // Same mesh whatever the number of workers: positions are a function of the edge.
        let mut a: Vec<[i64; 3]> = m
            .positions
            .iter()
            .map(|p| p.map(|v| (f64::from(v) * 1e4).round() as i64))
            .collect();
        a.sort_unstable();
        let before = a.len();
        a.dedup();
        assert_eq!(
            a.len(),
            before,
            "one vertex per edge (no duplicates at seams)"
        );
    }

    #[test]
    fn an_empty_or_full_volume_has_no_surface_and_limits_hold() {
        let v = ball(12, 0.0, -50.0);
        let grid = Grid::of(v.geometry()).unwrap();
        let m = extract(
            &v,
            &grid,
            &spec(Surface::Bone.iso(0.0, 1.0)),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(m.triangles(), 0);
        let big = ball(24, 7.0, 11.5);
        let grid = Grid::of(big.geometry()).unwrap();
        let mut s = spec(Surface::Bone.iso(0.0, 1.0));
        s.max_triangles = 10;
        assert!(matches!(
            extract(&big, &grid, &s, &AtomicBool::new(false)),
            Err(MeshError::TooLarge(_))
        ));
        let s = spec(Surface::Bone.iso(0.0, 1.0));
        assert_eq!(
            extract(&big, &grid, &s, &AtomicBool::new(true)).unwrap_err(),
            MeshError::Cancelled
        );
        // Below: material is the outside air; the HU filter is part of the field.
        let mut s = spec(Iso {
            side: Side::Below(0.0),
            interior: false,
            min_mm: 0.0,
            rgb: [1.0; 3],
            layered: None,
        });
        s.values = Some((-500.0, 3000.0));
        let m = extract(&big, &grid, &s, &AtomicBool::new(false)).unwrap();
        assert_eq!(m.triangles(), 0, "The filter lets no air through.");
    }
}
