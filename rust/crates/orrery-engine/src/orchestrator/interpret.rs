//! Walking a run's graph: one step after another, until the run ends or parks.

use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, OrreryError, Result, caught, describe_error, json, next_turn};
use orrery_core::events::is_terminal;
use orrery_core::expr::{EvalOptions, JsValue, evaluate_condition};
use orrery_core::ids::IdPrefix;
use orrery_core::workflow::outgoing;
use orrery_js::json::to_value;
use orrery_model::recovery::may_have_acted;
use orrery_model::workflow::retry_budget;
use orrery_model::{
    Edge, ErrorInfo, NodeDef, PeerCloseReason, RunCancelled, RunCompleted, RunFailed, RunPaused, RunResumed,
    RunStarted, RunStatus, StepCancelled, StepCompleted, StepFailed, StepFailedEffect, StepResult, StepRun,
    StepScheduled, StepScheduledViaEdge, StepStarted, StepStatus,
};
use orrery_run::human_input::is_human_input_pending;
use orrery_run::run_context::RunContext;
use orrery_run::step::{StepEffect, StepError, StepOutcome};

use super::Orchestrator;
use super::cancel::open_steps_cancelled;
use super::recovery::parked_children;
use crate::turn_limit::turn_limit_stopped;

fn cancelled(message: String) -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, message)
}

/// Fails once the run is told to stop.
pub(super) fn assert_running(rc: &RunContext) -> Result<()> {
    match rc.abort.signal().reason() {
        Some(reason) => Err(cancelled(reason.to_js_string())),
        None => Ok(()),
    }
}

fn error_info(error: StepError) -> ErrorInfo {
    ErrorInfo {
        code: error.code.as_str().to_owned(),
        message: error.message,
        details: error.details.map(|details| details.into_iter().collect()),
    }
}

/// `describeError(error)`, as a step's failure.
fn step_error(error: &OrreryError) -> StepError {
    let described = describe_error(error);
    StepError {
        code: described.code,
        message: described.message,
        details: described.details,
    }
}

/// How a run that reached a result with an outcome ends.
fn completed(result: &StepResult) -> Option<RunCompleted> {
    Some(RunCompleted {
        outcome: result.outcome?,
        message: result.message.clone().filter(|message| !message.is_empty()),
    })
}

/// Whether trying a failed step again could end otherwise.
fn worth_retrying(error: &OrreryError) -> bool {
    !matches!(
        error.code(),
        ErrorCode::WorkflowInvalid
            | ErrorCode::NotSupported
            | ErrorCode::AgentModelNotFound
            // A cap (#1138) meets the same cap again, after spending again.
            | ErrorCode::AgentCapReached
            // A delegated step the remote refuses for good (#883): a retry meets the same refusal.
            | ErrorCode::DelegationRefused
    )
}

impl Orchestrator {
    /// Drive a run whose lease this process holds until it ends, parks or is stopped.
    pub(super) async fn execute(&self, rc: &Rc<RunContext>) -> Result<()> {
        // A run resumed after a crash may have left stale work item documents behind; the log is the
        // truth, so recompute them before doing anything else (no-op for runs without work items).
        rc.sync_work_items().await?;
        // On the heap, as every large future between a run's task and its steps: each function that polls one held by
        // value has it on its stack, in a debug build several times.
        let walked = match caught(Box::pin(self.walk(rc))).await {
            Ok(()) => Ok(()),
            Err(error) => self.end_with(rc, &error).await,
        };
        self.close_peer_steps(rc).await;
        self.close_run_sessions(&rc.id).await;
        let run = rc.state.borrow().run.clone();
        if run.work_item_id.as_ref().is_some_and(|id| !id.is_empty()) && is_terminal(&rc.state.borrow()) {
            rc.with_ownership(async || {
                self.plan.on_run_finished(&run).await;
                Ok(())
            })
            .await?;
        }
        let state = rc.state.borrow().clone();
        let carries_request = state.run.request_id.as_ref().is_some_and(|id| !id.is_empty());
        if let Some(finished) = self
            .request_run_finished
            .get()
            .filter(|_| carries_request && is_terminal(&state))
            // Under the run's lease, as the work item above: a process that lost the run leaves its
            // Request to the one that owns it now.
            && let Err(error) = rc.owned_write(async || finished(state).await).await
        {
            rc.logger().warn(
                "the run's request could not be settled",
                json!({ "error": describe_error(&error) }),
            );
        }
        walked
    }

