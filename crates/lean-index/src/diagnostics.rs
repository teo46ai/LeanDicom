//! Issue records and classification. Contains no UID or free text; the file path is only in the
//! `Issue::path` field.

use std::io::ErrorKind;
use std::path::PathBuf;

use lean_dicom::{DicomError, InvalidReason, LimitKind};

/// Counter class (see the `progress` module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueClass {
    Unsupported,
    Invalid,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    /// No DICM signature: either a non-DICOM file OR an unsupported raw dataset
    /// (indistinguishable).
    NotPart10,
    /// Valid DICOM but no image module (SR, DICOMDIR, ...).
    NonImageObject,
    UnsupportedTransferSyntax,
    InvalidDicom,
    /// Read limit (file size, metadata, element count, ...) exceeded.
    ReadLimit(LimitKind),
    Io(ErrorKind),
    DirectoryUnreadable(ErrorKind),
    /// Symlink/junction not followed.
    LinkSkipped,
    DirectoryDepthLimit,
    /// Record received after `max_indexed_instances`.
    InstanceLimitSkipped,
    ExtensionSkipped,
    WorkerPanic,
}

/// Fixed bucket per `IssueKind` (exact count; independent of the stored sample list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueBucket {
    NotPart10,
    NonImageObject,
    UnsupportedTransferSyntax,
    InvalidDicom,
    /// File size limit (skipped at discovery).
    FileSizeLimit,
    /// Other read limits (metadata, element count, ...).
    ReadLimit,
    Io,
    DirectoryUnreadable,
    LinkSkipped,
    DirectoryDepthLimit,
    InstanceLimitSkipped,
    ExtensionSkipped,
    WorkerPanic,
}

impl IssueBucket {
    pub const COUNT: usize = 13;
    pub const ALL: [IssueBucket; Self::COUNT] = [
        Self::NotPart10,
        Self::NonImageObject,
        Self::UnsupportedTransferSyntax,
        Self::InvalidDicom,
        Self::FileSizeLimit,
        Self::ReadLimit,
        Self::Io,
        Self::DirectoryUnreadable,
        Self::LinkSkipped,
        Self::DirectoryDepthLimit,
        Self::InstanceLimitSkipped,
        Self::ExtensionSkipped,
        Self::WorkerPanic,
    ];
}

impl IssueKind {
    pub fn bucket(self) -> IssueBucket {
        match self {
            Self::NotPart10 => IssueBucket::NotPart10,
            Self::NonImageObject => IssueBucket::NonImageObject,
            Self::UnsupportedTransferSyntax => IssueBucket::UnsupportedTransferSyntax,
            Self::InvalidDicom => IssueBucket::InvalidDicom,
            Self::ReadLimit(LimitKind::FileBytes) => IssueBucket::FileSizeLimit,
            Self::ReadLimit(_) => IssueBucket::ReadLimit,
            Self::Io(_) => IssueBucket::Io,
            Self::DirectoryUnreadable(_) => IssueBucket::DirectoryUnreadable,
            Self::LinkSkipped => IssueBucket::LinkSkipped,
            Self::DirectoryDepthLimit => IssueBucket::DirectoryDepthLimit,
            Self::InstanceLimitSkipped => IssueBucket::InstanceLimitSkipped,
            Self::ExtensionSkipped => IssueBucket::ExtensionSkipped,
            Self::WorkerPanic => IssueBucket::WorkerPanic,
        }
    }

    pub fn class(self) -> IssueClass {
        match self {
            Self::NonImageObject | Self::UnsupportedTransferSyntax => IssueClass::Unsupported,
            Self::InvalidDicom => IssueClass::Invalid,
            Self::NotPart10
            | Self::ReadLimit(LimitKind::FileBytes)
            | Self::LinkSkipped
            | Self::DirectoryDepthLimit
            | Self::InstanceLimitSkipped
            | Self::ExtensionSkipped => IssueClass::Skipped,
            Self::ReadLimit(_) => IssueClass::Invalid,
            Self::Io(_) | Self::DirectoryUnreadable(_) | Self::WorkerPanic => IssueClass::Failed,
        }
    }
}

pub(crate) fn classify(e: &DicomError) -> IssueKind {
    match e {
        DicomError::InvalidDicom(InvalidReason::NotPart10 | InvalidReason::EmptyFile) => {
            IssueKind::NotPart10
        }
        DicomError::Io(k) => IssueKind::Io(*k),
        DicomError::UnsupportedTransferSyntax(_) => IssueKind::UnsupportedTransferSyntax,
        // Part 10 valid but no image module tag: a non-image object.
        DicomError::MissingRequiredTag(_) => IssueKind::NonImageObject,
        DicomError::ResourceLimitExceeded { limit, .. } => IssueKind::ReadLimit(*limit),
        _ => IssueKind::InvalidDicom,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub path: PathBuf,
    pub kind: IssueKind,
}

/// Exact counters per class (complete, even though the stored `Issue` list is bounded).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IssueSummary {
    pub unsupported: u64,
    pub invalid: u64,
    pub skipped: u64,
    pub failed: u64,
    /// Number of records that could not be stored (because the limit was exceeded).
    pub truncated: u64,
    /// Exact count per bucket (`IssueBucket::ALL` order); counts are increased before samples are
    /// truncated.
    pub buckets: [u64; IssueBucket::COUNT],
}

impl IssueSummary {
    pub fn bucket(&self, b: IssueBucket) -> u64 {
        self.buckets[b as usize]
    }
}

/// Limit that ends the scan early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitReason {
    DiscoveredFiles,
    IndexedInstances,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanOutcome {
    Completed,
    Cancelled,
    /// Ended by a limit; partial (but consistent) index delivered.
    LimitReached(LimitReason),
    Failed(crate::error::IndexError),
}
