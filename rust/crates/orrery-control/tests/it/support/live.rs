//! A run whose agent step holds a session that offers live controls, in a turn that lasts until the test
//! ends it, and the two methods that read and steer it.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::live_controls::{
    LiveControlScope, LiveSessionControl, LiveSessionControlKind, LiveSessionControlOutcome, LiveSessionControls,
    LiveSessionDiagnostics,
};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, TurnResult};
use orrery_control::control::ControlModel;
use orrery_model::RunState;
use orrery_protocol::{
    CONTROL_METHODS, ProtocolVersion, RUNS_CONTROL_SESSION_METHOD, RUNS_LIVE_SESSION_METHOD, RunsControlSessionParams,
    RunsControlSessionResult, RunsLiveSessionParams, event_support,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{Orchestrator, SessionFactory, SessionOrigin};
use orrery_schema::Parse;
use orrery_store::memory_stores;
use orrery_testkit::{FakeSession, assert_includes};
use pretty_assertions::assert_eq;

use super::code;
use super::people::actor;
use super::runs::{Runs, of_type, options, workflow};
use super::runtime::control;
use super::seam::Latch;

const WORK: &str = "
id: work
name: work
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: claude, prompt: \"do it\" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
";

pub fn diagnostics() -> Json {
    json!({
        "model": "default",
        "effort": "default",
        "permissionMode": "default",
        "permissionModes": ["default", "plan"],
        "turnRunning": true,
        "models": [{ "value": "default", "name": "Default" }],
        "commands": [],
        "mcpServers": [],
        "tasks": [],
        "unavailable": [],
    })
}

type Applied = Rc<RefCell<Vec<Json>>>;

struct Controls {
    kinds: Vec<LiveSessionControlKind>,
    diagnostics: LiveSessionDiagnostics,
    applied: Applied,
}

#[async_trait(?Send)]
impl LiveSessionControls for Controls {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        &self.kinds
    }
    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        Ok(self.diagnostics.clone())
    }
    async fn apply(
        &self,
        control: LiveSessionControl,
        _: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        let control = orrery_js::json::to_value(&control);
        if control["kind"] == "stop-task" {
            return Err(OrreryError::new(ErrorCode::AgentProtocol, "no such task"));
        }
        let record = format!("applied {}", control["kind"].as_str().unwrap());
        self.applied.borrow_mut().push(control);
        Ok(LiveSessionControlOutcome { record, delivery: None })
    }
}

/// An agent whose turns last until the test ends them.
struct Claude {
    controls: Option<Rc<dyn LiveSessionControls>>,
    entered: Latch,
    end: Latch,
}

#[async_trait(?Send)]
impl SessionFactory for Claude {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let mut session = FakeSession::new("sess_live", &options.agent.id);
        session.live_controls = self.controls.clone();
        let (entered, end) = (self.entered.clone(), self.end.clone());
        session.on_prompt = Some(Box::new(move |_, _| {
            let (entered, end) = (entered.clone(), end.clone());
            Box::pin(async move {
                entered.release();
                end.wait().await;
                Ok(TurnResult::new(StopReason::EndTurn, 1))
            })
        }));
        Ok(Rc::new(session))
    }
}

/// A run of `work` whose agent step is in its turn.
pub struct Live {
    orchestrator: Rc<Runs>,
    control: ControlModel,
    pub applied: Applied,
    run_id: String,
    step_run_id: String,
    end_turn: Latch,
    driven: Promise<Result<RunState>>,
}

impl Live {
    /// The kinds of control the session takes, or none at all, and what it reports.
    pub async fn running(kinds: Option<Json>, diagnostics: Json) -> Self {
        let (applied, started, end_turn) = (Applied::default(), Latch::new(), Latch::new());
        let (log, entered, end) = (applied.clone(), started.clone(), end_turn.clone());
        let controls = kinds.map(|kinds| {
            Rc::new(Controls {
                kinds: orrery_js::json::from_value(kinds).unwrap(),
                diagnostics: orrery_js::json::from_value(diagnostics).unwrap(),
                applied: log,
            }) as Rc<dyn LiveSessionControls>
        });
        let mut options = options(memory_stores(None), [workflow(WORK)]);
        options.session_factory = Rc::new(Claude { controls, entered, end });
        options.human_input = Some(Rc::new(PausingHumanInput));
        let orchestrator = Runs::new(options);
        let run_id = orchestrator.start("work", None).await.unwrap();
        let driven = {
            let (orchestrator, run_id) = (orchestrator.clone(), run_id.clone());
            Promise::spawn(async move { orchestrator.run(&run_id).await })
        };
        started.wait().await;
        let state = orchestrator.get_state(&run_id).await.unwrap();
        let step = state.steps.values().find(|step| step.node_id == "work").unwrap();
        Live {
            control: control(orchestrator.clone()),
            step_run_id: step.id.clone(),
            orchestrator,
            applied,
            run_id,
            end_turn,
            driven,
        }
    }

