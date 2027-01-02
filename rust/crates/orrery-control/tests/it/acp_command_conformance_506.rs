//! A person's answers to an ACP agent's permission asks (#506), from the agent's own frames to the
//! operator's page and `operator.answer`: a played peer over real ACP framing, the real engine with live
//! input, and no real execution. From packages/agents/test/acp-command-conformance-506.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_auth::method::{MethodContext, MethodTable};
use orrery_auth::principal::{Permission, Principal, RunScope};
use orrery_base::{AbortController, AbortSignal, ErrorCode, Json, OrreryError, Promise, Result, json, system_clock};
use orrery_contracts::agents::*;
use orrery_control::control::{AnswerCall, ControlModel};
use orrery_control::operator_mutations::*;
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{stringify, to_value};
use orrery_model::{OrreryEvent, OrreryEventType, RunState, RunStatus, Workspace};
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_protocol::generated::operator_reads::OperatorDiscoveryProtocol;
use orrery_protocol::{InputsAnswerParams, OperatorTarget};
use orrery_reads::operator_read_model::{
    AllowsRun, EventCollections, OperatorReadModel, OperatorReadOptions, operator_event_collections,
};
use orrery_run::live_input::*;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider};
use orrery_schema::Parse;
use orrery_store::{Stores, execution_events, memory_stores};
use orrery_testkit::agents::{Script, ScriptedHost};
use orrery_testkit::local;
use pretty_assertions::{assert_eq, assert_ne};

use crate::support::code;
use crate::support::people::{Responder, actor, principal, scope};
use crate::support::runs::workflow;
use crate::support::runtime::control;
use crate::support::seam::Latch;

const WORKSPACE: &str = "00000000-0000-4000-8000-000000000506";
const INSTANCE: &str = "00000000-0000-4000-8000-000000000507";
const CWD: &str = "/synthetic/acp-command-506";
const COMMAND: &str = "printf 'orrery-506\\n'";
const SESSION: &str = "synthetic-acp-session";

fn deployment() -> OperatorTarget {
    OperatorTarget {
        workspace_id: WORKSPACE.to_owned(),
        instance_id: INSTANCE.to_owned(),
    }
}

fn choices() -> Vec<Json> {
    vec![
        json!({ "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" }),
        json!({ "optionId": "reject-once", "name": "Reject once", "kind": "reject_once" }),
        json!({ "optionId": "cancel", "name": "Cancel", "kind": "reject_once" }),
        json!({ "optionId": "remember", "name": "Remember", "kind": "allow_always" }),
        json!({ "optionId": "remember-deny", "name": "Remember denial", "kind": "reject_always" }),
    ]
}

fn command() -> Json {
    json!({ "command": COMMAND, "cwd": CWD, "additionalPermissions": { "network": false } })
}

/// What the peer does and what its client told it. Its effects are these counters: it runs nothing.
struct Peer {
    tool_call: Json,
    offered: Vec<Json>,
    /// How many asks one prompt makes, each once the one before it was answered.
    asks: usize,
    /// Tell of the tool call, and never ask.
    update_only: bool,
    replies: RefCell<Vec<Json>>,
    executions: Cell<usize>,
    death: Latch,
}

impl Peer {
    /// JSON-RPC over real ACP framing, until the client hangs up or the agent dies.
    async fn play(self: Rc<Self>, mut script: Script) {
        tokio::select! {
            () = self.speak(&mut script) => {}
            () = self.death.wait() => {}
        }
    }

