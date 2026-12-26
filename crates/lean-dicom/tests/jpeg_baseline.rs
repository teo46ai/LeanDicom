//! JPEG Baseline (`.50`) narrow profile, at full reader level (Part 10 → metadata → pixels). Only
//! with the `jpeg-baseline` feature. Streams are produced by an independent encoder in the test
//! (`support/jpeg50.rs`); expected pixels come from the f64 inverse DCT reference of the same
//! stream (not from the decoder). Bit equality with the source is not checked (lossy).
#![cfg(feature = "jpeg-baseline")]
mod support;

use lean_dicom::*;
use std::cell::Cell;
use std::io::Cursor;
use support::jpeg;
use support::jpeg50::{self, Variant};
use support::*;

const BASELINE: &str = "1.2.840.10008.1.2.4.50";

fn rng(seed: u32) -> impl FnMut() -> u32 {
    let mut s = seed | 1;
    move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s
    }
}

fn gray(kind: u32, columns: u16, rows: u16) -> Vec<u8> {
    let (w, h) = (u32::from(columns), u32::from(rows));
    let mut next = rng(0x51 + w * 7 + h + kind);
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            (match kind {
                0 => next() & 255,
                1 => (x * 255 / w.max(2) + y * 3) & 255,
                2 => ((x / 3 + y / 2) & 1) * 255,
                _ => 117,
            }) as u8
        })
        .collect()
}

fn synth(columns: u16, rows: u16, photometric: &str) -> Synth {
    let mut s = Synth::ct();
    s.shape(rows, columns, 8, 8, 0)
        .cs(0x0028, 0x0004, photometric)
        .remove(0x0028, 0x0030)
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053);
    s
}

fn file_of(data: &[u8], columns: u16, rows: u16, parts: usize) -> Vec<u8> {
    let mut s = synth(columns, rows, "MONOCHROME2");
    s.jpeg_baseline(data, parts);
    s.build()
}

fn run(bytes: &[u8], control: &DecodeControl<'_>) -> Result<(DecodedFrame, u64)> {
    let reader = DicomReader::default();
    let len = bytes.len() as u64;
    let (meta, _) = reader.read_metadata_from(Cursor::new(bytes), len)?;
    reader.decode_frame_controlled(Cursor::new(bytes), len, &meta, control)
}

fn pixels(bytes: &[u8]) -> Result<Vec<u8>> {
    match run(bytes, &DecodeControl::new(&|| false))?.0.pixels {
        PixelBuffer::U8(v) => Ok(v),
        other => panic!("U8 was expected: {other:?}"),
    }
}

fn err(bytes: &[u8]) -> DicomError {
    pixels(bytes).expect_err("Refusal was expected")
}

fn encoded(kind: u32, columns: u16, rows: u16) -> (Vec<u8>, Vec<u8>) {
    let g = gray(kind, columns, rows);
    let data = jpeg50::encode(&g, columns, rows, &jpeg50::quant());
    (g, data)
}

#[test]
fn valid_streams_match_the_independent_reference_for_both_photometrics() {
    let mut checked = 0usize;
    for (columns, rows) in [(1, 1), (8, 8), (13, 11), (61, 45), (9, 17), (64, 16)] {
        for kind in 0..4 {
            let (g, data) = encoded(kind, columns, rows);
            let want = jpeg50::reference(&g, columns, rows, &jpeg50::quant());
            for parts in [1, 3] {
                let mut mono2 = None;
                for photometric in ["MONOCHROME2", "MONOCHROME1"] {
                    let mut s = synth(columns, rows, photometric);
                    s.jpeg_baseline(&data, parts);
                    let bytes = s.build();
                    let meta = read(&bytes).unwrap();
                    assert_eq!(meta.file.transfer_syntax, TransferSyntax::JpegBaseline);
                    assert!(meta.capabilities(&ReadLimits::default()).pixel_displayable);
                    let got = pixels(&bytes).unwrap();
                    assert_eq!(got.len(), usize::from(columns) * usize::from(rows));
                    for (i, (&p, &r)) in got.iter().zip(&want).enumerate() {
                        if let Some(r) = r {
                            assert_eq!(p, r, "{columns}x{rows} pattern {kind} sample {i}");
                            checked += 1;
                        }
                    }
                    // MONOCHROME1: the reader gives raw gray codes; inversion is in the display
                    // chain.
                    match &mono2 {
                        None => mono2 = Some(got),
                        Some(m) => assert_eq!(m, &got, "MONOCHROME1 raw codes must not change"),
                    }
                }
            }
        }
    }
    assert!(checked > 20_000, "{checked}");
}

