//! JPEG-LS and JPEG 2000 objects through the reader. Encoders: CharLS and OpenJPEG; the expected
//! values are the pictures the streams were made from (`support::streams`).
#![cfg(all(feature = "jpeg-ls", feature = "jpeg-2000"))]

mod support;

use std::sync::{Arc, Mutex};

use lean_dicom::{
    DecodeControl, DicomError, DicomReader, FrameIndex, FrameIndexStore, PixelBuffer,
    TransferSyntax,
};
use support::streams::{J2K, J2K_LOSSLESS, JLS, JLS_NEAR, Stream, color, gray, streams};
use support::{Synth, clip_items, pad};

const SC: &str = "1.2.840.10008.5.1.4.1.1.7";
const US: &str = "1.2.840.10008.5.1.4.1.1.6.1";
const US_MF: &str = "1.2.840.10008.5.1.4.1.1.3.1";
const TC_MF: &str = "1.2.840.10008.5.1.4.1.1.7.4";
const XA: &str = "1.2.840.10008.5.1.4.1.1.12.1";
const CT: &str = "1.2.840.10008.5.1.4.1.1.2";

fn one(name: &str) -> Stream {
    streams(name).remove(0)
}

fn timing(s: &mut Synth, frames: usize) {
    s.is(0x0028, 0x0008, &frames.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, "40");
}

fn object(sop: &str, uid: &str, v: &[Stream]) -> Synth {
    let f = &v[0];
    let mut s = Synth::ct();
    let allocated = if f.bits == 8 { 8 } else { 16 };
    s.ui(0x0008, 0x0016, sop).shape(
        f.height as u16,
        f.width as u16,
        allocated,
        f.bits as u16,
        u16::from(f.signed),
    );
    if f.components == 3 {
        s.cs(0x0028, 0x0004, "RGB")
            .us(0x0028, 0x0002, 3)
            .us(0x0028, 0x0006, 0)
            .remove(0x0028, 0x1052)
            .remove(0x0028, 0x1053);
    }
    if v.len() > 1 {
        timing(&mut s, v.len());
    }
    let parts: Vec<_> = v.iter().map(|f| vec![pad(f.data.clone(), 0)]).collect();
    s.ts = uid.into();
    s.pixel_items(clip_items(&parts, v.len() > 1));
    s
}

fn frame_with(
    bytes: &[u8],
    f: u32,
    control: &DecodeControl<'_>,
) -> Result<(PixelBuffer, u64), DicomError> {
    let meta = support::read(bytes).expect("metadata");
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
    r.map(|(d, read)| (d.pixels, read))
}

fn frame(bytes: &[u8], f: u32) -> Result<PixelBuffer, DicomError> {
    frame_with(bytes, f, &DecodeControl::new(&|| false)).map(|r| r.0)
}

fn stored(p: &PixelBuffer) -> Vec<i32> {
    (0..p.len()).map(|i| p.get(i).unwrap()).collect()
}

fn rgb(p: PixelBuffer) -> Vec<u8> {
    match p {
        PixelBuffer::Rgb8(v) => v,
        _ => panic!("not color"),
    }
}

fn why(r: Result<PixelBuffer, DicomError>) -> &'static str {
    match r.map(|_| ()) {
        Err(
            DicomError::InvalidCodestream(r)
            | DicomError::UnsupportedCodestream(r)
            | DicomError::UnsupportedColorProfile(r)
            | DicomError::UnsupportedMultiframeProfile(r),
        ) => r,
        other => panic!("{other:?}"),
    }
}

#[test]
fn lossless_gray_equals_the_picture_in_every_depth_and_sign() {
    for (codec, uid) in [("jls", JLS), ("j2k", J2K_LOSSLESS)] {
        for kind in ["8u", "10u", "12u", "12s", "14s", "16u", "16s"] {
            let s = one(&format!("{codec}-{kind}"));
            let want = gray(s.width, s.height, s.bits, s.signed, 0);
            let got = frame(&object(CT, uid, &[s]).build(), 0).unwrap();
            assert_eq!(stored(&got), want, "{codec} {kind}");
        }
    }
    let s = one("j2k-tiles");
    let want = gray(s.width, s.height, 8, false, 0);
    assert_eq!(
        stored(&frame(&object(CT, J2K_LOSSLESS, &[s]).build(), 0).unwrap()),
        want
    );
}

