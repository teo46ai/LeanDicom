//! G. End to end: real synthetic DICOM files → lean-index scan → presentation order → decode →
//! cache → second request hits → invalidation → source release. The pixels are compared directly
//! with the `lean-dicom` output.
mod common;

use std::path::Path;
use std::sync::Arc;

use common::*;
use lean_dicom::DicomReader;
use lean_index::{IndexEngine, ScanOptions, ScanRequest};

fn write_stack(d: &TempDir, n: i64, signed: bool) {
    for i in 0..n {
        let mut s = Synth::ct();
        s.shape(24, 20, 16, 16, u16::from(signed));
        s.ui(
            0x0008,
            0x0018,
            &format!("1.2.826.0.1.3680043.10.999.7.1.{i}"),
        )
        .ui(0x0020, 0x000E, "1.2.826.0.1.3680043.10.999.7.1")
        .is(0x0020, 0x0013, &(i + 1).to_string())
        .ds(0x0020, 0x0032, &format!("0\\0\\{}", i as f64 * 2.5));
        let px: Vec<u8> = (0..24 * 20_i32)
            .flat_map(|k| ((k * 13 + i as i32 * 101 - 700) as i16 as u16).to_le_bytes())
            .collect();
        s.pixel_ow(px);
        d.write(&format!("ct/{i:03}.dcm"), &s.build());
    }
}

#[test]
fn scan_select_decode_hit_invalidate_release() {
    for signed in [false, true] {
        let d = TempDir::new("e2e");
        write_stack(&d, 12, signed);
        let eng = IndexEngine::new(ScanOptions::default()).unwrap();
        let report = eng.scan(ScanRequest::directory(d.path(), true)).unwrap();
        let cand = report
            .index
            .candidates()
            .max_by_key(|c| c.instances.len())
            .unwrap();
        assert_eq!(cand.instances.len(), 12);

        let m = mgr(ByteCount::gib(1));
        let e = engine_with(&m, cfg());
        let vp = e.viewport(ViewportId(1));
        let reqs: Vec<FrameRequest> = cand
            .instances
            .iter()
            .map(|inst| {
                let src = &report.index.sources[inst.source.0 as usize];
                let rev = SourceRevision::new(src.file_size, src.modified);
                FrameRequest::new(
                    FrameKey::new(Arc::<Path>::from(src.path.as_path()), 0, rev),
                    SeriesTag(1),
                )
            })
            .collect();
        let reader = DicomReader::default();
        let mut first = Vec::new();
        for r in &reqs {
            let out = wait(&vp.request(r.clone(), P::Interactive));
            assert!(!out.from_cache);
            let f = out.result.unwrap();
            let (meta, direct) = reader.read_frame(&r.key.path).unwrap();
            assert_eq!(f.pixels().to_pixel_buffer(), direct.pixels);
            assert_eq!(f.format().signed(), signed, "signedness is kept");
            assert_eq!(*f.calibration(), meta.calibration, "calibration is kept");
            assert_eq!(f.rescale().unwrap().unwrap().intercept, -1024.0);
            first.push(f);
        }
        // second round: all hits, the same Arc
        for (r, f) in reqs.iter().zip(&first) {
            let o = wait(&vp.request(r.clone(), P::Interactive));
            assert!(o.from_cache);
            assert!(Arc::ptr_eq(o.result.as_ref().unwrap(), f));
        }
        let mt = e.metrics();
        assert_eq!((mt.physical_decodes, mt.cache_hits), (12, 12));
        drop(first);
        e.invalidate_series(SeriesTag(1));
        assert_eq!(e.snapshot().cache.entries, 0);
        assert!(vp.lookup_unverified(&reqs[0].key).is_none());
        e.shutdown();
        assert_released(&m);
    }
}
