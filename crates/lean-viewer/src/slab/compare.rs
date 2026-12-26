//! Value comparison for the slab diagnostics: validity (which samples are blank) is judged apart
//! from the values.

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Diff {
    /// (got, want) lengths when they differ.
    pub size: Option<(usize, usize)>,
    /// Samples where exactly one side is blank (NaN).
    pub blank_mismatches: usize,
    /// Samples where either side is infinite.
    pub infinities: usize,
    /// First sample that is wrong: (x, y).
    pub first_bad: Option<(usize, usize)>,
    /// Largest difference between two finite samples.
    pub largest: f64,
}

impl Diff {
    pub fn matches(&self, tolerance: f64) -> bool {
        self.size.is_none()
            && self.blank_mismatches == 0
            && self.infinities == 0
            && self.largest < tolerance
    }
}

pub fn compare(got: &[f64], want: &[f64], width: usize, tolerance: f64) -> Diff {
    let mut diff = Diff::default();
    if got.len() != want.len() {
        diff.size = Some((got.len(), want.len()));
        return diff;
    }
    for (i, (a, b)) in got.iter().zip(want).enumerate() {
        let bad = if a.is_infinite() || b.is_infinite() {
            diff.infinities += 1;
            true
        } else if a.is_nan() || b.is_nan() {
            let mismatch = a.is_nan() != b.is_nan();
            diff.blank_mismatches += usize::from(mismatch);
            mismatch
        } else {
            let d = (a - b).abs();
            diff.largest = diff.largest.max(d);
            d >= tolerance
        };
        if bad && diff.first_bad.is_none() {
            let w = width.max(1);
            diff.first_bad = Some((i % w, i / w));
        }
    }
    diff
}

#[cfg(test)]
mod tests {
    use super::compare;

    const N: f64 = f64::NAN;
    const T: f64 = 1e-6;

    fn ok(got: &[f64], want: &[f64]) -> bool {
        compare(got, want, 2, T).matches(T)
    }

    #[test]
    fn equal_values_and_equal_blanks_match() {
        assert!(ok(&[1.0, N, 3.0, N], &[1.0, N, 3.0, N]));
        assert!(ok(&[N; 4], &[N; 4]));
    }

    #[test]
    fn a_blank_where_a_value_belongs_fails() {
        assert!(!ok(&[1.0, N, 3.0, 4.0], &[1.0, 2.0, 3.0, 4.0]));
        assert!(!ok(&[N; 4], &[1.0, 2.0, 3.0, 4.0]));
    }

    #[test]
    fn a_value_where_a_blank_belongs_fails() {
        assert!(!ok(&[1.0, 2.0, 3.0, 4.0], &[1.0, N, 3.0, 4.0]));
        assert!(!ok(&[0.0; 4], &[N; 4]));
    }

    #[test]
    fn infinities_always_fail() {
        for bad in [f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!ok(&[bad; 4], &[bad; 4]));
            assert!(!ok(&[bad, 2.0, 3.0, 4.0], &[1.0, 2.0, 3.0, 4.0]));
            assert!(!ok(&[1.0, 2.0, 3.0, 4.0], &[bad, 2.0, 3.0, 4.0]));
        }
    }

    #[test]
    fn one_wrong_pixel_is_located() {
        let d = compare(&[1.0, 2.0, 3.0, 4.5], &[1.0, 2.0, 3.0, 4.0], 2, T);
        assert!(!d.matches(T));
        assert_eq!((d.first_bad, d.largest), (Some((1, 1)), 0.5));
        let d = compare(&[1.0, N, 3.0, 4.0], &[1.0, 2.0, 3.0, 4.0], 2, T);
        assert_eq!((d.first_bad, d.blank_mismatches), (Some((1, 0)), 1));
        assert!(!compare(&[1.0], &[1.0, 2.0], 2, T).matches(T));
    }
}
