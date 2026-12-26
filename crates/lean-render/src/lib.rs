#![forbid(unsafe_code)]
//! //! CPU grayscale render engine: `DecodedFrame` → Gray8/Gray16. Golden reference (scalar) and
//! the LUT path combined with calibration. Details: docs/CPU_RENDERER.md,
//! docs/DICOM_DISPLAY_PIPELINE.md.
//!
//! Stages: StoredValue → Padding → ModalityValue (f64) → VOI (f64, [0,1]) → Presentation →
//! Quantization.

pub mod automatic;
pub mod calibration;
#[cfg(test)]
mod cancel_tests;
pub mod cancellation;
pub mod error;
pub mod lut;
pub mod lut_cache;
pub mod metrics;
pub mod output;
pub mod padding;
pub mod pipeline;
pub mod presentation;
pub mod surface;
#[cfg(test)]
mod test_hook;
pub mod window;

// Unit tests use the `tests/common` helpers under the name `lean_render`.
#[cfg(test)]
extern crate self as lean_render;

pub use automatic::{AutoWindow, FrameStats};
pub use calibration::CalibrationPlan;
pub use cancellation::RenderCancellation;
pub use error::RenderError;
pub use lut::{Lut, LutKey};
pub use metrics::{LutCacheMetrics, RenderPath, RenderStats};
pub use output::{
    OutputFormat, RenderTarget, RenderedFrame, RenderedPixels, level16_to_8, quantize16,
};
pub use padding::PaddingPolicy;
pub use pipeline::{AUTO_LUT_PIXELS_PER_ENTRY, CpuRenderer, RenderMode, RenderOptions, RenderPlan};
pub use presentation::PresentationPolicy;
pub use surface::RenderSurface;
pub use window::{
    DicomPreset, WindowSource, WindowSpec, curve_of, dicom_presets, first_valid_preset,
};
