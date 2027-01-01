//! `operator.preflight`: a launch is checked as its admission checks it, and nothing is admitted. Beside
//! it, the choices a launch has and the provenance of one that was made.
//! From packages/daemon/test/operator-request-preflight.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use futures_util::TryStreamExt as _;
use orrery_admission::capabilities::capability_refusal;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions,
};
use orrery_admission::launch::LaunchCheck;
use orrery_auth::principal::{Grant, Permission, Principal, PrincipalKind, ResourceScope, RunScope};
use orrery_base::{Json, LocalBoxFuture, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::{AgentHost, AgentRegistry, AgentRegistryConfig, AgentSession, OpenSessionOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::{TemplateRegistry, parse_prompt_template};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::capabilities::CapabilityIssue;
use orrery_model::{OrreryConfig, OrreryEventInput, WorkflowDefinition, Workspace};
use orrery_protocol::generated::operator_reads::{
    OperatorDiscoveryProtocol, OperatorPageParams, OperatorPreflightResult,
};
use orrery_protocol::operator_reads::OperatorCollection;
use orrery_protocol::wire_error;
use orrery_reads::operator_read_model::{
    OperatorCollections, OperatorReadModel, OperatorReadOptions, event_snapshot, open_collection,
    operator_generation_collections,
};
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider};
use orrery_schema::Parse as _;
use orrery_store::*;
use orrery_testkit::agents::ScriptedHost;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::event;

fn target() -> Json {
    json!({
        "workspaceId": "a05d4634-3cb0-451c-b0ba-6255ac03bf89",
        "instanceId": "030ed95f-f03c-49c0-a3ae-8c932c508311",
    })
}

fn holding(permissions: &[Permission]) -> Principal {
    Principal {
        id: "operator".into(),
        kind: PrincipalKind::Credential,
        credential_id: Some("credential".into()),
        scope: ResourceScope {
            runs: RunScope::All,
            workflows: Grant::All,
            plans: None,
        },
        permissions: permissions.iter().copied().collect(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn principal() -> Principal {
    holding(&[Permission::RunsStart, Permission::ConfigRead, Permission::WorkflowsRead])
}

/// The same caller, limited to its own runs of the workflow `program`.
fn of_program(principal: Principal) -> Principal {
    let scope = ResourceScope {
        runs: RunScope::Owned,
        workflows: Grant::Only(vec!["program".into()]),
        plans: None,
    };
    Principal { scope, ..principal }
}

fn draft() -> Json {
    json!({ "title": "Build feature", "body": "PRIVATE-DRAFT" })
}

/// What was written, by the names the TypeScript has for it.
type Writes = Rc<RefCell<Vec<&'static str>>>;

/// An execution store that says when a generation or a run's inputs are put into it.
struct Execution(InMemoryExecutionStore, Writes);

#[async_trait(?Send)]
impl ExecutionStore for Execution {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        self.0.observer()
    }
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.0.retry_snapshots()
    }
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.0.get_generation(id).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.1.borrow_mut().push("putGeneration");
        self.0.put_generation(id, snapshot).await
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.0.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.1.borrow_mut().push("putInputs");
        self.0.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.0.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.0.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.0.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.0.put_payload(r#ref, input).await
    }
}

/// A workflow store that says when a definition is put into it, and counts the reads. Capturing a launch
/// of a workflow that the generation has always reads the recorded version, so the reads tell of captures.
struct Workflows {
    store: InMemoryWorkflowVersionStore,
    writes: Writes,
    reads: Cell<usize>,
}

#[async_trait(?Send)]
impl WorkflowVersionStore for Workflows {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        self.reads.set(self.reads.get() + 1);
        self.store.get(id, version).await
    }
    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        self.writes.borrow_mut().push("putWorkflow");
        self.store.put(def).await
    }
    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        self.store.versions(id).await
    }
}

struct Provider(Writes);

#[async_trait(?Send)]
impl WorkspaceProvider for Provider {
    fn name(&self) -> &str {
        "test"
    }
    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        self.0.borrow_mut().push("provision");
        from_value(json!({ "hostId": "local", "cwd": "/PRIVATE-WORKSPACE" })).map_err(OrreryError::foreign)
    }
}

