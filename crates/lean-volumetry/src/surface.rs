//! The surface of a segment as triangles, in pieces that are made anew on their own.
//!
//! Every cube between eight voxel centers that the border passes gets one vertex (surface nets).
//! The field behind it is the mask blurred over about a voxel, held on its side of one half:
//! the surface is smooth, yet every voxel center of the segment lies inside and every other one
//! outside, so nothing thin is lost and nothing grows together. Pieces compute the vertices on
//! their rims from the same field, so they meet without a gap. The surface is for looking and
//! for export; no measurement is taken from it.

use std::collections::BTreeMap;
use std::sync::Arc;

use lean_geometry::Vec3;

use crate::grid::{Block, Grid};
use crate::mask::Mask;
use crate::{Cancel, Cancelled};

/// Cubes along the side of a piece.
pub const SIDE: usize = 32;
/// Reach of the blur.
const TAPS: usize = 2;
/// Voxels around a piece that its border needs: the blur, and the slope beside a vertex.
const PAD: usize = TAPS + 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// Patient millimeters from the first voxel.
    pub at: [f32; 3],
    /// Outward direction, 127 for 1.
    pub normal: [i8; 4],
}

#[derive(Debug, Default, PartialEq)]
pub struct Piece {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

pub type Key = [u16; 3];

/// All pieces of one segment.
#[derive(Clone, Debug, Default)]
pub struct Surface {
    pub pieces: BTreeMap<Key, Arc<Piece>>,
    /// Voxels along the side of a cube: 1, or more for a very large segment.
    pub coarse: usize,
}

impl Surface {
    pub fn triangles(&self) -> usize {
        self.pieces.values().map(|p| p.indices.len() / 3).sum()
    }

    pub fn bytes(&self) -> usize {
        self.pieces
            .values()
            .map(|p| p.vertices.len() * size_of::<Vertex>() + p.indices.len() * 4)
            .sum()
    }

    /// Whole surface of a mask. Picks a coarser one when there would be too many triangles.
    pub fn build(m: &Mask, g: &Grid, most: usize, c: Cancel<'_>) -> Result<Self, Cancelled> {
        let border = rough_border(m);
        let mut coarse = 1;
        while border / (coarse * coarse) * 2 > most && coarse < 8 {
            coarse *= 2;
        }
        let empty = Self {
            pieces: BTreeMap::new(),
            coarse,
        };
        Ok(empty.update(m, g, m.bounds(), c)?.0)
    }

