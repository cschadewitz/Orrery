//! Pool membership and use on `agents.list` (#1237, protocol 2.19, flag `tailnet-hosts`): each
//! pool's members, which of them are draining, the cap this daemon has learned for each (and none
//! before it has learned one), and the slots held per remote. From
//! packages/daemon/test/agents-list-pools-1237.test.ts; who is entitled to them is the method's to
//! say. And `agents.ping`, over a session factory that starts nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentHealthState, AgentSession, OpenSessionOptions, SessionLayer};
use orrery_engine::session_slots::{SessionSlotCaps, SessionSlotRequest, SessionSlots};
use orrery_model::features::only_features;
use orrery_model::{
    AgentSpec, HostSpec, HumanInputConfig, OrreryConfig, OrreryConfigPlanning, OrreryConfigPlanningPolicy,
    OrreryConfigProgram, PermissionPolicy, RemoteDaemonSpec, RemotePoolSpec, RiskMatrixInput, SessionConfigOption,
    WorkspaceProviderConfig,
};
use orrery_protocol::AgentsPingParams;
use orrery_reads::{AgentModel, AgentModelOptions, DetectableAgent, LearnedCap};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_schema::Parse as _;
use orrery_store::InMemoryEventStore;
use orrery_testkit::{FakeSession, TempWorkspace, local, settle};
use pretty_assertions::assert_eq;

use crate::support::{Host, ReadOnly, stores_over};

/// A session with these config options that notes when it is closed.
struct Session {
    inner: Rc<dyn AgentSession>,
    options: Vec<SessionConfigOption>,
    closed: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl SessionLayer for Session {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.inner
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.options.clone()
    }
    async fn close(&self) -> Result<()> {
        tokio::task::yield_now().await;
        self.closed.set(true);
        // What a close says does not undo the handshake.
        Err(OrreryError::plain("the agent was gone already"))
    }
}

/// Opens such sessions, or refuses to, and keeps what it was asked for.
#[derive(Default)]
struct Factory {
    refuses: bool,
    options: Vec<SessionConfigOption>,
    asked: RefCell<Vec<OpenSessionOptions>>,
    closed: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl SessionFactory for Factory {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let agent = options.agent.id.clone();
        self.asked.borrow_mut().push(options);
        tokio::task::yield_now().await;
        if self.refuses {
            return Err(OrreryError::new(ErrorCode::AgentTransport, "no such program"));
        }
        Ok(Rc::new(Session {
            inner: Rc::new(FakeSession::new("session", &agent)),
            options: self.options.clone(),
            closed: self.closed.clone(),
        }))
    }
}

fn parsed<T: serde::de::DeserializeOwned>(value: Json) -> T {
    serde_json::from_value(value).unwrap()
}

/// `more` over an agent with only what every agent has.
fn agent(id: &str, more: Json) -> AgentSpec {
    let mut spec = serde_json::to_value(AgentSpec::new(id.to_owned(), PermissionPolicy::default())).unwrap();
    for (key, value) in more.as_object().unwrap() {
        spec[key] = value.clone();
    }
    parsed(spec)
}

struct Harness {
    model: AgentModel,
    registry: Rc<AgentRegistry>,
    slots: SessionSlots,
    factory: Rc<Factory>,
}

fn harness(agents: Vec<AgentSpec>, factory: Factory, config: Option<OrreryConfig>) -> Harness {
    let clock = FakeClock::new();
    let registry = AgentRegistry::new(Rc::new(clock.clone()));
    for host in [
        json!({ "id": "local", "type": "local", "workspaceRoot": "/work" }),
        json!({ "id": "far", "type": "ssh", "host": "far.example" }),
    ] {
        registry
            .add_host(Rc::new(Host(HostSpec::parse(&host).unwrap())))
            .unwrap();
    }
    for agent in agents {
        registry.add_agent(agent).unwrap();
    }
    let registry = Rc::new(registry);
    let events = Rc::new(InMemoryEventStore::new(Rc::new(clock.clone())));
    let orchestrator = ReadOnly {
        agents: registry.clone(),
        ..ReadOnly::over(stores_over(events, &clock), &clock)
    };
    let slots = SessionSlots::default();
    let factory = Rc::new(factory);
    let opens = factory.clone();
    let config = config.map(Rc::new);
    let model = AgentModel::new(AgentModelOptions {
        orchestrator: Rc::new(orchestrator),
        session_factory: Rc::new(move || opens.clone()),
        session_slots: slots.clone(),
        logger: None,
        reads: None,
        clock: None,
        pools: config.map(|config| Rc::new(move || config.clone()) as Rc<_>),
        // box-b has answered with a cap of 2, box-c with none; box-a has not answered yet.
        remote_cap: Some(Rc::new(|id| match id {
            "box-b" => Some(LearnedCap { cap: Some(2) }),
            "box-c" => Some(LearnedCap { cap: None }),
            _ => None,
        })),
    });
    Harness {
        model,
        registry,
        slots,
        factory,
    }
}

