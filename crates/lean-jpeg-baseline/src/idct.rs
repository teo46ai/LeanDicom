//! 8×8 inverse DCT, derived from the definition in T.81 A.3.3 (a third-party source; no table or
//! constant was copied):
//!
//! `s(y,x) = 1/4 · Σ_u Σ_v C(u) C(v) S(v,u) cos((2x+1)uπ/16) cos((2y+1)vπ/16)`, `C(0) = 1/√2`,
//! others 1. `S(v,u)`: `v` is the vertical frequency, `u` the horizontal frequency (natural order
//! `v*8+u`).
//!
//! Separable in two passes: first each row with `m[x][u] = C(u)/2 · cos((2x+1)uπ/16)` (`t(v,x) =
//! Σ_u m[x][u] S(v,u)`), then each column (`s(y,x) = Σ_v m[y][v] t(v,x)`). The `1/4` normalization
//! is split into two `1/2` factors. Order: f32 sum → `+128` level shift → rounding (half away from
//! zero, `f32::round`) → clamp to `0..=255`. The coefficient table is generated at run time with
//! `f64::cos`.

use crate::ZIGZAG;

/// `waves[u][x] = C(u)/2 · cos((2x+1)uπ/16)`.
pub(crate) struct Basis {
    waves: [[f32; 8]; 8],
}

impl Basis {
    pub(crate) fn new() -> Self {
        let mut waves = [[0f32; 8]; 8];
        for (u, row) in waves.iter_mut().enumerate() {
            for (x, value) in row.iter_mut().enumerate() {
                let c = if u == 0 {
                    std::f64::consts::FRAC_1_SQRT_2
                } else {
                    1.0
                };
                let angle = ((2 * x + 1) * u) as f64 * std::f64::consts::PI / 16.0;
                *value = (c / 2.0 * angle.cos()) as f32;
            }
        }
        Self { waves }
    }
}

/// `(a + 128).round()`, half away from zero, clamped to `0..=255`. Written without `f32::round`,
/// which is a library call on the baseline x86-64: below 0 every result is 0, and above it the
/// difference to the integer part is exact, so comparing it with 1/2 is the same rounding.
#[inline(always)]
fn level(a: f32) -> u8 {
    let v = (a + 128.0).clamp(0.0, 255.0);
    let whole = v as i32;
    (whole + i32::from(v - whole as f32 >= 0.5)) as u8
}

/// Inverse quantization and transform of one block of coefficients in the order of the stream.
/// Everything after the last coefficient that is not 0 is left alone.
pub(crate) fn samples(b: &Basis, coef: &[i32; 64], quant: &[u16; 64]) -> [u8; 64] {
    let last = coef.iter().rposition(|&c| c != 0).unwrap_or(0);
    if last == 0 {
        return [dc_only(b, (coef[0] * i32::from(quant[0])) as f32); 64];
    }
    let mut s = [0f32; 64];
    for ((&at, &c), &q) in ZIGZAG.iter().zip(&coef[..=last]).zip(quant) {
        s[usize::from(at)] = (c * i32::from(q)) as f32;
    }
    let mut px = [0u8; 64];
    block(b, &s, &mut px);
    px
}

/// General path. All-zero rows and the zeros at the end of a row are skipped: they add
/// exactly 0 (same result).
/// The outer loop of each pass runs over the frequency, so that the eight sums of a row grow side by
/// side; every single sum still adds its terms in the order of the formula, bit for bit.
pub(crate) fn block(b: &Basis, s: &[f32; 64], out: &mut [u8; 64]) {
    let mut t = [[0f32; 8]; 8];
    let mut last = 0;
    for (v, (row, t)) in s.as_chunks::<8>().0.iter().zip(&mut t).enumerate() {
        let Some(high) = row.iter().rposition(|&a| a != 0.0) else {
            continue;
        };
        let mut acc = [0f32; 8];
        for (wave, &a) in b.waves.iter().zip(&row[..=high]) {
            for (acc, &m) in acc.iter_mut().zip(wave) {
                *acc += m * a;
            }
        }
        *t = acc;
        last = v;
    }
    for (y, out) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let mut acc = [0f32; 8];
        for (wave, t) in b.waves.iter().zip(&t[..=last]) {
            for (acc, &t) in acc.iter_mut().zip(t) {
                *acc += wave[y] * t;
            }
        }
        for (out, &a) in out.iter_mut().zip(&acc) {
            *out = level(a);
        }
    }
}

