//! What `dashboard-fleet-2012.test.ts` and `dashboard-browser-fleet-2013.test.ts` start: a hub and its
//! members, each a real daemon in this process, with synthetic runs. The hub's enrollment of a member is
//! written as `orrery remote enroll --dashboard` leaves it, and the hub finds, proves and checks the link
//! as it does in production. Only the ssh tunnel is replaced, by a stream to the member's loopback port.
//! The hub's clock is one the test moves, so a test says exactly when members are read.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{client, server};
use hyper_util::rt::TokioIo;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, Subscription, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_dashboard::dashboard::hub::{
    AskOptions, Asked, DashboardHubOptions, HubClock, HubTransport, MemberLink, MemberLinks, MemberParams,
    StreamConnect,
};
use orrery_dashboard::dashboard::hub_links::EnrolledMembers;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_js::date;
use orrery_js::json::{parse, stringify};
use orrery_model::{AgentSpec, RemoteDaemonSpec};
use orrery_protocol::dashboard::{is_dashboard_unchanged, parse_dashboard_packet};
use orrery_protocol::remote_access::Connection;
use orrery_protocol::{
    DASHBOARD_EVENTS_PATH, DASHBOARD_INVALIDATED, DASHBOARD_INVALIDATED_PARAMS_SCHEMA, DaemonCapability,
    DashboardListenerName, DashboardPacketKind,
};
use orrery_reads::agent_model::{AgentModel, AgentModelOptions};
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_schema::Parse as _;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::memory_stores;
use orrery_testkit::{TempWorkspace, until};
use tokio::io::{DuplexStream, duplex};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::dashboard::dashboard_on;
use crate::harness;
use crate::host_readings::HostReadings;

pub const HUB_WORKSPACE: &str = "44444444-4444-4444-8444-444444444444";
pub const MEMBER_WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
pub const OTHER_WORKSPACE: &str = "33333333-3333-4333-8333-333333333333";
/// Who the hub's credential on a member is issued to.
pub const HUB_PRINCIPAL: &str = "dashboard-hub-box-44444444-4444-4444-8444-444444444444";
pub const RELEASE: &str = "0.0.0-fleet";
/// In every daemon's gate and agent, and in no answer to a caller who may not see them.
pub const PROMPT: &str = "SYNTHETIC-CANARY-PROMPT-m4Qz8Wc1Xn6Lp2Rs";
pub const AGENT_NAME: &str = "SYNTHETIC-CANARY-AGENTNAME-t7Hv3Jd9Ky0Bf5Ne";
pub const HOST_ID: &str = "synthetic-member-host-c2Pg";
/// Every read a part of the fleet needs.
pub const READS: &[Permission] = &[
    Permission::RunsRead,
    Permission::AgentsRead,
    Permission::HostTelemetryRead,
];

// ---------------------------------------------------------------- a daemon

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub struct Started {
    pub daemon: Rc<DaemonHandle>,
    pub credentials: Rc<CredentialStore>,
    pub orchestrator: Rc<Orchestrator>,
    /// How many requests brought a credential over a hub's link.
    pub credentials_seen: Cell<usize>,
}

