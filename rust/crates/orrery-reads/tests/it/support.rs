//! An orchestrator that only reads, and stores that remember what was read.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::method::RunListScope;
use orrery_base::{Clock, ErrorCode, FakeClock, Json, OrreryError, Result, Subscription, json};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, ExecOptions, ExecResult, HostFileSystem, SpawnAgentOptions,
};
use orrery_core::events::{pending_human_inputs, reduce_run, reduce_run_summary};
use orrery_model::{AgentSpec, Artifact, HostSpec, OrreryEvent, OrreryEventInput, OrreryEventType};
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::*;
use orrery_run::orchestrator::*;
use orrery_store::*;
use orrery_store_format::sqlite::stores::{SqliteStoresOptions, sqlite_stores};
use orrery_testkit::TempWorkspace;

/// The logs of a store as recorded, ids and times included.
#[derive(Default)]
pub struct Recorded(RefCell<IndexMap<String, Vec<OrreryEvent>>>);

impl Recorded {
    pub fn new(events: impl IntoIterator<Item = OrreryEvent>) -> Self {
        let runs = Recorded::default();
        for event in events {
            runs.0.borrow_mut().entry(event.run_id.clone()).or_default().push(event);
        }
        runs
    }
}

#[async_trait(?Send)]
impl EventStore for Recorded {
    async fn append(&self, _: OrreryEventInput) -> Result<OrreryEvent> {
        unimplemented!()
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        Ok(self.0.borrow().get(run_id).cloned().unwrap_or_default())
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        Ok(self.0.borrow().keys().cloned().collect())
    }
    fn subscribe(&self, _: EventListener, _: EventFilter) -> Subscription {
        unimplemented!()
    }
}

/// Another event store, and what is asked of it.
pub struct Watched {
    pub events: Rc<dyn EventStore>,
    pub whole_reads: RefCell<Vec<String>>,
    /// Each ranged read: the run, the range and what came back.
    pub ranges: RefCell<Vec<(String, EventRange, Vec<OrreryEvent>)>>,
    /// Appended once, before the next ranged read.
    pub before_range: RefCell<Option<OrreryEventInput>>,
    /// The run whose first-event read is refused, as a protected store refuses one whose sensitive
    /// history still needs migration.
    pub withheld: RefCell<Option<String>>,
}

