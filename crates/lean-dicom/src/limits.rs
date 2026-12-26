//! Read limits. File size is checked BEFORE parsing and allocation.

use crate::error::{DicomError, LimitKind, Result};

/// Configurable resource limits.
///
/// Defaults (comparison with the C++ reference in `docs/DICOM_READER.md`):
/// - file 512 MiB (same as C++ `kMaximumFileBytes`), Enhanced CT and MR 4 GiB,
/// - metadata (before PixelData) 8 MiB (the C++ DCMTK read had a 4 KiB lazy threshold; here the
///   limit is total bytes),
/// - decoded frame 128 MiB (C++ 32-megapixel limit ≈ 64 MiB at 16 bit, plus margin),
/// - rows/columns 16384, frame count 10000 (C++ `maxFramesPerFile`),
/// - nested sequence depth 16,
/// - functional groups of a multi-frame object 128 MiB and 4 million elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadLimits {
    /// No file above this is opened at all.
    pub max_file_bytes: u64,
    /// Every object except Enhanced CT and MR, which hold a whole series in one file.
    pub max_classic_file_bytes: u64,
    pub max_metadata_bytes: u64,
    pub max_decoded_pixel_bytes: u64,
    pub max_rows: u32,
    pub max_columns: u32,
    pub max_frames: u32,
    pub max_sequence_depth: u32,
    /// Total number of top-level and nested data elements (before PixelData). The per-element
    /// memory cost of the back end is independent of the byte budget; small elements are limited by
    /// count.
    pub max_data_elements: u32,
    /// Functional group sequences of a multi-frame object. They are not part of the metadata
    /// budget: only the few values per frame that are used stay in memory.
    pub max_functional_group_bytes: u64,
    pub max_functional_group_elements: u32,
}

impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 4 * 1024 * 1024 * 1024,
            max_classic_file_bytes: 512 * 1024 * 1024,
            max_metadata_bytes: 8 * 1024 * 1024,
            max_decoded_pixel_bytes: 128 * 1024 * 1024,
            max_rows: 16384,
            max_columns: 16384,
            max_frames: 10_000,
            max_sequence_depth: 16,
            max_data_elements: 200_000,
            max_functional_group_bytes: 128 * 1024 * 1024,
            max_functional_group_elements: 4_000_000,
        }
    }
}

impl ReadLimits {
    pub(crate) fn check(limit: LimitKind, value: u64, max: u64) -> Result<()> {
        if value > max {
            Err(DicomError::ResourceLimitExceeded { limit, value, max })
        } else {
            Ok(())
        }
    }

    /// `enhanced`: the object is known to be Enhanced, or its kind is not known yet.
    pub(crate) fn check_file(&self, len: u64, enhanced: bool) -> Result<()> {
        let max = if enhanced {
            self.max_file_bytes
        } else {
            self.compressed_cap()
        };
        Self::check(LimitKind::FileBytes, len, max)
    }

    /// Ceiling for the compressed bytes of one frame.
    pub(crate) fn compressed_cap(&self) -> u64 {
        self.max_file_bytes.min(self.max_classic_file_bytes)
    }
}

/// `rows * columns * frames * samples * bytes_per_sample`, with overflow checks.
pub fn checked_payload_bytes(
    rows: u32,
    columns: u32,
    frames: u32,
    samples: u16,
    bytes_per_sample: u8,
) -> Result<u64> {
    [
        u64::from(columns),
        u64::from(frames),
        u64::from(samples),
        u64::from(bytes_per_sample),
    ]
    .into_iter()
    .try_fold(u64::from(rows), u64::checked_mul)
    .ok_or(DicomError::ArithmeticOverflow)
}
