//! `packages/daemon/test/runtime-integration.test.ts`: what a daemon over a real orchestrator admits, whom it
//! names for it, and when it writes a standing permission.
//!
//! The TypeScript registers workflows while the daemon runs. The registry of the Rust engine does not change, so
//! all of them are there from the start, and where a definition is edited a second daemon serves the edited one
//! over the same stores. Its spies are here wrappers of the workspace provider, the event log and the live
//! execution.
//!
//! "recovers from an ownership persistence failure after a later durable write succeeds" is about the ownership
//! store alone: it is `ownership_recovery` of crates/orrery-auth/tests/it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_base::{
    AbortSignal, ErrorCode, Json, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Subscription, json,
    system_clock,
};
use orrery_config::workflow_inputs::WorkflowInputsModel;
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, ToolCallUpdate};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{
    MutationActor, OrreryEvent, OrreryEventInput, OrreryEventType, RunState, RunStatus, WorkflowDefinition, Workspace,
};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_reads::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::live_input::{Execute, ExecutionResumeAuthority, LiveExecution, LiveHumanInput, LiveInputState};
use orrery_run::orchestrator::{
    AnswerInput, Orchestrator as _, OrchestratorControl as _, StartRunOptions, run_lease_resource,
};
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_run::workspace::{LocalWorkspaceProvider, ProvisionInput, WorkspaceProvider};
use orrery_server::{DaemonHandle, start_daemon};
use orrery_store::{
    EventFilter, EventJournal, EventListener, EventObservations, EventRange, EventStore, EventSync, LeaseRequest,
    Stores, memory_stores,
};
use orrery_testkit::{TempWorkspace, assert_includes};
use pretty_assertions::assert_eq;
use tokio::sync::Barrier;
use tokio::time::timeout;

use crate::asking_agent::{AskingAgent, Waiting, asking_options, driving, payloads, token_daemon};
use crate::harness::{rpc, scope};
use crate::security_harness::issue;
use crate::support::{Client, run};

const HOUR_MS: i64 = 60 * 60 * 1000;

fn definition(id: &str, version: &str, minimum: i64) -> WorkflowDefinition {
    let source = format!(
        r#"
id: {id}
version: "{version}"
name: {id}
inputSchema: {{ fields: {{ count: {{ type: integer, required: true, minimum: {minimum} }} }} }}
start: s
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, question: "Ship?", options: [ship, hold] }}
  e: {{ type: end }}
edges: [{{ from: s, to: gate }}, {{ from: gate, to: e }}]
"#
    );
    parse_workflow(&source, "typed.yaml").unwrap()
}

/// One step of this type and `with`, then the end.
fn one_step(id: &str, step: &str) -> WorkflowDefinition {
    let source = format!(
        r"
id: {id}
name: {id}
start: work
nodes: {{ work: {{ {step} }}, end: {{ type: end }} }}
edges: [{{ from: work, to: end }}]
"
    );
    parse_workflow(&source, "step.yaml").unwrap()
}

/// `new LocalWorkspaceProvider(dir)`, watched.
struct Provider {
    inner: LocalWorkspaceProvider,
    provisioned: Cell<usize>,
    /// Done once, inside the next start.
    meanwhile: RefCell<Option<LocalBoxFuture<'static, ()>>>,
}

#[async_trait(?Send)]
impl WorkspaceProvider for Provider {
    fn name(&self) -> &str {
        self.inner.name()
    }

    async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        self.provisioned.set(self.provisioned.get() + 1);
        let meanwhile = self.meanwhile.take();
        if let Some(meanwhile) = meanwhile {
            meanwhile.await;
        }
        self.inner.provision(input).await
    }
}

/// The event log, with what a case makes of it.
struct Log {
    inner: Rc<dyn EventStore>,
    /// `Some`: the next two reads of a run's sessions go on together.
    together: RefCell<Option<Rc<Barrier>>>,
    /// An accepted answer cannot be written.
    refuses_answers: Cell<bool>,
}

