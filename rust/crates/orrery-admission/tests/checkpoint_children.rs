//! From packages/engine/test/checkpoint-children.test.ts (#357 phase 2 review): a checkpoint attempt
//! shows the children its reused steps had as history, but owns none of them. Asking the attempt for
//! its pending inputs never reaches a child of the source.

#[path = "support/checkpoint.rs"]
mod checkpoint;

use std::rc::Rc;

use async_trait::async_trait;
use checkpoint::{Runs, fails, step};
use orrery_base::{OrreryError, Result, json, system_clock};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{WorkflowRegistry, parse_workflow};
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_model::{RunState, RunStatus, StepRun};
use orrery_run::model::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_run::orchestrator::{
    CheckpointAttemptOptions, Orchestrator, OrchestratorControl, SessionFactory, SessionOrigin, StartRunOptions,
};
use orrery_store::memory_stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

const PARENT: &str = r#"
id: parent
name: Parent
version: "1"
start: s
nodes:
  s: { type: start }
  sub: { type: subworkflow, workflow: child }
  b: { type: "custom:fail" }
  e: { type: end, outcome: success }
edges: [{ from: s, to: sub }, { from: sub, to: b }, { from: b, to: e }]
"#;
const CHILD: &str = r#"
id: child
name: Child
version: "1"
start: s
nodes:
  s: { type: start }
  e: { type: end, outcome: success }
edges: [{ from: s, to: e }]
"#;
const WAITER: &str = r#"
id: waiter
name: Waiter
version: "1"
start: s
nodes:
  s: { type: start }
  ask: { type: gate, question: Go?, options: [go] }
  e: { type: end, outcome: success }
edges: [{ from: s, to: ask }, { from: ask, to: e }]
"#;

async fn start(runs: &Runs, workflow: &str) -> RunState {
    let options = StartRunOptions {
        workflow_id: Some(workflow.to_owned()),
        ..StartRunOptions::default()
    };
    runs.start_and_run(options).await
}

/// An attempt from the subworkflow step of this run, as it was created.
async fn attempt(runs: &Rc<Runs>, run_id: &str) -> RunState {
    let options = CheckpointAttemptOptions {
        run_id: run_id.to_owned(),
        checkpoint: Some("sub".to_owned()),
        actor: None,
        admission_run_id: None,
        direct_admission_id: None,
    };
    let attempt = runs.start_checkpoint_attempt(options).await.unwrap();
    runs.get_state(&attempt).await.unwrap()
}

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("nothing here opens a session"))
    }
}

/// How many questions of this run and its children wait, as the engine itself finds them.
async fn pending(runs: &Runs, run_id: &str) -> usize {
    let engine = orrery_engine::orchestrator::Orchestrator::new(OrchestratorOptions::new(
        (**runs.stores()).clone(),
        Rc::new(AgentRegistry::new(system_clock())),
        Rc::new(WorkflowRegistry::default()),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    ));
    engine.pending_inputs(Some(run_id), None).await.unwrap().len()
}

fn history(step: &StepRun) -> Vec<&str> {
    let children = step.reused_children.iter().flatten();
    children.map(|child| child.run_id.as_str()).collect()
}

#[test]
fn keeps_the_sources_children_out_of_the_attempts_ownership() {
    local(async {
        let workflows = [PARENT, CHILD, WAITER].map(|text| parse_workflow(text, "<inline>").unwrap());
        let runs = Runs::new(memory_stores(None), workflows, fails(usize::MAX));
        let source = start(&runs, "parent").await;
        assert_eq!(source.run.status, RunStatus::Failed);
        let sub = step(&source, "sub");
        assert_eq!(sub.child_run_ids.len(), 1);

        // A child of the source that is still open (waiting for an answer), linked from its step.
        let open = start(&runs, "waiter").await;
        assert_eq!(open.run.status, RunStatus::Paused);
        let link = json!({ "stepRunId": sub.id, "childRunId": open.run.id });
        runs.append(&source.run.id, "child.spawned", link).await;
        assert_eq!(pending(&runs, &source.run.id).await, 1);
        let open_log = runs.events(&open.run.id).await.len();

        let first = attempt(&runs, &source.run.id).await;
        let reused = step(&first, "sub");
        // History, for display: the children the source's step had.
        let children = [sub.child_run_ids[0].as_str(), &open.run.id];
        assert_eq!(history(reused), children);
        // Ownership: none.
        assert_eq!(reused.child_run_ids, [""; 0]);
        assert_eq!(reused.children, []);
        assert_eq!(pending(&runs, &first.run.id).await, 0);

        // There is one open attempt of a source at a time.
        let cancelled = json!({ "reason": "not now" });
        runs.append(&first.run.id, "run.cancelled", cancelled).await;

        // A second generation (from a failed attempt) still carries the history, and still owns nothing.
        let failed = attempt(&runs, &source.run.id).await;
        let failed = runs.run(&failed.run.id).await.unwrap();
        assert_eq!(failed.run.status, RunStatus::Failed);
        let second = attempt(&runs, &failed.run.id).await;
        let again = step(&second, "sub");
        assert_eq!(history(again), children);
        assert_eq!(again.child_run_ids, [""; 0]);
        // The source's open child was not touched.
        assert_eq!(runs.events(&open.run.id).await.len(), open_log);
        let open = runs.get_state(&open.run.id).await.unwrap();
        assert_eq!(open.run.status, RunStatus::Paused);
    });
}