    /// The surface after the voxels of a block changed: only pieces near it are made again.
    /// Gives their keys as well.
    pub fn update(
        &self,
        m: &Mask,
        g: &Grid,
        changed: Block,
        cancel: Cancel<'_>,
    ) -> Result<(Self, Vec<Key>), Cancelled> {
        let mut out = self.clone();
        out.coarse = self.coarse.max(1);
        if changed.is_empty() {
            return Ok((out, Vec::new()));
        }
        let c = out.coarse;
        // Cube i lies between the (coarse) voxels i - 1 and i.
        let lo = changed.lo.map(|v| (v / c).saturating_sub(PAD + 1) / SIDE);
        let hi = changed.end().map(|v| ((v - 1) / c + PAD + 2) / SIDE);
        let mut keys = Vec::new();
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    keys.push([x as u16, y as u16, z as u16]);
                }
            }
        }
        let weights = weights(g, c);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let threads = crate::threads(keys.len(), 4);
        let made: Vec<Vec<(Key, Piece)>> = std::thread::scope(|s| {
            let work: Vec<_> = (0..threads)
                .map(|_| {
                    s.spawn(|| {
                        let mut mine = Vec::new();
                        while !cancel() {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(k) = keys.get(i) else { break };
                            mine.push((*k, piece(m, g, *k, c, &weights)));
                        }
                        mine
                    })
                })
                .collect();
            work.into_iter().filter_map(|w| w.join().ok()).collect()
        });
        if cancel() {
            return Err(Cancelled);
        }
        for (k, p) in made.into_iter().flatten() {
            if p.indices.is_empty() {
                out.pieces.remove(&k);
            } else {
                out.pieces.insert(k, Arc::new(p));
            }
        }
        Ok((out, keys))
    }

    /// The joined surface, moved along its normals until it encloses `mm3`. Smoothing the steps of
    /// the voxels takes a little off every rounded body, off a small one much; a file that others
    /// measure must give the volume of the voxels. No point moves further than `most` millimeters.
    pub fn fitted(&self, mm3: f64, most: f64) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let (mut at, faces) = self.joined();
        let mut moved = 0.0f64;
        for _ in 0..8 {
            let mut normals = vec![Vec3::new(0.0, 0.0, 0.0); at.len()];
            let mut volume = 0.0;
            for t in &faces {
                let [a, b, c] = t.map(|i| at[i as usize]);
                volume += a.dot(b.cross(c)) / 6.0;
                let n = (b - a).cross(c - a) / 6.0;
                for i in t {
                    normals[*i as usize] += n;
                }
            }
            let area: f64 = normals.iter().map(|n| n.length()).sum();
            let missing = mm3 - volume.abs();
            if area <= 0.0 || missing.abs() < mm3 * 1e-4 {
                break;
            }
            let step = (missing / area).clamp(-most - moved, most - moved);
            if step.abs() < 1e-6 {
                break;
            }
            moved += step;
            let step = step * volume.signum();
            for (p, n) in at.iter_mut().zip(&normals) {
                let l = n.length();
                if l > 0.0 {
                    *p += *n * (step / l);
                }
            }
        }
        (at, faces)
    }

    /// One closed mesh: vertices that pieces share become one again.
    pub fn joined(&self) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let mut at = Vec::new();
        let mut known = std::collections::HashMap::new();
        let mut out = Vec::new();
        for p in self.pieces.values() {
            let index: Vec<u32> = p
                .vertices
                .iter()
                .map(|v| {
                    *known.entry(v.at.map(f32::to_bits)).or_insert_with(|| {
                        at.push(Vec3::new(
                            f64::from(v.at[0]),
                            f64::from(v.at[1]),
                            f64::from(v.at[2]),
                        ));
                        at.len() as u32 - 1
                    })
                })
                .collect();
            out.extend(
                p.indices
                    .as_chunks()
                    .0
                    .iter()
                    .map(|t: &[u32; 3]| t.map(|k| index[k as usize])),
            );
        }
        (at, out)
    }
}

/// Number of voxel faces on the border, roughly.
fn rough_border(m: &Mask) -> usize {
    let mut faces = 0;
    for (_, t) in m.tiles() {
        for z in 0..8 {
            for y in 0..64 {
                let r = t.row(y, z);
                faces += (r ^ (r << 1)).count_ones() as usize;
                if y > 0 {
                    faces += (r ^ t.row(y - 1, z)).count_ones() as usize;
                }
                if z > 0 {
                    faces += (r ^ t.row(y, z - 1)).count_ones() as usize;
                }
            }
        }
    }
    faces
}

fn weights(g: &Grid, coarse: usize) -> [[f32; 2 * TAPS + 1]; 3] {
    let mm = g.spacing();
    let small = mm.iter().copied().fold(f64::INFINITY, f64::min);
    std::array::from_fn(|a| {
        // Thick slices are blurred less in voxels, but always somewhat.
        let sigma = if coarse > 1 {
            0.6
        } else {
            (1.2 * small / mm[a]).clamp(0.65, 1.2)
        };
        let w: [f64; 2 * TAPS + 1] =
            std::array::from_fn(|k| (-0.5 * ((k as f64 - TAPS as f64) / sigma).powi(2)).exp());
        let sum: f64 = w.iter().sum();
        w.map(|v| (v / sum) as f32)
    })
}

