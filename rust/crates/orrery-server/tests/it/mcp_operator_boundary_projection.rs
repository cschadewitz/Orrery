//! What the operator reads add to a run's row and to an open decision's: whether the run can be continued, and
//! whether the decision can be sent back. From packages/daemon/test/mcp-operator-boundary-projection.test.ts.
//! The last part asks a daemon over a real engine, which no test of the TypeScript daemon does.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::input::RevisionBoundary;
use orrery_admission::revision::seam::{RevisionStep, RevisionStepRuntime};
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, Permission, Principal};
use orrery_base::{ErrorCode, FakeClock, Json, LocalBoxFuture, OrreryError, Result, Subscription, json};
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::{from_value, to_value};
use orrery_model::{AgentSpec, OrreryEvent, OrreryEventInput, StepRun};
use orrery_protocol::generated::operator_reads::{
    OperatorCollection, OperatorDiscoveryProtocol, OperatorPageParams, OperatorRow,
};
use orrery_protocol::wire_error;
use orrery_reads::ReadModel;
use orrery_reads::operator_read_model::{
    AllowsRun, BoundaryReads, EventCollections, OperatorCollections, OperatorReadModel, OperatorReadOptions,
    OperatorSnapshot, listed_rows, open_collection, operator_event_collections,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_run::run_context::RunContext;
use orrery_schema::Parse as _;
use orrery_server::{DaemonOptions, MethodSources, OperatorSources, start_daemon};
use orrery_store::{EventFilter, EventListener, EventRange, EventStore, InMemoryEventStore};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::operator_integration_discovery::{engine, principal};
use crate::security_harness::issue;
use crate::support::{request, rpc_as, run};

const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const INSTANCE: &str = "22222222-2222-4222-8222-222222222222";

fn target() -> Json {
    json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE })
}

/// `object` with the fields of `more`. A `null` takes the field away.
fn with(mut object: Json, more: Json) -> Json {
    let fields = object.as_object_mut().unwrap();
    for (name, value) in more.as_object().unwrap() {
        if value.is_null() {
            fields.shift_remove(name);
        } else {
            fields.insert(name.clone(), value.clone());
        }
    }
    object
}

// `operatorProjectionFixture` of packages/protocol/test/fixtures/operator-mutations.ts.

fn params() -> Json {
    json!({ "target": target(), "collection": "inputs", "runId": "run", "limit": 1 })
}

fn before() -> Json {
    json!({
        "id": "input",
        "kind": "decision",
        "runId": "run",
        "stepRunId": "step",
        "requestId": "input",
        "options": [{ "id": "changes", "label": "Request changes" }],
    })
}

fn revision() -> Json {
    json!({
        "target": {
            "runId": "run",
            "stepRunId": "step",
            "requestId": "input",
            "destinationId": "destination",
            "expectedRevision": "revision",
        },
        "capability": {
            "actionId": "changes",
            "destinationNodeId": "agent",
            "composition": "replace-revision-slot",
            "payload": { "kind": "text", "maxBytes": 65536 },
        },
        "destinationDescription": "Designated agent",
    })
}

/// What an open boundary adds to a row.
fn sent_back() -> Json {
    json!({ "revisionActionId": "changes", "revisionState": "available", "revision": revision() })
}

fn after() -> Json {
    with(before(), sent_back())
}

/// The caller, whose grants a test may take away while a page is read.
#[derive(Clone)]
struct Caller(Rc<RefCell<Principal>>);

impl Caller {
    fn new() -> Self {
        use Permission::{InputsAnswer, RunsControl, RunsRead};
        Caller(Rc::new(RefCell::new(principal(&[RunsRead, InputsAnswer, RunsControl]))))
    }

    fn weaken(&self) {
        self.0.borrow_mut().permissions = [Permission::RunsRead].into_iter().collect();
    }

    fn revoke(&self) {
        self.0.borrow_mut().permissions = [].into_iter().collect();
    }
}

