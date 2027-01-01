//! Child runs side by side, from `FanOut` in packages/engine/src/executors/containers.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, OrreryError, Promise, Result, caught, json};
use orrery_model::{RunStatus, StepWaiting};

use crate::model::RunState;
use crate::step::{StepContext, StepOutcome};

/// Runs up to `limit` branches at once. The first one that fails halts the rest.
pub struct FanOut {
    stop: AbortController,
    limit: usize,
    running: Rc<RefCell<IndexMap<String, Promise<()>>>>,
    first_failure: Rc<RefCell<Option<OrreryError>>>,
    halted: Rc<Cell<bool>>,
}

impl FanOut {
    pub fn new(limit: usize) -> Self {
        FanOut {
            stop: AbortController::new(),
            limit,
            running: Rc::default(),
            first_failure: Rc::default(),
            halted: Rc::default(),
        }
    }

    pub fn in_flight(&self) -> usize {
        self.running.borrow().len()
    }

    /// How many more branches may start now.
    pub fn slots(&self) -> usize {
        if self.halted.get() {
            0
        } else {
            self.limit.saturating_sub(self.in_flight())
        }
    }

    pub fn stopped(&self) -> bool {
        self.halted.get()
    }

    pub fn is_running(&self, key: &str) -> bool {
        self.running.borrow().contains_key(key)
    }

    pub fn keys(&self) -> Vec<String> {
        self.running.borrow().keys().cloned().collect()
    }

    /// Start no more branches and cancel those that run.
    pub fn halt(&self, reason: &str) {
        halt(&self.halted, &self.stop, reason);
    }

    pub fn launch(
        &self,
        key: impl Into<String>,
        body: impl FnOnce(AbortSignal) -> LocalBoxFuture<'static, Result<()>> + 'static,
    ) {
        let key = key.into();
        let (promise, done) = Promise::with_resolver();
        self.running.borrow_mut().insert(key.clone(), promise);
        let (stop, halted) = (self.stop.clone(), self.halted.clone());
        let (running, first_failure) = (self.running.clone(), self.first_failure.clone());
        let work = body(stop.signal());
        orrery_base::spawn(async move {
            if let Err(error) = caught(work).await {
                first_failure.borrow_mut().get_or_insert(error);
                halt(&halted, &stop, "a branch threw");
            }
            running.borrow_mut().shift_remove(&key);
            done.resolve(());
        });
    }

    /// Wait until a branch settles, or `wake` does. Returns at once when nothing runs.
    pub async fn settled(&self, wake: Option<Promise<()>>) {
        let waits: Vec<_> = self.running.borrow().values().cloned().chain(wake).collect();
        if waits.is_empty() {
            return;
        }
        let mut waits = waits;
        std::future::poll_fn(|cx| {
            for wait in &mut waits {
                if std::pin::Pin::new(wait).poll(cx).is_ready() {
                    return std::task::Poll::Ready(());
                }
            }
            std::task::Poll::Pending
        })
        .await;
    }

    pub fn check(&self) -> Result<()> {
        self.first_failure.borrow().clone().map_or(Ok(()), Err)
    }
}

fn halt(halted: &Cell<bool>, stop: &AbortController, reason: &str) {
    halted.set(true);
    stop.abort(reason);
}

/// `pausedByChildren`: when any child run parked at a human gate, the parent step parks too. It
/// records the children it is waiting on and returns a paused outcome. On resume the node is
/// re-attempted and `run_child` re-attaches to the same children (finished ones return immediately,
/// parked ones resume).
pub async fn paused_by_children(ctx: &dyn StepContext, states: &[RunState]) -> Result<Option<StepOutcome>> {
    let paused = states.iter().filter(|state| state.run.status == RunStatus::Paused);
    let ids: Vec<&str> = paused.map(|state| state.run.id.as_str()).collect();
    if ids.is_empty() {
        return Ok(None);
    }
    let mut waiting = StepWaiting::new(ctx.step_id().to_owned(), "child-run".to_owned());
    waiting.detail = Some(ids.join(","));
    ctx.emit(waiting.into()).await?;
    let reason = format!("{} child run(s) paused: {}", ids.len(), ids.join(", "));
    Ok(Some(
        StepOutcome::paused(reason).with_details(json!({ "childRunIds": ids })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn limits_branches_and_halts_on_the_first_failure() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let fan = FanOut::new(2);
                fan.launch("a", |signal| {
                    Box::pin(async move {
                        signal.wait().await;
                        Err(OrreryError::plain("second"))
                    })
                });
                fan.launch("b", |_| Box::pin(async { Err(OrreryError::plain("first")) }));
                assert_eq!((fan.in_flight(), fan.slots()), (2, 0));
                fan.settled(None).await;
                assert!(fan.stopped());
                while fan.in_flight() > 0 {
                    fan.settled(None).await;
                }
                assert_eq!(fan.check().unwrap_err().message(), "first");
                assert_eq!(fan.slots(), 0);
            })
            .await;
    }

    /// Its step would wait for it without end.
    #[tokio::test]
    async fn a_bug_in_a_branch_is_a_failure_of_it() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let fan = FanOut::new(1);
                fan.launch("a", |_| Box::pin(async { panic!("no such field") }));
                fan.settled(None).await;
                assert_eq!((fan.in_flight(), fan.stopped()), (0, true));
                assert_eq!(fan.check().unwrap_err().message(), "a bug in Orrery: no such field");
            })
            .await;
    }
}
