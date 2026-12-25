//! An orchestrator that only reads, over in-memory stores.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::method::RunListScope;
use orrery_base::{Clock, ErrorCode, FakeClock, Listeners, OrreryError, Result, Subscription};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, ExecOptions, ExecResult, HostFileSystem, SpawnAgentOptions,
};
use orrery_core::events::{pending_human_inputs, reduce_run, reduce_run_summary};
use orrery_model::{AgentSpec, HostSpec, OrreryEvent, OrreryEventInput};
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::*;
use orrery_run::orchestrator::*;
use orrery_store::*;

/// The logs of a store, as recorded. It counts what is read.
#[derive(Default)]
pub struct Events {
    pub runs: RefCell<IndexMap<String, Vec<OrreryEvent>>>,
    pub whole_reads: RefCell<Vec<String>>,
    pub type_reads: RefCell<Vec<String>>,
    pub ranges: RefCell<Vec<(String, EventRange)>>,
    /// Runs once before the next ranged read.
    pub before_range: RefCell<Option<Box<dyn FnOnce(&Events)>>>,
}

impl Events {
    pub fn add(&self, event: OrreryEvent) {
        self.runs
            .borrow_mut()
            .entry(event.run_id.clone())
            .or_default()
            .push(event);
    }

    fn log(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.runs.borrow().get(run_id).cloned().unwrap_or_default()
    }
}

#[async_trait(?Send)]
impl EventStore for Events {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let seq = self.log(&input.run_id).len() as i64;
        let event = OrreryEvent {
            id: format!("evt-{}-{seq}", input.run_id),
            seq,
            run_id: input.run_id,
            at: "2026-03-01T09:00:00.000Z".to_owned(),
            payload: input.payload,
            execution_payload_ref: input.execution_payload_ref,
            journal: input.journal,
        };
        self.add(event.clone());
        Ok(event)
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.whole_reads.borrow_mut().push(run_id.to_owned());
        Ok(self.log(run_id))
    }

    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.type_reads.borrow_mut().push(run_id.to_owned());
        let mut events = self.log(run_id);
        events.retain(|event| types.contains(&event.event_type()));
        Ok(events)
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let before = self.before_range.borrow_mut().take();
        if let Some(before) = before {
            before(self);
        }
        self.ranges.borrow_mut().push((run_id.to_owned(), range.clone()));
        tokio::task::yield_now().await;
        // The memory store's own answer.
        let store = Logged(self.log(run_id));
        store.read_range(run_id, range).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        Ok(self.log(run_id).last().map(|event| event.seq))
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        Ok(self.runs.borrow().keys().cloned().collect())
    }

    fn subscribe(&self, _: EventListener, _: EventFilter) -> Subscription {
        Listeners::<()>::default().subscribe(|_| {})
    }
}

/// One log, for the ranged read every store has by default.
struct Logged(Vec<OrreryEvent>);

#[async_trait(?Send)]
impl EventStore for Logged {
    async fn append(&self, _: OrreryEventInput) -> Result<OrreryEvent> {
        unreachable!()
    }
    async fn read(&self, _: &str) -> Result<Vec<OrreryEvent>> {
        Ok(self.0.clone())
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        unreachable!()
    }
    fn subscribe(&self, _: EventListener, _: EventFilter) -> Subscription {
        unreachable!()
    }
}

pub fn memory_stores(events: Rc<Events>, clock: &FakeClock) -> Stores {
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
        memory: None,
        peers: None,
        capabilities: None,
        unit_of_work: None,
        close: None,
    }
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
