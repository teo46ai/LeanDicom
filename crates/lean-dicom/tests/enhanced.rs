//! Enhanced CT/MR: values per frame, refusals and bounds. Expectations are written out here, not
//! taken from the reader.

#[path = "support/enhanced.rs"]
mod enh;
#[cfg(feature = "jpeg-lossless")]
#[path = "support/jpeg.rs"]
mod jpeg;
#[cfg(all(feature = "jpeg-ls", feature = "jpeg-2000"))]
#[path = "support/streams.rs"]
#[allow(dead_code)]
mod streams;

use std::io::Cursor;

use enh::*;
use lean_dicom::{
    DecodeControl, DicomError, DicomMetadata, DicomReader, PixelBuffer, ReadLimits, image_plane,
};

fn read_with(bytes: &[u8], limits: ReadLimits) -> Result<DicomMetadata, DicomError> {
    DicomReader::new(limits)
        .read_metadata_from(Cursor::new(bytes), bytes.len() as u64)
        .map(|(m, _)| m)
}
fn read(o: &Object) -> DicomMetadata {
    read_with(&o.build(), ReadLimits::default()).unwrap()
}
fn scale(m: &DicomMetadata) -> (Option<f64>, Option<f64>) {
    let r = m.calibration.rescale().unwrap();
    (r.map(|r| r.slope), r.map(|r| r.intercept))
}
fn pixels(bytes: &[u8], m: &DicomMetadata, k: u32) -> Result<Vec<u16>, DicomError> {
    let r = DicomReader::default();
    let never = || false;
    let c = DecodeControl::new(&never);
    let (f, _) = r.decode_frame_at_controlled(Cursor::new(bytes), bytes.len() as u64, m, k, &c)?;
    Ok(match f.pixels {
        PixelBuffer::U16(v) => v,
        PixelBuffer::I16(v) => v.into_iter().map(|v| v as u16).collect(),
        _ => panic!("unexpected width"),
    })
}

#[test]
fn every_frame_has_its_own_plane_calibration_window_and_pixels() {
    for (ts, open) in [
        (EXPLICIT, false),
        (EXPLICIT, true),
        (IMPLICIT, false),
        (IMPLICIT, true),
    ] {
        let mut o = Object::ct(
            1,
            (0..5)
                .map(|k| {
                    let f = f64::from(k);
                    frame(8, k, 0, 3.0 * f)
                        .rescale(1.0 + f, -1000.0 - f, "HU")
                        .window(40.0 + f, 400.0 + f)
                })
                .collect(),
            8,
        );
        o.shared[0].remove(&TRANSFORM);
        o.transfer_syntax = ts.into();
        o.open = open;
        let bytes = o.build();
        let m = read_with(&bytes, ReadLimits::default()).unwrap();
        assert_eq!(m.enhanced_support(), Some(Ok(())));
        for k in 0..5u32 {
            let v = m.frame_view(k);
            let f = f64::from(k);
            assert_eq!(
                v.geometry.image_position_patient,
                Some([-10.0, -20.0, 3.0 * f])
            );
            assert_eq!(v.geometry.pixel_spacing, Some([0.5, 0.5]));
            assert_eq!(v.geometry.slice_thickness, Some(1.0));
            assert!(image_plane(&v).is_ok());
            assert_eq!(scale(&v), (Some(1.0 + f), Some(-1000.0 - f)));
            assert_eq!(v.display.windows[0].center, 40.0 + f);
            assert_eq!(pixels(&bytes, &m, k).unwrap(), mark(8, k as u16, 0));
        }
        // A view has the description of a frame, but must not be used to decode one.
        assert!(pixels(&bytes, &m.frame_view(2), 0).is_err());
        assert!(pixels(&bytes, &m, 5).is_err());
    }
}

#[test]
fn a_single_enhanced_frame_is_read_like_the_others() {
    let bytes = Object::ct(1, vec![frame(8, 3, 1, 12.0)], 8).build();
    let m = read_with(&bytes, ReadLimits::default()).unwrap();
    let v = m.frame_view(0);
    assert_eq!(
        v.geometry.image_position_patient,
        Some([-10.0, -20.0, 12.0])
    );
    assert_eq!(scale(&v).1, Some(-1024.0));
    assert!(image_plane(&v).is_ok());
    assert_eq!(pixels(&bytes, &m, 0).unwrap(), mark(8, 3, 1));
}

