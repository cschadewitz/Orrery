//! What a store-wide subscriber hears beside the runs, over the socket: an agent's health, the
//! configuration, its workflows, and one person's own coordinator threads. The cases of
//! packages/daemon/test/{control-methods,config-methods,auth-operations,coordinator-methods-1880,
//! coordinator-service-1881}.test.ts that name these notifications, and for each of them that it needs
//! its own grant as it lands.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, FakeClock, Json, Result, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_coordinator::coordinator_model::StubCoordinatorModel;
use orrery_coordinator::host::{CoordinatorHostConfig, CoordinatorHostOptions};
use orrery_coordinator::service::CoordinatorServiceConfig;
use orrery_coordinator::transport::in_process_tool_transport;
use orrery_core::config::parse_orrery_config;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_engine::session_slots::SessionSlots;
use orrery_guards::permissions::{AlwaysDecision, RecordAlwaysOptions, SidecarLock, record_always_decision};
use orrery_guards::policy_call::policy_call_from_acp;
use orrery_hosts::LocalHost;
use orrery_js::json::from_value;
use orrery_model::{AgentSpec, LocalHost as LocalSpec, WorkflowDefinition};
use orrery_protocol::{ConfigDocument, DaemonCapability};
use orrery_reads::ReadModel;
use orrery_reads::agent_model::{AgentModel, AgentModelOptions};
use orrery_run::model::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, SessionFactory, SessionOrigin};
use orrery_schema::Parse;
use orrery_server::{
    CoordinatorSection, CoordinatorServiceSource, CoordinatorSource, DaemonHandle, DaemonOptions, MethodSources,
    start_daemon,
};
use orrery_store::{EventStore, InMemoryCoordinatorJournal, memory_stores};
use orrery_testkit::{FakeSession, assert_includes};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::security_harness::{empty_engine, event, issue, rewrite_credential};
use crate::support::{Client, request, rpc_as, run};
use scripted::{Factory, ScriptedCoordinator, call, say};

/// The agent of the coordinator's own tests, which plays a script and can call what it is served.
#[path = "../../../orrery-coordinator/tests/coordinator/scripted.rs"]
#[allow(dead_code, reason = "those tests use more of it")]
mod scripted;

const HANDSHAKE_MS: i64 = 250;

const AGENT_CHANGED: &str = "agent.changed";
const CONFIG_CHANGED: &str = "config.changed";
const WORKFLOWS_CHANGED: &str = "workflows.changed";
const COORDINATOR_CHANGED: &str = "coordinator.changed";
const COORDINATOR_UPDATE: &str = "coordinator.update";

/// Each of the frames, and the grant that its subscriber needs.
const FRAMES: [(&str, Permission); 5] = [
    (AGENT_CHANGED, Permission::AgentsRead),
    (CONFIG_CHANGED, Permission::ConfigRead),
    (WORKFLOWS_CHANGED, Permission::WorkflowsRead),
    (COORDINATOR_CHANGED, Permission::CoordinatorUse),
    (COORDINATOR_UPDATE, Permission::CoordinatorUse),
];

/// Everything that a subscriber to all of them needs.
const EVERYTHING: [Permission; 4] = [
    Permission::AgentsRead,
    Permission::ConfigRead,
    Permission::WorkflowsRead,
    Permission::CoordinatorUse,
];

fn without(permission: Permission) -> Vec<Permission> {
    EVERYTHING.into_iter().filter(|held| *held != permission).collect()
}

/// Sessions that cost `HANDSHAKE_MS` on the clock to open.
struct Handshakes(FakeClock);

#[async_trait(?Send)]
impl SessionFactory for Handshakes {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.0.advance(HANDSHAKE_MS);
        let agent = &options.agent.id;
        Ok(Rc::new(FakeSession::new(&format!("sess_{agent}"), agent)))
    }
}

/// An agent `id` on this machine.
fn agents(clock: Rc<dyn Clock>, id: &str) -> AgentRegistry {
    let agents = AgentRegistry::new(clock);
    add_agent(&agents, id);
    agents
}

fn add_agent(agents: &AgentRegistry, id: &str) {
    let host = LocalHost::new(LocalSpec::new("local".to_owned()));
    agents.add_host(Rc::new(host)).unwrap();
    let agent = AgentSpec::parse(&json!({ "id": id, "command": "synthetic" })).unwrap();
    agents.add_agent(agent).unwrap();
}

