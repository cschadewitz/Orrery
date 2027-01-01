//! A dry run of typed, review and command steps (#1809), whose result Orrery itself records.

use pretty_assertions::assert_eq;

use super::*;

fn definition() -> WorkflowDefinition {
    workflow(
        r#"
id: recorded
name: Recorded
version: "1"
start: start
nodes:
  start: { type: start }
  test: { type: agent, agent: { role: builder }, command: { run: [pnpm, test] } }
  check: { type: agent, agent: { role: reviewer }, review: { target: uncommitted-changes, name: findings } }
  verdict:
    type: agent
    agent: { role: reviewer }
    prompt: "Judge it."
    output:
      kind: decision
      schema:
        type: object
        properties:
          approve: { type: boolean }
          risk: { type: string, enum: [low, high] }
        required: [approve, risk]
        additionalProperties: false
  use:
    type: agent
    agent: { role: builder }
    prompt: >-
      exit={{ inputs.test.data.exitCode }} err={{ inputs.test.data.stderr }}
      findings={{ inputs.findings.content }}
      approve={{ inputs.verdict.data.approve }} risk={{ inputs.verdict.data.risk }}
    inputs: [{ name: test }, { name: findings }, { kind: decision, as: verdict }]
  done: { type: end, outcome: success }
edges:
  - { from: start, to: test }
  - { from: test, to: check }
  - { from: check, to: verdict }
  - { from: verdict, to: use }
  - { from: use, to: done }
"#,
    )
}

/// `{ definition, fixtures: { agents } }`.
fn given(definition: WorkflowDefinition, agents: Json) -> DryRunRequest {
    DryRunRequest {
        fixtures: Some(fixtures(json!({ "agents": agents }))),
        ..request(definition)
    }
}

/// `{ [nodeId]: { artifacts: { [name]: text } } }`.
fn artifact(node_id: &str, name: &str, text: &str) -> Json {
    json!({ node_id: { "artifacts": { name: text } } })
}

fn recorded<T>(state: &RunState, view: impl Fn(&Artifact) -> T) -> Vec<T> {
    state.artifacts.values().map(view).collect()
}

#[test]
fn records_placeholders_so_the_steps_that_read_them_are_reached() {
    local(async {
        let lab = spied(|_| {});
        let handle = lab.start(request(definition())).await;
        let state = done(&handle).await;
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        let prompts = handle.simulated_prompts().prompts;
        // A review and a command send no prompt, so none is simulated for them.
        let nodes: Vec<&str> = prompts.iter().map(|prompt| &*prompt.node_id).collect();
        assert_eq!(nodes, ["verdict", "use"]);
        for part in ["exit=0", "nothing was reviewed", "approve=true risk=low"] {
            assert!(prompts[1].text.contains(part), "{}", prompts[1].text);
        }
        let named = |artifact: &Artifact| [&artifact.name, &artifact.kind, &artifact.media_type].map(String::clone);
        assert_eq!(
            recorded(&state, named),
            [
                ["test", "command", "application/json"],
                ["findings", "review", "text/markdown"],
                ["verdict", "decision", "application/json"],
            ]
        );
        let report = lab.report(&handle).await;
        for (node_id, name) in [("test", "test"), ("check", "findings"), ("verdict", "verdict")] {
            let detail = format!("no agent ran; placeholder {name}");
            assert_has(
                &report["assumptions"],
                json!({ "nodeId": node_id, "assumption": "default", "detail": detail }),
            );
        }
        lab.assert_nothing_real().await;
    });
}

