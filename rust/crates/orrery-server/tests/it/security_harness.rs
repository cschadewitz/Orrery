//! A token-authenticated daemon over a real orchestrator, with principals that can and cannot see
//! each other's work: the fixture of `security_http` and `security_socket`. From
//! packages/daemon/test/security-harness.ts.
//!
//! Runs are started through `runs.start` by the principals themselves, so ownership is attributed the
//! way it is in production, and each parks at a gate so there is a live decision to authorize. One more
//! run is started on the orchestrator directly: the run a CLI or a pre-authentication daemon would have
//! left, which nobody owns.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use http::Method;
use indexmap::IndexMap;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, MethodTable};
use orrery_base::{Clock, ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::is_terminal;
use orrery_core::template::TemplateRegistry;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{
    EffectReviewDecision, HumanInputRequest, MutationActor, ORRERY_EVENT_SCHEMA, OrreryEvent, OrreryEventInput,
    RunState, RunStatus, RunSummary, WorkflowDefinition,
};
use orrery_plan::work_items::project_work_item_for_run;
use orrery_protocol::DaemonCapability;
use orrery_reads::ReadModel;
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::{AgentRegistry, AgentSession, OpenSessionOptions, WorkflowRegistry};
use orrery_run::orchestrator::{
    AnswerInput, CancelGuard, CheckpointAttemptOptions, HeldClaim, HeldRunLease, HookAdmittingRun, IncludeRun,
    Orchestrator, OrchestratorControl, PeerRunHolder, PeerRunStatus, RestoreFilesOptions, RestoredFiles, ReviewOptions,
    SessionFactory, SessionOrigin, StartRunOptions, ValidatedStart,
};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, methods_for, start_daemon};
use orrery_store::{EventStore, ExecutionInputs, Stores, memory_stores};
use tempfile::TempDir;

use super::support::{Answered, fetch, request};

const GATED: [&str; 3] = ["gated", "other", "secret"];

fn gated(id: &str) -> WorkflowDefinition {
    let text = format!(
        r#"
id: {id}
name: {id}
start: s
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, question: "Ship it?", options: [ship, hold] }}
  shipped: {{ type: end }}
  held: {{ type: end, outcome: failure }}
edges:
  - {{ from: s, to: gate }}
  - {{ from: gate, to: shipped, when: "choice == 'ship'" }}
  - {{ from: gate, to: held }}
"#
    );
    parse_workflow(&text, "gated.yaml").unwrap()
}

/// An event to append, with the defaults of its schema filled in, as every TypeScript store does.
fn event(event_type: &str, run_id: &str, payload: Json) -> OrreryEventInput {
    let event = json!({
        "id": "evt",
        "seq": 0,
        "at": "2026-01-01T00:00:00.000Z",
        "type": event_type,
        "runId": run_id,
        "payload": payload,
    });
    let event: OrreryEvent = ORRERY_EVENT_SCHEMA.read(&event).expect("an event of this type");
    OrreryEventInput::new(event.run_id, event.payload)
}

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// The engine's orchestrator, and what drives the one graph of this fixture.
///
/// Every read is the engine's own. Starting, answering, resuming and cancelling write to the run's log
/// what the TypeScript interpreter writes for this graph (`s`, `gate`, then `shipped` or `held`), so
/// what the daemon reads, authorizes and pushes is the log of a real run. It takes no run lease.
struct Gated(Rc<Engine>);

impl Gated {
    fn new_id(&self, prefix: IdPrefix) -> String {
        new_id_at(prefix, self.0.clock().now().unsigned_abs())
    }

    async fn emit(&self, run_id: &str, event_type: &str, payload: Json) -> Result<()> {
        let input = event(event_type, run_id, payload);
        self.0.stores().events.append(input).await?;
        Ok(())
    }

    async fn begin(&self, run_id: &str, node: (&str, &str), attempt: usize, from: Option<&str>) -> Result<String> {
        let step = self.new_id(IdPrefix::StepRun);
        let mut scheduled = json!({ "stepRunId": step, "nodeId": node.0, "nodeType": node.1, "attempt": attempt });
        if let Some(from) = from {
            scheduled["viaEdge"] = json!({ "from": from });
        }
        self.emit(run_id, "step.scheduled", scheduled).await?;
        self.emit(run_id, "step.started", json!({ "stepRunId": step })).await?;
        Ok(step)
    }

