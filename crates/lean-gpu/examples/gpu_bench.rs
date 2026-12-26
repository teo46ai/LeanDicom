//! Release measurement: `cargo run -p lean-gpu --features gpu --release --example gpu_bench`. Times
//! are CPU wall clock; they are NOT GPU kernel time. No comparison with CPU render is made. Bytes
//! are the logical reservation of `ResourceManager`; they are NOT physical VRAM or process RSS. Not
//! counted: fixture (source `Vec`), independent expected data, the single-line temporary `Vec` in
//! the upload.
use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_gpu::*;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority as P};

const ROUNDS: usize = 3;
const PER_ROUND: usize = 10;
const T: Duration = Duration::from_secs(30);

/// p50/p95, microseconds (nearest rank).
fn pct(mut v: Vec<f64>) -> String {
    v.sort_by(f64::total_cmp);
    let at = |p: f64| v[((v.len() as f64 * p).ceil() as usize).clamp(1, v.len()) - 1];
    format!("{:.0}/{:.0}", at(0.5), at(0.95))
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn main() {
    println!("times µs, p50/p95; n = {ROUNDS} rounds x {PER_ROUND}; bytes are logical reservation");
    for backend in [Backend::Dx12, Backend::Vulkan] {
        if let Err(e) = bench(backend) {
            println!("{backend:?}: FAILED {e}");
            std::process::exit(1);
        }
    }
}

/// A different pattern in each sample; expected bytes are independent of the production code.
fn fixture(side: u32, bits: u32, seed: usize) -> Result<(SyntheticFrame, Vec<u8>), GpuError> {
    let n = (side * side) as usize;
    let (pixels, expect) = if bits == 8 {
        let v: Vec<u8> = (0..n).map(|k| ((k + seed * 7) % 251) as u8).collect();
        (SyntheticPixels::U8(v.clone()), v)
    } else {
        let v: Vec<u16> = (0..n).map(|k| ((k + seed * 977) % 65521) as u16).collect();
        let le = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        (SyntheticPixels::U16(v), le)
    };
    Ok((SyntheticFrame::new(side, side, pixels)?, expect))
}

fn bench(backend: Backend) -> Result<(), GpuError> {
    let mut init = Vec::new();
    for _ in 0..ROUNDS {
        let t = Instant::now();
        let device = connect(backend, &ConnectOptions::default())?;
        init.push(us(t.elapsed()));
        drop(black_box(device)); // device release time is not part of the measurement
    }
    println!("\n## {backend:?} · device open {}", pct(init));
    println!(
        "size bits | preparation | submit | completion | total upload | hit | read-back | \
         verification | differing pixels/bytes | upload stage B | read-back peak B | live output \
         B | eviction"
    );
    let (mut bad_pixels, mut bad_bytes, mut seed) = (0usize, 0usize, 0usize);
    for side in [512u32, 1024, 2048, 4096] {
        for bits in [8u32, 16] {
            // Separate manager per size: the peak covers only this row's stages.
            let manager: Arc<ResourceManager> =
                ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
            let cache = GpuCache::new(
                connect(backend, &ConnectOptions::default())?,
                manager.clone(),
                CacheConfig {
                    gpu_budget: 96 << 20, // artificial: eviction is forced at large sizes
                    max_in_flight: 4,
                    max_entries: 64,
                    ..CacheConfig::default()
                },
            );
            let reserved = || manager.snapshot().reserved.as_bytes();
            let mut m: [Vec<f64>; 7] = Default::default();
            let (mut upload_phase, mut output_live) = (0u64, 0u64);
            let (mut row_pixels, mut row_bytes) = (0usize, 0usize);
            for _ in 0..ROUNDS * PER_ROUND {
                seed += 1;
                let (frame, expect) = fixture(side, bits, seed)?;
                let t = Instant::now();
                let (g, hit) = cache.acquire_synthetic(&frame, P::Interactive)?;
                upload_phase = upload_phase.max(reserved());
                let sent = Instant::now();
                cache.wait(&g, T, &|| false)?;
                m[2].push(us(sent.elapsed()));
                m[3].push(us(t.elapsed()));
                assert!(!hit);
                m[0].push(us(g.timing().prepare));
                m[1].push(us(g.timing().submit));
                let t = Instant::now();
                let (_, hit) = black_box(cache.acquire_synthetic(&frame, P::Interactive)?);
                m[4].push(us(t.elapsed()));
                assert!(hit);
                let t = Instant::now();
                let got = cache.readback(&g, T)?;
                m[5].push(us(t.elapsed()));
                output_live = output_live.max(reserved());
                let t = Instant::now();
                let bpp = bits as usize / 8;
                row_bytes += got.iter().zip(&expect).filter(|(a, b)| a != b).count()
                    + got.len().abs_diff(expect.len());
                row_pixels += got
                    .chunks(bpp)
                    .zip(expect.chunks(bpp))
                    .filter(|(a, b)| a != b)
                    .count();
                m[6].push(us(t.elapsed()));
            }
            let peak = manager.snapshot().metrics.peak_reserved.as_bytes();
            let evictions = cache.stats().evictions;
            cache.shutdown(T)?;
            if (reserved(), cache.stats().gpu_reserved) != (0, 0) {
                return Err(GpuError::Internal("leaked reservation".into()));
            }
            let [a, b, c, d, e, f, g] = m.map(pct);
            println!(
                "{side} {bits} | {a} | {b} | {c} | {d} | {e} | {f} | {g} | {row_pixels}/{row_bytes} | {upload_phase} | {peak} | {output_live} | {evictions}"
            );
            bad_pixels += row_pixels;
            bad_bytes += row_bytes;
        }
    }
    println!("total differing pixels {bad_pixels}, bytes {bad_bytes}; reservations 0 at shutdown");
    if bad_bytes != 0 {
        return Err(GpuError::Internal("pixel difference".into()));
    }
    Ok(())
}