    pub async fn claude() -> Self {
        Self::running(Some(json!(["model", "permission-mode", "stop-task"])), diagnostics()).await
    }

    /// `runs.liveSession`.
    pub async fn session(&self) -> Json {
        let params = json!({ "runId": self.run_id, "stepRunId": self.step_run_id });
        let read = self
            .control
            .live_session(RunsLiveSessionParams::parse(&params).unwrap());
        orrery_js::json::to_value(&read.await.unwrap().session)
    }

    /// `runs.controlSession`. Params that the protocol does not have are refused before the model.
    pub async fn send(&self, control: Json) -> Result<RunsControlSessionResult> {
        self.send_to("sess_live", control).await
    }

    pub async fn send_to(&self, session_id: &str, control: Json) -> Result<RunsControlSessionResult> {
        let params = json!({
            "runId": self.run_id, "stepRunId": self.step_run_id, "sessionId": session_id, "control": control,
        });
        let params = RunsControlSessionParams::parse(&params)
            .map_err(|_| OrreryError::plain(format!("invalid params: {control}")))?;
        let caller = actor("prn_casey", "cred_secret");
        self.control.control_session(params, Some(caller), None).await
    }

    /// What the log says of the controls that took effect.
    pub async fn controlled(&self) -> Vec<Json> {
        let log = self.orchestrator.log(&self.run_id).await;
        let mut events = of_type(&log, "agent.session.controlled");
        events.iter_mut().map(|event| event["payload"].take()).collect()
    }

    pub async fn end(&self) {
        self.end_turn.release();
        self.driven.clone().await.unwrap();
    }
}

#[track_caller]
pub fn are_control_methods_withheld_from_older_readers() {
    for method in [RUNS_LIVE_SESSION_METHOD, RUNS_CONTROL_SESSION_METHOD] {
        assert!(CONTROL_METHODS.contains(&method));
    }
    let readable = |minor| {
        let reader = ProtocolVersion { major: 2, minor };
        event_support::event_type_readable("agent.session.controlled", Some(&reader))
    };
    assert!(!readable(69));
    assert!(readable(70));
}

pub async fn reads_applies_and_records() {
    let live = Live::claude().await;
    let session = live.session().await;
    let shown = json!({
        "stepRunId": live.step_run_id, "sessionId": "sess_live", "agentId": "claude",
        "diagnostics": diagnostics(),
    });
    assert_includes(&session, shown);
    assert_eq!(session["kinds"], json!(["model", "permission-mode", "stop-task"]));
    let model = json!({ "kind": "model", "model": "sonnet" });
    assert_eq!(live.send(model.clone()).await.unwrap().record, "applied model");
    assert_eq!(*live.applied.borrow(), [model]);
    let controlled = live.controlled().await;
    assert_eq!(
        controlled,
        [json!({
            "stepRunId": live.step_run_id,
            "sessionId": "sess_live",
            "control": "model",
            "record": "applied model",
            "actor": { "principalId": "prn_casey" },
        })]
    );
    live.end().await;
    // The step let its session go: nothing to read or control any more.
    assert_eq!(live.session().await, Json::Null);
    let late = live.send(json!({ "kind": "permission-mode", "mode": "plan" })).await;
    assert_eq!(code(late), "RUN_STATE");
}

pub async fn refuses_and_records_no_refusal() {
    let live = Live::claude().await;
    for mode in ["bypassPermissions", "auto", "acceptEdits"] {
        let refused = live.send(json!({ "kind": "permission-mode", "mode": mode })).await;
        assert!(refused.is_err(), "{mode}");
    }
    let reconnect = live.send(json!({ "kind": "mcp-reconnect", "server": "tools" })).await;
    assert_eq!(code(reconnect), "NOT_SUPPORTED");
    let stop = live.send(json!({ "kind": "stop-task", "taskId": "t1" })).await;
    assert_eq!(code(stop), "AGENT_PROTOCOL");
    let model = json!({ "kind": "model", "model": "sonnet" });
    assert_eq!(code(live.send_to("sess_other", model).await), "RUN_STATE");
    assert_eq!(*live.applied.borrow(), Vec::<Json>::new());
    assert_eq!(live.controlled().await, Vec::<Json>::new());
    live.end().await;
}

pub async fn has_none_without_controls() {
    let live = Live::running(None, diagnostics()).await;
    assert_eq!(live.session().await, Json::Null);
    live.end().await;
}
