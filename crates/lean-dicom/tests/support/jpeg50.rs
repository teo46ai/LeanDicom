//! Synthetic JPEG Baseline (`.50`) encoder: only for tests and synthetic fixtures. Written
//! INDEPENDENTLY of the decoder: forward DCT as a direct f64 sum from the T.81 A.3.3 definition;
//! zigzag from a table written by hand from Figure A.6 of the standard; Huffman tables are
//! single-length canonical codes (DC 12 symbols × 4 bits, AC 162 symbols × 8 bits). Edge blocks are
//! filled by repeating the last row/column. The output is a complete JFIF-less JPEG stream (SOI …
//! EOI); DICOM padding bytes are NOT ADDED (they are added when splitting with `jpeg::even`).

use super::jpeg::segment;

/// T.81 Figure A.6: zigzag order number → natural `v*8+u`.
pub const FIGURE_A6: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Asymmetric quantization table (zigzag order): the axes and frequencies have different steps.
pub fn quant() -> [u8; 64] {
    std::array::from_fn(|k| if k == 0 { 4 } else { 2 + (k * 7 % 23) as u8 })
}

/// Header variations (for out-of-scope/corrupt tests).
#[derive(Clone, Copy, Default)]
pub struct Variant {
    /// SOF marker; `0` → `0xC0`.
    pub sof: u8,
    /// 3 components in SOF (color); the scan is still single-component.
    pub color: bool,
    /// DRI segment (restart interval).
    pub restart: Option<u16>,
    /// The size in SOF is replaced by this value `(columns, rows)` (entropy follows the real size).
    pub header_size: Option<(u16, u16)>,
}

pub(crate) fn ac_symbols() -> Vec<u8> {
    let mut v = vec![0x00, 0xF0];
    for r in 0..16u8 {
        for s in 1..=10u8 {
            v.push(r << 4 | s);
        }
    }
    v
}

pub(crate) fn table(class: u8, len: usize, symbols: &[u8]) -> Vec<u8> {
    let mut b = vec![class << 4];
    let mut counts = [0u8; 16];
    counts[len - 1] = symbols.len() as u8;
    b.extend_from_slice(&counts);
    b.extend_from_slice(symbols);
    b
}

pub(crate) fn amp(v: i32) -> (u32, u32) {
    let s = 32 - v.unsigned_abs().leading_zeros();
    (
        s,
        (if v < 0 { v - 1 } else { v }) as u32 & ((1u32 << s) - 1),
    )
}

pub(crate) struct Bits {
    pub(crate) out: Vec<u8>,
    acc: u32,
    n: u32,
    ac: Vec<u8>,
}

impl Bits {
    pub(crate) fn new() -> Self {
        Self {
            out: Vec::new(),
            acc: 0,
            n: 0,
            ac: ac_symbols(),
        }
    }
    pub(crate) fn put(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            self.acc = self.acc << 1 | (v >> i & 1);
            self.n += 1;
            if self.n == 8 {
                let b = self.acc as u8;
                self.out.push(b);
                if b == 0xFF {
                    self.out.push(0);
                }
                self.acc = 0;
                self.n = 0;
            }
        }
    }
    pub(crate) fn rs(&mut self, rs: u8) {
        let i = self.ac.iter().position(|&x| x == rs).unwrap();
        self.put(i as u32, 8);
    }
    pub(crate) fn flush(&mut self) {
        while self.n != 0 {
            self.put(1, 1);
        }
    }
}

/// Forward DCT + quantization: quantized coefficients in zigzag order.
fn fdct(block: &[f64; 64], q: &[u8; 64]) -> [i32; 64] {
    let c = |w: usize| {
        if w == 0 {
            std::f64::consts::FRAC_1_SQRT_2
        } else {
            1.0
        }
    };
    let mut out = [0i32; 64];
    for (k, &natural) in FIGURE_A6.iter().enumerate() {
        let (v, u) = (natural / 8, natural % 8);
        let mut sum = 0.0;
        for y in 0..8 {
            for x in 0..8 {
                sum += block[y * 8 + x]
                    * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos()
                    * ((2 * y + 1) as f64 * v as f64 * std::f64::consts::PI / 16.0).cos();
            }
        }
        let s = 0.25 * c(u) * c(v) * sum;
        out[k] = (s / f64::from(q[k])).round() as i32;
    }
    out
}

