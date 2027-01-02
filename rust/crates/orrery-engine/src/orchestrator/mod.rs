//! The workflow interpreter, from packages/engine/src/orchestrator.ts.
//!
//! One run = one token walking the graph from `start` to an `end` node. Concurrency comes from
//! `parallel` nodes, which spawn child runs. Every state transition is an event; a run can be
//! resumed from its log at any time.

mod answer;
mod artifacts;
mod attach;
mod cancel;
mod capabilities;
mod claims;
mod continuation;
mod definitions;
mod fork;
mod gates;
mod halt;
mod interpret;
mod leases;
mod memory;
mod peers;
mod pool;
mod recovery;
mod session_callbacks;
mod session_pool;
mod sessions;
mod start;
mod state;
mod step_context;
mod turn_limits;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::admission_execution::AdmissionExecutionRuntime;
use orrery_admission::revision::seam::RevisionStepRuntime;
use orrery_base::{
    Clock, JsonObject, Listeners, LocalBoxFuture, Logger, OrreryError, Promise, Resolver, Result, Subscription, finish,
    json, silent_logger, system_clock,
};
use orrery_contracts::agents::{AgentSession, SecretUse};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::memory::MemoryBrief;
use orrery_core::template::TemplateRegistry;
use orrery_guards::capability_use::CapabilityUseCheck;
use orrery_hooks::hooks::tool_gate::HookToolGate;
use orrery_hooks::lifecycle::gates::LifecycleGateRunner;
use orrery_memory::{ConsolidationBudgetHold, ConsolidationBudgetRequest, MemoryBriefConfig, MemoryToolsSource};
use orrery_model::{
    AgentSpec, DryRun, EffectReviewDecision, HumanInputRequest, RemotePoolSpec, RunState, RunSummary, StepRun,
};
use orrery_peers::lifecycle::PeerStepSeam;
use orrery_plan::{PlanService, PlanServiceOptions};
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::human_input::{HumanInputPort, auto_human_input};
use orrery_run::live_delivery::LiveAuditEntry;
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::{AgentRegistry, MutationActor, WorkflowDefinition, WorkflowRegistry};
use orrery_run::orchestrator::{
    AnswerInput, CancelGuard, CheckpointAttemptOptions, HeldClaim, HeldRunLease, HookAdmittingRun, IncludeRun,
    Orchestrator as OrchestratorSurface, OrchestratorControl, PeerRunHolder, PeerRunStatus, RestoreFilesOptions,
    RestoredFiles, ReviewOptions, SessionFactory, StartRunOptions, ValidatedStart,
};
use orrery_run::run_context::RunContext;
use orrery_run::step::NodeExecutorRegistry;
use orrery_run::workspace::{LocalWorkspaceProvider, WorkspaceProvider};
use orrery_store::{DEFAULT_LEASE_TTL_MS, EventFilter, ProtectedEventStore, RunMemo, Stores};

pub use peers::OperatorSteer;

use crate::executors::builtin_executors;
use crate::session_slots::{ConfiguredSessionLimits, SessionSlots};

/// How many reduced states of finished runs are kept.
const TERMINAL_STATE_CACHE_SIZE: usize = 256;

/// Whether a run (by its id) may use these secrets now: [`Orchestrator::secret_use`].
pub type SecretUseCheck = Rc<dyn Fn(String, Vec<SecretUse>) -> LocalBoxFuture<'static, Result<()>>>;

/// What one session's tool hooks are built from (#1939, experimental flag `hooks`).
#[derive(Clone)]
pub struct ToolHookSessionScope {
    pub rc: Rc<RunContext>,
    pub agent: Rc<AgentSpec>,
    pub host_id: String,
    /// `local` or `ssh`, with the session's working directory there (#1947). On an SSH host the
    /// directory is on that host: a gate built from this scope makes the calls' paths relative to it
    /// (`HookToolGateOptions::agent_host`), while its hooks run on the daemon's host.
    pub host_type: &'static str,
    pub cwd: String,
    /// The step the session works on now: a pooled session moves from step to step.
    pub step: Rc<dyn Fn() -> StepRun>,
}

