//! The checkpoint attempts started from a run, as the execution store records them (#357). From
//! packages/engine/src/orchestrator.ts.

use orrery_base::{Json, Result};
use orrery_run::orchestrator::checkpoint_attempt_key;
use orrery_store::{ExecutionStore, unavailable};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointAttempt {
    pub run_id: String,
    pub checkpoint_step_run_id: String,
}

/// A reserved checkpoint attempt that was retired before it was created (#357).
pub fn checkpoint_retired_key(attempt_run_id: &str) -> String {
    format!("checkpoint-attempt-retired:{attempt_run_id}")
}

pub async fn checkpoint_reservation_retired(execution: &dyn ExecutionStore, attempt_run_id: &str) -> Result<bool> {
    let retired = execution
        .get_generation(&checkpoint_retired_key(attempt_run_id))
        .await?;
    Ok(retired.is_some())
}

/// The checkpoint attempts started from a run, oldest first.
pub async fn checkpoint_attempts(
    execution: &dyn ExecutionStore,
    source_run_id: &str,
) -> Result<Vec<CheckpointAttempt>> {
    let mut found = Vec::new();
    for n in 1.. {
        let Some(record) = execution
            .get_generation(&checkpoint_attempt_key(source_run_id, n))
            .await?
        else {
            break;
        };
        let text = |name: &str| record.get(name).and_then(Json::as_str).map(str::to_owned);
        let (Some(run_id), Some(checkpoint_step_run_id)) = (text("runId"), text("checkpointStepRunId")) else {
            return Err(unavailable());
        };
        found.push(CheckpointAttempt {
            run_id,
            checkpoint_step_run_id,
        });
    }
    Ok(found)
}
