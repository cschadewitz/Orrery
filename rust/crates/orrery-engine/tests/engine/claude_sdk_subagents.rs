//! Orrery roles as Claude subagents through a run (#1141): an agent step's `subagents` reach its Claude
//! Agent SDK session with the rules of the agent filling each role, and the run log names the role on
//! each decision its subagent's calls got. From packages/engine/test/claude-sdk-subagents-1141.test.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, json};
use orrery_js::json::{stringify, to_value};
use orrery_model::OrreryEventType;
use orrery_model::features::only_features;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::claude_sdk::ClaudeSdk;
use crate::fork::assert_refused;
use crate::sessions::{agents, assert_completed, payloads};
use crate::support::{Engine, workflow};

/// One step that gives its agent `role`. Its prompt has the stand-in start the subagent `reviewer`, which
/// makes one tool call.
fn delegating(role: &str) -> (Engine, Rc<ClaudeSdk>) {
    let call = stringify(&json!({
        "role": "reviewer",
        "call": { "name": "WebFetch", "input": { "url": "https://example.com/a", "prompt": "p" }, "asks": true },
    }));
    let source = format!(
        r#"
id: delegating
name: Delegating
start: s
nodes:
  s: {{ type: start }}
  work:
    type: agent
    agent: {{ role: coder }}
    prompt: 'subagent {call}'
    subagents:
      - {{ role: {role}, description: "Reviews a change", prompt: "You review changes.", tools: [Read, WebFetch] }}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: e }}]
"#
    );
    let fetch = |decision: &str| json!({ "rules": [{ "match": { "kind": "fetch" }, "decision": decision }] });
    let claude = ClaudeSdk::new();
    let engine = Engine::with([workflow(&source)], |options| {
        options.agents = agents(json!([
            { "id": "claude", "command": "unused", "roles": ["coder"], "permissions": fetch("allow") },
            { "id": "reviewer-agent", "command": "unused", "roles": ["reviewer"], "permissions": fetch("deny") },
        ]));
        options.session_factory = claude.clone();
        options.workspace_provider = Some(claude.workspace());
    });
    (engine, claude)
}

#[test]
fn gives_the_steps_claude_session_the_role_with_its_agents_rules_and_logs_the_role_on_its_decisions() {
    let _on = only_features(&["role-subagents"]);
    local(async {
        let (engine, claude) = delegating("reviewer");
        let state = engine.start_and_run("delegating", json!({})).await;
        assert_completed(&state);
        let given = claude.opened.borrow()[0].subagents.clone().unwrap();
        assert_eq!(given.len(), 1);
        let reviewer = &given[0];
        assert_eq!(
            (reviewer.role.as_str(), reviewer.agent_id.as_str()),
            ("reviewer", "reviewer-agent"),
        );
        assert_eq!(
            to_value(&reviewer.permissions),
            json!({ "rules": [{ "match": { "kind": "fetch" }, "decision": "deny" }] }),
        );
        assert_eq!(reviewer.description, "Reviews a change");
        assert_eq!(reviewer.prompt, "You review changes.");
        assert_eq!(reviewer.tools.as_deref().unwrap(), ["Read", "WebFetch"]);
        assert_eq!((&reviewer.model, reviewer.background), (&None, None));
        // The coder's rules allow the fetch; the reviewer's deny it, and the reviewer made the call.
        let decisions = payloads(&engine, &state.run.id, OrreryEventType::AgentPermission).await;
        assert_eq!(decisions.len(), 1, "{decisions:?}");
        assert_eq!(decisions[0]["decision"], "gate:deny");
        assert_eq!(decisions[0]["subagent"], "reviewer");
    });
}

#[test]
fn opens_no_claude_session_when_no_agent_fills_a_role_the_step_gives_as_a_subagent() {
    let _on = only_features(&["role-subagents"]);
    local(async {
        let (engine, claude) = delegating("auditor");
        let state = engine.start_and_run("delegating", json!({})).await;
        assert_refused(&state, "work", ErrorCode::ConfigInvalid, "no agent fills that role");
        assert_eq!(claude.opened.borrow().len(), 0);
    });
}

#[test]
fn opens_no_claude_session_for_a_step_with_role_subagents_while_they_are_incubating() {
    let _off = only_features(&[]);
    local(async {
        let (engine, claude) = delegating("reviewer");
        let state = engine.start_and_run("delegating", json!({})).await;
        assert_refused(&state, "work", ErrorCode::NotSupported, "incubating");
        assert_eq!(claude.opened.borrow().len(), 0);
    });
}