/// The step that a project memory brief is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryBriefStep {
    pub run_id: String,
    pub step_run_id: String,
    pub node_id: String,
    /// The `memory` settings the run was admitted under, when it was admitted under a configuration.
    pub run: Option<MemoryBriefConfig>,
}

/// See [`Orchestrator::memory_brief`].
pub type MemoryBriefSource = Rc<dyn Fn(MemoryBriefStep) -> LocalBoxFuture<'static, Result<Option<MemoryBrief>>>>;

/// See [`Orchestrator::consolidation_budget`]. It answers `None` for no cap, and fails to refuse the
/// step outright, as for a consolidation turned off since it was admitted.
pub type ConsolidationBudget =
    Rc<dyn Fn(ConsolidationBudgetRequest) -> LocalBoxFuture<'static, Result<Option<ConsolidationBudgetHold>>>>;

/// See [`Orchestrator::request_run_finished`].
pub type RequestRunFinished = Rc<dyn Fn(RunState) -> LocalBoxFuture<'static, Result<()>>>;

/// See [`Orchestrator::refuse_run`].
pub type RefuseRun = Rc<dyn Fn(&WorkflowDefinition, Option<&GenerationMaterial>) -> Option<OrreryError>>;

/// See [`Orchestrator::tool_hooks`].
pub type ToolHooksFor = Rc<dyn Fn(ToolHookSessionScope) -> Result<Option<HookToolGate>>>;

/// The single-writer lease of each run.
#[derive(Clone, Debug, Default)]
pub struct RunLeaseOptions {
    /// How long a run's lease survives without a heartbeat. Default 60 s. It has to be comfortably
    /// longer than the gap between heartbeats *and* than any pause the event loop might take,
    /// because a lease that lapses under a live interpreter is exactly the two-writer situation it
    /// exists to prevent.
    pub ttl_ms: Option<i64>,
    /// Heartbeat interval. Default `ttl_ms / 3`.
    pub renew_ms: Option<i64>,
    /// Identity of this attachment, shared by every run it drives. Defaults to a fresh id per
    /// orchestrator; set it when a process must be able to reclaim its own leases after a restart (a
    /// daemon with a stable instance id).
    pub holder: Option<String>,
}

/// An agent session as it opened; see [`Orchestrator::on_agent_session_opened`].
#[derive(Clone)]
pub struct AgentSessionOpened {
    pub run_id: String,
    pub agent_id: String,
    pub session: Rc<dyn AgentSession>,
}