    async fn speak(&self, script: &mut Script) {
        let mut prompt: Option<Json> = None;
        let (mut count, mut in_turn) = (0, 0);
        while let Some(message) = script.read().await {
            match message["method"].as_str() {
                Some("initialize") => {
                    let version = &message["params"]["protocolVersion"];
                    let result = json!({ "protocolVersion": version, "agentCapabilities": {} });
                    script.answer(&message, result).await;
                }
                Some("session/new") => script.answer(&message, json!({ "sessionId": SESSION })).await,
                Some("session/prompt") if self.update_only => {
                    let mut update = self.tool_call.clone();
                    update["sessionUpdate"] = json!("tool_call");
                    let params = json!({ "sessionId": SESSION, "update": update });
                    script
                        .write(json!({ "jsonrpc": "2.0", "method": "session/update", "params": params }))
                        .await;
                    script.answer(&message, json!({ "stopReason": "end_turn" })).await;
                }
                Some("session/prompt") => {
                    (count, in_turn) = (count + 1, 1);
                    prompt = Some(message);
                    self.ask(script, count).await;
                }
                Some("session/cancel") => {
                    if let Some(prompt) = prompt.take() {
                        script.answer(&prompt, json!({ "stopReason": "cancelled" })).await;
                    }
                }
                Some(_) => {}
                None => {
                    let asked = message["id"].as_str().is_some_and(|id| id.starts_with("permission-"));
                    let Some(result) = message.get("result").filter(|_| asked) else {
                        continue;
                    };
                    self.replies.borrow_mut().push(result.clone());
                    let Some(asking) = prompt.take() else { continue };
                    if result["outcome"] == json!({ "outcome": "selected", "optionId": "allow-once" }) {
                        self.executions.set(self.executions.get() + 1);
                    }
                    if in_turn < self.asks {
                        (count, in_turn) = (count + 1, in_turn + 1);
                        prompt = Some(asking);
                        self.ask(script, count).await;
                    } else {
                        script.answer(&asking, json!({ "stopReason": "end_turn" })).await;
                    }
                }
            }
        }
    }

    async fn ask(&self, script: &mut Script, count: usize) {
        script
            .write(json!({
                "jsonrpc": "2.0",
                "id": format!("permission-{count}"),
                "method": "session/request_permission",
                "params": { "sessionId": SESSION, "toolCall": self.tool_call, "options": self.offered },
            }))
            .await;
    }

    fn die(&self) {
        self.death.release();
    }
}

/// The peer's host. It forbids every other host I/O, and counts what was tried.
struct Host {
    peer: Rc<ScriptedHost>,
    spec: HostSpec,
    files: Rc<NoFiles>,
}

#[derive(Default)]
struct NoFiles(Cell<usize>);

impl NoFiles {
    fn forbidden<T>(&self) -> Result<T> {
        self.0.set(self.0.get() + 1);
        Err(OrreryError::plain("#506 fixture forbids host I/O"))
    }
}

#[async_trait(?Send)]
impl HostFileSystem for NoFiles {
    async fn read_file(&self, _: &str) -> Result<String> {
        self.forbidden()
    }
    async fn read_file_bytes(&self, _: &str, _: ReadBytesOptions) -> Result<Vec<u8>> {
        self.forbidden()
    }
    async fn write_file(&self, _: &str, _: &str) -> Result<()> {
        self.forbidden()
    }
    async fn write_file_bytes(&self, _: &str, _: WriteBytesSource) -> Result<()> {
        self.forbidden()
    }
    async fn exists(&self, _: &str) -> Result<bool> {
        self.forbidden()
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        self.forbidden()
    }
    async fn mkdirp(&self, _: &str) -> Result<()> {
        self.forbidden()
    }
}

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.files.clone()
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.peer.spawn_agent(agent, options).await
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        self.files.forbidden()
    }
    fn join_path(&self, parts: &[&str]) -> String {
        parts.join("/")
    }
}

struct Synthetic;

#[async_trait(?Send)]
impl WorkspaceProvider for Synthetic {
    fn name(&self) -> &str {
        "synthetic"
    }
    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        let mut workspace = Workspace::new("synthetic-host".to_owned(), CWD.to_owned());
        workspace.provider = Some("synthetic".to_owned());
        Ok(workspace)
    }
}

/// `{ port, executionSignal }`.
struct Live {
    port: Rc<LiveHumanInput>,
    execution: AbortController,
}

impl LiveExecution for Live {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }
    fn execution_signal(&self, _: &str) -> AbortSignal {
        self.execution.signal()
    }
}

/// Opens the real ACP sessions, and keeps the invocations that their asks name.
#[derive(Default)]
struct Sessions {
    invocations: Rc<RefCell<Vec<PermissionInvocation>>>,
    session: RefCell<Option<Rc<dyn AgentSession>>>,
}

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, mut options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let (invocations, ask) = (self.invocations.clone(), options.ask_permission.take().unwrap());
        options.ask_permission = Some(Rc::new(move |request, invocation, judged| {
            invocations.borrow_mut().extend(invocation.clone());
            ask(request, invocation, judged)
        }));
        let session = open_acp_session(options).await?;
        self.session.replace(Some(session.clone()));
        Ok(session)
    }
}

