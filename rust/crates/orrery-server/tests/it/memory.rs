//! Project memory over the daemon (#1397): each method through the real transport and guard, with
//! the person decided from the exact credential (memory_people.rs). Synthetic credentials only.
//!
//! From packages/daemon/test/memory-methods-1397.test.ts.

mod audience;

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexSet;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::EngineSource;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, unrestricted};
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{Clock, Json, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::memory::{MemoryPromotionSettings, MemoryState, repo_identity};
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_memory::{MEMORY_SUGGESTIONS_UNKNOWN, MemoryAdmitOptions, MemoryService, MemoryServiceOptions};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{MemoryEvent, MemoryEventInput, MutationActor};
use orrery_protocol::generated::memory::{MEMORY_METHODS, MEMORY_READ_METHODS, MemoryAddParams};
use orrery_protocol::{DaemonCapability, SubscribeParams};
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{OrchestratorControl, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_server::subscriptions::{Subscription, SubscriptionOptions};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{
    MemoryAppendOptions, MemoryJournal, MemoryPinDecline, MemoryPinDeclines, MemoryUsageCounts, MemoryUsageLog, Stores,
    UniqueAppend, memory_stores,
};
use orrery_testkit::assert_includes;
use orrery_ui::memory_model::{MemoryModel, MemoryModelOptions, memory_model};
use orrery_ui::memory_people::memory_people;
use pretty_assertions::assert_eq;

use crate::support::{Client, hello, request, rpc_as, run};

const WORKSPACE: &str = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const REPO: &str = "https://github.com/acme/widgets";
const SECRET: &str = "canary-secret-value-1397";

/// The engine under test runs no agent step.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("no agent here"))
    }
}

/// An engine over `stores` whose gates wait for a person.
fn engine(stores: &Stores, clock: &Rc<dyn Clock>, workflows: WorkflowRegistry) -> Rc<Orchestrator> {
    let options = OrchestratorOptions::new(
        stores.clone(),
        Rc::new(AgentRegistry::new(clock.clone())),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    Orchestrator::new(OrchestratorOptions {
        human_input: Some(Rc::new(PausingHumanInput)),
        workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new("/tmp"))),
        clock: Some(clock.clone()),
        ..options
    })
}

/// What a daemon under test serves.
struct Served {
    orchestrator: Rc<dyn OrchestratorControl>,
    credentials: Rc<CredentialStore>,
    clock: Rc<dyn Clock>,
    /// A `--read-only` daemon: no control, and only the capability to read runs.
    read_only: bool,
    memory: Option<MemoryModel>,
}

async fn serve(served: Served) -> DaemonHandle {
    let Served {
        orchestrator, clock, ..
    } = served;
    let engine = EngineSource::new(orchestrator.clone());
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsRead]);
    if !served.read_only {
        sources.capabilities.push(DaemonCapability::RunsControl);
        sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator,
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: Some(clock),
        })));
    }
    sources.reads = Some(reads);
    sources.source = Some(engine.clone());
    sources.memory = served.memory;
    let auth = TokenAuthOptions::new(served.credentials, OwnershipStore::in_memory(), engine);
    start_daemon(DaemonOptions::new(sources, DaemonAuthOptions::Token(auth)))
        .await
        .unwrap()
}

async fn issue(credentials: &CredentialStore, principal: &str, preset: PresetName) -> String {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap().token
}

fn service_over(stores: &Stores, credentials: &Rc<CredentialStore>, repo: Option<&'static str>) -> MemoryService {
    let options = MemoryServiceOptions {
        events: stores.events.clone(),
        execution: stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo: Some(Rc::new(move || repo_identity(repo))),
        people: memory_people(Some(credentials.clone())),
        home: None,
        clock: None,
    };
    MemoryService::new(stores.memory.clone().unwrap(), options).unwrap()
}

struct Setup {
    read_only: bool,
    memory: bool,
    repo: Option<&'static str>,
    /// The memory read counters cannot be read, with this error.
    unreadable_counters: Option<&'static str>,
}

