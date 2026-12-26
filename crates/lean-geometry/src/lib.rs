#![forbid(unsafe_code)]
//! Patient-space geometry engine: vectors, image plane, slice ordering, volume geometry, plane
//! intersection and measurement math.
//!
//! No external dependencies, file system, network, UI or DICOM reader. For the coordinate system
//! and rules, see `docs/GEOMETRY.md`.
//!
//! The `transform` module is deliberately absent: pixel↔patient transformation lives on
//! [`ImagePlane`], voxel↔patient transformation lives on [`VolumeGeometry`]; a separate abstraction
//! was not needed.

pub mod error;
pub mod intersection;
pub mod irregular;
pub mod measurement;
pub mod navigation;
pub mod ordering;
pub mod plane;
pub mod roi;
pub mod vector;
pub mod volume;

pub use error::{GeometryError, PlaneError};
pub use intersection::{PixelLine, intersect_planes};
pub use irregular::{
    IRREGULAR_IN_PLANE_MAX_MM, IrregularAnalysis, IrregularError, IrregularGeometry,
    analyze_irregular,
};
pub use measurement::{angle_degrees, distance_mm, is_simple_polygon, polygon_area_mm2};
pub use ordering::{center_height, display_order_superior_to_inferior, is_axial, volume_order};
pub use plane::{
    AXIAL_NORMAL_Z_THRESHOLD, DIRECTION_NORM_TOLERANCE, ORTHOGONALITY_TOLERANCE,
    PARALLEL_COSINE_THRESHOLD,
};
pub use plane::{ImagePlane, PlaneProjection, planes_parallel};
pub use roi::{RoiError, RoiShape, Stats};
pub use vector::{PatientPoint, PixelPoint, PixelSpacing, Vec3, VoxelCoord};
pub use volume::{
    DUPLICATE_SLICE_THRESHOLD_MM, ORIENTATION_TOLERANCE, PIXEL_SPACING_TOLERANCE,
    REGULAR_STACK_ABS_TOLERANCE_MM, REGULAR_STACK_REL_TOLERANCE, StackAnalysis, VolumeGeometry,
    analyze_stack, regular_stack_tolerance_mm,
};
