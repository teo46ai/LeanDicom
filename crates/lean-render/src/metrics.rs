use std::time::Duration;

/// /// Measurements of one render operation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RenderStats {
    pub path: RenderPath,
    pub pixels: u64,
    /// /// Plan time (including the automatic window scan).
    pub plan_time: Duration,
    /// /// Whether the LUT was reused in this call (cache hit).
    pub lut_cache_hit: bool,
    pub lut_build_time: Duration,
    pub apply_time: Duration,
    /// /// Whether a full scan was done for the automatic window (`false`: from cache).
    pub auto_scan_performed: bool,
    /// /// Mid-gray policy of the automatic window was applied to a constant image.
    pub auto_constant: bool,
    pub auto_all_padding: bool,
    /// /// WC/WW was used; a VOI LUT Sequence was also present and was not applied.
    pub voi_lut_sequence_ignored: bool,
    pub calibrated: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderPath {
    #[default]
    Scalar,
    Lut,
}

/// /// LUT cache counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LutCacheMetrics {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
    pub bytes: u64,
    /// /// LUT could not be built due to missing resources or an allocation error (fell back to the
    /// scalar path).
    pub build_failures: u64,
}
