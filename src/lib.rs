#![forbid(unsafe_code)]
//! VOI window (windowing) core: the Rust counterpart of the C++ `WindowLut` behavior.
//!
//! The input is a 16-bit code after modality transform; slope/intercept is not applied here.

use std::fmt;

/// Window curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    Linear,
    LinearExact,
    Sigmoid,
}

/// Table size: one entry for each 16-bit code.
pub const LUT_LEN: usize = 1 << 16;

/// Lower bound of C++ `std::max(width, 1e-9)`.
const MIN_WIDTH: f64 = 1e-9;

/// Validated window parameters. Produced only by [`Window::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    signed: bool,
    inverse: bool,
    curve: Curve,
    center: f64,
    width: f64,
}

impl Window {
    /// `None` for invalid parameters: center and width must be finite; width must be >= 1 for
    /// `Linear` and > 0 for the others.
    pub fn new(signed: bool, inverse: bool, curve: Curve, center: f64, width: f64) -> Option<Self> {
        let width_ok = match curve {
            Curve::Linear => width >= 1.0,
            Curve::LinearExact | Curve::Sigmoid => width > 0.0,
        };
        (center.is_finite() && width.is_finite() && width_ok).then_some(Self {
            signed,
            inverse,
            curve,
            center,
            width,
        })
    }

    /// Output for a single code. No allocation.
    #[inline]
    pub fn value(&self, bits: u16) -> u16 {
        let x = if self.signed {
            f64::from(bits as i16)
        } else {
            f64::from(bits)
        };
        let (c, w) = (self.center, self.width);
        let y = match self.curve {
            Curve::Sigmoid => {
                let z = 4.0 * (x - c) / w.max(MIN_WIDTH);
                if z >= 0.0 {
                    1.0 / (1.0 + (-z).exp())
                } else {
                    // exp(z) <= 1: no overflow.
                    let e = z.exp();
                    e / (1.0 + e)
                }
            }
            Curve::LinearExact => (x - c) / w.max(MIN_WIDTH) + 0.5,
            Curve::Linear if w <= 1.0 => {
                if x > c - 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Curve::Linear => (x - (c - 0.5)) / (w - 1.0) + 0.5,
        };
        let y = y.clamp(0.0, 1.0);
        let y = if self.inverse { 1.0 - y } else { y };
        // C++ static_cast: truncation toward zero. No overflow since y is in [0,1].
        (y * 65535.0) as u16
    }

    /// Writes the 65,536-entry table into the caller's buffer. If the size is wrong, it writes
    /// nothing.
    pub fn build_table(&self, table: &mut [u16]) -> Result<(), SizeError> {
        if table.len() != LUT_LEN {
            return Err(SizeError::Table { got: table.len() });
        }
        for (code, slot) in (0..=u16::MAX).zip(table.iter_mut()) {
            *slot = self.value(code);
        }
        Ok(())
    }
}

/// One-shot operation: `None` for invalid parameters.
pub fn window(
    bits: u16,
    signed: bool,
    inverse: bool,
    curve: Curve,
    center: f64,
    width: f64,
) -> Option<u16> {
    Window::new(signed, inverse, curve, center, width).map(|w| w.value(bits))
}

/// f64 reference VOI function: `x` modality value (NOT rounded, NOT clamped), result in [0,1].
/// Inversion and quantization are NOT here. Valid parameters are the caller's responsibility (see
/// [`valid_window_params`]); the `1e-9` width lower bound for C++ compatibility is NOT applied: at
/// a very small positive width the result approaches the mathematical limit (the step) and produces
/// no NaN. DICOM PS3.3 C.11.2.1.2: LINEAR (including the w=1 threshold), LINEAR_EXACT, SIGMOID.
pub fn voi_unit(curve: Curve, x: f64, center: f64, width: f64) -> f64 {
    let y = match curve {
        Curve::Sigmoid => {
            let z = 4.0 * (x - center) / width;
            if z >= 0.0 {
                1.0 / (1.0 + (-z).exp())
            } else {
                let e = z.exp();
                e / (1.0 + e)
            }
        }
        Curve::LinearExact => (x - center) / width + 0.5,
        Curve::Linear if width <= 1.0 => {
            return if x > center - 0.5 { 1.0 } else { 0.0 };
        }
        Curve::Linear => (x - (center - 0.5)) / (width - 1.0) + 0.5,
    };
    y.clamp(0.0, 1.0)
}

/// Center and width finite; width >= 1 for `Linear`, > 0 for the others.
pub fn valid_window_params(curve: Curve, center: f64, width: f64) -> bool {
    let width_ok = match curve {
        Curve::Linear => width >= 1.0,
        Curve::LinearExact | Curve::Sigmoid => width > 0.0,
    };
    center.is_finite() && width.is_finite() && width_ok
}

/// Buffer size error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeError {
    /// The table must have exactly [`LUT_LEN`] elements.
    Table { got: usize },
    /// Source and destination slice lengths must be equal.
    Pixels { src: usize, dst: usize },
}

impl fmt::Display for SizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Table { got } => write!(f, "table must have {LUT_LEN} elements, {got} given"),
            Self::Pixels { src, dst } => {
                write!(f, "source ({src}) and destination ({dst}) lengths differ")
            }
        }
    }
}

impl std::error::Error for SizeError {}

/// Applies the table to a pixel slice. On a size error, it does not write to the destination.
pub fn apply_table(table: &[u16], src: &[u16], dst: &mut [u16]) -> Result<(), SizeError> {
    let table: &[u16; LUT_LEN] = table
        .try_into()
        .map_err(|_| SizeError::Table { got: table.len() })?;
    if src.len() != dst.len() {
        return Err(SizeError::Pixels {
            src: src.len(),
            dst: dst.len(),
        });
    }
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = table[usize::from(s)];
    }
    Ok(())
}

