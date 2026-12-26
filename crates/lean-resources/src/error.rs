use core::fmt;

use crate::bytes::ByteCount;
use crate::priority::ResourceClass;

/// Admission refusal. Whether a retry could succeed: [`AdmissionError::is_retriable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionError {
    /// The request never fits for this priority/class (it does not enter the wait queue).
    RequestTooLarge {
        requested: ByteCount,
        limit: ByteCount,
    },
    GlobalLimitReached,
    ClassLimitReached {
        class: ResourceClass,
    },
    /// An optional (Prefetch/Background) job was refused because of the foreground share or a
    /// waiting foreground request.
    BackgroundRestricted,
    JobLimitReached,
    Cancelled,
    TimedOut,
    Shutdown,
    ArithmeticOverflow,
    /// The group total (bytes, class total or job count) does not fit even in an empty manager:
    /// permanent refusal.
    GroupNeverFits,
}

/// Metric key (the form of `AdmissionError` without data).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectReason {
    RequestTooLarge,
    GlobalLimitReached,
    ClassLimitReached,
    BackgroundRestricted,
    JobLimitReached,
    Cancelled,
    TimedOut,
    Shutdown,
    ArithmeticOverflow,
    GroupNeverFits,
}

impl RejectReason {
    pub const COUNT: usize = 10;
    pub const fn index(self) -> usize {
        self as usize
    }
}

impl AdmissionError {
    pub const fn reason(self) -> RejectReason {
        match self {
            Self::RequestTooLarge { .. } => RejectReason::RequestTooLarge,
            Self::GlobalLimitReached => RejectReason::GlobalLimitReached,
            Self::ClassLimitReached { .. } => RejectReason::ClassLimitReached,
            Self::BackgroundRestricted => RejectReason::BackgroundRestricted,
            Self::JobLimitReached => RejectReason::JobLimitReached,
            Self::Cancelled => RejectReason::Cancelled,
            Self::TimedOut => RejectReason::TimedOut,
            Self::Shutdown => RejectReason::Shutdown,
            Self::ArithmeticOverflow => RejectReason::ArithmeticOverflow,
            Self::GroupNeverFits => RejectReason::GroupNeverFits,
        }
    }
    /// Could the same request fit once resources are freed (is waiting meaningful)?
    pub const fn is_retriable(self) -> bool {
        matches!(
            self,
            Self::GlobalLimitReached
                | Self::ClassLimitReached { .. }
                | Self::BackgroundRestricted
                | Self::JobLimitReached
        )
    }
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequestTooLarge { requested, limit } => {
                write!(f, "request {requested} exceeds the ceiling {limit}")
            }
            Self::GlobalLimitReached => f.write_str("global memory limit reached"),
            Self::ClassLimitReached { class } => write!(f, "limit of class {class:?} reached"),
            Self::BackgroundRestricted => {
                f.write_str("optional work restricted to protect foreground headroom")
            }
            Self::JobLimitReached => f.write_str("job limit reached"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::TimedOut => f.write_str("timed out"),
            Self::Shutdown => f.write_str("resource manager shut down"),
            Self::ArithmeticOverflow => f.write_str("arithmetic overflow in byte computation"),
            Self::GroupNeverFits => {
                f.write_str("request group can never fit the configured limits")
            }
        }
    }
}

impl std::error::Error for AdmissionError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderError {
    Unavailable,
    /// System call failed.
    Failed,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("memory information unavailable"),
            Self::Failed => f.write_str("memory query failed"),
        }
    }
}

impl std::error::Error for ProviderError {}
