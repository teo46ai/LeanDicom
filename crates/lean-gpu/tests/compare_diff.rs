//! The verifier of the comparison tool catches a corrupted result.
#[path = "../examples/compare/diff.rs"]
mod diff;

use diff::diff;

#[test]
fn a_corrupted_result_is_reported_with_position_and_size() {
    let good: Vec<u8> = (0..24).collect();
    let d = diff(&good, &good, 4, 3, 2).unwrap();
    assert_eq!((d.wrong, d.max_abs, d.first), (0, 0, None));
    let mut bad = good.clone();
    bad[13] = bad[13].wrapping_add(1); // Upper byte of the 7th pixel.
    bad[22] ^= 4;
    let d = diff(&good, &bad, 4, 3, 2).unwrap();
    assert_eq!((d.wrong, d.max_abs), (2, 256));
    assert_eq!(d.first, Some((2, 1, 0x0D0C, 0x0E0C)));
}

#[test]
fn geometry_format_and_length_are_checked_before_pixels() {
    let a = [0u8; 12];
    assert!(diff(&a, &a, 4, 3, 1).is_ok());
    assert!(diff(&a, &a[..11], 4, 3, 1).is_err());
    assert!(diff(&a, &a, 3, 3, 1).is_err());
    assert!(diff(&a, &a, 2, 2, 3).is_err());
    assert!(diff(&[], &[], 0, 0, 1).is_err());
}
