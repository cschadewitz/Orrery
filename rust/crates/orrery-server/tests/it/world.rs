//! The store of `rust/vectors/server/world.mjs` behind a real daemon, one caller of it, and what a call
//! leaves behind: the Rust half of `rust/vectors/server/daemon.mjs`, which says what each part is for.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use indexmap::IndexMap;
use orrery_auth::audit::{AuditRecord, AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, Permission};
use orrery_base::{Clock, FakeClock, Json, JsonObject, OrreryError, Result, Subscription, json};
use orrery_config::{ConfigModel, ConfigModelOptions, SecretsReadModel, SecretsSource};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentRegistryConfig, AgentSession, ExecOptions, ExecResult, ExecStatus,
    HostFileSystem, OpenSessionOptions, SpawnAgentOptions,
};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::util::hash::sha256;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_model::{
    AgentSpec, Artifact, HostSpec, OrreryEvent, OrreryEventInput, OrreryEventType, Request, SecretDefinition, WorkItem,
    WorkflowDefinition,
};
use orrery_protocol::{DaemonCapability, HelloResultIdentity};
use orrery_reads::agent_model::{AgentModel, AgentModelOptions};
use orrery_reads::read_model::ReadModel;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{OrchestratorControl, SessionFactory, SessionOrigin, run_lease_resource};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{
    EventFilter, EventListener, EventPublisher, EventRange, EventStore, LeaseRequest, Stores, WorkItemClaim,
    matches_range, memory_stores,
};
use orrery_testkit::real_path;
use serde::Deserialize;
use tempfile::TempDir;

use crate::configuration::{Files, Generations};
use crate::support::Kept;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct World {
    pub now: i64,
    pub events: Vec<OrreryEvent>,
    requests: Vec<Request>,
    work_items: Vec<WorkItem>,
    artifacts: Vec<KeptArtifact>,
    claims: Vec<WorkItemClaim>,
    leases: Vec<KeptLease>,
    ownership: IndexMap<String, String>,
    hosts: Vec<HostSpec>,
    /// Where the secrets are.
    r#box: HostSpec,
    agents: Vec<AgentSpec>,
    workflows: Vec<WorkflowDefinition>,
    stored: Vec<WorkflowDefinition>,
    pub callers: IndexMap<String, Caller>,
    config: String,
    /// Every method there is, and some there are not.
    pub methods: Vec<String>,
}

#[derive(Clone, Deserialize)]
struct KeptArtifact {
    artifact: Artifact,
    body: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptLease {
    run_id: String,
    holder: String,
    ttl_ms: i64,
    at: i64,
}

/// What a caller's credential is issued with.
#[derive(Clone, Deserialize)]
pub struct Caller {
    pub principal: String,
    preset: Option<String>,
    permissions: Option<Vec<Permission>>,
    scope: Option<Json>,
    secrets: Option<Json>,
}

impl Caller {
    pub fn options(&self) -> IssueOptions {
        IssueOptions {
            principal: self.principal.clone(),
            preset: self
                .preset
                .as_ref()
                .map(|name| PresetName::parse(name).expect("a preset")),
            permissions: self.permissions.clone(),
            scope: self.scope.clone().map(|scope| serde_json::from_value(scope).unwrap()),
            secrets: self
                .secrets
                .clone()
                .map(|secrets| serde_json::from_value(secrets).unwrap()),
            ..IssueOptions::default()
        }
    }
}

impl World {
    /// The one with every kind of run and of caller in it.
    pub fn recorded() -> World {
        orrery_vectors::load("server/reads.world").cases()[0].answer.output()
    }
}

/// The recorded logs, and one letter for each thing asked of them, by run.
pub struct Watched {
    runs: RefCell<IndexMap<String, Vec<OrreryEvent>>>,
    publisher: EventPublisher,
    asked: RefCell<Vec<(String, char)>>,
    /// Called at each read with the run and the letter, for what happens while a list is read.
    pub during: RefCell<Option<Rc<dyn Fn(&str, char)>>>,
    /// While it is true, every look at the host of the secrets waits.
    pub held: Cell<bool>,
}

impl Watched {
    fn new(clock: Rc<dyn Clock>, events: Vec<OrreryEvent>) -> Rc<Self> {
        let mut runs: IndexMap<String, Vec<OrreryEvent>> = IndexMap::new();
        for event in events {
            runs.entry(event.run_id.clone()).or_default().push(event);
        }
        Rc::new(Watched {
            runs: RefCell::new(runs),
            publisher: EventPublisher::new(clock),
            asked: RefCell::default(),
            during: RefCell::default(),
            held: Cell::default(),
        })
    }

