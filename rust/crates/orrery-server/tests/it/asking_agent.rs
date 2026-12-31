//! An agent whose turn asks for permission and waits for the answer, and what a run of it needs: a real
//! orchestrator, its read and control models, and a daemon over them. `runtime_integration` and
//! `live_input_integration` share it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{AbortController, AbortSignal, Json, Promise, Result, json, system_clock};
use orrery_contracts::acp::{PermissionOption, RequestPermissionRequest, StopReason, ToolCallUpdate};
use orrery_contracts::agents::{
    AgentRegistry, AgentRegistryConfig, AgentSession, OpenSessionOptions, PermissionInvocation, SessionLayer,
    TurnResult,
};
use orrery_control::control::ControlModel;
use orrery_control::live_target::target_from_wire;
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::to_value;
use orrery_model::config::parse_orrery_config;
use orrery_model::{OrreryEventType, RunState, RunStatus, WorkflowDefinition};
use orrery_protocol::{DaemonCapability, InputsListParams, LiveDecisionTarget, LiveInputViewState, OpenInputView};
use orrery_reads::ReadModel;
use orrery_run::live_input::{LiveHumanInput, LiveInputState};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_server::{DaemonOptions, MethodSources};
use orrery_store::Stores;
use orrery_sys::crypto::random_uuid;
use orrery_testkit::FakeSession;
use tokio::time::{sleep, timeout};

/// Opens sessions whose every prompt asks this one question and ends its turn with the answer.
pub struct AskingAgent {
    call: RefCell<ToolCallUpdate>,
    options: Vec<PermissionOption>,
    /// What each turn was answered, in order.
    pub answers: Rc<RefCell<Vec<Option<String>>>>,
    /// How many sessions were opened.
    pub opens: Cell<usize>,
}

impl AskingAgent {
    pub fn new(call: ToolCallUpdate, options: Vec<PermissionOption>) -> Rc<Self> {
        Rc::new(AskingAgent {
            call: RefCell::new(call),
            options,
            answers: Rc::default(),
            opens: Cell::new(0),
        })
    }

    /// The sessions opened from now on ask about this call.
    pub fn ask_about(&self, call: ToolCallUpdate) {
        self.call.replace(call);
    }

    #[track_caller]
    pub fn assert_answered(&self, answers: &[&str]) {
        let heard: Vec<Option<String>> = answers.iter().map(|&answer| Some(answer.to_owned())).collect();
        assert_eq!(*self.answers.borrow(), heard);
    }
}

#[async_trait(?Send)]
impl SessionFactory for AskingAgent {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opens.set(self.opens.get() + 1);
        let id = format!("session-{}", self.opens.get());
        let ask = options.ask_permission.expect("a way to ask");
        let request = RequestPermissionRequest::new(id.clone(), self.call.borrow().clone(), self.options.clone());
        let mut session = FakeSession::new(&id, &options.agent.id);
        session.cwd = options.cwd;
        let lifetime = AbortController::new();
        let (answers, alive) = (self.answers.clone(), lifetime.signal());
        session.on_prompt = Some(Box::new(move |_, turn| {
            let invocation = PermissionInvocation {
                session_id: id.clone(),
                turn_id: format!("turn-a-{}", random_uuid()),
                invocation_id: format!("invocation-a-{}", random_uuid()),
                signal: AbortSignal::any([&alive].into_iter().chain(&turn.signal)),
                on_answer_note: None,
                on_note: None,
            };
            let (asked, answers) = (ask(request.clone(), Some(invocation), None), answers.clone());
            Box::pin(async move {
                let answer = asked.await?;
                answers.borrow_mut().push(answer);
                Ok(TurnResult::new(StopReason::EndTurn, 1))
            })
        }));
        let session = Rc::new(session);
        Ok(Rc::new(AskingSession { session, lifetime }))
    }
}

/// A question ends with the session that asked it.
struct AskingSession {
    session: Rc<dyn AgentSession>,
    lifetime: AbortController,
}

#[async_trait(?Send)]
impl SessionLayer for AskingSession {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }

    async fn cancel(&self) -> Result<()> {
        self.lifetime.abort_default();
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.lifetime.abort_default();
        self.session.close().await
    }
}

