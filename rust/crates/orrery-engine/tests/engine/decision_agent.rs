//! Regression for issue #1: a decision node with `source: { kind: agent }` must resolve the host through
//! the decision's own agent selector. Previously planning its deliverable fell back to a literal agent
//! id "local", which no config defines, and every such node failed with AGENT_NOT_FOUND before a prompt
//! was ever sent. From packages/engine/test/decision-agent.e2e.test.ts.

use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_js::json::to_value;
use orrery_model::{OrreryEventType, RunOutcome, RunState};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, shipped_workflows};
use crate::sessions::assert_completed;
use crate::support::{starting, workflow};

const AGENT_DECISION: &str = r#"
id: agent-decision
name: Agent-sourced decision
version: "1"
start: start
nodes:
  start: { type: start }
  ship-it:
    type: decision
    name: "Ask the reviewer whether to ship"
    source:
      kind: agent
      agent: { role: reviewer }
      prompt: "Decide whether we should ship. Answer with one of {{ vars.options }}."
    options: [ship, hold]
  shipped: { type: end, outcome: success }
  held: { type: end, outcome: failure }
edges:
  - { from: start, to: ship-it }
  - { from: ship-it, to: shipped, when: "choice == 'ship'" }
  - { from: ship-it, to: held, when: "choice == 'hold'" }
"#;

const DOTTED_DECISION: &str = r#"
id: dotted-decision
name: Dotted decision
start: start
nodes:
  start: { type: start }
  ask:
    type: decision
    source:
      kind: agent
      agent: { role: reviewer }
      prompt: "Choose ship or hold."
      field: review.verdict
    options: [ship, hold]
  route:
    type: decision
    source: { kind: artifact, artifact: decision, field: review.verdict }
    options: [ship, hold]
  shipped: { type: end, outcome: success }
  held: { type: end, outcome: failure }
edges:
  - { from: start, to: ask }
  - { from: ask, to: route, when: "choice == 'ship'" }
  - { from: ask, to: held, when: "choice == 'hold'" }
  - { from: route, to: shipped, when: "choice == 'ship'" }
  - { from: route, to: held, when: "choice == 'hold'" }
"#;

/// The shipped workflows and this one, for an agent that delivers `decision`.
fn deciding(source: &str, decision: Json) -> Harness {
    let agent = ScriptedAgent::new(json!({ "kinds": { "decision": [decision] } }));
    Harness::with(agent, |options| {
        let mut workflows = shipped_workflows();
        workflows.register(workflow(source));
        options.workflows = Rc::new(workflows);
    })
}

/// The nodes a run went through.
fn path(state: &RunState) -> Vec<&str> {
    let steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps.map(|step| step.node_id.as_str()).collect()
}

#[test]
fn resolves_the_decisions_own_agent_selector_and_routes_on_the_delivered_choice() {
    local(async {
        let h = deciding(
            AGENT_DECISION,
            json!({ "data": { "choice": "ship" }, "body": "Looks good." }),
        );
        let state = h.start_and_run(starting("agent-decision", json!({}))).await;
        assert_completed(&state);
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        assert_eq!(path(&state), ["start", "ship-it", "shipped"]);

        // The decision artifact was planned against the resolved agent's host: an absolute path under the
        // workspace.
        let decision = &state.artifacts[0];
        assert_eq!(decision.kind, "decision");
        let run_id = &state.run.id;
        let step_id = decision.produced_by.step_run_id.as_deref().unwrap();
        let wanted = format!(".orrery/runs/{run_id}/.orrery-attempts/{run_id}/{step_id}/ship-it-decision.md");
        assert_eq!(decision.path.as_deref(), h.workspace.join(&wanted).to_str());
        assert_includes(
            &to_value(&decision.produced_by),
            json!({ "agentId": "scripted", "hostId": "local" }),
        );

        let events = h.orchestrator.stores().events.read(run_id).await.unwrap();
        let resolved = events
            .iter()
            .find(|event| event.event_type() == OrreryEventType::DecisionResolved);
        assert_includes(
            &to_value(resolved.unwrap()),
            json!({ "payload": { "choice": "ship", "source": "agent:decision" } }),
        );
        let prompts = h.prompts();
        assert!(
            prompts
                .iter()
                .any(|text| text.contains("Decide whether we should ship")),
            "{prompts:?}"
        );
    });
}

#[test]
fn routes_agent_and_artifact_decisions_through_a_literal_dotted_front_matter_key() {
    local(async {
        let data = json!({ "review.verdict": "ship", "review": { "verdict": "hold" } });
        let h = deciding(DOTTED_DECISION, json!({ "data": &data, "body": "Ship it." }));
        let state = h.start_and_run(starting("dotted-decision", json!({}))).await;
        assert_completed(&state);
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        assert_eq!(path(&state), ["start", "ask", "route", "shipped"]);
        assert_includes(&to_value(&state.artifacts[0].data), data);
    });
}
