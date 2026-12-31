//! packages/core/test/reduce.test.ts

use orrery_base::OrreryError;
use orrery_core::events::{RUN_SUMMARY_EVENT_TYPES, reduce_run, reduce_run_summary, run_summary};
use orrery_js::json;
use orrery_model::{OrreryEvent, RunOutcome, RunStatus, StepStatus};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::support::{Log, artifact, created};

fn must_name_run_created(error: &OrreryError) {
    assert_eq!(error.code(), "RUN_STATE");
    assert_eq!(error.to_string(), "cannot reduce: first event must be run.created");
}

#[test]
fn projects_events_into_run_state() {
    let log = Log::default();
    let events = [
        log.ev("run.created", created(json!({ "a": 1 }), json!({}))),
        log.ev("run.started", json!({})),
        log.ev(
            "step.scheduled",
            json!({ "stepRunId": "step_1", "nodeId": "plan", "nodeType": "agent", "attempt": 1 }),
        ),
        log.ev("step.started", json!({ "stepRunId": "step_1", "inputArtifactIds": [] })),
        log.ev("step.waiting", json!({ "stepRunId": "step_1", "on": "agent-turn" })),
        log.ev(
            "artifact.recorded",
            json!({ "stepRunId": "step_1", "artifact": artifact("art_1") }),
        ),
        log.ev(
            "step.completed",
            json!({ "stepRunId": "step_1", "result": { "artifactIds": ["art_1"], "data": {} } }),
        ),
        log.ev("vars.set", json!({ "vars": { "b": 2 } })),
        log.ev("run.completed", json!({ "outcome": "success" })),
    ];
    let s = reduce_run(&events).unwrap();
    assert_eq!(s.run.status, RunStatus::Completed);
    assert_eq!(json::to_value(&s.run.vars), json!({ "a": 1, "b": 2 }));
    assert_eq!(s.steps["step_1"].status, StepStatus::Completed);
    assert_eq!(s.steps["step_1"].result.as_ref().unwrap().artifact_ids, ["art_1"]);
    assert_eq!(s.artifacts.keys().collect::<Vec<_>>(), ["art_1"]);
    assert_eq!(s.last_seq, 8);
}

#[test]
fn tracks_child_runs_per_branch_with_their_final_status() {
    let log = Log::default();
    let events = [
        log.ev("run.created", created(json!({}), json!({}))),
        log.ev("run.started", json!({})),
        log.ev(
            "step.scheduled",
            json!({ "stepRunId": "step_1", "nodeId": "par", "nodeType": "parallel", "attempt": 2 }),
        ),
        log.ev(
            "child.spawned",
            json!({ "stepRunId": "step_1", "childRunId": "run_a", "branch": "a", "resumed": true }),
        ),
        log.ev(
            "child.spawned",
            json!({ "stepRunId": "step_1", "childRunId": "run_b", "branch": "b" }),
        ),
        log.ev(
            "child.finished",
            json!({ "stepRunId": "step_1", "childRunId": "run_a", "status": "completed", "outcome": "success" }),
        ),
    ];
    let s = reduce_run(&events).unwrap();
    assert_eq!(s.steps["step_1"].child_run_ids, ["run_a", "run_b"]);
    assert_eq!(
        json::to_value(&s.steps["step_1"].children),
        json!([
            { "runId": "run_a", "branch": "a", "resumed": true, "status": "completed", "outcome": "success" },
            { "runId": "run_b", "branch": "b" },
        ])
    );
}

#[test]
fn keeps_artifact_ids_recorded_during_a_step_when_step_completed_does_not_repeat_them() {
    let log = Log::default();
    let events = [
        log.ev("run.created", created(json!({}), json!({}))),
        log.ev("run.started", json!({})),
        log.ev(
            "step.scheduled",
            json!({ "stepRunId": "step_1", "nodeId": "decide", "nodeType": "decision", "attempt": 1 }),
        ),
        log.ev("step.started", json!({ "stepRunId": "step_1", "inputArtifactIds": [] })),
        log.ev(
            "artifact.recorded",
            json!({ "stepRunId": "step_1", "artifact": artifact("art_1") }),
        ),
        log.ev(
            "artifact.recorded",
            json!({ "stepRunId": "step_1", "artifact": artifact("art_2") }),
        ),
        log.ev(
            "decision.resolved",
            json!({ "stepRunId": "step_1", "choice": "approve", "source": "agent" }),
        ),
        // Executor result repeats one recorded id, adds a new one, and omits art_2.
        log.ev(
            "step.completed",
            json!({
                "stepRunId": "step_1",
                "result": { "choice": "approve", "artifactIds": ["art_1", "art_3"], "data": { "k": 1 } },
            }),
        ),
    ];
    let s = reduce_run(&events).unwrap();
    let r = s.steps["step_1"].result.as_ref().unwrap();
    assert_eq!(r.artifact_ids, ["art_1", "art_2", "art_3"]);
    assert_eq!(r.choice.as_deref(), Some("approve"));
    assert_eq!(json::to_value(&r.data), json!({ "k": 1 }));
}

