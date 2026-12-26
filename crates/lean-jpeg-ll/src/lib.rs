//! Single-pass, bounded JPEG Lossless Process 14 decoder: SV1 (`1.2.840.10008.1.2.4.70`, predictor
//! 1 only) and `1.2.840.10008.1.2.4.57` (predictors 1–7). The transfer syntax (`Params::syntax`)
//! and the SOS predictor are checked together.
//!
//! Rules from ITU-T T.81: B.1.1 (marker, `FF` fill), B.2 (headers, DHT), Annex C (canonical
//! Huffman), F.1.2.3 (byte filling, fill with 1 bits), F.2.2 (DECODE/EXTEND), H.1.2 (first sample
//! `2^(P-1)`: the left one in the first row, and the first sample of each later row uses the sample
//! above; the difference is added mod 2^16; category 16 is 32768 and has no extra bit). H.1.2.1
//! Table H.1 (Ra left, Rb above, Rc above-left): 1 Ra, 2 Rb, 3 Rc, 4 Ra+Rb−Rc, 5 Ra+((Rb−Rc)>>1), 6
//! Rb+((Ra−Rc)>>1), 7 (Ra+Rb)/2. The prediction is computed in the P-bit CODE field with i32
//! intermediate values; `>>` is an arithmetic shift (for a negative odd difference it rounds toward
//! −∞; it is not division toward zero). The result is added to the difference mod 2^16. DICOM sign
//! extension is applied to the output only.
//!
//! Range: after the sum is taken mod 2^16, it must be less than `2^P`. The lossless encoder's input
//! is P bits and decoding gives it back exactly; an out-of-range value comes only from a corrupt
//! stream. For P = 16 every value is valid (overflow is normal).
//!
//! On error or cancellation no image is delivered: the output `Vec` is emptied. Content integrity
//! is NOT proven (the stream has no checksum).
#![forbid(unsafe_code)]

mod entropy;
mod header;

use entropy::{Bits, Canonical, Difference, Lookup, end};

/// Cancellation is checked at least once every this many samples, or at the start of a row.
pub const BLOCK: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Photometric {
    Monochrome1,
    Monochrome2,
    Other,
}

/// DICOM transfer syntax. The SOS predictor is checked against it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// `.70` Process 14 SV1: predictor 1 only; any other value conflicts with the UID
    /// (`Corrupt("70-predictor")`).
    Sv1,
    /// `.57` Process 14: predictor 1–7; 0 and 8+ are corrupt (`Corrupt("predictor")`).
    Process14,
}

/// DICOM Image Pixel values. If the JPEG header conflicts with them, it is not silently corrected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    pub syntax: Syntax,
    pub rows: u32,
    pub columns: u32,
    pub samples_per_pixel: u16,
    pub photometric: Photometric,
    pub bits_allocated: u16,
    pub bits_stored: u16,
    pub high_bit: u16,
    pub signed: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_side: u32,
    pub max_pixels: u64,
    pub max_compressed: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_side: 8192,
            max_pixels: 8192 * 8192,
            max_compressed: 256 << 20,
        }
    }
}

/// `Unsupported`: may be valid in the standard, but this profile does not accept it. `Corrupt`:
/// violates a rule. `Buffer`: the sample type requested by the caller does not match the DICOM
/// values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Corrupt(&'static str),
    Unsupported(&'static str),
    Cancelled,
    Buffer(&'static str),
    Memory,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupt(s) => write!(f, "bozuk:{s}"),
            Self::Unsupported(s) => write!(f, "desteklenmiyor:{s}"),
            Self::Buffer(s) => write!(f, "buffer:{s}"),
            Self::Cancelled => write!(f, "iptal"),
            Self::Memory => write!(f, "bellek"),
        }
    }
}

use Error::{Buffer, Cancelled, Corrupt, Memory, Unsupported};

/// Deterministic test checkpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Point {
    Start,
    Segment(usize),
    Row(u32),
    Block,
    Finish,
}

/// Cancellation is a shutdown signal (product: priority promotion and an abandon flag); it must be
/// lightweight.
#[derive(Default)]
pub struct Control<'a> {
    pub cancel: Option<&'a dyn Fn() -> bool>,
    /// Called before the flag check at every checkpoint.
    pub hook: Option<&'a mut dyn FnMut(Point)>,
}