#[test]
fn every_even_fragment_split_gives_identical_pixels() {
    // The checkered pattern produces `FF 00` in the entropy data; a 5-byte COM segment after SOI
    // shifts it to a single position, so the split also falls between `FF|00` (COM is skipped, not
    // copied).
    let (columns, rows) = (21u16, 17u16);
    let mut data = encoded(2, columns, rows).1;
    data.splice(2..2, [0xFF, 0xFE, 0x00, 0x03, b'x']);
    assert!(
        data.windows(2)
            .enumerate()
            .any(|(i, w)| i % 2 == 1 && w == [0xFF, 0x00])
    );
    let synth = |_: u16, _: u16, p: &str| synth(columns, rows, p);
    let file_of = |d: &[u8], _: u16, _: u16, n: usize| file_of(d, columns, rows, n);
    let even = jpeg::even(data.clone());
    let whole = pixels(&file_of(&data, 13, 11, 1)).unwrap();
    let (mut inside_ff00, mut ends_in_zero, mut inside_marker) = (0, 0, 0);
    for cut in (2..even.len()).step_by(2) {
        let items = jpeg::items(&[even[..cut].to_vec(), even[cut..].to_vec()]);
        let mut s = synth(13, 11, "MONOCHROME2");
        s.transfer_syntax(BASELINE).pixel_items(items);
        assert_eq!(pixels(&s.build()).unwrap(), whole, "split {cut}");
        inside_ff00 += usize::from(even[cut - 1] == 0xFF && even[cut] == 0);
        ends_in_zero += usize::from(even[cut - 1] == 0);
        inside_marker += usize::from(even[cut - 1] == 0xFF && even[cut] != 0);
    }
    assert!(inside_ff00 > 0, "FF|00 split not tested");
    assert!(
        ends_in_zero > 0,
        "intermediate part ending in zero not tested"
    );
    assert!(inside_marker > 0, "marker split not tested");
    // Many parts: each part 2 bytes.
    let tiny: Vec<Vec<u8>> = even.chunks(2).map(<[u8]>::to_vec).collect();
    let mut s = synth(13, 11, "MONOCHROME2");
    s.transfer_syntax(BASELINE).pixel_items(jpeg::items(&tiny));
    assert_eq!(pixels(&s.build()).unwrap(), whole);
}

#[test]
fn only_a_single_zero_after_eoi_is_dicom_padding() {
    // Odd and even length streams: the last part of the odd one is padded with 00 and accepted.
    let mut odd = None;
    for (columns, rows) in [(13, 11), (16, 9), (8, 8), (24, 8), (5, 3)] {
        let (_, data) = encoded(0, columns, rows);
        assert!(pixels(&file_of(&data, columns, rows, 2)).is_ok());
        if data.len() % 2 == 1 {
            odd = Some((data, columns, rows));
        }
    }
    let (data, columns, rows) = odd.expect("odd-length stream");
    let mut nonzero = data.clone();
    nonzero.push(7);
    let mut s = synth(columns, rows, "MONOCHROME2");
    s.transfer_syntax(BASELINE)
        .pixel_items(jpeg::items(&[nonzero]));
    assert_eq!(
        err(&s.build()),
        DicomError::UnsupportedJpegBaseline("dolgu-bayti")
    );
    let mut two = jpeg::even(data);
    two.extend([0, 0]);
    let mut s = synth(columns, rows, "MONOCHROME2");
    s.transfer_syntax(BASELINE).pixel_items(jpeg::items(&[two]));
    assert_eq!(
        err(&s.build()),
        DicomError::InvalidJpegBaseline("eoi-sonrasi")
    );
}