#[test]
fn records_fixtures_given_under_the_names_later_steps_read() {
    local(async {
        let lab = spied(|_| {});
        let agents = json!({
            "test": { "artifacts": { "test": r#"{ "stderr": "a warning" }"# } },
            "check": { "artifacts": { "findings": "One finding." } },
            "verdict": { "artifacts": { "verdict": r#"{ "approve": false, "risk": "high" }"# } },
        });
        let handle = lab.start(given(definition(), agents)).await;
        assert_eq!(done(&handle).await.run.outcome, Some(RunOutcome::Success));
        let prompts = handle.simulated_prompts().prompts;
        let text = &prompts.last().unwrap().text;
        for part in [
            "exit=0 err=a warning",
            "findings=One finding.",
            "approve=false risk=high",
        ] {
            assert!(text.contains(part), "{text}");
        }
        let report = lab.report(&handle).await;
        let assumptions = report["assumptions"].as_array().unwrap().iter();
        let others = assumptions.filter(|assumption| assumption["nodeId"] != "use");
        let others: Vec<&Json> = others.map(|assumption| &assumption["assumption"]).collect();
        assert_eq!(others, ["fixture"; 3]);
    });
}

#[test]
fn fails_a_command_that_exits_non_zero_after_its_output_is_recorded_as_live() {
    local(async {
        let lab = spied(|_| {});
        let agents = artifact("test", "test", r#"{ "exitCode": 2, "stderr": "broken" }"#);
        let handle = lab.start(given(definition(), agents)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(
            recorded(&state, |artifact| to_value(&artifact.data)),
            [json!({ "exitCode": 2, "stdout": "", "stderr": "broken" })]
        );
        let failures = &lab.report(&handle).await["failures"];
        assert_eq!(failures.as_array().unwrap().len(), 1);
        assert_has(
            failures,
            json!({
                "nodeId": "test",
                "code": "COMMAND_FAILED",
                "message": "step test: the simulated command exited with 2",
            }),
        );
    });
}

/// Rust only: to JavaScript, `-0` is 0.
#[test]
fn takes_a_negative_zero_for_a_clean_exit() {
    local(async {
        let lab = spied(|_| {});
        let agents = artifact("test", "test", r#"{ "exitCode": -0 }"#);
        let handle = lab.start(given(definition(), agents)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        let test = state.artifacts.values().find(|artifact| artifact.name == "test");
        assert_eq!(to_value(&test.unwrap().data)["exitCode"], json!(0));
    });
}

#[test]
fn fails_the_step_on_a_fixture_that_is_no_such_result() {
    local(async {
        let lab = spied(|_| {});
        for (node_id, name, text, reason) in [
            (
                "test",
                "test",
                "not JSON",
                "a command's result is JSON: { exitCode, stdout, stderr }",
            ),
            (
                "test",
                "test",
                r#"{ "exitCode": "1" }"#,
                "exitCode: Invalid input: expected number, received string",
            ),
            (
                "test",
                "test",
                r#"{ "output": "x" }"#,
                "(root): Unrecognized key: \"output\"",
            ),
            ("check", "findings", "  ", "a code review needs its findings"),
            ("verdict", "verdict", "yes", "the agent's final answer is not JSON"),
            (
                "verdict",
                "verdict",
                r#"{ "approve": true, "risk": "extreme" }"#,
                "the agent's final answer does not match the output schema (risk: Invalid option: expected one of \
                 \"low\"|\"high\")",
            ),
        ] {
            let handle = lab.start(given(definition(), artifact(node_id, name, text))).await;
            assert_eq!(done(&handle).await.run.status, RunStatus::Failed, "{text}");
            let failures = &lab.report(&handle).await["failures"];
            assert_eq!(failures.as_array().unwrap().len(), 1, "{text}");
            let message = format!("the fixture for '{name}' of '{node_id}' is invalid: {reason}");
            assert_has(
                failures,
                json!({ "nodeId": node_id, "code": "DRY_RUN_FIXTURE_INVALID", "message": message }),
            );
        }
    });
}

#[test]
fn simulates_a_failure_of_any_of_them_and_refuses_a_name_the_step_does_not_record() {
    local(async {
        let lab = spied(|_| {});
        for node_id in ["test", "check", "verdict"] {
            let agents = json!({ node_id: { "fail": "no luck" } });
            let handle = lab.start(given(definition(), agents)).await;
            done(&handle).await;
            let failures = &lab.report(&handle).await["failures"];
            assert_eq!(failures.as_array().unwrap().len(), 1);
            assert_has(failures, json!({ "nodeId": node_id, "code": "DRY_RUN_AGENT_FAILED" }));
        }
        // The review's artifact is named, so its node id is not one.
        let refused = given(definition(), artifact("check", "check", "x"));
        let error = start_dry_run(lab.o().clone(), refused).await.err().expect("a refusal");
        assert!(error.is(ErrorCode::DryRunFixtureInvalid), "{error:?}");
    });
}

#[test]
fn takes_a_fixture_for_a_typed_step_in_a_nested_graph_by_its_plain_or_qualified_id() {
    let nested = workflow(
        r#"
id: nested-typed
name: Nested typed
version: "1"
start: start
nodes:
  start: { type: start }
  fan:
    type: parallel
    branches:
      a:
        graph:
          start: s
          nodes:
            s: { type: start }
            t: { type: agent, agent: { role: builder }, prompt: "Go.", output: { schema: { type: object, properties: { n: { type: integer } }, required: [n] } } }
            e: { type: end, outcome: success }
          edges: [{ from: s, to: t }, { from: t, to: e }]
  done: { type: end, outcome: success }
edges:
  - { from: start, to: fan }
  - { from: fan, to: done }
"#,
    );
    local(async {
        let lab = spied(|_| {});
        for key in ["t", "fan::a::t"] {
            let agents = artifact(key, "t", r#"{ "n": 7 }"#);
            let handle = lab.start(given(nested.clone(), agents)).await;
            assert_eq!(done(&handle).await.run.outcome, Some(RunOutcome::Success));
            let report = lab.report(&handle).await;
            assert_has(
                &report["assumptions"],
                json!({ "nodeId": "t", "assumption": "fixture" }),
            );
        }
    });
}

/// A workflow of one agent step.
fn alone(id: &str, step: &str) -> WorkflowDefinition {
    let (start, end) = ("type: start", "type: end, outcome: success");
    let agent = "type: agent, agent: { role: builder }, prompt: Go.";
    workflow(&format!(
        r#"
id: one-step
name: One step
version: "1"
start: start
nodes:
  start: {{ {start} }}
  {id}: {{ {agent}, {step} }}
  done: {{ {end} }}
edges:
  - {{ from: start, to: {id} }}
  - {{ from: {id}, to: done }}
"#
    ))
}

#[test]
fn says_so_when_no_placeholder_fits_a_typed_steps_schema_and_records_none() {
    let odd = alone(
        "typed",
        r#"output: { schema: { type: object, properties: { sha: { type: string, pattern: "^[0-9a-f]{40}$" } }, required: [sha] } }"#,
    );
    local(async {
        let lab = spied(|_| {});
        let handle = lab.start(request(odd)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        assert_eq!(state.artifacts.len(), 0);
        let detail = "no agent ran; no typed result 'typed': no placeholder fits its schema, so give it a fixture";
        assert_has(
            &lab.report(&handle).await["assumptions"],
            json!({ "nodeId": "typed", "assumption": "default", "detail": detail }),
        );
    });
}

#[test]
fn gives_the_fixture_to_the_deliverable_when_a_typed_result_has_the_same_name() {
    let same = alone(
        "both",
        "produces: [{ kind: note, name: both, path: note.md }], \
         output: { schema: { type: object, properties: { ok: { type: boolean } }, required: [ok] } }",
    );
    local(async {
        let lab = spied(|_| {});
        let handle = lab.start(given(same, artifact("both", "both", "A note."))).await;
        let state = done(&handle).await;
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        let kinds = |artifact: &Artifact| (artifact.kind.clone(), to_value(&artifact.data));
        assert_eq!(
            recorded(&state, kinds),
            [
                ("note".to_owned(), json!({})),
                ("generic".to_owned(), json!({ "ok": true }))
            ]
        );
    });
}
