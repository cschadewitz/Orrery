//! Going on with a paused root under an admitted continuation.

use async_trait::async_trait;
use futures_util::future::{Either, select};
use orrery_admission::admission_execution::prepare_admission_execution;
use orrery_base::{ErrorCode, OrreryError, Promise, Resolver, Result, caught};
use orrery_model::{DecisionSource, HumanInputRequestKind, NodeDef, OrreryEventPayload, RunStatus, StepStatus};
use orrery_run::orchestrator::{BeforeExecute, ContinuationAttachment, ContinuationRuns};
use orrery_run::run_context::RunContext;
use orrery_store::EventRange;

use super::attach::{Attached, AttachedLease, assert_last_step_reviewed};
use super::{Orchestrator, given};

/// The acknowledgement waits only for the fenced durable transition, never for execution.
///
/// The callback already owns the mutation fence: it uses `emit_owned`, not `emit`, `with_ownership`,
/// or the public `answer` and `resume`. It must check the exact continuation boundary again and
/// persist its attached compare-and-set. A caller that uses `with_resume_authority` must enclose the
/// completion's lifetime, not just the acknowledgement, so that renewed authority survives execution.
#[async_trait(?Send)]
impl ContinuationRuns for Orchestrator {
    async fn attach_continuation(&self, run_id: &str, before_execute: BeforeExecute) -> Result<ContinuationAttachment> {
        // Reserved before anything is awaited, including against an ordinary `run` here.
        if self.running.borrow().contains_key(run_id) {
            return Err(OrreryError::new(ErrorCode::RunLeased, "execution is already attached"));
        }
        self.assert_not_halted()?;
        let (attached, acknowledge) = Promise::with_resolver();
        let (own, id) = (self.own(), run_id.to_owned());
        let completion = self.reserve(run_id, async move {
            own.execute_continuation_leased(&id, before_execute, &acknowledge)
                .await?;
            own.finish_drive(&id).await
        })?;
        // Before the acknowledgement the caller has no completion to wait for, so a failure is its
        // answer here.
        if let Either::Right((Err(refused), _)) = select(attached, completion.clone()).await {
            return Err(refused);
        }
        Ok(ContinuationAttachment {
            run_id: run_id.to_owned(),
            completion,
        })
    }
}

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

impl Orchestrator {
    async fn execute_continuation_leased(
        &self,
        run_id: &str,
        before_execute: BeforeExecute,
        acknowledge: &Resolver<()>,
    ) -> Result<()> {
        let summary = self.summary_of(run_id).await?;
        if summary.status != RunStatus::Paused {
            return Err(run_state("continuation requires a paused root"));
        }
        let attached = Attached::default();
        let held = self.take_run_lease(run_id, &summary.workflow_id, &attached).await?;
        let driven = caught(Box::pin(self.continue_leased(
            run_id,
            before_execute,
            acknowledge,
            &held,
            &attached,
        )))
        .await;
        self.end_execution(run_id, &held).await.and(driven)
    }

    async fn continue_leased(
        &self,
        run_id: &str,
        before_execute: BeforeExecute,
        acknowledge: &Resolver<()>,
        held: &AttachedLease,
        attached: &Attached,
    ) -> Result<()> {
        let rc = self.load_context(run_id).await?;
        attached.replace(Some(rc.clone()));
        rc.lease.replace(Some(held.keeper.lease()));
        if held.lost.get() || !held.keeper.held() {
            rc.lease_lost.set(true);
            return Err(OrreryError::new(
                ErrorCode::RunLeased,
                "continuation execution lease was lost",
            ));
        }
        // Every execution entry enforces the review fence, this one included (#357).
        assert_last_step_reviewed(&rc.state.borrow())?;
        rc.with_ownership(async || {
            let first = EventRange {
                limit: Some(1),
                ..EventRange::default()
            };
            let first = self.stores.events.read_range(run_id, first).await?.into_iter().next();
            let sealed = first.is_some_and(|first| {
                given(&first.execution_payload_ref).is_some()
                    && matches!(&first.payload, OrreryEventPayload::RunCreated(created) if created.workflow_stored)
            });
            if !sealed || !waits_for_decision(&rc) {
                let message = "continuation requires a sealed durable root decision boundary";
                return Err(run_state(message));
            }
            // Execution authority is checked under the same fence as the attached marker.
            if let Some(live) = self.live_input.get() {
                live.prepare_execution(run_id).await?;
            }
            self.validate_owned_workspace(&rc).await?;
            let runtime = self.admission_execution.get();
            prepare_admission_execution(&self.stores, &rc, runtime.as_deref(), true).await?;
            before_execute(rc.clone()).await
        })
        .await?;
        acknowledge.resolve(());
        self.begin_driving(&rc);
        self.execute(&rc).await
    }
}

/// Whether `rc` is a root, admitted under a configuration, that is parked at a decision only a person
/// can make.
fn waits_for_decision(rc: &RunContext) -> bool {
    let state = rc.state.borrow();
    if state.run.provenance.is_none()
        || rc.generation.borrow().is_none()
        || given(&state.run.parent_run_id).is_some()
        || state.run.status != RunStatus::Paused
    {
        return false;
    }
    let Some(last) = state.step_order.last().and_then(|id| state.steps.get(id)) else {
        return false;
    };
    let asks_a_person = match rc.definition.nodes.get(&last.node_id) {
        Some(NodeDef::Gate(_)) => true,
        Some(NodeDef::Decision(node)) => matches!(node.source, DecisionSource::Human(_)),
        _ => false,
    };
    let mut inputs = state.human_inputs.values().filter(|input| input.step_run_id == last.id);
    let asked = (inputs.next(), inputs.next());
    matches!(last.status, StepStatus::Waiting | StepStatus::Running)
        && asks_a_person
        && matches!(asked, (Some(only), None)
            if only.kind == HumanInputRequestKind::Decision && only.live_decision.is_none())
}
