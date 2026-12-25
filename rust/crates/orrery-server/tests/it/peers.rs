//! Peer collaboration as `start_daemon` mounts it (experimental flag `peer-collaboration`): which rows
//! are in the method table, who hears `peers.changed` on a socket, and what is refused over the wire.
//! What the methods answer is tested with their models. From packages/daemon/test:
//! peers-permission-373, peers-reads-377, peers-steer-1854, peers-presence-frames-2254,
//! peers-bridge-wire-376 and coordinator-peers-principal-1890. Synthetic credentials and ids only.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{AbortController, FakeClock, Json, JsonObject, OrreryError, Promise, Result, json, system_clock};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::features::only_features;
use orrery_core::peers::*;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_delegation::peer_bridge::{LocalPeerBridgeEnd, PeerBridge, PeerBridgeEnd, PeerBridgePass};
use orrery_delegation::peer_bridge_remote::RemotePeerBridgeEnd;
use orrery_delegation::remote_client::RemoteFault;
use orrery_engine::executors::builtin_executors;
use orrery_engine::executors::seams::StepSeams;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    AgentSpec, NodeCollaboration, PeerAction, PeerAttempt, PeerBinding, PeerBindingStep, PeerCollaborationConfig,
    PeerDeliveredVia, PeerDeliveryMode, PeerParticipant, PeerPresence, PeerScope, PeerScopeRun,
};
use orrery_peers::runtime::{PeerRuntime, PeerRuntimeOptions, create_peer_runtime};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions, PeerStepInput};
use orrery_protocol::generated::peers::*;
use orrery_protocol::{DaemonCapability, PeersSteerResult, PeersSteerResultOutcome};
use orrery_reads::ReadModel;
use orrery_run::model::{AgentRegistry, AgentSession, OpenSessionOptions, WorkflowRegistry};
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl, SessionFactory, SessionOrigin, StartRunOptions, run_lease_resource,
};
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_schema::Parse;
use orrery_server::{
    CoordinatorServiceSource, CoordinatorSource, DaemonHandle, DaemonOptions, MethodSources, PeerPrincipalSource,
    PeersSource, start_daemon,
};
use orrery_store::{InMemoryCoordinatorJournal, InMemoryMailboxJournal, LeaseRequest, Stores, memory_stores};
use orrery_testkit::FakeSession;
use orrery_testkit::agents::ScriptedHost;
use orrery_ui::peers_methods::PeerSteer;
use pretty_assertions::assert_eq;

use crate::security_harness::{issue, issue_only};
use crate::support::{Client, hello, request, rpc_as, run};

const FLAG: &str = "peer-collaboration";
/// 2026-12-10T09:00:00.000Z
pub const T0: i64 = 1_796_893_200_000;

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// What a test's daemon is made of: an engine that drives no run, and who may call.
pub struct World {
    pub stores: Stores,
    pub orchestrator: Rc<Engine>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
}

impl World {
    pub fn new() -> Self {
        let stores = memory_stores(None);
        let orchestrator = Engine::new(OrchestratorOptions::new(
            stores.clone(),
            Rc::new(AgentRegistry::new(system_clock())),
            Rc::new(WorkflowRegistry::default()),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        ));
        World {
            stores,
            orchestrator,
            credentials: Rc::new(CredentialStore::in_memory().unwrap()),
            ownership: OwnershipStore::in_memory(),
            audit: Rc::default(),
        }
    }

    /// A run's `run.created`, with these members besides.
    pub async fn created(&self, run_id: &str, more: Json) {
        let mut payload = json!({
            "workflowId": "team",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": "/work/peers", "repo": "peers", "branch": "main" },
            "vars": {},
        });
        for (name, value) in more.as_object().unwrap() {
            payload[name] = value.clone();
        }
        let event = json!({ "type": "run.created", "runId": run_id, "payload": payload });
        self.stores.events.append(from_value(event).unwrap()).await.unwrap();
    }

    pub async fn token(&self, principal: &str, preset: PresetName) -> String {
        issue(&self.credentials, principal, preset).await.token
    }

    /// A credential with these grants over every run.
    pub async fn granted(&self, principal: &str, permissions: &[Permission]) -> String {
        issue_only(&self.credentials, principal, permissions, RunScope::All)
            .await
            .token
    }

    /// The daemon, with `control` or `--read-only`, and what `set` gives it.
    pub async fn serve(&self, control: bool, set: impl FnOnce(&mut DaemonOptions)) -> DaemonHandle {
        let reads = Rc::new(ReadModel::new(self.orchestrator.clone(), None));
        let engine = EngineSource::new(self.orchestrator.clone());
        let mut capabilities = vec![DaemonCapability::RunsRead];
        capabilities.extend(control.then_some(DaemonCapability::RunsControl));
        let mut sources = MethodSources::new("test", capabilities);
        sources.source = Some(engine.clone());
        if control {
            sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator: self.orchestrator.clone(),
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            })));
        }
        sources.reads = Some(reads);
        let auth = TokenAuthOptions {
            audit: Some(self.audit.clone()),
            ..TokenAuthOptions::new(self.credentials.clone(), self.ownership.clone(), engine)
        };
        let mut options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        set(&mut options);
        start_daemon(options).await.unwrap()
    }
}

/// The rows whose names begin with `family`, in the order `hello` lists them.
pub async fn offered(daemon: &DaemonHandle, token: &str, family: &str) -> Vec<String> {
    let answer = rpc_as(daemon, token, &hello(1)).await;
    let methods: Vec<String> = from_value(answer["result"]["methods"].clone()).unwrap();
    methods.into_iter().filter(|name| name.starts_with(family)).collect()
}

