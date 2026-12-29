//! Spatial MR Color objects, independent of the gray JPEG Baseline feature.
#[path = "support/enhanced.rs"]
mod enh;
mod support;

use std::io::Cursor;

use enh::{Object, frame, one, text, us};
use lean_dicom::enhanced::ENHANCED_MR_COLOR;
use lean_dicom::{DicomMetadata, DicomReader, ReadLimits};
use support::jpeg_color::{Layout, encode, fine};

fn make(n: u16, parts: usize, table: bool) -> Object {
    let frames = (0..n)
        .map(|k| frame(16, k, 0, f64::from(k) * 2.4).stack("1", u32::from(k) + 1))
        .collect();
    let mut o = Object::mr(1, frames, 16)
        .set((8, 0x16), text("UI", ENHANCED_MR_COLOR))
        .set((8, 0x9205), text("CS", "TRUE_COLOR"))
        .set((0x28, 2), us(3))
        .set((0x28, 4), text("CS", "YBR_FULL_422"))
        .set((0x28, 6), us(0))
        .set((0x28, 0x100), us(8))
        .set((0x28, 0x101), us(8))
        .set((0x28, 0x102), us(7))
        .set((0x28, 0x2110), text("CS", "01"));
    o.shared[0].remove(&enh::TRANSFORM);
    o.shared[0].insert(
        (0x18, 0x9226),
        one([((8, 0x9205), text("CS", "MONOCHROME"))]),
    );
    o.open = true;
    o.transfer_syntax = "1.2.840.10008.1.2.4.50".into();
    let fragments: Vec<_> = (0..n)
        .map(|k| {
            let ybr = [80 + k as u8, 112, 153].repeat(16 * 16);
            let jpeg = encode(&ybr, 16, 16, &fine(), &Layout::new(2, 2));
            support::jpeg::split_even(&jpeg, parts)
        })
        .collect();
    o.encapsulated = Some(support::clip_items(&fragments, table));
    o
}

fn metadata(bytes: &[u8]) -> DicomMetadata {
    DicomReader::default()
        .read_metadata_from(Cursor::new(bytes), bytes.len() as u64)
        .unwrap()
        .0
}

#[cfg(feature = "jpeg-color")]
#[test]
fn spatial_jpeg_uses_frame_positions_and_decodes_the_requested_color_only() {
    use lean_dicom::{DecodeControl, DicomError, PixelBuffer};
    for (n, parts, table) in [(64, 1, false), (3, 2, true), (1, 1, false)] {
        let bytes = make(n, parts, table).build();
        let m = metadata(&bytes);
        assert_eq!(m.enhanced_support(), Some(Ok(())));
        assert!(m.capabilities(&ReadLimits::default()).pixel_displayable);
        let decode = |k| {
            DicomReader::default().decode_frame_at_controlled(
                Cursor::new(&bytes),
                bytes.len() as u64,
                &m,
                k,
                &DecodeControl::new(&|| false),
            )
        };
        let count = u32::from(n);
        for k in [count - 1, 0, count / 2, 0] {
            let v = m.frame_view(k);
            let pos = v.geometry.image_position_patient.unwrap();
            assert!((pos[2] - f64::from(k) * 2.4).abs() < 1e-6);
            assert!(!v.capabilities(&ReadLimits::default()).volume_candidate);
            let (decoded, read) = decode(k).unwrap();
            assert!(read < bytes.len() as u64);
            let PixelBuffer::Rgb8(rgb) = decoded.pixels else {
                panic!("expected interleaved RGB");
            };
            assert_eq!(rgb.len(), 16 * 16 * 3);
            let y = 80 + k as u8;
            // Rounded full-range YCbCr, independently calculated for Cb=112 and Cr=153.
            for px in rgb.as_chunks::<3>().0 {
                assert!(px[0].abs_diff(y + 35) <= 1);
                assert!(px[1].abs_diff(y - 12) <= 1);
                assert!(px[2].abs_diff(y - 28) <= 1);
            }
        }
        assert!(matches!(
            decode(count),
            Err(DicomError::FrameIndexOutOfRange { .. })
        ));
    }
}

#[test]
fn invalid_color_objects_never_fall_back_to_monochrome_or_classic_cine() {
    let o = make(3, 1, false);
    let mut missing = o.clone();
    missing.shared.clear();
    let mut shorter = o.clone();
    shorter.stated_frames = Some(4);
    for bad in [
        missing,
        shorter,
        o.clone().set((0x28, 6), us(1)),
        o.clone().set((0x28, 2), us(1)),
        o.clone().set((0x28, 4), text("CS", "RGB")),
        o.clone().set((0x28, 0x103), us(1)),
        o.clone().set((8, 0x9205), text("CS", "MIXED")),
        o.clone().set((8, 0x16), text("UI", enh::ENHANCED_MR)),
        o.set((8, 0x16), text("UI", enh::ENHANCED_CT)),
    ] {
        let m = metadata(&bad.build());
        assert!(!m.capabilities(&ReadLimits::default()).pixel_displayable);
        assert!(matches!(m.enhanced_support(), Some(Err(_))));
    }
}