#[test]
fn uses_the_step_completed_result_as_is_when_nothing_was_recorded_during_the_step() {
    let log = Log::default();
    let events = [
        log.ev("run.created", created(json!({}), json!({}))),
        log.ev(
            "step.scheduled",
            json!({ "stepRunId": "step_1", "nodeId": "noop", "nodeType": "noop", "attempt": 1 }),
        ),
        log.ev("step.started", json!({ "stepRunId": "step_1", "inputArtifactIds": [] })),
        log.ev(
            "step.completed",
            json!({ "stepRunId": "step_1", "result": { "artifactIds": ["art_9"], "data": {} } }),
        ),
    ];
    let s = reduce_run(&events).unwrap();
    assert_eq!(
        json::to_value(&s.steps["step_1"].result),
        json!({ "artifactIds": ["art_9"], "data": {} })
    );
}

#[test]
fn accumulates_step_inputs_ids_without_duplicates() {
    let log = Log::default();
    let events = [
        log.ev("run.created", created(json!({}), json!({}))),
        log.ev(
            "step.scheduled",
            json!({ "stepRunId": "step_1", "nodeId": "review", "nodeType": "agent", "attempt": 1 }),
        ),
        log.ev("step.started", json!({ "stepRunId": "step_1", "inputArtifactIds": [] })),
        // A step may resolve inputs more than once (prompt inputs, then a `present` lookup).
        log.ev(
            "step.inputs",
            json!({ "stepRunId": "step_1", "artifactIds": ["art_1", "art_2"] }),
        ),
        log.ev(
            "step.inputs",
            json!({ "stepRunId": "step_1", "artifactIds": ["art_2", "art_3"] }),
        ),
        log.ev(
            "step.completed",
            json!({ "stepRunId": "step_1", "result": { "artifactIds": [], "data": {} } }),
        ),
    ];
    let s = reduce_run(&events).unwrap();
    assert_eq!(s.steps["step_1"].input_artifact_ids, ["art_1", "art_2", "art_3"]);
}

/// Event-indexed dictionaries hold only own keys. Rust has no prototypes, so what is left to test is
/// that these names are ordinary ones.
mod inherited_keys {
    use pretty_assertions::assert_eq;

    use super::*;

    const INHERITED: [&str; 4] = ["__proto__", "constructor", "toString", "hasOwnProperty"];

    #[test]
    fn refuses_an_inherited_key_as_a_step_id() {
        for id in INHERITED {
            let log = Log::default();
            let error = reduce_run(&[
                log.ev("run.created", created(json!({}), json!({}))),
                log.ev("step.started", json!({ "stepRunId": id, "inputArtifactIds": [] })),
            ])
            .unwrap_err();
            assert_eq!(error.code(), "RUN_STATE");
            assert_eq!(
                error.to_string(),
                format!("event step.started refers to unknown step {id}")
            );
            assert_eq!(json::to_value(&error.details()), json!({ "seq": 1 }));
        }
    }

    #[test]
    fn records_an_inherited_key_as_an_ordinary_step_artifact_and_human_input() {
        for id in INHERITED {
            let log = Log::default();
            let s = reduce_run(&[
                log.ev("run.created", created(json!({}), json!({}))),
                log.ev(
                    "step.scheduled",
                    json!({ "stepRunId": id, "nodeId": "n", "nodeType": "agent", "attempt": 1 }),
                ),
                log.ev("step.started", json!({ "stepRunId": id, "inputArtifactIds": [] })),
                log.ev(
                    "artifact.recorded",
                    json!({ "stepRunId": id, "artifact": artifact(id) }),
                ),
                log.ev(
                    "human.requested",
                    json!({
                        "stepRunId": id, "requestId": id, "kind": "question", "question": "?", "options": [],
                        "context": {},
                    }),
                ),
                log.ev(
                    "human.answered",
                    json!({ "stepRunId": id, "requestId": id, "answer": "yes" }),
                ),
                log.ev(
                    "step.completed",
                    json!({ "stepRunId": id, "result": { "artifactIds": [], "data": {} } }),
                ),
            ])
            .unwrap();
            assert_eq!(s.steps.keys().collect::<Vec<_>>(), [id]);
            assert_eq!(s.artifacts.keys().collect::<Vec<_>>(), [id]);
            assert_eq!(s.human_inputs.keys().collect::<Vec<_>>(), [id]);
            assert_eq!(s.steps[id].status, StepStatus::Completed);
            assert_eq!(s.steps[id].result.as_ref().unwrap().artifact_ids, [id]);
            assert_eq!(s.human_inputs[id].answer.as_deref(), Some("yes"));
        }
    }

    #[test]
    fn ignores_an_answer_to_an_inherited_key_that_was_never_asked() {
        for id in INHERITED {
            let log = Log::default();
            let s = reduce_run(&[
                log.ev("run.created", created(json!({}), json!({}))),
                log.ev(
                    "human.answered",
                    json!({ "stepRunId": id, "requestId": id, "answer": "yes" }),
                ),
            ])
            .unwrap();
            assert!(s.human_inputs.is_empty());
        }
    }

