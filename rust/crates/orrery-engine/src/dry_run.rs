//! Simulating one exact workflow definition with fixtures (#183), so its author can see which way it
//! routes, and which branch it never takes, before anything real runs. From
//! packages/engine/src/dry-run.ts.
//!
//! A dry run is a real run tree in the run store, every run of it marked `dryRun` on its
//! `run.created`, driven by an orchestrator of its own that is built to stay inside Orrery:
//!
//! - **No agent.** An agent step resolves its inputs and renders its prompt as it would live, then
//!   records the fixture artifacts it was given, or a placeholder: its deliverables, then its typed
//!   result (`output`). A code review or command step (`review`, `command`) sends no prompt and
//!   records its findings or its command's result the same way; nothing is reviewed and no command
//!   runs (#1809). The session factory, the secret check and the human input port of that
//!   orchestrator refuse, so a path that reached one would fail, not act.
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
//! What the engine itself records for a step is keyed in the fixtures by its artifact's name, as later
//! steps read it: the `name` of the step's `output`, `review` or `command`, else its node id. A typed
//! result's text is JSON checked against `output.schema`, and its placeholder is shaped by that schema
//! ([`placeholder_output`]); where none can be worked out, nothing is recorded and the assumption says
//! so. A command's text is JSON `{ exitCode?, stdout?, stderr? }`, exit code 0 unless given; any other
//! code fails the step once recorded, as live. A review's is its findings.
//!
//! It shows that the routing, expressions, templates and artifact contracts do what was meant with
//! these fixtures. It is no evidence that a live agent will produce those artifacts.

mod fixtures;
mod placeholder;
mod prompts;
mod report;
mod simulation;
mod step_output_placeholder;

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::capabilities::{NodeCapabilityInput, agent_instructions, resolve_node_capabilities};
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, finish, json, silent_logger};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_core::canonical_json_unbounded;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::{WorkflowRegistry, workflow_revision};
use orrery_js::{json as js, string};
use orrery_model::capabilities::{capability_manifest_key, redact_capability_manifest};
use orrery_model::{
    CapabilityScope, DryRun, DryRunFixtures, DryRunSimulatedPrompts, MutationActor, RunOverrides, RunState,
    WorkflowDefinition, Workspace,
};
use orrery_plan::{PlanService, PlanServiceOptions};
use orrery_run::human_input::{HumanAnswer, HumanInputPort, HumanInputQuery};
use orrery_run::orchestrator::{CancelGuard, Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider};
use orrery_store::memory_stores;

use crate::orchestrator::{Orchestrator, OrchestratorOptions};
use simulation::{Simulation, simulation_executors};

pub use placeholder::placeholder_artifact;
pub use prompts::{SimulatedPromptCollector, cut_to_json_bytes, json_bytes};
pub use report::{DRY_RUN_LIMITS, dry_run_definition, dry_run_report};
pub use simulation::dry_run_unsupported;
pub use step_output_placeholder::{MAX_PLACEHOLDER_CHARS, MAX_PLACEHOLDER_DEPTH, placeholder_output, serialize_output};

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
    orchestrator: Rc<Orchestrator>,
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

fn not_supported(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
}

/// The ways out of a simulation. Each refuses, so a path that reached one would fail, not act.
struct Refusing;

#[async_trait(?Send)]
impl SessionFactory for Refusing {
    async fn open(&self, _options: OpenSessionOptions, _origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(not_supported("a dry run opens no agent session"))
    }
}

#[async_trait(?Send)]
impl WorkspaceProvider for Refusing {
    fn name(&self) -> &str {
        "dry-run"
    }

    async fn provision(&self, _input: ProvisionInput) -> Result<Workspace> {
        Err(not_supported("a dry run provisions no workspace"))
    }
}

impl HumanInputPort for Refusing {
    fn ask(&self, _query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        Err(not_supported("a dry run asks nobody; its choices are simulated"))
    }
}

/// The placeholder workspace a dry run's runs carry: it names no directory anything may use.
pub fn dry_run_workspace() -> Workspace {
    Workspace {
        provider: Some("dry-run".to_owned()),
        ..Workspace::new("dry-run".to_owned(), "dry-run:".to_owned())
    }
}

/// Digest of every agent step's resolved, redacted capability manifest (#335).
fn capabilities_digest(draft: &WorkflowDefinition, agents: &AgentRegistry) -> Result<String> {
    let workflow = draft.capabilities.as_ref().map(CapabilityScope::from);
    let mut lines = Vec::new();
    for step in agent_instructions(draft) {
        let Ok(resolved) = agents.resolve(step.agent) else {
            continue;
        };
        let manifest = resolve_node_capabilities(NodeCapabilityInput {
            registry: agents,
            agent: &resolved.agent,
            workflow: workflow.as_ref(),
            node_id: step.node_id,
            node: step.scope,
            node_path: Some(&step.node_path),
            workflow_path: None,
            digests: true,
        })
        .manifest;
        let key = capability_manifest_key(&redact_capability_manifest(&manifest));
        lines.push(format!("{}={key}", step.qualified_id));
    }
    lines.sort_by(|a, b| string::compare(a, b));
    Ok(format!("sha256:{}", sha256(&lines.join("\n"))))
}