    async fn complete(&self, run_id: &str, step: &str, outcome: Json) -> Result<()> {
        let mut result = json!({ "artifactIds": [], "data": {} });
        for (name, value) in outcome.as_object().into_iter().flatten() {
            result[name] = value.clone();
        }
        let payload = json!({ "stepRunId": step, "result": result });
        self.emit(run_id, "step.completed", payload).await
    }

    /// The token leaves the gate on its edge and ends the run.
    async fn finish(&self, run_id: &str, choice: &str) -> Result<()> {
        let (node, outcome) = match choice {
            "ship" => ("shipped", "success"),
            _ => ("held", "failure"),
        };
        let end = self.begin(run_id, (node, "end"), 1, Some("gate")).await?;
        self.complete(run_id, &end, json!({ "outcome": outcome })).await?;
        self.emit(run_id, "run.completed", json!({ "outcome": outcome }))
            .await?;
        let state = self.0.get_state(run_id).await?;
        project_work_item_for_run(self.0.stores(), &state.run, &self.0.clock().iso_now()).await?;
        Ok(())
    }

    async fn cancel_open_steps(&self, state: &RunState) -> Result<()> {
        for step in state.steps.values() {
            if step.completed_at.is_none() {
                self.emit(&state.run.id, "step.cancelled", json!({ "stepRunId": step.id }))
                    .await?;
            }
        }
        Ok(())
    }

    /// Ask at the gate, or leave it on the answer that is there.
    async fn drive(&self, run_id: &str) -> Result<RunState> {
        let state = self.0.get_state(run_id).await?;
        if is_terminal(&state) {
            return Ok(state);
        }
        let asked = state.steps.values().filter(|step| step.node_id == "gate").count();
        let answer = state.human_inputs.values().find_map(|asked| asked.answer.clone());
        let from = if asked == 0 {
            self.emit(run_id, "run.started", json!({})).await?;
            let start = self.begin(run_id, ("s", "start"), 1, None).await?;
            self.complete(run_id, &start, json!({})).await?;
            Some("s")
        } else {
            self.emit(run_id, "run.resumed", json!({})).await?;
            self.cancel_open_steps(&state).await?;
            None
        };
        let gate = self.begin(run_id, ("gate", "gate"), asked + 1, from).await?;
        if let Some(choice) = answer {
            let decision = json!({ "stepRunId": gate, "choice": choice, "source": "gate:human" });
            self.emit(run_id, "decision.resolved", decision).await?;
            self.complete(run_id, &gate, json!({ "choice": choice })).await?;
            self.finish(run_id, &choice).await?;
        } else {
            let request = self.new_id(IdPrefix::HumanInput);
            let question = json!({
                "stepRunId": gate,
                "requestId": request,
                "kind": "decision",
                "question": "Ship it?",
                "options": [{ "id": "ship", "label": "ship" }, { "id": "hold", "label": "hold" }],
                "context": {},
            });
            self.emit(run_id, "human.requested", question).await?;
            let waiting = json!({ "stepRunId": gate, "on": "human-input", "detail": request });
            self.emit(run_id, "step.waiting", waiting).await?;
            let reason = json!({ "reason": "waiting for a human: Ship it?" });
            self.emit(run_id, "run.paused", reason).await?;
        }
        self.0.get_state(run_id).await
    }