/// The options of an orchestrator of these workflows, whose agent `builder` is `agent` and has to ask before
/// each call.
pub fn asking_options(
    stores: &Stores,
    workflows: impl IntoIterator<Item = WorkflowDefinition>,
    agent: &Rc<AskingAgent>,
) -> OrchestratorOptions {
    let config = json!({ "agents": [{ "id": "builder", "command": "unused", "permissions": { "default": "ask" } }] });
    let config = parse_orrery_config(&config).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        ..AgentRegistryConfig::default()
    };
    let agents = AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host).unwrap();
    let mut registry = WorkflowRegistry::default();
    for workflow in workflows {
        registry.register(workflow);
    }
    OrchestratorOptions::new(
        stores.clone(),
        Rc::new(agents),
        Rc::new(registry),
        Rc::new(TemplateRegistry::default()),
        agent.clone(),
    )
}

/// `orchestrator.run(runId)`, not awaited.
pub fn driving(orchestrator: &Rc<Orchestrator>, run_id: &str) -> Promise<Result<RunState>> {
    let (orchestrator, run_id) = (orchestrator.clone(), run_id.to_owned());
    Promise::spawn(async move { orchestrator.run(&run_id).await })
}

/// The payloads of the run's events of this type, as a client reads them.
pub async fn payloads(stores: &Stores, run_id: &str, event_type: OrreryEventType) -> Vec<Json> {
    let events = stores.events.read_types(run_id, &[event_type]).await.unwrap();
    events.iter().map(|event| to_value(event)["payload"].take()).collect()
}

/// The run's open inputs.
pub async fn open_inputs(reads: &ReadModel, run_id: &str) -> Vec<OpenInputView> {
    let params = InputsListParams {
        run_id: Some(run_id.to_owned()),
        ..InputsListParams::default()
    };
    reads.inputs_list(&params, None).await.unwrap().inputs
}

/// A run held open by the question that its agent's turn asked.
pub struct Waiting {
    pub run_id: String,
    pub input: OpenInputView,
    pub target: LiveDecisionTarget,
    pub done: Promise<Result<RunState>>,
}

impl Waiting {
    /// Once the run that `done` drives has a question open: one, and not `other`, which an earlier turn asked.
    pub async fn after(reads: &ReadModel, run_id: &str, done: Promise<Result<RunState>>, other: Option<&str>) -> Self {
        let asked = async {
            loop {
                let mut open = open_inputs(reads, run_id).await;
                if open.len() == 1 && Some(open[0].id.as_str()) != other {
                    return open.remove(0);
                }
                sleep(Duration::from_millis(5)).await;
            }
        };
        let input = timeout(Duration::from_secs(5), asked).await.expect("the agent asks");
        let live = input.live.clone().expect("a live question");
        assert_eq!(live.state, LiveInputViewState::Pending);
        Waiting {
            run_id: run_id.to_owned(),
            input,
            target: live.target,
            done,
        }
    }

    /// Drives the run up to its question.
    pub async fn on(orchestrator: &Rc<Orchestrator>, reads: &ReadModel, run_id: &str) -> Self {
        Self::after(reads, run_id, driving(orchestrator, run_id), None).await
    }

    /// The parameters of `inputs.answer` for this option.
    pub fn answer(&self, option_id: &str) -> Json {
        json!({
            "runId": self.run_id,
            "requestId": self.input.id,
            "live": to_value(&self.target),
            "optionId": option_id,
            "resume": true,
        })
    }

    /// What the callback's own registry says of the question.
    pub fn state(&self, port: &LiveHumanInput) -> LiveInputState {
        port.inspect(&target_from_wire(&self.target))
    }

    /// The status that the run ends with.
    pub async fn ended(&self) -> RunStatus {
        self.done.clone().await.unwrap().run.status
    }

    /// Stops the question and what waits for it, as each case does at its end.
    pub async fn close(&self, port: &LiveHumanInput) {
        port.close();
        let _ = self.done.clone().await;
    }
}

/// A token daemon over these models.
pub fn token_daemon(
    orchestrator: &Rc<Orchestrator>,
    reads: &Rc<ReadModel>,
    control: ControlModel,
    credentials: &Rc<CredentialStore>,
    ownership: &OwnershipStore,
) -> DaemonOptions {
    let source = EngineSource::new(orchestrator.clone());
    let capabilities = [
        DaemonCapability::RunsRead,
        DaemonCapability::RunsControl,
        DaemonCapability::RunsSubscribe,
    ];
    let mut sources = MethodSources::new("integration", capabilities.to_vec());
    sources.reads = Some(reads.clone());
    sources.control = Some(Rc::new(control));
    sources.source = Some(source.clone());
    let auth = TokenAuthOptions::new(credentials.clone(), ownership.clone(), source);
    DaemonOptions::new(sources, DaemonAuthOptions::Token(auth))
}
