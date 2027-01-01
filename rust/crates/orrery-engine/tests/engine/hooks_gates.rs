//! Where the engine asks `run.admit`, `step.pre` and `prompt.pre` (docs/hooks.md), with configured
//! command hooks as the gates and a scripted agent: a refused run leaves no `run.created`, a blocked
//! step is not retried, context reaches the agent and no record, and nothing is asked with no gate
//! set. From packages/engine/test/hooks-gates-1940.test.ts; its cases of the gates themselves are in
//! crates/orrery-hooks/tests/hooks/gates.rs.

use std::rc::Rc;

use orrery_base::{ErrorCode, Json, json};
use orrery_core::events::public_event;
use orrery_core::features::only_features;
use orrery_core::hooks::HookDecisionValue;
use orrery_hooks::hook_runner::HookCommandResult;
use orrery_hooks::lifecycle::{LifecycleGateRunner, LifecycleRegistry, LifecycleRegistryOptions};
use orrery_js::json::{stringify, to_value};
use orrery_model::{OrreryEvent, OrreryEventType, RunState, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, only_workflow};
use crate::hook_programs::{CANARY, Programs, answered, leaks, observed, verified};
use crate::sessions::assert_completed;
use crate::support::starting;

/// An orchestrator with this workflow, whose agent writes `notes`: the entries of a playbook.
pub fn harness(source: &str, notes: Json, gates: Option<Rc<dyn LifecycleGateRunner>>) -> Harness {
    let agent = ScriptedAgent::new(json!({ "kinds": { "note": notes } }));
    let harness = Harness::with(agent, only_workflow(source));
    if gates.is_some() {
        harness.orchestrator.lifecycle_gates.set(gates);
    }
    harness
}

pub async fn events(harness: &Harness, state: &RunState) -> Vec<OrreryEvent> {
    let stores = harness.orchestrator.stores();
    stores.events.read(&state.run.id).await.unwrap()
}

/// The payload of the one event of this type.
pub async fn only(harness: &Harness, state: &RunState, wanted: OrreryEventType) -> Json {
    let mut payloads = harness.payloads(&state.run.id, wanted).await;
    assert_eq!(payloads.len(), 1, "{payloads:?}");
    payloads.remove(0)
}