/// A preflight must never contact an agent.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        unreachable!("a preflight opens no agent")
    }
}

/// The orchestrator's own admission, and what it was asked.
struct Admission {
    orchestrator: Weak<dyn orrery_run::orchestrator::Orchestrator>,
    writes: Writes,
    checked: RefCell<Vec<StartRunOptions>>,
    /// Happens once, between the orchestrator's next check and its answer.
    after_check: RefCell<Option<LocalBoxFuture<'static, Result<()>>>>,
}

#[async_trait(?Send)]
impl GenerationAdmission for Admission {
    async fn validate_start_run(
        &self,
        options: StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<LaunchCheck> {
        self.checked.borrow_mut().push(options.clone());
        let checked = self.orchestrator.validate_start_run(options, generation).await?;
        let after = self.after_check.take();
        if let Some(after) = after {
            after.await?;
        }
        Ok(checked)
    }
    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        self.writes.borrow_mut().push("startRun");
        self.orchestrator.start_run(options, generation).await
    }
}

/// What a fixture's configuration and program workflow are.
struct Setup {
    schema: bool,
    model_declarations: bool,
    second_root_agent: bool,
    item_workflow: &'static str,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            schema: true,
            model_declarations: true,
            second_root_agent: false,
            item_workflow: "item",
        }
    }
}

impl Setup {
    fn config(&self) -> OrreryConfig {
        let models = |agent: &str| match self.model_declarations {
            true => json!([{ "id": format!("{agent}-model"), "name": format!("{} model", agent.to_uppercase()) }]),
            false => json!([]),
        };
        let config = json!({
            "program": { "workflow": "program", "itemWorkflow": self.item_workflow },
            "agents": [
                {
                    "id": "a",
                    "command": "/PRIVATE-COMMAND",
                    "roles": ["decomposer", "builder"],
                    "models": models("a"),
                    "env": { "TOKEN": "PRIVATE-CREDENTIAL" },
                },
                { "id": "b", "command": "/PRIVATE-COMMAND", "models": models("b"), "defaultModel": "b-model" },
            ],
            "roles": { "decomposer": "a" },
        });
        parse_orrery_config(&config).unwrap()
    }

    fn program(&self) -> WorkflowDefinition {
        let mut program = json!({
            "id": "program",
            "name": "Program",
            "version": "1",
            "start": "start",
            "nodes": {
                "start": { "type": "start" },
                "decompose": { "type": "agent", "agent": { "role": "decomposer" }, "template": "program/decompose" },
                "end": { "type": "end" },
            },
            "edges": [{ "from": "start", "to": "decompose" }, { "from": "decompose", "to": "end" }],
        });
        if self.second_root_agent {
            program["nodes"]["review"] = json!({ "type": "agent", "agent": "a", "template": "program/decompose" });
            program["edges"] = json!([
                { "from": "start", "to": "decompose" },
                { "from": "decompose", "to": "review" },
                { "from": "review", "to": "end" },
            ]);
        }
        if self.schema {
            program["inputSchema"] = input_schema();
        }
        WorkflowDefinition::parse(&program).unwrap()
    }
}

fn input_schema() -> Json {
    json!({
        "unknown": "reject",
        "fields": {
            "request": {
                "type": "object",
                "required": true,
                "properties": {
                    "title": { "type": "string", "required": true },
                    "body": { "type": "string", "required": true },
                },
            },
            "itemWorkflow": { "type": "string", "required": true },
            "token": { "type": "string", "sensitive": true, "default": "PRIVATE-DEFAULT" },
            "publicDefault": { "type": "string", "default": "public", "enum": ["public"] },
            "credentialRepeat": { "type": "string", "default": "PRIVATE-CREDENTIAL", "enum": ["PRIVATE-CREDENTIAL"] },
            "credentialObject": {
                "type": "object",
                "default": { "value": "PRIVATE-CREDENTIAL" },
                "properties": { "value": { "type": "string", "enum": ["PRIVATE-CREDENTIAL"] } },
            },
        },
    })
}

