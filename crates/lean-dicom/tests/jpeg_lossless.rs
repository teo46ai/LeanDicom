//! Acceptance rules for JPEG Lossless SV1 (.70) and Process 14 (.57, predictors 1–7), at full
//! reader level (Part 10 → metadata → pixels). Only with the `jpeg-lossless` feature. Streams are
//! produced by an independent encoder in the test (`support/jpeg.rs`); expected values are derived
//! from the original codes, not from the decoder.
#![cfg(feature = "jpeg-lossless")]
mod support;

use lean_dicom::*;
use std::cell::Cell;
use std::io::Cursor;
use support::jpeg::{self, flat, skewed};
use support::*;

const SV1: &str = "1.2.840.10008.1.2.4.70";
const P14: &str = "1.2.840.10008.1.2.4.57";

fn synth(rows: u16, columns: u16, allocated: u16, stored: u16, signed: u16) -> Synth {
    let mut s = Synth::ct();
    s.transfer_syntax(SV1)
        .shape(rows, columns, allocated, stored, signed)
        .remove(0x0028, 0x0030)
        .no_pixel();
    s
}

fn rng(seed: u32) -> impl FnMut() -> u32 {
    let mut s = seed | 1;
    move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s
    }
}

fn pattern(kind: u32, rows: u32, columns: u32, precision: u8) -> Vec<u16> {
    let top = (1u32 << precision) - 1;
    let mut next = rng(0x9E37 + rows * 31 + columns + u32::from(precision));
    (0..rows * columns)
        .map(|i| {
            let (x, y) = (i % columns, i / columns);
            (match kind {
                0 => next() & top,
                1 => [0, top, 0, (top >> 1) + 1, 0, top >> 1, top, 1, top - 1][i as usize % 9],
                2 => 0,
                3 => top,
                4 => (x + y) & top,
                _ => ((x + y) & 1) * top,
            }) as u16
        })
        .collect()
}

fn expected(codes: &[u16], allocated: u16, stored: u8, signed: bool) -> PixelBuffer {
    let v = codes.iter().map(|&c| stored_value(c, stored, signed));
    match (allocated, signed) {
        (8, false) => PixelBuffer::U8(v.map(|x| x as u8).collect()),
        (8, true) => PixelBuffer::I8(v.map(|x| x as i8).collect()),
        (_, false) => PixelBuffer::U16(v.map(|x| x as u16).collect()),
        (_, true) => PixelBuffer::I16(v.map(|x| x as i16).collect()),
    }
}

fn run(bytes: &[u8], control: &DecodeControl<'_>) -> Result<(DecodedFrame, u64)> {
    let reader = DicomReader::default();
    let len = bytes.len() as u64;
    let (meta, _) = reader.read_metadata_from(Cursor::new(bytes), len)?;
    reader.decode_frame_controlled(Cursor::new(bytes), len, &meta, control)
}

fn pixels(bytes: &[u8]) -> Result<PixelBuffer> {
    run(bytes, &DecodeControl::new(&|| false)).map(|(f, _)| f.pixels)
}

fn err(bytes: &[u8]) -> DicomError {
    pixels(bytes).expect_err("Refusal was expected")
}

fn corrupt(reason: &'static str) -> DicomError {
    DicomError::InvalidJpegLossless(reason)
}

fn unsupported(reason: &'static str) -> DicomError {
    DicomError::UnsupportedJpegLossless(reason)
}

/// Encoded single-frame file.
fn file(
    codes: &[u16],
    rows: u16,
    columns: u16,
    allocated: u16,
    stored: u16,
    signed: bool,
    parts: usize,
) -> Vec<u8> {
    let mut s = synth(rows, columns, allocated, stored, u16::from(signed));
    s.jpeg_lossless(codes, parts);
    s.build()
}

/// Writes the Pixel Data value (from BOT to the end of the delimiter) with the given bytes.
fn with_items(s: &Synth, items: Vec<u8>) -> Vec<u8> {
    let mut s = s.clone();
    s.pixel_items(items);
    s.build()
}