    /// Both associations have to be there, and the item has to be the Request's.
    async fn check_links(&self, request_id: Option<&String>, item_id: Option<&String>) -> Result<()> {
        let refused = |message: &str| Err(OrreryError::new(ErrorCode::RunState, message));
        let stores = self.0.stores();
        if let Some(id) = request_id
            && stores.requests.get(id).await?.is_none()
        {
            return refused("associated Request is unavailable");
        }
        if let Some(id) = item_id {
            let Some(item) = stores.work_items.get(id).await? else {
                return refused("associated work item is unavailable");
            };
            if request_id.is_some_and(|request| *request != item.request_id) {
                return refused("Request and work item associations do not match");
            }
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl Orchestrator for Gated {
    fn stores(&self) -> &Rc<Stores> {
        self.0.stores()
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        self.0.clock()
    }
    async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        self.0.validate_start_run(options, supplied).await
    }
    async fn start_run(&self, options: StartRunOptions, _: Option<Rc<GenerationMaterial>>) -> Result<String> {
        let workflows = self.0.workflows();
        let definition = workflows.get(options.workflow_id.as_deref().unwrap_or_default())?;
        self.check_links(options.request_id.as_ref(), options.work_item_id.as_ref())
            .await?;
        let run_id = self.new_id(IdPrefix::Run);
        let (id, version) = (definition.id.clone(), definition.version.clone());
        self.0.stores().workflows.put(definition).await?;
        let mut created = json!({
            "workflowId": id,
            "workflowVersion": version,
            "workspace": { "hostId": "local", "cwd": "/tmp", "provider": "local" },
            "vars": options.vars.unwrap_or_default(),
            "workflowStored": true,
        });
        if let Some(actor) = &options.actor {
            let inputs = ExecutionInputs::new(vec![], vec![], run_id.clone(), id, version, IndexMap::new());
            self.0.stores().execution.put_inputs(inputs).await?;
            created["actor"] = to_value(actor);
            created["executionInputsStored"] = json!(true);
        }
        if let Some(request) = options.request_id {
            created["requestId"] = json!(request);
        }
        if let Some(item) = options.work_item_id {
            created["workItemId"] = json!(item);
        }
        self.emit(&run_id, "run.created", created).await?;
        Ok(run_id)
    }
    async fn run(&self, run_id: &str) -> Result<RunState> {
        self.drive(run_id).await
    }
    async fn resume(&self, run_id: &str) -> Result<RunState> {
        self.drive(run_id).await
    }
    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        assert!(guard.is_none(), "no test here cancels with a guard");
        let state = self.0.get_state(run_id).await?;
        if is_terminal(&state) {
            return Ok(());
        }
        self.cancel_open_steps(&state).await?;
        let mut cancelled = json!({});
        if let Some(reason) = reason {
            cancelled["reason"] = json!(reason);
        }
        if let Some(actor) = actor {
            cancelled["actor"] = to_value(&actor);
        }
        self.emit(run_id, "run.cancelled", cancelled).await
    }
    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        self.0.start_checkpoint_attempt(options).await
    }
    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()> {
        self.0
            .retire_checkpoint_reservation(source_run_id, attempt_run_id)
            .await
    }
    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.0.get_state(run_id).await
    }
    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        self.0.get_summary(run_id).await
    }
    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        self.0.definition_for(workflow_id, version, stored).await
    }
    fn hook_run(&self, run_id: &str) -> Option<HookAdmittingRun> {
        self.0.hook_run(run_id)
    }
    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        self.0.hook_generations()
    }
    fn peer_write_fence(&self, run_id: &str) -> Result<()> {
        self.0.peer_write_fence(run_id)
    }
    async fn peer_run_holder(&self, run_id: &str) -> Result<PeerRunHolder> {
        self.0.peer_run_holder(run_id).await
    }
    async fn peer_run_status(&self, run_id: &str) -> Result<PeerRunStatus> {
        self.0.peer_run_status(run_id).await
    }
    async fn peer_artifact_visible(&self, artifact_id: &str, run_id: Option<&str>, viewer: Option<&str>) -> bool {
        self.0.peer_artifact_visible(artifact_id, run_id, viewer).await
    }
}

