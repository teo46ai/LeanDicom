//! Central resource management: byte units, transactional admission, RAII reservation, priority,
//! pressure policy. Independent of the UI, file system, network and other lean-* crates. Safe Rust.

#![forbid(unsafe_code)]

pub mod budget;
pub mod buffer;
pub mod bytes;
pub mod error;
pub mod limits;
pub mod metrics;
pub mod policy;
pub mod pressure;
pub mod priority;
pub mod provider;
pub mod request;
pub mod reservation;
pub mod snapshot;

pub use budget::{ResourceManager, Shortfall};
pub use buffer::{BufferError, SharedBuffer, TrackedBuffer};
pub use bytes::ByteCount;
pub use error::{AdmissionError, ProviderError, RejectReason};
pub use limits::ResourceLimits;
pub use metrics::ResourceMetrics;
pub use policy::{
    EffectiveResourceLimits, OwnUsage, PressureThresholds, ResourcePolicy, classify,
    compute_limits, compute_limits_with_hard, fallback_limits, hard_limit_for,
};
pub use pressure::{PressureController, PressureLevel, PressureUpdate};
pub use priority::{ResourceClass, ResourcePriority};
pub use provider::{MemoryProvider, MemorySnapshot, MockProvider, PressureSampler, SnapshotError};
pub use request::ResourceRequest;
pub use reservation::{Reservation, SharedReservation};
pub use snapshot::ResourceSnapshot;