#[test]
fn every_depth_shape_pattern_table_and_fragment_split_round_trips() {
    let shapes = [(1, 1), (1, 9), (9, 1), (5, 7), (3, 511), (3, 512), (3, 513)];
    let depths: Vec<(u16, u8)> = [(8, 8)]
        .into_iter()
        .chain((8..=16).map(|p| (16, p)))
        .collect();
    let mut count = 0;
    for &(allocated, stored) in &depths {
        for signed in [false, true] {
            for (rows, columns) in shapes {
                for kind in 0..6 {
                    let codes = pattern(kind, rows, columns, stored);
                    for (t, spec) in [flat(), skewed()].into_iter().enumerate() {
                        let parts = 1 + (count % 5);
                        let mut s = synth(
                            rows as u16,
                            columns as u16,
                            allocated,
                            u16::from(stored),
                            u16::from(signed),
                        );
                        let data = jpeg::stream(&codes, rows as u16, columns as u16, stored, &spec);
                        s.pixel_items(jpeg::items(&jpeg::split_even(&data, parts)));
                        assert_eq!(
                            pixels(&s.build()).unwrap(),
                            expected(&codes, allocated, stored, signed),
                            "{allocated}/{stored} signed={signed} {rows}x{columns} kind={kind} table={t}"
                        );
                        count += 1;
                    }
                }
            }
        }
    }
    assert_eq!(count, 10 * 2 * 7 * 6 * 2);
}

#[test]
fn monochrome1_keeps_stored_values_and_signals_inversion() {
    let codes = pattern(0, 4, 5, 12);
    let mut s = synth(4, 5, 16, 12, 0);
    s.cs(0x0028, 0x0004, "MONOCHROME1").jpeg_lossless(&codes, 2);
    let (frame, _) = run(&s.build(), &DecodeControl::new(&|| false)).unwrap();
    assert!(frame.format.needs_inversion());
    assert_eq!(frame.pixels, expected(&codes, 16, 12, false));
}

#[test]
fn a_marker_split_across_any_fragment_boundary_decodes_identically() {
    let codes = pattern(0, 4, 6, 12);
    let data = jpeg::even(jpeg::stream(&codes, 4, 6, 12, &flat()));
    let s = synth(4, 6, 16, 12, 0);
    let mut splits = 0;
    for at in (2..data.len()).step_by(2) {
        let parts = vec![data[..at].to_vec(), data[at..].to_vec()];
        let bytes = with_items(&s, jpeg::items(&parts));
        assert_eq!(
            pixels(&bytes).unwrap(),
            expected(&codes, 16, 12, false),
            "{at}"
        );
        splits += 1;
    }
    // Making every byte a separate part (worst-case splitting) gives the same result.
    let singles: Vec<Vec<u8>> = data.chunks(2).map(<[u8]>::to_vec).collect();
    assert_eq!(
        pixels(&with_items(&s, jpeg::items(&singles))).unwrap(),
        expected(&codes, 16, 12, false)
    );
    assert!(splits > 20);
}

#[test]
fn basic_offset_table_rules() {
    let codes = pattern(0, 3, 3, 12);
    let s = synth(3, 3, 16, 12, 0);
    let data = jpeg::even(jpeg::stream(&codes, 3, 3, 12, &flat()));
    let item = |d: &[u8]| jpeg::item(0xE000, d);
    let end = [0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0];
    let build = |bot: &[u8]| {
        let mut v = item(bot);
        v.extend(item(&data));
        v.extend(end);
        with_items(&s, v)
    };
    assert!(pixels(&build(&[])).is_ok());
    assert!(pixels(&build(&[0, 0, 0, 0])).is_ok());
    assert_eq!(err(&build(&[1, 0, 0, 0])), corrupt("ofset-tablosu"));
    assert_eq!(err(&build(&[0; 8])), corrupt("ofset-tablosu"));
    assert_eq!(err(&build(&[0; 2])), corrupt("ofset-tablosu"));
    // BOT is not an Item.
    let mut v = jpeg::item(0xE0DD, &[]);
    v.extend(item(&data));
    v.extend(end);
    assert_eq!(err(&with_items(&s, v)), corrupt("ofset-tablosu"));
}