#[async_trait(?Send)]
impl OrchestratorControl for Gated {
    fn lease_holder(&self) -> &str {
        self.0.lease_holder()
    }
    fn live_input(&self) -> Option<Rc<dyn LiveExecution>> {
        OrchestratorControl::live_input(&*self.0)
    }
    fn live_sessions(&self) -> &Rc<LiveSessions> {
        self.0.live_sessions()
    }
    fn generations(&self) -> Option<Rc<dyn Generations>> {
        OrchestratorControl::generations(&*self.0)
    }
    fn agents(&self) -> Rc<AgentRegistry> {
        self.0.agents()
    }
    fn workflows(&self) -> Rc<WorkflowRegistry> {
        self.0.workflows()
    }
    fn resolve_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
        self.0.resolve_definition(workflow_id)
    }
    fn runtime_activity(&self) -> Option<Rc<dyn ExecutionActivity>> {
        OrchestratorControl::runtime_activity(&*self.0)
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.0.list_runs().await
    }
    async fn list_run_summaries(&self) -> Result<Vec<RunSummary>> {
        self.0.list_run_summaries().await
    }
    async fn pending_inputs(
        &self,
        run_id: Option<&str>,
        include: Option<IncludeRun>,
    ) -> Result<Vec<HumanInputRequest>> {
        self.0.pending_inputs(run_id, include).await
    }
    async fn answer(&self, input: AnswerInput) -> Result<HumanInputRequest> {
        let run_id = input.run_id.expect("answer_and_resume names the run");
        let state = self.0.get_state(&run_id).await?;
        let asked = state.human_inputs.get(&input.request_id);
        let Some(asked) = asked.filter(|asked| asked.answer.is_none() && state.run.status == RunStatus::Paused) else {
            let message = format!("no pending human input '{}'", input.request_id);
            return Err(OrreryError::new(ErrorCode::RunState, message));
        };
        let mut answered = json!({
            "stepRunId": asked.step_run_id,
            "requestId": asked.id,
            "answer": input.answer,
        });
        if let Some(note) = input.note {
            answered["note"] = json!(note);
        }
        if let Some(actor) = &input.actor {
            answered["actor"] = to_value(actor);
        }
        self.emit(&run_id, "human.answered", answered).await?;
        let state = self.0.get_state(&run_id).await?;
        let request = state.human_inputs[&input.request_id].clone();
        if let Some(after) = input.after_answer {
            after(request.clone(), state).await?;
        }
        Ok(request)
    }
    async fn review_effect(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        self.0.review_effect(run_id, step_run_id, decision, options).await
    }
    async fn restore_files(
        &self,
        run_id: &str,
        step_run_id: &str,
        options: RestoreFilesOptions,
    ) -> Result<RestoredFiles> {
        self.0.restore_files(run_id, step_run_id, options).await
    }
    async fn list_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        self.0.list_claims(run_id).await
    }
    async fn release_claim(&self, work_item_id: &str, force: bool) -> Result<HeldClaim> {
        self.0.release_claim(work_item_id, force).await
    }
    async fn list_leases(&self) -> Result<Vec<HeldRunLease>> {
        self.0.list_leases().await
    }
    async fn break_lease(&self, run_id: &str, force: bool, descendants: bool) -> Result<Vec<HeldRunLease>> {
        self.0.break_lease(run_id, force, descendants).await
    }
}

/// What a test changes before the daemon starts.
#[derive(Default)]
pub struct Extra {
    pub credentials: Option<CredentialStore>,
    pub revalidate_ms: Option<u64>,
    /// Put around the event store that everything reads.
    pub events: Option<Box<dyn FnOnce(Rc<dyn EventStore>) -> Rc<dyn EventStore>>>,
    /// Answer in place of the daemon's own.
    pub methods: MethodTable,
    pub options: Option<ChangeOptions>,
}

/// What else a test gives the daemon: a workspace, devices, operator sources.
pub type ChangeOptions = Box<dyn FnOnce(&Stores, &Rc<ReadModel>, &mut DaemonOptions)>;

pub struct Tokens {
    pub owner: String,
    pub alice: String,
    pub bob: String,
    pub viewer: String,
    pub narrow: String,
    pub runs_only: String,
}

impl Tokens {
    pub fn all(&self) -> [&str; 6] {
        [
            &self.owner,
            &self.alice,
            &self.bob,
            &self.viewer,
            &self.narrow,
            &self.runs_only,
        ]
    }
}