#[async_trait(?Send)]
impl EventStore for Log {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn observations(&self) -> Option<&dyn EventObservations> {
        self.inner.observations()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.inner.journal()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        if self.refuses_answers.get() && input.payload.event_type() == OrreryEventType::HumanAnswered {
            return Err(OrreryError::plain("fixture append failed"));
        }
        self.inner.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        let events = self.inner.read_types(run_id, types).await;
        let together = self.together.borrow().clone();
        if let (Some(together), [OrreryEventType::AgentSessionOpened]) = (together, types) {
            let both = timeout(Duration::from_secs(5), together.wait()).await;
            self.together.take();
            both.expect("a second read");
        }
        events
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.inner.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

type OnDrive = Box<dyn Fn(&str)>;

/// Live execution that nobody's authority ends, with a look at when a run is driven and resumed.
struct Live {
    port: Rc<LiveHumanInput>,
    /// Told each run as its interpreter starts, before a step of it.
    on_drive: RefCell<Option<OnDrive>>,
    /// How often the control model resumed a run.
    resumes: Cell<usize>,
}

#[async_trait(?Send)]
impl LiveExecution for Live {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }
    fn execution_signal(&self, _: &str) -> AbortSignal {
        AbortSignal::never()
    }
    async fn prepare_execution(&self, run_id: &str) -> Result<()> {
        if let Some(on_drive) = &*self.on_drive.borrow() {
            on_drive(run_id);
        }
        Ok(())
    }
    async fn with_resume_authority(
        &self,
        _: &str,
        _: Option<Rc<dyn ExecutionResumeAuthority>>,
        operation: Execute<'_>,
    ) -> Result<RunState> {
        self.resumes.set(self.resumes.get() + 1);
        operation().await
    }
}

/// The step `custom:wait`: says that it runs, and runs until its run is cancelled.
struct Wait(Resolver<()>);

#[async_trait(?Send)]
impl NodeExecutor for Wait {
    fn node_type(&self) -> &'static str {
        "custom:wait"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        self.0.resolve(());
        let reason = ctx.signal().wait().await;
        Err(OrreryError::new(ErrorCode::Cancelled, reason.to_js_string()))
    }
}

/// What there is without a daemon, and stays when a second one follows the first.
struct Parts {
    dir: TempWorkspace,
    stores: Stores,
    log: Rc<Log>,
    provider: Rc<Provider>,
    live: Rc<Live>,
    agent: Rc<AskingAgent>,
    wait: Rc<Wait>,
    /// Settles when a step `custom:wait` runs.
    waits: Promise<()>,
    /// How often a definition was looked up to validate inputs, which is the first thing that does.
    validations: Rc<Cell<usize>>,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    owner: String,
    viewer: String,
    client: String,
}

impl Parts {
    async fn new() -> Self {
        let dir = TempWorkspace::new();
        let mut stores = memory_stores(None);
        let log = Rc::new(Log {
            inner: stores.events.clone(),
            together: RefCell::new(None),
            refuses_answers: Cell::new(false),
        });
        stores.events = log.clone();
        let provider = Provider {
            inner: LocalWorkspaceProvider::new(dir.path().to_str().unwrap()),
            provisioned: Cell::new(0),
            meanwhile: RefCell::new(None),
        };
        let live = Live {
            port: Rc::new(LiveHumanInput::new("integration-boot").unwrap()),
            on_drive: RefCell::new(None),
            resumes: Cell::new(0),
        };
        let options = vec![
            PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
            PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
        ];
        let edit = ToolCallUpdate::new("tool")
            .with_title("Edit a.ts")
            .with_kind("edit")
            .with("locations", json!([{ "path": dir.join("a.ts") }]));
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let owner = issue(&credentials, "owner", PresetName::Owner).await.token;
        let viewer = issue(&credentials, "viewer", PresetName::Viewer).await.token;
        let client = IssueOptions {
            principal: "client".to_owned(),
            preset: Some(PresetName::Client),
            scope: Some(scope(Some(&["typed"]))),
            ..IssueOptions::default()
        };
        let (waits, waiting) = Promise::with_resolver();
        Parts {
            stores,
            log,
            provider: Rc::new(provider),
            live: Rc::new(live),
            agent: AskingAgent::new(edit, options),
            wait: Rc::new(Wait(waiting)),
            waits,
            validations: Rc::default(),
            client: credentials.issue(client).await.unwrap().token,
            credentials,
            ownership: OwnershipStore::in_memory(),
            owner,
            viewer,
            dir,
        }
    }

    fn permissions_file(&self) -> String {
        self.dir.join("orrery.permissions.json").to_str().unwrap().to_owned()
    }

    fn orchestrator(&self, typed: WorkflowDefinition) -> Rc<Orchestrator> {
        let workflows = [
            typed,
            definition("hidden", "1", 1),
            one_step("permission", "type: agent, agent: builder, prompt: Edit a.ts"),
            one_step("active", "type: custom:wait"),
        ];
        let executors = builtin_executors();
        executors.register(self.wait.clone());
        Orchestrator::new(OrchestratorOptions {
            executors: Some(Rc::new(executors)),
            workspace_provider: Some(self.provider.clone()),
            human_input: Some(Rc::new(PausingHumanInput)),
            live_input: Some(self.live.clone()),
            ..asking_options(&self.stores, workflows, &self.agent)
        })
    }

    fn workflow_inputs(&self, orchestrator: &Rc<Orchestrator>) -> WorkflowInputsModel {
        let (orchestrator, validations) = (orchestrator.clone(), self.validations.clone());
        WorkflowInputsModel::new(Rc::new(move |id, version| {
            validations.set(validations.get() + 1);
            let orchestrator = orchestrator.clone();
            Box::pin(async move { orchestrator.select_definition(&id, version.as_deref(), None).await })
        }))
    }