#[test]
fn fragment_and_delimiter_structure_is_strict() {
    let codes = pattern(0, 3, 3, 12);
    let s = synth(3, 3, 16, 12, 0);
    let data = jpeg::even(jpeg::stream(&codes, 3, 3, 12, &flat()));
    let item = |d: &[u8]| jpeg::item(0xE000, d);
    let end = [0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0];
    let items = |parts: &[Vec<u8>], tail: &[u8]| {
        let mut v = item(&[]);
        parts.iter().for_each(|p| v.extend(item(p)));
        v.extend(tail);
        with_items(&s, v)
    };
    let one = [data.clone()];
    assert!(pixels(&items(&one, &end)).is_ok());
    // Part with a single length, zero length, and undefined length.
    let mut odd = data.clone();
    odd.push(0);
    let mut v = item(&[]);
    let mut header = item(&odd);
    header.truncate(8 + odd.len() - 1);
    v.extend(&header);
    v.extend(end);
    assert!(pixels(&with_items(&s, v)).is_err());
    let mut v = item(&[]);
    v.extend(jpeg::item(0xE000, &[]));
    v.extend(item(&data));
    v.extend(end);
    assert_eq!(err(&with_items(&s, v)), corrupt("parca-uzunlugu"));
    let mut v = item(&[]);
    v.extend([0xFE, 0xFF, 0x00, 0xE0, 0xFF, 0xFF, 0xFF, 0xFF]);
    v.extend(&data);
    v.extend(end);
    assert_eq!(err(&with_items(&s, v)), corrupt("parca-uzunlugu"));
    // No parts.
    assert_eq!(err(&items(&[], &end)), corrupt("parca-yok"));
    // End of file: no delimiter, truncated delimiter, part longer than the file.
    assert!(matches!(
        err(&items(&one, &[])),
        DicomError::TruncatedData | DicomError::InvalidJpegLossless("kesik")
    ));
    assert_eq!(err(&items(&one, &end[..5])), corrupt("kesik"));
    let mut v = item(&[]);
    v.extend([0xFE, 0xFF, 0x00, 0xE0]);
    v.extend(((data.len() + 100) as u32).to_le_bytes());
    v.extend(&data);
    v.extend(end);
    assert_eq!(err(&with_items(&s, v)), corrupt("kesik"));
    // Delimiter length not zero; unrecognized item; a second BOT-like item in place of the
    // delimiter.
    let mut bad_end = end;
    bad_end[4] = 4;
    assert_eq!(err(&items(&one, &bad_end)), corrupt("item-yapisi"));
    let mut v = item(&[]);
    v.extend(item(&data));
    v.extend([0xFE, 0xFF, 0x00, 0xE1, 0, 0, 0, 0]);
    assert_eq!(err(&with_items(&s, v)), corrupt("item-yapisi"));
    // Another group instead of the Item tag (FFFE).
    let mut v = item(&[]);
    v.extend(item(&data));
    v.extend([0x00, 0x00, 0xDD, 0xE0, 0, 0, 0, 0]);
    assert_eq!(err(&with_items(&s, v)), corrupt("item-yapisi"));
    // Too many parts.
    let tiny: Vec<Vec<u8>> = (0..65_537).map(|_| vec![0u8, 0]).collect();
    assert_eq!(err(&items(&tiny, &end)), corrupt("parca-sayisi"));
    // Pixel Data header is not OB with undefined length: defined length and OW.
    let mut defined = synth(3, 3, 16, 12, 0);
    defined.pixel_ow(vec![0; 18]);
    assert_eq!(err(&defined.build()), corrupt("kapsullenmemis"));
}

#[test]
fn stream_size_is_bounded_before_any_allocation() {
    let s = synth(1, 1, 16, 12, 0);
    // 1 pixel: ceiling 8 B + 1 MiB. A single part just above that.
    let big = vec![0u8; (1 << 20) + 16];
    let bytes = with_items(&s, jpeg::items(&[big]));
    let calls = Cell::new(0);
    let scratch = |_: u64| -> Result<Box<dyn ScratchGuard + '_>> {
        calls.set(calls.get() + 1);
        Ok(Box::new(()))
    };
    let control = DecodeControl {
        cancelled: &|| false,
        scratch: &scratch,
        index: None,
    };
    let e = run(&bytes, &control).unwrap_err();
    assert!(matches!(
        e,
        DicomError::ResourceLimitExceeded {
            limit: LimitKind::CompressedPixelBytes,
            ..
        }
    ));
    assert_eq!(
        calls.get(),
        0,
        "no temporary memory should be requested for a stream above the ceiling"
    );
}

#[test]
fn scratch_is_requested_once_with_the_exact_total_and_its_refusal_ends_decoding() {
    let codes = pattern(0, 5, 7, 12);
    let bytes = file(&codes, 5, 7, 16, 12, false, 3);
    let asked = Cell::new(Vec::new());
    let held = Cell::new(0i32);
    struct Held<'a>(&'a Cell<i32>);
    impl Drop for Held<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }
    let scratch = |n: u64| -> Result<Box<dyn ScratchGuard + '_>> {
        let mut v = asked.take();
        v.push(n);
        asked.set(v);
        held.set(held.get() + 1);
        Ok(Box::new(Held(&held)))
    };
    let control = DecodeControl {
        cancelled: &|| false,
        scratch: &scratch,
        index: None,
    };
    let (frame, _) = run(&bytes, &control).unwrap();
    assert_eq!(frame.pixels, expected(&codes, 16, 12, false));
    let total: u64 = {
        let stream = jpeg::even(jpeg::stream(&codes, 5, 7, 12, &flat()));
        stream.len() as u64
    };
    assert_eq!(asked.take(), vec![total]);
    assert_eq!(
        held.get(),
        0,
        "temporary memory must be released when decoding ends"
    );
    // Refusal: the same error is returned, no pixels at all, no guard.
    let refuse = |_: u64| -> Result<Box<dyn ScratchGuard + '_>> {
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::CompressedPixelBytes,
            value: 1,
            max: 0,
        })
    };
    let control = DecodeControl {
        cancelled: &|| false,
        scratch: &refuse,
        index: None,
    };
    assert!(matches!(
        run(&bytes, &control),
        Err(DicomError::ResourceLimitExceeded { .. })
    ));
}

