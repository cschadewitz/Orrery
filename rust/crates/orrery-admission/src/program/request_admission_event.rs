//! Server-owned admission correlation in the authenticated creation payload, outside workflow
//! inputs. From packages/engine/src/program/request-admission-event.ts.

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_model::RunCreated;
use orrery_store::{ExecutionInputs, ExecutionStore};

pub use crate::generated::program_request_admission_event::{
    REQUEST_ADMISSION_CORRELATION_SCHEMA, RequestAdmissionCorrelation,
};

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "request admission correlation is unavailable")
}

/// Called after normal launch validation and before publishing run.created.
pub async fn correlate_request_admission(
    run_id: &str,
    created: RunCreated,
    request_admission_id: &str,
    execution: &dyn ExecutionStore,
) -> Result<RunCreated> {
    let named = |id: &Option<String>| id.as_deref().is_some_and(|id| !id.is_empty());
    if request_admission_id.is_empty()
        || !named(&created.request_id)
        || created.actor.is_none()
        || named(&created.parent_run_id)
    {
        return Err(unavailable());
    }
    // Even a workflow without sensitive inputs needs an authenticated creation payload. Use the
    // existing execution store/key lifecycle; never add metadata to application vars.
    if execution.get_inputs(run_id).await?.is_none() {
        if created.execution_inputs_stored {
            return Err(unavailable());
        }
        let inputs = ExecutionInputs {
            run_id: run_id.to_owned(),
            workflow_id: created.workflow_id.clone(),
            workflow_version: created.workflow_version.clone(),
            vars: created.vars.clone(),
            sensitive_names: vec![],
            secrets: vec![],
            sensitivity_refs: None,
            turn_limit: None,
        };
        execution.put_inputs(inputs).await?;
    }
    Ok(RunCreated {
        execution_inputs_stored: true,
        request_admission_id: Some(request_admission_id.to_owned()),
        ..created
    })
}
