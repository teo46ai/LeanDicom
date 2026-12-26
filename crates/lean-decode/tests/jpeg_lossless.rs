//! JPEG Lossless SV1 (.70) and Process 14 (.57) frames through the engine: equality with native and
//! RLE, single flight, memory accounting, cancellation, refusal counters, budget refusal, source
//! change. Only with the `jpeg-lossless` feature.
#![cfg(feature = "jpeg-lossless")]
mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use lean_resources::ResourceClass;

fn codes(rows: u16, cols: u16, bits: u16, seed: u32) -> Vec<u16> {
    let top = (1u32 << bits) - 1;
    let mut s = 0x2545_F491u32 ^ seed;
    (0..usize::from(rows) * usize::from(cols))
        .map(|i| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            // A smooth surface + noise: a mix of short and long codes.
            (((i as u32 / 3).wrapping_mul(7) + (s & 0x3F)) & top) as u16
        })
        .collect()
}

fn shaped(rows: u16, cols: u16, alloc: u16, stored: u16, signed: bool) -> Synth {
    let mut s = Synth::ct();
    s.shape(rows, cols, alloc, stored, u16::from(signed));
    s
}

/// Native, RLE and JPEG Lossless Part 10 files of the same codes.
fn triple(rows: u16, cols: u16, alloc: u16, stored: u16, signed: bool) -> [Vec<u8>; 3] {
    let values = codes(rows, cols, stored, u32::from(stored));
    let mut native = shaped(rows, cols, alloc, stored, signed);
    if alloc == 16 {
        native.pixel_ow(values.iter().flat_map(|v| v.to_le_bytes()).collect());
    } else {
        native.pixel_ob(values.iter().map(|&v| v as u8).collect());
    }
    let mut rle = native.clone();
    rle.rle(false);
    let mut jpeg = shaped(rows, cols, alloc, stored, signed);
    jpeg.jpeg_lossless(&values, 3);
    [native.build(), rle.build(), jpeg.build()]
}

fn request(d: &TempDir, name: &str, bytes: &[u8]) -> FrameRequest {
    let p = d.write(name, bytes);
    let rev = SourceRevision::probe(&p).expect("probe");
    fr(&p, rev, 1)
}

#[test]
fn jpeg_lossless_equals_native_and_rle_and_releases_everything() {
    for (alloc, stored, signed) in [
        (8, 8, false),
        (8, 8, true),
        (16, 8, false),
        (16, 12, false),
        (16, 12, true),
        (16, 16, false),
        (16, 16, true),
    ] {
        let d = TempDir::new("jpeg");
        let files = triple(300, 257, alloc, stored, signed);
        let mut seen = Vec::new();
        let mut peaks = Vec::new();
        for (name, bytes) in ["n.dcm", "r.dcm", "j.dcm"].into_iter().zip(&files) {
            let m = mgr(ByteCount::gib(1));
            let e = engine_with(&m, cfg());
            let vp = e.viewport(ViewportId(0));
            let frame = wait(&vp.request(request(&d, name, bytes), P::Interactive))
                .result
                .unwrap();
            assert_eq!(
                m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
                frame.payload_bytes(),
                "{name} {alloc}/{stored} {signed}"
            );
            peaks.push(m.snapshot().metrics.peak_reserved);
            seen.push(frame.pixels().to_pixel_buffer());
            drop(frame);
            e.shutdown();
            assert_released(&m);
        }
        assert_eq!(seen[0], seen[1], "{alloc}/{stored} {signed}");
        assert_eq!(seen[0], seen[2], "{alloc}/{stored} {signed}");
        // Peak: payload + working buffer (64 KiB) + the whole compressed buffer; above native but
        // bounded.
        assert!(peaks[2] >= peaks[0]);
        assert!(
            peaks[2].as_bytes() <= peaks[0].as_bytes() + (64 << 10) + 2 * 300 * 257 * 2,
            "{alloc}/{stored}: {peaks:?}"
        );
    }
}