impl Watched {
    pub fn new(events: Rc<dyn EventStore>) -> Rc<Self> {
        Rc::new(Watched {
            events,
            whole_reads: RefCell::default(),
            ranges: RefCell::default(),
            before_range: RefCell::default(),
            withheld: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl EventStore for Watched {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.events.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.whole_reads.borrow_mut().push(run_id.to_owned());
        self.events.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.events.read_types(run_id, types).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let first = self.before_range.take();
        if let Some(input) = first {
            self.events.append(input).await?;
        }
        if range.limit == Some(1) && range.matches.is_none() && self.withheld.borrow().as_deref() == Some(run_id) {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "legacy sensitive execution requires explicit migration",
            ));
        }
        let got = self.events.read_range(run_id, range.clone()).await?;
        self.ranges.borrow_mut().push((run_id.to_owned(), range, got.clone()));
        Ok(got)
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.events.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.events.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

/// An artifact store that remembers whose bodies were read, and of which runs the artifacts were listed.
#[derive(Default)]
pub struct Artifacts {
    pub artifacts: InMemoryArtifactStore,
    pub bodies: RefCell<Vec<String>>,
    pub listed: RefCell<Vec<Option<String>>>,
}

#[async_trait(?Send)]
impl ArtifactStore for Artifacts {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        self.artifacts.put(artifact, content).await
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.artifacts.get(id).await
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.bodies.borrow_mut().push(id.to_owned());
        self.artifacts.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.bodies.borrow_mut().push(id.to_owned());
        self.artifacts.bytes(id).await
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.artifacts.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.listed.borrow_mut().push(query.run_id.clone());
        self.artifacts.list(query).await
    }
}

/// Memory stores over these events.
pub fn stores_over(events: Rc<dyn EventStore>, clock: &FakeClock) -> Stores {
    let clock: Rc<dyn Clock> = Rc::new(clock.clone());
    Stores {
        events,
        execution: Rc::new(InMemoryExecutionStore::new()),
        artifacts: Rc::new(InMemoryArtifactStore::default()),
        requests: Rc::new(InMemoryDocumentStore::<Request>::default()),
        work_items: Rc::new(InMemoryDocumentStore::<WorkItem>::default()),
        claims: Rc::new(InMemoryClaimStore::new()),
        leases: Rc::new(InMemoryLeaseStore::new(clock.clone())),
        plan: memory_plan_stores(Some(clock)),
        workflows: Rc::new(InMemoryWorkflowVersionStore::new()),
        tool_telemetry: None,
        media: None,
        memory: None,
        peers: None,
        capabilities: None,
        unit_of_work: None,
        close: None,
    }
}

/// The stores every history test runs over.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Memory,
    File,
    Sqlite,
}

/// Every kind that the TypeScript runs the same tests on.
pub const KINDS: [Kind; 3] = [Kind::Memory, Kind::File, Kind::Sqlite];

pub fn event_store(kind: Kind, dir: &TempWorkspace, clock: &FakeClock) -> Rc<dyn EventStore> {
    let clock = Rc::new(clock.clone());
    match kind {
        Kind::Memory => Rc::new(InMemoryEventStore::new(clock)),
        Kind::File => Rc::new(JsonlEventStore::new(dir.path().to_str().unwrap(), clock, None)),
        Kind::Sqlite => {
            let options = SqliteStoresOptions {
                clock: Some(clock),
                ..SqliteStoresOptions::default()
            };
            sqlite_stores(dir.path().to_str().unwrap(), options).unwrap().events
        }
    }
}

/// An event as TypeScript writes it down.
pub fn event(run_id: &str, kind: &str, payload: Json) -> OrreryEventInput {
    serde_json::from_value(json!({ "type": kind, "runId": run_id, "payload": payload })).unwrap()
}

pub struct ReadOnly {
    pub stores: Rc<Stores>,
    pub clock: Rc<dyn Clock>,
    pub agents: Rc<AgentRegistry>,
    pub workflows: Rc<WorkflowRegistry>,
    pub leases: Vec<HeldRunLease>,
    pub live_sessions: Rc<LiveSessions>,
}

impl ReadOnly {
    /// Over these stores, with no agents, workflows or leases.
    pub fn over(stores: Stores, clock: &FakeClock) -> Self {
        let clock: Rc<dyn Clock> = Rc::new(clock.clone());
        ReadOnly {
            stores: Rc::new(stores),
            agents: Rc::new(AgentRegistry::new(clock.clone())),
            clock,
            workflows: Rc::default(),
            leases: Vec::new(),
            live_sessions: Rc::default(),
        }
    }

