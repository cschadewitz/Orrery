//! A wedged agent (one that never ends its turn and ignores `session/cancel`) must not hang the run: the
//! turn timeout and `Orchestrator::cancel` both end in the agent's process being killed once
//! `cancel_grace_ms` elapses (#11). From packages/engine/test/wedged-agent.e2e.test.ts.

use std::time::{Duration, Instant};

use orrery_base::{ErrorCode, json, spawn};
use orrery_model::{OrreryEventType, RunStatus, StepStatus};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::{ScriptedAgent, local, until};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, only_workflow};
use crate::support::{starting, step};

const WORKFLOW: &str = r#"
id: wedge
name: wedged agent
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: scripted
    prompt: "Do the work."
    completion: { maxFollowUps: 0, maxAttempts: 1 }
    produces: [{ kind: plan, path: .orrery/plan.md }]
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

fn wedged(turn_timeout_ms: Option<i64>) -> Harness {
    let agent = ScriptedAgent {
        turn_timeout_ms,
        cancel_grace_ms: Some(300),
        ..ScriptedAgent::new(json!({ "kinds": { "plan": [{ "hang": true }] } }))
    };
    Harness::with(agent, only_workflow(WORKFLOW))
}

#[test]
fn a_turn_that_times_out_fails_the_step_instead_of_hanging() {
    local(async {
        let h = wedged(Some(300));
        let started = Instant::now();
        let state = h.start_and_run(starting("wedge", json!({}))).await;
        assert!(started.elapsed() < Duration::from_secs(15));
        assert_eq!(state.run.status, RunStatus::Failed);
        let work = step(&state, "work");
        assert_eq!(work.status, StepStatus::Failed);
        let error = work.error.as_ref().unwrap();
        assert_eq!(error.code, ErrorCode::AgentTransport.as_str());
        assert!(
            error.message.contains("turn timed out after 300ms"),
            "{}",
            error.message
        );
        let closed = h.payloads(&state.run.id, OrreryEventType::AgentSessionClosed);
        assert_eq!(closed.await.len(), 1);
    });
}

#[test]
fn a_cancelled_run_ends_even_though_the_agent_ignores_the_cancel() {
    local(async {
        let h = wedged(None);
        let options = starting("wedge", json!({}));
        let run_id = h.orchestrator.start_run(options, None).await.unwrap();
        let (orchestrator, running) = (h.orchestrator.clone(), run_id.clone());
        let done = spawn(async move { orchestrator.run(&running).await });
        // The agent logs the prompt before it hangs.
        until(|| !h.prompts().is_empty()).await;
        let started = Instant::now();
        let reason = Some("operator".to_owned());
        h.orchestrator.cancel(&run_id, reason, None, None).await.unwrap();
        let state = done.await.unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(state.run.status, RunStatus::Cancelled);
        assert_eq!(step(&state, "work").status, StepStatus::Cancelled);
    });
}
