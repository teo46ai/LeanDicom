//! RLE frames through the engine: equality with native, single flight, memory accounting,
//! cancellation, refusal counters.
mod common;

use std::sync::{Arc, Mutex};

use common::*;
use lean_dicom::RleDefect;
use lean_resources::ResourceClass;

const RLE: &str = "1.2.840.10008.1.2.5";

/// A byte plane with literal runs per row.
fn segment(plane: &[u8], columns: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for row in plane.chunks(columns) {
        for chunk in row.chunks(128) {
            v.push(chunk.len() as u8 - 1);
            v.extend_from_slice(chunk);
        }
    }
    if v.len() % 2 == 1 {
        v.push(0);
    }
    v
}

fn codes(rows: u16, cols: u16) -> Vec<u16> {
    (0..usize::from(rows) * usize::from(cols))
        .map(|i| (i as u16).wrapping_mul(2017).wrapping_add(i as u16 / 9))
        .collect()
}

fn synth(rows: u16, cols: u16, bits: u16, signed: bool) -> Synth {
    let mut s = Synth::ct();
    s.shape(rows, cols, bits, bits, u16::from(signed));
    s
}

/// Uncompressed and RLE Part 10 files of the same codes. `rows_broken`: the first run crosses the
/// row.
fn pair(rows: u16, cols: u16, bits: u16, signed: bool, rows_broken: bool) -> (Vec<u8>, Vec<u8>) {
    let values = codes(rows, cols);
    let planes: Vec<Vec<u8>> = if bits == 16 {
        vec![
            values.iter().map(|&v| (v >> 8) as u8).collect(),
            values.iter().map(|&v| v as u8).collect(),
        ]
    } else {
        vec![values.iter().map(|&v| v as u8).collect()]
    };
    let mut native = synth(rows, cols, bits, signed);
    if bits == 16 {
        native.pixel_ow(values.iter().flat_map(|v| v.to_le_bytes()).collect());
    } else {
        native.pixel_ob(planes[0].clone());
    }
    let mut segments: Vec<Vec<u8>> = planes
        .iter()
        .map(|p| segment(p, usize::from(cols)))
        .collect();
    if rows_broken {
        // A repeat run of 128: longer than the number of columns.
        segments[0] = vec![129, 0];
    }
    let mut words = [0u32; 16];
    words[0] = segments.len() as u32;
    let mut at = 64u32;
    for (i, s) in segments.iter().enumerate() {
        words[i + 1] = at;
        at += s.len() as u32;
    }
    let mut fragment: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    segments.iter().for_each(|s| fragment.extend_from_slice(s));
    let mut rle = synth(rows, cols, bits, signed);
    rle.transfer_syntax(RLE).pixel_encapsulated(fragment);
    (native.build(), rle.build())
}

fn request(d: &TempDir, name: &str, bytes: &[u8]) -> FrameRequest {
    let p = d.write(name, bytes);
    let rev = SourceRevision::probe(&p).expect("probe");
    fr(&p, rev, 1)
}

#[test]
fn rle_equals_native_with_the_same_reservation_peak() {
    for (bits, signed) in [(8, false), (8, true), (16, false), (16, true)] {
        let d = TempDir::new("rle");
        let (native, rle) = pair(300, 257, bits, signed, false);
        let mut seen = Vec::new();
        let mut peaks = Vec::new();
        for (name, bytes) in [("n.dcm", &native), ("r.dcm", &rle)] {
            let m = mgr(ByteCount::gib(1));
            let e = engine_with(&m, cfg());
            let vp = e.viewport(ViewportId(0));
            let frame = wait(&vp.request(request(&d, name, bytes), P::Interactive))
                .result
                .unwrap();
            assert_eq!(
                m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
                frame.payload_bytes(),
                "{name} {bits} {signed}"
            );
            peaks.push(m.snapshot().metrics.peak_reserved);
            seen.push(frame.pixels().to_pixel_buffer());
            drop(frame);
            e.shutdown();
            assert_released(&m);
        }
        assert_eq!(seen[0], seen[1], "{bits} {signed}");
        assert!(peaks[1] <= peaks[0], "{bits} {signed}: {peaks:?}");
    }
}

#[test]
fn concurrent_requests_decode_once_and_one_cancel_keeps_the_other() {
    let d = TempDir::new("rle-sf");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Arc::new(Mutex::default())));
    let e = engine_with(&m, c);
    let req = request(&d, "r.dcm", &pair(64, 64, 16, false, false).1);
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
fn cancelling_every_subscriber_stops_the_decode() {
    let d = TempDir::new("rle-cancel");
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(gate.clone(), None, Arc::new(Mutex::default())));
    let e = engine_with(&m, c);
    let vp = e.viewport(ViewportId(1));
    let ticket = vp.request(
        request(&d, "r.dcm", &pair(64, 64, 16, false, false).1),
        P::Interactive,
    );
    assert!(gate.wait_entered(1));
    ticket.cancel();
    gate.open();
    until(|| e.snapshot().inflight == 0);
    let mt = e.metrics();
    assert_eq!((mt.failures, mt.physical_decodes), (0, 1));
    assert_eq!(
        m.snapshot().by_class[ResourceClass::DecodedFrame.index()],
        ByteCount::ZERO,
        "a partial frame did not enter the cache"
    );
    e.shutdown();
    assert_released(&m);
}

#[test]
fn rejected_frame_is_counted_once_and_does_not_block_a_good_one() {
    let d = TempDir::new("rle-bad");
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let bad = request(&d, "bad.dcm", &pair(16, 16, 8, false, true).1);
    for attempt in 1..=2u64 {
        let err = wait(&vp.request(bad.clone(), P::Interactive))
            .result
            .unwrap_err();
        assert_eq!(err, DecodeError::Rle(RleDefect::RowCrossing));
        let mt = e.metrics();
        assert_eq!(mt.rle_rejected[RleDefect::RowCrossing as usize], attempt);
        assert_eq!((mt.failures, mt.physical_decodes), (attempt, attempt));
    }
    let good = request(&d, "good.dcm", &pair(16, 16, 8, false, false).1);
    let frame = wait(&vp.request(good, P::Interactive)).result.unwrap();
    drop(frame);
    e.shutdown();
    assert_released(&m);
}

#[test]
fn too_small_budget_is_a_controlled_error() {
    let d = TempDir::new("rle-budget");
    let m = mgr(ByteCount::new(100 * 1024));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let r = request(&d, "r.dcm", &pair(512, 512, 16, false, false).1);
    let err = wait(&vp.request(r, P::Interactive)).result.unwrap_err();
    assert!(matches!(err, DecodeError::Resource(_)), "{err}");
    e.shutdown();
    assert_released(&m);
}
