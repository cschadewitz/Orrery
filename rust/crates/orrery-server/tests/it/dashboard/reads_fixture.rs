//! What the tests of the dashboard's reads share: a token daemon over a real engine whose runs park at
//! a gate, three agents, callers who each see another part of its store, and text planted wherever a
//! reply could pick it up.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditEvent, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_contracts::agents::{AgentHealthTracker, AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_dashboard::dashboard::options::DashboardListener;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_js::json::{from_value, parse, stringify};
use orrery_model::{AgentSpec, HumanInputRequest};
use orrery_protocol::dashboard::{DashboardPacketKind, parse_dashboard_packet};
use orrery_protocol::{DaemonCapability, HelloResultIdentity, PROTOCOL_VERSION};
use orrery_reads::agent_model::{AgentModel, AgentModelOptions};
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions,
};
use orrery_schema::Parse as _;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{Stores, memory_stores};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use super::{WORKSPACE, dashboard_on};
use crate::harness::{rpc, scope};
use crate::host_readings::HostReadings;
use crate::support::{Answered, loopback};

/// Text no dashboard reply may carry. Each is planted where one of the daemon's other reads shows it.
pub mod canary {
    pub const VARIABLE: &str = "SYNTHETIC-CANARY-LAUNCHVAR-t4Wm9Qc2Hx7Lb5Rd";
    pub const OUTPUT: &str = "SYNTHETIC-CANARY-AGENTOUT-k8Zp3Vn6Jy1Fg0Sa";
    pub const ARTIFACT: &str = "SYNTHETIC-CANARY-ARTIFACT-d2Lx7Bq5Mw9Tc4Ne";
    pub const ERROR: &str = "SYNTHETIC-CANARY-ERRTEXT-r6Hs1Yf8Kd3Pv0Zu";
    pub const CONFIG: &str = "SYNTHETIC-CANARY-CONFIG-j9Cb4Gt2Xn7Wq5Em";
    pub const QUESTION: &str = "SYNTHETIC-CANARY-QUESTION-a3Vk8Dm1Rz6Ly4Ho";
    pub const OPTION: &str = "SYNTHETIC-CANARY-OPTION-m5Qe0Uj7Bt2Nc9Xs";
    pub const COMMAND: &str = "SYNTHETIC-CANARY-COMMAND-w1Fy6Sa4Gh8Kp3Tb";
    pub const PATH: &str = "SYNTHETIC-CANARY-WORKDIR-z7Nd2Ro9Cx5Vj1Ml";
    pub const CODE: &str = "SYNTHETIC-CANARY-ERRCODE-p0Ti5We3Ag8Bu6Yk";
    pub const COLLECTOR: &str = "SYNTHETIC-CANARY-COLLECTOR-w2Fy6Ot9Rg4Hk1Qe";
    pub const ALL: [&str; 11] = [
        VARIABLE, OUTPUT, ARTIFACT, ERROR, CONFIG, QUESTION, OPTION, COMMAND, PATH, CODE, COLLECTOR,
    ];
}

/// The host every agent is on.
pub const HOST: &str = "synthetic-host";
/// The run id of no run.
pub const MISSING: &str = "run_01JD00000000000000000000ZZ";

fn gated(id: &str) -> String {
    format!(
        r#"
id: {id}
name: {id}
start: s
nodes:
  s: {{ type: start }}
  gate:
    type: gate
    question: "{question}"
    options:
      - {{ id: ship, label: "{option}" }}
      - hold
  shipped: {{ type: end }}
  held: {{ type: end, outcome: failure }}
edges:
  - {{ from: s, to: gate }}
  - {{ from: gate, to: shipped, when: "choice == 'ship'" }}
  - {{ from: gate, to: held }}
"#,
        question = canary::QUESTION,
        option = canary::OPTION,
    )
}

fn agents() -> [Json; 3] {
    [
        json!({
            "id": "builder",
            "name": "Builder",
            "command": format!("/opt/{}/agent", canary::COMMAND),
            "hostId": HOST,
            "roles": ["build", "fix"],
            "env": { "API_TOKEN": canary::CONFIG },
        }),
        json!({ "id": "reviewer", "command": "reviewer-acp", "hostId": HOST }),
        json!({ "id": "spare", "command": "codex-acp", "hostId": HOST }),
    ]
}