fn pools() -> OrreryConfig {
    let remotes = json!([
        { "id": "box-a", "name": "Box A", "destination": "orrery@box-a" },
        { "id": "box-b", "destination": "orrery@box-b" },
        { "id": "box-c", "destination": "orrery@box-c" },
    ]);
    let pools = json!([
        { "id": "builders", "name": "Builders", "remotes": ["box-a", "box-b"], "draining": ["box-a"] },
        { "id": "testers", "remotes": ["box-b", "box-c"] },
    ]);
    let list = |list: Json| list.as_array().unwrap().clone();
    OrreryConfig {
        remotes: list(remotes)
            .iter()
            .map(|spec| RemoteDaemonSpec::parse(spec).unwrap())
            .collect(),
        pools: list(pools)
            .iter()
            .map(|spec| RemotePoolSpec::parse(spec).unwrap())
            .collect(),
        ..OrreryConfig::new(
            Vec::new(),
            OrreryConfigProgram::default(),
            OrreryConfigPlanning::new(OrreryConfigPlanningPolicy::default(), RiskMatrixInput::default()),
            WorkspaceProviderConfig::parse(&json!({ "provider": "local" })).unwrap(),
            HumanInputConfig::parse(&json!({ "mode": "pause" })).unwrap(),
        )
    }
}

async fn list(harness: &Harness, pools: bool) -> Json {
    serde_json::to_value(harness.model.agents_list(pools).await.unwrap()).unwrap()
}

fn on_box_a() -> SessionSlotRequest {
    SessionSlotRequest {
        remote_id: Some("box-a".to_owned()),
        ..SessionSlotRequest::new("worker", "local", SessionSlotCaps::default)
    }
}

/// The 2.18 `inUse` while box-a holds one slot.
fn old_in_use() -> Json {
    json!({ "total": 1, "agents": { "worker": 1 }, "hosts": { "local": 1 } })
}

#[test]
fn lists_each_pools_members_the_draining_ones_the_caps_learned_and_the_slots_held_per_remote() {
    let _flags = only_features(&["tailnet-hosts"]);
    local(async {
        let h = harness(Vec::new(), Factory::default(), Some(pools()));
        let slot = h.slots.acquire(on_box_a()).await.unwrap();
        let listed = list(&h, true).await;
        assert_eq!(
            listed["pools"],
            json!([
                {
                    "id": "builders",
                    "name": "Builders",
                    "members": [
                        // Not learned: no cap is reported, and the one session it is given meanwhile is not one.
                        { "id": "box-a", "name": "Box A", "draining": true, "capKnown": false },
                        { "id": "box-b", "draining": false, "cap": 2, "capKnown": true },
                    ],
                },
                {
                    "id": "testers",
                    "members": [
                        { "id": "box-b", "draining": false, "cap": 2, "capKnown": true },
                        // Learned, and it set none.
                        { "id": "box-c", "draining": false, "capKnown": true },
                    ],
                },
            ])
        );
        assert_eq!(listed["sessionSlots"]["inUse"]["remotes"], json!({ "box-a": 1 }));
        slot.release();
        // A remote with nothing held is left out, as agents and hosts are.
        let after = list(&h, true).await;
        assert_eq!(after["sessionSlots"]["inUse"]["remotes"], json!({}));
    });
}

#[test]
fn gives_a_caller_without_config_read_the_2_18_result_with_neither_field() {
    let _flags = only_features(&["tailnet-hosts"]);
    local(async {
        let h = harness(Vec::new(), Factory::default(), Some(pools()));
        let _slot = h.slots.acquire(on_box_a()).await.unwrap();
        let listed = list(&h, false).await;
        assert_eq!(listed.get("pools"), None);
        assert_eq!(listed["sessionSlots"]["inUse"], old_in_use());
        assert_eq!(listed["agents"], json!([]));
    });
}