/// The code a call is refused with.
pub async fn refused(daemon: &DaemonHandle, token: &str, method: &str, params: Json) -> String {
    let answer = rpc_as(daemon, token, &request(1, method, params)).await;
    assert_eq!(answer["ok"], json!(false), "{method}: {answer}");
    answer["error"]["code"].as_str().unwrap().to_owned()
}

/// The result of a call that succeeds.
pub async fn result(daemon: &DaemonHandle, token: &str, method: &str, params: Json) -> Json {
    let answer = rpc_as(daemon, token, &request(1, method, params)).await;
    assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
    answer["result"].clone()
}

/// The daemon's own service over a mailbox in memory. As in the model tests it answers as the
/// TypeScript's `FakePeerService` where the two differ: an open participant reads `idle`, and every
/// artifact reference is readable to participants.
pub fn peer_service(clock: &FakeClock, set: impl FnOnce(&mut JournalPeerServiceOptions)) -> JournalPeerService {
    let clock = Rc::new(clock.clone());
    let mut options = JournalPeerServiceOptions::new(Rc::new(InMemoryMailboxJournal::new(clock.clone())));
    options.clock = clock;
    options.presence = Some(Rc::new(|_, _| Box::pin(async { Ok(PeerPresence::Idle) })));
    options.artifact_visible = Some(Rc::new(|_, _| Box::pin(async { Ok(true) })));
    set(&mut options);
    JournalPeerService::new(options)
}

pub fn scope(root_run_id: &str) -> PeerScope {
    PeerScope::Run(PeerScopeRun {
        scope_id: peer_run_scope_id(root_run_id),
        root_run_id: root_run_id.to_owned(),
    })
}

/// A step of `run_id`, in the tree of `root_run_id`.
pub fn registration(root_run_id: &str, run_id: &str, name: &str) -> PeerRegistration {
    PeerRegistration {
        scope: scope(root_run_id),
        binding: PeerBinding::Step(PeerBindingStep::new(
            run_id.to_owned(),
            format!("step-{name}"),
            name.to_owned(),
        )),
        groups: vec!["build-team".to_owned()],
        role: None,
        label: name.to_owned(),
        owner_principal_id: "bot".to_owned(),
        attempt: PeerAttempt::new(format!("step-{name}")),
        can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
        delivery_mode: PeerDeliveryMode::Tools,
        steer: false,
        inbox_turns: 1,
        bridged: None,
        limits: None,
        max_participants: None,
    }
}

pub fn caller(participant: PeerParticipant) -> PeerCaller {
    PeerCaller {
        scope_id: participant.scope_id,
        participant_id: participant.participant_id,
        generation: participant.generation,
    }
}

async fn join(service: &JournalPeerService, root_run_id: &str, run_id: &str, name: &str) -> PeerCaller {
    let registration = registration(root_run_id, run_id, name);
    caller(service.register(registration).await.unwrap())
}

/// A message under a key of its own, `call`.
fn message(from: &PeerCaller, to: &PeerCaller, body: &str, call: &str) -> PeerSendInput {
    PeerSendInput {
        to: vec![to.participant_id.clone()],
        body: body.to_owned(),
        idempotency_key: derived_peer_idempotency_key(&from.participant_id, from.generation, call, None),
        ..PeerSendInput::default()
    }
}

/// Take what waits for `caller`, as its tools do.
async fn inbox(service: &JournalPeerService, caller: &PeerCaller) -> Vec<PeerHandedMessage> {
    let batch = service.claim(caller, PeerClaimOptions::via(PeerDeliveredVia::Tools));
    let batch = batch.await.unwrap();
    if let Some(claim) = &batch.claim_id {
        service.confirm(caller, claim).await.unwrap();
    }
    batch.messages
}

pub fn peers(service: &JournalPeerService) -> PeersSource {
    PeersSource {
        service: Rc::new(service.clone()),
        warn: None,
        steer: None,
        principals: None,
    }
}

fn config() -> Option<PeerCollaborationConfig> {
    from_value(json!({ "groups": { "build-team": { "maxParticipants": 4 } } })).unwrap()
}

fn runtime(orchestrator: &Rc<Engine>) -> PeerRuntime {
    let mut options = PeerRuntimeOptions::new(orchestrator.clone(), Rc::new(config));
    options.allow_memory = true;
    options.service = Box::new(|service| service.presence_interval_ms = Some(20));
    create_peer_runtime(options).unwrap().unwrap()
}

/// Makes a bridge of two ends.
pub type Bridges = Rc<dyn Fn(Rc<dyn PeerBridgeEnd>, Rc<dyn PeerBridgeEnd>) -> PeerBridge>;

/// Runs an agent step by keeping what the engine gives it.
#[derive(Default)]
struct Keeps(RefCell<Rc<StepSeams>>);

#[async_trait(?Send)]
impl NodeExecutor for Keeps {
    fn node_type(&self) -> &'static str {
        "agent"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        *self.0.borrow_mut() = StepSeams::of(&*ctx);
        Ok(StepOutcome::completed_data(JsonObject::new()))
    }
}