/// The trusted readers of a run's boundaries.
struct Boundaries {
    row: Box<dyn Fn(Json) -> Result<Json>>,
    declared: Box<dyn Fn(&OperatorRow) -> Result<Option<String>>>,
    revision: Box<dyn Fn() -> String>,
    /// How many rows were asked for.
    asked: Cell<usize>,
}

impl Default for Boundaries {
    fn default() -> Self {
        Boundaries {
            row: Box::new(|row| Ok(with(row, sent_back()))),
            declared: Box::new(|_| Ok(Some("changes".to_owned()))),
            revision: Box::new(|| "boundary-1".to_owned()),
            asked: Cell::default(),
        }
    }
}

impl Boundaries {
    /// They add `more` to each row.
    fn adding(more: Json) -> Self {
        Boundaries {
            row: Box::new(move |row| Ok(with(row, more.clone()))),
            ..Boundaries::default()
        }
    }

    /// Their revision, which the test moves.
    fn at(mut self, revision: &Rc<Cell<&'static str>>) -> Self {
        let revision = revision.clone();
        self.revision = Box::new(move || revision.get().to_owned());
        self
    }
}

#[async_trait(?Send)]
impl BoundaryReads for Boundaries {
    async fn row(&self, _: &OperatorPageParams, row: OperatorRow) -> Result<Json> {
        self.asked.set(self.asked.get() + 1);
        (self.row)(to_value(&row))
    }

    async fn declared_revision_action_id(&self, _: &OperatorPageParams, row: OperatorRow) -> Result<Option<String>> {
        (self.declared)(&row)
    }

    async fn revision(&self, _: &OperatorPageParams) -> Result<String> {
        Ok((self.revision)())
    }
}

fn allows_run() -> AllowsRun {
    Rc::new(|_, run_id| {
        let allowed = run_id == "run";
        Box::pin(async move { Ok(allowed) })
    })
}

/// Inputs, runs and events that are all these rows.
fn rows_of(rows: &[Json]) -> OperatorCollections {
    let rows: Vec<OperatorRow> = rows.iter().map(|row| OperatorRow::parse(row).unwrap()).collect();
    let open = open_collection(move |_, _| {
        let rows = rows.clone();
        async move {
            Ok(OperatorSnapshot::new("events", listed_rows(rows), || async {
                Ok("events".to_owned())
            }))
        }
    });
    let collections = [
        OperatorCollection::Inputs,
        OperatorCollection::Runs,
        OperatorCollection::Events,
    ];
    collections.map(|name| (name, open.clone())).into_iter().collect()
}

fn model(
    caller: &Caller,
    collections: OperatorCollections,
    boundary: Option<Rc<dyn BoundaryReads>>,
) -> OperatorReadModel {
    let caller = caller.clone();
    let current = Rc::new(move || {
        let principal = caller.0.borrow().clone();
        Box::pin(async move { Ok(principal) }) as LocalBoxFuture<_>
    });
    OperatorReadModel::new(OperatorReadOptions {
        collections,
        boundary,
        ..OperatorReadOptions::new(
            from_value(target()).unwrap(),
            "test",
            OperatorDiscoveryProtocol { major: 1, minor: 0 },
            current,
            allows_run(),
            Rc::new(|_| vec!["operator.page".to_owned()]),
        )
    })
    .unwrap()
}

/// A model over the one row `before()`.
fn over_input(caller: &Caller, boundaries: Boundaries) -> OperatorReadModel {
    model(caller, rows_of(&[before()]), Some(Rc::new(boundaries)))
}

async fn page(model: &OperatorReadModel, params: Json) -> Result<Json> {
    Ok(to_value(&model.page(&params).await?))
}

#[track_caller]
fn code(refused: Result<Json>) -> String {
    match refused {
        Ok(page) => panic!("expected a refusal, not {page}"),
        Err(error) => wire_error(&error).code,
    }
}

// ------------------------------------------------------------ trusted bounded boundary projection

