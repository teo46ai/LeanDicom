//! .57 Process 14, predictors 1–7. The basic reference is the code sequence BEFORE compression. The
//! encoder is here, independent of the decoder, written from T.81 H.1.2.1 Table H.1: the prediction
//! is computed with i64, and the halving in 5/6 with `div_euclid(2)` (rounding toward −∞, a
//! different expression from the decoder's `>>` path). Hand-computed small examples show the
//! difference between arithmetic shift and division toward zero directly.

use lean_jpeg_ll::{
    Control, Engine, Error, Limits, Options, Params, Photometric, Pixels, Point, Syntax, decode,
    decode_into,
};

type Spec = Vec<(u8, u8)>;

fn flat() -> Spec {
    (0..17).map(|s| (s, 5)).collect()
}

fn skewed() -> Spec {
    let mut v: Spec = (0..14).map(|s| (s, s + 1)).collect();
    v.extend([(14, 16), (15, 16), (16, 16)]);
    v
}

fn engines() -> Vec<Options> {
    let mut v = vec![Options::SCALAR];
    for engine in [
        Engine::Table(8),
        Engine::Table(10),
        Engine::Table(12),
        Engine::Difference(10),
        Engine::Difference(12),
    ] {
        for wide_refill in [false, true] {
            v.push(Options {
                engine,
                wide_refill,
            });
        }
    }
    v
}

fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend((body.len() as u16 + 2).to_be_bytes());
    out.extend(body);
    out
}

/// Stream pieces; the tests break them to check the rejection classes.
struct Stream {
    precision: u8,
    rows: u16,
    columns: u16,
    predictor: u8,
    point_transform: u8,
    restart: u16,
}

impl Stream {
    fn new(rows: u16, columns: u16, precision: u8, predictor: u8) -> Self {
        Self {
            precision,
            rows,
            columns,
            predictor,
            point_transform: 0,
            restart: 0,
        }
    }

    fn header(&self, spec: &Spec) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        let mut sof = vec![self.precision];
        sof.extend(self.rows.to_be_bytes());
        sof.extend(self.columns.to_be_bytes());
        sof.extend([1, 1, 0x11, 0]);
        out.extend(segment(0xC3, &sof));
        let mut dht = vec![0u8; 17];
        for &(_, l) in spec {
            dht[usize::from(l)] += 1;
        }
        dht.extend(spec.iter().map(|&(s, _)| s));
        out.extend(segment(0xC4, &dht));
        if self.restart != 0 {
            out.extend(segment(0xDD, &self.restart.to_be_bytes()));
        }
        out.extend(segment(
            0xDA,
            &[1, 1, 0, self.predictor, 0, self.point_transform],
        ));
        out
    }

    fn encode(&self, spec: &Spec, diffs: &[i32]) -> Vec<u8> {
        let mut table = [(0u32, 0u8); 17];
        let (mut code, mut length) = (0u32, 1);
        for &(symbol, l) in spec {
            code <<= l - length;
            length = l;
            table[usize::from(symbol)] = (code, l);
            code += 1;
        }
        let (mut bytes, mut buffer, mut have) = (Vec::new(), 0u64, 0u32);
        let mut put = |value: u32, n: u32| {
            buffer = buffer << n | u64::from(value);
            have += n;
            while have >= 8 {
                have -= 8;
                let b = (buffer >> have) as u8;
                bytes.push(b);
                if b == 0xFF {
                    bytes.push(0);
                }
            }
        };
        let mut total = 0u32;
        for &d in diffs {
            let category = 32 - d.unsigned_abs().leading_zeros();
            let (c, l) = table[category as usize];
            put(c, l.into());
            total += u32::from(l);
            if category > 0 && category < 16 {
                put(
                    if d < 0 { d - 1 } else { d } as u32 & ((1 << category) - 1),
                    category,
                );
                total += category;
            }
        }
        // F.1.2.3: the last byte is padded with 1 bits.
        let n = (8 - total % 8) % 8;
        if n > 0 {
            put((1 << n) - 1, n);
        }
        let mut out = self.header(spec);
        out.extend(bytes);
        out.extend([0xFF, 0xD9]);
        out
    }
}

/// Table H.1, i64; the first row is Ra, the first column is Rb, the first sample is 2^(P-1)
/// (H.1.2.1).
fn prediction(codes: &[u16], columns: usize, precision: u8, predictor: u8, i: usize) -> i64 {
    let (y, x) = (i / columns, i % columns);
    let at = |k: usize| i64::from(codes[k]);
    match (y, x) {
        (0, 0) => 1 << (precision - 1),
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
                _ => unreachable!(),
            }
        }
    }
}

