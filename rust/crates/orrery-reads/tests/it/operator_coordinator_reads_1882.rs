//! The operator reads a coordinator needs (#1882, protocol 2.84): the runs status filter and inputs
//! across runs. Bounded, cursor-signed and scope-filtered like the collections before them, and refused
//! while the flag is off. From the first half of packages/daemon/test/operator-coordinator-reads-1882.test.ts;
//! operator_workspace_collections.rs has the second.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::principal::{Permission, Principal, RunScope};
use orrery_base::{Json, Result, Subscription, json};
use orrery_js::json::stringify;
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_protocol::generated::operator_reads::OperatorDiscoveryProtocol;
use orrery_reads::operator_read_model::{
    AllowsRun, EventCollections, OperatorReadModel, OperatorReadOptions, operator_event_collections,
};
use orrery_store::{EventFilter, EventListener, EventRange, EventStore, InMemoryEventStore};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::mcp_operator_reads::{Caller, code, credential, ids, options, target, with};
use crate::support::event;

fn owner() -> Principal {
    use Permission::{AgentsRead, ArtifactsRead, PlanRead, RunsRead, WorkflowsRead};
    let permissions = [RunsRead, ArtifactsRead, WorkflowsRead, PlanRead, AgentsRead];
    credential("owner", RunScope::All, &permissions)
}

/// The client preset's shape: its own runs only, and no workspace grant.
fn client() -> Principal {
    use Permission::{ArtifactsRead, InputsAnswer, RunsRead, RunsStart, WorkflowsRead};
    let permissions = [RunsRead, ArtifactsRead, WorkflowsRead, RunsStart, InputsAnswer];
    credential("client", RunScope::Owned, &permissions)
}

/// The owner started `run-a`, and the client the others. A client sees only its own.
fn allows_run() -> AllowsRun {
    Rc::new(|principal, run_id| {
        let started_by = if run_id == "run-a" { "owner" } else { "client" };
        let allowed = principal.scope.runs == RunScope::All || principal.id == started_by;
        Box::pin(async move { Ok(allowed) })
    })
}

fn model(principal: Principal, events: &InMemoryEventStore, coordinator_reads: bool) -> OperatorReadModel {
    model_over(principal, Rc::new(events.clone()), coordinator_reads)
}

fn model_over(principal: Principal, events: Rc<dyn EventStore>, coordinator_reads: bool) -> OperatorReadModel {
    let collections = operator_event_collections(EventCollections {
        events,
        leases: None,
        allows_run: allows_run(),
        live: None,
    });
    OperatorReadModel::new(OperatorReadOptions {
        protocol: OperatorDiscoveryProtocol { major: 2, minor: 85 },
        allows_run: allows_run(),
        coordinator_reads,
        ..options(&Caller::new(principal), collections)
    })
    .unwrap()
}

/// A page of `collection`, 50 rows long unless `more` says otherwise.
async fn page(model: &OperatorReadModel, collection: &str, more: Json) -> Result<Json> {
    let base = json!({ "target": target(), "collection": collection, "limit": 50 });
    crate::mcp_operator_reads::page(model, with(base, more)).await
}

async fn runs_with_inputs() -> InMemoryEventStore {
    let events = InMemoryEventStore::default();
    let append = async |run_id: &str, kind: &str, payload: Json| {
        events.append(event(run_id, kind, payload)).await.unwrap();
    };
    for run_id in ["run-a", "run-b", "run-c"] {
        let created = json!({
            "workflowId": "wf",
            "workflowVersion": "1",
            "vars": {},
            "workspace": { "hostId": "local", "cwd": "/w" },
        });
        append(run_id, "run.created", created).await;
        append(run_id, "run.started", json!({})).await;
        let gate = json!({
            "requestId": format!("gate-{run_id}"),
            "stepRunId": format!("step-{run_id}"),
            "kind": "decision",
            "question": format!("Continue {run_id}?"),
            "options": [{ "id": "yes", "label": "Yes" }],
            "context": {},
        });
        append(run_id, "human.requested", gate).await;
    }
    append("run-c", "run.completed", json!({ "outcome": "success" })).await;
    events
}

#[test]
fn filters_runs_by_display_status() {
    local(async {
        let m = model(owner(), &runs_with_inputs().await, true);
        // With no lease store a row shows the engine's status, and the filter its display fold.
        let finished = json!({ "status": ["succeeded", "failed"] });
        let finished = page(&m, "runs", finished).await.unwrap();
        assert_eq!(ids(&finished), ["run-c"]);
        assert_eq!(finished["items"][0]["status"], "completed");
        let running = page(&m, "runs", json!({ "status": ["running"] })).await.unwrap();
        assert_eq!(ids(&running), ["run-a", "run-b"]);
    });
}

