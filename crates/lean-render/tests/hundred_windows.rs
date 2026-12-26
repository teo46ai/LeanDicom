//! Test: real binary synthetic CT → lean-index → lean-decode strict request → DecodedFrame →
//! lean-render. The SAME image is ACTUALLY rendered with 100 DIFFERENT windows; raw decoding
//! happens only once.
mod common;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use lean_index::{IndexEngine, ScanOptions, ScanRequest};
use lean_pixel::Curve;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};

const N: usize = 256;

fn fnv(v: &[u8]) -> u64 {
    v.iter().fold(0xcbf29ce484222325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

#[test]
fn one_decode_one_hundred_real_renders_with_distinct_windows() {
    let dir = Dir::new("hundred");
    // Deterministic gradient with a wide histogram: stored = x*16 + y/16 (0..4095+), rescale -1024.
    let mut sp = Spec::new(N as u16, N as u16, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(-1024.0);
    let values: Vec<i32> = (0..N * N)
        .map(|i| ((i % N) * 16 + (i / N) / 16) as i32)
        .collect();
    let mut bytes = sp.build(&values);
    // A real Study/Series/SOP identity is already in Synth::ct; the file is a single slice.
    dir.write("ct/000.dcm", &std::mem::take(&mut bytes));

    // lean-index scan: candidate and source record.
    let report = IndexEngine::new(ScanOptions::default())
        .unwrap()
        .scan(ScanRequest::directory(&dir.0, true))
        .unwrap();
    let cand = report.index.candidates().next().expect("aday");
    assert_eq!(cand.instances.len(), 1);
    let src = &report.index.sources[cand.instances[0].source.0 as usize];
    let rev = lean_decode::SourceRevision::new(src.file_size, src.modified);
    let req = FrameRequest::new(
        FrameKey::new(Arc::<Path>::from(src.path.as_path()), 0, rev),
        SeriesTag(1),
    );

    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
    let engine = Engine::new(DecodeConfig::default(), manager.clone()).unwrap();
    let vp = engine.viewport(ViewportId(1));
    let frame = vp
        .request(req.clone(), ResourcePriority::Interactive)
        .wait(Duration::from_secs(30))
        .unwrap()
        .result
        .unwrap();
    let before = frame.pixels().to_pixel_buffer();

    let renderer = CpuRenderer::new(manager.clone(), 8, 32 << 20);
    let cancel = RenderCancellation::new();
    let mut used = HashSet::new();
    let mut outputs = HashSet::new();
    let probes = [
        (0usize, 0usize),
        (N - 1, 0),
        (0, N - 1),
        (N - 1, N - 1),
        (N / 2, N / 2),
        (17, 201),
        (123, 45),
        (200, 100),
    ];
    for i in 0..100usize {
        let (c, w) = (-500.0 + 13.0 * i as f64, 200.0 + 37.0 * i as f64);
        assert!(used.insert((c.to_bits(), w.to_bits())), "window repeat");
        let base = RenderOptions {
            window: WindowSource::Manual {
                center: c,
                width: w,
            },
            curve: Some(Curve::Linear),
            output: OutputFormat::Gray8,
            ..Default::default()
        };
        let lut = renderer
            .render(
                &frame,
                &RenderOptions {
                    mode: RenderMode::Lut,
                    ..base
                },
                &cancel,
            )
            .unwrap();
        let sc = renderer
            .render(
                &frame,
                &RenderOptions {
                    mode: RenderMode::Scalar,
                    ..base
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(lut.1.path, RenderPath::Lut);
        assert_eq!(sc.1.path, RenderPath::Scalar);
        let (lv, sv) = (gray8(&lut), gray8(&sc));
        assert_eq!(lv, sv, "window {i}: LUT = scalar");
        // Independent reference at selected pixels (modality = stored - 1024)
        for &(x, y) in &probes {
            let m = values[y * N + x] as f64 - 1024.0;
            let t = ((m - (c - 0.5)) / (w - 1.0) + 0.5).clamp(0.0, 1.0);
            assert_eq!(
                u32::from(lv[y * N + x]),
                ((t * 65535.0) as u32) >> 8,
                "window {i} pixel ({x},{y})"
            );
        }
        outputs.insert(fnv(&lv));
    }
    assert_eq!(used.len(), 100);
    assert_eq!(
        outputs.len(),
        100,
        "100 windows must produce 100 different images"
    );
    // Raw decoding happens once; the raw buffer did not change; window changes did not corrupt the
    // cache.
    let again = vp
        .request(req, ResourcePriority::Interactive)
        .wait(Duration::from_secs(30))
        .unwrap();
    assert!(again.from_cache);
    assert_eq!(engine.metrics().physical_decodes, 1);
    assert_eq!(
        frame.pixels().to_pixel_buffer(),
        before,
        "raw input unchanged"
    );
    // The LUT cache did not grow without limit.
    let m = renderer.lut_metrics();
    assert!(m.entries <= 8, "entries={}", m.entries);
    assert!(m.evictions >= 92, "evictions={}", m.evictions);
    assert!(m.bytes <= 32 << 20);
    println!(
        "HUNDRED renders=200 distinct_windows=100 physical_decodes=1 lut_entries={} lut_evictions={} lut_bytes={}",
        m.entries, m.evictions, m.bytes
    );
    // Shutdown: the reservation drops to zero once external owners release it.
    renderer.clear_luts();
    drop(again);
    drop(frame);
    vp.cancel_prefetch_except(&Default::default());
    engine.shutdown();
    assert_eq!(manager.snapshot().reserved.as_bytes(), 0);
}