    pub fn note(&self, run_id: &str, letter: char) {
        self.asked.borrow_mut().push((run_id.to_owned(), letter));
        let during = self.during.borrow().clone();
        if let Some(during) = during {
            during(run_id, letter);
        }
    }

    /// Takes back what the store of protected events read before a second look at this run: its first line and
    /// those of the runs above it, its last, and its first again.
    fn untell(&self, run_id: &str) {
        let mut asked = self.asked.borrow_mut();
        let mut last = || asked.pop().expect("a protected read");
        let own = |letter| (run_id.to_owned(), letter);
        assert_eq!([last(), last()], [own('f'), own('r')]);
        while last() != own('f') {}
    }

    fn log(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.runs.borrow().get(run_id).cloned().unwrap_or_default()
    }

    pub fn take(&self) -> JsonObject {
        let asked = self.asked();
        self.asked.take();
        asked
    }

    /// What was asked since it was taken last: `f`irst lines, `a`ll of a log, `t`ypes, `r`anges, `l`ast seqs.
    pub fn asked(&self) -> JsonObject {
        let mut told = JsonObject::new();
        let mut by_run: BTreeMap<String, String> = BTreeMap::new();
        for (run_id, letter) in self.asked.borrow().clone() {
            by_run.entry(run_id).or_default().push(letter);
        }
        for (run_id, letters) in by_run {
            let mut letters: Vec<char> = letters.chars().collect();
            letters.sort_unstable();
            let letters: String = letters.into_iter().collect();
            // A crowd is told by how many of it were asked the same.
            if run_id.starts_with("run-hidden-") {
                let count = told.entry(format!("run-hidden {letters}")).or_insert(json!(0));
                *count = json!(count.as_i64().unwrap() + 1);
            } else {
                told.insert(run_id, json!(letters));
            }
        }
        told
    }
}

/// Whether this is the second look at a run that seems stale, which the TypeScript does not take: at the newest of
/// the events that say whether it goes on.
fn second_look(range: &EventRange) -> bool {
    let going = [
        "run.started",
        "run.resumed",
        "run.paused",
        "run.completed",
        "run.failed",
        "run.cancelled",
    ];
    range.limit == Some(1) && range.types.as_ref().is_some_and(|types| *types == going)
}

#[async_trait(?Send)]
impl EventStore for Watched {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let run_id = input.run_id.clone();
        let seq = self.log(&run_id).len() as i64;
        let mut event = self.publisher.stamp(input, seq);
        event.id = format!("evt-{run_id}-{seq}");
        self.runs.borrow_mut().entry(run_id).or_default().push(event.clone());
        self.publisher.publish(&event);
        Ok(event)
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.note(run_id, 'a');
        Ok(self.log(run_id))
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.note(run_id, 't');
        let mut events = self.log(run_id);
        events.retain(|event| types.contains(&event.event_type()));
        Ok(events)
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let only_first = range.limit == Some(1)
            && range.after.is_none()
            && range.before.is_none()
            && range.since.is_none()
            && range.types.is_none()
            && range.matches.is_none()
            && !range.usage_updates_only;
        if second_look(&range) {
            self.untell(run_id);
        } else {
            self.note(run_id, if only_first { 'f' } else { 'r' });
        }
        let mut events = Vec::new();
        for event in self.log(run_id) {
            if matches_range(&event, &range)? {
                events.push(event);
            }
        }
        let limit = range.limit.map_or(usize::MAX, |limit| limit as usize);
        if let Some(before) = range.before {
            events.retain(|event| event.seq < before);
            events.drain(..events.len().saturating_sub(limit));
        } else {
            events.retain(|event| range.after.is_none_or(|after| event.seq > after));
            events.truncate(limit);
        }
        Ok(events)
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.note(run_id, 'l');
        Ok(self.log(run_id).last().map(|event| event.seq))
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.note("*", 'i');
        Ok(self.runs.borrow().keys().cloned().collect())
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.publisher.subscribe(listener, filter)
    }
}