fn item() -> WorkflowDefinition {
    let item = json!({
        "id": "item",
        "name": "Item",
        "version": "1",
        "start": "start",
        "nodes": { "start": { "type": "start" }, "end": { "type": "end" } },
        "edges": [{ "from": "start", "to": "end" }],
    });
    WorkflowDefinition::parse(&item).unwrap()
}

fn agents_of(config: &OrreryConfig) -> Rc<AgentRegistry> {
    let config = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let host = |_| -> Rc<dyn AgentHost> { ScriptedHost::new(async |_| {}) };
    Rc::new(AgentRegistry::from_config(config, system_clock(), None, host).unwrap())
}

/// A model whose caller is `principal` as it is at each check.
fn model(
    principal: &Rc<RefCell<Principal>>,
    collections: OperatorCollections,
    operations: &'static [&'static str],
    generations: Option<Rc<ConfigurationGenerations>>,
) -> OperatorReadModel {
    let principal = principal.clone();
    OperatorReadModel::new(OperatorReadOptions {
        collections,
        generations,
        ..OperatorReadOptions::new(
            from_value(target()).unwrap(),
            "test",
            OperatorDiscoveryProtocol { major: 1, minor: 10 },
            Rc::new(move || {
                let principal = principal.borrow().clone();
                Box::pin(async move { Ok(principal) })
            }),
            Rc::new(|_, _| Box::pin(async { Ok(true) })),
            Rc::new(|_| operations.iter().map(|&name| name.to_owned()).collect()),
        )
    })
    .unwrap()
}

struct Fixture {
    model: OperatorReadModel,
    generations: Rc<ConfigurationGenerations>,
    stores: Stores,
    config: OrreryConfig,
    admission: Rc<Admission>,
    workflows: Rc<Workflows>,
    /// What was written since the configuration was activated.
    writes: Writes,
    principal: Rc<RefCell<Principal>>,
    /// The admission holds it weakly.
    _orchestrator: Rc<Orchestrator>,
}

impl Fixture {
    async fn new() -> Fixture {
        Self::with(Setup::default()).await
    }

    async fn with(setup: Setup) -> Fixture {
        let config = setup.config();
        let definitions = vec![setup.program(), item()];
        let templates = ["program/decompose", "focused/program/decompose"]
            .map(|id| parse_prompt_template(&format!("---\nid: {id}\n---\nPRIVATE-PROMPT"), None).unwrap());
        let assets = GenerationAssets {
            workflows: definitions.clone(),
            templates: templates.into(),
            ..GenerationAssets::default()
        };

        let writes = Writes::default();
        let execution: Rc<dyn ExecutionStore> = Rc::new(Execution(InMemoryExecutionStore::new(), writes.clone()));
        let workflows = Rc::new(Workflows {
            store: InMemoryWorkflowVersionStore::new(),
            writes: writes.clone(),
            reads: Cell::default(),
        });
        let events = ProtectedEventStore::new(
            Rc::new(InMemoryEventStore::default()),
            execution.clone(),
            Some(workflows.clone()),
        );
        let stores = Stores {
            events: Rc::new(events),
            execution: execution.clone(),
            workflows: workflows.clone(),
            ..memory_stores(None)
        };

        let mut registered = WorkflowRegistry::default();
        for definition in definitions {
            registered.register(definition);
        }
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            workspace_provider: Some(Rc::new(Provider(writes.clone()))),
            ..OrchestratorOptions::new(
                stores.clone(),
                agents_of(&config),
                Rc::new(registered),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoAgents),
            )
        });
        let weak: Weak<Orchestrator> = Rc::downgrade(&orchestrator);
        let admission = Rc::new(Admission {
            orchestrator: weak,
            writes: writes.clone(),
            checked: RefCell::default(),
            after_check: RefCell::default(),
        });
        let options = GenerationOptions {
            store: Rc::new(execution),
            workflows: workflows.clone(),
            load_assets: Rc::new(move |_| {
                let assets = assets.clone();
                Box::pin(async move { Ok(assets) })
            }),
            admission: admission.clone(),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let generations = ConfigurationGenerations::boot(options, &config, "saved", None).await;
        let generations = Rc::new(generations.unwrap());
        orchestrator.generations.set(Some(generations.clone()));
        assert_eq!(writes.take(), ["putGeneration"]);
        workflows.reads.set(0);

        let principal = Rc::new(RefCell::new(principal()));
        let collections = operator_generation_collections(&generations);
        let operations = &["operator.preflight", "operator.page"];
        Fixture {
            model: model(&principal, collections, operations, Some(generations.clone())),
            generations,
            stores,
            config,
            admission,
            workflows,
            writes,
            principal,
            _orchestrator: orchestrator,
        }
    }

    async fn preflight(&self, purpose: &str, more: Json) -> Result<Json> {
        let mut asked = json!({ "target": target(), "purpose": purpose });
        for (name, value) in more.as_object().unwrap() {
            asked[name] = value.clone();
        }
        Ok(to_value(&self.model.preflight(&asked).await?))
    }

    /// A preflight of the draft as a Request.
    async fn request(&self, more: Json) -> Result<Json> {
        let mut asked = more;
        asked["request"] = draft();
        self.preflight("request", asked).await
    }

    fn after_check(&self, work: impl Future<Output = Result<()>> + 'static) {
        self.admission.after_check.replace(Some(Box::pin(work)));
    }

    /// How many launches the orchestrator was asked to check.
    fn checks(&self) -> usize {
        self.admission.checked.borrow().len()
    }

    #[track_caller]
    fn assert_nothing_written(&self) {
        assert_eq!(*self.writes.borrow(), [""; 0]);
    }

    async fn assert_nothing_admitted(&self) {
        assert_eq!(self.stores.events.list_runs().await.unwrap(), [""; 0]);
        assert_eq!(self.stores.requests.list().await.unwrap(), []);
        assert_eq!(self.stores.work_items.list().await.unwrap(), []);
    }
}

