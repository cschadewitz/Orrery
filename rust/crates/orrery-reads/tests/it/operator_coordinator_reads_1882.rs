//! The operator reads a coordinator needs (#1882, protocol 2.84): the runs status filter and inputs
//! across runs. Bounded, cursor-signed and scope-filtered like the collections before them, and refused
//! while the flag is off. From the first half of packages/daemon/test/operator-coordinator-reads-1882.test.ts;
//! operator_workspace_collections.rs has the second.

use std::rc::Rc;

use orrery_auth::principal::{Permission, Principal, RunScope};
use orrery_base::{Json, Result, json};
use orrery_js::json::stringify;
use orrery_protocol::generated::operator_reads::OperatorDiscoveryProtocol;
use orrery_reads::operator_read_model::{
    AllowsRun, EventCollections, OperatorReadModel, OperatorReadOptions, operator_event_collections,
};
use orrery_store::{EventStore as _, InMemoryEventStore};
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
    let collections = operator_event_collections(EventCollections {
        events: Rc::new(events.clone()),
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
