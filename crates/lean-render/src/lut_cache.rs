//! //! Bounded LUT cache. Under the lookup and insert lock ONLY map operations are done; LUT
//! generation (expensive) and resource allocation are OUTSIDE the lock. The least recently used
//! entry is evicted; entry count and bytes are bounded.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::lut::{Lut, LutKey};
use crate::metrics::LutCacheMetrics;

#[derive(Default)]
struct Inner {
    map: HashMap<LutKey, Arc<Lut>>,
    /// /// Oldest at the front.
    order: VecDeque<LutKey>,
    bytes: u64,
    m: LutCacheMetrics,
}

pub struct LutCache {
    max_entries: usize,
    max_bytes: u64,
    inner: Mutex<Inner>,
}

impl LutCache {
    pub fn new(max_entries: usize, max_bytes: u64) -> Self {
        Self {
            max_entries,
            max_bytes,
            inner: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, key: &LutKey) -> Option<Arc<Lut>> {
        let mut g = self.lock();
        match g.map.get(key).cloned() {
            Some(l) => {
                g.m.hits += 1;
                if let Some(p) = g.order.iter().position(|k| k == key) {
                    let k = g.order.remove(p).expect("var");
                    g.order.push_back(k);
                }
                Some(l)
            }
            None => {
                g.m.misses += 1;
                None
            }
        }
    }

    /// /// Looks only at a READY table (a miss is not counted, the order does not change): Auto
    /// mode uses a ready LUT for a small frame.
    pub fn peek(&self, key: &LutKey) -> Option<Arc<Lut>> {
        let mut g = self.lock();
        let hit = g.map.get(key).cloned();
        if hit.is_some() {
            g.m.hits += 1;
        }
        hit
    }

    /// /// If another concurrent job has added the same key, returns that one (single copy).
    pub fn insert(&self, lut: Arc<Lut>) -> Arc<Lut> {
        // Configuration without cache, or a table that alone exceeds the limit: it is given only to
        // the call; existing small tables are not emptied, and the configured limits are never
        // exceeded.
        if self.max_entries == 0 || self.max_bytes == 0 || lut.bytes() > self.max_bytes {
            return lut;
        }
        let mut evicted = Vec::new();
        let out = {
            let mut g = self.lock();
            if let Some(existing) = g.map.get(&lut.key) {
                return Arc::clone(existing);
            }
            let key = lut.key.clone();
            g.bytes += lut.bytes();
            g.map.insert(key.clone(), Arc::clone(&lut));
            g.order.push_back(key);
            while g.map.len() > self.max_entries || g.bytes > self.max_bytes {
                if g.map.len() <= 1 {
                    break;
                }
                let Some(old) = g.order.pop_front() else {
                    break;
                };
                if let Some(l) = g.map.remove(&old) {
                    g.bytes = g.bytes.saturating_sub(l.bytes());
                    g.m.evictions += 1;
                    evicted.push(l);
                }
            }
            Arc::clone(&lut)
        };
        drop(evicted); // tables are dropped outside the lock, reservation is returned
        out
    }

    pub fn note_build_failure(&self) {
        self.lock().m.build_failures += 1;
    }

    pub fn clear(&self) {
        let drained: Vec<Arc<Lut>> = {
            let mut g = self.lock();
            g.order.clear();
            g.bytes = 0;
            g.map.drain().map(|(_, v)| v).collect()
        };
        drop(drained);
    }

    pub fn metrics(&self) -> LutCacheMetrics {
        let g = self.lock();
        LutCacheMetrics {
            entries: g.map.len(),
            bytes: g.bytes,
            ..g.m
        }
    }
}