fn code<T>(result: Result<T>) -> String {
    wire_error(&result.err().expect("a refusal")).code
}

#[track_caller]
fn assert_hides(shown: &Json, words: &[&str]) {
    let text = stringify(shown);
    for word in words {
        assert!(!text.contains(word), "{word} in {text}");
    }
}

/// Refused for this one field, whatever the message.
#[track_caller]
fn assert_refused_at(result: &Json, path: &str) {
    assert_includes(
        &result["validation"],
        json!({ "ok": false, "errors": [{ "path": path }] }),
    );
}

/// One of the page's rows has all of `expected`.
#[track_caller]
fn assert_has_row(page: &Json, expected: Json) {
    let expected = expected.as_object().unwrap();
    let has = |row: &Json| expected.iter().all(|(name, value)| row.get(name) == Some(value));
    assert!(rows(page).iter().any(has), "no {expected:?} in {page:#}");
}

fn rows(page: &Json) -> &Vec<Json> {
    page["items"].as_array().unwrap()
}

#[test]
fn validates_the_same_request_defaults_and_overrides_admission_receives_returns_effective_safe_selections_and_writes_no_admission_state()
 {
    local(async {
        let f = Fixture::new().await;
        let overrides = json!({
            "roles": { "decomposer": "b" },
            "model": { "b": "b-model" },
            "itemWorkflow": "item",
            "templatePack": "focused",
        });
        let result = f.request(json!({ "overrides": overrides })).await.unwrap();
        assert_eq!(
            result["validation"],
            json!({ "ok": true, "errors": [], "warnings": [] })
        );
        let revision = &result["selections"][0]["template"]["revision"];
        assert!(revision.is_string());
        let selection = json!({
            "nodeId": "decompose",
            "role": "decomposer",
            "agent": { "value": "b", "source": "run.overrides.roles" },
            "model": { "value": "b-model", "source": "run.overrides.model" },
            "template": {
                "value": "focused/program/decompose",
                "revision": revision,
                "source": "run.overrides.templatePack",
            },
            // No MCP servers or skills configured (#335): present and empty, so a reader can tell.
            "capabilities": { "mcpServers": [], "skills": [] },
        });
        assert_eq!(result["selections"], json!([selection]));
        assert_eq!(
            result["itemWorkflow"],
            json!({ "value": "item", "source": "run.overrides.itemWorkflow" })
        );
        assert_eq!(
            result["templatePack"],
            json!({ "value": "focused", "source": "run.overrides.templatePack" })
        );
        assert_eq!(
            result["inputSchema"]["fields"]["token"],
            json!({ "type": "string", "sensitive": true })
        );
        assert_eq!(f.checks(), 1);
        let vars = to_value(&f.admission.checked.borrow()[0].vars);
        let request = json!({
            "title": "Build feature",
            "body": "PRIVATE-DRAFT",
            "source": { "kind": "manual" },
            "labels": [],
            "status": "decomposing",
        });
        assert_includes(&vars, json!({ "itemWorkflow": "item", "request": request }));
        assert!(vars["request"]["id"].is_string());
        assert_hides(&result, &["PRIVATE", "host", "partials", "createdAt"]);
        f.assert_nothing_admitted().await;
        f.assert_nothing_written();
    });
}