/// What an [`Orchestrator`] is made of. Make one with [`OrchestratorOptions::new`] and set what the
/// caller needs.
pub struct OrchestratorOptions {
    pub stores: Stores,
    pub agents: Rc<AgentRegistry>,
    pub workflows: Rc<WorkflowRegistry>,
    pub templates: Rc<TemplateRegistry>,
    /// Opens agent sessions. The TypeScript falls back to `openAcpSession` when none is given.
    pub session_factory: Rc<dyn SessionFactory>,
    /// Trusted current authority for bounded first attachment of admitted roots.
    pub admission_execution: Option<Rc<dyn AdmissionExecutionRuntime>>,
    /// See [`Orchestrator::secret_use`].
    pub secret_use: Option<SecretUseCheck>,
    /// See [`Orchestrator::capability_use`].
    pub capability_use: Option<CapabilityUseCheck>,
    /// Default: every executor this crate has, [`builtin_executors`](crate::executors::builtin_executors).
    pub executors: Option<Rc<NodeExecutorRegistry>>,
    /// Default: `live_input`'s port, or one that answers every question with its first option.
    pub human_input: Option<Rc<dyn HumanInputPort>>,
    /// Daemon-owned callbacks; execution authority lifetime is independent of any UI connection.
    pub live_input: Option<Rc<dyn LiveExecution>>,
    /// Default: the working directory of this process.
    pub workspace_provider: Option<Rc<dyn WorkspaceProvider>>,
    /// What a correction round and an adjusted gate go through.
    pub revision_runtime: Option<Rc<dyn RevisionStepRuntime>>,
    /// The session cap of the remote daemon a delegating agent (`type: orrery-daemon`) goes to, by
    /// its `remotes[]` id (#884): `None` is unlimited. Asked on every pass over the slot queue; call
    /// `session_slots.pump()` when an answer changes.
    pub remote_session_cap: Option<Rc<dyn Fn(&str) -> Option<i64>>>,
    /// Pools (#1237, experimental flag `tailnet-hosts`): the `remotes[]` id an earlier attempt of
    /// this delegation went to (run id, delegation id), from the delegating daemon's own record (its
    /// receipt), or `None` when it has none. A pool step that has one goes back there, never to
    /// another member, so reattach, gates, cancellation and artifacts stay with the worker that has
    /// them.
    pub delegated_member: Option<Rc<dyn Fn(&str, &str) -> Result<Option<String>>>>,
    /// The configured pools (#1237), for a run with no configuration generation. A run bound to a
    /// generation always takes that generation's pools.
    pub remote_pools: Option<Rc<dyn Fn() -> Option<Vec<RemotePoolSpec>>>>,
    /// Daemon-wide session ceiling (#873) for an orchestrator built without configuration
    /// generations. With generations, the current generation's `limits.maxAgentSessions` wins.
    /// `None` means unlimited.
    pub max_agent_sessions: Option<i64>,
    /// Likewise `limits.agentSlotWaitMs`: how long a step may wait for a slot. `None`: no deadline.
    pub agent_slot_wait_ms: Option<i64>,
    /// The planning layer (plans, dependencies, risks, decisions). Default: one over the same stores.
    pub plan: Option<PlanService>,
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
    /// How often an `artifact-present` agent step checks the host for its deliverables. Default
    /// 1.5 s, which suits a remote host where every check is a process; a test whose host answers at
    /// once can shorten it.
    pub artifact_watch_poll_ms: Option<i64>,
    pub lease: RunLeaseOptions,
    /// The injection point for a dry run (#183): this orchestrator drives only simulated runs. Every
    /// run it creates carries the tag on `run.created`, and it refuses to drive a run that does not,
    /// while an orchestrator without it refuses to drive or recover one that does. Built by
    /// [`start_dry_run`](crate::dry_run::start_dry_run), together with the executors and ports that
    /// keep it inside Orrery.
    pub dry_run: Option<DryRun>,
}

impl OrchestratorOptions {
    pub fn new(
        stores: Stores,
        agents: Rc<AgentRegistry>,
        workflows: Rc<WorkflowRegistry>,
        templates: Rc<TemplateRegistry>,
        session_factory: Rc<dyn SessionFactory>,
    ) -> Self {
        OrchestratorOptions {
            stores,
            agents,
            workflows,
            templates,
            session_factory,
            admission_execution: None,
            secret_use: None,
            capability_use: None,
            executors: None,
            human_input: None,
            live_input: None,
            workspace_provider: None,
            revision_runtime: None,
            remote_session_cap: None,
            delegated_member: None,
            remote_pools: None,
            max_agent_sessions: None,
            agent_slot_wait_ms: None,
            plan: None,
            clock: None,
            logger: None,
            artifact_watch_poll_ms: None,
            lease: RunLeaseOptions::default(),
            dry_run: None,
        }
    }
}

/// The id in `id`, if it is one: `if (id)`.
fn given(id: &Option<String>) -> Option<&str> {
    id.as_deref().filter(|id| !id.is_empty())
}

/// A field that the daemon may set after it made the orchestrator.
pub struct Setting<T>(RefCell<T>);

impl<T: Clone> Setting<T> {
    fn new(value: T) -> Self {
        Setting(RefCell::new(value))
    }

