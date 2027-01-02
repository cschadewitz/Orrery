//! Malformed deliverables use the existing bounded repair loop; operational failures still escape it.
//! From packages/engine/test/artifact-parsing.e2e.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, Subscription, json, system_clock};
use orrery_contracts::agents::{
    AgentHost, AgentRegistry, BoundFs, HostFileSystem, HostLayer, ReadBytesOptions, RemoteOwnedFs, WriteBytesSource,
};
use orrery_js::json::to_value;
use orrery_model::{Artifact, OrreryEvent, OrreryEventInput, OrreryEventType, RunState, RunStatus};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{ArtifactQuery, ArtifactStore, EventFilter, EventListener, EventStore, EventSync};
use orrery_testkit::{ScriptedAgent, local};
use pretty_assertions::assert_eq;

use crate::harness::Harness;
use crate::support::{starting, workflow};

const MALFORMED: &str = "---\ntitle: Fix: the bug\n---\nMalformed report.\n";
const CORRECTED: &str = "---\ntitle: \"Fix: the bug\"\n---\nCorrected report.\n";

/// What is refused with an unrelated failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    /// The first read of a deliverable.
    Read,
    /// Each append of `artifact.recorded`.
    Record,
    /// Each append of `artifact.rejected`.
    Reject,
    /// The first put of an artifact.
    Put,
}

/// The harness's host, whose first read is refused.
struct FailingHost {
    inner: Rc<dyn AgentHost>,
    fs: Rc<dyn HostFileSystem>,
}

impl HostLayer for FailingHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.inner
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.fs.clone()
    }
}

struct FailingReads {
    inner: Rc<dyn HostFileSystem>,
    refuse: RefCell<Option<OrreryError>>,
}

#[async_trait(?Send)]
impl HostFileSystem for FailingReads {
    async fn read_file(&self, path: &str) -> Result<String> {
        match self.refuse.take() {
            Some(refused) => Err(refused),
            None => self.inner.read_file(path).await,
        }
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        self.inner.read_file_bytes(path, options).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        self.inner.write_file_bytes(path, source).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        self.inner.exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        self.inner.exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        self.inner.mkdirp(path).await
    }
    fn bound(&self) -> Option<&dyn BoundFs> {
        self.inner.bound()
    }
    fn remote_owned(&self) -> Option<&dyn RemoteOwnedFs> {
        self.inner.remote_owned()
    }
}

struct FailingEvents {
    inner: Rc<dyn EventStore>,
    refuse: OrreryEventType,
    failure: OrreryError,
}

#[async_trait(?Send)]
impl EventStore for FailingEvents {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        if input.payload.event_type() == self.refuse {
            return Err(self.failure.clone());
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

struct FailingArtifacts {
    inner: Rc<dyn ArtifactStore>,
    refuse: RefCell<Option<OrreryError>>,
}

#[async_trait(?Send)]
impl ArtifactStore for FailingArtifacts {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        match self.refuse.take() {
            Some(refused) => Err(refused),
            None => self.inner.put(artifact, content).await,
        }
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.inner.get(id).await
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.inner.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.inner.bytes(id).await
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.inner.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.inner.list(query).await
    }
}

struct Lab {
    h: Harness,
}

impl Lab {
    fn new(contents: &[&str], required: bool, max_follow_ups: usize) -> Self {
        Self::failing(contents, required, max_follow_ups, None)
    }

