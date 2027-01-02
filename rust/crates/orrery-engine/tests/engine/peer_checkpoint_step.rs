//! Checkpoint delivery inside an agent step (#376): the agent turn appends the framed block to the main
//! prompt, gives messages that arrived during the turn one inbox turn (with the step's turn context, and
//! with fork points, so the step still forks "at end"), and records `agent.peer.delivered` for what was
//! confirmed. The step's peers are set the way the orchestrator's seam sets them; here a wrapping executor
//! does it. A participant revoked during its turn (its owner lost `peers.use`, #1856) gets no inbox turn,
//! and its step still completes. From packages/engine/test/peer-checkpoint-step.test.ts; "still refuses a
//! checkpoint claim for a participant closed for any other reason" needs no step and is in orrery-peers'
//! `checkpoint.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{
    AbortSignal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result,
    Subscription, json, system_clock,
};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, ConfigOptionValue, OpenSessionOptions, PromptInput, PromptOptions,
    SessionConfigOption, TurnResult, UpdateListener,
};
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::features::only_features;
use orrery_core::peers::{
    PeerCaller, PeerLimits, PeerMessageFilter, PeerRegistration, PeerSendInput, PeerService as _,
    derived_peer_idempotency_key, peer_run_scope_id,
};
use orrery_core::template::TemplateRegistry;
use orrery_engine::executors::builtin_executors;
use orrery_engine::executors::seams::StepSeams;
use orrery_model::*;
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions, StepPeerDelivery};
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::run_context::RunContext;
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext, StepSession,
    StepSessionOptions,
};
use orrery_store::{InMemoryMailboxJournal, Stores};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::sessions::{agents, assert_completed, payloads, said};
use crate::support::{Custom, Engine, executors, starting, workflow};

const WORKFLOW: &str = r#"
id: peers
name: peers
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: fake, prompt: "do the work" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const ROOT: &str = "run_ROOT";

/// The recipient `rx` and the sender `tx`, in one scope. The owner's live grant can be taken away, as
/// revoking it does.
struct Mailbox {
    service: JournalPeerService,
    is_granted: Rc<Cell<bool>>,
    rx: PeerCaller,
    tx: PeerCaller,
    sent: Cell<u32>,
}

impl Mailbox {
    async fn new() -> Rc<Self> {
        let is_granted = Rc::new(Cell::new(true));
        let mut options = JournalPeerServiceOptions::new(Rc::new(InMemoryMailboxJournal::new(system_clock())));
        let asked = is_granted.clone();
        options.authorize = Some(Rc::new(move |_| {
            let is_granted = asked.get();
            Box::pin(async move {
                if is_granted {
                    return Ok(());
                }
                let message = "the run's owner may not use peer collaboration now";
                Err(OrreryError::new(ErrorCode::PeerForbidden, message))
            })
        }));
        let service = JournalPeerService::new(options);
        // The sender reads with tools (a checkpoint-only participant cannot send); the recipient does not.
        let rx = join(&service, "rx", PeerDeliveryMode::Checkpoint).await;
        let tx = join(&service, "tx", PeerDeliveryMode::Tools).await;
        Rc::new(Mailbox {
            service,
            is_granted,
            rx,
            tx,
            sent: Cell::new(0),
        })
    }

    async fn send(&self, body: &str) {
        self.sent.set(self.sent.get() + 1);
        let call = format!("c{}", self.sent.get());
        let input = PeerSendInput {
            to: vec![self.rx.participant_id.clone()],
            body: body.to_owned(),
            idempotency_key: derived_peer_idempotency_key(&self.tx.participant_id, 1, &call, None),
            ..PeerSendInput::default()
        };
        self.service.send(&self.tx, input).await.unwrap();
    }

    /// What the step has of its participant.
    fn delivery(&self) -> StepPeerDelivery {
        let rx = self.rx.clone();
        StepPeerDelivery {
            service: Rc::new(self.service.clone()),
            caller: Rc::new(move || Some(rx.clone())),
            receives: true,
            inbox_turns: 1,
            max_batch_messages: PeerLimits::DEFAULTS.max_batch_messages,
            max_batch_bytes: PeerLimits::DEFAULTS.max_batch_bytes,
            now: None,
            settle_receipts: None,
        }
    }

