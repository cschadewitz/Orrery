//! Operator read bounds, current authority, safe projections and preflight invariants. From
//! packages/daemon/test/mcp-operator-reads.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::StreamExt as _;
use futures_util::stream;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions,
};
use orrery_admission::launch::{LaunchCheck, LaunchSelection, Launches as _};
use orrery_auth::principal::{Grant, Permission, Principal, PrincipalKind, ResourceScope, RunScope};
use orrery_base::{Json, LocalBoxFuture, Result, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::workflow::workflow_revision;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_js::string::byte_len;
use orrery_model::WorkflowDefinition;
use orrery_protocol::generated::artifacts::ArtifactsGetResult;
use orrery_protocol::generated::config::{ConfigGenerationStatus, ConfigGenerationStatusState};
use orrery_protocol::generated::live_input::{LiveDecisionTarget, LiveInputViewState};
use orrery_protocol::operator_reads::{
    OPERATOR_QUESTION_IN_APP, OPERATOR_ROW_BYTES, OperatorCollection, OperatorDiscoveryProtocol, OperatorRow,
};
use orrery_protocol::{OperatorTarget, wire_error};
use orrery_reads::operator_read_model::{
    AllowsRun, ArtifactReads, EventCollections, LiveInputs, OperatorCollections, OperatorReadModel,
    OperatorReadOptions, OperatorRows, OperatorSnapshot, event_snapshot, listed_rows, open_collection,
    operator_event_collections, workflow_rows,
};
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::StartRunOptions;
use orrery_schema::Parse as _;
use orrery_store::{
    EventRange, EventStore, ExecutionStore, InMemoryEventStore, InMemoryExecutionStore, InMemoryWorkflowVersionStore,
    WorkflowVersionStore as _,
};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::{Watched, event};

pub fn target() -> OperatorTarget {
    OperatorTarget {
        workspace_id: "a05d4634-3cb0-451c-b0ba-6255ac03bf89".to_owned(),
        instance_id: "030ed95f-f03c-49c0-a3ae-8c932c508311".to_owned(),
    }
}

/// Someone with a verified credential.
pub fn credential(id: &str, runs: RunScope, permissions: &[Permission]) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("{id}-credential")),
        scope: ResourceScope {
            runs,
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

fn operator_with(permissions: &[Permission]) -> Principal {
    credential("operator", RunScope::All, permissions)
}

fn owner() -> Principal {
    use Permission::{ArtifactsRead, ConfigRead, PlanRead, RunsRead, RunsStart, WorkflowsRead};
    operator_with(&[RunsRead, ArtifactsRead, WorkflowsRead, RunsStart, ConfigRead, PlanRead])
}

/// Whoever calls. A test changes them between two calls, or during one.
#[derive(Clone)]
pub struct Caller(Rc<RefCell<Principal>>);

impl Caller {
    pub fn new(principal: Principal) -> Self {
        Caller(Rc::new(RefCell::new(principal)))
    }

    fn becomes(&self, principal: Principal) {
        self.0.replace(principal);
    }

    fn is_revoked(&self) {
        self.0.borrow_mut().permissions.clear();
    }
}

/// `base` with the fields of `more` set.
pub fn with(mut base: Json, more: Json) -> Json {
    for (name, value) in more.as_object().unwrap() {
        base[name] = value.clone();
    }
    base
}

fn params(more: Json) -> Json {
    let base = json!({ "target": target(), "collection": "events", "runId": "run", "limit": 50 });
    with(base, more)
}

pub async fn page(model: &OperatorReadModel, params: Json) -> Result<Json> {
    Ok(to_value(&model.page(&params).await?))
}

pub fn ids(page: &Json) -> Vec<&str> {
    let rows = page["items"].as_array().unwrap();
    rows.iter().map(|row| row["id"].as_str().unwrap()).collect()
}

pub fn code<T>(result: Result<T>) -> String {
    let Err(error) = result else {
        panic!("expected a refusal")
    };
    wire_error(&error).code
}

#[track_caller]
fn assert_leaves_out(shown: &Json, words: &[&str]) {
    let text = stringify(shown);
    for word in words {
        assert!(!text.contains(word), "'{word}' in {text}");
    }
}

/// Every run but `hidden`.
fn allows_run() -> AllowsRun {
    Rc::new(|_, run_id| {
        let allowed = run_id != "hidden";
        Box::pin(async move { Ok(allowed) })
    })
}

pub fn options(caller: &Caller, collections: OperatorCollections) -> OperatorReadOptions {
    let caller = caller.clone();
    let current = Rc::new(move || {
        let principal = caller.0.borrow().clone();
        Box::pin(async move { Ok(principal) }) as LocalBoxFuture<_>
    });
    let operations = Rc::new(|_: &Principal| vec!["operator.discover".to_owned(), "operator.page".to_owned()]);
    let protocol = OperatorDiscoveryProtocol { major: 1, minor: 10 };
    OperatorReadOptions {
        collections,
        ..OperatorReadOptions::new(target(), "test", protocol, current, allows_run(), operations)
    }
}

fn model(caller: &Caller, collections: OperatorCollections) -> OperatorReadModel {
    OperatorReadModel::new(options(caller, collections)).unwrap()
}

/// A model for the owner, with what `change` sets in its options.
fn model_with(change: impl FnOnce(&mut OperatorReadOptions)) -> OperatorReadModel {
    let mut options = options(&Caller::new(owner()), OperatorCollections::new());
    change(&mut options);
    OperatorReadModel::new(options).unwrap()
}

/// Events that are read at revision 1. `now` is their revision once they have been read.
fn events_with(now: &'static str, rows: impl Fn() -> OperatorRows + 'static) -> OperatorCollections {
    let open = open_collection(move |_, _| {
        let snapshot = OperatorSnapshot::new("1", rows(), move || async move { Ok(now.to_owned()) });
        async move { Ok(snapshot) }
    });
    OperatorCollections::from([(OperatorCollection::Events, open)])
}

/// A model of fixed events, whose revision a test can change.
struct Fixture {
    model: OperatorReadModel,
    caller: Caller,
    revision: Rc<Cell<&'static str>>,
    opened: Rc<Cell<usize>>,
}

fn fixture(rows: Json) -> Fixture {
    let rows: Vec<OperatorRow> = from_value(rows).unwrap();
    let caller = Caller::new(owner());
    let revision = Rc::new(Cell::new("1"));
    let opened = Rc::new(Cell::new(0));
    let open = {
        let (revision, opened) = (revision.clone(), opened.clone());
        open_collection(move |_, _| {
            opened.set(opened.get() + 1);
            let now = revision.clone();
            let snapshot = OperatorSnapshot::new(revision.get(), listed_rows(rows.clone()), move || {
                let now = now.get().to_owned();
                async move { Ok(now) }
            });
            async move { Ok(snapshot) }
        })
    };
    let collections = OperatorCollections::from([(OperatorCollection::Events, open)]);
    Fixture {
        model: model(&caller, collections),
        caller,
        revision,
        opened,
    }
}

/// A store with the start of `run`, and then these events of it.
async fn run_with(events: impl IntoIterator<Item = (&str, Json)>) -> Rc<dyn EventStore> {
    let store = InMemoryEventStore::default();
    let created = json!({
        "workflowId": "wf",
        "workflowVersion": "1",
        "vars": { "secret": "PRIVATE" },
        "workspace": { "hostId": "local", "cwd": "/secret" },
    });
    store.append(event("run", "run.created", created)).await.unwrap();
    for (kind, payload) in events {
        store.append(event("run", kind, payload)).await.unwrap();
    }
    Rc::new(store)
}

fn events_of(events: Rc<dyn EventStore>) -> OperatorCollections {
    let open = open_collection(move |params, _| {
        let events = events.clone();
        async move { event_snapshot(events, &params).await }
    });
    OperatorCollections::from([(OperatorCollection::Events, open)])
}

/// The open inputs of `run`, as someone who may only read runs sees them.
async fn inputs(events: &Rc<dyn EventStore>, live: Option<Rc<dyn LiveInputs>>) -> Json {
    let collections = operator_event_collections(EventCollections {
        events: events.clone(),
        leases: None,
        allows_run: allows_run(),
        live,
    });
    let model = model(&Caller::new(operator_with(&[Permission::RunsRead])), collections);
    page(&model, params(json!({ "collection": "inputs" }))).await.unwrap()
}

/// Every live question is still waiting for its answer.
struct Pending;

impl LiveInputs for Pending {
    fn state(&self, _: &LiveDecisionTarget) -> LiveInputViewState {
        LiveInputViewState::Pending
    }

    fn revision(&self) -> String {
        "1".to_owned()
    }
}

fn workflow(more: Json) -> WorkflowDefinition {
    let base = json!({
        "id": "wf",
        "name": "Workflow",
        "version": "1",
        "start": "start",
        "nodes": { "start": { "type": "start" }, "end": { "type": "end" } },
        "edges": [{ "from": "start", "to": "end" }],
    });
    WorkflowDefinition::parse(&with(base, more)).unwrap()
}

/// It accepts every launch, and nothing here may start one.
#[derive(Default)]
struct Admission {
    validated: Cell<usize>,
}

#[async_trait(?Send)]
impl GenerationAdmission for Admission {
    async fn validate_start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<LaunchCheck> {
        self.validated.set(self.validated.get() + 1);
        Ok(LaunchCheck::default())
    }

    async fn start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<String> {
        panic!("a preflight started a run")
    }
}

/// Generations whose one active workflow is `active`, over the versions in `stored`.
async fn generations(
    active: WorkflowDefinition,
    stored: InMemoryWorkflowVersionStore,
    admission: Rc<Admission>,
) -> Rc<ConfigurationGenerations> {
    let execution: Rc<dyn ExecutionStore> = Rc::new(InMemoryExecutionStore::new());
    let options = GenerationOptions {
        store: Rc::new(execution),
        workflows: Rc::new(stored),
        load_assets: Rc::new(move |_| {
            let assets = GenerationAssets {
                workflows: vec![active.clone()],
                ..GenerationAssets::default()
            };
            Box::pin(async move { Ok(assets) })
        }),
        admission,
        validate_custom_node: None,
        node_types: None,
        restore_plugin_executors: None,
    };
    let config = parse_orrery_config(&json!({})).unwrap();
    let booted = ConfigurationGenerations::boot(options, &config, "saved", None).await;
    Rc::new(booted.unwrap())
}

// A row's type has no place for a field that the schema does not know, so none is given here.
#[test]
fn pages_visible_rows_and_strips_hidden_links_and_unauthorized_associations_before_sizing() {
    local(async {
        let f = fixture(json!([
            { "id": "hidden-row", "kind": "event", "runId": "hidden" },
            {
                "id": "visible",
                "kind": "event",
                "runId": "run",
                "childRunId": "hidden",
                "requestId": "secret-request",
                "text": "readable",
            },
            { "id": "last", "kind": "event", "runId": "run" },
        ]));
        f.caller.becomes(operator_with(&[Permission::RunsRead]));
        let first = page(&f.model, params(json!({ "limit": 1 }))).await.unwrap();
        assert_eq!(
            first["items"],
            json!([{ "id": "visible", "kind": "event", "runId": "run", "text": "readable" }])
        );
        let cursor = first["nextCursor"].as_str().unwrap();
        assert!(!cursor.is_empty());
        let next = params(json!({ "cursor": cursor, "limit": 1 }));
        let next = page(&f.model, next).await.unwrap();
        assert_eq!(ids(&next), ["last"]);
        assert_eq!(next.get("nextCursor"), None);
        assert_leaves_out(&first, &["secret"]);
    });
}

#[test]
fn rejects_forged_wrong_filter_wrong_principal_changed_revision_and_restart_cursors_without_hidden_data() {
    local(async {
        let rows = json!([{ "id": "1", "kind": "event" }, { "id": "2", "kind": "event" }]);
        let f = fixture(rows.clone());
        let first = page(&f.model, params(json!({ "limit": 1 }))).await.unwrap();
        let cursor = first["nextCursor"].as_str().unwrap();
        let restarts = async |model: &OperatorReadModel, more: Json| {
            let page = page(model, params(more)).await.unwrap();
            assert_eq!(page["items"], json!([]));
            page["restartRequired"] == true
        };
        for forged in ["tampered".to_owned(), format!("{cursor}x"), format!("{cursor}.extra")] {
            assert!(restarts(&f.model, json!({ "cursor": forged })).await, "{forged}");
        }
        let other_filter = json!({ "cursor": cursor, "stepRunId": "different" });
        assert!(restarts(&f.model, other_filter).await);
        let given = json!({ "cursor": cursor });
        f.caller.becomes(Principal {
            id: "another".to_owned(),
            ..owner()
        });
        assert!(restarts(&f.model, given.clone()).await);
        f.caller.becomes(owner());
        f.revision.set("2");
        assert!(restarts(&f.model, given.clone()).await);
        assert!(restarts(&fixture(rows).model, given).await);
    });
}

#[test]
fn checks_authority_before_parameter_diagnostics_or_opening_a_collection() {
    local(async {
        let f = fixture(json!([]));
        f.caller.is_revoked();
        let refused = page(&f.model, params(json!({ "limit": 500 }))).await;
        assert_eq!(code(refused), "AUTH_FORBIDDEN");
        assert_eq!(f.opened.get(), 0);
    });
}

#[test]
fn refuses_anonymous_compatibility_wrong_targets_hidden_runs_and_missing_scoped_run_ids() {
    local(async {
        let f = fixture(json!([]));
        let hidden = params(json!({ "runId": "hidden" }));
        assert_eq!(code(page(&f.model, hidden).await), "RUN_NOT_FOUND");
        let elsewhere = OperatorTarget {
            instance_id: "5f0c6f0e-6f3a-4a52-9d53-0b1f6d1c2a77".to_owned(),
            ..target()
        };
        let elsewhere = params(json!({ "target": elsewhere }));
        assert_eq!(code(page(&f.model, elsewhere).await), "RUN_STATE");
        let mut of_no_run = params(json!({}));
        of_no_run.as_object_mut().unwrap().remove("runId");
        assert_eq!(code(page(&f.model, of_no_run).await), "PROTOCOL_MESSAGE");
        f.caller.becomes(Principal {
            kind: PrincipalKind::Local,
            ..owner()
        });
        assert_eq!(code(f.model.discover().await), "AUTH_REQUIRED");
    });
}

#[test]
fn summarizes_oversized_items_while_retaining_a_stable_authorized_drill_down_id() {
    local(async {
        let text = "\\\"".repeat(50_000);
        let f = fixture(json!([{ "id": "big", "kind": "event", "runId": "run", "text": text }]));
        assert_eq!(
            page(&f.model, params(json!({}))).await.unwrap()["items"],
            json!([{ "id": "big", "kind": "event", "runId": "run", "omitted": ["oversized-item"] }])
        );
    });
}

#[test]
fn invalidates_a_page_that_changes_while_being_read() {
    local(async {
        let rows = || listed_rows([OperatorRow::new("1".to_owned(), "event".to_owned())]);
        let model = model(&Caller::new(owner()), events_with("2", rows));
        let page = page(&model, params(json!({}))).await.unwrap();
        assert_includes(&page, json!({ "items": [], "restartRequired": true }));
    });
}

// The status has no place for the configuration itself, so only the paths could show here.
#[test]
fn projects_only_config_status_never_raw_configuration_or_restart_paths() {
    local(async {
        let status = ConfigGenerationStatus {
            active_generation: "generation".to_owned(),
            active_revision: "old".to_owned(),
            saved_revision: "new".to_owned(),
            state: ConfigGenerationStatusState::Pending,
            restart_required: vec!["/private/path".to_owned()],
        };
        let model = model_with(|options| {
            options.config_status = Some(Rc::new(move || {
                let status = status.clone();
                Box::pin(async move { Ok(status) })
            }));
        });
        let config = to_value(&model.config(&target()).await.unwrap());
        let expected = json!({ "activeGeneration": "generation", "state": "pending" });
        assert_includes(&config, expected);
        assert_leaves_out(&config, &["secret", "private", "config\""]);
    });
}

#[test]
fn walks_long_public_event_histories_in_store_pages_omitting_protected_pointers_vars_and_tool_args() {
    local(async {
        let line = |i| {
            let args = json!({ "text": "PRIVATE", "length": 7 });
            let update = json!({ "kind": "text", "text": format!("line {i}"), "args": args });
            let payload = json!({ "stepRunId": "step", "sessionId": "session", "update": update });
            ("agent.update", payload)
        };
        let events = Watched::new(run_with((0..205).map(line)).await);
        let model = model(&Caller::new(owner()), events_of(events.clone()));
        let mut seen = HashSet::new();
        let mut asked = params(json!({ "limit": 100 }));
        loop {
            let page = page(&model, asked.clone()).await.unwrap();
            seen.extend(ids(&page).into_iter().map(str::to_owned));
            assert_leaves_out(&page, &["PRIVATE", "secret", "executionPayloadRef"]);
            let Some(cursor) = page.get("nextCursor") else { break };
            asked["cursor"] = cursor.clone();
        }
        assert_eq!(seen.len(), 206);
        let ranges = events.ranges.borrow();
        assert!(ranges.iter().all(|(_, range, _)| matches!(range.limit, Some(1 | 100))));
    });
}

#[test]
fn keeps_closed_event_metadata_and_explicitly_omits_arbitrary_agent_text() {
    for text in [
        // Text with a path in it, and text that is safe to show.
        "Recorded artifact at /workspace/private-job/artifacts/revision.md",
        "Revision completed successfully.",
    ] {
        local(async {
            let events: Rc<dyn EventStore> = Rc::new(InMemoryEventStore::default());
            let update = json!({
                "stepRunId": "step",
                "sessionId": "session",
                "update": {
                    "kind": "text",
                    "text": text,
                    "title": "/private/title",
                    "locations": ["C:\\private\\artifact.md"],
                    "args": { "text": "/private/tool-argument", "length": 22 },
                    "result": { "text": "/private/tool-result", "length": 20 },
                },
            });
            events.append(event("run", "agent.update", update)).await.unwrap();
            let first = EventRange {
                after: Some(-1),
                limit: Some(1),
                ..EventRange::default()
            };
            let stored = events.read_range("run", first).await.unwrap().remove(0);
            let model = model(&Caller::new(owner()), events_of(events));
            let page = page(&model, params(json!({}))).await.unwrap();
            assert_eq!(
                page["items"],
                json!([{
                    "id": stored.id,
                    "kind": "agent.update",
                    "runId": "run",
                    "stepRunId": "step",
                    "seq": stored.seq,
                    "at": stored.at,
                    "omitted": ["agent-text", "tool-arguments", "tool-results", "paths"],
                }])
            );
            assert_leaves_out(&page, &[text, "private", "session"]);
            assert_includes(&stored, json!({ "payload": { "update": { "text": text } } }));
        });
    }
}

#[test]
fn projects_graph_topology_and_redacted_typed_inputs_without_prompts_defaults_or_metadata() {
    let rows = workflow_rows(&workflow(json!({
        "nodes": { "start": { "type": "start" }, "end": { "type": "end", "message": "PRIVATE" } },
        "inputSchema": { "fields": { "token": { "type": "string", "sensitive": true, "default": "PRIVATE" } } },
    })));
    assert!(rows.iter().any(|row| row.kind == "input-declaration"));
    assert_leaves_out(&to_value(&rows), &["PRIVATE"]);
}

#[test]
fn denies_cross_run_artifact_ids_before_reading_their_bodies() {
    struct OfAnotherRun;

    #[async_trait(?Send)]
    impl ArtifactReads for OfAnotherRun {
        async fn run(&self, _: &str) -> Result<Option<String>> {
            Ok(Some("other-run".to_owned()))
        }

        async fn get(&self, _: &str, _: &str, _: i64) -> Result<ArtifactsGetResult> {
            panic!("the artifact was read")
        }
    }

    local(async {
        let model = model_with(|options| options.artifacts = Some(Rc::new(OfAnotherRun)));
        let foreign = json!({ "target": target(), "runId": "run", "artifactId": "foreign" });
        assert_eq!(code(model.artifact(&foreign).await), "ARTIFACT_MISSING");
    });
}

#[test]
fn checks_grant_changes_during_the_collection_scan_before_releasing_rows() {
    local(async {
        let caller = Caller::new(owner());
        let rows = {
            let caller = caller.clone();
            move || {
                let caller = caller.clone();
                let revoking = async move {
                    caller.is_revoked();
                    Ok(OperatorRow::new("event".to_owned(), "event".to_owned()))
                };
                stream::once(revoking).boxed_local()
            }
        };
        let model = model(&caller, events_with("1", rows));
        assert_eq!(code(page(&model, params(json!({}))).await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn preflights_invalid_and_valid_vars_against_one_captured_generation_without_admitting_work() {
    local(async {
        let fields = json!({
            "count": { "type": "integer", "required": true },
            "token": { "type": "string", "sensitive": true, "default": "PRIVATE" },
        });
        let definition = workflow(json!({ "inputSchema": { "fields": fields } }));
        let generations = generations(definition, InMemoryWorkflowVersionStore::new(), Rc::default()).await;
        let model = model_with(|options| options.generations = Some(generations.clone()));
        let preflight = async |count: Json| {
            let vars = json!({ "count": count });
            let asked = json!({ "target": target(), "purpose": "workflow", "workflowId": "wf", "vars": vars });
            model.preflight(&asked).await.unwrap()
        };
        let bad = preflight(json!("no")).await;
        let good = preflight(json!(2)).await;
        assert!(!bad.validation.ok);
        assert!(good.validation.ok);
        assert_eq!(good.expected_config_generation, generations.current().snapshot.id);
        assert_eq!(good.expected_workflow_revision, bad.expected_workflow_revision);
        assert_leaves_out(&json!([good, bad]), &["PRIVATE"]);
    });
}

#[test]
fn refuses_preflight_when_the_captured_stored_version_differs_from_the_active_one() {
    let takes = |version: &str, name: &str, kind: &str| {
        let fields = json!({ "count": { "type": kind, "required": true } });
        workflow(json!({ "version": version, "name": name, "inputSchema": { "fields": fields } }))
    };
    for active_version in ["1", "2"] {
        local(async {
            let stored = takes("1", "Stored workflow", "integer");
            let active = takes(active_version, "Stored workflow", "string");
            let workflows = InMemoryWorkflowVersionStore::new();
            workflows.put(&stored).await.unwrap();
            let admission = Rc::new(Admission::default());
            let generations = generations(active.clone(), workflows, admission.clone()).await;
            // Both are valid explicit captures, but the protected active snapshot cannot validate them.
            let selection = LaunchSelection {
                workflow_version: Some("1".to_owned()),
                ..LaunchSelection::workflow("wf")
            };
            let captured = generations.capture_launch(selection).await.unwrap();
            assert_eq!(captured.workflow().revision, workflow_revision(&stored));
            assert_ne!(captured.workflow().revision, workflow_revision(&active));
            let model = model_with(|options| options.generations = Some(generations));
            for count in [json!(2), json!("active-only")] {
                let asked = json!({
                    "target": target(),
                    "purpose": "workflow",
                    "workflowId": "wf",
                    "workflowVersion": "1",
                    "vars": { "count": count },
                });
                let refused = model.preflight(&asked).await;
                assert_eq!(code(refused), "NOT_SUPPORTED", "{count} on active v{active_version}");
            }
            assert_eq!(admission.validated.get(), 0);
        });
    }
}

#[test]
fn preserves_input_identity_without_plan_permissions_and_rejects_expired_legacy_permissions() {
    local(async {
        let gate = json!({
            "requestId": "gate",
            "stepRunId": "step",
            "kind": "decision",
            "question": "Continue?",
            "options": [{ "id": "yes", "label": "Yes" }],
            "context": { "secret": "PRIVATE" },
        });
        let expired = json!({
            "requestId": "expired",
            "stepRunId": "old-step",
            "kind": "permission",
            "question": "Allow?",
            "options": [],
            "context": {},
        });
        let events = run_with([("human.requested", gate), ("human.requested", expired)]).await;
        let open = inputs(&events, None).await;
        assert_eq!(ids(&open), ["gate"]);
        let expected = json!({ "id": "gate", "requestId": "gate", "stepRunId": "step" });
        assert_includes(&open["items"][0], expected);
        assert_leaves_out(&open, &["PRIVATE"]);
        let answer = json!({ "requestId": "gate", "stepRunId": "step", "answer": "yes" });
        events.append(event("run", "human.answered", answer)).await.unwrap();
        assert_eq!(inputs(&events, None).await["items"], json!([]));
    });
}

/// An agent's question of the run, which `live` can answer.
fn question(request_id: &str, form: &Json, live: Option<&Json>) -> (&'static str, Json) {
    let mut asked = json!({
        "requestId": request_id,
        "stepRunId": "step",
        "kind": "question",
        "question": form["message"],
        "options": [],
        "context": { "elicitation": form, "toolCallId": "PRIVATE-TOOL" },
    });
    if let Some(live) = live {
        asked["liveDecision"] = live.clone();
    }
    ("human.requested", asked)
}

fn live_turn() -> Json {
    json!({ "instanceId": "boot", "sessionId": "s", "turnId": "t", "invocationId": "i" })
}

/// #1133
#[test]
fn shows_a_live_agent_questions_form_and_never_a_question_with_no_live_turn() {
    local(async {
        let options = json!([{ "value": "pg", "label": "Postgres" }]);
        let field = json!({ "key": "db", "kind": "choice", "required": true, "options": options });
        let form = json!({ "message": "Which database?", "fields": [field] });
        let live = live_turn();
        let events = run_with([question("asked", &form, Some(&live)), question("parked", &form, None)]).await;
        let open = inputs(&events, Some(Rc::new(Pending))).await;
        assert_eq!(ids(&open), ["asked"]);
        let answered_at = with(json!({ "runId": "run", "requestId": "asked" }), live);
        assert_includes(
            &open["items"][0],
            json!({
                "id": "asked",
                "kind": "question",
                "form": form,
                "live": { "target": answered_at, "state": "pending" },
            }),
        );
        // The form is shown; the rest of the context is not.
        assert_leaves_out(&open, &["PRIVATE-TOOL"]);
    });
}

/// #1133
#[test]
fn marks_a_live_question_too_large_for_an_operator_row_as_one_to_answer_in_the_app() {
    local(async {
        // A valid form (within ELICITATION_LIMITS) whose row is over the operator row limit.
        let option = |i: usize| json!({ "value": format!("v{i}"), "label": format!("{i:x<1500}") });
        let options: Vec<Json> = (0..10).map(option).collect();
        let field = json!({ "key": "db", "kind": "choice", "required": true, "options": options });
        let form = json!({ "message": "Which database?", "fields": [field] });
        assert!(byte_len(&stringify(&form)) as i64 > OPERATOR_ROW_BYTES);
        let events = run_with([question("asked", &form, Some(&live_turn()))]).await;
        // Listed, so it is not left pending unseen, but with no form or live target to answer it with.
        assert_eq!(
            inputs(&events, Some(Rc::new(Pending))).await["items"],
            json!([{
                "id": "asked",
                "kind": "question",
                "runId": "run",
                "omitted": ["oversized-item", OPERATOR_QUESTION_IN_APP],
            }])
        );
    });
}

#[test]
fn requires_run_read_as_well_as_artifact_read_before_advertising_or_opening_artifact_pages() {
    local(async {
        let open = open_collection(|_, _| async { panic!("the artifacts were opened") });
        let collections = OperatorCollections::from([(OperatorCollection::Artifacts, open)]);
        let model = model(&Caller::new(operator_with(&[Permission::ArtifactsRead])), collections);
        let discovery = model.discover().await.unwrap();
        assert!(!discovery.collections.iter().any(|collection| collection == "artifacts"));
        let refused = page(&model, params(json!({ "collection": "artifacts", "limit": 500 }))).await;
        assert_eq!(code(refused), "AUTH_FORBIDDEN");
    });
}