const PLAIN: Setup = Setup {
    read_only: false,
    memory: true,
    repo: None,
    unreadable_counters: None,
};

struct Tokens {
    owner: String,
    operator: String,
    viewer: String,
    client: String,
    /// Holds the memory grants by name, unrestricted, but is not an owner credential: nobody.
    reader: String,
}

struct Rig {
    daemon: DaemonHandle,
    tokens: Tokens,
    journal: Rc<dyn MemoryJournal>,
    service: MemoryService,
    _flag: OnlyFeatures,
}

impl Rig {
    async fn setup(setup: Setup) -> Rig {
        let flag = only_features(&["project-memory"]);
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let reader = IssueOptions {
            principal: "reader".to_owned(),
            permissions: Some(vec![Permission::MemoryRead, Permission::MemoryWrite]),
            scope: Some(unrestricted()),
            ..IssueOptions::default()
        };
        let tokens = Tokens {
            owner: issue(&credentials, "laptop", PresetName::Owner).await,
            operator: issue(&credentials, "ops", PresetName::Operator).await,
            viewer: issue(&credentials, "viewer", PresetName::Viewer).await,
            client: issue(&credentials, "bot", PresetName::Client).await,
            reader: credentials.issue(reader).await.unwrap().token,
        };
        let mut stores = memory_stores(None);
        if let Some(message) = setup.unreadable_counters {
            let journal = stores.memory.take().unwrap();
            stores.memory = Some(Rc::new(UnreadableCounters { journal, message }));
        }
        let service = service_over(&stores, &credentials, setup.repo);
        let repo = setup.repo;
        let model = memory_model(MemoryModelOptions {
            secrets: Some(Rc::new(|| vec![json!(SECRET)])),
            promotion: Some(Rc::new(MemoryPromotionSettings::default)),
            ..MemoryModelOptions::new(service.clone(), WORKSPACE, Rc::new(move || repo_identity(repo)))
        });
        let clock = system_clock();
        let served = Served {
            orchestrator: engine(&memory_stores(None), &clock, WorkflowRegistry::default()),
            credentials,
            clock,
            read_only: setup.read_only,
            memory: setup.memory.then_some(model),
        };
        Rig {
            daemon: serve(served).await,
            tokens,
            journal: stores.memory.unwrap(),
            service,
            _flag: flag,
        }
    }

    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(1, method, params)).await
    }

    async fn owner(&self, method: &str, params: Json) -> Json {
        self.call(&self.tokens.owner, method, params).await
    }

    async fn reader(&self, method: &str, params: Json) -> Json {
        self.call(&self.tokens.reader, method, params).await
    }

    /// The methods its `hello` lists to the owner.
    async fn methods(&self) -> Vec<String> {
        let answer = rpc_as(&self.daemon, &self.tokens.owner, &hello(1)).await;
        from_value(answer["result"]["methods"].clone()).unwrap()
    }

    async fn append(&self, event: Json) {
        let event: MemoryEventInput = from_value(event).unwrap();
        let options = MemoryAppendOptions::default();
        self.journal.append(WORKSPACE, event, options).await.unwrap();
    }

    async fn close(self) {
        self.daemon.close().await.unwrap();
        self.service.close();
    }
}

/// The entry an answer holds.
#[track_caller]
fn entry(answer: Json) -> Json {
    assert_eq!(answer["ok"], json!(true), "{answer}");
    answer["result"]["entry"].clone()
}

fn reason(answer: &Json) -> &Json {
    &answer["error"]["details"]["reason"]
}

/// The ids of a list of entries. Oldest first, ties by id: two adds in one millisecond may come back
/// in either order, so they are compared sorted.
#[track_caller]
fn ids(entries: &Json) -> Vec<&str> {
    let entries = entries.as_array().unwrap();
    sorted(entries.iter().map(|entry| entry["id"].as_str().unwrap()).collect())
}

fn sorted(mut ids: Vec<&str>) -> Vec<&str> {
    ids.sort_unstable();
    ids
}

fn id(entry: &Json) -> &str {
    entry["id"].as_str().unwrap()
}