#[test]
fn refuses_an_unavailable_declared_request_selection_before_admitting_work() {
    local(async {
        for (overrides, path) in [
            (json!({ "roles": { "decomposer": "missing" } }), "overrides.roles"),
            (json!({ "model": { "b": "a-model" } }), "overrides.model.b"),
            (json!({ "model": { "missing": "unknown" } }), "overrides.model.missing"),
            (json!({ "templatePack": "missing" }), "overrides.templatePack"),
            (json!({ "itemWorkflow": "missing" }), "overrides.itemWorkflow"),
        ] {
            let f = Fixture::new().await;
            let result = f.request(json!({ "overrides": overrides })).await.unwrap();
            assert_refused_at(&result, path);
            assert_eq!(result.get("selections"), None, "{path}");
            f.assert_nothing_written();
            assert_hides(&result, &["PRIVATE"]);
        }
    });
}

#[test]
fn checks_legacy_global_models_against_each_effective_agents_declared_choices_after_role_resolution() {
    local(async {
        let f = Fixture::new().await;
        for overrides in [
            json!({ "model": "a-model" }),
            json!({ "roles": { "decomposer": "b" }, "model": "b-model" }),
        ] {
            let result = f.request(json!({ "overrides": overrides })).await.unwrap();
            assert_eq!(result["validation"]["ok"], true, "{result:#}");
        }
        let overrides = json!({ "roles": { "decomposer": "b" }, "model": "a-model" });
        let bad = f.request(json!({ "overrides": overrides })).await.unwrap();
        assert_refused_at(&bad, "overrides.model");
        assert_eq!(bad.get("selections"), None);

        let multiple = Fixture::with(Setup {
            second_root_agent: true,
            ..Setup::default()
        })
        .await;
        let overrides = json!({ "roles": { "decomposer": "b" }, "model": "b-model" });
        let result = multiple.request(json!({ "overrides": overrides })).await.unwrap();
        assert_refused_at(&result, "overrides.model");

        let dynamic = Fixture::with(Setup {
            model_declarations: false,
            ..Setup::default()
        })
        .await;
        let overrides = json!({ "model": "runtime-discovered" });
        let result = dynamic.request(json!({ "overrides": overrides })).await.unwrap();
        assert_eq!(result["validation"]["ok"], true, "{result:#}");
        for f in [f, multiple, dynamic] {
            f.assert_nothing_written();
        }
    });
}

#[test]
fn refuses_an_unregistered_effective_request_item_workflow_at_its_path_without_echoing_its_value() {
    local(async {
        const MISSING: &str = "PRIVATE-MISSING-WORKFLOW";
        for (item_workflow, vars, path) in [
            (MISSING, json!({}), "program.itemWorkflow"),
            ("item", json!({ "itemWorkflow": MISSING }), "vars.itemWorkflow"),
        ] {
            let f = Fixture::with(Setup {
                item_workflow,
                ..Setup::default()
            })
            .await;
            let result = f.request(json!({ "vars": vars })).await.unwrap();
            assert_eq!(
                result["validation"],
                json!({
                    "ok": false,
                    "errors": [{ "path": path, "message": "selection is unavailable or invalid" }],
                    "warnings": [],
                })
            );
            assert_eq!(result.get("selections"), None, "{path}");
            assert_eq!(result.get("itemWorkflow"), None, "{path}");
            assert_hides(&result, &["PRIVATE"]);
            f.assert_nothing_written();
            f.assert_nothing_admitted().await;
        }
    });
}