    /// A daemon that serves this definition of `typed`.
    async fn serve(self, typed: WorkflowDefinition) -> Fixture {
        let orchestrator = self.orchestrator(typed);
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let control = ControlModel::new(ControlModelOptions {
            orchestrator: orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: Some(self.permissions_file()),
            config: None,
            clock: None,
        });
        let mut options = token_daemon(&orchestrator, &reads, control, &self.credentials, &self.ownership);
        options.sources.workflow_inputs = Some(Rc::new(self.workflow_inputs(&orchestrator)));
        options.sources.live_inputs = Some(self.live.port.clone());
        let daemon = start_daemon(options).await.unwrap();
        Fixture {
            parts: self,
            orchestrator,
            reads,
            daemon,
        }
    }
}

struct Fixture {
    parts: Parts,
    orchestrator: Rc<Orchestrator>,
    reads: Rc<ReadModel>,
    daemon: DaemonHandle,
}

impl std::ops::Deref for Fixture {
    type Target = Parts;

    fn deref(&self) -> &Parts {
        &self.parts
    }
}

impl Fixture {
    async fn new() -> Self {
        Parts::new().await.serve(definition("typed", "1", 1)).await
    }

    /// `workflows.register(definition)` for an edited `typed`.
    async fn redefined(self, typed: WorkflowDefinition) -> Self {
        self.daemon.close().await.unwrap();
        self.parts.serve(typed).await
    }

    /// One call, and its envelope.
    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc(&self.daemon, Some(token), method, params).await.json()
    }

    /// One call that is accepted, and its result.
    async fn result(&self, token: &str, method: &str, params: Json) -> Json {
        accepted(self.call(token, method, params).await)
    }

    async fn answer(&self, params: Json) -> Json {
        self.call(&self.owner, "inputs.answer", params).await
    }

    /// `runs.start` of `typed` with this count, and the run's id.
    async fn start(&self, token: &str, count: i64) -> String {
        let params = json!({ "workflowId": "typed", "vars": { "count": count } });
        text(&self.result(token, "runs.start", params).await["runId"])
    }

    /// A start on the orchestrator itself, as the CLI makes one in its own process.
    async fn start_directly(&self, workflow: &str, vars: Json) -> String {
        start_directly(&self.orchestrator, workflow, vars).await
    }

    async fn events(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.stores.events.read(run_id).await.unwrap()
    }

    async fn payloads(&self, run_id: &str, event_type: OrreryEventType) -> Vec<Json> {
        payloads(&self.stores, run_id, event_type).await
    }

    async fn open_gates(&self, run_id: &str) -> Vec<String> {
        let open = self.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        open.into_iter().map(|request| request.id).collect()
    }

    /// The standing permissions as they were saved. `None`: nothing was written.
    fn saved(&self) -> Option<Json> {
        match std::fs::read_to_string(self.permissions_file()) {
            Ok(text) => Some(parse(&text).unwrap()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("{error}"),
        }
    }

    /// The rules of the one agent that has some.
    fn saved_rules(&self) -> Vec<Json> {
        let saved = self.saved().expect("a permissions file");
        let agents = saved["agents"].as_object().unwrap();
        agents.values().next().unwrap()["rules"].as_array().unwrap().clone()
    }

    fn state(&self, live: &Waiting) -> LiveInputState {
        live.state(&self.live.port)
    }

    /// A run whose agent waits for a permission.
    async fn permission_gate(&self) -> Waiting {
        let run_id = self.start_directly("permission", json!({})).await;
        Waiting::on(&self.orchestrator, &self.reads, &run_id).await
    }

    /// Nothing was answered and nothing was written: the question is still open.
    async fn assert_untouched(&self, live: &Waiting) {
        assert_eq!(self.saved(), None);
        assert_eq!(self.state(live), LiveInputState::Pending);
        self.agent.assert_answered(&[]);
        let answered = self.payloads(&live.run_id, OrreryEventType::HumanAnswered).await;
        assert_eq!(answered, [Json::Null; 0]);
    }

    async fn assert_not_resumed(&self, live: &Waiting) {
        assert_eq!(self.live.resumes.get(), 0);
        let resumed = self.payloads(&live.run_id, OrreryEventType::RunResumed).await;
        assert_eq!(resumed, [Json::Null; 0]);
    }
}

async fn start_directly(orchestrator: &Orchestrator, workflow: &str, vars: Json) -> String {
    let options = StartRunOptions {
        workflow_id: Some(workflow.to_owned()),
        vars: vars.as_object().cloned(),
        ..StartRunOptions::default()
    };
    orchestrator.start_run(options, None).await.unwrap()
}

#[track_caller]
fn accepted(mut reply: Json) -> Json {
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].take()
}

/// Why a call was refused.
#[track_caller]
fn refused(reply: &Json) -> &str {
    assert_eq!(reply["ok"], false, "{reply}");
    reply["error"]["code"].as_str().unwrap()
}

fn text(value: &Json) -> String {
    value.as_str().unwrap().to_owned()
}

