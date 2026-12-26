//! Synthetic three-component JPEG Baseline encoder with its own f64 reference: only for tests and
//! synthetic fixtures. It shares no code with the decoder (the tables and the bit writer come from
//! `jpeg50`, which is just as independent). Any sampling factors, restart intervals, interleaved or
//! separate scans, and the segments that say what the components mean.

use super::jpeg::segment;
use super::jpeg50::{Bits, FIGURE_A6, ac_symbols, amp, table};

#[derive(Clone, Copy)]
pub struct Layout {
    pub sampling: [(usize, usize); 3],
    pub ids: [u8; 3],
    /// MCUs between two RST markers; 0: none.
    pub restart: u16,
    /// One scan per component.
    pub separate: bool,
    pub jfif: bool,
    pub adobe: Option<u8>,
    pub icc: bool,
}

impl Layout {
    pub fn new(h: usize, v: usize) -> Self {
        Self {
            sampling: [(h, v), (1, 1), (1, 1)],
            ids: [1, 2, 3],
            restart: 0,
            separate: false,
            jfif: false,
            adobe: None,
            icc: false,
        }
    }
}

/// Fine enough to keep colors close to the source, different along the two axes.
pub fn fine() -> [u8; 64] {
    std::array::from_fn(|k| 1 + (k * 5 % 7) as u8)
}

/// `cos((2x+1)uπ/16)·c(u)/2`: one axis of the transform of T.81 A.3.3.
fn axis() -> [[f64; 8]; 8] {
    std::array::from_fn(|u| {
        let c = if u == 0 {
            std::f64::consts::FRAC_1_SQRT_2
        } else {
            1.0
        };
        std::array::from_fn(|x| {
            0.5 * c * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos()
        })
    })
}

/// One component at its own size: the mean of the pixels each sample covers.
struct Plane {
    w: usize,
    h: usize,
    fx: usize,
    fy: usize,
    data: Vec<f64>,
}

fn planes(px: &[u8], w: usize, h: usize, l: &Layout) -> [Plane; 3] {
    let hmax = l.sampling.iter().map(|s| s.0).max().unwrap();
    let vmax = l.sampling.iter().map(|s| s.1).max().unwrap();
    std::array::from_fn(|c| {
        let (fx, fy) = (hmax / l.sampling[c].0, vmax / l.sampling[c].1);
        let (pw, ph) = (w.div_ceil(fx), h.div_ceil(fy));
        let mut data = Vec::with_capacity(pw * ph);
        for y in 0..ph {
            for x in 0..pw {
                let mut sum = 0u32;
                for dy in 0..fy {
                    for dx in 0..fx {
                        let (sx, sy) = ((x * fx + dx).min(w - 1), (y * fy + dy).min(h - 1));
                        sum += u32::from(px[(sy * w + sx) * 3 + c]);
                    }
                }
                data.push((f64::from(sum) / (fx * fy) as f64 + 0.5).floor());
            }
        }
        Plane {
            w: pw,
            h: ph,
            fx,
            fy,
            data,
        }
    })
}

impl Plane {
    /// Quantized coefficients (zigzag) of block (`bx`, `by`); beyond the edge the last sample is
    /// repeated.
    fn block(&self, bx: usize, by: usize, q: &[u8; 64], t: &[[f64; 8]; 8]) -> [i32; 64] {
        let mut half = [[0f64; 8]; 8];
        for (y, row) in half.iter_mut().enumerate() {
            let sy = (by * 8 + y).min(self.h - 1);
            let line: [f64; 8] = std::array::from_fn(|x| {
                self.data[sy * self.w + (bx * 8 + x).min(self.w - 1)] - 128.0
            });
            for (u, to) in row.iter_mut().enumerate() {
                *to = (0..8).map(|x| line[x] * t[u][x]).sum();
            }
        }
        std::array::from_fn(|k| {
            let (v, u) = (FIGURE_A6[k] / 8, FIGURE_A6[k] % 8);
            let s: f64 = (0..8).map(|y| half[y][u] * t[v][y]).sum();
            (s / f64::from(q[k])).round() as i32
        })
    }
}

fn put_block(bits: &mut Bits, zz: &[i32; 64], pred: &mut i32) {
    let (s, b) = amp(zz[0] - *pred);
    *pred = zz[0];
    bits.put(s, 4);
    bits.put(b, s);
    let last = (1..64).rev().find(|&k| zz[k] != 0).unwrap_or(0);
    let mut run = 0u8;
    for &c in &zz[1..=last] {
        if c == 0 {
            run += 1;
            continue;
        }
        while run > 15 {
            bits.rs(0xF0);
            run -= 16;
        }
        let (s, b) = amp(c);
        bits.rs(run << 4 | s as u8);
        bits.put(b, s);
        run = 0;
    }
    if last < 63 {
        bits.rs(0x00);
    }
}

