//! A durable terminal result is recovered without invoking the executor again (#290). From
//! packages/engine/test/terminal-recovery.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_model::{OrreryEventPayload, RunCompleted, RunOutcome, RunStarted, RunStatus, StepCompleted, StepResult};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::step::StepOutcome;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Custom, Engine, executors, workflow};

fn recovers(node_type: &str, outcome: RunOutcome) {
    local(async {
        let executions = Rc::new(Cell::new(0));
        let count = executions.clone();
        let terminal = Custom::new("custom:terminal", move |_| {
            count.set(count.get() + 1);
            let result = StepResult {
                outcome: Some(RunOutcome::Failure),
                ..StepResult::default()
            };
            async { Ok(StepOutcome::completed(result)) }
        });
        let source = format!(
            r#"
id: recover
name: recover
start: end
nodes:
  end: {{ type: "{node_type}" }}
edges: []
"#
        );
        let engine = Engine::with([workflow(&source)], |options| {
            options.executors = Some(executors([terminal]));
        });
        let (orchestrator, stores) = (&engine.orchestrator, engine.orchestrator.stores());
        let run_id = engine.open("recover").await;
        engine.record(&run_id, RunStarted {}).await;
        engine.step(&run_id, "step_end", "end", node_type).await;
        let message = Some("Recorded result".to_owned());
        let completed = StepCompleted {
            step_run_id: "step_end".to_owned(),
            result: StepResult {
                outcome: Some(outcome),
                message: message.clone(),
                ..StepResult::default()
            },
        };
        engine.record(&run_id, completed).await;

        let recovered = orchestrator.run(&run_id).await.unwrap();
        assert_eq!(
            (recovered.run.status, recovered.run.outcome),
            (RunStatus::Completed, Some(outcome))
        );
        assert_eq!(executions.get(), 0);
        let events = stores.events.read(&run_id).await.unwrap();
        assert_eq!(
            events.last().unwrap().payload,
            OrreryEventPayload::RunCompleted(RunCompleted { outcome, message })
        );
        let types = engine.types(&run_id).await;
        assert_eq!(types.iter().filter(|own| **own == "step.scheduled").count(), 1);
        orchestrator.run(&run_id).await.unwrap();
        assert_eq!(engine.types(&run_id).await.len(), events.len());
    });
}

#[test]
fn recovers_an_ends_success_and_its_message() {
    recovers("end", RunOutcome::Success);
}

#[test]
fn recovers_an_ends_failure_and_its_message() {
    recovers("end", RunOutcome::Failure);
}

#[test]
fn recovers_a_custom_terminal_steps_success_and_its_message() {
    recovers("custom:terminal", RunOutcome::Success);
}

#[test]
fn recovers_a_custom_terminal_steps_failure_and_its_message() {
    recovers("custom:terminal", RunOutcome::Failure);
}
