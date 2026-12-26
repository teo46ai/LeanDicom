//! Progress counters and event channel.
//!
//! Counter relationships (exact at scan end; during the scan each counter is consistent
//! individually):
//! - `discovered`: number of NORMAL files discovered (folders are not counted).
//! - `queued`: jobs accepted into the worker queue. `discovered - queued` = those skipped at
//!   discovery (within `skipped`) and those not entering the queue due to limit/cancel.
//! - `processed`: jobs finished by a worker.
//!   `processed = indexed + unsupported + invalid + failed + (skipped - skipped_extensions)`;
//!   skipped extensions are counted at discovery and do not enter the queue.
//! - `queued = processed + abandoned` (not processed due to cancel/limit).
//! - `discovered = queued + skipped_extensions + not_queued` (left out before entering the queue).
//! - Folder read failure, a skipped symlink/junction and a missing root input do NOT enter the FILE
//!   counters; they are only in `ScanReport::issues` and `IssueSummary`.
//! - `duplicate`: indexed records carrying the same SOP UID (a subset of `indexed`). While running
//!   it is an estimate of "same SOP UID seen so far"; the final value is recomputed from
//!   `StudyIndex` at finalization.
//! - If the total is unknown (`discovery_complete == false`), no percentage is derived.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use crate::diagnostics::LimitReason;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScanId(pub u64);

static NEXT_SCAN: AtomicU64 = AtomicU64::new(1);

impl ScanId {
    pub(crate) fn next() -> Self {
        Self(NEXT_SCAN.fetch_add(1, Ordering::Relaxed))
    }
}

/// Runtime identity: temporary during the scan, depends on arrival order; NOT present in the final
/// index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuntimeId(pub u32);

#[derive(Default)]
pub(crate) struct Counters {
    pub discovered: AtomicU64,
    pub queued: AtomicU64,
    pub processed: AtomicU64,
    pub indexed: AtomicU64,
    pub unsupported: AtomicU64,
    pub invalid: AtomicU64,
    pub skipped: AtomicU64,
    pub duplicate: AtomicU64,
    pub failed: AtomicU64,
    pub discovery_complete: AtomicBool,
}

impl Counters {
    pub fn add(c: &AtomicU64) {
        c.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> ScanProgress {
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        ScanProgress {
            discovered: g(&self.discovered),
            queued: g(&self.queued),
            processed: g(&self.processed),
            indexed: g(&self.indexed),
            unsupported: g(&self.unsupported),
            invalid: g(&self.invalid),
            skipped: g(&self.skipped),
            duplicate: g(&self.duplicate),
            failed: g(&self.failed),
            discovery_complete: self.discovery_complete.load(Ordering::Acquire),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScanProgress {
    pub discovered: u64,
    pub queued: u64,
    pub processed: u64,
    pub indexed: u64,
    pub unsupported: u64,
    pub invalid: u64,
    pub skipped: u64,
    pub duplicate: u64,
    pub failed: u64,
    /// Whether discovery has finished. If not, the total is unknown.
    pub discovery_complete: bool,
}

/// Small, copyable events: they carry no index or record copy.
#[derive(Debug, Clone, PartialEq)]
pub enum ScanEvent {
    Started {
        scan: ScanId,
    },
    /// An instance first indexed that is a candidate for local pixel decoding based on metadata.
    /// Pixels are NOT decoded; displayability is not guaranteed. `job`: discovery sequence number.
    FirstDisplayCandidate {
        scan: ScanId,
        job: u64,
    },
    StudyDiscovered {
        scan: ScanId,
        study: RuntimeId,
    },
    SeriesDiscovered {
        scan: ScanId,
        series: RuntimeId,
    },
    Progress {
        scan: ScanId,
        progress: ScanProgress,
    },
    LimitReached {
        scan: ScanId,
        limit: LimitReason,
    },
    Completed {
        scan: ScanId,
    },
    Cancelled {
        scan: ScanId,
    },
    Failed {
        scan: ScanId,
    },
}

impl ScanEvent {
    fn is_progress(&self) -> bool {
        matches!(self, Self::Progress { .. })
    }
}

struct SinkState {
    items: VecDeque<ScanEvent>,
}

/// Bounded event queue. The scan NEVER waits because of this queue: if full, the oldest `Progress`
/// is dropped first; otherwise the oldest event is dropped (and counted). A terminal event always
/// enters the queue. If the receiver closes, event production silently stops.
pub(crate) struct EventSink {
    state: Mutex<SinkState>,
    cv: Condvar,
    capacity: usize,
    closed: AtomicBool,
    dropped: AtomicU64,
}

fn lock(m: &Mutex<SinkState>) -> MutexGuard<'_, SinkState> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl EventSink {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SinkState {
                items: VecDeque::new(),
            }),
            cv: Condvar::new(),
            capacity: capacity.max(1),
            closed: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
        })
    }

    pub fn push(&self, ev: ScanEvent) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let mut s = lock(&self.state);
        if s.items.len() >= self.capacity {
            if let Some(p) = s.items.iter().position(ScanEvent::is_progress) {
                s.items.remove(p);
            } else if ev.is_progress() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            } else {
                s.items.pop_front();
            }
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        s.items.push_back(ev);
        drop(s);
        self.cv.notify_one();
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Event receiver. When it is dropped, event production stops; the scan continues (to stop the
/// scan, use `cancel`).
pub struct EventReceiver {
    sink: Arc<EventSink>,
}

impl EventReceiver {
    pub(crate) fn new(sink: Arc<EventSink>) -> Self {
        Self { sink }
    }

    pub fn try_recv(&self) -> Option<ScanEvent> {
        lock(&self.sink.state).items.pop_front()
    }

    /// Waits until an event arrives or the timeout expires.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<ScanEvent> {
        let mut s = lock(&self.sink.state);
        if let Some(e) = s.items.pop_front() {
            return Some(e);
        }
        s = self
            .sink
            .cv
            .wait_timeout(s, timeout)
            .unwrap_or_else(|e| e.into_inner())
            .0;
        s.items.pop_front()
    }

    /// Number of dropped events (slow consumer).
    pub fn dropped(&self) -> u64 {
        self.sink.dropped()
    }
}

impl Drop for EventReceiver {
    fn drop(&mut self) {
        self.sink.closed.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(n: u64) -> ScanEvent {
        ScanEvent::Progress {
            scan: ScanId(1),
            progress: ScanProgress {
                processed: n,
                ..Default::default()
            },
        }
    }

    #[test]
    fn full_sink_drops_progress_first_and_keeps_terminal() {
        let sink = EventSink::new(2);
        let rx = EventReceiver::new(Arc::clone(&sink));
        sink.push(ScanEvent::Started { scan: ScanId(1) });
        sink.push(p(1));
        sink.push(p(2)); // full: oldest progress dropped
        sink.push(ScanEvent::Completed { scan: ScanId(1) }); // full: remaining progress dropped
        let mut got = Vec::new();
        while let Some(e) = rx.try_recv() {
            got.push(e);
        }
        assert_eq!(
            got,
            [
                ScanEvent::Started { scan: ScanId(1) },
                ScanEvent::Completed { scan: ScanId(1) }
            ]
        );
        assert_eq!(rx.dropped(), 2);
    }

    #[test]
    fn closed_receiver_stops_event_production() {
        let sink = EventSink::new(2);
        drop(EventReceiver::new(Arc::clone(&sink)));
        sink.push(p(1));
        assert_eq!(sink.dropped(), 0);
        assert!(lock(&sink.state).items.is_empty());
    }
}