fn workflow(id: &str, version: &str) -> WorkflowDefinition {
    let text = format!(
        r#"
id: {id}
name: {id}
version: "{version}"
start: s
nodes:
  s: {{ type: start }}
  e: {{ type: end }}
edges: [{{ from: s, to: e }}]
"#
    );
    parse_workflow(&text, "changed.yaml").unwrap()
}

/// A daemon that has every one of these feeds.
struct Fixture {
    dir: TempDir,
    daemon: DaemonHandle,
    events: Rc<dyn EventStore>,
    credentials: Rc<CredentialStore>,
    config: Rc<ConfigModel>,
    generations: Rc<ConfigurationGenerations>,
    /// The workflows of the next generation that is applied.
    workflows: Rc<RefCell<Vec<WorkflowDefinition>>>,
    /// Makes each saved configuration, and each workflow in it, a new one.
    saves: Cell<usize>,
    /// Casey's token with every grant, which causes the changes that Casey's other credentials hear of.
    owner: String,
    _flag: OnlyFeatures,
}

impl Fixture {
    /// Its coordinator has an agent, which calls a tool and says what it does.
    async fn new() -> Self {
        let told = json!({ "title": "Nightly builds", "body": "Two of them failed." });
        let turn = vec![say("Checking runs. "), call("notify_user", told), say("Done.")];
        let script = ScriptedCoordinator::playing(vec![turn]);
        Self::with(|dir| {
            let config = CoordinatorServiceConfig {
                host: CoordinatorHostConfig {
                    agent: Some("coord".to_owned()),
                    max_live_sessions: 1,
                    idle_close_minutes: 10,
                },
                summary_after_chars: None,
                retention_days: None,
                action_expiry_minutes: None,
                mandates: None,
            };
            let section = CoordinatorSection {
                service: config,
                approvals: None,
            };
            CoordinatorSource::Service(Box::new(CoordinatorServiceSource {
                host: Some(CoordinatorHostOptions {
                    session_factory: Rc::new(Factory(script)),
                    agents: Rc::new(|| agents(orrery_base::system_clock(), "coord")),
                    slots: SessionSlots::default(),
                    scratch_root: dir.path().join("scratch").to_str().unwrap().to_owned(),
                    transport: in_process_tool_transport(),
                    logger: None,
                }),
                update_interval_ms: Some(5),
                cancel_grace_ms: Some(200),
                ..CoordinatorServiceSource::new(journal(), Rc::new(move || Some(section.clone())))
            }))
        })
        .await
    }

    /// Its coordinator records messages and starts no turn.
    async fn without_a_coordinator_agent() -> Self {
        Self::with(|_| CoordinatorSource::Model(Rc::new(StubCoordinatorModel::new(journal(), None, None)))).await
    }

    async fn with(coordinator: impl FnOnce(&TempDir) -> CoordinatorSource) -> Self {
        let flag = only_features(&["coordinator"]);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("orrery.config.yaml"), "").unwrap();
        let clock = FakeClock::new();
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let stores = memory_stores(Some(shared.clone()));
        let engine = empty_engine(stores.clone(), shared);
        add_agent(&engine.agents(), "builder");

        let workflows = Rc::<RefCell<Vec<WorkflowDefinition>>>::default();
        let admission: Weak<dyn Orchestrator> = Rc::<orrery_engine::orchestrator::Orchestrator>::downgrade(&engine);
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: {
                let workflows = workflows.clone();
                Rc::new(move |_| {
                    let assets = GenerationAssets {
                        workflows: workflows.borrow().clone(),
                        ..GenerationAssets::default()
                    };
                    Box::pin(async { Ok(assets) })
                })
            },
            admission: Rc::new(admission),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let booted = parse_orrery_config(&json!({})).unwrap();
        let revision = sha256("");
        let generations = ConfigurationGenerations::boot(options, &booted, &revision, None).await;
        let generations = Rc::new(generations.unwrap());
        let config = ConfigModel::new(ConfigModelOptions {
            config_dir: dir.path().to_str().unwrap().to_owned(),
            generations: Some(Rc::new(ActiveGenerations(generations.clone()))),
            ..ConfigModelOptions::default()
        });

