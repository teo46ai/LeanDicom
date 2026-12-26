/// Discrete GPU results. None of them carries a file path or patient information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuError {
    /// No suitable adapter on the requested backend.
    NoAdapter(String),
    DeviceRequest(String),
    /// Software adapter only; not counted as hardware.
    SoftwareAdapter(String),
    /// Shader or pipeline could not be created.
    PipelineFailed(String),
    /// Opening draw check gave a wrong result.
    SelfTestFailed(String),
    /// Not retried in this session, because it faulted here.
    Quarantined,
    UnsupportedFormat(String),
    /// Frame exceeds the device limit; rejected BEFORE allocation.
    TooLarge {
        width: u32,
        height: u32,
        limit: u64,
    },
    /// Pixel count or type does not match the geometry.
    Mismatch,
    Overflow,
    /// Logical GPU budget insufficient (no evictable entries left).
    GpuBudget {
        requested: u64,
        limit: u64,
    },
    /// `ResourceManager` rejected the RAM budget.
    HostBudget(String),
    /// Concurrent transfer limit is full; can be retried after `progress`.
    QueueFull,
    /// The same frame is being prepared in another call; retried after `progress`.
    InProgress,
    /// Entry count limit is full and no entry can be dropped.
    EntryLimit {
        limit: usize,
    },
    Validation(String),
    OutOfMemory,
    Internal(String),
    DeviceLost,
    ShuttingDown,
    Cancelled,
    /// Wait time ran out. The GPU job is NOT cancelled; its reservation is kept until it completes.
    Timeout,
    /// Handle belongs to a different device generation.
    WrongDevice,
    /// Transfer not yet completed.
    NotReady,
}

impl GpuError {
    /// Whether the fault is attributed to the adapter itself. Temporary fullness, single memory or
    /// budget pressure, cancellation, timeout, input, or DICOM errors are NOT counted as device
    /// faults.
    pub fn is_device_fault(&self) -> bool {
        matches!(
            self,
            Self::DeviceRequest(_)
                | Self::UnsupportedFormat(_)
                | Self::PipelineFailed(_)
                | Self::SelfTestFailed(_)
                | Self::Validation(_)
                | Self::Internal(_)
                | Self::DeviceLost
        )
    }
}

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for GpuError {}
