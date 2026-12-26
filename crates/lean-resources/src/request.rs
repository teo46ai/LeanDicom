use crate::bytes::ByteCount;
use crate::priority::{ResourceClass, ResourcePriority};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceRequest {
    pub class: ResourceClass,
    pub priority: ResourcePriority,
    pub bytes: ByteCount,
    /// Should this reservation count as an active job (`max_active_jobs` / class job limit)?
    pub counts_as_job: bool,
}

impl ResourceRequest {
    pub const fn new(class: ResourceClass, priority: ResourcePriority, bytes: ByteCount) -> Self {
        Self {
            class,
            priority,
            bytes,
            counts_as_job: false,
        }
    }
    pub const fn job(mut self) -> Self {
        self.counts_as_job = true;
        self
    }
}
