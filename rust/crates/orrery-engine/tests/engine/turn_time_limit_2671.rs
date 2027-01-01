//! An agent turn that Orrery cuts off at its time limit (#2671), with an agent that answers the cancel
//! properly. (`wedged_agent.rs` has the agent that does not.) From
//! packages/engine/test/turn-time-limit-2671.e2e.test.ts.

use orrery_base::{ErrorCode, Json, json};
use orrery_model::{OrreryEventType, RunState, RunStatus, StepStatus};
use orrery_testkit::{ScriptedAgent, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, only_workflow};
use crate::support::{starting, step};

const PLAN: &str = "{ kind: plan, path: .orrery/plan.md }";
const OPTIONAL_NOTES: &str = "{ kind: notes, path: .orrery/notes.md, required: false }";
const LIMIT_MS: i64 = 2_000;

fn workflow(produces: &str) -> String {
    format!(
        r#"
id: limit
name: time limit
start: s
nodes:
  s: {{ type: start }}
  work:
    type: agent
    agent: scripted
    prompt: "Do the work."
    completion: {{ maxFollowUps: 0, maxAttempts: 1, timeoutMs: {LIMIT_MS} }}
    produces: [{produces}]
  after: {{ type: agent, agent: scripted, prompt: "Build on it." }}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: after }}, {{ from: after, to: e }}]
"#
    )
}

/// The run, and how its first turn ended.
async fn run(produces: &str, kinds: Json) -> (RunState, Json) {
    let agent = ScriptedAgent::new(json!({ "kinds": kinds }));
    let h = Harness::with(agent, only_workflow(&workflow(produces)));
    let state = h.start_and_run(starting("limit", json!({}))).await;
    let turns = h.payloads(&state.run.id, OrreryEventType::AgentTurnCompleted).await;
    (state, turns[0]["stopReason"].clone())
}

#[test]
fn fails_the_step_and_the_next_step_does_not_run() {
    local(async {
        let late = json!({ "notes": [{ "delayMs": 60_000, "body": "late" }] });
        let (state, stop_reason) = run(OPTIONAL_NOTES, late).await;
        assert_eq!(stop_reason, "cancelled");
        let work = step(&state, "work");
        assert_eq!(work.status, StepStatus::Failed);
        let error = work.error.as_ref().unwrap();
        assert_eq!(error.code, ErrorCode::StepTimeout.as_str());
        assert_eq!(
            error.message,
            "step work: the agent's turn went over its time limit of 2000 ms and was stopped before it finished"
        );
        let details = json!({ "nodeId": "work", "stopReason": "cancelled", "timeoutMs": LIMIT_MS });
        assert_eq!(json!(error.details), details);
        assert_eq!(state.run.status, RunStatus::Failed);
        assert!(!state.steps.values().any(|step| step.node_id == "after"));
    });
}

#[test]
fn leaves_a_step_whose_required_deliverable_is_there_to_that_check() {
    local(async {
        let kinds = json!({
            "plan": [{ "body": "# Plan\n\nWritten in time." }],
            "notes": [{ "delayMs": 60_000, "body": "late" }],
        });
        let (state, stop_reason) = run(&format!("{PLAN}, {OPTIONAL_NOTES}"), kinds).await;
        assert_eq!(stop_reason, "cancelled");
        let work = step(&state, "work");
        assert_eq!(work.status, StepStatus::Completed, "{:?}", work.error);
        assert_eq!(state.run.status, RunStatus::Completed);
    });
}

#[test]
fn fails_a_step_whose_required_deliverable_is_missing_for_that_reason() {
    local(async {
        let (state, _) = run(PLAN, json!({ "plan": [{ "delayMs": 60_000, "body": "late" }] })).await;
        let error = step(&state, "work").error.as_ref().unwrap();
        assert_eq!(error.code, ErrorCode::ArtifactMissing.as_str());
    });
}
