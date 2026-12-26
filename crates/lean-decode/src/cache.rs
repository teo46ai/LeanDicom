//! A byte-weighted, segmented (probation/protected) LRU. Lookup is O(1) (HashMap + slab linked
//! list).
//!
//! Rationale: in a plain LRU, 1,000 images passed over quickly once evict valuable entries that are
//! used again. Here a new entry goes into `probation`; on its second use it is promoted to
//! `protected`. A single-pass scan only churns `probation`. An entry that came in by prefetch and
//! has not been used yet is placed at the COLD end of `probation` and can evict only `probation`
//! entries (it cannot touch protected ones). The price in complexity: two lists and one
//! promote/demote rule.
//!
//! Evicted `Arc`s are returned to the caller; they are dropped OUTSIDE THE LOCK.

use std::collections::HashMap;

use lean_resources::ByteCount;

use crate::frame::FrameHandle;
use crate::request::{FrameKey, SeriesTag};

/// Estimated fixed linked-list/map overhead per entry (not counting the payload).
pub const ENTRY_OVERHEAD: u64 = 256;
const NIL: usize = usize::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Seg {
    Probation,
    Protected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    Demand,
    Prefetch,
}

struct Node {
    key: FrameKey,
    /// The series that use this frame (the same frame can be requested by several series).
    series: Vec<SeriesTag>,
    frame: FrameHandle,
    cost: u64,
    seg: Seg,
    prev: usize,
    next: usize,
    /// Came in by prefetch and has not been used yet.
    prefetched_unused: bool,
    verified_at: std::time::Instant,
}

#[derive(Default)]
struct List {
    head: usize, // MRU
    tail: usize, // LRU
    bytes: u64,
    len: usize,
}

impl List {
    fn new() -> Self {
        Self {
            head: NIL,
            tail: NIL,
            bytes: 0,
            len: 0,
        }
    }
}

/// An evicted entry (dropped outside the lock).
pub struct Evicted {
    pub frame: FrameHandle,
    pub prefetched_unused: bool,
}

