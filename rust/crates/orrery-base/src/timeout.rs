//! `setTimeout` and `setInterval`, for the timers that work outlives: a deadline that fails a session,
//! an idle limit, a look every few seconds.

use std::time::Duration;

use tokio::task::AbortHandle;

/// What `setTimeout` waits for `ms`: past what a timer holds (about 25 days) Node waits one millisecond.
pub fn timer_delay(ms: u64) -> Duration {
    Duration::from_millis(if ms > i32::MAX.unsigned_abs().into() { 1 } else { ms })
}

/// `setTimeout(run, ms)`. Dropping it is `clearTimeout`, so keep it for as long as it should count.
#[derive(Debug)]
#[must_use = "dropping a timeout clears it"]
pub struct Timeout(AbortHandle);

impl Timeout {
    pub fn new(ms: u64, run: impl FnOnce() + 'static) -> Self {
        let task = crate::async_local::spawn(async move {
            tokio::time::sleep(timer_delay(ms)).await;
            run();
        });
        Timeout(task.abort_handle())
    }
}

impl Drop for Timeout {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// `setInterval(run, ms)`. Dropping it is `clearInterval`.
#[derive(Debug)]
#[must_use = "dropping an interval clears it"]
pub struct Interval(AbortHandle);

impl Interval {
    pub fn new(ms: u64, run: impl Fn() + 'static) -> Self {
        let task = crate::async_local::spawn(async move {
            loop {
                tokio::time::sleep(timer_delay(ms.max(1))).await;
                run();
            }
        });
        Interval(task.abort_handle())
    }
}

impl Drop for Interval {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn runs_when_its_time_has_come_and_not_after_it_was_dropped() {
        tokio::task::LocalSet::new().run_until(check()).await;
    }

    async fn check() {
        let runs = Rc::new(Cell::new(0));
        let count = |runs: &Rc<Cell<i32>>| {
            let runs = runs.clone();
            move || runs.set(runs.get() + 1)
        };
        let kept = Timeout::new(10, count(&runs));
        drop(Timeout::new(5, count(&runs)));
        tokio::time::sleep(Duration::from_millis(9)).await;
        assert_eq!(runs.get(), 0);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(runs.get(), 1);
        drop(kept);
        // As in Node, a time past what a timer holds has come at once, and the longest one has not.
        let kept = [2_147_483_648, 2_147_483_647].map(|ms| Timeout::new(ms, count(&runs)));
        tokio::time::sleep(Duration::from_millis(2)).await;
        assert_eq!(runs.get(), 2);
        drop(kept);
        let runs = Rc::new(Cell::new(0));
        let kept = Interval::new(10, {
            let count = runs.clone();
            move || count.set(count.get() + 1)
        });
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert_eq!(runs.get(), 3);
        drop(kept);
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert_eq!(runs.get(), 3);
    }
}
