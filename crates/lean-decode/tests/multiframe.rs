//! A classic multi-frame Native clip through the engine. Every frame has its own `FrameKey` (path +
//! revision + frame): a separate job and a separate cache entry; two panes that request the same
//! frame share one physical decode.
mod common;

use std::sync::{Arc, Mutex};

use common::*;

const ROWS: u16 = 3;
const COLS: u16 = 5;
const FRAMES: u32 = 7;

fn v8(f: u32, r: u32, c: u32) -> u8 {
    (f * 41 + r * 7 + c * 3 + (r * c) % 5) as u8
}

fn clip_bytes() -> Vec<u8> {
    let mut s = Synth::ct();
    s.ui(0x0008, 0x0016, "1.2.840.10008.5.1.4.1.1.7.2")
        .is(0x0028, 0x0008, &FRAMES.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, "83.33")
        .cs(0x0028, 0x2110, "01")
        .shape(ROWS, COLS, 8, 8, 0);
    let mut px = Vec::new();
    for f in 0..FRAMES {
        for r in 0..u32::from(ROWS) {
            for c in 0..u32::from(COLS) {
                px.push(v8(f, r, c));
            }
        }
    }
    s.pixel_ob(px); // 7 × 15 = 105 bytes, one padding byte at the end
    s.build()
}

fn pixels(frame: &DecodedFrame) -> Vec<u8> {
    match frame.pixels().to_pixel_buffer() {
        lean_dicom::PixelBuffer::U8(v) => v,
        other => panic!("U8 was expected: {other:?}"),
    }
}

fn at(path: &std::path::Path, rev: SourceRevision, frame: u32) -> FrameRequest {
    let mut r = fr(path, rev, 1);
    r.key.frame = frame;
    r
}

#[test]
fn each_frame_is_its_own_job_and_cache_entry_and_shares_in_flight() {
    let d = TempDir::new("mf");
    let p = d.write("clip.dcm", &clip_bytes());
    let rev = SourceRevision::probe(&p).unwrap();
    let m = mgr(ByteCount::gib(1));
    let gate = Gate::new();
    let mut c = cfg();
    c.hooks.before_decode = Some(gate_hook(
        gate.clone(),
        None,
        Arc::new(Mutex::new(Vec::new())),
    ));
    let e = engine_with(&m, c);
    let (a, b) = (e.viewport(ViewportId(1)), e.viewport(ViewportId(2)));
    // The same frame from two panes: one flight.
    let t1 = a.request(at(&p, rev, 2), P::Interactive);
    assert!(gate.wait_entered(1));
    let t2 = b.request(at(&p, rev, 2), P::Interactive);
    gate.open();
    let (f1, f2) = (wait(&t1).result.unwrap(), wait(&t2).result.unwrap());
    assert!(Arc::ptr_eq(&f1, &f2), "the same physical decode");
    assert_eq!(e.metrics().physical_decodes, 1);
    assert_eq!(f1.key().frame, 2);
    let want = |f: u32| -> Vec<u8> {
        (0..u32::from(ROWS))
            .flat_map(|r| (0..u32::from(COLS)).map(move |c| v8(f, r, c)))
            .collect()
    };
    assert_eq!(pixels(&f1), want(2));
    assert!(!f1.lossy(), "Native: no JPEG label");
    assert!(f1.lossy_recorded(), "(0028,2110)=01 arrives with the frame");
    // A different frame: a separate job and a separate entry; the previous frame stays in the
    // cache.
    for f in [0, 6, 3, 1, 5, 4] {
        let o = wait(&a.request(at(&p, rev, f), P::Interactive));
        assert_eq!(pixels(&o.result.unwrap()), want(f), "frame {f}");
    }
    assert_eq!(e.metrics().physical_decodes, 7);
    for f in 0..FRAMES {
        let hit = a.lookup_unverified(&at(&p, rev, f).key);
        assert_eq!(
            hit.map(|h| h.key().frame),
            Some(f),
            "frame {f} is a separate cache entry"
        );
    }
    // Going back: from the cache, no new decode.
    let o = wait(&a.request(at(&p, rev, 2), P::Interactive));
    assert!(o.from_cache);
    assert_eq!(e.metrics().physical_decodes, 7);
    drop(o);
    // A frame out of range is a controlled error; it does not enter the cache.
    let o = wait(&a.request(at(&p, rev, FRAMES), P::Interactive));
    assert!(o.result.is_err());
    assert!(a.lookup_unverified(&at(&p, rev, FRAMES).key).is_none());
    drop((f1, f2, o));
    e.shutdown();
    assert_released(&m);
}

#[test]
fn reading_a_frame_reads_one_frame_of_pixels() {
    let d = TempDir::new("mf-bytes");
    let p = d.write("clip.dcm", &clip_bytes());
    let rev = SourceRevision::probe(&p).unwrap();
    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(1));
    let before = e.metrics().bytes_read;
    wait(&vp.request(at(&p, rev, 4), P::Interactive))
        .result
        .unwrap();
    let read = e.metrics().bytes_read - before;
    let file = std::fs::metadata(&p).unwrap().len();
    // Metadata (header) + one frame (15 bytes); not the whole Pixel Data (106 bytes).
    let header = file - 106 - 12;
    assert!(read <= header + 12 + 15 + 512, "read {read}, file {file}");
    assert!(
        read >= u64::from(ROWS) * u64::from(COLS),
        "the frame bytes were counted"
    );
    e.shutdown();
    assert_released(&m);
}