/// Opens no session.
pub struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// An engine over these stores that has this machine to work on, and neither agents nor workflows.
pub fn bare_engine(stores: Stores, clock: Rc<dyn Clock>) -> Rc<Orchestrator> {
    let agents = AgentRegistryConfig {
        hosts: vec![serde_json::from_value(json!({ "id": "local", "type": "local" })).unwrap()],
        agents: Vec::new(),
        roles: IndexMap::new(),
        capabilities: None,
        secrets: None,
    };
    let agents = AgentRegistry::from_config(agents, clock.clone(), None, orrery_hosts::create_host).unwrap();
    Orchestrator::new(OrchestratorOptions {
        clock: Some(clock),
        ..OrchestratorOptions::new(
            stores,
            Rc::new(agents),
            Rc::new(WorkflowRegistry::default()),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        )
    })
}

/// A host on which every secret is there, and nothing else is.
struct SecretHost(HostSpec, Rc<Watched>);

#[async_trait(?Send)]
impl ExecStatus for SecretHost {
    async fn exec_status(&self, _: &str, _: i64) -> Result<Option<i32>> {
        self.1.note("box", 'x');
        while self.1.held.get() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        Ok(Some(0))
    }
}

#[async_trait(?Send)]
impl AgentHost for SecretHost {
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
    fn exec_status(&self) -> Option<&dyn ExecStatus> {
        Some(self)
    }
    fn join_path(&self, _: &[&str]) -> String {
        unimplemented!()
    }
}

struct Secrets(Rc<RefCell<HostSpec>>, Rc<Watched>);

impl SecretsSource for Secrets {
    fn secrets(&self) -> IndexMap<String, SecretDefinition> {
        serde_json::from_value(json!({
            "key": { "host": "box", "provider": "file", "path": "/etc/orrery/key" },
            "other": { "host": "box", "provider": "env", "name": "ORRERY_OTHER" },
        }))
        .unwrap()
    }
    fn has_host(&self, id: &str) -> bool {
        id == "box"
    }
    fn host(&self, _: &str) -> Result<Rc<dyn AgentHost>> {
        Ok(Rc::new(SecretHost(self.0.borrow().clone(), self.1.clone())))
    }
}

/// A daemon of its own over a store of its own, and one caller of it.
pub struct Opened {
    pub daemon: DaemonHandle,
    connection: Kept,
    pub clock: FakeClock,
    pub events: Rc<Watched>,
    pub stores: Stores,
    pub ownership: OwnershipStore,
    pub credentials: Rc<CredentialStore>,
    pub audit: Rc<MemoryAuditSink>,
    pub issued: Issued,
    pub caller: Caller,
    /// The ids of the credentials that were issued later, and whose they are.
    others: RefCell<Vec<(String, String)>>,
    /// The ids of the subscriptions, which the process counts over all its daemons.
    subscriptions: RefCell<Vec<String>>,
    /// The host of the secrets, which may be bound again.
    pub secrets: Rc<RefCell<HostSpec>>,
    pub config: Rc<ConfigModel>,
    pub config_dir: TempDir,
    told: Cell<usize>,
}

#[derive(Default)]
pub struct Opening {
    pub control: bool,
    /// Another folder for the configuration, with generations.
    pub workspace: Option<Files>,
    /// How often a connection is looked at again by itself.
    pub revalidate_ms: Option<u64>,
    /// Instead of token authentication.
    pub auth: Option<Box<dyn FnOnce(Rc<MemoryAuditSink>) -> DaemonAuthOptions>>,
}

