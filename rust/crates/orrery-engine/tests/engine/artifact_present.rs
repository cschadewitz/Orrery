//! `completion.mode: artifact-present` against the scripted ACP agent: the turn is cut short once every
//! *required* deliverable exists, and never when nothing is required (regression for issue #10, where
//! "every one of none" cancelled the turn after 1.5 s). From
//! packages/engine/test/artifact-present.e2e.test.ts.

use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_js::json::to_value;
use orrery_model::{RunState, StepRun};
use orrery_run::model::WorkflowRegistry;
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::Harness;
use crate::sessions::assert_completed;
use crate::support::{starting, workflow};

/// The watcher's poll interval in these tests; production polls every 1.5 s (artifact_watcher.rs).
const POLL_MS: i64 = 100;

fn present(kinds: Json, produces: &str) -> Harness {
    let source = format!(
        r#"
id: present
name: artifact-present
start: s
nodes:
  s: {{ type: start }}
  work:
    type: agent
    agent: scripted
    prompt: "Do the work."
    completion: {{ mode: artifact-present, maxFollowUps: 0 }}
    produces:
{produces}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: e }}]
"#
    );
    Harness::with(ScriptedAgent::new(json!({ "kinds": kinds })), |options| {
        let mut workflows = WorkflowRegistry::default();
        workflows.register(workflow(&source));
        options.workflows = Rc::new(workflows);
        options.artifact_watch_poll_ms = Some(POLL_MS);
    })
}

fn work(state: &RunState) -> &StepRun {
    state.steps.values().find(|step| step.node_id == "work").unwrap()
}

fn kinds(state: &RunState) -> Vec<&str> {
    state
        .artifacts
        .values()
        .map(|artifact| artifact.kind.as_str())
        .collect()
}

#[test]
fn does_not_cancel_the_turn_when_no_deliverable_is_required() {
    local(async {
        // The agent takes longer than a few watcher ticks to write its only, optional, deliverable.
        let plan = json!({ "delayMs": 3 * POLL_MS, "body": "# Plan\n\nWritten after the first watcher tick." });
        let h = present(
            json!({ "plan": [plan] }),
            "      - { kind: plan, path: .orrery/plan.md, required: false }",
        );
        let state = h.start_and_run(starting("present", json!({}))).await;
        assert_completed(&state);
        let work = work(&state);
        assert_includes(&to_value(&work.result), json!({ "data": { "stopReason": "end_turn" } }));
        assert_eq!(kinds(&state), ["plan"]);
        let wanted = format!(".orrery/.orrery-attempts/{}/{}/plan.md", state.run.id, work.id);
        assert_eq!(state.artifacts[0].path.as_deref(), h.workspace.join(&wanted).to_str());
    });
}

#[test]
fn cancels_the_turn_once_every_required_deliverable_exists_ignoring_optional_ones() {
    local(async {
        // `plan` is written right away; `notes` would only land after 20 s. The watcher must cancel the
        // turn as soon as `plan` exists rather than wait for the optional `notes`.
        let h = present(
            json!({
                "plan": [{ "body": "# Plan\n\nWritten immediately." }],
                "notes": [{ "delayMs": 20_000, "body": "never written" }],
            }),
            "      - { kind: plan, path: .orrery/plan.md }\n      \
             - { kind: notes, path: .orrery/notes.md, required: false }",
        );
        let started = Instant::now();
        let state = h.start_and_run(starting("present", json!({}))).await;
        assert_completed(&state);
        assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
        assert_includes(
            &to_value(&work(&state).result),
            json!({ "data": { "stopReason": "cancelled" } }),
        );
        assert_eq!(kinds(&state), ["plan"]);
    });
}
