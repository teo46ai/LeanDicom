//! Decoding of one scan (T.87 Annex A and F). Names follow the recommendation.

use crate::bits::Bits;
use crate::header::Interleave;
use crate::{Reject, Result};

/// Preset coding parameters; 0 stands for the default value (C.2.4.1.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Preset {
    pub maxval: i32,
    pub t1: i32,
    pub t2: i32,
    pub t3: i32,
    pub reset: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Coding {
    pub maxval: i32,
    pub near: i32,
    pub t: [i32; 3],
    pub reset: i32,
    pub range: i32,
    /// 2 × NEAR + 1.
    pub step: i32,
    pub qbpp: u32,
    pub limit: u32,
}

/// Smallest number of bits that hold 0 to `n` - 1.
fn bits_for(n: i32) -> u32 {
    32 - ((n - 1) as u32).leading_zeros()
}

impl Coding {
    pub fn new(precision: u8, near: u16, p: Preset) -> Result<Self> {
        let bad = Err(Reject::Corrupt("kodlama-parametreleri"));
        let top = (1i32 << precision) - 1;
        let near = i32::from(near);
        let maxval = if p.maxval == 0 { top } else { p.maxval };
        if maxval > top || near > (maxval / 2).min(255) {
            return bad;
        }
        let clamp = |v: i32, low: i32| if v > maxval || v < low { low } else { v };
        // Default thresholds, C.2.4.1.1.1.
        let base = if maxval >= 128 {
            let f = (maxval.min(4095) + 128) / 256;
            [
                f + 2 + 3 * near,
                4 * f + 3 + 5 * near,
                17 * f + 4 + 7 * near,
            ]
        } else {
            let f = 256 / (maxval + 1);
            [
                (3 / f + 3 * near).max(2),
                (7 / f + 5 * near).max(3),
                (21 / f + 7 * near).max(4),
            ]
        };
        let pick = |given: i32, default: i32, low: i32| {
            if given == 0 {
                Some(clamp(default, low))
            } else {
                (low..=maxval).contains(&given).then_some(given)
            }
        };
        let (Some(t1), reset) = (
            pick(p.t1, base[0], near + 1),
            if p.reset == 0 { 64 } else { p.reset },
        ) else {
            return bad;
        };
        let Some(t2) = pick(p.t2, base[1], t1) else {
            return bad;
        };
        let Some(t3) = pick(p.t3, base[2], t2) else {
            return bad;
        };
        if !(3..=maxval.max(255)).contains(&reset) {
            return bad;
        }
        let step = 2 * near + 1;
        let range = (maxval + 2 * near) / step + 1;
        let bpp = bits_for(maxval + 1).max(2);
        Ok(Self {
            maxval,
            near,
            t: [t1, t2, t3],
            reset,
            range,
            step,
            qbpp: bits_for(range),
            limit: 2 * (bpp + bpp.max(8)),
        })
    }

    #[inline]
    fn quantize(&self, d: i32) -> i32 {
        let m = d.abs();
        let q = if m <= self.near {
            return 0;
        } else if m < self.t[0] {
            1
        } else if m < self.t[1] {
            2
        } else if m < self.t[2] {
            3
        } else {
            4
        };
        if d < 0 { -q } else { q }
    }

    #[inline]
    fn rebuild(&self, predicted: i32, error: i32) -> i32 {
        let mut v = predicted + error * self.step;
        if v < -self.near {
            v += self.range * self.step;
        } else if v > self.maxval + self.near {
            v -= self.range * self.step;
        }
        v.clamp(0, self.maxval)
    }
}

/// Order of the run lengths, A.7.1.
const J: [u8; 32] = [
    0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 9, 10, 11, 12, 13,
    14, 15,
];

#[derive(Clone, Copy)]
struct Context {
    a: i32,
    b: i32,
    c: i32,
    n: i32,
}

#[derive(Clone, Copy)]
struct RunContext {
    a: i32,
    n: i32,
    nn: i32,
}

pub(crate) struct Target<'a> {
    pub out: &'a mut [u16],
    pub width: usize,
    pub height: usize,
    /// Components of the frame, the distance between two samples of one component.
    pub stride: usize,
    /// Component of the frame for each component of the scan.
    pub slots: &'a [usize],
}

struct State<'a> {
    p: &'a Coding,
    regular: [Context; 365],
    /// By run interruption type: the neighbors differ, the neighbors are alike.
    run: [RunContext; 2],
}

/// Golomb parameter: the smallest k with n × 2^k ≥ a.
#[inline]
fn golomb(n: i32, a: i32) -> u32 {
    let mut k = 0;
    while (i64::from(n) << k) < i64::from(a) {
        k += 1;
    }
    k
}

