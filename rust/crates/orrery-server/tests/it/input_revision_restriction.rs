//! A pinned action ID restricts ordinary answers without reading or granting a revision boundary. From
//! packages/daemon/test/input-revision-restriction.test.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::delivery::RevisionDeliveryAuthority;
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_auth::audit::AuditTransport;
use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{Authorizer, AuthorizerOptions, DaemonAuthOptions, EngineSource, MethodContext, Permission};
use orrery_auth::{RequestMeta, bind_principal};
use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, json, system_clock};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{parse_workflow, workflow_revision};
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{
    NodeDef, ORRERY_EVENT_SCHEMA, OrreryEvent, OrreryEventInput, OrreryEventPayload, WorkflowDefinition,
};
use orrery_protocol::{
    DaemonCapability, HELLO_RESULT_SCHEMA, INPUTS_LIST_RESULT_SCHEMA, InputKind, InputsListParams, InputsListResult,
    OpenInputView, PROTOCOL_VERSION,
};
use orrery_reads::ReadModel;
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_server::callers::Callers;
use orrery_server::revisions::InputRestrictions;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{InMemoryEventStore, LeaseRequest, ProtectedEventStore, Stores, memory_stores};

use super::support::{request, rpc_as, run};
use super::watched_stores::{Watched, watch, watch_pins};
use super::workspace_app::{NoAgents, issue_for};

const RESTRICTED: &str = "
id: restricted
name: Restricted
version: '1'
start: gate
nodes:
  gate:
    type: gate
    question: Continue?
    options: [changes, done]
    revision:
      actionId: changes
      destinationNodeId: agent
      payload: {kind: text, maxBytes: 1024}
      composition: replace-revision-slot
  agent: {type: agent, agent: worker, prompt: PRIVATE-PROMPT}
  end: {type: end}
edges:
  - {from: gate, to: agent, when: \"choice == 'changes'\"}
  - {from: gate, to: end, when: \"choice == 'done'\"}
  - {from: agent, to: end}
";

fn definition() -> WorkflowDefinition {
    parse_workflow(RESTRICTED, "restricted.yaml").unwrap()
}

/// The definition whose gate declares no revision.
fn ordinary() -> WorkflowDefinition {
    let mut definition = definition();
    let NodeDef::Gate(gate) = &mut definition.nodes["gate"] else {
        panic!("gate missing");
    };
    gate.revision = None;
    definition
}

struct Options {
    definition: WorkflowDefinition,
    /// What the engine starts new runs on, when it is not `definition`.
    registered: Option<WorkflowDefinition>,
    pinned: bool,
    provenance: bool,
    node_type: &'static str,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            definition: definition(),
            registered: None,
            pinned: true,
            provenance: true,
            node_type: "gate",
        }
    }
}

struct Fixture {
    options: Options,
    watched: Watched,
    stores: Rc<Stores>,
    orchestrator: Rc<Engine>,
    reads: Rc<ReadModel>,
    ownership: OwnershipStore,
    credentials: Rc<CredentialStore>,
    reader: Issued,
    row: OpenInputView,
    daemon: DaemonHandle,
}

/// An event with the defaults of its schema filled in, as every TypeScript store does.
pub async fn append(stores: &Stores, run_id: &str, event_type: &str, payload: Json) {
    let event = json!({
        "id": "evt",
        "seq": 0,
        "at": "2026-01-01T00:00:00.000Z",
        "type": event_type,
        "runId": run_id,
        "payload": payload,
    });
    let event: OrreryEvent = ORRERY_EVENT_SCHEMA.read(&event).expect("an event of this type");
    let input = OrreryEventInput::new(event.run_id, event.payload);
    stores.events.append(input).await.unwrap();
}

