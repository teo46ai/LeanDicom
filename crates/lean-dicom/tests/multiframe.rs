//! Classic multi-frame Native monochrome objects. The frame number is encoded in the pixels:
//! asymmetric synthetic clips; expected values are computed independently in the test (the reader
//! code is not used).
mod support;

use std::cell::Cell;
use std::io::{Cursor, Read, Seek, SeekFrom};

use lean_dicom::error::{GeometryProblem, LimitKind};
use lean_dicom::{
    DecodeControl, DicomError, DicomMetadata, DicomReader, LossyHistory, PixelBuffer, ReadLimits,
};
use support::Synth;

const BYTE_SC: &str = "1.2.840.10008.5.1.4.1.1.7.2";
const WORD_SC: &str = "1.2.840.10008.5.1.4.1.1.7.3";
const XA: &str = "1.2.840.10008.5.1.4.1.1.12.1";
/// (0018,1063) Frame Time, as AT.
const FIP_FRAME_TIME: [u8; 4] = [0x18, 0x00, 0x63, 0x10];
const FIP_VECTOR: [u8; 4] = [0x18, 0x00, 0x65, 0x10];

/// 8-bit value: frame, row, column are asymmetric (a mirrored or transposed read gives a different
/// result).
fn v8(f: u32, r: u32, c: u32) -> u8 {
    (f * 41 + r * 7 + c * 3 + (r * c) % 5) as u8
}
/// 16-bit signed value.
fn v16(f: u32, r: u32, c: u32) -> i16 {
    (f as i32 * 1031 - r as i32 * 17 + c as i32 * 5 - 2000) as i16
}

struct Clip {
    rows: u16,
    cols: u16,
    frames: u32,
}

impl Clip {
    fn bytes8(&self) -> Vec<u8> {
        let mut v = Vec::new();
        for f in 0..self.frames {
            for r in 0..u32::from(self.rows) {
                for c in 0..u32::from(self.cols) {
                    v.push(v8(f, r, c));
                }
            }
        }
        v
    }
    fn bytes16(&self) -> Vec<u8> {
        let mut v = Vec::new();
        for f in 0..self.frames {
            for r in 0..u32::from(self.rows) {
                for c in 0..u32::from(self.cols) {
                    v.extend_from_slice(&v16(f, r, c).to_le_bytes());
                }
            }
        }
        v
    }
    fn base(&self, sop: &str) -> Synth {
        let mut s = Synth::ct();
        s.ui(0x0008, 0x0016, sop)
            .cs(0x0008, 0x0060, "OT")
            .is(0x0028, 0x0008, &self.frames.to_string())
            .raw(0x0028, 0x0009, "AT", FIP_FRAME_TIME.to_vec())
            .ds(0x0018, 0x1063, "83.33");
        s
    }
    fn byte(&self) -> Synth {
        let mut s = self.base(BYTE_SC);
        s.shape(self.rows, self.cols, 8, 8, 0)
            .remove(0x0028, 0x1052)
            .remove(0x0028, 0x1053)
            .pixel_ob(self.bytes8());
        s
    }
    fn word(&self) -> Synth {
        let mut s = self.base(WORD_SC);
        s.shape(self.rows, self.cols, 16, 16, 1)
            .pixel_ow(self.bytes16());
        s
    }
}

fn meta_of(bytes: &[u8]) -> Result<DicomMetadata, DicomError> {
    DicomReader::default()
        .read_metadata_from(Cursor::new(bytes), bytes.len() as u64)
        .map(|(m, _)| m)
}

fn frame_at(bytes: &[u8], frame: u32) -> Result<PixelBuffer, DicomError> {
    let r = DicomReader::default();
    let m = meta_of(bytes)?;
    r.decode_frame_at_controlled(
        Cursor::new(bytes),
        bytes.len() as u64,
        &m,
        frame,
        &DecodeControl::new(&|| false),
    )
    .map(|(f, _)| f.pixels)
}

fn expect8(clip: &Clip, f: u32) -> Vec<u8> {
    (0..u32::from(clip.rows))
        .flat_map(|r| (0..u32::from(clip.cols)).map(move |c| v8(f, r, c)))
        .collect()
}

