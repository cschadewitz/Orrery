//! packages/daemon/test/ui-data-fixture.ts
//!
//! A daemon's read side with something behind every agent-ui data source (#1968): runs of two
//! workflows owned by different principals and by nobody, open gates, claims, two plans, agents
//! and workflows, all behind the real guard over the real method table.
//!
//! `call` is a direct call to a method as a principal, exactly what a socket or HTTP caller
//! gets. The tests hold `ui.data.query`'s answers to it: never a row or a count it would not give.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::engine::EngineSource;
use orrery_auth::guard::{RequestMeta, bind_principal};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    Grant, Permission, PresetName, Principal, PrincipalKind, ResourceScope, RunScope, unrestricted,
};
use orrery_auth::{Authorizer, AuthorizerOptions, MethodContext, MethodTable};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json, silent_logger, system_clock};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, ExecOptions, ExecResult, HostFileSystem, OpenSessionOptions,
    SpawnAgentOptions,
};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_js::json::from_value;
use orrery_model::{AgentSpec, HostSpec, PlanOrigin, PlanOriginKind, WorkItemStatus};
use orrery_plan::{EnsurePlanInput, PlanDefaults, PlanService, PlanServiceOptions, RegisterInput, WorkItemChanges};
use orrery_protocol::{DaemonCapability, UiBinding, UiBindingResult};
use orrery_reads::plan_model::PlanModel;
use orrery_reads::{AgentModel, AgentModelOptions, ReadModel};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_server::{MethodSources, methods_for};
use orrery_store::{Stores, WorkItemClaim, memory_stores};
use orrery_ui::data::{UiBindingsQuery, UiDataInvoke, resolve_ui_bindings};

use crate::support::bindings;

/// Text that must never reach a view: planted wherever a source might be tempted to read it.
pub mod canaries {
    pub const LAUNCH_VAR: &str = "CANARY-launch-var-9f3a";
    pub const AGENT_OUTPUT: &str = "CANARY-agent-output-71bc";
    pub const ARTIFACT_BODY: &str = "CANARY-artifact-body-52de";
    pub const ERROR_TEXT: &str = "CANARY-error-text-c0a1";
    pub const WAITING_DETAIL: &str = "CANARY-waiting-detail-88f2";
    pub const COMPLETION_MESSAGE: &str = "CANARY-completion-message-4d7e";
    pub const DECISION_QUESTION: &str = "CANARY-decision-question-13b9";
    pub const RISK_MITIGATION: &str = "CANARY-risk-mitigation-6e20";
    pub const AGENT_COMMAND: &str = "CANARY-agent-command-a7c4";
    // Spec 1.1 (#1976): beside what the two graphs read.
    pub const NODE_DESCRIPTION: &str = "CANARY-node-description-3b8d";
    pub const EDGE_LABEL: &str = "CANARY-edge-label-e5f1";
    pub const WORKFLOW_VAR: &str = "CANARY-workflow-var-07aa";
    pub const DEPENDENCY_RATIONALE: &str = "CANARY-dependency-rationale-d219";

    pub const ALL: [&str; 13] = [
        LAUNCH_VAR,
        AGENT_OUTPUT,
        ARTIFACT_BODY,
        ERROR_TEXT,
        WAITING_DETAIL,
        COMPLETION_MESSAGE,
        DECISION_QUESTION,
        RISK_MITIGATION,
        AGENT_COMMAND,
        NODE_DESCRIPTION,
        EDGE_LABEL,
        WORKFLOW_VAR,
        DEPENDENCY_RATIONALE,
    ];
}
use canaries::*;

fn gated(id: &str) -> String {
    format!(
        r#"
id: {id}
name: {id} workflow
start: s
vars: {{ secret: "{WORKFLOW_VAR}" }}
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, name: "Ship it", description: "{NODE_DESCRIPTION}", question: "Ship {id}?", options: [ship, hold] }}
  shipped: {{ type: end }}
  held: {{ type: end, outcome: failure }}
edges:
  - {{ from: s, to: gate }}
  - {{ from: gate, to: shipped, when: "choice == 'ship'", label: "{EDGE_LABEL}" }}
  - {{ from: gate, to: held }}