    /// The states of the recipient's deliveries.
    async fn states(&self) -> Vec<PeerDeliveryState> {
        let rx = &self.rx.participant_id;
        let filter = PeerMessageFilter {
            participant_id: Some(rx.clone()),
            ..PeerMessageFilter::default()
        };
        let page = self.service.messages(&self.rx.scope_id, filter).await.unwrap();
        page.items.iter().map(|message| message.deliveries[rx].state).collect()
    }
}

async fn join(service: &JournalPeerService, name: &str, delivery_mode: PeerDeliveryMode) -> PeerCaller {
    let step = format!("step_{name}");
    let registration = PeerRegistration {
        scope: PeerScope::Run(PeerScopeRun {
            scope_id: peer_run_scope_id(ROOT),
            root_run_id: ROOT.to_owned(),
        }),
        binding: PeerBinding::Step(PeerBindingStep::new(ROOT.to_owned(), step.clone(), name.to_owned())),
        groups: vec!["g".to_owned()],
        role: None,
        label: name.to_owned(),
        owner_principal_id: "owner".to_owned(),
        attempt: PeerAttempt::new(step),
        can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
        delivery_mode,
        steer: false,
        inbox_turns: 1,
        bridged: None,
        limits: None,
        max_participants: None,
    };
    let participant = service.register(registration).await.unwrap();
    PeerCaller {
        scope_id: participant.scope_id,
        participant_id: participant.participant_id,
        generation: participant.generation,
    }
}

/// A forkable session that keeps each prompt, and does `during` inside the first turn.
struct Forkable {
    prompts: RefCell<Vec<(String, PromptOptions)>>,
    during: RefCell<Option<LocalBoxFuture<'static, ()>>>,
    ended: Cell<usize>,
    /// The number of the turn that its time limit ends; no turn has number 0.
    over_limit: Cell<usize>,
}

impl Forkable {
    fn new(during: impl Future<Output = ()> + 'static) -> Rc<Self> {
        Rc::new(Forkable {
            prompts: RefCell::default(),
            during: RefCell::new(Some(Box::pin(during))),
            ended: Cell::new(0),
            over_limit: Cell::new(0),
        })
    }
}

#[async_trait(?Send)]
impl AgentSession for Forkable {
    fn id(&self) -> &'static str {
        "sess_1"
    }
    fn agent_id(&self) -> &'static str {
        "fake"
    }
    fn host_id(&self) -> &'static str {
        "local"
    }
    fn cwd(&self) -> &'static str {
        "/work"
    }
    fn acp_session_id(&self) -> &'static str {
        "acp"
    }
    fn fork_point(&self) -> Option<String> {
        Some(format!("fp-{}", self.ended.get()))
    }
    fn forkable(&self) -> bool {
        true
    }
    fn closed(&self) -> Promise<()> {
        Promise::with_resolver().0
    }
    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        self.prompts.borrow_mut().push((said(&input), options));
        let during = self.during.take();
        if let Some(during) = during {
            during.await;
        }
        self.ended.set(self.ended.get() + 1);
        let timed_out = self.over_limit.get() == self.ended.get();
        let stop_reason = if timed_out {
            StopReason::Cancelled
        } else {
            StopReason::EndTurn
        };
        Ok(TurnResult {
            timed_out,
            fork_point: self.fork_point(),
            ..TurnResult::new(stop_reason, 1)
        })
    }
    fn on_update(&self, _: UpdateListener) -> Subscription {
        Subscription::new(|| {})
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        Vec::new()
    }
    async fn set_config_option(&self, _: &str, _: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        Ok(Vec::new())
    }
    async fn cancel(&self) -> Result<()> {
        Ok(())
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

/// Opens this one session.
struct Opens(Rc<Forkable>);

#[async_trait(?Send)]
impl SessionFactory for Opens {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Ok(self.0.clone())
    }
}

