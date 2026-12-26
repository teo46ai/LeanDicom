//! Product path measurements (only `jpeg-lossless`, `--ignored`): cost of the part count and
//! cancellation latency. `LEAN_PERF_DIR`: output of `tools/08g3d/bench_files.py`. CSV rows are
//! written to stdout.
#![cfg(feature = "jpeg-lossless")]
mod support;

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lean_dicom::{DecodeControl, DicomReader};
use support::jpeg::{self, flat};
use support::*;

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// The same 512² stream is split into 1..65536 parts: each part at least 2 bytes; the extra
/// structure cost is measured.
#[test]
#[ignore = "measurement: tools/08g3d/run.ps1"]
fn fragment_count_cost() {
    let mut s = Synth::ct();
    s.shape(512, 512, 16, 12, 0).remove(0x0028, 0x0030);
    let mut seed = 5u32;
    let codes: Vec<u16> = (0..512 * 512)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed & 0xFFF) as u16
        })
        .collect();
    let data = jpeg::even(jpeg::stream(&codes, 512, 512, 12, &flat()));
    println!("parca;tutamac;ornek;p50_ms;p95_ms");
    for parts in [1usize, 16, 256, 4096, 16384, 65536] {
        let pieces: Vec<Vec<u8>> = if parts == 1 {
            vec![data.clone()]
        } else {
            let step = (data.len() / parts) & !1;
            (0..parts)
                .map(|i| {
                    data[i * step..if i + 1 == parts {
                        data.len()
                    } else {
                        (i + 1) * step
                    }]
                        .to_vec()
                })
                .collect()
        };
        let mut file = s.clone();
        file.transfer_syntax("1.2.840.10008.1.2.4.70")
            .pixel_items(jpeg::items(&pieces));
        let bytes = file.build();
        let temp = TempFile::new(&bytes);
        let reader = DicomReader::default();
        let (meta, _) = reader.read_metadata(&temp.path).map(|m| (m, ())).unwrap();
        for handle in ["dosya", "bellek"] {
            let mut times = Vec::new();
            for round in 0..13 {
                let t = Instant::now();
                let ok = if handle == "dosya" {
                    let f = std::fs::File::open(&temp.path).unwrap();
                    reader
                        .decode_frame_from(&f, bytes.len() as u64, &meta)
                        .is_ok()
                } else {
                    reader
                        .decode_frame_from(Cursor::new(&bytes), bytes.len() as u64, &meta)
                        .is_ok()
                };
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                // 65536 parts is not just above the limit; both acceptance and the `parca-sayisi`
                // refusal are measured.
                let _ = ok;
                if round >= 3 {
                    times.push(ms);
                }
            }
            println!(
                "{parts};{handle};{};{:.3};{:.3}",
                times.len(),
                percentile(&mut times.clone(), 0.5),
                percentile(&mut times, 0.95)
            );
        }
    }
}

/// The flag is removed from another thread at various moments of decoding; latency = from the flag
/// to the return.
#[test]
#[ignore = "measurement: tools/08g3d/run.ps1"]
fn cancel_latency() {
    let dir = PathBuf::from(std::env::var_os("LEAN_PERF_DIR").expect("LEAN_PERF_DIR"));
    println!("dosya;tam_p50_ms;deneme;iptal;gecikme_p50_ms;gecikme_p95_ms;gecikme_en_buyuk_ms");
    for name in [
        "gurultulu-2048-jpeg.dcm",
        "gurultulu-4096-jpeg.dcm",
        "tekrarli-4096-jpeg.dcm",
    ] {
        let path = dir.join(name);
        let reader = DicomReader::default();
        let meta = reader.read_metadata(&path).unwrap();
        let len = std::fs::metadata(&path).unwrap().len();
        let run = |flag: &AtomicBool| {
            let f = std::fs::File::open(&path).unwrap();
            let raised = || flag.load(Ordering::Relaxed);
            reader.decode_frame_controlled(&f, len, &meta, &DecodeControl::new(&raised))
        };
        let mut full: Vec<f64> = (0..7)
            .map(|_| {
                let t = Instant::now();
                run(&AtomicBool::new(false)).unwrap();
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        let total = percentile(&mut full, 0.5);
        let (mut late, mut tried, mut cancelled) = (Vec::new(), 0, 0);
        for i in 0..40 {
            let share = f64::from(i % 20) / 22.0;
            let flag = AtomicBool::new(false);
            std::thread::scope(|scope| {
                let setter = scope.spawn(|| {
                    let until = Instant::now() + Duration::from_secs_f64(total * share / 1e3);
                    while Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    flag.store(true, Ordering::Relaxed);
                    Instant::now()
                });
                let result = run(&flag);
                let end = Instant::now();
                tried += 1;
                if result.is_err() {
                    cancelled += 1;
                    late.push(
                        end.saturating_duration_since(setter.join().unwrap())
                            .as_secs_f64()
                            * 1e3,
                    );
                }
            });
        }
        println!(
            "{name};{total:.3};{tried};{cancelled};{:.4};{:.4};{:.4}",
            percentile(&mut late.clone(), 0.5),
            percentile(&mut late.clone(), 0.95),
            late.iter().copied().fold(0.0, f64::max)
        );
    }
}