#[test]
fn cancellation_at_every_check_yields_no_pixels_and_a_later_decode_is_exact() {
    let codes = pattern(0, 6, 9, 12);
    let bytes = file(&codes, 6, 9, 16, 12, false, 3);
    let checks = {
        let n = Cell::new(0u32);
        let count = || {
            n.set(n.get() + 1);
            false
        };
        let c = DecodeControl::new(&count);
        assert!(run(&bytes, &c).is_ok());
        n.get()
    };
    assert!(checks > 10, "{checks}");
    for stop in 1..=checks {
        let n = Cell::new(0u32);
        let stopper = || {
            n.set(n.get() + 1);
            n.get() == stop
        };
        let c = DecodeControl::new(&stopper);
        assert_eq!(
            run(&bytes, &c).unwrap_err(),
            DicomError::Cancelled,
            "{stop}"
        );
    }
    assert_eq!(pixels(&bytes).unwrap(), expected(&codes, 16, 12, false));
}

#[test]
fn truncated_entropy_and_every_cut_position_never_deliver_pixels() {
    let codes = pattern(0, 4, 6, 12);
    let s = synth(4, 6, 16, 12, 0);
    let data = jpeg::stream(&codes, 4, 6, 12, &skewed());
    let mut cuts = 0;
    for k in 0..data.len() - 2 {
        for eoi in [false, true] {
            let mut cut = data[..k].to_vec();
            if eoi {
                cut.extend([0xFF, 0xD9]);
            }
            let bytes = with_items(&s, jpeg::items(&[jpeg::even(cut)]));
            assert!(pixels(&bytes).is_err(), "{k} {eoi}");
            cuts += 1;
        }
    }
    assert!(cuts > 100);
}

#[test]
fn corrupt_and_unsupported_profiles_are_told_apart() {
    let codes = pattern(0, 3, 4, 12);
    let good = jpeg::stream(&codes, 3, 4, 12, &flat());
    let base = synth(3, 4, 16, 12, 0);
    let build = |data: &[u8]| with_items(&base, jpeg::items(&[jpeg::even(data.to_vec())]));
    let at = |marker: u8| {
        good.windows(2)
            .rposition(|w| w == [0xFF, marker])
            .expect("marker")
    };
    let sof = at(0xC3);
    let sos = at(0xDA);
    let edit = |index: usize, value: u8| {
        let mut v = good.clone();
        v[index] = value;
        build(&v)
    };
    assert_eq!(
        pixels(&build(&good)).unwrap(),
        expected(&codes, 16, 12, false)
    );
    assert_eq!(err(&edit(sof + 1, 0xC0)), unsupported("sof"));
    assert_eq!(err(&edit(sof + 4, 7)), unsupported("hassasiyet-8-alti"));
    assert_eq!(
        err(&edit(sof + 4, 16)),
        unsupported("hassasiyet-bitsstored")
    );
    assert_eq!(err(&edit(sof + 4, 17)), corrupt("hassasiyet"));
    assert_eq!(err(&edit(sof + 8, 3)), corrupt("boyut-celiskisi"));
    assert_eq!(err(&edit(sof + 11, 0x21)), unsupported("ornekleme"));
    assert_eq!(err(&edit(sos + 7, 2)), corrupt("70-predictor"));
    assert_eq!(err(&edit(sos + 9, 1)), unsupported("point-transform"));
    // Restart interval: non-zero is out of support, zero is allowed.
    let with = |segment: Vec<u8>| {
        let mut v = good.clone();
        let split = at(0xC3);
        v.splice(split..split, segment);
        build(&v)
    };
    assert_eq!(
        err(&with(jpeg::segment(0xDD, &[0, 5]))),
        unsupported("restart")
    );
    assert_eq!(
        pixels(&with(jpeg::segment(0xDD, &[0, 0]))).unwrap(),
        expected(&codes, 16, 12, false)
    );
    assert_eq!(
        pixels(&with(jpeg::segment(0xFE, b"yorum"))).unwrap(),
        expected(&codes, 16, 12, false)
    );
    // DICOM side: 7 bits stored, three samples, photometric, multi-frame.
    let mut s = synth(3, 4, 16, 7, 0);
    s.jpeg_lossless(&pattern(0, 3, 4, 7), 1);
    assert_eq!(err(&s.build()), unsupported("bit-duzeni"));
    let mut s = synth(3, 4, 16, 12, 0);
    s.jpeg_lossless(&codes, 1)
        .us(0x0028, 0x0002, 3)
        .cs(0x0028, 0x0004, "RGB");
    // Color JPEG Lossless is NOT opened with the gray feature (previously only
    // `UnsupportedPixelFormat(_)`).
    assert_eq!(
        err(&s.build()),
        DicomError::UnsupportedColorProfile("sikistirilmis-renk")
    );
    let mut s = synth(3, 4, 16, 12, 0);
    s.jpeg_lossless(&codes, 1).is(0x0028, 0x0008, "2");
    assert_eq!(
        err(&s.build()),
        DicomError::UnsupportedMultiframe { frames: 2 }
    );
    let mut s = synth(3, 4, 16, 12, 0);
    s.jpeg_lossless(&codes, 1).us(0x0028, 0x0102, 15);
    assert_eq!(
        err(&s.build()),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::HighBit)
    );
}