/// The step's context, with other services.
struct With {
    step: Rc<dyn StepContext>,
    services: Services,
}

#[async_trait(?Send)]
impl StepContext for With {
    fn services(&self) -> &Services {
        &self.services
    }
    fn run(&self) -> &Rc<RunContext> {
        self.step.run()
    }
    fn step(&self) -> StepRun {
        self.step.step()
    }
    fn step_id(&self) -> &str {
        self.step.step_id()
    }
    fn node_id(&self) -> &str {
        self.step.node_id()
    }
    fn node(&self) -> &Rc<NodeDef> {
        self.step.node()
    }
    fn definition(&self) -> &Arc<WorkflowDefinition> {
        self.step.definition()
    }
    fn workspace(&self) -> &Workspace {
        self.step.workspace()
    }
    fn signal(&self) -> &AbortSignal {
        self.step.signal()
    }
    fn logger(&self) -> &Rc<dyn Logger> {
        self.step.logger()
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        self.step.clock()
    }
    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        self.step.artifact_watch_poll_ms()
    }
    fn stores(&self) -> &Rc<Stores> {
        self.step.stores()
    }
    fn agents(&self) -> &Rc<AgentRegistry> {
        self.step.agents()
    }
    fn templates(&self) -> &Rc<TemplateRegistry> {
        self.step.templates()
    }
    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        self.step.workflows()
    }
    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        self.step.human_input()
    }
    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.step.emit(event).await
    }
    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        self.step.eval_context(extra).await
    }
    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        self.step.evaluate(expression, extra).await
    }
    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        self.step.render(body, extra).await
    }
    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        self.step.resolve_inputs(refs).await
    }
    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        self.step.record_artifact(spec, content, extra).await
    }
    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        self.step.record_binary_artifact(spec, media_type, bytes, extra).await
    }
    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        self.step.run_child(target, options).await
    }
    async fn open_session(&self, selector: &AgentSelector, options: StepSessionOptions) -> Result<StepSession> {
        self.step.open_session(selector, options).await
    }
}

/// An orchestrator whose agent steps have this participant, and whose one session is this one.
fn orchestrate(session: &Rc<Forkable>, peers: StepPeerDelivery) -> Engine {
    let agent = builtin_executors().get("agent").unwrap();
    let joined = Custom::new("agent", move |step| {
        let (agent, peers) = (agent.clone(), peers.clone());
        async move {
            let seams = StepSeams {
                peers: Some(peers),
                ..(*StepSeams::of(&*step)).clone()
            };
            let mut services = step.services().clone();
            services.insert(Rc::new(seams));
            agent.execute(Rc::new(With { step, services })).await
        }
    });
    Engine::with([workflow(WORKFLOW)], |options| {
        options.agents = agents(json!([{ "id": "fake", "command": "x" }]));
        options.session_factory = Rc::new(Opens(session.clone()));
        options.executors = Some(executors([joined]));
    })
}

/// A field of each payload.
fn each(payloads: &[Json], field: &str) -> Vec<Json> {
    payloads.iter().map(|payload| payload[field].clone()).collect()
}