/// A read-only daemon with a store, an agent and token authentication, and this many runs, each waiting
/// at a gate. `change` is given its options before it starts.
pub async fn daemon_for(workspace_id: &str, runs: usize, change: impl FnOnce(&mut DaemonOptions)) -> Rc<Started> {
    let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
    let agents = AgentRegistry::new(clock.clone());
    let builder = json!({ "id": "builder", "name": AGENT_NAME, "command": "builder-acp", "hostId": HOST_ID });
    agents.add_agent(AgentSpec::parse(&builder).unwrap()).unwrap();
    let gated = json!({
        "id": "gated",
        "name": "gated",
        "start": "gate",
        "nodes": { "gate": { "type": "gate", "question": PROMPT, "options": ["ship"] }, "end": { "type": "end" } },
        "edges": [{ "from": "gate", "to": "end" }],
    });
    let mut workflows = WorkflowRegistry::default();
    workflows.register(parse_workflow(&stringify(&gated), "gated.yaml").unwrap());
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        human_input: Some(Rc::new(PausingHumanInput)),
        clock: Some(clock.clone()),
        lease: RunLeaseOptions {
            ttl_ms: Some(120_000),
            ..RunLeaseOptions::default()
        },
        ..OrchestratorOptions::new(
            memory_stores(Some(clock.clone())),
            Rc::new(agents),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        )
    });
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let agents = AgentModelOptions {
        orchestrator: orchestrator.clone(),
        session_factory: Rc::new(|| Rc::new(NoAgents)),
        session_slots: orchestrator.session_slots.clone(),
        logger: None,
        reads: Some(reads.clone()),
        clock: None,
        pools: None,
        remote_cap: None,
    };
    let engine = EngineSource::new(orchestrator.clone());
    let identity = create_daemon_identity(workspace_id);
    // A daemon that serves its host's readings, as a standing one does: this is also what mounts
    // `operator.discover`, which a hub's link asks before any read.
    let readings = HostReadings::of(&identity);
    let sources = MethodSources {
        identity: Some(identity),
        reads: Some(reads),
        agents: Some(Rc::new(AgentModel::new(agents))),
        source: Some(engine.clone()),
        ..MethodSources::new(
            RELEASE,
            vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe],
        )
    };
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let auth = TokenAuthOptions {
        revalidate_ms: Some(20),
        ..TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), engine)
    };
    let mut options = DaemonOptions {
        host_resources: Some(readings),
        ..DaemonOptions::new(sources, DaemonAuthOptions::Token(auth))
    };
    change(&mut options);
    let started = Started {
        daemon: Rc::new(start_daemon(options).await.unwrap()),
        credentials,
        orchestrator,
        credentials_seen: Cell::default(),
    };
    for _ in 0..runs {
        started.run().await;
    }
    Rc::new(started)
}