/// A journal whose read counters are not to be read.
struct UnreadableCounters {
    journal: Rc<dyn MemoryJournal>,
    message: &'static str,
}

#[async_trait(?Send)]
impl MemoryJournal for UnreadableCounters {
    async fn append(&self, id: &str, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
        self.journal.append(id, input, options).await
    }
    async fn append_consolidation(
        &self,
        id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        self.journal.append_consolidation(id, input, options).await
    }
    async fn read(&self, id: &str) -> Result<Vec<MemoryEvent>> {
        self.journal.read(id).await
    }
    async fn state(&self, id: &str) -> Result<MemoryState> {
        self.journal.state(id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.journal.list().await
    }
    async fn purge(&self, id: &str, entry_id: &str) -> Result<usize> {
        self.journal.purge(id, entry_id).await
    }
    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        Rc::new(UnreadableUsage {
            usage: self.journal.usage(),
            message: self.message,
        })
    }
}

struct UnreadableUsage {
    usage: Rc<dyn MemoryUsageLog>,
    message: &'static str,
}

#[async_trait(?Send)]
impl MemoryUsageLog for UnreadableUsage {
    async fn read(&self, _: &str) -> Result<MemoryUsageCounts> {
        Err(OrreryError::plain(self.message))
    }
    async fn record(&self, id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()> {
        self.usage.record(id, entry_ids, at, live).await
    }
    async fn forget(&self, id: &str, entry_id: &str) -> Result<()> {
        self.usage.forget(id, entry_id).await
    }
    async fn declines(&self, id: &str) -> Result<MemoryPinDeclines> {
        self.usage.declines(id).await
    }
    async fn decline(
        &self,
        id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()> {
        self.usage.decline(id, entry_id, decline, live).await
    }
}

#[test]
fn the_daemon_owner_states_entries_sees_them_pins_replaces_and_forgets_them() {
    run(async {
        let rig = Rig::setup(Setup {
            repo: Some(REPO),
            ..PLAIN
        })
        .await;
        let methods = rig.methods().await;
        for method in MEMORY_METHODS {
            assert!(methods.iter().any(|name| name == method), "{method}");
        }

        let stated = json!({ "kind": "convention", "text": "Run pnpm lint first." });
        let shared = entry(rig.owner("memory.add", stated).await);
        assert_includes(
            &shared,
            json!({ "status": "active", "trust": "stated", "owner": { "kind": "shared" } }),
        );
        assert_eq!(shared["place"], json!({ "kind": "project", "workspace": WORKSPACE }));
        let own = json!({ "kind": "preference", "text": "Short PRs.", "owner": "user", "place": "repo" });
        let mine = entry(rig.owner("memory.add", own).await);
        assert_eq!(mine["owner"], json!({ "kind": "user", "principal": "local-owner" }));
        let repo = repo_identity(Some(REPO)).unwrap();
        assert_eq!(mine["place"], json!({ "kind": "repo", "repo": repo }));

        let listed = rig.owner("memory.list", json!({})).await;
        assert_eq!(ids(&listed["result"]["entries"]), sorted(vec![id(&shared), id(&mine)]));
        let got = entry(rig.owner("memory.get", json!({ "id": mine["id"] })).await);
        assert_eq!(got["text"], json!("Short PRs."));

        let pin = json!({ "id": shared["id"], "reason": "always" });
        assert_eq!(entry(rig.owner("memory.pin", pin).await)["level"], json!("L3"));
        let unpin = json!({ "id": shared["id"] });
        assert_eq!(entry(rig.owner("memory.unpin", unpin).await)["level"], json!("L1"));

        let replacement = json!({ "id": shared["id"], "kind": "convention", "text": "Run pnpm check." });
        let next = entry(rig.owner("memory.supersede", replacement).await);
        assert_eq!(next["supersedes"], json!([shared["id"]]));
        let replaced = entry(rig.owner("memory.get", json!({ "id": shared["id"] })).await);
        assert_eq!(replaced["status"], json!("superseded"));
        let active = rig.owner("memory.list", json!({ "status": ["active"] })).await;
        assert_eq!(ids(&active["result"]["entries"]), sorted(vec![id(&mine), id(&next)]));

        let forgot = rig.owner("memory.forget", json!({ "id": mine["id"] })).await;
        assert_eq!(forgot["result"]["forgotten"], json!(true));
        assert!(forgot["result"]["purged"].as_i64().unwrap() > 0);
        assert!(!forgot["result"]["remains"].as_array().unwrap().is_empty());
        assert_includes(
            &rig.owner("memory.get", json!({ "id": mine["id"] })).await,
            json!({ "ok": false, "error": { "code": "MEMORY_INVALID", "details": { "reason": "not-found" } } }),
        );
        // Asking again finishes nothing new and is not an error.
        let again = rig.owner("memory.forget", json!({ "id": mine["id"] })).await;
        assert_eq!(again["result"]["forgotten"], json!(false));
        rig.close().await;
    });
}

#[test]
fn a_caller_that_is_nobody_sees_shared_entries_only_may_only_propose_and_changes_nothing() {
    run(async {
        let rig = Rig::setup(PLAIN).await;
        let own = json!({ "kind": "preference", "text": "Mine.", "owner": "user" });
        let mine = entry(rig.owner("memory.add", own).await);
        let shared = json!({ "kind": "convention", "text": "Shared." });
        let shared = entry(rig.owner("memory.add", shared).await);
        let proposal = json!({ "kind": "lesson", "text": "A proposal." });
        let proposed = entry(rig.reader("memory.add", proposal).await);
        assert_includes(
            &proposed,
            json!({ "status": "proposed", "owner": { "kind": "shared" } }),
        );
        let seen = rig.reader("memory.list", json!({})).await;
        assert_eq!(
            ids(&seen["result"]["entries"]),
            sorted(vec![id(&shared), id(&proposed)])
        );
        let hidden = rig.reader("memory.get", json!({ "id": mine["id"] })).await;
        assert_eq!(reason(&hidden), &json!("not-found"));
        for method in ["memory.pin", "memory.unpin", "memory.forget"] {
            assert_includes(
                &rig.reader(method, json!({ "id": shared["id"] })).await,
                json!({ "ok": false, "error": { "code": "MEMORY_INVALID", "details": { "reason": "not-a-person" } } }),
            );
        }
        let too = json!({ "kind": "lesson", "text": "Mine too.", "owner": "user" });
        assert_eq!(reason(&rig.reader("memory.add", too).await), &json!("not-a-person"));
        rig.close().await;
    });
}

#[test]
fn is_forbidden_to_every_preset_but_the_owners_before_the_params_are_looked_at() {
    run(async {
        let rig = Rig::setup(PLAIN).await;
        for token in [&rig.tokens.operator, &rig.tokens.viewer, &rig.tokens.client] {
            for method in MEMORY_METHODS {
                assert_includes(
                    &rig.call(token, method, json!({ "not": "checked" })).await,
                    json!({ "ok": false, "error": { "code": "AUTH_FORBIDDEN" } }),
                );
            }
        }
        rig.close().await;
    });
}

#[test]
fn fills_in_the_place_itself_the_configured_repository_or_none_never_a_callers_string() {
    run(async {
        let rig = Rig::setup(PLAIN).await;
        let unnamed = json!({ "kind": "context", "text": "x", "place": "repo" });
        assert_includes(
            &rig.owner("memory.add", unnamed).await,
            json!({ "error": { "code": "MEMORY_INVALID", "details": { "reason": "no-repo" } } }),
        );
        // A caller's own workspace or repo is not a field: the strict params refuse it.
        let place = json!({ "kind": "repo", "repo": "evil" });
        for own in [
            json!({ "kind": "context", "text": "x", "place": place }),
            json!({ "kind": "context", "text": "x", "workspace": "other" }),
        ] {
            assert_eq!(rig.owner("memory.add", own).await["ok"], json!(false));
        }
        rig.close().await;
    });
}

#[test]
fn redacts_the_configured_secrets_from_what_it_stores() {
    run(async {
        let rig = Rig::setup(PLAIN).await;
        let telling = json!({ "kind": "context", "text": format!("The key is {SECRET}.") });
        let added = entry(rig.owner("memory.add", telling).await);
        assert!(!added["text"].as_str().unwrap().contains(SECRET));
        let stored = rig.journal.read(WORKSPACE).await.unwrap();
        assert!(!stored.is_empty());
        assert!(!stringify(&to_value(&stored)).contains(SECRET));
        rig.close().await;
    });
}

#[test]
fn a_read_only_daemon_offers_the_reads_only() {
    run(async {
        let rig = Rig::setup(Setup {
            read_only: true,
            ..PLAIN
        })
        .await;
        let mut methods = rig.methods().await;
        methods.retain(|name| name.starts_with("memory."));
        assert_eq!(methods, MEMORY_READ_METHODS);
        rig.close().await;
    });
}

#[test]
fn without_project_memory_the_methods_are_unknown_as_before() {
    run(async {
        let rig = Rig::setup(Setup { memory: false, ..PLAIN }).await;
        let methods = rig.methods().await;
        assert!(!methods.iter().any(|name| name.starts_with("memory.")), "{methods:?}");
        let unknown = rig.owner("nothing.here", json!({})).await;
        let asked = rig.owner("memory.list", json!({})).await;
        assert_eq!(asked["ok"], json!(false));
        assert!(asked["error"]["code"].is_string());
        assert_eq!(asked["error"]["code"], unknown["error"]["code"]);
        rig.close().await;
    });
}

#[test]
fn a_change_is_pushed_to_a_store_wide_subscription_naming_no_entry_and_only_to_a_memory_reader() {
    run(async {
        let _flag = only_features(&["project-memory"]);
        let stores = memory_stores(None);
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let service = service_over(&stores, &credentials, None);
        let model = memory_model(MemoryModelOptions::new(service.clone(), WORKSPACE, Rc::new(|| None)));
        let source = EngineSource::new(engine(
            &memory_stores(None),
            &system_clock(),
            WorkflowRegistry::default(),
        ));
        let owner_token = issue(&credentials, "laptop", PresetName::Owner).await;
        let viewer_token = issue(&credentials, "viewer", PresetName::Viewer).await;
        let owner = credentials.authenticate(&owner_token).unwrap();
        let viewer = credentials.authenticate(&viewer_token).unwrap();
        let actor: MutationActor = owner.actor();

        let sent = Rc::new(RefCell::new(Vec::new()));
        let subscription = Subscription::new(SubscriptionOptions {
            id: "sub-1".to_owned(),
            params: SubscribeParams::default(),
            source: source.clone(),
            send: {
                let sent = sent.clone();
                Rc::new(move |message| sent.borrow_mut().push(message))
            },
            changes: vec![model.changes_for({
                let actor = actor.clone();
                Rc::new(move || Some(actor.clone()))
            })],
            peers: None,
            live_inputs: None,
            batch_ms: None,
        });
        subscription.start().await.unwrap();
        let learned: MemoryAddParams = from_value(json!({ "kind": "lesson", "text": "Learned." })).unwrap();
        model.add(learned, Some(&actor)).await.unwrap();
        let frames = sent.take();
        let frame = frames
            .iter()
            .find(|message| message.method == "memory.changed")
            .and_then(|message| message.params.as_ref())
            .unwrap();
        let mut told: Vec<&String> = frame.as_object().unwrap().keys().collect();
        told.sort_unstable();
        assert_eq!(told, ["at", "subscriptionId"]);

        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(Rc::new(MemoryAuditSink::default())),
            ..AuthorizerOptions::new(source, OwnershipStore::in_memory())
        });
        for (principal, allowed) in [(&owner, true), (&viewer, false)] {
            let told = authorizer.allows_notification(principal, "memory.changed", frame).await;
            assert_eq!(told.unwrap(), allowed);
        }
        subscription.stop();
        service.close();
    });
}

