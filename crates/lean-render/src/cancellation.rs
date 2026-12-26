use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// /// Shareable cancellation flag. Render reads it per row block; on cancel, partial output is NOT
/// DELIVERED.
#[derive(Debug, Clone, Default)]
pub struct RenderCancellation(Arc<AtomicBool>);

impl RenderCancellation {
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
