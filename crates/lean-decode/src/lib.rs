//! A high-performance decode engine: a shared raw pixel cache, single-flight decoding, a request
//! generation per viewport, source freshness, shrinking under memory pressure and adaptive
//! prefetch. No UI, GPU or network; it works within the `lean-resources` budget. Details:
//! `docs/DECODE_ENGINE.md`.

#![forbid(unsafe_code)]

pub mod cache;
mod clip_index;
pub mod engine;
pub mod error;
pub mod frame;
pub mod inflight;
pub mod metrics;
pub mod navigation;
pub mod prefetch;
pub mod request;
pub mod source;
mod worker;

pub use cache::{CacheSnapshot, ENTRY_OVERHEAD};
pub use engine::{
    CacheConfig, DecodeConfig, DecodeHooks, Engine, EngineSnapshot, PrefetchReport, Viewport,
};
pub use error::{DecodeError, DicomFailure, DicomFault, SourceProblem};
pub use frame::{DecodedFrame, FrameHandle, FrameIdentity, FramePixels};
pub use inflight::{DecodeOutcome, DecodeTicket};
pub use metrics::{DecodeMetrics, LatencyStats};
pub use navigation::NavigationOrder;
pub use prefetch::{
    Motion, NavigationSample, PrefetchContext, PrefetchPlan, PrefetchPlanner, PrefetchPolicy,
};
pub use request::{
    DecodePriority, ExpectedIdentity, FrameKey, FrameRequest, RequestGeneration, SeriesTag,
    ViewportId,
};
pub use source::SourceRevision;