/// Bridges with the batch bounds that the engine gives a delegated step under the default limits: 16
/// messages and 64 KiB. The type of the bounds is orrery-contracts', which these tests have no
/// dependency on, so they come from where a delegating session has them: the engine, for such a step.
pub async fn bridges() -> Bridges {
    let agents = AgentRegistry::new(system_clock());
    agents.add_host(ScriptedHost::new(|_| async {})).unwrap();
    let worker = json!({ "id": "worker", "type": "orrery-daemon", "profile": "box-a", "workflow": "remote" });
    agents.add_agent(AgentSpec::parse(&worker).unwrap()).unwrap();
    let mut workflows = WorkflowRegistry::default();
    let delegating = r#"
id: delegating
name: delegating
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: worker
    prompt: go
    collaboration: { group: build-team, can: [discover, send, receive] }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
"#;
    workflows.register(parse_workflow(delegating, "delegating.yaml").unwrap());
    let mut options = OrchestratorOptions::new(
        memory_stores(None),
        Rc::new(agents),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    let kept = Rc::new(Keeps::default());
    let executors = builtin_executors();
    executors.register(kept.clone());
    options.executors = Some(Rc::new(executors));
    let engine = Engine::new(options);
    let runtime = runtime(&engine);
    runtime.start().await.unwrap();
    let start = StartRunOptions {
        workflow_id: Some("delegating".to_owned()),
        ..StartRunOptions::default()
    };
    let run_id = engine.start_run(start, None).await.unwrap();
    engine.run(&run_id).await.unwrap();
    runtime.stop().await;
    let step = kept.0.take();
    let limits = step.peer_bridge.as_ref().unwrap().limits;
    assert_eq!((limits.max_batch_messages, limits.max_batch_bytes), (16, 64 * 1024));
    Rc::new(move |home, remote| PeerBridge::new(home, remote, limits))
}

/// Answers every guidance as steered, and keeps who gave it.
fn steers(seen: &Rc<RefCell<Vec<(Json, String)>>>) -> PeerSteer {
    let seen = seen.clone();
    Rc::new(move |params, principal_id| {
        seen.borrow_mut().push((to_value(&params), principal_id));
        Box::pin(async { Ok(PeersSteerResult::new(PeersSteerResultOutcome::Steered)) })
    })
}

/// `run-root` with its child `run-child`, which are bot's, and `run-other`, which is eve's.
struct Trees {
    world: World,
    owner: String,
    bot: String,
    eve: String,
    /// `runs.read` over every run, and no more.
    reader: String,
    service: JournalPeerService,
    calls: Cell<u32>,
}

impl Trees {
    async fn new() -> Self {
        let world = World::new();
        world.created("run-root", json!({})).await;
        world.created("run-child", json!({ "parentRunId": "run-root" })).await;
        world.created("run-other", json!({})).await;
        world.ownership.record("run-root", "bot").unwrap();
        world.ownership.record("run-other", "eve").unwrap();
        Trees {
            owner: world.token("laptop", PresetName::Owner).await,
            bot: world.token("bot", PresetName::Client).await,
            eve: world.token("eve", PresetName::Client).await,
            reader: world.granted("reader", &[Permission::RunsRead]).await,
            service: peer_service(&FakeClock::at(T0), |_| {}),
            world,
            calls: Cell::new(0),
        }
    }

    /// The daemon of a store that has an identity, with control and this source.
    async fn serve(&self, source: PeersSource) -> DaemonHandle {
        let set = |options: &mut DaemonOptions| {
            options.workspace_id = Some("ws-here".to_owned());
            options.peers = Some(source);
        };
        self.world.serve(true, set).await
    }

    async fn send(&self, from: &PeerCaller, to: &PeerCaller, body: &str) -> String {
        self.calls.set(self.calls.get() + 1);
        let input = message(from, to, body, &format!("c{}", self.calls.get()));
        self.service.send(from, input).await.unwrap().message_id
    }
}

const CANCEL_AND_STEER: [&str; 2] = [PEERS_MESSAGES_CANCEL_METHOD, PEERS_STEER_METHOD];

/// "are not served with the flag off, or without a peer service" and "is served beside control only,
/// and never by a read-only daemon" (peers-reads-377); "is not served read-only, without the engine's
/// delivery, or with the flag off" (peers-steer-1854); "is listed with the flag, a peer source and
/// control, and not read-only or with the flag off" (peers-bridge-wire-376).
#[test]
fn are_listed_with_the_flag_a_peer_service_and_control() {
    run(async {
        let t = Trees::new().await;
        let listed = async |features: &[&'static str], control, set: &dyn Fn(&mut DaemonOptions)| {
            let _flags = only_features(features);
            let daemon = t.world.serve(control, set).await;
            let rows = offered(&daemon, &t.owner, "peers.").await;
            // What is not listed is not answered either.
            for method in PEER_READ_METHODS
                .iter()
                .chain(&CANCEL_AND_STEER)
                .chain(PEERS_BRIDGE_METHODS)
            {
                if !rows.iter().any(|row| row == method) {
                    assert_eq!(refused(&daemon, &t.owner, method, json!({})).await, "PROTOCOL_METHOD");
                }
            }
            daemon.close().await.unwrap();
            rows
        };
        let steer = steers(&Rc::default());
        let everything = |options: &mut DaemonOptions| {
            options.workspace_id = Some("ws-here".to_owned());
            options.peers = Some(PeersSource {
                steer: Some(steer.clone()),
                ..peers(&t.service)
            });
        };
        let all = [PEER_READ_METHODS, &CANCEL_AND_STEER, PEERS_BRIDGE_METHODS].concat();
        assert_eq!(listed(&[FLAG], true, &everything).await, all);
        // A `--read-only` daemon.
        assert_eq!(listed(&[FLAG], false, &everything).await, PEER_READ_METHODS);
        // The flag off, or another one on.
        assert_eq!(listed(&[], true, &everything).await, [""; 0]);
        assert_eq!(listed(&["coordinator"], true, &everything).await, [""; 0]);
        // No peer service.
        let none = |options: &mut DaemonOptions| options.workspace_id = Some("ws-here".to_owned());
        assert_eq!(listed(&[FLAG], true, &none).await, [""; 0]);
        // Without the engine's live delivery.
        let no_steer = |options: &mut DaemonOptions| {
            everything(options);
            options.peers = Some(peers(&t.service));
        };
        let rows = [PEER_READ_METHODS, &[PEERS_MESSAGES_CANCEL_METHOD], PEERS_BRIDGE_METHODS].concat();
        assert_eq!(listed(&[FLAG], true, &no_steer).await, rows);
        // A store with no identity has nothing to name itself by to the other daemon.
        let no_identity = |options: &mut DaemonOptions| {
            everything(options);
            options.workspace_id = None;
        };
        let rows = [PEER_READ_METHODS, &CANCEL_AND_STEER].concat();
        assert_eq!(listed(&[FLAG], true, &no_identity).await, rows);
    });
}

/// `startDaemon` mounts the bridge with an identity and a peer service. Without the engine's log it
/// knows no run, and says so.
#[test]
fn the_bridges_rows_do_not_need_the_engines_log() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let t = Trees::new().await;
        let no_log = |options: &mut DaemonOptions| {
            options.workspace_id = Some("ws-here".to_owned());
            options.peers = Some(peers(&t.service));
            options.sources.source = None;
        };
        let daemon = t.world.serve(true, no_log).await;
        let on = json!({ "runId": "run-root", "group": "build-team" });
        let code = refused(&daemon, &t.owner, PEERS_BRIDGE_PARTICIPANTS_METHOD, on).await;
        assert_eq!(code, "RUN_NOT_FOUND");
        daemon.close().await.unwrap();
    });
}

