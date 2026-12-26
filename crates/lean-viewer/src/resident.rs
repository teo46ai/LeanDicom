//! 12F: the GPU copy of a volume, shared by the windows that draw it. The classic 3D page and the
//! Cinematic Render ask here; the second one gets the texture of the first instead of another
//! upload. Nothing is kept alive: the copy goes with its last window.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use lean_gpu::{GpuCache, GpuError, WgpuTransport};
use lean_volume::Volume;

use crate::slab::volume3d::DvrVolume;

struct Entry {
    cache: Weak<GpuCache<WgpuTransport>>,
    source: Weak<Volume>,
    copy: Weak<DvrVolume>,
}

/// The lock is held through an upload: a second window waits for the first one's copy. Only worker
/// threads come here.
static COPIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

pub fn resident(
    cache: &Arc<GpuCache<WgpuTransport>>,
    source: &Arc<Volume>,
    stop: &AtomicBool,
) -> Result<Arc<DvrVolume>, GpuError> {
    let mut copies = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
    copies.retain(|e| e.copy.strong_count() > 0);
    let own = (Arc::downgrade(cache), Arc::downgrade(source));
    if let Some(copy) = copies
        .iter()
        .find(|e| e.cache.ptr_eq(&own.0) && e.source.ptr_eq(&own.1))
        .and_then(|e| e.copy.upgrade())
    {
        return Ok(copy);
    }
    let copy = Arc::new(DvrVolume::upload(cache, source, stop)?);
    copies.push(Entry {
        cache: own.0,
        source: own.1,
        copy: Arc::downgrade(&copy),
    });
    Ok(copy)
}
