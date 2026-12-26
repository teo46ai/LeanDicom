//! Error types. They contain no patient information or file path; they carry only indices and
//! numbers. All indices are positions in the input sequence given by the caller (not in sorted
//! order).

use core::fmt;

/// Why a single image plane is invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaneError {
    /// Origin, direction, spacing, or one of the computed magnitudes is NaN/Infinity.
    NonFinite,
    /// Row or column spacing is zero or negative.
    InvalidSpacing,
    /// Row or column count is zero.
    InvalidDimensions,
    /// The norm of the direction vector is not 1 (`|norm-1| < DIRECTION_NORM_TOLERANCE` is not
    /// met).
    NonUnitDirection,
    /// Row and column directions are not perpendicular.
    NonOrthogonalDirections,
    /// Normal has zero length (directions are parallel).
    DegenerateNormal,
}

/// Slice stack analysis errors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GeometryError {
    /// At least 2 slices are required.
    TooFewSlices { count: usize },
    /// A plane that is valid on its own cannot be used in the stack calculation (e.g. position
    /// overflow due to an excessively large coordinate).
    InvalidPlane { index: usize, reason: PlaneError },
    /// Direction vectors differ from the first slice by more than `ORIENTATION_TOLERANCE`.
    OrientationMismatch { index: usize, deviation: f64 },
    /// Row/column count differs from the first slice.
    DimensionMismatch {
        index: usize,
        expected: (u32, u32),
        found: (u32, u32),
    },
    /// Pixel spacing differs from the first slice by more than `PIXEL_SPACING_TOLERANCE`.
    PixelSpacingMismatch {
        index: usize,
        expected: (f64, f64),
        found: (f64, f64),
    },
    /// The distance along the normal between two consecutive neighboring slices is less than or
    /// equal to `DUPLICATE_SLICE_THRESHOLD`. `first`/`second` are input indices.
    DuplicateSlice {
        first: usize,
        second: usize,
        distance_mm: f64,
    },
    /// The slice deviates from the expected regular position beyond the tolerance.
    IrregularSpacing {
        index: usize,
        deviation_mm: f64,
        tolerance_mm: f64,
    },
    /// Geometry whose computed result is non-finite or has a zero step (e.g. excessively large
    /// coordinate).
    DegenerateGeometry,
    /// Voxel count exceeds the `usize` limit.
    SizeOverflow,
}

impl fmt::Display for PlaneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NonFinite => "non-finite value",
            Self::InvalidSpacing => "pixel spacing must be greater than zero and finite",
            Self::InvalidDimensions => "row and column count must be greater than zero",
            Self::NonUnitDirection => "direction vector is not unit length",
            Self::NonOrthogonalDirections => "row and column directions are not perpendicular",
            Self::DegenerateNormal => "slice normal has zero length",
        })
    }
}

impl fmt::Display for GeometryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFewSlices { count } => write!(
                f,
                "at least 2 slices are required, {count} \
                                                       given"
            ),
            Self::InvalidPlane { index, reason } => write!(f, "slice {index} is invalid: {reason}"),
            Self::OrientationMismatch { index, deviation } => {
                write!(
                    f,
                    "slice {index} direction differs from the first slice (deviation {deviation})"
                )
            }
            Self::DimensionMismatch {
                index,
                expected,
                found,
            } => write!(
                f,
                "slice {index} size {found:?}, expected {expected:?} (rows, columns)"
            ),
            Self::PixelSpacingMismatch {
                index,
                expected,
                found,
            } => write!(
                f,
                "slice {index} pixel spacing {found:?}, expected {expected:?} (rows, columns)"
            ),
            Self::DuplicateSlice {
                first,
                second,
                distance_mm,
            } => write!(
                f,
                "slices {first} and {second} are at the same position (normal distance \
                 {distance_mm} mm)"
            ),
            Self::IrregularSpacing {
                index,
                deviation_mm,
                tolerance_mm,
            } => write!(
                f,
                "slice {index} deviates {deviation_mm} mm from the regular position (tolerance \
                 {tolerance_mm} mm)"
            ),
            Self::DegenerateGeometry => f.write_str("degenerate or non-finite volume geometry"),
            Self::SizeOverflow => f.write_str("voxel count overflows"),
        }
    }
}

impl std::error::Error for PlaneError {}
impl std::error::Error for GeometryError {}