/// The run's parent is read from the daemon's own log, so a child answers for its whole tree.
#[test]
fn a_child_run_answers_for_its_tree_from_the_daemons_log() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let t = Trees::new().await;
        let daemon = t.serve(peers(&t.service)).await;
        let a = join(&t.service, "run-root", "run-root", "a").await;
        let b = join(&t.service, "run-root", "run-child", "b").await;
        let sent = t.send(&a, &b, "hello").await;
        for run_id in ["run-root", "run-child"] {
            let on = json!({ "runId": run_id });
            let listed = result(&daemon, &t.bot, "peers.participants.list", on.clone()).await;
            let labels = listed["participants"].as_array().unwrap().iter();
            let mut labels: Vec<_> = labels.map(|one| one["label"].as_str().unwrap()).collect();
            labels.sort_unstable();
            assert_eq!(labels, ["a", "b"], "{run_id}");
            let messages = result(&daemon, &t.bot, "peers.messages.list", on).await;
            assert_eq!(messages["messages"][0]["messageId"], json!(sent), "{run_id}");
        }
        let cancel = json!({ "runId": "run-child", "messageId": sent });
        result(&daemon, &t.bot, PEERS_MESSAGES_CANCEL_METHOD, cancel).await;
        daemon.close().await.unwrap();
    });
}

/// "push peers.changed to a run stream on a child run, naming that run" (peers-reads-377).
#[test]
fn push_peers_changed_to_a_run_stream_on_a_child_run_naming_that_run() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let t = Trees::new().await;
        let daemon = t.serve(peers(&t.service)).await;
        let mut child_stream = Client::open_as(&daemon, &t.bot).await;
        child_stream.subscribe(json!({ "runId": "run-child" })).await;
        let mut root_stream = Client::open_as(&daemon, &t.bot).await;
        root_stream.subscribe(json!({ "runId": "run-root" })).await;
        let a = join(&t.service, "run-root", "run-root", "a").await;
        let b = join(&t.service, "run-root", "run-child", "b").await;
        t.send(&a, &b, "hello").await;
        // Three changes: two registrations and one admission.
        let on_child = child_stream.wait_for(PEERS_CHANGED, 3).await;
        let on_root = root_stream.wait_for(PEERS_CHANGED, 3).await;
        let sequences = |frames: &[Json]| {
            frames
                .iter()
                .map(|frame| frame["mailboxSeq"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(sequences(&on_child), sequences(&on_root));
        assert!(on_child.iter().all(|frame| frame["runId"] == json!("run-child")));
        assert!(on_root.iter().all(|frame| frame["runId"] == json!("run-root")));
        daemon.close().await.unwrap();
    });
}

/// "push peers.changed only to subscribers that can read the run, and to a run stream of that root"
/// (peers-reads-377).
#[test]
fn push_peers_changed_only_to_subscribers_that_can_read_the_run_and_to_a_run_stream_of_that_root() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let t = Trees::new().await;
        let daemon = t.serve(peers(&t.service)).await;
        let listen = async |token: &str, params: Json| {
            let mut client = Client::open_as(&daemon, token).await;
            client.subscribe(params).await;
            client
        };
        let mut owner = listen(&t.owner, json!({})).await;
        let mut bot = listen(&t.bot, json!({})).await;
        let mut eve = listen(&t.eve, json!({})).await;
        let mut root_stream = listen(&t.owner, json!({ "runId": "run-root" })).await;
        let mut other_stream = listen(&t.owner, json!({ "runId": "run-other" })).await;
        let a = join(&t.service, "run-root", "run-root", "a").await;
        let b = join(&t.service, "run-root", "run-child", "b").await;
        t.send(&a, &b, "hello").await;
        let heard = owner.wait_for(PEERS_CHANGED, 3).await;
        assert!((heard.iter()).all(|frame| frame["runId"] == json!("run-root") && frame["mailboxSeq"].is_number()));
        // Names no participant or message, and carries no run cursor.
        let mut names: Vec<_> = heard[0].as_object().unwrap().keys().collect();
        names.sort_unstable();
        assert_eq!(names, ["mailboxSeq", "runId", "subscriptionId"]);
        bot.wait_for(PEERS_CHANGED, 3).await;
        root_stream.wait_for(PEERS_CHANGED, 3).await;

        // A sentinel that every stream that can read run-other hears, after run-root's changes: frames
        // arrive in order on a socket, so once it is here anything about run-root would be too.
        join(&t.service, "run-other", "run-other", "x").await;
        owner.wait_for(PEERS_CHANGED, 4).await;
        for client in [&mut eve, &mut other_stream] {
            let frames = client.wait_for(PEERS_CHANGED, 1).await;
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0]["runId"], json!("run-other"));
        }
        // An answer comes after what was queued before it was asked for.
        for client in [&mut bot, &mut root_stream] {
            client.call("hello", hello(1)["params"].clone()).await;
            assert_eq!(client.wait_for(PEERS_CHANGED, 3).await.len(), 3);
        }
        daemon.close().await.unwrap();
    });
}