impl Started {
    /// One more run, which waits at its gate.
    pub async fn run(&self) {
        let start = StartRunOptions {
            workflow_id: Some("gated".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = self.orchestrator.start_run(start, None).await.unwrap();
        self.orchestrator.run(&run_id).await.unwrap();
    }

    /// The token of a caller with these permissions over everything.
    pub async fn caller(&self, permissions: &[Permission]) -> String {
        let scope = ResourceScope {
            workflows: Grant::All,
            runs: RunScope::All,
            plans: None,
        };
        self.issue(permissions, scope).await
    }

    /// The token of a caller with these permissions over its own runs of the one workflow.
    pub async fn restricted_to(&self, permissions: &[Permission]) -> String {
        self.issue(permissions, harness::scope(Some(&["gated"]))).await
    }

    /// The token of a caller who may read its own runs of the one workflow.
    pub async fn restricted(&self) -> String {
        self.restricted_to(&[Permission::RunsRead]).await
    }

    async fn issue(&self, permissions: &[Permission], scope: ResourceScope) -> String {
        let options = IssueOptions {
            principal: "fleet-viewer".to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(scope),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap().token
    }

    /// `POST /rpc`, and its envelope.
    pub async fn rpc(&self, token: &str, method: &str, params: Json) -> Json {
        harness::rpc(&self.daemon, Some(token), method, params).await.json()
    }

    /// One of the dashboard's reads, and its packet.
    pub async fn read(&self, token: &str, kind: DashboardPacketKind, params: Json) -> Json {
        packet(kind, &self.rpc(token, method_of(kind), params).await)
    }
}

pub fn method_of(kind: DashboardPacketKind) -> &'static str {
    use orrery_protocol as protocol;
    match kind {
        DashboardPacketKind::Session => protocol::DASHBOARD_SESSION_METHOD,
        DashboardPacketKind::Overview => protocol::DASHBOARD_OVERVIEW_METHOD,
        DashboardPacketKind::Runs => protocol::DASHBOARD_RUNS_METHOD,
        DashboardPacketKind::Run => protocol::DASHBOARD_RUN_METHOD,
        DashboardPacketKind::Attention => protocol::DASHBOARD_ATTENTION_METHOD,
        DashboardPacketKind::Agents => protocol::DASHBOARD_AGENTS_METHOD,
        DashboardPacketKind::Fleet => protocol::DASHBOARD_FLEET_METHOD,
        DashboardPacketKind::Files => protocol::DASHBOARD_FILES_METHOD,
    }
}

/// The full packet of `kind` in an answer, with nothing in it beside its contract.
#[track_caller]
pub fn packet(kind: DashboardPacketKind, answer: &Json) -> Json {
    assert_eq!(answer["ok"], json!(true), "{answer}");
    let packet = parse_dashboard_packet(&answer["result"], Some(kind)).unwrap();
    assert_eq!(packet, answer["result"]);
    assert!(!is_dashboard_unchanged(&packet));
    packet
}

/// The ids of a page's rows, sorted.
pub fn ids(page: &Json, key: &str) -> Vec<String> {
    let rows = page["items"].as_array().unwrap();
    let mut ids: Vec<_> = rows.iter().map(|row| row[key].as_str().unwrap().to_owned()).collect();
    ids.sort();
    ids
}

// ---------------------------------------------------------------- the hub's clock

type Run = Box<dyn FnOnce()>;

/// A clock the test moves. Timers run in order of when they are due.
#[derive(Default)]
pub struct ManualClock {
    at: Cell<f64>,
    next: Cell<u64>,
    timers: Rc<RefCell<Vec<(u64, f64, Run)>>>,
}

impl HubClock for ManualClock {
    fn now(&self) -> i64 {
        date::parse("2026-12-11T12:00:00Z").unwrap() + self.at.get() as i64
    }
    fn monotonic(&self) -> f64 {
        self.at.get()
    }
    fn set_timeout(&self, run: Run, ms: f64) -> Subscription {
        let id = self.next.replace(self.next.get() + 1);
        self.timers.borrow_mut().push((id, self.at.get() + ms, run));
        let timers = self.timers.clone();
        Subscription::new(move || {
            let kept = timers.take().into_iter().filter(|(one, ..)| *one != id);
            let kept = kept.collect();
            timers.replace(kept);
        })
    }
}

impl ManualClock {
    /// Moves on by `ms`, running every timer that falls due on the way.
    pub fn advance(&self, ms: i64) {
        let until = self.at.get() + ms as f64;
        loop {
            let due = {
                let timers = self.timers.borrow();
                let due = timers.iter().enumerate().filter(|(_, (_, due, _))| *due <= until);
                due.min_by(|(_, a), (_, b)| a.1.total_cmp(&b.1)).map(|(at, _)| at)
            };
            let Some(due) = due else { break };
            let (_, at, run) = self.timers.borrow_mut().remove(due);
            self.at.set(self.at.get().max(at));
            run();
        }
        self.at.set(until);
    }
}

// ---------------------------------------------------------------- the hub's links

/// Where each member's link leads, and how many streams were opened to it.
#[derive(Default)]
pub struct Wires {
    targets: RefCell<HashMap<String, Rc<Started>>>,
    opened: RefCell<HashMap<String, usize>>,
}

impl Wires {
    /// From its next stream on, the link of `id` leads to this daemon.
    pub fn lead(&self, id: &str, to: &Rc<Started>) {
        self.targets.borrow_mut().insert(id.to_owned(), to.clone());
    }
    pub fn opened(&self, id: &str) -> usize {
        self.opened.borrow().get(id).copied().unwrap_or_default()
    }
}

struct Loopback {
    enrolled: EnrolledMembers,
    wires: Rc<Wires>,
}

impl MemberLinks for Loopback {
    fn link(&self, remote: &RemoteDaemonSpec, now: i64) -> Result<Rc<dyn MemberLink>> {
        Ok(Rc::new(Wire {
            id: remote.id.clone(),
            enrolled: self.enrolled.link(remote, now)?,
            wires: self.wires.clone(),
        }))
    }
}

/// A member's enrolled link, and its transport.
#[derive(Clone)]
struct Wire {
    id: String,
    enrolled: Rc<dyn MemberLink>,
    wires: Rc<Wires>,
}

#[async_trait(?Send)]
impl MemberLink for Wire {
    fn workspace_id(&self) -> &str {
        self.enrolled.workspace_id()
    }
    fn binding(&self) -> String {
        self.enrolled.binding()
    }
    fn transport_key(&self) -> String {
        self.enrolled.transport_key()
    }
    async fn dial(&self) -> Result<Rc<dyn HubTransport>> {
        Ok(Rc::new(self.clone()))
    }
    async fn ask(
        &self,
        connect: StreamConnect,
        method: &'static str,
        params: MemberParams<'_>,
        by: &AskOptions,
    ) -> Result<Asked> {
        self.enrolled.ask(connect, method, params, by).await
    }
}

#[async_trait(?Send)]
impl HubTransport for Wire {
    fn connect(&self) -> Result<Box<dyn Connection>> {
        *self.wires.opened.borrow_mut().entry(self.id.clone()).or_default() += 1;
        let to = self.wires.targets.borrow()[&self.id].clone();
        let (ours, theirs) = duplex(64 * 1024);
        tokio::task::spawn_local(async move {
            // However it ends, the hub's end ends with it.
            let _ = carry(theirs, to).await;
        });
        Ok(Box::new(ours))
    }
    async fn close(&self) {}
}

/// Carries one stream's requests to the member's loopback port, on one connection.
async fn carry(theirs: DuplexStream, member: Rc<Started>) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let stream = TcpStream::connect(("127.0.0.1", member.daemon.port)).await?;
    let (sender, connection) = client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::task::spawn_local(connection);
    let sender = Rc::new(Mutex::new(sender));
    let answer = move |request: Request<Incoming>| {
        let (member, sender) = (member.clone(), sender.clone());
        async move {
            let (head, body) = request.into_parts();
            let body = body.collect().await?.to_bytes();
            if head.headers.contains_key("authorization") {
                member.credentials_seen.set(member.credentials_seen.get() + 1);
            }
            let mut sender = sender.lock().await;
            sender.ready().await?;
            let answer = sender.send_request(Request::from_parts(head, Full::new(body))).await?;
            let (head, body) = answer.into_parts();
            Ok::<_, hyper::Error>(Response::from_parts(head, Full::new(body.collect().await?.to_bytes())))
        }
    };
    let serving = server::conn::http1::Builder::new().serve_connection(TokioIo::new(theirs), service_fn(answer));
    Ok(serving.await?)
}

// ---------------------------------------------------------------- a hub and its members

/// The member ids that the hub's saved configuration lists.
pub struct SavedMembers {
    /// `None`: the file cannot be read.
    pub list: RefCell<Option<Vec<&'static str>>>,
    /// How often it was read.
    pub reads: Cell<usize>,
}

impl SavedMembers {
    async fn read(self: Rc<Self>) -> Result<Vec<String>> {
        self.reads.set(self.reads.get() + 1);
        let list = self.list.borrow();
        let list = list.as_ref().ok_or_else(|| OrreryError::plain("synthetic"))?;
        Ok(list.iter().map(|id| (*id).to_owned()).collect())
    }
}

pub struct Fleet {
    pub hub: Rc<Started>,
    /// The members the hub reads, until a test says otherwise.
    pub saved: Rc<SavedMembers>,
    pub clock: Rc<ManualClock>,
    pub wires: Rc<Wires>,
    /// A caller of the hub who may read every part of its members.
    pub token: String,
    members: Vec<(&'static str, Rc<Started>)>,
    /// The hub's configuration directory, where its enrollments are.
    dir: Rc<TempWorkspace>,
}

fn remote(id: &str) -> Json {
    json!({
        "id": id,
        "name": format!("Member {id}"),
        "destination": format!("ops@{id}.example.invalid"),
        "remotePort": 7000,
        "serverCommand": "orrery",
    })
}

impl Fleet {
    /// A hub that carries the dashboard, and its enrolled members with this many runs each. Nothing is read
    /// of a member until the hub's clock moves.
    pub async fn of(members: &[(&'static str, usize)]) -> Self {
        Self::of_started(Self::started(members).await).await
    }

    /// The members of [`Fleet::of`], under the flags of now.
    pub async fn started(members: &[(&'static str, usize)]) -> Vec<(&'static str, Rc<Started>)> {
        let mut started = Vec::new();
        for &(id, runs) in members {
            started.push((id, daemon_for(MEMBER_WORKSPACE, runs, |_| {}).await));
        }
        started
    }

    /// [`Fleet::of`] over members that run already.
    pub async fn of_started(started: Vec<(&'static str, Rc<Started>)>) -> Self {
        let fleet = Self::over(started.clone(), Rc::default(), Rc::new(TempWorkspace::new())).await;
        for (id, member) in &started {
            fleet.wires.lead(id, member);
            fleet.enroll(id, member, MEMBER_WORKSPACE).await;
        }
        fleet
    }

    async fn over(members: Vec<(&'static str, Rc<Started>)>, wires: Rc<Wires>, dir: Rc<TempWorkspace>) -> Self {
        let ids: Vec<String> = members.iter().map(|(id, _)| (*id).to_owned()).collect();
        let remotes: Vec<RemoteDaemonSpec> = ids
            .iter()
            .map(|id| RemoteDaemonSpec::parse(&remote(id)).unwrap())
            .collect();
        let enrolled = EnrolledMembers {
            config_dir: dir.path().to_str().unwrap().to_owned(),
        };
        let links = Loopback {
            enrolled,
            wires: wires.clone(),
        };
        let clock = Rc::new(ManualClock::default());
        let saved = Rc::new(SavedMembers {
            list: RefCell::new(Some(members.iter().map(|(id, _)| *id).collect())),
            reads: Cell::default(),
        });
        let read = saved.clone();
        let hub = daemon_for(HUB_WORKSPACE, 0, |options| {
            options.dashboard = Some(dashboard_on(&[DashboardListenerName::Main]));
            let hub = DashboardHubOptions::new(Rc::new(move || remotes.clone()), ids, Rc::new(links));
            options.dashboard_hub = Some(DashboardHubOptions {
                configured: Some(Rc::new(move || Box::pin(read.clone().read()))),
                clock: clock.clone(),
                ..hub
            });
        });
        let hub = hub.await;
        Fleet {
            token: hub.caller(READS).await,
            hub,
            saved,
            clock,
            wires,
            members,
            dir,
        }
    }

    /// Another hub over the same configuration and members, as after a restart.
    pub async fn restarted(&self) -> Self {
        Self::over(self.members.clone(), self.wires.clone(), self.dir.clone()).await
    }

    pub fn member(&self, id: &str) -> &Rc<Started> {
        &self.members.iter().find(|(one, _)| *one == id).unwrap().1
    }

    fn record(id: &str) -> String {
        format!("auth/remotes/{id}.dashboard.json")
    }

    /// The hub's enrollment of `id`, for a credential this member issues, as `orrery remote enroll --dashboard`
    /// leaves it.
    pub async fn enroll(&self, id: &str, member: &Started, workspace_id: &str) {
        let options = IssueOptions {
            principal: HUB_PRINCIPAL.to_owned(),
            preset: Some(PresetName::Dashboard),
            ..IssueOptions::default()
        };
        let issued = member.credentials.issue(options).await.unwrap();
        let credential_id = issued.credential.id;
        let token_file = format!("{id}.dashboard.{credential_id}.token");
        let _file = self.dir.write(&format!("auth/remotes/{token_file}"), &issued.token);
        #[cfg(unix)]
        std::fs::set_permissions(_file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        let remote = remote(id);
        let record = json!({
            "version": 1,
            "profile": id,
            "route": {
                "destination": remote["destination"],
                "sshPort": null,
                "jump": null,
                "remotePort": remote["remotePort"],
                "serverCommand": remote["serverCommand"],
                "serverConfig": null,
            },
            "keys": format!("{id}.example.invalid ssh-ed25519 AAAA"),
            "workspaceId": workspace_id,
            "principalId": HUB_PRINCIPAL,
            "credentialId": credential_id,
            "enrolledAt": "2026-12-01T00:00:00.000Z",
            "issued": true,
            "tokenFile": token_file,
            "label": "orrery-dashboard-hub-box-0123456789abcdef",
            "purpose": "dashboard",
        });
        self.dir.write(&Self::record(id), &stringify(&record));
    }

    pub fn unenroll(&self, id: &str) {
        std::fs::remove_file(self.dir.join(&Self::record(id))).unwrap();
    }

    /// The token the hub reads `id` with.
    pub fn credential(&self, id: &str) -> String {
        let record = parse(&self.dir.read(&Self::record(id))).unwrap();
        let token_file = record["tokenFile"].as_str().unwrap();
        self.dir.read(&format!("auth/remotes/{token_file}"))
    }

    /// What a caller must never be told of the hub's link to `id`.
    pub fn secrets(&self, id: &str) -> Vec<String> {
        let token = self.credential(id);
        let of_token = token.split('.').skip(1);
        let known = [MEMBER_WORKSPACE, HUB_PRINCIPAL, "example.invalid"];
        of_token.chain(known).map(str::to_owned).collect()
    }

    /// The hub's credential on `id`, taken back there.
    pub async fn revoke(&self, id: &str) {
        let credentials = &self.member(id).credentials;
        let issued = credentials.list();
        let issued = issued.iter().find(|issued| issued.principal == HUB_PRINCIPAL).unwrap();
        credentials.revoke(&issued.id).await.unwrap();
    }

    /// The member `id` as the fleet shows it now.
    pub async fn shown(&self, id: &str) -> Json {
        let fleet = self.hub.read(&self.token, DashboardPacketKind::Fleet, json!({})).await;
        let members = fleet["data"]["members"].as_array().unwrap();
        members.iter().find(|member| member["id"] == json!(id)).unwrap().clone()
    }

    /// The member `id` as the fleet shows it, once `test` holds of it.
    pub async fn until(&self, id: &str, test: impl Fn(&Json) -> bool) -> Json {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let member = self.shown(id).await;
            if test(&member) {
                return member;
            }
            assert!(Instant::now() < deadline, "not yet: {member}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Moves the hub's clock on, and gives the member `id` once the fleet shows it in `state`. Reading the
    /// fleet does not count as watching it, so with no watch open a member is due every `HUB_IDLE_POLL_MS`.
    pub async fn tick(&self, ms: i64, id: &str, state: &str) -> Json {
        self.clock.advance(ms);
        self.until(id, |member| member["state"] == json!(state)).await
    }

    pub async fn close(&self) {
        self.hub.daemon.close().await.unwrap();
        for (_, member) in &self.members {
            member.daemon.close().await.unwrap();
        }
    }
}

// ---------------------------------------------------------------- a browser's event stream

/// A browser's open event stream, read as it arrives.
pub struct EventStream {
    text: Rc<RefCell<String>>,
    over: Rc<Cell<bool>>,
}

impl EventStream {
    pub async fn open(daemon: &DaemonHandle, cookie: &str) -> Self {
        let address = format!("{}:{}", daemon.host, daemon.port);
        let stream = TcpStream::connect(&address).await.unwrap();
        let (mut sender, connection) = client::conn::http1::handshake(TokioIo::new(stream)).await.unwrap();
        tokio::task::spawn_local(connection);
        let request = Request::get(DASHBOARD_EVENTS_PATH)
            .header("host", &address)
            .header("origin", &daemon.url)
            .header("x-orrery-dashboard", "1")
            .header("sec-fetch-site", "same-origin")
            .header("cookie", cookie)
            .body(Empty::<Bytes>::new())
            .unwrap();
        let answer = sender.send_request(request).await.unwrap();
        assert_eq!(answer.status(), 200);
        let opened = EventStream {
            text: Rc::default(),
            over: Rc::default(),
        };
        let (text, over, mut body) = (opened.text.clone(), opened.over.clone(), answer.into_body());
        tokio::task::spawn_local(async move {
            while let Some(Ok(frame)) = body.frame().await {
                if let Ok(data) = frame.into_data() {
                    text.borrow_mut().push_str(std::str::from_utf8(&data).unwrap());
                }
            }
            over.set(true);
        });
        until(|| opened.text().starts_with(": open\n\n")).await;
        opened
    }

    pub fn text(&self) -> String {
        self.text.borrow().clone()
    }

    /// Whether the daemon has ended it.
    pub fn over(&self) -> bool {
        self.over.get()
    }

    /// The invalidations that have arrived whole, each with nothing beside the contract's members.
    pub fn events(&self) -> Vec<Json> {
        let text = self.text();
        let whole = text.rsplit_once("\n\n").map_or("", |(whole, _)| whole);
        let frames = whole.split("\n\n").filter(|frame| !frame.starts_with(':'));
        let params = |frame: &str| {
            let head = format!("event: {DASHBOARD_INVALIDATED}\ndata: ");
            let data = frame.strip_prefix(&head).unwrap_or_else(|| panic!("{frame}"));
            let params = parse(data).unwrap();
            assert_eq!(
                DASHBOARD_INVALIDATED_PARAMS_SCHEMA.safe_parse(&params).as_ref(),
                Ok(&params)
            );
            params
        };
        frames.map(params).collect()
    }
}
