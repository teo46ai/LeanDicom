//! Compressed 8-bit color: RLE Lossless always, JPEG Baseline with the `jpeg-color` feature. The
//! encoders and the f64 references are those of `support`; they share no code with the decoders.

mod support;

use lean_dicom::{DecodeControl, DicomError, DicomMetadata, DicomReader, PixelBuffer};
use support::{Synth, clip_items, rle_frame};

const SC: &str = "1.2.840.10008.5.1.4.1.1.7";
const US: &str = "1.2.840.10008.5.1.4.1.1.6.1";
const US_MF: &str = "1.2.840.10008.5.1.4.1.1.3.1";
const TC_MF: &str = "1.2.840.10008.5.1.4.1.1.7.4";
const SIZES: [(usize, usize); 9] = [
    (1, 1),
    (2, 3),
    (7, 9),
    (8, 8),
    (15, 17),
    (16, 16),
    (17, 15),
    (33, 31),
    (61, 45),
];

/// Bars, a gray ramp, saturated areas and hard edges; frame `f` differs everywhere.
fn scene(f: usize, w: usize, h: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            v.extend(match (x / 5 + y / 7 + f) % 6 {
                0 => [255, 0, 0],
                1 => [0, 0, 255],
                2 => [(x * 4 % 256) as u8; 3],
                3 => [(40 * f) as u8, 200, (y * 3 % 256) as u8],
                4 => [255, 255, 255],
                _ => [(x * 9 % 256) as u8, (y * 11 % 256) as u8, (17 * f) as u8],
            });
        }
    }
    v
}

fn color(sop: &str, w: usize, h: usize, photo: &str, planar: u16, frames: usize) -> Synth {
    let mut s = Synth::ct();
    s.ui(0x0008, 0x0016, sop)
        .cs(0x0008, 0x0060, "OT")
        .shape(h as u16, w as u16, 8, 8, 0)
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .cs(0x0028, 0x0004, photo)
        .us(0x0028, 0x0002, 3)
        .us(0x0028, 0x0006, planar);
    if frames > 1 {
        s.is(0x0028, 0x0008, &frames.to_string())
            .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
            .ds(0x0018, 0x1063, "40");
    }
    s
}

fn metadata(bytes: &[u8]) -> DicomMetadata {
    support::read(bytes).expect("metadata")
}

fn frame_with(
    bytes: &[u8],
    f: u32,
    control: &DecodeControl<'_>,
) -> Result<(Vec<u8>, u64), DicomError> {
    let meta = metadata(bytes);
    let r = DicomReader::default().decode_frame_at_controlled(
        std::io::Cursor::new(bytes),
        bytes.len() as u64,
        &meta,
        f,
        control,
    );
    assert!(
        r.is_err() || meta.capabilities(&Default::default()).pixel_displayable,
        "decoded, but not offered as displayable"
    );
    r.map(|(d, read)| match d.pixels {
        PixelBuffer::Rgb8(v) => (v, read),
        _ => panic!("not color"),
    })
}

fn frame(bytes: &[u8], f: u32) -> Result<Vec<u8>, DicomError> {
    frame_with(bytes, f, &DecodeControl::new(&|| false)).map(|r| r.0)
}

/// PS3.3 C.7.6.3.1.2 in f64.
fn rgb_of(y: f64, cb: f64, cr: f64) -> [f64; 3] {
    let (cb, cr) = (cb - 128.0, cr - 128.0);
    [
        y + 1.402 * cr,
        y - 0.344136 * cb - 0.714136 * cr,
        y + 1.772 * cb,
    ]
    .map(|v| v.clamp(0.0, 255.0))
}

fn worst(got: &[u8], want: impl Iterator<Item = [f64; 3]>) -> f64 {
    let mut n = 0;
    let w = got
        .as_chunks::<3>()
        .0
        .iter()
        .zip(want)
        .inspect(|_| n += 1)
        .flat_map(|(g, w)| (0..3).map(move |c| (f64::from(g[c]) - w[c]).abs()))
        .fold(0.0, f64::max);
    assert_eq!(n * 3, got.len());
    w
}

fn ybr_f64(px: &[u8]) -> impl Iterator<Item = [f64; 3]> {
    px.as_chunks::<3>()
        .0
        .iter()
        .map(|p| rgb_of(p[0].into(), p[1].into(), p[2].into()))
}