/// "tells idle → busy → listening → busy → idle with no message traffic, and each reads so"
/// (peers-presence-frames-2254), with the daemon's own peer runtime over the engine and the run's lease.
/// The turn ends in an error: a finished turn's result is a type of orrery-contracts.
#[test]
fn tells_idle_busy_listening_busy_idle_with_no_message_traffic_and_each_reads_so() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let t = Trees::new().await;
        let runtime = runtime(&t.world.orchestrator);
        runtime.start().await.unwrap();
        let daemon = t.serve(peers(&runtime.service)).await;
        // This daemon drives run-root: it holds the run's lease.
        let lease = LeaseRequest {
            resource: run_lease_resource("run-root"),
            holder: t.world.orchestrator.lease_holder().to_owned(),
            ttl_ms: None,
            note: None,
        };
        t.world.stores.leases.acquire(lease).await.unwrap();

        let node = json!({ "group": "build-team", "can": ["discover", "send", "receive"] });
        let node: NodeCollaboration = from_value(node).unwrap();
        let step = runtime.seam.for_step(PeerStepInput {
            root_run_id: "run-root".to_owned(),
            owner_principal_id: "bot".to_owned(),
            run_id: "run-root".to_owned(),
            step_run_id: "step-work".to_owned(),
            delegation_id: "step-work".to_owned(),
            node_id: "work".to_owned(),
            label: "work".to_owned(),
            role: None,
            branch_key: None,
            collaboration: resolve_node_collaboration(config().as_ref(), &node).unwrap(),
        });
        step.servers();
        let (turn, end_turn) = Promise::<()>::with_resolver();
        let mut session = FakeSession::new("sess_1", "local-a");
        session.served_local_mcp_servers = Some(vec!["orrery-peers".to_owned()]);
        session.on_prompt = Some(Box::new(move |_, _| {
            let turn = turn.clone();
            Box::pin(async move {
                turn.await;
                Err(OrreryError::plain("the turn ended"))
            })
        }));
        let session: Rc<dyn AgentSession> = Rc::new(session);
        step.opened(session.clone(), "local-a").await.unwrap();
        let view = step.tracked(session);
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut owner = Client::open_as(&daemon, &t.owner).await;
        owner.subscribe(json!({})).await;
        let mut eve = Client::open_as(&daemon, &t.eve).await;
        eve.subscribe(json!({})).await;
        let presence = async || {
            let on = json!({ "runId": "run-root" });
            let listed = result(&daemon, &t.owner, "peers.participants.list", on).await;
            listed["participants"][0]["presence"].as_str().unwrap().to_owned()
        };
        assert_eq!(presence().await, "idle");

        // The next presence frame after something was done, then what the participant reads.
        let mut heard = 0;
        let mut told = async |word: &str| {
            heard = owner.wait_for(PEERS_CHANGED, heard + 1).await.len();
            let read = async {
                while presence().await != word {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let read = tokio::time::timeout(Duration::from_secs(5), read).await;
            read.unwrap_or_else(|_| panic!("the participant does not read {word}"));
            // The interval passes, so the next change is told at once.
            tokio::time::sleep(Duration::from_millis(30)).await;
        };
        let prompted = orrery_base::spawn(async move { view.prompt("go".into(), Default::default()).await.is_err() });
        told("busy").await;
        let (service, caller) = (runtime.service.clone(), step.caller().unwrap());
        let abort = AbortController::new();
        let options = PeerWaitOptions {
            timeout_ms: 60_000,
            signal: Some(abort.signal()),
        };
        let waited = orrery_base::spawn(async move { service.wait(&caller, options).await.unwrap() });
        told("listening").await;
        abort.abort_default();
        told("busy").await;
        assert_eq!(waited.await.unwrap(), PeerWaitOutcome::Cancelled);
        end_turn.resolve(());
        told("idle").await;
        assert!(prompted.await.unwrap());

        // Every frame was presence alone: the reason, the scope's last sequence, the root run.
        let frames = owner.wait_for(PEERS_CHANGED, 4).await;
        for frame in &frames {
            assert_eq!(frame["reason"], json!("presence"));
            assert_eq!(frame["runId"], json!("run-root"));
            assert_eq!(frame["mailboxSeq"], frames[0]["mailboxSeq"]);
        }
        // Gated like every peers.changed: a credential that cannot read run-root hears none of them.
        eve.call("hello", hello(1)["params"].clone()).await;
        assert!(!eve.methods().contains(&PEERS_CHANGED), "{:?}", eve.methods());
        runtime.stop().await;
        daemon.close().await.unwrap();
    });
}

