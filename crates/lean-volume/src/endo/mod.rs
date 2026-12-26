//! 12H virtual endoscopy: a camera inside an air-filled lumen of a CT volume. Everything is in LPS
//! millimeters and knows nothing of windows or files.
//!
//! `air` says what lumen is at a chosen place and puts the place into the middle, `route` finds
//! the way between two places through connected air and nowhere else, `look` holds the camera
//! along a way and finds the openings ahead of it, `picture` is the reference of the inner view:
//! perspective rays from the camera to the first wall. The voxel search, the sampler and the
//! curve with its frame are those of `vessel`; what counts as lumen is decided here.

pub mod air;
pub mod look;
#[doc(hidden)]
pub mod phantom;
pub mod picture;
pub mod route;

pub use air::{Seed, Sense};
pub use look::Pose;
pub use route::Leg;