    pub fn get(&self) -> T {
        self.0.borrow().clone()
    }

    pub fn set(&self, value: T) {
        self.0.replace(value);
    }
}

pub struct Orchestrator {
    this: Weak<Orchestrator>,
    pub runtime_activity: Setting<Option<Rc<dyn ExecutionActivity>>>,
    pub generations: Setting<Option<Rc<dyn Generations>>>,
    pub generation_human_input: Setting<Option<Rc<dyn Fn(&GenerationMaterial) -> Rc<dyn HumanInputPort>>>>,
    pub generation_workspace_provider:
        Setting<Option<Rc<dyn Fn(&GenerationMaterial) -> Result<Rc<dyn WorkspaceProvider>>>>>,
    /// The lifecycle gates decision points ask (#1932, docs/hooks.md). Set by bootstrap only with the
    /// experimental flag `hooks` on; unset, no gate is asked and every step starts as before.
    pub lifecycle_gates: Setting<Option<Rc<dyn LifecycleGateRunner>>>,
    /// Refuses to drive a run on this workflow, asked before anything of a launch is written and before
    /// an existing run goes on (#2600). Set by bootstrap with the experimental flag `hooks` on, and
    /// cleared once `orrery serve` asks the owner's gate hooks itself.
    pub refuse_run: Setting<Option<RefuseRun>>,
    /// The owner's `tool.pre` and `permission.request` hooks for one session (#1939, experimental flag
    /// `hooks`): asked at every session open, with the run, the agent and the step the session's call
    /// is in now. `None`, or a gate with no hook (`active` false), changes nothing.
    pub tool_hooks: Setting<Option<ToolHooksFor>>,
    pub human_input: Setting<Rc<dyn HumanInputPort>>,
    /// Run trees whose every question goes to a port of their own and never to a person (#2471): an
    /// eval trial's, by its root run. Neither the configured port nor live input is asked for them.
    pub tree_human_input: RefCell<HashMap<String, Rc<dyn HumanInputPort>>>,
    pub live_input: Setting<Option<Rc<dyn LiveExecution>>>,
    pub workspace_provider: Setting<Rc<dyn WorkspaceProvider>>,
    pub session_factory: Setting<Rc<dyn SessionFactory>>,
    pub admission_execution: Setting<Option<Rc<dyn AdmissionExecutionRuntime>>>,
    /// The corrections that a step declares and takes. Set with the execution runtime that authorizes
    /// their delivery, before any run is driven.
    pub revision_runtime: Setting<Option<Rc<dyn RevisionStepRuntime>>>,
    /// The server-verified use check for secret references (#336): resolves when the run may use every
    /// one of the uses now, fails when not. Asked at every session open, immediately before the host
    /// reads anything. The daemon builds it after the orchestrator. While it is unset, a launch whose
    /// agent steps use a secret reference is refused, and so is any session that would deliver one.
    pub secret_use: Setting<Option<SecretUseCheck>>,
    /// The server-verified use check for catalog MCP servers (#337): resolves when the run may be given
    /// every one of the uses now, fails when not. Asked at every session open that would give an agent
    /// one. While it is unset, a launch whose agent steps select a catalog server is refused, and so is
    /// any session that would be given one.
    pub capability_use: Setting<Option<CapabilityUseCheck>>,
    /// Peer collaboration (#373): the seam that makes an agent step a peer participant. Set by the
    /// peer runtime only with the experimental flag `peer-collaboration` on.
    pub peers: Setting<Option<Rc<PeerStepSeam>>>,
    /// Told of every live delivery attempt (#1854), once it settled.
    pub peer_live_audit: Setting<Option<Rc<dyn Fn(&LiveAuditEntry)>>>,
    /// Composes a step's project memory brief (#1396). Set by `orrery serve` with project memory on
    /// (experimental flag `project-memory`); unset, no step is given one and prompts are as before.
    pub memory_brief: Setting<Option<MemoryBriefSource>>,
    /// Answers a step's project memory tools: `memory_search` (#1398), `memory_mark` and
    /// `memory_propose` (#1401). Set by `orrery serve` with project memory on; unset, no session is
    /// offered them, and each is offered only where the source says the run may use it.
    pub memory_tools: Setting<Option<Rc<dyn MemoryToolsSource>>>,
    /// Told once a run that carries a Request has ended here, however it was driven: submitted,
    /// resumed after an answer, or resumed by hand (#2808). It runs under the run's lease; a process
    /// that lost the lease does not call it. `orrery serve` sets it to `ProgramService::settle`, so
    /// the Request's status follows its run and project memory can consolidate it. Its failure is
    /// logged and never changes how the run ended. A parked run cancelled without being driven is
    /// not told: its canceller settles it.
    pub request_run_finished: Setting<Option<RequestRunFinished>>,
    /// Asked before each agent step of a memory consolidation (#1402), or of a run below one. The step
    /// is capped at the reservation (`limits.maxBudgetUsd`, the lower cap holding), refused before it
    /// starts when nothing is left, and refused for an agent that cannot enforce a cap. The
    /// reservation is released when the step lets its session go, or at once when no session opened.
    /// Set by `orrery serve` with consolidation wired.
    pub consolidation_budget: Setting<Option<ConsolidationBudget>>,