fn forbidden(message: &str) -> OrreryError {
    ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, message).into()
}

/// Only `inputs.answer`, for one responder.
struct Answers {
    control: ControlModel,
    responder: Rc<Responder>,
    responder_gone: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl OperatorMutationComposition for Answers {
    async fn current(&self, invocation: &MethodContext, _: &str) -> Result<MethodContext> {
        if self.responder_gone.get() {
            return Err(forbidden("synthetic responder revoked"));
        }
        Ok(invocation.clone())
    }

    async fn invoke_legacy(&self, method: &str, params: Json, invocation: MethodContext) -> Result<Json> {
        assert_eq!(method, "inputs.answer", "Only synthetic answer supported");
        let params = InputsAnswerParams::parse(&params)?;
        let call = AnswerCall {
            actor: Some(self.responder.actor.clone()),
            authority: Some(self.responder.clone()),
            expected: invocation.operator_decision_target,
        };
        Ok(to_value(&self.control.answer_input(params, call).await?))
    }
}

struct Extra {
    ordinary: bool,
    asks: usize,
    two_turns: bool,
    update_only: bool,
    offered: Vec<Json>,
    /// `None`: a tool call that shows no input.
    raw_input: Option<Json>,
    timeout_ms: Option<i64>,
}

impl Default for Extra {
    fn default() -> Self {
        Extra {
            ordinary: false,
            asks: 1,
            two_turns: false,
            update_only: false,
            offered: choices(),
            raw_input: Some(command()),
            timeout_ms: None,
        }
    }
}

struct Fixture {
    stores: Stores,
    live: Rc<Live>,
    peer: Rc<Peer>,
    files: Rc<NoFiles>,
    sessions: Rc<Sessions>,
    responder: Rc<Responder>,
    responder_gone: Rc<Cell<bool>>,
    reader_gone: Rc<Cell<bool>>,
    projection: OperatorReadModel,
    methods: MethodTable,
    run_id: String,
    done: Promise<Result<RunState>>,
}

/// One run that the test looks at, and its end whatever the test did.
fn conforms(extra: Extra, test: impl AsyncFnOnce(&Fixture)) {
    local(async {
        let fixture = Fixture::open(extra).await;
        test(&fixture).await;
        fixture.close().await;
    });
}

impl Fixture {
    async fn open(extra: Extra) -> Self {
        let mut tool_call = json!({
            "toolCallId": "reused-tool-id",
            "title": "Run command",
            "kind": if extra.ordinary { "read" } else { "execute" },
        });
        if extra.ordinary {
            tool_call["locations"] = json!([{ "path": format!("{CWD}/fixture.txt") }]);
        }
        if let Some(raw_input) = extra.raw_input {
            tool_call["rawInput"] = raw_input;
        }
        let peer = Rc::new(Peer {
            tool_call,
            offered: extra.offered,
            asks: extra.asks,
            update_only: extra.update_only,
            replies: RefCell::default(),
            executions: Cell::default(),
            death: Latch::new(),
        });
        let playing = peer.clone();
        let files = Rc::new(NoFiles::default());
        let host = Rc::new(Host {
            peer: ScriptedHost::new(move |script| playing.clone().play(script)),
            spec: LocalHost::new("synthetic-host".to_owned()).into(),
            files: files.clone(),
        });
        let agents = AgentRegistry::new(system_clock());
        agents.add_host(host).unwrap();
        let agent = json!({
            "id": "synthetic-agent",
            "hostId": "synthetic-host",
            "command": "never-spawned-506",
            "sessionMode": "per-run",
            "permissions": if extra.ordinary { json!({}) } else { json!({ "default": "ask" }) },
        });
        agents.add_agent(AgentSpec::parse(&agent).unwrap()).unwrap();
        let mut workflows = WorkflowRegistry::default();
        workflows.register(workflow(&stringify(&graph(extra.two_turns, extra.timeout_ms))));

        let stores = memory_stores(None);
        let live = Rc::new(Live {
            port: Rc::new(LiveHumanInput::new(INSTANCE).unwrap()),
            execution: AbortController::new(),
        });
        let sessions = Rc::new(Sessions::default());
        let mut options = OrchestratorOptions::new(
            stores.clone(),
            Rc::new(agents),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            sessions.clone(),
        );
        options.workspace_provider = Some(Rc::new(Synthetic));
        options.live_input = Some(live.clone());
        let orchestrator = Engine::new(options);
        let start = StartRunOptions {
            workflow_id: Some("synthetic-506".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = orchestrator.start_run(start, None).await.unwrap();

        let responder_gone = Rc::new(Cell::new(false));
        let responder = Responder::new(actor("synthetic-responder", "synthetic-credential"));
        let (gone, own_run) = (responder_gone.clone(), run_id.clone());
        responder.authorize.always(move |(target, standing), _| {
            let refused = gone.get() || target.run_id != own_run || standing;
            async move {
                match refused {
                    true => Err(forbidden("synthetic authority refused")),
                    false => Ok(()),
                }
            }
        });
        let reader_gone = Rc::new(Cell::new(false));
        let composition = Answers {
            control: control(orchestrator.clone()),
            responder: responder.clone(),
            responder_gone: responder_gone.clone(),
        };
        let sources = OperatorMutationSources {
            composition: Rc::new(composition),
            identity: deployment(),
            control: true,
            reads: true,
            requests: None,
            admissions: None,
            commands: None,
            continuations: None,
            revisions: None,
            maintenance: None,
        };
        let projection = projection(&stores, &live.port, &run_id, &reader_gone);
        let driven = run_id.clone();
        Fixture {
            stores,
            live,
            peer,
            files,
            sessions,
            responder,
            responder_gone,
            reader_gone,
            projection,
            methods: operator_mutation_methods(Some(sources)),
            done: Promise::spawn(async move { orchestrator.run(&driven).await }),
            run_id,
        }
    }

    async fn close(&self) {
        self.live.port.close();
        let session = self.sessions.session.borrow().clone();
        if let Some(session) = &session {
            session.cancel().await.unwrap();
        }
        let _ = self.done().await;
        if let Some(session) = &session {
            session.close().await.unwrap();
        }
        self.peer.die();
        assert_eq!(self.files.0.get(), 0, "the host was asked for I/O");
    }

    /// The run's end, which every test reaches in far less.
    async fn done(&self) -> Result<RunState> {
        tokio::time::timeout(Duration::from_secs(20), self.done.clone())
            .await
            .expect("the run ends")
    }

    async fn answer(&self, target: &Json, option_id: &str) -> Result<Json> {
        let method = &self.methods["operator.answer"];
        let params = json!({
            "target": deployment(),
            "decision": { "lifetime": "live", "live": target, "optionId": option_id },
        });
        let params = method.params.parse(&params).unwrap();
        (method.handle)(params, MethodContext::default()).await
    }

    async fn page(&self) -> Result<Vec<Json>> {
        let asked = json!({
            "target": deployment(), "collection": "inputs", "runId": self.run_id, "limit": 50,
        });
        let page = self.projection.page(&asked).await?;
        Ok(page.items.iter().map(to_value).collect())
    }

    /// The target of the ask that waits now.
    async fn pending(&self) -> Json {
        let asked = async {
            loop {
                let rows = self.page().await.unwrap();
                if let Some(row) = rows.iter().find(|row| row["live"]["state"] == "pending") {
                    return row["live"]["target"].clone();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), asked)
            .await
            .expect("an ask")
    }

    fn state(&self, target: &Json) -> LiveInputState {
        self.live.port.inspect(&decision(target))
    }

    /// The run's log with its protected payloads, which no answer of the operator's carries.
    async fn history(&self) -> Vec<OrreryEvent> {
        let events = self.stores.events.read(&self.run_id).await.unwrap();
        execution_events(events, &*self.stores.execution).await.unwrap()
    }

    async fn logged(&self, kind: OrreryEventType) -> Vec<Json> {
        let history = self.history().await;
        let these = history.iter().filter(|event| event.event_type() == kind);
        these.map(|event| to_value(event)["payload"].clone()).collect()
    }

    fn replies(&self) -> Vec<Json> {
        self.peer.replies.borrow().clone()
    }

    fn executions(&self) -> usize {
        self.peer.executions.get()
    }
}

fn graph(two_turns: bool, timeout_ms: Option<i64>) -> Json {
    let mut work = json!({ "type": "agent", "agent": "synthetic-agent", "prompt": "synthetic" });
    if let Some(timeout_ms) = timeout_ms {
        work["completion"] = json!({ "timeoutMs": timeout_ms });
    }
    let mut nodes = json!({ "start": { "type": "start" }, "work": work, "end": { "type": "end" } });
    let mut edges = json!([{ "from": "start", "to": "work" }, { "from": "work", "to": "end" }]);
    if two_turns {
        nodes["second"] = json!({ "type": "agent", "agent": "synthetic-agent", "prompt": "synthetic again" });
        edges = json!([
            { "from": "start", "to": "work" },
            { "from": "work", "to": "second" },
            { "from": "second", "to": "end" },
        ]);
    }
    json!({ "id": "synthetic-506", "name": "Synthetic 506", "start": "start", "nodes": nodes, "edges": edges })
}

/// The operator's pages of this run, for a reader who may be revoked.
fn projection(
    stores: &Stores,
    port: &Rc<LiveHumanInput>,
    run_id: &str,
    reader_gone: &Rc<Cell<bool>>,
) -> OperatorReadModel {
    let gone = reader_gone.clone();
    let current = move || -> Result<Principal> {
        if gone.get() {
            return Err(forbidden("synthetic reader revoked"));
        }
        let permissions = [Permission::RunsRead, Permission::InputsAnswer];
        let scope = scope("synthetic-506", RunScope::Owned);
        let credential = Some("synthetic-credential");
        Ok(principal("synthetic-responder", credential, &permissions, scope))
    };
    let own = run_id.to_owned();
    let allows_run: AllowsRun = Rc::new(move |_, run_id| {
        let allowed = run_id == own;
        Box::pin(async move { Ok(allowed) })
    });
    let mut options = OperatorReadOptions::new(
        deployment(),
        "synthetic-506",
        OperatorDiscoveryProtocol { major: 2, minor: 0 },
        Rc::new(move || {
            let found = current();
            Box::pin(async move { found })
        }),
        allows_run.clone(),
        Rc::new(|_| vec!["operator.page".to_owned(), "operator.answer".to_owned()]),
    );
    options.collections = operator_event_collections(EventCollections {
        events: stores.events.clone(),
        leases: None,
        allows_run,
        live: Some(port.clone()),
    });
    OperatorReadModel::new(options).unwrap()
}

/// The target as the port knows it.
fn decision(target: &Json) -> LiveDecisionTarget {
    let text = |key: &str| target[key].as_str().unwrap().to_owned();
    LiveDecisionTarget {
        identity: LiveDecisionIdentity {
            instance_id: text("instanceId"),
            session_id: text("sessionId"),
            turn_id: text("turnId"),
            invocation_id: text("invocationId"),
        },
        run_id: text("runId"),
        step_run_id: text("stepRunId"),
        request_id: text("requestId"),
    }
}

fn selected(option_id: &str) -> Json {
    json!({ "outcome": { "outcome": "selected", "optionId": option_id } })
}

fn omits_the_context(row: &Json) -> bool {
    let omitted = row["omitted"].as_array().unwrap();
    omitted.contains(&json!("context"))
}

#[test]
fn ordinary_workspace_reads_need_no_invented_live_approval() {
    let ordinary = Extra {
        ordinary: true,
        ..Extra::default()
    };
    conforms(ordinary, async |f| {
        assert_eq!(f.done().await.unwrap().run.status, RunStatus::Completed);
        assert!(f.sessions.invocations.borrow().is_empty());
        assert_eq!(f.logged(OrreryEventType::HumanRequested).await, [Json::Null; 0]);
        assert_eq!(f.replies(), [selected("allow-once")]);
    });
}

#[test]
fn keeps_the_exact_lifetime_and_the_offered_one_shot_choices_and_shows_no_command() {
    conforms(Extra::default(), async |f| {
        let target = f.pending().await;
        let invocation = f.sessions.invocations.borrow()[0].clone();
        assert_eq!(target["instanceId"], INSTANCE);
        assert_eq!(target["sessionId"], invocation.session_id);
        assert_eq!(target["turnId"], invocation.turn_id);
        assert_eq!(target["invocationId"], invocation.invocation_id);
        let rows = f.page().await.unwrap();
        let offered = rows[0]["options"].as_array().unwrap().iter();
        let offered: Vec<_> = offered.map(|option| option["id"].clone()).collect();
        assert_eq!(offered, ["allow-once", "reject-once", "cancel"]);
        assert!(omits_the_context(&rows[0]));
        let shown = stringify(&rows);
        assert!(!shown.contains(COMMAND) && !shown.contains(CWD), "{shown}");
        let requested = f.logged(OrreryEventType::HumanRequested).await.remove(0);
        assert_eq!(requested["liveDecision"]["sessionId"], invocation.session_id);
        assert_eq!(requested["context"]["toolCall"]["rawInput"], command());

        assert_eq!(code(f.answer(&target, "remember").await), "RUN_STATE");
        assert_eq!(f.state(&target), LiveInputState::Pending);
        f.answer(&target, "allow-once").await.unwrap();
        f.done().await.unwrap();
        assert_eq!(f.executions(), 1);
        let answered = f.logged(OrreryEventType::HumanAnswered).await;
        assert_eq!(answered.len(), 1);
        assert_eq!(answered[0]["answer"], "allow-once");
        assert_eq!(answered[0]["actor"]["principalId"], "synthetic-responder");
        assert_eq!(code(f.answer(&target, "allow-once").await), "RUN_STATE");
        assert_eq!(f.executions(), 1);
    });
}

#[test]
fn a_refusal_and_a_cancel_reach_the_agent_and_authorize_no_execution() {
    for option in ["reject-once", "cancel"] {
        conforms(Extra::default(), async |f| {
            f.answer(&f.pending().await, option).await.unwrap();
            f.done().await.unwrap();
            assert_eq!(f.replies(), [selected(option)]);
            assert_eq!(f.executions(), 0);
        });
    }
}

#[test]
fn a_wrong_identity_neither_authorizes_nor_consumes_the_original_callback() {
    let keys = [
        "runId",
        "stepRunId",
        "requestId",
        "instanceId",
        "sessionId",
        "turnId",
        "invocationId",
    ];
    for key in keys {
        conforms(Extra::default(), async |f| {
            let target = f.pending().await;
            let mut wrong = target.clone();
            wrong[key] = json!("wrong-synthetic-identity");
            assert_eq!(code(f.answer(&wrong, "allow-once").await), "RUN_STATE", "{key}");
            assert_eq!(f.state(&target), LiveInputState::Pending, "{key}");
            assert_eq!(f.replies(), [Json::Null; 0], "{key}");
            assert_eq!(f.logged(OrreryEventType::HumanAnswered).await, [Json::Null; 0], "{key}");
            f.answer(&target, "reject-once").await.unwrap();
            f.done().await.unwrap();
            assert_eq!(f.executions(), 0, "{key}");
        });
    }
}

#[test]
fn a_second_invocation_needs_a_fresh_answer() {
    for two_turns in [false, true] {
        let extra = Extra {
            asks: if two_turns { 1 } else { 2 },
            two_turns,
            ..Extra::default()
        };
        conforms(extra, async |f| {
            let first = f.pending().await;
            f.answer(&first, "allow-once").await.unwrap();
            let second = f.pending().await;
            assert_ne!(second["requestId"], first["requestId"]);
            assert_ne!(second["invocationId"], first["invocationId"]);
            assert_eq!(second["sessionId"], first["sessionId"]);
            assert_eq!(second["turnId"] == first["turnId"], !two_turns);
            assert_eq!(code(f.answer(&first, "allow-once").await), "RUN_STATE");
            assert_eq!(f.state(&second), LiveInputState::Pending);
            f.answer(&second, "reject-once").await.unwrap();
            f.done().await.unwrap();
            assert_eq!(f.executions(), 1);
            assert_eq!(f.replies().len(), 2);
        });
    }
}

#[test]
fn of_two_responders_at_once_one_choice_reaches_the_agent_and_one_answer_is_recorded() {
    conforms(Extra::default(), async |f| {
        let target = f.pending().await;
        let (allowed, refused) = tokio::join!(f.answer(&target, "allow-once"), f.answer(&target, "reject-once"));
        assert_eq!([&allowed, &refused].iter().filter(|answer| answer.is_ok()).count(), 1);
        f.done().await.unwrap();
        assert_eq!(f.replies().len(), 1);
        assert!(f.executions() <= 1);
        assert_eq!(f.logged(OrreryEventType::HumanAnswered).await.len(), 1);
    });
}

/// `reason` ends the ask that waits, and no answer brings its authorization back.
fn expires(reason: impl AsyncFnOnce(&Fixture, &Json)) {
    conforms(Extra::default(), async |f| {
        let target = f.pending().await;
        reason(f, &target).await;
        let expired = async {
            while f.state(&target) != LiveInputState::Expired {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let expired = tokio::time::timeout(Duration::from_secs(20), expired).await;
        expired.expect("the ask expires");
        assert_eq!(code(f.answer(&target, "allow-once").await), "RUN_STATE");
        let _ = f.done().await;
        assert_eq!(f.executions(), 0);
        assert_eq!(f.logged(OrreryEventType::HumanAnswered).await, [Json::Null; 0]);
    });
}

#[test]
fn a_cancelled_turn_expires_its_callback() {
    expires(async |f, _| {
        let session = f.sessions.session.borrow().clone().unwrap();
        session.cancel().await.unwrap();
    });
}

#[test]
fn the_agents_death_expires_its_callback() {
    expires(async |f, _| f.peer.die());
}

#[test]
fn the_owners_shutdown_expires_a_callback() {
    expires(async |f, _| f.live.port.close());
}

#[test]
fn a_revoked_execution_expires_a_callback() {
    expires(async |f, _| f.live.execution.abort("synthetic authority revoked"));
}

#[test]
fn a_lost_lease_expires_a_callback() {
    expires(async |f, target| {
        let leases = f.stores.leases.list().await.unwrap();
        let resource = format!("run:{}", f.run_id);
        let lease = leases.iter().find(|lease| lease.resource == resource).unwrap();
        f.stores.leases.release(lease).await.unwrap();
        assert_eq!(code(f.answer(target, "allow-once").await), "RUN_LEASED");
    });
}

#[test]
fn a_turns_timeout_expires_the_same_callback() {
    let limited = Extra {
        timeout_ms: Some(500),
        ..Extra::default()
    };
    conforms(limited, async |f| {
        let target = f.pending().await;
        let _ = f.done().await;
        assert_eq!(f.state(&target), LiveInputState::Expired);
        assert_eq!(code(f.answer(&target, "allow-once").await), "RUN_STATE");
        assert_eq!(f.executions(), 0);
    });
}

#[test]
fn a_restarted_daemon_has_no_original_callback_even_with_its_identity_and_history() {
    conforms(Extra::default(), async |f| {
        let target = f.pending().await;
        f.live.port.close();
        let _ = f.done().await;
        let restarted = LiveHumanInput::new("00000000-0000-4000-8000-000000000508").unwrap();
        let answer = LiveAnswer {
            target: decision(&target),
            option_id: "allow-once".to_owned(),
            note: None,
            standing: false,
        };
        let refused = restarted.answer(answer, &*f.responder, None).await.unwrap_err();
        assert!(refused.is(ErrorCode::RunState));
        assert_eq!(refused.details().unwrap()["liveInputState"], "owner-unavailable");
        assert_eq!(f.executions(), 0);
        restarted.close();
    });
}

#[test]
fn a_revoked_responder_and_a_revoked_reader_are_refused_and_the_callback_waits_on() {
    conforms(Extra::default(), async |f| {
        let target = f.pending().await;
        f.responder_gone.set(true);
        assert_eq!(code(f.answer(&target, "allow-once").await), "AUTH_FORBIDDEN");
        f.reader_gone.set(true);
        assert_eq!(code(f.page().await), "AUTH_FORBIDDEN");
        assert_eq!(f.state(&target), LiveInputState::Pending);
        assert_eq!(f.executions(), 0);
        assert_eq!(f.logged(OrreryEventType::HumanAnswered).await, [Json::Null; 0]);
    });
}

#[test]
fn asks_for_the_responders_authority_again_inside_the_lease() {
    conforms(Extra::default(), async |f| {
        let target = f.pending().await;
        let authorize = &f.responder.authorize;
        authorize.once(|_, _| async { Ok(()) });
        authorize.once(|_, _| async { Ok(()) });
        authorize.once(|_, _| async { Err(forbidden("revoked under fence")) });
        let refused = crate::support::refusal(f.answer(&target, "allow-once").await);
        assert_eq!(
            (refused.code.as_str(), refused.message.as_str()),
            ("AUTH_FORBIDDEN", "revoked under fence")
        );
        assert_eq!(authorize.count(), 3);
        assert_eq!(f.state(&target), LiveInputState::Pending);
        assert_eq!(f.replies(), [Json::Null; 0]);
    });
}

#[test]
fn a_client_that_reconnects_looks_without_a_replay() {
    for before_delivery in [true, false] {
        conforms(Extra::default(), async |f| {
            let target = f.pending().await;
            if before_delivery {
                let initial = f.page().await.unwrap();
                assert_eq!(f.page().await.unwrap(), initial);
                assert_eq!(f.replies(), [Json::Null; 0]);
            }
            // The acknowledged result is lost on purpose.
            f.answer(&target, "allow-once").await.unwrap();
            f.done().await.unwrap();
            assert_eq!(f.page().await.unwrap(), [Json::Null; 0]);
            assert_eq!(f.state(&target), LiveInputState::Expired);
            assert_eq!(f.executions(), 1);
            assert_eq!(code(f.answer(&target, "allow-once").await), "RUN_STATE");
            assert_eq!(f.logged(OrreryEventType::HumanAnswered).await.len(), 1);
        });
    }
}

#[test]
fn an_ask_without_its_command_or_directory_says_that_its_context_is_left_out() {
    let shown = [
        None,
        Some(json!({ "command": COMMAND })),
        Some(json!({ "cwd": CWD })),
        Some(json!({ "command": COMMAND, "cwd": CWD })),
    ];
    for raw_input in shown {
        let extra = Extra {
            raw_input: raw_input.clone(),
            ..Extra::default()
        };
        conforms(extra, async |f| {
            let target = f.pending().await;
            let requested = f.logged(OrreryEventType::HumanRequested).await.remove(0);
            assert_eq!(requested["question"], "Run command");
            let tool_call = &requested["context"]["toolCall"];
            assert_eq!(tool_call.get("rawInput"), raw_input.as_ref());
            assert!(omits_the_context(&f.page().await.unwrap()[0]));
            // An ask with only a title is allowed today: a gap in what is shown, and nothing that this
            // suite adds an enforcement for.
            f.answer(&target, "reject-once").await.unwrap();
            f.done().await.unwrap();
            assert_eq!(f.executions(), 0);
        });
    }
}

#[test]
fn choices_that_are_only_remembered_make_no_card_and_write_no_policy() {
    let mut offered = choices();
    offered.retain(|option| option["kind"].as_str().unwrap().ends_with("always"));
    let extra = Extra {
        offered,
        ..Extra::default()
    };
    conforms(extra, async |f| {
        let _ = f.done().await;
        assert_eq!(f.page().await.unwrap(), [Json::Null; 0]);
        assert_eq!(f.replies(), [json!({ "outcome": { "outcome": "cancelled" } })]);
        assert_eq!(f.logged(OrreryEventType::HumanRequested).await, [Json::Null; 0]);
        assert_eq!(f.logged(OrreryEventType::HumanAnswered).await, [Json::Null; 0]);
        assert_eq!(f.executions(), 0);
    });
}

#[test]
fn a_tool_update_alone_opens_no_callback_and_authorizes_nothing() {
    let extra = Extra {
        update_only: true,
        ..Extra::default()
    };
    conforms(extra, async |f| {
        f.done().await.unwrap();
        assert!(f.sessions.invocations.borrow().is_empty());
        assert_eq!(f.replies(), [Json::Null; 0]);
        assert_eq!(f.page().await.unwrap(), [Json::Null; 0]);
        assert!(!f.logged(OrreryEventType::AgentUpdate).await.is_empty());
        assert_eq!(f.executions(), 0);
    });
}