/// The ids of the credentials that a test names.
pub struct Ids {
    pub alice: String,
}

/// One of each for alice's and bob's parked runs, and for the run nobody owns.
pub struct PerRun {
    pub alice: String,
    pub bob: String,
    pub legacy: String,
}

pub struct Harness {
    pub daemon: DaemonHandle,
    pub clock: FakeClock,
    pub stores: Stores,
    pub orchestrator: Rc<dyn OrchestratorControl>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
    pub tokens: Tokens,
    pub ids: Ids,
    pub runs: PerRun,
    /// The open gate in each run.
    pub gates: PerRun,
    _config: TempDir,
}

/// A scope over every workflow.
fn every_workflow(runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: Grant::All,
        runs,
        plans: None,
    }
}

pub async fn issue(credentials: &CredentialStore, principal: &str, preset: PresetName) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

/// A credential with `permissions` over every workflow.
pub async fn issue_only(
    credentials: &CredentialStore,
    principal: &str,
    permissions: &[Permission],
    runs: RunScope,
) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(every_workflow(runs)),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

pub async fn harness() -> Harness {
    harness_with(Extra::default()).await
}

pub async fn harness_with(extra: Extra) -> Harness {
    let clock = FakeClock::new();
    let shared: Rc<dyn Clock> = Rc::new(clock.clone());
    let mut stores = memory_stores(Some(shared.clone()));
    if let Some(around) = extra.events {
        stores.events = around(stores.events);
    }
    let mut workflows = WorkflowRegistry::default();
    for id in GATED {
        workflows.register(gated(id));
    }
    let mut options = OrchestratorOptions::new(
        stores.clone(),
        Rc::new(AgentRegistry::new(shared.clone())),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.clock = Some(shared.clone());
    options.lease.ttl_ms = Some(120_000);
    let orchestrator: Rc<dyn OrchestratorControl> = Rc::new(Gated(Engine::new(options)));

    let directory = TempDir::new().unwrap();
    let config = ConfigModel::new(ConfigModelOptions {
        config_dir: directory.path().to_str().unwrap().to_owned(),
        generations: None,
        config_file: None,
        permissions_file: None,
        clock: None,
    });
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let control = Rc::new(ControlModel::new(ControlModelOptions {
        orchestrator: orchestrator.clone(),
        reads: reads.clone(),
        generations: None,
        permissions_file: None,
        config: Some(config.clone()),
        clock: None,
    }));

    let credentials = extra
        .credentials
        .unwrap_or_else(|| CredentialStore::in_memory().unwrap());
    let credentials = Rc::new(credentials);
    let ownership = OwnershipStore::in_memory();
    let audit = Rc::new(MemoryAuditSink::default());
    let owner = issue(&credentials, "owner", PresetName::Owner).await;
    let alice = issue(&credentials, "alice", PresetName::Client).await;
    let bob = issue(&credentials, "bob", PresetName::Client).await;
    let viewer = issue(&credentials, "viewer", PresetName::Viewer).await;
    let narrow = IssueOptions {
        principal: "narrow".to_owned(),
        preset: Some(PresetName::Client),
        scope: Some(ResourceScope {
            workflows: Grant::Only(vec!["gated".to_owned()]),
            ..every_workflow(RunScope::Owned)
        }),
        ..IssueOptions::default()
    };
    let narrow = credentials.issue(narrow).await.unwrap();
    let runs_only = issue_only(&credentials, "alice", &[Permission::RunsRead], RunScope::Owned).await;

    let engine = EngineSource::new(orchestrator.clone());
    let capabilities = vec![
        DaemonCapability::RunsRead,
        DaemonCapability::RunsSubscribe,
        DaemonCapability::RunsControl,
    ];
    let sources = || {
        let mut sources = MethodSources::new("0.0.0-security", capabilities.clone());
        sources.store_dir = Some("/srv/store".to_owned());
        sources.deployment = Some(from_value(deployment()).unwrap());
        sources.reads = Some(reads.clone());
        sources.control = Some(control.clone());
        sources.config = Some(config.clone());
        sources.source = Some(engine.clone());
        sources
    };
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        audit: Some(audit.clone()),
        revalidate_ms: extra.revalidate_ms,
        ..TokenAuthOptions::new(credentials.clone(), ownership.clone(), engine.clone())
    });
    let mut options = DaemonOptions::new(sources(), auth);
    if !extra.methods.is_empty() {
        let mut methods = methods_for(&Rc::new(sources()));
        methods.extend(extra.methods);
        options.methods = Some(methods);
    }
    if let Some(change) = extra.options {
        change(&stores, &reads, &mut options);
    }
    let daemon = start_daemon(options).await.unwrap();

    let alice_run = started(&daemon, &alice.token, "gated").await;
    let bob_run = started(&daemon, &bob.token, "gated").await;
    let direct = StartRunOptions {
        workflow_id: Some("other".to_owned()),
        ..StartRunOptions::default()
    };
    let legacy = orchestrator.start_run(direct, None).await.unwrap();
    orchestrator.run(&legacy).await.unwrap();
    let gates = PerRun {
        alice: gate_of(&*orchestrator, &alice_run).await,
        bob: gate_of(&*orchestrator, &bob_run).await,
        legacy: gate_of(&*orchestrator, &legacy).await,
    };

    Harness {
        daemon,
        clock,
        stores,
        orchestrator,
        credentials,
        ownership,
        audit,
        tokens: Tokens {
            owner: owner.token,
            alice: alice.token,
            bob: bob.token,
            viewer: viewer.token,
            narrow: narrow.token,
            runs_only: runs_only.token,
        },
        ids: Ids {
            alice: alice.credential.id,
        },
        runs: PerRun {
            alice: alice_run,
            bob: bob_run,
            legacy,
        },
        gates,
        _config: directory,
    }
}