const GATED: &str = r#"
id: gated
name: Gated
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
    maxAttempts: 3
    produces:
      - { kind: note, path: ".orrery/note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

/// The same step with no sensitive input and no deliverables, so its prompt is short enough that the
/// turn's 400-character preview would reach any context a hook appended to it.
const PLAIN: &str = r#"
id: plain
name: Gated
version: "1"
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    maxAttempts: 3
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

fn context(text: String) -> HookCommandResult {
    HookCommandResult {
        context: Some(text),
        ..verified()
    }
}

fn gated(gates: Option<Rc<dyn LifecycleGateRunner>>) -> Harness {
    harness(GATED, json!([{ "data": { "status": "done" }, "body": "noted" }]), gates)
}

async fn run_gated(harness: &Harness, token: &str) -> RunState {
    let options = starting("gated", json!({ "token": token }));
    harness.start_and_run(options).await
}

/// The step's prompt as the agent got it.
fn sent(harness: &Harness) -> String {
    let mut prompts = harness.prompts().into_iter();
    prompts
        .find(|prompt| prompt.contains("Write the note"))
        .expect("the step's prompt")
}

#[test]
fn a_hook_that_blocks_run_admit_refuses_the_launch_and_nothing_of_the_run_is_written() {
    local(async {
        let frozen = format!("frozen {CANARY}");
        let programs = Programs::answering(move |_| answered(HookDecisionValue::Block, Some(&frozen)));
        let freeze = json!({ "id": "freeze", "event": "run.admit" });
        let gate = programs.admission_with(freeze, |options| options.retain_reasons = true);
        let harness = gated(Some(gate));
        let options = starting("gated", json!({ "token": CANARY }));
        let refused = harness.orchestrator.start_run(options, None).await.unwrap_err();
        assert!(refused.is(ErrorCode::HookRefused), "{refused:?}");
        assert_eq!(refused.message(), "run.admit gate freeze refused the run");
        let details = json!({
            "gate": "freeze",
            "failed": false,
            "reason": "frozen [REDACTED]",
            "workflowId": "gated",
        });
        assert_includes(&refused.details(), details);
        assert_eq!(harness.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());

        let envelope = programs.envelopes().remove(0);
        let payload = json!({ "inputNames": ["token"], "origin": "local" });
        assert_includes(&envelope, json!({ "event": "run.admit", "payload": payload }));
        assert!(!leaks(&envelope));
    });
}

#[test]
fn a_hook_at_run_admit_hears_of_a_var_that_the_launch_leaves_undefined() {
    local(async {
        let programs = Programs::answering(|_| answered(HookDecisionValue::Block, None));
        let gate = programs.admission(json!({ "id": "freeze", "event": "run.admit" }));
        let open = GATED.replace(
            "inputSchema:\n  fields:\n    token: { type: string, sensitive: true }\n",
            "",
        );
        let harness = harness(&open, json!([]), Some(gate));
        let mut options = starting("gated", json!({ "first": 1, "later": null, "last": 2 }));
        options.undefined_vars = vec!["later".to_owned()];
        let refused = harness.orchestrator.start_run(options, None).await.unwrap_err();
        assert!(refused.is(ErrorCode::HookRefused), "{refused:?}");
        let envelope = programs.envelopes().remove(0);
        assert_eq!(envelope["payload"]["inputNames"], json!(["first", "later", "last"]));
    });
}

#[test]
fn a_hook_that_fails_at_run_admit_refuses_the_launch_by_its_name_and_the_fixed_failure_code() {
    local(async {
        let programs = Programs::answering(|_| observed());
        let freeze = json!({ "id": "freeze", "event": "run.admit" });
        let harness = gated(Some(programs.admission(freeze)));
        let options = starting("gated", json!({ "token": "tok-value-1940" }));
        let refused = harness.orchestrator.start_run(options, None).await.unwrap_err();
        assert!(refused.is(ErrorCode::HookRefused), "{refused:?}");
        assert_eq!(
            refused.message(),
            "run.admit gate freeze failed (HOOK_GATE_THREW), which counts as a refusal"
        );
        let details = json!({ "gate": "freeze", "failed": true, "failure": "HOOK_GATE_THREW" });
        assert_includes(&refused.details(), details);
        assert_eq!(harness.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());
    });
}

#[test]
fn a_hook_that_fails_at_run_admit_admits_the_run_where_it_says_so() {
    local(async {
        let programs = Programs::answering(|_| observed());
        let freeze = json!({ "id": "freeze", "event": "run.admit", "onFailure": "continue" });
        let harness = gated(Some(programs.admission(freeze)));
        assert_completed(&run_gated(&harness, "tok-value-1940").await);
        assert_eq!(programs.envelopes().len(), 1);
    });
}

#[test]
fn a_hook_that_blocks_step_pre_fails_the_step_by_its_name_and_the_step_is_not_retried() {
    local(async {
        let programs = Programs::answering(|_| answered(HookDecisionValue::Block, None));
        let freeze = json!({ "id": "freeze", "event": "step.pre" });
        let harness = gated(Some(programs.admission(freeze)));
        let state = run_gated(&harness, "tok-value-1940").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let failed = only(&harness, &state, OrreryEventType::StepFailed).await;
        let error = json!({ "code": "HOOK_BLOCKED", "message": "step.pre gate freeze blocked the step" });
        assert_includes(&failed, json!({ "error": error, "willRetry": false }));
        let started = harness.payloads(&state.run.id, OrreryEventType::StepStarted).await;
        assert_eq!(started, Vec::<Json>::new());
        assert_eq!(harness.prompts(), Vec::<String>::new());
    });
}

#[test]
fn a_hook_that_blocks_prompt_pre_fails_the_step_before_anything_is_sent_and_it_is_not_retried() {
    local(async {
        let programs = Programs::answering(|_| answered(HookDecisionValue::Block, None));
        let guard = json!({ "id": "guard", "event": "prompt.pre" });
        let harness = gated(Some(programs.admission(guard)));
        let state = run_gated(&harness, "tok-value-1940").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let failed = only(&harness, &state, OrreryEventType::StepFailed).await;
        let error = json!({
            "code": "HOOK_BLOCKED",
            "message": "prompt.pre gate guard blocked the prompt",
            "details": { "gate": "guard", "failed": false, "followUp": 0 },
        });
        assert_includes(&failed, json!({ "error": error, "willRetry": false }));
        let turns = harness.payloads(&state.run.id, OrreryEventType::AgentTurnStarted).await;
        assert_eq!(turns, Vec::<Json>::new());
        assert!(!harness.prompts().iter().any(|prompt| prompt.contains("Write the note")));
    });
}

#[test]
fn context_of_a_prompt_pre_hook_is_appended_labelled_and_redacted_and_recorded_as_a_hooks() {
    local(async {
        let programs = Programs::answering(|_| context(format!("Deploy with {CANARY} only to staging.")));
        let gate = programs.admission(json!({ "id": "ctx", "event": "prompt.pre" }));
        let harness = gated(Some(gate));
        let state = run_gated(&harness, CANARY).await;
        assert_completed(&state);
        let sent = sent(&harness);
        let block = "<orrery-hook id=\"ctx\">\nDeploy with [REDACTED] only to staging.\n</orrery-hook>";
        assert!(sent.ends_with(block), "{sent}");
        assert!(!sent.contains(CANARY));

        // The envelope the hook got had the prompt's length and digest, not its text (summary).
        let payload = &programs.envelopes()[0]["payload"];
        assert_eq!(payload["followUp"], 0);
        assert!(payload["prompt"]["length"].is_number());
        assert!(payload["prompt"].get("text").is_none());

        let turn = only(&harness, &state, OrreryEventType::AgentTurnStarted).await;
        let recorded = json!({
            "hookContext": [{ "gate": "ctx", "bytes": block.len() }],
            "promptHash": sha256_hex(&sent),
        });
        assert_includes(&turn, recorded);
        assert!(!leaks(&events(&harness, &state).await));
    });
}

#[test]
fn context_of_a_prompt_pre_hook_is_in_no_preview_of_the_journal_and_no_public_projection() {
    // Harmless, not a secret: redaction does not touch it, so only the boundary can keep it out.
    const HOOK_TEXT: &str = "hook-context-canary-1940";
    local(async {
        let programs = Programs::answering(|_| context(format!("Remember {HOOK_TEXT}.")));
        let gate = programs.admission(json!({ "id": "ctx", "event": "prompt.pre" }));
        let harness = harness(PLAIN, json!([]), Some(gate));
        let state = harness.start_and_run(starting("plain", json!({}))).await;
        assert_completed(&state);
        let sent = sent(&harness);
        assert!(sent.contains(HOOK_TEXT), "{sent}");

        // The digest is still of what was sent; the preview is of the prompt before the hook's
        // context.
        let turn = only(&harness, &state, OrreryEventType::AgentTurnStarted).await;
        assert_eq!(turn["promptHash"], sha256_hex(&sent));
        let preview = turn["promptPreview"].as_str().unwrap();
        assert!(preview.contains("Write the note"), "{preview}");
        let events = events(&harness, &state).await;
        let public: Json = events.iter().map(|event| to_value(&*public_event(event))).collect();
        for record in [stringify(&events), stringify(&public), stringify(&state)] {
            assert!(!record.contains(HOOK_TEXT), "{record}");
        }
    });
}

#[test]
fn with_the_flag_off_no_gate_is_set_nothing_is_asked_and_prompts_are_as_before() {
    let _off = only_features(&[]);
    LifecycleRegistry::new(LifecycleRegistryOptions::default());
    local(async {
        let harness = gated(None);
        assert!(harness.orchestrator.lifecycle_gates.get().is_none());
        let state = run_gated(&harness, "tok-value-1940").await;
        assert_completed(&state);
        let sent = sent(&harness);
        assert!(!sent.contains("orrery-hook"), "{sent}");
        let turn = only(&harness, &state, OrreryEventType::AgentTurnStarted).await;
        assert!(turn.get("hookContext").is_none());
        assert_eq!(turn["promptHash"], sha256_hex(&sent));
    });
}
