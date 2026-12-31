//! The real collector must never credit a prior report to a new attempt (#137/#135). From
//! packages/engine/test/fresh-artifacts.test.ts.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Json, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentSession, AgentSpec, HostSpec, OpenSessionOptions, PromptInput, SessionLayer, TurnResult,
};
use orrery_core::template::parse_deliverables_block;
use orrery_model::{Artifact, OrreryEventPayload, RunState, RunStatus};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_testkit::{FakeSession, TempWorkspace, local, local_paused};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::agents::{Machine, Opening, loud_executors};
use crate::support::{Engine, workflow};

const REPORT: &str = "---\nstatus: done\npassed: true\n---\nPreviously passing report.\n";

struct Harness {
    engine: Engine,
    dir: TempWorkspace,
    said: Rc<Said>,
}

/// What the agent's sessions were told.
#[derive(Default)]
struct Said {
    prompts: RefCell<Vec<String>>,
    /// Where each prompt asked for the report.
    paths: RefCell<Vec<String>>,
    cancellations: Cell<usize>,
}

/// A session that counts its cancellations.
struct Counted {
    inner: Rc<dyn AgentSession>,
    said: Rc<Said>,
}

#[async_trait(?Send)]
impl SessionLayer for Counted {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.inner
    }

    async fn cancel(&self) -> Result<()> {
        self.said.cancellations.set(self.said.cancellations.get() + 1);
        Ok(())
    }
}

fn flow(mode: &str, back_edge: bool, required_context: bool) -> String {
    let inputs = if required_context {
        "inputs: { workItem: required }"
    } else {
        ""
    };
    let next = if back_edge { "test" } else { "done" };
    format!(
        r#"
id: fresh
name: fresh
{inputs}
start: test
nodes:
  test:
    type: agent
    agent: fake
    prompt: "Task {{{{ workItem.title }}}}: {{{{ workItem.description }}}}"
    completion: {{ mode: {mode}, maxFollowUps: 0, maxAttempts: 1 }}
    inputs: [{{ name: report, required: false }}]
    produces: [{{ kind: test-report, name: report, path: report.md, validate: {{ requiredFields: [status, passed] }} }}]
  done: {{ type: end }}
edges:
  - {{ from: test, to: {next} }}
"#
    )
}

/// The agent's turn: it writes its report only once, when the workflow goes back to it.
async fn turn(said: Rc<Said>, prompt: PromptInput, watched: bool, back_edge: bool) -> TurnResult {
    let PromptInput::Text(text) = prompt else {
        panic!("expected a text prompt")
    };
    let path = parse_deliverables_block(&text).unwrap().swap_remove(0).path;
    let turns = {
        let mut prompts = said.prompts.borrow_mut();
        prompts.push(text);
        prompts.len()
    };
    assert!(turns <= 2, "the workflow must not go round again without a new report");
    said.paths.borrow_mut().push(path.clone());
    if back_edge && turns == 1 {
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, REPORT).unwrap();
    }
    if watched && (!back_edge || turns > 1) {
        // Past the watcher's first look.
        sleep(Duration::from_millis(1501)).await;
    }
    // A completed turn that writes nothing is the reported collector reproduction.
    TurnResult::new(StopReason::EndTurn, 1)
}

