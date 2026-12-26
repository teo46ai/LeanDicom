//! Cancellation flag. Thread-safe, idempotent, non-blocking.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Cloneable cancellation token. `cancel` only writes one atomic flag; it waits for nothing.
/// Waiting threads see the flag within `WAIT_SLICE` at the latest (`ScanHandle::cancel` also wakes
/// the waiters immediately).
#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