"#
    )
}

/// A host that only has its configuration: nothing here starts a process.
struct Host(HostSpec);

#[async_trait(?Send)]
impl AgentHost for Host {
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
    fn join_path(&self, _: &[&str]) -> String {
        unimplemented!()
    }
}

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this fixture opens no agent"))
    }
}

pub fn principal(id: &str, permissions: &[Permission], scope: ResourceScope) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("cred-{id}")),
        permissions: permissions.iter().copied().collect(),
        scope,
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

/// `{ transport: "socket" }`.
pub fn socket() -> RequestMeta {
    RequestMeta::of(AuditTransport::Socket)
}

#[derive(Clone)]
pub struct Principals {
    pub owner: Principal,
    pub operator: Principal,
    pub viewer: Principal,
    /// The bounded client preset: its own runs, nothing workspace-wide.
    pub client: Principal,
    /// Every run of one workflow.
    pub workflow_scoped: Principal,
    /// Only the runs it owns, of any workflow.
    pub owned_runs: Principal,
    /// Its own runs and one plan.
    pub plan_scoped: Principal,
    /// Runs and nothing else.
    pub runs_only: Principal,
    /// A credential that holds nothing a source reads.
    pub nothing: Principal,
}

fn principals() -> Principals {
    let preset = |id: &str, name: PresetName| principal(id, &name.permissions(), name.scope());
    let view = PresetName::Viewer.permissions();
    let client = PresetName::Client.permissions();
    let owned = ResourceScope {
        runs: RunScope::Owned,
        ..unrestricted()
    };
    let one_workflow = ResourceScope {
        workflows: Grant::Only(vec!["gated".to_owned()]),
        ..unrestricted()
    };
    let one_plan = ResourceScope {
        plans: Some(Grant::Only(vec!["sso".to_owned()])),
        ..owned.clone()
    };
    Principals {
        owner: preset("owner", PresetName::Owner),
        operator: preset("operator", PresetName::Operator),
        viewer: preset("viewer", PresetName::Viewer),
        client: preset("alice", PresetName::Client),
        workflow_scoped: principal("auditor", &view, one_workflow),
        owned_runs: principal("bob", &view, owned),
        plan_scoped: principal("alice", &[&client[..], &[Permission::PlanRead]].concat(), one_plan),
        runs_only: principal("reader", &[Permission::RunsRead], unrestricted()),
        nothing: principal("nobody", &[], unrestricted()),
    }
}

/// The ids of the fixture's runs.
pub struct Runs {
    pub alice: String,
    pub alice_other: String,
    pub bob: String,
    pub legacy: String,
    pub alice_failed: String,
    pub bob_done: String,
}

pub struct Plans {
    pub sso: String,
    pub billing: String,
}

/// What a query answered, and every call it made to answer it.
pub struct Queried {
    pub results: IndexMap<String, UiBindingResult>,
    pub calls: Vec<(String, Json)>,
}

pub struct Fixture {
    pub clock: FakeClock,
    pub stores: Rc<Stores>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
    pub authorizer: Rc<Authorizer>,
    /// What the engine says, for the socket's subscriptions and the resource checks.
    pub engine: Rc<EngineSource>,
    pub reads: Rc<ReadModel>,
    pub agents: Rc<AgentModel>,
    plan_reads: Rc<PlanModel>,
    /// The daemon's methods behind its guard.
    pub table: Rc<MethodTable>,
    pub principals: Principals,
    pub runs: Runs,
    /// The ids of the `sso` plan's items, by slug.
    pub items: IndexMap<String, String>,
    pub plans: Plans,
}

fn planner() -> PlanOrigin {
    PlanOrigin {
        actor: Some("planner".to_owned()),
        ..PlanOrigin::new(PlanOriginKind::Decomposition)
    }
}

fn plan_named(key: &str, request_id: &str) -> EnsurePlanInput {
    EnsurePlanInput {
        key: Some(key.to_owned()),
        request_id: Some(request_id.to_owned()),
        ..EnsurePlanInput::default()
    }
}

