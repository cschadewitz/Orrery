//! packages/core/test/run-actor-365.test.ts: who started, answered and cancelled a run, projected from
//! its log as principal ids only (#365).

use orrery_core::events::{reduce_run, reduce_run_summary, run_summary};
use orrery_js::json;
use orrery_model::{OrreryEvent, RunStatus};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::support::{Log, created};

fn log(actors: bool) -> Vec<OrreryEvent> {
    let log = Log::default();
    let by = |actor: Value, mut payload: Value| {
        if actors {
            payload["actor"] = actor;
        }
        payload
    };
    let alice = json!({ "principalId": "alice", "credentialId": "cred-a" });
    let bob = json!({ "principalId": "bob" });
    [
        ("run.created", by(alice.clone(), created(json!({}), json!({})))),
        ("run.started", json!({})),
        (
            "step.scheduled",
            json!({ "stepRunId": "s1", "nodeId": "gate", "nodeType": "gate", "attempt": 1 }),
        ),
        ("step.started", json!({ "stepRunId": "s1", "inputArtifactIds": [] })),
        (
            "human.requested",
            json!({
                "stepRunId": "s1", "requestId": "in_1", "kind": "decision", "question": "Ship?",
                "options": [{ "id": "yes", "label": "yes" }], "context": {},
            }),
        ),
        (
            "human.answered",
            by(bob, json!({ "stepRunId": "s1", "requestId": "in_1", "answer": "yes" })),
        ),
        ("run.cancelled", by(alice, json!({ "reason": "stop" }))),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (kind, payload))| log.ev_at(kind, payload, &format!("2026-01-01T00:00:0{}.000Z", i + 1)))
    .collect()
}

#[test]
fn projects_started_by_cancelled_by_and_answered_by_without_a_credential_id() {
    let state = reduce_run(&log(true)).unwrap();
    let run = json::to_value(&state.run);
    assert_eq!(run["startedBy"], json!({ "principalId": "alice" }));
    assert_eq!(run["cancelledBy"], json!({ "principalId": "alice" }));
    let inputs = json::to_value(&state.human_inputs);
    assert_eq!(inputs["in_1"]["answeredBy"], json!({ "principalId": "bob" }));
    let summary = reduce_run_summary(&log(true)).unwrap();
    let written = json::to_value(&summary);
    assert_eq!(written["startedBy"], json!({ "principalId": "alice" }));
    assert_eq!(written["cancelledBy"], json!({ "principalId": "alice" }));
    assert_eq!(run_summary(&state), summary);
    assert!(!json::stringify(&json!([run, written, inputs])).contains("cred-a"));
}

#[test]
fn reads_a_log_written_before_actors_were_recorded_unchanged_naming_nobody() {
    let state = reduce_run(&log(false)).unwrap();
    let run = json::to_value(&state.run);
    assert_eq!(run.get("startedBy"), None);
    assert_eq!(run.get("cancelledBy"), None);
    assert_eq!(json::to_value(&state.human_inputs)["in_1"].get("answeredBy"), None);
    assert_eq!(state.run.status, RunStatus::Cancelled);
    assert_eq!(reduce_run_summary(&log(false)).unwrap(), run_summary(&state));
}
