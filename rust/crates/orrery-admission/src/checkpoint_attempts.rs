//! The checkpoint attempts reserved for a run (#357), from packages/engine/src/orchestrator.ts.

use orrery_base::{Json, Result, json};
use orrery_run::orchestrator::checkpoint_attempt_key;
use orrery_store::{Stores, unavailable};

/// A checkpoint attempt named in its source's records. The run may not exist (yet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointAttempt {
    pub run_id: String,
    pub checkpoint_step_run_id: String,
}

/// A reserved checkpoint attempt that was retired before it was created (#357).
fn retired_key(attempt_run_id: &str) -> String {
    format!("checkpoint-attempt-retired:{attempt_run_id}")
}

pub async fn checkpoint_reservation_retired(stores: &Stores, attempt_run_id: &str) -> Result<bool> {
    let record = stores.execution.get_generation(&retired_key(attempt_run_id)).await?;
    Ok(record.is_some())
}

/// Record that a reserved attempt can never be created.
pub async fn retire_checkpoint_attempt(stores: &Stores, attempt_run_id: &str, source_run_id: &str) -> Result<()> {
    let record = json!({ "sourceRunId": source_run_id });
    let execution = &stores.execution;
    execution.put_generation(&retired_key(attempt_run_id), record).await
}

/// The checkpoint attempts started from a run, oldest first.
pub async fn checkpoint_attempts(stores: &Stores, source_run_id: &str) -> Result<Vec<CheckpointAttempt>> {
    let mut found = Vec::new();
    for n in 1.. {
        let key = checkpoint_attempt_key(source_run_id, n);
        let Some(record) = stores.execution.get_generation(&key).await? else {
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