fn differences(codes: &[u16], columns: usize, precision: u8, predictor: u8) -> Vec<i32> {
    (0..codes.len())
        .map(|i| {
            let p = prediction(codes, columns, precision, predictor, i);
            let d = (i64::from(codes[i]) - p).rem_euclid(65536) as i32;
            if d > 32768 { d - 65536 } else { d }
        })
        .collect()
}

fn image(rows: usize, columns: usize, precision: u8, kind: u32) -> Vec<u16> {
    let top = (1u32 << precision) - 1;
    let mut seed =
        0x9E37_79B9_u32 ^ (rows as u32 * 131 + columns as u32 + u32::from(precision) + kind);
    (0..rows * columns)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let (x, y) = ((i % columns) as u32, (i / columns) as u32);
            (match kind {
                0 => seed & top,
                // Edges: 0 / peak / middle passes; Ra+Rb−Rc and (Ra+Rb) overflow the range.
                1 => {
                    [0, top, top, 0, (top >> 1) + 1, top >> 1, 1, top - 1][(x + 3 * y) as usize % 8]
                }
                2 => ((x * 7 + y * 3) & top) ^ ((y & 1) * top),
                _ => ((x + y) & 1) * top,
            }) as u16
        })
        .collect()
}

fn params(rows: usize, columns: usize, precision: u8, signed: bool, syntax: Syntax) -> Params {
    Params {
        syntax,
        rows: rows as u32,
        columns: columns as u32,
        samples_per_pixel: 1,
        photometric: Photometric::Monochrome2,
        bits_allocated: if precision <= 8 { 8 } else { 16 },
        bits_stored: precision.into(),
        high_bit: u16::from(precision) - 1,
        signed,
    }
}

/// Stored value, with i32 arithmetic (separate from the decoder's shift path).
fn expected(codes: &[u16], precision: u8, signed: bool) -> Pixels {
    let v = codes.iter().map(|&c| {
        let v = i32::from(c);
        if signed && v >= 1 << (precision - 1) {
            v - (1 << precision)
        } else {
            v
        }
    });
    match (precision <= 8, signed) {
        (true, false) => Pixels::U8(v.map(|x| x as u8).collect()),
        (true, true) => Pixels::I8(v.map(|x| x as i8).collect()),
        (false, false) => Pixels::U16(v.map(|x| x as u16).collect()),
        (false, true) => Pixels::I16(v.map(|x| x as i16).collect()),
    }
}

fn run(data: &[u8], p: &Params, options: Options) -> Result<Pixels, Error> {
    decode(
        data,
        p,
        &Limits::default(),
        options,
        &mut Control::default(),
    )
}

fn all(data: &[u8], p: &Params) -> Result<Pixels, Error> {
    let reference = run(data, p, Options::SCALAR);
    for options in engines() {
        assert_eq!(run(data, p, options), reference, "{options:?}");
    }
    reference
}

fn stream_of(codes: &[u16], rows: usize, columns: usize, precision: u8, predictor: u8) -> Vec<u8> {
    Stream::new(rows as u16, columns as u16, precision, predictor)
        .encode(&flat(), &differences(codes, columns, precision, predictor))
}

#[test]
fn hand_computed_halving_floors_negative_odd_differences() {
    let p57 = |rows, columns, precision| params(rows, columns, precision, false, Syntax::Process14);
    // Predictor 5, 2×2, P=8: for (1,1) Ra=50, Rb=17, Rc=20; (Rb−Rc)>>1 = −3>>1 = −2 (division
    // toward zero would give −1). Differences by hand: 20−128, 17−20, 50−20 (first column Rb),
    // 48−(50−2).
    let five = Stream::new(2, 2, 8, 5).encode(&flat(), &[-108, -3, 30, 0]);
    assert_eq!(
        all(&five, &p57(2, 2, 8)),
        Ok(Pixels::U8(vec![20, 17, 50, 48]))
    );
    // Predictor 6: Ra=17, Rb=40, Rc=20; (Ra−Rc)>>1 = −2 → 38.
    let six = Stream::new(2, 2, 8, 6).encode(&flat(), &[-108, 20, -3, 0]);
    assert_eq!(
        all(&six, &p57(2, 2, 8)),
        Ok(Pixels::U8(vec![20, 40, 17, 38]))
    );
    // Predictor 7, P=16: Ra+Rb = 131070 comes down to 65535 without overflow in 16 bits (a u16 sum
    // would give 32767).
    let seven = Stream::new(2, 2, 16, 7).encode(&flat(), &[32767, 0, 0, 0]);
    assert_eq!(all(&seven, &p57(2, 2, 16)), Ok(Pixels::U16(vec![65535; 4])));
    // Predictor 4, P=8: Ra+Rb−Rc = 0+0−255 = −255; mod 2^16 the sum with difference +255 returns to
    // 0.
    let codes = [255u16, 0, 0, 0];
    let four = stream_of(&codes, 2, 2, 8, 4);
    assert_eq!(
        differences(&codes, 2, 8, 4),
        vec![127, -255, -255, 255],
        "manual: 255−128, 0−255, 0−255, 0−(−255)"
    );
    assert_eq!(
        all(&four, &p57(2, 2, 8)),
        Ok(Pixels::U8(vec![255, 0, 0, 0]))
    );
    // Signed 12-bit, predictor 5: codes are two's complement; the prediction is in the CODE field
    // (0xFFF = 4095, not −1).
    let codes = [0x800u16, 0xFFF, 0x001, 0x7FF];
    let signed = stream_of(&codes, 2, 2, 12, 5);
    assert_eq!(
        all(&signed, &params(2, 2, 12, true, Syntax::Process14)),
        Ok(Pixels::I16(vec![-2048, -1, 1, 2047]))
    );
}