/// An engine over an empty store in memory that opens no agent session.
pub fn engine(clock: Rc<dyn Clock>, agents: AgentRegistry, workflows: WorkflowRegistry) -> Rc<Orchestrator> {
    let mut options = OrchestratorOptions::new(
        memory_stores(Some(clock.clone())),
        Rc::new(agents),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.clock = Some(clock);
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    options.human_input = Some(Rc::new(PausingHumanInput));
    options.logger = Some(silent_logger());
    options.lease = RunLeaseOptions {
        ttl_ms: Some(120_000),
        ..RunLeaseOptions::default()
    };
    Orchestrator::new(options)
}

/// `emptyFixture()`: the read side of a daemon with nothing in its store.
pub struct EmptyStore {
    orchestrator: Rc<Orchestrator>,
    reads: Rc<ReadModel>,
    pub engine: Rc<EngineSource>,
}

impl EmptyStore {
    pub fn new() -> EmptyStore {
        let clock = system_clock();
        let orchestrator = engine(clock.clone(), AgentRegistry::new(clock), WorkflowRegistry::default());
        EmptyStore {
            reads: Rc::new(ReadModel::new(orchestrator.clone(), None)),
            engine: EngineSource::new(orchestrator.clone()),
            orchestrator,
        }
    }

    /// What a daemon over this store is given: a control model too where it says that it drives runs.
    pub fn sources(&self, capabilities: &[DaemonCapability]) -> MethodSources {
        let mut sources = MethodSources::new("test", capabilities.to_vec());
        sources.control = capabilities.contains(&DaemonCapability::RunsControl).then(|| {
            Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator: self.orchestrator.clone(),
                engine: None,
                reads: self.reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            }))
        });
        sources.reads = Some(self.reads.clone());
        sources.source = Some(self.engine.clone());
        sources
    }
}

impl Fixture {
    pub async fn new() -> Fixture {
        Fixture::with_runs_of(&[]).await
    }

