//! OS measurement and policy are separate. This module contains only the interface and test
//! providers; there is no real Windows provider (see docs/RESOURCE_MANAGER.md).

use std::sync::Mutex;
use std::time::Duration;

use crate::bytes::ByteCount;
use crate::error::ProviderError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub total_physical: ByteCount,
    pub available_physical: ByteCount,
    /// 0..=100; `None` if unknown.
    pub load_percent: Option<u8>,
    pub process_working_set: Option<ByteCount>,
    pub process_private: Option<ByteCount>,
    pub commit_available: Option<ByteCount>,
    /// The provider's monotonic clock (e.g. since process start).
    pub timestamp: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotError {
    ZeroTotal,
    AvailableExceedsTotal,
    LoadOutOfRange,
}

impl MemorySnapshot {
    pub fn new(total: ByteCount, available: ByteCount) -> Self {
        Self {
            total_physical: total,
            available_physical: available,
            load_percent: None,
            process_working_set: None,
            process_private: None,
            commit_available: None,
            timestamp: Duration::ZERO,
        }
    }
    pub fn with_load(mut self, load: u8) -> Self {
        self.load_percent = Some(load);
        self
    }
    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.total_physical.is_zero() {
            return Err(SnapshotError::ZeroTotal);
        }
        if self.available_physical > self.total_physical {
            return Err(SnapshotError::AvailableExceedsTotal);
        }
        if self.load_percent.is_some_and(|l| l > 100) {
            return Err(SnapshotError::LoadOutOfRange);
        }
        Ok(())
    }
}

/// Not called for each pixel or frame; for sparse (per-second) sampling.
pub trait MemoryProvider: Send + Sync {
    fn sample(&self) -> Result<MemorySnapshot, ProviderError>;
}

/// Test provider: the value and the error are changed with `set`/`fail`.
#[derive(Debug)]
pub struct MockProvider {
    value: Mutex<Result<MemorySnapshot, ProviderError>>,
}

impl MockProvider {
    pub fn new(s: MemorySnapshot) -> Self {
        Self {
            value: Mutex::new(Ok(s)),
        }
    }
    pub fn unavailable() -> Self {
        Self {
            value: Mutex::new(Err(ProviderError::Unavailable)),
        }
    }
    pub fn set(&self, s: MemorySnapshot) {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Ok(s);
    }
    pub fn fail(&self, e: ProviderError) {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Err(e);
    }
}

impl MemoryProvider for MockProvider {
    fn sample(&self) -> Result<MemorySnapshot, ProviderError> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Background sampler: calls `ResourceManager::update_pressure` at a configurable interval (no
/// system call per frame or pixel). Stops when dropped and waits for its thread; the wait lasts at
/// most one update.
pub struct PressureSampler {
    stop: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>,
    count: std::sync::Arc<std::sync::atomic::AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl PressureSampler {
    /// Starting candidate for `interval`: 500–1000 ms (not measured; configurable).
    pub fn spawn(manager: std::sync::Arc<crate::ResourceManager>, interval: Duration) -> Self {
        Self::spawn_with(manager, interval, |_| {})
    }

    /// `spawn`; `after` is called on the sampler thread after each update (no lock held).
    pub fn spawn_with(
        manager: std::sync::Arc<crate::ResourceManager>,
        interval: Duration,
        after: impl Fn(crate::PressureUpdate) + Send + 'static,
    ) -> Self {
        let stop = std::sync::Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let count = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (s2, c2) = (stop.clone(), count.clone());
        let thread = std::thread::Builder::new()
            .name("lean-pressure-sampler".into())
            .spawn(move || {
                let start = std::time::Instant::now();
                loop {
                    after(manager.update_pressure(start.elapsed()));
                    c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let (m, cv) = &*s2;
                    let g = m.lock().unwrap_or_else(|e| e.into_inner());
                    let (g, _) = cv
                        .wait_timeout_while(g, interval, |stopped| !*stopped)
                        .unwrap_or_else(|e| e.into_inner());
                    if *g {
                        return;
                    }
                }
            })
            .ok();
        Self {
            stop,
            count,
            thread,
        }
    }

    /// Number of updates performed so far.
    pub fn samples(&self) -> u64 {
        self.count.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for PressureSampler {
    fn drop(&mut self) {
        {
            let (m, cv) = &*self.stop;
            *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