/// `px`: interleaved components (`c0 c1 c2`), row order.
pub fn encode(px: &[u8], w: usize, h: usize, q: &[u8; 64], l: &Layout) -> Vec<u8> {
    assert_eq!(px.len(), w * h * 3);
    let t = axis();
    let planes = planes(px, w, h, l);
    let hmax = l.sampling.iter().map(|s| s.0).max().unwrap();
    let vmax = l.sampling.iter().map(|s| s.1).max().unwrap();
    let mut out = vec![0xFF, 0xD8];
    if l.jfif {
        out.extend(segment(0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0"));
    }
    if let Some(mode) = l.adobe {
        let mut b = b"Adobe\0\x64\0\0\0\0".to_vec();
        b.push(mode);
        out.extend(segment(0xEE, &b));
    }
    if l.icc {
        out.extend(segment(0xE2, b"ICC_PROFILE\0\x01\x01synthetic"));
    }
    out.extend(segment(0xDB, &[[0u8].as_slice(), q].concat()));
    let mut sof = vec![8];
    sof.extend_from_slice(&(h as u16).to_be_bytes());
    sof.extend_from_slice(&(w as u16).to_be_bytes());
    sof.push(3);
    for c in 0..3 {
        let (sh, sv) = l.sampling[c];
        sof.extend([l.ids[c], (sh << 4 | sv) as u8, 0]);
    }
    out.extend(segment(0xC0, &sof));
    let dc: Vec<u8> = (0..=11).collect();
    out.extend(segment(
        0xC4,
        &[table(0, 4, &dc), table(1, 8, &ac_symbols())].concat(),
    ));
    if l.restart > 0 {
        out.extend(segment(0xDD, &l.restart.to_be_bytes()));
    }
    let scans: Vec<Vec<usize>> = if l.separate {
        vec![vec![0], vec![1], vec![2]]
    } else {
        vec![vec![0, 1, 2]]
    };
    for scan in scans {
        let mut sos = vec![scan.len() as u8];
        scan.iter().for_each(|&c| sos.extend([l.ids[c], 0]));
        sos.extend([0, 63, 0]);
        out.extend(segment(0xDA, &sos));
        let single = scan.len() == 1;
        let (across, down) = if single {
            let p = &planes[scan[0]];
            (p.w.div_ceil(8), p.h.div_ceil(8))
        } else {
            (w.div_ceil(8 * hmax), h.div_ceil(8 * vmax))
        };
        let mut bits = Bits::new();
        let mut pred = [0i32; 3];
        for m in 0..across * down {
            if l.restart > 0 && m > 0 && m % usize::from(l.restart) == 0 {
                bits.flush();
                let n = (m / usize::from(l.restart) - 1) % 8;
                bits.out.extend([0xFF, 0xD0 + n as u8]);
                pred = [0; 3];
            }
            for &c in &scan {
                let (sh, sv) = if single { (1, 1) } else { l.sampling[c] };
                for by in 0..sv {
                    for bx in 0..sh {
                        let zz = planes[c].block(m % across * sh + bx, m / across * sv + by, q, &t);
                        put_block(&mut bits, &zz, &mut pred[c]);
                    }
                }
            }
        }
        bits.flush();
        out.extend(bits.out);
    }
    out.extend([0xFF, 0xD9]);
    out
}

/// What a decoder must deliver for the stream of `encode`: every component at full size, each sample
/// repeated over the pixels it covers. The value is not rounded: a decoder may land on either side
/// of a half.
pub fn reference(px: &[u8], w: usize, h: usize, q: &[u8; 64], l: &Layout) -> Vec<[f64; 3]> {
    let t = axis();
    let mut out = vec![[0f64; 3]; w * h];
    for (c, p) in planes(px, w, h, l).iter().enumerate() {
        let mut full = vec![0f64; p.w * p.h];
        for by in 0..p.h.div_ceil(8) {
            for bx in 0..p.w.div_ceil(8) {
                let zz = p.block(bx, by, q, &t);
                let mut s = [[0f64; 8]; 8];
                for k in 0..64 {
                    s[FIGURE_A6[k] / 8][FIGURE_A6[k] % 8] = f64::from(zz[k]) * f64::from(q[k]);
                }
                for y in 0..8.min(p.h - by * 8) {
                    let row: [f64; 8] =
                        std::array::from_fn(|u| (0..8).map(|v| s[v][u] * t[v][y]).sum());
                    for x in 0..8.min(p.w - bx * 8) {
                        let v: f64 = (0..8).map(|u| row[u] * t[u][x]).sum();
                        full[(by * 8 + y) * p.w + bx * 8 + x] = (v + 128.0).clamp(0.0, 255.0);
                    }
                }
            }
        }
        for (i, o) in out.iter_mut().enumerate() {
            o[c] = full[i / w / p.fy * p.w + i % w / p.fx];
        }
    }
    out
}