    stores: Rc<Stores>,
    pub agents: Rc<AgentRegistry>,
    pub workflows: Rc<WorkflowRegistry>,
    pub templates: Rc<TemplateRegistry>,
    pub executors: Rc<NodeExecutorRegistry>,
    pub plan: PlanService,
    clock: Rc<dyn Clock>,
    pub logger: Rc<dyn Logger>,
    remote_session_cap: Option<Rc<dyn Fn(&str) -> Option<i64>>>,
    delegated_member: Option<Rc<dyn Fn(&str, &str) -> Result<Option<String>>>>,
    remote_pools: Option<Rc<dyn Fn() -> Option<Vec<RemotePoolSpec>>>>,
    max_agent_sessions: Option<i64>,
    agent_slot_wait_ms: Option<i64>,
    artifact_watch_poll_ms: Option<i64>,
    /// Who this orchestrator is, as far as the lease store is concerned. One id for the whole
    /// instance: a run it is already driving is re-acquired rather than blocked, so nested
    /// `run_child` calls and a resumed attach never deadlock against themselves.
    lease_holder: String,
    lease_ttl_ms: i64,
    lease_renew_ms: Option<i64>,
    /// Set only on a dry-run orchestrator (#183); see [`OrchestratorOptions::dry_run`].
    pub dry_run: Option<DryRun>,

    live: RefCell<IndexMap<String, Rc<RunContext>>>,
    /// Launches whose `run.admit` gate is being asked now (#1950): nothing of the run is written yet.
    admitting: RefCell<IndexMap<String, HookAdmittingRun>>,
    /// Which runs are asking for something, by their logs: most ended long ago and never ask again.
    asking: RunMemo<bool>,
    running: RefCell<HashMap<String, Promise<Result<RunState>>>>,
    /// Cancels that wait for a run that is just attaching to have a context (#2665).
    awaiting_context: RefCell<HashMap<String, Vec<Rc<Resolver<()>>>>>,
    /// Cancels that have not ended yet, by run: each aborts a context that run gets meanwhile (#2665).
    standing_cancels: RefCell<HashMap<String, Vec<Rc<cancel::StandingCancel>>>>,
    /// Cancels that are closing a run nobody drives here, by the holder of their lease (#2665).
    closing: RefCell<HashMap<String, Promise<()>>>,
    /// Whoever waits for a run that is driven here, to be refused when it halts.
    awaited: RefCell<IndexMap<String, halt::Awaited>>,
    /// Set once `halt` was called: what every later attempt to drive a run is refused with.
    halted: OnceCell<OrreryError>,
    /// Each agent session whose process may still run, for `halt` to close.
    open_agents: RefCell<Vec<Rc<session_pool::OwnedSession>>>,
    lease_keepers: Cell<usize>,
    /// By step run, in the order they joined.
    peer_steps: RefCell<IndexMap<String, peers::PeerStep>>,
    /// The sessions of per-run agents, by run and agent: `${runId}:${agentId}`.
    sessions: RefCell<IndexMap<String, Rc<session_pool::PooledSession>>>,
    /// Sessions a person can steer while their step runs (#1144).
    live_sessions: Rc<LiveSessions>,
    /// Open agent sessions against the optional caps (#873). Unlimited unless configured. Read by the
    /// daemon for `hello` and `agents.list`.
    pub session_slots: SessionSlots,
    session_opened: Listeners<AgentSessionOpened>,
    terminal_states: Rc<state::TerminalStates>,
    /// Drops a finished run's kept state when its log grows after all.
    listening: RefCell<Option<Subscription>>,
}

