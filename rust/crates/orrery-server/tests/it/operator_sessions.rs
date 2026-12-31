//! The operator's live session methods (#1887, protocol 2.86): `operator.liveSession` and
//! `operator.controlSession` over the real authenticated daemon, guard and engine, and the
//! coordinator's `get_agent_session` / `message_agent` through its gateway with the scripted
//! coordinator. From packages/daemon/test/operator-sessions-1887.test.ts.
//!
//! The step's session is a stand-in for the Codex app-server route: it takes `model`, `effort` and
//! `steer`, and answers a steer `steered` while its turn runs and `next-prompt` when the route says no
//! turn could take it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, ErrorCode, FakeClock, Json, OrreryError, Promise, Resolver, Result, json};
use orrery_contracts::acp::{SessionUpdate, StopReason};
use orrery_contracts::agents::live_controls::{
    LiveControlScope, LiveModelChoice, LiveSessionControl, LiveSessionControlKind, LiveSessionControlOutcome,
    LiveSessionControls, LiveSessionDiagnostics, LiveSettingsApply, SteerDelivery,
};
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, OpenSessionOptions, SessionUpdateEvent, SteerOptions, SteerOutcome, SteerResult,
    Steering, TurnResult, summarize_update,
};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_coordinator::gateway::{ActionApproval, CoordinatorApprovals, ReadApproval};
use orrery_coordinator::host::{CoordinatorHostConfig, CoordinatorHostOptions};
use orrery_coordinator::service::CoordinatorServiceConfig;
use orrery_coordinator::transport::in_process_tool_transport;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_engine::session_slots::SessionSlots;
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{AgentSpec, LocalHost as LocalSpec, RunState};
use orrery_protocol::generated::operator_sessions::{
    OPERATOR_CONTROL_SESSION_RESULT_SCHEMA, OPERATOR_LIVE_SESSION_RESULT_SCHEMA,
};
use orrery_protocol::{DaemonCapability, HelloResultIdentity};
use orrery_reads::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::{Parse, Schema};
use orrery_server::{
    CoordinatorSection, CoordinatorServiceSource, CoordinatorSource, DaemonHandle, DaemonOptions, MethodSources,
    OperatorSources, start_daemon,
};
use orrery_store::{CoordinatorJournal, InMemoryCoordinatorJournal, LeaseRequest, Stores, memory_stores};
use orrery_testkit::{FakeSession, assert_includes};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::scripted::{Factory, Record, ScriptedCoordinator, Step, call, say};
use crate::security_harness::issue;
use crate::support::{hello, request, rpc_as, run};

const WORKFLOWS: [&str; 3] = [
    r#"
id: work
name: work
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: worker, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#,
    r#"
id: followup
name: followup
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: worker
    prompt: "do it"
    completion: { mode: turn-end, maxFollowUps: 1, maxAttempts: 1 }
    produces: [{ kind: report, path: report.md, required: true }]
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#,
    r#"
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [yes, no] }
  e: { type: end }
edges: [{ from: s, to: gate }, { from: gate, to: e }]
"#,
];

const WORKSPACE: &str = "6b1f1e0c-3a0e-4f0e-9a53-0d1f5d2f7a01";
const INSTANCE: &str = "030ed95f-f03c-49c0-a3ae-8c932c508311";
const SESSION: &str = "sess_codex";

/// The step's agent, as every session of it and the test share it.
struct Route {
    kinds: Vec<LiveSessionControlKind>,
    /// An ACP session (#1888) has no live controls of its own.
    acp: bool,
    prompts: Cell<usize>,
    /// The controls that reached the session, `steer` among them.
    applied: RefCell<Vec<Json>>,
    /// What it answers the next steer: as Codex's app-server route does.
    steer_answer: RefCell<LiveSessionControlOutcome>,
    turn: RefCell<Option<Resolver<()>>>,
    started: RefCell<Resolver<()>>,
    /// Called inside its diagnostics read and its apply.
    on_diagnostics: RefCell<Option<Rc<dyn Fn()>>>,
    on_apply: RefCell<Option<Rc<dyn Fn()>>>,
    /// The step's nth prompt (from 1) fails with this, when it answers one (#1888).
    prompt_error: RefCell<Option<fn(usize) -> Option<OrreryError>>>,
}

impl Route {
    fn takes(&self, kind: LiveSessionControlKind) -> bool {
        !self.acp && self.kinds.contains(&kind)
    }

    fn applied(&self, control: &LiveSessionControl) {
        self.applied.borrow_mut().push(to_value(control));
        let hook = self.on_apply.borrow().clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    fn end_turn(&self) {
        if let Some(turn) = self.turn.take() {
            turn.resolve(());
        }
    }

    /// The next prompt, once it is under way.
    fn next_start(&self) -> Promise<()> {
        let (promise, resolver) = Promise::with_resolver();
        self.started.replace(resolver);
        promise
    }

    fn steer(&self, record: &str, delivery: Option<SteerDelivery>) {
        self.steer_answer.replace(LiveSessionControlOutcome {
            record: record.to_owned(),
            delivery,
        });
    }

    fn kinds_applied(&self) -> Vec<String> {
        let applied = self.applied.borrow();
        applied
            .iter()
            .map(|control| control["kind"].as_str().unwrap().to_owned())
            .collect()
    }
}

struct Controls(Rc<Route>);

#[async_trait(?Send)]
impl LiveSessionControls for Controls {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        &self.0.kinds
    }

    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        let hook = self.0.on_diagnostics.borrow().clone();
        if let Some(hook) = hook {
            hook();
        }
        Ok(LiveSessionDiagnostics {
            model: Some("gpt-5".to_owned()),
            effort: Some("medium".to_owned()),
            permission_mode: None,
            permission_modes: vec![],
            turn_running: true,
            models: vec![LiveModelChoice {
                value: "gpt-5".to_owned(),
                name: "GPT-5".to_owned(),
                description: None,
            }],
            commands: vec![],
            context: None,
            mcp_servers: vec![],
            tasks: vec![],
            efforts: None,
            hooks: None,
            settings_apply: Some(LiveSettingsApply::NextTurn),
            unavailable: vec![],
        })
    }

    async fn apply(
        &self,
        control: LiveSessionControl,
        _: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        self.0.applied(&control);
        Ok(match control {
            LiveSessionControl::Steer { .. } => self.0.steer_answer.borrow().clone(),
            control => LiveSessionControlOutcome {
                record: format!("{} switched from the next turn", control.kind().as_str()),
                delivery: None,
            },
        })
    }
}

/// A person's words reach the step through its live delivery (#1888), which hands them to the route's
/// native steer: here only where the route lists `steer`, as Codex's does.
#[async_trait(?Send)]
impl Steering for Controls {
    async fn steer(&self, text: &str, _: SteerOptions) -> Result<SteerResult> {
        self.0.applied(&LiveSessionControl::Steer { text: text.to_owned() });
        let outcome = match self.0.steer_answer.borrow().delivery {
            Some(SteerDelivery::Steered) => SteerOutcome::Steered,
            Some(SteerDelivery::NextPrompt) => SteerOutcome::NextPrompt,
            Some(SteerDelivery::Unknown) | None => SteerOutcome::Unknown,
        };
        Ok(SteerResult { outcome, reason: None })
    }
}

