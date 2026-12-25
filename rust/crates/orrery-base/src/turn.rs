//! `setImmediate`.

use std::cell::RefCell;

use tokio::sync::oneshot;

use crate::spawn;

thread_local! {
    static WAITING: RefCell<Vec<oneshot::Sender<()>>> = const { RefCell::new(Vec::new()) };
}

/// Lets those who wait go on, also when the runtime ends first.
struct Drain;

impl Drop for Drain {
    fn drop(&mut self) {
        for waiting in WAITING.take() {
            // One that has gone wants no turn.
            let _ = waiting.send(());
        }
    }
}

/// `await new Promise((resolve) => setImmediate(resolve))`: everything else that is ready runs once,
/// then this goes on. Those that wait together go on in the order in which they came; after
/// `tokio::task::yield_now` the last one would be the first.
pub async fn next_turn() {
    let (resolve, turn) = oneshot::channel();
    let first = WAITING.with_borrow_mut(|waiting| {
        waiting.push(resolve);
        waiting.len() == 1
    });
    if first {
        let drain = Drain;
        spawn(async move {
            tokio::task::yield_now().await;
            drop(drain);
        });
    }
    let _ = turn.await;
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::time::Duration;

    use tokio::task::{LocalSet, spawn_local, yield_now};

    use super::*;

    #[tokio::test]
    async fn those_who_wait_together_go_on_in_the_order_in_which_they_came() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let own = log.clone();
        let work = async move {
            let tasks: Vec<_> = (0..3)
                .map(|task| {
                    let log = own.clone();
                    spawn_local(async move {
                        for round in 0..3 {
                            next_turn().await;
                            log.borrow_mut().push((round, task));
                        }
                    })
                })
                .collect();
            for task in tasks {
                task.await.unwrap();
            }
        };
        LocalSet::new().run_until(work).await;
        let rounds = (0..3).flat_map(|round| (0..3).map(move |task| (round, task)));
        assert_eq!(*log.borrow(), rounds.collect::<Vec<_>>());
    }

    #[tokio::test(start_paused = true)]
    async fn a_timer_fires_between_two_turns() {
        let work = async {
            let timer = spawn_local(tokio::time::sleep(Duration::from_millis(1)));
            tokio::time::advance(Duration::from_millis(2)).await;
            for _ in 0..200 {
                next_turn().await;
            }
            assert!(timer.is_finished());
        };
        LocalSet::new().run_until(work).await;
    }

    #[test]
    fn a_runtime_that_ends_leaves_no_turn_for_the_next_one_to_wait_on() {
        let run = |work: fn() -> tokio::task::JoinHandle<()>| {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            runtime.block_on(LocalSet::new().run_until(async move {
                let task = work();
                yield_now().await;
                drop(task);
            }));
        };
        run(|| spawn_local(next_turn()));
        assert!(WAITING.with_borrow(Vec::is_empty));
    }
}
