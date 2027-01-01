//! `TurnContext.delegationId` (#883): one logical delegation across the retries of a visit of a
//! step. From packages/engine/test/delegation-id.test.ts.

use orrery_base::json;
use orrery_engine::executors::agent_step::first_attempt_of;
use orrery_js::json::from_value;
use orrery_model::{RunState, StepRun, StepStatus};
use pretty_assertions::assert_eq;

pub fn step(id: &str, node_id: &str, attempt: i64, status: StepStatus) -> StepRun {
    let now = "2026-01-01T00:00:00.000Z".to_owned();
    let (id, node_id) = (id.to_owned(), node_id.to_owned());
    StepRun::new(
        id,
        "run_1".to_owned(),
        node_id,
        "agent".to_owned(),
        attempt,
        status,
        now,
    )
}

/// A run with these steps, in the order they were scheduled.
pub fn state(steps: impl IntoIterator<Item = StepRun>) -> RunState {
    let mut state: RunState = from_value(json!({
        "run": {
            "id": "run_1",
            "workflowId": "flow",
            "workflowVersion": "1",
            "status": "running",
            "workspace": { "hostId": "local", "cwd": "/work" },
            "vars": {},
            "createdAt": "2026-01-01T00:00:00.000Z",
        },
        "steps": {},
        "stepOrder": [],
        "artifacts": {},
        "humanInputs": {},
        "lastSeq": 0,
    }))
    .unwrap();
    for step in steps {
        state.step_order.push(step.id.clone());
        state.steps.insert(step.id.clone(), step);
    }
    state
}

fn attempts(steps: &[(&str, &str, i64)]) -> RunState {
    state(
        steps
            .iter()
            .map(|(id, node, attempt)| step(id, node, *attempt, StepStatus::Failed)),
    )
}

fn first(state: &RunState, id: &str) -> String {
    first_attempt_of(state, &state.steps[id])
}

fn visits() -> RunState {
    attempts(&[
        ("a1", "plan", 1),
        ("b1", "hand", 1),
        ("b2", "hand", 2),
        ("b3", "hand", 3),
        ("c1", "review", 1),
        // A later visit of the same node through a back-edge starts a new delegation.
        ("b4", "hand", 1),
        ("b5", "hand", 2),
    ])
}

#[test]
fn names_every_retry_of_a_visit_by_the_visits_first_attempt() {
    let state = visits();
    assert_eq!(first(&state, "b1"), "b1");
    assert_eq!(first(&state, "b2"), "b1");
    assert_eq!(first(&state, "b3"), "b1");
}

#[test]
fn starts_again_on_a_new_visit_of_the_same_node() {
    let state = visits();
    assert_eq!(first(&state, "b4"), "b4");
    assert_eq!(first(&state, "b5"), "b4");
}

#[test]
fn reads_past_other_nodes_steps_between_attempts() {
    let state = attempts(&[("x1", "x", 1), ("y1", "y", 1), ("x2", "x", 2)]);
    assert_eq!(first(&state, "x2"), "x1");
}

#[test]
fn stops_where_the_attempt_chain_breaks() {
    let state = attempts(&[("x1", "x", 1), ("x3", "x", 3)]);
    assert_eq!(first(&state, "x3"), "x3");
}
