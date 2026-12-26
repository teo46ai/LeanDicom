//! Merged window requests per view and the explicit CPU/GPU/Auto path.
//!
//! Each view has at most ONE GPU job in flight and at most ONE waiting request: a new request
//! replaces the waiting one. That is why the queue does not grow during fast dragging, and the last
//! request is always processed.
use std::time::Duration;

use lean_decode::{DecodedFrame, FrameHandle};
use lean_render::{
    CpuRenderer, RenderCancellation, RenderError, RenderOptions, RenderPlan, RenderedFrame,
};

use crate::{GpuCache, GpuError, GpuFrame, Rendered, Ticket, Transport, View};

/// An image error and a GPU infrastructure error are DISTINCT; an image error is never hidden by a
/// fallback on any path.
#[derive(Debug, Clone, PartialEq)]
pub enum RenderFailure {
    Image(RenderError),
    Gpu(GpuError),
}

impl From<RenderError> for RenderFailure {
    fn from(e: RenderError) -> Self {
        Self::Image(e)
    }
}

impl From<GpuError> for RenderFailure {
    fn from(e: GpuError) -> Self {
        Self::Gpu(e)
    }
}

impl std::fmt::Display for RenderFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Image(e) => write!(f, "image: {e}"),
            Self::Gpu(e) => write!(f, "gpu: {e}"),
        }
    }
}

impl std::error::Error for RenderFailure {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pump {
    /// Nothing to do.
    Idle,
    /// GPU job or pending request exists; then `pump` again.
    Busy,
    /// A new result was brought to the front.
    Presented,
}

/// The window request queue of a view. Dropping it means the view is closed.
///
/// # Thread contract
/// `request` performs the CPU plan (a full-frame statistics pass on a cold frame), while `pump`
/// performs the LUT build, the staging copy, and the submission on the CALLER's thread;
/// `recover_on_cpu` is a full CPU render. They do not wait for the GPU, but their times grow with
/// the image size: they are NOT attached directly to the UI thread; the view's owner calls them
/// from a worker thread.
pub struct WindowView<T> {
    view: View<T>,
    wanted: Option<(Ticket, FrameHandle, RenderPlan)>,
    running: Option<Rendered<T>>,
    /// Last valid request: on device loss it is completed on the CPU.
    latest: Option<(FrameHandle, RenderOptions)>,
}

impl<T> Default for WindowView<T> {
    fn default() -> Self {
        Self {
            view: View::default(),
            wanted: None,
            running: None,
            latest: None,
        }
    }
}

impl<T> WindowView<T> {
    /// New request: earlier ones become stale. On a plan error the front frame is kept and the
    /// pending request is dropped.
    pub fn request<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        cpu: &CpuRenderer,
        frame: &FrameHandle,
        options: &RenderOptions,
    ) -> Result<Ticket, RenderFailure> {
        match cpu.plan(frame, options, &RenderCancellation::new()) {
            Ok((plan, _)) => {
                let ticket = self.view.begin_render(cache, frame, &plan);
                self.wanted = Some((ticket.clone(), frame.clone(), plan));
                self.latest = Some((frame.clone(), *options));
                Ok(ticket)
            }
            Err(e) => {
                self.cancel();
                self.view.supersede();
                Err(e.into())
            }
        }
    }

    /// One non-blocking step: serves the finished result (if still current) and submits the pending
    /// request. `QueueFull`/`InProgress` are not errors; the request is kept.
    pub fn pump<X: Transport<Texture = T>>(
        &mut self,
        cache: &GpuCache<X>,
        cpu: &CpuRenderer,
    ) -> Result<Pump, RenderFailure> {
        cache.progress();
        let mut presented = false;
        if let Some(r) = self.running.take() {
            // Even if completed, a lost device is NOT silently swallowed.
            cache.check_alive(r.output())?;
            if !r.output().is_complete() {
                self.running = Some(r);
                return Ok(Pump::Busy);
            }
            presented = self.view.present_rendered(cache, &r);
        }
        if let Some((ticket, frame, plan)) = self.wanted.take() {
            let priority = lean_resources::ResourcePriority::Interactive;
            let cancel = RenderCancellation::new();
            match cache.render(&ticket, &frame, &plan, cpu, priority, &cancel) {
                Ok(r) => self.running = Some(r),
                Err(RenderFailure::Gpu(GpuError::QueueFull | GpuError::InProgress)) => {
                    self.wanted = Some((ticket, frame, plan));
                }
                Err(e) => {
                    self.view.cancel(&ticket);
                    return Err(e);
                }
            }
        }
        Ok(if presented {
            Pump::Presented
        } else if self.running.is_some() || self.wanted.is_some() {
            Pump::Busy
        } else {
            Pump::Idle
        })
    }