/// DC-only: same operation order as the general path. `m[x][0]` is the same for every `x` (`cos 0 =
/// 1`); in the general path the terms `0 + m·S` and the added `m·0` do not change the value.
/// Equality is also checked by a test.
pub(crate) fn dc_only(b: &Basis, s00: f32) -> u8 {
    let m = b.waves[0][0];
    level(m * (m * s00))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The formula term by term, sample by sample, in f32: the fast path must give the same bytes.
    fn plain(b: &Basis, s: &[f32; 64]) -> [u8; 64] {
        let m = &b.waves;
        let mut t = [0f32; 64];
        for (i, t) in t.iter_mut().enumerate() {
            let (v, x) = (i / 8, i % 8);
            *t = (0..8).fold(0.0, |acc, u| acc + m[u][x] * s[v * 8 + u]);
        }
        std::array::from_fn(|i| {
            let (y, x) = (i / 8, i % 8);
            let sum = (0..8).fold(0f32, |acc, v| acc + m[v][y] * t[v * 8 + x]);
            (sum + 128.0).round().clamp(0.0, 255.0) as u8
        })
    }

    #[test]
    fn the_side_by_side_sums_give_the_bytes_of_the_plain_ones() {
        let b = Basis::new();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut middle = 0;
        for round in 0..40_000u32 {
            let mut s = [0f32; 64];
            for _ in 0..1 + round % 24 {
                let r = next();
                let most = [40, 400, 2048, 65_535][(r >> 40) as usize % 4];
                s[r as usize % 64] = ((r >> 8) % (2 * most + 1)) as f32 - most as f32;
            }
            let mut out = [0u8; 64];
            block(&b, &s, &mut out);
            assert_eq!(out, plain(&b, &s));
            middle += out.iter().filter(|&&v| v > 0 && v < 255).count();
        }
        assert!(middle > 100_000, "{middle}");
    }

    #[test]
    fn rounding_is_that_of_the_library() {
        let same = |a: f32| {
            let want = (a + 128.0).round().clamp(0.0, 255.0) as u8;
            assert_eq!(level(a), want, "{a}");
        };
        for half in -10..530 {
            let mid = half as f32 / 2.0 - 128.0;
            (-40..=40).for_each(|d| same(f32::from_bits(mid.to_bits().wrapping_add_signed(d))));
        }
        [
            0.0,
            -0.0,
            1e9,
            -1e9,
            -128.5,
            -127.500_01,
            f32::MAX,
            f32::MIN,
        ]
        .into_iter()
        .for_each(same);
    }

    /// Independent direct double sum, f64 (test only).
    pub(crate) fn reference(s: &[f64; 64]) -> [f64; 64] {
        let c = |k: usize| {
            if k == 0 {
                std::f64::consts::FRAC_1_SQRT_2
            } else {
                1.0
            }
        };
        let mut out = [0f64; 64];
        for y in 0..8 {
            for x in 0..8 {
                let mut sum = 0.0;
                for v in 0..8 {
                    for u in 0..8 {
                        sum += c(u)
                            * c(v)
                            * s[v * 8 + u]
                            * (((2 * x + 1) * u) as f64 * std::f64::consts::PI / 16.0).cos()
                            * (((2 * y + 1) * v) as f64 * std::f64::consts::PI / 16.0).cos();
                    }
                }
                out[y * 8 + x] = sum / 4.0 + 128.0;
            }
        }
        out
    }

    fn run(s: &[f64; 64]) -> [u8; 64] {
        let mut f = [0f32; 64];
        for (a, b) in f.iter_mut().zip(s) {
            *a = *b as f32;
        }
        let mut out = [0u8; 64];
        block(&Basis::new(), &f, &mut out);
        out
    }

    /// If the reference is not very close to a rounding point (f32 error), it must give the same
    /// integer.
    fn assert_close(s: &[f64; 64]) {
        let got = run(s);
        for (i, r) in reference(s).iter().enumerate() {
            let want = r.round().clamp(0.0, 255.0);
            let margin = (r - r.floor() - 0.5).abs();
            if margin > 1e-3 || *r < -0.5 || *r > 255.5 {
                assert_eq!(f64::from(got[i]), want, "position {i}, reference {r}");
            } else {
                assert!((f64::from(got[i]) - r).abs() <= 0.5 + 1e-3, "position {i}");
            }
        }
    }

    #[test]
    fn dc_constant_block_and_fast_path_are_identical() {
        let b = Basis::new();
        // Dense and sparse examples within the reachable DC range (±2047 × Q ≤ 255).
        let mut values: Vec<i32> = (-5000..=5000).collect();
        values.extend((-522_240..=522_240).step_by(97));
        for v in values {
            let mut s = [0f32; 64];
            s[0] = v as f32;
            let mut general = [0u8; 64];
            block(&b, &s, &mut general);
            assert!(
                general.iter().all(|&g| g == general[0]),
                "{v}: constant block"
            );
            assert_eq!(general[0], dc_only(&b, v as f32), "{v}");
        }
        // DC definition: s = S00/8 + 128.
        let mut s = [0f64; 64];
        s[0] = -96.0;
        assert_eq!(run(&s), [116; 64]); // 128 − 96/8
        s[0] = 8.0 * 200.0;
        assert_eq!(run(&s), [255; 64]); // 128 + 200 → clamped
    }

    #[test]
    fn single_horizontal_and_vertical_ac_follow_the_axis() {
        let mut h = [0f64; 64];
        h[1] = 80.0; // S(0,1): horizontal frequency
        let out = run(&h);
        assert!(
            (0..8).all(|y| out[y * 8..y * 8 + 8] == out[..8]),
            "rows are the same"
        );
        assert!(out[0] > out[7], "decreases from left to right");
        assert_close(&h);
        let mut v = [0f64; 64];
        v[8] = 80.0; // S(1,0): vertical frequency
        let out = run(&v);
        assert!(
            (0..8).all(|x| (0..8).all(|y| out[y * 8 + x] == out[y * 8])),
            "columns are the same"
        );
        assert!(out[0] > out[56], "decreases from top to bottom");
        assert_close(&v);
    }

    #[test]
    fn negative_fractions_and_clipping_match_the_reference() {
        let mut s = [0f64; 64];
        for (i, value) in s.iter_mut().enumerate() {
            *value = ((i as f64 * 37.0) % 61.0 - 30.0) * if i % 3 == 0 { -1.0 } else { 1.0 };
        }
        assert_close(&s);
        let mut bright = [0f64; 64];
        bright[0] = 2000.0;
        bright[9] = -300.0;
        assert_close(&bright);
        assert!(run(&bright).contains(&255));
        let mut dark = [0f64; 64];
        dark[0] = -2000.0;
        dark[2] = 250.0;
        assert_close(&dark);
        assert!(run(&dark).contains(&0));
    }
}
