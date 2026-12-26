#![forbid(unsafe_code)]
//! Bounded, cancellable, parallel DICOM discovery and metadata indexing engine.
//!
//! The image is not decoded; only the `lean-dicom` metadata reader is used. Details:
//! `docs/INDEXING.md`, `docs/SERIES_GROUPING.md`.

#[doc(hidden)]
pub mod bench;
pub mod cancellation;
pub mod diagnostics;
mod discovery;
mod enhanced;
pub mod error;
mod grouping;
mod identity;
pub mod limits;
pub mod model;
mod ordering;
pub mod progress;
pub mod scanner;
pub mod series;
pub mod statistics;
mod worker;

pub use cancellation::CancellationToken;
pub use diagnostics::{
    Issue, IssueBucket, IssueClass, IssueKind, IssueSummary, LimitReason, ScanOutcome,
};
pub use error::IndexError;
pub use limits::ScanLimits;
pub use model::{
    Axis, AxisKind, AxisValue, DuplicateState, EchoConsistency, GroupInfo, ImageRole,
    InstanceRecord, SeriesRecord, SourceEntry, SourceId, StackCandidate, StackClass,
    StackSignature, StudyIndex, StudyPatient, StudyRecord, UidKey, VolumeInfo,
};
pub use progress::{EventReceiver, RuntimeId, ScanEvent, ScanId, ScanProgress};
pub use scanner::{
    DEFAULT_WORKERS, IndexEngine, PathHook, ScanHandle, ScanOptions, ScanReport, ScanRequest,
    TestHooks,
};
pub use statistics::ScanStats;

pub mod summary;
