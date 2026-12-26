//! Native 8-bit color (RGB, YBR_FULL, YBR_FULL_422) narrow profile. Expected values are generated
//! independently in the test: raw RGB exactly, a separate f64 reference for YBR, and
//! hand-calculated constants (the reader code is not used).
mod support;

use std::cell::Cell;
use std::io::{Cursor, Read, Seek, SeekFrom};

use lean_dicom::color::{ColorLayout, ColorSource, convert_frame};
use lean_dicom::error::{GeometryProblem, LimitKind, TagId};
use lean_dicom::{
    DecodeControl, DicomError, DicomMetadata, DicomReader, PixelBuffer, ReadLimits, image_plane,
};
use support::Synth;

const SC: &str = "1.2.840.10008.5.1.4.1.1.7";
const US: &str = "1.2.840.10008.5.1.4.1.1.6.1";
const US_MF: &str = "1.2.840.10008.5.1.4.1.1.3.1";
const TC_MF: &str = "1.2.840.10008.5.1.4.1.1.7.4";
const FIP_FRAME_TIME: [u8; 4] = [0x18, 0x00, 0x63, 0x10];

/// Asymmetric color chart (3 rows × 4 columns): pure channels, black, white, mid gray, saturated
/// and mixed.
const CARD: [[u8; 3]; 12] = [
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [0, 0, 0],
    [255, 255, 255],
    [128, 128, 128],
    [255, 128, 0],
    [0, 200, 255],
    [255, 0, 255],
    [255, 255, 0],
    [37, 91, 173],
    [250, 5, 128],
];
const ROWS: u16 = 3;
const COLS: u16 = 4;

fn round_clamp(v: f64) -> u8 {
    (v + 0.5).floor().clamp(0.0, 255.0) as u8
}
/// Separate f64 reference (PS3.3 C.7.6.3.1.2, full range).
fn ref_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let (y, cb, cr) = (f64::from(y), f64::from(cb) - 128.0, f64::from(cr) - 128.0);
    [
        round_clamp(y + 1.402 * cr),
        round_clamp(y - 0.344136 * cb - 0.714136 * cr),
        round_clamp(y + 1.772 * cb),
    ]
}
fn ref_ybr(p: [u8; 3]) -> [u8; 3] {
    let (r, g, b) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
    [
        round_clamp(0.299 * r + 0.587 * g + 0.114 * b),
        round_clamp(-0.168736 * r - 0.331264 * g + 0.5 * b + 128.0),
        round_clamp(0.5 * r - 0.418688 * g - 0.081312 * b + 128.0),
    ]
}

fn interleaved(px: &[[u8; 3]]) -> Vec<u8> {
    px.iter().flatten().copied().collect()
}
fn planar(px: &[[u8; 3]]) -> Vec<u8> {
    (0..3).flat_map(|k| px.iter().map(move |p| p[k])).collect()
}

fn color(sop: &str, rows: u16, cols: u16, photo: &str, planar: u16, pixels: Vec<u8>) -> Synth {
    let mut s = Synth::ct();
    s.ui(0x0008, 0x0016, sop)
        .cs(0x0008, 0x0060, "OT")
        .shape(rows, cols, 8, 8, 0)
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .cs(0x0028, 0x0004, photo)
        .us(0x0028, 0x0002, 3)
        .us(0x0028, 0x0006, planar)
        .pixel_ob(pixels);
    s
}
fn multi(s: &mut Synth, frames: u32) -> &mut Synth {
    s.is(0x0028, 0x0008, &frames.to_string())
        .raw(0x0028, 0x0009, "AT", FIP_FRAME_TIME.to_vec())
        .ds(0x0018, 0x1063, "33.3")
}