impl Orchestrator {
    pub fn new(options: OrchestratorOptions) -> Rc<Self> {
        let OrchestratorOptions { mut stores, lease, .. } = options;
        if !stores.events.protects() {
            stores.events = Rc::new(ProtectedEventStore::new(
                stores.events,
                stores.execution.clone(),
                Some(stores.workflows.clone()),
            ));
        }
        let clock = options.clock.unwrap_or_else(system_clock);
        let live_port = options.live_input.as_ref().map(|live| live.port().clone());
        let human_input = options
            .human_input
            .or_else(|| live_port.map(|port| port as Rc<dyn HumanInputPort>))
            .unwrap_or_else(|| auto_human_input(None));
        let workspace_provider = options.workspace_provider.unwrap_or_else(|| {
            let cwd = std::env::current_dir().unwrap_or_default();
            Rc::new(LocalWorkspaceProvider::new(cwd.to_string_lossy()))
        });
        let terminal_states = Rc::new(state::TerminalStates::default());
        let kept = terminal_states.clone();
        let listener = Rc::new(move |event: &orrery_model::OrreryEvent| kept.drop_run(&event.run_id));
        let listening = stores.events.subscribe(listener, EventFilter::default());
        let started = clock.now().unsigned_abs();
        let logger = options.logger.unwrap_or_else(silent_logger);
        let stores = Rc::new(stores);
        let plan = options.plan.unwrap_or_else(|| {
            PlanService::new(PlanServiceOptions {
                clock: Some(clock.clone()),
                logger: Some(logger.child(JsonObject::from_iter([("component".to_owned(), json!("plan"))]))),
                ..PlanServiceOptions::new(stores.clone())
            })
        });
        Rc::new_cyclic(|this: &Weak<Orchestrator>| {
            let own = this.clone();
            Orchestrator {
                this: this.clone(),
                runtime_activity: Setting::new(None),
                generations: Setting::new(None),
                generation_human_input: Setting::new(None),
                generation_workspace_provider: Setting::new(None),
                lifecycle_gates: Setting::new(None),
                refuse_run: Setting::new(None),
                tool_hooks: Setting::new(None),
                human_input: Setting::new(human_input),
                tree_human_input: RefCell::default(),
                live_input: Setting::new(options.live_input),
                workspace_provider: Setting::new(workspace_provider),
                session_factory: Setting::new(options.session_factory),
                admission_execution: Setting::new(options.admission_execution),
                secret_use: Setting::new(options.secret_use),
                capability_use: Setting::new(options.capability_use),
                peers: Setting::new(None),
                peer_live_audit: Setting::new(None),
                memory_brief: Setting::new(None),
                memory_tools: Setting::new(None),
                request_run_finished: Setting::new(None),
                consolidation_budget: Setting::new(None),
                stores,
                agents: options.agents,
                workflows: options.workflows,
                templates: options.templates,
                executors: options.executors.unwrap_or_else(|| Rc::new(builtin_executors())),
                plan,
                clock,
                logger,
                revision_runtime: Setting::new(options.revision_runtime),
                remote_session_cap: options.remote_session_cap,
                delegated_member: options.delegated_member,
                remote_pools: options.remote_pools,
                max_agent_sessions: options.max_agent_sessions,
                agent_slot_wait_ms: options.agent_slot_wait_ms,
                artifact_watch_poll_ms: options.artifact_watch_poll_ms,
                lease_holder: lease
                    .holder
                    .unwrap_or_else(|| new_id_at(IdPrefix::Orchestrator, started)),
                lease_ttl_ms: lease.ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS),
                lease_renew_ms: lease.renew_ms,
                dry_run: options.dry_run,
                live: RefCell::default(),
                admitting: RefCell::default(),
                asking: RunMemo::default(),
                running: RefCell::default(),
                awaiting_context: RefCell::default(),
                standing_cancels: RefCell::default(),
                closing: RefCell::default(),
                awaited: RefCell::default(),
                halted: OnceCell::new(),
                open_agents: RefCell::default(),
                lease_keepers: Cell::default(),
                peer_steps: RefCell::default(),
                sessions: RefCell::default(),
                live_sessions: Rc::default(),
                session_slots: SessionSlots::new(move || {
                    own.upgrade()
                        .map_or_else(ConfiguredSessionLimits::default, |own| own.configured_session_limits())
                }),
                session_opened: Listeners::new(),
                terminal_states,
                listening: RefCell::new(Some(listening)),
            }
        })
    }

    /// This orchestrator, to be kept by what outlives the call.
    fn own(&self) -> Rc<Orchestrator> {
        self.this.upgrade().expect("the orchestrator is in an Rc")
    }

    /// Stop listening to the event store. Only for a short-lived orchestrator over a long-lived store,
    /// a dry run's (#183), once nothing it drives is running: its terminal-state cache would
    /// otherwise be notified of every later event for the life of the process.
    pub fn detach(&self) {
        self.listening.take();
        self.terminal_states.clear();
    }

    pub fn attached_execution_count(&self) -> usize {
        self.running.borrow().len()
    }

    pub fn lease_activity_count(&self) -> usize {
        self.lease_keepers.get()
    }

    /// Every downstream agent session as it opens, in process. `agent.session.opened` records that it
    /// happened; this hands over the live session, for a caller that needs its state: the ACP facade
    /// reads its config options to learn which models an agent offers (#189).
    pub fn on_agent_session_opened(&self, listener: impl Fn(&AgentSessionOpened) + 'static) -> Subscription {
        self.session_opened.subscribe(listener)
    }

    /// The run while it is driven here.
    fn live_run(&self, run_id: &str) -> Option<Rc<RunContext>> {
        self.live.borrow().get(run_id).cloned()
    }

    fn new_id(&self, prefix: IdPrefix) -> String {
        new_id_at(prefix, self.clock.now().unsigned_abs())
    }
}

