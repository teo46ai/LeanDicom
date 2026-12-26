//! //! Shareable, reused output owned by the caller: front (shown) and back target.
//!
//! Contract:
//! - A new frame is first written to the BACK target; once all of it is written successfully, it
//!   becomes the front target. On cancel or error, the front target (last successful frame) is
//!   UNCHANGED; the half-written back content is never published.
//! - On publish, the old front target's `Arc` becomes the back target. On the next draw, the back
//!   target is reused only if this surface is its SOLE OWNER (`Arc::get_mut`); if another owner
//!   exists, the frame is not changed, the surface drops its own reference, and a new target is
//!   allocated under the normal resource rules (if it does not fit, a controlled error is raised
//!   and the front target stays valid). If the UI keeps only the last frame and changes it only
//!   AFTER render RETURNS, two full frame buffers are enough.
//! - When the size, format, or resource manager (`ResourceManager`) changes, the old back target is
//!   not kept.
//! - A call that was cancelled in advance neither allocates nor releases anything.
//! - There is no list, global pool, waiting, or frame copy.

use std::sync::{Arc, Weak};

use lean_decode::DecodedFrame;
use lean_resources::ResourceManager;

use crate::cancellation::RenderCancellation;
use crate::error::RenderError;
use crate::metrics::RenderStats;
use crate::output::{OutputFormat, RenderedFrame, alloc_output, pixel_count};
use crate::pipeline::{CpuRenderer, RenderOptions};

/// /// The frame and the manager it was allocated from (`Weak`: the address cannot be reused; the
/// surface does not keep the manager alive).
struct Target {
    frame: Arc<RenderedFrame>,
    manager: Weak<ResourceManager>,
}

impl Target {
    fn fits(&self, rows: u32, cols: u32, fmt: OutputFormat, m: &Arc<ResourceManager>) -> bool {
        let f = &self.frame;
        f.rows == rows
            && f.columns == cols
            && f.format() == fmt
            && std::ptr::eq(self.manager.as_ptr(), Arc::as_ptr(m))
    }
}

#[derive(Default)]
pub struct RenderSurface {
    front: Option<Target>,
    spare: Option<Target>,
    allocations: u64,
}

impl RenderSurface {
    pub fn new() -> Self {
        Self::default()
    }

    /// /// Last successful frame.
    pub fn front(&self) -> Option<&Arc<RenderedFrame>> {
        self.front.as_ref().map(|t| &t.frame)
    }

    /// /// Number of full-frame data allocations made by this surface (LUT and `Arc` control blocks
    /// are not counted).
    pub fn allocations(&self) -> u64 {
        self.allocations
    }

    /// /// Releases the surface's back reference; if there is no outside owner, the reservation is
    /// returned. The front target stays.
    pub fn release_spare(&mut self) {
        self.spare = None;
    }

    /// /// Also releases the front target (surface shutdown).
    pub fn release_all(&mut self) {
        self.spare = None;
        self.front = None;
    }

    /// /// Renders `frame` with `o`. On success, returns the new front target.
    pub fn render(
        &mut self,
        renderer: &CpuRenderer,
        frame: &DecodedFrame,
        o: &RenderOptions,
        cancel: &RenderCancellation,
    ) -> Result<(Arc<RenderedFrame>, RenderStats), RenderError> {
        if cancel.is_cancelled() {
            return Err(RenderError::Cancelled);
        }
        let (rows, cols) = (frame.rows(), frame.columns());
        let n = pixel_count(rows, cols)?; // checked: before allocation
        let manager = renderer.manager();
        // /// An incompatible back target, or one also held outside, is dropped here (only the
        // surface's reference).
        let reusable = self.spare.take().and_then(|mut t| {
            (t.fits(rows, cols, o.output, manager) && Arc::get_mut(&mut t.frame).is_some())
                .then_some(t)
        });
        let mut back = match reusable {
            Some(t) => t,
            None => {
                let f = alloc_output(manager, o.priority, o.output, n, rows, cols)?;
                self.allocations += 1;
                Target {
                    frame: Arc::new(f),
                    manager: Arc::downgrade(manager),
                }
            }
        };
        let out = Arc::get_mut(&mut back.frame).expect("single-owner surface");
        match renderer.render_into_frame(frame, o, out, cancel) {
            Ok(stats) => {
                let new_front = back.frame.clone();
                self.spare = self
                    .front
                    .replace(back)
                    .filter(|old| old.fits(rows, cols, o.output, manager));
                Ok((new_front, stats))
            }
            Err(e) => {
                self.spare = Some(back); // content undefined, not published
                Err(e)
            }
        }
    }
}