async fn add_run(stores: &Stores, options: &Options, run_id: &str, workflow_id: &str, revision: &str) {
    let version = &options.definition.version;
    let mut created = json!({
        "workflowId": workflow_id,
        "workflowVersion": version,
        "vars": {},
        "workspace": { "hostId": "local", "cwd": "/tmp" },
    });
    if options.pinned {
        created["workflowStored"] = json!(true);
    }
    if options.provenance {
        created["provenance"] = json!({
            "configGeneration": "historical-generation",
            "workflow": { "id": workflow_id, "version": version, "revision": revision },
            "inputs": [],
            "selections": [],
        });
    }
    let step = format!("{run_id}-step");
    let scheduled = json!({ "stepRunId": step, "nodeId": "gate", "nodeType": options.node_type, "attempt": 1 });
    let requested = json!({
        "requestId": format!("{run_id}-ask"),
        "stepRunId": step,
        "kind": "decision",
        "question": "Continue?",
        "options": [{ "id": "changes", "label": "Changes" }, { "id": "done", "label": "Done" }],
        "context": {},
    });
    let events = [
        ("run.created", created),
        ("run.started", json!({})),
        ("step.scheduled", scheduled),
        ("step.started", json!({ "stepRunId": step, "inputArtifactIds": [] })),
        ("human.requested", requested),
        ("step.waiting", json!({ "stepRunId": step, "on": "human" })),
        ("run.paused", json!({})),
    ];
    for (event_type, payload) in events {
        append(stores, run_id, event_type, payload).await;
    }
}

async fn fixture(options: Options) -> Fixture {
    // Plain public events isolate this new lookup from the protected facade's existing
    // integrity checks, so a denied row must perform zero private-definition reads here.
    let base = memory_stores(None);
    let public = Rc::new(InMemoryEventStore::new(Rc::new(FakeClock::new())));
    let mut stores = Stores {
        events: Rc::new(ProtectedEventStore::new(public, base.execution.clone(), None)),
        ..base
    };
    let watched = Watched::default();
    watch(&mut stores, &watched);
    watch_pins(&mut stores, &watched.pins);
    let definition = &options.definition;
    stores.workflows.put(definition).await.unwrap();
    let mut workflows = WorkflowRegistry::default();
    workflows.register(options.registered.clone().unwrap_or_else(|| definition.clone()));
    let orchestrator = Engine::new(OrchestratorOptions::new(
        stores,
        Rc::new(AgentRegistry::new(system_clock())),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    ));
    let stores = orrery_run::orchestrator::Orchestrator::stores(&*orchestrator).clone();
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let ownership = OwnershipStore::in_memory();
    add_run(&stores, &options, "run", &definition.id, &workflow_revision(definition)).await;
    ownership.record("run", "alice").unwrap();
    let row = rows(&reads, "run").await.remove(0);
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let reader = issue_for(&credentials, "alice", &[Permission::RunsRead], &definition.id).await;
    let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsRead]);
    sources.reads = Some(reads.clone());
    let engine = EngineSource::new(orchestrator.clone());
    let auth = TokenAuthOptions::new(credentials.clone(), ownership.clone(), engine);
    let daemon = start_daemon(DaemonOptions::new(sources, DaemonAuthOptions::Token(auth)));
    Fixture {
        daemon: daemon.await.unwrap(),
        options,
        watched,
        stores,
        orchestrator,
        reads,
        ownership,
        credentials,
        reader,
        row,
    }
}

async fn rows(reads: &ReadModel, run_id: &str) -> Vec<OpenInputView> {
    let params = InputsListParams {
        run_id: Some(run_id.to_owned()),
        ..InputsListParams::default()
    };
    reads.inputs_list(&params, None).await.unwrap().inputs
}

impl Fixture {
    async fn add_run(&self, run_id: &str) {
        let definition = &self.options.definition;
        self.add_run_of(run_id, &definition.id, definition).await;
    }

    async fn add_run_of(&self, run_id: &str, workflow_id: &str, revised: &WorkflowDefinition) {
        add_run(
            &self.stores,
            &self.options,
            run_id,
            workflow_id,
            &workflow_revision(revised),
        )
        .await;
    }

    async fn rpc(&self, token: &str) -> Json {
        rpc_as(&self.daemon, token, &request(1, "inputs.list", json!({}))).await
    }

    /// What the reader is answered.
    async fn answer(&self) -> Json {
        self.rpc(&self.reader.token).await
    }

    async fn list(&self) -> InputsListResult {
        let response = self.answer().await;
        assert_eq!(response["ok"], json!(true), "{response:?}");
        INPUTS_LIST_RESULT_SCHEMA.read(&response["result"]).unwrap()
    }

    async fn action_id(&self, row: &OpenInputView) -> Result<Option<String>> {
        self.reads.input_revision_action_id(row).await
    }

    fn looked_up(&self) -> Vec<(String, String)> {
        self.watched.pins.looked_up.take()
    }

    /// Do `work` between the read of a pinned definition and whoever asked for it.
    fn when_found<W: Future<Output = ()> + 'static>(&self, work: impl Fn() -> W + 'static) {
        self.watched.pins.found.set(move || {
            let work = work();
            async move {
                work.await;
                Ok(())
            }
        });
    }
}