    /// When the GPU device is unusable, completes the last valid request with the real CPU engine.
    /// GPU jobs are dropped; the old device's output can no longer be presented. If there is no
    /// request, `None`.
    pub fn recover_on_cpu(
        &mut self,
        cpu: &CpuRenderer,
    ) -> Option<Result<RenderedFrame, RenderFailure>> {
        let (frame, options) = self.latest.as_ref()?;
        let out = cpu.render(frame, options, &RenderCancellation::new());
        self.wanted = None;
        self.running = None;
        self.view.supersede();
        Some(out.map(|(f, _)| f).map_err(RenderFailure::Image))
    }

    /// Drops the pending request, keeps the front frame. The shared GPU job continues for the other
    /// views.
    pub fn cancel(&mut self) {
        self.latest = None;
        if let Some((t, ..)) = self.wanted.take() {
            self.view.cancel(&t);
        }
        if let Some(r) = self.running.take() {
            self.view.cancel(r.ticket());
        }
    }

    /// Series change: pending request and front frame are dropped together.
    pub fn clear(&mut self) {
        self.wanted = None;
        self.running = None;
        self.latest = None;
        self.view.clear();
    }

    pub fn front<X: Transport<Texture = T>>(
        &self,
        cache: &GpuCache<X>,
    ) -> Option<&std::sync::Arc<GpuFrame<T>>> {
        self.view.front(cache)
    }

    /// Whether there is a pending or in-flight job.
    pub fn is_busy(&self) -> bool {
        self.wanted.is_some() || self.running.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderChoice {
    /// Never touches the GPU.
    Cpu,
    /// On GPU failure, an EXPLICIT error; the CPU output is not counted as the GPU result.
    Gpu,
    /// On a GPU infrastructure error, fall back to the CPU and report the reason.
    Auto,
}

pub enum Produced<T> {
    Gpu(Rendered<T>),
    Cpu {
        frame: RenderedFrame,
        /// The `Auto` fallback reason; `None` for the `Cpu` choice.
        reason: Option<GpuError>,
    },
}

/// Each call is a new decision for the view: even if the choice is CPU, no GPU is found, or the
/// plan fails, earlier GPU tickets become invalid; the front frame is kept.
///
/// Single-shot, pending call (DO NOT CALL on the UI thread). The `view` is used for the view
/// identity; presentation is the caller's job (`View::present_rendered`).
#[allow(clippy::too_many_arguments)]
pub fn render_once<X: Transport>(
    choice: RenderChoice,
    gpu: Option<&GpuCache<X>>,
    view: &mut View<X::Texture>,
    cpu: &CpuRenderer,
    frame: &DecodedFrame,
    options: &RenderOptions,
    cancel: &RenderCancellation,
    timeout: Duration,
) -> Result<Produced<X::Texture>, RenderFailure> {
    let on_cpu = |reason| {
        cpu.render(frame, options, cancel)
            .map(|(frame, _)| Produced::Cpu { frame, reason })
            .map_err(RenderFailure::Image)
    };
    view.supersede();
    if choice == RenderChoice::Cpu {
        return on_cpu(None);
    }
    let mut attempt = || -> Result<Rendered<X::Texture>, RenderFailure> {
        let cache = gpu.ok_or_else(|| GpuError::NoAdapter("No GPU".into()))?;
        let (plan, _) = cpu.plan(frame, options, cancel)?;
        let ticket = view.begin_render(cache, frame, &plan);
        let r = cache.render(&ticket, frame, &plan, cpu, options.priority, cancel)?;
        cache.wait(r.output(), timeout, &|| cancel.is_cancelled())?;
        Ok(r)
    };
    match attempt() {
        Ok(r) => Ok(Produced::Gpu(r)),
        // Temporary states and cancellation are not a reason for fallback.
        Err(RenderFailure::Gpu(e))
            if choice == RenderChoice::Auto
                && !matches!(
                    e,
                    GpuError::Cancelled | GpuError::InProgress | GpuError::QueueFull
                ) =>
        {
            on_cpu(Some(e))
        }
        Err(e) => Err(e),
    }
}