impl State<'_> {
    #[inline]
    fn golomb_value(&self, bits: &mut Bits, k: u32, limit: u32) -> Result<i32> {
        let escape = limit - self.p.qbpp - 1;
        let q = bits.zeros(escape)?;
        let v = if q < escape {
            (u64::from(q) << k) | u64::from(bits.take(k)?)
        } else {
            u64::from(bits.take(self.p.qbpp)?) + 1
        };
        // A mapped error is below 2 × RANGE; anything else is damage.
        if v > 2 * self.p.range as u64 {
            return Err(Reject::Corrupt("hata-degeri"));
        }
        Ok(v as i32)
    }

    /// Regular mode, A.4 to A.6. `q` is the signed context number, not normalized.
    #[inline]
    fn sample(&mut self, bits: &mut Bits, q: i32, ra: i32, rb: i32, rc: i32) -> Result<i32> {
        let p = self.p;
        let sign = if q < 0 { -1 } else { 1 };
        let cx = &self.regular[q.unsigned_abs() as usize];
        let guess = if rc >= ra.max(rb) {
            ra.min(rb)
        } else if rc <= ra.min(rb) {
            ra.max(rb)
        } else {
            ra + rb - rc
        };
        let px = (guess + sign * cx.c).clamp(0, p.maxval);
        let k = golomb(cx.n, cx.a);
        let m = self.golomb_value(bits, k, p.limit)?;
        let cx = &mut self.regular[q.unsigned_abs() as usize];
        let mut e = if m & 1 == 0 { m >> 1 } else { -((m + 1) >> 1) };
        if k == 0 && p.near == 0 && 2 * cx.b <= -cx.n {
            e = -(e + 1);
        }
        cx.b += e * p.step;
        cx.a += e.abs();
        if cx.n == p.reset {
            cx.a >>= 1;
            cx.b >>= 1;
            cx.n >>= 1;
        }
        cx.n += 1;
        if cx.b <= -cx.n {
            cx.b = (cx.b + cx.n).max(1 - cx.n);
            cx.c = (cx.c - 1).max(-128);
        } else if cx.b > 0 {
            cx.b = (cx.b - cx.n).min(0);
            cx.c = (cx.c + 1).min(127);
        }
        Ok(p.rebuild(px, sign * e))
    }

    /// The sample that ends a run, A.7.2. `alike`: type 1, predicted from `ra`.
    #[inline]
    fn interruption(
        &mut self,
        bits: &mut Bits,
        alike: bool,
        order: u32,
        ra: i32,
        rb: i32,
    ) -> Result<i32> {
        let p = self.p;
        let kind = i32::from(alike);
        let cx = self.run[usize::from(alike)];
        let k = golomb(cx.n, if alike { cx.a + (cx.n >> 1) } else { cx.a });
        let m = self.golomb_value(bits, k, p.limit - order - 1)?;
        let map = (m + kind) & 1;
        let size = (m + kind + map) / 2;
        let negative = (map == 1) == (k != 0 || 2 * cx.nn >= cx.n);
        let e = if negative { -size } else { size };
        let cx = &mut self.run[usize::from(alike)];
        if e < 0 {
            cx.nn += 1;
        }
        cx.a += (m + 1 - kind) >> 1;
        if cx.n == p.reset {
            cx.a >>= 1;
            cx.n >>= 1;
            cx.nn >>= 1;
        }
        cx.n += 1;
        let (px, sign) = if alike {
            (ra, 1)
        } else {
            (rb, if ra > rb { -1 } else { 1 })
        };
        Ok(p.rebuild(px, sign * e))
    }
}

/// Length of a run of at most `left` samples and whether another sample ends it, A.7.1.
#[inline]
fn run_length(bits: &mut Bits, index: &mut usize, left: usize) -> Result<(usize, bool)> {
    let mut n = 0;
    loop {
        let block = 1usize << J[*index];
        if bits.take(1)? == 1 {
            let whole = block <= left - n;
            n += block.min(left - n);
            if whole {
                *index = (*index + 1).min(31);
            }
            if n == left {
                return Ok((n, false));
            }
        } else {
            n += bits.take(u32::from(J[*index]))? as usize;
            if n >= left {
                return Err(Reject::Corrupt("dizi-uzunlugu"));
            }
            return Ok((n, true));
        }
    }
}

/// Two lines of one component with one more sample on each side: `[0]` is the left neighbor of the
/// first sample, `[width + 1]` the right neighbor of the last one.
struct Lines {
    prev: Vec<i32>,
    cur: Vec<i32>,
}