#[test]
fn a_change_tells_a_shared_only_reader_nothing_of_a_persons_own_entries_and_of_a_shared_one() {
    run(async {
        let rig = Rig::setup(PLAIN).await;
        let mut owner = Client::open_as(&rig.daemon, &rig.tokens.owner).await;
        owner.subscribe(json!({})).await;
        let mut reader = Client::open_as(&rig.daemon, &rig.tokens.reader).await;
        reader.subscribe(json!({})).await;

        let own = json!({ "kind": "preference", "text": "Mine.", "owner": "user" });
        let mine = entry(rig.owner("memory.add", own).await);
        entry(rig.owner("memory.pin", json!({ "id": mine["id"] })).await);
        let still = json!({ "id": mine["id"], "kind": "preference", "text": "Still mine.", "owner": "user" });
        let replaced = entry(rig.owner("memory.supersede", still).await);
        let forgot = rig.owner("memory.forget", json!({ "id": replaced["id"] })).await;
        assert_eq!(forgot["ok"], json!(true));
        // An add, a pin, a replacement, and a forget with its purge: five changes, all the owner's own.
        assert_eq!(owner.wait_for("memory.changed", 5).await.len(), 5);

        entry(
            rig.owner("memory.add", json!({ "kind": "convention", "text": "Shared." }))
                .await,
        );
        let told = owner.wait_for("memory.changed", 6).await;
        assert_eq!(told.len(), 6);
        // Frames on a connection keep their order, so the reader's first frame is the shared add:
        // none of the five before it reached them, not even as a time.
        let seen = reader.wait_for("memory.changed", 1).await;
        let [frame] = seen.as_slice() else { panic!("{seen:?}") };
        let mut keys: Vec<&String> = frame.as_object().unwrap().keys().collect();
        keys.sort_unstable();
        assert_eq!(keys, ["at", "subscriptionId"]);
        assert_eq!(frame["at"], told[5]["at"]);
        rig.close().await;
    });
}