#[test]
fn every_truncation_with_eoi_is_rejected_by_the_reader() {
    let (_, data) = encoded(0, 13, 11);
    let sos = data.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
    let start = sos + 2 + 8;
    let mut classes = std::collections::BTreeMap::new();
    for k in start..data.len() - 2 {
        let mut cut = data[..k].to_vec();
        cut.extend([0xFF, 0xD9]);
        let e = err(&file_of(&cut, 13, 11, 1 + k % 3));
        assert!(
            matches!(e, DicomError::InvalidJpegBaseline(_)),
            "truncation {k}: {e:?}"
        );
        *classes.entry(e.to_string()).or_insert(0) += 1;
    }
    assert!(!classes.is_empty());
}

#[test]
fn late_errors_after_the_last_block_deliver_no_pixels() {
    let (_, data) = encoded(0, 13, 11);
    let eoi = data.len() - 2;
    // Extra entropy byte (after the last block).
    let mut extra = data.clone();
    extra.insert(eoi, 0x00);
    assert_eq!(
        err(&file_of(&extra, 13, 11, 2)),
        DicomError::InvalidJpegBaseline("fazla-veri")
    );
    // Another marker instead of EOI.
    let mut no_eoi = data.clone();
    no_eoi[eoi + 1] = 0xC4;
    assert!(matches!(
        err(&file_of(&no_eoi, 13, 11, 1)),
        DicomError::InvalidJpegBaseline(_)
    ));
    // The padding bits of the last byte are NOT 1: in this stream it is detected after the last
    // block is written.
    let flat = vec![117u8; 64];
    let mut zero_pad = jpeg50::encode(&flat, 8, 8, &jpeg50::quant());
    let last = zero_pad.len() - 3;
    zero_pad[last] &= 0xFE;
    assert!(matches!(
        err(&file_of(&zero_pad, 8, 8, 1)),
        DicomError::InvalidJpegBaseline(_)
    ));
}

#[test]
fn dicom_metadata_must_agree_with_the_profile_and_the_stream() {
    let (_, data) = encoded(1, 13, 11);
    let items = || jpeg::items(&jpeg::split_even(&data, 2));
    let case = |f: &dyn Fn(&mut Synth)| {
        let mut s = synth(13, 11, "MONOCHROME2");
        s.transfer_syntax(BASELINE).pixel_items(items());
        f(&mut s);
        err(&s.build())
    };
    // Size: swapped (same product) and different.
    assert_eq!(
        case(&|s| {
            s.shape(13, 11, 8, 8, 0);
        }),
        DicomError::InvalidJpegBaseline("boyut-celiskisi")
    );
    assert_eq!(
        case(&|s| {
            s.shape(12, 13, 8, 8, 0);
        }),
        DicomError::InvalidJpegBaseline("boyut-celiskisi")
    );
    assert_eq!(
        case(&|s| {
            s.shape(11, 13, 16, 8, 0);
        }),
        DicomError::UnsupportedJpegBaseline("8-bit-disi")
    );
    assert_eq!(
        case(&|s| {
            s.shape(11, 13, 16, 12, 0);
        }),
        DicomError::UnsupportedJpegBaseline("8-bit-disi")
    );
    assert_eq!(
        case(&|s| {
            s.shape(11, 13, 8, 8, 1);
        }),
        DicomError::UnsupportedJpegBaseline("isaretli")
    );
    assert_eq!(
        case(&|s| {
            s.us(0x0028, 0x0102, 6);
        }),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::HighBit)
    );
    assert_eq!(
        case(&|s| {
            s.us(0x0028, 0x0002, 3);
        }),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::SamplesPerPixel(3))
    );
    assert_eq!(
        case(&|s| {
            s.cs(0x0028, 0x0004, "RGB");
        }),
        // Color photometric with single-sample metadata is a contradiction (previously:
        // Photometric).
        DicomError::InvalidTagValue(lean_dicom::TagId(0x0028, 0x0002))
    );
    // The gray `.50` feature does not open color JPEG; with `jpeg-color` the object is in scope and
    // a CT
    // object is not.
    assert_eq!(
        case(&|s| {
            s.cs(0x0028, 0x0004, "YBR_FULL_422")
                .us(0x0028, 0x0002, 3)
                .us(0x0028, 0x0006, 0);
        }),
        DicomError::UnsupportedColorProfile(if cfg!(feature = "jpeg-color") {
            "sop-sinifi-renk"
        } else {
            "sikistirilmis-renk"
        })
    );
    assert_eq!(
        case(&|s| {
            s.is(0x0028, 0x0008, "2");
        }),
        DicomError::UnsupportedMultiframe { frames: 2 }
    );
    // Out-of-scope metadata does not count as displayable.
    let mut s = synth(13, 11, "MONOCHROME2");
    s.shape(11, 13, 16, 12, 0)
        .transfer_syntax(BASELINE)
        .pixel_items(items());
    let meta = read(&s.build()).unwrap();
    assert!(!meta.capabilities(&ReadLimits::default()).pixel_displayable);
    // Unencapsulated `.50` is corrupt.
    let mut s = synth(13, 11, "MONOCHROME2");
    s.transfer_syntax(BASELINE).pixel_ob(vec![0; 143]);
    assert_eq!(
        err(&s.build()),
        DicomError::InvalidJpegBaseline("kapsullenmemis")
    );
}

