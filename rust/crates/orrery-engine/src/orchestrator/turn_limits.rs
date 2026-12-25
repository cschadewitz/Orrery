//! What the orchestrator does for a run's turn limit (#2443): how much of it is used, what a step has of
//! it, and the end of a tree that was stopped at it.

use std::rc::Rc;

use orrery_base::{LocalBoxFuture, Result, describe_error, json};
use orrery_model::StepRun;
use orrery_run::human_input::HumanInputPort;
use orrery_run::run_context::RunContext;

use super::Orchestrator;
use crate::turn_limit::{StepTurns, TurnLimitState, TurnTaker, turn_limit_state};

impl Orchestrator {
    /// `turnLimitState`: how much of its turn limit a run's tree has used; `None` for a run without one.
    pub async fn turn_limit_state(&self, run_id: &str) -> Result<Option<TurnLimitState>> {
        let execution = &*self.stores.execution;
        let inputs = execution.get_inputs(run_id).await?;
        match inputs.and_then(|inputs| inputs.turn_limit) {
            Some(limit) => turn_limit_state(execution, &limit).await.map(Some),
            None => Ok(None),
        }
    }

    /// This attempt's view of its run's turn limit (#2443), when the run has one.
    pub(super) fn step_turns(
        &self,
        rc: &Rc<RunContext>,
        step: &StepRun,
        human_input: &Rc<dyn HumanInputPort>,
    ) -> Option<Rc<StepTurns>> {
        let limit = rc.turn_limit()?;
        let (engine, tree) = (self.own(), limit.tree_run_id.clone());
        let stop_tree = move |reason: String| -> LocalBoxFuture<'static, ()> {
            let (engine, tree) = (engine.clone(), tree.clone());
            Box::pin(async move { engine.stop_tree(&tree, &reason).await })
        };
        let taker = TurnTaker {
            run: rc.clone(),
            step_run_id: step.id.clone(),
            node_id: step.node_id.clone(),
            attempt: step.attempt,
            clock: self.clock.clone(),
            human_input: human_input.clone(),
        };
        let store = self.stores.execution.clone();
        Some(Rc::new(StepTurns::new(store, limit, taker, Box::new(stop_tree))))
    }

    /// End every run of a tree this process drives, and the parked children below them.
    pub(super) async fn stop_tree(&self, tree_run_id: &str, reason: &str) {
        let live: Vec<_> = self.live.borrow().values().cloned().collect();
        for rc in live {
            if rc.turn_limit().is_none_or(|limit| limit.tree_run_id != tree_run_id) {
                continue;
            }
            // A child another process drives reads the recorded stop before its next step or turn.
            if let Err(error) = self.cancelling(&rc.id, Some(reason.to_owned()), None, None).await {
                let line = json!({ "error": describe_error(&error) });
                rc.logger().warn("could not end a run stopped at its turn limit", line);
            }
        }
    }
}