struct Sessions(Rc<Route>);

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let route = self.0.clone();
        let session: Rc<FakeSession> = Rc::new_cyclic(|own: &std::rc::Weak<FakeSession>| {
            let mut session = FakeSession::new(SESSION, &options.agent.id);
            session.cwd.clone_from(&options.cwd);
            if !route.acp {
                session.live_controls = Some(Rc::new(Controls(route.clone())));
            }
            if route.takes(LiveSessionControlKind::Steer) {
                session.steering = Some(Rc::new(Controls(route.clone())));
            }
            let own = own.clone();
            session.on_prompt = Some(Box::new(move |_, _| {
                let nth = route.prompts.get() + 1;
                route.prompts.set(nth);
                let failed = route.prompt_error.borrow().and_then(|fails| fails(nth));
                let (ended, turn) = Promise::with_resolver();
                if failed.is_none() {
                    route.turn.replace(Some(turn));
                    // The turn is under way once the route reports it (#1888: the live delivery opens then).
                    let update = SessionUpdate::agent_message("working".to_owned());
                    if let Some(own) = own.upgrade() {
                        own.updates.emit(&SessionUpdateEvent {
                            session_id: SESSION.to_owned(),
                            summary: summarize_update(&update),
                            raw: update,
                            at: 0,
                        });
                    }
                }
                route.started.borrow().resolve(());
                Box::pin(async move {
                    if let Some(error) = failed {
                        return Err(error);
                    }
                    ended.await;
                    Ok(TurnResult {
                        stop_reason: StopReason::EndTurn,
                        timed_out: false,
                        duration_ms: 1,
                        cancel: None,
                        fork_point: None,
                        final_answer: None,
                    })
                })
            }));
            session
        });
        Ok(session)
    }
}

/// A run of an agent step that is in its turn.
struct Running {
    run_id: String,
    step_run_id: String,
    driven: Promise<Result<RunState>>,
}

struct Setup {
    kinds: Vec<LiveSessionControlKind>,
    approvals: Option<CoordinatorApprovals>,
    acp: bool,
    coordinator: bool,
}

impl Default for Setup {
    fn default() -> Self {
        use LiveSessionControlKind::{Effort, Model, Steer};
        Setup {
            kinds: vec![Model, Effort, Steer],
            approvals: None,
            acp: false,
            coordinator: true,
        }
    }
}

struct World {
    orchestrator: Rc<Orchestrator>,
    stores: Stores,
    route: Rc<Route>,
    daemon: DaemonHandle,
    owner: String,
    viewer: String,
    client: String,
    /// The credentials' file, which another process of the same user may change.
    credentials: PathBuf,
    audit: Rc<MemoryAuditSink>,
    journal: Rc<InMemoryCoordinatorJournal>,
    script: Rc<ScriptedCoordinator>,
    _directory: TempDir,
    _features: OnlyFeatures,
}

/// `approvals: { read: allow, message: ask }`.
fn messages_ask() -> Option<CoordinatorApprovals> {
    Some(CoordinatorApprovals {
        read: ReadApproval::Allow,
        message: Some(ActionApproval::Ask),
        mutate: None,
        run: None,
    })
}

fn agent(spec: Json) -> AgentSpec {
    AgentSpec::parse(&spec).unwrap()
}

fn registry(agents: AgentRegistry, spec: Json) -> Rc<AgentRegistry> {
    let host = LocalHost::new(LocalSpec::new("local".to_owned()));
    agents.add_host(Rc::new(host)).unwrap();
    agents.add_agent(agent(spec)).unwrap();
    Rc::new(agents)
}

fn section(approvals: Option<CoordinatorApprovals>) -> CoordinatorSection {
    CoordinatorSection {
        service: CoordinatorServiceConfig {
            host: CoordinatorHostConfig {
                agent: Some("coord".to_owned()),
                max_live_sessions: 1,
                idle_close_minutes: 10,
            },
            summary_after_chars: None,
            retention_days: None,
            action_expiry_minutes: None,
            mandates: None,
            one_off_max_turns: None,
        },
        approvals,
    }
}

async fn setup(setup: Setup) -> World {
    let features = only_features(if setup.coordinator { &["coordinator"] } else { &[] });
    let clock = FakeClock::new();
    let shared: Rc<dyn Clock> = Rc::new(clock.clone());
    let stores = memory_stores(Some(shared.clone()));
    let route = Rc::new(Route {
        kinds: setup.kinds,
        acp: setup.acp,
        prompts: Cell::default(),
        applied: RefCell::default(),
        steer_answer: RefCell::default(),
        turn: RefCell::default(),
        started: RefCell::new(Promise::with_resolver().1),
        on_diagnostics: RefCell::default(),
        on_apply: RefCell::default(),
        prompt_error: RefCell::default(),
    });
    route.steer("guidance sent into the running turn", Some(SteerDelivery::Steered));
    let directory = tempfile::Builder::new()
        .prefix("orrery-operator-1887-")
        .tempdir()
        .unwrap();
    let path = |name: &str| directory.path().join(name);
    std::fs::create_dir(path("work")).unwrap();

    let mut workflows = WorkflowRegistry::default();
    for text in WORKFLOWS {
        workflows.register(parse_workflow(text, "workflow.yaml").unwrap());
    }
    let worker = json!({ "id": "worker", "command": "x", "hostId": "local" });
    let mut options = OrchestratorOptions::new(
        stores.clone(),
        registry(AgentRegistry::new(shared.clone()), worker),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(Sessions(route.clone())),
    );
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(path("work").to_str().unwrap())));
    options.human_input = Some(Rc::new(PausingHumanInput));
    options.clock = Some(shared);
    options.lease.ttl_ms = Some(120_000);
    let orchestrator = Orchestrator::new(options);

    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let control = ControlModel::new(ControlModelOptions {
        orchestrator: orchestrator.clone(),
        reads: reads.clone(),
        generations: None,
        permissions_file: None,
        config: None,
        clock: None,
    });
    let credentials_file = path("credentials.json");
    let credentials = Rc::new(CredentialStore::open(&credentials_file).unwrap());
    let owner = issue(&credentials, "casey", PresetName::Owner).await.token;
    let viewer = issue(&credentials, "watcher", PresetName::Viewer).await.token;
    let client = issue(&credentials, "bot", PresetName::Client).await.token;
    let audit = Rc::new(MemoryAuditSink::default());
    let engine = EngineSource::new(orchestrator.clone());
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        audit: Some(audit.clone()),
        ..TokenAuthOptions::new(credentials, OwnershipStore::in_memory(), engine.clone())
    });

    let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsRead, DaemonCapability::RunsControl]);
    sources.identity = Some(HelloResultIdentity {
        workspace_id: WORKSPACE.to_owned(),
        instance_id: INSTANCE.to_owned(),
    });
    sources.reads = Some(reads);
    sources.source = Some(engine);
    sources.control = Some(Rc::new(control));

    let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(Default::default()));
    let script = ScriptedCoordinator::playing(vec![vec![say("Looking.")]]);
    let approvals = setup.approvals;
    let mut options = DaemonOptions::new(sources, auth);
    options.workspace_id = Some(WORKSPACE.to_owned());
    options.operator = Some(OperatorSources::new(stores.events.clone()));
    options.coordinator = Some(CoordinatorSource::Service(Box::new(CoordinatorServiceSource {
        host: Some(CoordinatorHostOptions {
            session_factory: Rc::new(Factory(script.clone())),
            agents: Rc::new(|| {
                let coordinator = json!({ "id": "coord", "command": "scripted-coordinator" });
                registry(AgentRegistry::default(), coordinator)
            }),
            slots: SessionSlots::default(),
            scratch_root: path("scratch").to_str().unwrap().to_owned(),
            transport: in_process_tool_transport(),
            logger: None,
        }),
        update_interval_ms: Some(5),
        cancel_grace_ms: Some(200),
        ..CoordinatorServiceSource::new(journal.clone(), Rc::new(move || Some(section(approvals))))
    })));
    let daemon = start_daemon(options).await.unwrap();
    World {
        orchestrator,
        stores,
        route,
        daemon,
        owner,
        viewer,
        client,
        credentials: credentials_file,
        audit,
        journal,
        script,
        _directory: directory,
        _features: features,
    }
}