/// Admission's methods (#1403).
mod admission {
    use orrery_core::memory::{
        MemoryAdmissionContext, MemoryAdmissionMethodName, MemoryEvidence, MemoryRecordOwner, memory_session_place,
    };
    use orrery_js::date::now_iso;
    use orrery_memory::MemoryAdmissionResult;
    use pretty_assertions::assert_eq;

    use super::*;

    const OWNER_PERSON: &str = "local-owner";

    #[test]
    fn lists_what_waits_and_the_owner_accepts_rejects_and_accepts_in_their_own_words_nobody_else_may() {
        run(async {
            let rig = Rig::setup(PLAIN).await;
            let propose = async |kind: &str, text: &str| {
                entry(rig.reader("memory.add", json!({ "kind": kind, "text": text })).await)
            };
            let proposed = propose("convention", "Run lint first.").await;
            let other = propose("lesson", "Flaky test in ci.").await;
            let third = propose("convention", "Squash merges.").await;
            assert_eq!(proposed["status"], json!("proposed"));
            let digest = rig.owner("memory.digest", json!({})).await;
            assert_eq!(digest["ok"], json!(true), "{digest}");
            assert_eq!(
                ids(&digest["result"]["waiting"]),
                sorted(vec![id(&proposed), id(&other), id(&third)])
            );
            assert_eq!(digest["result"]["admitted"], json!([]));

            // Only a person answers a proposal.
            let refused = rig.reader("memory.accept", json!({ "id": proposed["id"] })).await;
            assert_eq!(refused["ok"], json!(false));
            assert_eq!(reason(&refused), &json!("not-a-person"));

            let accepted = entry(rig.owner("memory.accept", json!({ "id": proposed["id"] })).await);
            assert_includes(&accepted, json!({ "status": "active", "trust": "confirmed" }));
            let wording = json!({ "id": third["id"], "text": format!("Squash merges, token {SECRET}.") });
            let reworded = entry(rig.owner("memory.accept", wording).await);
            assert_includes(
                &reworded,
                json!({ "status": "active", "trust": "stated", "supersedes": [third["id"]] }),
            );
            assert!(!reworded["text"].as_str().unwrap().contains(SECRET));
            let rejected = rig.owner("memory.reject", json!({ "id": other["id"] })).await;
            assert_eq!(rejected["result"]["forgotten"], json!(true));
            let gone = rig.owner("memory.get", json!({ "id": other["id"] })).await;
            assert_eq!(gone["ok"], json!(false));
            // Undo is for the policy's own admissions only.
            let undo = rig.owner("memory.undo", json!({ "id": proposed["id"] })).await;
            assert_eq!(undo["ok"], json!(false));
            assert_eq!(reason(&undo), &json!("not-admitted"));
            let digest = rig.owner("memory.digest", json!({})).await;
            assert_eq!(digest["result"]["waiting"], json!([]));
            rig.close().await;
        });
    }

