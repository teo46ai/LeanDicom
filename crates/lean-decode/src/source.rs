//! Source identity and freshness. The limit of the guarantee: size + modification time (NTFS 100 ns
//! resolution) and explicit invalidation. A content change that keeps the same size and timestamp
//! CANNOT BE DETECTED (a content digest is not computed on every hit); the caller must report that
//! case with `invalidate_source`. The Windows file identity (volume + index) is not used: `std`
//! offers no stable API for it and it would need `unsafe`.

use std::path::Path;
use std::time::SystemTime;

use crate::error::SourceProblem;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceRevision {
    pub size: u64,
    /// Nanoseconds since UNIX_EPOCH; `None` if unknown (only the size is compared).
    pub modified_ns: Option<u128>,
}

impl SourceRevision {
    pub fn new(size: u64, modified: Option<SystemTime>) -> Self {
        Self {
            size,
            modified_ns: modified.and_then(nanos),
        }
    }

    /// Reads from disk (must be used on a worker, not on the UI thread).
    pub fn probe(path: &Path) -> Result<Self, SourceProblem> {
        let m = std::fs::metadata(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => SourceProblem::NotFound,
            _ => SourceProblem::Io,
        })?;
        if !m.is_file() {
            return Err(SourceProblem::NotFound);
        }
        Ok(Self::new(m.len(), m.modified().ok()))
    }

    /// Whether the expected revision matches the real state. If the expectation has no timestamp,
    /// only the size.
    pub fn matches(&self, actual: &Self) -> bool {
        self.size == actual.size
            && match (self.modified_ns, actual.modified_ns) {
                (Some(a), Some(b)) => a == b,
                (None, _) => true,
                (Some(_), None) => false,
            }
    }
}

fn nanos(t: SystemTime) -> Option<u128> {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}
