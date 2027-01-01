//! A run is pinned to the workflow version it started on (#179). `start_run` keeps the definition in the
//! store's workflow-version store, and a resume - here by a second orchestrator whose registry only has
//! a newer version of the file - walks the stored one. A version that is neither stored nor on disk
//! refuses to resume; a run from before versioning resumes on the current file. From
//! packages/engine/test/workflow-pinning.test.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, Result, json};
use orrery_model::{OrreryEventInput, OrreryEventPayload, RunState, RunStatus, WorkflowDefinition};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{Stores, WorkflowVersionStore, file_stores, memory_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::{Engine, starting, workflow};

/// A gate, then two `set` nodes. The run parks on the gate, before either.
const V1: &str = r#"
id: pinned
name: pinned
version: "1"
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Go?", options: [go, stop] }
  first: { type: set, vars: { first: true } }
  extra: { type: set, vars: { extra: true } }
  done: { type: end }
  stopped: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: first, when: "choice == 'go'" }
  - { from: gate, to: stopped }
  - { from: first, to: extra }
  - { from: extra, to: done }
"#;

/// Removes `extra`, a node the parked run has not reached.
const V2: &str = r#"
id: pinned
name: pinned
version: "2"
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Go?", options: [go, stop] }
  first: { type: set, vars: { first: true } }
  done: { type: end }
  stopped: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: first, when: "choice == 'go'" }
  - { from: gate, to: stopped }
  - { from: first, to: done }
"#;

/// A process over `stores` whose only workflow file is this one.
struct Process(Engine);

impl Process {
    fn new(source: &str, stores: &Stores) -> Self {
        Process(Engine::with([workflow(source)], |options| {
            options.stores = stores.clone();
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
            options.human_input = Some(Rc::new(PausingHumanInput));
        }))
    }

    async fn launch(&self) -> RunState {
        self.0.start_and_run("pinned", json!({})).await
    }

    async fn start(&self) -> Result<String> {
        let options = starting("pinned", json!({}));
        self.0.orchestrator.start_run(options, None).await
    }

    /// The ids of the questions the run waits on.
    async fn asked(&self, run_id: &str) -> Vec<String> {
        let pending = self.0.orchestrator.pending_inputs(Some(run_id), None).await;
        pending.unwrap().into_iter().map(|query| query.id).collect()
    }

    /// The parked run's holder is another process: whether it still has a lease is not the point.
    async fn break_lease(&self, run_id: &str) {
        let _ = self.0.orchestrator.break_lease(run_id, true, false).await;
    }

    async fn answer_go(&self, run_id: &str, query_id: &str) -> Result<()> {
        let answer = AnswerInput {
            request_id: query_id.to_owned(),
            answer: "go".to_owned(),
            run_id: Some(run_id.to_owned()),
            ..AnswerInput::default()
        };
        self.0.orchestrator.answer(answer).await.map(drop)
    }

    async fn resume(&self, run_id: &str) -> RunState {
        self.0.orchestrator.resume(run_id).await.unwrap()
    }
}

/// `nodeId:status` of every step.
fn nodes(state: &RunState) -> Vec<String> {
    let steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps
        .map(|step| format!("{}:{}", step.node_id, step.status.as_str()))
        .collect()
}

#[track_caller]
fn completed(state: &RunState) {
    assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
}

/// `extra` exists only in the first version: the run walked the definition it started on.
#[track_caller]
fn completed_on_v1(state: &RunState) {
    completed(state);
    let nodes = nodes(state);
    assert_eq!(
        nodes[nodes.len() - 3..],
        ["first:completed", "extra:completed", "done:completed"]
    );
}

/// A run of the first version that waits at its gate, and the question it waits on.
async fn park(stores: &Stores) -> (String, String) {
    let first = Process::new(V1, stores);
    let parked = first.launch().await;
    assert_eq!(parked.run.status, RunStatus::Paused);
    assert_eq!(parked.run.workflow_version, "1");
    let query = first.asked(&parked.run.id).await.swap_remove(0);
    (parked.run.id, query)
}

async fn a_run_started_on_v1_completes_on_v1_after_v2_replaces_the_file(stores: Stores) {
    let (run_id, query_id) = park(&stores).await;
    assert_eq!(stores.workflows.versions("pinned").await.unwrap(), ["1"]);

    // A second process whose registry only knows v2.
    let second = Process::new(V2, &stores);
    second.break_lease(&run_id).await;
    second.answer_go(&run_id, &query_id).await.unwrap();
    let state = second.resume(&run_id).await;
    completed_on_v1(&state);
    assert_includes(&state.run.vars, json!({ "first": true, "extra": true }));

    // A run started now is on v2, and v2 is kept alongside v1.
    let fresh = second.launch().await.run;
    assert_eq!(fresh.workflow_version, "2");
    assert_eq!(stores.workflows.versions("pinned").await.unwrap(), ["1", "2"]);
    let query = second.asked(&fresh.id).await.swap_remove(0);
    second.answer_go(&fresh.id, &query).await.unwrap();
    let nodes = nodes(&second.resume(&fresh.id).await);
    assert!(!nodes.contains(&"extra:completed".to_owned()), "{nodes:?}");
}

#[test]
fn in_memory_a_run_started_on_v1_resumes_and_completes_on_v1_after_v2_replaces_the_file() {
    local(a_run_started_on_v1_completes_on_v1_after_v2_replaces_the_file(
        memory_stores(None),
    ));
}