/// Each operation asks the grant the mounted table is guarded by, and a run that the caller cannot see
/// is not there (peers-reads-377, peers-steer-1854). `peers.use` (peers-permission-373) is what an
/// owner's agents run under: it opens none of the operator's methods.
#[test]
fn asks_each_grant_over_the_wire_and_hides_a_run_the_caller_cannot_see() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let t = Trees::new().await;
        let using = t.world.granted("using", &[Permission::PeersUse]).await;
        let seen = Rc::default();
        let daemon = t.serve(PeersSource {
            steer: Some(steers(&seen)),
            ..peers(&t.service)
        });
        let daemon = daemon.await;
        let a = join(&t.service, "run-root", "run-root", "a").await;
        let b = join(&t.service, "run-root", "run-child", "b").await;
        let sent = t.send(&a, &b, "hello").await;
        let calls = |run_id: &str| {
            [
                ("peers.participants.list", json!({ "runId": run_id })),
                ("peers.messages.list", json!({ "runId": run_id })),
                ("peers.messages.get", json!({ "runId": run_id, "messageId": sent })),
                (
                    PEERS_MESSAGES_CANCEL_METHOD,
                    json!({ "runId": run_id, "messageId": sent }),
                ),
                (
                    PEERS_STEER_METHOD,
                    json!({ "runId": run_id, "stepRunId": "step-a", "text": "stop" }),
                ),
            ]
        };
        for (method, params) in calls("run-root") {
            assert_eq!(
                refused(&daemon, &t.eve, method, params.clone()).await,
                "RUN_NOT_FOUND",
                "{method}"
            );
            assert_eq!(
                refused(&daemon, &using, method, params).await,
                "AUTH_FORBIDDEN",
                "{method}"
            );
        }
        // An unrestricted caller's guidance goes on to the engine, which is what finds the step.
        for (method, params) in calls("run-gone")
            .into_iter()
            .filter(|call| call.0 != PEERS_STEER_METHOD)
        {
            let code = refused(&daemon, &t.owner, method, params).await;
            assert_eq!(code, "RUN_NOT_FOUND", "{method}");
        }
        for (method, params) in calls("run-root") {
            if PEER_READ_METHODS.contains(&method) {
                result(&daemon, &t.reader, method, params).await;
            } else {
                assert_eq!(
                    refused(&daemon, &t.reader, method, params).await,
                    "AUTH_FORBIDDEN",
                    "{method}"
                );
            }
        }
        assert!(seen.borrow().is_empty());

        // The run's owner may: the engine is given its words as its own, and the audit log is not.
        let guidance = json!({ "runId": "run-root", "stepRunId": "step-a", "text": "check the tests" });
        let steered = result(&daemon, &t.bot, PEERS_STEER_METHOD, guidance.clone()).await;
        assert_eq!(steered, json!({ "outcome": "steered" }));
        assert_eq!(*seen.borrow(), [(guidance, "bot".to_owned())]);
        let records = to_value(&*t.world.audit.records.borrow());
        let of_steer = records
            .as_array()
            .unwrap()
            .iter()
            .rfind(|one| one["operation"] == json!(PEERS_STEER_METHOD));
        let of_steer = of_steer.unwrap();
        assert_eq!(of_steer["outcome"], json!("succeeded"));
        assert_eq!(of_steer["target"]["runId"], json!("run-root"));
        assert!(!records.to_string().contains("check the tests"));
        daemon.close().await.unwrap();
    });
}

const PARTICIPATION: [&str; 4] = [
    PEERS_JOIN_METHOD,
    PEERS_SEND_METHOD,
    PEERS_INBOX_METHOD,
    PEERS_ACK_METHOD,
];

fn threads() -> CoordinatorSource {
    let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(Default::default()));
    CoordinatorSource::Service(Box::new(CoordinatorServiceSource::new(journal, Rc::new(|| None))))
}

/// "is off unless both flags are on: no grant, no preset, no method, no tool", as far as the methods
/// (coordinator-peers-principal-1890).
#[test]
fn a_coordinator_thread_participates_only_with_both_flags_a_coordinator_service_and_control() {
    run(async {
        let t = Trees::new().await;
        // `hello` lists what its caller may call, so this one's credential has every grant there is.
        let owner = {
            let _flags = only_features(&[FLAG, "coordinator"]);
            t.world.token("casey", PresetName::Owner).await
        };
        let rows = async |features: &[&'static str], control, set: &dyn Fn(&mut DaemonOptions)| {
            let _flags = only_features(features);
            let daemon = t.world.serve(control, set).await;
            let mut rows = offered(&daemon, &owner, "peers.").await;
            rows.retain(|row| PARTICIPATION.contains(&row.as_str()));
            daemon.close().await.unwrap();
            rows
        };
        let mounted = |options: &mut DaemonOptions| {
            options.coordinator = Some(threads());
            options.peers = Some(PeersSource {
                principals: Some(PeerPrincipalSource::default()),
                ..peers(&t.service)
            });
        };
        let both = [FLAG, "coordinator"];
        assert_eq!(rows(&both, true, &mounted).await, PARTICIPATION);
        for one in [&[][..], &["coordinator"], &[FLAG]] {
            assert_eq!(rows(one, true, &mounted).await, [""; 0], "{one:?}");
        }
        assert_eq!(rows(&both, false, &mounted).await, [""; 0]);
        let no_coordinator = |options: &mut DaemonOptions| {
            mounted(options);
            options.coordinator = None;
        };
        assert_eq!(rows(&both, true, &no_coordinator).await, [""; 0]);
        let no_principals = |options: &mut DaemonOptions| {
            mounted(options);
            options.peers = Some(peers(&t.service));
        };
        assert_eq!(rows(&both, true, &no_principals).await, [""; 0]);
    });
}