    #[test]
    fn sets_an_inherited_key_as_an_ordinary_var() {
        let log = Log::default();
        let vars = json::parse(r#"{"__proto__": {"polluted": true}, "b": 2}"#).unwrap();
        let s = reduce_run(&[
            log.ev("run.created", created(json!({ "a": 1 }), json!({}))),
            log.ev("vars.set", json!({ "vars": vars })),
        ])
        .unwrap();
        let mut keys: Vec<&String> = s.run.vars.keys().collect();
        keys.sort();
        assert_eq!(keys, ["__proto__", "a", "b"]);
        assert!(!s.run.vars.contains_key("polluted"));
    }
}

#[test]
fn rejects_logs_that_do_not_start_with_run_created() {
    let log = Log::default();
    let error = reduce_run(&[log.ev("run.started", json!({}))]).unwrap_err();
    must_name_run_created(&error);
    assert_eq!(json::to_value(&error.details()), json!({ "first": "run.started" }));
    let error = reduce_run(&[]).unwrap_err();
    must_name_run_created(&error);
    assert_eq!(json::to_value(&error.details()), json!({}));
}

/// The summary reducer mirrors `apply_event`'s run-level cases; these logs pin them together.
mod summary {
    use pretty_assertions::assert_eq;

    use super::*;

    fn matches_the_full_projection(events: &[(&str, Value)]) {
        let log = Log::default();
        let events: Vec<OrreryEvent> = events
            .iter()
            .map(|(kind, payload)| log.ev(kind, payload.clone()))
            .collect();
        let full = run_summary(&reduce_run(&events).unwrap());
        assert_eq!(reduce_run_summary(&events).unwrap(), full);
        let filtered = events
            .iter()
            .filter(|event| RUN_SUMMARY_EVENT_TYPES.contains(&event.event_type()));
        assert_eq!(reduce_run_summary(filtered).unwrap(), full);
    }

    #[test]
    fn waiting_on_a_step() {
        matches_the_full_projection(&[
            (
                "run.created",
                created(
                    json!({ "a": 1 }),
                    json!({ "requestId": "req_1", "parentRunId": "run_0" }),
                ),
            ),
            ("run.started", json!({})),
            (
                "step.scheduled",
                json!({ "stepRunId": "step_1", "nodeId": "plan", "nodeType": "agent", "attempt": 1 }),
            ),
            ("step.started", json!({ "stepRunId": "step_1", "inputArtifactIds": [] })),
            ("step.waiting", json!({ "stepRunId": "step_1", "on": "agent-turn" })),
            (
                "agent.update",
                json!({
                    "stepRunId": "step_1",
                    "sessionId": "s",
                    "update": { "kind": "agent_message_chunk", "text": "noise \"type\":\"run.completed\" noise" },
                }),
            ),
        ]);
    }

    #[test]
    fn back_to_running_after_the_step_finishes() {
        matches_the_full_projection(&[
            ("run.created", created(json!({}), json!({}))),
            ("run.started", json!({})),
            (
                "step.scheduled",
                json!({ "stepRunId": "step_1", "nodeId": "plan", "nodeType": "agent", "attempt": 1 }),
            ),
            ("step.waiting", json!({ "stepRunId": "step_1", "on": "agent-turn" })),
            (
                "step.completed",
                json!({ "stepRunId": "step_1", "result": { "artifactIds": [], "data": {} } }),
            ),
        ]);
    }

    #[test]
    fn paused_then_resumed_and_completed() {
        matches_the_full_projection(&[
            ("run.created", created(json!({}), json!({}))),
            ("run.started", json!({})),
            ("run.paused", json!({ "reason": "human gate" })),
            ("run.resumed", json!({})),
            ("run.completed", json!({ "outcome": "success" })),
        ]);
    }

    #[test]
    fn failed() {
        matches_the_full_projection(&[
            ("run.created", created(json!({}), json!({}))),
            ("run.started", json!({})),
            (
                "run.failed",
                json!({ "error": { "code": "STEP_FAILED", "message": "boom" } }),
            ),
        ]);
    }

    #[test]
    fn cancelled() {
        matches_the_full_projection(&[
            ("run.created", created(json!({}), json!({}))),
            ("run.cancelled", json!({ "reason": "user" })),
        ]);
    }

    #[test]
    fn rejects_logs_that_do_not_start_with_run_created() {
        let log = Log::default();
        must_name_run_created(&reduce_run_summary(&[log.ev("run.started", json!({}))]).unwrap_err());
    }

    #[test]
    fn preserves_safe_configuration_provenance_through_summary_schema_parsing() {
        let provenance = json!({
            "configGeneration": "generation-a",
            "workflow": { "id": "wf", "version": "1", "revision": "digest" },
            "inputs": [{ "name": "token", "source": "caller", "value": "[REDACTED]" }],
            "selections": [],
        });
        let log = Log::default();
        let summary =
            reduce_run_summary(&[log.ev("run.created", created(json!({}), json!({ "provenance": provenance })))])
                .unwrap();
        assert_eq!(json::to_value(&summary)["provenance"], provenance);
        assert_eq!(summary.status, RunStatus::Created);
        assert_eq!(summary.outcome, None::<RunOutcome>);
    }
}
