//! `packages/daemon/test/security-artifact-references.test.ts`: artifact-reference permissions over
//! real HTTP and socket reads and both socket delivery paths.

use std::rc::Rc;

use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, Json, json};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{PLAN_EVENT_SCHEMA, PlanEvent, PlanEventInput};
use orrery_plan::fixture::PlanFixture;
use orrery_protocol::{
    DaemonCapability, EVENT_APPENDED_PARAMS_SCHEMA, JOURNAL_LIST_RESULT_SCHEMA, RUNS_EVENTS_RESULT_SCHEMA,
    RUNS_GET_RESULT_SCHEMA,
};
use orrery_reads::ReadModel;
use orrery_reads::plan_model::PlanModel;
use orrery_run::orchestrator::OrchestratorControl;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::file_stores;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::security_harness::{Extra, Harness, empty_engine, harness_with, issue, issue_only};
use crate::support::{Caller, Client, run};

const ARTIFACT_ID: &str = "private-artifact-reference";
const STEP_ID: &str = "reference-step";

#[track_caller]
fn assert_names(value: &Json, named: bool) {
    let text = stringify(value);
    assert_eq!(text.contains(ARTIFACT_ID), named, "{text}");
}

/// The events that a client was pushed.
fn events_of(client: &Client) -> Vec<Json> {
    let appended = client
        .notifications
        .iter()
        .filter(|frame| frame["method"] == json!("event.appended"));
    let read = appended.map(|frame| EVENT_APPENDED_PARAMS_SCHEMA.parse(&frame["params"]).unwrap());
    read.map(|params| params["event"].clone()).collect()
}

struct Seqs {
    completed: i64,
    hidden: i64,
}

async fn record_references(h: &Harness) -> Seqs {
    let alice = &h.runs.alice;
    h.record_gate_artifact(ARTIFACT_ID).await;
    let hidden = h.stores.events.read(alice).await.unwrap().last().unwrap().seq;
    let scheduled = json!({
        "stepRunId": STEP_ID,
        "nodeId": "reference-node",
        "nodeType": "agent",
        "attempt": 1,
    });
    h.append("step.scheduled", alice, scheduled).await;
    let started = json!({ "stepRunId": STEP_ID, "inputArtifactIds": [ARTIFACT_ID] });
    h.append("step.started", alice, started).await;
    let result = json!({ "artifactIds": [ARTIFACT_ID], "data": { "kept": true }, "choice": "continue" });
    let completed = json!({ "stepRunId": STEP_ID, "result": result });
    Seqs {
        completed: h.append("step.completed", alice, completed).await,
        hidden,
    }
}

#[track_caller]
fn assert_lifecycle(events: &[Json], ids: &[&str]) {
    let of_the_step = |kind: &str| {
        let mut events = events.iter();
        let wanted = |event: &&Json| event["type"] == json!(kind) && event["payload"]["stepRunId"] == json!(STEP_ID);
        events.find(wanted).unwrap_or_else(|| panic!("no {kind}")).clone()
    };
    assert_includes(
        &of_the_step("step.started"),
        json!({ "payload": { "inputArtifactIds": ids } }),
    );
    let result = json!({ "artifactIds": ids, "data": { "kept": true }, "choice": "continue" });
    assert_includes(
        &of_the_step("step.completed"),
        json!({ "payload": { "result": result } }),
    );
}

fn list(value: &Json) -> &[Json] {
    value.as_array().unwrap()
}

/// `{ ...value, ...changes }`.
fn with(value: &Json, changes: Json) -> Json {
    let mut value = value.clone();
    for (name, change) in changes.as_object().unwrap() {
        value[name] = change.clone();
    }
    value
}

fn step_of(view: &Json) -> &Json {
    let mut steps = list(&view["steps"]).iter();
    steps.find(|step| step["id"] == json!(STEP_ID)).unwrap()
}

fn withheld_steps(view: &Json) -> Json {
    let without = |step| with(step, json!({ "inputArtifactIds": [], "outputArtifactIds": [] }));
    list(&view["steps"]).iter().map(without).collect()
}

