//! The shared state of the ticket (subscriber) and the viewport. The registry of jobs in flight is
//! kept in `Core` in `engine.rs` (one lock; no lock-order problem).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::engine::Inner;
use crate::error::DecodeError;
use crate::frame::FrameHandle;
use crate::prefetch::PrefetchPlanner;
use crate::request::{FrameKey, RequestGeneration, ViewportId};

pub(crate) struct RawOutcome {
    pub result: Result<FrameHandle, DecodeError>,
    pub from_cache: bool,
    pub at: Instant,
}

/// Slot state: Pending → Ready → Consumed. A consumed slot never takes another terminal result.
pub(crate) enum SlotState {
    Pending,
    Ready(RawOutcome),
    Consumed,
}

/// A one-shot result slot. The first `resolve` wins; nothing is written in the `Consumed` state.
pub(crate) struct TicketSlot {
    state: Mutex<SlotState>,
    cv: Condvar,
}

impl TicketSlot {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SlotState::Pending),
            cv: Condvar::new(),
        })
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// `true`: this call wrote the terminal result.
    pub fn resolve(&self, o: RawOutcome) -> bool {
        let mut g = self.lock();
        if !matches!(*g, SlotState::Pending) {
            return false;
        }
        *g = SlotState::Ready(o);
        drop(g);
        self.cv.notify_all();
        true
    }
    /// The result was written (ready or consumed): no new terminal result can be written.
    pub fn is_terminal(&self) -> bool {
        !matches!(*self.lock(), SlotState::Pending)
    }
    /// The result is ready and has not been consumed yet.
    pub fn is_ready(&self) -> bool {
        matches!(*self.lock(), SlotState::Ready(_))
    }
    pub fn take(&self) -> Option<RawOutcome> {
        let mut g = self.lock();
        match std::mem::replace(&mut *g, SlotState::Consumed) {
            SlotState::Ready(o) => Some(o),
            other => {
                *g = other;
                None
            }
        }
    }
    pub fn wait_take(&self, timeout: Duration) -> Option<RawOutcome> {
        let g = self.lock();
        let (mut g, _) = self
            .cv
            .wait_timeout_while(g, timeout, |s| matches!(s, SlotState::Pending))
            .unwrap_or_else(|e| e.into_inner());
        match std::mem::replace(&mut *g, SlotState::Consumed) {
            SlotState::Ready(o) => Some(o),
            other => {
                *g = other;
                None
            }
        }
    }
}

/// Generation stamp: (session, generation). If the counter overflows, the session increases and the
/// generation returns to 1; tickets of the old session never become current again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GenStamp {
    pub session: u64,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy)]
struct GenState {
    session: u64,
    latest: u64,
}

/// State per viewport: its own history/planner and the newest request generation. A request of one
/// viewport does not invalidate the result of another.
///
/// Lock order (documented): `Inner::core` → `ViewportShared::gen` / `current` / `planner` → (leaf)
/// `TicketSlot`. No other lock is taken while a leaf lock is held; there is no I/O and no user
/// callback under `Core`. No strong cycle: this structure does not point to `Inner`.
pub(crate) struct ViewportShared {
    pub id: ViewportId,
    gen_state: Mutex<GenState>,
    pub planner: Mutex<PrefetchPlanner>,
    /// The latest foreground request of this viewport (key, subscriber number); when a new one
    /// arrives the old one can be cancelled.
    pub current: Mutex<Option<(FrameKey, u64)>>,
}

impl ViewportShared {
    pub fn new(id: ViewportId, planner: PrefetchPlanner) -> Self {
        Self {
            id,
            gen_state: Mutex::new(GenState {
                session: 0,
                latest: 0,
            }),
            planner: Mutex::new(planner),
            current: Mutex::new(None),
        }
    }

    fn gen_lock(&self) -> std::sync::MutexGuard<'_, GenState> {
        self.gen_state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new generation (called under the `Core` lock: request order = generation order).
    pub fn next_generation(&self) -> GenStamp {
        let mut g = self.gen_lock();
        Self::advance_state(&mut g)
    }

    fn advance_state(g: &mut GenState) -> GenStamp {
        if g.latest == u64::MAX {
            g.session = g.session.wrapping_add(1);
            g.latest = 1;
        } else {
            g.latest += 1;
        }
        GenStamp {
            session: g.session,
            generation: g.latest,
        }
    }

    pub fn is_current(&self, s: GenStamp) -> bool {
        let g = self.gen_lock();
        g.session == s.session && g.latest == s.generation
    }

    pub fn latest(&self) -> RequestGeneration {
        RequestGeneration(self.gen_lock().latest)
    }

    /// For tests: set the counter to the given value.
    #[cfg(test)]
    pub fn force_latest(&self, latest: u64) {
        self.gen_lock().latest = latest;
    }
}