fn reason(e: DicomError) -> String {
    match e {
        DicomError::UnsupportedColorProfile(r) | DicomError::InvalidJpegBaseline(r) => r.into(),
        DicomError::InvalidRle(d) => format!("rle:{d:?}"),
        e => format!("{e:?}"),
    }
}

/// Adds an Extended Offset Table and its lengths; the Basic Offset Table must be empty then.
fn extended(s: &mut Synth, offsets: &[u64], lengths: &[u64]) {
    let raw = |v: &[u64]| v.iter().flat_map(|x| x.to_le_bytes()).collect();
    s.raw(0x7FE0, 0x0001, "OV", raw(offsets))
        .raw(0x7FE0, 0x0002, "OV", raw(lengths));
}

fn starts(parts: &[Vec<u8>]) -> Vec<u64> {
    parts
        .iter()
        .scan(0, |at, p| {
            let here = *at;
            *at += 8 + p.len() as u64;
            Some(here)
        })
        .collect()
}

#[test]
fn rle_color_is_exact_for_every_size_layout_and_table() {
    for (w, h) in SIZES {
        for planar in [0, 1] {
            let px = scene(1, w, h);
            let mut s = color(SC, w, h, "RGB", planar, 1);
            s.rle_color(std::slice::from_ref(&px), planar == 1);
            assert_eq!(frame(&s.build(), 0).unwrap(), px, "{w}x{h} planar {planar}");
            // The same samples as YBR_FULL: converted once, and equal to the Native path.
            s.cs(0x0028, 0x0004, "YBR_FULL");
            let got = frame(&s.build(), 0).unwrap();
            assert!(worst(&got, ybr_f64(&px)) <= 1.0);
            let mut native = color(SC, w, h, "YBR_FULL", 0, 1);
            native.pixel_ob(px);
            assert_eq!(got, frame(&native.build(), 0).unwrap());
        }
    }
}

#[test]
fn rle_clip_gives_every_frame_in_any_order() {
    let (w, h, n) = (61, 45, 7);
    let frames: Vec<_> = (0..n).map(|f| scene(f, w, h)).collect();
    for (sop, planar) in [(TC_MF, 0), (US_MF, 1), (US_MF, 0)] {
        for table in [false, true] {
            let mut s = color(sop, w, h, "RGB", planar, n);
            let bytes = s.rle_color(&frames, table).build();
            for f in [6, 0, 3, 5, 1, 2, 4] {
                assert_eq!(frame(&bytes, f as u32).unwrap(), frames[f], "{sop} {f}");
            }
            assert_eq!(
                frame(&bytes, n as u32).unwrap_err(),
                DicomError::FrameIndexOutOfRange {
                    frame: 7,
                    frames: 7
                }
            );
        }
    }
    let mut s = color(TC_MF, w, h, "RGB", 0, n);
    s.rle_color(&frames, false);
    let parts: Vec<_> = frames.iter().map(|f| rle_frame(f, w)).collect();
    let lengths: Vec<u64> = parts.iter().map(|p| p.len() as u64).collect();
    extended(&mut s, &starts(&parts), &lengths);
    assert_eq!(frame(&s.build(), 4).unwrap(), frames[4]);
}

#[test]
fn only_the_target_frame_is_read() {
    let (w, h, n) = (61, 45, 7);
    let frames: Vec<_> = (0..n).map(|f| scene(f, w, h)).collect();
    let mut s = color(TC_MF, w, h, "RGB", 0, n);
    let bytes = s.rle_color(&frames, true).build();
    let (_, read) = frame_with(&bytes, 5, &DecodeControl::new(&|| false)).unwrap();
    assert_eq!(read, rle_frame(&frames[5], w).len() as u64);
}