#[test]
fn sixteen_bit_modular_wrap_is_valid_and_out_of_range_low_precision_is_corrupt() {
    // 16 bit: 32768 + 32767 = 65535; +3 overflows to 2; -3 wraps back to 65535; category 16 (32768)
    // with 32767.
    let diffs = [32767, 3, -3, 32768];
    let data = jpeg::stream_from_differences(1, 4, 16, &flat(), &diffs);
    let s = synth(1, 4, 16, 16, 0);
    let bytes = with_items(&s, jpeg::items(&[jpeg::even(data)]));
    assert_eq!(
        pixels(&bytes).unwrap(),
        PixelBuffer::U16(vec![65535, 2, 65535, 32767])
    );
    let signed = synth(1, 4, 16, 16, 1);
    let data = jpeg::even(jpeg::stream_from_differences(1, 4, 16, &flat(), &diffs));
    assert_eq!(
        pixels(&with_items(&signed, jpeg::items(&[data]))).unwrap(),
        PixelBuffer::I16(vec![-1, 2, -1, 32767])
    );
    // 12 bit: 2^12 and above is refused, even if an intermediate value is returned.
    for bad in [[2048, 0, 0], [0, 4095, -4095]] {
        let data = jpeg::even(jpeg::stream_from_differences(1, 3, 12, &flat(), &bad));
        let s = synth(1, 3, 16, 12, 0);
        assert_eq!(
            err(&with_items(&s, jpeg::items(&[data]))),
            corrupt("ornek-araligi")
        );
    }
}

#[test]
fn capabilities_follow_the_feature_for_sv1_and_process14_only() {
    let codes = pattern(0, 3, 4, 12);
    let meta = read(&file(&codes, 3, 4, 16, 12, false, 2)).unwrap();
    assert_eq!(meta.file.transfer_syntax, TransferSyntax::JpegLosslessSv1);
    assert!(meta.capabilities(&ReadLimits::default()).pixel_displayable);
    // `.57` is displayable in this mode; the same predictor 1 payload gives the same pixels as
    // `.70`.
    let mut s = synth(3, 4, 16, 12, 0);
    s.jpeg_lossless(&codes, 1)
        .transfer_syntax("1.2.840.10008.1.2.4.57");
    let bytes = s.build();
    let meta = read(&bytes).unwrap();
    assert_eq!(meta.file.transfer_syntax, TransferSyntax::JpegLossless);
    assert!(meta.capabilities(&ReadLimits::default()).pixel_displayable);
    assert_eq!(pixels(&bytes).unwrap(), expected(&codes, 16, 12, false));
    // Truly out-of-scope Processes (.51 Extended, .80 JPEG-LS): the same payload is recognized but
    // not decoded.
    for (uid, ts) in [
        ("1.2.840.10008.1.2.4.51", TransferSyntax::JpegExtended),
        ("1.2.840.10008.1.2.4.80", TransferSyntax::JpegLsLossless),
    ] {
        let mut s = synth(3, 4, 16, 12, 0);
        s.jpeg_lossless(&codes, 1).transfer_syntax(uid);
        let bytes = s.build();
        let meta = read(&bytes).unwrap();
        assert_eq!(meta.file.transfer_syntax, ts);
        if cfg!(feature = "jpeg-ls") && ts == TransferSyntax::JpegLsLossless {
            // Decoded in this build, but this is not a JPEG-LS stream.
            assert!(matches!(
                err(&bytes),
                DicomError::InvalidCodestream(_) | DicomError::UnsupportedCodestream(_)
            ));
            continue;
        }
        assert!(!meta.capabilities(&ReadLimits::default()).pixel_displayable);
        assert_eq!(err(&bytes), DicomError::UnsupportedTransferSyntax(ts));
    }
    // Extended Offset Table: the two together are not supported; one alone is corrupt.
    let base = synth(3, 4, 16, 12, 0);
    let element = |tag: u8, body: u64| {
        let mut v = vec![0xE0, 0x7F, tag, 0x00, b'O', b'V', 0, 0, 8, 0, 0, 0];
        v.extend_from_slice(&body.to_le_bytes());
        v
    };
    let data = jpeg::even(jpeg::stream(&codes, 3, 4, 12, &flat()));
    let build = |tables: &[Vec<u8>]| {
        let mut bytes = base.build();
        tables.iter().for_each(|t| bytes.extend_from_slice(t));
        bytes.extend_from_slice(&[0xE0, 0x7F, 0x10, 0, b'O', b'B', 0, 0, 255, 255, 255, 255]);
        bytes.extend(jpeg::items(std::slice::from_ref(&data)));
        bytes
    };
    assert_eq!(
        err(&build(&[element(1, 0), element(2, data.len() as u64)])),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::ExtendedOffsetTable)
    );
    for one in [element(1, 0), element(2, data.len() as u64)] {
        assert_eq!(err(&build(&[one])), corrupt("uzatilmis-ofset-celiskisi"));
    }
}

