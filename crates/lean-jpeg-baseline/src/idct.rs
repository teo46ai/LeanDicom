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

pub(crate) struct Basis([[f32; 8]; 8]);

impl Basis {
    pub(crate) fn new() -> Self {
        let mut m = [[0f32; 8]; 8];
        for (x, row) in m.iter_mut().enumerate() {
            for (u, value) in row.iter_mut().enumerate() {
                let c = if u == 0 {
                    std::f64::consts::FRAC_1_SQRT_2
                } else {
                    1.0
                };
                let angle = ((2 * x + 1) * u) as f64 * std::f64::consts::PI / 16.0;
                *value = (c / 2.0 * angle.cos()) as f32;
            }
        }
        Self(m)
    }
}

fn level(a: f32) -> u8 {
    (a + 128.0).round().clamp(0.0, 255.0) as u8
}

/// General path. All-zero rows are skipped: their intermediate values are exactly 0 (same result).
pub(crate) fn block(b: &Basis, s: &[f32; 64], out: &mut [u8; 64]) {
    let mut t = [0f32; 64];
    for v in 0..8 {
        let row = &s[v * 8..v * 8 + 8];
        if row.iter().all(|&a| a == 0.0) {
            continue;
        }
        for x in 0..8 {
            let mut acc = 0f32;
            for u in 0..8 {
                acc += b.0[x][u] * row[u];
            }
            t[v * 8 + x] = acc;
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let mut acc = 0f32;
            for v in 0..8 {
                acc += b.0[y][v] * t[v * 8 + x];
            }
            out[y * 8 + x] = level(acc);
        }
    }
}

/// DC-only: same operation order as the general path. `m[x][0]` is the same for every `x` (`cos 0 =
/// 1`); in the general path the terms `0 + m·S` and the added `m·0` do not change the value.
/// Equality is also checked by a test.
pub(crate) fn dc_only(b: &Basis, s00: f32) -> u8 {
    let m = b.0[0][0];
    level(m * (m * s00))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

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
