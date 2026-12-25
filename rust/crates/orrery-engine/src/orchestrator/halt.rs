//! Leaving runs where they stand (#2597): all of them when the process is about to end, or one tree when the
//! authority it runs under ended with a question open.

use std::rc::Rc;

use orrery_base::{ErrorCode, InFlight, OrreryError, Resolver, Result, Subscription, json};
use orrery_model::RunState;
use orrery_run::live_input::LiveExecution;
use orrery_run::run_context::RunContext;

use super::{Orchestrator, given};

/// A run that is driven here, for whoever waits for it.
pub(super) struct Awaited {
    pub waiting: Resolver<Result<RunState>>,
    /// Counted until the run is no longer driven.
    pub _activity: Option<Subscription>,
    /// The process goes on for it a little when it ends, and not for a run that halted.
    pub _in_flight: InFlight,
}

impl Orchestrator {
    /// `halt`: stop driving every run where it stands, as the process is about to end. From here on no
    /// interpreter writes to its run's log or starts a step, so a turn that ends only because the
    /// process is closing is never recorded as finished work. The logs then read as after a kill, and
    /// the runs are recovered the same way. Whoever waits for a run is refused, so none of them holds
    /// the shutdown up. For good: an orchestrator that halted drives nothing again.
    pub(super) fn stop_driving(&self) {
        let message = "the daemon is stopping; the run stays as it is and can be resumed";
        let halted = OrreryError::new(ErrorCode::RunState, message);
        if self.halted.set(halted.clone()).is_err() {
            return;
        }
        for rc in self.live.borrow().values() {
            rc.halted.set(true);
        }
        let awaited = self.awaited.take();
        for (_, run) in awaited {
            run.waiting.resolve(Err(halted.clone()));
        }
    }

    /// Fails once `halt` was called.
    pub(super) fn assert_not_halted(&self) -> Result<()> {
        self.halted.get().map_or(Ok(()), |halted| Err(halted.clone()))
    }

    /// Stop driving `rc`'s whole run tree without writing: the authority it runs under ended while an
    /// agent's question was open. Told "cancelled", the agent would end its turn, and the step would
    /// count as finished with its question never answered.
    fn interrupt_tree(&self, rc: &RunContext) -> OrreryError {
        if let Some(halted) = self.halted.get() {
            return halted.clone();
        }
        let message =
            "execution authority expired while a question was open; resume explicitly with current launch authority";
        let error = OrreryError::new(ErrorCode::RunState, message)
            .with_details(json!({ "runId": rc.id, "executionResumeRequired": true }));
        let top = self.top_of(rc);
        let live: Vec<Rc<RunContext>> = self.live.borrow().values().cloned().collect();
        let tree: Vec<_> = live.into_iter().filter(|other| self.top_of(other) == top).collect();
        // Every one before the first abort, so no parent reads a child's stop as its own to record.
        for other in &tree {
            other.mark_interrupted(&error);
        }
        for other in &tree {
            other.interrupt(&error);
        }
        error
    }

    /// The topmost run above `rc`, as far up as they are driven here.
    fn top_of(&self, rc: &RunContext) -> String {
        let parent = |rc: &RunContext| given(&rc.state.borrow().run.parent_run_id).map(str::to_owned);
        let live = self.live.borrow();
        let (mut id, mut above) = (rc.id.clone(), parent(rc));
        while let Some(up) = above {
            above = live.get(&up).and_then(|rc| parent(rc));
            id = up;
        }
        id
    }

    /// Wait for the answer to an ask that an agent's turn holds open. When the run's authority ends
    /// meanwhile, or had ended before, the run stops here instead of the agent hearing "cancelled".
    pub(super) async fn held_ask<T>(
        self: &Rc<Self>,
        rc: &Rc<RunContext>,
        live: Option<Rc<dyn LiveExecution>>,
        ask: impl AsyncFnOnce() -> Result<T>,
    ) -> Result<T> {
        // A run never attached under a verified authority keeps the conservative cancellation.
        let Some(live) = live.filter(|live| live.execution_verified(&rc.id)) else {
            return ask().await;
        };
        let authority = live.execution_signal(&rc.id);
        if authority.aborted() {
            return Err(self.interrupt_tree(rc));
        }
        let lost = {
            let (own, rc) = (self.clone(), rc.clone());
            authority.on_abort(move |_| drop(own.interrupt_tree(&rc)))
        };
        let answer = ask().await?;
        if rc.halted.get() {
            return std::future::pending().await;
        }
        drop(lost);
        rc.interrupted().map_or(Ok(answer), Err)
    }
}
