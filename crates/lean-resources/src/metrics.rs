//! Low-cost counters: plain integers under the manager lock (not atomic; no per-pixel update).
//! Event counters saturate with `saturating_add` (they do not wrap). Byte values are already
//! bounded by limits. These are RESERVATION statistics; they are not real process memory.

use crate::bytes::ByteCount;
use crate::error::RejectReason;
use crate::priority::ResourceClass;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceMetrics {
    pub granted: u64,
    pub rejected: u64,
    pub rejected_by: [u64; RejectReason::COUNT],
    pub cancellations: u64,
    pub timeouts: u64,
    pub pressure_transitions: u64,
    pub peak_reserved: ByteCount,
    pub peak_by_class: [ByteCount; ResourceClass::COUNT],
    pub peak_waiting_jobs: u32,
    pub peak_active_jobs: u32,
    pub peak_reservations: u32,
}

impl ResourceMetrics {
    pub fn rejected_for(&self, r: RejectReason) -> u64 {
        self.rejected_by[r.index()]
    }
    pub(crate) fn reject(&mut self, r: RejectReason) {
        self.rejected = self.rejected.saturating_add(1);
        let c = &mut self.rejected_by[r.index()];
        *c = c.saturating_add(1);
        match r {
            RejectReason::Cancelled => self.cancellations = self.cancellations.saturating_add(1),
            RejectReason::TimedOut => self.timeouts = self.timeouts.saturating_add(1),
            _ => {}
        }
    }
}