#[test]
fn parsed_bytes_errors_and_scattered_damage_carry_no_content() {
    let codes = pattern(0, 2, 3, 12);
    let bytes = file(&codes, 2, 3, 16, 12, false, 1);
    let (_, parsed) = run(&bytes, &DecodeControl::new(&|| false)).unwrap();
    let stream = jpeg::even(jpeg::stream(&codes, 2, 3, 12, &flat()));
    // Header 12 + BOT 8 + Item 8 + part + delimiter 8.
    assert_eq!(parsed, 12 + 8 + 8 + stream.len() as u64 + 8);
    // JPEG header 2x3, DICOM 2x4.
    let narrow = jpeg::even(jpeg::stream(&pattern(0, 2, 3, 12), 2, 3, 12, &flat()));
    let e = err(&with_items(&synth(2, 4, 16, 12, 0), jpeg::items(&[narrow])));
    assert_eq!(
        e.to_string(),
        "invalid JPEG Lossless data (boyut-celiskisi)"
    );
    // Bit corruption scattered across the file: no panic; every result is either a refusal or
    // pixels of the correct size.
    let mut next = rng(7);
    let (mut rejected, mut accepted) = (0, 0);
    for _ in 0..1500 {
        let mut damaged = bytes.clone();
        let at = (next() as usize) % damaged.len();
        damaged[at] ^= 1 << (next() % 8);
        match pixels(&damaged) {
            Ok(p) => {
                assert_eq!(p.len(), 6);
                accepted += 1;
            }
            Err(_) => rejected += 1,
        }
    }
    assert!(rejected > 0 && accepted + rejected == 1500);
}

/// The truncation sets (same image and tables) from the product reader: at every position, with and
/// without EOI.
fn cut_set(make: &dyn Fn(u8, u32) -> Vec<u16>) -> usize {
    let mut cuts = 0;
    for precision in [8u8, 12, 16] {
        let allocated = if precision == 8 { 8 } else { 16 };
        let s = synth(5, 9, allocated, u16::from(precision), 0);
        for spec in [flat(), skewed()] {
            for kind in 0..2 {
                let codes = make(precision, kind);
                let data = jpeg::stream(&codes, 5, 9, precision, &spec);
                for k in 0..data.len() - 2 {
                    for eoi in [false, true] {
                        let mut cut = data[..k].to_vec();
                        if eoi {
                            cut.extend([0xFF, 0xD9]);
                        }
                        let bytes = with_items(&s, jpeg::items(&[jpeg::even(cut)]));
                        assert!(pixels(&bytes).is_err(), "{precision} {kind} {k} {eoi}");
                    }
                    cuts += 1;
                }
            }
        }
    }
    cuts
}

