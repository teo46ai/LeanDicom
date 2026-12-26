//! Request identity, the single-slot "latest request" queue and the publication rule.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Request {
    /// Lifetime identity of a pane.
    pub pane: u64,
    /// Generation of study open / close.
    pub study: u64,
    pub series: usize,
    pub slice: usize,
    /// `None`: the DICOM window (automatic if there is none).
    pub window: Option<(f64, f64)>,
    pub invert: bool,
    /// Also produce the CPU reference with the same parameters, for tests.
    pub reference: bool,
    pub seq: u64,
}

/// `floor`: this sequence number and everything before it are invalid (the image was cleared or the
/// gesture cancelled); after series A → B → A an old A result is not published even if the identity
/// fields match.
/// A result is shown only for the current study, pane, series and inversion, and only if it is
/// newer. A stale window value on the same frame may be shown as an interim result. The slice must
/// equal the target or lie BETWEEN the one on screen and the target (intermediate progress); an old
/// slice on the far side of the target and an old study NEVER.
pub fn accept(result: &Request, shown: Option<&Request>, wanted: &Request, floor: u64) -> bool {
    result.seq > floor
        && result.study == wanted.study
        && result.series == wanted.series
        && result.pane == wanted.pane
        && (result.slice == wanted.slice
            || shown.is_some_and(|s| {
                s.study == result.study
                    && s.series == result.series
                    && between(s.slice, result.slice, wanted.slice)
            }))
        && result.invert == wanted.invert
        && shown.is_none_or(|s| result.seq > s.seq || s.study != result.study)
}

fn between(shown: usize, result: usize, wanted: usize) -> bool {
    (shown < result && result < wanted) || (wanted < result && result < shown)
}

/// An error reaches the user and the image only if it belongs to the request still awaited; if a
/// newer one has replaced it, that one's result is awaited.
pub fn is_current_error(failed: &Request, wanted: Option<&Request>) -> bool {
    wanted.is_some_and(|w| w.study == failed.study && w.seq == failed.seq)
}

/// Retry on a surface timeout: growing delay, limited count. A successful present resets it.
#[derive(Debug, Default)]
pub struct Backoff(u32);

impl Backoff {
    pub const LIMIT: u32 = 8;

    /// `None`: no retries left; no repaint is requested on its own.
    pub fn next(&mut self) -> Option<Duration> {
        (self.0 < Self::LIMIT).then(|| {
            let delay = Duration::from_millis(16 << self.0.min(5));
            self.0 += 1;
            delay
        })
    }

    /// The last presents timed out; only backoff and events ask for a retry.
    pub fn waiting(&self) -> bool {
        self.0 > 0
    }

    pub fn reset(&mut self) {
        self.0 = 0;
    }
}

/// A mailbox with a capacity of one: a new value replaces the pending one and does not touch the
/// job in flight.
pub struct Latest<T> {
    slot: Mutex<(Option<T>, bool)>,
    ready: Condvar,
}

impl<T> Latest<T> {
    pub fn new() -> Self {
        Self {
            slot: Mutex::new((None, false)),
            ready: Condvar::new(),
        }
    }

    pub fn put(&self, value: T) {
        let mut g = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if !g.1 {
            g.0 = Some(value);
            self.ready.notify_one();
        }
    }

    /// `None` when closed.
    pub fn take(&self) -> Option<T> {
        let mut g = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if g.1 {
                return None;
            }
            if let Some(v) = g.0.take() {
                return Some(v);
            }
            g = self.ready.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn close(&self) {
        let mut g = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        g.0 = None;
        g.1 = true;
        self.ready.notify_all();
    }
}

/// The worker's next job: main requests always come before idle jobs.
pub enum Work<M, I> {
    Main(Vec<M>),
    Idle(I),
}

/// A single-slot main request per key (pane) + a low-priority list that is replaced as a whole
/// (thumbnails).
pub struct Lanes<M, I> {
    state: Mutex<LaneState<M, I>>,
    wake: Condvar,
}

struct LaneState<M, I> {
    main: Vec<(usize, M)>,
    idle: VecDeque<I>,
    closed: bool,
    /// The most main requests that were pending.
    peak: usize,
}

impl<M, I> Lanes<M, I> {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(LaneState {
                main: Vec::new(),
                idle: VecDeque::new(),
                closed: false,
                peak: 0,
            }),
            wake: Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LaneState<M, I>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The pending request of the same key is replaced; `urgent` (active pane) goes to the front of
    /// the queue.
    pub fn put(&self, key: usize, item: M, urgent: bool) {
        let mut s = self.lock();
        if !s.closed {
            s.main.retain(|(k, _)| *k != key);
            let at = if urgent { 0 } else { s.main.len() };
            s.main.insert(at, (key, item));
            s.peak = s.peak.max(s.main.len());
            self.wake.notify_one();
        }
    }

    /// `(peak, current)` count of pending main requests.
    pub fn depth(&self) -> (usize, usize) {
        let s = self.lock();
        (s.peak, s.main.len())
    }