/// Waits for `what`, which every test here expects well within this time.
async fn soon<T>(what: &str, waited: impl Future<Output = T>) -> T {
    let limit = Duration::from_secs(20);
    match tokio::time::timeout(limit, waited).await {
        Ok(value) => value,
        Err(_) => panic!("{what} did not happen"),
    }
}

/// The result of a call that succeeded.
#[track_caller]
fn ok(answer: Json) -> Json {
    assert_eq!(answer["ok"], json!(true), "{answer}");
    answer["result"].clone()
}

#[track_caller]
fn refused(answer: &Json, code: &str) {
    assert_eq!(
        (&answer["ok"], &answer["error"]["code"]),
        (&json!(false), &json!(code)),
        "{answer}"
    );
}

/// `result`, once its schema has read it and kept every field.
#[track_caller]
fn read_by(schema: &Schema, result: Json) -> Json {
    assert_eq!(schema.safe_parse(&result).expect("the answer fits its schema"), result);
    result
}

fn target() -> Json {
    json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE })
}

/// The parameters of either method for a step, with what `more` has beside them.
fn at(run_id: &str, step_run_id: &str, more: Json) -> Json {
    let mut params = json!({ "target": target(), "runId": run_id, "stepRunId": step_run_id });
    for (name, value) in more.as_object().unwrap() {
        params[name] = value.clone();
    }
    params
}

impl World {
    async fn call_as(&self, token: &str, method: &str, params: Json) -> Json {
        soon(method, rpc_as(&self.daemon, token, &request(1, method, params))).await
    }

    async fn call(&self, method: &str, params: Json) -> Json {
        self.call_as(&self.owner, method, params).await
    }

    /// `operator.controlSession`, its answer read by its schema.
    async fn controlled(&self, run_id: &str, step_run_id: &str, more: Json) -> Json {
        let answer = self
            .call("operator.controlSession", at(run_id, step_run_id, more))
            .await;
        read_by(&OPERATOR_CONTROL_SESSION_RESULT_SCHEMA, ok(answer))
    }

    async fn live(&self, run_id: &str, step_run_id: &str) -> Json {
        let answer = self
            .call("operator.liveSession", at(run_id, step_run_id, json!({})))
            .await;
        read_by(&OPERATOR_LIVE_SESSION_RESULT_SCHEMA, ok(answer))
    }

    async fn start(&self, workflow_id: &str) -> String {
        let options = StartRunOptions {
            workflow_id: Some(workflow_id.to_owned()),
            ..StartRunOptions::default()
        };
        self.orchestrator.start_run(options, None).await.unwrap()
    }

    async fn step_of(&self, run_id: &str, node_id: &str) -> String {
        let state = self.orchestrator.get_state(run_id).await.unwrap();
        let step = state.steps.values().find(|step| step.node_id == node_id);
        step.expect("the step").id.clone()
    }

    /// A run of `workflow_id` whose agent step is in its turn.
    async fn running(&self, workflow_id: &str) -> Running {
        let started = self.route.next_start();
        let run_id = self.start(workflow_id).await;
        let (orchestrator, driving) = (self.orchestrator.clone(), run_id.clone());
        let driven = Promise::spawn(async move { orchestrator.run(&driving).await });
        soon("the step's turn", started).await;
        let step_run_id = self.step_of(&run_id, "work").await;
        Running {
            run_id,
            step_run_id,
            driven,
        }
    }

    /// End the running turn and wait for the step's next one to start.
    async fn next_turn(&self) {
        let started = self.route.next_start();
        self.route.end_turn();
        soon("the step's next turn", started).await;
    }

    async fn log(&self, run_id: &str) -> Vec<Json> {
        let events = self.orchestrator.stores().events.read(run_id).await.unwrap();
        events.iter().map(to_value).collect()
    }

    /// The payloads of the run's `agent.session.controlled`.
    async fn controls(&self, run_id: &str) -> Vec<Json> {
        let log = self.log(run_id).await;
        let controlled = log.iter().filter(|event| event["type"] == "agent.session.controlled");
        controlled.map(|event| event["payload"].clone()).collect()
    }

    async fn records(&self, run_id: &str) -> Vec<String> {
        let controls = self.controls(run_id).await;
        controls.iter().map(|payload| text(&payload["record"])).collect()
    }

    fn audited(&self) -> Vec<Json> {
        self.audit.records.borrow().iter().map(to_value).collect()
    }

    /// Changes the owner's credential in its file, as `orrery auth` in another process does.
    fn change_grant(&self, change: fn(&mut Json)) -> Rc<dyn Fn()> {
        let file = self.credentials.clone();
        Rc::new(move || change_record(&file, "casey", change))
    }

    async fn close(self) {
        self.route.end_turn();
        self.daemon.close().await.unwrap();
    }
}

fn change_record(file: &Path, principal: &str, change: fn(&mut Json)) {
    let mut stored = parse(&std::fs::read_to_string(file).unwrap()).unwrap();
    let records = stored["credentials"].as_array_mut().expect("the credentials");
    let record = records.iter_mut().find(|record| record["principal"] == principal);
    change(record.expect("the principal's credential"));
    std::fs::write(file, stringify(&stored)).unwrap();
}

fn text(value: &Json) -> String {
    value.as_str().expect("a text").to_owned()
}

const LIVE: &str = "operator.liveSession";
const CONTROL: &str = "operator.controlSession";