/// The mask in a block that may reach beyond the volume, as shares 0..1 of coarse voxels.
fn shares(m: &Mask, lo: [i64; 3], n: [usize; 3], c: usize) -> Option<Vec<f32>> {
    let c1 = c as i64;
    let from = lo.map(|v| v * c1);
    let to: [i64; 3] = std::array::from_fn(|a| (lo[a] + n[a] as i64) * c1 - 1);
    let b = Block::between(from, to, m.n());
    let v = m.read(b);
    let count = v.iter().map(|x| usize::from(*x)).sum::<usize>();
    if count == 0 {
        return None;
    }
    let mut out = vec![0f32; n[0] * n[1] * n[2]];
    let one = 1.0 / (c * c * c) as f32;
    for (row, bytes) in v.chunks_exact(b.n[0]).enumerate() {
        let y = ((b.lo[1] + row % b.n[1]) as i64 - from[1]) as usize / c;
        let z = ((b.lo[2] + row / b.n[1]) as i64 - from[2]) as usize / c;
        let base = (z * n[1] + y) * n[0];
        let x0 = (b.lo[0] as i64 - from[0]) as usize;
        for (x, on) in bytes.iter().enumerate() {
            out[base + (x0 + x) / c] += f32::from(*on) * one;
        }
    }
    Some(out)
}

fn blurred(v: &[f32], n: [usize; 3], w: &[[f32; 2 * TAPS + 1]; 3]) -> Vec<f32> {
    let step = [1, n[0], n[0] * n[1]];
    let mut a = v.to_vec();
    for (axis, w) in w.iter().enumerate() {
        let old = a.clone();
        let s = step[axis];
        for (i, out) in a.iter_mut().enumerate() {
            let p = i / s % n[axis];
            if p >= TAPS && p + TAPS < n[axis] {
                let from = i - TAPS * s;
                *out = w
                    .iter()
                    .enumerate()
                    .map(|(k, w)| old[from + k * s] * w)
                    .sum();
            }
        }
    }
    a
}

