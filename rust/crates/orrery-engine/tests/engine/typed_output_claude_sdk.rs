//! A typed step result for a driver that takes the schema only when the agent starts (#1137, the Claude
//! Agent SDK route): the step's schema reaches the session factory, and the step gets a session of its
//! own, opened with it and closed with the step, even under `sessionMode: per-run`. Steps without
//! `output` open without a schema. From packages/engine/test/typed-output-claude-sdk-1137.test.ts.

use orrery_base::{Json, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::TurnResult;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::assert_completed;
use crate::typed_output::Lab;

const WORKFLOW: &str = r#"
id: typed-own-session
name: Typed own session
start: s
nodes:
  s: { type: start }
  first:
    type: agent
    agent: { role: coder }
    prompt: "look"
  verdict:
    type: agent
    agent: { role: coder }
    prompt: "judge it"
    output:
      schema:
        type: object
        properties: { approve: { type: boolean } }
        required: [approve]
        additionalProperties: false
  last:
    type: agent
    agent: { role: coder }
    prompt: "approve={{ inputs.verdict.data.approve }}"
    inputs: [{ name: verdict }]
  e: { type: end }
edges: [{ from: s, to: first }, { from: first, to: verdict }, { from: verdict, to: last }, { from: last, to: e }]
"#;

#[test]
fn opens_the_typed_steps_own_session_with_its_schema_and_the_other_steps_sessions_without_one() {
    local(async {
        let lab = Lab::new(
            WORKFLOW,
            "per-run",
            &[],
            // Like the Claude Agent SDK session: typed only when opened with a schema.
            |options, session| session.structured_output = options.output_schema.is_some(),
            |options, _| {
                let mut result = TurnResult::new(StopReason::EndTurn, 1);
                let asked = options.output_schema.is_some();
                result.final_answer = asked.then(|| r#"{"approve":true}"#.to_owned());
                result
            },
        );
        let state = lab.engine.start_and_run("typed-own-session", json!({})).await;
        assert_completed(&state);
        // As for a step with a secret (#363), the idle pooled session is retired first, so it never holds
        // the slot the typed step needs; the step after it opens the run's session again.
        let opened = lab.opened.take();
        let typed: Vec<bool> = opened.iter().map(|session| session.output_schema.is_some()).collect();
        assert_eq!(typed, [false, true, false]);
        let schema = Json::from(opened[1].output_schema.clone().unwrap());
        assert_includes(&schema, json!({ "type": "object", "required": ["approve"] }));
        // One prompt each, and the first session and the typed step's own are closed.
        let prompts = lab.prompts.take();
        let asked: Vec<usize> = prompts.iter().map(|prompt| prompt.session).collect();
        assert_eq!(asked, [1, 2, 3]);
        assert_eq!(lab.sessions.closes()[..2], [1, 1]);
        assert!(prompts[2].text.contains("approve=true"), "{}", prompts[2].text);
    });
}
