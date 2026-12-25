//! From packages/protocol/test/one-off-2440.test.ts: the one-off workflow shapes a client reads.

use orrery_core::workflow::{OneOffCheckContext, OneOffPart, check_one_off_workflow, one_off_parts};
use orrery_model::{CheckOneOffWorkflowArgs, WorkflowDefinition};
use orrery_protocol::one_off::*;
use orrery_protocol::{COORDINATOR_ONE_OFF_ACTION_ARGS_SCHEMA, RUN_SUMMARY_VIEW_SCHEMA};
use orrery_schema::Parse as _;
use serde_json::{Value, json};
use std::sync::Arc;

fn example() -> Value {
    orrery_js::json::parse(ONE_OFF_ACTION_EXAMPLE).unwrap()
}

fn digest() -> String {
    format!("sha256:{}", "0".repeat(64))
}

/// Whether the checked part of the example is accepted with `field` replaced.
fn accepts(field: &str, value: Value) -> bool {
    let mut checked = example()["checked"].take();
    checked[field] = value;
    COORDINATOR_CHECKED_ONE_OFF_SCHEMA.accepts(&checked)
}

#[test]
fn the_example_fits_its_schema_and_an_action() {
    let args = COORDINATOR_ONE_OFF_ACTION_ARGS_SCHEMA.safe_parse(&example()).unwrap();
    assert_eq!(args, example());
    let bytes = orrery_js::json::stringify(&args).len() as i64;
    assert!(bytes < orrery_model::COORDINATOR_ACTION_ARGS_MAX);
}

/// The example is one the check accepts, with facts for exactly the parts of its graph.
#[test]
fn the_example_says_what_the_check_finds() {
    let args = example();
    let checked = check_one_off_workflow(
        &CheckOneOffWorkflowArgs::parse(&json!({ "graph": args["graph"], "inputs": args["inputs"] })).unwrap(),
        &OneOffCheckContext::new(
            |id| {
                let plain = json!({ "id": id, "name": id, "start": "s", "nodes": { "s": { "type": "start" } } });
                Some(Arc::new(WorkflowDefinition::parse(&plain).unwrap()))
            },
            |_| true,
            |_| true,
        ),
    );
    let result = orrery_js::json::to_value(&checked.validation);
    assert_eq!(result, json!({ "ok": true, "errors": [], "warnings": [] }));
    let parts = one_off_parts(&checked.checked.unwrap().graph, "graph");
    let stated = |list: &str| -> Vec<Value> {
        let facts = args["checked"][list].as_array().unwrap();
        facts.iter().map(|fact| fact["path"].clone()).collect()
    };
    let (mut agents, mut runs, mut questions) = (Vec::new(), Vec::new(), Vec::new());
    for part in &parts {
        match part {
            OneOffPart::Agent { path, .. } => agents.push(json!(path)),
            OneOffPart::Workflow { path, .. } => runs.push(json!(path)),
            OneOffPart::Question { path, automatic, .. } => {
                questions.push(json!({ "path": path, "automatic": orrery_js::json::to_value(automatic) }));
            }
            OneOffPart::Choice { .. } => {}
        }
    }
    assert_eq!(stated("agents"), agents);
    assert_eq!(stated("runs"), runs);
    assert_eq!(args["checked"]["questions"], Value::Array(questions));
}

#[test]
fn every_published_workflow_that_would_run_has_an_entry_through_another_too() {
    let checked = example()["checked"].take();
    let (suite, docs) = (&checked["workflows"][0], &checked["workflows"][1]);
    assert!(accepts("workflows", json!([suite, docs])));
    assert!(!accepts("workflows", json!([suite])));
    assert!(!accepts("workflows", json!([suite, docs, suite])));
    // Only `update-docs` names `test-suite` here.
    let mut only_docs = checked.clone();
    only_docs["runs"] = json!([checked["runs"][1]]);
    only_docs["workflows"] = json!([docs]);
    let error = COORDINATOR_CHECKED_ONE_OFF_SCHEMA.safe_parse(&only_docs).unwrap_err();
    assert_eq!(error.issues.len(), 1);
    assert_eq!(error.issues[0].message, "does not list 'test-suite', which would run");
}

#[test]
fn a_question_cannot_leave_out_whether_a_gate_answers_itself() {
    let keep = "graph.nodes.keep";
    assert!(accepts("questions", json!([{ "path": keep, "automatic": null }])));
    assert!(!accepts("questions", json!([{ "path": keep }])));
    assert!(!accepts(
        "questions",
        json!([{ "path": keep, "automatic": { "when": "true" } }])
    ));
}

#[test]
fn guards_are_answered_with_a_valid_graph_and_never_with_an_invalid_one() {
    let accepts = |ok: bool, guarded: bool| {
        let mut result = json!({
            "validation": { "ok": ok, "errors": [], "warnings": [] },
            "asOf": "2026-12-25T00:00:00.000Z",
        });
        if guarded {
            result["guards"] = json!({ "graphRevision": digest(), "configGeneration": "g" });
        }
        CHECK_ONE_OFF_WORKFLOW_RESULT_SCHEMA.accepts(&result)
    };
    assert!(accepts(true, true));
    assert!(accepts(false, false));
    assert!(!accepts(true, false));
    assert!(!accepts(false, true));
}

#[test]
fn the_row_of_a_run_carries_the_marker_and_the_turn_limit() {
    let row = json!({
        "id": "run_1",
        "name": "Tidy up",
        "workflowId": "orrery-one-off-1",
        "workflowVersion": "1",
        "status": "running",
        "createdAt": "2026-12-25T00:00:00.000Z",
        "oneOff": { "task": "Tidy up", "graphRevision": digest() },
        "turnLimit": { "max": 30 },
    });
    assert_eq!(RUN_SUMMARY_VIEW_SCHEMA.safe_parse(&row).unwrap(), row);
}