    /// Where to (re)start: a node and which attempt of it, or `None` when the run ended here.
    async fn entry(&self, rc: &RunContext) -> Result<Option<(String, i64)>> {
        let last = {
            let state = rc.state.borrow();
            state.step_order.last().and_then(|id| state.steps.get(id)).cloned()
        };
        let Some(last) = last else {
            return Ok(Some((rc.definition.start.clone(), 1)));
        };
        if last.status != StepStatus::Completed {
            // Re-attempt the interrupted step. Container steps re-attach to the child runs this
            // attempt already spawned (see `run_child`) rather than spawning them again.
            if last.status != StepStatus::Failed {
                rc.emit(StepCancelled { step_run_id: last.id }).await?;
            }
            return Ok(Some((last.node_id, last.attempt + 1)));
        }
        let result = last.result.unwrap_or_default();
        if let Some(ended) = completed(&result) {
            rc.emit(ended).await?;
            return Ok(None);
        }
        let Some(next) = self.route(rc, &last.node_id, &result).await? else {
            let message = format!("resume: no route from completed step {}", last.node_id);
            return Err(OrreryError::new(ErrorCode::RunState, message));
        };
        Ok(Some((next.to, 1)))
    }

    async fn walk(&self, rc: &Rc<RunContext>) -> Result<()> {
        let log = rc.logger();
        let definition = rc.definition.clone();
        let status = rc.state.borrow().run.status;
        match status {
            RunStatus::Created => {
                rc.emit(RunStarted {}).await?;
            }
            RunStatus::Paused => {
                rc.emit(RunResumed {}).await?;
            }
            _ => {}
        }
        let Some((mut node_id, mut attempt)) = self.entry(rc).await? else {
            return Ok(());
        };
        let mut via_edge: Option<Edge> = None;
        loop {
            // Let everything else run once per step: purely in-memory workflows would otherwise
            // starve timers and I/O (including `cancel` calls and event subscribers). Branches that run
            // side by side take their steps in the order in which they were launched.
            next_turn().await;
            assert_running(rc)?;
            // A tree stopped at its turn limit (#2443), perhaps by a child another process drives, goes no
            // further.
            if let Some(limit) = rc.turn_limit()
                && turn_limit_stopped(&*self.stores.execution, &limit).await?
            {
                return Err(cancelled("stopped at its limit of agent turns".to_owned()));
            }
            let Some(node) = definition.nodes.get(&node_id) else {
                let message = format!("node '{node_id}' not found in {}", definition.id);
                return Err(OrreryError::new(ErrorCode::WorkflowInvalid, message));
            };
            let node = Rc::new(node.clone());
            let reserved = match self.revision_runtime.get() {
                Some(revisions) => revisions.reserve_step(rc, &node_id).await?,
                None => None,
            };
            let step_run_id = reserved.unwrap_or_else(|| self.new_id(IdPrefix::StepRun));
            let node_type = node.r#type().to_owned();
            let line = json!({ "node": node_id, "type": node_type, "attempt": attempt });
            let mut scheduled = StepScheduled::new(step_run_id.clone(), node_id.clone(), node_type, attempt);
            scheduled.via_edge = via_edge.as_ref().map(|edge| StepScheduledViaEdge {
                from: edge.from.clone(),
                label: edge.label.clone().filter(|label| !label.is_empty()),
            });
            rc.emit(scheduled).await?;
            log.info("step", line);
            let outcome = Box::pin(self.execute_step(rc, &step_run_id, node.clone())).await?;
            assert_running(rc)?;
            let result = match outcome {
                StepOutcome::Paused { reason, .. } => {
                    log.info("run paused", json!({ "node": node_id, "reason": reason }));
                    rc.emit(RunPaused { reason: Some(reason) }).await?;
                    // A child answered while its siblings still worked was resumed on its own, because this
                    // run was not parked yet, and may have ended before the line above (#2599). Nobody else
                    // goes on from there, so this interpreter does. One that ends later finds this run
                    // parked, and `resume` walks up to it.
                    let parked = parked_children(&rc.state.borrow());
                    if rc.abort.signal().aborted() || !self.has_ended(parked).await? {
                        return Ok(());
                    }
                    rc.emit(RunResumed {}).await?;
                    rc.emit(StepCancelled { step_run_id }).await?;
                    attempt += 1;
                    continue;
                }
                StepOutcome::Failed {
                    error,
                    retryable,
                    effect,
                } => {
                    // A retry budget repeats an attempt only when the log durably shows it never acted
                    // outside Orrery: no agent turn was sent, and a node that leaves no such evidence
                    // said so itself. One that may have acted fails the run instead, for an operator's
                    // review (#357).
                    let without_effect = effect == Some(StepEffect::None);
                    let (acted, dispatched) = {
                        let state = rc.state.borrow();
                        let step = &state.steps[&step_run_id];
                        // `Repeatable` permits a repeat without claiming anything about the effect:
                        // only `None` is recorded, so an attempt left over when the budget is spent
                        // still needs review.
                        let judged = StepRun {
                            no_effect: step.no_effect || without_effect,
                            ..step.clone()
                        };
                        (may_have_acted(&judged), step.dispatched)
                    };
                    let repeatable = effect == Some(StepEffect::Repeatable) && !dispatched;
                    let will_retry = retryable && attempt < retry_budget(&node) && (!acted || repeatable);
                    let error = error_info(error);
                    let mut failed = StepFailed::new(step_run_id.clone(), error.clone(), will_retry);
                    failed.effect = without_effect.then_some(StepFailedEffect::None);
                    rc.emit(failed).await?;
                    if will_retry {
                        // The next attempt is the same participant at its next generation (#373).
                        self.detach_peer_step(&step_run_id);
                        attempt += 1;
                        continue;
                    }
                    self.close_peer_step(&step_run_id, PeerCloseReason::StepFailed).await;
                    rc.emit(RunFailed { error }).await?;
                    return Ok(());
                }
                StepOutcome::Completed { result } => result,
            };
            let step_completed = StepCompleted {
                step_run_id: step_run_id.clone(),
                result: result.clone(),
            };
            rc.emit(step_completed).await?;
            self.close_peer_step(&step_run_id, PeerCloseReason::StepCompleted).await;
            // Terminal by result, not by node type: any executor may end the run by returning an
            // outcome.
            if let Some(ended) = completed(&result) {
                rc.emit(ended).await?;
                return Ok(());
            }
            let Some(edge) = self.route(rc, &node_id, &result).await? else {
                let choice = result.choice.as_deref().unwrap_or("none");
                let message = format!("no outgoing edge matched from '{node_id}' (choice={choice})");
                let error = ErrorInfo::new("WORKFLOW_INVALID".to_owned(), message);
                rc.emit(RunFailed { error }).await?;
                return Ok(());
            };
            node_id.clone_from(&edge.to);
            via_edge = Some(edge);
            attempt = 1;
        }
    }

