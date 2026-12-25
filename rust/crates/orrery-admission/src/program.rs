//! The program level's part of an admission.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_model::submission::{SubmissionAuthority, SubmissionResult, SubmissionService};

/// Execute an admitted Request's run once its admission is checked again: the one boundary for the
/// daemon's worker, `ProgramService` and a configured ACP agent. From
/// packages/engine/src/program/service.ts.
pub async fn execute_accepted_submission<T>(
    service: &dyn SubmissionService,
    admission_id: &str,
    run_id: &str,
    authority: Rc<dyn SubmissionAuthority>,
    execute: impl AsyncFnOnce(&str) -> Result<T>,
) -> Result<T> {
    match service.inspect(admission_id, authority).await? {
        SubmissionResult::Accepted { run_id: accepted, .. } if accepted == run_id => execute(run_id).await,
        _ => Err(OrreryError::new(
            ErrorCode::RunState,
            "Request admission is not accepted for this run",
        )),
    }
}
