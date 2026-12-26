use crate::bytes::ByteCount;
use crate::priority::ResourceClass;

/// Configured (static) limits. The dynamic soft target is separate (`EffectiveResourceLimits`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Ceiling that is NEVER exceeded in normal operation.
    pub hard_limit: ByteCount,
    pub class_limits: [Option<ByteCount>; ResourceClass::COUNT],
    pub class_max_jobs: [Option<u32>; ResourceClass::COUNT],
    pub max_active_jobs: Option<u32>,
    /// Number of requests that may wait at the same time (upper bound of queued jobs).
    pub max_waiting_jobs: u32,
}

impl ResourceLimits {
    pub fn new(hard_limit: ByteCount) -> Self {
        Self {
            hard_limit,
            class_limits: [None; ResourceClass::COUNT],
            class_max_jobs: [None; ResourceClass::COUNT],
            max_active_jobs: None,
            max_waiting_jobs: 64,
        }
    }
    pub fn class_limit(mut self, class: ResourceClass, bytes: ByteCount) -> Self {
        self.class_limits[class.index()] = Some(bytes);
        self
    }
    pub fn class_jobs(mut self, class: ResourceClass, jobs: u32) -> Self {
        self.class_max_jobs[class.index()] = Some(jobs);
        self
    }
    pub fn max_jobs(mut self, jobs: u32) -> Self {
        self.max_active_jobs = Some(jobs);
        self
    }
    pub fn max_waiting(mut self, waiting: u32) -> Self {
        self.max_waiting_jobs = waiting;
        self
    }
}