    /// `contents`: what the agent writes as its report, one for each prompt.
    fn failing(
        contents: &[&str],
        required: bool,
        max_follow_ups: usize,
        fault: Option<(Operation, OrreryError)>,
    ) -> Self {
        let source = format!(
            "
id: artifact-parsing
name: Artifact parsing
start: write
nodes:
  write:
    type: agent
    agent: {{ role: builder }}
    prompt: Write the reports.
    completion: {{ mode: turn-end, maxFollowUps: {max_follow_ups}, maxAttempts: 1 }}
    produces:
      - {{ kind: report, path: report.md, required: {required}, validate: {{ requiredFields: [title] }} }}
      - {{ kind: sibling, path: sibling.md }}
  done: {{ type: end }}
edges: [{{ from: write, to: done }}]
"
        );
        let reports: Vec<Json> = contents.iter().map(|content| json!({ "content": content })).collect();
        let agent = ScriptedAgent::new(json!({ "kinds": {
            "report": reports,
            "sibling": [{ "data": { "status": "done" }, "body": "Valid sibling." }],
        } }));
        let h = Harness::with(agent, |options| {
            let mut workflows = WorkflowRegistry::default();
            workflows.register(workflow(&source));
            options.workflows = Rc::new(workflows);
            let Some((operation, failure)) = fault else { return };
            match operation {
                Operation::Read => {
                    let agents = AgentRegistry::new(system_clock());
                    let inner = options.agents.host("local").unwrap();
                    let fs = Rc::new(FailingReads {
                        inner: inner.fs(),
                        refuse: RefCell::new(Some(failure)),
                    });
                    agents.add_host(Rc::new(FailingHost { inner, fs })).unwrap();
                    for agent in options.agents.list_agents() {
                        agents.add_agent((*agent).clone()).unwrap();
                    }
                    options.agents = Rc::new(agents);
                }
                Operation::Record | Operation::Reject => {
                    let refuse = match operation {
                        Operation::Record => OrreryEventType::ArtifactRecorded,
                        _ => OrreryEventType::ArtifactRejected,
                    };
                    let inner = options.stores.events.clone();
                    options.stores.events = Rc::new(FailingEvents { inner, refuse, failure });
                }
                Operation::Put => {
                    options.stores.artifacts = Rc::new(FailingArtifacts {
                        inner: options.stores.artifacts.clone(),
                        refuse: RefCell::new(Some(failure)),
                    });
                }
            }
        });
        Lab { h }
    }

    async fn run(&self) -> RunState {
        self.h.start_and_run(starting("artifact-parsing", json!({}))).await
    }

    /// The payloads of the run's events of one type.
    async fn payloads(&self, state: &RunState, wanted: OrreryEventType) -> Vec<Json> {
        let events = self.h.orchestrator.stores().events.read(&state.run.id).await.unwrap();
        let events = events.iter().filter(|event| event.event_type() == wanted);
        events.map(|event| to_value(event)["payload"].clone()).collect()
    }

    /// Which follow-up each turn was, from 0 for the first.
    async fn follow_ups(&self, state: &RunState) -> Vec<usize> {
        let turns = self.payloads(state, OrreryEventType::AgentTurnStarted).await;
        let follow_ups = turns.iter().map(|turn| turn["followUp"].as_u64().unwrap());
        follow_ups.map(|n| usize::try_from(n).unwrap()).collect()
    }
}

fn kinds(state: &RunState) -> Vec<&str> {
    state
        .artifacts
        .values()
        .map(|artifact| artifact.kind.as_str())
        .collect()
}

#[test]
fn rejects_malformed_required_yaml_sends_one_repair_prompt_and_records_the_corrected_report() {
    local(async {
        let lab = Lab::new(&[MALFORMED, CORRECTED], true, 1);
        let state = lab.run().await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let rejected = lab.payloads(&state, OrreryEventType::ArtifactRejected).await;
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0]["kind"], "report");
        let reason = rejected[0]["reason"].as_str().unwrap();
        assert!(reason.contains("parse"), "{reason}");
        assert_eq!(lab.follow_ups(&state).await, [0, 1]);
        let prompts = lab.h.prompts();
        assert_eq!(prompts.len(), 2);
        for wanted in [
            "deliverables are missing or invalid",
            reason,
            rejected[0]["path"].as_str().unwrap(),
        ] {
            assert!(prompts[1].contains(wanted), "{wanted}: {}", prompts[1]);
        }
        let mut reports = state.artifacts.values().filter(|artifact| artifact.kind == "report");
        let report = reports.next().unwrap();
        assert!(reports.next().is_none());
        assert_eq!(report.data["title"], "Fix: the bug");
        let artifacts = &lab.h.orchestrator.stores().artifacts;
        assert_eq!(artifacts.content(&report.id).await.unwrap(), CORRECTED);
    });
}

