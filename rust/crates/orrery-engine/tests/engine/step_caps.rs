//! A step's hard caps (#1138). `limits` on an agent node fold into the agent's `claudeCode` caps, of
//! which the lower one holds, and reach the session, which gets a process of its own for the step. A
//! step for an agent that cannot enforce them is refused before anything starts. A cap that is
//! reached fails the step with `AGENT_CAP_REACHED`, and the step is not tried again. From
//! packages/engine/test/step-caps-1138.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_js::json::to_value;
use orrery_model::RunStatus;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::{Sessions, assert_completed, end_turn, engine, said, session};
use crate::support::Engine;

fn capped(limits: &str) -> String {
    format!(
        r#"
id: capped
name: Capped
version: "1"
start: s
nodes:
  s: {{ type: start }}
  before: {{ type: agent, agent: {{ role: coder }}, prompt: "prepare" }}
  work:
    type: agent
    agent: {{ role: coder }}
    prompt: "work"
    maxAttempts: 3
    {limits}
  after: {{ type: agent, agent: {{ role: coder }}, prompt: "verify" }}
  e: {{ type: end }}
edges: [{{ from: s, to: before }}, {{ from: before, to: work }}, {{ from: work, to: after }}, {{ from: after, to: e }}]
"#
    )
}

struct Setup {
    engine: Engine,
    sessions: Rc<Sessions>,
    /// `agent.claudeCode` of each session, as it was opened.
    caps: Rc<RefCell<Vec<Json>>>,
    prompts: Rc<RefCell<Vec<String>>>,
}

/// The agent runs on the Claude Agent SDK, which enforces caps, unless `agent` says otherwise.
fn setup(limits: &str, agent: Json, cap_hit: bool) -> Setup {
    let caps = Rc::<RefCell<Vec<Json>>>::default();
    let prompts = Rc::<RefCell<Vec<String>>>::default();
    let (opened, sent) = (caps.clone(), prompts.clone());
    let sessions = Sessions::new(move |options, n| {
        opened.borrow_mut().push(to_value(&options.agent.claude_code));
        let mut session = session(options, n);
        let sent = sent.clone();
        session.on_prompt = Some(Box::new(move |input, _| {
            let text = said(&input);
            let reached = cap_hit && text.starts_with("work");
            sent.borrow_mut().push(text);
            Box::pin(async move { if reached { Err(turn_cap()) } else { end_turn() } })
        }));
        Ok(session)
    });
    let mut configured = json!({ "id": "claude", "roles": ["coder"], "sessionMode": "per-run" });
    for (name, value) in agent.as_object().unwrap() {
        configured[name.as_str()] = value.clone();
    }
    let engine = engine(&capped(limits), json!([configured]), &sessions, |options| {
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    });
    Setup {
        engine,
        sessions,
        caps,
        prompts,
    }
}

fn turn_cap() -> OrreryError {
    let message = "agent claude: Claude reached the turn cap (2 turns)";
    OrreryError::new(ErrorCode::AgentCapReached, message)
        .with_details(json!({ "agentId": "claude", "reason": "turn-cap", "maxTurns": 2, "turns": 2 }))
}

#[test]
fn folds_the_steps_limits_into_the_agents_caps_the_lower_winning_in_a_session_of_the_steps_own() {
    local(async {
        let made = setup(
            "limits: { maxTurns: 2, maxBudgetUsd: 5 }",
            json!({ "driver": "claude-agent-sdk", "claudeCode": { "maxTurns": 40, "maxBudgetUsd": 1 } }),
            false,
        );
        assert_completed(&made.engine.start_and_run("capped", json!({})).await);
        // before (pooled, the agent's caps), work (its own, folded caps), after (pooled again).
        assert_eq!(
            Json::Array(made.caps.borrow().clone()),
            json!([
                { "maxTurns": 40, "maxBudgetUsd": 1 },
                { "maxTurns": 2, "maxBudgetUsd": 1 },
                { "maxTurns": 40, "maxBudgetUsd": 1 },
            ])
        );
        // The capped step's session closed with it.
        assert!(made.sessions.closes()[1] > 0);
    });
}

#[test]
fn takes_the_steps_caps_alone_where_the_agent_sets_none() {
    local(async {
        let made = setup(
            "limits: { maxBudgetUsd: 0.5 }",
            json!({ "driver": "claude-agent-sdk" }),
            false,
        );
        assert_completed(&made.engine.start_and_run("capped", json!({})).await);
        assert_eq!(made.caps.borrow()[1], json!({ "maxBudgetUsd": 0.5 }));
    });
}

#[test]
fn refuses_a_capped_step_for_an_agent_that_cannot_enforce_caps_before_it_starts() {
    local(async {
        let made = setup("limits: { maxTurns: 2 }", json!({ "command": "unused" }), false);
        let run = made.engine.start_and_run("capped", json!({})).await.run;
        assert_eq!(run.status, RunStatus::Failed);
        assert_includes(
            &run.error,
            json!({ "code": "CONFIG_INVALID", "details": { "nodeId": "work", "reason": "unsupported" } }),
        );
        // Only the step before it opened a session. The capped step sent no prompt.
        assert_eq!(made.caps.borrow().len(), 1);
        let prompts = made.prompts.borrow();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].starts_with("prepare"), "{prompts:?}");
    });
}

#[test]
fn fails_the_step_with_the_cap_reason_and_does_not_retry_it() {
    local(async {
        let made = setup("limits: { maxTurns: 2 }", json!({ "driver": "claude-agent-sdk" }), true);
        let run = made.engine.start_and_run("capped", json!({})).await.run;
        assert_eq!(run.status, RunStatus::Failed);
        assert_includes(
            &run.error,
            json!({ "code": "AGENT_CAP_REACHED", "details": { "reason": "turn-cap", "maxTurns": 2 } }),
        );
        let prompts = made.prompts.borrow();
        assert_eq!(prompts.iter().filter(|prompt| prompt.starts_with("work")).count(), 1);
    });
}