    /// Pending main requests without waiting; `None` if closed.
    pub fn try_take_main(&self) -> Option<Vec<M>> {
        let mut s = self.lock();
        (!s.closed).then(|| s.main.drain(..).map(|(_, m)| m).collect())
    }

    /// Replaces all pending idle jobs: rows that are no longer visible are cancelled.
    pub fn put_idle(&self, items: impl IntoIterator<Item = I>) {
        let mut s = self.lock();
        if !s.closed {
            s.idle = items.into_iter().collect();
            self.wake.notify_one();
        }
    }

    pub fn close(&self) {
        let mut s = self.lock();
        s.closed = true;
        s.main.clear();
        s.idle.clear();
        self.wake.notify_all();
    }

    /// Waits until a job arrives; `None` if closed.
    pub fn take(&self) -> Option<Work<M, I>> {
        let mut s = self.lock();
        loop {
            if s.closed {
                return None;
            }
            if !s.main.is_empty() {
                return Some(Work::Main(s.main.drain(..).map(|(_, m)| m).collect()));
            }
            if let Some(i) = s.idle.pop_front() {
                return Some(Work::Idle(i));
            }
            s = self.wake.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(study: u64, slice: usize, seq: u64) -> Request {
        Request {
            pane: 1,
            study,
            series: 0,
            slice,
            window: None,
            invert: false,
            reference: false,
            seq,
        }
    }

    #[test]
    fn late_or_foreign_results_are_rejected() {
        let wanted = r(2, 5, 10);
        assert!(accept(&r(2, 5, 8), Some(&r(2, 5, 7)), &wanted, 0));
        assert!(
            !accept(&r(2, 5, 8), None, &wanted, 8),
            "A → B → A: below the floor"
        );
        assert!(is_current_error(&wanted, Some(&wanted)));
        assert!(!is_current_error(&r(2, 5, 9), Some(&wanted)), "old error");
        assert!(!is_current_error(&wanted, None));
        assert!(
            !accept(&r(2, 5, 6), Some(&r(2, 5, 7)), &wanted, 0),
            "rewind"
        );
        assert!(
            !accept(&r(2, 4, 9), Some(&r(2, 4, 7)), &wanted, 0),
            "old slice"
        );
        assert!(!accept(&r(1, 5, 11), None, &wanted, 0), "old study");
    }

    #[test]
    fn pending_request_is_replaced_and_close_rejects() {
        let q = Latest::new();
        q.put(1);
        q.put(2);
        assert_eq!(q.take(), Some(2));
        q.put(3);
        q.close();
        q.put(4);
        assert_eq!(q.take(), None);
    }

    #[test]
    fn backoff_is_bounded_and_resets() {
        let mut b = Backoff::default();
        let delays: Vec<_> = std::iter::from_fn(|| b.next()).collect();
        assert_eq!(delays.len(), Backoff::LIMIT as usize);
        assert!(delays.windows(2).all(|w| w[1] >= w[0]));
        assert!(delays.iter().all(|d| *d <= Duration::from_millis(512)));
        assert_eq!(b.next(), None, "a continuous timeout does not build a loop");
        b.reset();
        assert_eq!(b.next(), Some(Duration::from_millis(16)));
    }

    #[test]
    fn main_work_goes_first_and_idle_list_is_replaced() {
        let q: Lanes<u32, u32> = Lanes::new();
        q.put_idle([1, 2]);
        q.put_idle([3, 4]);
        q.put(0, 9, false);
        q.put(1, 7, false);
        q.put(0, 8, false);
        q.put(2, 5, true);
        let next = || match q.take() {
            Some(Work::Main(m)) => ('m', m),
            Some(Work::Idle(i)) => ('i', vec![i]),
            None => ('-', Vec::new()),
        };
        assert_eq!(
            next(),
            ('m', vec![5, 7, 8]),
            "latest request per pane, active first"
        );
        assert_eq!([next(), next()], [('i', vec![3]), ('i', vec![4])]);
        q.close();
        assert_eq!(next(), ('-', Vec::new()));
        assert_eq!(q.try_take_main(), None);
    }

    #[test]
    fn intermediate_slices_only_move_toward_the_target() {
        let wanted = r(2, 10, 20);
        assert!(
            accept(&r(2, 7, 12), Some(&r(2, 5, 11)), &wanted, 0),
            "intermediate frame"
        );
        assert!(
            !accept(&r(2, 4, 12), Some(&r(2, 5, 11)), &wanted, 0),
            "reverse direction"
        );
        assert!(
            !accept(&r(2, 12, 12), Some(&r(2, 5, 11)), &wanted, 0),
            "past the target"
        );
        assert!(
            !accept(&r(2, 7, 12), None, &wanted, 0),
            "only the target while the screen is empty"
        );
        let mut other = r(2, 10, 21);
        other.pane = 2;
        assert!(!accept(&other, None, &wanted, 0), "cell set up again");
    }
}