/// A thread participates only through the daemon's own coordinator: nothing a caller sends names one.
#[test]
fn a_persons_own_client_does_not_participate() {
    run(async {
        let _flags = only_features(&[FLAG, "coordinator"]);
        let t = Trees::new().await;
        let person = t.world.token("casey", PresetName::Owner).await;
        // What a coordinator's approver has, but for `peers.participate`.
        let without = t
            .world
            .granted("robin", &[Permission::RunsRead, Permission::RunsControl])
            .await;
        let joining = [Permission::RunsRead, Permission::PeersParticipate];
        let reading = t.world.granted("sam", &joining).await;
        let daemon = t
            .world
            .serve(true, |options| {
                options.coordinator = Some(threads());
                options.peers = Some(PeersSource {
                    principals: Some(PeerPrincipalSource::default()),
                    ..peers(&t.service)
                });
            })
            .await;
        let a = join(&t.service, "run-root", "run-root", "a").await;
        let calls = |run_id: &str| {
            [
                (PEERS_JOIN_METHOD, json!({ "runId": run_id, "groups": ["build-team"] })),
                (
                    PEERS_SEND_METHOD,
                    json!({ "runId": run_id, "to": [a.participant_id], "body": "hello" }),
                ),
                (PEERS_INBOX_METHOD, json!({ "runId": run_id })),
                (
                    PEERS_ACK_METHOD,
                    json!({ "runId": run_id, "messageIds": ["msg_00000000000000000000000000"] }),
                ),
            ]
        };
        for (method, params) in calls("run-root") {
            assert_eq!(
                refused(&daemon, &person, method, params.clone()).await,
                "PEER_UNSUPPORTED",
                "{method}"
            );
            assert_eq!(
                refused(&daemon, &without, method, params).await,
                "AUTH_FORBIDDEN",
                "{method}"
            );
        }
        // Joining and sending change the run's mailbox, so they need its control too.
        let codes = async |token: &str, run_id: &str| {
            let mut codes = Vec::new();
            for (method, params) in calls(run_id) {
                codes.push(refused(&daemon, token, method, params).await);
            }
            codes
        };
        let unsupported = "PEER_UNSUPPORTED";
        let forbidden = "AUTH_FORBIDDEN";
        assert_eq!(
            codes(&reading, "run-root").await,
            [forbidden, forbidden, unsupported, unsupported]
        );
        // A run that the caller cannot see is not there, whatever else would refuse it.
        let acting = [&joining[..], &[Permission::RunsControl]].concat();
        let eve = issue_only(&t.world.credentials, "eve", &acting, RunScope::Owned)
            .await
            .token;
        assert_eq!(codes(&eve, "run-root").await, ["RUN_NOT_FOUND"; 4]);
        assert_eq!(codes(&eve, "run-other").await, [unsupported; 4]);
        let joined = t.service.participants(&a.scope_id).await.unwrap();
        assert_eq!(joined.len(), 1);
        daemon.close().await.unwrap();
    });
}

const DELEGATED: &str = "run-delegated";

/// The daemon a step was delegated to: `run-delegated`, admitted into the group by `ws-home` for
/// `parent`, and a worker in it.
struct Remote {
    world: World,
    daemon: Rc<DaemonHandle>,
    service: JournalPeerService,
    worker: PeerCaller,
    parent: String,
}

impl Remote {
    async fn new() -> Self {
        let world = World::new();
        let home = peer_run_scope_id("run-home");
        let admitted = json!({ "group": "build-team", "workspaceId": "ws-home", "scopeId": home });
        world.created(DELEGATED, json!({ "collaboration": admitted })).await;
        world.created("run-other", json!({})).await;
        world.ownership.record(DELEGATED, "parent").unwrap();
        world.ownership.record("run-other", "eve").unwrap();
        let service = peer_service(&FakeClock::at(T0), |_| {});
        let daemon = world.serve(true, |options| {
            options.workspace_id = Some("ws-remote".to_owned());
            options.peers = Some(peers(&service));
        });
        Remote {
            daemon: Rc::new(daemon.await),
            worker: join(&service, DELEGATED, DELEGATED, "worker").await,
            parent: world.token("parent", PresetName::Client).await,
            service,
            world,
        }
    }

    /// The remote end, as the parent's bridge calls it.
    fn end(&self) -> RemotePeerBridgeEnd {
        let (daemon, token) = (self.daemon.clone(), self.parent.clone());
        RemotePeerBridgeEnd {
            call: Rc::new(move |method, params| {
                let (daemon, token) = (daemon.clone(), token.clone());
                Box::pin(async move {
                    let answer = rpc_as(&daemon, &token, &request(1, method, params)).await;
                    if answer["ok"] == json!(true) {
                        return Ok(answer["result"].clone());
                    }
                    let error = from_value(answer["error"].clone()).unwrap();
                    Err(OrreryError::foreign(RemoteFault::new(method, &error)))
                })
            }),
            run_id: DELEGATED.to_owned(),
            group: "build-team".to_owned(),
            workspace_id: "ws-remote".to_owned(),
        }
    }
}

/// The participant of `scope_id` that stands for `remote_id`.
async fn mirror_of(service: &JournalPeerService, scope_id: &str, remote_id: &str) -> PeerParticipant {
    let everyone = service.participants(scope_id).await.unwrap();
    let mirror = everyone.into_iter().map(|one| one.participant).find(|one| {
        let origin = one.bridged.as_ref();
        origin.is_some_and(|origin| origin.remote_participant_id == remote_id)
    });
    mirror.unwrap()
}

