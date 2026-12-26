use lean_pixel::{Curve, window};

#[test]
fn cpp_parity() {
    let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/reference/lut.bin")).unwrap();
    assert_eq!(data.len(), 48 * 65536 * 2);
    let (pairs, rest) = data.as_chunks::<2>();
    assert!(rest.is_empty());
    let mut expected = pairs.iter();
    for curve in [Curve::Linear, Curve::LinearExact, Curve::Sigmoid] {
        for signed in [false, true] {
            for inverse in [false, true] {
                for (c, w) in [(40., 400.), (100., 1.), (-31.5, 127.25), (32768., 60000.)] {
                    let mut changed = 0;
                    let mut max_diff = 0;
                    for bits in 0..=u16::MAX {
                        let pair = expected.next().unwrap();
                        let want = u16::from_le_bytes([pair[0], pair[1]]);
                        let got = window(bits, signed, inverse, curve, c, w).unwrap();
                        let diff = got.abs_diff(want);
                        max_diff = max_diff.max(diff);
                        if diff != 0 {
                            changed += 1;
                        }
                        let limit = u16::from(curve == Curve::Sigmoid);
                        assert!(
                            diff <= limit,
                            "{curve:?} signed={signed} inverse={inverse} c={c} w={w} bits={bits} want={want} got={got}"
                        );
                    }
                    eprintln!(
                        "{curve:?} signed={signed} inverse={inverse} c={c} w={w} changed={changed} max_diff={max_diff}"
                    );
                }
            }
        }
    }
    assert!(expected.next().is_none());
}

#[test]
fn invalid_parameters() {
    use Curve::*;
    for curve in [Linear, LinearExact, Sigmoid] {
        for width in [0., -1., f64::NAN, f64::INFINITY] {
            assert_eq!(window(0, false, false, curve, 0., width), None);
        }
        assert_eq!(window(0, false, false, curve, f64::NAN, 1.), None);
    }
    assert_eq!(window(0, false, false, Linear, 0., 0.5), None);
}