#[test]
fn concurrent_requests_decode_once_and_one_cancel_keeps_the_other() {
    let d = TempDir::new("jpeg-sf");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Arc::new(Mutex::default())));
    let e = engine_with(&m, c);
    let req = request(&d, "j.dcm", &triple(64, 64, 16, 16, false)[2]);
    let (a, b) = (e.viewport(ViewportId(1)), e.viewport(ViewportId(2)));
    let first = a.request(req.clone(), P::Interactive);
    let second = b.request(req, P::Interactive);
    assert!(gate.wait_entered(1));
    first.cancel();
    gate.open();
    assert!(wait(&second).result.is_ok());
    assert_eq!(e.metrics().physical_decodes, 1);
    assert_eq!(e.metrics().failures, 0);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn cancelling_every_subscriber_stops_the_decode_and_nothing_is_cached() {
    let d = TempDir::new("jpeg-cancel");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Arc::new(Mutex::default())));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let ticket = vp.request(
        request(&d, "j.dcm", &triple(256, 256, 16, 16, false)[2]),
        P::Interactive,
    );
    assert!(gate.wait_entered(1));
    ticket.cancel();
    gate.open();
    until(|| e.snapshot().inflight == 0);
    let mt = e.metrics();
    assert_eq!(
        (mt.failures, mt.physical_decodes, mt.jpeg_rejected),
        (0, 1, 0)
    );
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::ZERO,
        "a partial frame did not enter the cache"
    );
    e.shutdown();
    assert_released(&m);
}

#[test]
fn corrupt_and_unsupported_streams_are_classified_counted_and_never_cached() {
    let d = TempDir::new("jpeg-bad");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let values = codes(16, 16, 12, 5);
    // Corrupt: the last bytes are cut off (the stream ends before EOI).
    let mut cut = shaped(16, 16, 16, 12, false);
    let stream = support_stream(&values, 16, 16, 12);
    cut.pixel_items(items(&[even(stream[..stream.len() / 2].to_vec())]))
        .transfer_syntax("1.2.840.10008.1.2.4.70");
    let bad = request(&d, "bad.dcm", &cut.build());
    for attempt in 1..=2u64 {
        let err = wait(&vp.request(bad.clone(), P::Interactive))
            .result
            .unwrap_err();
        assert!(matches!(err, DecodeError::Jpeg("entropi-kesik")), "{err}");
        assert!(err.to_string().contains("entropi-kesik"));
        let mt = e.metrics();
        assert_eq!(mt.jpeg_rejected, attempt);
        assert_eq!((mt.failures, mt.physical_decodes), (attempt, attempt));
    }
    // Outside the profile: P does not match BitsStored. It does not count as corrupt.
    let mut other = shaped(16, 16, 16, 16, false);
    other
        .pixel_items(items(&[even(support_stream(&values, 16, 16, 12))]))
        .transfer_syntax("1.2.840.10008.1.2.4.70");
    let r = request(&d, "other.dcm", &other.build());
    let err = wait(&vp.request(r, P::Interactive)).result.unwrap_err();
    assert_eq!(err, DecodeError::Unsupported("hassasiyet-bitsstored"));
    assert_eq!(
        e.metrics().jpeg_rejected,
        2,
        "outside the profile does not enter the corrupt counter"
    );
    // The good frame is not affected and the refusal did not enter the cache.
    let good = request(&d, "good.dcm", &triple(16, 16, 16, 12, false)[2]);
    drop(wait(&vp.request(good, P::Interactive)).result.unwrap());
    e.shutdown();
    assert_released(&m);
}

#[test]
fn too_small_budget_refuses_before_the_compressed_buffer_is_allocated() {
    let d = TempDir::new("jpeg-budget");
    let files = triple(512, 512, 16, 16, false);
    let compressed = files[2].len() as u64;
    assert!(compressed > 200 * 1024, "{compressed}");
    // The payload (512 KiB) and the working buffer (64 KiB) fit; the compressed buffer does not.
    let m = mgr(ByteCount::new(512 * 1024 + 64 * 1024 + 100 * 1024));
    let mut c = cfg();
    c.reserve_timeout = Some(Duration::from_millis(200));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let r = request(&d, "j.dcm", &files[2]);
    let err = wait(&vp.request(r, P::Interactive)).result.unwrap_err();
    assert!(matches!(err, DecodeError::Resource(_)), "{err}");
    assert_eq!(e.metrics().jpeg_rejected, 0);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn a_source_changed_during_decode_publishes_no_frame() {
    let d = TempDir::new("jpeg-changed");
    let m = mgr(ByteCount::gib(1));
    let mut c = cfg();
    c.hooks.after_decode = Some(Arc::new(|p: &std::path::Path| {
        let mut bytes = std::fs::read(p).unwrap();
        bytes.extend([0, 0]);
        std::fs::write(p, bytes).unwrap();
    }));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let r = request(&d, "j.dcm", &triple(32, 32, 16, 12, false)[2]);
    let err = wait(&vp.request(r, P::Interactive)).result.unwrap_err();
    assert!(matches!(err, DecodeError::Source(_)), "{err}");
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::ZERO
    );
    e.shutdown();
    assert_released(&m);
}