#[test]
fn every_predictor_depth_sign_shape_and_pattern_matches_the_source() {
    let shapes = [
        (1, 1),
        (1, 17),
        (17, 1),
        (2, 2),
        (7, 5),
        (6, 8),
        (3, 4099),
        (64, 64),
    ];
    let mut count = 0;
    for predictor in 1..=7u8 {
        for precision in [8u8, 9, 12, 13, 15, 16] {
            for (rows, columns) in shapes {
                for kind in 0..4 {
                    let codes = image(rows, columns, precision, kind);
                    let diffs = differences(&codes, columns, precision, predictor);
                    for spec in [flat(), skewed()] {
                        let data = Stream::new(rows as u16, columns as u16, precision, predictor)
                            .encode(&spec, &diffs);
                        for signed in [false, true] {
                            let p = params(rows, columns, precision, signed, Syntax::Process14);
                            // The large shape is run with only two engines (for time); the small
                            // ones with all of them.
                            let got = if columns > 1000 {
                                let r = run(&data, &p, Options::SCALAR);
                                assert_eq!(run(&data, &p, Options::default()), r);
                                r
                            } else {
                                all(&data, &p)
                            };
                            assert_eq!(
                                got,
                                Ok(expected(&codes, precision, signed)),
                                "k{predictor} P{precision} {rows}x{columns} pattern{kind} {signed}"
                            );
                            count += 1;
                        }
                    }
                }
            }
        }
    }
    println!("merge: {count}");
    assert_eq!(count, 7 * 6 * 8 * 4 * 2 * 2);
}

#[test]
fn large_predicted_images_cross_block_boundaries() {
    // 2048 and 8191 columns: 1 and 2 blocks within a row (`BLOCK` = 4096), Rb/Rc window at the
    // block boundary.
    for predictor in [2u8, 4, 5, 6, 7] {
        for (rows, columns, precision) in [(64usize, 2048usize, 12u8), (64, 8191, 16)] {
            let codes = image(rows, columns, precision, 0);
            let data = stream_of(&codes, rows, columns, precision, predictor);
            let p = params(rows, columns, precision, false, Syntax::Process14);
            for options in [Options::SCALAR, Options::default()] {
                assert!(run(&data, &p, options) == Ok(expected(&codes, precision, false)));
            }
        }
    }
}

#[test]
fn uid_and_sos_are_checked_together() {
    let codes = image(5, 6, 12, 0);
    let p70 = params(5, 6, 12, false, Syntax::Sv1);
    let p57 = params(5, 6, 12, false, Syntax::Process14);
    let want = Ok(expected(&codes, 12, false));
    // The predictor 1 stream gives the same image in both syntaxes.
    let one = stream_of(&codes, 5, 6, 12, 1);
    assert_eq!(all(&one, &p70), want);
    assert_eq!(all(&one, &p57), want);
    for predictor in 2..=7 {
        let data = stream_of(&codes, 5, 6, 12, predictor);
        assert_eq!(all(&data, &p70), Err(Error::Corrupt("70-predictor")));
        assert_eq!(all(&data, &p57), want);
    }
    let diffs = differences(&codes, 6, 12, 1);
    for predictor in [0u8, 8, 255] {
        let data = Stream::new(5, 6, 12, predictor).encode(&flat(), &diffs);
        assert_eq!(all(&data, &p57), Err(Error::Corrupt("predictor")));
        assert_eq!(all(&data, &p70), Err(Error::Corrupt("70-predictor")));
    }
}