#[test]
fn byte_clips_odd_and_even_frame_counts_decode_each_frame_in_any_order() {
    // 3×5 = 15 bytes/frame (odd). 5 frames → 75 + 1 padding; 4 frames → 60, no padding.
    for frames in [5u32, 4] {
        let clip = Clip {
            rows: 3,
            cols: 5,
            frames,
        };
        let bytes = clip.byte().build();
        let m = meta_of(&bytes).unwrap();
        assert_eq!(m.multiframe_support(), Ok(()));
        let caps = m.capabilities(&ReadLimits::default());
        assert!(caps.pixel_displayable);
        assert!(
            !caps.measurable && !caps.volume_candidate,
            "no mm/volume from the clip"
        );
        let last = frames - 1;
        let order = [0, frames / 2, last, last, 1, 0, 2, last - 1, frames / 2];
        for f in order {
            match frame_at(&bytes, f).unwrap() {
                PixelBuffer::U8(v) => assert_eq!(v, expect8(&clip, f), "frame {f}/{frames}"),
                other => panic!("U8 was expected: {other:?}"),
            }
        }
    }
}

#[test]
fn word_clip_signed_16_bit_and_monochrome1_keep_raw_values() {
    let clip = Clip {
        rows: 4,
        cols: 3,
        frames: 6,
    };
    for photometric in ["MONOCHROME2", "MONOCHROME1"] {
        let mut s = clip.word();
        s.cs(0x0028, 0x0004, photometric);
        let bytes = s.build();
        for f in [5, 0, 3] {
            let want: Vec<i16> = (0..4)
                .flat_map(|r| (0..3).map(move |c| v16(f, r, c)))
                .collect();
            match frame_at(&bytes, f).unwrap() {
                // MONOCHROME1 raw codes do not change; inversion happens in the display layer
                // (once).
                PixelBuffer::I16(v) => assert_eq!(v, want, "{photometric} frame {f}"),
                other => panic!("I16 was expected: {other:?}"),
            }
        }
    }
}

#[test]
fn single_frame_api_never_silently_picks_the_first_frame() {
    let clip = Clip {
        rows: 3,
        cols: 5,
        frames: 3,
    };
    let bytes = clip.byte().build();
    let m = meta_of(&bytes).unwrap();
    let r = DicomReader::default();
    let e = r
        .decode_frame_from(Cursor::new(&bytes), bytes.len() as u64, &m)
        .unwrap_err();
    assert_eq!(e, DicomError::UnsupportedMultiframe { frames: 3 });
    assert_eq!(
        frame_at(&bytes, 3).unwrap_err(),
        DicomError::FrameIndexOutOfRange {
            frame: 3,
            frames: 3
        }
    );
    assert_eq!(
        frame_at(&bytes, u32::MAX).unwrap_err(),
        DicomError::FrameIndexOutOfRange {
            frame: u32::MAX,
            frames: 3
        }
    );
    // A single-frame object also has only frame 0.
    let single = Synth::ct().build();
    assert!(frame_at(&single, 0).is_ok());
    assert_eq!(
        frame_at(&single, 1).unwrap_err(),
        DicomError::FrameIndexOutOfRange {
            frame: 1,
            frames: 1
        }
    );
}

/// Counts the bytes returned from the source (no BufReader: the reader decodes directly).
struct Counting<'a> {
    inner: Cursor<&'a [u8]>,
    read: &'a Cell<u64>,
}
impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read.set(self.read.get() + n as u64);
        Ok(n)
    }
}
impl Seek for Counting<'_> {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(p)
    }
}

#[test]
fn only_the_target_frame_is_read_from_the_source() {
    let clip = Clip {
        rows: 64,
        cols: 48,
        frames: 40,
    };
    let bytes = clip.word().build();
    let m = meta_of(&bytes).unwrap();
    let read = Cell::new(0);
    let (_, parsed) = DicomReader::default()
        .decode_frame_at_controlled(
            Counting {
                inner: Cursor::new(&bytes),
                read: &read,
            },
            bytes.len() as u64,
            &m,
            17,
            &DecodeControl::new(&|| false),
        )
        .unwrap();
    let frame_bytes = 64 * 48 * 2;
    assert_eq!(parsed, frame_bytes);
    assert_eq!(read.get(), frame_bytes, "only the target frame is read");
    assert!(read.get() * 40 <= bytes.len() as u64);
}