        let orchestrator: Rc<dyn OrchestratorControl> = engine;
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let feed = EngineSource::new(orchestrator.clone());
        let capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::RunsControl];
        let mut sources = MethodSources::new("change-feeds-test", capabilities);
        sources.reads = Some(reads.clone());
        sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        })));
        sources.agents = Some(Rc::new(AgentModel::new(AgentModelOptions {
            orchestrator,
            session_factory: Rc::new(Handshakes(clock)),
            session_slots: SessionSlots::default(),
            logger: None,
            reads: Some(reads),
            clock: None,
            pools: None,
            remote_cap: None,
        })));
        sources.config = Some(config.clone());
        sources.source = Some(feed.clone());
        let credentials = Rc::new(CredentialStore::open(dir.path().join("credentials.json")).unwrap());
        let owner = issue(&credentials, "casey", PresetName::Owner).await.token;
        let auth = TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), feed);
        let mut options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        options.coordinator = Some(coordinator(&dir));
        Fixture {
            daemon: start_daemon(options).await.unwrap(),
            dir,
            events: stores.events,
            credentials,
            config,
            generations,
            workflows,
            saves: Cell::new(0),
            owner,
            _flag: flag,
        }
    }

    /// Another credential of Casey's, over `workflows`.
    async fn credential(&self, permissions: &[Permission], workflows: Grant<String>) -> Issued {
        let options = IssueOptions {
            principal: "casey".to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(ResourceScope {
                workflows,
                runs: RunScope::All,
                plans: None,
            }),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    /// A store-wide subscriber that holds `permissions` over every workflow.
    async fn listener(&self, permissions: &[Permission]) -> Client {
        let issued = self.credential(permissions, Grant::All).await;
        self.subscribed(&issued.token, json!({})).await
    }

    async fn subscribed(&self, token: &str, params: Json) -> Client {
        let mut client = Client::open_as(&self.daemon, token).await;
        client.subscribe(params).await;
        client
    }

    /// A call of `token`'s that succeeds.
    async fn call_as(&self, token: &str, method: &str, params: Json) -> Json {
        let answer = rpc_as(&self.daemon, token, &request(1, method, params)).await;
        assert_eq!(answer["ok"], json!(true), "{method}: {answer:?}");
        answer["result"].clone()
    }

    async fn call(&self, method: &str, params: Json) -> Json {
        self.call_as(&self.owner, method, params).await
    }

    async fn ping(&self) -> Json {
        self.call("agents.ping", json!({ "agentId": "builder" })).await
    }

    /// Saves a configuration that is not the one before it, and gives its revision.
    async fn save(&self) -> String {
        self.saves.set(self.saves.get() + 1);
        let before = self.config.read(ConfigDocument::Config).await.unwrap();
        let params = json!({
            "document": "config",
            "expectedRevision": before.revision,
            "text": format!("version: 1\n# {}\n", self.saves.get()),
        });
        let saved = self.call("config.set", params).await;
        saved["document"]["revision"].as_str().unwrap().to_owned()
    }

    /// Applies what is saved, with these workflows.
    async fn apply(&self, workflows: Vec<WorkflowDefinition>) {
        self.workflows.replace(workflows);
        let saved = self.config.read(ConfigDocument::Config).await.unwrap();
        let params = json!({
            "expectedRevision": saved.revision,
            "expectedGeneration": self.generations.current().snapshot.id,
        });
        let applied = self.call("config.apply", params).await;
        assert_eq!(applied["outcome"], json!("applied"), "{applied:?}");
    }

    /// Applies a new version of the workflows `gated` and `other`.
    async fn change_workflows(&self) {
        self.saves.set(self.saves.get() + 1);
        let version = self.saves.get().to_string();
        self.apply(vec![workflow("gated", &version), workflow("other", &version)])
            .await;
    }

    async fn open_thread(&self) -> String {
        let opened = self.call("coordinator.threads.open", json!({})).await;
        opened["thread"]["id"].as_str().unwrap().to_owned()
    }

    async fn thread(&self, id: &str) -> Json {
        self.call("coordinator.threads.get", json!({ "threadId": id })).await["thread"].clone()
    }

    /// Sends a message, waits for the turn that it starts to end, and gives the turn's id.
    async fn turn(&self, thread_id: &str) -> String {
        let message = json!({ "threadId": thread_id, "text": "What is running?" });
        let sent = self.call("coordinator.send", message).await;
        while self.thread(thread_id).await["runningTurn"] != Json::Null {
            tokio::task::yield_now().await;
        }
        sent["turnId"].as_str().unwrap().to_owned()
    }

    /// Makes a change that `method` tells of.
    async fn cause(&self, method: &str) {
        match method {
            AGENT_CHANGED => {
                self.ping().await;
            }
            CONFIG_CHANGED => {
                self.save().await;
            }
            WORKFLOWS_CHANGED => self.change_workflows().await,
            COORDINATOR_CHANGED => {
                self.open_thread().await;
            }
            COORDINATOR_UPDATE => {
                let thread = self.open_thread().await;
                self.turn(&thread).await;
            }
            _ => unreachable!("{method}"),
        }
    }

    /// Makes a change that is not one of `method`, and reads until every listed client has heard of it:
    /// what `method` had for them before it has come by then.
    async fn pass(&self, method: &str, clients: &mut [&mut Client]) {
        let other = if method == AGENT_CHANGED {
            CONFIG_CHANGED
        } else {
            AGENT_CHANGED
        };
        self.cause(other).await;
        for client in clients {
            let heard = count(client, other);
            client.wait_for(other, heard + 1).await;
        }
    }

    async fn close(&self) {
        self.daemon.close().await.unwrap();
    }
}

fn journal() -> Rc<InMemoryCoordinatorJournal> {
    Rc::new(InMemoryCoordinatorJournal::in_memory(Default::default()))
}

fn count(client: &Client, method: &str) -> usize {
    client.methods().iter().filter(|heard| **heard == method).count()
}

/// The params of what `client` has heard of `method` so far.
fn heard(client: &Client, method: &str) -> Vec<Json> {
    let frames = client.notifications.iter();
    let frames = frames.filter(|frame| frame["method"] == json!(method));
    frames.map(|frame| frame["params"].clone()).collect()
}

/// Each names no run and has no cursor of a run's log.
#[track_caller]
fn assert_store_wide(params: &Json) {
    assert_eq!(params.get("runId"), None, "{params:?}");
    assert_eq!(params.get("seq"), None, "{params:?}");
    assert!(params["subscriptionId"].is_string(), "{params:?}");
}

mod agent_changed {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn is_pushed_when_a_ping_records_a_handshake() {
        run(async {
            let f = Fixture::new().await;
            let mut client = f.listener(&EVERYTHING).await;
            let ping = f.ping().await;
            assert_eq!(ping["ok"], json!(true));
            let agent = json!({ "id": "builder", "state": "ok", "roundTripMs": HANDSHAKE_MS });
            assert_includes(&ping["agent"], agent);

            f.pass(AGENT_CHANGED, &mut [&mut client]).await;
            let changed = heard(&client, AGENT_CHANGED);
            assert_eq!(changed.len(), 1, "{changed:?}");
            let agent = json!({ "id": "builder", "state": "ok", "hostType": "local" });
            assert_includes(&changed[0]["agent"], agent);
            assert!(changed[0]["at"].is_string());
            assert_store_wide(&changed[0]);
            f.close().await;
        });
    }

    #[test]
    fn does_not_wake_a_subscription_that_asked_for_other_methods() {
        run(async {
            let f = Fixture::new().await;
            let token = f.credential(&EVERYTHING, Grant::All).await.token;
            let asked = json!({ "methods": ["run.changed", CONFIG_CHANGED] });
            let mut client = f.subscribed(&token, asked).await;
            f.ping().await;
            f.pass(AGENT_CHANGED, &mut [&mut client]).await;
            assert_eq!(client.methods(), [CONFIG_CHANGED]);
            f.close().await;
        });
    }
}

mod config_changed {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reaches_a_store_wide_subscriber_with_no_run_and_no_cursor() {
        run(async {
            let f = Fixture::new().await;
            let mut client = f.listener(&EVERYTHING).await;
            let before = f.config.read(ConfigDocument::Config).await.unwrap();
            let saved = f.save().await;
            f.pass(CONFIG_CHANGED, &mut [&mut client]).await;
            let pushed = heard(&client, CONFIG_CHANGED);
            assert_eq!(pushed.len(), 1, "{pushed:?}");
            assert_ne!(saved, before.revision);
            let path = f.dir.path().join("orrery.config.yaml");
            let expected = json!({ "document": "config", "kind": "saved", "revision": saved, "path": path.to_str() });
            assert_includes(&pushed[0], expected);
            assert!(pushed[0]["at"].is_string());
            assert_eq!(pushed[0].get("generation"), None);
            assert_store_wide(&pushed[0]);
            f.close().await;
        });
    }

    /// The path `inputs.answer` with `always` takes: the writer of the sidecar knows nothing of
    /// subscriptions, so `announce` is called after it.
    #[test]
    fn announces_a_sidecar_that_orrery_wrote_itself() {
        run(async {
            let f = Fixture::new().await;
            let mut client = f.listener(&EVERYTHING).await;
            let file = f
                .dir
                .path()
                .join("orrery.permissions.json")
                .to_str()
                .unwrap()
                .to_owned();
            let asked = json!({
                "sessionId": "s",
                "toolCall": {
                    "toolCallId": "t",
                    "title": "Edit lib/a.ts",
                    "kind": "edit",
                    "locations": [{ "path": "/work/lib/a.ts" }],
                },
                "options": [],
            });
            let recorded = record_always_decision(RecordAlwaysOptions {
                file: file.clone(),
                agent_id: "claude".to_owned(),
                request: policy_call_from_acp(&from_value::<RequestPermissionRequest>(asked).unwrap()),
                decision: AlwaysDecision::Allow,
                workspace_cwd: Some("/work".to_owned()),
                expires_at: None,
                rules: None,
                now: None,
                lock: SidecarLock::default(),
            });
            assert_eq!(recorded.await.unwrap().refused, None);
            f.config.announce(ConfigDocument::Permissions).await.unwrap();

            f.pass(CONFIG_CHANGED, &mut [&mut client]).await;
            let pushed = heard(&client, CONFIG_CHANGED);
            assert_eq!(pushed.len(), 1, "{pushed:?}");
            let revision = sha256(&std::fs::read_to_string(&file).unwrap());
            let expected = json!({ "document": "permissions", "path": file, "revision": revision });
            assert_includes(&pushed[0], expected);
            f.close().await;
        });
    }
}

mod workflows_changed {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn names_each_workflow_that_an_applied_generation_changed() {
        run(async {
            let f = Fixture::new().await;
            let mut client = f.listener(&EVERYTHING).await;
            f.apply(vec![workflow("gated", "1"), workflow("other", "1")]).await;
            // `gated` is as it was, so nothing tells of it again.
            f.apply(vec![workflow("gated", "1")]).await;
            f.pass(WORKFLOWS_CHANGED, &mut [&mut client]).await;

            let activated = heard(&client, CONFIG_CHANGED);
            assert_eq!(activated.len(), 2, "{activated:?}");
            for change in &activated {
                assert_includes(change, json!({ "document": "config", "kind": "activated" }));
                assert_eq!(change["generation"]["state"], json!("active"));
                assert_store_wide(change);
            }
            let current = &f.generations.current().snapshot.id;
            assert_eq!(activated[1]["generation"]["activeGeneration"], json!(current));

            let changed = heard(&client, WORKFLOWS_CHANGED);
            let named = changed
                .iter()
                .map(|change| (change["id"].as_str().unwrap(), change.get("removed")));
            assert_eq!(
                named.collect::<Vec<_>>(),
                [("gated", None), ("other", None), ("other", Some(&json!(true)))]
            );
            for change in &changed {
                assert!(change["version"].is_string() && change["at"].is_string(), "{change:?}");
                assert_store_wide(change);
            }
            f.close().await;
        });
    }

    #[test]
    fn reaches_a_caller_for_the_workflows_in_its_scope_alone() {
        run(async {
            let f = Fixture::new().await;
            let named = |client: &Client| -> Vec<String> {
                let changed = heard(client, WORKFLOWS_CHANGED);
                let ids = changed.iter().map(|change| change["id"].as_str().unwrap().to_owned());
                ids.collect()
            };
            // The other store-wide grants cannot be given over a restricted scope.
            let read = [Permission::WorkflowsRead];
            let narrow = f.credential(&read, Grant::Only(vec!["gated".to_owned()])).await;
            let wide = f.credential(&read, Grant::All).await;
            let mut narrow = f.subscribed(&narrow.token, json!({})).await;
            let mut narrowed = f.subscribed(&wide.token, json!({})).await;
            f.change_workflows().await;
            narrowed.wait_for(WORKFLOWS_CHANGED, 2).await;
            assert_eq!(named(&narrowed), ["gated", "other"]);

            // A scope narrowed after subscribing counts from the next change.
            let file = f.dir.path().join("credentials.json");
            rewrite_credential(&file, &wide.credential.id, |record| {
                record["scope"]["workflows"] = json!(["gated"]);
            });
            // Each generation changes `other` after `gated`, so what the last one says of `gated` comes
            // after all that the ones before it say of `other`.
            f.change_workflows().await;
            f.change_workflows().await;
            narrow.wait_for(WORKFLOWS_CHANGED, 3).await;
            narrowed.wait_for(WORKFLOWS_CHANGED, 4).await;
            assert_eq!(named(&narrow), ["gated"; 3]);
            assert_eq!(named(&narrowed), ["gated", "other", "gated", "gated"]);
            f.close().await;
        });
    }
}

mod coordinator_changed {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn follows_a_thread_from_its_opening_to_its_close() {
        run(async {
            let f = Fixture::without_a_coordinator_agent().await;
            let mut client = f.listener(&EVERYTHING).await;
            let thread = f.open_thread().await;
            let message = json!({ "threadId": thread, "text": "What failed last night?" });
            let sent = f.call("coordinator.send", message.clone()).await;
            assert_includes(&sent, json!({ "threadId": thread, "seq": 1 }));
            assert_eq!(sent.get("turnId"), None);
            f.pass(COORDINATOR_CHANGED, &mut [&mut client]).await;
            let told = |client: &Client| -> Vec<Json> {
                let changed = heard(client, COORDINATOR_CHANGED);
                let told = changed
                    .iter()
                    .map(|frame| json!([frame["threadId"], frame["seq"], frame["status"]]));
                told.collect()
            };
            assert_eq!(told(&client), [json!([thread, 0, "open"]), json!([thread, 1, "open"])]);

            let id = json!({ "threadId": thread });
            let closed = f.call("coordinator.threads.close", id.clone()).await;
            assert_eq!(closed["thread"]["status"], json!("closed"));
            // Idempotent: a closed thread is answered as it is.
            f.call("coordinator.threads.close", id).await;
            let refused = rpc_as(&f.daemon, &f.owner, &request(1, "coordinator.send", message)).await;
            let error = json!({ "code": "COORDINATOR_INVALID", "details": { "reason": "closed" } });
            assert_includes(&refused["error"], error);
            f.pass(COORDINATOR_CHANGED, &mut [&mut client]).await;
            let changed = heard(&client, COORDINATOR_CHANGED);
            let last = changed.last().unwrap();
            assert_includes(last, json!({ "threadId": thread, "status": "closed" }));
            assert!(last["at"].is_string());
            assert_eq!(last.get("runId"), None);
            f.close().await;
        });
    }

    #[test]
    fn tells_nobody_of_a_thread_that_is_not_theirs() {
        run(async {
            let f = Fixture::without_a_coordinator_agent().await;
            let other = issue(&f.credentials, "robin", PresetName::Owner).await.token;
            let mut listener = f.subscribed(&other, json!({})).await;
            let thread = f.open_thread().await;
            let message = json!({ "threadId": thread, "text": "only mine" });
            f.call("coordinator.send", message).await;
            // Its own thread's frame, sent after the owner's write, is the first and only one it hears.
            let theirs = f.call_as(&other, "coordinator.threads.open", json!({})).await;
            f.pass(COORDINATOR_CHANGED, &mut [&mut listener]).await;
            let changed = heard(&listener, COORDINATOR_CHANGED);
            let threads: Vec<_> = changed.iter().map(|frame| &frame["threadId"]).collect();
            assert_eq!(threads, [&theirs["thread"]["id"]]);
            f.close().await;
        });
    }
}

mod coordinator_update {
    use pretty_assertions::assert_eq;

    use super::*;

    /// The parts of every update that `client` has heard of, each of the turn `turn_id`.
    fn parts(client: &Client, thread_id: &str, turn_id: &str) -> Vec<Json> {
        let updates = heard(client, COORDINATOR_UPDATE);
        for update in &updates {
            assert_includes(update, json!({ "threadId": thread_id, "turnId": turn_id }));
            assert!(update["at"].is_string());
            assert_store_wide(update);
        }
        let parts = updates.iter().flat_map(|update| update["updates"].as_array().unwrap());
        parts.cloned().collect()
    }

    #[test]
    fn streams_what_the_agent_says_to_the_owner_of_the_thread_alone() {
        run(async {
            let f = Fixture::new().await;
            let mut client = f.listener(&EVERYTHING).await;
            let other = issue(&f.credentials, "robin", PresetName::Owner).await.token;
            let mut other = f.subscribed(&other, json!({})).await;
            let thread = f.open_thread().await;
            let turn = f.turn(&thread).await;
            f.pass(COORDINATOR_UPDATE, &mut [&mut client, &mut other]).await;

            let parts = parts(&client, &thread, &turn);
            let said = parts.iter().filter(|part| part["kind"] == json!("text"));
            let said: String = said.map(|part| part["text"].as_str().unwrap()).collect();
            assert_eq!(said, "Checking runs. Done.");
            assert_eq!(count(&other, COORDINATOR_UPDATE), 0);
            f.close().await;
        });
    }

    #[test]
    fn streams_the_tools_that_the_agent_calls() {
        run(async {
            let f = Fixture::new().await;
            let mut client = f.listener(&EVERYTHING).await;
            let thread_id = f.open_thread().await;
            let turn = f.turn(&thread_id).await;
            f.pass(COORDINATOR_UPDATE, &mut [&mut client]).await;

            let thread = f.thread(&thread_id).await;
            let calls = json!([{ "turnId": turn, "tool": "notify_user", "result": { "outcome": "ok" } }]);
            assert_includes(&thread["toolCalls"], calls);
            let call = &thread["toolCalls"][0]["id"];
            let parts = parts(&client, &thread_id, &turn);
            let streamed = parts.iter().any(|part| {
                part["kind"] == json!("tool") && part["tool"] == json!("notify_user") && part["callId"] == *call
            });
            assert!(streamed, "{parts:?}");
            f.close().await;
        });
    }
}

/// A subscription to one run hears its run, and none of what belongs to the workspace or a person.
#[test]
fn a_subscription_to_one_run_hears_none_of_them() {
    run(async {
        let f = Fixture::new().await;
        let created = json!({
            "workflowId": "gated",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": "/work" },
            "vars": {},
        });
        f.events.append(event("run.created", "run-1", created)).await.unwrap();
        let mut permissions = EVERYTHING.to_vec();
        permissions.push(Permission::RunsRead);
        let token = f.credential(&permissions, Grant::All).await.token;
        let mut client = f.subscribed(&token, json!({ "runId": "run-1" })).await;
        for (method, _) in FRAMES {
            f.cause(method).await;
        }
        f.events.append(event("run.started", "run-1", json!({}))).await.unwrap();
        client.wait_for("run.changed", 1).await;
        for (method, _) in FRAMES {
            assert_eq!(count(&client, method), 0, "{method}");
        }
        f.close().await;
    });
}

#[test]
fn a_caller_without_its_grant_gets_none() {
    run(async {
        for (method, permission) in FRAMES {
            let f = Fixture::new().await;
            let mut every = f.listener(&EVERYTHING).await;
            let mut lacking = f.listener(&without(permission)).await;
            f.cause(method).await;
            f.pass(method, &mut [&mut every, &mut lacking]).await;
            assert!(count(&every, method) > 0, "{method}");
            assert_eq!(count(&lacking, method), 0, "{method}");
            f.close().await;
        }
    });
}

#[test]
fn a_credential_narrowed_after_subscribing_stops_them() {
    run(async {
        for (method, permission) in FRAMES {
            let f = Fixture::new().await;
            let issued = f.credential(&EVERYTHING, Grant::All).await;
            let mut client = f.subscribed(&issued.token, json!({})).await;
            f.cause(method).await;
            f.pass(method, &mut [&mut client]).await;
            let before = count(&client, method);
            assert!(before > 0, "{method}");

            let file = f.dir.path().join("credentials.json");
            rewrite_credential(&file, &issued.credential.id, |record| {
                // The coordinator's grant is kept in a list of its own.
                let lists = record
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .filter_map(Json::as_array_mut);
                lists.for_each(|held| held.retain(|held| *held != json!(permission.as_str())));
            });
            f.cause(method).await;
            f.pass(method, &mut [&mut client]).await;
            assert_eq!(count(&client, method), before, "{method}");
            f.close().await;
        }
    });
}
