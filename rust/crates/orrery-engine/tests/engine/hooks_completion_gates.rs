//! Where the engine asks `step.completing` (docs/hooks.md): in an agent step's completion loop, with a
//! configured command hook as the gate and a scripted agent. A retry uses one of the step's own
//! follow-ups and never more, a hook's text is in no record, and nothing is asked with no gate set.
//! From packages/engine/test/hooks-gates-1941.test.ts; its cases of the gates themselves are in
//! crates/orrery-hooks/tests/hooks/completion_gates.rs.

use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_core::events::public_event;
use orrery_core::features::only_features;
use orrery_core::hooks::HookDecisionValue;
use orrery_hooks::lifecycle::LifecycleGateRunner;
use orrery_js::json::{stringify, to_value};
use orrery_model::{OrreryEventType, RunState, RunStatus};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::Harness;
use crate::hook_programs::{CANARY, Programs, answered, leaks, observed, verified};
use crate::hooks_gates::{events, harness, only};
use crate::sessions::assert_completed;
use crate::support::starting;

/// Harmless, not a secret: redaction does not touch it, so only the boundary keeps it out.
const HOOK_TEXT: &str = "hook-retry-canary-1941";

const COMPLETING: &str = r#"
id: completing
name: Completing
version: "1"
inputSchema:
  fields:
    token: { type: string, sensitive: true }
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    completion: { mode: turn-end, maxFollowUps: 2, maxAttempts: 3 }
    produces:
      - { kind: note, path: ".orrery/note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

fn hook(id: &str) -> Json {
    json!({ "id": id, "event": "step.completing" })
}

fn done() -> Json {
    json!({ "data": { "status": "done" }, "body": "noted" })
}

fn completing(gates: Option<Rc<dyn LifecycleGateRunner>>) -> Harness {
    harness(COMPLETING, json!([done()]), gates)
}

async fn run(harness: &Harness, token: &str) -> RunState {
    let options = starting("completing", json!({ "token": token }));
    harness.start_and_run(options).await
}

async fn turns(harness: &Harness, state: &RunState) -> Vec<Json> {
    harness.payloads(&state.run.id, OrreryEventType::AgentTurnStarted).await
}

/// How many follow-ups were left each time the hook was asked.
fn follow_ups_left(programs: &Programs) -> Vec<Json> {
    let envelopes = programs.envelopes();
    let left = envelopes
        .iter()
        .map(|envelope| envelope["payload"]["followUpsLeft"].clone());
    left.collect()
}

#[test]
fn a_retry_sends_the_labelled_redacted_reason_as_the_next_follow_up_and_its_text_is_in_no_record() {
    local(async {
        let reason = format!("Add tests {HOOK_TEXT} {CANARY}");
        let programs = Programs::answering(move |n| match n {
            1 => answered(HookDecisionValue::Retry, Some(&reason)),
            _ => verified(),
        });
        let harness = completing(Some(programs.completion(hook("tests"))));
        let state = run(&harness, CANARY).await;
        assert_completed(&state);
        // The second ask is told one follow-up fewer is left.
        assert_eq!(follow_ups_left(&programs), [2, 1]);

        let mut prompts = harness.prompts().into_iter();
        let retry = prompts.find(|prompt| prompt.contains("orrery-hook")).unwrap();
        let block = format!(
            "<orrery-hook id=\"tests\" event=\"step.completing\">\nAdd tests {HOOK_TEXT} [REDACTED]\n</orrery-hook>"
        );
        assert!(retry.contains(&block), "{retry}");
        assert!(!retry.contains(CANARY));
        let started = turns(&harness, &state).await;
        let second = json!({ "followUp": 1, "promptPreview": "[REDACTED]", "promptHash": sha256_hex(&retry) });
        assert_includes(&started, json!([{ "followUp": 0 }, second]));

        let events = events(&harness, &state).await;
        let public: Json = events.iter().map(|event| to_value(&*public_event(event))).collect();
        for record in [stringify(&events), stringify(&public), stringify(&state)] {
            assert!(!record.contains(HOOK_TEXT), "{record}");
        }
        assert!(!leaks(&events));
    });
}

#[test]
fn a_hook_that_always_retries_gets_the_steps_follow_ups_and_no_more_and_then_fails_it_by_name() {
    local(async {
        let reason = format!("again {HOOK_TEXT}");
        let programs = Programs::answering(move |_| answered(HookDecisionValue::Retry, Some(&reason)));
        let harness = completing(Some(programs.completion(hook("never-done"))));
        let state = run(&harness, "tok-1941").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        // The first turn and maxFollowUps (2).
        assert_eq!(turns(&harness, &state).await.len(), 3);
        // Not retried as a new attempt, which would bring new follow-ups.
        let failed = only(&harness, &state, OrreryEventType::StepFailed).await;
        let error = json!({
            "code": "HOOK_BLOCKED",
            "message": "step.completing gate never-done asked for another try, but the step has no follow-ups left \
                        (completion.maxFollowUps: 2)",
            "details": { "gate": "never-done", "failed": false, "followUp": 2 },
        });
        assert_includes(&failed, json!({ "error": error, "willRetry": false }));
        assert!(!stringify(&events(&harness, &state).await).contains(HOOK_TEXT));
    });
}

#[test]
fn a_retry_fails_a_step_without_follow_ups_at_once() {
    local(async {
        let programs = Programs::answering(|_| answered(HookDecisionValue::Retry, Some("more")));
        let source = COMPLETING.replace("maxFollowUps: 2", "maxFollowUps: 0");
        let harness = harness(&source, json!([done()]), Some(programs.completion(hook("tests"))));
        let state = run(&harness, "tok-1941").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(turns(&harness, &state).await.len(), 1);
    });
}

#[test]
fn a_hook_that_fails_a_completing_step_is_named_in_its_error_and_the_step_is_not_retried() {
    local(async {
        let reason = format!("nope {HOOK_TEXT}");
        let programs = Programs::answering(move |_| answered(HookDecisionValue::Fail, Some(&reason)));
        let harness = completing(Some(programs.completion(hook("stop"))));
        let state = run(&harness, "tok-1941").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let failed = only(&harness, &state, OrreryEventType::StepFailed).await;
        let error = json!({ "code": "HOOK_BLOCKED", "message": "step.completing gate stop failed the step" });
        assert_includes(&failed, json!({ "error": error, "willRetry": false }));
        let completed = harness.payloads(&state.run.id, OrreryEventType::StepCompleted).await;
        assert!(
            !completed.iter().any(|step| step["stepRunId"] == failed["stepRunId"]),
            "{completed:?}"
        );
        assert!(!stringify(&events(&harness, &state).await).contains(HOOK_TEXT));
    });
}

#[test]
fn an_unverified_hook_fails_the_step_and_with_on_failure_continue_the_step_completes() {
    local(async {
        let programs = Programs::answering(|_| observed());
        let closed = completing(Some(programs.completion(hook("check"))));
        let state = run(&closed, "tok-1941").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let failed = only(&closed, &state, OrreryEventType::StepFailed).await;
        let error = json!({
            "code": "HOOK_BLOCKED",
            "message": "step.completing gate check failed (HOOK_GATE_THREW), which counts as a failure",
        });
        assert_includes(&failed, json!({ "error": error }));

        let mut lenient = hook("check");
        lenient["onFailure"] = json!("continue");
        let open = completing(Some(programs.completion(lenient)));
        assert_completed(&run(&open, "tok-1941").await);
    });
}

#[test]
fn a_hook_is_asked_only_once_the_steps_own_checks_pass_so_a_missing_deliverable_is_followed_up_unasked() {
    local(async {
        let programs = Programs::answering(|_| verified());
        let gate = programs.completion(hook("check"));
        // The first turn writes nothing; the second writes the note.
        let harness = harness(COMPLETING, json!([{ "skip": true }, done()]), Some(gate));
        let state = run(&harness, "tok-1941").await;
        assert_completed(&state);
        assert_eq!(turns(&harness, &state).await.len(), 2);
        assert_eq!(follow_ups_left(&programs), [1]);
    });
}

#[test]
fn with_the_flag_off_no_gate_is_set_nothing_is_asked_and_the_step_completes_as_before() {
    let _off = only_features(&[]);
    local(async {
        let harness = completing(None);
        assert!(harness.orchestrator.lifecycle_gates.get().is_none());
        let state = run(&harness, "tok-1941").await;
        assert_completed(&state);
        assert_eq!(turns(&harness, &state).await.len(), 1);
        assert!(!harness.prompts().iter().any(|prompt| prompt.contains("orrery-hook")));
    });
}