    #[test]
    fn lists_pin_suggestions_for_a_person_who_pins_one_or_declines_it() {
        run(async {
            let rig = Rig::setup(PLAIN).await;
            let stated = json!({ "kind": "convention", "text": "Run lint first." });
            let note = entry(rig.owner("memory.add", stated).await);
            for _ in 0..2 {
                rig.append(json!({
                    "type": "memory.confirmed",
                    "origin": { "kind": "system" },
                    "payload": { "entryId": note["id"] },
                }))
                .await;
            }
            let read = [id(&note).to_owned()];
            let live: IndexSet<String> = read.iter().cloned().collect();
            for _ in 0..5 {
                let usage = rig.journal.usage();
                usage.record(WORKSPACE, &read, &now_iso(), &live).await.unwrap();
            }
            let digest = rig.owner("memory.digest", json!({})).await;
            let suggested = &digest["result"]["suggestions"][0]["entry"];
            assert_eq!(suggested["id"], note["id"]);
            assert_eq!(
                digest["result"]["suggestions"],
                json!([{
                    "entry": suggested,
                    "reason": "read 5 times and confirmed 2 times; pinning a convention is a person's choice",
                    "reads": 5,
                    "confirmations": 2,
                }])
            );
            // Nobody pins, so nobody is offered one, and nobody may decline one.
            let digest = rig.reader("memory.digest", json!({})).await;
            assert_eq!(digest["result"]["suggestions"], json!([]));
            let this = json!({ "id": note["id"] });
            let refused = rig.reader("memory.declinePin", this.clone()).await;
            assert_eq!(reason(&refused), &json!("not-a-person"));
            let viewer = rig.call(&rig.tokens.viewer, "memory.declinePin", this.clone()).await;
            assert_eq!(viewer["ok"], json!(false));

            let before = entry(rig.owner("memory.get", this.clone()).await);
            let declined = rig.owner("memory.declinePin", this.clone()).await;
            assert_eq!(declined["result"]["declined"], json!(true));
            let digest = rig.owner("memory.digest", json!({})).await;
            assert_eq!(digest["result"]["suggestions"], json!([]));
            // Kept beside the journal: the note itself is unchanged.
            assert_eq!(entry(rig.owner("memory.get", this).await), before);
            rig.close().await;
        });
    }

