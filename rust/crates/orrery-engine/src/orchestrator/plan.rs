//! What the interpreter asks of the planning layer.

use async_trait::async_trait;
use orrery_base::Result;
use orrery_model::{Artifact, Run};
use orrery_run::Services;
use orrery_run::run_context::WorkItemProjectionSink;

/// The planning layer (`PlanService`). It never fails a run: what it cannot take in, it logs.
#[async_trait(?Send)]
pub trait RunPlan: WorkItemProjectionSink {
    /// The run recorded this artifact. Gives the signals in it that the plan refused.
    async fn on_artifact_recorded(&self, run: &Run, artifact: &Artifact) -> Vec<String>;
    /// The run reached a terminal state.
    async fn on_run_finished(&self, run: &Run);
    /// How the run's work item ranks in its plan's schedule now.
    async fn priority(&self, run: &Run) -> Result<Option<f64>>;
    /// Give a step the plan service itself.
    fn serve(&self, services: &mut Services);
}