/// How this daemon says it was installed.
pub fn deployment() -> Json {
    json!({
        "kind": "managed",
        "adapter": "/opt/orrery/orrery-release.py",
        "manifest": "/etc/orrery/deployment.json",
        "ring": "preview",
    })
}

async fn started(daemon: &DaemonHandle, token: &str, workflow_id: &str) -> String {
    let answered = post(
        daemon,
        Some(token),
        "runs.start",
        json!({ "workflowId": workflow_id }),
        &[],
    )
    .await;
    let body = answered.json();
    assert_eq!(body["ok"], json!(true), "runs.start failed: {body:?}");
    body["result"]["runId"].as_str().unwrap().to_owned()
}

/// The question that `run_id` waits for.
pub async fn gate_of(orchestrator: &dyn OrchestratorControl, run_id: &str) -> String {
    orchestrator.pending_inputs(Some(run_id), None).await.unwrap()[0]
        .id
        .clone()
}

/// `POST /rpc`, with request id 7.
async fn post(
    daemon: &DaemonHandle,
    token: Option<&str>,
    method: &str,
    params: Json,
    headers: &[(&str, &str)],
) -> Answered {
    let bearer = token.map(|token| format!("Bearer {token}"));
    let mut all = vec![("content-type", "application/json")];
    all.extend(bearer.as_deref().map(|bearer| ("authorization", bearer)));
    all.extend(headers);
    let body = stringify(&request(7, method, params));
    fetch(daemon, Method::POST, "/rpc", &all, &body).await
}

impl Harness {
    pub async fn send(&self, token: Option<&str>, method: &str, params: Json, headers: &[(&str, &str)]) -> Answered {
        post(&self.daemon, token, method, params, headers).await
    }

    /// The envelope that answers `method`.
    pub async fn rpc(&self, token: &str, method: &str, params: Json) -> Json {
        self.send(Some(token), method, params, &[]).await.json()
    }

    pub async fn status_of(&self, run_id: &str) -> RunStatus {
        self.orchestrator.get_state(run_id).await.unwrap().run.status
    }

    /// Append an event straight to the store, and get its `seq`.
    pub async fn append(&self, event_type: &str, run_id: &str, payload: Json) -> i64 {
        let input = event(event_type, run_id, payload);
        self.stores.events.append(input).await.unwrap().seq
    }

