//! 12G vessel analysis: from two points in a volume to a center line, perpendicular sections and
//! lumen measures. Everything is in LPS millimeters and knows nothing of windows or files.
//!
//! `search` finds the connected bright path between two points, `curve` holds the line by arc
//! length with a frame that does not twist, `section` finds the lumen edge in a perpendicular
//! plane, `measure` turns a closed contour into numbers, `sampler` reads the volume.

pub mod curve;
pub mod measure;
#[doc(hidden)]
pub mod phantom;
pub mod sampler;
pub mod search;
pub mod section;

pub use curve::{Curve, Frame};
pub use sampler::Sampler;

/// Runs `job(index, item)` for every item on all processors; the order of work is free.
pub(crate) fn each<T: Send>(items: &mut [T], job: impl Fn(usize, &mut T) + Sync) {
    let workers = crate::dvr::workers().min(items.len()).max(1);
    if workers == 1 {
        for (i, t) in items.iter_mut().enumerate() {
            job(i, t);
        }
        return;
    }
    let queue = std::sync::Mutex::new(items.iter_mut().enumerate());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().unwrap_or_else(|p| p.into_inner()).next();
                    let Some((i, t)) = next else { return };
                    job(i, t);
                }
            });
        }
    });
}