#[test]
fn in_files_a_run_started_on_v1_resumes_and_completes_on_v1_after_v2_replaces_the_file() {
    let dir = TempWorkspace::new();
    let stores = file_stores(dir.path().to_str().unwrap(), None, None).unwrap();
    local(a_run_started_on_v1_completes_on_v1_after_v2_replaces_the_file(stores));
}

async fn a_run_resumes_on_its_stored_snapshot_after_a_same_version_edit(stores: Stores) {
    let (run_id, query_id) = park(&stores).await;

    // v2's graph, but still labelled version 1: the edit a version bump should have marked.
    let second = Process::new(&V2.replace(r#"version: "2""#, r#"version: "1""#), &stores);
    second.break_lease(&run_id).await;
    second.answer_go(&run_id, &query_id).await.unwrap();
    completed_on_v1(&second.resume(&run_id).await);

    // A new run cannot start on content the recorded version 1 does not have.
    assert_eq!(*second.start().await.unwrap_err().code(), ErrorCode::WorkflowInvalid);
    // An unchanged file is the same revision as its stored round trip, so it still starts.
    let unchanged = Process::new(V1, &stores).start().await.unwrap();
    assert!(unchanged.starts_with("run"), "{unchanged}");
}

#[test]
fn in_memory_a_run_resumes_on_its_stored_snapshot_after_a_same_version_edit_of_the_file() {
    // #330
    local(a_run_resumes_on_its_stored_snapshot_after_a_same_version_edit(
        memory_stores(None),
    ));
}

#[test]
fn in_files_a_run_resumes_on_its_stored_snapshot_after_a_same_version_edit_of_the_file() {
    // #330
    let dir = TempWorkspace::new();
    let stores = file_stores(dir.path().to_str().unwrap(), None, None).unwrap();
    local(a_run_resumes_on_its_stored_snapshot_after_a_same_version_edit(stores));
}

#[test]
fn a_run_of_a_workflow_since_deleted_still_reads_resumes_and_completes_on_its_pinned_graph() {
    // #1378
    local(async {
        let stores = memory_stores(None);
        let (run_id, query_id) = park(&stores).await;
        // The workflow's file is gone: the registry has another workflow and no 'pinned' at all.
        let other = V2
            .replace("id: pinned", "id: other")
            .replace("name: pinned", "name: other");
        let second = Process::new(&other, &stores);
        let pinned = second.0.orchestrator.definition_for("pinned", "1", true).await;
        let pinned = pinned.unwrap();
        assert_eq!((&*pinned.id, &*pinned.version), ("pinned", "1"));
        assert!(pinned.nodes.contains_key("extra"));
        second.break_lease(&run_id).await;
        second.answer_go(&run_id, &query_id).await.unwrap();
        completed_on_v1(&second.resume(&run_id).await);
    });
}

/// A store copied without its workflows directory, say.
struct Lost(Rc<dyn WorkflowVersionStore>);

#[async_trait(?Send)]
impl WorkflowVersionStore for Lost {
    async fn get(&self, _: &str, _: &str) -> Result<Option<WorkflowDefinition>> {
        Ok(None)
    }

    async fn put(&self, definition: &WorkflowDefinition) -> Result<bool> {
        self.0.put(definition).await
    }

    async fn versions(&self, _: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

#[test]
fn refuses_an_answer_before_effects_when_its_recorded_workflow_is_unavailable() {
    local(async {
        let stores = memory_stores(None);
        let (run_id, query_id) = park(&stores).await;
        let lost = Stores {
            workflows: Rc::new(Lost(stores.workflows.clone())),
            ..stores.clone()
        };
        let second = Process::new(V2, &lost);
        let before = stores.events.read(&run_id).await.unwrap();
        let refused = second.answer_go(&run_id, &query_id).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::WorkflowVersionNotFound);
        assert!(refused.message().contains("available: 2"), "{}", refused.message());
        assert_eq!(
            Json::from(refused.details().cloned().unwrap()),
            json!({ "id": "pinned", "version": "1", "available": ["2"] })
        );
        assert_eq!(stores.events.read(&run_id).await.unwrap(), before);
        assert_eq!(second.asked(&run_id).await.len(), 1);
    });
}

#[test]
fn a_run_from_before_versioning_resumes_on_whatever_file_is_current() {
    local(async {
        let stores = memory_stores(None);
        let (run_id, query_id) = park(&stores).await;
        // Rewrite the log's run.created as a pre-v0.6.0 one: not `workflow_stored`, and nothing stored.
        let events = stores.events.read(&run_id).await.unwrap();
        assert!(matches!(&events[0].payload, OrreryEventPayload::RunCreated(created) if created.workflow_stored));
        let legacy = memory_stores(None);
        for event in events {
            let mut payload = event.payload;
            if let OrreryEventPayload::RunCreated(created) = &mut payload {
                created.workflow_stored = false;
            }
            let event = OrreryEventInput {
                run_id: event.run_id,
                payload,
                execution_payload_ref: event.execution_payload_ref,
                journal: event.journal,
            };
            legacy.events.append(event).await.unwrap();
        }
        let second = Process::new(V2, &legacy);
        second.answer_go(&run_id, &query_id).await.unwrap();
        let state = second.resume(&run_id).await;
        completed(&state);
        let nodes = nodes(&state);
        assert!(!nodes.contains(&"extra:completed".to_owned()), "{nodes:?}");
    });
}