#[test]
fn carries_the_block_on_the_prompt_then_one_inbox_turn_and_records_both_deliveries() {
    local(async {
        let mailbox = Mailbox::new().await;
        mailbox.send("before the step").await;
        let sender = mailbox.clone();
        let session = Forkable::new(async move { sender.send("during the turn").await });
        let engine = orchestrate(&session, mailbox.delivery());
        let state = engine.start_and_run("peers", json!({})).await;
        assert_completed(&state);

        let prompts = session.prompts.take();
        let [(main, first), (inbox, second)] = prompts.as_slice() else {
            panic!("{} prompts", prompts.len())
        };
        assert!(main.starts_with("do the work"), "{main}");
        assert!(main.contains("| before the step"), "{main}");
        assert!(!main.contains("during the turn"), "{main}");
        assert!(inbox.contains("| during the turn"), "{inbox}");
        // The inbox turn carries the step's turn context, as the main turn does.
        assert!(first.turn.is_some());
        assert_eq!(second.turn, first.turn);
        assert_eq!(mailbox.states().await, [PeerDeliveryState::Received; 2]);

        let delivered = payloads(&engine, &state.run.id, OrreryEventType::AgentPeerDelivered).await;
        assert_eq!(each(&delivered, "mode"), [json!("prompt"), json!("inbox-turn")]);
        assert_eq!(each(&delivered, "redeliveries"), [json!(0), json!(0)]);
        // Both turns say where they started and ended, so a fork "at end" finds the inbox turn's end.
        let started = payloads(&engine, &state.run.id, OrreryEventType::AgentTurnStarted).await;
        let completed = payloads(&engine, &state.run.id, OrreryEventType::AgentTurnCompleted).await;
        assert_eq!(each(&started, "forkPoint"), [json!("fp-0"), json!("fp-1")]);
        assert_eq!(each(&completed, "forkPoint"), [json!("fp-1"), json!("fp-2")]);
    });
}

/// #2671: the step's own turn, which gets no inbox turn after it, and an inbox turn.
#[test]
fn fails_the_step_when_its_time_limit_ends_either_turn() {
    local(async {
        for over_limit in [1, 2] {
            let mailbox = Mailbox::new().await;
            let sender = mailbox.clone();
            let session = Forkable::new(async move { sender.send("during the turn").await });
            session.over_limit.set(over_limit);
            let engine = orchestrate(&session, mailbox.delivery());
            let state = engine.start_and_run("peers", json!({})).await;
            assert_eq!(session.prompts.borrow().len(), over_limit);
            assert_eq!(state.run.status, RunStatus::Failed);
            let error = state.run.error.as_ref().unwrap();
            assert_eq!(error.code, ErrorCode::StepTimeout.as_str());
        }
    });
}

#[test]
fn gives_a_participant_revoked_during_its_turn_no_inbox_turn_and_completes_the_step() {
    local(async {
        let mailbox = Mailbox::new().await;
        // A message arrives during the turn, and then the owner loses `peers.use`.
        let sender = mailbox.clone();
        let session = Forkable::new(async move {
            sender.send("arrived before the grant went").await;
            sender.is_granted.set(false);
        });
        let engine = orchestrate(&session, mailbox.delivery());
        let state = engine.start_and_run("peers", json!({})).await;
        assert_completed(&state);
        // Only the step's own prompt: the message waiting at the turn's end is never handed over.
        let prompts = session.prompts.take();
        let [(only, _)] = prompts.as_slice() else {
            panic!("{} prompts", prompts.len())
        };
        assert!(!only.contains("arrived before the grant went"), "{only}");
        assert_eq!(mailbox.states().await, [PeerDeliveryState::Undeliverable]);
        let participants = mailbox.service.participants(&mailbox.rx.scope_id).await.unwrap();
        let rx = participants.iter().find(|one| one.participant.label == "rx").unwrap();
        assert_eq!(
            (rx.participant.state, rx.participant.close_reason),
            (PeerParticipantState::Closed, Some(PeerCloseReason::Revoked))
        );
    });
}

#[test]
fn gives_no_inbox_turn_past_the_runs_turn_limit_and_keeps_the_message_waiting() {
    local(async {
        let _on = only_features(&["one-off-workflows", "coordinator"]);
        let mailbox = Mailbox::new().await;
        let sender = mailbox.clone();
        let session = Forkable::new(async move { sender.send("during the turn").await });
        let engine = orchestrate(&session, mailbox.delivery());
        let options = StartRunOptions {
            turn_limit: Some(RunTurnLimit { max: 1 }),
            ..starting("peers", json!({}))
        };
        let run_id = engine.orchestrator.start_run(options, None).await.unwrap();
        assert_completed(&engine.orchestrator.run(&run_id).await.unwrap());
        assert_eq!(session.prompts.borrow().len(), 1);
        assert_eq!(mailbox.states().await, [PeerDeliveryState::Pending]);
    });
}
