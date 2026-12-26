//! JPEG Baseline (`.50`) engine measurement (release). Usage:
//!   cargo run -p lean-decode --release --features jpeg-baseline --example jpeg50_measure --
//!   [repeats]
//! Noisy 512² and 2048² synthetic `.50` files are written to a temporary folder (deleted when the
//! run ends).
//! Measured: the time from an engine request on a real file to its result (read + fragment assembly
//! + decode; presentation, GPU and window/level are NOT included), the peak managed reservation in
//!   a fresh manager, and the time for all reservations to return to zero after a cancellation. Every
//!   measurement uses a new engine and a new manager (no cache).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_decode::*;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};

#[path = "../../lean-dicom/tests/support/mod.rs"]
mod synth;

fn noise(n: usize, seed: u32) -> Vec<u8> {
    let mut s = 0x9E37_79B9u32 ^ seed;
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s >> 11) as u8
        })
        .collect()
}

fn write(dir: &Path, side: u16) -> (PathBuf, u64, usize) {
    let n = usize::from(side) * usize::from(side);
    let jpeg = synth::jpeg50::encode(&noise(n, side.into()), side, side, &synth::jpeg50::quant());
    let mut s = synth::Synth::ct();
    s.shape(side, side, 8, 8, 0);
    // 64 KiB fragments: the multi-fragment assembly path is measured too.
    let parts = jpeg.len().div_ceil(64 << 10).max(1);
    s.jpeg_baseline(&jpeg, parts);
    let bytes = s.build();
    let path = dir.join(format!("gurultu-{side}.dcm"));
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes.len() as u64, jpeg.len())
}

fn request(path: &Path, series: u64) -> FrameRequest {
    let rev = SourceRevision::probe(path).unwrap();
    FrameRequest::new(
        FrameKey::new(Arc::<Path>::from(path), 0, rev),
        SeriesTag(series),
    )
}

fn fresh() -> (Arc<ResourceManager>, Engine) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
    let e = Engine::new(DecodeConfig::default(), m.clone()).unwrap();
    (m, e)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn idle(m: &ResourceManager) -> bool {
    let s = m.snapshot();
    s.reserved == ByteCount::ZERO && s.allocated == ByteCount::ZERO && s.active_reservations == 0
}

fn main() {
    let repeats: usize = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(15);
    let dir = std::env::temp_dir().join(format!("lean-jpeg50-measure-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for side in [512u16, 2048] {
        let (path, file, stream) = write(&dir, side);
        let out = u64::from(side) * u64::from(side);
        let (mut times, mut peaks) = (Vec::new(), Vec::new());
        for r in 0..repeats {
            let (m, e) = fresh();
            let vp = e.viewport(ViewportId(0));
            let t = Instant::now();
            let o = vp
                .request(request(&path, r as u64), ResourcePriority::Interactive)
                .wait(Duration::from_secs(60))
                .unwrap();
            let ms = t.elapsed().as_secs_f64() * 1e3;
            let frame = o.result.unwrap();
            assert!(frame.lossy());
            assert_eq!(frame.payload_bytes().as_bytes(), out);
            drop(frame);
            peaks.push(m.snapshot().metrics.peak_reserved.as_bytes());
            e.shutdown();
            assert!(idle(&m), "leak");
            if r > 0 {
                times.push(ms); // the first round warms up
            }
        }
        // Cancellation: the subscription is cancelled after the compressed buffer has been
        // allocated (decoding has started); the time until all reservations return to zero. The
        // result must not become a frame.
        let (mut back, mut outcomes) = (Vec::new(), [0usize; 2]);
        for r in 0..repeats {
            let (m, e) = fresh();
            let vp = e.viewport(ViewportId(0));
            let ticket = vp.request(
                request(&path, 1000 + r as u64),
                ResourcePriority::Interactive,
            );
            let started = Instant::now();
            while m.snapshot().reserved == ByteCount::ZERO
                && started.elapsed() < Duration::from_secs(5)
            {
                std::hint::spin_loop();
            }
            let t = Instant::now();
            ticket.cancel();
            while !idle(&m) && t.elapsed() < Duration::from_secs(10) {
                std::hint::spin_loop();
            }
            back.push(t.elapsed().as_secs_f64() * 1e3);
            let o = ticket.wait(Duration::from_secs(10)).unwrap();
            outcomes[usize::from(o.result.is_ok())] += 1;
            e.shutdown();
            assert!(idle(&m), "leak after cancellation");
        }
        let cancelled = outcomes[0];
        let worst = back.iter().copied().fold(0.0, f64::max);
        println!(
            "{{\"kenar\":{side},\"dosya_bayt\":{file},\"akis_bayt\":{stream},\"cikis_bayt\":{out},\
             \"tur\":{},\"motor_ortanca_ms\":{:.3},\"motor_en_kotu_ms\":{:.3},\
             \"tepe_rezervasyon_bayt\":{},\"tepe_eksi_cikis_bayt\":{},\
             \"iptal_sifira_donus_ortanca_ms\":{:.3},\"iptal_sifira_donus_en_kotu_ms\":{worst:.3},\
             \"iptal_sonucu_iptal\":{cancelled},\"iptal_sonucu_kare\":{}}}",
            times.len(),
            median(times.clone()),
            times.iter().copied().fold(0.0, f64::max),
            peaks.iter().max().unwrap(),
            peaks.iter().max().unwrap() - out,
            median(back),
            outcomes[1],
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