fn with(mut params: Json, name: &str, value: Json) -> Json {
    params[name] = value;
    params
}

fn without_resume(mut params: Json) -> Json {
    params.as_object_mut().unwrap().shift_remove("resume");
    params
}

/// The reference of the rule that the question showed for this decision.
fn preview(live: &Waiting, decision: &str) -> String {
    text(&to_value(&live.input.standing)[decision]["ref"])
}

fn always(live: &Waiting, decision: &str) -> Json {
    json!({ "decision": decision, "previewRef": preview(live, decision) })
}

/// The option, and the standing rule of this decision as it was shown.
fn answer_always(live: &Waiting, option: &str, decision: &str) -> Json {
    with(live.answer(option), "always", always(live, decision))
}

fn edit_rule(decision: &str) -> Json {
    json!({ "match": { "kind": "edit", "path": "a.ts" }, "decision": decision })
}

fn command_rules(command: &str) -> Json {
    json!([{ "match": { "kind": "execute", "command": command }, "decision": "deny" }])
}

/// Runs a case over its own daemon.
fn with_daemon(case: impl AsyncFnOnce(&Fixture)) {
    run(Box::pin(async {
        let h = Fixture::new().await;
        case(&h).await;
        h.live.port.close();
        h.daemon.close().await.unwrap();
    }));
}

/// Runs a case in which the agent asks to edit `a.ts`.
fn asked_to_edit(case: impl AsyncFnOnce(&Fixture, &Waiting)) {
    with_daemon(async |h| {
        let live = h.permission_gate().await;
        case(h, &live).await;
        live.close(&h.live.port).await;
    });
}

mod authorized_typed_launch_admission {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn authenticates_and_authorizes_before_input_validation_or_workflow_discovery() {
        with_daemon(async |h| {
            const METHOD: &str = "workflows.validateInputs";
            let params = |id: &str| json!({ "workflowId": id, "vars": {} });
            let nobody = rpc(&h.daemon, None, METHOD, params("typed")).await.json();
            assert_eq!(refused(&nobody), "AUTH_REQUIRED");
            let viewer = h.call(&h.viewer, METHOD, json!({ "vars": "malformed" })).await;
            assert_eq!(refused(&viewer), "AUTH_FORBIDDEN");
            let hidden = h.call(&h.client, METHOD, params("hidden")).await;
            let absent = h.call(&h.client, METHOD, params("absent")).await;
            assert_eq!(refused(&hidden), "WORKFLOW_NOT_FOUND");
            let unnamed = |reply: &Json, id: &str| stringify(&reply["error"]).replace(id, "ID");
            assert_eq!(unnamed(&hidden, "hidden"), unnamed(&absent, "absent"));
            assert_eq!(h.validations.get(), 0);
            let allowed = json!({ "workflowId": "typed", "vars": { "count": 3 } });
            h.result(&h.client, METHOD, allowed).await;
            assert_eq!(h.validations.get(), 1);

            let hello = json!({ "client": "test", "protocol": { "major": PROTOCOL_VERSION.major, "minor": 0 } });
            for (token, offered) in [(&h.client, true), (&h.viewer, false)] {
                let hello = h.result(token, "hello", hello.clone()).await;
                for list in ["methods", "capabilities"] {
                    let names = hello[list].as_array().unwrap();
                    assert_eq!(names.contains(&json!(METHOD)), offered, "{list}: {names:?}");
                }
            }
        });
    }

    /// #365.
    #[test]
    fn records_verified_actors_on_start_answer_and_cancellation_rather_than_trusting_rpc_fields() {
        with_daemon(async |h| {
            let forged = json!({ "principalId": "forged" });
            let start = json!({ "workflowId": "typed", "vars": { "count": 3 }, "actor": forged });
            let run_id = text(&h.result(&h.client, "runs.start", start).await["runId"]);
            let gate = &h.open_gates(&run_id).await[0];
            let answer = json!({
                "runId": run_id, "requestId": gate, "optionId": "ship", "resume": false, "actor": forged,
            });
            accepted(h.answer(answer).await);
            let cancel = json!({ "runId": run_id, "actor": forged });
            h.result(&h.client, "runs.cancel", cancel).await;

            // #365: the public log names the principal and never the credential it used.
            for (event_type, principal) in [
                (OrreryEventType::RunCreated, "client"),
                (OrreryEventType::HumanAnswered, "owner"),
                (OrreryEventType::RunCancelled, "client"),
            ] {
                let payloads = h.payloads(&run_id, event_type).await;
                assert_eq!(
                    payloads[0]["actor"],
                    json!({ "principalId": principal }),
                    "{event_type:?}"
                );
            }
            let log = stringify(&h.events(&run_id).await);
            let credentials = h.credentials.list();
            assert!(!credentials.is_empty());
            let ids = credentials.iter().map(|credential| credential.id.as_str());
            for private in ids.chain(["forged", "credentialId"]) {
                assert!(!log.contains(private), "{private} is in {log}");
            }
            // runs.get says who started and who cancelled it, for the owner and for the client itself.
            for token in [&h.owner, &h.client] {
                let got = h.result(token, "runs.get", json!({ "runId": run_id })).await;
                let client = json!({ "principalId": "client" });
                assert_includes(&got["run"], json!({ "startedBy": client, "cancelledBy": client }));
            }

            // The CLI in process records nobody rather than a guess.
            let local = h.start_directly("typed", json!({ "count": 1 })).await;
            h.orchestrator.run(&local).await.unwrap();
            let answer = AnswerInput {
                request_id: h.open_gates(&local).await.remove(0),
                answer: "ship".to_owned(),
                run_id: Some(local.clone()),
                ..AnswerInput::default()
            };
            h.orchestrator.answer(answer).await.unwrap();
            let done = Some("done".to_owned());
            h.orchestrator.cancel(&local, done, None, None).await.unwrap();
            let events = h.events(&local).await;
            assert_eq!(events.last().unwrap().event_type(), OrreryEventType::RunCancelled);
            for event in &events {
                assert_eq!(to_value(event)["payload"].get("actor"), None);
            }
            let got = h.result(&h.owner, "runs.get", json!({ "runId": local })).await;
            assert_eq!(got["run"]["id"], json!(local));
            assert_eq!(got["run"].get("startedBy"), None);
        });
    }

