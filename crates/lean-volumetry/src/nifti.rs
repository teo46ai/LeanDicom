//! NIfTI-1 label maps: one number per segment, one file.
//!
//! NIfTI counts millimeters to the right, the front and the top (RAS), DICOM to the left, the
//! back and the top (LPS): the first two change sign on the way out and in.

use std::io::{self, Write};

use lean_geometry::Vec3;

use crate::grid::Grid;
use crate::mask::Mask;
use crate::place::{Plane, Planes};
use lean_deflate::{Gzip, gunzip};

const HEADER: usize = 348;
const DATA: usize = 352;

/// The affine of a grid in RAS, three rows of four. `None` for uneven slices, which the format
/// cannot say.
fn affine(g: &Grid) -> Option<[[f64; 4]; 3]> {
    if !g.is_even() {
        return None;
    }
    let (x, y, z, o) = (g.step(0), g.step(1), g.step(2), g.origin());
    let row = |s: f64, f: fn(Vec3) -> f64| [x, y, z, o].map(|v| s * f(v));
    Some([row(-1.0, |v| v.x), row(-1.0, |v| v.y), row(1.0, |v| v.z)])
}

/// Quaternion and handedness of the three directions when they stand at right angles.
fn quaternion(a: &[[f64; 4]; 3]) -> Option<([f64; 3], f64)> {
    let mut c: [[f64; 3]; 3] = std::array::from_fn(|k| [a[0][k], a[1][k], a[2][k]]);
    for v in &mut c {
        let l = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        *v = v.map(|x| x / l);
    }
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| a[k] * b[k]).sum::<f64>();
    if dot(c[0], c[1]).abs() > 1e-5 || dot(c[0], c[2]).abs() > 1e-5 || dot(c[1], c[2]).abs() > 1e-5
    {
        return None;
    }
    let cross = [
        c[0][1] * c[1][2] - c[0][2] * c[1][1],
        c[0][2] * c[1][0] - c[0][0] * c[1][2],
        c[0][0] * c[1][1] - c[0][1] * c[1][0],
    ];
    let hand = dot(cross, c[2]).signum();
    c[2] = c[2].map(|v| v * hand);
    let r = |i: usize, j: usize| c[j][i];
    let trace = r(0, 0) + r(1, 1) + r(2, 2);
    let q = if trace > 0.0 {
        let a = 0.5 * (1.0 + trace).sqrt();
        let k = 0.25 / a;
        [
            a,
            (r(2, 1) - r(1, 2)) * k,
            (r(0, 2) - r(2, 0)) * k,
            (r(1, 0) - r(0, 1)) * k,
        ]
    } else {
        // The largest of the three first: no division by something small.
        let i = (0..3)
            .max_by(|&i, &j| r(i, i).total_cmp(&r(j, j)))
            .unwrap_or(0);
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let b = 0.5 * (1.0 + r(i, i) - r(j, j) - r(k, k)).max(0.0).sqrt();
        let f = 0.25 / b;
        let mut q = [0.0; 4];
        q[0] = (r(k, j) - r(j, k)) * f;
        q[1 + i] = b;
        q[1 + j] = (r(j, i) + r(i, j)) * f;
        q[1 + k] = (r(k, i) + r(i, k)) * f;
        q
    };
    let s = if q[0] < 0.0 { -1.0 } else { 1.0 };
    Some(([q[1] * s, q[2] * s, q[3] * s], hand))
}

/// Why a study cannot be written as NIfTI.
pub fn refusal(g: &Grid) -> Option<&'static str> {
    if !g.is_even() {
        Some("NIfTI cannot describe slices at uneven distances.")
    } else if g.n().iter().any(|n| *n > i16::MAX as usize) {
        Some("The volume is too large for NIfTI.")
    } else {
        None
    }
}

