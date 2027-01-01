//! A process that is not `orrery serve` cannot ask an owner's gate hooks, and refuses a run that has one (#2600).
//! From packages/cli/test/hooks-direct-run-2600.test.ts, which runs the command line: that stays TypeScript, and
//! here the daemon refuses the same runs until it asks the hooks itself.

use orrery_base::{ErrorCode, Json, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_hooks::hooks::direct_run_hook_refusal;
use orrery_model::config::parse_orrery_config;
use orrery_model::{HooksConfig, WorkflowDefinition};
use pretty_assertions::assert_eq;

/// The experimental flag `hooks`, on for this test.
fn hooks_on() -> OnlyFeatures {
    only_features(&["hooks"])
}

fn workflow(more: &str) -> WorkflowDefinition {
    let text = format!(
        r#"
id: gated
name: gated
version: "1"
start: s
{more}
nodes:
  s: {{ type: start }}
  ok: {{ type: gate, question: Go on? }}
  both:
    type: parallel
    branches:
      one:
        graph:
          start: s
          nodes: {{ s: {{ type: start }}, inner: {{ type: gate, question: And here? }}, e: {{ type: end }} }}
          edges: [{{ from: s, to: inner }}, {{ from: inner, to: e }}]
  e: {{ type: end }}
edges: [{{ from: s, to: ok }}, {{ from: ok, to: both }}, {{ from: both, to: e }}]
"#
    );
    orrery_core::workflow::parse_workflow(&text, "gated.yaml").unwrap()
}

/// The owner's configuration with the hook `guard`.
fn configured(hook: &Json) -> HooksConfig {
    let mut declared = json!({ "id": "guard", "command": { "program": "/hooks/hook.sh", "shell": "sh" } });
    let fields = hook.as_object().unwrap().clone();
    declared.as_object_mut().unwrap().extend(fields);
    let config = json!({ "version": 3, "experimental": { "hooks": true }, "hooks": { "list": [declared] } });
    parse_orrery_config(&config).unwrap().hooks.unwrap()
}

#[test]
fn refuses_a_run_with_a_gate_hook() {
    let _on = hooks_on();
    for (name, hook) in [
        ("run.admit", json!({ "event": "run.admit" })),
        (
            "step.pre on one of its nodes",
            json!({ "event": "step.pre", "match": { "node": "ok" } }),
        ),
        (
            "step.pre on a node inside one of its nodes",
            json!({ "event": "step.pre", "match": { "node": "inn*" } }),
        ),
        (
            "tool.pre for one tool",
            json!({ "event": "tool.pre", "match": { "tool": "Bash" } }),
        ),
        (
            "its own workflow",
            json!({ "event": "run.admit", "match": { "workflow": "gat*" } }),
        ),
        (
            "its own workflow among others",
            json!({ "event": "run.admit", "match": { "workflow": ["other", "gated"] } }),
        ),
        (
            "one of several events",
            json!({ "event": ["run.finished", "run.admit"] }),
        ),
    ] {
        let refused = direct_run_hook_refusal(Some(&configured(&hook)), &workflow("")).expect(name);
        assert_eq!(*refused.code(), ErrorCode::HookRefused, "{name}");
        let message = "workflow gated has gate hooks (daemon/guard), which only `orrery serve` can ask: start or resume \
                       it through the daemon, from the app or the dashboard.";
        assert_eq!(refused.message(), message, "{name}");
        let details = json!({ "workflowId": "gated", "hooks": ["daemon/guard"] });
        assert_eq!(refused.details(), details.as_object(), "{name}");
    }
}

#[test]
fn lets_a_run_go_on_with_no_gate_that_anybody_would_be_asked() {
    let _on = hooks_on();
    assert!(direct_run_hook_refusal(None, &workflow("")).is_none());
    for (name, hook) in [
        ("an observe hook", json!({ "event": "run.finished" })),
        (
            "a gate of another workflow",
            json!({ "event": "run.admit", "match": { "workflow": "other" } }),
        ),
        (
            "a gate of a node it does not have",
            json!({ "event": "step.pre", "match": { "node": "deploy" } }),
        ),
        ("a gate that is off", json!({ "event": "run.admit", "enabled": false })),
        (
            "a gate that objects to nothing when it fails",
            json!({ "event": "run.admit", "onFailure": "continue" }),
        ),
        ("what a run remembers", json!({ "event": "memory.admitting" })),
    ] {
        let refused = direct_run_hook_refusal(Some(&configured(&hook)), &workflow(""));
        assert!(refused.is_none(), "{name}: {refused:?}");
    }
}

#[test]
fn counts_the_hooks_of_the_workflow_and_its_nodes() {
    let _on = hooks_on();
    let own = r#"capabilities: { hooks: true }
hooks:
  - { id: first, event: step.pre, command: { program: "${ORRERY_HOOKS_DIR}/a.sh" } }
  - { id: later, event: run.finished, command: { program: "${ORRERY_HOOKS_DIR}/a.sh" } }"#;
    let refused = direct_run_hook_refusal(None, &workflow(own)).unwrap();
    let details = refused.details().unwrap();
    assert_eq!(details["hooks"], json!(["workflow/gated/first"]));
}

#[test]
fn takes_the_places_of_a_list_called_nodes_for_ids_as_javascript_does() {
    let _on = hooks_on();
    let hook = configured(&json!({ "event": "step.pre", "match": { "node": "1" } }));
    let refuses = |vars: &str| direct_run_hook_refusal(Some(&hook), &workflow(vars)).is_some();
    assert!(refuses("vars: { spare: { nodes: [a, b] } }"));
    assert!(!refuses("vars: { spare: { nodes: [a] } }"));
}
