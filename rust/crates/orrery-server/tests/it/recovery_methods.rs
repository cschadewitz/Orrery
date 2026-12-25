//! The case of `packages/daemon/test/recovery-methods.test.ts` that is about the method table. The others are in
//! orrery-control's tests.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{JsonObject, Result, json, system_clock};
use orrery_contracts::agents::AgentRegistry;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_model::RunStatus;
use orrery_protocol::DaemonCapability;
use orrery_reads::ReadModel;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_server::MethodSources;
use orrery_store::memory_stores;
use pretty_assertions::assert_eq;

use crate::control_methods::{assert_offers, assert_withholds, call, greeted};
use crate::harness::NoAgents;
use crate::support::run;

const FLOW: &str = r#"
id: flow
name: Flow
version: "1"
start: s
nodes:
  s: { type: start }
  a: { type: set, vars: { reached: a } }
  b: { type: "custom:once" }
  e: { type: end, outcome: success }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: e }]
"#;

/// Fails once without saying it did nothing outside Orrery: its effect is uncertain.
#[derive(Default)]
struct Once(Cell<bool>);

#[async_trait(?Send)]
impl NodeExecutor for Once {
    fn node_type(&self) -> &str {
        "custom:once"
    }
    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        Ok(if self.0.replace(true) {
            StepOutcome::completed_data(JsonObject::new())
        } else {
            StepOutcome::failed("ONCE", "not yet")
        })
    }
}

#[test]
fn answers_the_read_without_control_and_offers_no_writes() {
    run(async {
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(FLOW, "workflow").unwrap());
        let executors = builtin_executors();
        executors.register(Rc::new(Once::default()));
        let engine = Orchestrator::new(OrchestratorOptions {
            executors: Some(Rc::new(executors)),
            ..OrchestratorOptions::new(
                memory_stores(None),
                Rc::new(AgentRegistry::new(system_clock())),
                Rc::new(workflows),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoAgents),
            )
        });
        let flow = StartRunOptions {
            workflow_id: Some("flow".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = engine.start_run(flow, None).await.unwrap();
        let source = engine.run(&run_id).await.unwrap();
        assert_eq!(source.run.status, RunStatus::Failed);
        let b = source.steps.values().find(|step| step.node_id == "b").unwrap();

        let read_only = Rc::new(MethodSources {
            reads: Some(Rc::new(ReadModel::new(engine.clone(), None))),
            ..MethodSources::new("0.4.0-test", vec![DaemonCapability::RunsRead])
        });
        let hello = greeted(&read_only).await;
        assert_offers(&hello, &["runs.recovery"]);
        assert_withholds(&hello, &["runs.reviewEffect", "runs.recover"]);
        let events = &engine.stores().events;
        let last = events.last_seq(&run_id).await.unwrap();
        let read = call(&read_only, "runs.recovery", json!({ "runId": run_id })).await;
        assert_eq!(read["ok"], json!(true), "{read}");
        let review = json!({ "runId": run_id, "stepRunId": b.id, "decision": "abandon" });
        let refused = call(&read_only, "runs.reviewEffect", review).await;
        assert_eq!(refused["ok"], json!(false), "{refused}");
        assert_eq!(events.last_seq(&run_id).await.unwrap(), last);
    });
}