/// What `reader`, who does not read artifacts, is answered about alice's run, beside what `full` is.
async fn compare_reads(mut reader: Caller<'_>, mut full: Caller<'_>, run_id: &str, seq: &Seqs) {
    let params = json!({ "runId": run_id });
    let view = reader.read("runs.get", &params).await;
    let view = RUNS_GET_RESULT_SCHEMA.parse(&view).unwrap();
    let full_view = full.read("runs.get", &params).await;
    let full_view = RUNS_GET_RESULT_SCHEMA.parse(&full_view).unwrap();
    let shown = json!({ "inputArtifactIds": [ARTIFACT_ID], "outputArtifactIds": [ARTIFACT_ID] });
    assert_includes(step_of(&full_view), shown);
    let mut artifacts = list(&full_view["artifacts"]).iter();
    assert!(artifacts.any(|artifact| artifact["id"] == json!(ARTIFACT_ID)));
    let withheld = json!({ "artifacts": [], "steps": withheld_steps(&full_view) });
    assert_eq!(view, with(&full_view, withheld));
    assert_names(&view, false);

    assert_names(&reader.read("inputs.list", &params).await, false);
    assert_names(&full.read("inputs.list", &params).await, true);

    let events = reader.read("runs.events", &params).await;
    let events = RUNS_EVENTS_RESULT_SCHEMA.parse(&events).unwrap();
    let full_events = full.read("runs.events", &params).await;
    let full_events = RUNS_EVENTS_RESULT_SCHEMA.parse(&full_events).unwrap();
    assert_lifecycle(list(&events["events"]), &[]);
    assert_lifecycle(list(&full_events["events"]), &[ARTIFACT_ID]);
    assert_names(&events, false);
    for field in ["nextCursor", "prevCursor", "hasMore", "lastSeq"] {
        assert_eq!(events.get(field), full_events.get(field), "{field}");
    }
    for cursor in [json!({ "after": seq.hidden - 1 }), json!({ "before": seq.hidden + 1 })] {
        let params = with(&with(&params, cursor), json!({ "limit": 1 }));
        let page = reader.read("runs.events", &params).await;
        let page = RUNS_EVENTS_RESULT_SCHEMA.parse(&page).unwrap();
        let full_page = full.read("runs.events", &params).await;
        let full_page = RUNS_EVENTS_RESULT_SCHEMA.parse(&full_page).unwrap();
        assert_eq!(page, with(&full_page, json!({ "events": [] })));
        assert_eq!(page["nextCursor"], json!(seq.hidden));
        assert_eq!(page["prevCursor"], json!(seq.hidden));
        assert_eq!(page["lastSeq"], json!(seq.completed));
    }
}

/// Over HTTP, a live socket and a replay, and without a change to the durable history.
async fn withholds_ids(runs: RunScope) {
    let dir = tempfile::tempdir().unwrap();
    let stores = file_stores(dir.path().to_str().unwrap(), None, None).unwrap();
    let h = harness_with(Extra {
        stores: Some(stores),
        ..Extra::default()
    })
    .await;
    let alice = h.runs.alice.as_str();
    let token = issue_only(&h.credentials, "alice", &[Permission::RunsRead], runs)
        .await
        .token;
    let allowed_token = match runs {
        RunScope::Owned => &h.tokens.alice,
        RunScope::All => &h.tokens.owner,
    };
    // The restricted listener goes first: mutating a shared event would break the reader after it.
    let mut restricted = Client::open_as(&h.daemon, &token).await;
    let mut allowed = Client::open_as(&h.daemon, allowed_token).await;
    for client in [&mut restricted, &mut allowed] {
        client.subscribe(json!({ "runId": alice })).await;
    }
    let seq = record_references(&h).await;
    for client in [&mut restricted, &mut allowed] {
        let completed =
            |frame: &Json| frame["method"] == json!("event.appended") && frame["params"]["seq"] == json!(seq.completed);
        client.wait_until(completed).await;
    }
    let history_file = dir.path().join("runs").join(format!("{alice}.jsonl"));
    let durable_before = std::fs::read_to_string(&history_file).unwrap();
    assert!(durable_before.contains(ARTIFACT_ID));
    let history = async || to_value(&h.stores.events.read(alice).await.unwrap());
    let history_before = history().await;
    assert_lifecycle(list(&history_before), &[ARTIFACT_ID]);

    let (reader, full) = (Caller::Http(&h.daemon, &token), Caller::Http(&h.daemon, allowed_token));
    compare_reads(reader, full, alice, &seq).await;
    let (reader, full) = (Caller::Socket(&mut restricted), Caller::Socket(&mut allowed));
    compare_reads(reader, full, alice, &seq).await;
    assert_lifecycle(&events_of(&restricted), &[]);
    assert_lifecycle(&events_of(&allowed), &[ARTIFACT_ID]);
    assert_names(&to_value(&restricted.frames), false);

    // Replay the same durable events after restricted live delivery and both read paths.
    let mut replay = Client::open_as(&h.daemon, &token).await;
    let mut full_replay = Client::open_as(&h.daemon, allowed_token).await;
    for client in [&mut replay, &mut full_replay] {
        client.subscribe(json!({ "runId": alice, "since": 0 })).await;
    }
    assert_lifecycle(&events_of(&replay), &[]);
    assert_lifecycle(&events_of(&full_replay), &[ARTIFACT_ID]);
    assert_names(&to_value(&replay.frames), false);
    let seqs = |events: Vec<Json>| -> Vec<Json> { events.iter().map(|event| event["seq"].clone()).collect() };
    let mut readable = events_of(&full_replay);
    readable.retain(|event| !["artifact.recorded", "step.inputs"].contains(&event["type"].as_str().unwrap()));
    assert_eq!(seqs(events_of(&replay)), seqs(readable));

    assert_eq!(std::fs::read_to_string(&history_file).unwrap(), durable_before);
    assert_eq!(history().await, history_before);
    let state = h.orchestrator.get_state(alice).await.unwrap();
    let step = &state.steps[STEP_ID];
    assert_eq!(step.input_artifact_ids, [ARTIFACT_ID]);
    assert_eq!(step.result.as_ref().unwrap().artifact_ids, [ARTIFACT_ID]);
    let final_view = h.rpc(allowed_token, "runs.get", json!({ "runId": alice })).await;
    let shown = &step_of(&final_view["result"])["outputArtifactIds"];
    assert_eq!(*shown, json!([ARTIFACT_ID]));
    h.close().await;
}

