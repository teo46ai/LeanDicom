use crate::bytes::ByteCount;
use crate::metrics::ResourceMetrics;
use crate::policy::EffectiveResourceLimits;
use crate::priority::ResourceClass;

/// Consistent view taken under a single lock. Does not copy the index or the buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceSnapshot {
    pub effective: EffectiveResourceLimits,
    pub hard_limit: ByteCount,
    pub reserved: ByteCount,
    /// Really allocated buffer payload (`TrackedBuffer`); may be smaller than `reserved`.
    pub allocated: ByteCount,
    /// Bytes declared by the cache that have no external owner and are reclaimable (declaration;
    /// not a measurement).
    pub reclaimable: ByteCount,
    pub foreground_reserved: ByteCount,
    pub optional_reserved: ByteCount,
    pub by_class: [ByteCount; ResourceClass::COUNT],
    pub active_reservations: u32,
    pub active_jobs: u32,
    pub waiting_jobs: u32,
    /// `soft_target − reserved` (clipped at 0): space left for new work.
    pub headroom: ByteCount,
    /// `reserved − soft_target` (clipped at 0): the amount above the soft target. The cache manager
    /// should free this much; active buffers are not forcibly released.
    pub over_soft_target: ByteCount,
    /// `reserved − hard_limit`: may be above zero if the hard limit was lowered later. The part of
    /// `over_soft_target` that cache eviction cannot clear either (held by active owners).
    pub unreclaimable_over_soft: ByteCount,
    pub over_hard_limit: ByteCount,
    pub shut_down: bool,
    pub metrics: ResourceMetrics,
}
