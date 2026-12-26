//! Drops large buffers OUTSIDE the UI thread. When the last owner of a 1 GiB `Arc<Volume>` lets go,
//! it takes 30–44 ms (measured); this hands the work to a single background thread. `dispose`
//! returns immediately.

use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Item = Box<dyn Any + Send>;

static SENDER: OnceLock<Mutex<Sender<Item>>> = OnceLock::new();
static QUEUED: AtomicU64 = AtomicU64::new(0);
static DISPOSED: AtomicU64 = AtomicU64::new(0);
/// Woken after each drop; `drain` waits on this (no polling loop).
static IDLE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

fn disposed() {
    let _held = IDLE.0.lock().unwrap_or_else(|p| p.into_inner());
    DISPOSED.fetch_add(1, Ordering::SeqCst);
    IDLE.1.notify_all();
}

fn sender() -> &'static Mutex<Sender<Item>> {
    SENDER.get_or_init(|| {
        let (tx, rx) = channel::<Item>();
        let _ = std::thread::Builder::new()
            .name("mpr-reaper".into())
            .spawn(move || {
                while let Ok(item) = rx.recv() {
                    drop(item);
                    disposed();
                }
            });
        Mutex::new(tx)
    })
}

/// Drops the value in the background. If it cannot be sent (no thread), the drop happens in the
/// caller.
pub fn dispose<T: Send + 'static>(value: T) {
    QUEUED.fetch_add(1, Ordering::SeqCst);
    let sent = sender()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .send(Box::new(value));
    if let Err(e) = sent {
        drop(e);
        disposed();
    }
}

/// Number of pending drops (testing and monitoring).
pub fn pending() -> u64 {
    QUEUED
        .load(Ordering::SeqCst)
        .saturating_sub(DISPOSED.load(Ordering::SeqCst))
}

/// Waits until the queue is empty, for at most `timeout`; `true` if it became empty. Drops progress
/// through the wake-up of the drop thread. Not called in the UI event loop: used at application
/// shutdown (after the loop) and in tests. `false`: a drop is still running; the caller reports
/// this as an error.
pub fn drain(timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    let mut held = IDLE.0.lock().unwrap_or_else(|p| p.into_inner());
    while pending() > 0 {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        held = IDLE
            .1
            .wait_timeout(held, left)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
    true
}

/// Test: waits until the queue is empty.
pub fn wait_idle(timeout: Duration) -> bool {
    drain(timeout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    struct Slow(Receiver<()>);
    impl Drop for Slow {
        fn drop(&mut self) {
            let _ = self.0.recv();
        }
    }

    /// A running drop makes `drain` time out; when it finishes, `drain` is woken.
    #[test]
    fn drain_reports_a_pending_disposal_and_wakes_when_it_ends() {
        let (tx, rx) = channel();
        dispose(Slow(rx));
        assert!(
            !drain(Duration::from_millis(30)),
            "counted as empty while a drop was running"
        );
        let waiter = std::thread::spawn(|| drain(Duration::from_secs(30)));
        tx.send(()).unwrap();
        assert!(waiter.join().unwrap());
        assert_eq!(pending(), 0);
    }
}