#[test]
fn withholds_ids_with_owned_run_scope() {
    run(withholds_ids(RunScope::Owned));
}

#[test]
fn withholds_ids_with_all_run_scope() {
    run(withholds_ids(RunScope::All));
}

/// A daemon over the plan fixture, with a reader of plans who does not read artifacts and an owner.
struct Planned {
    fixture: PlanFixture,
    daemon: DaemonHandle,
    plans: Rc<PlanModel>,
    reader: String,
    owner: String,
}

impl Planned {
    async fn new() -> Self {
        let fixture = PlanFixture::new().await;
        let clock: Rc<dyn Clock> = Rc::new(fixture.clock.clone());
        let orchestrator: Rc<dyn OrchestratorControl> = empty_engine((*fixture.stores).clone(), clock);
        let plans = Rc::new(PlanModel::new(fixture.plan.clone(), orchestrator.clone(), None));
        let engine = EngineSource::new(orchestrator.clone());

        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        // runs.read too: without it a plan read withholds run ids (#366), and this test is about
        // artifact references alone.
        let permissions = [Permission::PlanRead, Permission::RunsRead];
        let reader = issue_only(&credentials, "planner", &permissions, RunScope::All).await;
        let owner = issue(&credentials, "owner", PresetName::Owner).await;
        let mut sources = MethodSources::new("artifact-test", vec![DaemonCapability::PlanRead]);
        sources.reads = Some(Rc::new(ReadModel::new(orchestrator, None)));
        sources.plans = Some(plans.clone());
        sources.source = Some(engine.clone());
        let auth = TokenAuthOptions::new(credentials, OwnershipStore::in_memory(), engine);
        let options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        Planned {
            fixture,
            daemon: start_daemon(options).await.unwrap(),
            plans,
            reader: reader.token,
            owner: owner.token,
        }
    }

    async fn journal(&self) -> Json {
        to_value(&self.fixture.plan.journal_of(&self.fixture.plan_id).await.unwrap())
    }

    /// Append an entry that came of the artifact, and get its `seq`.
    async fn add(&self, kind: &str, payload: Json) -> i64 {
        let event = json!({
            "id": "jrn",
            "seq": 0,
            "at": "2026-03-01T09:00:00.000Z",
            "planId": self.fixture.plan_id,
            "type": kind,
            "origin": origin(),
            "payload": payload,
        });
        let event: PlanEvent = PLAN_EVENT_SCHEMA.read(&event).unwrap();
        let input = PlanEventInput {
            plan_id: event.plan_id,
            origin: event.origin,
            payload: event.payload,
        };
        self.fixture.stores.plan.journal.append(input).await.unwrap().seq
    }

    /// The page of `full`, who reads artifacts, and what `reader` is answered in its place.
    async fn pages(&self, (reader, full): &mut (Caller<'_>, Caller<'_>), params: &Json) -> (Json, Json) {
        let page = reader.read("journal.list", params).await;
        let full_page = full.read("journal.list", params).await;
        (
            JOURNAL_LIST_RESULT_SCHEMA.parse(&page).unwrap(),
            JOURNAL_LIST_RESULT_SCHEMA.parse(&full_page).unwrap(),
        )
    }
}

fn origin() -> Json {
    json!({ "kind": "artifact", "artifactId": ARTIFACT_ID, "runId": "origin-run", "actor": "planner" })
}

