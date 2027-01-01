//! Evals over the daemon (#2474, protocol 2.174 to 2.176): the `evals.*` methods and `evals.changed`
//! through the real transport and guard, over real runs of a scripted agent, with the execution
//! authority `orrery serve` gives a token daemon. Synthetic credentials only. From
//! packages/daemon/test/evals-methods-2474.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions,
};
use orrery_admission::launch::LaunchCheck;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::guard::{RequestMeta, bind_principal};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, RunScope, local_principal};
use orrery_auth::secret_use::{CredentialAuthority, secret_use_authority};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, MethodContext};
use orrery_base::{Clock, Json, LocalBoxFuture, OrreryError, Result, Work, json, system_clock};
use orrery_contracts::agents::registry::{AgentRegistry, AgentRegistryConfig};
use orrery_contracts::agents::{AgentSession, HostSpec, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::evals::access::{may_read_experiment, may_run_experiment};
use orrery_control::evals::{EvalsCaller, EvalsSource};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::evals::{EvalEventInput, EvalJudgeAnswer, EvalJudgeAsk, EvalJudgeReply, parse_eval_suite};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::template::{PromptTemplate, TemplateRegistry, parse_prompt_template};
use orrery_core::workflow::parse_workflow;
use orrery_engine::evals::experiment::{EvalEngine, EvalJudges, create_experiment, prepare_experiment};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::evals::ExperimentState;
use orrery_model::{
    EvalEvent, EvalTrialStatus, EvalUsage, MutationActor, OrreryConfig, OrreryEventType, PermissionDecision,
    PermissionPolicy, RunStatus, WorkflowDefinition,
};
use orrery_protocol::generated::evals::{
    EVALS_EXPERIMENTS_GET_RESULT_SCHEMA, EVALS_EXPERIMENTS_LIST_RESULT_SCHEMA, EVALS_PLAN_RESULT_SCHEMA,
    EVALS_READ_METHODS, EVALS_START_RESULT_SCHEMA, EVALS_SUITES_LIST_RESULT_SCHEMA, EVALS_TRIALS_LIST_RESULT_SCHEMA,
    EVALS_WRITE_METHODS,
};
use orrery_protocol::generated::subscriptions::EVALS_CHANGED_PARAMS_SCHEMA;
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION, ProtocolFault, ProtocolOnlyErrorCode};
use orrery_reads::ReadModel;
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{
    Orchestrator as OrchestratorSurface, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{
    ExperimentAppend, ExperimentJournal, JsonlExperimentJournal, Lease, LeaseRequest, LeaseStore, file_stores,
};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::{ScriptedAgent, ScriptedAgents, TempWorkspace, assert_includes};
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::Message;

use crate::harness::scope;
use crate::security_harness::issue;
use crate::support::{Client, loopback, request, rpc, rpc_as, run};

fn on() -> OnlyFeatures {
    only_features(&["evals"])
}

fn workflow(id: &str, more: &str) -> WorkflowDefinition {
    let text = format!(
        r#"
id: {id}
name: {id}
version: '1'
start: start
nodes:
  start: {{ type: start }}
  build:
    type: agent
    agent: {{ role: builder }}
    prompt: Write the note.
    completion: {{ maxAttempts: 1 }}
    produces: [{{ kind: note, path: ".orrery/note.md" }}{more}]
  done: {{ type: end }}
edges:
  - {{ from: start, to: build }}
  - {{ from: build, to: done }}
"#
    );
    parse_workflow(&text, id).unwrap()
}

fn template() -> PromptTemplate {
    let text = "---\nid: ask\nproduces: note\n---\nAnswer this: {{ vars.question }}";
    parse_prompt_template(text, None).unwrap()
}

fn prompt_suite(vars: &str) -> String {
    format!(
        "
id: prompt
target: {{ template: ask, agent: {{ role: builder }} }}
cases: [{{ id: a, vars: {vars} }}]
repeats: 1
workspace: shared
graders: [{{ id: good, type: text, artifact: note, contains: good }}]
"
    )
}

fn quick() -> Json {
    json!({ "kinds": { "note": [{ "body": "good note" }] } })
}

fn slow() -> Json {
    json!({ "kinds": { "note": [{ "body": "good note", "delayMs": 60_000 }] } })
}

fn suite_of(id: &str, target: &str, repeats: usize) -> String {
    format!(
        "
id: {id}
target: {{ workflow: {target} }}
cases: [{{ id: a }}]
variants: [{{ id: old }}, {{ id: new, overrides: {{ roles: {{ builder: second }} }} }}]
repeats: {repeats}
workspace: shared
graders:
  - {{ id: ended, type: outcome }}
  - {{ id: good, type: text, artifact: note, contains: good }}
"
    )
}

fn suite(id: &str) -> String {
    suite_of(id, "writes", 2)
}

const KIND: &str = "  - { id: kind, type: judge, agent: { role: critic }, rubric: Kind?, artifacts: [note] }\n";

// ------------------------------------------------------------------- a world

pub(crate) struct Acp;

#[async_trait(?Send)]
impl SessionFactory for Acp {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        open_acp_session(options).await
    }
}

struct Admission(Rc<Orchestrator>);

#[async_trait(?Send)]
impl GenerationAdmission for Admission {
    async fn validate_start_run(
        &self,
        options: StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<LaunchCheck> {
        let own: Rc<dyn OrchestratorSurface> = self.0.clone();
        Rc::downgrade(&own).validate_start_run(options, generation).await
    }
    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        self.0.start_run(options, Some(generation)).await
    }
}

type Before = Rc<dyn Fn(&EvalEventInput) -> Result<()>>;
type After = Rc<dyn Fn(&EvalEventInput) -> LocalBoxFuture<'static, ()>>;

/// The store's journal, where a test may come in between.
struct Journal {
    inner: JsonlExperimentJournal,
    before: RefCell<Option<Before>>,
    after: RefCell<Option<After>>,
}

#[async_trait(?Send)]
impl ExperimentJournal for Journal {
    async fn append(&self, experiment_id: &str, input: EvalEventInput) -> Result<ExperimentAppend> {
        let before = self.before.borrow().clone();
        if let Some(before) = before {
            before(&input)?;
        }
        let appended = self.inner.append(experiment_id, input.clone()).await?;
        let after = self.after.borrow().clone();
        if let Some(after) = after {
            after(&input).await;
        }
        Ok(appended)
    }
    async fn read(&self, experiment_id: &str) -> Result<Vec<EvalEvent>> {
        self.inner.read(experiment_id).await
    }
    async fn state(&self, experiment_id: &str) -> Result<Option<ExperimentState>> {
        self.inner.state(experiment_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
}

impl Journal {
    /// Ends `credential_id` right after such an event is recorded.
    fn revoke_after(&self, w: &World, credential_id: &str, such: fn(&EvalEventInput) -> bool) {
        let (credentials, id) = (w.credentials.clone(), credential_id.to_owned());
        *self.after.borrow_mut() = Some(Rc::new(move |event| {
            let (credentials, id, now) = (credentials.clone(), id.clone(), such(event));
            Box::pin(async move {
                if now {
                    credentials.revoke(&id).await.unwrap();
                }
            })
        }));
    }
}

struct Options {
    playbook: Json,
    read_only: bool,
    no_auth: bool,
    judge: Option<EvalJudges>,
    pick_up: bool,
    /// More of the judge's environment, which nothing in a plan shows.
    critic_env: Json,
    /// The first agent is given this configured secret.
    secret: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            playbook: quick(),
            read_only: false,
            no_auth: false,
            judge: None,
            pick_up: true,
            critic_env: json!({}),
            secret: false,
        }
    }
}

/// A closed daemon in this process is not a process that is gone: a run it was just handing over can still take
/// its lease, and then keeps it. After [`Leases::end`] it is one: it takes no lease any more, and those it has are
/// freed, as the lapsed ones of a dead process are. For a store that no other daemon uses yet.
struct Leases {
    inner: Rc<dyn LeaseStore>,
    over: Cell<bool>,
    /// Held by each call that is taking one.
    taking: Rc<()>,
}