/// "carries a question and its threaded answer across two daemons, and again after a parent restart"
/// (peers-bridge-wire-376), as far as the server: the rows act as the caller, and are audited.
#[test]
fn a_parents_bridge_pumps_a_question_and_its_answer_through_the_daemon() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let remote = Remote::new().await;
        let home = peer_service(&FakeClock::at(T0), |_| {});
        let lead = join(&home, "run-home", "run-home", "lead").await;
        let bridge = bridges().await(
            Rc::new(LocalPeerBridgeEnd {
                service: Rc::new(home.clone()),
                scope: scope("run-home"),
                workspace_id: "ws-home".to_owned(),
                group: "build-team".to_owned(),
                binding: PeerBindingStep::new("run-home".to_owned(), "step-delegate".to_owned(), "delegate".to_owned()),
                attempt: PeerAttempt::new("step-delegate".to_owned()),
                owner_principal_id: "bot".to_owned(),
                own_copies_only: false,
            }),
            Rc::new(remote.end()),
        );
        let pass = PeerBridgePass::default;
        assert_eq!(bridge.pump().await, PeerBridgePass { mirrored: 2, ..pass() });

        let worker_here = mirror_of(&home, &lead.scope_id, &remote.worker.participant_id).await;
        assert_eq!(worker_here.bridged.as_ref().unwrap().workspace_id, "ws-remote");
        let question = message(&lead, &caller(worker_here), "which test fails?", "t-1");
        let question = home.send(&lead, question).await.unwrap();
        assert_eq!(bridge.pump().await, PeerBridgePass { forwarded: 1, ..pass() });
        let copies = inbox(&remote.service, &remote.worker).await;
        assert_eq!(copies[0].body, "which test fails?");

        let lead_there = mirror_of(&remote.service, &remote.worker.scope_id, &lead.participant_id).await;
        assert_eq!(lead_there.owner_principal_id, "parent");
        let answer = PeerSendInput {
            in_reply_to: Some(copies[0].message_id.clone()),
            ..message(&remote.worker, &caller(lead_there), "the parser one", "t-2")
        };
        remote.service.send(&remote.worker, answer).await.unwrap();
        bridge.pump().await;
        let answers = inbox(&home, &lead).await;
        assert_eq!(answers[0].body, "the parser one");
        assert_eq!(answers[0].in_reply_to.as_deref(), Some(question.message_id.as_str()));

        // Each write that changes the mailbox was a control of the delegated run, audited.
        let records = remote.world.audit.records.borrow().clone();
        let audited = |method: &str| records.iter().any(|one| one.operation.as_deref() == Some(method));
        assert!(audited(PEERS_BRIDGE_MIRROR_METHOD) && audited(PEERS_BRIDGE_SEND_METHOD));
        assert!(audited(PEERS_BRIDGE_CONFIRM_METHOD));
        // A claim is the bridge's poll: not audited on every pass, its confirm is.
        assert!(!audited(PEERS_BRIDGE_CLAIM_METHOD));
        remote.daemon.close().await.unwrap();
    });
}

/// "needs runs.control on the delegated run, and hides one the caller cannot see", and "serves only a
/// run admitted into the group, and mirrors only from the workspace that admission named", as the
/// daemon's log has the admission (peers-bridge-wire-376).
#[test]
fn the_bridge_needs_runs_control_on_a_run_that_its_log_says_was_admitted_into_the_group() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let remote = Remote::new().await;
        let daemon = &remote.daemon;
        let on = |run_id: &str, group: &str| json!({ "runId": run_id, "group": group });
        let participants = PEERS_BRIDGE_PARTICIPANTS_METHOD;
        let hidden = refused(daemon, &remote.parent, participants, on("run-other", "build-team")).await;
        assert_eq!(hidden, "RUN_NOT_FOUND");
        let reader = remote.world.granted("reader", &[Permission::RunsRead]).await;
        let read = refused(daemon, &reader, participants, on(DELEGATED, "build-team")).await;
        assert_eq!(read, "AUTH_FORBIDDEN");
        let listed = result(daemon, &remote.parent, participants, on(DELEGATED, "build-team")).await;
        let labels: Vec<_> = listed["participants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| &one["label"])
            .collect();
        assert_eq!(labels, [&json!("worker")]);

        // A run the caller controls that was admitted without the field, and another group than the
        // admission named, are refused as an unknown mirror is.
        let both = [Permission::RunsRead, Permission::RunsControl];
        let other = remote.world.granted("other-bridge", &both).await;
        let mut claim = on(DELEGATED, "build-team");
        claim["as"] = json!({
            "scopeId": remote.worker.scope_id, "participantId": "ppt_0000000000000000000000000Z", "generation": 1,
        });
        claim["maxMessages"] = json!(4);
        claim["maxBytes"] = json!(4096);
        let error = async |token: &str, method: &str, params: Json| {
            rpc_as(daemon, token, &request(1, method, params)).await["error"].clone()
        };
        let unknown = error(&remote.parent, PEERS_BRIDGE_CLAIM_METHOD, claim).await;
        assert_eq!(unknown["code"], json!("PEER_NOT_FOUND"));
        assert_eq!(
            error(&other, participants, on("run-other", "build-team")).await,
            unknown
        );
        assert_eq!(
            error(&remote.parent, participants, on(DELEGATED, "review")).await,
            unknown
        );
        // So is a mirror whose origin is another workspace than the parent's the admission recorded.
        let mut mirror = on(DELEGATED, "build-team");
        mirror["of"] = json!({
            "participantId": "ppt_0000000000000000000000000Y", "label": "intruder", "can": ["send", "receive"],
        });
        mirror["fromWorkspaceId"] = json!("ws-elsewhere");
        assert_eq!(error(&remote.parent, PEERS_BRIDGE_MIRROR_METHOD, mirror).await, unknown);
        let everyone = remote.service.participants(&remote.worker.scope_id).await.unwrap();
        assert!(everyone.iter().all(|one| one.participant.label != "intruder"));
        daemon.close().await.unwrap();
    });
}