#[test]
fn preserves_exact_revision_fields_and_invalidates_cursors_on_boundary_only_publication() {
    local(async {
        let at = Rc::new(Cell::new("boundary-1"));
        let boundaries = Rc::new(Boundaries::default().at(&at));
        let model = model(&Caller::new(), rows_of(&[before(), before()]), Some(boundaries));
        let first = page(&model, params()).await.unwrap();
        assert_eq!(first["items"], json!([after()]));
        let next = with(params(), json!({ "cursor": first["nextCursor"].as_str().unwrap() }));
        let second = page(&model, next.clone()).await.unwrap();
        assert_eq!(second["items"], json!([after()]));
        at.set("boundary-2");
        let third = page(&model, next).await.unwrap();
        assert_includes(&third, json!({ "items": [], "restartRequired": true }));
    });
}

#[test]
fn does_not_enrich_unscoped_runs_unrelated_collections_or_unauthorized_resources() {
    local(async {
        let boundaries = Rc::new(Boundaries::default());
        let model = model(&Caller::new(), rows_of(&[before()]), Some(boundaries.clone()));
        let every_run = with(params(), json!({ "collection": "runs", "runId": null }));
        page(&model, every_run).await.unwrap();
        page(&model, with(params(), json!({ "collection": "events" })))
            .await
            .unwrap();
        let hidden = page(&model, with(params(), json!({ "runId": "hidden" }))).await;
        assert_eq!(code(hidden), "RUN_NOT_FOUND");
        assert_eq!(boundaries.asked.get(), 0);
    });
}

#[test]
fn refuses_contradictory_or_secret_bearing_callback_output() {
    local(async {
        let of_another_run = with(revision()["target"].clone(), json!({ "runId": "other" }));
        for extra in [
            json!({ "id": "changed" }),
            json!({ "text": "PRIVATE" }),
            json!({ "secret": "PRIVATE" }),
            json!({ "revisionState": "unavailable" }),
            json!({ "revision": with(revision(), json!({ "target": of_another_run })) }),
            json!({ "revisionActionId": "invented" }),
        ] {
            let given = with(after(), extra.clone());
            let model = over_input(&Caller::new(), Boundaries::adding(given));
            assert_eq!(code(page(&model, params()).await), "PROTOCOL_MESSAGE", "{extra}");
        }
    });
}

// The TypeScript's other half, a model with only some of the trusted readers, cannot be written: they are one trait.
#[test]
fn does_not_accept_a_self_attested_action_id() {
    local(async {
        let boundaries = Boundaries {
            declared: Box::new(|_| Ok(None)),
            ..Boundaries::default()
        };
        let model = over_input(&Caller::new(), boundaries);
        assert_eq!(code(page(&model, params()).await), "PROTOCOL_MESSAGE");
    });
}

