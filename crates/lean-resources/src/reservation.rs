use std::sync::Arc;

use crate::budget::ResourceManager;
use crate::bytes::ByteCount;
use crate::priority::{ResourceClass, ResourcePriority};
use crate::request::ResourceRequest;

/// RAII reservation. It is not `Clone` (it cannot be released twice). Dropping it, including normal
/// return, `?`, cancellation, panic unwinding, channel disconnect or queue discard, returns the
/// budget. The return still works even if the manager has been shut down.
#[must_use = "dropping a reservation releases it immediately"]
pub struct Reservation {
    manager: Arc<ResourceManager>,
    req: ResourceRequest,
}

/// A reservation shared by several owners (viewer, cache, MPR, MIP): it is released when the last
/// owner is dropped; clones do not increase the budget.
pub type SharedReservation = Arc<Reservation>;

impl Reservation {
    pub(crate) fn new(manager: Arc<ResourceManager>, req: ResourceRequest) -> Self {
        Self { manager, req }
    }
    pub(crate) fn manager(&self) -> &Arc<ResourceManager> {
        &self.manager
    }
    pub fn bytes(&self) -> ByteCount {
        self.req.bytes
    }
    pub fn class(&self) -> ResourceClass {
        self.req.class
    }
    pub fn priority(&self) -> ResourcePriority {
        self.req.priority
    }
    pub fn into_shared(self) -> SharedReservation {
        Arc::new(self)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.manager.release(&self.req);
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Reservation({:?}, {:?}, {})",
            self.req.class, self.req.priority, self.req.bytes
        )
    }
}
