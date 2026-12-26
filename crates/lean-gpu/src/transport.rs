//! Device-independent transfer interface. No `wgpu` type leaks out.
use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{GpuError, Layout, PixelView};

#[derive(Default)]
struct Signal {
    done: AtomicBool,
    keep: Mutex<Vec<Box<dyn Any + Send>>>,
}

/// Completion signal. The resources of a submitted job are tied to the signal: even if the cache is
/// dropped, they live until `complete` is called (or the last callback owner is dropped).
#[derive(Clone, Default)]
pub struct Completion(Arc<Signal>);

impl Completion {
    pub fn complete(&self) {
        let mut keep = self.0.keep.lock().unwrap_or_else(|e| e.into_inner());
        let held = std::mem::take(&mut *keep);
        drop(keep);
        // Resources are returned first, then the flag: whoever sees 'completed' also sees the
        // reservation returned.
        drop(held);
        self.0.done.store(true, Ordering::Release);
    }

    pub fn is_complete(&self) -> bool {
        self.0.done.load(Ordering::Acquire)
    }

    pub(crate) fn keep(&self, resource: impl Any + Send) {
        let mut keep = self.0.keep.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_complete() {
            keep.push(Box::new(resource));
        }
    }

    /// Verified device-loss cleanup: the job will no longer complete, and the resources are
    /// dropped.
    pub(crate) fn abandon(&self) {
        let held = std::mem::take(&mut *self.0.keep.lock().unwrap_or_else(|e| e.into_inner()));
        drop(held);
    }
}

impl std::fmt::Debug for Completion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Completion({})", self.is_complete())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLimits {
    pub max_texture_dimension_2d: u32,
    pub max_buffer_size: u64,
    /// Integrated/software adapter: texture memory comes from system RAM.
    pub shared_memory: bool,
}

/// The report of the selected adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterReport {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub software: bool,
    pub limits: DeviceLimits,
    pub copy_row_alignment: u32,
    pub formats: Vec<String>,
}

/// CPU wall clock: buffer preparation and submission. It is NOT GPU kernel time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UploadTiming {
    pub prepare: Duration,
    pub submit: Duration,
}

/// Submitted upload: texture, staging (dropped when complete), and completion flag.
pub struct Upload<T, S> {
    pub texture: T,
    pub staging: S,
    pub done: Completion,
    pub timing: UploadTiming,
}

/// Size of the temporary parameter buffer per draw; written to the budget along with the output.
pub const DRAW_PARAMS_BYTES: u64 = 16;

/// Inputs of a draw.
pub struct DrawJob<'a, T> {
    pub raw: &'a T,
    pub raw_layout: Layout,
    pub lut: &'a T,
    pub stored_lo: i32,
    pub target: &'a T,
    pub target_layout: Layout,
}

/// Submitted draw.
pub struct Draw {
    pub done: Completion,
    /// CPU wall time of the submission (NOT GPU execution time).
    pub submit: Duration,
}

/// Implementer contract: calls come from multiple threads, OUTSIDE the cache state lock.
pub trait Transport {
    type Texture: Send + Sync + 'static;
    type Staging: Send + 'static;

    fn limits(&self) -> DeviceLimits;
    /// Submits; does NOT wait for completion. An input that does not match the layout returns
    /// `Mismatch`.
    fn upload(
        &self,
        layout: &Layout,
        pixels: PixelView<'_>,
    ) -> Result<Upload<Self::Texture, Self::Staging>, GpuError>;
    /// Off-screen integer output texture (`R8Uint` or `R16Uint`); its content is written by `draw`.
    fn target(&self, layout: &Layout) -> Result<Self::Texture, GpuError>;
    /// Submits a draw from the raw frame + LUT to the target; does not wait. Each target pixel is
    /// `lut[raw - stored_lo]` (the LUT is a 256-column 2-byte texture).
    fn draw(&self, job: &DrawJob<'_, Self::Texture>) -> Result<Draw, GpuError>;
    /// Verification/benchmark only: unpadded rows (`texture_bytes` length). When the submitted copy
    /// finishes, `done.complete()` is called (later, on timeout).
    fn readback(
        &self,
        texture: &Self::Texture,
        layout: &Layout,
        timeout: Duration,
        done: &Completion,
    ) -> Result<Vec<u8>, GpuError>;
    /// Advances the device without blocking (completion callbacks).
    fn poll(&self);
    /// Waits for progress at most `max` time.
    fn wait(&self, max: Duration);
    fn is_lost(&self) -> bool;
}