impl Leases {
    async fn end(&self) {
        self.over.set(true);
        until(async || (Rc::strong_count(&self.taking) == 1).then_some(())).await;
        for lease in self.inner.list().await.unwrap() {
            self.inner.force_release(&lease.resource).await.unwrap();
        }
    }
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.inner.clock()
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.inner.with_ownership(lease, write).await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        if self.over.get() {
            return Err(OrreryError::plain("the process is gone"));
        }
        let _taking = self.taking.clone();
        self.inner.acquire(request).await
    }

    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.inner.renew(lease).await
    }

    async fn release(&self, lease: &Lease) -> Result<()> {
        self.inner.release(lease).await
    }

    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.get(resource).await
    }

    async fn list(&self) -> Result<Vec<Lease>> {
        self.inner.list().await
    }

    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.force_release(resource).await
    }
}

struct World {
    leases: Rc<Leases>,
    dir: Rc<TempWorkspace>,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    audit: Rc<MemoryAuditSink>,
    journal: Rc<Journal>,
    orchestrator: Rc<Orchestrator>,
    generations: Rc<ConfigurationGenerations>,
    runtime: Option<Rc<DaemonExecutionRuntime>>,
    daemon: DaemonHandle,
}

const SECRET: &str = "synthetic-evals-secret";

async fn setup() -> World {
    setup_with(Options::default()).await
}

async fn setup_with(options: Options) -> World {
    let dir = TempWorkspace::new();
    std::fs::create_dir(dir.join("repo")).unwrap();
    std::fs::create_dir(dir.join("evals")).unwrap();
    std::fs::write(dir.join("token"), SECRET).unwrap();
    open(Rc::new(dir), Rc::new(CredentialStore::in_memory().unwrap()), options).await
}

/// What the daemon launches with, over these assets.
pub(crate) async fn generations_of(
    orchestrator: &Rc<Orchestrator>,
    config: &OrreryConfig,
    assets: GenerationAssets,
) -> Rc<ConfigurationGenerations> {
    let options = GenerationOptions {
        store: Rc::new(orchestrator.stores().execution.clone()),
        workflows: orchestrator.stores().workflows.clone(),
        load_assets: Rc::new(|_| unreachable!("the assets were given")),
        admission: Rc::new(Admission(orchestrator.clone())),
        validate_custom_node: None,
        node_types: None,
        restore_plugin_executors: None,
    };
    let generations = ConfigurationGenerations::boot(options, config, "test", Some(assets));
    Rc::new(generations.await.unwrap())
}

async fn open(dir: Rc<TempWorkspace>, credentials: Rc<CredentialStore>, options: Options) -> World {
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    // An agent's place in its playbook is its own daemon's.
    let boot = random_uuid();
    let agent = |id: &str, playbook: Json| {
        let agent = ScriptedAgent {
            id: Some(id.to_owned()),
            state_file: Some(dir.join(&format!("{id}-{boot}.json"))),
            prompt_log: Some(dir.join(&format!("{id}.log"))),
            permissions: PermissionPolicy {
                default: Some(PermissionDecision::Allow),
                ..Default::default()
            },
            ..ScriptedAgent::new(playbook)
        };
        let mut spec = to_value(&agent.spec());
        if spec.get("env").is_none() {
            spec["env"] = json!({});
        }
        spec
    };
    let mut first = agent("first", options.playbook);
    let mut critic = agent("critic", quick());
    let mut config = json!({});
    if options.secret {
        config["secrets"] = json!({ "token": { "host": "local", "provider": "file", "path": path("token") } });
        first["env"]["TOKEN"] = json!({ "secret": "token" });
    }
    for (name, value) in options.critic_env.as_object().unwrap() {
        critic["env"][name] = value.clone();
    }
    critic["defaultModel"] = json!("strict-1");
    config["hosts"] = json!([{ "id": "local", "type": "local" }]);
    let poor = agent("second", json!({ "kinds": { "note": [{ "body": "poor note" }] } }));
    config["agents"] = json!([first, poor, critic]);
    config["roles"] = json!({ "builder": "first", "critic": "critic" });
    let config = parse_orrery_config(&config).unwrap();
    let registry = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let agents = AgentRegistry::from_config(registry, system_clock(), None, |spec| match spec {
        HostSpec::Local(local) => ScriptedAgents::on(LocalHost::new(local)),
        HostSpec::Ssh(_) => unreachable!("only this computer"),
    });
    let agents = Rc::new(agents.unwrap());
    let diary = r#", { kind: diary, path: ".orrery/diary.md" }"#;
    let definitions = vec![workflow("writes", ""), workflow("other", ""), workflow("pair", diary)];
    let mut workflows = WorkflowRegistry::default();
    for definition in definitions.clone() {
        workflows.register(definition);
    }
    let mut templates = TemplateRegistry::default();
    templates.register(template());
    let mut stores = file_stores(&path("store"), None, None).unwrap();
    let leases = Rc::new(Leases {
        inner: stores.leases.clone(),
        over: Cell::new(false),
        taking: Rc::new(()),
    });
    stores.leases = leases.clone();
    let mut engine = OrchestratorOptions::new(
        stores,
        agents.clone(),
        Rc::new(workflows),
        Rc::new(templates),
        Rc::new(Acp),
    );
    engine.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(path("repo"))));
    let orchestrator = Orchestrator::new(engine);
    let assets = GenerationAssets {
        workflows: definitions,
        templates: vec![template()],
        // The scripted agents play on this host. Another process has the same ones.
        agents: Some(agents),
        runtime_fingerprint: Some("scripted agents".to_owned()),
        ..Default::default()
    };
    let generations = generations_of(&orchestrator, &config, assets).await;
    orchestrator.generations.set(Some(generations.clone()));

    let ownership = OwnershipStore::open(dir.join("ownership.json")).unwrap();
    let audit = Rc::<MemoryAuditSink>::default();
    let source = EngineSource::new(orchestrator.clone());
    let runtime = (!options.no_auth).then(|| {
        let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
            instance_id: "boot".to_owned(),
            workspace_id: None,
            orchestrator: orchestrator.clone(),
            credentials: credentials.clone(),
            ownership: ownership.clone(),
            revalidate_ms: None,
        });
        let runtime = Rc::new(runtime.unwrap());
        let owner = CredentialAuthority::new(source.clone(), ownership.clone(), credentials.clone());
        let secrets = secret_use_authority(owner, Some(audit.clone()));
        orchestrator.secret_use.set(Some(secrets));
        orchestrator.live_input.set(Some(runtime.clone()));
        orchestrator
            .runtime_activity
            .set(Some(Rc::new(runtime.activity().clone())));
        runtime
    });
    let journal = Rc::new(Journal {
        inner: JsonlExperimentJournal::new(&path("store"), Default::default()),
        before: RefCell::default(),
        after: RefCell::default(),
    });
    let evals = EvalsSource {
        orchestrator: orchestrator.clone(),
        generations: generations.clone(),
        journal: journal.clone(),
        config_dir: dir.path().to_str().unwrap().to_owned(),
        pick_up: options.pick_up,
        judge: options.judge.unwrap_or_else(|| Rc::new(|_| nobody())),
        patterns: None,
        tick_ms: Some(50),
    };
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsRead]);
    sources.source = Some(source.clone());
    sources.control = (!options.read_only).then(|| {
        Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        }))
    });
    sources.reads = Some(reads);
    let auth = if options.no_auth {
        loopback()
    } else {
        DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), ownership.clone(), source)
        })
    };
    let mut daemon = DaemonOptions::new(sources, auth);
    daemon.evals = Some(evals);
    let daemon = start_daemon(daemon).await.unwrap();
    World {
        leases,
        dir,
        credentials,
        ownership,
        audit,
        journal,
        orchestrator,
        generations,
        runtime,
        daemon,
    }
}

fn nobody() -> EvalJudgeAsk {
    Rc::new(|_, _, _| panic!("nobody is judged here"))
}

fn error(answer: &Json) -> &Json {
    assert_eq!(answer["ok"], json!(false), "{answer}");
    &answer["error"]
}

#[track_caller]
fn refused(answer: &Json, code: &str) {
    assert_eq!(error(answer)["code"], json!(code), "{answer}");
}

impl World {
    /// The same store, as the next daemon opens it.
    async fn next(&self, options: Options) -> World {
        open(self.dir.clone(), self.credentials.clone(), options).await
    }

