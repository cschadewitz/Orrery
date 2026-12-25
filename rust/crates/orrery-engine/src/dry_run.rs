//! Simulating one exact workflow definition with fixtures (#183), so its author can see which way it
//! routes, and which branch it never takes, before anything real runs. From
//! packages/engine/src/dry-run.ts.
//!
//! A dry run is a real run tree in the run store, every run of it marked `dryRun` on its
//! `run.created`, driven by an orchestrator of its own that is built to stay inside Orrery:
//!
//! - **No agent.** An agent step resolves its inputs and renders its prompt as it would live, then
//!   records the fixture artifacts it was given, or a placeholder. The session factory, the secret
//!   check and the human input port of that orchestrator refuse, so a path that reached one would
//!   fail, not act.
//! - **Simulated choices.** A gate whose `autoApproveWhen` holds is decided by it, as live;
//!   otherwise it takes the fixture choice, or its `autoOption`, or its first option. A decision by
//!   expression or artifact field is evaluated as live; any other takes the fixture choice, or its
//!   `defaultOption`, or its first option. Each is recorded as `dry-run:fixture` or
//!   `dry-run:default` and never as an answer.
//! - **Nothing outside.** No workspace is provisioned, no Request or work item is bound, and
//!   planning intake goes to a scratch plan. Every executor that is not known to be safe is blocked
//!   and named (`DRY_RUN_UNSUPPORTED`); its code never runs.
//! - **Never selectable.** The simulated definition stays out of the workflow version store. The
//!   exact definition each run walked is kept in the execution store before that run is created, and
//!   no launch path reads it.
//! - **Bounded.** Fixtures are checked before anything is written, a step budget across the whole
//!   tree stops a cycle that never exits (`DRY_RUN_LIMIT`), and a dry run can be cancelled.
//!
//! It shows that the routing, expressions, templates and artifact contracts do what was meant with
//! these fixtures. It is no evidence that a live agent will produce those artifacts.

mod fixtures;
mod placeholder;
mod prompts;
mod report;

use std::rc::Rc;

use orrery_base::{LocalBoxFuture, Promise, Result};
use orrery_model::{
    DryRun, DryRunFixtures, DryRunSimulatedPrompts, MutationActor, RunOverrides, RunState, WorkflowDefinition,
};
use orrery_run::orchestrator::{CancelGuard, OrchestratorControl};

pub use placeholder::placeholder_artifact;
pub use prompts::{SimulatedPromptCollector, cut_to_json_bytes, json_bytes};
pub use report::{DRY_RUN_LIMITS, dry_run_definition, dry_run_report};

/// The most steps a dry run's whole tree may take unless the request says otherwise.
pub const DRY_RUN_DEFAULT_MAX_STEPS: i64 = 500;
/// The most a request may raise it to.
pub const DRY_RUN_MAX_STEPS: i64 = 5_000;

/// The version suffix a simulated definition is kept under, so it never collides with a real one.
pub const DRY_RUN_VERSION_MARK: &str = "+dryrun.";

/// Called with the root's id once its `run.created` is written and before anything drives it: where
/// the daemon stores who owns the run. When it fails, the run is cancelled undriven.
pub type BeforeDrive = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, Result<()>>>;

pub struct DryRunRequest {
    /// The exact definition to simulate: a draft's, or a published one.
    pub definition: WorkflowDefinition,
    /// Launch inputs, checked as a live launch would check them.
    pub vars: Option<orrery_base::JsonObject>,
    pub fixtures: Option<DryRunFixtures>,
    /// The draft revision the definition was taken from (#180), recorded with the run.
    pub draft_revision: Option<i64>,
    pub overrides: Option<RunOverrides>,
    pub actor: Option<MutationActor>,
    /// Most steps across the whole tree, [`DRY_RUN_DEFAULT_MAX_STEPS`] when absent.
    pub max_steps: Option<i64>,
    pub before_drive: Option<BeforeDrive>,
}

impl DryRunRequest {
    pub fn new(definition: WorkflowDefinition) -> Self {
        DryRunRequest {
            definition,
            vars: None,
            fixtures: None,
            draft_revision: None,
            overrides: None,
            actor: None,
            max_steps: None,
            before_drive: None,
        }
    }
}

/// A dry run that exists. Every clone is the same one.
#[derive(Clone)]
pub struct DryRunHandle {
    pub run_id: String,
    /// The identity the run is bound to, as recorded on its `run.created`.
    pub dry_run: DryRun,
    /// Settles with the root run's final state once the whole tree has stopped.
    pub done: Promise<Result<RunState>>,
    orchestrator: Rc<dyn OrchestratorControl>,
    actor: Option<MutationActor>,
    prompts: Rc<SimulatedPromptCollector>,
}

impl DryRunHandle {
    pub async fn cancel(&self, reason: Option<&str>) -> Result<()> {
        let reason = reason.unwrap_or("dry run cancelled").to_owned();
        self.orchestrator
            .cancel(&self.run_id, Some(reason), self.actor.clone(), None::<CancelGuard>)
            .await
    }

    /// The prompts its agent visits would have sent so far (#1380): held in memory for the caller
    /// that started it, and never stored. Complete once `done` settles.
    pub fn simulated_prompts(&self) -> DryRunSimulatedPrompts {
        self.prompts.value()
    }
}

/// Start a dry run beside `base`, on its stores and its current configuration. Refuses fixtures or
/// launch inputs that do not fit before anything is written. Once it returns, the run exists.
pub async fn start_dry_run(_base: Rc<dyn OrchestratorControl>, request: DryRunRequest) -> Result<DryRunHandle> {
    fixtures::check(&request)?;
    todo!("ENGINE: the orchestrator and the step executors that a simulation is built from")
}