    async fn log(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        let events = self.stores.events.read(run_id).await?;
        if events.is_empty() {
            return Err(OrreryError::new(
                ErrorCode::RunNotFound,
                format!("run {run_id} not found"),
            ));
        }
        Ok(events)
    }
}

#[async_trait(?Send)]
impl Orchestrator for ReadOnly {
    fn stores(&self) -> &Rc<Stores> {
        &self.stores
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        &self.clock
    }
    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        reduce_run(&self.log(run_id).await?)
    }
    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        reduce_run_summary(&self.log(run_id).await?)
    }
    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        let live = self.workflows.get(workflow_id).ok().cloned();
        let current = live.clone().filter(|def| def.version == version);
        let kept = self.stores.workflows.get(workflow_id, version).await?.map(Arc::new);
        let found = if stored {
            kept.or(current)
        } else {
            current.or(kept).or(live)
        };
        found.ok_or_else(|| OrreryError::new(ErrorCode::WorkflowNotFound, "no such workflow"))
    }

    async fn validate_start_run(
        &self,
        _: &StartRunOptions,
        _: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        unimplemented!()
    }
    async fn start_run(&self, _: StartRunOptions, _: Option<Rc<GenerationMaterial>>) -> Result<String> {
        unimplemented!()
    }
    async fn run(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn resume(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn cancel(&self, _: &str, _: Option<String>, _: Option<MutationActor>, _: Option<CancelGuard>) -> Result<()> {
        unimplemented!()
    }
    async fn start_checkpoint_attempt(&self, _: CheckpointAttemptOptions) -> Result<String> {
        unimplemented!()
    }
    async fn retire_checkpoint_reservation(&self, _: &str, _: &str) -> Result<()> {
        unimplemented!()
    }
    fn hook_run(&self, _: &str) -> Option<HookAdmittingRun> {
        unimplemented!()
    }
    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        unimplemented!()
    }
    fn peer_write_fence(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn peer_run_holder(&self, _: &str) -> Result<PeerRunHolder> {
        unimplemented!()
    }
    async fn peer_run_status(&self, _: &str) -> Result<PeerRunStatus> {
        unimplemented!()
    }
    async fn peer_artifact_visible(&self, _: &str, _: Option<&str>, _: Option<&str>) -> bool {
        unimplemented!()
    }
}

#[async_trait(?Send)]
impl OrchestratorControl for ReadOnly {
    fn halt(&self) {}
    fn lease_holder(&self) -> &str {
        "test"
    }
    fn live_input(&self) -> Option<Rc<dyn LiveExecution>> {
        None
    }
    fn live_sessions(&self) -> &Rc<LiveSessions> {
        &self.live_sessions
    }
    fn generations(&self) -> Option<Rc<dyn Generations>> {
        None
    }
    fn agents(&self) -> Rc<AgentRegistry> {
        self.agents.clone()
    }
    fn workflows(&self) -> Rc<WorkflowRegistry> {
        self.workflows.clone()
    }
    fn resolve_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
        self.workflows.get(workflow_id).cloned()
    }
    fn runtime_activity(&self) -> Option<Rc<dyn ExecutionActivity>> {
        None
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.stores.events.list_runs().await
    }
    async fn list_run_summaries(&self) -> Result<Vec<RunSummary>> {
        unimplemented!()
    }
    async fn pending_inputs(
        &self,
        run_id: Option<&str>,
        include: Option<IncludeRun>,
    ) -> Result<Vec<HumanInputRequest>> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut waiting = match run_id {
            Some(run_id) => vec![run_id.to_owned()],
            None => self.list_runs().await?,
        };
        waiting.reverse();
        while let Some(id) = waiting.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(include) = &include
                && !include(id.clone()).await?
            {
                continue;
            }
            let Ok(state) = self.get_state(&id).await else {
                continue;
            };
            out.extend(pending_human_inputs(&state).into_iter().cloned());
            if run_id.is_some() {
                waiting.extend(state.steps.values().flat_map(|step| step.child_run_ids.clone()));
            }
        }
        Ok(out)
    }
    async fn list_leases(&self) -> Result<Vec<HeldRunLease>> {
        Ok(self.leases.clone())
    }

    async fn answer(&self, _: AnswerInput) -> Result<HumanInputRequest> {
        unimplemented!()
    }
    async fn review_effect(&self, _: &str, _: &str, _: EffectReviewDecision, _: ReviewOptions) -> Result<RunState> {
        unimplemented!()
    }
    async fn restore_files(&self, _: &str, _: &str, _: RestoreFilesOptions) -> Result<RestoredFiles> {
        unimplemented!()
    }
    async fn list_claims(&self, _: Option<&str>) -> Result<Vec<HeldClaim>> {
        unimplemented!()
    }
    async fn release_claim(&self, _: &str, _: bool) -> Result<HeldClaim> {
        unimplemented!()
    }
    async fn break_lease(&self, _: &str, _: bool, _: bool) -> Result<Vec<HeldRunLease>> {
        unimplemented!()
    }
}

/// A host that only has its configuration.
pub struct Host(pub HostSpec);

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.0
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        unimplemented!()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unimplemented!()
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        unimplemented!()
    }
    fn join_path(&self, _: &[&str]) -> String {
        unimplemented!()
    }
}

/// A caller who may not see some runs.
pub struct Hidden {
    pub runs: Vec<String>,
    pub applied: Cell<bool>,
}

#[async_trait(?Send)]
impl RunListScope for Hidden {
    async fn visible(&self, run_id: &str) -> Result<bool> {
        Ok(!self.runs.iter().any(|hidden| hidden == run_id))
    }
    async fn artifacts_visible(&self, run_id: &str) -> Result<bool> {
        self.visible(run_id).await
    }
    fn set_applied(&self) {
        self.applied.set(true);
    }
}