#[test]
fn accepts_a_registered_caller_or_override_selection_ahead_of_an_unregistered_configured_item_workflow() {
    local(async {
        let f = Fixture::with(Setup {
            item_workflow: "PRIVATE-MISSING-WORKFLOW",
            ..Setup::default()
        })
        .await;
        for chosen_in in ["vars", "overrides"] {
            let result = f
                .request(json!({ chosen_in: { "itemWorkflow": "item" } }))
                .await
                .unwrap();
            assert_eq!(result["validation"]["ok"], true, "{result:#}");
            assert_eq!(result["itemWorkflow"]["value"], "item", "{chosen_in}");
        }
        f.assert_nothing_written();
    });
}

#[test]
fn marks_configured_secret_repeats_sensitive_and_omits_concealed_defaults_and_enums_at_every_depth() {
    local(async {
        let f = Fixture::new().await;
        let result = f.request(json!({})).await.unwrap();
        let fields = &result["inputSchema"]["fields"];
        assert_eq!(
            fields["publicDefault"],
            json!({ "type": "string", "default": "public", "enum": ["public"] })
        );
        assert_eq!(
            fields["credentialRepeat"],
            json!({ "type": "string", "sensitive": true })
        );
        assert_eq!(
            fields["credentialObject"],
            json!({
                "type": "object",
                "sensitive": true,
                "properties": { "value": { "type": "string", "sensitive": true } },
            })
        );
        assert_hides(&result["inputSchema"], &["PRIVATE", "[REDACTED]"]);
        assert_eq!(
            result["itemWorkflow"],
            json!({ "value": "item", "source": "config.program.itemWorkflow" })
        );
        let caller = f.request(json!({ "vars": { "itemWorkflow": "item" } })).await.unwrap();
        assert_eq!(
            caller["itemWorkflow"],
            json!({ "value": "item", "source": "caller.vars.itemWorkflow" })
        );
    });
}

#[test]
fn preserves_legacy_unknown_and_no_input_workflow_calls_and_confirms_the_absent_declaration() {
    local(async {
        let f = Fixture::with(Setup {
            schema: false,
            ..Setup::default()
        })
        .await;
        let asked = json!({ "workflowId": "item", "vars": { "unknown": "PRIVATE-VAR" } });
        let result = f.preflight("workflow", asked).await.unwrap();
        assert_eq!(result["validation"]["ok"], true, "{result:#}");
        assert_eq!(result.get("inputSchema"), Some(&Json::Null));
        assert_eq!(result["selections"], json!([]));
        // An answer that says nothing of the declaration is not one that says there is none.
        let silent = json!({
            "target": target(),
            "workflowId": "item",
            "workflowVersion": "1",
            "expectedWorkflowRevision": "revision",
            "expectedConfigGeneration": "generation",
            "validation": { "ok": true, "errors": [], "warnings": [] },
            "asOf": system_clock().iso_now(),
        });
        let silent = to_value(&OperatorPreflightResult::parse(&silent).unwrap());
        assert_eq!(silent.get("inputSchema"), None);
        assert_hides(&result, &["PRIVATE"]);
    });
}

#[test]
fn rejects_caller_request_and_correlation_vars_and_validates_the_real_draft_fields_without_echoing_values() {
    local(async {
        let f = Fixture::new().await;
        let correlation = "__orcaAdmissionId"; // rename-keep: persisted name kept on purpose
        let vars = json!({ "request": { "title": "PRIVATE-FAKE" }, correlation: "PRIVATE-FAKE" });
        let result = f.request(json!({ "vars": vars })).await.unwrap();
        assert_eq!(result["validation"]["ok"], false);
        let errors = result["validation"]["errors"].as_array().unwrap();
        for name in ["request", correlation] {
            let error = json!({ "path": format!("vars.{name}"), "message": "is supplied by Request submission" });
            assert!(errors.contains(&error), "no {error} in {errors:?}");
        }
        assert_eq!(f.checks(), 0);
        assert_hides(&result, &["PRIVATE"]);
        let missing = f.preflight("request", json!({})).await.unwrap();
        assert_refused_at(&missing, "vars.request");
    });
}

