//! Lossless raw frame transfer to the GPU and integer windowing with the CPU's unified LUT.
//!
//! The core logic does not see `wgpu` (the `Transport` trait); the real device is in `wgpu_backend`
//! behind the `gpu` feature. The raw texture carries the stored value. The shader only reads the
//! table: there is NO floating point, no filtering, and no second formula.
#![forbid(unsafe_code)]

mod cache;
mod error;
mod layout;
mod render;
mod select;
mod selftest;
mod transport;
#[cfg(feature = "gpu")]
mod wgpu_backend;

pub use cache::{
    Acquired, CacheConfig, CacheStats, GpuCache, GpuFrame, MODEL_BUDGET, Readback, RenderTiming,
    Rendered, SourceKey, SyntheticFrame, SyntheticPixels, Ticket, View,
};
pub use error::GpuError;
pub use layout::{Layout, PixelView, TransferFormat};
pub use render::{Produced, Pump, RenderChoice, RenderFailure, WindowView, render_once};
pub use select::{
    AdapterId, AdapterSource, Attempt, Backend, BackendChoice, Candidate, DeviceKind, Policy,
    Quarantine, Selection, select, select_adapters,
};
pub use selftest::self_test;
pub use transport::{AdapterReport, Completion, DeviceLimits, Transport, Upload, UploadTiming};
pub use transport::{Draw, DrawJob};
#[cfg(feature = "gpu")]
pub use wgpu_backend::{
    ConnectOptions, Connecting, LimitReport, WgpuTransport, connect, connect_in_background,
    limit_report, open_shared, request_storage_limit,
};

#[cfg(feature = "projection")]
pub use wgpu_backend::cinematic;
#[cfg(feature = "projection")]
pub use wgpu_backend::dvr;
#[cfg(feature = "projection")]
pub use wgpu_backend::endo;
#[cfg(feature = "projection")]
pub use wgpu_backend::slab;
