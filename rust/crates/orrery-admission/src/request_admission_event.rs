//! Server-owned admission correlation in the authenticated creation payload, outside workflow
//! inputs. From packages/engine/src/program/request-admission-event.ts.

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_model::RunCreated;
use orrery_store::{ExecutionInputs, ExecutionStore};

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "request admission correlation is unavailable")
}

/// `created` with the request admission it answers. Called after normal launch validation and before
/// publishing `run.created`.
pub async fn correlate_request_admission(
    run_id: &str,
    mut created: RunCreated,
    request_admission_id: &str,
    execution: &dyn ExecutionStore,
) -> Result<RunCreated> {
    let given = |id: &Option<String>| id.as_ref().is_some_and(|id| !id.is_empty());
    if request_admission_id.is_empty()
        || !given(&created.request_id)
        || created.actor.is_none()
        || given(&created.parent_run_id)
    {
        return Err(unavailable());
    }
    // Even a workflow without sensitive inputs needs an authenticated creation payload. Use the
    // existing execution store/key lifecycle; never add metadata to application vars.
    if execution.get_inputs(run_id).await?.is_none() {
        if created.execution_inputs_stored {
            return Err(unavailable());
        }
        let inputs = ExecutionInputs::new(
            Vec::new(),
            Vec::new(),
            run_id.to_owned(),
            created.workflow_id.clone(),
            created.workflow_version.clone(),
            created.vars.clone(),
        );
        execution.put_inputs(inputs).await?;
    }
    created.execution_inputs_stored = true;
    created.request_admission_id = Some(request_admission_id.to_owned());
    Ok(created)
}
