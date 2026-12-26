//! The frame tables of recently read encapsulated clips, so that a jump inside a clip does not walk
//! all its Item headers again.
//!
//! Bounded: `CAP` clips, the coldest one leaves first. Each table has its own `IndexResident`
//! reservation at the lowest priority; if the manager refuses it, the table is not kept and the next
//! frame walks the headers again. A table belongs to one path AND one revision. Lock: a leaf, never
//! held during I/O or while waiting.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use lean_dicom::{FrameIndex, FrameIndexStore};
use lean_resources::{
    ByteCount, Reservation, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
};

use crate::source::SourceRevision;

const CAP: usize = 8;

struct Entry {
    path: Arc<Path>,
    revision: SourceRevision,
    index: Arc<FrameIndex>,
    _held: Reservation,
}

/// Hottest last.
#[derive(Default)]
pub(crate) struct ClipIndexes(Mutex<Vec<Entry>>);

impl ClipIndexes {
    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn clear(&self) {
        self.lock().clear();
    }
    pub fn forget(&self, path: &Path) {
        self.lock().retain(|e| *e.path != *path);
    }
}

/// `ClipIndexes` seen from one job.
pub(crate) struct ForFile<'a> {
    pub all: &'a ClipIndexes,
    pub manager: &'a Arc<ResourceManager>,
    pub path: &'a Arc<Path>,
    pub revision: SourceRevision,
}

impl FrameIndexStore for ForFile<'_> {
    fn get(&self) -> Option<Arc<FrameIndex>> {
        let mut all = self.all.lock();
        let i = all
            .iter()
            .position(|e| e.path == *self.path && e.revision == self.revision)?;
        let e = all.remove(i);
        let index = e.index.clone();
        all.push(e);
        Some(index)
    }

    fn put(&self, index: &Arc<FrameIndex>) {
        // A single image has nothing to jump to.
        if index.frames() < 2 {
            return;
        }
        let Ok(held) = self.manager.try_reserve(ResourceRequest::new(
            ResourceClass::IndexResident,
            ResourcePriority::Prefetch,
            ByteCount::new(index.bytes()),
        )) else {
            return;
        };
        let mut all = self.all.lock();
        all.retain(|e| e.path != *self.path);
        if all.len() >= CAP {
            all.remove(0);
        }
        all.push(Entry {
            path: self.path.clone(),
            revision: self.revision,
            index: index.clone(),
            _held: held,
        });
    }
}
