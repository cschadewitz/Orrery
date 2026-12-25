//! `setTimeout`, for the timers that work outlives: a deadline that fails a session, an idle limit.

use std::time::Duration;

use tokio::task::AbortHandle;

/// `setTimeout(run, ms)`. Dropping it is `clearTimeout`, so keep it for as long as it should count.
#[derive(Debug)]
#[must_use = "dropping a timeout clears it"]
pub struct Timeout(AbortHandle);

impl Timeout {
    pub fn new(ms: u64, run: impl FnOnce() + 'static) -> Self {
        let task = crate::async_local::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn runs_once_when_its_time_has_come_and_not_after_it_was_dropped() {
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
    }
}