#[test]
fn checks_current_authority_and_selected_workflow_scope_before_diagnostics_or_launch_capture() {
    local(async {
        let f = Fixture::new().await;
        f.principal.replace(holding(&[]));
        let malformed = json!({ "overrides": { "unknown": "PRIVATE" } });
        assert_eq!(code(f.preflight("request", malformed).await), "AUTH_FORBIDDEN");
        f.principal.replace(of_program(principal()));
        let out_of_scope = json!({ "overrides": { "itemWorkflow": "item" } });
        assert_eq!(code(f.request(out_of_scope).await), "WORKFLOW_NOT_FOUND");
        assert_eq!(f.workflows.reads.get(), 0);
        // The configured item workflow is known only once the launch is captured.
        assert_eq!(code(f.request(json!({})).await), "WORKFLOW_NOT_FOUND");
        assert_eq!(f.workflows.reads.get(), 1);
        assert_eq!(f.checks(), 0);
    });
}

#[test]
fn withholds_detailed_choice_provenance_without_config_read_and_detects_its_revocation_during_validation() {
    local(async {
        let f = Fixture::new().await;
        let without_config = || holding(&[Permission::RunsStart, Permission::WorkflowsRead]);
        f.principal.replace(without_config());
        let allowed = f.request(json!({})).await.unwrap();
        assert_eq!(allowed["validation"]["ok"], true, "{allowed:#}");
        for detail in ["selections", "itemWorkflow", "templatePack"] {
            assert_eq!(allowed.get(detail), None, "{detail}");
        }
        f.principal.replace(principal());
        let caller = f.principal.clone();
        f.after_check(async move {
            caller.replace(without_config());
            Ok(())
        });
        assert_eq!(code(f.request(json!({})).await), "AUTH_FORBIDDEN");
    });
}

/// #335
#[test]
fn reports_a_step_whose_mcp_servers_or_skills_do_not_resolve_under_their_own_fields() {
    local(async {
        let f = Fixture::new().await;
        let issue = CapabilityIssue {
            path: "workflow.nodes.decompose.capabilities.mcpServers.enable[0]".into(),
            message: "this node cannot turn on MCP server 'db': agent 'a' is not permitted to use it".into(),
        };
        let refusal = capability_refusal("decompose", std::slice::from_ref(&issue));
        f.after_check(async move { Err(refusal) });
        let result = f.request(json!({})).await.unwrap();
        assert_eq!(
            result["validation"],
            json!({ "ok": false, "errors": [issue], "warnings": [] })
        );
        assert_eq!(result.get("selections"), None);
        f.assert_nothing_admitted().await;
    });
}

#[test]
fn refuses_request_overrides_for_a_direct_workflow_launch_whose_admission_contract_cannot_carry_them() {
    local(async {
        let f = Fixture::new().await;
        let asked = json!({ "workflowId": "item", "overrides": { "itemWorkflow": "item" } });
        assert_eq!(code(f.preflight("workflow", asked).await), "PROTOCOL_MESSAGE");
        assert_eq!(f.checks(), 0);
    });
}

#[test]
fn guards_exact_workflow_and_generation_identity_and_refuses_a_generation_changed_during_validation() {
    local(async {
        let f = Fixture::new().await;
        for (expected, refusal) in [
            ("expectedConfigGeneration", "CONFIG_STALE"),
            ("expectedWorkflowRevision", "WORKFLOW_INVALID"),
        ] {
            assert_eq!(code(f.request(json!({ expected: "stale" })).await), refusal);
        }
        let generations = f.generations.clone();
        let mut next = to_value(&f.config);
        next["roles"] = json!({ "decomposer": "b" });
        f.after_check(async move {
            let active = generations.current().snapshot.id.clone();
            let unchanged = || -> LocalBoxFuture<'static, Result<()>> { Box::pin(async { Ok(()) }) };
            let applied = generations.apply(Some(&next), "next", &active, false, &unchanged);
            applied.await.map(drop)
        });
        assert_eq!(code(f.request(json!({})).await), "CONFIG_STALE");
        assert_eq!(f.checks(), 1);
        // The new generation, and no run.
        assert_eq!(*f.writes.borrow(), ["putGeneration"]);
    });
}

