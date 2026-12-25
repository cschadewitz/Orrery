//! The daemon side of feedback publication (#453, #454; experimental flag `feedback-triggers`,
//! #1852): how a batch's run ended, and what it recorded, read from the run itself. From
//! packages/daemon/src/triggers/trigger-publication.ts.
//!
//! - `run_end` reads the run's status: completed, failed or cancelled. A run not yet terminal, or
//!   one that cannot be read, is `None` (not known), which leaves its lane as it is.
//! - `evidence` reads the run's artifacts and maps them ([`feedback_run_evidence`]). A run that
//!   cannot be read is an error: the lane stays occupied and the next sweep tries again, rather
//!   than reading the failure as "nothing to publish".
//!
//! Readers only: nothing here writes to the run.

use std::rc::Rc;

use orrery_base::Result;
use orrery_model::{FeedbackBatch, FeedbackDispatchIntent, RunStatus};
use orrery_run::orchestrator::Orchestrator;

use crate::publish::evidence::feedback_run_evidence;
use crate::publish::publication::{FeedbackRunEndStatus, FeedbackRunEvidence};

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct TriggerPublicationRuns {
    pub orchestrator: Rc<dyn Orchestrator>,
}

impl TriggerPublicationRuns {
    pub async fn run_end(&self, intent: &FeedbackDispatchIntent) -> Option<FeedbackRunEndStatus> {
        let run_id = intent.receipt.as_ref()?.run_id.as_deref()?;
        match self.orchestrator.get_summary(run_id).await.ok()?.status {
            RunStatus::Completed => Some(FeedbackRunEndStatus::Completed),
            RunStatus::Failed => Some(FeedbackRunEndStatus::Failed),
            RunStatus::Cancelled => Some(FeedbackRunEndStatus::Cancelled),
            RunStatus::Created | RunStatus::Running | RunStatus::Waiting | RunStatus::Paused => None,
        }
    }

    pub async fn evidence(&self, run_id: &str, batch: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>> {
        let state = self.orchestrator.get_state(run_id).await?;
        let (artifacts, steps) = (state.artifacts.values(), state.steps.values());
        Ok(feedback_run_evidence(batch, run_id, artifacts, steps))
    }
}
