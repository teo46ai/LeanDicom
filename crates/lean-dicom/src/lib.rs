#![forbid(unsafe_code)]
//! Standalone DICOM reading layer: bounded metadata reading, verified local and RLE Lossless pixel
//! decoding, calibration/padding, and `lean-geometry` integration.
//!
//! No type of the external reader library (currently `dicom-rs`) is visible in the public API. To
//! replace it, implement `backend::Backend` and `backend::Dataset`.
//! Details: `docs/DICOM_READER.md`.

pub mod backend;
pub mod calibration;
#[cfg(any(feature = "jpeg-ls", feature = "jpeg-2000"))]
mod codestream;
pub mod color;
#[cfg(any(feature = "jpeg-lossless", feature = "jpeg-baseline"))]
mod encapsulated;
#[doc(inline)]
pub use enhanced::{Concatenation, Enhanced, EnhancedKind};
pub mod enhanced;
pub mod error;
pub mod frames;
pub mod geometry;
pub mod identity;
#[cfg(feature = "jpeg-baseline")]
mod jpeg_baseline;
#[cfg(feature = "jpeg-color")]
mod jpeg_color;
#[cfg(any(feature = "jpeg-baseline", feature = "jpeg-color"))]
mod jpeg_common;
#[cfg(feature = "jpeg-lossless")]
mod jpeg_lossless;
pub mod limits;
pub mod metadata;
pub mod multiframe;
pub mod pixel;
pub mod reader;
mod rle;
mod scan;
pub mod transfer_syntax;

pub use calibration::{Calibration, PixelPadding, PixelState, Rescale};
pub use color::{ColorLayout, ColorSource};
pub use error::{
    CalibrationIssue, DicomError, GeometryProblem, InvalidReason, LimitKind, PixelFormatIssue,
    Result, RleDefect, TagId,
};
pub use frames::{FrameIndex, FrameIndexStore};
pub use geometry::{Capabilities, image_plane};
pub use identity::{FreeText, Identity, Uid};
pub use limits::ReadLimits;
pub use metadata::{
    Acquisition, AnatomicalOrientation, ColorTags, Demographics, DicomMetadata, DisplayInfo,
    FileInfo, General, GeometryTags, ImageDescriptor, LossyHistory, MrInfo, MultiFrameInfo,
    PatientGroup, Photometric, PresentationLutShape, VoiLutFunction, WindowPreset, g6,
};
pub use pixel::{DecodedFrame, PixelBuffer, PixelFormat, stored_value};
pub use reader::{DecodeControl, DicomReader, ReadStats, ScratchGuard};
pub use scan::{Diffusion, Dimension, PixelDataInfo, Record};
pub use transfer_syntax::{PixelCodec, TransferSyntax};
