//! Test helper: JPEG Lossless (SOF3, predictor 1–7) ENCODER. Written from the T.81 H.1 text,
//! independent of the product decoder and the `lean-jpeg-ll` code (H.1.2.1 Table H.1). The viewer's
//! synthetic demo and fixture folders also use it; it does not produce real data.
#![allow(dead_code)]

/// (symbol, code length), in canonical order.
pub type Table = Vec<(u8, u8)>;

/// 17 symbols, all 5 bits (no code made entirely of 1s).
pub fn flat() -> Table {
    (0..17).map(|s| (s, 5)).collect()
}

/// 1..14-bit codes and three 16-bit codes; no code made entirely of 1s.
pub fn skewed() -> Table {
    let mut v: Table = (0..14).map(|s| (s, s + 1)).collect();
    v.extend([(14, 16), (15, 16), (16, 16)]);
    v
}

fn codes_of(spec: &Table) -> [(u32, u8); 17] {
    let mut out = [(0, 0); 17];
    let (mut code, mut length) = (0u32, 1);
    for &(symbol, l) in spec {
        code <<= l - length;
        length = l;
        out[usize::from(symbol)] = (code, l);
        code += 1;
    }
    out
}

pub fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend((body.len() as u16 + 2).to_be_bytes());
    out.extend(body);
    out
}

pub fn dht_body(spec: &Table) -> Vec<u8> {
    let mut body = vec![0u8; 17];
    for &(_, l) in spec {
        body[usize::from(l)] += 1;
    }
    body.extend(spec.iter().map(|&(s, _)| s));
    body
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    buffer: u64,
    have: u32,
}

impl Writer {
    fn put(&mut self, value: u32, length: u32) {
        self.buffer = self.buffer << length | u64::from(value);
        self.have += length;
        while self.have >= 8 {
            self.have -= 8;
            let b = (self.buffer >> self.have) as u8;
            self.out.push(b);
            if b == 0xFF {
                self.out.push(0);
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.have > 0 {
            let n = 8 - self.have;
            self.put((1 << n) - 1, n);
        }
        self.out
    }
}

/// Prediction differences (mod 2^16, reduced to the range -32767..=32768).
pub fn differences(codes: &[u16], columns: usize, precision: u8) -> Vec<i32> {
    codes
        .iter()
        .enumerate()
        .map(|(i, &x)| {
            let prediction = match (i / columns, i % columns) {
                (0, 0) => 1u16 << (precision - 1),
                (_, 0) => codes[i - columns],
                _ => codes[i - 1],
            };
            let d = i32::from(x.wrapping_sub(prediction));
            if d > 32768 { d - 65536 } else { d }
        })
        .collect()
}

/// Table H.1 prediction (i64): first sample 2^(P-1), first row Ra, first column Rb, others by
/// predictor. Halving in 5/6 is `div_euclid(2)`: rounding toward negative infinity (T.81 arithmetic
/// shift), not toward zero.
pub fn differences_predicted(
    codes: &[u16],
    columns: usize,
    precision: u8,
    predictor: u8,
) -> Vec<i32> {
    let at = |k: usize| i64::from(codes[k]);
    (0..codes.len())
        .map(|i| {
            let p = match (i / columns, i % columns) {
                (0, 0) => 1i64 << (precision - 1),
                (0, _) => at(i - 1),
                (_, 0) => at(i - columns),
                _ => {
                    let (a, b, c) = (at(i - 1), at(i - columns), at(i - columns - 1));
                    match predictor {
                        1 => a,
                        2 => b,
                        3 => c,
                        4 => a + b - c,
                        5 => a + (b - c).div_euclid(2),
                        6 => b + (a - c).div_euclid(2),
                        7 => (a + b) / 2,
                        _ => panic!("predictor 1-7"),
                    }
                }
            };
            let d = (at(i) - p).rem_euclid(65536) as i32;
            if d > 32768 { d - 65536 } else { d }
        })
        .collect()
}

/// Full SOI..EOI stream from the given differences. Also used to produce out-of-range streams.
pub fn stream_from_differences(
    rows: u16,
    columns: u16,
    precision: u8,
    spec: &Table,
    diffs: &[i32],
) -> Vec<u8> {
    stream_with(rows, columns, precision, 1, spec, diffs)
}

/// SOS Ss = stream from the given differences with `predictor`.
pub fn stream_with(
    rows: u16,
    columns: u16,
    precision: u8,
    predictor: u8,
    spec: &Table,
    diffs: &[i32],
) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    let mut sof = vec![precision];
    sof.extend(rows.to_be_bytes());
    sof.extend(columns.to_be_bytes());
    sof.extend([1, 1, 0x11, 0]);
    out.extend(segment(0xC3, &sof));
    out.extend(segment(0xC4, &dht_body(spec)));
    out.extend(segment(0xDA, &[1, 1, 0, predictor, 0, 0]));
    let table = codes_of(spec);
    let mut w = Writer::default();
    for &d in diffs {
        let category = 32 - d.unsigned_abs().leading_zeros();
        let (code, length) = table[category as usize];
        w.put(code, length.into());
        if category > 0 && category < 16 {
            let low = if d < 0 { d - 1 } else { d } as u32 & ((1 << category) - 1);
            w.put(low, category);
        }
    }
    out.extend(w.finish());
    out.extend([0xFF, 0xD9]);
    out
}

/// `codes`: P-bit raw codes (two's complement in a signed image).
pub fn stream(codes: &[u16], rows: u16, columns: u16, precision: u8, spec: &Table) -> Vec<u8> {
    let diffs = differences(codes, usize::from(columns), precision);
    stream_from_differences(rows, columns, precision, spec, &diffs)
}

/// For `.57`: stream encoded with `predictor` (1–7).
pub fn stream_predicted(
    codes: &[u16],
    rows: u16,
    columns: u16,
    precision: u8,
    predictor: u8,
    spec: &Table,
) -> Vec<u8> {
    let diffs = differences_predicted(codes, usize::from(columns), precision, predictor);
    stream_with(rows, columns, precision, predictor, spec, &diffs)
}

/// Pads to even length with `00` (DICOM, padding after EOI).
pub fn even(mut v: Vec<u8>) -> Vec<u8> {
    if v.len() % 2 == 1 {
        v.push(0);
    }
    v
}

/// Splits into `n` even-length parts (if `n` is large, fewer parts).
pub fn split_even(v: &[u8], n: usize) -> Vec<Vec<u8>> {
    let v = even(v.to_vec());
    let step = (v.len() / n.max(1)) & !1;
    if step < 2 {
        return vec![v];
    }
    (0..n)
        .map(|i| v[i * step..if i + 1 == n { v.len() } else { (i + 1) * step }].to_vec())
        .collect()
}

/// `Item` header + data.
pub fn item(tag: u16, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFE, 0xFF];
    out.extend(tag.to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

/// Empty BOT + parts + sequence delimiter.
pub fn items(fragments: &[Vec<u8>]) -> Vec<u8> {
    let mut out = item(0xE000, &[]);
    for f in fragments {
        out.extend(item(0xE000, f));
    }
    out.extend([0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
    out
}
