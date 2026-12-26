//! Frames of an Enhanced object through the engine: each one with its own identity, plane and
//! calibration, and one reading of the object header.
mod common;
#[path = "../../lean-dicom/tests/support/enhanced.rs"]
mod enh;

use common::*;
use enh::*;

fn at(path: &std::path::Path, rev: SourceRevision, frame: u32) -> FrameRequest {
    let mut r = fr(path, rev, 1);
    r.key.frame = frame;
    r
}

fn object() -> Object {
    let mut v = dynamic(16, 30, 4, 5);
    for f in &mut v {
        let s = f64::from(f.pixels[0]);
        *f = f.clone().rescale(1.0 + s, -s, "HU");
    }
    let mut o = Object::ct(1, v, 16).dimensions(&DYNAMIC_DIMENSIONS);
    o.shared[0].remove(&TRANSFORM);
    o
}

#[test]
fn a_frame_comes_with_its_own_values_and_the_header_is_read_once() {
    let d = TempDir::new("enh");
    let o = object();
    let bytes = o.build();
    let p = d.write("a.dcm", &bytes);
    let rev = SourceRevision::probe(&p).unwrap();
    let e = engine_with(&mgr(ByteCount::gib(1)), cfg());
    let pane = e.viewport(ViewportId(1));
    // Random access.
    let mut order: Vec<u32> = (0..120).collect();
    shuffle(&mut order, 3);
    let first = wait(&pane.request(at(&p, rev, order[0]), P::Interactive));
    first.result.unwrap();
    let header = e.metrics().bytes_read;
    for &k in &order {
        let f = wait(&pane.request(at(&p, rev, k), P::Interactive))
            .result
            .unwrap();
        let truth = &o.frames[k as usize].pixels;
        let got = f.pixels().to_pixel_buffer();
        assert_eq!(got, lean_dicom::PixelBuffer::U16(truth.clone()));
        let s = f64::from(truth[0]);
        assert_eq!(
            f.geometry().image_position_patient,
            Some([-10.0, -20.0, s * 2.0])
        );
        assert_eq!(f.rescale().unwrap().unwrap().slope, 1.0 + s);
    }
    // 119 frames of 512 bytes; the header (much larger) is not read again.
    assert_eq!(e.metrics().bytes_read - header, 119 * 512);
    assert!(header > 40_000);
}

/// The index and the file disagree about a frame: it is refused, and the next one is fine.
#[test]
fn a_frame_at_another_position_is_refused_and_the_next_one_is_shown() {
    let d = TempDir::new("enh-bad");
    let o = object();
    let p = d.write("a.dcm", &o.build());
    let rev = SourceRevision::probe(&p).unwrap();
    let e = engine_with(&mgr(ByteCount::gib(1)), cfg());
    let pane = e.viewport(ViewportId(1));
    let expect = |k: usize, shift: f64| {
        let z = f64::from(o.frames[k].pixels[0]) * 2.0 + shift;
        at(&p, rev, k as u32).expect(lean_decode::ExpectedIdentity {
            image_position: Some([-10.0, -20.0, z]),
            ..Default::default()
        })
    };
    assert!(
        wait(&pane.request(expect(7, 2.0), P::Interactive))
            .result
            .is_err()
    );
    assert!(
        wait(&pane.request(expect(8, 0.0), P::Interactive))
            .result
            .is_ok()
    );
    assert!(
        wait(&pane.request(expect(7, 0.0), P::Interactive))
            .result
            .is_ok()
    );
    assert!(
        wait(&pane.request(at(&p, rev, 120), P::Interactive))
            .result
            .is_err()
    );
}