#[test]
fn padding_rescale_and_inversion_see_the_same_values_as_native() {
    for (name, uid) in [("jls-12s", JLS), ("j2k-12s", J2K_LOSSLESS)] {
        let s = one(name);
        let raw: Vec<u8> = gray(s.width, s.height, 12, true, 0)
            .iter()
            .flat_map(|v| (*v as i16).to_le_bytes())
            .collect();
        let mut packed = object(CT, uid, &[s]);
        packed
            .cs(0x0028, 0x0004, "MONOCHROME1")
            .ss(0x0028, 0x0120, -2048);
        let mut native = packed.clone();
        native.ts = support::EXPLICIT_LE.into();
        native.pixel_ow(raw);
        let (a, b) = (
            support::decode(&packed.build()).unwrap(),
            support::decode(&native.build()).unwrap(),
        );
        assert_eq!(a.1, b.1, "{name}");
        assert_eq!(a.0.calibration, b.0.calibration);
        assert!(a.1.format.needs_inversion());
    }
}

#[test]
fn lossy_streams_stay_within_the_error_their_reference_decoder_has() {
    for (name, uid) in [
        ("jls-near3", JLS_NEAR),
        ("j2k-97", J2K),
        ("j2k-cut", J2K),
        // A reversible stream under the general UID.
        ("j2k-12u", J2K),
        ("jls-12u", JLS_NEAR),
    ] {
        let s = one(name);
        let want = gray(s.width, s.height, s.bits, false, 0);
        let most = s.most;
        let bytes = object(CT, uid, &[s]).build();
        let got = stored(&frame(&bytes, 0).unwrap());
        let off = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).max();
        // One more for the rounding of the two irreversible decoders.
        let slack = i32::from(name == "j2k-97");
        assert!(off.unwrap() <= most + slack, "{name}: {off:?} of {most}");
        let ts = support::read(&bytes).unwrap().file.transfer_syntax;
        assert!(ts.lossy() && ts.pixel_codec().unwrap().lossy());
    }
    assert!(
        !TransferSyntax::from_uid(JLS).lossy() && !TransferSyntax::from_uid(J2K_LOSSLESS).lossy()
    );
}

#[test]
fn a_uid_that_promises_lossless_is_checked_against_the_stream() {
    let of = |uid: &str, name: &str| why(frame(&object(CT, uid, &[one(name)]).build(), 0));
    assert_eq!(of(JLS, "jls-near3"), "near-kayipsiz-uid");
    assert_eq!(of(J2K_LOSSLESS, "j2k-97"), "kayipli-kayipsiz-uid");
    assert_eq!(of(JLS_NEAR, "jls-near-signed"), "isaretli-near");
    // The other family under the UID.
    assert_eq!(of(JLS, "j2k-12u"), "soi");
    assert_eq!(of(J2K_LOSSLESS, "jls-12u"), "soc");
}

#[test]
fn what_the_data_set_says_must_fit_the_stream() {
    for (codec, uid) in [("jls", JLS), ("j2k", J2K_LOSSLESS)] {
        let make = |name: &str| object(CT, uid, &[one(&format!("{codec}-{name}"))]);
        let run = |s: &mut Synth| frame(&s.build(), 0);
        assert_eq!(why(run(make("12u").us(0x0028, 0x0010, 44))), "boyut");
        // 12-bit values in a 10-bit range.
        assert_eq!(
            why(run(make("12u")
                .us(0x0028, 0x0101, 10)
                .us(0x0028, 0x0102, 9))),
            "deger-araligi"
        );
        // A deeper range is fine: the values keep their meaning.
        let got = run(make("12u").us(0x0028, 0x0101, 14).us(0x0028, 0x0102, 13)).unwrap();
        assert_eq!(stored(&got), gray(61, 45, 12, false, 0));
    }
    let mut s = object(CT, J2K_LOSSLESS, &[one("j2k-12u")]);
    assert_eq!(
        why(frame(&s.us(0x0028, 0x0103, 1).build(), 0)),
        "isaret-celiskisi"
    );
    // JPEG-LS codes are bits without a sign: Pixel Representation decides. A wrong sign must be
    // visible, or this test proves nothing.
    let mut s = object(CT, JLS, &[one("jls-12s")]);
    let right = stored(&frame(&s.build(), 0).unwrap());
    let wrong = stored(&frame(&s.us(0x0028, 0x0103, 0).build(), 0).unwrap());
    assert_ne!(right, wrong);
    // Precision 12, stored 14: where the sign bit lies is not known.
    s.us(0x0028, 0x0103, 1)
        .us(0x0028, 0x0101, 14)
        .us(0x0028, 0x0102, 13);
    assert_eq!(why(frame(&s.build(), 0)), "isaretli-hassasiyet");
}