#[test]
fn sends_no_pools_when_it_was_given_no_configuration_to_read_them_from() {
    let _flags = only_features(&["tailnet-hosts"]);
    let listed = local(list(&harness(Vec::new(), Factory::default(), None), true));
    assert_eq!(listed.get("pools"), None);
    assert_eq!(listed["sessionSlots"]["inUse"].get("remotes"), None);
}

#[test]
fn sends_neither_with_the_flag_off_even_while_a_remote_holds_a_slot() {
    let _flags = only_features(&[]);
    local(async {
        let h = harness(Vec::new(), Factory::default(), Some(pools()));
        let _slot = h.slots.acquire(on_box_a()).await.unwrap();
        let listed = list(&h, true).await;
        assert_eq!(listed.get("pools"), None);
        assert_eq!(listed["sessionSlots"]["inUse"], old_in_use());
    });
}

#[test]
fn shows_what_an_agent_is_and_whether_its_command_is_here() {
    let dir = TempWorkspace::new();
    let tool = dir.write("codex-acp", "");
    let bin = dir.path().to_str().unwrap();
    let h = harness(
        vec![
            agent(
                "full",
                json!({
                    "name": "Full", "command": tool, "args": ["--token", "private"], "defaultModel": "opus",
                    "roles": ["builder", "reviewer"], "env": { "KEY": "private" },
                }),
            ),
            agent("on-path", json!({ "command": "codex-acp", "env": { "PATH": bin } })),
            agent("gone", json!({ "command": "claude-agent-acp", "env": { "PATH": bin } })),
            agent("gone-file", json!({ "command": dir.join("nothing") })),
            agent("a-directory", json!({ "command": bin })),
            agent("relative", json!({ "command": "./tools/agent" })),
            agent("far", json!({ "command": "/nowhere/claude", "hostId": "far" })),
            agent("lost", json!({ "command": "gemini", "hostId": "no-such-host" })),
            agent(
                "remote",
                json!({ "type": "orrery-daemon", "command": "", "profile": "box-a" }),
            ),
        ],
        Factory::default(),
        None,
    );
    let listed = local(list(&h, false));
    let rows: Vec<Json> = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            json!([
                row["id"],
                row["kind"],
                row["hostType"],
                row["commandMissing"],
                row["command"].is_string()
            ])
        })
        .collect();
    assert_eq!(
        Json::Array(rows),
        json!([
            ["full", "codex", "local", null, true],
            ["on-path", "codex", "local", null, true],
            ["gone", "claude", "local", true, true],
            ["gone-file", "custom", "local", true, true],
            ["a-directory", "custom", "local", true, true],
            ["relative", "custom", "local", null, true],
            ["far", "claude", "ssh", null, true],
            ["lost", "gemini", null, null, true],
            ["remote", "orrery-daemon", "local", null, false],
        ])
    );
    assert_eq!(
        listed["agents"][0],
        json!({
            "id": "full", "name": "Full", "kind": "codex", "command": tool, "defaultModel": "opus", "hostId": "local",
            "hostType": "local", "roles": ["builder", "reviewer"], "state": "unknown", "consecutiveFailures": 0,
        })
    );
    // What `agents.detect` may look for.
    let detectable = |command: &str, local, path: Option<&str>| {
        Some(DetectableAgent {
            command: command.to_owned(),
            local,
            path: path.map(str::to_owned),
        })
    };
    assert_eq!(h.model.detectable("on-path"), detectable("codex-acp", true, Some(bin)));
    assert_eq!(h.model.detectable("far"), detectable("/nowhere/claude", false, None));
    assert_eq!(h.model.detectable("lost"), detectable("gemini", false, None));
    assert_eq!(h.model.detectable("remote"), detectable("", true, None));
    assert_eq!(h.model.detectable("nobody"), None);
}

fn ping(agent: &str) -> AgentsPingParams {
    AgentsPingParams::new(agent.to_owned())
}