fn meta_of(bytes: &[u8]) -> Result<DicomMetadata, DicomError> {
    DicomReader::default()
        .read_metadata_from(Cursor::new(bytes), bytes.len() as u64)
        .map(|(m, _)| m)
}
fn frame_at(bytes: &[u8], frame: u32) -> Result<Vec<u8>, DicomError> {
    let m = meta_of(bytes)?;
    let (f, _) = DicomReader::default().decode_frame_at_controlled(
        Cursor::new(bytes),
        bytes.len() as u64,
        &m,
        frame,
        &DecodeControl::new(&|| false),
    )?;
    assert!(f.format.is_color());
    match f.pixels {
        PixelBuffer::Rgb8(v) => Ok(v),
        other => panic!("not a color buffer: {}", other.len()),
    }
}

#[test]
fn rgb_planar_0_and_1_give_the_card_exactly() {
    let p0 = color(SC, ROWS, COLS, "RGB", 0, interleaved(&CARD)).build();
    let p1 = color(SC, ROWS, COLS, "RGB", 1, planar(&CARD)).build();
    let want = interleaved(&CARD);
    assert_eq!(frame_at(&p0, 0).unwrap(), want);
    assert_eq!(frame_at(&p1, 0).unwrap(), want);
    let m = meta_of(&p0).unwrap();
    let caps = m.capabilities(&ReadLimits::default());
    assert!(caps.pixel_displayable);
    assert!(
        !caps.volume_candidate,
        "a color object cannot be a volume candidate"
    );
}

#[test]
fn ybr_full_constants_and_f64_reference() {
    // Hand-calculated constants: clipped extremes and mid gray.
    let cases: [([u8; 3], [u8; 3]); 4] = [
        ([255, 255, 255], [255, 121, 255]),
        ([0, 0, 0], [0, 135, 0]),
        ([128, 128, 128], [128, 128, 128]),
        ([76, 85, 255], [254, 0, 0]),
    ];
    let layout = ColorLayout {
        source: ColorSource::YbrFull,
        planar: false,
    };
    for (ybr, want) in cases {
        assert_eq!(convert_frame(&ybr, layout, 1).unwrap(), want, "{ybr:?}");
    }
    // Not all 2^24 inputs; the largest difference against the f64 reference, each channel 0..=255
    // in steps of 3.
    let mut worst = 0u8;
    for y in (0..=255u8).step_by(3) {
        for cb in (0..=255u8).step_by(3) {
            for cr in (0..=255u8).step_by(3) {
                let got = lean_dicom::color::ybr_full_to_rgb(y, cb, cr);
                let r = ref_rgb(y, cb, cr);
                for k in 0..3 {
                    worst = worst.max(got[k].abs_diff(r[k]));
                }
            }
        }
    }
    // 16-bit fractional coefficients: at most 1 code difference from f64 is expected at the
    // rounding boundary.
    assert!(worst <= 1, "difference from the f64 reference {worst}");
    eprintln!("largest YBR_FULL difference from the f64 reference: {worst}");
}

#[test]
fn ybr_full_planar_0_and_1_match_and_stay_near_the_source_card() {
    let ybr: Vec<[u8; 3]> = CARD.iter().map(|&p| ref_ybr(p)).collect();
    let want: Vec<u8> = ybr.iter().flat_map(|q| ref_rgb(q[0], q[1], q[2])).collect();
    let p0 = color(SC, ROWS, COLS, "YBR_FULL", 0, interleaved(&ybr)).build();
    let p1 = color(SC, ROWS, COLS, "YBR_FULL", 1, planar(&ybr)).build();
    let a = frame_at(&p0, 0).unwrap();
    let b = frame_at(&p1, 0).unwrap();
    assert_eq!(a, b, "planar 0 and 1 must give the same pixel");
    let vs_ref = a.iter().zip(&want).map(|(x, y)| x.abs_diff(*y)).max();
    assert!(vs_ref <= Some(1), "f64 reference: {vs_ref:?}");
    // Bit equality with the source RGB is not expected (YBR 8-bit quantization); the difference is
    // small and is printed.
    let vs_src = a
        .iter()
        .zip(interleaved(&CARD))
        .map(|(x, y)| x.abs_diff(y))
        .max()
        .unwrap();
    assert!(vs_src <= 2, "difference from source card {vs_src}");
    eprintln!("YBR_FULL chart: f64 reference {vs_ref:?}, source RGB {vs_src}");
}