    #[test]
    fn attributes_two_concurrent_starts_of_one_workflow_to_the_principal_that_made_each_365() {
        with_daemon(async |h| {
            let (by_client, by_owner) = tokio::join!(h.start(&h.client, 1), h.start(&h.owner, 2));
            assert_ne!(by_client, by_owner);
            for (principal, run_id) in [("client", &by_client), ("owner", &by_owner)] {
                let actor = json!({ "principalId": principal });
                let first = EventRange {
                    limit: Some(1),
                    ..EventRange::default()
                };
                let created = to_value(&h.stores.events.read_range(run_id, first).await.unwrap()[0]);
                assert_eq!(created["type"], "run.created");
                assert_eq!(created["payload"]["actor"], actor);
                assert_eq!(h.ownership.owner(run_id).unwrap().as_deref(), Some(principal));
                let got = h.result(&h.owner, "runs.get", json!({ "runId": run_id })).await;
                assert_eq!(got["run"]["startedBy"], actor);
            }
            // The client sees its own run and not the owner's.
            h.result(&h.client, "runs.get", json!({ "runId": by_client })).await;
            let other = h.call(&h.client, "runs.get", json!({ "runId": by_owner })).await;
            assert_eq!(refused(&other), "RUN_NOT_FOUND");
        });
    }

    #[test]
    fn uses_the_same_protected_preflight_contract_over_websocket() {
        with_daemon(async |h| {
            let offered = format!("orrery.v1, orrery.bearer.{}", h.client);
            let mut socket = Client::open_with(&h.daemon, &[("sec-websocket-protocol", &offered)]).await;
            let good = json!({ "workflowId": "typed", "vars": { "count": 3 } });
            let good = accepted(socket.call("workflows.validateInputs", good).await);
            assert_eq!(good["validation"]["ok"], true);
            assert_eq!(good.get("vars"), None);
            let hidden = json!({ "workflowId": "hidden", "vars": {} });
            let denied = socket.call("workflows.validateInputs", hidden).await;
            assert_eq!(refused(&denied), "WORKFLOW_NOT_FOUND");
            let invalid = json!({ "workflowId": "typed", "vars": { "count": "invalid" } });
            let invalid = socket.call("runs.start", invalid).await;
            assert_eq!(refused(&invalid), "WORKFLOW_INPUT_INVALID");
            assert_eq!(h.orchestrator.list_runs().await.unwrap(), [""; 0]);
        });
    }

    #[test]
    fn rejects_invalid_vars_and_stale_revision_before_recording_definitions_provisioning_or_creating_runs() {
        run(Box::pin(async {
            let h = Fixture::new().await;
            let inputs = json!({ "workflowId": "typed", "vars": { "count": 3 } });
            // The start of exactly the definition that a preflight looked at.
            let reviewed = |preflight: &Json| {
                let start = with(inputs.clone(), "workflowVersion", preflight["version"].clone());
                with(start, "expectedWorkflowRevision", preflight["revision"].clone())
            };
            let bad = with(inputs.clone(), "vars", json!({ "count": "three" }));
            let bad = h.call(&h.client, "runs.start", bad).await;
            assert_eq!(refused(&bad), "WORKFLOW_INPUT_INVALID");
            let preflight = h.result(&h.client, "workflows.validateInputs", inputs.clone()).await;
            assert_eq!(preflight["validation"]["ok"], true);

            let h = h.redefined(definition("typed", "1", 2)).await;
            let stale = h.call(&h.client, "runs.start", reviewed(&preflight)).await;
            assert_eq!(refused(&stale), "WORKFLOW_INVALID");
            assert_eq!(h.provider.provisioned.get(), 0);
            assert_eq!(h.stores.workflows.versions("typed").await.unwrap(), [""; 0]);
            assert_eq!(h.orchestrator.list_runs().await.unwrap(), [""; 0]);

            let fresh = h.result(&h.client, "workflows.validateInputs", inputs.clone()).await;
            h.result(&h.client, "runs.start", reviewed(&fresh)).await;
            assert_eq!(h.provider.provisioned.get(), 1);
            assert_eq!(h.stores.workflows.versions("typed").await.unwrap(), ["1"]);

            let h = h.redefined(definition("typed", "2", 20)).await;
            let historical = h.result(&h.client, "runs.start", reviewed(&fresh)).await;
            let state = h.orchestrator.get_state(&text(&historical["runId"])).await.unwrap();
            assert_eq!(state.run.workflow_version, "1");
            h.daemon.close().await.unwrap();
        }));
    }