impl Lines {
    fn new(width: usize) -> Result<Self> {
        let make = || {
            let mut v = Vec::new();
            v.try_reserve_exact(width + 2).map_err(|_| Reject::Memory)?;
            v.resize(width + 2, 0);
            Ok(v)
        };
        Ok(Self {
            prev: make()?,
            cur: make()?,
        })
    }

    /// The line just decoded becomes the one above (A.2.1 says what lies beyond the edges).
    fn advance(&mut self, width: usize) {
        std::mem::swap(&mut self.prev, &mut self.cur);
        self.prev[width + 1] = self.prev[width];
        self.cur[0] = self.prev[1];
    }

    /// Ra, Rb, Rc, Rd of the sample `x` (1-based).
    #[inline]
    fn around(&self, x: usize) -> [i32; 4] {
        [
            self.cur[x - 1],
            self.prev[x],
            self.prev[x - 1],
            self.prev[x + 1],
        ]
    }
}

pub(crate) fn decode_scan(
    bits: &mut Bits,
    coding: &Coding,
    target: &mut Target<'_>,
    interleave: Interleave,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let a = ((coding.range + 32) / 64).max(2);
    let mut state = State {
        p: coding,
        regular: [Context {
            a,
            b: 0,
            c: 0,
            n: 1,
        }; 365],
        run: [RunContext { a, n: 1, nn: 0 }; 2],
    };
    let width = target.width;
    let mut lines = Vec::new();
    for _ in target.slots {
        lines.push(Lines::new(width)?);
    }
    let mut index = [0usize; 4];
    let row = width * target.stride;
    for y in 0..target.height {
        if y % 8 == 0 && cancelled() {
            return Err(Reject::Cancelled);
        }
        if interleave == Interleave::Sample {
            pixel_line(bits, &mut state, &mut lines, &mut index[0], width)?;
        } else {
            for (l, i) in lines.iter_mut().zip(&mut index) {
                line(bits, &mut state, l, i, width)?;
            }
        }
        let out = &mut target.out[y * row..][..row];
        for (l, slot) in lines.iter_mut().zip(target.slots) {
            for (v, px) in l.cur[1..=width]
                .iter()
                .zip(out[*slot..].iter_mut().step_by(target.stride))
            {
                *px = *v as u16;
            }
            l.advance(width);
        }
    }
    Ok(())
}

#[inline]
fn context(p: &Coding, [ra, rb, rc, rd]: [i32; 4]) -> i32 {
    81 * p.quantize(rd - rb) + 9 * p.quantize(rb - rc) + p.quantize(rc - ra)
}

fn line(
    bits: &mut Bits,
    state: &mut State<'_>,
    l: &mut Lines,
    index: &mut usize,
    width: usize,
) -> Result<()> {
    let mut x = 1;
    while x <= width {
        let near = l.around(x);
        let [ra, rb, rc, _] = near;
        let q = context(state.p, near);
        if q != 0 {
            l.cur[x] = state.sample(bits, q, ra, rb, rc)?;
            x += 1;
            continue;
        }
        let (n, ended) = run_length(bits, index, width + 1 - x)?;
        l.cur[x..x + n].fill(ra);
        x += n;
        if ended {
            let rb = l.prev[x];
            let alike = (ra - rb).abs() <= state.p.near;
            let order = u32::from(J[*index]);
            l.cur[x] = state.interruption(bits, alike, order, ra, rb)?;
            *index = index.saturating_sub(1);
            x += 1;
        }
    }
    Ok(())
}

/// Sample interleave: a run holds for all components at once and ends for all of them.
fn pixel_line(
    bits: &mut Bits,
    state: &mut State<'_>,
    lines: &mut [Lines],
    index: &mut usize,
    width: usize,
) -> Result<()> {
    let mut x = 1;
    while x <= width {
        let mut q = [0; 4];
        for (q, l) in q.iter_mut().zip(lines.iter()) {
            *q = context(state.p, l.around(x));
        }
        if q != [0; 4] {
            for (q, l) in q.iter().zip(lines.iter_mut()) {
                let [ra, rb, rc, _] = l.around(x);
                l.cur[x] = state.sample(bits, *q, ra, rb, rc)?;
            }
            x += 1;
            continue;
        }
        let (n, ended) = run_length(bits, index, width + 1 - x)?;
        for l in lines.iter_mut() {
            let ra = l.cur[x - 1];
            l.cur[x..x + n].fill(ra);
        }
        x += n;
        if ended {
            let order = u32::from(J[*index]);
            for l in lines.iter_mut() {
                let (ra, rb) = (l.cur[x - 1], l.prev[x]);
                l.cur[x] = state.interruption(bits, false, order, ra, rb)?;
            }
            *index = index.saturating_sub(1);
            x += 1;
        }
    }
    Ok(())
}
