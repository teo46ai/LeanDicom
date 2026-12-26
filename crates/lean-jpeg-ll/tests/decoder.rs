//! The basic correctness reference is the sequence before compression. The encoder is here (T.81
//! H.1, predictor 1).

use lean_jpeg_ll::{
    Control, Engine, Error, Limits, Options, Params, Photometric, Pixels, Point, Syntax, decode,
    decode_into,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};

type Spec = Vec<(u8, u8)>;

fn flat() -> Spec {
    (0..17).map(|s| (s, 5)).collect()
}

/// 1–14-bit codes and three 16-bit ones: codes that exceed the table width; the all-ones code is
/// empty.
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

fn codes_of(spec: &Spec) -> [(u32, u8); 17] {
    let mut out = [(0, 0); 17];
    let (mut code, mut length) = (0u32, 1);
    for &(symbol, l) in spec {
        code <<= l - length;
        length = l;
        out[usize::from(symbol)] = (code, l);
        code += 1;
    }
    out
}

fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend((body.len() as u16 + 2).to_be_bytes());
    out.extend(body);
    out
}

fn dht(spec: &Spec) -> Vec<u8> {
    let mut body = vec![0u8; 17];
    for &(_, l) in spec {
        body[usize::from(l)] += 1;
    }
    body.extend(spec.iter().map(|&(s, _)| s));
    body
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    buffer: u64,
    have: u32,
}

impl Writer {
    fn put(&mut self, value: u32, length: u32) {
        self.buffer = self.buffer << length | u64::from(value);
        self.have += length;
        while self.have >= 8 {
            self.have -= 8;
            let b = (self.buffer >> self.have) as u8;
            self.out.push(b);
            if b == 0xFF {
                self.out.push(0);
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.have > 0 {
            let n = 8 - self.have;
            self.put((1 << n) - 1, n);
        }
        self.out
    }
}

#[derive(Clone)]
struct Image {
    rows: u32,
    columns: u32,
    precision: u8,
    codes: Vec<u16>,
}

/// Differences are given directly (-32767..=32768); also used to produce out-of-range streams.
fn from_differences(
    rows: u32,
    columns: u32,
    precision: u8,
    spec: &Spec,
    differences: &[i32],
) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    let mut sof = vec![precision];
    sof.extend((rows as u16).to_be_bytes());
    sof.extend((columns as u16).to_be_bytes());
    sof.extend([1, 1, 0x11, 0]);
    out.extend(segment(0xC3, &sof));
    out.extend(segment(0xC4, &dht(spec)));
    out.extend(segment(0xDA, &[1, 1, 0, 1, 0, 0]));
    let table = codes_of(spec);
    let mut w = Writer::default();
    for &d in differences {
        let category = 32 - d.unsigned_abs().leading_zeros();
        let (code, length) = table[category as usize];
        w.put(code, length.into());
        if category > 0 && category < 16 {
            w.put(
                if d < 0 { d - 1 } else { d } as u32 & ((1 << category) - 1),
                category,
            );
        }
    }
    out.extend(w.finish());
    out.extend([0xFF, 0xD9]);
    out
}

fn differences(image: &Image) -> Vec<i32> {
    let width = image.columns as usize;
    image
        .codes
        .iter()
        .enumerate()
        .map(|(i, &x)| {
            let prediction = match (i / width, i % width) {
                (0, 0) => 1 << (image.precision - 1),
                (_, 0) => image.codes[i - width],
                _ => image.codes[i - 1],
            };
            let d = i32::from(x.wrapping_sub(prediction));
            if d > 32768 { d - 65536 } else { d }
        })
        .collect()
}

fn stream(image: &Image, spec: &Spec) -> Vec<u8> {
    from_differences(
        image.rows,
        image.columns,
        image.precision,
        spec,
        &differences(image),
    )
}

fn image(rows: u32, columns: u32, precision: u8, kind: u32) -> Image {
    let top = (1u32 << precision) - 1;
    let mut seed = 0x2545_F491_u32 ^ (rows * 31 + columns + u32::from(precision) * 7 + kind);
    let codes = (0..rows * columns)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let (x, y) = (i % columns, i / columns);
            (match kind {
                0 => seed & top,
                // Large differences; transitions at 32767, 32768 and 65535 for 16 bits.
                1 => [0, top, 0, (top >> 1) + 1, 0, top >> 1, top, 1, top - 1][i as usize % 9],
                2 => top & 0x0A5A,
                3 => 0,
                4 => top,
                5 => (x + y) & top,
                _ => ((x + y) & 1) * top,
            }) as u16
        })
        .collect();
    Image {
        rows,
        columns,
        precision,
        codes,
    }
}