/// Writes segments as the numbers 1, 2, 3 … Where two overlap, the later one wins; gives the
/// number of such voxels.
pub fn write<W: Write>(
    to: W,
    masks: &[&Mask],
    g: &Grid,
    packed: bool,
    mut goes_on: impl FnMut(f32) -> bool,
) -> io::Result<u64> {
    let a = affine(g)
        .filter(|_| refusal(g).is_none() && masks.len() <= 255)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not for NIfTI"))?;
    let n = g.n();
    let mut h = vec![0u8; DATA];
    let mut put = |at: usize, b: &[u8]| h[at..at + b.len()].copy_from_slice(b);
    put(0, &(HEADER as i32).to_le_bytes());
    put(38, b"r");
    for (k, v) in [3, n[0] as i16, n[1] as i16, n[2] as i16, 1, 1, 1, 1]
        .into_iter()
        .enumerate()
    {
        put(40 + 2 * k, &v.to_le_bytes());
    }
    // A label map of whole numbers: intent, type, bits.
    put(68, &1002i16.to_le_bytes());
    put(70, &2i16.to_le_bytes());
    put(72, &8i16.to_le_bytes());
    let q = quaternion(&a);
    let mm = [g.step(0).length(), g.step(1).length(), g.step(2).length()];
    let first = q.map_or(1.0, |q| q.1);
    for (k, v) in [first, mm[0], mm[1], mm[2]].into_iter().enumerate() {
        put(76 + 4 * k, &(v as f32).to_le_bytes());
    }
    put(108, &(DATA as f32).to_le_bytes());
    put(112, &1f32.to_le_bytes());
    put(123, &[2]);
    put(124, &(masks.len() as f32).to_le_bytes());
    put(148, b"LeanDicom segmentation");
    if let Some((q, _)) = q {
        put(252, &1i16.to_le_bytes());
        for (k, v) in [q[0], q[1], q[2], a[0][3], a[1][3], a[2][3]]
            .into_iter()
            .enumerate()
        {
            put(256 + 4 * k, &(v as f32).to_le_bytes());
        }
    }
    put(254, &1i16.to_le_bytes());
    for (k, v) in a.iter().flatten().enumerate() {
        put(280 + 4 * k, &(*v as f32).to_le_bytes());
    }
    put(344, b"n+1\0");
    let mut overlap = 0;
    let mut all = |sink: &mut dyn FnMut(&[u8]) -> io::Result<()>| -> io::Result<()> {
        sink(&h)?;
        let mut plane = vec![0u8; n[0] * n[1]];
        for z in 0..n[2] {
            plane.fill(0);
            for (k, m) in masks.iter().enumerate() {
                for y in 0..n[1] {
                    m.runs(y, z, |x0, x1| {
                        for v in &mut plane[y * n[0] + x0..y * n[0] + x1] {
                            overlap += u64::from(*v != 0);
                            *v = k as u8 + 1;
                        }
                    });
                }
            }
            if !goes_on((z + 1) as f32 / n[2] as f32) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            sink(&plane)?;
        }
        Ok(())
    };
    if packed {
        let mut z = Gzip::new(to)?;
        all(&mut |d| z.push(d))?;
        z.finish()?.flush()?;
    } else {
        let mut to = to;
        all(&mut |d| to.write_all(d))?;
        to.flush()?;
    }
    Ok(overlap)
}

pub struct Labels {
    /// The numbers found, ascending, each as its own mask on the file's slices.
    pub labels: Vec<(u32, Planes)>,
    /// The file said where its voxels are; without that they cannot be trusted.
    pub placed: bool,
}