/// Opens no session.
struct NoSessions;

#[async_trait(?Send)]
impl SessionFactory for NoSessions {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// What outlives a daemon: the next one over the same is that daemon after a restart.
#[derive(Clone)]
pub struct Kept {
    pub clock: Rc<FakeClock>,
    pub stores: Stores,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
}

impl Default for Kept {
    fn default() -> Self {
        let clock = Rc::new(FakeClock::new());
        Kept {
            stores: memory_stores(Some(clock.clone())),
            clock,
            credentials: Rc::new(CredentialStore::in_memory().unwrap()),
            ownership: OwnershipStore::in_memory(),
        }
    }
}

/// How a daemon is started: unless said otherwise, one that writes, knows its identity and signs callers in
/// by credential.
pub struct Boot {
    pub kept: Kept,
    pub by_token: bool,
    pub identity: bool,
    pub read_only: bool,
    /// `agents.list` is answered, and `hello` has the session slots.
    pub agents: bool,
    /// The dashboard's page and browser sessions are on the main listener.
    pub browser: bool,
    pub collector: Collector,
}

/// What reads the daemon's machine.
pub enum Collector {
    Absent,
    Working,
    /// Its error's text is a canary.
    Failing,
}

impl Default for Boot {
    fn default() -> Self {
        Boot {
            kept: Kept::default(),
            by_token: true,
            identity: true,
            read_only: false,
            agents: true,
            browser: false,
            collector: Collector::Working,
        }
    }
}

/// A daemon, and what it runs on.
pub struct Live {
    pub daemon: Rc<DaemonHandle>,
    pub kept: Kept,
    pub orchestrator: Rc<Orchestrator>,
    pub identity: HelloResultIdentity,
    pub audit: Rc<MemoryAuditSink>,
    pub readings: Option<Rc<HostReadings>>,
    _dir: TempWorkspace,
}

pub async fn live() -> Live {
    Live::start(Boot::default()).await
}

impl Live {
    pub async fn start(boot: Boot) -> Live {
        let clock: Rc<dyn Clock> = boot.kept.clock.clone();
        let registry = AgentRegistry::new(clock.clone());
        for agent in &agents() {
            registry.add_agent(AgentSpec::parse(agent).unwrap()).unwrap();
        }
        let mut workflows = WorkflowRegistry::default();
        for id in ["gated", "other", "secret"] {
            workflows.register(parse_workflow(&gated(id), "test.yaml").unwrap());
        }
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            human_input: Some(Rc::new(PausingHumanInput)),
            clock: Some(clock),
            lease: RunLeaseOptions {
                ttl_ms: Some(120_000),
                ..RunLeaseOptions::default()
            },
            ..OrchestratorOptions::new(
                boot.kept.stores.clone(),
                Rc::new(registry),
                Rc::new(workflows),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoSessions),
            )
        });
        let dir = TempWorkspace::with_config(&format!("# {}\nversion: 1\n", canary::CONFIG));
        let identity = create_daemon_identity(WORKSPACE);
        let audit = Rc::<MemoryAuditSink>::default();
        let engine = EngineSource::new(orchestrator.clone());
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            revalidate_ms: Some(20),
            ..TokenAuthOptions::new(
                boot.kept.credentials.clone(),
                boot.kept.ownership.clone(),
                engine.clone(),
            )
        });
        let sources = MethodSources {
            identity: boot.identity.then(|| identity.clone()),
            source: Some(engine),
            ..sources(&boot, &orchestrator, &dir)
        };
        let readings = match boot.collector {
            Collector::Absent => None,
            Collector::Working => Some(HostReadings::of(&identity)),
            Collector::Failing => Some(HostReadings::failing(format!("EACCES: {}", canary::COLLECTOR))),
        };
        let options = DaemonOptions {
            host_resources: readings.clone().map(|readings| readings as _),
            dashboard: boot.browser.then(|| dashboard_on(&[DashboardListener::Main])),
            ..DaemonOptions::new(sources, if boot.by_token { auth } else { loopback() })
        };
        Live {
            daemon: Rc::new(start_daemon(options).await.unwrap()),
            kept: boot.kept,
            orchestrator,
            identity,
            audit,
            readings,
            _dir: dir,
        }
    }

    pub async fn close(&self) {
        self.daemon.close().await.unwrap();
    }

    pub async fn rpc(&self, token: &str, method: &str, params: Json) -> Answered {
        rpc(&self.daemon, Some(token), method, params).await
    }

    /// The code a call is refused with.
    pub async fn refused(&self, token: &str, method: &str, params: Json) -> String {
        let answer = self.rpc(token, method, params).await.json();
        assert_eq!(answer["ok"], json!(false), "{method}: {answer}");
        text(&answer["error"]["code"]).to_owned()
    }

    /// The result of a call that must be answered.
    pub async fn result(&self, token: &str, method: &str, params: Json) -> Json {
        let mut answer = self.rpc(token, method, params).await.json();
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        answer["result"].take()
    }

    pub async fn hello(&self, token: &str) -> Json {
        let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        self.result(token, "hello", params).await
    }

    /// What `operator.discover` tells `token` it may call: the list a client before 2.37 parses, and the
    /// whole one.
    pub async fn discovered(&self, token: &str) -> [Json; 2] {
        let discovery = self.result(token, "operator.discover", json!({})).await;
        let lists = ["operations", "allOperations"].map(|name| discovery[name].clone());
        assert!(lists.iter().all(Json::is_array), "{discovery}");
        lists
    }

    /// `dashboard.<kind>`, held to its contract: a full packet, or the word that nothing changed.
    pub async fn packet(&self, token: &str, kind: &str, params: Json) -> Json {
        let packet = self.result(token, &format!("dashboard.{kind}"), params).await;
        fits(kind, &packet);
        packet
    }

    /// The data of a packet that must be a full one.
    pub async fn data(&self, token: &str, kind: &str, params: Json) -> Json {
        let mut packet = self.packet(token, kind, params).await;
        assert!(!unchanged(&packet), "dashboard.{kind} answered unchanged");
        packet["data"].take()
    }

    /// Whether `dashboard.<kind>` says that nothing changed since `revision`.
    pub async fn stands(&self, token: &str, kind: &str, mut params: Json, revision: &Json) -> bool {
        params["since"] = revision.clone();
        unchanged(&self.packet(token, kind, params).await)
    }

    /// Every page of `dashboard.runs` or `dashboard.attention`, read `limit` rows at a time through the
    /// cursors.
    pub async fn pages(&self, token: &str, kind: &str, mut params: Json, limit: usize) -> Vec<Json> {
        params["limit"] = limit.into();
        let mut pages = Vec::new();
        loop {
            let mut data = self.data(token, kind, params.clone()).await;
            let page = ok(&data[kind]);
            assert_eq!(page["restartRequired"], false);
            assert!(rows(page).len() <= limit);
            assert_eq!(page["truncated"], !page["nextCursor"].is_null());
            params["cursor"] = page["nextCursor"].clone();
            pages.push(data[kind]["value"].take());
            if params["cursor"].is_null() {
                return pages;
            }
        }
    }

    /// Every row of those pages.
    pub async fn every(&self, token: &str, kind: &str, params: Json, limit: usize) -> Vec<Json> {
        let pages = self.pages(token, kind, params, limit).await;
        pages.iter().flat_map(rows).cloned().collect()
    }

    /// The ids of the runs `runs.list` answers `token`, in its order.
    pub async fn listed(&self, token: &str, mut params: Json) -> Vec<Json> {
        params["limit"] = 500.into();
        let listed = self.result(token, "runs.list", params).await;
        column(listed["runs"].as_array().unwrap(), "id")
    }

    pub async fn issue_with(&self, principal: &str, options: IssueOptions) -> String {
        let options = IssueOptions {
            principal: principal.to_owned(),
            ..options
        };
        self.kept.credentials.issue(options).await.unwrap().token
    }

    pub async fn issue(&self, principal: &str, preset: PresetName) -> String {
        let options = IssueOptions {
            preset: Some(preset),
            ..IssueOptions::default()
        };
        self.issue_with(principal, options).await
    }

    /// A credential of exactly these permissions, over `runs` of every workflow.
    pub async fn grant(&self, principal: &str, permissions: &[Permission], runs: RunScope) -> String {
        let options = IssueOptions {
            permissions: Some(permissions.to_vec()),
            scope: Some(ResourceScope {
                workflows: Grant::All,
                runs,
                plans: None,
            }),
            ..IssueOptions::default()
        };
        self.issue_with(principal, options).await
    }

    /// A run `token` starts, parked at its gate.
    pub async fn launch(&self, token: &str, workflow_id: &str) -> String {
        let params = json!({ "workflowId": workflow_id, "vars": { "note": canary::VARIABLE } });
        let started = self.result(token, "runs.start", params).await;
        text(&started["runId"]).to_owned()
    }

    /// A run nobody owns, as a command line leaves one.
    pub async fn left(&self, workflow_id: &str) -> String {
        self.started(workflow_id, None).await
    }

    async fn started(&self, workflow_id: &str, origin: Option<Json>) -> String {
        let options = StartRunOptions {
            workflow_id: Some(workflow_id.to_owned()),
            origin: origin.map(|origin| from_value(origin).unwrap()),
            ..StartRunOptions::default()
        };
        let run_id = self.orchestrator.start_run(options, None).await.unwrap();
        self.orchestrator.run(&run_id).await.unwrap();
        run_id
    }

    /// The open gate of a run.
    pub async fn gate(&self, run_id: &str) -> HumanInputRequest {
        let mut open = self.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        open.swap_remove(0)
    }

    pub async fn answer(&self, token: &str, run_id: &str, option: &str) {
        let params = json!({ "requestId": self.gate(run_id).await.id, "runId": run_id, "optionId": option });
        self.result(token, "inputs.answer", params).await;
    }

    pub async fn append(&self, event_type: &str, run_id: &str, payload: Json) -> i64 {
        let input = json!({ "type": event_type, "runId": run_id, "payload": payload });
        self.kept
            .stores
            .events
            .append(from_value(input).unwrap())
            .await
            .unwrap()
            .seq
    }

    pub fn health(&self) -> &AgentHealthTracker {
        &self.orchestrator.agents.health
    }

    /// How many authorization denials the daemon has audited.
    pub fn denials(&self) -> usize {
        let records = self.audit.records.borrow();
        let denied = records.iter().filter(|record| record.event == AuditEvent::AuthzDenied);
        denied.count()
    }
}

