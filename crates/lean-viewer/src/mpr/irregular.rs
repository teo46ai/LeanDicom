//! A single-use, UNCACHED volume build for experimental MPR with varying slice spacing.
//!
//! It does not go into the volume provider (`VolumeProvider`) or its cache: it takes no place in
//! the regular volume cache under the same key, and MIP / MinIP / 3D or the GPU path cannot see it.
//! The build runs outside the UI on a single thread, with the same `ResourceManager` and budget. It
//! is cancelled when the job is dropped; the result is not freed on the UI thread (`reaper`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lean_resources::ResourceManager;
use lean_series_volume::{
    BuildError, BuildOptions, IrregularPlan, Progress, ReclaimFn, build_irregular,
};
use lean_volume::IrregularVolume;

type Outcome = Result<Arc<IrregularVolume>, BuildError>;

#[derive(Default)]
struct Slot {
    progress: Option<Progress>,
    result: Option<Outcome>,
}

pub struct Job {
    cancel: Arc<AtomicBool>,
    slot: Arc<Mutex<Slot>>,
}

fn lock(m: &Mutex<Slot>) -> std::sync::MutexGuard<'_, Slot> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Job {
    pub fn start(
        manager: Arc<ResourceManager>,
        plan: Arc<IrregularPlan>,
        reclaim: Option<ReclaimFn>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(Mutex::new(Slot::default()));
        let (c, s) = (cancel.clone(), slot.clone());
        std::thread::Builder::new()
            .name("mpr-irregular".into())
            .spawn(move || {
                let opts = BuildOptions {
                    reclaim,
                    ..Default::default()
                };
                let report = |p: Progress| {
                    lock(&s).progress = Some(p);
                    wake();
                };
                let r = build_irregular(&manager, &plan, &opts, &c, &report).map(Arc::new);
                if c.load(Ordering::Acquire) {
                    // The window is gone: the result is freed on this thread.
                    drop(r);
                } else {
                    lock(&s).result = Some(r);
                }
                wake();
            })
            .map_err(|e| format!("Volume preparation could not be started: {e}"))?;
        Ok(Self { cancel, slot })
    }

    pub fn progress(&self) -> Option<Progress> {
        lock(&self.slot).progress
    }

    pub fn try_take(&self) -> Option<Outcome> {
        lock(&self.slot).result.take()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(r) = lock(&self.slot).result.take() {
            lean_mpr::reaper::dispose(r);
        }
    }
}