fn params(image: &Image, signed: bool) -> Params {
    Params {
        syntax: Syntax::Sv1,
        rows: image.rows,
        columns: image.columns,
        samples_per_pixel: 1,
        photometric: Photometric::Monochrome2,
        bits_allocated: if image.precision <= 8 { 8 } else { 16 },
        bits_stored: image.precision.into(),
        high_bit: u16::from(image.precision) - 1,
        signed,
    }
}

/// Stored value, with i32 arithmetic (separate from the decoder's shift path).
fn expected(image: &Image, signed: bool) -> Pixels {
    let value = |&c: &u16| {
        let v = i32::from(c);
        if signed && v >= 1 << (image.precision - 1) {
            v - (1 << image.precision)
        } else {
            v
        }
    };
    let v = image.codes.iter().map(value);
    match (image.precision <= 8, signed) {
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

/// All engines must reach the same decision.
fn all(data: &[u8], p: &Params) -> Result<Pixels, Error> {
    let reference = run(data, p, Options::SCALAR);
    for options in engines() {
        assert_eq!(run(data, p, options), reference, "{options:?}");
    }
    reference
}

#[test]
fn every_depth_shape_and_pattern_round_trips_on_every_engine() {
    let shapes = [
        (1, 1),
        (1, 17),
        (17, 1),
        (2, 2),
        (7, 5),
        (6, 8),
        (3, 511),
        (3, 512),
        (3, 513),
        (2, 4095),
        (2, 4097),
        (64, 64),
    ];
    let mut count = 0;
    for precision in 8..=16 {
        for (rows, columns) in shapes {
            for kind in 0..7 {
                let img = image(rows, columns, precision, kind);
                for spec in [flat(), skewed()] {
                    let mut data = stream(&img, &spec);
                    for signed in [false, true] {
                        assert_eq!(
                            all(&data, &params(&img, signed)),
                            Ok(expected(&img, signed))
                        );
                    }
                    // FF fill before EOI, and a single 00 when the bits end at one position.
                    data.truncate(data.len() - 2);
                    data.extend([0xFF, 0xFF, 0xFF, 0xD9]);
                    if data.len() % 2 == 1 {
                        data.push(0);
                    }
                    assert_eq!(all(&data, &params(&img, false)), Ok(expected(&img, false)));
                    count += 1;
                }
            }
        }
    }
    println!("merge: {count}");
    assert_eq!(count, 9 * 12 * 7 * 2);
}

#[test]
fn large_images_round_trip() {
    for side in [2048, 4096] {
        for precision in [12, 16] {
            let img = image(side, side, precision, 0);
            let data = stream(&img, &flat());
            for options in [Options::SCALAR, Options::default()] {
                assert!(run(&data, &params(&img, false), options) == Ok(expected(&img, false)));
            }
        }
    }
}

#[test]
fn modulo_wraps_at_sixteen_bits_and_range_is_checked_after_it() {
    let p = |precision, columns| {
        params(
            &Image {
                rows: 1,
                columns,
                precision,
                codes: Vec::new(),
            },
            false,
        )
    };
    let go = |precision: u8, diffs: &[i32]| {
        let n = diffs.len() as u32;
        all(
            &from_differences(1, n, precision, &flat(), diffs),
            &p(precision, n),
        )
    };
    // 16 bits: 32768 + 32767 = 65535; +3 overflows and gives 2; −3 gives back 65535; category 16
    // with 32767.
    assert_eq!(
        go(16, &[32767, 3, -3, 32768]),
        Ok(Pixels::U16(vec![65535, 2, 65535, 32767]))
    );
    // Category 16 means both +32768 and -32768.
    assert_eq!(go(16, &[32768, 32768]), Ok(Pixels::U16(vec![0, 32768])));
    let bad = Err(Error::Corrupt("ornek-araligi"));
    for precision in 9..16u8 {
        let top = (1i32 << precision) - 1;
        let start = 1i32 << (precision - 1);
        // End values are valid; one more and one less are not.
        assert!(go(precision, &[top - start, -top, top]).is_ok());
        assert_eq!(go(precision, &[top - start + 1]), bad);
        assert_eq!(go(precision, &[-start - 1]), bad);
        // An intermediate sample leaves the range and comes back: still rejected.
        assert_eq!(go(precision, &[0, top, -top]), bad);
        assert_eq!(go(precision, &[32768]), bad);
    }
    assert_eq!(go(8, &[127]), Ok(Pixels::U8(vec![255])));
    assert_eq!(go(8, &[128]), bad);
    // The row-start prediction is the sample above, and it is checked there too.
    let data = from_differences(2, 2, 12, &flat(), &[0, 0, 4095, 0]);
    let two = Params {
        rows: 2,
        ..p(12, 2)
    };
    assert_eq!(all(&data, &two), bad);
}

/// The edge pattern (6 values) from the earlier header check; the other pattern is the same as
/// `image(.., 0)`.
fn image_08g3b(precision: u8, kind: u32) -> Image {
    let mut img = image(5, 9, precision, kind);
    if kind == 1 {
        let top = ((1u32 << precision) - 1) as u16;
        for (i, c) in img.codes.iter_mut().enumerate() {
            *c = [0, top, 0, (top >> 1) + 1, 0, 1][i % 6];
        }
    }
    img
}

fn cut_everywhere(make: &dyn Fn(u8, u32) -> Image) -> usize {
    let mut cuts = 0;
    for precision in [8, 12, 16] {
        for spec in [flat(), skewed()] {
            for kind in 0..2 {
                let img = make(precision, kind);
                let data = stream(&img, &spec);
                let p = params(&img, false);
                for k in 0..data.len() - 2 {
                    let mut cut = data[..k].to_vec();
                    assert!(all(&cut, &p).is_err(), "eoisiz {k}");
                    cut.extend([0xFF, 0xD9]);
                    assert!(all(&cut, &p).is_err(), "eoili {k}");
                    cuts += 1;
                }
            }
        }
    }
    cuts
}

#[test]
fn every_cut_position_with_and_without_eoi_is_rejected() {
    let previous = cut_everywhere(&image_08g3b);
    let wider = cut_everywhere(&|precision, kind| image(5, 9, precision, kind));
    println!("cut position: previous={previous} wider_pattern={wider}");
    assert_eq!(previous, 1951);
}

#[test]
fn padding_surplus_tables_and_profile_are_rejected_with_the_right_class() {
    let img = image(5, 9, 12, 0);
    let good = stream(&img, &flat());
    let p = params(&img, false);
    let body = good.len() - 2;
    let with = |middle: &[u8], tail: &[u8]| {
        let mut v = good[..body].to_vec();
        v.extend(middle);
        v.extend([0xFF, 0xD9]);
        v.extend(tail);
        all(&v, &p)
    };
    let corrupt = |s| Err(Error::Corrupt(s));
    assert_eq!(with(&[0x00], &[]), corrupt("fazla-veri"));
    assert_eq!(with(&[0xFF, 0x00], &[]), corrupt("fazla-veri"));
    assert_eq!(with(&[0xFF, 0xD0], &[]), corrupt("restart-beklenmiyor"));
    assert_eq!(with(&[], &[0, 0]), corrupt("eoi-sonrasi"));
    let one = Image {
        rows: 1,
        columns: 1,
        precision: 12,
        codes: vec![2048],
    };
    let mut data = stream(&one, &flat());
    let last = data.len() - 3;
    data[last] &= !1;
    assert_eq!(all(&data, &params(&one, false)), corrupt("bit-dolgusu"));

    let find = |m: u8| good.windows(2).position(|w| w == [0xFF, m]).unwrap();
    let (dht_at, sos) = (find(0xC4), find(0xDA));
    let table = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut b = dht(&flat());
        edit(&mut b);
        let mut v = good[..dht_at].to_vec();
        v.extend(segment(0xC4, &b));
        v.extend(&good[sos..]);
        all(&v, &p)
    };
    assert_eq!(table(&|b| b[0] = 0x10), corrupt("dht-sinif-hedef"));
    assert_eq!(table(&|b| b[0] = 0x04), corrupt("dht-sinif-hedef"));
    assert_eq!(table(&|b| b[0] = 0x01), corrupt("dht-eksik"));
    assert_eq!(table(&|b| b[17] = 17), corrupt("dht-simge"));
    assert_eq!(table(&|b| b[18] = 0), corrupt("dht-simge"));
    assert_eq!(
        table(&|b| {
            b.pop();
        }),
        corrupt("dht-uzunluk")
    );
    assert_eq!(table(&|b| b.clear()), corrupt("dht-bos"));
    for n in [2u8, 3] {
        assert_eq!(
            table(&|b| {
                *b = vec![0; 17];
                b[1] = n;
                b.extend(0..n);
            }),
            corrupt("dht-agac")
        );
    }

    let edit = |at: usize, value: u8| {
        let mut v = good.clone();
        v[at] = value;
        all(&v, &p)
    };
    let unsupported = |s| Err(Error::Unsupported(s));
    assert_eq!(edit(3, 0xC0), unsupported("sof"));
    assert_eq!(edit(6, 7), unsupported("hassasiyet-8-alti"));
    assert_eq!(edit(6, 17), corrupt("hassasiyet"));
    assert_eq!(edit(6, 16), unsupported("hassasiyet-bitsstored"));
    assert_eq!(edit(8, 6), corrupt("boyut-celiskisi"));
    assert_eq!(edit(13, 0x21), unsupported("ornekleme"));
    assert_eq!(edit(sos + 7, 2), corrupt("70-predictor"));
    assert_eq!(edit(sos + 9, 1), unsupported("point-transform"));
    let insert = |part: Vec<u8>| {
        let mut v = good[..2].to_vec();
        v.extend(part);
        v.extend(&good[2..]);
        all(&v, &p)
    };
    assert_eq!(insert(segment(0xDD, &[0, 9])), unsupported("restart"));
    assert_eq!(insert(segment(0xDD, &[0, 0])), Ok(expected(&img, false)));
    assert_eq!(insert(segment(0xFE, b"yorum")), Ok(expected(&img, false)));

    let dicom = |change: &dyn Fn(&mut Params)| {
        let mut q = p;
        change(&mut q);
        all(&good, &q)
    };
    assert_eq!(
        dicom(&|q| q.photometric = Photometric::Monochrome1),
        Ok(expected(&img, false))
    );
    assert_eq!(
        dicom(&|q| q.photometric = Photometric::Other),
        unsupported("fotometrik")
    );
    assert_eq!(dicom(&|q| q.samples_per_pixel = 3), unsupported("bilesen"));
    assert_eq!(dicom(&|q| q.bits_stored = 7), unsupported("bit-duzeni"));
    assert_eq!(dicom(&|q| q.high_bit = 15), unsupported("bit-duzeni"));
    assert_eq!(dicom(&|q| q.rows = 0), corrupt("boyut"));
    assert_eq!(dicom(&|q| q.rows = 9000), unsupported("boyut-tavani"));
    let tight = Limits {
        max_compressed: good.len() - 1,
        ..Limits::default()
    };
    assert_eq!(
        decode(
            &good,
            &p,
            &tight,
            Options::default(),
            &mut Control::default()
        ),
        unsupported("sikistirilmis-tavan")
    );
}

#[test]
fn caller_buffer_is_reused_and_never_holds_a_partial_image() {
    let img = image(64, 64, 16, 0);
    let good = stream(&img, &flat());
    let p = params(&img, false);
    let limits = Limits::default();
    let mut out = Vec::<u16>::with_capacity(64 * 64);
    let pointer = out.as_ptr();
    let go = |data: &[u8], out: &mut Vec<u16>| {
        decode_into(
            data,
            &p,
            &limits,
            Options::default(),
            &mut Control::default(),
            out,
        )
    };
    assert_eq!(go(&good, &mut out), Ok(()));
    assert_eq!((out.len(), out.as_ptr()), (4096, pointer));
    assert_eq!(Pixels::U16(out.clone()), expected(&img, false));
    // Stream broken in the last row: neither the previous image nor a half image is kept.
    let mut cut = good[..good.len() - 40].to_vec();
    cut.extend([0xFF, 0xD9]);
    assert!(go(&cut, &mut out).is_err());
    assert!(out.is_empty());
    assert_eq!(out.capacity(), 4096);
    let mut wrong = Vec::<i16>::new();
    assert_eq!(
        decode_into(
            &good,
            &p,
            &limits,
            Options::default(),
            &mut Control::default(),
            &mut wrong
        ),
        Err(Error::Buffer("ornek-turu"))
    );
}

#[test]
fn cancel_at_every_stage_then_decode_again() {
    // 10000 columns: checkpoints also occur within a row.
    let img = image(4, 8000, 16, 0);
    let data = stream(&img, &flat());
    let p = params(&img, false);
    let limits = Limits::default();
    let mut out = Vec::new();
    for target in [
        Point::Start,
        Point::Segment(0),
        Point::Segment(2),
        Point::Row(0),
        Point::Row(2),
        Point::Block,
        Point::Row(3),
        Point::Finish,
    ] {
        let flag = AtomicBool::new(false);
        let mut hook = |point: Point| {
            if point == target {
                flag.store(true, Ordering::Relaxed);
            }
        };
        let raised = || flag.load(Ordering::Relaxed);
        let mut control = Control {
            cancel: Some(&raised),
            hook: Some(&mut hook),
        };
        let done = decode_into::<u16>(
            &data,
            &p,
            &limits,
            Options::default(),
            &mut control,
            &mut out,
        );
        assert_eq!(done, Err(Error::Cancelled), "{target:?}");
        assert!(out.is_empty());
        assert!(
            flag.load(Ordering::Relaxed),
            "point was not visited: {target:?}"
        );
        decode_into::<u16>(
            &data,
            &p,
            &limits,
            Options::default(),
            &mut Control::default(),
            &mut out,
        )
        .unwrap();
        assert_eq!(Pixels::U16(out.clone()), expected(&img, false));
    }
}

#[test]
fn four_independent_jobs_at_once() {
    std::thread::scope(|s| {
        for kind in 0..4 {
            s.spawn(move || {
                let img = image(128, 129, 16, kind);
                let data = stream(&img, &skewed());
                for _ in 0..20 {
                    assert_eq!(
                        run(&data, &params(&img, true), Options::default()),
                        Ok(expected(&img, true))
                    );
                }
            });
        }
    });
}

/// Classes are counted separately. An 'other valid pixel' cannot be detected, because the stream
/// has no checksum.
#[test]
fn random_damage_is_classified() {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let (mut tried, mut rejected, mut range, mut same, mut other, mut panics) = (0, 0, 0, 0, 0, 0);
    let rounds = if cfg!(debug_assertions) {
        3_000
    } else {
        40_000
    };
    let choices = engines();
    for precision in [8, 12, 16] {
        for spec in [flat(), skewed()] {
            let img = image(9, 11, precision, 0);
            let data = stream(&img, &spec);
            let p = params(&img, false);
            for _ in 0..rounds {
                let mut bad = data.clone();
                for _ in 0..1 + next(3) {
                    let at = next(bad.len());
                    match next(8) {
                        0 => {
                            bad.remove(at);
                        }
                        1 => bad.insert(at, next(256) as u8),
                        _ => bad[at] ^= 1 << next(8),
                    }
                }
                tried += 1;
                let check = choices[1 + next(choices.len() - 1)];
                let Ok((a, b)) = catch_unwind(AssertUnwindSafe(|| {
                    (run(&bad, &p, Options::SCALAR), run(&bad, &p, check))
                })) else {
                    panics += 1;
                    continue;
                };
                assert_eq!(a.is_ok(), b.is_ok(), "{check:?}");
                match a {
                    Ok(pixels) => {
                        assert_eq!(Ok(&pixels), b.as_ref());
                        if pixels == expected(&img, false) {
                            same += 1;
                        } else {
                            other += 1;
                        }
                    }
                    Err(Error::Corrupt("ornek-araligi")) => range += 1,
                    Err(_) => rejected += 1,
                }
            }
        }
    }
    println!(
        "bozma: deneme={tried} red={rejected} aralik_disi={range} ayni={same} baska_gecerli={other} panic={panics}"
    );
    assert_eq!(panics, 0);
}