/// The models a daemon answers from.
fn sources(boot: &Boot, orchestrator: &Rc<Orchestrator>, dir: &TempWorkspace) -> MethodSources {
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let config = ConfigModel::new(ConfigModelOptions {
        config_dir: dir.path().to_string_lossy().into_owned(),
        generations: None,
        config_file: None,
        permissions_file: None,
        clock: None,
    });
    let control = || {
        Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: Some(config.clone()),
            clock: None,
        }))
    };
    let agents = || {
        Rc::new(AgentModel::new(AgentModelOptions {
            orchestrator: orchestrator.clone(),
            session_factory: {
                let orchestrator = orchestrator.clone();
                Rc::new(move || orchestrator.session_factory.get())
            },
            session_slots: orchestrator.session_slots.clone(),
            logger: None,
            reads: Some(reads.clone()),
            clock: None,
            pools: None,
            remote_cap: None,
        }))
    };
    let mut capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe];
    capabilities.extend((!boot.read_only).then_some(DaemonCapability::RunsControl));
    MethodSources {
        store_dir: Some(format!("/srv/{}/store", canary::CONFIG)),
        control: (!boot.read_only).then(control),
        agents: boot.agents.then(agents),
        reads: Some(reads.clone()),
        config: Some(config.clone()),
        ..MethodSources::new("0.0.0-dashboard", capabilities)
    }
}