pub async fn open(world: &World, caller: &str, opening: Opening) -> Opened {
    let start = world.leases.first().map_or(world.now, |lease| lease.at);
    let clock = FakeClock::at(start);
    let shared: Rc<dyn Clock> = Rc::new(clock.clone());
    let events = Watched::new(shared.clone(), world.events.clone());
    let stores = Stores {
        events: events.clone(),
        ..memory_stores(Some(shared.clone()))
    };
    for request in world.requests.clone() {
        stores.requests.put(request).await.unwrap();
    }
    for item in world.work_items.clone() {
        stores.work_items.put(item).await.unwrap();
    }
    for KeptArtifact { artifact, body } in world.artifacts.clone() {
        stores
            .artifacts
            .put(artifact, STANDARD.decode(body).unwrap())
            .await
            .unwrap();
    }
    for claim in world.claims.clone() {
        stores.claims.claim(claim).await.unwrap();
    }
    for definition in &world.stored {
        stores.workflows.put(definition).await.unwrap();
    }
    for lease in world.leases.clone() {
        clock.advance(lease.at - clock.now());
        let request = LeaseRequest {
            resource: run_lease_resource(&lease.run_id),
            holder: lease.holder,
            ttl_ms: Some(lease.ttl_ms),
            note: None,
        };
        stores.leases.acquire(request).await.unwrap();
    }
    clock.advance(world.now - clock.now());
    let agents = AgentRegistryConfig {
        hosts: world.hosts.clone(),
        agents: world.agents.clone(),
        roles: IndexMap::new(),
        capabilities: None,
        secrets: None,
    };
    let agents = AgentRegistry::from_config(agents, shared.clone(), None, orrery_hosts::create_host).unwrap();
    let mut workflows = WorkflowRegistry::default();
    for definition in world.workflows.clone() {
        workflows.register(definition);
    }
    let sessions = Rc::new(NoAgents);
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        clock: Some(shared.clone()),
        lease: RunLeaseOptions {
            holder: Some("holder-daemon".to_owned()),
            ..RunLeaseOptions::default()
        },
        ..OrchestratorOptions::new(
            stores.clone(),
            Rc::new(agents),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            sessions.clone(),
        )
    });
    let engine: Rc<dyn OrchestratorControl> = orchestrator.clone();

    // The daemon compares real paths, and the folder for temporary files is behind a link on macOS.
    let config_dir = tempfile::Builder::new()
        .prefix("orrery-reads-")
        .tempdir_in(real_path(std::env::temp_dir()))
        .unwrap();
    let generations = opening.workspace.is_some().then(|| Generations::new(events.clone()));
    let files = opening
        .workspace
        .unwrap_or_else(|| Files::from([("orrery.config.yaml".to_owned(), world.config.clone())]));
    for (path, text) in files {
        let path = config_dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let ownership = OwnershipStore::in_memory();
    for (run_id, owner) in &world.ownership {
        ownership.record(run_id, owner).unwrap();
    }
    let credentials = Rc::new(CredentialStore::with(None, shared.clone()).unwrap());
    let audit = Rc::new(MemoryAuditSink::default());
    let caller = world.callers[caller].clone();
    let issued = credentials.issue(caller.options()).await.unwrap();

    let reads = Rc::new(ReadModel::new(engine.clone(), None));
    let config = ConfigModel::new(ConfigModelOptions {
        config_dir: config_dir.path().to_str().unwrap().to_owned(),
        generations: generations.clone().map(|generations| generations as _),
        config_file: None,
        permissions_file: None,
        clock: Some(shared),
    });
    if let Some(generations) = generations {
        generations.start(&config).await;
    }
    let source = EngineSource::new(engine.clone());
    let sources = MethodSources {
        identity: Some(HelloResultIdentity {
            workspace_id: "workspace-1".to_owned(),
            instance_id: "instance-1".to_owned(),
        }),
        store_dir: Some("/srv/store".to_owned()),
        agents: Some(Rc::new(AgentModel::new(AgentModelOptions {
            orchestrator: engine.clone(),
            session_factory: Rc::new(move || sessions.clone()),
            session_slots: orchestrator.session_slots.clone(),
            logger: None,
            reads: Some(reads.clone()),
            clock: None,
            pools: None,
            remote_cap: None,
        }))),
        control: opening.control.then(|| {
            Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator: engine,
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: Some(config.clone()),
                clock: None,
            }))
        }),
        config: Some(config.clone()),
        reads: Some(reads),
        source: Some(source.clone()),
        ..MethodSources::new(
            "0.1.0-test",
            vec![
                DaemonCapability::RunsRead,
                DaemonCapability::RunsSubscribe,
                DaemonCapability::RunsControl,
            ],
        )
    };
    let auth = match opening.auth {
        Some(auth) => auth(audit.clone()),
        None => DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            revalidate_ms: Some(opening.revalidate_ms.unwrap_or(600_000)),
            ..TokenAuthOptions::new(credentials.clone(), ownership.clone(), source)
        }),
    };
    let secrets = Rc::new(RefCell::new(world.r#box.clone()));
    let (at, watched) = (secrets.clone(), events.clone());
    let mut options = DaemonOptions::new(sources, auth);
    options.secrets = Some(Rc::new(SecretsReadModel::new(move || {
        Rc::new(Secrets(at.clone(), watched.clone()))
    })));
    Opened {
        daemon: start_daemon(options).await.unwrap(),
        connection: Kept::default(),
        clock,
        events,
        stores,
        ownership,
        credentials,
        audit,
        issued,
        caller,
        others: RefCell::default(),
        subscriptions: RefCell::default(),
        secrets,
        config,
        config_dir,
        told: Cell::default(),
    }
}

impl Opened {
    /// Has the id of another credential told as whose it is.
    pub fn name(&self, name: &str, credential_id: &str) {
        let told = format!("<credential of {name}>");
        self.others.borrow_mut().push((credential_id.to_owned(), told));
    }

    /// The id of the credential that was issued last under this name.
    pub fn credential_of(&self, name: &str) -> String {
        let told = format!("<credential of {name}>");
        let others = self.others.borrow();
        let last = others.iter().rev().find(|(_, name)| *name == told);
        last.unwrap().0.clone()
    }

    /// What one call gives: the body of its answer, and what it left in the audit log and asked of the store.
    pub async fn call(&self, method: &str, params: &Json) -> Json {
        self.call_as(Some(&self.issued.token), method, params).await
    }

    /// The body of one answer, and its status when that is not 200.
    pub async fn post<'a>(&self, token: Option<&str>, method: &str, params: impl Into<Option<&'a Json>>) -> Json {
        let mut envelope = json!({ "kind": "request", "id": 1, "method": method });
        if let Some(params) = params.into() {
            envelope["params"] = params.clone();
        }
        let body = orrery_js::json::stringify(&envelope);
        let bearer = token.map(|token| format!("Bearer {token}"));
        let mut headers = vec![("content-type", "application/json")];
        headers.extend(bearer.as_deref().map(|bearer| ("authorization", bearer)));
        let connection = &self.connection;
        let answered = connection
            .fetch(&self.daemon, http::Method::POST, "/rpc", &headers, &body)
            .await;
        let mut answer = answered.json().as_object().unwrap().clone();
        assert_eq!(answer.shift_remove("kind"), Some(json!("response")));
        assert_eq!(answer.shift_remove("ok"), Some(json!(answer.contains_key("result"))));
        if answer.get("id") == Some(&json!(1)) {
            answer.shift_remove("id");
        }
        let mut answer = Json::Object(answer);
        self.settle(&mut answer, "");
        if answered.status != 200 {
            answer["status"] = json!(answered.status.as_u16());
        }
        answer
    }

    pub async fn call_as<'a>(&self, token: Option<&str>, method: &str, params: impl Into<Option<&'a Json>>) -> Json {
        self.events.take();
        let mut answer = self.post(token, method, params).await;
        let read = self.events.take();
        let audited = self.records(Some(method));
        if !audited.is_empty() {
            answer["audited"] = json!(audited);
        }
        if !read.is_empty() {
            answer["read"] = Json::Object(read);
        }
        answer
    }

    /// Which subscription of this daemon's this is the id of.
    fn subscription(&self, text: &str) -> Option<usize> {
        let digits = text.strip_prefix("sub-")?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let mut subscriptions = self.subscriptions.borrow_mut();
        let known = subscriptions.iter().position(|id| id == text);
        Some(
            known.unwrap_or_else(|| {
                subscriptions.push(text.to_owned());
                subscriptions.len() - 1
            }) + 1,
        )
    }

    /// The id that a recorded script means by `<subscription 1>`.
    pub fn subscription_id(&self, told: &str) -> String {
        let count = told
            .strip_prefix("<subscription ")
            .and_then(|rest| rest.strip_suffix('>'));
        let index = count.unwrap().parse::<usize>().unwrap() - 1;
        let known = self.subscriptions.borrow().get(index).cloned();
        known.unwrap_or("sub-none".to_owned())
    }

    /// Takes out what is of this process, this machine or this moment.
    pub fn settle(&self, value: &mut Json, key: &str) {
        match value {
            Json::Array(entries) => entries.iter_mut().for_each(|entry| self.settle(entry, "")),
            Json::Object(fields) => {
                let fields = fields.iter_mut();
                fields.for_each(|(key, entry)| self.settle(entry, key));
            }
            _ if key == "pid" || key == "processId" => *value = json!(0),
            // The answers are recorded on Linux with an x64 processor.
            Json::String(text) if key == "platform" && text == orrery_sys::os::PLATFORM => *value = json!("linux"),
            Json::String(text) if key == "arch" && text == orrery_sys::os::ARCH => *value = json!("x64"),
            Json::String(text) => {
                if let Some(count) = self.subscription(text) {
                    *text = format!("<subscription {count}>");
                } else if *text == orrery_sys::os::hostname() {
                    *text = "<host>".to_owned();
                } else if is_now(text) {
                    *text = "<now>".to_owned();
                } else {
                    *text = text
                        .replace(self.config_dir.path().to_str().unwrap(), "<dir>")
                        .replace(&self.issued.credential.id, "<credential>");
                    for (id, told) in self.others.borrow().iter() {
                        *text = text.replace(id, told);
                    }
                }
            }
            _ => {}
        }
    }

    /// Each audit record since the last time in a line, without what is said already: who called what.
    pub fn records(&self, method: Option<&str>) -> Vec<String> {
        let records = self.audit.records.borrow();
        let new = &records[self.told.replace(records.len())..];
        new.iter().map(|record| self.record(record, method)).collect()
    }

    fn record(&self, record: &AuditRecord, method: Option<&str>) -> String {
        let mut told = serde_json::to_value(record).unwrap();
        self.settle(&mut told, "");
        let text = |key: &str| told.get(key).map(|value| value.as_str().unwrap().to_owned());
        let mut line = vec![text("event").unwrap(), text("outcome").unwrap()];
        // The TypeScript joins an absent code or reason as nothing at all.
        line.push(text("code").unwrap_or_default());
        line.push(text("reason").unwrap_or_default());
        line.extend(told.get("target").map(orrery_js::json::stringify));
        if text("operation").as_deref() != method {
            line.push(format!(
                "operation {}",
                text("operation").unwrap_or("undefined".to_owned())
            ));
        }
        let actor = json!({ "principal": self.caller.principal, "kind": "credential", "credential": "<credential>" });
        if told.get("actor") != Some(&actor) {
            let actor = told.get("actor").map(orrery_js::json::stringify);
            line.push(format!("by {}", actor.unwrap_or("undefined".to_owned())));
        }
        if record.transport != AuditTransport::Http || record.remote.as_deref() != Some("127.0.0.1") {
            let remote = text("remote").unwrap_or("undefined".to_owned());
            line.push(format!("{} {remote}", text("transport").unwrap()));
        }
        assert!(record.via.is_none(), "no call here is made for someone else");
        line.join(" ")
    }

    /// So many runs that none of the callers owns, the first ten with an artifact.
    pub async fn crowd(&self, world: &World, count: usize) {
        let crowded = self
            .events
            .runs
            .borrow()
            .keys()
            .filter(|id| id.starts_with("run-hidden-"))
            .count();
        for index in crowded..count {
            let run_id = format!("run-hidden-{index:03}");
            let created = json!({
                "type": "run.created",
                "runId": run_id,
                "payload": {
                    "workflowId": if index % 2 == 1 { "other" } else { "gated" },
                    "workflowVersion": "1",
                    "workspace": { "hostId": "local", "cwd": "/work/orrery" },
                    "vars": {},
                },
            });
            self.events
                .append(serde_json::from_value(created).unwrap())
                .await
                .unwrap();
            if index >= 10 {
                continue;
            }
            let mut artifact = world.artifacts[0].artifact.clone();
            artifact.id = format!("art-hidden-{index}");
            artifact.produced_by.run_id = run_id;
            // By its own hash: the store in memory keeps one body for each, and takes the caller's word for it.
            artifact.content_hash = sha256("hidden");
            self.stores.artifacts.put(artifact, b"hidden".to_vec()).await.unwrap();
        }
    }

    pub async fn close(self) {
        self.daemon.close().await.unwrap();
    }
}

/// A time that the machine's clock gave within the last minute.
fn is_now(text: &str) -> bool {
    text.len() == 24
        && text.ends_with('Z')
        && orrery_js::date::parse(text).is_some_and(|at| (orrery_js::date::now() - at).abs() < 60_000)
}
