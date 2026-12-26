//! The frame tables of recently read encapsulated clips, so that a jump inside a clip does not walk
//! all its Item headers again; and the headers of recently read Enhanced objects, whose functional
//! groups can take longer to read than a frame.
//!
//! Bounded: `CAP` clips, the coldest one leaves first. Each table has its own `IndexResident`
//! reservation at the lowest priority; if the manager refuses it, the table is not kept and the next
//! frame walks the headers again. A table belongs to one path AND one revision. Lock: a leaf, never
//! held during I/O or while waiting.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use lean_dicom::{DicomMetadata, FrameIndex, FrameIndexStore};
use lean_resources::{
    ByteCount, Reservation, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
};

use crate::source::SourceRevision;

const CAP: usize = 8;

struct Entry<T> {
    path: Arc<Path>,
    revision: SourceRevision,
    value: Arc<T>,
    _held: Reservation,
}

/// Hottest last.
struct Shelf<T>(Mutex<Vec<Entry<T>>>);

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Shelf<T> {
    fn lock(&self) -> MutexGuard<'_, Vec<Entry<T>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn get(&self, file: &ForFile<'_>) -> Option<Arc<T>> {
        let mut all = self.lock();
        let i = all
            .iter()
            .position(|e| e.path == *file.path && e.revision == file.revision)?;
        let e = all.remove(i);
        let value = e.value.clone();
        all.push(e);
        Some(value)
    }
    fn put(&self, file: &ForFile<'_>, value: &Arc<T>, bytes: u64) {
        let Ok(held) = file.manager.try_reserve(ResourceRequest::new(
            ResourceClass::IndexResident,
            ResourcePriority::Prefetch,
            ByteCount::new(bytes),
        )) else {
            return;
        };
        let mut all = self.lock();
        all.retain(|e| e.path != *file.path);
        if all.len() >= CAP {
            all.remove(0);
        }
        all.push(Entry {
            path: file.path.clone(),
            revision: file.revision,
            value: value.clone(),
            _held: held,
        });
    }
}

#[derive(Default)]
pub(crate) struct ClipIndexes {
    tables: Shelf<FrameIndex>,
    heads: Shelf<DicomMetadata>,
}

impl ClipIndexes {
    pub fn clear(&self) {
        self.tables.lock().clear();
        self.heads.lock().clear();
    }
    pub fn forget(&self, path: &Path) {
        self.tables.lock().retain(|e| *e.path != *path);
        self.heads.lock().retain(|e| *e.path != *path);
    }
}

/// `ClipIndexes` seen from one job.
pub(crate) struct ForFile<'a> {
    pub all: &'a ClipIndexes,
    pub manager: &'a Arc<ResourceManager>,
    pub path: &'a Arc<Path>,
    pub revision: SourceRevision,
}

impl ForFile<'_> {
    pub fn head(&self) -> Option<Arc<DicomMetadata>> {
        self.all.heads.get(self)
    }
    /// Only Enhanced objects with several frames; other headers are read with every frame.
    pub fn keep_head(&self, head: &Arc<DicomMetadata>) {
        let several = head.image.is_some_and(|i| i.number_of_frames > 1);
        if let Some(e) = head.enhanced.as_ref().filter(|_| several) {
            // The rest of the header is small text.
            self.all.heads.put(self, head, e.bytes() + 16 * 1024);
        }
    }
}

impl FrameIndexStore for ForFile<'_> {
    fn get(&self) -> Option<Arc<FrameIndex>> {
        self.all.tables.get(self)
    }

    fn put(&self, index: &Arc<FrameIndex>) {
        // A single image has nothing to jump to.
        if index.frames() >= 2 {
            self.all.tables.put(self, index, index.bytes());
        }
    }
}
