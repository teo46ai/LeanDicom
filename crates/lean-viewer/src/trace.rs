//! In-memory stage trace: a single monotonic clock and bounded capacity; nothing is written to a
//! file during a run.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

const CAPACITY: usize = 200_000;

type Marks = (Vec<(u64, &'static str, u64, u64)>, u64);

struct Inner {
    start: Instant,
    /// `(µs, stage, identity, value)` and the number dropped once the capacity is full.
    marks: Mutex<Marks>,
}

/// When off (`default`), the cost of placing a mark is one `Option` check.
#[derive(Clone, Default)]
pub struct Trace(Option<Arc<Inner>>);

impl Trace {
    pub fn on(start: Instant) -> Self {
        Self(Some(Arc::new(Inner {
            start,
            marks: Mutex::new((Vec::with_capacity(CAPACITY), 0)),
        })))
    }

    pub fn mark(&self, kind: &'static str, id: u64, value: u64) {
        if let Some(t) = &self.0 {
            let us = t.start.elapsed().as_micros() as u64;
            let mut g = t.marks.lock().unwrap_or_else(PoisonError::into_inner);
            if g.0.len() < CAPACITY {
                g.0.push((us, kind, id, value));
            } else {
                g.1 += 1;
            }
        }
    }

    pub fn csv(&self) -> String {
        let mut out = String::from("us,kind,id,value\n");
        if let Some(t) = &self.0 {
            let g = t.marks.lock().unwrap_or_else(PoisonError::into_inner);
            for (us, kind, id, value) in &g.0 {
                let _ = writeln!(out, "{us},{kind},{id},{value}");
            }
            if g.1 > 0 {
                let _ = writeln!(out, "0,dropped,{},0", g.1);
            }
        }
        out
    }
}