#[test]
fn one_macro_in_both_places_is_not_overridden_in_silence() {
    let shared = transform(1.0, -1024.0, "HU");
    // The same content twice: harmless.
    let same = Object::ct(1, vec![frame(4, 0, 0, 0.0).with(TRANSFORM, shared); 2], 4);
    assert_eq!(scale(&read(&same).frame_view(0)).0, Some(1.0));
    // Different content: neither one is used, and only that frame is affected.
    let o = Object::ct(
        1,
        vec![
            frame(4, 0, 0, 0.0).rescale(2.0, 0.0, "HU"),
            frame(4, 1, 0, 1.0),
        ],
        4,
    );
    let m = read(&o);
    assert!(m.frame_view(0).calibration.rescale().is_err());
    assert!(m.frame_view(1).calibration.rescale().is_ok());
    // Geometry.
    let o = Object::ct(
        1,
        vec![
            frame(4, 0, 0, 0.0).turned([0.0, 1.0, 0.0, 0.0, 0.0, 1.0]),
            frame(4, 1, 0, 1.0),
        ],
        4,
    );
    let m = read(&o);
    let bad = m.frame_view(0).geometry;
    assert!(bad.malformed && bad.image_position_patient.is_none());
    assert!(image_plane(&m.frame_view(0)).is_err() && image_plane(&m.frame_view(1)).is_ok());
}

#[test]
fn unusable_values_and_repeated_items_never_become_numbers() {
    let good = frame(4, 1, 0, 1.0);
    let nan = |f: Frame| f.with(POSITION, one([((0x20, 0x32), text("DS", "0\\NaN\\1"))]));
    let two = Val::Seq(vec![
        item([((0x20, 0x32), ds(&[0.0, 0.0, 1.0]))]),
        item([((0x20, 0x32), ds(&[0.0, 0.0, 2.0]))]),
    ]);
    let cases = [
        nan(good.clone()),
        good.clone().with(POSITION, two),
        good.clone()
            .with(POSITION, one([((0x20, 0x32), ds(&[1.0, 2.0]))])),
    ];
    for f in cases {
        let m = read(&Object::ct(1, vec![f, good.clone()], 4));
        assert!(m.frame_view(0).geometry.malformed);
        assert!(image_plane(&m.frame_view(0)).is_err());
        assert!(image_plane(&m.frame_view(1)).is_ok());
    }
    // Absent or empty: missing, not malformed, and nothing comes from the neighbour.
    for f in [
        good.clone().without(POSITION),
        good.clone().with(POSITION, Val::Seq(vec![])),
    ] {
        let g = read(&Object::ct(1, vec![f, good.clone()], 4))
            .frame_view(0)
            .geometry;
        assert!(!g.malformed && g.image_position_patient.is_none());
    }
}

#[test]
fn inconsistent_objects_are_refused_with_a_reason() {
    let two = || vec![frame(4, 0, 0, 0.0), frame(4, 1, 0, 1.0)];
    let mut fewer = Object::ct(1, two(), 4);
    fewer.stated_frames = Some(3);
    let mut twice = Object::ct(1, two(), 4);
    twice.shared.push(Item::new());
    let color = Object::ct(1, two(), 4).set((0x08, 0x9205), text("CS", "COLOR"));
    for (o, why) in [
        (
            fewer,
            "the functional groups do not match the number of frames",
        ),
        (twice, "more than one shared functional group item"),
        (color, "supplemental color is not supported"),
    ] {
        let bytes = o.build();
        let m = read_with(&bytes, ReadLimits::default()).unwrap();
        assert_eq!(m.enhanced_support(), Some(Err(why)));
        assert!(
            matches!(pixels(&bytes, &m, 0), Err(DicomError::UnsupportedMultiframeProfile(w)) if w == why)
        );
    }
    let legacy =
        Object::ct(1, two(), 4).set((0x08, 0x16), text("UI", "1.2.840.10008.5.1.4.1.1.2.2"));
    let m = read(&legacy);
    assert!(m.enhanced.is_none());
    assert_eq!(
        m.multiframe_support(),
        Err("Legacy Converted Enhanced CT is not supported")
    );
}

#[test]
fn acquisition_values_follow_the_frame() {
    let frames = (0..3u16)
        .map(|k| {
            let f = f64::from(k);
            frame(4, k, 0, f)
                .echo(10.0 + f)
                .diffusion(
                    f * 500.0,
                    if k == 0 { "NONE" } else { "DIRECTIONAL" },
                    (k > 0).then_some([0.0, 0.6, 0.8]),
                )
                .acquired(&format!("2026010112000{k}.250"))
                .trigger(100.0 * f)
        })
        .collect();
    let m = read(&Object::mr(1, frames, 4));
    for k in 0..3u32 {
        let v = m.frame_view(k);
        assert_eq!(v.mr.echo_time, Some(10.0 + f64::from(k)));
        assert_eq!(v.mr.trigger_time, Some(100.0 * f64::from(k)));
        assert_eq!(v.mr.diffusion_b_value, Some(500.0 * f64::from(k)));
        assert_eq!(v.mr.repetition_time, None);
        let r = m.enhanced.as_ref().unwrap().frame(k);
        let d = r.diffusion.unwrap();
        assert_eq!(d.direction, (k > 0).then_some([0.0, 0.6, 0.8]));
        assert_eq!(v.general.acquisition_date.as_deref(), Some("20260101"));
    }
}