    /// With these workflows as well (their YAML), and one run of each, for its owner if it has one.
    pub async fn with_runs_of(more: &[(String, Option<&str>)]) -> Fixture {
        // `Date.UTC(2026, 11, 10, 12, 0, 0)`
        let clock = FakeClock::at(crate::support::instant("2026-12-10T12:00:00.000Z"));
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let mut workflows = WorkflowRegistry::default();
        for id in ["gated", "other"] {
            workflows.register(parse_workflow(&gated(id), "workflow").unwrap());
        }
        let mut runs_of = Vec::new();
        for (yaml, owner) in more {
            let workflow = parse_workflow(yaml, "workflow").unwrap();
            runs_of.push((workflow.id.clone(), *owner));
            workflows.register(workflow);
        }
        let agents = AgentRegistry::new(shared.clone());
        let host = HostSpec::parse(&json!({ "id": "local", "type": "local" })).unwrap();
        agents.add_host(Rc::new(Host(host))).unwrap();
        for (id, command) in [("builder", AGENT_COMMAND), ("reviewer", "review")] {
            let spec = json!({ "id": id, "command": command, "hostId": "local" });
            agents.add_agent(AgentSpec::parse(&spec).unwrap()).unwrap();
        }
        let orchestrator = engine(shared.clone(), agents, workflows);
        let stores = orchestrator.stores().clone();

        let plan = PlanService::new(PlanServiceOptions {
            clock: Some(shared.clone()),
            logger: Some(silent_logger()),
            defaults: PlanDefaults {
                plan_key: "sso".to_owned(),
                plan_name: "SSO".to_owned(),
                ..PlanDefaults::default()
            },
            ..PlanServiceOptions::new(stores.clone())
        });
        let (plans, items) = planned(&plan).await;

        let ownership = OwnershipStore::in_memory();
        let start = async |workflow_id: &str, owner: Option<&str>| {
            clock.advance(60_000);
            let vars = json!({ "token": LAUNCH_VAR }).as_object().cloned();
            let options = StartRunOptions {
                workflow_id: Some(workflow_id.to_owned()),
                vars,
                ..StartRunOptions::default()
            };
            let run_id = orchestrator.start_run(options, None).await.unwrap();
            orchestrator.run(&run_id).await.unwrap();
            if let Some(owner) = owner {
                ownership.record(&run_id, owner).unwrap();
            }
            run_id
        };
        // A finished run written as the engine would have: created, started, then how it ended.
        let finished = async |run_id: &str, workflow_id: &str, owner: &str, end: Json| {
            clock.advance(60_000);
            let payload = json!({
                "workflowId": workflow_id,
                "workflowVersion": "1",
                "workspace": { "hostId": "local", "cwd": "/tmp" },
                "vars": { "token": LAUNCH_VAR },
            });
            for (kind, payload) in [
                (&json!("run.created"), &payload),
                (&json!("run.started"), &json!({})),
                (&end["type"], &end["payload"]),
            ] {
                append(&stores, json!({ "type": kind, "runId": run_id, "payload": payload })).await;
            }
            ownership.record(run_id, owner).unwrap();
            run_id.to_owned()
        };
        let runs = Runs {
            alice: start("gated", Some("alice")).await,
            alice_other: start("other", Some("alice")).await,
            bob: start("gated", Some("bob")).await,
            legacy: start("other", None).await,
            alice_failed: finished(
                "run-alice-failed",
                "gated",
                "alice",
                json!({
                    "type": "run.failed",
                    "payload": { "error": { "code": "AGENT_TRANSPORT", "message": ERROR_TEXT } },
                }),
            )
            .await,
            bob_done: finished(
                "run-bob-done",
                "other",
                "bob",
                json!({
                    "type": "run.completed",
                    "payload": { "outcome": "success", "message": COMPLETION_MESSAGE },
                }),
            )
            .await,
        };
        for (workflow_id, owner) in runs_of {
            start(&workflow_id, owner).await;
        }
        for (slug, run_id) in [("auth-api", &runs.alice), ("auth-ui", &runs.bob)] {
            let claim = WorkItemClaim::new(items[slug].clone(), run_id.clone(), slug.to_owned(), clock.iso_now());
            stores.claims.claim(claim).await.unwrap();
        }

        let reads = Rc::new(ReadModel::new(orchestrator.clone(), Some(shared.clone())));
        let plan_reads = Rc::new(PlanModel::new(plan, orchestrator.clone(), Some(shared)));
        let agents = Rc::new(AgentModel::new(AgentModelOptions {
            orchestrator: orchestrator.clone(),
            session_factory: Rc::new(|| Rc::new(NoAgents)),
            session_slots: orchestrator.session_slots.clone(),
            logger: None,
            reads: Some(reads.clone()),
            clock: None,
            pools: None,
            remote_cap: None,
        }));
        let audit = Rc::<MemoryAuditSink>::default();
        let engine = EngineSource::new(orchestrator);
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(engine.clone(), ownership.clone())
        });
        let mut fixture = Fixture {
            clock,
            stores,
            ownership,
            audit,
            authorizer,
            engine,
            reads,
            agents,
            plan_reads,
            table: Rc::default(),
            principals: principals(),
            runs,
            items,
            plans,
        };
        let table = methods_for(&Rc::new(fixture.sources()));
        fixture.table = Rc::new(fixture.authorizer.guard(&table));
        fixture
    }

    /// What a daemon over this fixture is given.
    pub fn sources(&self) -> MethodSources {
        let capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::PlanRead];
        let mut sources = MethodSources::new("0.0.0-ui-data", capabilities);
        sources.reads = Some(self.reads.clone());
        sources.agents = Some(self.agents.clone());
        sources.plans = Some(self.plan_reads.clone());
        sources.source = Some(self.engine.clone());
        sources
    }

    pub async fn append(&self, input: Json) {
        append(&self.stores, input).await;
    }

    /// A direct call to `method` as `who`: what the principal's own client would get.
    pub async fn call(&self, who: &Principal, method: &str, params: Json) -> Result<Json> {
        call(self.table.clone(), who.clone(), method.to_owned(), params).await
    }

    /// The same bindings through the resolvers, as `who`, with every underlying call recorded.
    pub async fn query(&self, who: &Principal, data: Json) -> Queried {
        let calls = Rc::<RefCell<Vec<(String, Json)>>>::default();
        let invoke: UiDataInvoke = Rc::new({
            let (calls, table, who) = (calls.clone(), self.table.clone(), who.clone());
            move |method, params| {
                let params = Json::Object(params);
                calls.borrow_mut().push((method.to_owned(), params.clone()));
                Box::pin(call(table.clone(), who.clone(), method.to_owned(), params))
            }
        });
        let results = resolve_ui_bindings(UiBindingsQuery {
            data: &bindings(data),
            bindings: None,
            invoke,
            permitted: &|method| Ok(!self.authorizer.permitted_methods(who, [method]).is_empty()),
            now: self.clock.now(),
            recheck: None,
            report: None,
        })
        .await
        .unwrap();
        Queried {
            results,
            calls: calls.take(),
        }
    }

    pub async fn one(&self, who: &Principal, binding: Json) -> UiBindingResult {
        let _: UiBinding = from_value(binding.clone()).unwrap();
        let mut answered = self.query(who, json!({ "b": binding })).await;
        answered.results.swap_remove("b").unwrap()
    }
}