/// `gray`: 8-bit samples of `columns × rows`, in row order.
pub fn encode(gray: &[u8], columns: u16, rows: u16, q: &[u8; 64]) -> Vec<u8> {
    encode_variant(gray, columns, rows, q, Variant::default())
}

pub fn encode_variant(gray: &[u8], columns: u16, rows: u16, q: &[u8; 64], v: Variant) -> Vec<u8> {
    let (w, h) = (usize::from(columns), usize::from(rows));
    assert_eq!(gray.len(), w * h);
    let mut bits = Bits::new();
    let mut pred = 0;
    for by in 0..h.div_ceil(8) {
        for bx in 0..w.div_ceil(8) {
            let block: [f64; 64] = std::array::from_fn(|i| {
                let x = (bx * 8 + i % 8).min(w - 1);
                let y = (by * 8 + i / 8).min(h - 1);
                f64::from(gray[y * w + x]) - 128.0
            });
            let zz = fdct(&block, q);
            let (s, b) = amp(zz[0] - pred);
            pred = zz[0];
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
    }
    bits.flush();
    let mut out = vec![0xFF, 0xD8];
    out.extend(segment(0xDB, &[[0u8].as_slice(), q].concat()));
    let (hx, hy) = v.header_size.unwrap_or((columns, rows));
    let mut sof = vec![8];
    sof.extend_from_slice(&hy.to_be_bytes());
    sof.extend_from_slice(&hx.to_be_bytes());
    if v.color {
        sof.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    } else {
        sof.extend_from_slice(&[1, 1, 0x11, 0]);
    }
    out.extend(segment(if v.sof == 0 { 0xC0 } else { v.sof }, &sof));
    let dc: Vec<u8> = (0..=11).collect();
    out.extend(segment(
        0xC4,
        &[table(0, 4, &dc), table(1, 8, &ac_symbols())].concat(),
    ));
    if let Some(r) = v.restart {
        out.extend(segment(0xDD, &r.to_be_bytes()));
    }
    out.extend(segment(0xDA, &[1, 1, 0, 0, 63, 0]));
    out.extend(bits.out);
    out.extend([0xFF, 0xD9]);
    out
}

/// Independent f64 reference: expected pixels of the same stream (inverse DCT as a direct double
/// sum, +128, rounding, clipping). Samples very close to a half value are `None` (an f32 decoder
/// may round either way).
pub fn reference(gray: &[u8], columns: u16, rows: u16, q: &[u8; 64]) -> Vec<Option<u8>> {
    let (w, h) = (usize::from(columns), usize::from(rows));
    let c = |w: usize| {
        if w == 0 {
            std::f64::consts::FRAC_1_SQRT_2
        } else {
            1.0
        }
    };
    let mut out = vec![None; w * h];
    for by in 0..h.div_ceil(8) {
        for bx in 0..w.div_ceil(8) {
            let block: [f64; 64] = std::array::from_fn(|i| {
                let x = (bx * 8 + i % 8).min(w - 1);
                let y = (by * 8 + i / 8).min(h - 1);
                f64::from(gray[y * w + x]) - 128.0
            });
            let zz = fdct(&block, q);
            let mut s = [0f64; 64];
            for k in 0..64 {
                s[FIGURE_A6[k]] = f64::from(zz[k]) * f64::from(q[k]);
            }
            for y in 0..8 {
                for x in 0..8 {
                    if bx * 8 + x >= w || by * 8 + y >= h {
                        continue;
                    }
                    let mut sum = 0.0;
                    for v in 0..8 {
                        for u in 0..8 {
                            sum += c(u)
                                * c(v)
                                * s[v * 8 + u]
                                * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0)
                                    .cos()
                                * ((2 * y + 1) as f64 * v as f64 * std::f64::consts::PI / 16.0)
                                    .cos();
                        }
                    }
                    let r = sum / 4.0 + 128.0;
                    let near_half = (r - r.floor() - 0.5).abs() < 1e-3;
                    out[(by * 8 + y) * w + bx * 8 + x] =
                        (!near_half).then(|| r.round().clamp(0.0, 255.0) as u8);
                }
            }
        }
    }
    out
}