#[test]
fn ybr_full_422_shares_chroma_in_pairs_and_restarts_each_row() {
    // Each row has two pairs: (Y1 Y2 Cb Cr). The rows carry different chroma.
    let rows: [[u8; 8]; 3] = [
        [10, 200, 90, 170, 50, 60, 128, 128],
        [220, 30, 200, 60, 128, 129, 20, 240],
        [0, 255, 255, 0, 77, 177, 140, 110],
    ];
    let raw: Vec<u8> = rows.iter().flatten().copied().collect();
    let mut want = Vec::new();
    for r in &rows {
        for pair in r.chunks(4) {
            want.extend(ref_rgb(pair[0], pair[2], pair[3]));
            want.extend(ref_rgb(pair[1], pair[2], pair[3]));
        }
    }
    let bytes = color(SC, 3, 4, "YBR_FULL_422", 0, raw.clone()).build();
    let got = frame_at(&bytes, 0).unwrap();
    let worst = got.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(1), "{worst:?}");
    // Two neighbors share the same chroma; their colors differ because Y differs.
    assert_ne!(got[0..3], got[3..6]);
    // The first pair of row 2 uses its own chroma (not that of the last pair of row 1).
    assert_eq!(got[12..15].to_vec(), ref_rgb(220, 200, 60).to_vec());
    // Raw length Rows × Columns × 2.
    assert_eq!(raw.len(), 3 * 4 * 2);
}

#[test]
fn multiframe_rgb_with_odd_frame_bytes_reads_only_the_target_frame() {
    // 3×5 RGB = 45 bytes/frame (single). 5 frames → 225 + 1 padding (only at the end).
    let px = |f: u32, r: u32, c: u32| -> [u8; 3] {
        [
            (f * 41 + r * 7 + c * 3) as u8,
            (255 - f * 13 - r * 5 - c) as u8,
            ((f * 29 + r * c * 11) % 256) as u8,
        ]
    };
    let frame = |f: u32| -> Vec<[u8; 3]> {
        (0..3)
            .flat_map(|r| (0..5).map(move |c| px(f, r, c)))
            .collect()
    };
    let all: Vec<u8> = (0..5).flat_map(|f| interleaved(&frame(f))).collect();
    assert_eq!(all.len() % 2, 1);
    let mut s = color(TC_MF, 3, 5, "RGB", 0, all);
    multi(&mut s, 5);
    let bytes = s.build();
    assert_eq!(meta_of(&bytes).unwrap().multiframe_support(), Ok(()));
    for f in [0, 2, 4, 1, 3] {
        assert_eq!(
            frame_at(&bytes, f).unwrap(),
            interleaved(&frame(f)),
            "frame {f}"
        );
    }
    assert_eq!(
        frame_at(&bytes, 5).unwrap_err(),
        DicomError::FrameIndexOutOfRange {
            frame: 5,
            frames: 5
        }
    );
    // Target frame only: pixel bytes read = 45.
    let m = meta_of(&bytes).unwrap();
    let px_off = m.file.pixel_data.unwrap().value_offset;
    let counter = Counting {
        inner: Cursor::new(bytes.as_slice()),
        read_from: px_off,
        bytes: Cell::new(0),
    };
    let (_, raw) = DicomReader::default()
        .decode_frame_at_controlled(
            counter,
            bytes.len() as u64,
            &m,
            3,
            &DecodeControl::new(&|| false),
        )
        .unwrap();
    assert_eq!(raw, 45);
    // The single-frame API does not silently pick a frame from a multi-frame object.
    assert_eq!(
        DicomReader::default()
            .decode_frame_from(Cursor::new(&bytes), bytes.len() as u64, &m)
            .unwrap_err(),
        DicomError::UnsupportedMultiframe { frames: 5 }
    );
}