    #[test]
    fn binds_the_exact_returned_run_to_its_caller_before_execution_never_an_interleaved_direct_start() {
        with_daemon(async |h| {
            // Another run is started inside the start that the client asked for.
            let unrelated = Rc::new(RefCell::new(String::new()));
            let (orchestrator, id) = (h.orchestrator.clone(), unrelated.clone());
            h.provider.meanwhile.replace(Some(Box::pin(async move {
                let started = start_directly(&orchestrator, "typed", json!({ "count": 5 })).await;
                id.replace(started);
            })));
            let driven = Rc::new(RefCell::new(Vec::new()));
            let (seen, ownership, other) = (driven.clone(), h.ownership.clone(), unrelated.clone());
            h.live.on_drive.replace(Some(Box::new(move |run_id| {
                let owners = (
                    ownership.owner(run_id).unwrap(),
                    ownership.owner(&other.borrow()).unwrap(),
                );
                seen.borrow_mut().push((run_id.to_owned(), owners));
            })));
            let started = h.start(&h.client, 3).await;
            let client = Some("client".to_owned());
            assert_eq!(*driven.borrow(), [(started.clone(), (client.clone(), None))]);
            assert_eq!(h.ownership.owner(&started).unwrap(), client);
            let unrelated = unrelated.borrow().clone();
            assert!(h.orchestrator.list_runs().await.unwrap().contains(&unrelated));
            assert_eq!(h.ownership.owner(&unrelated).unwrap(), None);
        });
    }
}

mod standing_permission_acceptance {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn shows_the_exact_rule_before_saving_and_stamps_a_chosen_lifetime_on_the_daemons_clock_702() {
        asked_to_edit(async |h, live| {
            let mut standing = to_value(&live.input.standing);
            for decision in ["allow", "deny"] {
                let shown = standing[decision].as_object_mut().unwrap();
                let reference = text(&shown.shift_remove("ref").unwrap());
                let digest = reference.strip_prefix("sha256:").expect("a digest");
                assert_eq!(digest.len(), 64);
                assert!(digest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
            }
            let exact = json!({
                "allow": { "rules": [edit_rule("allow")] },
                "deny": { "rules": [edit_rule("deny")] },
            });
            assert_eq!(standing, exact);

            let before = system_clock().now();
            let for_an_hour = with(always(live, "allow"), "durationMs", json!(HOUR_MS));
            let reply = h.answer(with(live.answer("allow"), "always", for_an_hour)).await;
            accepted(reply);
            let rule = &h.saved_rules()[0];
            assert_eq!(rule["match"], edit_rule("allow")["match"]);
            let at = |name: &str| orrery_js::date::parse(rule[name].as_str().unwrap()).unwrap();
            assert_eq!(at("expiresAt") - at("addedAt"), HOUR_MS);
            assert!(at("addedAt") >= before - 1000);
            live.ended().await;
            h.agent.assert_answered(&["allow"]);
        });
    }

    #[test]
    fn offers_no_standing_allow_for_a_shell_command_and_wider_deny_rules_saving_the_one_chosen_702() {
        with_daemon(async |h| {
            let command = ToolCallUpdate::new("tool")
                .with_title("Run command")
                .with_kind("execute");
            h.agent
                .ask_about(command.with("rawInput", json!({ "command": "npm run build" })));
            let live = h.permission_gate().await;
            let standing = to_value(&live.input.standing);
            // The words don't prove what runs, so "Always allow" is refused with the reason.
            assert_eq!(standing["allow"]["refused"]["reason"], "unverified-command");
            let deny = &standing["deny"];
            // The title is not the command, so the exact rule names the command, not the title.
            assert_eq!(deny["rules"], command_rules("npm run build"));
            let broader = deny["broader"].as_array().unwrap();
            let wider: Vec<&Json> = broader.iter().map(|rule| &rule["rules"]).collect();
            assert_eq!(wider, [&command_rules("npm run *"), &command_rules("npm *")]);

            let widest = json!({ "decision": "deny", "previewRef": broader[1]["ref"] });
            accepted(h.answer(with(live.answer("deny"), "always", widest)).await);
            // A command rule is version 3, so a release that would drop `command` refuses it.
            assert_eq!(h.saved().unwrap()["version"], 3);
            let rules = h.saved_rules();
            let saved: Vec<Json> = rules
                .iter()
                .map(|rule| json!({ "match": rule["match"], "decision": rule["decision"] }))
                .collect();
            assert_eq!(json!(saved), command_rules("npm *"));
            live.ended().await;
            h.agent.assert_answered(&["deny"]);
        });
    }

