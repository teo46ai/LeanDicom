//! JPEG Baseline (`.50`) frames through the engine. Equality with a native twin built from the same
//! decoded bytes (integration evidence; NOT independent codec evidence), the lossy mark, memory
//! accounting and the peak limit, cancellation, refusal classes and their counters, a controlled
//! refusal under a tight budget and the return to a valid frame afterwards. Only with the
//! `jpeg-baseline` feature.
#![cfg(feature = "jpeg-baseline")]
mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::synth::jpeg50::{self, Variant};
use common::*;
use lean_resources::ResourceClass;

fn gray(rows: u16, cols: u16, seed: u32) -> Vec<u8> {
    let mut s = 0x2545_F491u32 ^ seed;
    (0..usize::from(rows) * usize::from(cols))
        .map(|i| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            ((i as u32 / 5).wrapping_mul(3) + (s & 0x1F)) as u8
        })
        .collect()
}

fn shaped(rows: u16, cols: u16) -> Synth {
    let mut s = Synth::ct();
    s.shape(rows, cols, 8, 8, 0);
    s
}

fn baseline(rows: u16, cols: u16, v: Variant) -> Vec<u8> {
    let data = jpeg50::encode_variant(&gray(rows, cols, 7), cols, rows, &jpeg50::quant(), v);
    let mut s = shaped(rows, cols);
    s.jpeg_baseline(&data, 3);
    s.build()
}

fn native(rows: u16, cols: u16, pixels: Vec<u8>) -> Vec<u8> {
    let mut s = shaped(rows, cols);
    s.pixel_ob(pixels);
    s.build()
}

fn request(d: &TempDir, name: &str, bytes: &[u8]) -> FrameRequest {
    let p = d.write(name, bytes);
    let rev = SourceRevision::probe(&p).expect("probe");
    fr(&p, rev, 1)
}

fn u8_pixels(frame: &DecodedFrame) -> Vec<u8> {
    match frame.pixels().to_pixel_buffer() {
        lean_dicom::PixelBuffer::U8(v) => v,
        other => panic!("U8 was expected: {other:?}"),
    }
}

#[test]
fn baseline_equals_its_decoded_native_twin_is_flagged_lossy_and_releases_everything() {
    for (rows, cols) in [(300, 257), (13, 11)] {
        let d = TempDir::new("jpeg50");
        let jpeg = baseline(rows, cols, Variant::default());
        let mut peaks = Vec::new();
        let m = mgr(ByteCount::gib(1));
        let e = engine_with(&m, cfg());
        let vp = e.viewport(ViewportId(0));
        let frame = wait(&vp.request(request(&d, "j.dcm", &jpeg), P::Interactive))
            .result
            .unwrap();
        assert!(frame.lossy(), "a `.50` frame is marked lossy");
        assert_eq!(
            m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
            frame.payload_bytes()
        );
        peaks.push(m.snapshot().metrics.peak_reserved);
        let decoded = u8_pixels(&frame);
        drop(frame);
        e.shutdown();
        assert_released(&m);

        let m = mgr(ByteCount::gib(1));
        let e = engine_with(&m, cfg());
        let vp = e.viewport(ViewportId(0));
        let twin = native(rows, cols, decoded.clone());
        let frame = wait(&vp.request(request(&d, "n.dcm", &twin), P::Interactive))
            .result
            .unwrap();
        assert!(!frame.lossy());
        assert_eq!(u8_pixels(&frame), decoded);
        peaks.push(m.snapshot().metrics.peak_reserved);
        drop(frame);
        e.shutdown();
        assert_released(&m);
        // Peak: native + the whole compressed buffer (smaller than the file); no second full frame.
        assert!(peaks[0] >= peaks[1]);
        assert!(
            peaks[0].as_bytes() <= peaks[1].as_bytes() + jpeg.len() as u64,
            "{rows}x{cols}: {peaks:?}"
        );
    }
}

#[test]
fn corrupt_and_unsupported_streams_are_classified_counted_and_never_cached() {
    let d = TempDir::new("jpeg50-bad");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    // Corrupt: entropy truncated, EOI is kept.
    let mut cut = shaped(64, 64);
    cut.pixel_ob(gray(64, 64, 3)).jpeg_baseline_native(2, true);
    let bad = request(&d, "bad.dcm", &cut.build());
    for attempt in 1..=2u64 {
        let err = wait(&vp.request(bad.clone(), P::Interactive))
            .result
            .unwrap_err();
        assert!(matches!(err, DecodeError::JpegBaseline(_)), "{err}");
        assert!(err.to_string().contains("JPEG Baseline"), "{err}");
        let mt = e.metrics();
        assert_eq!((mt.failures, mt.physical_decodes), (attempt, attempt));
        assert_eq!(
            mt.jpeg_rejected, 0,
            "the JPEG Lossless counter stays separate"
        );
    }
    // Outside the profile (restart): not supported.
    let r = request(
        &d,
        "rst.dcm",
        &baseline(
            16,
            16,
            Variant {
                restart: Some(1),
                ..Variant::default()
            },
        ),
    );
    let err = wait(&vp.request(r, P::Interactive)).result.unwrap_err();
    assert_eq!(err, DecodeError::Unsupported("restart"));
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::ZERO,
        "the refusal did not enter the cache"
    );
    // The good frame is not affected.
    let good = request(&d, "good.dcm", &baseline(64, 64, Variant::default()));
    drop(wait(&vp.request(good, P::Interactive)).result.unwrap());
    e.shutdown();
    assert_released(&m);
}

#[test]
fn cancelling_every_subscriber_publishes_nothing() {
    let d = TempDir::new("jpeg50-cancel");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Arc::new(Mutex::default())));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let ticket = vp.request(
        request(&d, "j.dcm", &baseline(256, 256, Variant::default())),
        P::Interactive,
    );
    assert!(gate.wait_entered(1));
    ticket.cancel();
    gate.open();
    until(|| e.snapshot().inflight == 0);
    assert_eq!(e.metrics().failures, 0);
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::ZERO,
        "a partial frame did not enter the cache"
    );
    e.shutdown();
    assert_released(&m);
}

#[test]
fn narrow_budget_refuses_before_allocation_and_a_valid_frame_follows() {
    let d = TempDir::new("jpeg50-budget");
    let big = baseline(512, 512, Variant::default());
    assert!(big.len() > 120 * 1024, "{}", big.len());
    // The payload (256 KiB) and the working buffer (64 KiB) fit; the compressed buffer does not.
    let m = mgr(ByteCount::new(256 * 1024 + 64 * 1024 + 60 * 1024));
    let mut c = cfg();
    c.reserve_timeout = Some(Duration::from_millis(200));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let err = wait(&vp.request(request(&d, "big.dcm", &big), P::Interactive))
        .result
        .unwrap_err();
    assert!(matches!(err, DecodeError::Resource(_)), "{err}");
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::ZERO
    );
    // The same engine, a valid frame that fits: a normal decode after a controlled refusal.
    let small = baseline(64, 64, Variant::default());
    let frame = wait(&vp.request(request(&d, "small.dcm", &small), P::Interactive))
        .result
        .unwrap();
    assert!(frame.lossy());
    drop(frame);
    e.shutdown();
    assert_released(&m);
}
