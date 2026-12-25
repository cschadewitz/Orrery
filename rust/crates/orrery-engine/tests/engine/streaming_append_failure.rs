//! An `agent.update` that the store refuses while a turn is streaming fails the step, naming it, and
//! leaves the process alive to retry: a daemon must not go down with every run it drives over one run's
//! full disk (#268). From packages/engine/test/streaming-append-failure.e2e.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, Subscription, json};
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventPayload, RunStatus};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{EventFilter, EventListener, EventStore, EventSync};
use orrery_testkit::{ScriptedAgent, local, settle};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, only_workflow};
use crate::support::starting;

const WORKFLOW: &str = r#"
id: streaming-append
name: Streaming append failure
version: "1"
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    produces:
      - { kind: note, path: ".orrery/note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

/// Refuses the first `agent.update` as a full disk would.
struct RefuseFirstUpdate {
    inner: Rc<dyn EventStore>,
    refused: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl EventStore for RefuseFirstUpdate {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    // Agent turns are synced before their prompt is sent (#357).
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        if matches!(input.payload, OrreryEventPayload::AgentUpdate(_)) && self.refused.get() == 0 {
            self.refused.set(1);
            return Err(OrreryError::new(ErrorCode::StoreLockTimeout, "no space left on device"));
        }
        self.inner.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

#[test]
fn fails_the_step_by_name_when_the_store_refuses_an_update() {
    local(async {
        let refused = Rc::new(Cell::new(0));
        let note = json!({ "data": { "status": "done" }, "body": "noted" });
        let agent = ScriptedAgent::new(json!({ "kinds": { "note": [note, note] } }));
        let h = Harness::with(agent, |options| {
            only_workflow(WORKFLOW)(options);
            options.stores.events = Rc::new(RefuseFirstUpdate {
                inner: options.stores.events.clone(),
                refused: refused.clone(),
            });
        });
        let state = h.start_and_run(starting("streaming-append", json!({}))).await;
        assert_eq!(refused.get(), 1);
        // What was queued behind the failure may still write.
        settle().await;

        let events = h.orchestrator.stores().events.read(&state.run.id).await.unwrap();
        let failures: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                OrreryEventPayload::StepFailed(failed) => Some(failed),
                _ => None,
            })
            .collect();
        assert_eq!(failures.len(), 1);
        let error = &failures[0].error;
        assert_eq!(error.code, ErrorCode::StoreWrite.as_str());
        // The step and the node are in the message, so a log line says which turn's output was lost.
        for part in ["build", failures[0].step_run_id.as_str(), "no space left on device"] {
            assert!(error.message.contains(part), "{part} in {}", error.message);
        }

        // The failure travelled as a step's outcome and became the run's.
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(state.run.error.unwrap().code, ErrorCode::StoreWrite.as_str());
    });
}
