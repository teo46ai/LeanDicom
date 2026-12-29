//! What may take longer than a frame is computed beside the interface. A lane is one thread with
//! its orders in a row; an order that is no longer wanted ends early and its result is dropped.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use lean_volumetry::Cancel;

type Task<T> = Box<dyn FnOnce(Cancel<'_>) -> Option<T> + Send>;

pub struct Lane<T: Send + 'static> {
    orders: Option<Sender<(u64, Task<T>)>>,
    results: Receiver<(u64, Option<T>)>,
    /// Orders up to this number are called off.
    cut: Arc<AtomicU64>,
    sent: u64,
    done: u64,
    thread: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Lane<T> {
    pub fn new(name: &str, wake: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let (orders, inbox) = channel::<(u64, Task<T>)>();
        let (out, results) = channel();
        let cut = Arc::new(AtomicU64::new(0));
        let seen = cut.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                while let Ok((ticket, task)) = inbox.recv() {
                    let old = || seen.load(Ordering::Acquire) >= ticket;
                    let result = if old() { None } else { task(&old) };
                    let result = result.filter(|_| !old());
                    if out.send((ticket, result)).is_err() {
                        break;
                    }
                    wake();
                }
            })?;
        Ok(Self {
            orders: Some(orders),
            results,
            cut,
            sent: 0,
            done: 0,
            thread: Some(thread),
        })
    }

    /// One more order; those before it stay.
    pub fn queue(&mut self, task: impl FnOnce(Cancel<'_>) -> Option<T> + Send + 'static) {
        self.sent += 1;
        if let Some(o) = &self.orders {
            let _ = o.send((self.sent, Box::new(task)));
        }
    }

    /// Only this order counts from now on.
    pub fn order(&mut self, task: impl FnOnce(Cancel<'_>) -> Option<T> + Send + 'static) {
        self.cancel();
        self.queue(task);
    }

    pub fn cancel(&mut self) {
        self.cut.store(self.sent, Ordering::Release);
    }

    /// The next result that is still wanted.
    pub fn take(&mut self) -> Option<T> {
        while let Ok((ticket, result)) = self.results.try_recv() {
            self.done = ticket;
            if ticket > self.cut.load(Ordering::Acquire)
                && let Some(r) = result
            {
                return Some(r);
            }
        }
        None
    }

    /// Something wanted is still being computed.
    pub fn busy(&self) -> bool {
        self.done.max(self.cut.load(Ordering::Acquire)) < self.sent
    }

    /// Orders that have not come back yet, wanted or not.
    pub fn waiting(&self) -> u64 {
        self.sent - self.done
    }
}

impl<T: Send + 'static> Drop for Lane<T> {
    fn drop(&mut self) {
        self.cut.store(u64::MAX, Ordering::Release);
        self.orders = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn until<T: Send>(l: &mut Lane<T>) -> Vec<T> {
        let start = Instant::now();
        let mut out = Vec::new();
        while l.waiting() > 0 && start.elapsed() < Duration::from_secs(10) {
            out.extend(l.take());
            std::thread::sleep(Duration::from_millis(1));
        }
        out
    }

    #[test]
    fn queued_orders_all_come_back_in_their_order_and_a_new_one_calls_the_old_off() {
        let mut l: Lane<u32> = Lane::new("test", || {}).unwrap();
        for i in 0..20 {
            l.queue(move |_| Some(i));
        }
        assert!(l.busy());
        assert_eq!(until(&mut l), (0..20).collect::<Vec<_>>());
        assert!(!l.busy());
        // The first one runs until it is called off.
        l.queue(|old| {
            while !old() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Some(100)
        });
        l.queue(|_| Some(101));
        l.order(|_| Some(102));
        assert_eq!(until(&mut l), [102]);
        l.queue(|old| {
            while !old() {
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        });
        l.cancel();
        assert!(!l.busy());
        assert_eq!(until(&mut l), []);
        // Dropping a lane ends what still runs.
        l.queue(|old| {
            while !old() {
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        });
    }
}