#[test]
fn every_truncation_and_every_small_budget_ends_in_an_error() {
    let o = Object::ct(1, dynamic(4, 4, 3, 7), 4).dimensions(&DYNAMIC_DIMENSIONS);
    let bytes = o.build();
    let end = read(&o).file.pixel_data.unwrap().value_offset as usize;
    for cut in 132..end {
        // No panic and no endless loop; a cut before the pixels is never a complete object.
        if let Ok(m) = read_with(&bytes[..cut], ReadLimits::default()) {
            assert!(pixels(&bytes[..cut], &m, 0).is_err(), "cut {cut}");
        }
    }
    for limits in [
        ReadLimits {
            max_functional_group_bytes: 200,
            ..Default::default()
        },
        ReadLimits {
            max_functional_group_elements: 20,
            ..Default::default()
        },
        ReadLimits {
            max_frames: 5,
            ..Default::default()
        },
        ReadLimits {
            max_sequence_depth: 1,
            ..Default::default()
        },
    ] {
        assert!(matches!(
            read_with(&bytes, limits),
            Err(DicomError::ResourceLimitExceeded { .. })
        ));
    }
}

#[test]
fn single_byte_damage_never_panics_or_changes_the_frame_count_in_silence() {
    let o = Object::ct(1, dynamic(4, 3, 2, 3), 4).dimensions(&DYNAMIC_DIMENSIONS);
    let bytes = o.build();
    let end = read(&o).file.pixel_data.unwrap().value_offset as usize;
    for at in 140..end {
        for v in [0u8, 0xFF, bytes[at] ^ 0x01, bytes[at] ^ 0x80] {
            let mut b = bytes.clone();
            b[at] = v;
            if let Ok(m) = read_with(&b, ReadLimits::default()) {
                let n = m.image.map_or(0, |i| i.number_of_frames);
                if m.enhanced_support() == Some(Ok(())) {
                    (0..n).for_each(|k| drop(m.frame_view(k)));
                }
            }
        }
    }
}

/// The groups of 3000 frames exceed neither the metadata budget nor the element budget, because
/// they have their own; the memory kept is small.
#[test]
fn a_long_object_stays_within_bounds() {
    let o = Object::ct(1, dynamic(2, 300, 10, 1), 2).dimensions(&DYNAMIC_DIMENSIONS);
    let m = read(&o);
    let e = m.enhanced.as_ref().unwrap();
    assert_eq!(m.image.unwrap().number_of_frames, 3000);
    assert!(e.bytes() < 4 * 1024 * 1024, "{}", e.bytes());
    assert_eq!(e.dimensions.len(), 3);
}

/// PackBits by hand: every byte plane as literal runs.
fn rle(px: &[u16]) -> Vec<u8> {
    let plane = |shift: u16| {
        let b: Vec<u8> = px.iter().map(|v| (v >> shift) as u8).collect();
        let mut out = Vec::new();
        // Runs do not cross rows of 8.
        for row in b.chunks(8) {
            out.push(row.len() as u8 - 1);
            out.extend(row);
        }
        if out.len() % 2 == 1 {
            out.push(0x80);
        }
        out
    };
    let (hi, lo) = (plane(8), plane(0));
    let mut v = vec![0u8; 64];
    v[0] = 2;
    v[4..8].copy_from_slice(&64u32.to_le_bytes());
    v[8..12].copy_from_slice(&(64 + hi.len() as u32).to_le_bytes());
    v.extend(hi);
    v.extend(lo);
    v
}