#[test]
fn the_two_earlier_cut_sets_are_rejected_at_every_position_through_the_reader() {
    let wide = |precision: u8, kind: u32| -> Vec<u16> {
        let top = (1u32 << precision) - 1;
        let mut seed = 0x2545_F491_u32 ^ (5 * 31 + 9 + u32::from(precision) * 7 + kind);
        (0..45u32)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (match kind {
                    0 => seed & top,
                    _ => [0, top, 0, (top >> 1) + 1, 0, top >> 1, top, 1, top - 1][i as usize % 9],
                }) as u16
            })
            .collect()
    };
    let earlier = |precision: u8, kind: u32| -> Vec<u16> {
        let mut codes = wide(precision, kind);
        if kind == 1 {
            let top = ((1u32 << precision) - 1) as u16;
            for (i, c) in codes.iter_mut().enumerate() {
                *c = [0, top, 0, (top >> 1) + 1, 0, 1][i % 6];
            }
        }
        codes
    };
    assert_eq!(cut_set(&earlier), 1951, "base set");
    assert_eq!(cut_set(&wide), 2059, "extended set");
}

#[test]
fn header_walk_over_thousands_of_fragments_is_cancellable_before_any_allocation() {
    let codes = pattern(0, 6, 9, 12);
    // 2048 parts: 1024. There is a cancellation check in the header; no allocation (scratch) is
    // requested at all.
    let bytes = file(&codes, 6, 9, 16, 12, false, 2048);
    let asked = Cell::new(false);
    let polls = Cell::new(0u32);
    let cancelled = || {
        polls.set(polls.get() + 1);
        true
    };
    let scratch = |_n: u64| {
        asked.set(true);
        Ok(Box::new(()) as Box<dyn ScratchGuard>)
    };
    let c = DecodeControl {
        cancelled: &cancelled,
        scratch: &scratch,
        index: None,
    };
    assert_eq!(run(&bytes, &c).unwrap_err(), DicomError::Cancelled);
    assert!(!asked.get());
    assert_eq!(polls.get(), 1);
}

/// `.57` file: encoded with `predictor`, `parts` parts.
fn file57(
    codes: &[u16],
    (rows, columns): (u16, u16),
    (allocated, stored, signed): (u16, u16, bool),
    predictor: u8,
    parts: usize,
) -> Vec<u8> {
    let mut s = synth(rows, columns, allocated, stored, u16::from(signed));
    s.jpeg_lossless_57(codes, parts, predictor);
    s.build()
}

#[test]
fn process14_every_predictor_depth_sign_shape_and_fragment_split_matches_the_source() {
    let shapes = [(1, 1), (1, 9), (9, 1), (5, 7), (3, 513)];
    let depths = [
        (8u16, 8u8),
        (16, 8),
        (16, 9),
        (16, 12),
        (16, 13),
        (16, 15),
        (16, 16),
    ];
    let mut count = 0;
    for predictor in 1..=7u8 {
        for &(allocated, stored) in &depths {
            for signed in [false, true] {
                for (rows, columns) in shapes {
                    for kind in [0, 1, 5] {
                        let codes = pattern(kind, rows, columns, stored);
                        let parts = 1 + (count % 5);
                        let bytes = file57(
                            &codes,
                            (rows as u16, columns as u16),
                            (allocated, u16::from(stored), signed),
                            predictor,
                            parts,
                        );
                        assert_eq!(
                            pixels(&bytes).unwrap(),
                            expected(&codes, allocated, stored, signed),
                            "k{predictor} {allocated}/{stored} {signed} {rows}x{columns} {kind} {parts}"
                        );
                        count += 1;
                    }
                }
            }
        }
    }
    assert_eq!(count, 7 * 7 * 2 * 5 * 3);
}

#[test]
fn process14_marker_split_across_any_fragment_boundary_decodes_identically() {
    let codes = pattern(0, 4, 5, 12);
    let data = jpeg::even(jpeg::stream_predicted(&codes, 4, 5, 12, 6, &flat()));
    let base = synth(4, 5, 16, 12, 0);
    let mut base = base.clone();
    base.transfer_syntax(P14);
    let want = expected(&codes, 16, 12, false);
    for cut in (2..data.len() - 1).step_by(2) {
        let parts = [data[..cut].to_vec(), data[cut..].to_vec()];
        assert_eq!(
            pixels(&with_items(&base, jpeg::items(&parts))).unwrap(),
            want,
            "{cut}"
        );
    }
}