/// Applies the table to the pixels in place.
pub fn apply_table_in_place(table: &[u16], pixels: &mut [u16]) -> Result<(), SizeError> {
    let table: &[u16; LUT_LEN] = table
        .try_into()
        .map_err(|_| SizeError::Table { got: table.len() })?;
    for p in pixels {
        *p = table[usize::from(*p)];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(signed: bool, inverse: bool, curve: Curve, c: f64, width: f64) -> Window {
        Window::new(signed, inverse, curve, c, width).unwrap()
    }

    fn table(win: &Window) -> Vec<u16> {
        let mut t = vec![0; LUT_LEN];
        win.build_table(&mut t).unwrap();
        t
    }

    #[test]
    fn monotonic_and_inverse_for_every_curve() {
        for curve in [Curve::Linear, Curve::LinearExact, Curve::Sigmoid] {
            let win = w(false, false, curve, 32768.0, 60000.0);
            let t = table(&win);
            assert!(
                t.windows(2).all(|p| p[0] <= p[1]),
                "{curve:?} is not monotonic"
            );
            let inv = w(false, true, curve, 32768.0, 60000.0);
            for i in (0..LUT_LEN).step_by(17) {
                let sum = i32::from(t[i]) + i32::from(inv.value(i as u16));
                assert!((sum - 65535).abs() <= 1, "{curve:?} i={i}");
            }
        }
    }

    #[test]
    fn width_one_is_threshold() {
        let win = w(false, false, Curve::Linear, 100.0, 1.0);
        assert_eq!(win.value(99), 0);
        assert_eq!(win.value(100), 65535);
    }

    #[test]
    fn signed_negative_codes() {
        let win = w(true, false, Curve::Linear, -1.0, 2.0);
        assert!(win.value(65535) > 0);
        // x = -1 (signed) -> y = 1.0; under an unsigned reading, x = 65535 would also give 65535,
        // so also distinguish with -3: x=-3 -> y<0 -> 0.
        assert_eq!(win.value(65533), 0);
        let unsigned = w(false, false, Curve::Linear, -1.0, 2.0);
        assert_eq!(unsigned.value(65533), 65535);
    }

    #[test]
    fn midpoints_are_half_range() {
        for curve in [Curve::LinearExact, Curve::Sigmoid] {
            assert_eq!(w(false, false, curve, 100.0, 200.0).value(100), 32767);
        }
    }

    #[test]
    fn extreme_sigmoid_does_not_overflow() {
        let win = w(false, false, Curve::Sigmoid, 1e6, 1.0);
        assert_eq!(win.value(0), 0);
        let win = w(false, false, Curve::Sigmoid, -1e6, 1.0);
        assert_eq!(win.value(65535), 65535);
        let win = w(false, false, Curve::Sigmoid, 0.0, 1e-300);
        assert_eq!(win.value(0), 32767);
    }

    #[test]
    fn half_width_exact_and_sigmoid_valid() {
        for curve in [Curve::LinearExact, Curve::Sigmoid] {
            let win = Window::new(false, false, curve, 100.0, 0.5).expect("0.5 valid");
            assert_eq!(win.value(100), 32767);
            assert_eq!(win.value(0), 0);
            assert_eq!(win.value(200), 65535);
        }
        assert!(Window::new(false, false, Curve::Linear, 100.0, 0.5).is_none());
    }

    #[test]
    fn truncates_fraction() {
        // y = 0.5 -> 32767.5 -> 32767 (no rounding).
        assert_eq!(
            w(false, false, Curve::LinearExact, 5.0, 10.0).value(5),
            32767
        );
        // Inversion: 1 - 0.5 = 0.5 -> 32767.
        assert_eq!(
            w(false, true, Curve::LinearExact, 5.0, 10.0).value(5),
            32767
        );
    }

    #[test]
    fn table_matches_value_and_applies() {
        let win = w(true, true, Curve::Sigmoid, -31.5, 127.25);
        let t = table(&win);
        assert!((0..=u16::MAX).all(|b| t[usize::from(b)] == win.value(b)));
        let src = [0u16, 1, 32768, 65535];
        let mut dst = [0u16; 4];
        apply_table(&t, &src, &mut dst).unwrap();
        for (d, s) in dst.iter().zip(src) {
            assert_eq!(*d, win.value(s));
        }
        let mut px = src;
        apply_table_in_place(&t, &mut px).unwrap();
        assert_eq!(px, dst);
    }

    #[test]
    fn wrong_buffer_sizes_do_not_write() {
        let win = w(false, false, Curve::Linear, 40.0, 400.0);
        let mut short = vec![7u16; LUT_LEN - 1];
        assert_eq!(
            win.build_table(&mut short),
            Err(SizeError::Table { got: LUT_LEN - 1 })
        );
        assert!(short.iter().all(|&v| v == 7));
        let mut long = vec![7u16; LUT_LEN + 1];
        assert!(win.build_table(&mut long).is_err());
        assert!(long.iter().all(|&v| v == 7));

        let t = table(&win);
        let mut dst = [9u16; 2];
        assert_eq!(
            apply_table(&t, &[1, 2, 3], &mut dst),
            Err(SizeError::Pixels { src: 3, dst: 2 })
        );
        assert_eq!(dst, [9, 9]);
        assert!(apply_table(&t[..10], &[1], &mut dst[..1]).is_err());
        assert!(apply_table_in_place(&t[..10], &mut dst).is_err());
        assert_eq!(dst, [9, 9]);
    }

    #[test]
    fn non_finite_center_rejected() {
        for c in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(Window::new(false, false, Curve::Sigmoid, c, 1.0).is_none());
        }
    }
}