// ------------------------------------------------- operator.liveSession and operator.controlSession (#1887)

#[test]
fn are_listed_only_with_the_coordinator_flag_on() {
    run(async {
        for on in [true, false] {
            let s = setup(Setup {
                coordinator: on,
                ..Setup::default()
            })
            .await;
            let methods = ok(rpc_as(&s.daemon, &s.owner, &hello(1)).await)["methods"].clone();
            let methods: Vec<String> = from_value(methods).unwrap();
            for method in [LIVE, CONTROL] {
                assert_eq!(methods.iter().any(|name| name == method), on, "{method}");
            }
            if !on {
                assert_eq!(s.call(LIVE, at("r", "s", json!({}))).await["ok"], json!(false));
            }
            s.close().await;
        }
    });
}

#[test]
fn reports_steered_and_next_prompt_as_the_route_answered_and_records_the_approver_and_route_without_the_words() {
    run(async {
        let s = setup(Setup::default()).await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        let read = s.live(&run_id, &step_run_id).await;
        assert_includes(
            &read["session"],
            json!({ "sessionId": SESSION, "kinds": ["model", "effort", "steer"] }),
        );
        assert_eq!(read.get("absent"), None);

        let words = "use the staging database, not production";
        let steered = s.controlled(&run_id, &step_run_id, json!({ "text": words })).await;
        assert_includes(
            &steered,
            json!({
                "control": "steer",
                "applied": true,
                "sessionId": SESSION,
                "delivery": { "outcome": "steered" },
                "record": "guidance sent into the running turn",
            }),
        );

        s.route
            .steer("guidance held for the next prompt", Some(SteerDelivery::NextPrompt));
        let held = s
            .controlled(&run_id, &step_run_id, json!({ "text": "second thought" }))
            .await;
        assert_includes(
            &held,
            json!({ "applied": true, "delivery": { "outcome": "next-prompt" } }),
        );

        // A route that does not say where the words went is never reported as steered.
        s.route.steer("guidance sent", None);
        let silent = s.controlled(&run_id, &step_run_id, json!({ "text": "third" })).await;
        assert_eq!(silent["delivery"], json!({ "outcome": "unknown" }));

        assert_eq!(s.route.kinds_applied(), ["steer", "steer", "steer"]);
        let events = s.controls(&run_id).await;
        assert_eq!(events.len(), 3);
        for payload in &events {
            assert_eq!(payload["actor"], json!({ "principalId": "casey" }));
            assert_includes(payload, json!({ "control": "steer", "route": "operator" }));
        }
        // The run's log and the audit log keep that it happened and who caused it, never the words.
        let (log, audited) = (stringify(&s.log(&run_id).await), s.audited());
        for text in [words, "second thought"] {
            assert!(!log.contains(text));
            assert!(!stringify(&audited).contains(text));
        }
        let succeeded = |record: &Json| record["operation"] == CONTROL && record["outcome"] == "succeeded";
        assert!(audited.iter().any(succeeded));
        s.close().await;
    });
}

#[test]
fn applies_model_and_effort_and_refuses_permission_mode_and_the_mcp_kinds_before_reaching_the_session() {
    use LiveSessionControlKind::{Effort, McpEnabled, McpReconnect, Model, PermissionMode, Steer};
    run(async {
        let s = setup(Setup {
            kinds: vec![Model, Effort, Steer, PermissionMode, McpReconnect, McpEnabled],
            ..Setup::default()
        })
        .await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        let setting = json!({ "kind": "model", "model": "gpt-5" });
        let model = s.controlled(&run_id, &step_run_id, json!({ "control": setting })).await;
        assert_includes(
            &model,
            json!({ "control": "model", "applied": true, "record": "model switched from the next turn" }),
        );
        assert_eq!(model.get("delivery"), None);
        for control in [
            json!({ "kind": "permission-mode", "mode": "default" }),
            json!({ "kind": "mcp-reconnect", "server": "x" }),
            json!({ "kind": "mcp-enabled", "server": "x", "enabled": false }),
            json!({ "kind": "steer", "text": "smuggled" }),
        ] {
            let answer = s
                .call(CONTROL, at(&run_id, &step_run_id, json!({ "control": control })))
                .await;
            refused(&answer, "PROTOCOL_MESSAGE");
        }
        // Over 16 KiB, or both a message and a setting, or neither: refused too.
        for more in [
            json!({ "text": "x".repeat(16_385) }),
            json!({ "text": "hi", "control": setting }),
            json!({}),
        ] {
            let answer = s.call(CONTROL, at(&run_id, &step_run_id, more)).await;
            refused(&answer, "PROTOCOL_MESSAGE");
        }
        assert_eq!(*s.route.applied.borrow(), [setting]);
        s.close().await;
    });
}

#[test]
fn answers_not_deliverable_naming_what_does_work_when_nothing_can_take_the_message() {
    use LiveSessionControlKind::{Effort, Model};
    run(async {
        let s = setup(Setup {
            kinds: vec![Model, Effort],
            ..Setup::default()
        })
        .await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        // The session has no steer of its own: the step's live delivery (#1888) holds the words for its
        // next checkpoint instead, and never sends them as a second prompt.
        let held = s.controlled(&run_id, &step_run_id, json!({ "text": "hello" })).await;
        assert_includes(
            &held,
            json!({ "applied": true, "delivery": { "outcome": "next-prompt" } }),
        );
        assert_eq!(s.route.kinds_applied(), [""; 0]);
        // The caller named another session than the one the step holds.
        let effort = json!({ "kind": "effort", "effort": "high" });
        let changed = json!({ "sessionId": "sess_old", "control": effort });
        let changed = s.controlled(&run_id, &step_run_id, changed).await;
        let expected = json!({
            "control": "effort",
            "applied": false,
            "sessionId": SESSION,
            "delivery": { "reason": "session-changed" },
        });
        assert_includes(&changed, expected);
        // A setting that the session does not take.
        let stop = json!({ "control": { "kind": "stop-task", "taskId": "t" } });
        let stop = s.controlled(&run_id, &step_run_id, stop).await;
        let message = "the step's agent session does not take stop-task";
        assert_includes(
            &stop,
            json!({ "applied": false, "delivery": { "reason": "not-supported", "message": message } }),
        );

        // A run parked at a gate: answer, revise or continue it instead.
        let parked_run = s.start("gated").await;
        s.orchestrator.run(&parked_run).await.unwrap();
        let gate = s.step_of(&parked_run, "gate").await;
        let parked = s.controlled(&parked_run, &gate, json!({ "text": "hurry up" })).await;
        let expected = json!({
            "applied": false,
            "delivery": {
                "outcome": "not-deliverable",
                "reason": "parked",
                "use": ["respond_to_approval", "revise_input", "continue_run"],
            },
        });
        assert_includes(&parked, expected);
        let read = s.live(&parked_run, &gate).await;
        assert_includes(&read, json!({ "session": null, "absent": { "reason": "parked" } }));

        // A run another process drives: owner unavailable.
        let elsewhere = s.start("work").await;
        let lease = LeaseRequest {
            resource: format!("run:{elsewhere}"),
            holder: "orc_other_process".to_owned(),
            ttl_ms: Some(3_600_000),
            note: None,
        };
        s.stores.leases.acquire(lease).await.unwrap();
        let away = s.controlled(&elsewhere, "any", json!({ "text": "hi" })).await;
        let expected = json!({ "outcome": "not-deliverable", "reason": "owner-unavailable" });
        assert_includes(&away["delivery"], expected);
        assert!(text(&away["delivery"]["message"]).contains("owner unavailable"));

        // Nothing was applied, and nothing was recorded for any of them but the held message.
        assert_eq!(s.route.kinds_applied(), [""; 0]);
        assert_eq!(s.records(&run_id).await, ["guidance held for the step's next prompt"]);
        assert_eq!(s.records(&parked_run).await, [""; 0]);
        s.close().await;
    });
}