#[test]
fn a_ping_opens_a_session_closes_it_and_says_what_models_it_offers() {
    let options = json!([
        { "type": "boolean", "id": "fast", "name": "Fast", "currentValue": true },
        { "type": "select", "id": "mode", "name": "Mode", "category": "mode", "currentValue": "a", "options": [{ "value": "a", "name": "A" }] },
        {
            "type": "select", "id": "model", "name": "Model", "category": "model", "currentValue": "opus",
            "options": [
                { "group": "g1", "name": "One", "options": [{ "value": "opus", "name": "Opus", "description": "private" }, { "value": "", "name": "None" }] },
                { "group": "g2", "name": "Two", "options": [{ "value": "sonnet", "name": "" }, { "value": "opus", "name": "Again" }] },
            ],
        },
    ]);
    let factory = Factory {
        options: parsed(options),
        ..Factory::default()
    };
    let inline = json!({ "name": "own", "command": "own-server", "args": [], "env": {} });
    let h = harness(
        vec![agent("claude", json!({ "command": "claude", "mcpServers": [inline] }))],
        factory,
        None,
    );
    let answered = local(h.model.ping(&AgentsPingParams {
        include_models: Some(true),
        ..ping("claude")
    }))
    .unwrap();
    assert!(answered.ok);
    assert_eq!(answered.round_trip_ms, Some(0));
    assert_eq!(
        serde_json::to_value(answered.models).unwrap(),
        json!([{ "id": "opus", "name": "Opus" }, { "id": "sonnet", "name": "sonnet" }])
    );
    assert_eq!(answered.agent.state.as_str(), "ok");
    assert!(h.factory.closed.get());
    {
        let asked = h.factory.asked.borrow();
        assert_eq!(asked[0].cwd, "/work");
        assert_eq!(asked[0].agent.mcp_servers.len(), 1);
    }

    // Only an explicit `true` asks for the models.
    let answered = local(h.model.ping(&AgentsPingParams {
        cwd: Some("/elsewhere".to_owned()),
        ..ping("claude")
    }))
    .unwrap();
    assert_eq!(answered.models, None);
    assert_eq!(h.factory.asked.borrow()[1].cwd, "/elsewhere");
}

#[test]
fn a_failed_handshake_is_a_result_with_the_health_it_left() {
    let factory = Factory {
        refuses: true,
        ..Factory::default()
    };
    let h = harness(
        vec![agent("claude", json!({ "command": "claude", "hostId": "far" }))],
        factory,
        None,
    );
    let changes = Rc::new(RefCell::new(Vec::new()));
    let seen = changes.clone();
    let _listening = h.model.on_change(move |change| {
        seen.borrow_mut().push((change.agent.id, change.agent.state.as_str()));
    });
    let answered = local(h.model.ping(&AgentsPingParams {
        include_models: Some(true),
        ..ping("claude")
    }))
    .unwrap();
    let error = json!({ "code": "AGENT_TRANSPORT", "message": "no such program" });
    let answered = serde_json::to_value(answered).unwrap();
    assert_eq!(answered["ok"], json!(false));
    assert_eq!(answered["error"], error);
    assert_eq!(answered.get("models"), None);
    assert_eq!(answered["agent"]["lastError"], error);
    assert_eq!(answered["agent"]["state"], json!("down"));
    assert_eq!(h.factory.asked.borrow()[0].cwd, "/tmp");
    assert_eq!(*changes.borrow(), [("claude".to_owned(), "down")]);

    let nobody = local(h.model.ping(&ping("nobody"))).unwrap_err();
    assert!(nobody.is(ErrorCode::AgentNotFound));
}

#[test]
fn a_ping_never_delivers_a_secret() {
    let env = json!({ "A": { "secret": "key-a" }, "B": { "secret": "key-b" }, "C": "plain" });
    let server = json!({ "name": "own", "command": "own-server", "args": [], "env": { "D": { "secret": "key-a" } } });
    let h = harness(
        vec![agent(
            "claude",
            json!({ "command": "claude", "env": env, "mcpServers": [server] }),
        )],
        Factory::default(),
        None,
    );
    let answered = local(h.model.ping(&ping("claude"))).unwrap();
    assert!(!answered.ok);
    assert_eq!(
        answered.error.unwrap().message,
        "agent 'claude' uses secret references ('key-a', 'key-b'), which a ping does not deliver; it is not started"
    );
    assert_eq!(answered.agent.state.as_str(), "unknown");
    assert_eq!(h.factory.asked.borrow().len(), 0);
}

/// A caller that goes away does not leave the session it asked for open.
#[test]
fn a_ping_nobody_waits_for_still_closes_its_session() {
    local(async {
        let h = harness(
            vec![agent("claude", json!({ "command": "claude" }))],
            Factory::default(),
            None,
        );
        let params = ping("claude");
        tokio::select! {
            biased;
            _ = h.model.ping(&params) => panic!("it answered at once"),
            () = std::future::ready(()) => {}
        }
        settle().await;
        assert!(h.factory.closed.get());
        assert_eq!(h.registry.health.get("claude").state, AgentHealthState::Ok);
    });
}