#[test]
fn out_of_profile_streams_are_unsupported_and_uid_is_never_guessed() {
    let g = gray(0, 13, 11);
    let q = jpeg50::quant();
    let enc = |v: Variant| jpeg50::encode_variant(&g, 13, 11, &q, v);
    for (v, reason) in [
        (
            Variant {
                restart: Some(2),
                ..Variant::default()
            },
            "restart",
        ),
        (
            Variant {
                sof: 0xC2,
                ..Variant::default()
            },
            "progresif",
        ),
        (
            Variant {
                sof: 0xC1,
                ..Variant::default()
            },
            "genisletilmis-sof1",
        ),
        (
            Variant {
                sof: 0xC3,
                ..Variant::default()
            },
            "kayipsiz",
        ),
        (
            Variant {
                color: true,
                ..Variant::default()
            },
            "renk-cok-bilesen",
        ),
    ] {
        assert_eq!(
            err(&file_of(&enc(v), 13, 11, 1)),
            DicomError::UnsupportedJpegBaseline(reason)
        );
    }
    // Header size differs from DICOM: corrupt.
    let lied = enc(Variant {
        header_size: Some((11, 13)),
        ..Variant::default()
    });
    assert_eq!(
        err(&file_of(&lied, 13, 11, 1)),
        DicomError::InvalidJpegBaseline("boyut-celiskisi")
    );
    // A file with `.51` UID does not count as `.50` (even if the stream is SOF0).
    let mut s = synth(13, 11, "MONOCHROME2");
    s.jpeg_baseline(&enc(Variant::default()), 1)
        .transfer_syntax("1.2.840.10008.1.2.4.51");
    assert_eq!(
        err(&s.build()),
        DicomError::UnsupportedTransferSyntax(TransferSyntax::JpegExtended)
    );
}

#[test]
fn cancel_at_every_poll_point_returns_cancelled_and_no_pixels() {
    let (_, data) = encoded(0, 61, 45);
    let bytes = file_of(&data, 61, 45, 3);
    let polls = Cell::new(0u32);
    let count = || {
        polls.set(polls.get() + 1);
        false
    };
    assert!(run(&bytes, &DecodeControl::new(&count)).is_ok());
    let total = polls.get();
    assert!(total > 10, "{total}");
    for at in 1..=total {
        let n = Cell::new(0u32);
        let stop = || {
            n.set(n.get() + 1);
            n.get() >= at
        };
        let r = run(&bytes, &DecodeControl::new(&stop));
        assert_eq!(r.err(), Some(DicomError::Cancelled), "point {at}/{total}");
    }
}

#[test]
fn compressed_buffer_is_admitted_before_allocation() {
    let (_, data) = encoded(0, 61, 45);
    let bytes = file_of(&data, 61, 45, 3);
    let asked = Cell::new(0u64);
    let refuse = |b: u64| -> Result<Box<dyn ScratchGuard>> {
        asked.set(b);
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::CompressedPixelBytes,
            value: b,
            max: 0,
        })
    };
    let control = DecodeControl {
        cancelled: &|| false,
        scratch: &refuse,
        index: None,
    };
    let e = run(&bytes, &control).unwrap_err();
    assert!(
        matches!(e, DicomError::ResourceLimitExceeded { .. }),
        "{e:?}"
    );
    assert_eq!(asked.get(), jpeg::even(data).len() as u64);
}