    #[test]
    fn saves_only_the_reviewed_rule_a_missing_or_stale_preview_is_refused_before_anything_is_answered_702() {
        asked_to_edit(async |h, live| {
            let always = async |reference: Option<&str>| {
                let mut always = json!({ "decision": "allow" });
                if let Some(reference) = reference {
                    always["previewRef"] = json!(reference);
                }
                h.answer(with(live.answer("allow"), "always", always)).await
            };
            assert_eq!(refused(&always(None).await), "NOT_SUPPORTED");
            // Another direction's preview, or one from a different ask, is a different rule.
            assert_eq!(refused(&always(Some(&preview(live, "deny"))).await), "CONFIG_STALE");
            assert_eq!(
                refused(&always(Some("sha256:not-what-was-shown")).await),
                "CONFIG_STALE"
            );
            h.assert_untouched(live).await;
            // The plain one-time answer needs no preview at all.
            accepted(h.answer(live.answer("allow")).await);
            live.ended().await;
            h.agent.assert_answered(&["allow"]);
            assert_eq!(h.saved(), None);
        });
    }

    #[test]
    fn refuses_a_lifetime_longer_than_90_days_before_answering_anything_702() {
        asked_to_edit(async |h, live| {
            let too_long = with(always(live, "allow"), "durationMs", json!(91 * 24 * HOUR_MS));
            let reply = h.answer(with(live.answer("allow"), "always", too_long)).await;
            refused(&reply);
            h.assert_untouched(live).await;
        });
    }

    #[test]
    fn does_not_grant_for_an_invalid_option_stale_gate_wrong_run_or_foreign_lease() {
        asked_to_edit(async |h, live| {
            let params = answer_always(live, "allow", "allow");
            let wrong = h.answer(with(params.clone(), "optionId", json!("wrong"))).await;
            assert_eq!(refused(&wrong), "RUN_STATE");
            assert_eq!(h.saved(), None);
            refused(&h.answer(with(params.clone(), "runId", json!("wrong-run"))).await);
            h.assert_untouched(live).await;

            // This is the original interpreter's lease, not a synthetic parked permission gate.
            let resource = run_lease_resource(&live.run_id);
            let leases = &h.stores.leases;
            leases.force_release(&resource).await.unwrap();
            let request = LeaseRequest {
                resource,
                holder: "foreign".to_owned(),
                ..LeaseRequest::default()
            };
            let foreign = leases.acquire(request).await.unwrap();
            let before = h.events(&live.run_id).await;
            assert_eq!(refused(&h.answer(params.clone()).await), "RUN_LEASED");
            let _ = live.done.clone().await;
            assert_eq!(h.state(live), LiveInputState::Expired);
            assert_eq!(h.events(&live.run_id).await, before);
            assert_eq!(h.saved(), None);
            leases.release(&foreign).await.unwrap();

            let next = h.permission_gate().await;
            accepted(h.answer(without_resume(next.answer("deny"))).await);
            next.ended().await;
            let late = h.answer(answer_always(&next, "allow", "allow")).await;
            assert_eq!(refused(&late), "RUN_STATE");
            assert_eq!(late["error"]["details"]["liveInputState"], "expired");
            assert_eq!(h.saved(), None);
        });
    }

    #[test]
    fn refuses_no_resume_for_a_live_callback_without_consuming_the_ask_or_writing_a_standing_grant() {
        asked_to_edit(async |h, live| {
            let params = with(answer_always(live, "allow", "allow"), "resume", json!(false));
            assert_eq!(refused(&h.answer(params).await), "NOT_SUPPORTED");
            h.assert_untouched(live).await;
        });
    }