#[test]
fn projects_coherent_pack_and_item_workflow_choices_and_implicit_roles_without_executable_fields() {
    local(async {
        let f = Fixture::new().await;
        let params = json!({ "target": target(), "collection": "choices", "limit": 100 });
        let result = to_value(&f.model.page(&params).await.unwrap());
        for row in [
            json!({ "kind": "role", "id": "builder", "agentId": "a", "source": "agent.roles" }),
            json!({ "kind": "template-pack", "templatePack": "focused" }),
            json!({ "kind": "item-workflow", "workflowId": "item", "source": "configuration" }),
        ] {
            assert_has_row(&result, row);
        }
        let revision = &result["revision"];
        assert!(rows(&result).iter().all(|row| row["configGeneration"] == *revision));
        assert_hides(&result, &["PRIVATE", "body", "command", "env", "workspaceRoot"]);

        let collections = operator_generation_collections(&f.generations);
        let choices = &collections[&OperatorCollection::Choices];
        let params = OperatorPageParams::parse(&params).unwrap();
        let source = choices(params, of_program(principal())).await.unwrap();
        let rows: Vec<_> = source.rows.try_collect().await.unwrap();
        let of_items = rows.iter().filter(|row| row.kind == "item-workflow");
        let of_items: Vec<_> = of_items.map(|row| row.workflow_id.as_deref()).collect();
        assert_eq!(of_items, [Some("program")]);
    });
}

#[test]
fn projects_persisted_item_workflow_dispatch_defaults_and_template_pack_provenance_with_workflow_scope() {
    local(async {
        let events: Rc<dyn EventStore> = Rc::new(InMemoryEventStore::default());
        let created = json!({
            "workflowId": "program",
            "workflowVersion": "1",
            "vars": { "token": "PRIVATE" },
            "workspace": { "hostId": "local", "cwd": "/PRIVATE" },
            "provenance": {
                "configGeneration": "generation",
                "workflow": { "id": "program", "version": "1", "revision": "revision" },
                "inputs": [],
                "selections": [],
                "itemWorkflow": { "value": "item", "source": "run.overrides.itemWorkflow" },
                "templatePack": { "value": "focused", "source": "run.overrides.templatePack" },
            },
        });
        events.append(event("run", "run.created", created)).await.unwrap();
        let reader = || holding(&[Permission::RunsRead]);
        let caller = Rc::new(RefCell::new(reader()));
        let provenance = open_collection(move |params, _| {
            let events = events.clone();
            async move { event_snapshot(events, &params).await }
        });
        let collections = OperatorCollections::from([(OperatorCollection::Provenance, provenance)]);
        let model = model(&caller, collections, &["operator.page"], None);
        let params = json!({ "target": target(), "collection": "provenance", "runId": "run", "limit": 100 });
        let page = async || to_value(&model.page(&params).await.unwrap());

        let result = page().await;
        assert_has_row(
            &result,
            json!({
                "kind": "item-workflow-default",
                "workflowId": "item",
                "source": "run.overrides.itemWorkflow",
                "configGeneration": "generation",
            }),
        );
        assert_has_row(
            &result,
            json!({
                "kind": "template-pack-selection",
                "templatePack": "focused",
                "source": "run.overrides.templatePack",
                "configGeneration": "generation",
            }),
        );
        assert_hides(&result, &["PRIVATE"]);

        caller.replace(of_program(reader()));
        let scoped = page().await;
        let has = |kind: &str| rows(&scoped).iter().any(|row| row["kind"] == kind);
        assert!(!has("item-workflow-default"));
        assert!(has("template-pack-selection"));
    });
}