#[test]
fn process14_equals_native_rle_and_sv1_with_the_same_peak_and_corrupt_is_never_cached() {
    for (k, (alloc, stored, signed)) in [
        (8, 8, false),
        (8, 8, true),
        (16, 12, false),
        (16, 12, true),
        (16, 16, false),
        (16, 16, true),
    ]
    .into_iter()
    .enumerate()
    {
        let predictor = 2 + (k % 6) as u8;
        let d = TempDir::new("jpeg57");
        let [native, rle, sv1] = triple(300, 257, alloc, stored, signed);
        let mut p14 = Synth::ct();
        p14.shape(300, 257, alloc, stored, u16::from(signed));
        p14.jpeg_lossless_57(&codes(300, 257, stored, u32::from(stored)), 3, predictor);
        let files = [native, rle, sv1, p14.build()];
        let mut seen = Vec::new();
        let mut peaks = Vec::new();
        for (name, bytes) in ["n.dcm", "r.dcm", "j.dcm", "p.dcm"].into_iter().zip(&files) {
            let m = mgr(ByteCount::gib(1));
            let e = engine_with(&m, cfg());
            let vp = e.viewport(ViewportId(0));
            let frame = wait(&vp.request(request(&d, name, bytes), P::Interactive))
                .result
                .unwrap();
            peaks.push(m.snapshot().metrics.peak_reserved);
            seen.push(frame.pixels().to_pixel_buffer());
            drop(frame);
            e.shutdown();
            assert_released(&m);
        }
        for i in 1..4 {
            assert_eq!(
                seen[0], seen[i],
                "{i} k{predictor} {alloc}/{stored} {signed}"
            );
        }
        // .57 allocates no extra buffer: peak = payload + working buffer + compressed stream (the
        // same limit as .70).
        assert!(
            peaks[3].as_bytes() <= peaks[0].as_bytes() + (64 << 10) + 2 * 300 * 257 * 2,
            "k{predictor} {alloc}/{stored}: {peaks:?}"
        );
    }
    // A corrupt .57 (truncated entropy) and predictor 2 in .70: the corrupt class, counted, not
    // cached.
    let d = TempDir::new("jpeg57-bad");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let values = codes(16, 16, 12, 5);
    let stream = common::jpeg::stream_predicted(&values, 16, 16, 12, 6, &flat());
    let mut cut = shaped(16, 16, 16, 12, false);
    cut.pixel_items(items(&[even(stream[..stream.len() / 2].to_vec())]))
        .transfer_syntax("1.2.840.10008.1.2.4.57");
    let err = wait(&vp.request(request(&d, "cut.dcm", &cut.build()), P::Interactive))
        .result
        .unwrap_err();
    assert!(matches!(err, DecodeError::Jpeg("entropi-kesik")), "{err}");
    let mut sv1 = shaped(16, 16, 16, 12, false);
    sv1.pixel_items(items(&[even(stream.clone())]))
        .transfer_syntax("1.2.840.10008.1.2.4.70");
    let err = wait(&vp.request(request(&d, "sv1.dcm", &sv1.build()), P::Interactive))
        .result
        .unwrap_err();
    assert_eq!(err, DecodeError::Jpeg("70-predictor"));
    let mt = e.metrics();
    assert_eq!((mt.jpeg_rejected, mt.failures), (2, 2));
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::ZERO,
        "the corrupt frame did not enter the cache"
    );
    // The same stream is valid with .57.
    let mut ok = shaped(16, 16, 16, 12, false);
    ok.pixel_items(items(&[even(stream)]))
        .transfer_syntax("1.2.840.10008.1.2.4.57");
    let frame = wait(&vp.request(request(&d, "ok.dcm", &ok.build()), P::Interactive))
        .result
        .unwrap();
    assert_eq!(
        frame.pixels().to_pixel_buffer(),
        lean_dicom::PixelBuffer::U16(values)
    );
    drop(frame);
    e.shutdown();
    assert_released(&m);
}

// Shortcuts to the encoder inside the tests.
use common::jpeg::{even, flat, items, stream};

fn support_stream(values: &[u16], rows: u16, cols: u16, precision: u8) -> Vec<u8> {
    stream(values, rows, cols, precision, &flat())
}