#[cfg(not(feature = "jpeg-color"))]
#[test]
fn gray_jpeg_cannot_enable_color() {
    let m = metadata(&make(2, 1, false).build());
    assert!(!m.capabilities(&ReadLimits::default()).pixel_displayable);
}

/// The same object with the pictures in another encoding of A.36.4.3.
fn recoded(uid: &str, photometric: &str, side: (u16, u16), pixels: Pixels) -> Object {
    let n = match &pixels {
        Pixels::Native(v) => v.len(),
        Pixels::Items(v) => v.len(),
    };
    let mut o = make(n as u16, 1, false)
        .set((0x28, 4), text("CS", photometric))
        .set((0x28, 0x10), us(side.1))
        .set((0x28, 0x11), us(side.0));
    o.transfer_syntax = uid.into();
    match pixels {
        Pixels::Native(v) => {
            (o.open, o.encapsulated) = (false, None);
            for (f, px) in o.frames.iter_mut().zip(v) {
                let pairs = px.as_chunks::<2>().0;
                f.pixels = pairs.iter().map(|&p| u16::from_le_bytes(p)).collect();
            }
        }
        Pixels::Items(v) => {
            let v: Vec<_> = v.into_iter().map(|f| vec![support::pad(f, 0)]).collect();
            o.encapsulated = Some(support::clip_items(&v, false));
        }
    }
    o
}

enum Pixels {
    Native(Vec<Vec<u8>>),
    Items(Vec<Vec<u8>>),
}

fn rgb_of(bytes: &[u8], k: u32) -> lean_dicom::Result<Vec<u8>> {
    let control = lean_dicom::DecodeControl::new(&|| false);
    let (d, _) = DicomReader::default().decode_frame_at_controlled(
        Cursor::new(bytes),
        bytes.len() as u64,
        &metadata(bytes),
        k,
        &control,
    )?;
    match d.pixels {
        lean_dicom::PixelBuffer::Rgb8(v) => Ok(v),
        _ => panic!("expected RGB"),
    }
}

fn pictures() -> Vec<Vec<u8>> {
    (0..3).map(|f| support::streams::color(64, 48, f)).collect()
}

#[test]
fn uncompressed_and_rle_color_is_exact_in_every_frame() {
    let want = pictures();
    let rle = |v: &[Vec<u8>]| Pixels::Items(v.iter().map(|f| support::rle_frame(f, 64)).collect());
    let side = (64, 48);
    for o in [
        recoded(
            "1.2.840.10008.1.2.1",
            "RGB",
            side,
            Pixels::Native(want.clone()),
        ),
        recoded("1.2.840.10008.1.2.5", "RGB", side, rle(&want)),
    ] {
        let bytes = o.build();
        for k in [2, 0, 1] {
            assert_eq!(rgb_of(&bytes, k).unwrap(), want[k as usize]);
        }
    }
    // YBR_FULL in RLE is converted once: the stored triple is not shown and not converted again.
    let stored = vec![[100u8, 90, 200].repeat(64 * 48); 2];
    let o = recoded("1.2.840.10008.1.2.5", "YBR_FULL", side, rle(&stored));
    let once = lean_dicom::color::ybr_full_to_rgb(100, 90, 200);
    let got = rgb_of(&o.build(), 1).unwrap();
    assert!(got.as_chunks::<3>().0.iter().all(|p| *p == once));
    assert_ne!(once, [100, 90, 200]);
    assert_ne!(
        once,
        lean_dicom::color::ybr_full_to_rgb(once[0], once[1], once[2])
    );
}

#[cfg(all(feature = "jpeg-ls", feature = "jpeg-2000"))]
#[test]
fn jpeg_ls_and_jpeg_2000_color_matches_the_pictures() {
    use support::streams::{J2K, J2K_LOSSLESS, JLS, streams};
    for (name, uid, photometric) in [
        ("clip-jls", JLS, "RGB"),
        ("clip-j2k", J2K_LOSSLESS, "YBR_RCT"),
        ("j2k-ict", J2K, "YBR_ICT"),
    ] {
        let v = streams(name);
        let side = (v[0].width as u16, v[0].height as u16);
        let items = Pixels::Items(v.iter().map(|s| s.data.clone()).collect());
        let bytes = recoded(uid, photometric, side, items).build();
        for (k, s) in v.iter().enumerate().rev() {
            let got = rgb_of(&bytes, k as u32).unwrap();
            let want = support::streams::color(s.width, s.height, s.frame);
            let far = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(far(&got, &want) <= Some(s.most as u8), "{name}");
            // The comparison sees swapped channels and a neighbouring frame.
            let swapped: Vec<u8> = got
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[2], p[1], p[0]])
                .collect();
            assert!(far(&swapped, &want) > Some(s.most as u8 + 8));
            let other = support::streams::color(s.width, s.height, s.frame + 1);
            assert!(far(&got, &other) > Some(s.most as u8 + 8));
        }
    }
}