#[test]
fn wrong_tables_and_fragment_counts_are_refused() {
    let (w, h, n) = (17, 9, 3);
    let frames: Vec<_> = (0..n).map(|f| scene(f, w, h)).collect();
    let parts: Vec<_> = frames.iter().map(|f| rle_frame(f, w)).collect();
    let offsets = starts(&parts);
    let base = || color(TC_MF, w, h, "RGB", 0, n);
    let good = |table| {
        clip_items(
            &parts.iter().map(|p| vec![p.clone()]).collect::<Vec<_>>(),
            table,
        )
    };
    let with_basic = |o: [u32; 3]| {
        let mut items = good(true);
        for (i, v) in o.iter().enumerate() {
            items[8 + 4 * i..12 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        let mut s = base();
        s.transfer_syntax("1.2.840.10008.1.2.5").pixel_items(items);
        frame(&s.build(), 1).map_err(reason)
    };
    let [a, b, c] = [offsets[0] as u32, offsets[1] as u32, offsets[2] as u32];
    assert_eq!(with_basic([a, b, c]).unwrap(), frames[1]);
    for wrong in [
        [a, c, b],
        [a, b, b],
        [b, b, c],
        [a, b + 2, c],
        [a, b, c + 1_000_000],
        [a, u32::MAX, c],
        [8, b, c],
    ] {
        assert_eq!(
            with_basic(wrong).unwrap_err(),
            "rle:OffsetTable",
            "{wrong:?}"
        );
    }
    // Two or four fragments for three frames.
    for count in [2usize, 4] {
        let some: Vec<_> = (0..count).map(|i| parts[i % 3].clone()).collect();
        let items = clip_items(
            &some.into_iter().map(|p| vec![p]).collect::<Vec<_>>(),
            false,
        );
        let mut s = base();
        s.transfer_syntax("1.2.840.10008.1.2.5").pixel_items(items);
        assert_eq!(
            frame(&s.build(), 0).map_err(reason).unwrap_err(),
            "rle:FragmentCount"
        );
    }
    // The Extended Offset Table contradicts the fragments, lacks its lengths or comes with a Basic
    // Offset Table.
    let lengths: Vec<u64> = parts.iter().map(|p| p.len() as u64).collect();
    let mut longer = lengths.clone();
    longer[1] += 2;
    let mut shifted = offsets.clone();
    shifted[2] += 2;
    let mut far = offsets.clone();
    far[1] = u64::MAX;
    for (o, l, table) in [
        (&offsets, &longer, false),
        (&shifted, &lengths, false),
        (&far, &lengths, false),
        (&offsets, &lengths, true),
        (&offsets[..2].to_vec(), &lengths, false),
    ] {
        let mut s = base();
        s.rle_color(&frames, table);
        extended(&mut s, o, l);
        assert_eq!(
            frame(&s.build(), 1).map_err(reason).unwrap_err(),
            "rle:OffsetTableConflict"
        );
    }
    let mut s = base();
    s.rle_color(&frames, false)
        .raw(0x7FE0, 0x0001, "OV", vec![0; 24]);
    assert_eq!(
        frame(&s.build(), 1).map_err(reason).unwrap_err(),
        "rle:OffsetTableConflict"
    );
}

#[test]
fn a_damaged_rle_frame_fails_alone() {
    let (w, h, n) = (33, 21, 4);
    let frames: Vec<_> = (0..n).map(|f| scene(f, w, h)).collect();
    let mut parts: Vec<_> = frames.iter().map(|f| vec![rle_frame(f, w)]).collect();
    // The first run of the first segment becomes a literal of 128 bytes: over the row end.
    parts[2][0][64] = 127;
    let mut s = color(TC_MF, w, h, "RGB", 0, n);
    s.transfer_syntax("1.2.840.10008.1.2.5")
        .pixel_items(clip_items(&parts, true));
    let bytes = s.build();
    assert!(matches!(frame(&bytes, 2), Err(DicomError::InvalidRle(_))));
    for f in [0, 1, 3] {
        assert_eq!(frame(&bytes, f as u32).unwrap(), frames[f]);
    }
    // Every cut of the file inside the pixel data ends in an error, never in a picture.
    let whole = color(SC, w, h, "RGB", 0, 1)
        .rle_color(&frames[..1], false)
        .build();
    for cut in (whole.len() - 400..whole.len()).step_by(7) {
        assert!(frame(&whole[..cut], 0).is_err(), "{cut}");
    }
    // Segment count of a gray image.
    let mut one = parts[0][0].clone();
    one[0] = 1;
    let mut s = color(SC, w, h, "RGB", 0, 1);
    s.transfer_syntax("1.2.840.10008.1.2.5")
        .pixel_items(clip_items(&[vec![one]], false));
    assert!(matches!(
        frame(&s.build(), 0),
        Err(DicomError::InvalidRle(_))
    ));
}

#[test]
fn the_rle_profile_has_its_own_table() {
    let ok = |sop: &str, photo: &str, planar: u16| {
        let n = if sop == TC_MF || sop == US_MF { 2 } else { 1 };
        let mut s = color(sop, 8, 8, photo, planar, n);
        s.rle_color(&vec![scene(0, 8, 8); n], false);
        frame(&s.build(), 0).map(|_| ()).map_err(reason)
    };
    for sop in [SC, US, US_MF] {
        for photo in ["RGB", "YBR_FULL"] {
            for planar in [0, 1] {
                assert_eq!(ok(sop, photo, planar), Ok(()), "{sop} {photo} {planar}");
            }
        }
    }
    assert_eq!(ok(TC_MF, "RGB", 0), Ok(()));
    assert_eq!(ok(TC_MF, "YBR_FULL", 0), Ok(()));
    assert_eq!(ok(TC_MF, "YBR_FULL", 1), Ok(()));
    assert_eq!(ok(TC_MF, "RGB", 1), Err("planar-profili".into()));
    for sop in [SC, US, US_MF, TC_MF] {
        assert_eq!(ok(sop, "YBR_FULL_422", 0), Err("rle-422".into()));
    }
    assert_eq!(ok(SC, "YBR_PARTIAL_422", 0), Err("ybr-partial".into()));
    assert_eq!(ok(SC, "YBR_RCT", 0), Err("ybr-ict-rct".into()));
}

#[test]
fn cancelling_and_a_full_budget_leave_no_picture() {
    let px = scene(0, 61, 45);
    let bytes = color(SC, 61, 45, "RGB", 0, 1)
        .rle_color(std::slice::from_ref(&px), false)
        .build();
    let calls = std::cell::Cell::new(0);
    for stop in 0..4 {
        calls.set(0);
        let cancelled = || {
            calls.set(calls.get() + 1);
            calls.get() > stop
        };
        assert_eq!(
            frame_with(&bytes, 0, &DecodeControl::new(&cancelled)).unwrap_err(),
            DicomError::Cancelled
        );
    }
    let refuse = |value| {
        Err(DicomError::ResourceLimitExceeded {
            limit: lean_dicom::LimitKind::CompressedPixelBytes,
            value,
            max: 0,
        })
    };
    let mut control = DecodeControl::new(&|| false);
    control.scratch = &refuse;
    assert!(matches!(
        frame_with(&bytes, 0, &control),
        Err(DicomError::ResourceLimitExceeded { .. })
    ));
}

#[cfg(not(feature = "jpeg-color"))]
#[test]
fn color_jpeg_stays_closed_without_its_feature() {
    use support::jpeg_color::{Layout, encode, fine};
    let data = encode(&scene(0, 16, 16), 16, 16, &fine(), &Layout::new(2, 1));
    let bytes = color(SC, 16, 16, "YBR_FULL_422", 0, 1)
        .jpeg_color(&[data], 1, false)
        .build();
    assert!(frame(&bytes, 0).is_err());
    assert!(
        !metadata(&bytes)
            .capabilities(&Default::default())
            .pixel_displayable
    );
}

#[cfg(feature = "jpeg-color")]
mod jpeg {
    use super::*;
    use lean_jpeg_baseline::{Reject, color_header, decode_color};
    use support::jpeg::segment;
    use support::jpeg_color::{Layout, encode, fine, reference};

    const LAYOUTS: [(usize, usize); 4] = [(1, 1), (2, 1), (1, 2), (2, 2)];

    fn raw(data: &[u8], w: usize, h: usize) -> Result<Vec<u8>, Reject> {
        let mut out = vec![0xAA; w * h * 3];
        let r = decode_color(data, w as u16, h as u16, &mut out, &|| false);
        assert!(r.is_ok() || out.iter().all(|&b| b == 0), "half a picture");
        r.map(|_| out)
    }

    #[test]
    fn components_match_the_f64_reference_for_every_layout() {
        for (h, v) in LAYOUTS {
            for (width, height) in SIZES {
                let px = scene(2, width, height);
                for (restart, separate) in
                    [(0, false), (1, false), (3, false), (0, true), (2, true)]
                {
                    let mut l = Layout::new(h, v);
                    (l.restart, l.separate) = (restart, separate);
                    let data = encode(&px, width, height, &fine(), &l);
                    let got = raw(&data, width, height).unwrap();
                    let d = worst(&got, reference(&px, width, height, &fine(), &l).into_iter());
                    // Half a step of rounding plus the f32 error of the transform.
                    assert!(
                        d < 0.502,
                        "{h}x{v} {width}x{height} {restart} {separate}: {d}"
                    );
                }
            }
        }
    }

    #[test]
    fn full_size_written_with_larger_factors_and_other_ids() {
        let px = scene(3, 33, 31);
        let mut l = Layout::new(2, 2);
        l.sampling = [(2, 2); 3];
        l.ids = [0, 7, 200];
        let data = encode(&px, 33, 31, &fine(), &l);
        let i = color_header(&data, &|| false).unwrap();
        assert_eq!((i.width, i.height, i.ids), (33, 31, [0, 7, 200]));
        let d = worst(
            &raw(&data, 33, 31).unwrap(),
            reference(&px, 33, 31, &fine(), &l).into_iter(),
        );
        assert!(d < 0.502, "{d}");
        // Chroma larger than luma, and factors above 2.
        for bad in [[(1, 1), (2, 1), (1, 1)], [(4, 1), (1, 1), (1, 1)]] {
            l.sampling = bad;
            let data = encode(&px, 33, 31, &fine(), &l);
            assert_eq!(raw(&data, 33, 31), Err(Reject::Unsupported("ornekleme")));
        }
    }

    fn object(sop: &str, photo: &str, w: usize, h: usize, n: usize, l: &Layout) -> Synth {
        let frames: Vec<_> = (0..n)
            .map(|f| encode(&scene(f, w, h), w, h, &fine(), l))
            .collect();
        let mut s = color(sop, w, h, photo, 0, n);
        s.jpeg_color(&frames, 1, false);
        s
    }

    #[test]
    fn ybr_and_rgb_objects_become_rgb_once() {
        for (h, v) in LAYOUTS {
            for (w, hh) in [(1, 1), (17, 15), (61, 45)] {
                let l = Layout::new(h, v);
                let want = reference(&scene(0, w, hh), w, hh, &fine(), &l);
                for photo in ["YBR_FULL_422", "YBR_FULL"] {
                    let got = frame(&object(SC, photo, w, hh, 1, &l).build(), 0).unwrap();
                    // Rounding of the three components (at most 0.5·(1 + 1.772)) and of the result.
                    let d = worst(&got, want.iter().map(|p| rgb_of(p[0], p[1], p[2])));
                    assert!(d < 1.9, "{photo} {h}x{v} {w}x{hh}: {d}");
                }
            }
        }
        let mut l = Layout::new(1, 1);
        l.ids = *b"RGB";
        let want = reference(&scene(0, 33, 31), 33, 31, &fine(), &l);
        let got = frame(&object(SC, "RGB", 33, 31, 1, &l).build(), 0).unwrap();
        assert!(worst(&got, want.into_iter()) < 0.502);
    }

    #[test]
    fn the_profile_and_the_hints_in_the_stream() {
        let y = Layout::new(2, 1);
        let mut rgb = Layout::new(1, 1);
        rgb.adobe = Some(0);
        let mut icc = y;
        icc.icc = true;
        let mut jfif = y;
        jfif.jfif = true;
        let ok = |sop: &str, photo: &str, l: &Layout| {
            let n = if sop == TC_MF || sop == US_MF { 2 } else { 1 };
            let b = object(sop, photo, 16, 16, n, l).build();
            frame(&b, n as u32 - 1).map(|_| ()).map_err(reason)
        };
        for sop in [SC, US, US_MF, TC_MF] {
            assert_eq!(ok(sop, "YBR_FULL_422", &y), Ok(()), "{sop}");
            assert_eq!(ok(sop, "YBR_FULL_422", &jfif), Ok(()), "{sop}");
            assert_eq!(
                ok(sop, "YBR_FULL_422", &rgb),
                Err("jpeg-renk-celiskisi".into())
            );
            assert_eq!(ok(sop, "YBR_FULL_422", &icc), Err("icc-profili".into()));
        }
        assert_eq!(ok(SC, "RGB", &rgb), Ok(()));
        for l in [&y, &jfif, &Layout::new(1, 1)] {
            assert_eq!(ok(SC, "RGB", l), Err("jpeg-renk-celiskisi".into()));
        }
        for sop in [US, US_MF, TC_MF] {
            assert_eq!(ok(sop, "RGB", &rgb), Err("jpeg-rgb-iod".into()));
        }
        let mut s = object(SC, "YBR_FULL", 16, 16, 1, &y);
        s.us(0x0028, 0x0006, 1);
        assert_eq!(
            frame(&s.build(), 0).map_err(reason),
            Err("jpeg-planar".into())
        );
        // Size in the stream against size in the data set.
        let mut s = object(SC, "YBR_FULL_422", 16, 16, 1, &y);
        s.us(0x0028, 0x0010, 17);
        assert_eq!(
            frame(&s.build(), 0).map_err(reason),
            Err("boyut-celiskisi".into())
        );
    }

    #[test]
    fn clips_with_every_kind_of_table() {
        let (w, h, n) = (61, 45, 6);
        let l = Layout::new(2, 2);
        let streams: Vec<_> = (0..n)
            .map(|f| encode(&scene(f, w, h), w, h, &fine(), &l))
            .collect();
        let alone: Vec<_> = (0..n)
            .map(|f| {
                let mut s = color(SC, w, h, "YBR_FULL_422", 0, 1);
                s.jpeg_color(&streams[f..=f], 1, false);
                frame(&s.build(), 0).unwrap()
            })
            .collect();
        for parts in [1, 3] {
            for table in [false, true] {
                let mut s = color(US_MF, w, h, "YBR_FULL_422", 0, n);
                let bytes = s.jpeg_color(&streams, parts, table).build();
                for f in [5, 0, 3, 1, 4, 2] {
                    let got = frame(&bytes, f as u32).unwrap();
                    assert!(got == alone[f], "{parts} {table} {f}");
                }
            }
        }
        // Extended Offset Table; the length may leave out the padding byte.
        let padded: Vec<_> = streams
            .iter()
            .map(|s| support::jpeg::even(s.clone()))
            .collect();
        for lengths in [&padded, &streams] {
            let mut s = color(US_MF, w, h, "YBR_FULL_422", 0, n);
            s.jpeg_color(&streams, 1, false);
            let lengths: Vec<_> = lengths.iter().map(|p| p.len() as u64).collect();
            extended(&mut s, &starts(&padded), &lengths);
            assert!(frame(&s.build(), 4).unwrap() == alone[4]);
        }
        // No table and boundaries that cannot be told: one frame without its EOI, a count that does
        // not fit, a fragment that belongs to nobody.
        let split = |f: usize| support::jpeg::split_even(&streams[f], 2);
        let mut open = split(1);
        let last = open.last_mut().unwrap();
        let k = last.len();
        last[k - 4..].copy_from_slice(&[1, 2, 3, 4]);
        let mut stray = split(0);
        stray.push(vec![1, 2]);
        for (frames, count) in [
            (vec![split(0), open, split(2)], 3),
            (vec![split(0), split(1), split(2)], 2),
            (vec![split(0), split(1)], 3),
            (vec![stray, split(1)], 2),
        ] {
            let mut s = color(US_MF, w, h, "YBR_FULL_422", 0, count);
            s.transfer_syntax("1.2.840.10008.1.2.4.50")
                .pixel_items(clip_items(&frames, false));
            for f in 0..count as u32 {
                assert_eq!(
                    frame(&s.build(), f).map_err(reason),
                    Err("kare-sinirlari".into())
                );
            }
        }
        // Right starts in the wrong order.
        let mut items = clip_items(&[split(0), split(1), split(2)], true);
        let (second, third) = items[12..20].split_at_mut(4);
        second.swap_with_slice(third);
        let mut s = color(US_MF, w, h, "YBR_FULL_422", 0, 3);
        s.transfer_syntax("1.2.840.10008.1.2.4.50")
            .pixel_items(items);
        assert_eq!(
            frame(&s.build(), 0).map_err(reason),
            Err("ofset-tablosu".into())
        );
        // A table that is well formed but shares out the fragments wrongly cannot give a picture.
        let mut items = clip_items(&[split(0), split(1)], true);
        let second = 8 + split(0)[0].len() as u32;
        items[12..16].copy_from_slice(&second.to_le_bytes());
        let mut s = color(US_MF, w, h, "YBR_FULL_422", 0, 2);
        s.transfer_syntax("1.2.840.10008.1.2.4.50")
            .pixel_items(items);
        for f in 0..2 {
            assert!(matches!(
                frame(&s.build(), f),
                Err(DicomError::InvalidJpegBaseline(_))
            ));
        }
    }

    #[test]
    fn damaged_streams_are_refused_and_zeroed() {
        let (w, h) = (33, 31);
        let mut l = Layout::new(2, 1);
        l.restart = 2;
        let good = encode(&scene(1, w, h), w, h, &fine(), &l);
        assert!(raw(&good, w, h).is_ok());
        for cut in 0..good.len() {
            assert!(raw(&good[..cut], w, h).is_err(), "{cut}");
        }
        let edit = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut d = good.clone();
            f(&mut d);
            raw(&d, w, h)
        };
        let at = |code: u8| good.windows(2).position(|p| p == [0xFF, code]).unwrap();
        assert_eq!(
            edit(&|d| d[at(0xD1) + 1] = 0xD2),
            Err(Reject::Corrupt("rst-sirasi"))
        );
        assert!(edit(&|d| drop(d.drain(at(0xD1)..at(0xD1) + 2))).is_err());
        assert_eq!(
            edit(&|d| d[at(0xC0) + 1] = 0xC2),
            Err(Reject::Unsupported("progresif"))
        );
        // Component 2 asks for a quantization table that was never defined.
        assert_eq!(
            edit(&|d| d[at(0xC0) + 4 + 6 + 5] = 2),
            Err(Reject::Corrupt("dqt-yok"))
        );
        // The second component twice in the scan header.
        assert_eq!(
            edit(&|d| d[at(0xDA) + 4 + 5] = 2),
            Err(Reject::Corrupt("sos-bilesen"))
        );
        assert_eq!(
            edit(&|d| {
                let end = d.len() - 2;
                d.splice(end..end, segment(0xDA, &[1, 1, 0, 0, 63, 0]));
            }),
            Err(Reject::Corrupt("ikinci-tarama"))
        );
        assert_eq!(
            edit(&|d| d.extend([0, 0])),
            Err(Reject::Corrupt("eoi-sonrasi"))
        );
        // One component missing.
        let mut l = Layout::new(1, 1);
        l.separate = true;
        let mut d = encode(&scene(1, w, h), w, h, &fine(), &l);
        let third = d.windows(2).rposition(|p| p == [0xFF, 0xDA]).unwrap();
        d.truncate(third);
        d.extend([0xFF, 0xD9]);
        assert_eq!(raw(&d, w, h), Err(Reject::Corrupt("bilesen-eksik")));
        // Any single changed byte: an answer, no panic.
        for i in 0..good.len() {
            for x in [0x01, 0x80, 0xFF] {
                let mut d = good.clone();
                d[i] ^= x;
                let _ = raw(&d, w, h);
            }
        }
    }

    #[test]
    fn cancelling_and_a_full_budget() {
        let l = Layout::new(2, 1);
        let bytes = object(US_MF, "YBR_FULL_422", 61, 45, 3, &l).build();
        let calls = std::cell::Cell::new(0);
        for stop in 0..12 {
            calls.set(0);
            let cancelled = || {
                calls.set(calls.get() + 1);
                calls.get() > stop
            };
            let r = frame_with(&bytes, 1, &DecodeControl::new(&cancelled));
            assert_eq!(r.unwrap_err(), DicomError::Cancelled, "{stop}");
        }
        // First the index, then the compressed bytes ask for memory; each may be refused.
        for allowed in 0..2 {
            let asked = std::cell::Cell::new(0);
            let scratch = |value: u64| -> Result<Box<dyn lean_dicom::ScratchGuard>, DicomError> {
                asked.set(asked.get() + 1);
                if asked.get() > allowed {
                    return Err(DicomError::ResourceLimitExceeded {
                        limit: lean_dicom::LimitKind::CompressedPixelBytes,
                        value,
                        max: 0,
                    });
                }
                Ok(Box::new(()))
            };
            let mut control = DecodeControl::new(&|| false);
            control.scratch = &scratch;
            assert!(matches!(
                frame_with(&bytes, 1, &control),
                Err(DicomError::ResourceLimitExceeded { .. })
            ));
        }
    }
}