fn assert_code(response: &Json, code: &str) {
    assert_eq!(response["ok"], json!(false), "{response:?}");
    assert_eq!(response["error"]["code"], json!(code), "{response:?}");
}

fn assert_run_state<T: std::fmt::Debug>(answer: Result<T>) {
    let refused = answer.unwrap_err();
    assert!(refused.is(ErrorCode::RunState), "{refused:?}");
}

/// Everybody may act on every run.
struct Anyone;

#[async_trait(?Send)]
impl RevisionDeliveryAuthority for Anyone {
    async fn authorize(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

/// The lookup of the one definition there is.
fn restricted() -> (String, String) {
    ("restricted".to_owned(), "1".to_owned())
}

#[test]
fn projects_only_the_authorized_restriction_while_an_execution_lease_remains_held() {
    run(async {
        let f = fixture(Options::default()).await;
        let leases = &f.stores.leases;
        let held = LeaseRequest {
            resource: "run:run".to_owned(),
            holder: "interpreter".to_owned(),
            ttl_ms: None,
            note: None,
        };
        let lease = leases.acquire(held).await.unwrap();
        let runtime = RevisionRuntime::new(RevisionRuntimeOptions {
            stores: f.stores.clone(),
            authorize_execution: Rc::new(Anyone),
            clock: None,
            stale: None,
        });
        assert!(runtime.unwrap().read_boundaries("run").await.unwrap().is_empty());
        let shown = leases.get("run:run").await.unwrap().unwrap();
        assert_eq!(shown.guarded_id, lease.guarded_id);
        let page = f.list().await;
        assert_eq!(page.inputs[0].revision_action_id.as_deref(), Some("changes"));
        assert_eq!(page.inputs[0].id, "run-ask");
        assert_eq!(page.inputs[0].revision, None);
        assert_eq!(page.waiting, 1);
        let text = stringify(&to_value(&page));
        for private in ["PRIVATE-PROMPT", "inputSchema", "expectedRevision", "destinationNodeId"] {
            assert!(!text.contains(private), "{text}");
        }
        let hello = json!({ "protocol": PROTOCOL_VERSION, "client": "restriction-test" });
        let hello = rpc_as(&f.daemon, &f.reader.token, &request(1, "hello", hello)).await;
        assert_eq!(hello["ok"], json!(true));
        assert!(HELLO_RESULT_SCHEMA.parse(&hello["result"]).is_ok());
        let methods = hello["result"]["methods"].as_array().unwrap();
        assert!(!methods.contains(&json!("inputs.revise")));
        leases.release(&lease).await.unwrap();
    });
}

#[test]
fn filters_denied_rows_before_any_private_pin_lookup_and_keeps_waiting_consistent() {
    run(async {
        let f = fixture(Options::default()).await;
        f.add_run_of("denied", "private-flow", &f.options.definition).await;
        f.looked_up();
        let page = f.list().await;
        let shown: Vec<_> = page.inputs.iter().map(|row| row.run_id.as_str()).collect();
        assert_eq!(shown, ["run"]);
        assert_eq!(page.waiting, 1);
        assert_eq!(f.looked_up(), [restricted()]);
        let bob = issue_for(&f.credentials, "bob", &[Permission::RunsRead], "restricted").await;
        let response = f.rpc(&bob.token).await;
        assert_eq!(response["ok"], json!(true));
        assert_eq!(response["result"]["inputs"], json!([]));
        assert_eq!(response["result"]["waiting"], json!(0));
        assert_eq!(f.looked_up(), []);
    });
}

#[test]
fn denies_missing_read_authority_before_any_private_projection() {
    run(async {
        let f = fixture(Options::default()).await;
        f.looked_up();
        let no_read = issue_for(&f.credentials, "alice", &[Permission::InputsAnswer], "restricted").await;
        assert_code(&f.rpc(&no_read.token).await, "AUTH_FORBIDDEN");
        assert_eq!(f.looked_up(), []);
    });
}

#[test]
fn rechecks_revocation_after_the_private_lookup() {
    run(async {
        let f = fixture(Options::default()).await;
        let (credentials, id) = (f.credentials.clone(), f.reader.credential.id.clone());
        f.when_found(move || {
            let (credentials, id) = (credentials.clone(), id.clone());
            async move {
                credentials.revoke(&id).await.unwrap();
            }
        });
        assert_code(&f.answer().await, "AUTH_INVALID");
    });
}

#[test]
fn refuses_changed_ownership_after_projection_without_leaking_rows_or_counts() {
    run(async {
        let f = fixture(Options::default()).await;
        let ownership = f.ownership.clone();
        f.when_found(move || {
            ownership.forget("run", "alice").unwrap();
            async {}
        });
        assert_code(&f.answer().await, "AUTH_FORBIDDEN");
    });
}

/// The generations of an engine whose active one cannot be read.
struct Unavailable;

#[async_trait(?Send)]
impl Generations for Unavailable {
    fn current(&self) -> Rc<GenerationMaterial> {
        panic!("active generation unavailable");
    }

    async fn restore(&self, _: &str) -> Result<Rc<GenerationMaterial>> {
        Err(OrreryError::plain("active generation unavailable"))
    }
}

#[test]
fn keeps_historical_pinned_definitions_despite_different_current_defaults() {
    run(async {
        // The current default has no gate, so a fallback to it could not answer.
        let current = WorkflowDefinition {
            version: "2".to_owned(),
            nodes: from_value(json!({ "end": { "type": "end", "outcome": "success" } })).unwrap(),
            start: "end".to_owned(),
            edges: vec![],
            ..definition()
        };
        let f = fixture(Options {
            registered: Some(current),
            ..Options::default()
        });
        let f = f.await;
        f.orchestrator.generations.set(Some(Rc::new(Unavailable)));
        f.looked_up();
        let page = f.list().await;
        assert_eq!(page.inputs[0].revision_action_id.as_deref(), Some("changes"));
        assert_eq!(f.looked_up(), [restricted()]);
    });
}

/// Reads a list whose pinned definition is `fault`y.
async fn fails_closed(fault: &str) {
    let f = fixture(Options {
        provenance: fault == "revision",
        ..Options::default()
    });
    let f = f.await;
    let mut changed = f.options.definition.clone();
    match fault {
        "id" => changed.id = "other".to_owned(),
        "version" => changed.version = "2".to_owned(),
        "revision" => changed.name = "changed".to_owned(),
        "node" => {
            changed.nodes.shift_remove("gate");
        }
        "declaration" | "membership" => {
            let NodeDef::Gate(gate) = &mut changed.nodes["gate"] else {
                panic!("gate missing");
            };
            let action_id = if fault == "declaration" { "" } else { "undeclared" };
            gate.revision.as_mut().expect("a declared revision").action_id = action_id.to_owned();
        }
        _ => {}
    }
    let given = (fault != "missing").then_some(changed);
    let replace = Rc::new(move |_| given.clone());
    f.watched.pins.replace.replace(Some(replace));
    let response = f.answer().await;
    assert_code(&response, "RUN_STATE");
    let message = json!("The pinned input declaration is unavailable");
    assert_eq!(response["error"]["message"], message, "{fault}");
    let text = stringify(&response);
    for private in ["PRIVATE-PROMPT", "undeclared", "historical-generation"] {
        assert!(!text.contains(private), "{fault}: {text}");
    }
}

#[test]
fn fails_closed_on_a_faulty_stored_pin_instead_of_making_the_declared_action_ordinary() {
    for fault in [
        "missing",
        "id",
        "version",
        "revision",
        "node",
        "declaration",
        "membership",
    ] {
        run(fails_closed(fault));
    }
}

#[test]
fn rejects_the_wrong_identity_before_a_private_lookup() {
    let wrong = || "wrong".to_owned();
    let changes: [(&str, &dyn Fn(&mut OpenInputView)); 4] = [
        ("runId", &|row| row.run_id = wrong()),
        ("stepRunId", &|row| row.step_run_id = wrong()),
        ("id", &|row| row.id = wrong()),
        ("nodeId", &|row| row.node_id = Some(wrong())),
    ];
    for (key, change) in changes {
        run(async {
            let f = fixture(Options::default()).await;
            f.looked_up();
            let mut row = f.row.clone();
            change(&mut row);
            assert_run_state(f.action_id(&row).await);
            assert_eq!(f.looked_up(), [], "{key}");
        });
    }
}

#[test]
fn rejects_action_membership_mismatches_in_this_exact_request_or_row() {
    run(async {
        let f = fixture(Options::default()).await;
        let mut row = f.row.clone();
        row.options.retain(|option| option.id == "done");
        assert_eq!(row.options.len(), 1);
        assert_run_state(f.action_id(&row).await);
    });
}

#[test]
fn preserves_a_restriction_if_the_exact_row_is_answered_during_the_definition_read() {
    run(async {
        let f = fixture(Options::default()).await;
        let stores = f.stores.clone();
        f.when_found(move || {
            let stores = stores.clone();
            async move {
                let answered = json!({ "requestId": "run-ask", "stepRunId": "run-step", "answer": "done" });
                append(&stores, "run", "human.answered", answered).await;
            }
        });
        let page = f.list().await;
        assert_eq!(page.inputs[0].revision_action_id.as_deref(), Some("changes"));
    });
}

#[test]
fn strips_injected_legacy_scalars_and_proves_ordinary_and_permission_inputs_gain_no_capability() {
    run(async {
        let f = fixture(Options {
            definition: ordinary(),
            ..Options::default()
        });
        let f = f.await;
        let row = f.list().await.inputs.remove(0);
        assert_eq!(row.revision_action_id, None);
        assert_eq!(row.revision, None);

        // The read model cannot be made to answer with the field, so the row goes through the server's
        // projection by itself.
        let authorizer = AuthorizerOptions::new(EngineSource::new(f.orchestrator.clone()), f.ownership.clone());
        let callers = Rc::new(Callers {
            credentials: f.credentials.clone(),
            authorizer: Authorizer::new(authorizer),
        });
        let principal = f.credentials.current(&f.reader.credential.id).unwrap();
        let call = bind_principal(
            &MethodContext::default(),
            principal,
            RequestMeta::of(AuditTransport::Http),
        );
        let injected = OpenInputView {
            revision_action_id: Some("injected".to_owned()),
            ..f.row.clone()
        };
        let restrictions = InputRestrictions::begin(&callers, &call, std::slice::from_ref(&injected), &[]);
        let projected = restrictions
            .await
            .unwrap()
            .project(&f.reads, vec![injected])
            .await
            .unwrap();
        assert_eq!(projected, std::slice::from_ref(&f.row));
        assert_eq!(projected[0].revision_action_id, None);

        f.looked_up();
        for kind in [InputKind::Permission, InputKind::Question] {
            let row = OpenInputView { kind, ..f.row.clone() };
            assert_eq!(f.action_id(&row).await.unwrap(), None);
        }
        assert_eq!(f.looked_up(), []);
    });
}

#[test]
fn supports_stored_older_pins_without_provenance_and_refuses_truly_unpinned_history() {
    run(async {
        let old_pinned = fixture(Options {
            provenance: false,
            ..Options::default()
        });
        let page = old_pinned.await.list().await;
        assert_eq!(page.inputs[0].revision_action_id.as_deref(), Some("changes"));
        let unpinned = fixture(Options {
            pinned: false,
            provenance: false,
            ..Options::default()
        });
        let unpinned = unpinned.await;
        unpinned.looked_up();
        assert_code(&unpinned.answer().await, "RUN_STATE");
        assert_eq!(unpinned.looked_up(), []);
    });
}

#[test]
fn rechecks_previously_projected_rows_after_a_later_row_changes_visibility() {
    run(async {
        let f = fixture(Options::default()).await;
        f.add_run("second").await;
        f.ownership.record("second", "alice").unwrap();
        f.looked_up();
        let (pins, ownership) = (Rc::downgrade(&f.watched.pins), f.ownership.clone());
        f.when_found(move || {
            // The first row has its answer when the second's definition is read.
            if pins.upgrade().unwrap().looked_up.borrow().len() == 2 {
                ownership.forget("run", "alice").unwrap();
            }
            async {}
        });
        assert_code(&f.answer().await, "AUTH_FORBIDDEN");
        assert_eq!(f.looked_up(), [restricted(), restricted()]);
    });
}

#[test]
fn rechecks_current_read_permission_before_looking_up_private_definitions() {
    run(async {
        let f = fixture(Options::default()).await;
        f.looked_up();
        let (credentials, id) = (f.credentials.clone(), f.reader.credential.id.clone());
        // While the rows are read.
        f.watched.events.once(move || async move {
            credentials.revoke(&id).await.unwrap();
            Ok(())
        });
        assert_code(&f.answer().await, "AUTH_INVALID");
        assert_eq!(f.looked_up(), []);
    });
}

/// A graph as the body of `loop`, a branch of `parallel` and the body of `each`.
fn enclosing(inner: &WorkflowDefinition) -> WorkflowDefinition {
    let graph = json!({ "start": inner.start, "nodes": to_value(&inner.nodes), "edges": to_value(&inner.edges) });
    let nodes = json!({
        "loop": {
            "type": "loop",
            "mode": "while",
            "condition": "true",
            "itemVar": "item",
            "indexVar": "index",
            "maxIterations": 1,
            "body": { "graph": graph },
            "breakOnFailure": true,
        },
        "parallel": {
            "type": "parallel",
            "branches": { "branch": { "graph": graph } },
            "concurrency": 1,
            "join": "all",
            "failFast": true,
        },
        "each": {
            "type": "parallel",
            "forEach": { "items": "items", "itemVar": "item", "indexVar": "index", "body": { "graph": graph } },
            "concurrency": 1,
            "join": "all",
            "failFast": true,
        },
    });
    let mut root = definition();
    let nodes: indexmap::IndexMap<String, NodeDef> = from_value(nodes).unwrap();
    root.nodes.extend(nodes);
    root
}

#[test]
fn resolves_a_path_only_inside_the_exact_stored_enclosing_root() {
    for path in ["loop", "parallel::branch", "each"] {
        run(async {
            let inner = definition();
            let f = fixture(Options {
                definition: enclosing(&inner),
                ..Options::default()
            });
            let f = f.await;
            let workflow_id = format!("restricted::{path}");
            let expected = WorkflowDefinition {
                version: inner.version.clone(),
                edges: inner.edges.clone(),
                ..WorkflowDefinition::new(
                    workflow_id.clone(),
                    workflow_id.clone(),
                    inner.start.clone(),
                    inner.nodes.clone(),
                )
            };
            f.add_run_of("child", &workflow_id, &expected).await;
            let row = rows(&f.reads, "child").await.remove(0);
            assert_eq!(f.action_id(&row).await.unwrap().as_deref(), Some("changes"), "{path}");
            f.add_run_of("wrong-child", &format!("{workflow_id}::missing"), &expected)
                .await;
            let wrong = rows(&f.reads, "wrong-child").await.remove(0);
            assert_run_state(f.action_id(&wrong).await);
        });
    }
}

#[test]
fn leaves_agent_origin_decisions_unaffected() {
    for pinned in [true, false] {
        run(async {
            let mut definition = definition();
            let agent = definition.nodes["agent"].clone();
            definition.nodes.insert("gate".to_owned(), agent);
            let f = fixture(Options {
                definition,
                node_type: "agent",
                pinned,
                ..Options::default()
            });
            let input = f.await.list().await.inputs.remove(0);
            assert_eq!(input.revision_action_id, None, "pinned={pinned}");
            assert_eq!(input.revision, None);
        });
    }
}

#[test]
fn rechecks_the_identity_of_valid_ordinary_pinned_gates_after_the_private_read() {
    run(async {
        let f = fixture(Options {
            definition: ordinary(),
            ..Options::default()
        });
        let f = f.await;
        let earlier = std::cell::Cell::new(None);
        f.watched
            .change_log
            .replace(Some(Rc::new(move |read, events: &mut Vec<OrreryEvent>| {
                let first = earlier.get().unwrap_or(read);
                earlier.set(Some(first));
                if read == first + 1
                    && let OrreryEventPayload::RunCreated(created) = &mut events[0].payload
                {
                    created.workflow_version = "mismatched".to_owned();
                }
            })));
        assert_run_state(f.action_id(&f.row).await);
    });
}

#[test]
fn validates_decision_node_declaration_class() {
    for (human, declared) in [(true, true), (false, false), (false, true)] {
        run(async {
            let mut definition = definition();
            let gate = to_value(&definition.nodes["gate"]);
            let mut decision = json!({
                "type": "decision",
                "source": if human {
                    json!({ "kind": "human", "question": "Continue?" })
                } else {
                    json!({ "kind": "expression", "expr": "'done'" })
                },
                "options": gate["options"],
            });
            if declared {
                decision["revision"] = gate["revision"].clone();
            }
            definition.nodes["gate"] = from_value(decision).unwrap();
            let f = fixture(Options {
                definition,
                node_type: "decision",
                ..Options::default()
            });
            let f = f.await;
            let answer = f.action_id(&f.row).await;
            if !human && declared {
                assert_run_state(answer);
            } else {
                assert_eq!(answer.unwrap().as_deref(), human.then_some("changes"));
            }
        });
    }
}
