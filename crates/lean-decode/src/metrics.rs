//! Low-cost counters (plain integers under the engine lock; no call per pixel). No patient
//! information, full path or raw UID is kept.
//!
//! "Prefetch useful": a frame decoded as a prefetch is consumed by a user request for the FIRST
//! time (a cache hit, or a subscription that arrives before decoding ends). A second use of the
//! same frame does not count as useful. "Wasted": a prefetch that is evicted/invalidated/cancelled
//! without ever being consumed (including those dropped from the queue).

use std::time::Duration;

const RING: usize = 8192;

#[derive(Debug, Clone, Default)]
pub(crate) struct Samples {
    buf: Vec<u32>, // mikrosaniye
    next: usize,
    total: u64,
    sum_us: u64,
}

impl Samples {
    pub fn record(&mut self, d: Duration) {
        let us = u32::try_from(d.as_micros()).unwrap_or(u32::MAX);
        if self.buf.len() < RING {
            self.buf.push(us);
        } else {
            self.buf[self.next] = us;
            self.next = (self.next + 1) % RING;
        }
        self.total = self.total.saturating_add(1);
        self.sum_us = self.sum_us.saturating_add(u64::from(us));
    }

    pub fn stats(&self) -> LatencyStats {
        if self.buf.is_empty() {
            return LatencyStats::default();
        }
        let mut v = self.buf.clone();
        v.sort_unstable();
        let at = |p: f64| {
            Duration::from_micros(u64::from(v[((v.len() - 1) as f64 * p).round() as usize]))
        };
        LatencyStats {
            count: self.total,
            p50: at(0.50),
            p95: at(0.95),
            p99: at(0.99),
            max: Duration::from_micros(u64::from(*v.last().unwrap_or(&0))),
            mean: Duration::from_micros(self.sum_us / self.total.max(1)),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LatencyStats {
    pub count: u64,
    pub p50: Duration,
    pub p95: Duration,
    pub p99: Duration,
    pub max: Duration,
    pub mean: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct DecodeMetrics {
    /// Logical requests (foreground `request`).
    pub requests: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    /// Physical decodes (`decode_frame` calls on a file). SEPARATE from logical requests.
    pub physical_decodes: u64,
    /// The part of `physical_decodes` that ended without any foreground subscriber: thumbnails and
    /// prefetch. A speculative job that a visible view joined counts as foreground work.
    pub background_decodes: u64,
    pub shared_inflight: u64,
    pub prefetch_submitted: u64,
    pub prefetch_completed: u64,
    pub prefetch_useful: u64,
    pub prefetch_wasted: u64,
    pub prefetch_rejected: u64,
    pub foreground_promotions: u64,
    pub cancelled_requests: u64,
    pub stale_results_rejected: u64,
    pub source_invalidations: u64,
    pub evictions: u64,
    pub uncached_deliveries: u64,
    pub resource_rejections: u64,
    pub failures: u64,
    /// Refused RLE decodes, in `RleDefect as usize` order (also counted in `failures`).
    pub rle_rejected: [u64; lean_dicom::RleDefect::COUNT],
    /// Refused JPEG Lossless decodes (corrupt stream; also counted in `failures`).
    pub jpeg_rejected: u64,
    pub queue_depth: usize,
    pub peak_queue_depth: usize,
    pub bytes_read: u64,
    pub revalidations: u64,
    /// Cache reclaim attempts before a foreground reservation, and the payload bytes reclaimed.
    pub reclaim_attempts: u64,
    /// Controlled re-admissions made for foreground subscribers after a speculative admission was
    /// refused.
    pub foreground_readmissions: u64,
    pub reclaimed_bytes: u64,
    pub decode_latency: LatencyStats,
    pub ready_all: LatencyStats,
    pub ready_miss: LatencyStats,
}

impl DecodeMetrics {
    pub fn hit_ratio(&self) -> f64 {
        let t = self.cache_hits + self.cache_misses;
        if t == 0 {
            0.0
        } else {
            self.cache_hits as f64 / t as f64
        }
    }
    pub fn useful_prefetch_ratio(&self) -> f64 {
        let done = self.prefetch_useful + self.prefetch_wasted;
        if done == 0 {
            0.0
        } else {
            self.prefetch_useful as f64 / done as f64
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Meter {
    pub m: DecodeMetrics,
    pub decode: Samples,
    pub ready_all: Samples,
    pub ready_miss: Samples,
    /// EMA of the decode latency (seconds); for the prefetch plan.
    pub decode_ema_s: Option<f64>,
    pub last_payload: u64,
}

impl Meter {
    pub fn snapshot(&self, depth: usize) -> DecodeMetrics {
        let mut m = self.m.clone();
        m.queue_depth = depth;
        m.decode_latency = self.decode.stats();
        m.ready_all = self.ready_all.stats();
        m.ready_miss = self.ready_miss.stats();
        m
    }
    pub fn note_decode(&mut self, d: Duration) {
        self.decode.record(d);
        let s = d.as_secs_f64();
        self.decode_ema_s = Some(self.decode_ema_s.map_or(s, |e| 0.3 * s + 0.7 * e));
    }
}