    /// As `orrery serve` ends.
    async fn close(&self) {
        self.daemon.stop_evals().await;
        if let Some(runtime) = &self.runtime {
            runtime.close();
        }
        self.daemon.close().await.unwrap();
    }

    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        let asked = request(1, method, params);
        if token.is_empty() {
            return rpc(&self.daemon, &asked).await;
        }
        rpc_as(&self.daemon, token, &asked).await
    }

    /// An answer as the schema the wire promises parses it.
    async fn read(&self, token: &str, method: &str, params: Json) -> Json {
        let answer = self.call(token, method, params).await;
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        let schema = match method {
            "evals.suites.list" => &EVALS_SUITES_LIST_RESULT_SCHEMA,
            "evals.experiments.list" => &EVALS_EXPERIMENTS_LIST_RESULT_SCHEMA,
            "evals.experiments.get" => &EVALS_EXPERIMENTS_GET_RESULT_SCHEMA,
            "evals.trials.list" => &EVALS_TRIALS_LIST_RESULT_SCHEMA,
            "evals.plan" => &EVALS_PLAN_RESULT_SCHEMA,
            _ => &EVALS_START_RESULT_SCHEMA,
        };
        schema.parse(&answer["result"]).unwrap()
    }

    async fn plan(&self, token: &str, suite_id: &str) -> Json {
        self.read(token, "evals.plan", json!({ "suiteId": suite_id })).await
    }

    /// What a person who looked at the plan sends back.
    async fn shown(&self, token: &str, suite_id: &str) -> Json {
        let plan = self.plan(token, suite_id).await;
        json!({
            "experimentId": plan["experimentId"],
            "suiteId": suite_id,
            "suiteRevision": plan["suiteRevision"],
            "trials": plan["trials"],
            "planRevision": plan["planRevision"],
        })
    }

    /// The id of the experiment.
    async fn start(&self, token: &str, suite_id: &str) -> String {
        let shown = self.shown(token, suite_id).await;
        let started = self.read(token, "evals.start", shown).await;
        started["experiment"]["experimentId"].as_str().unwrap().to_owned()
    }

    async fn get(&self, token: &str, experiment_id: &str) -> Json {
        self.read(token, "evals.experiments.get", json!({ "experimentId": experiment_id }))
            .await
    }

    async fn ended(&self, token: &str, experiment_id: &str) -> Json {
        until(async || {
            let got = self.get(token, experiment_id).await;
            (got["experiment"]["state"] != json!("running")).then_some(got)
        })
        .await
    }

    async fn held(&self, token: &str, experiment_id: &str) -> Json {
        until(async || {
            let got = self.get(token, experiment_id).await["experiment"].clone();
            got.get("held").is_some().then_some(got)
        })
        .await
    }

    /// The run of the first trial that has one, once its agent is at work.
    async fn working(&self, experiment_id: &str) -> String {
        until(async || {
            let state = self.journal.state(experiment_id).await.unwrap()?;
            let run_id = state.trials.iter().find_map(|trial| trial.run_id.clone())?;
            (self.turns(&run_id).await > 0).then_some(run_id)
        })
        .await
    }

    async fn turns(&self, run_id: &str) -> usize {
        let events = &self.orchestrator.stores().events;
        let turns = events.read_types(run_id, &[OrreryEventType::AgentTurnStarted]).await;
        turns.unwrap().len()
    }

    async fn state(&self, experiment_id: &str) -> ExperimentState {
        self.journal.state(experiment_id).await.unwrap().unwrap()
    }

    async fn runs(&self) -> Vec<String> {
        self.orchestrator.list_runs().await.unwrap()
    }

    async fn nothing_was_started(&self) {
        assert_eq!(self.journal.list().await.unwrap(), Vec::<String>::new());
        assert_eq!(self.runs().await, Vec::<String>::new());
    }

    async fn issue(&self, principal: &str, preset: PresetName) -> Issued {
        issue(&self.credentials, principal, preset).await
    }

    async fn owner(&self) -> Issued {
        self.issue("laptop", PresetName::Owner).await
    }

    /// A person who may do this much, with the workflow `other` alone.
    async fn narrow(&self, principal: &str, permissions: &[Permission]) -> Issued {
        self.narrow_to(&["other"], principal, permissions).await
    }

    async fn narrow_to(&self, workflows: &[&str], principal: &str, permissions: &[Permission]) -> Issued {
        let mut scope = scope(Some(workflows));
        scope.runs = RunScope::All;
        let options = IssueOptions {
            principal: principal.to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(scope),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    fn write(&self, name: &str, text: &str) {
        self.dir.write(&format!("evals/{name}"), text);
    }

    /// What the socket of this credential has heard of experiments.
    async fn listen(&self, token: &str) -> Client {
        let mut client = Client::open_as(&self.daemon, token).await;
        client
            .send(Message::text(stringify(&request(1, "subscribe", json!({})))))
            .await;
        assert_eq!(client.response().await["ok"], json!(true));
        client
    }
}

/// Changes in experiments that came so far.
fn heard(client: &Client) -> Vec<&Json> {
    let changes = client
        .notifications
        .iter()
        .filter(|told| told["method"] == json!("evals.changed"));
    changes.map(|told| &told["params"]).collect()
}

async fn until<T>(look: impl AsyncFn() -> Option<T>) -> T {
    let since = Instant::now();
    loop {
        if let Some(found) = look().await {
            return found;
        }
        assert!(since.elapsed() < Duration::from_secs(30), "not yet");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The `field` of each row.
fn each(rows: &Json, field: &str) -> Json {
    rows.as_array().unwrap().iter().map(|row| row[field].clone()).collect()
}

fn experiment(id: &str) -> Json {
    json!({ "experimentId": id })
}

// ------------------------------------------------------------------ the flag

mod the_evals_flag {
    use pretty_assertions::assert_eq;

    use super::*;

    async fn methods(w: &World, token: &str) -> Vec<String> {
        let hello = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        let answer = w.call(token, "hello", hello).await;
        let methods = answer["result"]["methods"].as_array().unwrap().iter();
        methods.map(|method| method.as_str().unwrap().to_owned()).collect()
    }

    async fn of_evals(w: &World, token: &str) -> Vec<String> {
        let mut methods = methods(w, token).await;
        methods.retain(|method| method.starts_with("evals."));
        methods
    }

    #[test]
    fn lists_no_method_and_answers_none_while_it_is_off() {
        let _off = only_features(&[]);
        run(async {
            let w = setup().await;
            let Issued { token, .. } = w.owner().await;
            assert_eq!(of_evals(&w, &token).await, Vec::<String>::new());
            refused(&w.call(&token, "evals.suites.list", json!({})).await, "PROTOCOL_METHOD");
            w.close().await;
        });
    }

    #[test]
    fn lists_the_reads_alone_on_a_daemon_that_may_not_write() {
        let _on = on();
        run(async {
            let w = setup_with(Options {
                read_only: true,
                ..Options::default()
            })
            .await;
            let Issued { token, .. } = w.owner().await;
            assert_eq!(of_evals(&w, &token).await, EVALS_READ_METHODS);
            w.close().await;
        });
    }

    #[test]
    fn lists_everything_when_it_is_on() {
        let _on = on();
        run(async {
            let w = setup().await;
            let Issued { token, .. } = w.owner().await;
            let listed = of_evals(&w, &token).await;
            assert_eq!(listed, [EVALS_READ_METHODS, EVALS_WRITE_METHODS].concat());
            w.close().await;
        });
    }
}

#[test]
fn evals_suites_list_shows_each_suite_with_what_is_wrong_with_it_a_page_at_a_time() {
    let _on = on();
    run(async {
        let w = setup().await;
        let Issued { token, .. } = w.owner().await;
        w.write("one.yaml", &suite("one"));
        w.write("two.yaml", &suite_of("two", "nowhere", 2));
        w.write("three.yaml", "id: [");
        let first = w.read(&token, "evals.suites.list", json!({ "limit": 2 })).await;
        assert_eq!(each(&first["suites"], "file"), json!(["one.yaml", "three.yaml"]));
        let shown = json!({
            "id": "one", "trials": 4, "repeats": 2, "cases": 1, "variants": ["old", "new"], "workspace": "shared",
        });
        assert_includes(&first["suites"][0], json!({ "suite": shown, "problems": [] }));
        assert_eq!(first["suites"][1].get("suite"), None);
        let problem = |row: &Json| row["problems"][0]["message"].as_str().unwrap().to_owned();
        assert!(problem(&first["suites"][1]).contains("cannot be read"), "{first}");
        let second = json!({ "cursor": first["nextCursor"] });
        let second = w.read(&token, "evals.suites.list", second).await;
        assert_eq!(second["suites"].as_array().unwrap().len(), 1);
        assert!(problem(&second["suites"][0]).contains("nowhere"), "{second}");
        assert_eq!(second.get("nextCursor"), None);
        w.close().await;
    });
}

// ------------------------------------------------------------------ starting

mod evals_start {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn runs_what_was_shown_to_its_end_with_the_connection_gone_and_reports_it() {
        let _on = on();
        run(async {
            let w = setup().await;
            let Issued { token, .. } = w.owner().await;
            w.write("one.yaml", &suite("one"));
            let plan = w.plan(&token, "one").await;
            assert_includes(
                &plan,
                json!({ "trials": 4, "repeats": 2, "cases": 1, "canCompare": false, "judges": [], "warnings": [] }),
            );
            let writes = json!({ "id": "writes", "version": "1" });
            assert_includes(&plan["variants"][0], json!({ "variantId": "old", "workflow": writes }));

            // Over a socket that closes as soon as the start is answered.
            let mut socket = w.listen(&token).await;
            let experiment_id = plan["experimentId"].as_str().unwrap().to_owned();
            let params = json!({
                "experimentId": experiment_id,
                "suiteId": plan["suiteId"],
                "suiteRevision": plan["suiteRevision"],
                "trials": plan["trials"],
                "planRevision": plan["planRevision"],
            });
            socket
                .send(Message::text(stringify(&request(2, "evals.start", params))))
                .await;
            assert_eq!(socket.response().await["ok"], json!(true));
            drop(socket);

            let got = w.ended(&token, &experiment_id).await;
            assert_includes(
                &got["experiment"],
                json!({
                    "state": "completed",
                    "startedBy": "laptop",
                    "suiteId": "one",
                    "counts": { "planned": 4, "passed": 2, "failed": 2, "unfinished": 0 },
                }),
            );
            assert_eq!(got["experiment"].get("held"), None);
            let variants = json!([{ "passRate": 1 }, { "passRate": 0 }]);
            assert_includes(&got["report"], json!({ "complete": true, "variants": variants }));
            let compared = got["report"]["comparisons"][0]["text"].as_str().unwrap();
            assert!(compared.contains("Not clear"), "{compared}");

            let page = async |more: Json| {
                let mut params = experiment(&experiment_id);
                params
                    .as_object_mut()
                    .unwrap()
                    .extend(more.as_object().unwrap().clone());
                w.read(&token, "evals.trials.list", params).await
            };
            let first = page(json!({ "limit": 3 })).await;
            assert_eq!(
                each(&first["trials"], "trialId"),
                json!(["a.old.1", "a.new.1", "a.new.2"])
            );
            assert_eq!(first["total"], json!(4));
            let last = page(json!({ "cursor": first["nextCursor"] })).await;
            assert_eq!(each(&last["trials"], "trialId"), json!(["a.old.2"]));
            let failing = page(json!({ "verdict": "fail" })).await;
            assert_eq!(each(&failing["trials"], "variantId"), json!(["new", "new"]));
            let grades = &failing["trials"][0]["grades"];
            assert_includes(
                grades,
                json!([
                    { "graderId": "ended", "verdict": "pass", "required": true },
                    { "graderId": "good", "verdict": "fail" },
                ]),
            );
            assert!(grades[0]["reason"].is_string());
            // Its trials are the starter's own runs.
            let run_id = failing["trials"][0]["runId"].as_str().unwrap();
            assert_eq!(w.ownership.owner(run_id).unwrap().as_deref(), Some("laptop"));
            let target = json!({ "experimentId": experiment_id, "suiteId": "one" });
            let records = to_value(&*w.audit.records.borrow());
            let of_start = |record: &&Json| record["operation"] == json!("evals.start") && record["target"] == target;
            assert_eq!(
                records.as_array().unwrap().iter().filter(of_start).count(),
                1,
                "{records}"
            );
            w.close().await;
        });
    }

    #[test]
    fn starts_nothing_once_the_suite_the_count_or_a_judge_has_changed() {
        let _on = on();
        run(async {
            let w = setup().await;
            let Issued { token, .. } = w.owner().await;
            let judged = format!("{}{KIND}", suite("one"));
            w.write("one.yaml", &judged);
            let judge = json!({ "graderId": "kind", "agentId": "critic", "model": "strict-1", "artifacts": ["note"] });
            assert_eq!(w.plan(&token, "one").await["judges"], json!([judge]));
            let params = w.shown(&token, "one").await;
            let refusal = async |name: &str, value: Json| {
                let mut params = params.clone();
                params[name] = value;
                error(&w.call(&token, "evals.start", params).await).clone()
            };
            let trials = json!({ "changed": ["trials"], "trials": 4 });
            assert_includes(
                &refusal("trials", json!(5)).await,
                json!({ "code": "REVISION_STALE", "details": trials }),
            );
            // The person saw another judge than the configuration now gives.
            let another = json!(format!("sha256:{}", "0".repeat(64)));
            assert_includes(
                &refusal("planRevision", another).await,
                json!({ "code": "REVISION_STALE", "details": { "changed": ["planRevision"] } }),
            );
            w.write("one.yaml", &judged.replace("Kind?", "Very kind?"));
            assert_includes(
                &refusal("suiteId", json!("one")).await,
                json!({ "code": "REVISION_STALE", "details": { "changed": ["suiteRevision", "planRevision"] } }),
            );
            w.nothing_was_started().await;
            w.close().await;
        });
    }

    #[test]
    fn starts_nothing_once_a_judge_s_agent_runs_another_way_under_the_same_name_and_model() {
        let _on = on();
        run(async {
            let w = setup().await;
            let Issued { token, .. } = w.owner().await;
            w.write("one.yaml", &format!("{}{KIND}", suite("one")));
            let before = w.plan(&token, "one").await;
            let params = w.shown(&token, "one").await;
            w.close().await;
            // An agent's own settings change only with a restart of the daemon.
            let next = Options {
                critic_env: json!({ "ACCOUNT": "another" }),
                ..Options::default()
            };
            let next = w.next(next).await;
            assert_eq!(next.plan(&token, "one").await["judges"], before["judges"]);
            assert_includes(
                error(&next.call(&token, "evals.start", params).await),
                json!({ "code": "REVISION_STALE", "details": { "changed": ["planRevision"] } }),
            );
            next.nothing_was_started().await;
            next.close().await;
        });
    }

    #[test]
    fn answers_a_repeated_start_with_the_experiment_it_made() {
        let _on = on();
        run(async {
            let w = setup().await;
            let Issued { token, .. } = w.owner().await;
            w.write("one.yaml", &suite("one"));
            let params = w.shown(&token, "one").await;
            let experiment_id = params["experimentId"].as_str().unwrap();
            let again = || w.call(&token, "evals.start", params.clone());
            for answer in <[Json; 3]>::from(tokio::join!(again(), again(), again())) {
                assert_eq!(answer["ok"], json!(true), "{answer}");
            }
            w.ended(&token, experiment_id).await;
            // Even when the file has moved on, since the start is over.
            w.write("one.yaml", &suite_of("one", "writes", 3));
            assert_eq!(again().await["ok"], json!(true));
            assert_eq!(w.journal.list().await.unwrap(), [experiment_id]);
            assert_eq!(w.runs().await.len(), 4);
            let other = w.issue("desk", PresetName::Owner).await;
            let answer = w.call(&other.token, "evals.start", params.clone()).await;
            assert_eq!(error(&answer)["details"]["reason"], json!("exists"));
            w.close().await;
        });
    }

    #[test]
    fn is_a_person_s_a_bot_a_viewer_a_coordinator_and_a_hook_start_stop_and_grade_nothing() {
        let _on = on();
        run(async {
            let w = setup().await;
            let owner = w.owner().await;
            w.write("one.yaml", &suite("one"));
            let params = w.shown(&owner.token, "one").await;
            let its = json!({ "experimentId": params["experimentId"] });
            // A trigger's credential and another daemon's are this shape too: they see their own runs only.
            let bot = w.issue("bot", PresetName::Client).await;
            let viewer = w.issue("viewer", PresetName::Viewer).await;
            let mut regrade = its.clone();
            regrade["trials"] = json!([{ "trialId": "a.old.1", "round": 1 }]);
            for Issued { token, .. } in [bot, viewer] {
                for (method, params) in [
                    ("evals.plan", json!({ "suiteId": "one" })),
                    ("evals.start", params.clone()),
                    ("evals.cancel", its.clone()),
                    ("evals.regrade", regrade.clone()),
                ] {
                    refused(&w.call(&token, method, params).await, "AUTH_FORBIDDEN");
                }
            }
            assert_eq!(w.journal.list().await.unwrap(), Vec::<String>::new());

            let call = |meta: RequestMeta| {
                let bound = bind_principal(&MethodContext::default(), local_principal(), meta);
                EvalsCaller::of(&bound, Rc::new(|_| Some(local_principal()))).unwrap()
            };
            let socket = call(RequestMeta::of(AuditTransport::Socket));
            socket.require_run(&Some(vec!["writes".to_owned()])).unwrap();
            let via = json!({ "coordinator": "thr_1", "action": "act_1" });
            let approved = RequestMeta {
                via: Some(orrery_js::json::from_value(via).unwrap()),
                ..RequestMeta::of(AuditTransport::Http)
            };
            for meta in [
                RequestMeta::of(AuditTransport::Coordinator),
                RequestMeta::of(AuditTransport::Hook),
                RequestMeta::of(AuditTransport::Dashboard),
                approved,
            ] {
                let refused = call(meta).require_person().unwrap_err();
                let fault = refused.downcast_ref::<ProtocolFault>().unwrap();
                assert_eq!(fault.code, ProtocolOnlyErrorCode::AuthForbidden);
            }
            w.close().await;
        });
    }

    #[test]
    fn is_refused_while_an_update_waits_for_the_daemon() {
        let _on = on();
        run(async {
            let w = setup().await;
            let Issued { token, .. } = w.owner().await;
            w.write("one.yaml", &suite("one"));
            let params = w.shown(&token, "one").await;
            let prepare = json!({ "action": "prepare", "token": "t".repeat(43) });
            w.call(&token, "maintenance", prepare).await;
            let answer = w.call(&token, "evals.start", params).await;
            let told = error(&answer)["message"].as_str().unwrap();
            assert!(told.contains("admission is closed"), "{told}");
            assert_eq!(w.journal.list().await.unwrap(), Vec::<String>::new());
            w.close().await;
        });
    }
}

// ------------------------------------------------------------ who sees what

mod who_sees_what {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn holds_a_credential_for_some_workflows_to_suites_and_experiments_on_those() {
        let _on = on();
        run(async {
            let w = setup().await;
            let owner = w.owner().await.token;
            let may = [Permission::RunsRead, Permission::RunsStart, Permission::RunsControl];
            let some = w.narrow("some", &may).await.token;
            w.write("one.yaml", &suite("one"));
            w.write("two.yaml", &suite_of("two", "other", 2));
            w.write("three.yaml", "id: [");
            // On a workflow it has, against one it has not.
            let mixed = suite_of("mixed", "other", 2);
            w.write(
                "mixed.yaml",
                &mixed.replace("{ id: new,", "{ id: new, workflow: { id: writes },"),
            );
            let hidden = w.start(&owner, "one").await;
            let mine = w.start(&some, "two").await;
            w.ended(&owner, &hidden).await;
            w.ended(&some, &mine).await;

            let suites = w.read(&some, "evals.suites.list", json!({})).await;
            assert_eq!(each(&suites["suites"], "file"), json!(["two.yaml"]));
            let list = async |token: &str| {
                let listed = w.read(token, "evals.experiments.list", json!({})).await;
                each(&listed["experiments"], "experimentId")
            };
            assert_eq!(list(&some).await, json!([mine]));
            assert_eq!(list(&owner).await, json!([mine, hidden]));
            // What it may not see answers as what is not there.
            let absent = "exp_00000000000000000000000000";
            let told = async |method: &str, id: &str| {
                let answer = w.call(&some, method, experiment(id)).await;
                stringify(error(&answer)).replace(id, "it")
            };
            for method in ["evals.experiments.get", "evals.trials.list", "evals.cancel"] {
                assert_eq!(told(method, &hidden).await, told(method, absent).await, "{method}");
            }
            for id in ["one", "mixed", "three", "none"] {
                let answer = w.call(&some, "evals.plan", json!({ "suiteId": id })).await;
                let message = format!("there is no suite \"{id}\" in evals/");
                assert_includes(error(&answer), json!({ "code": "EVAL_INVALID", "message": message }));
            }
            // Without `artifacts.read`, a grade says how it went and not why.
            let trials = w.read(&some, "evals.trials.list", experiment(&mine)).await;
            assert_eq!(
                trials["trials"][0]["grades"][0],
                json!({ "graderId": "ended", "verdict": "pass", "required": true })
            );
            w.close().await;
        });
    }

    #[test]
    fn names_a_damaged_experiment_only_to_someone_who_may_see_every_one_and_shows_the_rest() {
        let _on = on();
        run(async {
            let w = setup().await;
            let owner = w.owner().await.token;
            let bot = w.issue("bot", PresetName::Client).await.token;
            w.write("one.yaml", &suite_of("one", "writes", 1));
            let id = w.start(&owner, "one").await;
            w.ended(&owner, &id).await;
            let damaged = "exp_00000000000000000000000001";
            w.dir.write(&format!("store/evals/{damaged}.jsonl"), "nonsense\n");
            let list = async |token: &str| w.read(token, "evals.experiments.list", json!({})).await;
            let shown = json!({ "experiments": [experiment(&id)], "unreadable": [damaged] });
            assert_includes(&list(&owner).await, shown);
            assert_eq!(list(&bot).await, json!({ "experiments": [], "unreadable": [] }));
            let reason = async |token: &str| {
                let answer = w.call(token, "evals.experiments.get", experiment(damaged)).await;
                error(&answer)["details"]["reason"].clone()
            };
            assert_eq!(reason(&owner).await, json!("damaged"));
            assert_eq!(reason(&bot).await, json!("missing"));
            w.close().await;
        });
    }

    #[test]
    fn tells_of_changes_only_those_who_may_see_the_experiment() {
        let _on = on();
        run(async {
            let w = setup().await;
            let owner = w.owner().await.token;
            let viewer = w.issue("viewer", PresetName::Viewer).await;
            let other = w.narrow("other", &[Permission::RunsRead]).await;
            let mut seeing = w.listen(&viewer.token).await;
            let mut blind = w.listen(&other.token).await;
            w.write("one.yaml", &suite("one"));
            let id = w.start(&owner, "one").await;
            w.ended(&owner, &id).await;
            while heard(&seeing).is_empty() {
                seeing.next().await;
            }
            let change = heard(&seeing)[0];
            assert_eq!(&EVALS_CHANGED_PARAMS_SCHEMA.parse(change).unwrap(), change);
            assert_eq!(change["experimentId"], json!(id));
            // All that was sent before this answer has come.
            blind
                .send(Message::text(stringify(&request(2, "evals.suites.list", json!({})))))
                .await;
            blind.response().await;
            assert_eq!(heard(&blind), Vec::<&Json>::new());
            w.close().await;
        });
    }
}

mod a_suite_that_tests_a_prompt_template {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn runs_for_a_person_who_may_run_every_workflow() {
        let _on = on();
        run(async {
            let w = setup().await;
            let owner = w.owner().await.token;
            w.write("prompt.yaml", &prompt_suite("{ question: Why? }"));
            let target = json!({ "template": "ask", "agent": { "role": "builder" } });
            assert_eq!(w.plan(&owner, "prompt").await["target"], target);
            let id = w.start(&owner, "prompt").await;
            assert_eq!(w.ended(&owner, &id).await["experiment"]["counts"]["passed"], json!(1));
            // A value the template reads and no case gives is a problem in the list, before anybody plans it.
            w.write("prompt.yaml", &prompt_suite("{}"));
            let listed = w.read(&owner, "evals.suites.list", json!({})).await;
            assert!(stringify(&listed["suites"][0]).contains("question"), "{listed}");
            w.close().await;
        });
    }

    #[test]
    fn is_hidden_from_a_credential_for_some_workflows_and_does_nothing_for_it() {
        let _on = on();
        run(async {
            let w = setup().await;
            let owner = w.owner().await.token;
            w.write("prompt.yaml", &prompt_suite("{ question: Why? }"));
            let mut another = w.shown(&owner, "prompt").await;
            let shown_id = another["experimentId"].as_str().unwrap().to_owned();
            another["experimentId"] = json!(format!("{}0", &shown_id[..shown_id.len() - 1]));
            let id = w.start(&owner, "prompt").await;
            w.ended(&owner, &id).await;
            let state = w.state(&id).await;
            let made: Vec<_> = state.pins.workflows.values().map(|pinned| pinned.id.as_str()).collect();
            assert_eq!(made.len(), 1);
            // Naming the workflow Orrery made for it gives no more, and neither does being the same person.
            let all = [Permission::RunsRead, Permission::RunsStart, Permission::RunsControl];
            for workflows in [&["writes"][..], &made] {
                for principal in ["other", "laptop"] {
                    let some = w.narrow_to(workflows, principal, &all).await.token;
                    let suites = w.read(&some, "evals.suites.list", json!({})).await;
                    assert_eq!(suites["suites"], json!([]));
                    let experiments = w.read(&some, "evals.experiments.list", json!({})).await;
                    assert_eq!(experiments["experiments"], json!([]));
                    let again = json!({ "experimentId": id, "trials": [{ "trialId": "a.baseline.1", "round": 1 }] });
                    for (method, params) in [
                        ("evals.experiments.get", experiment(&id)),
                        ("evals.trials.list", experiment(&id)),
                        ("evals.plan", json!({ "suiteId": "prompt" })),
                        ("evals.start", another.clone()),
                        ("evals.cancel", experiment(&id)),
                        ("evals.regrade", again),
                    ] {
                        let answer = w.call(&some, method, params).await;
                        assert_eq!(answer["ok"], json!(false), "{method}: {answer}");
                    }
                }
            }
            assert_eq!(w.journal.list().await.unwrap(), std::slice::from_ref(&id));
            assert_eq!(w.state(&id).await.trials[0].round, 1);
            assert_eq!(w.runs().await.len(), 1);
            w.close().await;
        });
    }

    #[test]
    fn allows_nobody_anything_by_an_empty_list_of_workflows() {
        let _on = on();
        let mut some = local_principal();
        some.scope = scope(Some(&["writes"]));
        some.scope.runs = RunScope::All;
        for none in [Some(Vec::new()), None] {
            assert!(!may_read_experiment(&some, &none, None));
            assert!(!may_run_experiment(&some, &none));
            assert!(may_run_experiment(&local_principal(), &none));
        }
        assert!(may_run_experiment(&some, &Some(vec!["writes".to_owned()])));
    }
}

#[test]
fn evals_cancel_stops_the_trials_under_way_says_who_asked_and_can_be_asked_again() {
    let _on = on();
    run(async {
        let w = setup_with(Options {
            playbook: slow(),
            ..Options::default()
        })
        .await;
        let owner = w.owner().await.token;
        let other = w.issue("desk", PresetName::Operator).await.token;
        w.write("one.yaml", &suite("one"));
        let id = w.start(&owner, "one").await;
        let run_id = w.working(&id).await;
        let cancelled = json!({ "ok": true, "result": { "experiment": { "state": "cancelled" } } });
        assert_includes(
            &w.call(&other, "evals.cancel", experiment(&id)).await,
            cancelled.clone(),
        );
        let run = w.orchestrator.get_state(&run_id).await.unwrap().run;
        assert_eq!(run.status, RunStatus::Cancelled);
        let events = w.journal.read(&id).await.unwrap();
        assert_includes(events.last().unwrap(), json!({ "actor": { "principalId": "desk" } }));
        assert_eq!(w.runs().await.len(), 1);
        assert_includes(&w.call(&owner, "evals.cancel", experiment(&id)).await, cancelled);
        w.close().await;
    });
}

// --------------------------------------------- it outlives what started it

mod an_experiment_outlives_what_started_it {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn is_picked_up_by_the_next_daemon_which_does_no_finished_trial_again() {
        let _on = on();
        run(async {
            let w = setup().await;
            let owner = w.owner().await.token;
            w.write("one.yaml", &suite("one"));
            let id = w.start(&owner, "one").await;
            // Its first trial is done and its second is not yet.
            until(async || (w.state(&id).await.trials[0].round == 1).then_some(())).await;
            w.close().await;
            let before = w.state(&id).await;
            assert_eq!(before.ended, None);
            w.leases.end().await;

            let next = w.next(Options::default()).await;
            let got = next.ended(&owner, &id).await;
            assert_eq!(got["experiment"]["state"], json!("completed"));
            let after = next.state(&id).await;
            assert_eq!(after.trials[0].run_id, before.trials[0].run_id);
            assert!(after.trials.iter().all(|trial| trial.status.is_some()));
            next.close().await;
        });
    }

    #[test]
    fn waits_while_another_process_still_has_the_run_of_a_trial_and_then_goes_on() {
        let _on = on();
        run(async {
            let w = setup_with(Options {
                playbook: slow(),
                ..Options::default()
            })
            .await;
            let owner = w.owner().await.token;
            w.write("one.yaml", &suite_of("one", "writes", 1));
            let id = w.start(&owner, "one").await;
            let run_id = w.working(&id).await;
            // Only the experiments stop: the first orchestrator is still driving that run, as another process
            // would be. One that closes its runtime writes nothing more (#2597).
            w.daemon.stop_evals().await;
            let next = w.next(Options::default()).await;
            let recorded = async || next.journal.read(&id).await.unwrap().len();
            let before = recorded().await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let held = json!({ "state": "running", "held": "another-process" });
            assert_includes(&next.get(&owner, &id).await["experiment"], held);
            assert_eq!(recorded().await, before);
            w.orchestrator.cancel(&run_id, None, None, None).await.unwrap();
            let got = next.ended(&owner, &id).await;
            assert_eq!(got["experiment"]["state"], json!("completed"));
            assert_eq!(next.state(&id).await.trials[0].run_id, Some(run_id));
            next.close().await;
            w.close().await;
        });
    }

    #[test]
    fn stays_cancelled_when_the_daemon_stops_before_the_cancel_has_finished() {
        let _on = on();
        run(async {
            let w = setup_with(Options {
                playbook: slow(),
                ..Options::default()
            })
            .await;
            let owner = w.owner().await.token;
            let other = w.issue("desk", PresetName::Operator).await.token;
            w.write("one.yaml", &suite("one"));
            let id = w.start(&owner, "one").await;
            w.working(&id).await;
            // Nothing after the cancel itself reaches the journal, as when the process ends there.
            *w.journal.before.borrow_mut() = Some(Rc::new(|input| match input {
                EvalEventInput::ExperimentCancelling { .. } => Ok(()),
                _ => Err(OrreryError::plain("the process is gone")),
            }));
            let answer = w.call(&other, "evals.cancel", experiment(&id)).await;
            assert_includes(
                &answer["result"],
                json!({ "experiment": { "state": "running", "cancelling": true } }),
            );
            let events = w.journal.read(&id).await.unwrap();
            assert!(
                matches!(events.last(), Some(EvalEvent::ExperimentCancelling(_))),
                "{events:?}"
            );
            w.close().await;

            let next = w.next(Options::default()).await;
            let got = next.ended(&owner, &id).await;
            assert_eq!(got["experiment"]["state"], json!("cancelled"));
            let events = next.journal.read(&id).await.unwrap();
            let starts = events
                .iter()
                .filter(|event| matches!(event, EvalEvent::TrialStarted(_)));
            assert_eq!(starts.count(), 1);
            let by = json!({ "type": "experiment.ended", "actor": { "principalId": "desk" } });
            assert_includes(events.last().unwrap(), by);
            assert_eq!(next.runs().await.len(), 1);
            next.close().await;
        });
    }

    #[test]
    fn is_held_once_its_starter_s_credential_ends_and_nobody_else_s_authority_runs_it() {
        let _on = on();
        run(async {
            let w = setup_with(Options {
                pick_up: false,
                ..Options::default()
            })
            .await;
            let owner = w.owner().await;
            let other = w.issue("desk", PresetName::Owner).await.token;
            w.write("one.yaml", &suite("one"));
            let params = w.shown(&owner.token, "one").await;
            let id = params["experimentId"].as_str().unwrap();
            // Recorded, and then its credential ends before any trial has started.
            let engine = EvalEngine {
                orchestrator: w.orchestrator.clone(),
                generations: w.generations.clone(),
                journal: w.journal.clone(),
                judge: Rc::new(|_| nobody()),
                patterns: None,
                on_trial_run: None,
            };
            let mut actor = MutationActor::new("laptop".to_owned());
            actor.credential_id = Some(owner.credential.id.clone());
            let wanted = parse_eval_suite(&suite("one"), "suite").unwrap();
            let prepared = prepare_experiment(&engine, wanted, actor).await.unwrap();
            create_experiment(&engine, prepared, Some(id.to_owned())).await.unwrap();
            w.credentials.revoke(&owner.credential.id).await.unwrap();
            w.close().await;
            let next = w.next(Options::default()).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let held = json!({ "state": "running", "held": "starter-credential", "counts": { "unfinished": 4 } });
            assert_includes(&next.get(&other, id).await["experiment"], held);
            assert_eq!(next.runs().await, Vec::<String>::new());
            // It can still be ended.
            let answer = next.call(&other, "evals.cancel", experiment(id)).await;
            assert_includes(&answer["result"], json!({ "experiment": { "state": "cancelled" } }));
            next.close().await;
        });
    }

    #[test]
    fn starts_no_trial_after_its_credential_ends_and_keeps_the_one_that_was_going() {
        let _on = on();
        run(async {
            let playbook = json!({ "kinds": { "note": [{ "body": "good note", "delayMs": 1_500 }] } });
            let w = setup_with(Options {
                playbook,
                ..Options::default()
            })
            .await;
            let owner = w.owner().await;
            let other = w.issue("desk", PresetName::Owner).await.token;
            w.write("one.yaml", &suite("one"));
            let id = w.start(&owner.token, "one").await;
            w.working(&id).await;
            w.credentials.revoke(&owner.credential.id).await.unwrap();
            let held = json!({ "held": "starter-credential", "counts": { "passed": 1, "unfinished": 3 } });
            assert_includes(&w.held(&other, &id).await, held);
            assert_eq!(w.runs().await.len(), 1);
            w.close().await;
        });
    }
}

#[test]
fn launches_no_trial_whose_starter_lost_access_after_it_was_recorded_as_started() {
    let _on = on();
    run(async {
        let w = setup().await;
        let owner = w.owner().await;
        let other = w.issue("desk", PresetName::Owner).await.token;
        w.write("one.yaml", &suite("one"));
        let started = |event: &EvalEventInput| matches!(event, EvalEventInput::TrialStarted { .. });
        w.journal.revoke_after(&w, &owner.credential.id, started);
        let id = w.start(&owner.token, "one").await;
        assert_eq!(w.held(&other, &id).await["held"], json!("starter-credential"));
        let runs = w.runs().await;
        assert_eq!(runs.len(), 1);
        let run = w.orchestrator.get_state(&runs[0]).await.unwrap().run;
        assert_eq!(run.status, RunStatus::Cancelled);
        assert_eq!(w.turns(&runs[0]).await, 0);
        // It never ran, so it may still be run once access is back.
        let trials = w.state(&id).await.trials;
        let statuses: Vec<_> = trials.iter().map(|trial| trial.status).collect();
        assert_eq!(statuses, [Some(EvalTrialStatus::NotRun), None, None, None]);
        w.close().await;
    });
}

mod a_trial_whose_agent_is_given_a_configured_secret {
    use pretty_assertions::assert_eq;

    use super::*;

    fn secret_uses(w: &World) -> Vec<(Json, Json)> {
        let records = to_value(&*w.audit.records.borrow());
        let uses = records
            .as_array()
            .unwrap()
            .iter()
            .filter(|record| record["event"] == json!("secret.use"));
        uses.map(|record| (record["outcome"].clone(), record["actor"]["principal"].clone()))
            .collect()
    }

    /// Of the first agent alone.
    fn one() -> String {
        let all = suite_of("one", "writes", 1);
        let lines = all.split_inclusive('\n').filter(|line| !line.starts_with("variants:"));
        lines.collect()
    }

    async fn given_a_secret() -> World {
        let w = setup_with(Options {
            secret: true,
            ..Options::default()
        })
        .await;
        w.write("one.yaml", &one());
        w
    }

    #[test]
    fn may_use_it_under_the_grant_of_the_person_who_started_the_experiment() {
        let _on = on();
        run(async {
            let w = given_a_secret().await;
            let owner = w.owner().await.token;
            let id = w.start(&owner, "one").await;
            assert_eq!(w.ended(&owner, &id).await["experiment"]["counts"]["passed"], json!(1));
            assert_eq!(secret_uses(&w), [(json!("succeeded"), json!("laptop"))]);
            let recorded = stringify(&w.journal.read(&id).await.unwrap());
            assert!(!recorded.contains(SECRET));
            w.close().await;
        });
    }

    #[test]
    fn is_refused_it_when_that_person_holds_no_grant_whoever_else_does() {
        let _on = on();
        run(async {
            let w = given_a_secret().await;
            let laptop = w.issue("laptop", PresetName::Operator).await.token;
            w.issue("desk", PresetName::Owner).await;
            let id = w.start(&laptop, "one").await;
            assert_eq!(w.ended(&laptop, &id).await["experiment"]["counts"]["passed"], json!(0));
            let uses = secret_uses(&w);
            assert!(!uses.is_empty());
            for used in uses {
                assert_eq!(used, (json!("denied"), json!("laptop")));
            }
            w.close().await;
        });
    }
}

// ------------------------------------------------------------------- judges

fn says(verdict: &str) -> EvalJudgeReply {
    let text = json!({ "verdict": verdict, "score": null, "reason": "because" });
    EvalJudgeReply {
        agent_id: Some("critic".to_owned()),
        model: None,
        usage: EvalUsage::new(false),
        answer: EvalJudgeAnswer::Text(stringify(&text)),
    }
}

/// An event as another experiment may record it, naming no workflow.
fn without_workflows(event: EvalEvent) -> EvalEventInput {
    match event {
        EvalEvent::ExperimentCreated(created) => {
            let mut pins = created.pins;
            pins.workflows.clear();
            EvalEventInput::ExperimentCreated {
                actor: created.actor,
                suite: created.suite,
                pins,
                trials: created.trials,
            }
        }
        EvalEvent::TrialStarted(started) => EvalEventInput::TrialStarted {
            trial_id: started.trial_id,
            attempt: started.attempt,
            run_id: started.run_id,
        },
        EvalEvent::TrialFinished(finished) => EvalEventInput::TrialFinished {
            trial_id: finished.trial_id,
            attempt: finished.attempt,
            status: finished.status,
            outcome: finished.outcome,
            duration_ms: finished.duration_ms,
            usage: finished.usage,
            reason: finished.reason,
        },
        EvalEvent::TrialGraded(graded) => EvalEventInput::TrialGraded {
            trial_id: graded.trial_id,
            attempt: graded.attempt,
            round: graded.round,
            grades: graded.grades,
        },
        EvalEvent::ExperimentCancelling(cancelling) => EvalEventInput::ExperimentCancelling {
            actor: cancelling.actor,
        },
        EvalEvent::ExperimentEnded(ended) => EvalEventInput::ExperimentEnded {
            outcome: ended.outcome,
            actor: ended.actor,
            reason: ended.reason,
        },
    }
}

#[test]
fn an_experiment_whose_record_does_not_name_its_workflows_runs_and_grades_nothing_more_and_can_be_read_and_cancelled() {
    let _on = on();
    run(async {
        let sent = Rc::new(Cell::new(0));
        let sending = sent.clone();
        let judge: EvalJudgeAsk = Rc::new(move |_, _, options| {
            let sending = sending.clone();
            Box::pin(async move {
                if let Some(before_send) = options.before_send {
                    before_send().await?;
                }
                sending.set(sending.get() + 1);
                Ok(says("pass"))
            })
        });
        let w = setup_with(Options {
            judge: Some(Rc::new(move |_| judge.clone())),
            ..Options::default()
        })
        .await;
        let owner = w.owner().await.token;
        w.write("one.yaml", &a_model_judge::judged("writes"));
        let whole = w.start(&owner, "one").await;
        w.ended(&owner, &whole).await;
        assert_eq!(sent.get(), 1);

        // The same journal without its pins, once as it ended and once as it was created.
        let [finished, open] = [(); 2].map(|()| new_id(IdPrefix::Experiment));
        let events = w.journal.read(&whole).await.unwrap();
        for (id, copied) in [(&finished, &events[..]), (&open, &events[..1])] {
            for event in copied {
                w.journal.append(id, without_workflows(event.clone())).await.unwrap();
            }
        }
        let regrade = json!({ "experimentId": finished, "trials": [{ "trialId": "a.baseline.1", "round": 1 }] });
        let answer = w.call(&owner, "evals.regrade", regrade).await;
        let workflows = json!({ "code": "EXPERIMENT_INVALID", "details": { "reason": "workflows" } });
        assert_includes(error(&answer), workflows);
        w.close().await;

        let next = w.next(Options::default()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let stopped = json!({ "state": "running", "held": "stopped" });
        assert_includes(&next.get(&owner, &open).await["experiment"], stopped);
        let counts = &next.get(&owner, &finished).await["experiment"]["counts"];
        assert_eq!(counts["passed"], json!(1));
        assert_eq!(next.journal.read(&open).await.unwrap().len(), 1);
        assert_eq!(next.journal.read(&finished).await.unwrap().len(), events.len());
        assert_eq!(next.runs().await.len(), 1);
        let cancelled = next.call(&owner, "evals.cancel", experiment(&open)).await;
        assert_eq!(
            cancelled["result"]["experiment"]["state"],
            json!("cancelled"),
            "{cancelled}"
        );
        assert_eq!(next.runs().await.len(), 1);
        assert_eq!(sent.get(), 1);
        next.close().await;
    });
}

mod a_model_judge {
    use pretty_assertions::assert_eq;

    use super::*;

    pub(super) fn judged(target: &str) -> String {
        format!(
            "
id: one
target: {{ workflow: {target} }}
cases: [{{ id: a, description: The case, expected: A good note }}]
repeats: 1
workspace: shared
graders: [{{ id: kind, type: judge, agent: {{ role: critic }}, rubric: Kind?, artifacts: [note] }}]
"
        )
    }

    struct Asked {
        agent_id: String,
        model: Option<String>,
        text: String,
    }

    #[test]
    fn is_the_one_the_plan_named_and_is_sent_the_artifacts_it_named_and_no_other() {
        let _on = on();
        run(async {
            let asked: Rc<RefCell<Vec<Asked>>> = Rc::default();
            let asking = asked.clone();
            let judge: EvalJudges = Rc::new(move |material: Rc<GenerationMaterial>| {
                let asking = asking.clone();
                Rc::new(move |selector, question, options| {
                    let agent = material.agents.resolve(&selector).unwrap().agent.clone();
                    let asking = asking.clone();
                    Box::pin(async move {
                        if let Some(before_send) = options.before_send {
                            before_send().await?;
                        }
                        asking.borrow_mut().push(Asked {
                            agent_id: agent.id.clone(),
                            model: agent.default_model.clone(),
                            text: question.text,
                        });
                        Ok(says("pass"))
                    })
                })
            });
            let both = json!({ "note": [{ "body": "good note" }], "diary": [{ "body": "dear diary" }] });
            let w = setup_with(Options {
                playbook: json!({ "kinds": both }),
                judge: Some(judge),
                ..Options::default()
            })
            .await;
            let owner = w.owner().await.token;
            w.write("one.yaml", &judged("pair"));
            let plan = w.plan(&owner, "one").await;
            let judges = plan["judges"].as_array().unwrap();
            assert_eq!(judges.len(), 1);
            let id = w.start(&owner, "one").await;
            assert_eq!(w.ended(&owner, &id).await["experiment"]["counts"]["passed"], json!(1));
            let asked = asked.take();
            assert_eq!(asked.len(), 1);
            let was = json!({ "agentId": asked[0].agent_id, "model": asked[0].model });
            assert_includes(&judges[0], was);
            let sent = parse(&asked[0].text).unwrap();
            assert_eq!(each(&sent["artifacts"], "name"), judges[0]["artifacts"]);
            let mut parts: Vec<_> = sent.as_object().unwrap().keys().collect();
            parts.sort();
            assert_eq!(parts, ["artifacts", "case", "expected"]);
            assert!(!asked[0].text.contains("dear diary"));
            w.close().await;
        });
    }

    #[test]
    fn is_sent_nothing_once_the_starter_s_credential_has_ended() {
        let _on = on();
        run(async {
            let sent = Rc::new(Cell::new(0));
            let sending = sent.clone();
            let judge: EvalJudgeAsk = Rc::new(move |_, _, options| {
                let sending = sending.clone();
                Box::pin(async move {
                    if let Some(before_send) = options.before_send {
                        before_send().await?;
                    }
                    sending.set(sending.get() + 1);
                    Ok(says("pass"))
                })
            });
            let w = setup_with(Options {
                judge: Some(Rc::new(move |_| judge.clone())),
                ..Options::default()
            })
            .await;
            let owner = w.owner().await;
            let other = w.issue("desk", PresetName::Owner).await.token;
            w.write("one.yaml", &judged("writes"));
            let finished = |event: &EvalEventInput| matches!(event, EvalEventInput::TrialFinished { .. });
            w.journal.revoke_after(&w, &owner.credential.id, finished);
            let id = w.start(&owner.token, "one").await;
            assert_eq!(w.held(&other, &id).await["held"], json!("starter-credential"));
            assert_eq!(sent.get(), 0);
            let trial = &w.state(&id).await.trials[0];
            assert_eq!((trial.status, trial.round), (Some(EvalTrialStatus::Finished), 0));
            w.close().await;
        });
    }

    #[test]
    fn is_asked_again_once_by_evals_regrade_from_the_round_the_person_saw() {
        let _on = on();
        run(async {
            let (verdict, asked) = (Rc::new(Cell::new("fail")), Rc::new(Cell::new(0)));
            let (says_now, asking) = (verdict.clone(), asked.clone());
            let judge: EvalJudgeAsk = Rc::new(move |_, _, _| {
                asking.set(asking.get() + 1);
                let reply = says(says_now.get());
                Box::pin(async move { Ok(reply) })
            });
            let w = setup_with(Options {
                judge: Some(Rc::new(move |_| judge.clone())),
                ..Options::default()
            })
            .await;
            let owner = w.owner().await.token;
            w.write("one.yaml", &judged("writes"));
            let id = w.start(&owner, "one").await;
            assert_eq!(w.ended(&owner, &id).await["experiment"]["counts"]["failed"], json!(1));
            verdict.set("pass");
            // Another owner sees all of it, but was never shown its judges.
            let other = w.issue("desk", PresetName::Owner).await.token;
            let again = async |token: &str, trial_id: &str| {
                let mut params = experiment(&id);
                params["trials"] = json!([{ "trialId": trial_id, "round": 1 }]);
                w.call(token, "evals.regrade", params).await
            };
            refused(&again(&other, "a.baseline.1").await, "AUTH_FORBIDDEN");
            assert_eq!(asked.get(), 1);
            let unknown = again(&owner, "a.baseline.9").await;
            assert_eq!(error(&unknown)["details"]["reason"], json!("trial"));
            assert_eq!(again(&owner, "a.baseline.1").await["ok"], json!(true));
            until(async || {
                let now = w.get(&owner, &id).await["experiment"].clone();
                (now["counts"]["passed"] == json!(1) && now.get("regrading").is_none()).then_some(())
            })
            .await;
            let stale = again(&owner, "a.baseline.1").await;
            assert_includes(
                error(&stale),
                json!({ "code": "REVISION_STALE", "details": { "round": 2 } }),
            );
            assert_eq!(w.state(&id).await.trials[0].round, 2);
            assert_eq!(w.runs().await.len(), 1);
            w.close().await;
        });
    }
}

#[test]
fn runs_experiments_on_a_loopback_daemon_without_sign_in() {
    let _on = on();
    run(async {
        let w = setup_with(Options {
            no_auth: true,
            ..Options::default()
        })
        .await;
        w.write("one.yaml", &suite_of("one", "writes", 1));
        let id = w.start("", "one").await;
        let ended = json!({ "state": "completed", "counts": { "passed": 1 } });
        assert_includes(&w.ended("", &id).await["experiment"], ended);
        w.close().await;
    });
}
