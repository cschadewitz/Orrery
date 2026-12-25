//! From packages/engine/test/checkpoint-vars.test.ts (#357 phase 2 review): a checkpoint attempt
//! started from a step its source itself reused takes the vars as they stood when that step completed
//! in the run that ran it, not the vars the source was seeded with at its own (later) checkpoint.

#[path = "support/checkpoint.rs"]
mod checkpoint;

use checkpoint::{Runs, fails, reuse, step, steps};
use orrery_base::json;
use orrery_core::workflow::parse_workflow;
use orrery_model::{RunStatus, StepOrigin};
use orrery_run::orchestrator::{CheckpointAttemptOptions, Orchestrator, StartRunOptions};
use orrery_store::memory_stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

const FLOW: &str = r#"
id: flow
name: Flow
version: "1"
start: s
nodes:
  s: { type: start }
  a: { type: set, vars: { stage: a } }
  c: { type: set, vars: { stage: c } }
  b: { type: "custom:flaky" }
  e: { type: end, outcome: success }
edges: [{ from: s, to: a }, { from: a, to: c }, { from: c, to: b }, { from: b, to: e }]
"#;

fn attempt(run_id: &str, checkpoint: Option<&str>) -> CheckpointAttemptOptions {
    CheckpointAttemptOptions {
        run_id: run_id.to_owned(),
        checkpoint: checkpoint.map(str::to_owned),
        actor: None,
        admission_run_id: None,
        direct_admission_id: None,
    }
}

#[test]
fn reads_an_earlier_reused_checkpoints_vars_from_the_attempt_that_ran_it() {
    local(async {
        let definition = parse_workflow(FLOW, "<inline>").unwrap();
        let runs = Runs::new(memory_stores(None), [definition], fails(2));
        let options = StartRunOptions {
            workflow_id: Some("flow".to_owned()),
            ..StartRunOptions::default()
        };
        let source = runs.start_and_run(options).await;
        assert_eq!(source.run.status, RunStatus::Failed);
        assert_eq!(source.run.vars["stage"], json!("c"));

        // First generation: from the latest checkpoint (c), seeded with stage c; it fails again.
        let first = runs.start_checkpoint_attempt(attempt(&source.run.id, None)).await;
        let first = runs.run(&first.unwrap()).await.unwrap();
        assert_eq!(first.run.status, RunStatus::Failed);
        let from_source = StepOrigin {
            run_id: source.run.id.clone(),
            step_run_id: step(&source, "a").id.clone(),
        };
        assert_eq!(step(&first, "a").reused_from, Some(from_source));

        // Second generation, from the first attempt at a step it reused (a): stage is a, not c.
        let second = runs.start_checkpoint_attempt(attempt(&first.run.id, Some("a"))).await;
        let second = second.unwrap();
        let created = runs.get_state(&second).await.unwrap();
        assert_eq!(created.run.vars["stage"], json!("a"));
        let reused: Vec<_> = steps(&created)
            .into_iter()
            .map(|step| (step.node_id.as_str(), &step.reused_from.as_ref().unwrap().run_id))
            .collect();
        assert_eq!(reused, [("s", &source.run.id), ("a", &source.run.id)]);

        let second = runs.run(&second).await.unwrap();
        assert_eq!(second.run.status, RunStatus::Completed, "{:?}", second.run.error);
        let expected = [("s", true), ("a", true), ("c", false), ("b", false), ("e", false)];
        assert_eq!(reuse(&second), expected);
        assert_eq!(second.run.vars["stage"], json!("c"));
    });
}
