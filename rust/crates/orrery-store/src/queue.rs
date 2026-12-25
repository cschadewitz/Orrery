//! One at a time per key, in the order they came: the `chains` map of promises.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use tokio::sync::Mutex;

#[derive(Default)]
pub(crate) struct Queues {
    waiting: RefCell<HashMap<String, Rc<Mutex<()>>>>,
}

impl Queues {
    /// Run `work` once everything queued under `key` before it has ended, well or badly.
    pub async fn run<T>(&self, key: &str, work: impl Future<Output = T>) -> T {
        // A Tokio mutex is fair: it goes to whoever has waited longest.
        let queue = self.waiting.borrow_mut().entry(key.to_owned()).or_default().clone();
        let result = {
            let _turn = queue.lock().await;
            work.await
        };
        let mut waiting = self.waiting.borrow_mut();
        // The map's and this one: nobody else waits, so nobody needs the entry.
        if Rc::strong_count(&queue) == 2 {
            waiting.remove(key);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn runs_each_keys_work_in_order_and_other_keys_beside_it() {
        let queues = Queues::default();
        let log = RefCell::new(Vec::new());
        let gate = tokio::sync::Notify::new();
        let step = |name: &'static str, wait: bool| {
            let (log, gate) = (&log, &gate);
            async move {
                log.borrow_mut().push(format!("{name} starts"));
                if wait {
                    gate.notified().await;
                }
                log.borrow_mut().push(format!("{name} ends"));
            }
        };
        let opened = Cell::new(false);
        futures_util::join!(
            queues.run("a", step("a1", true)),
            queues.run("a", step("a2", false)),
            queues.run("b", async {
                step("b1", false).await;
                opened.set(true);
                gate.notify_one();
            }),
        );
        assert!(opened.get());
        assert_eq!(
            *log.borrow(),
            ["a1 starts", "b1 starts", "b1 ends", "a1 ends", "a2 starts", "a2 ends"]
        );
        assert!(queues.waiting.borrow().is_empty());
    }
}