pub struct PixelCache {
    map: HashMap<FrameKey, usize>,
    slab: Vec<Option<Node>>,
    free: Vec<usize>,
    probation: List,
    protected: List,
    capacity: u64,
    protected_percent: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheSnapshot {
    pub entries: usize,
    pub protected_entries: usize,
    /// The cost the cache owns (payload + entry overhead).
    pub cached_bytes: u64,
    pub payload_bytes: u64,
    pub capacity: u64,
    /// Payload held only by the cache (no outside owner): it is really freed if evicted.
    pub reclaimable_bytes: u64,
    /// Payload that left the cache but is held by outside owners is still in the `DecodedFrame`
    /// class reservation; this value is derived from the manager as `by_class - payload_bytes` (the
    /// engine computes it).
    pub prefetched_unused: usize,
}

pub struct Hit {
    pub frame: FrameHandle,
    /// Came in by prefetch and was consumed for the first time.
    pub first_use_of_prefetch: bool,
    pub verified_at: std::time::Instant,
}

pub enum Insert {
    Cached,
    /// The cache is off or too small: the frame is delivered to the user without caching.
    NotCached,
}

impl PixelCache {
    pub fn new(capacity: ByteCount, protected_percent: u32) -> Self {
        Self {
            map: HashMap::new(),
            slab: Vec::new(),
            free: Vec::new(),
            probation: List::new(),
            protected: List::new(),
            capacity: capacity.as_bytes(),
            protected_percent: protected_percent.min(95),
        }
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    pub fn bytes(&self) -> u64 {
        self.probation.bytes + self.protected.bytes
    }

    fn list(&mut self, seg: Seg) -> &mut List {
        match seg {
            Seg::Probation => &mut self.probation,
            Seg::Protected => &mut self.protected,
        }
    }

    fn node(&self, i: usize) -> &Node {
        self.slab[i].as_ref().expect("live node")
    }
    fn node_mut(&mut self, i: usize) -> &mut Node {
        self.slab[i].as_mut().expect("live node")
    }

    fn unlink(&mut self, i: usize) {
        let (prev, next, seg, cost) = {
            let n = self.node(i);
            (n.prev, n.next, n.seg, n.cost)
        };
        if prev != NIL {
            self.node_mut(prev).next = next;
        } else {
            self.list(seg).head = next;
        }
        if next != NIL {
            self.node_mut(next).prev = prev;
        } else {
            self.list(seg).tail = prev;
        }
        let l = self.list(seg);
        l.bytes -= cost;
        l.len -= 1;
        let n = self.node_mut(i);
        n.prev = NIL;
        n.next = NIL;
    }

    fn push_front(&mut self, i: usize, seg: Seg) {
        let old = self.list(seg).head;
        {
            let n = self.node_mut(i);
            n.seg = seg;
            n.prev = NIL;
            n.next = old;
        }
        if old != NIL {
            self.node_mut(old).prev = i;
        }
        let cost = self.node(i).cost;
        let l = self.list(seg);
        l.head = i;
        if l.tail == NIL {
            l.tail = i;
        }
        l.bytes += cost;
        l.len += 1;
    }

    /// The (probation) bytes a prefetch may evict: counted as “free room” by the planner.
    pub fn probation_bytes(&self) -> u64 {
        self.probation.bytes
    }

    fn remove_node(&mut self, i: usize) -> Evicted {
        self.unlink(i);
        let n = self.slab[i].take().expect("live node");
        self.free.push(i);
        self.map.remove(&n.key);
        Evicted {
            frame: n.frame,
            prefetched_unused: n.prefetched_unused,
        }
    }

    fn protected_cap(&self) -> u64 {
        (u128::from(self.capacity) * u128::from(self.protected_percent) / 100) as u64
    }

    fn rebalance(&mut self) {
        while self.protected.bytes > self.protected_cap() && self.protected.tail != NIL {
            let t = self.protected.tail;
            self.unlink(t);
            self.push_front(t, Seg::Probation);
        }
    }

    /// A hit: promotes a probation entry to protected (the LRU is updated). Does not change outside
    /// state.
    pub fn get(&mut self, key: &FrameKey) -> Option<Hit> {
        let &i = self.map.get(key)?;
        let first = std::mem::take(&mut self.node_mut(i).prefetched_unused);
        let seg = self.node(i).seg;
        self.unlink(i);
        match seg {
            Seg::Probation => self.push_front(i, Seg::Protected),
            Seg::Protected => self.push_front(i, Seg::Protected),
        }
        self.rebalance();
        let n = self.node(i);
        Some(Hit {
            frame: n.frame.clone(),
            first_use_of_prefetch: first,
            verified_at: n.verified_at,
        })
    }

    /// Look without changing the order (metrics/tests).
    pub fn contains(&self, key: &FrameKey) -> bool {
        self.map.contains_key(key)
    }

    fn evict_one(&mut self, allow_protected: bool, out: &mut Vec<Evicted>) -> bool {
        if self.probation.tail != NIL {
            let t = self.probation.tail;
            out.push(self.remove_node(t));
            true
        } else if allow_protected && self.protected.tail != NIL {
            let t = self.protected.tail;
            out.push(self.remove_node(t));
            true
        } else {
            false
        }
    }

    /// Room for a prefetch: the coldest probation entry that is not itself a prefetch waiting for
    /// its first use; if there is none, the coldest one. Without this rule a playing clip in a full
    /// cache throws away the frame it is about to show (measured: 31 of 49 frames decoded ahead).
    fn evict_for_prefetch(&mut self, out: &mut Vec<Evicted>) -> bool {
        let mut cur = self.probation.tail;
        while cur != NIL && self.node(cur).prefetched_unused {
            cur = self.node(cur).prev;
        }
        if cur == NIL {
            return self.evict_one(false, out);
        }
        out.push(self.remove_node(cur));
        true
    }

    /// Inserts. A single image larger than the capacity does not enter the cache and does not empty
    /// it. An insert that comes from prefetch can evict only probation entries.
    pub fn insert(
        &mut self,
        key: FrameKey,
        frame: FrameHandle,
        series: &[SeriesTag],
        origin: Origin,
        now: std::time::Instant,
        evicted: &mut Vec<Evicted>,
    ) -> Insert {
        let cost = frame
            .payload_bytes()
            .as_bytes()
            .saturating_add(ENTRY_OVERHEAD);
        if let Some(&old) = self.map.get(&key) {
            evicted.push(self.remove_node(old)); // same key: the new one wins
        }
        if cost > self.capacity {
            return Insert::NotCached;
        }
        while self.bytes() + cost > self.capacity {
            let freed = match origin {
                Origin::Demand => self.evict_one(true, evicted),
                Origin::Prefetch => self.evict_for_prefetch(evicted),
            };
            if !freed {
                return Insert::NotCached;
            }
        }
        let node = Node {
            key: key.clone(),
            series: series.to_vec(),
            frame,
            cost,
            seg: Seg::Probation,
            prev: NIL,
            next: NIL,
            prefetched_unused: origin == Origin::Prefetch,
            verified_at: now,
        };
        let i = match self.free.pop() {
            Some(i) => {
                self.slab[i] = Some(node);
                i
            }
            None => {
                self.slab.push(Some(node));
                self.slab.len() - 1
            }
        };
        self.map.insert(key, i);
        // A prefetch enters at the MRU end too: at the cold end, the next prefetch would evict the
        // previous one (not used yet) at once (measured: a useful ratio of 10% with a full cache).
        // Its low priority comes from not being able to evict entries of the protected segment.
        self.push_front(i, Seg::Probation);
        Insert::Cached
    }

    pub fn set_capacity(&mut self, capacity: ByteCount, evicted: &mut Vec<Evicted>) {
        self.capacity = capacity.as_bytes();
        while self.bytes() > self.capacity {
            if !self.evict_one(true, evicted) {
                break;
            }
        }
        self.rebalance();
    }

    /// Evicts only entries with no outside owner (the ones that are really freed), starting from
    /// the coldest. Tries to free at most `target` bytes of payload; the loop is bounded (by the
    /// number of entries).
    pub fn evict_reclaimable(&mut self, target: u64, evicted: &mut Vec<Evicted>) -> u64 {
        let mut freed = 0u64;
        for seg in [Seg::Probation, Seg::Protected] {
            let mut cur = self.list(seg).tail;
            while cur != NIL && freed < target {
                let prev = self.node(cur).prev;
                if std::sync::Arc::strong_count(&self.node(cur).frame) == 1 {
                    freed += self.node(cur).frame.payload_bytes().as_bytes();
                    evicted.push(self.remove_node(cur));
                }
                cur = prev;
            }
        }
        freed
    }

    /// Evicts the entries that match the condition (source invalidation). O(n): a rare event.
    pub fn remove_where(
        &mut self,
        mut pred: impl FnMut(&FrameKey) -> bool,
        evicted: &mut Vec<Evicted>,
    ) {
        let victims: Vec<usize> = self
            .map
            .values()
            .copied()
            .filter(|&i| pred(&self.node(i).key))
            .collect();
        for i in victims {
            evicted.push(self.remove_node(i));
        }
    }

    /// Adds a series tag to an existing entry (the same frame was requested by another series too).
    pub fn add_series(&mut self, key: &FrameKey, tag: SeriesTag) {
        if let Some(&i) = self.map.get(key) {
            let n = self.node_mut(i);
            if !n.series.contains(&tag) {
                n.series.push(tag);
            }
        }
    }

    /// Releases the series: drops the tag; if no other series uses the entry, it is evicted.
    /// Returns the number of evicted entries.
    pub fn remove_series(&mut self, tag: SeriesTag, evicted: &mut Vec<Evicted>) -> usize {
        let mut victims = Vec::new();
        let ids: Vec<usize> = self.map.values().copied().collect();
        for i in ids {
            let n = self.node_mut(i);
            if n.series.contains(&tag) {
                n.series.retain(|s| *s != tag);
                if n.series.is_empty() {
                    victims.push(i);
                }
            }
        }
        let n = victims.len();
        for i in victims {
            evicted.push(self.remove_node(i));
        }
        n
    }

    pub fn clear(&mut self, evicted: &mut Vec<Evicted>) {
        self.remove_where(|_| true, evicted);
    }

    pub fn snapshot(&self) -> CacheSnapshot {
        let mut payload = 0u64;
        let mut reclaim = 0u64;
        let mut unused = 0usize;
        for n in self.slab.iter().flatten() {
            let p = n.frame.payload_bytes().as_bytes();
            payload += p;
            if std::sync::Arc::strong_count(&n.frame) == 1 {
                reclaim += p;
            }
            unused += usize::from(n.prefetched_unused);
        }
        CacheSnapshot {
            entries: self.map.len(),
            protected_entries: self.protected.len,
            cached_bytes: self.bytes(),
            payload_bytes: payload,
            capacity: self.capacity,
            reclaimable_bytes: reclaim,
            prefetched_unused: unused,
        }
    }
}
