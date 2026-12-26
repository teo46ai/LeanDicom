//! Error types that can be handled programmatically.
//!
//! Error values and their `Display` output carry no patient information, UID, file content or file
//! path; they contain only tag numbers, counts and class information.

use core::fmt;

use lean_geometry::PlaneError;

use crate::transfer_syntax::TransferSyntax;

/// A DICOM tag (group, element). Tag numbers are not sensitive data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TagId(pub u16, pub u16);

impl fmt::Display for TagId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({:04X},{:04X})", self.0, self.1)
    }
}

/// The resource whose limit was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    FileBytes,
    MetadataBytes,
    DecodedPixelBytes,
    Rows,
    Columns,
    CompressedPixelBytes,
    Frames,
    SequenceDepth,
    DataElements,
}

/// Reason of an `InvalidDicom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidReason {
    EmptyFile,
    /// No 128-byte preamble and "DICM" (a raw data set that is not Part 10).
    NotPart10,
    /// The tag/VR/length structure could not be parsed.
    MalformedElement,
    /// The file changed after the metadata was read.
    FileChanged,
    /// The backend (library) could not parse the data set.
    BackendParse,
}

/// Reason of an `UnsupportedPixelFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormatIssue {
    NoPixelData,
    FloatPixelData,
    DoubleFloatPixelData,
    EncapsulatedPixelData,
    SamplesPerPixel(u16),
    BitsAllocated(u16),
    Photometric,
    PlanarConfiguration,
    BitsStoredZero,
    BitsStoredExceedsAllocated,
    /// HighBit != BitsStored - 1 (an old/shifted encoding; not corrected silently).
    HighBit,
    PixelRepresentation(u16),
    ZeroDimension,
    /// An Extended Offset Table may be valid; this version does not implement it (it is not
    /// ignored).
    ExtendedOffsetTable,
}

/// The reason an RLE encapsulation or stream was refused. Carries no raw bytes or position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RleDefect {
    /// Pixel Data with a defined length (not encapsulated) in the RLE syntax.
    NotEncapsulated,
    /// The Pixel Data header is not OB + undefined length.
    ElementHeader,
    /// The Basic Offset Table is not empty or one zero offset.
    OffsetTable,
    /// The combination of Extended Offset Table and Basic Offset Table/Lengths is invalid.
    OffsetTableConflict,
    /// The Item or Sequence Delimitation structure is corrupt.
    ItemStructure,
    /// There is no complete Fragment for the frame.
    FragmentCount,
    /// The Fragment length is odd or undefined.
    FragmentLength,
    /// The encapsulation is cut off at the end of the file.
    Truncated,
    /// The RLE header is short or an unused offset is not zero.
    Header,
    SegmentCount,
    SegmentOffset,
    OddSegment,
    LiteralTruncated,
    RepeatTruncated,
    /// The segment ended before the frame was filled.
    OutputShort,
    /// A run crosses the frame.
    OutputExcess,
    /// A run crosses the row boundary.
    RowCrossing,
    /// There are bytes after the frame is full, other than the one required 00 padding byte.
    TrailingData,
}

impl RleDefect {
    /// Length of the reason counters.
    pub const COUNT: usize = Self::TrailingData as usize + 1;
}

/// Calibration problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalibrationIssue {
    /// Only the slope or only the intercept is present.
    Partial,
    NonFinite,
    ZeroSlope,
    /// Modality LUT Sequence is present; it is not interpreted like slope/intercept.
    ModalityLutSequence,
    /// The pixel padding value is outside the stored value range or inconsistent.
    Padding,
}