#[test]
fn color_is_transformed_exactly_once() {
    let want = color(61, 45, 0);
    for (name, uid, photo) in [
        ("jls-rgb0", JLS, "RGB"),
        ("jls-rgb1", JLS, "RGB"),
        ("jls-rgb2", JLS, "RGB"),
        ("j2k-rgb", J2K_LOSSLESS, "RGB"),
        ("j2k-rct", J2K_LOSSLESS, "YBR_RCT"),
        ("j2k-rct", J2K, "YBR_RCT"),
        ("j2k-rct", J2K_LOSSLESS, "RGB"),
    ] {
        for sop in [SC, US] {
            let mut s = object(sop, uid, &[one(name)]);
            let got = rgb(frame(&s.cs(0x0028, 0x0004, photo).build(), 0).unwrap());
            assert!(got == want, "{name} {photo}");
        }
    }
    // YBR_FULL: the product converts, exactly like the Native path.
    for (name, uid) in [("jls-rgb2", JLS), ("j2k-rgb", J2K_LOSSLESS)] {
        let mut s = object(SC, uid, &[one(name)]);
        s.cs(0x0028, 0x0004, "YBR_FULL");
        let got = rgb(frame(&s.build(), 0).unwrap());
        s.ts = support::EXPLICIT_LE.into();
        s.pixel_ob(want.clone());
        assert_eq!(got, rgb(frame(&s.build(), 0).unwrap()));
        assert_ne!(got, want);
    }
    for (name, uid, photo) in [
        ("jls-rgb-near2", JLS_NEAR, "RGB"),
        ("j2k-ict", J2K, "YBR_ICT"),
    ] {
        let s = one(name);
        let most = s.most as u8 + 1;
        let mut o = object(SC, uid, &[s]);
        let got = rgb(frame(&o.cs(0x0028, 0x0004, photo).build(), 0).unwrap());
        assert!(
            got.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) <= most),
            "{name}"
        );
    }
}

#[test]
fn color_that_contradicts_itself_is_refused() {
    let of = |name: &str, uid: &str, photo: &str| {
        let mut s = object(SC, uid, &[one(name)]);
        why(frame(&s.cs(0x0028, 0x0004, photo).build(), 0))
    };
    assert_eq!(
        of("j2k-rct", J2K_LOSSLESS, "YBR_FULL"),
        "renk-donusumu-celiskisi"
    );
    assert_eq!(
        of("j2k-rgb", J2K_LOSSLESS, "YBR_RCT"),
        "renk-donusumu-celiskisi"
    );
    assert_eq!(of("j2k-rct", J2K_LOSSLESS, "YBR_ICT"), "ict-kayipsiz-uid");
    assert_eq!(of("jls-rgb0", JLS, "YBR_RCT"), "ybr-ict-rct");
    assert_eq!(of("j2k-rct", J2K_LOSSLESS, "YBR_FULL_422"), "422-kod-akisi");
    // CT is not a color class.
    let s = object(CT, JLS, &[one("jls-rgb0")]);
    assert_eq!(why(frame(&s.build(), 0)), "sop-sinifi-renk");
}

/// Keeps one index and counts how often it is asked for.
#[derive(Default)]
struct Store(Mutex<(Option<Arc<FrameIndex>>, u32)>);

impl FrameIndexStore for Store {
    fn get(&self) -> Option<Arc<FrameIndex>> {
        self.0.lock().unwrap().0.clone()
    }
    fn put(&self, index: &Arc<FrameIndex>) {
        let mut s = self.0.lock().unwrap();
        *s = (Some(index.clone()), s.1 + 1);
    }
}

#[test]
fn clips_give_every_frame_in_any_order_with_one_index() {
    for (name, uid, sop, photo) in [
        ("clip-jls", JLS, US_MF, "RGB"),
        ("clip-jls", JLS, TC_MF, "RGB"),
        ("clip-j2k", J2K_LOSSLESS, US_MF, "YBR_RCT"),
        ("clip-j2k", J2K, TC_MF, "YBR_RCT"),
        ("xa-jls", JLS, XA, "MONOCHROME2"),
        ("xa-j2k", J2K_LOSSLESS, XA, "MONOCHROME2"),
    ] {
        let v = streams(name);
        let mut s = object(sop, uid, &v);
        let bytes = s.cs(0x0028, 0x0004, photo).build();
        let store = Store::default();
        let mut control = DecodeControl::new(&|| false);
        control.index = Some(&store);
        for f in [5, 0, 3, 3, 1, 4, 2, 0] {
            let (px, read) = frame_with(&bytes, f, &control).unwrap();
            assert_eq!(read, pad(v[f as usize].data.clone(), 0).len() as u64);
            if photo == "MONOCHROME2" {
                assert_eq!(
                    stored(&px),
                    gray(64, 48, 8, false, f as usize),
                    "{name} {f}"
                );
            } else {
                assert!(rgb(px) == color(64, 48, f as usize), "{name} {f}");
            }
        }
        assert_eq!(store.0.lock().unwrap().1, 1, "the index is built once");
    }
}

