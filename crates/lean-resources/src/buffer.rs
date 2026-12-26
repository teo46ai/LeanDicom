//! Budget-bound buffer prototype. Payload, reservation and allocator overhead are separate
//! concepts: only the payload (`len × size_of::<T>()`) is counted; `Arc`, the `Vec` header and
//! allocator fragmentation are not counted. It is not claimed to audit ALL allocations in the
//! process.

use std::sync::Arc;

use crate::budget::ResourceManager;
use crate::bytes::ByteCount;
use crate::error::AdmissionError;
use crate::priority::{ResourceClass, ResourcePriority};
use crate::request::ResourceRequest;
use crate::reservation::Reservation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferError {
    Admission(AdmissionError),
    /// The OS/allocator did not provide memory. The reservation was returned.
    AllocationFailed,
    /// The allocator gave more capacity than requested and it could not be shrunk: rejected so that
    /// no uncounted memory exists.
    CapacityExceedsReservation,
}

impl From<AdmissionError> for BufferError {
    fn from(e: AdmissionError) -> Self {
        Self::Admission(e)
    }
}

impl std::fmt::Display for BufferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admission(e) => write!(f, "admission: {e}"),
            Self::AllocationFailed => f.write_str("allocation failed"),
            Self::CapacityExceedsReservation => {
                f.write_str("allocated capacity exceeds reservation")
            }
        }
    }
}

impl std::error::Error for BufferError {}

/// Fixed length; there is no grow API, so it cannot grow from outside without a budget.
#[derive(Debug)]
pub struct TrackedBuffer<T> {
    data: Vec<T>,
    /// Really allocated bytes (capacity); the `allocated` counter is managed WITH this. The
    /// reservation (`reserved`) may be larger: reserved ≠ allocated.
    allocated: ByteCount,
    // Field order: data is dropped first, then the reservation (memory is freed, then the budget is
    // returned).
    reservation: Reservation,
}

pub type SharedBuffer<T> = Arc<TrackedBuffer<T>>;

impl<T: Copy> TrackedBuffer<T> {
    /// Budget first (BEFORE the allocation), then `try_reserve_exact`. On failure, the reservation
    /// is dropped.
    pub fn new_filled(
        manager: &Arc<ResourceManager>,
        class: ResourceClass,
        priority: ResourcePriority,
        len: usize,
        value: T,
    ) -> Result<Self, BufferError> {
        let bytes = ByteCount::of_elements(len as u64, size_of::<T>())
            .ok_or(AdmissionError::ArithmeticOverflow)?;
        let reservation = manager.try_reserve(ResourceRequest::new(class, priority, bytes))?;
        Self::with_reservation(manager, reservation, len, value)
    }

    /// Version that can wait (foreground, worker thread).
    pub fn new_filled_waiting(
        manager: &Arc<ResourceManager>,
        class: ResourceClass,
        priority: ResourcePriority,
        len: usize,
        value: T,
        timeout: Option<std::time::Duration>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, BufferError> {
        let bytes = ByteCount::of_elements(len as u64, size_of::<T>())
            .ok_or(AdmissionError::ArithmeticOverflow)?;
        let reservation = manager.reserve_interruptible(
            ResourceRequest::new(class, priority, bytes),
            timeout,
            cancelled,
        )?;
        Self::with_reservation(manager, reservation, len, value)
    }

    fn with_reservation(
        manager: &Arc<ResourceManager>,
        reservation: Reservation,
        len: usize,
        value: T,
    ) -> Result<Self, BufferError> {
        if manager.take_injected_failure() {
            return Err(BufferError::AllocationFailed); // `reservation` is dropped
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| BufferError::AllocationFailed)?;
        if data.capacity() > len {
            data.shrink_to_fit();
            if data.capacity() > len {
                return Err(BufferError::CapacityExceedsReservation);
            }
        }
        data.resize(len, value);
        debug_assert_eq!(data.capacity(), len);
        let allocated = reservation.bytes();
        manager.note_allocated(allocated);
        Ok(Self {
            data,
            allocated,
            reservation,
        })
    }
}

impl<T> TrackedBuffer<T> {
    /// Takes over a ready `Vec` (without copying). The reservation must be taken BEFORE and must
    /// cover the payload; excess capacity is shrunk, and if it cannot be shrunk it is rejected.
    pub fn adopt(reservation: Reservation, mut data: Vec<T>) -> Result<Self, BufferError> {
        let bytes = ByteCount::of_elements(data.len() as u64, size_of::<T>())
            .ok_or(AdmissionError::ArithmeticOverflow)?;
        if bytes > reservation.bytes() {
            return Err(BufferError::CapacityExceedsReservation);
        }
        if data.capacity() > data.len() {
            data.shrink_to_fit();
            if data.capacity() > data.len() {
                return Err(BufferError::CapacityExceedsReservation);
            }
        }
        // The real payload bytes are counted (capacity = length, shrunk above); if the permission
        // is larger, the difference stays only in `reserved` and is held until the buffer is
        // dropped.
        reservation.manager().note_allocated(bytes);
        Ok(Self {
            data,
            allocated: bytes,
            reservation,
        })
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
    pub fn as_slice(&self) -> &[T] {
        &self.data
    }
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.data
    }
    pub fn reserved_bytes(&self) -> ByteCount {
        self.reservation.bytes()
    }
    pub fn into_shared(self) -> SharedBuffer<T> {
        Arc::new(self)
    }
}

impl<T> Drop for TrackedBuffer<T> {
    fn drop(&mut self) {
        // `data` is dropped AFTER this Drop; the counter decreases slightly before the deallocation
        // (at most for a moment); no leak.
        self.reservation.manager().note_freed(self.allocated);
    }
}
