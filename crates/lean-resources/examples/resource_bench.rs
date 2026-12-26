//! Light measurement (release). No real large buffer is allocated; the represented bytes are
//! counters only. Usage: cargo run --release -p lean-resources --example resource_bench
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use lean_resources::*;

fn req(b: u64) -> ResourceRequest {
    ResourceRequest::new(
        ResourceClass::DecodeWorking,
        ResourcePriority::Interactive,
        ByteCount::new(b),
    )
}

fn median(v: &mut [Duration]) -> Duration {
    v.sort();
    v[v.len() / 2]
}

fn single(label: &str, bytes: u64, hard: u64, n: usize) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::new(hard)));
    let blocker = (label == "failing").then(|| m.try_reserve(req(hard)).unwrap());
    let mut lat = Vec::with_capacity(n);
    let t = Instant::now();
    for _ in 0..n {
        let s = Instant::now();
        let r = m.try_reserve(req(bytes));
        drop(r);
        lat.push(s.elapsed());
    }
    let total = t.elapsed();
    let s = m.snapshot();
    println!(
        "single {label}: n={n} total_ms={:.2} ops_per_s={:.0} median_ns={} granted={} rejected={}",
        total.as_secs_f64() * 1e3,
        n as f64 / total.as_secs_f64(),
        median(&mut lat).as_nanos(),
        s.metrics.granted,
        s.metrics.rejected
    );
    drop(blocker);
}

fn contention(threads: usize, total_ops: usize) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
    let per = total_ops / threads;
    let t = Instant::now();
    let hs: Vec<_> = (0..threads)
        .map(|_| {
            let m = Arc::clone(&m);
            thread::spawn(move || {
                for _ in 0..per {
                    drop(m.try_reserve(req(1 << 20)));
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let d = t.elapsed();
    let s = m.snapshot();
    println!(
        "contention threads={threads}: ops={} total_ms={:.2} ops_per_s={:.0} rejected={} final_reserved={}",
        per * threads,
        d.as_secs_f64() * 1e3,
        (per * threads) as f64 / d.as_secs_f64(),
        s.metrics.rejected,
        s.reserved.as_bytes()
    );
}

fn arc_sharing(n: usize) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let b = TrackedBuffer::<u8>::new_filled(
        &m,
        ResourceClass::DecodedFrame,
        ResourcePriority::Visible,
        1 << 20,
        0,
    )
    .unwrap()
    .into_shared();
    let t = Instant::now();
    for _ in 0..n {
        let c = Arc::clone(&b);
        std::hint::black_box(&c);
    }
    let d = t.elapsed();
    println!(
        "arc clone+drop: n={n} total_ms={:.2} ns_per_pair={:.1} reserved={} active_reservations={}",
        d.as_secs_f64() * 1e3,
        d.as_nanos() as f64 / n as f64,
        m.snapshot().reserved,
        m.snapshot().active_reservations
    );
}

fn main() {
    for _ in 0..2 {
        single("small", 4096, 1 << 30, 100_000);
        single("medium", 64 << 20, 1 << 30, 100_000);
        single("failing", 1, 1 << 20, 100_000);
    }
    for t in [1, 2, 4, 8, 16] {
        contention(t, 800_000);
    }
    arc_sharing(10_000_000);
}