impl Control<'_> {
    fn check(&mut self, point: Point) -> Result<(), Error> {
        if let Some(hook) = self.hook.as_mut() {
            hook(point);
        }
        match self.cancel {
            Some(cancelled) if cancelled() => Err(Cancelled),
            _ => Ok(()),
        }
    }
}

/// Huffman path. All of them must give the same pixels and the same rejection decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// Bit-by-bit procedure of T.81 F.2.2.3; a verifiable reference.
    Scalar,
    /// Prefix table of width `bits`; longer codes go through the safe fallback path.
    Table(u8),
    /// Table entry: if the code and the magnitude fit, gives the difference directly.
    Difference(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub engine: Engine,
    /// Take 4 bytes that contain no FF at once.
    pub wide_refill: bool,
}

impl Options {
    pub const SCALAR: Self = Self {
        engine: Engine::Scalar,
        wide_refill: false,
    };
}

impl Default for Options {
    fn default() -> Self {
        Self {
            engine: Engine::Difference(10),
            wide_refill: true,
        }
    }
}

mod sealed {
    pub trait Sealed {}
}

/// Stored value type: `u8`, `i8`, `u16`, `i16`.
pub trait Sample: Copy + Default + sealed::Sealed {
    const BITS: u16;
    const SIGNED: bool;
    /// `code`: raw P-bit code; `shift` = 16 - P (for sign extension).
    fn from_code(code: u16, shift: u32) -> Self;
    /// Raw bit pattern (not extended). In `from_code` output, `& (0xFFFF >> shift)` gives the code
    /// back.
    fn bits(self) -> u16;
}

macro_rules! sample {
    ($t:ty, $bits:expr, $signed:expr, $convert:expr, $raw:expr) => {
        impl sealed::Sealed for $t {}
        impl Sample for $t {
            const BITS: u16 = $bits;
            const SIGNED: bool = $signed;
            #[inline(always)]
            fn from_code(code: u16, shift: u32) -> Self {
                let convert: fn(u16, u32) -> $t = $convert;
                convert(code, shift)
            }
            #[inline(always)]
            fn bits(self) -> u16 {
                let raw: fn($t) -> u16 = $raw;
                raw(self)
            }
        }
    };
}

sample!(u8, 8, false, |c, _| c as u8, u16::from);
sample!(i8, 8, true, |c, s| (((c << s) as i16) >> s) as i8, |v| {
    u16::from(v as u8)
});
sample!(u16, 16, false, |c, _| c, |v| v);
sample!(i16, 16, true, |c, s| ((c << s) as i16) >> s, |v| v as u16);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pixels {
    U8(Vec<u8>),
    I8(Vec<i8>),
    U16(Vec<u16>),
    I16(Vec<i16>),
}

fn profile(p: &Params, limits: &Limits) -> Result<usize, Error> {
    if p.samples_per_pixel != 1 {
        return Err(Unsupported("bilesen"));
    }
    if p.photometric == Photometric::Other {
        return Err(Unsupported("fotometrik"));
    }
    if p.rows == 0 || p.columns == 0 {
        return Err(Corrupt("boyut"));
    }
    let pixels = u64::from(p.rows)
        .checked_mul(p.columns.into())
        .ok_or(Unsupported("boyut-tavani"))?;
    if p.rows > limits.max_side || p.columns > limits.max_side || pixels > limits.max_pixels {
        return Err(Unsupported("boyut-tavani"));
    }
    if !matches!(p.bits_allocated, 8 | 16) || !(8..=p.bits_allocated).contains(&p.bits_stored) {
        return Err(Unsupported("bit-duzeni"));
    }
    if p.high_bit.checked_add(1) != Some(p.bits_stored) {
        return Err(Unsupported("bit-duzeni"));
    }
    usize::try_from(pixels).map_err(|_| Unsupported("boyut-tavani"))
}

/// Decodes into `out`. On success `out.len() == rows × columns`; on every error and cancellation
/// `out` is empty. An `out` with enough capacity is not reallocated.
pub fn decode_into<S: Sample>(
    data: &[u8],
    params: &Params,
    limits: &Limits,
    options: Options,
    control: &mut Control<'_>,
    out: &mut Vec<S>,
) -> Result<(), Error> {
    out.clear();
    let done = run(data, params, limits, options, control, out);
    if done.is_err() {
        out.clear();
    }
    done
}