#[async_trait(?Send)]
impl OrchestratorSurface for Orchestrator {
    fn stores(&self) -> &Rc<Stores> {
        &self.stores
    }

    fn clock(&self) -> &Rc<dyn Clock> {
        &self.clock
    }

    async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        self.validated_start(options, supplied).await
    }

    async fn start_run(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        let own = self.own();
        finish(async move { own.create_run(options, supplied).await }).await
    }

    async fn run(&self, run_id: &str) -> Result<RunState> {
        self.attach(run_id, false).await
    }

    async fn resume(&self, run_id: &str) -> Result<RunState> {
        let (own, run_id) = (self.own(), run_id.to_owned());
        finish(async move { own.resumed(&run_id).await }).await
    }

    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        self.cancelling(run_id, reason, actor, guard).await
    }

    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        let own = self.own();
        finish(async move { own.checkpoint_attempt(options).await }).await
    }

    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()> {
        let (own, source, attempt) = (self.own(), source_run_id.to_owned(), attempt_run_id.to_owned());
        finish(async move { own.retire_reservation(&source, &attempt).await }).await
    }

    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.state_of(run_id).await
    }

    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        self.summary_of(run_id).await
    }

    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        self.recorded_definition(workflow_id, version, stored).await
    }

    fn hook_run(&self, run_id: &str) -> Option<HookAdmittingRun> {
        self.admitting_or_live(run_id)
    }

    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        self.generations_in_use()
    }

    fn peer_write_fence(&self, run_id: &str) -> Result<()> {
        self.write_fence(run_id)
    }

    async fn peer_run_holder(&self, run_id: &str) -> Result<PeerRunHolder> {
        self.run_holder(run_id).await
    }

    async fn peer_run_status(&self, run_id: &str) -> Result<PeerRunStatus> {
        self.run_status_for_peers(run_id).await
    }

    async fn peer_artifact_visible(
        &self,
        artifact_id: &str,
        run_id: Option<&str>,
        viewer_run_id: Option<&str>,
    ) -> bool {
        self.artifact_visible(artifact_id, run_id, viewer_run_id).await
    }
}

