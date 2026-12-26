//! Performance measurement: `tools/08g2/run.ps1`. `LEAN_PERF_DIR` holds the inputs,
//! `LEAN_PERF_KINDS` (`native,rle`) the kinds to measure, `LEAN_PERF_ONE` a memory run with one
//! file. Only APIs that also existed before this measurement are used; the same file compiles on
//! the old baseline too.
mod common;

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Instant;

use common::*;
use lean_dicom::DicomReader;

/// Order: metadata, reading the file, decoding from the file, decoding from memory, engine (cold),
/// engine (warm).
const STAGES: [&str; 6] = [
    "meta",
    "dosya_oku",
    "coz_dosya",
    "coz_bellek",
    "motor_soguk",
    "motor_hazir",
];

fn sample(path: &Path) -> ([f64; 6], u64) {
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    let reader = DicomReader::default();
    let t = Instant::now();
    let meta = reader.read_metadata(path).unwrap();
    let a = ms(t);
    let t = Instant::now();
    let bytes = std::fs::read(path).unwrap();
    let b = ms(t);
    let len = bytes.len() as u64;
    let t = Instant::now();
    let file = std::fs::File::open(path).unwrap();
    let frame = reader.decode_frame_from(&file, len, &meta).unwrap();
    let c = ms(t);
    drop(frame);
    let t = Instant::now();
    let frame = reader
        .decode_frame_from(Cursor::new(&bytes), len, &meta)
        .unwrap();
    let d = ms(t);
    drop((frame, bytes));

    let m = mgr(ByteCount::gib(1));
    let e = engine_with(&m, cfg());
    let vp = e.viewport(ViewportId(0));
    let request = fr(path, SourceRevision::probe(path).unwrap(), 1);
    let mut engine = [0.0; 2];
    for slot in &mut engine {
        let t = Instant::now();
        let frame = wait(&vp.request(request.clone(), P::Interactive))
            .result
            .unwrap();
        *slot = ms(t);
        drop(frame);
    }
    assert_eq!(e.metrics().physical_decodes, 1);
    let peak = m.snapshot().metrics.peak_reserved.as_bytes();
    e.shutdown();
    assert_released(&m);
    ([a, b, c, d, engine[0], engine[1]], peak)
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}

#[test]
#[ignore = "Requires LEAN_PERF_DIR: tools/08g2/run.ps1"]
fn measure() {
    let dir = PathBuf::from(std::env::var_os("LEAN_PERF_DIR").expect("LEAN_PERF_DIR"));
    if let Ok(one) = std::env::var("LEAN_PERF_ONE") {
        // Only the production reader: the file buffer of the measuring rig itself does not mix into
        // the peak.
        let path = dir.join(&one);
        let reader = DicomReader::default();
        let started = Instant::now();
        while started.elapsed().as_millis() < 700 {
            drop(reader.read_frame(&path).unwrap());
        }
        return;
    }
    let kinds = std::env::var("LEAN_PERF_KINDS").unwrap_or_else(|_| "native,rle".into());
    println!("vaka;tur;asama;ornek;p50_ms;p95_ms;tepe_rezervasyon_bayt");
    for side in [512u32, 2048, 4096] {
        let samples = if side == 4096 { 10 } else { 20 };
        for label in ["sabit", "tekrarli", "gurultulu"] {
            let kinds: Vec<&str> = kinds.split(',').collect();
            let mut all = vec![vec![Vec::new(); STAGES.len()]; kinds.len()];
            let mut peaks = vec![0; kinds.len()];
            // Warm-up, then the kinds interleaved in turn (so that drift over time spreads equally
            // over both).
            for round in 0..samples + 3 {
                for (k, kind) in kinds.iter().enumerate() {
                    let (times, peak) = sample(&dir.join(format!("{label}-{side}-{kind}.dcm")));
                    peaks[k] = peak;
                    if round >= 3 {
                        for (stage, t) in all[k].iter_mut().zip(times) {
                            stage.push(t);
                        }
                    }
                }
            }
            for (k, kind) in kinds.iter().enumerate() {
                for (i, stage) in STAGES.iter().enumerate() {
                    println!(
                        "{label}-{side};{kind};{stage};{samples};{:.4};{:.4};{}",
                        percentile(&mut all[k][i], 0.5),
                        percentile(&mut all[k][i], 0.95),
                        peaks[k]
                    );
                }
            }
        }
    }
}