#[test]
fn fragments_belong_to_the_frame_the_tables_or_markers_say() {
    for (name, uid) in [("xa-jls", JLS), ("xa-j2k", J2K_LOSSLESS)] {
        let v = streams(name);
        let split = |f: &Stream| -> Vec<Vec<u8>> {
            pad(f.data.clone(), 0)
                .chunks(200)
                .map(<[u8]>::to_vec)
                .collect()
        };
        let parts: Vec<_> = v.iter().map(split).collect();
        assert!(parts.iter().any(|p| p.len() > 2));
        for table in [true, false] {
            let mut s = object(XA, uid, &v);
            let bytes = s.pixel_items(clip_items(&parts, table)).build();
            for f in [4, 0, 5] {
                let got = stored(&frame(&bytes, f).unwrap());
                assert_eq!(got, gray(64, 48, 8, false, f as usize), "{name} {table}");
            }
        }
        // Extended tables: one fragment per frame.
        let whole: Vec<_> = v.iter().map(|f| vec![pad(f.data.clone(), 0)]).collect();
        let mut at = 0u64;
        let (mut offsets, mut lengths) = (Vec::new(), Vec::new());
        for f in &v {
            offsets.extend(at.to_le_bytes());
            lengths.extend((f.data.len() as u64).to_le_bytes());
            at += 8 + pad(f.data.clone(), 0).len() as u64;
        }
        let mut s = object(XA, uid, &v);
        s.raw(0x7FE0, 0x0001, "OV", offsets)
            .raw(0x7FE0, 0x0002, "OV", lengths)
            .pixel_items(clip_items(&whole, false));
        assert_eq!(
            stored(&frame(&s.build(), 2).unwrap()),
            gray(64, 48, 8, false, 2)
        );
        // A middle frame without its last fragment: nobody can say where the next one begins.
        let mut cut = parts.clone();
        cut[2].pop();
        let mut s = object(XA, uid, &v);
        s.pixel_items(clip_items(&cut, false));
        assert_eq!(why(frame(&s.build(), 0)), "kare-sinirlari");
    }
}

#[test]
fn a_damaged_frame_fails_alone() {
    for (name, uid) in [("xa-jls", JLS), ("xa-j2k", J2K_LOSSLESS)] {
        let v = streams(name);
        let mut parts: Vec<_> = v.iter().map(|f| vec![pad(f.data.clone(), 0)]).collect();
        // Half of the entropy-coded data is gone; the end marker is there.
        let mut half = v[3].data[..v[3].data.len() / 2].to_vec();
        half.extend([0xFF, 0xD9]);
        parts[3] = vec![pad(half, 0)];
        let bytes = object(XA, uid, &v)
            .pixel_items(clip_items(&parts, true))
            .build();
        for f in 0..6 {
            let r = frame(&bytes, f);
            assert_eq!(r.is_err(), f == 3, "{name} {f}");
            if let Ok(px) = r {
                assert_eq!(stored(&px), gray(64, 48, 8, false, f as usize));
            }
        }
    }
}

#[test]
fn memory_is_admitted_before_it_is_used_and_cancelling_ends_the_work() {
    for (name, uid) in [("jls-16u", JLS), ("j2k-16u", J2K_LOSSLESS)] {
        let bytes = object(CT, uid, &[one(name)]).build();
        let asked = Mutex::new(Vec::new());
        let mut control = DecodeControl::new(&|| false);
        let scratch = |n: u64| {
            asked.lock().unwrap().push(n);
            Ok(Box::new(()) as Box<dyn lean_dicom::ScratchGuard>)
        };
        control.scratch = &scratch;
        frame_with(&bytes, 0, &control).unwrap();
        assert!(
            asked.lock().unwrap().iter().sum::<u64>() > 61 * 45 * 4,
            "{name}"
        );
        let refuse = |n: u64| {
            if n > 61 * 45 * 4 {
                return Err(DicomError::Cancelled);
            }
            Ok(Box::new(()) as Box<dyn lean_dicom::ScratchGuard>)
        };
        control.scratch = &refuse;
        assert_eq!(frame_with(&bytes, 0, &control), Err(DicomError::Cancelled));
        assert_eq!(
            frame_with(&bytes, 0, &DecodeControl::new(&|| true)),
            Err(DicomError::Cancelled)
        );
    }
}
