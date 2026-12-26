//! Measurement counters. NOT process memory; these are the engine's own accept and queue
//! measurements.

use std::time::Duration;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScanStats {
    pub workers: usize,
    /// From start to end (including shutdown).
    pub total: Duration,
    /// From start to the moment discovery ended.
    pub discovery: Duration,
    /// From start to the first `FirstDisplayCandidate`; `None` if there is no first candidate.
    pub first_candidate: Option<Duration>,
    pub grouping: Duration,
    pub sorting: Duration,
    /// Total bytes read from the source: pre-scan plus back end (including buffer granularity).
    pub metadata_bytes_read: u64,
    /// Peak length of the work queue.
    pub max_pending_jobs: usize,
    /// Peak length of the result queue.
    pub max_pending_results: usize,
    /// Peak number of files open at the same time (reading).
    pub max_concurrent_jobs: usize,
    /// Peak value of the ESTIMATE of accepted metadata bytes (not real RAM).
    pub peak_admitted_bytes: u64,
    /// Number of permits not returned at the end (should be 0).
    pub permits_outstanding: usize,
    /// Number of dropped events (slow consumer).
    pub events_dropped: u64,
    /// Work that was queued but left unprocessed (cancelled or limit).
    pub abandoned_jobs: u64,
}