#[test]
fn short_conflicting_or_oversized_data_is_rejected_without_partial_output() {
    let clip = Clip {
        rows: 3,
        cols: 5,
        frames: 5,
    };
    // Declared frame count is more than the data: length contradiction.
    let mut s = clip.byte();
    s.is(0x0028, 0x0008, "6");
    let bytes = s.build();
    assert!(matches!(
        frame_at(&bytes, 0).unwrap_err(),
        DicomError::InvalidPixelLength {
            expected: 90,
            found: 76
        }
    ));
    // File truncated: no frame is published, including the last frame.
    let mut bytes = clip.byte().build();
    bytes.truncate(bytes.len() - 10);
    for f in [0, 4] {
        let e = frame_at(&bytes, f).unwrap_err();
        assert!(
            matches!(e, DicomError::TruncatedData | DicomError::InvalidDicom(_)),
            "{e:?}"
        );
    }
    // Zero and corrupt NumberOfFrames are refused in metadata; a missing tag means a single frame.
    for bad in ["0", "x1", "-3"] {
        let mut s = clip.byte();
        s.is(0x0028, 0x0008, bad);
        assert!(
            matches!(meta_of(&s.build()), Err(DicomError::InvalidTagValue(_))),
            "{bad}"
        );
    }
    let mut s = clip.byte();
    s.remove(0x0028, 0x0008);
    let bytes = s.build();
    let m = meta_of(&bytes).unwrap();
    assert!(!m.is_multiframe() && !m.multiframe.frames_tag_present);
    assert!(matches!(
        frame_at(&bytes, 0).unwrap_err(),
        DicomError::InvalidPixelLength { .. }
    ));
    // The frame limit and the frame byte limit are not raised.
    let limits = ReadLimits {
        max_frames: 4,
        ..ReadLimits::default()
    };
    let bytes = clip.byte().build();
    assert!(matches!(
        DicomReader::new(limits).read_metadata_from(Cursor::new(&bytes), bytes.len() as u64),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::Frames,
            ..
        })
    ));
    let limits = ReadLimits {
        max_decoded_pixel_bytes: 14,
        ..ReadLimits::default()
    };
    let r = DicomReader::new(limits);
    let m = meta_of(&bytes).unwrap();
    assert!(matches!(
        r.decode_frame_at_controlled(
            Cursor::new(&bytes),
            bytes.len() as u64,
            &m,
            0,
            &DecodeControl::new(&|| false)
        ),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            ..
        })
    ));
    // Cancellation: before reading starts.
    assert_eq!(
        DicomReader::default()
            .decode_frame_at_controlled(
                Cursor::new(&bytes),
                bytes.len() as u64,
                &m,
                1,
                &DecodeControl::new(&|| true)
            )
            .unwrap_err(),
        DicomError::Cancelled
    );
}