    #[test]
    fn says_it_cannot_suggest_when_the_counters_cannot_be_read_in_a_sentence_that_names_no_daemon_path() {
        run(async {
            let rig = Rig::setup(Setup {
                unreadable_counters: Some(
                    "the memory read counters in /srv/orrery-internal-7f3a/store/memory/usage/ws.json cannot be read",
                ),
                ..PLAIN
            })
            .await;
            let digest = rig.owner("memory.digest", json!({})).await;
            assert_eq!(digest["result"]["suggestions"], json!([]));
            assert_eq!(
                digest["result"]["suggestionsUnknown"],
                json!(MEMORY_SUGGESTIONS_UNKNOWN)
            );
            // Nothing of the daemon's own storage reaches the caller.
            assert!(!stringify(&digest).contains("orrery-internal-7f3a"), "{digest}");
            rig.close().await;
        });
    }

    #[test]
    fn undoes_an_admission_the_policy_made_from_the_digest() {
        run(async {
            let rig = Rig::setup(PLAIN).await;
            let now = now_iso();
            let id = "mem_admitted";
            let keeper = json!({ "kind": "agent", "actor": "keeper", "runId": "run_c" });
            rig.append(json!({
                "type": "memory.added",
                "origin": keeper,
                "payload": {
                    "entry": {
                        "id": id,
                        "kind": "convention",
                        "owner": { "kind": "user", "principal": OWNER_PERSON },
                        "place": { "kind": "project", "workspace": WORKSPACE },
                        "text": "Use pnpm.",
                        "sources": [
                            { "kind": "event", "ref": "ev_1", "quote": "Use pnpm" },
                            { "kind": "event", "ref": "ev_2", "quote": "Use pnpm" },
                        ],
                        "trust": "inferred",
                        "level": "L1",
                        "status": "proposed",
                        "visibility": "private",
                        "validFrom": now,
                        "supersedes": [],
                        "copies": [],
                        "origin": keeper,
                        "createdAt": now,
                        "updatedAt": now,
                    },
                },
            }))
            .await;
            let said = |id: &str| -> MemoryEvidence {
                from_value(json!({
                    "id": id,
                    "kind": "human.answered",
                    "origin": "person",
                    "actor": "owner-principal",
                    "at": now,
                    "text": "Use pnpm.",
                }))
                .unwrap()
            };
            let admit = async |method| {
                let context = MemoryAdmissionContext {
                    place: memory_session_place(WORKSPACE, None),
                    evidence: vec![said("ev_1"), said("ev_2")],
                    owner: MemoryRecordOwner {
                        person: OWNER_PERSON.to_owned(),
                        principal: "owner-principal".to_owned(),
                    },
                };
                let options = MemoryAdmitOptions {
                    consolidation_run_id: "run_c".to_owned(),
                    method,
                    gate: None,
                    guard: None,
                };
                rig.service.admit(&[id.to_owned()], context, options).await.unwrap()
            };
            let asked = admit(MemoryAdmissionMethodName::Ask).await;
            assert_eq!(asked.admitted, [""; 0]);
            let [waiting] = asked.waiting.as_slice() else {
                panic!("{asked:?}")
            };
            assert_eq!(waiting.entry_id, id);
            assert!(waiting.reason.contains("set to ask"), "{}", waiting.reason);
            let admitted = MemoryAdmissionResult {
                admitted: vec![id.to_owned()],
                ..MemoryAdmissionResult::default()
            };
            assert_eq!(admit(MemoryAdmissionMethodName::Auto).await, admitted);

            let digest = rig.owner("memory.digest", json!({})).await;
            assert_includes(
                &digest["result"]["admitted"],
                json!([{ "entryId": id, "undoable": true, "entry": { "text": "Use pnpm." } }]),
            );
            // Another principal, who is nobody, sees no one's own notes in a digest.
            let digest = rig.reader("memory.digest", json!({})).await;
            assert_eq!(digest["result"]["admitted"], json!([]));
            let undone = rig.owner("memory.undo", json!({ "id": id })).await;
            assert_eq!(undone["result"]["forgotten"], json!(true), "{undone}");
            let digest = rig.owner("memory.digest", json!({})).await;
            let at = &digest["result"]["admitted"][0]["at"];
            assert!(at.is_string());
            assert_eq!(
                digest["result"]["admitted"],
                json!([{ "entryId": id, "at": at, "undoable": false }])
            );
            // Purged, its owner is still known: whom it was hidden from before does not learn of it now.
            let digest = rig.reader("memory.digest", json!({})).await;
            assert_eq!(digest["result"]["admitted"], json!([]));
            rig.close().await;
        });
    }

    #[test]
    fn offers_the_digest_on_a_read_only_daemon_and_none_of_the_answers() {
        run(async {
            let rig = Rig::setup(Setup {
                read_only: true,
                ..PLAIN
            })
            .await;
            let methods = rig.methods().await;
            let offered = |method: &str| methods.iter().any(|name| name == method);
            assert!(offered("memory.digest"));
            for method in ["memory.accept", "memory.reject", "memory.undo"] {
                assert!(!offered(method), "{method}");
            }
            rig.close().await;
        });
    }
}