    /// The audit log, as it is written.
    pub fn audited(&self) -> Vec<Json> {
        let records = self.audit.records.borrow();
        records.iter().map(to_value).collect()
    }

    pub fn clock_now(&self) -> String {
        self.clock.iso_now()
    }

    pub async fn close(&self) {
        self.daemon.close().await.unwrap();
    }

    /// An artifact in `run_id`, put straight into the store.
    pub async fn put_artifact(&self, id: &str, run_id: &str, body: &str) {
        let artifact = json!({
            "id": id,
            "kind": "spec",
            "name": "spec",
            "path": format!("/tmp/{id}.md"),
            "mediaType": "text/markdown",
            "contentHash": sha256(body),
            "size": body.len(),
            "version": 1,
            "producedBy": { "runId": run_id, "stepRunId": format!("{run_id}-step"), "agentId": "claude" },
            "parents": [],
            "data": {},
            "createdAt": "1970-01-01T00:00:00.000Z",
        });
        let artifact = from_value(artifact).unwrap();
        let content = body.as_bytes().to_vec();
        self.stores.artifacts.put(artifact, content).await.unwrap();
    }

    /// Real JSON-object artifact, including the parsed data carried by `artifact.recorded`.
    pub async fn record_json_artifact(&self, id: &str) -> i64 {
        let data = json!({ "secret": "private-json-value" });
        let body = stringify(&data);
        let artifact = json!({
            "id": id,
            "kind": "report",
            "name": "report",
            "path": format!("/tmp/{id}.json"),
            "mediaType": "application/json",
            "contentHash": sha256(&body),
            "size": 30,
            "version": 1,
            "producedBy": { "runId": self.runs.alice, "stepRunId": "artifact-step" },
            "parents": [],
            "data": data,
            "createdAt": self.clock.iso_now(),
        });
        let stored = from_value(artifact.clone()).unwrap();
        self.stores.artifacts.put(stored, body.into_bytes()).await.unwrap();
        let payload = json!({ "stepRunId": "artifact-step", "artifact": artifact });
        self.append("artifact.recorded", &self.runs.alice, payload).await
    }

    /// Attach a real artifact to alice's pending gate, so `inputs.list` must project its metadata.
    pub async fn record_gate_artifact(&self, id: &str) {
        self.record_json_artifact(id).await;
        let run_id = &self.runs.alice;
        let waiting = self.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        let gate = waiting.iter().find(|input| input.id == self.gates.alice).unwrap();
        let payload = json!({ "stepRunId": gate.step_run_id, "artifactIds": [id] });
        self.append("step.inputs", run_id, payload).await;
    }
}

/// `inputs.list` as answered to a caller that reads artifacts, and to one of the same `runs` that does
/// not: the second is the first without a trace of the artifact that [`Harness::record_gate_artifact`]
/// put at alice's gate.
pub fn assert_gate_metadata_withheld(h: &Harness, runs: RunScope, positive: &Json, negative: &Json) {
    assert_eq!(positive["ok"], json!(true));
    let result = &positive["result"];
    let waiting = match runs {
        RunScope::Owned => 1,
        RunScope::All => 3,
    };
    assert_eq!(result["waiting"], json!(waiting));
    let inputs = result["inputs"].as_array().unwrap();
    let mine = inputs.iter().find(|input| input["id"] == json!(h.gates.alice)).unwrap();
    let shown = mine["artifacts"].as_array().unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["id"], json!("gate-secret"));
    assert_eq!(shown[0]["name"], json!("report"));
    assert_eq!(shown[0]["path"], json!("/tmp/gate-secret.json"));
    assert_eq!(shown[0]["mediaType"], json!("application/json"));
    assert_eq!(shown[0]["size"], json!(30));

    assert_eq!(negative["ok"], json!(true));
    let mut without = result.clone();
    for input in without["inputs"].as_array_mut().unwrap() {
        input["artifacts"] = json!([]);
    }
    assert_eq!(negative["result"], without);
    assert!(!stringify(&negative["result"]).contains("gate-secret"));
}
