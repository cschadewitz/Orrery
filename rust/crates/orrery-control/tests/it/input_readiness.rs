//! From packages/daemon/test/input-readiness.test.ts: the engine opens the request before durable
//! declaration makes its step readable.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::delivery::RevisionDeliveryAuthority;
use orrery_admission::revision::input::BoundaryStatus;
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_admission::revision::seam::RevisionStepRuntime;
use orrery_auth::notifications::notifications_for;
use orrery_base::{Json, Promise, Result, json, silent_logger, system_clock};
use orrery_core::events::reduce_run;
use orrery_model::*;
use orrery_protocol::{InputsListParams, InputsListResult};
use orrery_reads::ReadModel;
use orrery_run::human_input::{
    AskHumanInput, HumanInputKind, PausingHumanInput, ask_human_input, is_human_input_pending,
};
use orrery_run::orchestrator::Orchestrator;
use orrery_run::run_context::{RunContext, RunContextDeps};
use orrery_store::{LeaseRequest, Stores, execution_events, file_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::continuations::directory;
use crate::support::runs::drive::NoWorkItems;
use crate::support::runs::{Runs, options, workflow};
use crate::support::seam::Latch;

const READINESS: &str = "
id: readiness
name: Readiness
version: '1'
start: gate
nodes:
  gate:
    type: gate
    question: Continue?
    options: [changes, done]
    revision:
      actionId: changes
      destinationNodeId: agent
      payload: {kind: text, maxBytes: 1024}
      composition: replace-revision-slot
  agent: {type: agent, agent: worker, prompt: Original}
  end: {type: end}
edges:
  - {from: gate, to: agent, when: \"choice == 'changes'\"}
  - {from: gate, to: end, when: \"choice == 'done'\"}
  - {from: agent, to: end}
";

/// `authorizeExecution: async () => {}`
struct Authorized;

#[async_trait(?Send)]
impl RevisionDeliveryAuthority for Authorized {
    async fn authorize(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

async fn append(stores: &Stores, kind: &str, payload: Json) {
    let event = json!({ "runId": "run", "type": kind, "payload": payload });
    let event = orrery_js::json::from_value(event).unwrap();
    stores.events.append(event).await.unwrap();
}

async fn last(stores: &Stores) -> OrreryEvent {
    stores.events.read("run").await.unwrap().pop().unwrap()
}

#[test]
fn an_input_opened_read_is_empty_until_the_exact_declared_gate_emits_step_waiting() {
    local(async {
        let dir = TempWorkspace::new();
        let stores = Rc::new(file_stores(&directory(&dir), None, None).unwrap());
        let definition = workflow(READINESS);
        stores.workflows.put(&definition).await.unwrap();
        let created = json!({
            "workflowId": "readiness",
            "workflowVersion": "1",
            "vars": {},
            "workspace": { "hostId": "local", "cwd": dir.path() },
            "provenance": {
                "configGeneration": "generation",
                "workflow": { "id": "readiness", "version": "1", "revision": "revision" },
                "inputs": [],
                "selections": [],
            },
        });
        append(&stores, "run.created", created).await;
        append(&stores, "run.started", json!({})).await;
        let orchestrator = Runs::new(options((*stores).clone(), [definition.clone()]));
        let read = stores.clone();
        let deps = RunContextDeps {
            stores: stores.clone(),
            clock: system_clock(),
            logger: silent_logger(),
            load_state: Rc::new(move |id| {
                let stores = read.clone();
                Box::pin(async move {
                    let events = stores.events.read(&id).await?;
                    reduce_run(&execution_events(events, &*stores.execution).await?)
                })
            }),
            work_items: Rc::new(NoWorkItems),
        };
        let rc = RunContext::load("run", definition.into(), deps).await.unwrap();
        let lease = LeaseRequest {
            resource: "run:run".to_owned(),
            holder: "readiness-test".to_owned(),
            ..LeaseRequest::default()
        };
        let lease = stores.leases.acquire(lease).await.unwrap();
        rc.lease.replace(Some(lease.clone()));
        let step = "gate-step".to_owned();
        let scheduled = StepScheduled::new(step.clone(), "gate".to_owned(), "gate".to_owned(), 1);
        rc.emit(scheduled).await.unwrap();
        rc.emit(StepStarted::new(step.clone())).await.unwrap();
        let reads = ReadModel::new(orchestrator.clone(), None);
        let page = async || -> InputsListResult {
            let params = InputsListParams {
                run_id: Some("run".to_owned()),
                ..InputsListParams::default()
            };
            reads.inputs_list(&params, None).await.unwrap()
        };
        let guard = async || {
            stores
                .leases
                .get("run:run")
                .await
                .unwrap()
                .map(|lease| lease.guarded_id)
        };

        let (entered, release) = (Latch::new(), Latch::new());
        let adapter = RevisionRuntime::new(RevisionRuntimeOptions {
            stores: stores.clone(),
            authorize_execution: Rc::new(Authorized),
            clock: None,
            stale: None,
        });
        let adapter = adapter.unwrap();
        let gate = rc.state.borrow().steps[&step].clone();
        let declare = adapter.for_step(&rc, &gate).declare_revision.unwrap();
        let (reached, go, emitting) = (entered.clone(), release.clone(), rc.clone());
        let mut ask = AskHumanInput::new(
            Rc::new(PausingHumanInput),
            move |event| {
                let rc = emitting.clone();
                Box::pin(async move { rc.emit(event).await })
            },
            system_clock(),
            ("run", "gate-step"),
            HumanInputKind::Decision,
            "Continue?",
        );
        ask.options = ["changes", "done"]
            .map(|option| GateOption::new(option.to_owned(), option.to_owned()))
            .to_vec();
        ask.on_requested = Some(Box::new(move |query| {
            let (reached, go, declare) = (reached.clone(), go.clone(), declare.clone());
            Box::pin(async move {
                reached.release();
                go.wait().await;
                declare(query).await
            })
        }));
        let done = Promise::spawn(ask_human_input(ask));
        entered.wait().await;
        let opened = last(&stores).await;
        let OrreryEventPayload::HumanRequested(requested) = &opened.payload else {
            panic!("{opened:?}");
        };
        let told =
            |event: &OrreryEvent| orrery_js::json::to_value(&notifications_for(event, "sub").remove(0).into_message());
        assert_eq!(told(&opened)["method"], "input.opened");
        assert_eq!(page().await.inputs, []);
        let state = orchestrator.get_state("run").await.unwrap();
        assert_eq!(state.steps["gate-step"].status, StepStatus::Running);

        release.release();
        let pending = done.await.unwrap_err();
        assert!(is_human_input_pending(&pending), "{pending:?}");
        let waiting = last(&stores).await;
        assert!(matches!(waiting.payload, OrreryEventPayload::StepWaiting(_)));
        assert_includes(
            &told(&waiting),
            json!({
                "method": "step.changed",
                "params": { "event": "step.waiting", "stepRunId": "gate-step", "waitingOn": "human-input" },
            }),
        );
        let listed = page().await;
        assert_eq!(listed.waiting, 1);
        assert_eq!(listed.inputs.len(), 1);
        assert_includes(
            &listed.inputs[0],
            json!({ "id": requested.request_id, "runId": "run", "stepRunId": "gate-step" }),
        );
        // Complete protected metadata is observable without borrowing execution ownership.
        let boundaries = adapter.read_boundaries("run").await.unwrap();
        assert_eq!(boundaries.len(), 1);
        let target = &boundaries[0].target;
        assert_eq!(
            [&target.run_id, &target.step_run_id, &target.request_id],
            ["run", "gate-step", &listed.inputs[0].id]
        );
        assert_eq!(boundaries[0].status, BoundaryStatus::Waiting);
        assert_eq!(guard().await, Some(lease.guarded_id.clone()));
        rc.emit(RunPaused { reason: None }).await.unwrap();
        assert_eq!(adapter.read_boundaries("run").await.unwrap(), boundaries);
        assert_eq!(page().await.inputs[0].id, requested.request_id);
        assert_eq!(guard().await, Some(lease.guarded_id.clone()));
        stores.leases.release(&lease).await.unwrap();
    });
}
