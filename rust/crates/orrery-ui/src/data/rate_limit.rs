//! The per-principal limit on `ui.data.query` (#1968): a token bucket, 60 calls a minute by
//! default (`UI_DATA_LIMITS.calls_per_minute`). The daemon has no general request limiter, and a
//! view is the one place a stored document decides how many reads a refresh costs, so the bucket
//! lives here.
//!
//! A bucket starts full, so a person opening a view is never refused, and refills evenly, so a
//! refresh storm settles at one call a second. It is keyed by principal: every credential of one
//! person shares a bucket, and one person's storm never spends another's.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, system_clock};
use orrery_protocol::agent_ui_limits::UI_DATA_LIMITS;

struct Bucket {
    tokens: f64,
    at: i64,
}

/// Buckets kept before the full ones (principals who have not called in a minute) are dropped.
const SWEEP_AT: usize = 1024;

#[derive(Default)]
pub struct UiDataRateLimitOptions {
    /// Calls a principal may make in a minute, and the most it may make at once.
    pub calls_per_minute: Option<i64>,
    /// The system's clock by default.
    pub now: Option<Rc<dyn Clock>>,
}

/// A refusal: how many milliseconds until the principal has a call again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiDataRetry {
    pub retry_after_ms: i64,
}

pub struct UiDataRateLimiter {
    capacity: f64,
    now: Rc<dyn Clock>,
    buckets: RefCell<IndexMap<String, Bucket>>,
}

impl Default for UiDataRateLimiter {
    fn default() -> Self {
        Self::new(UiDataRateLimitOptions::default())
    }
}

impl UiDataRateLimiter {
    pub fn new(options: UiDataRateLimitOptions) -> Self {
        let calls = options.calls_per_minute.unwrap_or(UI_DATA_LIMITS.calls_per_minute);
        UiDataRateLimiter {
            capacity: calls.max(1) as f64,
            now: options.now.unwrap_or_else(system_clock),
            buckets: RefCell::default(),
        }
    }

    /// Milliseconds one token takes to come back.
    fn interval(&self) -> f64 {
        60_000.0 / self.capacity
    }

    /// Spend one call of `principal_id`'s. `None` when it had one; otherwise how many milliseconds
    /// until it will, and nothing is spent.
    pub fn take(&self, principal_id: &str) -> Option<UiDataRetry> {
        let now = self.now.now();
        let mut buckets = self.buckets.borrow_mut();
        if buckets.len() >= SWEEP_AT && !buckets.contains_key(principal_id) {
            // Forget every bucket that would be full by now: forgetting it changes no answer.
            buckets.retain(|_, bucket| self.refilled(bucket, now) < self.capacity);
        }
        let bucket = buckets.entry(principal_id.to_owned()).or_insert(Bucket {
            tokens: self.capacity,
            at: now,
        });
        bucket.tokens = self.capacity.min(self.refilled(bucket, now));
        bucket.at = now;
        if bucket.tokens < 1.0 {
            let wait = ((1.0 - bucket.tokens) * self.interval()).ceil() as i64;
            return Some(UiDataRetry {
                retry_after_ms: wait.max(1),
            });
        }
        bucket.tokens -= 1.0;
        None
    }

    /// The tokens `bucket` has by `now`, past the most it may hold too. A clock that stepped back
    /// refills nothing, and never takes tokens away.
    fn refilled(&self, bucket: &Bucket, now: i64) -> f64 {
        bucket.tokens + now.saturating_sub(bucket.at).max(0) as f64 / self.interval()
    }
}
