//! "Controlled reclaim" for operations that use the volume under a narrow budget (reslice,
//! MIP/MinIP temporary buffers).
//!
//! When the volume is built, the 2D cache can refill the remaining budget; then the temporary
//! buffers of `lean-volume` operations (`ProjectionScratch`) can be refused with
//! `GlobalLimitReached`. The manager does not return memory on its own (the return belongs to the
//! owner): the caller asks the owner's hook (`ReclaimFn`) for memory in small steps and retries the
//! operation. If there is no hook, the error is returned as is (no silent swallowing).

use lean_resources::{AdmissionError, BufferError, ByteCount, ResourceManager};
use lean_volume::{Error, projection::ProjectionError};

use crate::build::ReclaimFn;

/// Whether the error is budget-related (retryable).
pub fn is_budget_error(e: &Error) -> bool {
    matches!(
        e,
        Error::Buffer(BufferError::Admission(
            AdmissionError::GlobalLimitReached
                | AdmissionError::ClassLimitReached { .. }
                | AdmissionError::JobLimitReached
                | AdmissionError::TimedOut
        ))
    )
}

pub fn is_budget_projection_error(e: &ProjectionError) -> bool {
    matches!(e, ProjectionError::Core(c) if is_budget_error(c))
}

/// If `op` gives a budget error, it asks the owner for increasing amounts of memory (1/32, 1/16,
/// 1/8, 1/4 of the limit) and retries at most 4 times. Returns the first non-failing result or the
/// last error.
pub fn with_reclaim<T, E>(
    manager: &ResourceManager,
    reclaim: Option<&ReclaimFn>,
    is_budget: impl Fn(&E) -> bool,
    mut op: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    let mut r = op();
    let Some(f) = reclaim else { return r };
    let hard = manager.snapshot().hard_limit.as_bytes();
    for shift in [5u32, 4, 3, 2] {
        match &r {
            Err(e) if is_budget(e) => {
                if f(ByteCount::new(hard >> shift)).is_zero() {
                    return r;
                }
                r = op();
            }
            _ => return r,
        }
    }
    r
}