#[test]
fn skips_malformed_optional_yaml_and_collects_the_required_sibling_without_a_repair() {
    local(async {
        let lab = Lab::new(&[MALFORMED], false, 1);
        let state = lab.run().await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(lab.h.prompts().len(), 1);
        let rejected = lab.payloads(&state, OrreryEventType::ArtifactRejected).await;
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0]["kind"], "report");
        assert_eq!(kinds(&state), ["sibling"]);
    });
}

#[test]
fn fails_normally_once_the_configured_repair_budget_is_exhausted() {
    local(async {
        for budget in [0, 1] {
            let lab = Lab::new(&[MALFORMED], true, budget);
            let state = lab.run().await;
            assert_eq!(state.run.status, RunStatus::Failed);
            let error = state.run.error.as_ref().unwrap();
            assert_eq!(error.code, ErrorCode::ArtifactMissing.as_str());
            let rejected = lab.payloads(&state, OrreryEventType::ArtifactRejected).await;
            assert_eq!(rejected.len(), budget + 1);
            assert_eq!(lab.h.prompts().len(), budget + 1);
            assert_eq!(lab.follow_ups(&state).await, Vec::from_iter(0..=budget));
            let reason = rejected[0]["reason"].as_str().unwrap();
            assert!(error.message.contains(reason), "{}", error.message);
            let writes = state.steps.values().filter(|step| step.node_id == "write");
            assert_eq!(writes.count(), 1);
            assert!(!kinds(&state).contains(&"report"));
        }
    });
}

#[test]
fn preserves_an_unrelated_failure_without_issuing_an_artifact_repair() {
    local(async {
        for (name, operation, code) in [
            ("read", Operation::Read, ErrorCode::StoreWrite),
            ("store", Operation::Put, ErrorCode::StoreWrite),
            ("record", Operation::Record, ErrorCode::StoreWrite),
            ("reject", Operation::Reject, ErrorCode::StoreWrite),
            ("authorization", Operation::Put, ErrorCode::RunState),
        ] {
            let message = format!("synthetic {name} refusal");
            let failure = OrreryError::new(code.clone(), message.clone()).with_details(json!({ "marker": name }));
            let report = if operation == Operation::Reject {
                MALFORMED
            } else {
                CORRECTED
            };
            let lab = Lab::failing(&[report], true, 1, Some((operation, failure)));
            let state = lab.run().await;
            assert_eq!(state.run.status, RunStatus::Failed, "{name}");
            assert_eq!(
                to_value(&state.run.error),
                json!({ "code": code.as_str(), "message": message, "details": { "marker": name } }),
            );
            assert_eq!(lab.h.prompts().len(), 1, "{name}");
            let rejected = lab.payloads(&state, OrreryEventType::ArtifactRejected).await;
            assert_eq!(rejected, Vec::<Json>::new(), "{name}");
            assert_eq!(lab.follow_ups(&state).await, [0], "{name}");
        }
    });
}

/// Lease loss stops the interpreter without writing a terminal run event.
#[test]
fn a_lost_lease_while_an_artifact_is_stored_ends_the_drive_without_an_artifact_repair() {
    local(async {
        let failure = OrreryError::new(ErrorCode::RunLeased, "synthetic lease refusal")
            .with_details(json!({ "marker": "lease" }));
        let lab = Lab::failing(&[CORRECTED], true, 1, Some((Operation::Put, failure)));
        let orchestrator = &lab.h.orchestrator;
        let options = starting("artifact-parsing", json!({}));
        let run_id = orchestrator.start_run(options, None).await.unwrap();
        let refused = orchestrator.run(&run_id).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::RunLeased);
        assert_eq!(lab.h.prompts().len(), 1);
        let events = orchestrator.stores().events.read(&run_id).await.unwrap();
        let ends = [OrreryEventType::RunFailed, OrreryEventType::RunCompleted];
        assert!(!events.iter().any(|event| ends.contains(&event.event_type())));
    });
}
