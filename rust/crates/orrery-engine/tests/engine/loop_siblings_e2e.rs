//! Regression for issue #32: each `loop` iteration is a child run, so iteration N could not read what
//! iteration N-1 produced - a review-then-fix loop handed the builder nothing. Artifact visibility now
//! includes earlier, already-finished siblings. From packages/engine/test/loop-siblings.e2e.test.ts.

use orrery_base::json;
use orrery_model::{Artifact, RunState, RunStatus};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::scripted::Harness;

const WORKFLOW: &str = r#"
id: fix-loop
name: Review then fix
version: "1"
start: s
nodes:
  s: { type: start }
  fix:
    type: loop
    mode: while
    condition: "iteration < 2"
    maxIterations: 2
    body:
      graph:
        start: bs
        nodes:
          bs: { type: start }
          build:
            type: agent
            agent: scripted
            prompt: |
              Iteration {{ iteration }}.
              {{#if inputs.feedback}}FEEDBACK: {{ inputs.feedback.content }}{{/if}}
            inputs:
              - { kind: review, as: feedback, required: false }
            produces:
              - { kind: code, path: ".orrery/work/code.md" }
          review:
            type: agent
            agent: scripted
            prompt: "Review iteration {{ iteration }}."
            produces:
              - { kind: review, path: ".orrery/work/review.md" }
          be: { type: end, outcome: success }
        edges:
          - { from: bs, to: build }
          - { from: build, to: review }
          - { from: review, to: be }
  e: { type: end, outcome: success }
edges: [{ from: s, to: fix }, { from: fix, to: e }]
"#;

#[track_caller]
fn of_kind<'a>(state: &'a RunState, kind: &str) -> &'a Artifact {
    let mut artifacts = state.artifacts.values();
    artifacts
        .find(|artifact| artifact.kind == kind)
        .expect("an artifact of this kind")
}

#[test]
fn hands_iteration_1s_review_to_iteration_2s_builder() {
    local(async {
        let kinds = json!({ "code": [{ "body": "CODE-{n}" }], "review": [{ "body": "REVIEW-{n}" }] });
        let h = Harness::new(WORKFLOW, kinds);

        let state = h.engine.start_and_run("fix-loop", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);

        let mut builds = h.prompts();
        builds.retain(|text| text.contains("Iteration "));
        assert_eq!(builds.len(), 2);
        // Nothing precedes the first iteration, so its optional input stays unresolved ...
        assert!(!builds[0].contains("FEEDBACK:"), "{}", builds[0]);
        // ... while the second one is handed the sibling iteration's review.
        assert!(builds[1].contains("FEEDBACK:"), "{}", builds[1]);
        assert!(builds[1].contains("REVIEW-1"), "{}", builds[1]);

        // The sibling is visible for versioning too: the second review supersedes the first.
        let loop_step = &state.steps[&state.step_order[1]];
        assert_eq!(loop_step.child_run_ids.len(), 2);
        let second = h
            .engine
            .orchestrator
            .get_state(&loop_step.child_run_ids[1])
            .await
            .unwrap();
        assert_eq!(of_kind(&second, "review").version, 2);
        // The builder's read is recorded as lineage on what it produced.
        let first = h
            .engine
            .orchestrator
            .get_state(&loop_step.child_run_ids[0])
            .await
            .unwrap();
        let first_review = of_kind(&first, "review");
        let code = of_kind(&second, "code");
        assert!(code.parents.contains(&first_review.id), "{:?}", code.parents);
    });
}
