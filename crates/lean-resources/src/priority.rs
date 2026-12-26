/// Resource class. Each class may have its own limit/job bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceClass {
    MetadataWorking,
    IndexResident,
    DecodeWorking,
    DecodedFrame,
    RenderedFrame,
    Thumbnail,
    Volume,
    ProjectionScratch,
    Prefetch,
    /// Calibration-combined window LUT (including the tables in the cache).
    WindowLut,
    /// RAM side of GPU transfers (staging, read-back) and texture bytes on GPUs with shared memory.
    GpuTransfer,
}

impl ResourceClass {
    pub const COUNT: usize = 11;
    pub const ALL: [Self; Self::COUNT] = [
        Self::MetadataWorking,
        Self::IndexResident,
        Self::DecodeWorking,
        Self::DecodedFrame,
        Self::RenderedFrame,
        Self::Thumbnail,
        Self::Volume,
        Self::ProjectionScratch,
        Self::Prefetch,
        Self::WindowLut,
        Self::GpuTransfer,
    ];
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Priority. Order: `Critical` is the highest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourcePriority {
    /// The slice the active user wants to see.
    Critical,
    /// Active MPR/MIP/windowing.
    Interactive,
    /// Other views on screen.
    Visible,
    Prefetch,
    /// Thumbnails and other low-priority jobs.
    Background,
}

impl ResourcePriority {
    pub const fn is_foreground(self) -> bool {
        matches!(self, Self::Critical | Self::Interactive | Self::Visible)
    }
    pub const fn is_optional(self) -> bool {
        !self.is_foreground()
    }
}
