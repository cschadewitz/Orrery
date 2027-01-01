//! `setTimeout` for work whose owner may stop it, on Tokio's clock.

use std::time::Duration;

use tokio::task::AbortHandle;
use tokio::time::Instant;

/// A one-shot timer. Dropping it is `clearTimeout`.
pub(crate) struct Timer(AbortHandle);

impl Drop for Timer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run `run` after `ms`, unless the timer is dropped first. It does not keep the process alive.
/// As in Node, no wait is shorter than a millisecond.
#[must_use = "dropping the timer stops it"]
pub(crate) fn set_timeout(run: impl FnOnce() + 'static, ms: f64) -> Timer {
    let wait = Duration::from_secs_f64(ms.max(1.0) / 1000.0);
    let task = orrery_base::spawn(async move {
        tokio::time::sleep(wait).await;
        run();
    });
    Timer(task.abort_handle())
}

/// `performance.now()`: a monotonic time in milliseconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Monotonic(Instant);

impl Monotonic {
    pub fn start() -> Self {
        Monotonic(Instant::now())
    }

    pub fn now(&self) -> f64 {
        self.0.elapsed().as_nanos() as f64 / 1e6
    }
}