#[test]
fn sv1_rejects_a_predictor_that_process14_accepts_and_classes_stay_apart() {
    let codes = pattern(0, 3, 4, 12);
    let want = expected(&codes, 16, 12, false);
    for predictor in 2..=7u8 {
        let data = jpeg::even(jpeg::stream_predicted(&codes, 3, 4, 12, predictor, &flat()));
        let mut s = synth(3, 4, 16, 12, 0);
        s.pixel_items(jpeg::items(&[data]));
        assert_eq!(err(&s.build()), corrupt("70-predictor"), "{predictor}");
        s.transfer_syntax(P14);
        assert_eq!(pixels(&s.build()).unwrap(), want, "{predictor}");
    }
    // .57 header classes: predictor 0/8 corrupt; restart, Pt, P≠BitsStored out of support.
    let good = jpeg::stream_predicted(&codes, 3, 4, 12, 5, &flat());
    let mut base = synth(3, 4, 16, 12, 0);
    base.transfer_syntax(P14);
    let build = |data: &[u8]| with_items(&base, jpeg::items(&[jpeg::even(data.to_vec())]));
    let at = |marker: u8| {
        good.windows(2)
            .rposition(|w| w == [0xFF, marker])
            .expect("marker")
    };
    let (sof, sos) = (at(0xC3), at(0xDA));
    let edit = |index: usize, value: u8| {
        let mut v = good.clone();
        v[index] = value;
        build(&v)
    };
    assert_eq!(pixels(&build(&good)).unwrap(), want);
    assert_eq!(err(&edit(sos + 7, 0)), corrupt("predictor"));
    assert_eq!(err(&edit(sos + 7, 8)), corrupt("predictor"));
    assert_eq!(err(&edit(sos + 9, 1)), unsupported("point-transform"));
    assert_eq!(
        err(&edit(sof + 4, 16)),
        unsupported("hassasiyet-bitsstored")
    );
    assert_eq!(err(&edit(sof + 8, 3)), corrupt("boyut-celiskisi"));
    assert_eq!(err(&edit(sof + 1, 0xC7)), unsupported("sof"));
    let mut v = good.clone();
    v.splice(sof..sof, jpeg::segment(0xDD, &[0, 4]));
    assert_eq!(err(&build(&v)), unsupported("restart"));
    // DICOM-side contradiction: HighBit ≠ BitsStored−1, multi-frame.
    let mut s = base.clone();
    s.pixel_items(jpeg::items(&[jpeg::even(good.clone())]))
        .us(0x0028, 0x0102, 15);
    assert_eq!(
        err(&s.build()),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::HighBit)
    );
    let mut s = base.clone();
    s.pixel_items(jpeg::items(&[jpeg::even(good.clone())]))
        .is(0x0028, 0x0008, "2");
    assert_eq!(
        err(&s.build()),
        DicomError::UnsupportedMultiframe { frames: 2 }
    );
    // Range: with predictor 2, +1 on Rb=4095 in the second row → 4096 (12 bit) is corrupt.
    let mut diffs = vec![2047, 0, 0, 0, 1];
    diffs.extend([0; 7]);
    let over = jpeg::stream_with(3, 4, 12, 2, &flat(), &diffs);
    assert_eq!(err(&build(&over)), corrupt("ornek-araligi"));
    // Empty and truncated entropy + EOI: refused at every position.
    for k in 0..good.len() - 2 {
        for eoi in [false, true] {
            let mut cut = good[..k].to_vec();
            if eoi {
                cut.extend([0xFF, 0xD9]);
            }
            assert!(pixels(&build(&cut)).is_err(), "{k} {eoi}");
        }
    }
}

#[test]
fn process14_cancel_at_every_check_and_scratch_refusal_deliver_no_pixels() {
    let codes = pattern(0, 6, 9, 16);
    let bytes = file57(&codes, (6, 9), (16, 16, true), 7, 3);
    let checks = {
        let n = Cell::new(0u32);
        let count = || {
            n.set(n.get() + 1);
            false
        };
        assert!(run(&bytes, &DecodeControl::new(&count)).is_ok());
        n.get()
    };
    assert!(checks > 10, "{checks}");
    for stop in 1..=checks {
        let n = Cell::new(0u32);
        let stopper = || {
            n.set(n.get() + 1);
            n.get() == stop
        };
        assert_eq!(
            run(&bytes, &DecodeControl::new(&stopper)).unwrap_err(),
            DicomError::Cancelled,
            "{stop}"
        );
    }
    let refuse = |_: u64| -> Result<Box<dyn ScratchGuard + '_>> {
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::CompressedPixelBytes,
            value: 1,
            max: 0,
        })
    };
    let control = DecodeControl {
        cancelled: &|| false,
        scratch: &refuse,
        index: None,
    };
    assert!(matches!(
        run(&bytes, &control),
        Err(DicomError::ResourceLimitExceeded { .. })
    ));
    assert_eq!(pixels(&bytes).unwrap(), expected(&codes, 16, 16, true));
}
