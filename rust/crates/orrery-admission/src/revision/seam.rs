//! What a step can do with a person's correction: `revisionRuntime` of the orchestrator's options and
//! the `declareRevision` and `revisionInput` of a step context, from
//! packages/engine/src/orchestrator.ts and executors/types.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, Result};
use orrery_model::StepRun;
use orrery_run::human_input::HumanInputQuery;
use orrery_run::run_context::RunContext;

use super::delivery::{RevisionHandoff, RevisionSlot};

/// Renders the step's prompt with a person's correction.
pub type RenderRevision<'a> = Box<dyn FnOnce(RevisionSlot) -> LocalBoxFuture<'a, Result<String>> + 'a>;

/// The correction reserved for this step.
#[async_trait(?Send)]
pub trait RevisionInput {
    async fn claim(&self, render: RenderRevision<'_>) -> Result<RevisionHandoff>;
    async fn before_send(&self, handoff: &RevisionHandoff) -> Result<()>;
    async fn confirm(&self, handoff: &RevisionHandoff) -> Result<()>;
    async fn uncertain(&self, handoff: &RevisionHandoff) -> Result<()>;
}

/// Binds a gate's question to the exact durable gate, under the run's lease.
pub type DeclareRevision = Rc<dyn Fn(Rc<HumanInputQuery>) -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone, Default)]
pub struct RevisionStep {
    pub declare_revision: Option<DeclareRevision>,
    pub revision_input: Option<Rc<dyn RevisionInput>>,
}

#[async_trait(?Send)]
pub trait RevisionStepRuntime {
    /// Reserve exactly the declared next attempt before scheduling; refuse ambiguous replay.
    async fn reserve_step(&self, rc: &Rc<RunContext>, node_id: &str) -> Result<Option<String>>;
    fn for_step(&self, rc: &Rc<RunContext>, step: &StepRun) -> RevisionStep;
}
