//! Scan resource limits. The `read` field is `lean-dicom::ReadLimits` for a single file.
//!
//! These are ESTIMATED budgets (bytes/files reserved at admission); they are not a measurement of
//! process memory.

use lean_dicom::ReadLimits;

use crate::error::IndexError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanLimits {
    /// Fixed worker count. If `ScanOptions::workers` is 0, the automatic value does not exceed
    /// this.
    pub max_workers: usize,
    /// Discovery → worker queue capacity (job count).
    pub max_pending_files: usize,
    /// Worker → merger queue capacity (result count).
    pub max_pending_results: usize,
    /// Upper limit on files open at the same time.
    pub max_open_files: usize,
    /// Number of normal files discovered; if exceeded, discovery stops:
    /// `LimitReached(DiscoveredFiles)`.
    pub max_discovered_files: u64,
    /// Number of instances taken into the persistent index; if exceeded, the scan stops and the
    /// partial index is kept.
    pub max_indexed_instances: u64,
    /// Estimated total of metadata bytes for jobs admitted at the same time.
    pub max_inflight_metadata_bytes: u64,
    /// Number of stored issue records; counters are kept complete independently of this.
    pub max_reported_issues: usize,
    /// Folder depth; a folder that is too deep is skipped and reported.
    pub max_directory_depth: u32,
    pub read: ReadLimits,
}

impl Default for ScanLimits {
    fn default() -> Self {
        let read = ReadLimits::default();
        Self {
            max_workers: 16,
            max_pending_files: 256,
            max_pending_results: 256,
            max_open_files: 16,
            max_discovered_files: 5_000_000,
            max_indexed_instances: 2_000_000,
            // Enough for at least four full metadata reads.
            max_inflight_metadata_bytes: 4 * read.max_metadata_bytes,
            max_reported_issues: 1000,
            max_directory_depth: 128,
            read,
        }
    }
}

impl ScanLimits {
    pub(crate) fn validate(&self) -> Result<(), IndexError> {
        let bad = |why| Err(IndexError::InvalidOptions(why));
        if self.max_workers == 0 {
            return bad("max_workers must be >= 1");
        }
        if self.max_pending_files == 0 || self.max_pending_results == 0 {
            return bad("queue capacities must be >= 1");
        }
        if self.max_open_files == 0 {
            return bad("max_open_files must be >= 1");
        }
        if self.max_inflight_metadata_bytes < self.read.max_metadata_bytes {
            return bad("max_inflight_metadata_bytes must cover one max_metadata_bytes read");
        }
        if self.max_directory_depth == 0 {
            return bad("max_directory_depth must be >= 1");
        }
        Ok(())
    }

    /// Estimated metadata bytes reserved at admission for one file: file size, capped by the
    /// metadata limit (PixelData is never read).
    pub(crate) fn reservation(&self, file_size: u64) -> u64 {
        file_size.min(self.read.max_metadata_bytes)
    }
}