/// Who reads the populated store, from the one who sees all of it to those who see their own runs.
pub const CALLERS: [&str; 6] = ["owner", "operator", "viewer", "client", "scoped", "owned"];

/// The daemon that delegated a run here, and the run it did it for.
pub fn origin() -> Json {
    json!({
        "workspaceId": "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
        "runId": "run_01JD0000000000000000000000",
        "stepRunId": "step_01JD0000000000000000000000",
    })
}

/// A store that every kind of caller sees differently.
pub struct Populated {
    pub live: Live,
    tokens: Vec<String>,
    /// The gate of the client's waiting run, with an agent at work on its step.
    pub working: HumanInputRequest,
    /// The run another daemon delegated here.
    pub delegated: String,
}

impl std::ops::Deref for Populated {
    type Target = Live;
    fn deref(&self) -> &Live {
        &self.live
    }
}

impl Populated {
    pub fn token(&self, name: &str) -> &str {
        &self.tokens[CALLERS.iter().position(|caller| *caller == name).unwrap()]
    }

    /// Each caller's name and token.
    pub fn callers(&self) -> impl Iterator<Item = (&'static str, &str)> {
        CALLERS.into_iter().zip(self.tokens.iter().map(String::as_str))
    }
}

/// Ten runs of four owners and of nobody, in four statuses, and agents in three health states.
pub async fn populated() -> Populated {
    let live = live().await;
    let own = [Permission::RunsRead, Permission::RunsStart, Permission::InputsAnswer];
    let one_workflow = IssueOptions {
        preset: Some(PresetName::Client),
        scope: Some(scope(Some(&["other"]))),
        ..IssueOptions::default()
    };
    let owner = live.issue("owner", PresetName::Owner).await;
    let operator = live.issue("operator", PresetName::Operator).await;
    let viewer = live.issue("viewer", PresetName::Viewer).await;
    let client = live.issue("client", PresetName::Client).await;
    let scoped = live.issue_with("scoped", one_workflow).await;
    let owned = live.grant("owned", &own, RunScope::Owned).await;

    // client: one waiting, one shipped, one held (a failure).
    let working = live.gate(&live.launch(&client, "gated").await).await;
    let shipped = live.launch(&client, "gated").await;
    live.answer(&client, &shipped, "ship").await;
    let held = live.launch(&client, "gated").await;
    live.answer(&client, &held, "hold").await;
    // owned: two waiting, one held. scoped: one waiting run of the one workflow it may launch.
    live.launch(&owned, "gated").await;
    live.launch(&owned, "other").await;
    let held = live.launch(&owned, "gated").await;
    live.answer(&owned, &held, "hold").await;
    live.launch(&scoped, "other").await;
    // operator: one cancelled.
    let cancelled = live.launch(&operator, "gated").await;
    let cancel = json!({ "runId": cancelled });
    live.result(&operator, "runs.cancel", cancel).await;
    // Nobody's, so only a caller that sees every run sees these.
    let delegated = live.started("other", Some(origin())).await;
    live.left("gated").await;

    let session = json!({
        "stepRunId": working.step_run_id,
        "sessionId": format!("session-{}", canary::OUTPUT),
        "agentId": "builder",
        "hostId": HOST,
        "cwd": format!("/srv/{}/work", canary::PATH),
    });
    live.append("agent.session.opened", &working.run_id, session).await;
    live.health().record_handshake("builder", 12);
    live.health().record_failure("reviewer", &spawn_failed());
    Populated {
        live,
        tokens: vec![owner, operator, viewer, client, scoped, owned],
        working,
        delegated,
    }
}