fn run<S: Sample>(
    data: &[u8],
    params: &Params,
    limits: &Limits,
    options: Options,
    control: &mut Control<'_>,
    out: &mut Vec<S>,
) -> Result<(), Error> {
    control.check(Point::Start)?;
    let pixels = profile(params, limits)?;
    if S::BITS != params.bits_allocated || S::SIGNED != params.signed {
        return Err(Buffer("ornek-turu"));
    }
    if data.len() > limits.max_compressed {
        return Err(Unsupported("sikistirilmis-tavan"));
    }
    let header = header::parse(data, params, control)?;
    out.try_reserve_exact(pixels).map_err(|_| Memory)?;
    let bits = Bits::new(data, header.entropy, options.wide_refill);
    let shape = Shape {
        rows: params.rows as usize,
        columns: params.columns as usize,
        precision: u32::from(params.bits_stored),
    };
    let p = header.predictor;
    match options.engine {
        Engine::Scalar => scan(&Canonical::new(&header.table), bits, shape, p, control, out),
        Engine::Table(8) => scan(
            &Lookup::<8, false>::new(&header.table)?,
            bits,
            shape,
            p,
            control,
            out,
        ),
        Engine::Table(10) => scan(
            &Lookup::<10, false>::new(&header.table)?,
            bits,
            shape,
            p,
            control,
            out,
        ),
        Engine::Table(12) => scan(
            &Lookup::<12, false>::new(&header.table)?,
            bits,
            shape,
            p,
            control,
            out,
        ),
        Engine::Difference(10) => scan(
            &Lookup::<10, true>::new(&header.table)?,
            bits,
            shape,
            p,
            control,
            out,
        ),
        Engine::Difference(12) => scan(
            &Lookup::<12, true>::new(&header.table)?,
            bits,
            shape,
            p,
            control,
            out,
        ),
        _ => Err(Buffer("motor")),
    }?;
    control.check(Point::Finish)
}

/// Allocates a new buffer of the type matching the DICOM values and decodes into it.
pub fn decode(
    data: &[u8],
    params: &Params,
    limits: &Limits,
    options: Options,
    control: &mut Control<'_>,
) -> Result<Pixels, Error> {
    macro_rules! into {
        ($variant:ident) => {{
            let mut out = Vec::new();
            decode_into(data, params, limits, options, control, &mut out)?;
            Ok(Pixels::$variant(out))
        }};
    }
    match (params.bits_allocated, params.signed) {
        (8, false) => into!(U8),
        (8, true) => into!(I8),
        (_, false) => into!(U16),
        (_, true) => into!(I16),
    }
}

#[derive(Clone, Copy)]
struct Shape {
    rows: usize,
    columns: usize,
    precision: u32,
}

/// Scan by predictor. Predictor 1 (`.70` fast path) is the same as the body of the earlier check;
/// 2–7 use separate paths. `predictor`: SOS Ss; the header was checked with `Params::syntax`
/// (1..=7).
fn scan<D: Difference, S: Sample>(
    huffman: &D,
    bits: Bits<'_>,
    shape: Shape,
    predictor: u8,
    control: &mut Control<'_>,
    out: &mut Vec<S>,
) -> Result<(), Error> {
    // Table H.1; `a`, `b`, `c` are P-bit codes (0..2^P); intermediate values do not overflow i32.
    match predictor {
        1 => left_only(huffman, bits, shape, control, out),
        2 => predicted(huffman, bits, shape, control, out, |_, b, _| b),
        3 => predicted(huffman, bits, shape, control, out, |_, _, c| c),
        4 => predicted(huffman, bits, shape, control, out, |a, b, c| a + b - c),
        5 => predicted(huffman, bits, shape, control, out, |a, b, c| {
            a + ((b - c) >> 1)
        }),
        6 => predicted(huffman, bits, shape, control, out, |a, b, c| {
            b + ((a - c) >> 1)
        }),
        7 => predicted(huffman, bits, shape, control, out, |a, b, _| (a + b) >> 1),
        _ => Err(Corrupt("predictor")),
    }
}

