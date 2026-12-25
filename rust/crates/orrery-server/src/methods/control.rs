//! The writing methods that need no plan, kept apart so `--read-only` is one omission and not nine.
//!
//! `claims.release` is one of them (#169): `CONTROL_METHODS` of the handshake has always listed it, it
//! needs only `Orchestrator::release_claim` and the run projection, and a control daemon over a store
//! with no plan in it must answer every method the `runs.control` capability it advertises names.

use std::rc::Rc;

use orrery_auth::MethodTable;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_control::admission_retry::{AdmissionAuthorities, AdmissionRetryModel};
use orrery_control::control::{AnswerCall, ControlModel};
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::{DirectAdmissionCommand, DirectAdmissionResult};
use orrery_protocol::{RunsStartParams, RunsStartResult};

use super::{MethodSources, row};
use crate::generated::methods::CONTROL_METHODS;

/// `controlMethods` of daemon/src/methods.ts.
pub fn add(table: &mut MethodTable, model: &Rc<ControlModel>, sources: &Rc<MethodSources>) {
    // Record a person's answer to an open gate or permission ask, and continue.
    row!(table, in CONTROL_METHODS,
        model,
        "inputs.answer",
        |control, params, ctx| {
            let call = AnswerCall {
                actor: ctx.mutation_actor,
                authority: ctx.live_answer_authority,
                expected: ctx.operator_decision_target,
            };
            control.answer_input(params, call).await
        }
    );
    // Re-drive a parked run here until it parks again or finishes.
    row!(table, in CONTROL_METHODS,
        model,
        "runs.resume",
        |control, params, ctx| control.resume_run(params, ctx.execution_resume_authority).await
    );
    // Close a run and the children it is waiting on.
    row!(table, in CONTROL_METHODS,
        model,
        "runs.cancel",
        |control, params, ctx| {
            let guard = ctx.operator_cancel_guard.as_deref().cloned();
            control.cancel_run(params, ctx.mutation_actor, guard).await
        }
    );
    // A running step's live session and its diagnostics (#1144), and one live control on it.
    row!(table, in CONTROL_METHODS,
        model,
        "runs.liveSession",
        |control, params, _ctx| control.live_session(params).await
    );
    row!(table, in CONTROL_METHODS,
        model,
        "runs.controlSession",
        |control, params, ctx| {
            control
                .control_session(params, ctx.mutation_actor, ctx.live_control_route)
                .await
        }
    );
    // A workflow and its vars. No request, no work item, no documents - by decision.
    let starting = (model.clone(), sources.clone());
    row!(table, in CONTROL_METHODS,
        starting,
        "runs.start",
        |(control, sources), params, ctx| match sources.admissions() {
            Some((admissions, callers)) => {
                let authorities = callers.admission(&ctx)?;
                admitted_start(&control, admissions, params, &*authorities).await
            }
            None => {
                check_unkeyed(&params)?;
                control
                    .start_run(params, ctx.attribute_started_run, ctx.mutation_actor)
                    .await
            }
        }
    );
    // An operator's review of a step that may have acted and never finished (#357).
    row!(table, in CONTROL_METHODS,
        model,
        "runs.reviewEffect",
        |control, params, ctx| control.review_effect(params, ctx.mutation_actor).await
    );
    // Restore the files Claude's edits changed in an interrupted step (#1139).
    row!(table, in CONTROL_METHODS,
        model,
        "runs.restoreFiles",
        |control, params, ctx| control.restore_files(params, ctx.mutation_actor).await
    );
    // Take a work item away from the run that claimed it (#88).
    row!(table, in CONTROL_METHODS,
        model,
        "claims.release",
        |control, params, _ctx| control.release_claim(params).await
    );
}

/// Where runs are admitted under keys, a start is one too, and answers once the run has parked or ended.
async fn admitted_start(
    control: &ControlModel,
    admissions: &AdmissionRetryModel,
    params: RunsStartParams,
    authorities: &dyn AdmissionAuthorities,
) -> Result<RunsStartResult> {
    let mut command = to_value(&params);
    let key = command
        .as_object_mut()
        .and_then(|command| command.shift_remove("idempotencyKey"));
    let retry = RetryOptions {
        idempotency_key: key.and_then(|key| key.as_str().map(str::to_owned)),
    };
    let command: DirectAdmissionCommand = from_value(command).map_err(OrreryError::foreign)?;
    let admitted = admissions.admit(&command, retry, authorities.direct().await?).await?;
    match &admitted.result {
        DirectAdmissionResult::Accepted { run_id, .. } => control.settle_admitted(run_id).await,
        _ => Err(
            OrreryError::new(ErrorCode::RunState, "Run admission requires reconciliation")
                .with_details(to_value(&admitted)),
        ),
    }
}

/// A key promises that a repeated start admits one run, which this path cannot keep.
fn check_unkeyed(params: &RunsStartParams) -> Result<()> {
    match params.idempotency_key {
        None => Ok(()),
        Some(_) => Err(OrreryError::new(
            ErrorCode::NotSupported,
            "Retry admission is not configured",
        )),
    }
}