#[test]
fn reads_open_inputs_across_every_run_the_caller_sees_a_client_its_own_runs_only() {
    local(async {
        let events = runs_with_inputs().await;
        let all = page(&model(owner(), &events, true), "inputs", json!({})).await;
        // run-c finished, so its gate is no longer open.
        assert_eq!(ids(&all.unwrap()), ["gate-run-a", "gate-run-b"]);
        let mine = page(&model(client(), &events, true), "inputs", json!({})).await;
        let mine = mine.unwrap();
        assert_eq!(ids(&mine), ["gate-run-b"]);
        assert_eq!(mine["items"][0]["runId"], "run-b");
        assert!(!stringify(&mine).contains("run-a"));
    });
}

#[test]
fn pages_inputs_across_runs_with_a_signed_cursor_that_a_new_input_invalidates() {
    local(async {
        let events = runs_with_inputs().await;
        let m = model(owner(), &events, true);
        let first = page(&m, "inputs", json!({ "limit": 1 })).await.unwrap();
        assert_eq!(ids(&first), ["gate-run-a"]);
        let cursor = first["nextCursor"].as_str().unwrap();
        let from = async |cursor: &str| {
            let asked = json!({ "limit": 1, "cursor": cursor });
            page(&m, "inputs", asked).await.unwrap()
        };
        assert_eq!(ids(&from(cursor).await), ["gate-run-b"]);
        assert_eq!(from(&format!("{cursor}x")).await["restartRequired"], true);
        let late = json!({
            "requestId": "late",
            "stepRunId": "s",
            "kind": "decision",
            "question": "?",
            "options": [],
            "context": {},
        });
        events.append(event("run-a", "human.requested", late)).await.unwrap();
        assert_eq!(from(cursor).await["restartRequired"], true);
    });
}

/// A log that a request is added to right after its last event was first asked for.
struct AskedLate(InMemoryEventStore, Cell<bool>);

#[async_trait(?Send)]
impl EventStore for AskedLate {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.0.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.0.read(run_id).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.0.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        let last = self.0.last_seq(run_id).await?;
        if !self.1.replace(true) {
            let late = json!({
                "requestId": "late",
                "stepRunId": "s",
                "kind": "decision",
                "question": "?",
                "options": [],
                "context": {},
            });
            self.0.append(event(run_id, "human.requested", late)).await?;
        }
        Ok(last)
    }
    async fn revision(&self, run_id: &str) -> Result<Option<String>> {
        self.0.revision(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.0.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.0.subscribe(listener, filter)
    }
}

#[test]
fn finds_a_request_that_came_while_another_page_was_being_read() {
    local(async {
        let events = InMemoryEventStore::default();
        let created = json!({
            "workflowId": "wf",
            "workflowVersion": "1",
            "vars": {},
            "workspace": { "hostId": "local", "cwd": "/w" },
        });
        events.append(event("run-a", "run.created", created)).await.unwrap();
        // It comes after the page took the run's last event, and before it asks whether the run waits.
        let events = Rc::new(AskedLate(events, Cell::new(false)));
        let m = model_over(owner(), events.clone(), true);
        page(&m, "inputs", json!({})).await.unwrap();
        assert!(events.1.get());
        // Nothing else is written to the run: it waits for the answer.
        assert_eq!(ids(&page(&m, "inputs", json!({})).await.unwrap()), ["late"]);
    });
}

#[test]
fn refuses_all_of_it_with_the_flag_off_as_a_2_83_daemon_does() {
    local(async {
        let m = model(owner(), &runs_with_inputs().await, false);
        for (collection, more, expected) in [
            ("inputs", json!({}), "PROTOCOL_MESSAGE"),
            ("runs", json!({ "status": ["running"] }), "PROTOCOL_MESSAGE"),
            ("agents", json!({}), "NOT_SUPPORTED"),
        ] {
            assert_eq!(code(page(&m, collection, more).await), expected, "{collection}");
        }
    });
}

#[test]
fn takes_each_2_84_filter_only_on_the_collections_it_belongs_to() {
    local(async {
        let m = model(owner(), &runs_with_inputs().await, true);
        for (collection, more) in [
            ("events", json!({ "runId": "run-a", "status": ["running"] })),
            ("runs", json!({ "planId": "p" })),
            ("plans", json!({ "itemId": "i" })),
            ("plans", json!({ "runId": "run-a" })),
            ("schedule", json!({})),
        ] {
            let refused = page(&m, collection, more.clone()).await;
            assert_eq!(code(refused), "PROTOCOL_MESSAGE", "{collection} {more}");
        }
    });
}