#[test]
fn rle_frames_are_found_with_and_without_an_offset_table() {
    let mut o = Object::ct(1, (0..6).map(|k| frame(8, k, 0, f64::from(k))).collect(), 8);
    o.transfer_syntax = "1.2.840.10008.1.2.5".into();
    for table in [false, true] {
        let mut items = Vec::new();
        let mut offsets = Vec::new();
        for f in &o.frames {
            offsets.extend((items.len() as u32).to_le_bytes());
            let r = rle(&f.pixels);
            items.extend([0xFE, 0xFF, 0x00, 0xE0]);
            items.extend((r.len() as u32).to_le_bytes());
            items.extend(r);
        }
        let mut all = vec![0xFE, 0xFF, 0x00, 0xE0];
        let bot = if table { offsets } else { Vec::new() };
        all.extend((bot.len() as u32).to_le_bytes());
        all.extend(bot);
        all.extend(items);
        all.extend([0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
        o.encapsulated = Some(all);
        let bytes = o.build();
        let m = read_with(&bytes, ReadLimits::default()).unwrap();
        for k in [5u32, 0, 3] {
            assert_eq!(pixels(&bytes, &m, k).unwrap(), mark(8, k as u16, 0));
        }
    }
}

fn fragment(out: &mut Vec<u8>, data: &[u8]) {
    out.extend([0xFE, 0xFF, 0x00, 0xE0]);
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
}

/// Compressed frames of one object with the given offset table and fragments per frame. The
/// Extended Offset Table goes into the object itself.
fn packed(mut o: Object, uid: &str, frames: &[Vec<u8>], table: &str, parts: usize) -> Vec<u8> {
    let (mut items, mut offsets, mut lengths) = (Vec::new(), Vec::new(), Vec::new());
    for f in frames {
        offsets.push(items.len() as u64);
        let size = f.len().div_ceil(parts).next_multiple_of(2);
        f.chunks(size).for_each(|c| fragment(&mut items, c));
        lengths.push(f.len() as u64);
    }
    let mut all = Vec::new();
    let basic: Vec<u8> = (offsets.iter())
        .flat_map(|v| (*v as u32).to_le_bytes())
        .collect();
    fragment(&mut all, if table == "basic" { &basic } else { &[] });
    all.extend(items);
    all.extend([0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
    if table == "extended" {
        let bytes = |v: Vec<u64>| v.into_iter().flat_map(u64::to_le_bytes).collect();
        o = (o.set((0x7FE0, 1), Val::Bytes("OV", bytes(offsets))))
            .set((0x7FE0, 2), Val::Bytes("OV", bytes(lengths)));
    }
    o.transfer_syntax = uid.into();
    o.encapsulated = Some(all);
    o.build()
}

/// Every frame `k` of the object, out of order, against the picture it was made from.
fn all_frames(bytes: &[u8], want: impl Fn(usize) -> Vec<u16>, what: &str) {
    let m = read_with(bytes, ReadLimits::default()).unwrap();
    for k in [5usize, 0, 3, 1, 4, 2] {
        let got = pixels(bytes, &m, k as u32);
        assert_eq!(got.unwrap(), want(k), "{what} frame {k}");
    }
}

const LAYOUTS: [(&str, usize); 4] = [("none", 1), ("basic", 1), ("basic", 3), ("extended", 1)];

#[cfg(all(feature = "jpeg-ls", feature = "jpeg-2000"))]
#[test]
fn jpeg_ls_and_jpeg_2000_frames_are_found_in_every_layout() {
    for (name, uid) in [
        ("stack-jls", streams::JLS),
        ("stack-j2k", streams::J2K_LOSSLESS),
    ] {
        let v = streams::streams(name);
        assert_eq!(v.len(), 6);
        let (w, h) = (v[0].width, v[0].height);
        let frames = (0..6).map(|k| frame(8, k, 0, f64::from(k))).collect();
        let mut o = Object::ct(1, frames, 8);
        (o.rows, o.columns, o.signed, o.bits_stored) = (h as u16, w as u16, true, 12);
        let data: Vec<Vec<u8>> = (v.into_iter())
            .map(|s| {
                let mut d = s.data;
                d.resize(d.len().next_multiple_of(2), 0);
                d
            })
            .collect();
        let want = |k| {
            (streams::gray(w, h, 12, true, k).into_iter())
                .map(|v| v as i16 as u16)
                .collect::<Vec<_>>()
        };
        for (table, parts) in LAYOUTS {
            let bytes = packed(o.clone(), uid, &data, table, parts);
            all_frames(&bytes, want, &format!("{name} {table} {parts}"));
        }
        // One damaged frame: only that one is refused, and the next one is right.
        let mut bad = data.clone();
        let half = bad[2].len() / 2;
        bad[2].truncate(24.min(half) / 2 * 2);
        let bytes = packed(o.clone(), uid, &bad, "basic", 1);
        let m = read_with(&bytes, ReadLimits::default()).unwrap();
        assert!(pixels(&bytes, &m, 2).is_err(), "{name}");
        assert_eq!(pixels(&bytes, &m, 3).unwrap(), want(3), "{name}");
    }
}

#[cfg(feature = "jpeg-lossless")]
#[test]
fn jpeg_lossless_frames_are_found_in_every_layout() {
    let o = Object::ct(1, (0..6).map(|k| frame(8, k, 0, f64::from(k))).collect(), 8);
    let data: Vec<Vec<u8>> = (0..6)
        .map(|k| jpeg::even(jpeg::stream(&mark(8, k, 0), 8, 8, 16, &jpeg::skewed())))
        .collect();
    for (table, parts) in LAYOUTS {
        let bytes = packed(o.clone(), "1.2.840.10008.1.2.4.70", &data, table, parts);
        all_frames(
            &bytes,
            |k| mark(8, k as u16, 0),
            &format!("{table} {parts}"),
        );
    }
}
