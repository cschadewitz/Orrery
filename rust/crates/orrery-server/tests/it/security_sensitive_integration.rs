//! `packages/daemon/test/security-sensitive-integration.test.ts`: sensitive launch input protection
//! through authenticated HTTP reads and live and replayed WebSocket feeds.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, JsonObject, Result, json};
use orrery_core::template::TemplateRegistry;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::Workspace;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider};
use orrery_store::file_stores;
use pretty_assertions::assert_eq;

use crate::security_harness::{NoAgents, Served, event};
use crate::support::run;

const SECRET: &str = "wire-sensitive-token-d798";
const NESTED: &str = "wire-nested-token-a461";

fn workflow() -> String {
    format!(
        "
id: sensitive
name: Sensitive
inputSchema:
  fields:
    token: {{ type: string, sensitive: true, default: {SECRET} }}
    configuration:
      type: object
      properties:
        nested: {{ type: string, sensitive: true }}
      default: {{ nested: {NESTED}, plain: visible }}
start: probe
nodes:
  probe: {{ type: custom:echo }}
  gate: {{ type: gate, question: Continue?, options: [continue, stop] }}
  e: {{ type: end }}
edges: [{{ from: probe, to: gate }}, {{ from: gate, to: e }}]
"
    )
}

/// Repeats the values it was launched with wherever a step can leave something.
struct Echo {
    /// The token as the step had it.
    token: Rc<RefCell<Option<Json>>>,
}

#[async_trait(?Send)]
impl NodeExecutor for Echo {
    fn node_type(&self) -> &'static str {
        "custom:echo"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let token = ctx.run().state.borrow().run.vars.get("token").cloned();
        self.token.replace(token);
        let (run_id, step_id) = (ctx.run().id.clone(), ctx.step_id().to_owned());
        let emit = async |kind: &str, payload: Json| ctx.emit(event(kind, &run_id, payload).payload.into()).await;
        let vars = json!({ "copied": SECRET, "nested": { NESTED: SECRET } });
        emit("vars.set", json!({ "vars": vars })).await?;
        let said = json!({ "kind": "agent_message_chunk", "text": format!("{SECRET} {NESTED}") });
        let update = json!({ "stepRunId": step_id, "sessionId": "session", "update": said });
        emit("agent.update", update).await?;
        let artifact = json!({
            "id": "private-copy-artifact",
            "kind": "generic",
            "name": format!("copy-{SECRET}"),
            "version": 1,
            "mediaType": "text/plain",
            "size": SECRET.len(),
            "contentHash": sha256(&format!("{SECRET} {NESTED}")),
            "path": format!("/output/{SECRET}.txt"),
            "producedBy": { "runId": run_id, "stepRunId": step_id },
            "parents": [],
            "data": { NESTED: SECRET },
            "createdAt": ctx.clock().iso_now(),
        });
        let stored = from_value(artifact.clone()).unwrap();
        let content = format!("{SECRET} {NESTED}").into_bytes();
        ctx.stores().artifacts.put(stored, content).await?;
        emit(
            "artifact.recorded",
            json!({ "stepRunId": step_id, "artifact": artifact }),
        )
        .await?;
        Ok(StepOutcome::completed_data(JsonObject::new()))
    }
}

struct FakeWorkspaces {
    cwd: String,
}

#[async_trait(?Send)]
impl WorkspaceProvider for FakeWorkspaces {
    fn name(&self) -> &'static str {
        "fake"
    }

    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        Ok(Workspace::new("local".to_owned(), self.cwd.clone()))
    }
}

#[track_caller]
fn assert_public(value: &Json) {
    let text = stringify(value);
    assert!(!text.contains(SECRET), "{text}");
    assert!(!text.contains(NESTED), "{text}");
}

/// Resolved defaults, submitted values and echoes stay out of HTTP and of live and replayed sockets.
#[test]
fn never_exposes_resolved_defaults_submitted_values_or_echoes() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap().to_owned();
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(&workflow(), "<inline>").unwrap());
        let stores = file_stores(&cwd, None, None).unwrap();
        let echoed = Rc::<RefCell<Option<Json>>>::default();
        let executors = builtin_executors();
        executors.register(Rc::new(Echo { token: echoed.clone() }));
        let mut options = OrchestratorOptions::new(
            stores.clone(),
            Rc::new(AgentRegistry::new(orrery_base::system_clock())),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        );
        options.executors = Some(Rc::new(executors));
        options.human_input = Some(Rc::new(PausingHumanInput));
        options.workspace_provider = Some(Rc::new(FakeWorkspaces { cwd }));
        let orchestrator = Orchestrator::new(options);
        let served = Served::new(orchestrator.clone(), "sensitive-test", |_| {}).await;

        let mut live = served.socket().await;
        live.subscribe(json!({})).await;
        let launch = json!({ "workflowId": "sensitive", "vars": { "token": SECRET } });
        let started = served.rpc("runs.start", launch).await;
        assert_eq!(started["ok"], json!(true), "{started:?}");
        let run_id = started["result"]["runId"].as_str().unwrap();
        orchestrator.run(run_id).await.unwrap();
        assert_eq!(echoed.take(), Some(json!(SECRET)));
        let blocked =
            |frame: &Json| frame["method"] == json!("run.changed") && frame["params"]["status"] == json!("blocked");
        live.wait_until(blocked).await;
        live.wait_for("agent.update", 1).await;
        let created =
            |frame: &Json| frame["method"] == json!("event.appended") && stringify(frame).contains("run.created");
        assert!(live.frames.iter().any(created));

        let view = served.rpc("runs.get", json!({ "runId": run_id })).await;
        let events = served.rpc("runs.events", json!({ "runId": run_id })).await;
        let workflow = served.rpc("workflows.get", json!({ "id": "sensitive" })).await;
        let artifacts = served.rpc("artifacts.list", json!({ "runId": run_id })).await;
        let copy = json!({ "artifactId": "private-copy-artifact" });
        let body = served.rpc("artifacts.get", copy).await;
        let kept = stores.artifacts.content("private-copy-artifact").await.unwrap();
        assert!(kept.contains(SECRET));
        for reply in [view, events, workflow, artifacts, body] {
            assert_eq!(reply["ok"], json!(true), "{reply:?}");
            assert_public(&reply);
        }
        assert_public(&to_value(&live.frames));

        let mut replay = served.socket().await;
        let (_, replayed) = replay.subscribe(json!({ "runId": run_id, "since": 0 })).await;
        assert!(replayed > 0);
        replay.wait_for("agent.update", 1).await;
        assert_public(&to_value(&replay.frames));
        let log = dir.path().join("runs").join(format!("{run_id}.jsonl"));
        assert_public(&json!(std::fs::read_to_string(log).unwrap()));
        served.daemon.close().await.unwrap();
    });
}