#[test]
fn us_multiframe_planar_frames_keep_plane_and_frame_boundaries() {
    // US MF, RGB planar 1, 2×3, 3 frames: in each frame the R(6), G(6), B(6) planes.
    let frame = |f: u8| -> Vec<[u8; 3]> {
        (0..6u8)
            .map(|i| [f * 50 + i, 200 - f * 10 - i, i * 30 + f])
            .collect()
    };
    let all: Vec<u8> = (0..3).flat_map(|f| planar(&frame(f))).collect();
    let mut s = color(US_MF, 2, 3, "RGB", 1, all);
    multi(&mut s, 3);
    let bytes = s.build();
    for f in 0..3u8 {
        assert_eq!(
            frame_at(&bytes, u32::from(f)).unwrap(),
            interleaved(&frame(f)),
            "frame {f}"
        );
    }
    // US YBR_FULL planar 1 multi-frame.
    let ybr: Vec<[u8; 3]> = frame(1).iter().map(|&p| ref_ybr(p)).collect();
    let all: Vec<u8> = [planar(&ybr), planar(&ybr)].concat();
    let mut s = color(US_MF, 2, 3, "YBR_FULL", 1, all);
    multi(&mut s, 2);
    let got = frame_at(&s.build(), 1).unwrap();
    let want: Vec<u8> = ybr.iter().flat_map(|q| ref_rgb(q[0], q[1], q[2])).collect();
    assert!(got.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) <= 1));
}

#[test]
fn ultrasound_never_gets_mm_from_pixel_spacing() {
    // Synth::ct() carries PixelSpacing, IPP and IOP; for US, still no plane/mm is set.
    let bytes = color(US, ROWS, COLS, "RGB", 0, interleaved(&CARD)).build();
    let m = meta_of(&bytes).unwrap();
    assert!(m.is_ultrasound());
    assert_eq!(
        image_plane(&m).unwrap_err(),
        DicomError::InvalidGeometry(GeometryProblem::Ultrasound)
    );
    assert_eq!(frame_at(&bytes, 0).unwrap(), interleaved(&CARD));
}

type Tweak = Box<dyn Fn(&mut Synth)>;