#[test]
fn out_of_profile_and_corrupt_streams_get_their_own_class() {
    let codes = image(4, 5, 12, 0);
    let diffs = differences(&codes, 5, 12, 5);
    let p = params(4, 5, 12, false, Syntax::Process14);
    let unsupported = |s: Stream| all(&s.encode(&flat(), &diffs), &p);
    // Recognized but out of scope: restart, point transform, P < 8, P ≠ BitsStored.
    let mut s = Stream::new(4, 5, 12, 5);
    s.restart = 5;
    assert_eq!(unsupported(s), Err(Error::Unsupported("restart")));
    let mut s = Stream::new(4, 5, 12, 5);
    s.point_transform = 1;
    assert_eq!(unsupported(s), Err(Error::Unsupported("point-transform")));
    assert_eq!(
        unsupported(Stream::new(4, 5, 13, 5)),
        Err(Error::Unsupported("hassasiyet-bitsstored"))
    );
    let low = Stream::new(4, 5, 6, 5).encode(&flat(), &diffs);
    assert_eq!(
        all(&low, &params(4, 5, 8, false, Syntax::Process14)),
        Err(Error::Unsupported("hassasiyet-8-alti"))
    );
    // Corrupt: size conflict, empty and truncated entropy + EOI, range violation (prediction from
    // the row above).
    assert_eq!(
        unsupported(Stream::new(4, 6, 12, 5)),
        Err(Error::Corrupt("boyut-celiskisi"))
    );
    let empty = Stream::new(4, 5, 12, 5).encode(&flat(), &[]);
    assert!(matches!(all(&empty, &p), Err(Error::Corrupt(_))));
    let full = Stream::new(4, 5, 12, 5).encode(&flat(), &diffs);
    let entropy = Stream::new(4, 5, 12, 5).header(&flat()).len();
    for keep in entropy..full.len() - 2 {
        let mut cut = full[..keep].to_vec();
        cut.extend([0xFF, 0xD9]);
        assert!(matches!(all(&cut, &p), Err(Error::Corrupt(_))), "{keep}");
    }
    // Predictor 2, 12-bit: first row 4095, second row Rb=4095 + 1 = 4096 → out of range.
    let mut d = vec![2047];
    d.extend([0; 4]);
    d.extend([1, 0, 0, 0, 0]);
    d.extend([0; 10]);
    let over = Stream::new(4, 5, 12, 2).encode(&flat(), &d);
    assert_eq!(all(&over, &p), Err(Error::Corrupt("ornek-araligi")));
    // Predictor 6: first row 0, second row Rb=0 − 1 = 65535 after mod 2^16 → out of range in 12
    // bits.
    let mut d = vec![-2048];
    d.extend([0; 4]);
    d.extend([-1, 0, 0, 0, 0]);
    d.extend([0; 10]);
    let under = Stream::new(4, 5, 12, 6).encode(&flat(), &d);
    assert_eq!(all(&under, &p), Err(Error::Corrupt("ornek-araligi")));
}

#[test]
fn cancel_and_budget_leave_no_partial_image() {
    let (rows, columns) = (40usize, 8191usize);
    let codes = image(rows, columns, 16, 0);
    let data = stream_of(&codes, rows, columns, 16, 6);
    let p = params(rows, columns, 16, true, Syntax::Process14);
    let mut out: Vec<i16> = Vec::with_capacity(rows * columns);
    // Cancellation at every row and block checkpoint: output empty, then a full decode with the
    // same buffer.
    for stop in [Point::Row(0), Point::Row(1), Point::Row(39), Point::Block] {
        let flag = std::cell::Cell::new(false);
        let cancel = || flag.get();
        let mut hook = |point: Point| {
            if point == stop {
                flag.set(true);
            }
        };
        let mut control = Control {
            cancel: Some(&cancel),
            hook: Some(&mut hook),
        };
        let r = decode_into(
            &data,
            &p,
            &Limits::default(),
            Options::default(),
            &mut control,
            &mut out,
        );
        assert_eq!(r, Err(Error::Cancelled), "{stop:?}");
        assert!(out.is_empty());
    }
    decode_into(
        &data,
        &p,
        &Limits::default(),
        Options::default(),
        &mut Control::default(),
        &mut out,
    )
    .expect("full decode");
    assert_eq!(Pixels::I16(out.clone()), expected(&codes, 16, true));
    // Tight budget: pixel and compressed ceilings are checked before allocation.
    let narrow = Limits {
        max_pixels: (rows * columns - 1) as u64,
        ..Limits::default()
    };
    let r = decode_into(
        &data,
        &p,
        &narrow,
        Options::default(),
        &mut Control::default(),
        &mut out,
    );
    assert_eq!(r, Err(Error::Unsupported("boyut-tavani")));
    assert!(out.is_empty());
    let narrow = Limits {
        max_compressed: data.len() - 1,
        ..Limits::default()
    };
    let r = decode_into(
        &data,
        &p,
        &narrow,
        Options::default(),
        &mut Control::default(),
        &mut out,
    );
    assert_eq!(r, Err(Error::Unsupported("sikistirilmis-tavan")));
    assert!(out.is_empty());
}