    /// Close a run whose interpreter failed or was told to stop.
    async fn end_with(&self, rc: &RunContext, error: &OrreryError) -> Result<()> {
        let error = step_error(error);
        let log = rc.logger();
        if let Some(interrupted) = rc.interrupted() {
            log.warn(
                "run stopped without writing to its log; it can be resumed",
                json!({ "reason": interrupted.message() }),
            );
            return Err(interrupted);
        }
        if rc.lease_lost.get() {
            // The lease was taken away mid-run (#267). Another interpreter may already be reducing and
            // extending this log, so there is nothing safe to say here: a `step.cancelled` or
            // `run.cancelled` from this process would cancel *their* run. Stop, say why in the log of
            // this process (not of the run), and let the caller know the run is not ours.
            let line = json!({ "stoppedAt": error.code.as_str() });
            log.error("run lease lost; stopping without writing to the run's log", line);
            let run_id = &rc.id;
            let message = format!(
                "the lease on run {run_id} was taken away while it was being interpreted here; this interpreter \
                 stopped without writing. The run is now whoever holds the lease's to drive."
            );
            return Err(OrreryError::new(ErrorCode::RunLeased, message).with_details(json!({ "runId": run_id })));
        }
        if error.code == ErrorCode::Cancelled || rc.abort.signal().aborted() {
            // A step interrupted mid-flight (an agent turn, a parked human question) never reports
            // back; close it here.
            let open = open_steps_cancelled(&rc.state.borrow());
            for step in open {
                rc.emit(step).await?;
            }
            let cancelled = RunCancelled {
                reason: Some(error.message),
                actor: rc.cancel_actor.borrow().clone(),
                command_id: rc.cancel_command_id.borrow().clone().filter(|id| !id.is_empty()),
            };
            rc.emit(cancelled).await?;
            return Ok(());
        }
        let error = error_info(error);
        log.error("run failed", json!({ "error": error }));
        rc.emit(RunFailed { error }).await?;
        Ok(())
    }