#[test]
fn out_of_scope_color_objects_are_rejected_with_their_own_reason() {
    let card = interleaved(&CARD);
    let cases: Vec<(&'static str, Tweak)> = vec![
        (
            "ybr-partial",
            Box::new(|s| {
                s.cs(0x0028, 0x0004, "YBR_PARTIAL_422");
            }),
        ),
        (
            "ybr-ict-rct",
            Box::new(|s| {
                s.cs(0x0028, 0x0004, "YBR_RCT");
            }),
        ),
        (
            "16-bit-renk",
            Box::new(|s| {
                s.shape(ROWS, COLS, 16, 16, 0);
            }),
        ),
        (
            "bit-derinligi",
            Box::new(|s| {
                s.shape(ROWS, COLS, 8, 7, 0);
            }),
        ),
        (
            "isaretli-renk",
            Box::new(|s| {
                s.us(0x0028, 0x0103, 1);
            }),
        ),
        (
            "icc-profili",
            Box::new(|s| {
                s.raw(0x0028, 0x2000, "OB", vec![0; 8]);
            }),
        ),
        (
            "sop-sinifi-renk",
            Box::new(|s| {
                s.ui(0x0008, 0x0016, support::CT_SOP_CLASS);
            }),
        ),
        (
            "us-ybr-planar",
            Box::new(|s| {
                s.ui(0x0008, 0x0016, US).cs(0x0028, 0x0004, "YBR_FULL");
            }),
        ),
        (
            "planar-profili",
            Box::new(|s| {
                s.ui(0x0008, 0x0016, TC_MF).us(0x0028, 0x0006, 1);
            }),
        ),
        (
            "renk-profili",
            Box::new(|s| {
                s.ui(0x0008, 0x0016, TC_MF).cs(0x0028, 0x0004, "YBR_FULL");
            }),
        ),
        (
            "sop-cok-kare",
            Box::new(|s| {
                s.is(0x0028, 0x0008, "2");
            }),
        ),
        (
            "422-tek-genislik",
            Box::new(|s| {
                s.cs(0x0028, 0x0004, "YBR_FULL_422")
                    .shape(2, 3, 8, 8, 0)
                    .pixel_ob(vec![0; 12]);
            }),
        ),
        (
            // RLE has no subsampled components; the other RLE layouts are in `color_compressed`.
            "rle-422",
            Box::new(|s| {
                s.cs(0x0028, 0x0004, "YBR_FULL_422").rle(false);
            }),
        ),
    ];
    for (want, tweak) in cases {
        let mut s = color(SC, ROWS, COLS, "RGB", 0, card.clone());
        tweak(&mut s);
        let bytes = s.build();
        let m = meta_of(&bytes).unwrap();
        assert_eq!(
            m.color_support(),
            Err(DicomError::UnsupportedColorProfile(want)),
            "{want}"
        );
        assert!(
            !m.capabilities(&ReadLimits::default()).pixel_displayable,
            "{want}"
        );
        assert_eq!(
            frame_at(&bytes, 0).unwrap_err(),
            DicomError::UnsupportedColorProfile(want),
            "{want}"
        );
    }
    // Multi-frame structure/timing rules apply unchanged.
    let mut s = color(
        TC_MF,
        ROWS,
        COLS,
        "RGB",
        0,
        [card.clone(), card.clone()].concat(),
    );
    s.is(0x0028, 0x0008, "2");
    assert_eq!(
        frame_at(&s.build(), 1).unwrap_err(),
        DicomError::UnsupportedColorProfile("kare-artim-isaretcisi-eksik")
    );
    let mut s = color(
        TC_MF,
        ROWS,
        COLS,
        "RGB",
        0,
        [card.clone(), card.clone()].concat(),
    );
    multi(&mut s, 2).raw(0x5200, 0x9229, "SQ", Vec::new());
    assert_eq!(
        meta_of(&s.build()).unwrap().color_support(),
        Err(DicomError::UnsupportedColorProfile("fonksiyonel-gruplar"))
    );
}

#[test]
fn malformed_color_metadata_and_lengths_are_not_out_of_scope() {
    let card = interleaved(&CARD);
    let planar_tag = TagId(0x0028, 0x0006);
    let mut s = color(SC, ROWS, COLS, "RGB", 0, card.clone());
    s.remove(0x0028, 0x0006);
    assert_eq!(
        frame_at(&s.build(), 0).unwrap_err(),
        DicomError::MissingRequiredTag(planar_tag)
    );
    let mut s = color(SC, ROWS, COLS, "RGB", 2, card.clone());
    assert_eq!(
        frame_at(&s.build(), 0).unwrap_err(),
        DicomError::InvalidTagValue(planar_tag)
    );
    s.cs(0x0028, 0x0004, "YBR_FULL_422")
        .us(0x0028, 0x0006, 1)
        .pixel_ob(vec![0; 24]);
    assert_eq!(
        frame_at(&s.build(), 0).unwrap_err(),
        DicomError::InvalidTagValue(planar_tag),
        "422 only with planar 0"
    );
    let mut s = color(SC, ROWS, COLS, "RGB", 0, card.clone());
    s.us(0x0028, 0x0002, 1);
    assert_eq!(
        frame_at(&s.build(), 0).unwrap_err(),
        DicomError::InvalidTagValue(TagId(0x0028, 0x0002))
    );
    // Wrong length (one pixel missing).
    let s = color(SC, ROWS, COLS, "RGB", 0, card[..card.len() - 3].to_vec());
    assert_eq!(
        frame_at(&s.build(), 0).unwrap_err(),
        DicomError::InvalidPixelLength {
            expected: 36,
            found: 34
        }
    );
    // Short file: the value runs past the end of the file.
    let bytes = color(SC, ROWS, COLS, "RGB", 0, card.clone()).build();
    let cut = &bytes[..bytes.len() - 10];
    let m = meta_of(&bytes).unwrap();
    let mut short = m.clone();
    short.file.file_size = cut.len() as u64;
    assert_eq!(
        DicomReader::default()
            .decode_frame_at_controlled(
                Cursor::new(cut),
                cut.len() as u64,
                &short,
                0,
                &DecodeControl::new(&|| false),
            )
            .unwrap_err(),
        DicomError::TruncatedData
    );
}

