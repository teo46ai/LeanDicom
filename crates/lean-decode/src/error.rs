use std::fmt;

use lean_dicom::{DicomError, RleDefect};
use lean_resources::{AdmissionError, BufferError};

/// A problem with the source file. `Changed`: the file changed after indexing; old metadata is not
/// silently combined with new pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceProblem {
    NotFound,
    Changed,
    Io,
}

/// The fixed kind of a `lean-dicom` error. Classification uses this kind; the text is not parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DicomFault {
    Io,
    /// Not Part 10, an empty file, or the structure could not be parsed.
    InvalidDicom,
    /// The file changed after it was read.
    FileChanged,
    /// A required field is missing/invalid, or the meta header is corrupt.
    InvalidMetadata,
    UnsupportedTransferSyntax,
    UnsupportedPixelFormat,
    /// Outside the profile/build scope (JPEG profile, multi-frame, color).
    UnsupportedProfile,
    /// The pixel data is corrupt, short, or has a contradictory length.
    CorruptPixels,
    FrameOutOfRange,
    ResourceLimit,
    Cancelled,
    Calibration,
    Geometry,
}

impl DicomFault {
    pub fn of(e: &DicomError) -> Self {
        use lean_dicom::InvalidReason;
        match e {
            DicomError::Io(_) => Self::Io,
            DicomError::InvalidDicom(InvalidReason::FileChanged) => Self::FileChanged,
            DicomError::InvalidDicom(_) => Self::InvalidDicom,
            DicomError::InvalidMetaHeader
            | DicomError::MissingRequiredTag(_)
            | DicomError::InvalidTagValue(_) => Self::InvalidMetadata,
            DicomError::UnsupportedTransferSyntax(_) => Self::UnsupportedTransferSyntax,
            DicomError::UnsupportedPixelFormat(_) => Self::UnsupportedPixelFormat,
            DicomError::UnsupportedJpegLossless(_)
            | DicomError::UnsupportedJpegBaseline(_)
            | DicomError::UnsupportedCodestream(_)
            | DicomError::UnsupportedMultiframe { .. }
            | DicomError::UnsupportedMultiframeProfile(_)
            | DicomError::UnsupportedColorProfile(_) => Self::UnsupportedProfile,
            DicomError::InvalidRle(_)
            | DicomError::InvalidJpegLossless(_)
            | DicomError::InvalidJpegBaseline(_)
            | DicomError::InvalidCodestream(_)
            | DicomError::InvalidPixelLength { .. }
            | DicomError::ArithmeticOverflow
            | DicomError::TruncatedData => Self::CorruptPixels,
            DicomError::FrameIndexOutOfRange { .. } => Self::FrameOutOfRange,
            DicomError::ResourceLimitExceeded { .. } => Self::ResourceLimit,
            DicomError::Cancelled => Self::Cancelled,
            DicomError::InvalidCalibration(_) => Self::Calibration,
            DicomError::InvalidGeometry(_) => Self::Geometry,
        }
    }
}

/// Payload of `DecodeError::Dicom`: the fixed kind and the displayed text (no path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DicomFailure {
    pub fault: DicomFault,
    message: String,
}

impl DicomFailure {
    pub fn new(e: &DicomError) -> Self {
        Self {
            fault: DicomFault::of(e),
            message: e.to_string(),
        }
    }
}

impl fmt::Display for DicomFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Cloneable (distributed among subscribers). Carries no raw path or UID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Source(SourceProblem),
    /// A `lean-dicom` error: the fixed kind and its text (no path).
    Dicom(DicomFailure),
    /// The RLE data was refused (each reason is counted separately).
    Rle(RleDefect),
    /// The JPEG Lossless data is corrupt (the reason is a fixed label; no raw bytes or position).
    Jpeg(&'static str),
    /// The JPEG Baseline (`.50`) data is corrupt (the reason is a fixed label). Counted in
    /// `failures`.
    JpegBaseline(&'static str),
    /// The JPEG-LS or JPEG 2000 data is corrupt or contradicts the data set (fixed label).
    Codestream(&'static str),
    Unsupported(&'static str),
    Resource(AdmissionError),
    Allocation,
    /// All subscribers gave up or the request was cancelled.
    Cancelled,
    /// The source/series was invalidated during decoding; the result is not presented and not
    /// written to the cache.
    Invalidated,
    Shutdown,
    QueueFull,
    /// The metadata that was read contradicts the identity/geometry the index expects; the field
    /// name (not the value) is given.
    MetadataMismatch(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(p) => write!(f, "source problem: {p:?}"),
            Self::Dicom(m) => write!(f, "dicom: {m}"),
            Self::Rle(d) => write!(f, "dicom: {}", DicomError::InvalidRle(*d)),
            Self::Jpeg(r) => write!(f, "dicom: {}", DicomError::InvalidJpegLossless(r)),
            Self::JpegBaseline(r) => write!(f, "dicom: {}", DicomError::InvalidJpegBaseline(r)),
            Self::Codestream(r) => write!(f, "dicom: {}", DicomError::InvalidCodestream(r)),
            Self::Unsupported(w) => write!(f, "unsupported: {w}"),
            Self::Resource(e) => write!(f, "resource: {e}"),
            Self::Allocation => f.write_str("allocation failed"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Invalidated => f.write_str("invalidated during decode"),
            Self::Shutdown => f.write_str("engine shut down"),
            Self::QueueFull => f.write_str("request queue full"),
            Self::MetadataMismatch(w) => write!(f, "metadata does not match the index: {w}"),
        }
    }
}

impl std::error::Error for DecodeError {}

impl From<AdmissionError> for DecodeError {
    fn from(e: AdmissionError) -> Self {
        match e {
            AdmissionError::Cancelled => Self::Cancelled,
            AdmissionError::Shutdown => Self::Resource(e),
            e => Self::Resource(e),
        }
    }
}

impl From<BufferError> for DecodeError {
    fn from(e: BufferError) -> Self {
        match e {
            BufferError::Admission(a) => a.into(),
            _ => Self::Allocation,
        }
    }
}
