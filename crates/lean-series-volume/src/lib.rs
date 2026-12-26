#![forbid(unsafe_code)]
//! Lazy connection that builds `lean_volume::Volume` from a local DICOM series.
//!
//! * [`report`]: pure eligibility analysis (catalog candidate → [`Plan`] or classified
//!   [`Rejection`]).
//! * [`build`]: single volume build, budgeted, cancellable, with a bounded window.
//! * [`provider`]: shared, lazy, cancel-counted provider (the same volume is built once).
//!
//! Nothing builds a volume by itself; 2D display does not depend on this crate. Details:
//! `docs/VOLUME_CONNECTOR_09F.md`.

pub mod build;
pub mod diagnose;
pub mod irregular;
pub mod provider;
pub mod reclaim;
pub mod report;

pub use build::{
    BuildError, BuildOptions, BuildStats, Phase, Progress, ReclaimFn, auto_workers,
    build_irregular, build_volume, build_volume_with_stats,
};
pub use diagnose::{
    DeviationBand, Diagnosis, GapPattern, GeometryField, MIN_STEPS, OutlierShareBand,
    SpacingPattern, StepDeviationBand, StepPattern, StepShape, diagnose, step_shape,
};
pub use irregular::{
    IrregularPlan, MAX_RESIDUAL_STEPS, MAX_STEP_RELATIVE_DEVIATION, assess_irregular,
    check_positions,
};
pub use provider::{
    DoneFn, ProgressFn, ProviderConfig, ProviderStats, RequestError, Ticket, VolumeProvider,
};
pub use reclaim::{is_budget_error, is_budget_projection_error, with_reclaim};
pub use report::{
    Eligibility, INCONSISTENT_CLASS, INCONSISTENT_GEOMETRY, INCONSISTENT_SOURCE, MAX_SLICES,
    PIXELS_BITS, PIXELS_CLIP, PIXELS_CODEC, PIXELS_COLOR, PIXELS_COLOR_SERIES, PIXELS_LOSSY,
    PIXELS_LOSSY_50, PIXELS_PHOTOMETRIC, PIXELS_SAMPLES, PIXELS_TRANSFER_SYNTAX, Plan, Rejection,
    SeriesRef, SliceSource, Warning, assess, candidates,
};