impl Harness {
    fn new(mode: &str, back_edge: bool, required_context: bool) -> Self {
        let dir = TempWorkspace::new();
        dir.write("report.md", REPORT);
        let cwd = dir.path().to_str().unwrap().to_owned();
        let said = Rc::<Said>::default();
        let agents = AgentRegistry::default();
        let host = HostSpec::parse(&json!({ "id": "local", "type": "local" })).unwrap();
        let agent = AgentSpec::parse(&json!({ "id": "fake", "command": "unused", "hostId": "local" })).unwrap();
        agents.add_host(Rc::new(Machine(host))).unwrap();
        agents.add_agent(agent).unwrap();
        let watched = mode == "artifact-present";
        let (told, at) = (said.clone(), cwd.clone());
        let open = move |options: OpenSessionOptions| {
            assert_eq!(options.cwd, at);
            let mut session = FakeSession::new(&format!("session_{}", told.prompts.borrow().len()), "fake");
            session.cwd.clone_from(&at);
            let said = told.clone();
            session.on_prompt = Some(Box::new(move |prompt, _| {
                let turn = turn(said.clone(), prompt, watched, back_edge);
                Box::pin(async move { Ok(turn.await) })
            }));
            let session: Rc<dyn AgentSession> = Rc::new(Counted {
                inner: Rc::new(session),
                said: told.clone(),
            });
            session
        };
        let engine = Engine::with([workflow(&flow(mode, back_edge, required_context))], |options| {
            options.clock = None;
            options.agents = Rc::new(agents);
            options.executors = Some(loud_executors());
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(&cwd)));
            options.session_factory = Rc::new(Opening(open));
        });
        Harness { engine, dir, said }
    }

    async fn launch(&self, vars: Json) -> RunState {
        self.engine.start_and_run("fresh", vars).await
    }
}

#[track_caller]
fn failed_with(state: &RunState, code: &str) {
    assert_eq!(state.run.status, RunStatus::Failed);
    let error = state.run.error.as_ref().unwrap();
    assert_eq!(error.code, code, "{}", error.message);
}

async fn no_new_report_fails(mode: &str, back_edge: bool) {
    let harness = Harness::new(mode, back_edge, false);
    let state = harness.launch(json!({})).await;
    failed_with(&state, "ARTIFACT_MISSING");
    assert_eq!(harness.said.cancellations.get(), 0);
    assert_eq!(harness.dir.read("report.md"), REPORT);
    let artifacts: Vec<&Artifact> = state.artifacts.values().collect();
    assert_eq!(artifacts.len(), usize::from(back_edge));
    if back_edge {
        let paths = harness.said.paths.borrow().clone();
        assert_ne!(paths[1], paths[0]);
        let recorded = artifacts[0];
        assert_eq!(recorded.produced_by.agent_session_id.as_deref(), Some("session_0"));
        let stores = harness.engine.orchestrator.stores();
        let events = stores.events.read(&state.run.id).await.unwrap();
        let inputs = events.iter().rev().find_map(|event| match &event.payload {
            OrreryEventPayload::StepInputs(inputs) => Some(&inputs.artifact_ids),
            _ => None,
        });
        assert_eq!(inputs, Some(&vec![recorded.id.clone()]));
        assert_eq!(stores.artifacts.content(&recorded.id).await.unwrap(), REPORT);
    }
}

#[test]
fn turn_end_no_new_report_fails_despite_an_old_passing_file() {
    local(no_new_report_fails("turn-end", false));
}

#[test]
fn turn_end_no_new_report_fails_on_a_back_edge() {
    local(no_new_report_fails("turn-end", true));
}

#[test]
fn artifact_present_no_new_report_fails_despite_an_old_passing_file() {
    local_paused(no_new_report_fails("artifact-present", false));
}

#[test]
fn artifact_present_no_new_report_fails_on_a_back_edge() {
    local_paused(no_new_report_fails("artifact-present", true));
}

#[test]
fn validates_required_work_item_context_before_opening_an_agent() {
    local(async {
        let harness = Harness::new("turn-end", false, true);
        let prompts = || harness.said.prompts.borrow().clone();
        let absent = harness.launch(json!({})).await;
        failed_with(&absent, "WORKFLOW_INVALID");
        assert_eq!(prompts().len(), 0);
        let work_item = |slug: &str, title: &str, description: &str| json!({ "workItem": { "slug": slug, "title": title, "description": description } });
        harness
            .launch(work_item("login", "Login endpoint", "Add authenticated sessions"))
            .await;
        let asked = "Task Login endpoint: Add authenticated sessions";
        assert!(prompts()[0].contains(asked), "{}", prompts()[0]);
        let bad = harness.launch(work_item("../escape", "Wrong", "Wrong")).await;
        failed_with(&bad, "WORKFLOW_INVALID");
        assert_eq!(prompts().len(), 1);
    });
}