/// Reads a mask. Refuses images: more than 255 different numbers, or parts of one.
pub fn read(file: &[u8], most: usize) -> Result<Labels, &'static str> {
    let held;
    let d: &[u8] = if file.starts_with(&[0x1F, 0x8B]) {
        held = gunzip(file, most).ok_or("The file is damaged or too large.")?;
        &held
    } else {
        file
    };
    if d.len() < DATA {
        return Err("This is not a NIfTI file.");
    }
    let little = match (&d[..4], d[4..].first()) {
        ([0x5C, 1, 0, 0], _) => true,
        ([0, 0, 1, 0x5C], _) => false,
        _ => return Err("This is not a NIfTI-1 file."),
    };
    if &d[344..348] != b"n+1\0" {
        return Err("Only NIfTI files in one piece (.nii) can be read.");
    }
    let word = |at: usize| {
        let b = [d[at], d[at + 1]];
        if little {
            i16::from_le_bytes(b)
        } else {
            i16::from_be_bytes(b)
        }
    };
    let real = |at: usize| {
        let b = [d[at], d[at + 1], d[at + 2], d[at + 3]];
        f64::from(if little {
            f32::from_le_bytes(b)
        } else {
            f32::from_be_bytes(b)
        })
    };
    let dims = word(40);
    let n: [i16; 3] = [word(42), word(44), if dims >= 3 { word(46) } else { 1 }];
    if !(2..=7).contains(&dims) || n.iter().any(|v| *v < 1) {
        return Err("The file has no three-dimensional mask.");
    }
    if (4..=dims).any(|k| word(40 + 2 * k as usize) > 1) {
        return Err("The file has more than one volume.");
    }
    let n = n.map(|v| v as usize);
    let count = n[0] * n[1] * n[2];
    let kind = word(70);
    let size = match kind {
        2 | 256 => 1,
        4 | 512 => 2,
        8 | 768 | 16 => 4,
        64 => 8,
        _ => return Err("The numbers of this file are of a kind that a mask does not use."),
    };
    let from = real(108);
    if !(DATA as f64..=1e6).contains(&from) {
        return Err("The file is damaged.");
    }
    let from = from as usize;
    if count > most || d.len() < from + count * size {
        return Err("The file is cut off or too large.");
    }
    let data = &d[from..from + count * size];
    let (slope, shift) = match (real(112), real(116)) {
        (s, i) if s.is_finite() && s != 0.0 && i.is_finite() => (s, i),
        _ => (1.0, 0.0),
    };
    let value = |i: usize| -> f64 {
        let b = &data[i * size..(i + 1) * size];
        let mut w = [0u8; 8];
        for (k, w) in w[..size].iter_mut().enumerate() {
            *w = if little { b[k] } else { b[size - 1 - k] };
        }
        let raw = match kind {
            2 => f64::from(w[0]),
            256 => f64::from(w[0] as i8),
            4 => f64::from(i16::from_le_bytes([w[0], w[1]])),
            512 => f64::from(u16::from_le_bytes([w[0], w[1]])),
            8 => f64::from(i32::from_le_bytes([w[0], w[1], w[2], w[3]])),
            768 => f64::from(u32::from_le_bytes([w[0], w[1], w[2], w[3]])),
            16 => f64::from(f32::from_le_bytes([w[0], w[1], w[2], w[3]])),
            _ => f64::from_le_bytes(w),
        };
        raw * slope + shift
    };
    // Where the voxels are: the full affine if there is one, else the rotation.
    let mm = [1, 2, 3].map(|k| real(76 + 4 * k).abs());
    let (rows, placed) = if word(254) > 0 {
        let at = |i: usize, j: usize| real(280 + 16 * i + 4 * j);
        (
            std::array::from_fn(|i| std::array::from_fn(|j| at(i, j))),
            true,
        )
    } else if word(252) > 0 {
        let (b, c, e) = (real(256), real(260), real(264));
        let a = (1.0 - b * b - c * c - e * e).max(0.0).sqrt();
        let hand = if real(76) < 0.0 { -1.0 } else { 1.0 };
        let r = [
            [
                a * a + b * b - c * c - e * e,
                2.0 * (b * c - a * e),
                2.0 * (b * e + a * c),
            ],
            [
                2.0 * (b * c + a * e),
                a * a + c * c - b * b - e * e,
                2.0 * (c * e - a * b),
            ],
            [
                2.0 * (b * e - a * c),
                2.0 * (c * e + a * b),
                a * a + e * e - b * b - c * c,
            ],
        ];
        let rows: [[f64; 4]; 3] = std::array::from_fn(|i| {
            [
                r[i][0] * mm[0],
                r[i][1] * mm[1],
                r[i][2] * mm[2] * hand,
                real(268 + 4 * i),
            ]
        });
        (rows, true)
    } else {
        let mut rows = [[0.0; 4]; 3];
        for k in 0..3 {
            rows[k][k] = mm[k];
        }
        (rows, false)
    };
    let rows: [[f64; 4]; 3] = rows;
    let column = |j: usize| Vec3::new(-rows[0][j], -rows[1][j], rows[2][j]);
    let [x, y, z, o] = [0, 1, 2, 3].map(column);
    if ![x, y, z, o].iter().all(|v| v.length().is_finite()) || x.cross(y).dot(z).abs() < 1e-9 {
        return Err("The file does not say where its voxels are.");
    }
    let mut found: Vec<u32> = Vec::new();
    let mut code = vec![0u8; count];
    for (i, c) in code.iter_mut().enumerate() {
        let v = value(i);
        if v == 0.0 {
            continue;
        }
        let near = v.round();
        if !(near >= 1.0 && near <= f64::from(u32::MAX)) || (v - near).abs() > 1e-3 {
            return Err("The file is an image, not a mask: it holds negative or broken numbers.");
        }
        let near = near as u32;
        let k = match found.iter().position(|f| *f == near) {
            Some(k) => k,
            None if found.len() < 255 => {
                found.push(near);
                found.len() - 1
            }
            None => return Err("The file is an image, not a mask: it holds too many numbers."),
        };
        *c = k as u8 + 1;
    }
    let mut order: Vec<usize> = (0..found.len()).collect();
    order.sort_by_key(|k| found[*k]);
    let labels = order
        .into_iter()
        .map(|k| {
            let planes = (0..n[2])
                .map(|s| (s, &code[s * n[0] * n[1]..(s + 1) * n[0] * n[1]]))
                .filter(|(_, c)| c.contains(&(k as u8 + 1)))
                .map(|(s, c)| Plane {
                    at: o + z * s as f64,
                    set: c.iter().map(|v| u8::from(*v == k as u8 + 1)).collect(),
                })
                .collect();
            let normal = x.cross(y);
            let planes = Planes {
                n: [n[0], n[1]],
                x,
                y,
                gap: Some((z.dot(normal) / normal.length()).abs()),
                planes,
            };
            (found[k], planes)
        })
        .collect();
    Ok(Labels { labels, placed })
}