#[test]
fn checks_the_callers_grant_and_its_sight_of_the_exact_run_and_the_target() {
    run(async {
        let s = setup(Setup::default()).await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        let hi = at(&run_id, &step_run_id, json!({ "text": "hi" }));
        // A viewer reads but cannot message.
        ok(s.call_as(&s.viewer, LIVE, at(&run_id, &step_run_id, json!({}))).await);
        refused(&s.call_as(&s.viewer, CONTROL, hi.clone()).await, "AUTH_FORBIDDEN");
        // A client sees only the runs it started: someone else's run is not there to read or message.
        let read = s.call_as(&s.client, LIVE, at(&run_id, &step_run_id, json!({}))).await;
        refused(&read, "RUN_NOT_FOUND");
        let sent = s.call_as(&s.client, CONTROL, hi.clone()).await;
        assert_eq!(sent["ok"], json!(false));
        assert!(!stringify(&sent).contains(SESSION));
        // Another deployment's target is refused before anything is read.
        let mut other = hi;
        other["target"]["instanceId"] = json!("b7b4e4b6-52a5-4a35-9e0b-6f1a4f3c2d10");
        refused(&s.call(CONTROL, other).await, "RUN_STATE");
        assert_eq!(s.route.kinds_applied(), [""; 0]);
        s.close().await;
    });
}

// --------------------------------------------- message delivery through the shared live delivery (#1888)

#[test]
fn answers_not_deliverable_when_the_steps_live_delivery_refuses_and_refuses_a_clients_own_steer_the_same_way() {
    run(async {
        let s = setup(Setup::default()).await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        // The steering bounds of a step outside any group: the ceilings (10 a visit, 10 a minute).
        for n in 0..10 {
            let note = json!({ "text": format!("note {n}") });
            let steered = s.controlled(&run_id, &step_run_id, note).await;
            assert_eq!(steered["delivery"], json!({ "outcome": "steered" }));
        }
        let over = s
            .controlled(&run_id, &step_run_id, json!({ "text": "one too many" }))
            .await;
        let expected = json!({
            "control": "steer",
            "applied": false,
            "sessionId": SESSION,
            "delivery": { "outcome": "not-deliverable", "reason": "not-supported" },
        });
        assert_includes(&over, expected);
        assert_eq!(over.get("record"), None);
        assert!(text(&over["delivery"]["message"]).contains("steersPer"), "{over}");
        // A client's own `runs.controlSession` is refused as an error, as any control the step refuses.
        let step = json!({ "runId": run_id, "stepRunId": step_run_id });
        let read = ok(s.call("runs.liveSession", step).await);
        let direct = json!({
            "runId": run_id,
            "stepRunId": step_run_id,
            "sessionId": read["session"]["sessionId"],
            "control": { "kind": "steer", "text": "and another" },
        });
        refused(&s.call("runs.controlSession", direct).await, "NOT_SUPPORTED");
        // Only what reached the route went to it and into the log.
        assert_eq!(s.route.applied.borrow().len(), 10);
        assert_eq!(s.controls(&run_id).await.len(), 10);
        assert!(!stringify(&s.log(&run_id).await).contains("one too many"));
        s.close().await;
    });
}

#[test]
fn holds_an_acp_steps_message_for_its_next_checkpoint_never_as_a_second_prompt_and_drops_it_with_the_step() {
    run(async {
        let s = setup(Setup {
            acp: true,
            ..Setup::default()
        })
        .await;
        let Running {
            run_id,
            step_run_id,
            driven,
        } = s.running("work").await;
        let read = s.live(&run_id, &step_run_id).await;
        assert_includes(&read["session"], json!({ "sessionId": SESSION, "kinds": ["steer"] }));
        let held = s
            .controlled(&run_id, &step_run_id, json!({ "text": "keep it small" }))
            .await;
        assert_includes(
            &held,
            json!({ "applied": true, "delivery": { "outcome": "next-prompt" } }),
        );
        assert_eq!(s.route.prompts.get(), 1);
        // The step ends without another prompt: the words are dropped, said in the log, and never reach the
        // run's next step.
        s.route.end_turn();
        soon("the run's end", driven).await.unwrap();
        assert_eq!(s.route.prompts.get(), 1);
        assert_eq!(
            s.records(&run_id).await,
            [
                "guidance held for the step's next prompt",
                "guidance held for the step's next prompt was dropped unsent: the step let go of its session",
            ]
        );
        let after = s.controlled(&run_id, &step_run_id, json!({ "text": "late" })).await;
        let expected = json!({
            "applied": false,
            "delivery": { "outcome": "not-deliverable", "reason": "finished" },
        });
        assert_includes(&after, expected);
        s.close().await;
    });
}

#[test]
fn holds_no_acp_session_with_the_coordinator_flag_off() {
    run(async {
        let s = setup(Setup {
            acp: true,
            coordinator: false,
            ..Setup::default()
        })
        .await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        use orrery_run::orchestrator::OrchestratorControl;
        let sessions = OrchestratorControl::live_sessions(&*s.orchestrator);
        assert!(sessions.view(&run_id, &step_run_id).await.unwrap().is_none());
        s.close().await;
    });
}

// ----- the coordinator is told how a message that waited for the next prompt came out (#1888)

/// An ACP step takes a person's words only at its next prompt. The coordinator's agent was answered
/// `next-prompt`; at the start of a later turn it is told what the run's log shows (`guidance`): `sent`
/// only once the prompt that carried them was answered, `dropped` when no prompt sent them,
/// `unconfirmed` for anything ambiguous. The outcome is journaled once; it counts as told only once the
/// coordinator prompt carrying it was answered.
struct Messaged {
    s: World,
    step: Running,
    thread_id: String,
    /// The actions, one for each message.
    ids: Vec<String>,
}

impl World {
    /// Replaces what the scripted coordinator does, turn by turn.
    fn script(&self, turns: Vec<Vec<Step>>) {
        self.script.turns.replace(turns);
    }

