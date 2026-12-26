//! C++ reference comparison for the table path (build_table + apply_table).
use lean_pixel::{Curve, LUT_LEN, Window, apply_table};

#[test]
fn table_path_matches_cpp() {
    let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/reference/lut.bin")).unwrap();
    assert_eq!(data.len(), 48 * LUT_LEN * 2);
    let (pairs, rest) = data.as_chunks::<2>();
    assert!(rest.is_empty());
    let mut expected = pairs.iter();
    let mut table = vec![0u16; LUT_LEN];
    let codes: Vec<u16> = (0..=u16::MAX).collect();
    let mut out = vec![0u16; LUT_LEN];
    let (mut total, mut deviations) = (0usize, 0usize);
    for curve in [Curve::Linear, Curve::LinearExact, Curve::Sigmoid] {
        for signed in [false, true] {
            for inverse in [false, true] {
                for (c, w) in [(40., 400.), (100., 1.), (-31.5, 127.25), (32768., 60000.)] {
                    let win = Window::new(signed, inverse, curve, c, w).unwrap();
                    win.build_table(&mut table).unwrap();
                    apply_table(&table, &codes, &mut out).unwrap();
                    let limit = u16::from(curve == Curve::Sigmoid);
                    for (bits, &got) in out.iter().enumerate() {
                        let pair = expected.next().unwrap();
                        let want = u16::from_le_bytes([pair[0], pair[1]]);
                        total += 1;
                        deviations += usize::from(got != want);
                        assert!(
                            got.abs_diff(want) <= limit,
                            "{curve:?} signed={signed} inverse={inverse} c={c} w={w} bits={bits} want={want} got={got}"
                        );
                    }
                }
            }
        }
    }
    assert!(expected.next().is_none());
    eprintln!("table path: compared={total} deviations={deviations}");
}