async fn call(table: Rc<MethodTable>, who: Principal, method: String, params: Json) -> Result<Json> {
    let entry = table
        .get(&method)
        .unwrap_or_else(|| panic!("the fixture's daemon does not answer {method}"));
    let params = entry.params.parse(&params)?;
    let ctx = bind_principal(&MethodContext::default(), who, socket());
    (entry.handle)(params, ctx).await
}

async fn append(stores: &Stores, input: Json) {
    stores.events.append(from_value(input).unwrap()).await.unwrap();
}

/// The two plans, and the ids of the first one's items by slug.
async fn planned(plan: &PlanService) -> (Plans, IndexMap<String, String>) {
    let sso = plan.ensure_plan(plan_named("sso", "req-1"), &planner()).await.unwrap();
    let registered = plan
        .register_work_items(
            &sso.id,
            RegisterInput {
                request_id: "req-1".to_owned(),
                items: vec![
                    json!({ "slug": "auth-api", "title": "Add the SSO callback", "priority": "high" }),
                    json!({
                        "slug": "auth-ui",
                        "title": "Wire the login button",
                        "dependsOn": [{ "on": "auth-api", "rationale": DEPENDENCY_RATIONALE }],
                    }),
                    json!({
                        "slug": "auth-store",
                        "title": "Choose the session store",
                        "dependsOn": ["decision:datastore"],
                    }),
                    json!({ "slug": "auth-crypto", "title": "Rotate the signing keys", "risks": ["key-leak"] }),
                    json!({ "slug": "auth-spike", "title": "Spike the provider SDK" }),
                ],
                risks: vec![json!({
                    "key": "key-leak",
                    "title": "Signing key could leak",
                    "category": "security",
                    "likelihood": 4,
                    "impact": 5,
                    "affects": ["auth-crypto"],
                    "mitigation": RISK_MITIGATION,
                })],
                decisions: vec![json!({
                    "key": "datastore",
                    "title": "Where sessions live",
                    "question": DECISION_QUESTION,
                    "criteria": [{ "key": "latency", "name": "Latency", "weight": 1 }],
                    "options": [{ "key": "cookie", "name": "Signed cookie", "scores": { "latency": 9 } }],
                    "blocks": ["auth-store"],
                })],
            },
            &planner(),
        )
        .await
        .unwrap();
    let items: IndexMap<String, String> = registered.items.into_iter().map(|item| (item.slug, item.id)).collect();
    let done = WorkItemChanges {
        status: Some(WorkItemStatus::Done),
        ..WorkItemChanges::default()
    };
    plan.update_work_item(&items["auth-spike"], done, &planner())
        .await
        .unwrap();
    let billing = plan
        .ensure_plan(plan_named("billing", "req-2"), &planner())
        .await
        .unwrap();
    let invoices = RegisterInput {
        request_id: "req-2".to_owned(),
        items: vec![json!({ "slug": "invoices", "title": "Send invoices" })],
        ..RegisterInput::default()
    };
    plan.register_work_items(&billing.id, invoices, &planner())
        .await
        .unwrap();
    let plans = Plans {
        sso: sso.id,
        billing: billing.id,
    };
    (plans, items)
}
