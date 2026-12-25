//! What keeps a Node program running once its own work is done: programs it started, file calls and
//! requests. Tokio drops all of that when the program's last future returns.

use std::cell::Cell;
use std::marker::PhantomData;
use std::time::Duration;

use tokio::time::{sleep, timeout};

thread_local! {
    static OPEN: Cell<usize> = const { Cell::new(0) };
    /// How often something began or ended.
    static CHANGES: Cell<u64> = const { Cell::new(0) };
}

/// Longer than what follows on an end takes to begin the next call, and than a lock's next try.
const QUIET: Duration = Duration::from_millis(25);

/// Something that a Node program would not exit before, for as long as this lives. What Node is told
/// to `unref` does not count.
#[must_use]
pub struct InFlight(PhantomData<*const ()>);

impl InFlight {
    #[expect(clippy::new_without_default, reason = "beginning something is no default value")]
    pub fn new() -> Self {
        OPEN.set(OPEN.get() + 1);
        CHANGES.set(CHANGES.get() + 1);
        InFlight(PhantomData)
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        OPEN.set(OPEN.get() - 1);
        CHANGES.set(CHANGES.get() + 1);
    }
}

/// Let what this thread has in flight go on until nothing is, but no longer than `limit`. Whether it
/// all ended.
pub async fn settled_within(limit: Duration) -> bool {
    let quiet = async {
        loop {
            let before = CHANGES.get();
            sleep(QUIET).await;
            if OPEN.get() == 0 && CHANGES.get() == before {
                return;
            }
        }
    };
    timeout(limit, quiet).await.is_ok()
}

#[cfg(test)]
mod tests {
    use tokio::task::LocalSet;
    use tokio::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(2);

    #[tokio::test(start_paused = true)]
    async fn waits_for_what_is_open_and_for_what_that_begins() {
        LocalSet::new()
            .run_until(async {
                let start = Instant::now();
                assert!(settled_within(LIMIT).await);
                assert!(start.elapsed() < Duration::from_millis(30));

                crate::spawn(async {
                    for _ in 0..3 {
                        let step = InFlight::new();
                        sleep(Duration::from_millis(300)).await;
                        drop(step);
                        sleep(Duration::from_millis(10)).await;
                    }
                });
                tokio::task::yield_now().await;
                let start = Instant::now();
                assert!(settled_within(LIMIT).await);
                assert!((910..1_000).contains(&start.elapsed().as_millis()));
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_at_the_limit() {
        let _open = InFlight::new();
        let start = Instant::now();
        assert!(!settled_within(LIMIT).await);
        assert_eq!(start.elapsed(), LIMIT);
    }
}