/// Start a dry run beside `base`, on its stores and its current configuration. Refuses fixtures or
/// launch inputs that do not fit before anything is written. Once it returns, the run exists.
///
/// It goes on when its caller is dropped.
pub async fn start_dry_run(base: Rc<Orchestrator>, request: DryRunRequest) -> Result<DryRunHandle> {
    fixtures::check(&request)?;
    finish(async move { start(&base, request).await }).await
}

async fn start(base: &Orchestrator, request: DryRunRequest) -> Result<DryRunHandle> {
    let draft = request.definition;
    let given = request.fixtures.unwrap_or_default();
    let max_steps = request.max_steps.unwrap_or(DRY_RUN_DEFAULT_MAX_STEPS);
    let generation = base.generations.get().map(|generations| generations.current());
    let (agents, configured, templates, executors) = match &generation {
        Some(current) => (
            &current.agents,
            &current.workflows,
            &current.templates,
            current.executors.as_ref().unwrap_or(&base.executors),
        ),
        None => (&base.agents, &base.workflows, &base.templates, &base.executors),
    };
    let revision = workflow_revision(&draft);
    let capabilities = capabilities_digest(&draft, &agents.with_overrides(request.overrides.as_ref()))?;
    // Kept under a version of its own, content-addressed, so it never meets a real one.
    let short = revision.trim_start_matches("sha256:").get(..16).unwrap_or(&revision);
    let simulated = WorkflowDefinition {
        version: format!("{}{DRY_RUN_VERSION_MARK}{short}", draft.version),
        ..draft
    };
    let (workflow_id, workflow_version) = (simulated.id.clone(), simulated.version.clone());
    let mut workflows = WorkflowRegistry::default();
    for definition in configured.list() {
        workflows.register(definition.clone());
    }
    workflows.register(simulated);
    let dry_run = DryRun {
        draft_revision: request.draft_revision,
        config_generation: generation.as_ref().map(|current| current.snapshot.id.clone()),
        ..DryRun::new(
            revision,
            format!("sha256:{}", sha256(&canonical_json_unbounded(&js::to_value(&given)))),
            capabilities,
        )
    };

    let simulation = Rc::new(Simulation::new(given, max_steps));
    let clock = base.clock().clone();
    let refusing = Rc::new(Refusing);
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        executors: Some(Rc::new(simulation_executors(executors, &simulation))),
        human_input: Some(refusing.clone()),
        workspace_provider: Some(refusing.clone()),
        // Set, so a step using a secret reference is not refused at launch; never satisfied.
        secret_use: Some(Rc::new(|_, _| {
            Box::pin(async { Err(not_supported("a dry run resolves no secret")) })
        })),
        // Planning intake goes to a scratch plan that the dry run alone sees.
        plan: Some(PlanService::new(PlanServiceOptions {
            clock: Some(clock.clone()),
            logger: Some(silent_logger()),
            defaults: base.plan.defaults().clone(),
            ..PlanServiceOptions::new(Rc::new(memory_stores(None)))
        })),
        clock: Some(clock),
        logger: Some(
            base.logger
                .child([("component".to_owned(), json!("dry-run"))].into_iter().collect()),
        ),
        dry_run: Some(dry_run.clone()),
        ..OrchestratorOptions::new(
            (**base.stores()).clone(),
            agents.clone(),
            Rc::new(workflows),
            templates.clone(),
            refusing,
        )
    });
    let started = orchestrator.start_run(
        StartRunOptions {
            workflow_id: Some(workflow_id),
            workflow_version: Some(workflow_version),
            vars: Some(request.vars.unwrap_or_default()),
            workspace: Some(dry_run_workspace()),
            overrides: request.overrides,
            actor: request.actor.clone(),
            ..StartRunOptions::default()
        },
        None,
    );
    let run_id = started.await.inspect_err(|_| orchestrator.detach())?;
    if let Some(before_drive) = request.before_drive
        && let Err(error) = before_drive(&run_id).await
    {
        let reason = "dry run refused before it started".to_owned();
        let cancelled = orchestrator.cancel(&run_id, Some(reason), request.actor, None).await;
        orchestrator.detach();
        cancelled?;
        return Err(error);
    }
    let done = {
        let (orchestrator, run_id) = (orchestrator.clone(), run_id.clone());
        // Under way before the handle is given out, so that a cancel finds a run that something drives.
        Promise::start(async move {
            let ended = orchestrator.run(&run_id).await;
            orchestrator.detach();
            ended
        })
    };
    Ok(DryRunHandle {
        run_id,
        dry_run,
        done,
        orchestrator,
        actor: request.actor,
        prompts: simulation.prompts.clone(),
    })
}