/// Predictor 1 needs only the first code from the previous rows; the output is not read back.
fn left_only<D: Difference, S: Sample>(
    huffman: &D,
    mut bits: Bits<'_>,
    shape: Shape,
    control: &mut Control<'_>,
    out: &mut Vec<S>,
) -> Result<(), Error> {
    let shift = 16 - shape.precision;
    let mut above = 1u16 << (shape.precision - 1);
    for row in 0..shape.rows {
        control.check(Point::Row(row as u32))?;
        // Capacity was reserved beforehand. Zeroing is done row by row so that a cancellation does
        // not wait for a large block.
        let start = out.len();
        out.resize(start + shape.columns, S::default());
        let line = out.get_mut(start..).unwrap_or_default();
        let Some((first, rest)) = line.split_first_mut() else {
            return Err(Corrupt("boyut"));
        };
        // In the first row `above` is 2^(P-1); in later rows, the first code of the row above.
        above = above.wrapping_add(huffman.difference(&mut bits)?);
        in_range(above.into(), shape.precision)?;
        *first = S::from_code(above, shift);
        let mut left = above;
        for (block, part) in rest.chunks_mut(BLOCK).enumerate() {
            if block > 0 {
                control.check(Point::Block)?;
            }
            let mut seen = 0u32;
            for sample in part {
                left = left.wrapping_add(huffman.difference(&mut bits)?);
                seen |= u32::from(left);
                *sample = S::from_code(left, shift);
            }
            in_range(seen, shape.precision)?;
        }
    }
    end(&mut bits)
}

/// Predictors 2–7. The first row is like predictor 1 (H.1.2.1); in later rows the first column uses
/// Rb and the others `predict(Ra, Rb, Rc)`. Rb and Rc are read back as CODES from the previous row,
/// which has passed the full range check (`bits & mask`; sign extension is undone). No extra buffer
/// is allocated; Ra is the local code.
fn predicted<D: Difference, S: Sample>(
    huffman: &D,
    mut bits: Bits<'_>,
    shape: Shape,
    control: &mut Control<'_>,
    out: &mut Vec<S>,
    predict: impl Fn(i32, i32, i32) -> i32,
) -> Result<(), Error> {
    let shift = 16 - shape.precision;
    let mask = u16::MAX >> shift;
    let code = |s: &S| i32::from(s.bits() & mask);
    for row in 0..shape.rows {
        control.check(Point::Row(row as u32))?;
        let start = out.len();
        out.resize(start + shape.columns, S::default());
        let (done, line) = out.split_at_mut(start);
        let Some((first, rest)) = line.split_first_mut() else {
            return Err(Corrupt("boyut"));
        };
        // Previous row (none in the first row).
        let above = match start.checked_sub(shape.columns) {
            Some(from) if row > 0 => done.get(from..).ok_or(Corrupt("boyut"))?,
            _ => &[],
        };
        let mut left = match above.first() {
            Some(b) => code(b) as u16,
            None => 1u16 << (shape.precision - 1),
        };
        left = left.wrapping_add(huffman.difference(&mut bits)?);
        in_range(left.into(), shape.precision)?;
        *first = S::from_code(left, shift);
        for (block, part) in rest.chunks_mut(BLOCK).enumerate() {
            if block > 0 {
                control.check(Point::Block)?;
            }
            let mut seen = 0u32;
            if above.is_empty() {
                for sample in part {
                    left = left.wrapping_add(huffman.difference(&mut bits)?);
                    seen |= u32::from(left);
                    *sample = S::from_code(left, shift);
                }
            } else {
                // Column `part[j]` is `block*BLOCK + j + 1`: Rc = above[column-1], Rb =
                // above[column].
                let from = block * BLOCK;
                let near = above
                    .get(from..from + part.len() + 1)
                    .ok_or(Corrupt("boyut"))?;
                for (sample, pair) in part.iter_mut().zip(near.windows(2)) {
                    let (c, b) = (code(&pair[0]), code(&pair[1]));
                    let p = predict(i32::from(left), b, c);
                    // Mod 2^16: the low 16 bits of the prediction (including negative and
                    // above-2^16 intermediate values).
                    left = (p as u16).wrapping_add(huffman.difference(&mut bits)?);
                    seen |= u32::from(left);
                    *sample = S::from_code(left, shift);
                }
            }
            in_range(seen, shape.precision)?;
        }
    }
    end(&mut bits)
}

#[inline(always)]
fn in_range(seen: u32, precision: u32) -> Result<(), Error> {
    if seen >> precision != 0 {
        return Err(Corrupt("ornek-araligi"));
    }
    Ok(())
}