pub fn spawn_failed() -> OrreryError {
    OrreryError::plain(format!("spawn failed: {}", canary::ERROR))
}

/// `packet` passes its contract as it is: the contract adds and drops nothing.
#[track_caller]
pub fn fits(kind: &str, packet: &Json) {
    let expected = DashboardPacketKind::parse(kind).expect("a kind of packet");
    let written = parse(&stringify(packet)).unwrap();
    let parsed = parse_dashboard_packet(&written, Some(expected));
    assert_eq!(parsed.expect("a packet of the contract"), *packet);
}

pub fn unchanged(packet: &Json) -> bool {
    packet["data"] == json!({ "unchanged": true })
}

/// The value of a part that must be `ok`.
#[track_caller]
pub fn ok(part: &Json) -> &Json {
    assert_eq!(part["state"], "ok", "{part}");
    &part["value"]
}

/// The rows of a page.
pub fn rows(page: &Json) -> &Vec<Json> {
    page["items"].as_array().expect("items")
}

/// `field` of every row.
pub fn column(rows: &[Json], field: &str) -> Vec<Json> {
    rows.iter().map(|row| row[field].clone()).collect()
}

pub fn text(value: &Json) -> &str {
    value.as_str().expect("text")
}

pub fn forbidden() -> Json {
    json!({ "state": "forbidden" })
}