    async fn open_thread(&self) -> String {
        text(&ok(self.call("coordinator.threads.open", json!({})).await)["thread"]["id"])
    }

    async fn thread(&self, thread_id: &str) -> Json {
        let params = json!({ "threadId": thread_id });
        ok(self.call("coordinator.threads.get", params).await)["thread"].clone()
    }

    /// Until the thread's turn is over.
    async fn idle(&self, thread_id: &str) {
        let over = async {
            while self.thread(thread_id).await.get("runningTurn").is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        soon("the turn's end", over).await;
    }

    fn told_last(&self) -> String {
        let record: Rc<Record> = self.script.records.borrow().last().expect("a session").clone();
        let prompts = record.prompts.borrow();
        prompts.last().expect("a prompt").clone()
    }

    /// One turn of the coordinator, and the prompt that its agent was given.
    async fn turn(&self, thread_id: &str, words: &str) -> String {
        let params = json!({ "threadId": thread_id, "text": words });
        ok(self.call("coordinator.send", params).await);
        self.idle(thread_id).await;
        self.told_last()
    }

    async fn actions(&self, thread_id: &str) -> Vec<Json> {
        let params = json!({ "threadId": thread_id });
        let listed = ok(self.call("coordinator.actions.list", params).await);
        listed["actions"].as_array().unwrap().clone()
    }

    async fn decide(&self, thread_id: &str, action: &Json, decision: &str) -> Json {
        let mut params = json!({ "threadId": thread_id, "actionId": action["id"], "decision": decision });
        if decision == "approve" {
            params["argsDigest"] = action["argsDigest"].clone();
        }
        self.call("coordinator.actions.decide", params).await
    }
}

async fn messaged(workflow_id: &str, texts: &[&str], later: Vec<Vec<Step>>) -> Messaged {
    let s = setup(Setup {
        acp: true,
        approvals: messages_ask(),
        ..Setup::default()
    })
    .await;
    let step = s.running(workflow_id).await;
    let message = |text: &&str| {
        let args = json!({ "runId": step.run_id, "stepRunId": step.step_run_id, "text": text });
        call("message_agent", args)
    };
    let mut first: Vec<Step> = texts.iter().map(message).collect();
    first.push(say("Asked."));
    s.script([vec![first], later].concat());
    let thread_id = s.open_thread().await;
    s.turn(&thread_id, "Tell the step.").await;
    let proposals = s.actions(&thread_id).await;
    assert_eq!(proposals.len(), texts.len());
    let mut ids = Vec::new();
    for proposed in &proposals {
        let approved = ok(s.decide(&thread_id, proposed, "approve").await);
        assert_includes(&approved["action"], json!({ "status": "executed", "outcome": "ok" }));
        ids.push(text(&proposed["id"]));
    }
    let m = Messaged {
        s,
        step,
        thread_id,
        ids,
    };
    for id in &m.ids {
        assert_includes(&m.action(id).await, json!({ "held": "next-prompt" }));
    }
    m
}

fn says_ok() -> Vec<Vec<Step>> {
    vec![vec![say("Ok.")]]
}

impl Messaged {
    async fn turn(&self, words: &str) -> String {
        self.s.turn(&self.thread_id, words).await
    }

    async fn action(&self, id: &str) -> Json {
        let state = self.s.journal.state(&self.thread_id).await.unwrap();
        to_value(&state.thread.expect("the thread"))["actions"][id].clone()
    }

    /// Each `guidance` of the run's log, with the action it is of.
    async fn guidance(&self) -> Vec<(String, String)> {
        let controls = self.s.controls(&self.step.run_id).await;
        let of = |payload: &Json| (text(&payload["guidance"]), text(&payload["actor"]["via"]["action"]));
        controls.iter().map(of).collect()
    }

    fn told(&self, id: &str) -> String {
        let Running {
            run_id, step_run_id, ..
        } = &self.step;
        format!("Action {id} (message_agent to step {step_run_id} of run {run_id}):")
    }