#[async_trait(?Send)]
impl OrchestratorControl for Orchestrator {
    fn halt(&self) {
        self.stop_driving();
    }

    fn lease_holder(&self) -> &str {
        &self.lease_holder
    }

    fn live_input(&self) -> Option<Rc<dyn LiveExecution>> {
        self.live_input.get()
    }

    fn live_sessions(&self) -> &Rc<LiveSessions> {
        &self.live_sessions
    }

    fn generations(&self) -> Option<Rc<dyn Generations>> {
        self.generations.get()
    }

    fn agents(&self) -> Rc<AgentRegistry> {
        self.agents.clone()
    }

    fn workflows(&self) -> Rc<WorkflowRegistry> {
        self.current_workflows()
    }

    fn resolve_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
        self.loaded_definition(workflow_id)
    }

    fn runtime_activity(&self) -> Option<Rc<dyn ExecutionActivity>> {
        self.runtime_activity.get()
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.stores.events.list_runs().await
    }

    async fn list_run_summaries(&self) -> Result<Vec<RunSummary>> {
        let mut out = Vec::new();
        for id in self.stores.events.list_runs().await? {
            out.push(self.summary_of(&id).await?);
        }
        Ok(out)
    }

    async fn pending_inputs(
        &self,
        run_id: Option<&str>,
        include: Option<IncludeRun>,
    ) -> Result<Vec<HumanInputRequest>> {
        self.waiting_questions(run_id, include).await
    }

    async fn answer(&self, input: AnswerInput) -> Result<HumanInputRequest> {
        let own = self.own();
        finish(async move { own.answered(input).await }).await
    }

    async fn review_effect(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        let (own, run_id, step_run_id) = (self.own(), run_id.to_owned(), step_run_id.to_owned());
        finish(async move { own.effect_reviewed(&run_id, &step_run_id, decision, options).await }).await
    }

    async fn restore_files(
        &self,
        run_id: &str,
        step_run_id: &str,
        options: RestoreFilesOptions,
    ) -> Result<RestoredFiles> {
        let (own, run_id, step_run_id) = (self.own(), run_id.to_owned(), step_run_id.to_owned());
        finish(async move { own.files_restored(&run_id, &step_run_id, options).await }).await
    }

    async fn list_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        self.held_claims(run_id).await
    }

    async fn release_claim(&self, work_item_id: &str, force: bool) -> Result<HeldClaim> {
        let (own, work_item_id) = (self.own(), work_item_id.to_owned());
        finish(async move { own.claim_released(&work_item_id, force).await }).await
    }

    async fn list_leases(&self) -> Result<Vec<HeldRunLease>> {
        self.held_leases().await
    }

    async fn break_lease(&self, run_id: &str, force: bool, descendants: bool) -> Result<Vec<HeldRunLease>> {
        let (own, run_id) = (self.own(), run_id.to_owned());
        finish(async move { own.break_leases(&run_id, force, descendants).await }).await
    }
}
