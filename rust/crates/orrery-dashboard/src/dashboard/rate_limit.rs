//! The dashboard's read limit (#2005): a token bucket for each caller, in memory.
//!
//! A caller is a credential or a browser session. Each holds up to
//! `DASHBOARD_READS_PER_MINUTE` reads and earns them back evenly over a minute, so a page that
//! polls steadily is never refused and one that loops is, without a timer and without a count of
//! what anyone read. Callers do not share a bucket: one that spends its own leaves every other as
//! it was.
//!
//! The buckets are not written anywhere. A restart gives every caller a full one, which is the
//! safe direction for a limit whose job is to bound load on this process.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::wire::dashboard::{DASHBOARD_RATE_WINDOW_MS, DASHBOARD_READS_PER_MINUTE};

/// Callers whose bucket is kept. Past it, a bucket that has refilled goes first, then the oldest.
const KEPT: usize = 1024;

/// A caller's credit in milliseconds of the window: a read costs `cost_ms`, and time earns it back.
#[derive(Clone, Copy)]
struct Bucket {
    credit_ms: f64,
    at: f64,
}

pub struct ReadLimiter {
    buckets: RefCell<IndexMap<String, Bucket>>,
    cost_ms: f64,
    window_ms: f64,
    /// A monotonic clock in milliseconds.
    monotonic_ms: Rc<dyn Fn() -> f64>,
}

impl ReadLimiter {
    pub fn new(monotonic_ms: Rc<dyn Fn() -> f64>) -> Self {
        Self::with(monotonic_ms, DASHBOARD_READS_PER_MINUTE, DASHBOARD_RATE_WINDOW_MS)
    }

    pub fn with(monotonic_ms: Rc<dyn Fn() -> f64>, capacity: i64, window_ms: i64) -> Self {
        let window_ms = window_ms as f64;
        ReadLimiter {
            buckets: RefCell::default(),
            cost_ms: window_ms / capacity as f64,
            window_ms,
            monotonic_ms,
        }
    }

    /// Spend one read of `key`'s. `None` when it had one; otherwise the milliseconds until it next
    /// will, and nothing is spent.
    pub fn take(&self, key: &str) -> Option<i64> {
        let now = (self.monotonic_ms)();
        let mut buckets = self.buckets.borrow_mut();
        let credit_ms = match buckets.get(key) {
            Some(held) => self.window_ms.min(held.credit_ms + (now - held.at).max(0.0)),
            None => self.window_ms,
        };
        if credit_ms < self.cost_ms {
            buckets.insert(key.to_owned(), Bucket { credit_ms, at: now });
            return Some((self.cost_ms - credit_ms).ceil() as i64);
        }
        // Re-inserted, so the map's order is the order callers last read in.
        buckets.shift_remove(key);
        buckets.insert(
            key.to_owned(),
            Bucket {
                credit_ms: credit_ms - self.cost_ms,
                at: now,
            },
        );
        if buckets.len() > KEPT {
            // A caller that has rested a whole window has a full bucket again: forgetting it
            // changes nothing.
            buckets.retain(|_, bucket| now - bucket.at < self.window_ms);
            let excess = buckets.len().saturating_sub(KEPT);
            buckets.drain(..excess);
        }
        None
    }

    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.buckets.borrow().len()
    }
}
