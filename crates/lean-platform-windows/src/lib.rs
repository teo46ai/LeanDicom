//! Windows memory information provider: an implementation of `lean_resources::MemoryProvider`.
//!
//! Only memory information is read: total/available physical memory, load percentage, system commit
//! share and (if present) this process's working set / private bytes. Network, user, disk,
//! temperature or process inventory is NOT scanned. Two kernel32 functions per call; use it at a
//! configurable interval (`lean_resources::PressureSampler`), not for every frame or pixel.
//!
//! This is the ONLY crate in the workspace that contains `unsafe` (the others have
//! `forbid(unsafe_code)`). Unsafe is limited to two FFI calls; every block has a SAFETY note. There
//! are no external dependencies.

//! The optional `shell` feature (which the viewer enables) adds the Windows folder picker and
//! read-only path paste in the `shell` module; it uses `windows 0.62.2` (the version in
//! Cargo.lock), in separate small modules, each block with a SAFETY note. The memory provider does
//! not depend on this feature. `path_text` is safe code (no unsafe) and is also used with fake
//! providers.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod path_text;
#[cfg(all(windows, feature = "shell"))]
pub mod shell;
#[cfg(all(windows, feature = "update"))]
pub mod update;

use lean_resources::{MemoryProvider, MemorySnapshot, ProviderError};

#[cfg(windows)]
mod sys {
    //! Hand-written, verified FFI declarations (Win32 `sysinfoapi.h`, `psapi.h`). The layouts match
    //! `MEMORYSTATUSEX` and `PROCESS_MEMORY_COUNTERS_EX` in the Microsoft documentation exactly
    //! (x64: `usize` = SIZE_T, 64 bit).

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct MemoryStatusEx {
        pub length: u32,
        pub memory_load: u32,
        pub total_phys: u64,
        pub avail_phys: u64,
        pub total_page_file: u64,
        pub avail_page_file: u64,
        pub total_virtual: u64,
        pub avail_virtual: u64,
        pub avail_extended_virtual: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct ProcessMemoryCountersEx {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub working_set_size: usize,
        pub quota_peak_paged_pool_usage: usize,
        pub quota_paged_pool_usage: usize,
        pub quota_peak_non_paged_pool_usage: usize,
        pub quota_non_paged_pool_usage: usize,
        pub pagefile_usage: usize,
        pub peak_pagefile_usage: usize,
        pub private_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
        pub fn GetCurrentProcess() -> isize;
        pub fn K32GetProcessMemoryInfo(
            process: isize,
            counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }
}

/// Raw system values (a testable boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawSystemMemory {
    pub total_phys: u64,
    pub avail_phys: u64,
    pub load_percent: u32,
    pub avail_commit: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawProcessMemory {
    pub working_set: u64,
    pub private_bytes: u64,
}

#[cfg(windows)]
pub fn query_system() -> Result<RawSystemMemory, ProviderError> {
    let mut status = sys::MemoryStatusEx {
        // Required documented field: structure size. MEMORYSTATUSEX is 64 bytes on x64 (4+4+7*8);
        // the value is computed with `size_of`.
        length: size_of::<sys::MemoryStatusEx>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    // SAFETY: `status` is a valid, aligned, writable local structure; `length` is set correctly;
    // the function writes only to this structure and does not keep the pointer after the call.
    let ok = unsafe { sys::GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return Err(ProviderError::Failed);
    }
    Ok(RawSystemMemory {
        total_phys: status.total_phys,
        avail_phys: status.avail_phys,
        load_percent: status.memory_load,
        avail_commit: status.avail_page_file,
    })
}

#[cfg(windows)]
pub fn query_process() -> Result<RawProcessMemory, ProviderError> {
    let mut c = sys::ProcessMemoryCountersEx {
        cb: size_of::<sys::ProcessMemoryCountersEx>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
        private_usage: 0,
    };
    // SAFETY: `GetCurrentProcess` takes no parameters and always returns the pseudo-handle (-1); it
    // does not need to be closed. `c` is a valid, aligned, writable structure and the `cb` size is
    // correct; `K32GetProcessMemoryInfo` writes to a structure compatible with
    // `PROCESS_MEMORY_COUNTERS` (the larger `_EX`) and does not keep the pointer.
    let ok = unsafe {
        let me = sys::GetCurrentProcess();
        sys::K32GetProcessMemoryInfo(me, &mut c, c.cb)
    };
    if ok == 0 {
        return Err(ProviderError::Failed);
    }
    Ok(RawProcessMemory {
        working_set: c.working_set_size as u64,
        private_bytes: c.private_usage as u64,
    })
}

#[cfg(not(windows))]
pub fn query_system() -> Result<RawSystemMemory, ProviderError> {
    Err(ProviderError::Unavailable)
}

#[cfg(not(windows))]
pub fn query_process() -> Result<RawProcessMemory, ProviderError> {
    Err(ProviderError::Unavailable)
}

/// The real Windows provider. If the system query fails it returns `Err` (the caller falls back to
/// the fallback limits); if the process query fails, only those fields become `None`.
#[derive(Debug)]
pub struct WindowsMemoryProvider {
    started: std::time::Instant,
}

impl WindowsMemoryProvider {
    pub fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
        }
    }
}

impl Default for WindowsMemoryProvider {
    fn default() -> Self {
        Self::new()
    }
}

/// Validates the raw values and converts them to a `MemorySnapshot` (pure; tested with a mock).
pub fn to_snapshot(
    sys: RawSystemMemory,
    process: Option<RawProcessMemory>,
    timestamp: std::time::Duration,
) -> MemorySnapshot {
    use lean_resources::ByteCount;
    let mut s = MemorySnapshot::new(
        ByteCount::new(sys.total_phys),
        ByteCount::new(sys.avail_phys),
    );
    s.load_percent = u8::try_from(sys.load_percent).ok();
    s.commit_available = Some(ByteCount::new(sys.avail_commit));
    if let Some(p) = process {
        s.process_working_set = Some(ByteCount::new(p.working_set));
        s.process_private = Some(ByteCount::new(p.private_bytes));
    }
    s.timestamp = timestamp;
    s
}

impl MemoryProvider for WindowsMemoryProvider {
    fn sample(&self) -> Result<MemorySnapshot, ProviderError> {
        let sys = query_system()?;
        let process = query_process().ok();
        Ok(to_snapshot(sys, process, self.started.elapsed()))
    }
}

#[cfg(all(test, windows, target_pointer_width = "64"))]
mod layout_tests {
    use super::sys::*;

    #[test]
    fn struct_sizes_match_win32_x64() {
        // MEMORYSTATUSEX: 2×DWORD + 7×DWORDLONG = 64. PROCESS_MEMORY_COUNTERS_EX: 2×DWORD + 9×SIZE_T = 80.
        assert_eq!(size_of::<MemoryStatusEx>(), 64);
        assert_eq!(size_of::<ProcessMemoryCountersEx>(), 80);
        assert_eq!(align_of::<MemoryStatusEx>(), 8);
    }
}