/// Projects only typed artifact links and summaries over HTTP and the socket, preserving journal
/// entries and cursors.
#[test]
fn projects_only_typed_artifact_links_of_the_plan_journal() {
    run(async {
        let planned = Planned::new().await;
        let plan_id = &planned.fixture.plan_id;
        let original = planned.journal().await;
        let first = |kind: &str| {
            let mut entries = list(&original).iter();
            let entry = entries.find(|entry| entry["type"] == json!(kind));
            entry.unwrap_or_else(|| panic!("no {kind}"))["payload"].clone()
        };
        let item = first("work-item.added")["workItem"].clone();
        let produced = with(&item, json!({ "produced": { "spec": ARTIFACT_ID } }));
        planned.add("work-item.added", json!({ "workItem": produced })).await;
        let changes = json!({ "status": "done", "produced": { "spec": ARTIFACT_ID } });
        let updated = planned
            .add(
                "work-item.updated",
                json!({ "workItemId": item["id"], "changes": changes }),
            )
            .await;
        let of_the_artifact = |entity: &Json| with(entity, json!({ "origin": origin() }));
        let dependency = of_the_artifact(&first("dependency.added")["dependency"]);
        planned
            .add("dependency.added", json!({ "dependency": dependency }))
            .await;
        let risk = first("risk.raised")["risk"].clone();
        planned
            .add("risk.raised", json!({ "risk": of_the_artifact(&risk) }))
            .await;
        let changes = json!({ "origin": origin(), "status": "mitigated" });
        planned
            .add("risk.updated", json!({ "riskId": risk["id"], "changes": changes }))
            .await;
        let decision = first("decision.opened")["decision"].clone();
        planned
            .add("decision.opened", json!({ "decision": of_the_artifact(&decision) }))
            .await;
        let changes = json!({ "origin": origin(), "title": "kept title" });
        planned
            .add(
                "decision.updated",
                json!({ "decisionId": decision["id"], "changes": changes }),
            )
            .await;
        // These arbitrary patch fields are not schema-defined artifact links and must survive.
        let custom = json!({ "custom": { "artifactId": "user-value", "produced": { "custom": "value" } } });
        planned
            .add(
                "work-item.updated",
                json!({ "workItemId": item["id"], "changes": custom }),
            )
            .await;
        let issues = json!([format!("Rejected {ARTIFACT_ID}")]);
        let hidden = planned
            .add(
                "signals.rejected",
                json!({ "artifactId": ARTIFACT_ID, "issues": issues }),
            )
            .await;
        let before = planned.journal().await;

        let daemon = &planned.daemon;
        let mut restricted = Client::open_as(daemon, &planned.reader).await;
        let mut allowed = Client::open_as(daemon, &planned.owner).await;
        let http = (
            Caller::Http(daemon, &planned.reader),
            Caller::Http(daemon, &planned.owner),
        );
        let socket = (Caller::Socket(&mut restricted), Caller::Socket(&mut allowed));
        for mut readers in [http, socket] {
            let params = json!({ "planId": plan_id, "limit": 500 });
            let (page, full_page) = planned.pages(&mut readers, &params).await;
            let own = planned.plans.journal_list(&from_value(params).unwrap()).await.unwrap();
            assert_eq!(full_page, to_value(&own));
            assert_names(&full_page, true);
            assert_names(&page, false);
            for field in ["nextCursor", "prevCursor", "hasMore", "lastSeq"] {
                assert_eq!(page.get(field), full_page.get(field), "{field}");
            }
            let entry = |seq: i64| {
                let mut entries = list(&page["entries"]).iter();
                entries.find(|entry| entry["seq"] == json!(seq)).unwrap()
            };
            let slug = item["slug"].as_str().unwrap();
            let shown = json!({
                "origin": { "kind": "artifact", "runId": "origin-run", "actor": "planner" },
                "payload": { "changes": { "status": "done", "produced": {} } },
                "summary": format!(r#"{slug} {{"status":"done","produced":{{}}}}"#),
            });
            assert_includes(entry(updated), shown);
            assert_includes(&entry(hidden - 1)["payload"], json!({ "changes": custom }));
            for cursor in [json!({ "after": hidden - 1 }), json!({ "before": hidden + 1 })] {
                let query = with(&json!({ "planId": plan_id, "limit": 1 }), cursor);
                let (empty, full_hidden) = planned.pages(&mut readers, &query).await;
                assert_eq!(empty, with(&full_hidden, json!({ "entries": [] })));
                assert_eq!(empty["nextCursor"], json!(hidden));
                assert_eq!(empty["prevCursor"], json!(hidden));
            }
        }
        assert_eq!(planned.journal().await, before);
        daemon.close().await.unwrap();
    });
}