    async fn end(&self) {
        self.s.route.end_turn();
        // A run whose deliverable is missing fails, and one whose agent failed too.
        let _ = soon("the run's end", self.step.driven.clone()).await;
    }
}

fn pairs(expected: &[(&str, &String)]) -> Vec<(String, String)> {
    let owned = |(guidance, id): &(&str, &String)| ((*guidance).to_owned(), (*id).clone());
    expected.iter().map(owned).collect()
}

const NOTICE: &str = "message_agent to step";

#[test]
fn tells_the_agent_the_words_were_not_delivered_when_the_step_ended_before_another_prompt_once() {
    run(async {
        let m = messaged("work", &["keep it small"], says_ok()).await;
        let id = &m.ids[0];
        // Still waiting: a turn now is told nothing of how the words came out.
        assert!(!m.turn("Anything new?").await.contains(NOTICE));
        m.end().await;
        assert_eq!(m.s.route.prompts.get(), 1);
        assert_eq!(m.guidance().await, pairs(&[("held", id), ("dropped", id)]));
        let told = m.turn("Did the step get it?").await;
        assert!(told.contains(&format!("{} NOT delivered", m.told(id))), "{told}");
        assert_includes(&m.action(id).await, json!({ "delivery": "dropped", "notified": true }));
        assert!(!m.turn("And now?").await.contains(NOTICE));
        assert!(!stringify(&m.s.log(&m.step.run_id).await).contains("keep it small"));
        m.s.close().await;
    });
}

#[test]
fn records_sent_for_each_message_of_a_batch_only_once_the_prompt_that_carried_them_was_answered() {
    run(async {
        let m = messaged("followup", &["keep it small", "and add a test"], says_ok()).await;
        let (a, b) = (&m.ids[0], &m.ids[1]);
        // The deliverable is missing after the first turn: the follow-up prompt carries both messages.
        m.s.next_turn().await;
        assert_eq!(m.s.route.prompts.get(), 2);
        // Handed over but not answered yet: nothing says sent.
        assert_eq!(m.guidance().await, pairs(&[("held", a), ("held", b)]));
        m.end().await;
        let all = [("held", a), ("held", b), ("sent", a), ("sent", b)];
        assert_eq!(m.guidance().await, pairs(&all));
        let told = m.turn("Did the step get them?").await;
        for id in [a, b] {
            let sent = "the words that waited for the step's next prompt went with that prompt";
            assert!(told.contains(&format!("{} {sent}", m.told(id))), "{told}");
            assert_includes(&m.action(id).await, json!({ "delivery": "sent", "notified": true }));
        }
        m.s.close().await;
    });
}

#[test]
fn drops_what_a_prompt_never_sent_a_send_orrery_refused_before_handing_it_over() {
    run(async {
        let m = messaged("followup", &["keep it small"], says_ok()).await;
        let id = &m.ids[0];
        m.s.route.prompt_error.replace(Some(|nth| {
            let closed = OrreryError::new(ErrorCode::RunState, "the session is closed");
            (nth == 2).then(|| closed.with_details(json!({ "promptSent": false })))
        }));
        m.s.next_turn().await;
        m.end().await;
        assert_eq!(m.guidance().await, pairs(&[("held", id), ("dropped", id)]));
        let told = m.turn("Did the step get it?").await;
        assert!(told.contains(&format!("{} NOT delivered", m.told(id))), "{told}");
        m.s.close().await;
    });
}

#[test]
fn is_unconfirmed_when_the_prompt_that_carried_the_words_failed_after_it_may_have_reached_the_agent() {
    run(async {
        let m = messaged("followup", &["keep it small"], says_ok()).await;
        let id = &m.ids[0];
        m.s.route.prompt_error.replace(Some(|nth| {
            (nth == 2).then(|| OrreryError::plain("the connection dropped mid-turn"))
        }));
        m.s.next_turn().await;
        m.end().await;
        assert_eq!(m.guidance().await, pairs(&[("held", id), ("unconfirmed", id)]));
        let told = m.turn("Did the step get it?").await;
        assert!(told.contains(&format!("{} unconfirmed", m.told(id))), "{told}");
        assert!(!told.contains("went with that prompt"));
        let expected = json!({ "delivery": "unconfirmed", "notified": true });
        assert_includes(&m.action(id).await, expected);
        m.s.close().await;
    });
}

#[test]
fn tells_the_outcome_again_when_the_turn_that_carried_it_stopped_before_the_agent_answered() {
    run(async {
        let later = vec![vec![Step::Hang], vec![say("Ok.")]];
        let m = messaged("work", &["keep it small"], later).await;
        let id = &m.ids[0];
        m.end().await;
        // This turn's prompt carries the notice, and the turn is cancelled before the agent answers.
        let thread_id = &m.thread_id;
        let question = json!({ "threadId": thread_id, "text": "Did the step get it?" });
        let sent = ok(m.s.call("coordinator.send", question).await);
        let not_delivered = format!("{} NOT delivered", m.told(id));
        let carried = async {
            while !m.s.told_last().contains(&not_delivered) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        soon("the notice", carried).await;
        let turn = json!({ "threadId": thread_id, "turnId": sent["turnId"] });
        ok(m.s.call("coordinator.cancelTurn", turn).await);
        m.s.idle(thread_id).await;
        // The outcome is journaled; the telling is not.
        let after = m.action(id).await;
        assert_eq!(after["delivery"], "dropped");
        assert_eq!(after.get("notified"), None);
        // The next turn tells it again, and that one counts.
        assert!(m.turn("And now?").await.contains(&not_delivered));
        assert_includes(&m.action(id).await, json!({ "delivery": "dropped", "notified": true }));
        assert!(!m.turn("Anything else?").await.contains(NOTICE));
        m.s.close().await;
    });
}

// -------------------------------------- a grant changed while operator.controlSession runs (#1887)

/// Still sees the run (`work`), but no longer the same resource scope.
fn narrowed_scope(record: &mut Json) {
    record["scope"]["workflows"] = json!(["work"]);
}

fn without_read(record: &mut Json) {
    record["permissions"]
        .as_array_mut()
        .unwrap()
        .retain(|permission| permission != "runs.read");
}

#[test]
fn refuses_before_dispatch_when_the_grant_changed_during_the_live_session_read() {
    run(async {
        for (label, change) in [
            ("resource scope", narrowed_scope as fn(&mut Json)),
            ("permissions", without_read),
        ] {
            let s = setup(Setup::default()).await;
            let Running {
                run_id, step_run_id, ..
            } = s.running("work").await;
            s.route.on_diagnostics.replace(Some(s.change_grant(change)));
            let answer = s
                .call(CONTROL, at(&run_id, &step_run_id, json!({ "text": "hi" })))
                .await;
            assert_eq!(answer["error"]["code"], "AUTH_FORBIDDEN", "{label}");
            // A refusal before dispatch: nothing says it was sent, and nothing was.
            assert!(!stringify(&answer["error"]).contains("dispatched"), "{label}");
            assert_eq!(s.route.kinds_applied(), [""; 0], "{label}");
            assert_eq!(s.records(&run_id).await, [""; 0], "{label}");
            s.close().await;
        }
    });
}

#[test]
fn says_the_control_was_dispatched_when_the_grant_changed_after_it_reached_the_session() {
    run(async {
        let s = setup(Setup::default()).await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        s.route.on_apply.replace(Some(s.change_grant(narrowed_scope)));
        let after = s
            .call(CONTROL, at(&run_id, &step_run_id, json!({ "text": "use staging" })))
            .await;
        refused(&after, "AUTH_FORBIDDEN");
        assert_eq!(
            after["error"]["details"],
            json!({ "dispatched": true, "outcome": "unknown" })
        );
        assert!(text(&after["error"]["message"]).contains("may have taken effect"));
        // The result (record, delivery) is withheld; the steer did happen and the run's log says so.
        assert!(!stringify(&after).contains("guidance sent into the running turn"));
        assert_eq!(s.route.kinds_applied(), ["steer"]);
        let controls = s.controls(&run_id).await;
        assert_eq!(controls.len(), 1);
        let expected = json!({ "control": "steer", "actor": { "principalId": "casey" }, "route": "operator" });
        assert_includes(&controls[0], expected);
        s.close().await;
    });
}

#[test]
fn says_the_control_was_dispatched_when_the_credential_was_revoked_while_it_applied() {
    run(async {
        let s = setup(Setup::default()).await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        let revoke = s.change_grant(|record| record["revokedAt"] = json!("2026-12-12T00:00:00.000Z"));
        s.route.on_apply.replace(Some(revoke));
        let setting = json!({ "kind": "model", "model": "gpt-5" });
        let after = s
            .call(CONTROL, at(&run_id, &step_run_id, json!({ "control": setting })))
            .await;
        refused(&after, "AUTH_INVALID");
        assert_eq!(after["error"]["details"]["dispatched"], json!(true));
        assert_eq!(*s.route.applied.borrow(), [setting]);
        s.close().await;
    });
}

// --------------------------------------------------- the coordinator's live session tools (#1887)

#[test]
fn reads_a_steps_session_through_the_gateway_and_offers_no_message_tool_unless_messages_ask() {
    run(async {
        let s = setup(Setup::default()).await;
        let Running {
            run_id, step_run_id, ..
        } = s.running("work").await;
        let step = |more: Json| {
            let mut args = json!({ "runId": run_id, "stepRunId": step_run_id });
            for (name, value) in more.as_object().unwrap() {
                args[name] = value.clone();
            }
            args
        };
        let model = json!({ "control": { "kind": "model", "model": "gpt-5" } });
        s.script(vec![vec![
            call("get_agent_session", step(json!({}))),
            call("message_agent", step(json!({ "text": "use the staging database" }))),
            call("set_session_control", step(model)),
            say("Done."),
        ]]);
        let thread_id = s.open_thread().await;
        let offered = ok(s.call("coordinator.tools.list", json!({ "threadId": thread_id })).await);
        let offered: Vec<String> = offered["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| text(&tool["name"]))
            .collect();
        let offers = |name: &str| offered.iter().any(|tool| tool == name);
        assert!(offers("get_agent_session"));
        assert!(!offers("message_agent") && !offers("set_session_control"));

        s.turn(&thread_id, "Tell the build step to use staging.").await;
        let record = s.script.record(0);
        let calls = record.calls.borrow().clone();
        let names: Vec<&str> = calls.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["get_agent_session", "message_agent", "set_session_control"]);
        // The read ran as the person (narrowed) and answered the live session.
        assert_eq!(calls[0].1.is_error, None);
        let read = parse(&record.answers()[0]).unwrap();
        assert_includes(&read, json!({ "session": { "sessionId": SESSION } }));
        // No approvals set, so `message` is not offered: the two writes fail closed. The session is never
        // served them, so nothing reached the step's session or the run's log, and the journal holds only
        // the read.
        for (name, result) in &calls[1..] {
            assert_eq!(result.is_error, Some(true), "{name}");
        }
        assert_eq!(s.route.kinds_applied(), [""; 0]);
        assert_eq!(s.records(&run_id).await, [""; 0]);
        let thread = s.thread(&thread_id).await;
        let tool_calls = thread["toolCalls"].as_array().unwrap();
        assert_eq!(tool_calls.len(), 1);
        let expected = json!({ "tool": "get_agent_session", "result": { "outcome": "ok" } });
        assert_includes(&tool_calls[0], expected);
        s.close().await;
    });
}

// ---------------------- the coordinator's session tools through the action gate (#1887, #1885)

/// `approvals.message: ask`: the coordinator proposes, the owner decides. Nothing reaches the session
/// before approval or after denial; approval dispatches once, as the approver, by the coordinator.
async fn through_the_action_gate(tool: &str, more: Json, applied: Json) {
    let s = setup(Setup {
        approvals: messages_ask(),
        ..Setup::default()
    })
    .await;
    let Running {
        run_id, step_run_id, ..
    } = s.running("work").await;
    let mut args = json!({ "runId": run_id, "stepRunId": step_run_id, "sessionId": SESSION });
    for (name, value) in more.as_object().unwrap() {
        args[name] = value.clone();
    }
    // Two proposals of the same control: the first is denied, the second approved.
    s.script(vec![
        vec![call(tool, args.clone()), say("Asked.")],
        vec![call(tool, args.clone()), say("Asked again.")],
        vec![say("Noted.")],
    ]);
    let thread_id = s.open_thread().await;
    let offered = ok(s.call("coordinator.tools.list", json!({ "threadId": thread_id })).await);
    let offered = offered["tools"].as_array().unwrap();
    let offer = offered.iter().find(|offer| offer["name"] == tool);
    assert_eq!(offer.expect("the tool is offered")["effect"], "message");

    let waiting = |index: usize| parse(&s.script.record(0).answers()[index]).unwrap();
    let dispatches = || -> Vec<Json> {
        let records = s.audited();
        records.into_iter().filter(|at| at["operation"] == CONTROL).collect()
    };
    let nothing_reached = async || {
        assert_eq!(s.route.kinds_applied(), [""; 0]);
        assert_eq!(s.records(&run_id).await, [""; 0]);
        assert_eq!(dispatches(), [Json::Null; 0]);
    };

    // Proposed: the call answers waiting, and nothing reaches the session.
    s.turn(&thread_id, "Tell the step.").await;
    let first = waiting(0);
    assert_eq!(first["waiting"], json!(true));
    assert!(text(&first["actionId"]).starts_with("act_"));
    nothing_reached().await;
    let proposed = s.actions(&thread_id).await[0].clone();
    assert_includes(
        &proposed,
        json!({ "id": first["actionId"], "status": "proposed", "tool": tool, "effect": "message", "args": args }),
    );

    // Denied: still nothing, and the denied action cannot be approved afterwards.
    let denied = ok(s.decide(&thread_id, &proposed, "deny").await);
    assert_eq!(denied["action"]["status"], "denied");
    nothing_reached().await;
    let late = s.decide(&thread_id, &proposed, "approve").await;
    assert_eq!(late["error"]["details"]["reason"], "not-pending", "{late}");
    nothing_reached().await;

    // Proposed again, then approved: dispatched once, to the reviewed session, as the approver.
    s.turn(&thread_id, "Tell the step after all.").await;
    let second = waiting(1);
    assert_eq!(second["waiting"], json!(true));
    assert_ne!(second["actionId"], first["actionId"]);
    nothing_reached().await;
    let actions = s.actions(&thread_id).await;
    let reviewed = actions.iter().find(|action| action["id"] == second["actionId"]);
    let reviewed = reviewed.expect("the second action");
    assert_includes(reviewed, json!({ "status": "proposed", "args": args }));
    let approved = ok(s.decide(&thread_id, reviewed, "approve").await);
    assert_includes(
        &approved["action"],
        json!({ "status": "executed", "outcome": "ok", "decidedBy": "casey" }),
    );

    let via = json!({ "coordinator": thread_id, "action": reviewed["id"] });
    assert_eq!(*s.route.applied.borrow(), std::slice::from_ref(&applied));
    let controls = s.controls(&run_id).await;
    assert_eq!(controls.len(), 1);
    assert_includes(
        &controls[0],
        json!({ "stepRunId": step_run_id, "sessionId": SESSION, "control": applied["kind"], "route": "coordinator" }),
    );
    assert_eq!(controls[0]["actor"], json!({ "principalId": "casey", "via": via }));
    let dispatched = dispatches();
    assert_eq!(dispatched.len(), 1, "{dispatched:?}");
    assert_includes(
        &dispatched[0],
        json!({ "transport": "coordinator", "actor": { "principal": "casey" }, "outcome": "succeeded", "via": via }),
    );

    // Approving again reaches nothing more.
    let again = s.decide(&thread_id, reviewed, "approve").await;
    assert_eq!(again["error"]["details"]["reason"], "not-pending", "{again}");
    assert_eq!(s.route.applied.borrow().len(), 1);
    assert_eq!(s.controls(&run_id).await.len(), 1);
    assert_eq!(dispatches().len(), 1);
    // The words never reach the run's log or the audit log.
    if let Some(words) = more["text"].as_str() {
        assert!(!stringify(&s.log(&run_id).await).contains(words));
        assert!(!stringify(&s.audited()).contains(words));
    }
    s.close().await;
}

#[test]
fn message_agent_reaches_the_session_only_by_an_approval_and_once() {
    let words = "use the staging database";
    let applied = json!({ "kind": "steer", "text": words });
    run(through_the_action_gate(
        "message_agent",
        json!({ "text": words }),
        applied,
    ));
}

#[test]
fn set_session_control_reaches_the_session_only_by_an_approval_and_once() {
    let effort = json!({ "kind": "effort", "effort": "high" });
    run(through_the_action_gate(
        "set_session_control",
        json!({ "control": effort }),
        effort,
    ));
}