fn piece(m: &Mask, g: &Grid, key: Key, c: usize, w: &[[f32; 2 * TAPS + 1]; 3]) -> Piece {
    let mut out = Piece::default();
    // The cubes of this piece and one before it, their corners, and what the blur reads.
    let first = key.map(|k| k as i64 * SIDE as i64 - 1);
    const CUBES: usize = SIDE + 1;
    const N: usize = CUBES + 1 + 2 * PAD;
    let lo = first.map(|v| v - 1 - PAD as i64);
    let Some(share) = shares(m, lo, [N; 3], c) else {
        return out;
    };
    if share.iter().all(|v| *v >= 1.0) {
        return out;
    }
    let smooth = blurred(&share, [N; 3], w);
    let at = |x: usize, y: usize, z: usize| (z * N + y) * N + x;
    let field: Vec<f32> = share
        .iter()
        .zip(&smooth)
        .map(|(s, b)| if *s >= 0.5 { b.max(0.52) } else { b.min(0.48) })
        .collect();
    let step = [1usize, N, N * N];
    let mut index = vec![u32::MAX; CUBES * CUBES * CUBES];
    let cube = |p: [usize; 3]| (p[2] * CUBES + p[1]) * CUBES + p[0];
    let shift = (c as f64 - 1.0) / 2.0;
    let mm = g.spacing();
    let thick = mm.iter().copied().fold(0.0, f64::max);
    let wide = mm.map(|m| m * 2.0 < thick);
    let mut vertex = |p: [usize; 3], out: &mut Piece| -> u32 {
        let slot = &mut index[cube(p)];
        if *slot != u32::MAX {
            return *slot;
        }
        // The middle of all places where the field passes one half along the cube's edges.
        let base = at(p[0] + PAD, p[1] + PAD, p[2] + PAD);
        let (mut sum, mut count) = ([0f64; 3], 0.0);
        for a in 0..3 {
            let (u, v) = ((a + 1) % 3, (a + 2) % 3);
            for corner in 0..4 {
                let (i, j) = (corner & 1, corner >> 1);
                let from = base + i * step[u] + j * step[v];
                let (f, t) = (field[from] - 0.5, field[from + step[a]] - 0.5);
                if (f >= 0.0) != (t >= 0.0) {
                    sum[a] += f64::from(f / (f - t));
                    sum[u] += i as f64;
                    sum[v] += j as f64;
                    count += 1.0;
                }
            }
        }
        let q = sum.map(|s| s / f64::max(count, 1.0));
        // Slope of the blurred mask in the patient: over the steps of the grid, transposed.
        let mut slope = [0f64; 3];
        for (a, s) in slope.iter_mut().enumerate() {
            let (u, v) = ((a + 1) % 3, (a + 2) % 3);
            for corner in 0..4 {
                let (i, j) = (corner & 1, corner >> 1);
                let from = base + i * step[u] + j * step[v];
                let part = [1.0 - q[u], q[u]][i] * [1.0 - q[v], q[v]][j];
                // Further on both sides: calmer light. Within thick slices further still, because
                // there their steps are wide.
                let mut d = smooth[from + 2 * step[a]] + smooth[from + step[a]]
                    - smooth[from]
                    - smooth[from - step[a]];
                if wide[a] {
                    // The best straight line through all six values; the four give 4 a step.
                    let far = smooth[from + 3 * step[a]] - smooth[from - 2 * step[a]];
                    let mid = smooth[from + 2 * step[a]] - smooth[from - step[a]];
                    let near = smooth[from + step[a]] - smooth[from];
                    d = (5.0 * far + 3.0 * mid + near) * (4.0 / 35.0);
                }
                *s += f64::from(d) * part;
            }
        }
        let (sx, sy, sz) = (g.step(0), g.step(1), g.step(2));
        let normal = sy.cross(sz) * slope[0] + sz.cross(sx) * slope[1] + sx.cross(sy) * slope[2];
        let normal = normal * (-sx.cross(sy).dot(sz).signum() / normal.length().max(1e-12));
        let place: [f64; 3] = std::array::from_fn(|a| {
            (first[a] + p[a] as i64 - 1) as f64 * c as f64 + shift + q[a] * c as f64
        });
        let here = g.offset(place);
        out.vertices.push(Vertex {
            at: [here.x as f32, here.y as f32, here.z as f32],
            normal: [
                (normal.x * 127.0).round() as i8,
                (normal.y * 127.0).round() as i8,
                (normal.z * 127.0).round() as i8,
                0,
            ],
        });
        *slot = out.vertices.len() as u32 - 1;
        *slot
    };
    // Which way round a face has to go to look outwards.
    let handed = g.step(0).cross(g.step(1)).dot(g.step(2)) > 0.0;
    for z in 0..CUBES {
        for y in 0..CUBES {
            for x in 0..CUBES {
                // The edges that end in the far corner of the cube along no axis: from the near
                // corner of cube p along a, shared with the cubes before p along the other two.
                let p = [x, y, z];
                let here = at(x + PAD, y + PAD, z + PAD);
                for a in 0..3 {
                    let (u, v) = ((a + 1) % 3, (a + 2) % 3);
                    if p[u] == 0 || p[v] == 0 || p[a] == 0 {
                        continue;
                    }
                    let (f, t) = (field[here] >= 0.5, field[here + step[a]] >= 0.5);
                    if f == t {
                        continue;
                    }
                    let mut around = [p; 4];
                    around[1][u] -= 1;
                    around[2][u] -= 1;
                    around[2][v] -= 1;
                    around[3][v] -= 1;
                    let i = around.map(|q| vertex(q, &mut out));
                    let i = if f == handed {
                        i
                    } else {
                        [i[0], i[3], i[2], i[1]]
                    };
                    // The shorter diagonal bends less.
                    let far = |a: u32, b: u32| {
                        let (p, q) = (out.vertices[a as usize].at, out.vertices[b as usize].at);
                        (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f32>()
                    };
                    let k = usize::from(far(i[0], i[2]) > far(i[1], i[3]));
                    out.indices
                        .extend([i[k], i[k + 1], i[k + 2], i[k], i[k + 2], i[(k + 3) % 4]]);
                }
            }
        }
    }
    out
}