#[test]
fn out_of_profile_clips_are_rejected_with_an_explicit_reason() {
    let clip = Clip {
        rows: 3,
        cols: 5,
        frames: 4,
    };
    type Tweak = Box<dyn Fn(&mut Synth)>;
    let cases: Vec<(&str, Tweak)> = vec![
        (
            "fonksiyonel-gruplar",
            Box::new(|s| {
                s.raw(0x5200, 0x9229, "SQ", Vec::new());
            }),
        ),
        (
            "cok-boyutlu",
            Box::new(|s| {
                s.raw(0x0020, 0x9222, "SQ", Vec::new());
            }),
        ),
        (
            "maske-cikarma",
            Box::new(|s| {
                s.raw(0x0028, 0x6100, "SQ", Vec::new());
            }),
        ),
        (
            "sop-sinifi",
            Box::new(|s| {
                s.ui(0x0008, 0x0016, support::CT_SOP_CLASS);
            }),
        ),
        (
            "renk",
            Box::new(|s| {
                s.cs(0x0028, 0x0004, "RGB");
            }),
        ),
        (
            "palet",
            Box::new(|s| {
                s.cs(0x0028, 0x0004, "PALETTE COLOR");
            }),
        ),
        (
            "kare-artim-isaretcisi-eksik",
            Box::new(|s| {
                s.remove(0x0028, 0x0009);
            }),
        ),
        (
            "zamanlama-profili",
            Box::new(|s| {
                // NM Slice Vector: a different axis.
                s.raw(0x0028, 0x0009, "AT", vec![0x54, 0x00, 0x80, 0x00]);
            }),
        ),
        (
            "zamanlama-profili",
            Box::new(|s| {
                let mut two = FIP_FRAME_TIME.to_vec();
                two.extend_from_slice(&FIP_VECTOR);
                s.raw(0x0028, 0x0009, "AT", two);
            }),
        ),
        (
            "zaman-vektoru",
            Box::new(|s| {
                s.raw(0x0028, 0x0009, "AT", FIP_VECTOR.to_vec())
                    .ds(0x0018, 0x1065, "0\\33\\33");
            }),
        ),
        (
            "kare-suresi",
            Box::new(|s| {
                s.ds(0x0018, 0x1063, "-5");
            }),
        ),
        (
            "sikistirilmis-cok-kare",
            Box::new(|s| {
                s.rle(false);
            }),
        ),
    ];
    for (want, edit) in cases {
        let mut s = clip.byte();
        edit(&mut s);
        let bytes = s.build();
        let m = meta_of(&bytes).unwrap();
        assert_eq!(m.multiframe_support(), Err(want), "{want}");
        assert!(
            !m.capabilities(&ReadLimits::default()).pixel_displayable,
            "{want}"
        );
        assert_eq!(
            frame_at(&bytes, 1).unwrap_err(),
            DicomError::UnsupportedMultiframeProfile(want),
            "{want}"
        );
    }
    // Valid Frame Time Vector (first value 0) accepted; XA 16-bit accepted.
    let mut s = clip.byte();
    s.raw(0x0028, 0x0009, "AT", FIP_VECTOR.to_vec())
        .ds(0x0018, 0x1065, "0\\33\\33\\34");
    assert_eq!(meta_of(&s.build()).unwrap().multiframe_support(), Ok(()));
    let mut s = clip.word();
    s.ui(0x0008, 0x0016, XA);
    assert_eq!(meta_of(&s.build()).unwrap().multiframe_support(), Ok(()));
    // Byte SC cannot be 16 bit.
    let mut s = clip.word();
    s.ui(0x0008, 0x0016, BYTE_SC);
    assert_eq!(
        meta_of(&s.build()).unwrap().multiframe_support(),
        Err("bit-derinligi")
    );
}

#[test]
fn clip_geometry_is_never_used_for_millimetres_or_directions() {
    // Synth::ct() carries IPP/IOP/PixelSpacing; even so, no plane is built for multi-frame.
    let clip = Clip {
        rows: 3,
        cols: 5,
        frames: 2,
    };
    let m = meta_of(&clip.byte().build()).unwrap();
    assert!(m.geometry.image_position_patient.is_some());
    assert_eq!(
        lean_dicom::image_plane(&m).unwrap_err(),
        DicomError::InvalidGeometry(GeometryProblem::Multiframe)
    );
}

#[test]
fn lossy_image_compression_is_read_without_inventing_a_method() {
    let clip = Clip {
        rows: 3,
        cols: 5,
        frames: 2,
    };
    let lossy = |v: Option<&str>| {
        let mut s = clip.byte();
        if let Some(v) = v {
            s.cs(0x0028, 0x2110, v);
        }
        meta_of(&s.build()).unwrap().lossy_history
    };
    assert_eq!(lossy(None), LossyHistory::Absent);
    assert_eq!(lossy(Some("00")), LossyHistory::DeclaredNone);
    assert_eq!(lossy(Some("01")), LossyHistory::Lossy);
    assert_eq!(lossy(Some("9")), LossyHistory::Malformed);
    let single = |v: &str| {
        let mut s = Synth::ct();
        s.cs(0x0028, 0x2110, v);
        meta_of(&s.build()).unwrap().lossy_history
    };
    assert_eq!(single("01"), LossyHistory::Lossy);
}

/// A single frame whose calibration and geometry lie in functional groups (an Enhanced object). The
/// groups are not read: the pixels can be shown, but nothing stands in for the missing values.
#[test]
fn a_single_frame_with_functional_groups_gets_no_calibration_geometry_or_volume() {
    let mut s = Synth::ct();
    s.raw(0x5200, 0x9229, "SQ", Vec::new());
    for (g, e) in [
        (0x20, 0x32),
        (0x20, 0x37),
        (0x28, 0x30),
        (0x28, 0x1052),
        (0x28, 0x1053),
    ] {
        s.remove(g, e);
    }
    let m = meta_of(&s.build()).unwrap();
    let c = m.capabilities(&ReadLimits::default());
    assert!(m.multiframe.functional_groups && c.pixel_displayable);
    assert_eq!(m.calibration.rescale(), Ok(None));
    assert!(m.geometry.pixel_spacing.is_none());
    assert!(!c.measurable && !c.volume_candidate);
}