/// Geometry problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryProblem {
    MissingPosition,
    MissingOrientation,
    MissingSpacing,
    /// The number of values is wrong, or a value is not a number.
    Malformed,
    /// AnatomicalOrientationType is not BIPED.
    NonBiped,
    Plane(PlaneError),
    /// Multi-frame clip: the file-level position and orientation do not apply to the frames; no mm
    /// values or orientation are set.
    Multiframe,
    /// US object: region calibration does not apply and Pixel Spacing is not used (pixel units).
    Ultrasound,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DicomError {
    /// File system error. The path is not included.
    Io(std::io::ErrorKind),
    InvalidDicom(InvalidReason),
    InvalidMetaHeader,
    MissingRequiredTag(TagId),
    InvalidTagValue(TagId),
    UnsupportedTransferSyntax(TransferSyntax),
    UnsupportedPixelFormat(PixelFormatIssue),
    /// RLE Lossless data does not meet the acceptance rules.
    InvalidRle(RleDefect),
    /// JPEG Lossless encapsulation or stream violates the rules (corrupt). The reason is a fixed
    /// label.
    InvalidJpegLossless(&'static str),
    /// JPEG Lossless stream/format that may be valid in the standard but is not accepted by this
    /// profile.
    UnsupportedJpegLossless(&'static str),
    /// JPEG Baseline (`.50`) encapsulation or stream violates the rules (corrupt). The reason is a
    /// fixed label.
    InvalidJpegBaseline(&'static str),
    /// Damaged JPEG-LS or JPEG 2000 data, or data that contradicts the data set.
    InvalidCodestream(&'static str),
    /// A valid JPEG-LS or JPEG 2000 stream outside the profile of this version.
    UnsupportedCodestream(&'static str),
    /// Stream/format that may be valid in the standard but is not accepted by the narrow `.50`
    /// profile (for example color, restart, progressive, metadata other than 8 bit).
    UnsupportedJpegBaseline(&'static str),
    /// The caller cancelled the decode; there is no partial output.
    Cancelled,
    /// A multi-frame object was passed to the single-frame API (the first frame is not silently
    /// selected).
    UnsupportedMultiframe {
        frames: u32,
    },
    /// The multi-frame object does not match the classic profile. The reason is a fixed label
    /// (`multiframe_support`).
    UnsupportedMultiframeProfile(&'static str),
    /// The color object does not match the narrow native 8-bit profile (out of scope). The reason
    /// is a fixed label (`DicomMetadata::color_support`). Corrupt metadata is reported with
    /// separate errors.
    UnsupportedColorProfile(&'static str),
    /// The requested frame index (0-based) does not exist in the object.
    FrameIndexOutOfRange {
        frame: u32,
        frames: u32,
    },
    InvalidPixelLength {
        expected: u64,
        found: u64,
    },
    ResourceLimitExceeded {
        limit: LimitKind,
        value: u64,
        max: u64,
    },
    ArithmeticOverflow,
    InvalidCalibration(CalibrationIssue),
    InvalidGeometry(GeometryProblem),
    /// The file ended earlier than expected (structure or pixel data).
    TruncatedData,
}

impl From<std::io::Error> for DicomError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Self::TruncatedData
        } else {
            Self::Io(e.kind())
        }
    }
}

impl fmt::Display for DicomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(k) => write!(f, "file could not be read ({k})"),
            Self::InvalidDicom(r) => write!(f, "invalid DICOM ({r:?})"),
            Self::InvalidMetaHeader => f.write_str("invalid file meta header"),
            Self::MissingRequiredTag(t) => write!(f, "required tag missing {t}"),
            Self::InvalidTagValue(t) => write!(f, "invalid tag value {t}"),
            Self::UnsupportedTransferSyntax(t) => {
                write!(f, "unsupported transfer syntax ({t:?})")
            }
            Self::UnsupportedPixelFormat(i) => write!(f, "unsupported pixel format ({i:?})"),
            Self::InvalidRle(d) => write!(f, "invalid RLE data ({d:?})"),
            Self::InvalidJpegLossless(r) => write!(f, "invalid JPEG Lossless data ({r})"),
            Self::UnsupportedJpegLossless(r) => {
                write!(f, "unsupported JPEG Lossless profile ({r})")
            }
            Self::InvalidCodestream(r) => write!(f, "invalid compressed data ({r})"),
            Self::UnsupportedCodestream(r) => {
                write!(f, "compressed data outside the supported profile ({r})")
            }
            Self::InvalidJpegBaseline(r) => write!(f, "invalid JPEG Baseline data ({r})"),
            Self::UnsupportedJpegBaseline(r) => {
                write!(f, "unsupported JPEG Baseline profile ({r})")
            }
            Self::Cancelled => f.write_str("decode cancelled"),
            Self::UnsupportedMultiframe { frames } => {
                write!(f, "multi-frame image not supported ({frames} frames)")
            }
            Self::UnsupportedMultiframeProfile(r) => {
                write!(f, "unsupported multi-frame object ({r})")
            }
            Self::UnsupportedColorProfile(r) => write!(f, "unsupported color object ({r})"),
            Self::FrameIndexOutOfRange { frame, frames } => {
                write!(f, "frame not found: {} / {frames}", u64::from(*frame) + 1)
            }
            Self::InvalidPixelLength { expected, found } => {
                write!(
                    f,
                    "invalid pixel length: expected {expected}, found {found}"
                )
            }
            Self::ResourceLimitExceeded { limit, value, max } => {
                write!(f, "resource limit exceeded ({limit:?}): {value} > {max}")
            }
            Self::ArithmeticOverflow => f.write_str("arithmetic overflow"),
            Self::InvalidCalibration(i) => write!(f, "invalid calibration ({i:?})"),
            Self::InvalidGeometry(g) => write!(f, "invalid geometry ({g:?})"),
            Self::TruncatedData => f.write_str("data is missing or truncated"),
        }
    }
}

impl std::error::Error for DicomError {}

pub type Result<T> = core::result::Result<T, DicomError>;
