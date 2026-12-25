//! Regression for issue #4: a missing optional input must not shift `as` aliases onto the wrong
//! artifact when rendering the prompt. From packages/engine/test/inputs.e2e.test.ts.

use orrery_base::json;
use orrery_model::{RunState, RunStatus, StepRun};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::scripted::Harness;

const WORKFLOW: &str = r#"
id: alias-inputs
name: Optional input aliases
version: "1"
start: start
nodes:
  start: { type: start }
  seed:
    type: agent
    agent: { role: builder }
    prompt: "Write the spec and the review."
    produces:
      - { kind: spec, path: ".orrery/work/spec.md" }
      - { kind: review, path: ".orrery/work/review.md" }
  consume:
    type: agent
    agent: { role: builder }
    prompt: |
      {{#if inputs.primary}}PRIMARY: {{ inputs.primary.content }}{{/if}}
      {{#if inputs.tests}}TESTS: {{ inputs.tests.content }}{{/if}}
      {{#if inputs.feedback}}FEEDBACK: {{ inputs.feedback.content }}{{/if}}
    inputs:
      - { kind: spec, as: primary }
      - { name: testReport, as: tests, required: false }
      - { kind: review, as: feedback, required: false }
    produces:
      - { kind: note, path: ".orrery/work/note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: seed }
  - { from: seed, to: consume }
  - { from: consume, to: done }
"#;

/// The kinds of these artifacts, sorted.
fn kinds<'a>(state: &'a RunState, ids: &[String]) -> Vec<&'a str> {
    let mut kinds: Vec<&str> = ids.iter().map(|id| &*state.artifacts[id].kind).collect();
    kinds.sort_unstable();
    kinds
}

#[track_caller]
fn step<'a>(state: &'a RunState, node_id: &str) -> &'a StepRun {
    state
        .steps
        .values()
        .find(|step| step.node_id == node_id)
        .expect("a step of this node")
}

#[test]
fn keeps_as_aliases_paired_with_their_refs_when_an_optional_input_is_missing() {
    local(async {
        let playbook = json!({
            "spec": [{ "data": { "status": "ready" }, "body": "SPEC-BODY" }],
            "review": [{ "data": { "status": "done" }, "body": "REVIEW-BODY" }],
            "note": [{ "data": { "status": "done" }, "body": "noted" }],
        });
        let h = Harness::new(WORKFLOW, playbook);
        let state = h.engine.start_and_run("alias-inputs", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);

        let prompts = h.prompts();
        let consume = prompts
            .iter()
            .find(|text| text.contains("PRIMARY:"))
            .expect("its prompt");
        assert!(consume.contains("SPEC-BODY"), "{consume}");
        // testReport never existed, so its alias must stay empty ...
        assert!(!consume.contains("TESTS:"), "{consume}");
        // ... and the review must land under its own alias, not the one before it.
        assert!(consume.contains("FEEDBACK:"), "{consume}");
        assert!(consume.contains("REVIEW-BODY"), "{consume}");

        // Lineage only lists inputs that actually resolved.
        let note = state
            .artifacts
            .values()
            .find(|artifact| artifact.kind == "note")
            .unwrap();
        assert_eq!(kinds(&state, &note.parents), ["review", "spec"]);

        // Issue #15: the step records what it actually read, even though `step.started` is
        // appended before the executor resolves inputs.
        assert_eq!(
            kinds(&state, &step(&state, "consume").input_artifact_ids),
            ["review", "spec"]
        );
        assert_eq!(step(&state, "seed").input_artifact_ids, Vec::<String>::new());
    });
}