#[test]
fn keeps_weak_restriction_only_reads_but_refuses_stronger_disclosure_and_late_grant_loss() {
    local(async {
        let caller = Caller::new();
        caller.weaken();
        let restriction = json!({ "revisionActionId": "changes" });
        let weak = over_input(&caller, Boundaries::adding(restriction.clone()));
        let shown = page(&weak, params()).await.unwrap();
        assert_eq!(shown["items"][0], with(before(), restriction));

        let strong = over_input(&caller, Boundaries::default());
        assert_eq!(code(page(&strong, params()).await), "AUTH_FORBIDDEN");

        let caller = Caller::new();
        let losing = caller.clone();
        let boundaries = Boundaries {
            revision: Box::new(move || {
                losing.weaken();
                "revision".to_owned()
            }),
            ..Boundaries::default()
        };
        let late = over_input(&caller, boundaries);
        assert_eq!(code(page(&late, params()).await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn distinguishes_unsupported_from_unavailable_and_propagates_unexpected_source_failure() {
    local(async {
        for state in ["unsupported", "unavailable"] {
            let more = json!({ "revisionActionId": "changes", "revisionState": state });
            let model = over_input(&Caller::new(), Boundaries::adding(more));
            let shown = page(&model, params()).await.unwrap();
            assert_eq!(shown["items"][0]["revisionState"], json!(state));
        }
        let failing = Boundaries {
            row: Box::new(|_| Err(OrreryError::new(ErrorCode::RunState, "store failed"))),
            ..Boundaries::default()
        };
        let model = over_input(&Caller::new(), failing);
        assert_eq!(code(page(&model, params()).await), "RUN_STATE");
    });
}

#[test]
fn rechecks_boundaries_after_awaited_work_even_if_the_provider_revision_did_not_change() {
    local(async {
        let reads = Cell::new(0);
        let boundaries = Boundaries {
            row: Box::new(move |row| {
                reads.set(reads.get() + 1);
                let state = if reads.get() == 1 { "unsupported" } else { "unavailable" };
                Ok(with(
                    row,
                    json!({ "revisionActionId": "changes", "revisionState": state }),
                ))
            }),
            ..Boundaries::default()
        };
        let shown = page(&over_input(&Caller::new(), boundaries), params()).await.unwrap();
        assert_includes(&shown, json!({ "items": [], "restartRequired": true }));
    });
}

#[test]
fn bounds_enriched_rows_before_page_sizing_and_retains_an_authorized_drill_down_id() {
    local(async {
        let long = with(revision(), json!({ "destinationDescription": "x".repeat(20_000) }));
        let boundaries = Boundaries::adding(with(sent_back(), json!({ "revision": long })));
        let shown = page(&over_input(&Caller::new(), boundaries), params()).await.unwrap();
        assert_eq!(
            shown["items"],
            json!([{ "id": "input", "kind": "decision", "runId": "run", "omitted": ["oversized-item"] }])
        );
    });
}

#[test]
fn only_emits_a_continuation_guard_through_the_exact_authorized_callback() {
    local(async {
        let rows = [json!({ "id": "run", "kind": "run", "runId": "run", "expectedBoundary": "untrusted" })];
        let trusted = json!({ "continuationState": "available", "expectedBoundary": "trusted" });
        let boundaries = Boundaries {
            declared: Box::new(|_| Ok(None)),
            ..Boundaries::adding(trusted.clone())
        };
        let model = model(&Caller::new(), rows_of(&rows), Some(Rc::new(boundaries)));
        let runs = with(params(), json!({ "collection": "runs" }));
        let one = page(&model, runs.clone()).await.unwrap();
        assert_includes(&one["items"][0], trusted);
        let every = page(&model, with(runs, json!({ "runId": null }))).await.unwrap();
        assert_eq!(every["items"][0]["id"], json!("run"));
        assert_eq!(every["items"][0].get("expectedBoundary"), None);
    });
}

// ------------------------------------------------------- production pending-input event projection

/// One ranged read of a log.
struct Read {
    run_id: String,
    limit: Option<i64>,
    scheduled: bool,
}

/// An event store that remembers its ranged reads.
struct Watched {
    events: InMemoryEventStore,
    reads: RefCell<Vec<Read>>,
    /// Happens once, after the next read of what was scheduled and before its rows are given.
    after_scheduled: RefCell<Option<LocalBoxFuture<'static, ()>>>,
}

#[async_trait(?Send)]
impl EventStore for Watched {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.events.append(input).await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.events.read(run_id).await
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let types = range.types.as_deref().unwrap_or_default();
        let scheduled = types.iter().any(|kind| kind == "step.scheduled");
        self.reads.borrow_mut().push(Read {
            run_id: run_id.to_owned(),
            limit: range.limit,
            scheduled,
        });
        let rows = self.events.read_range(run_id, range).await?;
        let then = if scheduled { self.after_scheduled.take() } else { None };
        if let Some(then) = then {
            then.await;
        }
        Ok(rows)
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.events.last_seq(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.events.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

impl Watched {
    fn new() -> Rc<Self> {
        Rc::new(Watched {
            events: InMemoryEventStore::new(Rc::new(FakeClock::new())),
            reads: RefCell::default(),
            after_scheduled: RefCell::default(),
        })
    }

    async fn record(&self, kind: &str, run_id: &str, payload: Json) {
        let event = json!({ "type": kind, "runId": run_id, "payload": payload });
        self.append(from_value(event).unwrap()).await.unwrap();
    }

    async fn schedule(&self, run_id: &str, step_run_id: &str, node_id: &str) {
        let step = json!({ "stepRunId": step_run_id, "nodeId": node_id, "nodeType": "gate", "attempt": 1 });
        self.record("step.scheduled", run_id, step).await;
    }

    async fn ask(&self, run_id: &str, step_run_id: &str, request_id: &str) {
        let asked = json!({
            "stepRunId": step_run_id,
            "requestId": request_id,
            "kind": "decision",
            "question": "Same question",
            "options": [{ "id": "changes", "label": "Request changes" }],
            "context": {},
        });
        self.record("human.requested", run_id, asked).await;
    }

    /// The step `step` of `run` at the node `gate`, and its question.
    async fn asked_at_gate(&self) {
        self.schedule("run", "step", "gate").await;
        self.ask("run", "step", "input").await;
    }

    /// The daemon's own collections over this store.
    fn model(self: &Rc<Self>, caller: &Caller, boundary: Option<Rc<dyn BoundaryReads>>) -> OperatorReadModel {
        let collections = operator_event_collections(EventCollections {
            events: self.clone(),
            leases: None,
            allows_run: allows_run(),
            live: None,
        });
        model(caller, collections, boundary)
    }
}

/// `boundaries` with the pinned reader's own condition, that the row names its node. It is no evidence that the
/// decision is still open.
fn pinned(boundaries: Boundaries) -> Boundaries {
    Boundaries {
        declared: Box::new(|row| match &row.node_id {
            Some(_) => Ok(Some("changes".to_owned())),
            None => Err(OrreryError::new(ErrorCode::RunState, "Pinned declaration unavailable")),
        }),
        ..boundaries
    }
}

#[test]
fn derives_exact_node_identity_despite_identical_questions_elsewhere_using_bounded_reads() {
    local(async {
        let events = Watched::new();
        events.schedule("other", "step", "foreign-node").await;
        events.ask("other", "step", "input").await;
        events.schedule("run", "other-step", "other-node").await;
        events.ask("run", "other-step", "other-input").await;
        events.asked_at_gate().await;
        let model = events.model(&Caller::new(), Some(Rc::new(pinned(Boundaries::default()))));
        let of_the_step = with(params(), json!({ "stepRunId": "step" }));
        let shown = page(&model, of_the_step).await.unwrap();
        assert_includes(
            &shown["items"],
            json!([{
                "id": "input",
                "runId": "run",
                "stepRunId": "step",
                "nodeId": "gate",
                "revisionActionId": "changes",
                "revisionState": "available",
            }]),
        );
        let reads = events.reads.borrow();
        let bounded = |read: &Read| read.limit.is_some_and(|limit| limit <= 100);
        assert!(reads.iter().all(|read| read.run_id == "run" && bounded(read)));
        let scheduled: Vec<_> = reads.iter().filter(|read| read.scheduled).collect();
        assert!(!scheduled.is_empty());
        assert!(scheduled.iter().all(|read| read.limit == Some(2)));
    });
}

#[test]
fn leaves_doubtful_scheduled_evidence_unavailable_to_the_pinned_reader() {
    local(async {
        // What was scheduled before the question and after it: run, step and node.
        let gate = ("run", "step", "gate");
        let cases = [
            ("absent", vec![], vec![]),
            ("wrong-run", vec![("other", "step", "gate")], vec![]),
            ("wrong-step", vec![("run", "other-step", "gate")], vec![]),
            ("duplicate", vec![gate, gate], vec![]),
            ("conflicting", vec![gate, ("run", "step", "other-gate")], vec![]),
            ("late", vec![], vec![gate]),
            ("empty-node", vec![("run", "step", "")], vec![]),
        ];
        for (kind, earlier, later) in cases {
            let events = Watched::new();
            for (run_id, step_run_id, node_id) in earlier {
                events.schedule(run_id, step_run_id, node_id).await;
            }
            events.ask("run", "step", "input").await;
            for (run_id, step_run_id, node_id) in later {
                events.schedule(run_id, step_run_id, node_id).await;
            }
            let plain = page(&events.model(&Caller::new(), None), params()).await.unwrap();
            let rows = plain["items"].as_array().unwrap();
            assert_eq!(rows.len(), 1, "{kind}");
            assert_eq!(rows[0].get("nodeId"), None, "{kind}");
            assert_eq!(rows[0].get("revisionState"), None, "{kind}");

            let boundaries = Rc::new(pinned(Boundaries::default()));
            let enriched = events.model(&Caller::new(), Some(boundaries.clone()));
            assert_eq!(code(page(&enriched, params()).await), "RUN_STATE", "{kind}");
            assert_eq!(boundaries.asked.get(), 0, "{kind}");
        }
    });
}

#[test]
fn checks_current_authority_after_scheduled_evidence_is_awaited_and_before_publishing() {
    local(async {
        let events = Watched::new();
        events.asked_at_gate().await;
        let caller = Caller::new();
        let model = events.model(&caller, Some(Rc::new(pinned(Boundaries::default()))));
        let revoking = Box::pin(async move { caller.revoke() });
        events.after_scheduled.replace(Some(revoking));
        assert_eq!(code(page(&model, params()).await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn invalidates_event_backed_cursors_on_boundary_changes_and_on_ambiguous_scheduled_publication() {
    local(async {
        let events = Watched::new();
        events.asked_at_gate().await;
        events.ask("run", "step", "second-input").await;
        let at = Rc::new(Cell::new("boundary-1"));
        let unavailable = json!({ "revisionActionId": "changes", "revisionState": "unavailable" });
        let boundaries = pinned(Boundaries::adding(unavailable)).at(&at);
        let model = events.model(&Caller::new(), Some(Rc::new(boundaries)));
        let after = |page: &Json| with(params(), json!({ "cursor": page["nextCursor"].as_str().unwrap() }));
        let restart = json!({ "items": [], "restartRequired": true });

        let first = page(&model, params()).await.unwrap();
        assert_eq!(first["items"][0]["nodeId"], json!("gate"));
        at.set("boundary-2");
        assert_includes(&page(&model, after(&first)).await.unwrap(), restart.clone());

        let current = page(&model, params()).await.unwrap();
        events.schedule("run", "step", "conflicting-gate").await;
        assert_includes(&page(&model, after(&current)).await.unwrap(), restart);
        assert_eq!(code(page(&model, params()).await), "RUN_STATE");
    });
}

#[test]
fn discards_a_page_if_scheduled_evidence_changes_during_its_bounded_scan() {
    local(async {
        let events = Watched::new();
        events.asked_at_gate().await;
        let model = events.model(&Caller::new(), Some(Rc::new(pinned(Boundaries::default()))));
        let log = events.clone();
        let publishing = Box::pin(async move { log.schedule("run", "step", "concurrent-gate").await });
        events.after_scheduled.replace(Some(publishing));
        let shown = page(&model, params()).await.unwrap();
        assert_includes(&shown, json!({ "items": [], "restartRequired": true }));
    });
}

// -------------------------------------------------------------- the boundaries of the daemon's caller

const CORRECTED: &str = r#"
id: corrected
name: corrected
start: s
nodes:
  s: { type: start }
  gate:
    type: gate
    question: "Ship it?"
    options: [ship, changes]
    revision:
      actionId: changes
      destinationNodeId: agent
      payload: { kind: text, maxBytes: 65536 }
      composition: replace-revision-slot
  agent: { type: agent, agent: worker, prompt: Original }
  e: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: e, when: "choice == 'ship'" }
  - { from: gate, to: agent, when: "choice == 'changes'" }
  - { from: agent, to: e }
"#;

const PLAIN: &str = r#"
id: plain
name: plain
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, changes] }
  e: { type: end }
edges: [{ from: s, to: gate }, { from: gate, to: e }]
"#;

/// Lets a gate that declares a corrective action ask, as the protected revision runtime does once it has bound the
/// question. The boundaries themselves are the tests'.
struct Declares;

#[async_trait(?Send)]
impl RevisionStepRuntime for Declares {
    async fn reserve_step(&self, _: &Rc<RunContext>, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn for_step(&self, _: &Rc<RunContext>, _: &StepRun) -> RevisionStep {
        RevisionStep {
            declare_revision: Some(Rc::new(|_| Box::pin(async { Ok(()) }))),
            revision_input: None,
        }
    }
}

/// A run of the real engine that waits at its gate.
struct Parked {
    orchestrator: Rc<Orchestrator>,
    run_id: String,
    step_run_id: String,
    request_id: String,
}

impl Parked {
    async fn at_gate_of(workflow: &str) -> Self {
        let workflow = parse_workflow(workflow, "workflow.yaml").unwrap();
        let start = StartRunOptions {
            workflow_id: Some(workflow.id.clone()),
            ..StartRunOptions::default()
        };
        let mut workflows = WorkflowRegistry::default();
        workflows.register(workflow);
        let agents = AgentRegistry::default();
        let worker = json!({ "id": "worker", "command": "x" });
        agents.add_agent(AgentSpec::parse(&worker).unwrap()).unwrap();
        let orchestrator = engine(|options| {
            options.human_input = Some(Rc::new(PausingHumanInput));
            options.agents = Rc::new(agents);
            options.workflows = Rc::new(workflows);
            options.revision_runtime = Some(Rc::new(Declares));
        });
        let run_id = orchestrator.start_run(start, None).await.unwrap();
        orchestrator.run(&run_id).await.unwrap();
        let open = orchestrator.pending_inputs(Some(&run_id), None).await.unwrap();
        let [gate] = open.as_slice() else {
            panic!("the run waits at one gate")
        };
        Parked {
            step_run_id: gate.step_run_id.clone(),
            request_id: gate.id.clone(),
            run_id,
            orchestrator,
        }
    }

    /// What the caller is shown of a boundary at this gate.
    fn revision(&self) -> Json {
        let mut shown = revision();
        shown["target"]["runId"] = self.run_id.as_str().into();
        shown["target"]["stepRunId"] = self.step_run_id.as_str().into();
        shown["target"]["requestId"] = self.request_id.as_str().into();
        shown
    }

    /// The boundary itself.
    fn boundary(&self, status: &str) -> RevisionBoundary {
        let internal = json!({
            "attemptId": "attempt",
            "generationId": "generation",
            "workflowRevision": "digest",
            "status": status,
        });
        from_value(with(self.revision(), internal)).unwrap()
    }

    /// The one row that a caller with this preset is shown of `collection` for this run, by a daemon that can
    /// read these boundaries. `None` is a daemon that takes no corrections.
    async fn row(&self, preset: PresetName, collection: &str, boundaries: Option<Vec<RevisionBoundary>>) -> Json {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let token = issue(&credentials, "casey", preset).await.token;
        let engine = EngineSource::new(self.orchestrator.clone());
        let auth = TokenAuthOptions::new(credentials, OwnershipStore::in_memory(), engine);
        let mut sources = MethodSources::new("test", Vec::new());
        sources.identity = Some(from_value(target()).unwrap());
        sources.reads = Some(Rc::new(ReadModel::new(self.orchestrator.clone(), None)));
        let mut operator = OperatorSources::new(self.orchestrator.stores().events.clone());
        operator.revision_boundaries = boundaries.map(|boundaries| {
            Rc::new(move |_| {
                let boundaries = boundaries.clone();
                Box::pin(async move { Ok(boundaries) }) as LocalBoxFuture<_>
            }) as _
        });
        let mut options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        options.workspace_id = Some(WORKSPACE.to_owned());
        options.operator = Some(operator);
        let daemon = start_daemon(options).await.unwrap();

        let params = json!({ "target": target(), "collection": collection, "runId": self.run_id, "limit": 10 });
        let answer = rpc_as(&daemon, &token, &request(1, "operator.page", params)).await;
        daemon.close().await.unwrap();
        assert_eq!(answer["ok"], json!(true), "{answer}");
        assert_eq!(answer["result"]["restartRequired"], json!(false), "{answer}");
        let [row] = answer["result"]["items"].as_array().unwrap().as_slice() else {
            panic!("expected one row, not {answer}")
        };
        row.clone()
    }
}

#[test]
fn a_run_cannot_be_continued_on_a_daemon_without_continuations() {
    run(async {
        let parked = Parked::at_gate_of(CORRECTED).await;
        let row = parked.row(PresetName::Owner, "runs", None).await;
        assert_eq!(row["id"], json!(parked.run_id));
        assert_eq!(row["continuationState"], json!("unsupported"));
        assert_eq!(row.get("expectedBoundary"), None);
    });
}

#[test]
fn a_decision_names_its_corrective_action_on_a_daemon_that_takes_no_corrections() {
    run(async {
        let parked = Parked::at_gate_of(CORRECTED).await;
        let row = parked.row(PresetName::Owner, "inputs", None).await;
        assert_eq!(row["id"], json!(parked.request_id));
        assert_eq!(row["revisionActionId"], json!("changes"));
        assert_eq!(row["revisionState"], json!("unsupported"));
        assert_eq!(row.get("revision"), None);
    });
}

#[test]
fn a_decision_whose_workflow_declares_no_corrective_action_cannot_be_sent_back() {
    run(async {
        let parked = Parked::at_gate_of(PLAIN).await;
        let waiting = vec![parked.boundary("waiting")];
        let row = parked.row(PresetName::Owner, "inputs", Some(waiting)).await;
        assert_eq!(row.get("revisionActionId"), None);
        assert_eq!(row["revisionState"], json!("unsupported"));
        assert_eq!(row.get("revision"), None);
    });
}

#[test]
fn a_decision_can_be_sent_back_only_while_exactly_one_boundary_waits_for_it() {
    run(async {
        let parked = Parked::at_gate_of(CORRECTED).await;
        let (waiting, answered) = (parked.boundary("waiting"), parked.boundary("answered"));
        let mut of_another = waiting.clone();
        of_another.target.request_id = "another".to_owned();
        for (boundaries, available) in [
            (vec![waiting.clone()], true),
            (vec![answered.clone(), waiting.clone(), of_another.clone()], true),
            (vec![], false),
            (vec![answered], false),
            (vec![of_another], false),
            (vec![waiting.clone(), waiting], false),
        ] {
            let row = parked.row(PresetName::Owner, "inputs", Some(boundaries.clone())).await;
            assert_eq!(row["revisionActionId"], json!("changes"));
            let state = if available { "available" } else { "unavailable" };
            assert_eq!(row["revisionState"], json!(state), "{boundaries:?}");
            // Nothing of the boundary but what a correction has to name.
            let revision = available.then(|| parked.revision());
            assert_eq!(row.get("revision"), revision.as_ref(), "{boundaries:?}");
        }
    });
}

#[test]
fn a_viewer_sees_the_corrective_action_and_not_whether_it_can_be_taken() {
    run(async {
        let parked = Parked::at_gate_of(CORRECTED).await;
        let waiting = vec![parked.boundary("waiting")];
        let row = parked.row(PresetName::Viewer, "inputs", Some(waiting)).await;
        assert_eq!(row["id"], json!(parked.request_id));
        assert_eq!(row["revisionActionId"], json!("changes"));
        assert_eq!(row.get("revisionState"), None);
        assert_eq!(row.get("revision"), None);
    });
}