#[test]
fn budget_overflow_and_cancel_are_typed() {
    let bytes = color(SC, ROWS, COLS, "RGB", 0, interleaved(&CARD)).build();
    let m = meta_of(&bytes).unwrap();
    // Below the decoded byte limit (36): no allocation, typed refusal.
    let small = ReadLimits {
        max_decoded_pixel_bytes: 35,
        ..ReadLimits::default()
    };
    let err = DicomReader::new(small)
        .decode_frame_at_controlled(
            Cursor::new(&bytes),
            bytes.len() as u64,
            &m,
            0,
            &DecodeControl::new(&|| false),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            DicomError::ResourceLimitExceeded {
                limit: LimitKind::DecodedPixelBytes,
                ..
            }
        ),
        "{err:?}"
    );
    // Cancellation: no partial output.
    assert_eq!(
        DicomReader::default()
            .decode_frame_at_controlled(
                Cursor::new(&bytes),
                bytes.len() as u64,
                &m,
                0,
                &DecodeControl::new(&|| true),
            )
            .unwrap_err(),
        DicomError::Cancelled
    );
    // Overflow: the size product (u16 × u16 × 3 × frames) is checked.
    let layout = ColorLayout {
        source: ColorSource::Rgb,
        planar: false,
    };
    assert!(convert_frame(&[], layout, usize::MAX).is_err());
}

#[test]
fn converter_covers_layouts_without_a_matching_iod() {
    // For multi-frame YBR_FULL planar 0 there is no IOD in the profile (US: planar 1, True Color:
    // RGB); the layout is tested at the converter level.
    let ybr: Vec<[u8; 3]> = CARD.iter().map(|&p| ref_ybr(p)).collect();
    let layout = ColorLayout {
        source: ColorSource::YbrFull,
        planar: false,
    };
    let got = convert_frame(&interleaved(&ybr), layout, CARD.len()).unwrap();
    let want: Vec<u8> = ybr.iter().flat_map(|q| ref_rgb(q[0], q[1], q[2])).collect();
    assert!(got.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) <= 1));
    assert_eq!(
        convert_frame(&[1, 2, 3], layout, 2).unwrap_err(),
        DicomError::InvalidPixelLength {
            expected: 6,
            found: 3
        }
    );
}

#[test]
fn gray_multiframe_sop_with_color_photometric_keeps_the_10e_reason() {
    let mut s = color(
        "1.2.840.10008.5.1.4.1.1.7.2",
        ROWS,
        COLS,
        "RGB",
        0,
        [interleaved(&CARD), interleaved(&CARD)].concat(),
    );
    multi(&mut s, 2).us(0x0028, 0x0002, 1);
    let m = meta_of(&s.build()).unwrap();
    assert!(!m.color_route());
    assert_eq!(m.multiframe_support(), Err("renk"));
}

/// Counts the bytes read after the pixel offset.
struct Counting<'a> {
    inner: Cursor<&'a [u8]>,
    read_from: u64,
    bytes: Cell<u64>,
}
impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let at = self.inner.position();
        let n = self.inner.read(buf)?;
        if at >= self.read_from {
            self.bytes.set(self.bytes.get() + n as u64);
        }
        assert!(self.bytes.get() <= 45, "read outside the target frame");
        Ok(n)
    }
}
impl Seek for Counting<'_> {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(p)
    }
}