#[test]
fn a_color_space_that_does_not_fit_the_compression_is_refused_in_words() {
    let v = pictures();
    let native = |p| {
        recoded(
            "1.2.840.10008.1.2.1",
            p,
            (64, 48),
            Pixels::Native(v.clone()),
        )
    };
    let rle: Vec<_> = v.iter().map(|f| support::rle_frame(f, 64)).collect();
    let why = |o: &Object| {
        let m = metadata(&o.build());
        assert!(!m.capabilities(&ReadLimits::default()).pixel_displayable);
        m.refusal(&ReadLimits::default()).unwrap()
    };
    let fit = "the color space does not fit the compression of an Enhanced MR Color image";
    assert_eq!(why(&native("YBR_FULL")), fit);
    assert_eq!(
        why(&native("YBR_PARTIAL_422")),
        "this color space is not supported"
    );
    assert_eq!(
        why(&native("RGB").set((0x28, 0x2000), enh::Val::Bytes("OB", vec![1, 2]))),
        "color with an ICC profile is not supported"
    );
    let planar =
        recoded("1.2.840.10008.1.2.5", "RGB", (64, 48), Pixels::Items(rle)).set((0x28, 6), us(1));
    assert_eq!(
        why(&planar),
        "the color attributes are missing or contradict each other"
    );
    let mut groups = native("RGB");
    groups.shared.clear();
    assert_eq!(
        why(&groups),
        "Enhanced MR Color needs shared and per-frame groups"
    );
}

#[cfg(feature = "jpeg-color")]
#[test]
fn a_damaged_frame_fails_alone() {
    let mut o = make(3, 1, true);
    let good: Vec<_> = (0..3u8)
        .map(|k| {
            encode(
                &[80 + k, 112, 153].repeat(256),
                16,
                16,
                &fine(),
                &Layout::new(2, 2),
            )
        })
        .collect();
    let mut parts: Vec<_> = good
        .iter()
        .map(|f| support::jpeg::split_even(f, 1))
        .collect();
    let half = (parts[1][0].len() / 2) & !1;
    parts[1][0].truncate(half);
    o.encapsulated = Some(support::clip_items(&parts, true));
    let bytes = o.build();
    assert!(rgb_of(&bytes, 1).is_err());
    let (a, c) = (rgb_of(&bytes, 0).unwrap(), rgb_of(&bytes, 2).unwrap());
    assert_eq!(c[0] - a[0], 2);
}

/// Local, opt-in regression. No sample, path, metadata values or image bytes in the test log.
#[cfg(feature = "jpeg-color")]
#[test]
#[ignore = "requires a local 64-slice Enhanced MR Color sample"]
fn local_mr_color_64() {
    use lean_dicom::{DecodeControl, PixelBuffer};
    use std::fs::File;

    let path = std::env::var_os("LEAN_LOCAL_MR_COLOR").expect("set LEAN_LOCAL_MR_COLOR");
    let f = File::open(path).expect("local file unavailable");
    let size = f.metadata().unwrap().len();
    let reader = DicomReader::default();
    let (m, _) = reader.read_metadata_from(&f, size).expect("header");
    assert!(m.capabilities(&ReadLimits::default()).pixel_displayable);
    let d = m.image.unwrap();
    assert_eq!((d.rows, d.columns, d.number_of_frames), (256, 256, 64));
    let mut previous_z = f64::NEG_INFINITY;
    let mut any_color = false;
    let mut total = 0_u64;
    for k in 0..64 {
        let v = m.frame_view(k);
        let z = v.geometry.image_position_patient.expect("frame position")[2];
        assert!(z > previous_z);
        previous_z = z;
        let (decoded, bytes) = reader
            .decode_frame_at_controlled(&f, size, &m, k, &DecodeControl::new(&|| false))
            .expect("frame decode failed");
        let PixelBuffer::Rgb8(rgb) = decoded.pixels else {
            panic!("expected RGB");
        };
        assert_eq!(rgb.len(), 256 * 256 * 3);
        any_color |= rgb
            .as_chunks::<3>()
            .0
            .iter()
            .any(|p| p[0] != p[1] || p[1] != p[2]);
        total += bytes;
    }
    assert!(any_color);
    assert!(total <= size);
}
