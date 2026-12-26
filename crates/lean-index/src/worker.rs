//! Concurrency primitives: bounded queue (backpressure) and RAII acceptance permit.
//!
//! All waits wake up every `WAIT_SLICE` slice and re-check the `stop` condition, so no thread stays
//! blocked forever even if a cancellation token is called directly. Locks are held only while the
//! queue or counter is updated; file reads are done without a lock.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub(crate) const WAIT_SLICE: Duration = Duration::from_millis(25);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Poisoned lock: the data left by the crashed thread is still consistent (counters and queue
    // only).
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct QState<T> {
    items: VecDeque<T>,
    producers: usize,
    max_len: usize,
}

pub(crate) struct BoundedQueue<T> {
    state: Mutex<QState<T>>,
    not_empty: Condvar,
    not_full: Condvar,
    capacity: usize,
}

pub(crate) enum Pop<T> {
    Item(T),
    Timeout,
    /// The queue is empty and no producer is left (or `stop` was requested).
    Done,
}

impl<T> BoundedQueue<T> {
    pub fn new(capacity: usize, producers: usize) -> Self {
        Self {
            state: Mutex::new(QState {
                items: VecDeque::with_capacity(capacity.min(1024)),
                producers,
                max_len: 0,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
            capacity,
        }
    }

    /// Waits while the queue is full. If `stop` is true, returns the item (it is not queued).
    pub fn push(&self, item: T, stop: &dyn Fn() -> bool) -> Result<(), T> {
        let mut s = lock(&self.state);
        while s.items.len() >= self.capacity {
            if stop() {
                return Err(item);
            }
            s = self
                .not_full
                .wait_timeout(s, WAIT_SLICE)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if stop() {
            return Err(item);
        }
        s.items.push_back(item);
        s.max_len = s.max_len.max(s.items.len());
        drop(s);
        self.not_empty.notify_one();
        Ok(())
    }

    /// If `stop` is given and true, the wait or return becomes `Done` immediately (items left in
    /// the queue are not processed). If `stop` is absent, the queue is consumed until it is empty
    /// and no producer is left.
    pub fn pop(&self, stop: Option<&dyn Fn() -> bool>, timeout: Option<Duration>) -> Pop<T> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut s = lock(&self.state);
        loop {
            if stop.is_some_and(|f| f()) {
                return Pop::Done;
            }
            if let Some(item) = s.items.pop_front() {
                drop(s);
                self.not_full.notify_one();
                return Pop::Item(item);
            }
            if s.producers == 0 {
                return Pop::Done;
            }
            let slice = match deadline {
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return Pop::Timeout;
                    }
                    (d - now).min(WAIT_SLICE)
                }
                None => WAIT_SLICE,
            };
            s = self
                .not_empty
                .wait_timeout(s, slice)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub fn producer_done(&self) {
        let mut s = lock(&self.state);
        s.producers = s.producers.saturating_sub(1);
        drop(s);
        self.not_empty.notify_all();
    }

    /// Wakes waiters immediately (cancellation notice).
    pub fn wake_all(&self) {
        self.not_empty.notify_all();
        self.not_full.notify_all();
    }

    pub fn max_len(&self) -> usize {
        lock(&self.state).max_len
    }
}

/// Producer registration: on drop (including on panic), tells the queue that this producer has
/// finished.
pub(crate) struct ProducerGuard<'a, T>(pub &'a BoundedQueue<T>);

impl<T> Drop for ProducerGuard<'_, T> {
    fn drop(&mut self) {
        self.0.producer_done();
    }
}

#[derive(Default)]
struct AState {
    bytes: u64,
    files: usize,
    peak_bytes: u64,
    peak_files: usize,
}

/// Work acceptance: the byte estimate and the open-file count are reserved together.
pub(crate) struct Admission {
    state: Mutex<AState>,
    cv: Condvar,
    cap_bytes: u64,
    cap_files: usize,
}

/// RAII permit: on drop (cancellation, error or panic included) the resource is returned.
pub(crate) struct Permit<'a> {
    owner: &'a Admission,
    bytes: u64,
}

impl Admission {
    pub fn new(cap_bytes: u64, cap_files: usize) -> Self {
        Self {
            state: Mutex::new(AState::default()),
            cv: Condvar::new(),
            cap_bytes,
            cap_files,
        }
    }

    /// Waits until room is available. If `bytes` exceeds the capacity, it is trimmed to the
    /// capacity (work still proceeds).
    pub fn acquire(&self, bytes: u64, stop: &dyn Fn() -> bool) -> Option<Permit<'_>> {
        let bytes = bytes.min(self.cap_bytes);
        let mut s = lock(&self.state);
        loop {
            if stop() {
                return None;
            }
            let fits = s.files < self.cap_files
                && s.bytes
                    .checked_add(bytes)
                    .is_some_and(|t| t <= self.cap_bytes);
            if fits {
                s.files += 1;
                s.bytes += bytes;
                s.peak_bytes = s.peak_bytes.max(s.bytes);
                s.peak_files = s.peak_files.max(s.files);
                return Some(Permit { owner: self, bytes });
            }
            s = self
                .cv
                .wait_timeout(s, WAIT_SLICE)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub fn wake_all(&self) {
        self.cv.notify_all();
    }

    /// (currently reserved bytes, currently open files, peak bytes, peak concurrent files)
    pub fn snapshot(&self) -> (u64, usize, u64, usize) {
        let s = lock(&self.state);
        (s.bytes, s.files, s.peak_bytes, s.peak_files)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut s = lock(&self.owner.state);
        s.files = s.files.saturating_sub(1);
        s.bytes = s.bytes.saturating_sub(self.bytes);
        drop(s);
        self.owner.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn permit_is_released_on_drop_and_bytes_are_clamped() {
        let a = Admission::new(100, 2);
        let p = a.acquire(500, &|| false).unwrap(); // trimmed to capacity
        assert_eq!(a.snapshot().0, 100);
        let stop = AtomicBool::new(true);
        assert!(
            a.acquire(1, &|| stop.load(Ordering::Relaxed)).is_none(),
            "stopping while full keeps the wait from being cut"
        );
        drop(p);
        assert_eq!(a.snapshot(), (0, 0, 100, 1));
    }

    #[test]
    fn queue_applies_backpressure_and_drains_after_producers_finish() {
        let q = Arc::new(BoundedQueue::new(2, 1));
        q.push(1, &|| false).unwrap();
        q.push(2, &|| false).unwrap();
        // Returns with stop when the queue is full (does not block).
        assert_eq!(q.push(3, &|| true), Err(3));
        let q2 = Arc::clone(&q);
        let t = std::thread::spawn(move || {
            q2.push(3, &|| false).unwrap();
            q2.producer_done();
        });
        let mut got = Vec::new();
        loop {
            match q.pop(None, None) {
                Pop::Item(x) => got.push(x),
                Pop::Done => break,
                Pop::Timeout => unreachable!(),
            }
        }
        t.join().unwrap();
        assert_eq!(got, [1, 2, 3]);
        assert!(q.max_len() <= 2);
    }

    #[test]
    fn pop_with_stop_discards_queued_items() {
        let q = BoundedQueue::new(4, 1);
        q.push(1, &|| false).unwrap();
        assert!(matches!(q.pop(Some(&|| true), None), Pop::Done));
    }
}