/// A completed request. The presenter must present only a `!stale` result.
#[derive(Debug)]
pub struct DecodeOutcome {
    pub viewport: ViewportId,
    pub generation: RequestGeneration,
    pub result: Result<FrameHandle, DecodeError>,
    /// This viewport had made a newer request at delivery time.
    pub stale: bool,
    pub from_cache: bool,
    /// Time from the request to becoming ready.
    pub latency: Duration,
    pub(crate) stamp: GenStamp,
    /// The source invalidation counter at request time (for the presentation check).
    pub(crate) src_gen: u64,
}

pub struct DecodeTicket {
    pub(crate) slot: Arc<TicketSlot>,
    pub(crate) vp: Arc<ViewportShared>,
    pub(crate) generation: RequestGeneration,
    pub(crate) stamp: GenStamp,
    pub(crate) src_gen: u64,
    pub(crate) key: FrameKey,
    pub(crate) sub_id: u64,
    pub(crate) submitted: Instant,
    pub(crate) inner: Weak<Inner>,
    pub(crate) done: std::sync::atomic::AtomicBool,
}

impl DecodeTicket {
    pub fn viewport(&self) -> ViewportId {
        self.vp.id
    }
    pub fn generation(&self) -> RequestGeneration {
        self.generation
    }
    /// Whether there is a newer request.
    pub fn is_stale(&self) -> bool {
        !self.vp.is_current(self.stamp)
    }
    /// The result is ready and has not been taken yet.
    pub fn is_ready(&self) -> bool {
        self.slot.is_ready()
    }

    fn build(&self, o: RawOutcome) -> DecodeOutcome {
        self.done.store(true, Ordering::Release);
        let stale = self.is_stale();
        if stale
            && o.result.is_ok()
            && let Some(i) = self.inner.upgrade()
        {
            i.stale_rejected.fetch_add(1, Ordering::Relaxed);
        }
        DecodeOutcome {
            viewport: self.vp.id,
            generation: self.generation,
            result: o.result,
            stale,
            from_cache: o.from_cache,
            latency: o.at.saturating_duration_since(self.submitted),
            stamp: self.stamp,
            src_gen: self.src_gen,
        }
    }

    /// Does not block. The result can be taken only once.
    pub fn try_take(&self) -> Option<DecodeOutcome> {
        let o = self.slot.take()?;
        Some(self.build(o))
    }

    /// For worker threads; must not be used on the UI thread.
    pub fn wait(&self, timeout: Duration) -> Option<DecodeOutcome> {
        let o = self.slot.wait_take(timeout)?;
        Some(self.build(o))
    }

    /// Cancels this subscription; the jobs of other subscribers are not affected.
    pub fn cancel(&self) {
        match self.inner.upgrade() {
            Some(i) => i.cancel_sub(&self.key, self.sub_id, &self.slot),
            None => {
                let _ = self.slot.resolve(RawOutcome {
                    result: Err(DecodeError::Cancelled),
                    from_cache: false,
                    at: Instant::now(),
                });
            }
        }
    }
}

impl Drop for DecodeTicket {
    /// If a ticket is dropped without being taken, the subscription is cancelled (the registry does
    /// not leak).
    fn drop(&mut self) {
        if !self.done.load(Ordering::Acquire) && !self.slot.is_terminal() {
            self.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp() -> ViewportShared {
        ViewportShared::new(
            ViewportId(1),
            PrefetchPlanner::new(crate::prefetch::PrefetchPolicy::default()),
        )
    }

    #[test]
    fn generation_overflow_starts_a_new_session_and_old_stamps_stay_stale() {
        let v = vp();
        v.force_latest(u64::MAX - 1);
        let a = v.next_generation(); // MAX
        assert_eq!(a.generation, u64::MAX);
        assert!(v.is_current(a));
        let b = v.next_generation(); // overflow: new session, generation 1
        assert_eq!((b.session, b.generation), (a.session + 1, 1));
        assert!(
            !v.is_current(a),
            "tickets of the old session do not become current"
        );
        assert!(v.is_current(b));
        // a generation of the old session is not current even if the new session reaches the same
        // number
        let stale = GenStamp {
            session: a.session,
            generation: 1,
        };
        assert!(!v.is_current(stale));
        let c = v.next_generation();
        assert_eq!(c.generation, 2);
        assert!(!v.is_current(b));
    }

    #[test]
    fn slot_pending_ready_consumed() {
        let s = TicketSlot::new();
        let mk = || RawOutcome {
            result: Err(DecodeError::Cancelled),
            from_cache: false,
            at: Instant::now(),
        };
        assert!(!s.is_terminal() && !s.is_ready() && s.take().is_none());
        assert!(s.resolve(mk()));
        assert!(s.is_ready() && s.is_terminal());
        assert!(!s.resolve(mk()), "no second terminal result");
        assert!(s.take().is_some());
        assert!(!s.is_ready() && s.is_terminal());
        assert!(!s.resolve(mk()), "a consumed slot is not filled again");
        assert!(s.take().is_none());
        assert!(s.wait_take(Duration::from_millis(1)).is_none());
    }
}
