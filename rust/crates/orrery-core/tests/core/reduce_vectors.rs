//! The run reducer against what the TypeScript makes of made-up logs (rust/vectors/core/reduce.rec.mjs).

use orrery_core::events::{
    artifacts_by_name, latest_step_for_node, pending_human_inputs, public_actors, public_event, reduce_run,
    reduce_run_summary, run_summary,
};
use orrery_js::json;
use orrery_model::OrreryEvent;
use orrery_vectors::Answer;
use serde_json::{Value, json};

use crate::expr_vectors::refusal;
use crate::support::event;

#[test]
fn folds_a_log_as_typescript_does() {
    // By value: a state's keys come in the order of its type here, and as they were added there.
    orrery_vectors::load("core/reduce.run").check_values(|case| {
        let events: Vec<OrreryEvent> = case.input::<Vec<Value>>().into_iter().map(event).collect();
        let state = match reduce_run(&events) {
            Ok(state) => state,
            Err(error) => return refusal(&error),
        };
        let summary = reduce_run_summary(&events).expect("the summary of a log that has a state");
        let latest: Vec<Option<&str>> = ["plan", "build", "gate", "none"]
            .into_iter()
            .map(|node| latest_step_for_node(&state, node).map(|step| step.id.as_str()))
            .collect();
        let named: Vec<Value> = artifacts_by_name(&state)
            .into_iter()
            .map(|(name, artifact)| json!([name, artifact.id, artifact.version]))
            .collect();
        let pending: Vec<&str> = pending_human_inputs(&state).iter().map(|r| r.id.as_str()).collect();
        Answer::json(&json!({
            "state": json::to_value(&state),
            "summary": json::to_value(&summary),
            "narrowed": json::to_value(&run_summary(&state)),
            "pending": pending,
            "latest": latest,
            "named": named,
        }))
    });
}

#[test]
fn shows_a_public_reader_what_typescript_shows() {
    orrery_vectors::load("core/reduce.public").check(|case| {
        let raw = case.input::<Value>();
        let event = event(raw.clone());
        // Reading an event and writing it again loses nothing.
        assert_eq!(json::to_value(&event), raw);
        Answer::json(&json!({
            "event": json::to_value(&*public_event(&event)),
            "payload": *public_actors(&raw["payload"]),
        }))
    });
}
