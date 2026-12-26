#![forbid(unsafe_code)]
//! MPR core (independent of the UI).
//!
//! The single source of truth is the patient (LPS) coordinate. The three planes do not send each
//! other slice numbers; they share a common physical cursor and a `Triad` (the base of three
//! perpendicular planes). The conversions between screen, image and patient coordinates are in the
//! `view` module and are defined in exactly one place.
//!
//! Layers: `triad` (rotation), `plane` (sampling plane, cursor intersection), `labels` (direction
//! labels), `reslice` (parallel sampling), `window` (W/L → Gray8), `view` (screen transforms,
//! guides), `measure` (measurement in world coordinates), `session` (state, validity keys,
//! counters), `engine` (newest-request-wins job queue that does not starve), `reaper` (dropping
//! large buffers off the UI thread).

pub mod engine;
pub mod labels;
pub mod measure;
pub mod plane;
pub mod reaper;
pub mod reslice;
pub mod session;
pub mod source;
pub mod triad;
pub mod view;
pub mod window;

pub use lean_geometry::Vec3;