    /// Pick the outgoing edge: first conditional edge whose `when` is truthy, else the unconditional
    /// one.
    async fn route(&self, rc: &RunContext, node_id: &str, result: &StepResult) -> Result<Option<Edge>> {
        let when = |edge: &Edge| edge.when.clone().filter(|when| !when.is_empty());
        let edges: Vec<&Edge> = outgoing(&*rc.definition, node_id).collect();
        let otherwise = edges
            .iter()
            .find(|edge| when(edge).is_none())
            .map(|edge| (*edge).clone());
        // Only build the eval context when something asks a question of it. Since #270 an unreadable
        // artifact body fails the context instead of reading as "", and a graph whose edges are all
        // unconditional has no reason to touch a blob to pick one.
        if edges.iter().all(|edge| when(edge).is_none()) {
            return Ok(otherwise);
        }
        let mut extra = JsonObject::new();
        if let Some(choice) = result.choice.clone().or_else(|| rc.last_choice()) {
            extra.insert("choice".to_owned(), json!(choice));
        }
        extra.insert("result".to_owned(), to_value(result));
        let context = JsValue::from(&rc.eval_context(Some(extra)).await?);
        for edge in edges {
            if let Some(when) = when(edge)
                && evaluate_condition(&when, &context, &EvalOptions::default())?
            {
                return Ok(Some(edge.clone()));
            }
        }
        Ok(otherwise)
    }

    async fn execute_step(&self, rc: &Rc<RunContext>, step_run_id: &str, node: Rc<NodeDef>) -> Result<StepOutcome> {
        let admitted = rc.generation.borrow().clone();
        let executors = admitted.and_then(|generation| generation.executors.clone());
        let executors = executors.unwrap_or_else(|| self.executors.clone());
        let node_type = node.r#type();
        let Some(executor) = executors.get(node_type) else {
            let message = format!("no executor registered for node type '{node_type}'");
            return Ok(StepOutcome::failed(ErrorCode::NotSupported, message));
        };
        if let Some(blocked) = self.step_pre_gate(rc, step_run_id).await? {
            return Ok(blocked);
        }
        let ctx = self.step_context(rc, step_run_id, node).await?;
        rc.emit(StepStarted::new(step_run_id.to_owned())).await?;
        let executed = caught(executor.execute(ctx)).await;
        let aborted = rc.abort.signal().aborted();
        // The step's permission decisions are in the log before the step ends, however it ends.
        rc.settle_detached().await;
        let failed = match executed {
            Ok(outcome) => return Ok(outcome),
            Err(error) => error,
        };
        if aborted {
            return Err(failed);
        }
        let error = step_error(&failed);
        if is_human_input_pending(&failed) {
            return Ok(StepOutcome::Paused {
                reason: error.message,
                details: error.details,
            });
        }
        Ok(StepOutcome::Failed {
            error,
            retryable: worth_retrying(&failed),
            effect: None,
        })
    }
}