    #[test]
    fn persists_only_the_accepted_decision_when_concurrent_always_answers_race() {
        asked_to_edit(async |h, live| {
            // Neither reaches the callback before both have passed every check there is before it: the last
            // thing that an "always" reads is who asked.
            h.log.together.replace(Some(Rc::new(Barrier::new(2))));
            let answer = |decision| h.answer(answer_always(live, decision, decision));
            let (allow, deny) = tokio::join!(answer("allow"), answer("deny"));
            assert!(h.log.together.borrow().is_none());
            let (winner, loser, won, lost) = if allow["ok"] == true {
                ("allow", "deny", allow, deny)
            } else {
                ("deny", "allow", deny, allow)
            };
            // The callback itself refused the other one: it was being answered already.
            assert_eq!(refused(&lost), "RUN_STATE");
            assert_eq!(lost["error"]["details"]["liveInputState"], "accepting");
            assert_eq!(accepted(won)["answer"], winner);
            let saved = stringify(&h.saved().unwrap());
            assert!(saved.contains(&format!(r#""decision":"{winner}""#)), "{saved}");
            assert!(!saved.contains(&format!(r#""decision":"{loser}""#)), "{saved}");
            assert_eq!(live.ended().await, RunStatus::Completed);
            h.agent.assert_answered(&[winner]);
            let answered = h.payloads(&live.run_id, OrreryEventType::HumanAnswered).await;
            assert_eq!(answered.len(), 1);
            let expected = json!({ "answer": winner, "actor": { "principalId": "owner" } });
            assert_includes(&answered[0], expected);
        });
    }

    #[test]
    fn refuses_an_always_whose_one_time_answer_goes_the_other_way_before_answering_anything() {
        asked_to_edit(async |h, live| {
            // The agent's Deny is `reject_once`, so the ask marks it destructive.
            for (option, decision) in [("allow", "deny"), ("deny", "allow")] {
                let reply = h.answer(answer_always(live, option, decision)).await;
                assert_eq!(refused(&reply), "NOT_SUPPORTED");
            }
            h.assert_untouched(live).await;
            // Agreeing ones go through: this call is denied and so are the next ones.
            accepted(h.answer(answer_always(live, "deny", "deny")).await);
            assert_eq!(h.saved_rules()[0]["decision"], "deny");
            live.ended().await;
            h.agent.assert_answered(&["deny"]);
        });
    }

    #[test]
    fn does_not_grant_if_the_accepted_answer_log_write_fails() {
        asked_to_edit(async |h, live| {
            h.log.refuses_answers.set(true);
            refused(&h.answer(without_resume(answer_always(live, "allow", "allow"))).await);
            assert_eq!(h.saved(), None);
            h.assert_not_resumed(live).await;
            assert_eq!(live.ended().await, RunStatus::Failed);
            h.agent.assert_answered(&[]);
            assert_eq!(h.state(live), LiveInputState::Expired);
            let answered = h.payloads(&live.run_id, OrreryEventType::HumanAnswered).await;
            assert_eq!(answered, [Json::Null; 0]);
            let state = h.orchestrator.get_state(&live.run_id).await.unwrap();
            assert_eq!(state.human_inputs[&live.input.id].answer, None);
            assert_eq!(h.open_gates(&live.run_id).await, [""; 0]);
        });
    }

    #[test]
    fn does_not_consume_a_non_permission_gate_when_always_is_invalid() {
        with_daemon(async |h| {
            let run_id = h.start_directly("typed", json!({ "count": 3 })).await;
            h.orchestrator.run(&run_id).await.unwrap();
            let gates = h.open_gates(&run_id).await;
            let params = json!({
                "runId": run_id, "requestId": gates[0], "optionId": "ship", "always": { "decision": "allow" },
            });
            assert_eq!(refused(&h.answer(params).await), "NOT_SUPPORTED");
            assert_eq!(h.saved(), None);
            assert_eq!(h.open_gates(&run_id).await, gates);
        });
    }

    #[test]
    fn leaves_a_durably_accepted_one_time_answer_parked_if_the_standing_grant_cannot_be_saved() {
        asked_to_edit(async |h, live| {
            std::fs::create_dir(h.permissions_file()).unwrap();
            let reply = h.answer(without_resume(answer_always(live, "allow", "allow"))).await;
            refused(&reply);
            assert_eq!(reply["error"]["details"]["answerRecorded"], true);
            h.assert_not_resumed(live).await;
            let state = live.done.clone().await.unwrap();
            assert_eq!(state.run.status, RunStatus::Paused);
            assert_eq!(state.human_inputs[&live.input.id].answer.as_deref(), Some("allow"));
            h.agent.assert_answered(&[]);
            assert_eq!(h.state(live), LiveInputState::Expired);
        });
    }
}

#[test]
fn keeps_the_first_live_cancellation_reason_and_actor_together_under_concurrent_cancellation() {
    with_daemon(async |h| {
        let run_id = h.start_directly("active", json!({})).await;
        let running = driving(&h.orchestrator, &run_id);
        h.waits.clone().await;
        let cancel = |name: &str| {
            let (reason, actor) = (format!("{name} cancelled"), MutationActor::new(name.to_owned()));
            h.orchestrator.cancel(&run_id, Some(reason), Some(actor), None)
        };
        let (alice, bob) = tokio::join!(cancel("alice"), cancel("bob"));
        alice.and(bob).unwrap();
        running.await.unwrap();
        let cancelled = h.payloads(&run_id, OrreryEventType::RunCancelled).await;
        let expected = json!({ "reason": "alice cancelled", "actor": { "principalId": "alice" } });
        assert_includes(&cancelled[0], expected);
    });
}
