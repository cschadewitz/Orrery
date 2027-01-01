//! packages/engine/test/hooks-peers-prompt-gate.test.ts: every prompt an agent step sends, a peer-only
//! inbox turn included, is asked of `prompt.pre` first, once, on the prompt as composed (#1940 with
//! #376). The gate sees a count where the peer block goes, never a peer message's text; the turn's
//! `prompt_hash` is of the exact text sent. A blocked prompt sends nothing and gives its claim back
//! untouched: pending again, not marked a possible repeat. Protected values stay redacted in what the
//! hook gets.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, Json, JsonObject, Logger, Result, json, system_clock};
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::hooks::HookDecisionValue;
use orrery_core::peers::{
    PeerCaller, PeerLimits, PeerMessageFilter, PeerRegistration, PeerSendInput, PeerService as _,
    derived_peer_idempotency_key, peer_run_scope_id,
};
use orrery_core::template::TemplateRegistry;
use orrery_engine::executors::builtin_executors;
use orrery_engine::executors::seams::StepSeams;
use orrery_hooks::hook_runner::HookCommandResult;
use orrery_js::json::{stringify, to_value};
use orrery_model::{
    AgentSelector, Artifact, ArtifactRef, ArtifactSpec, NodeDef, OrreryEvent, OrreryEventType, PeerAction, PeerAttempt,
    PeerBinding, PeerBindingStep, PeerDeliveryMode, PeerScope, PeerScopeRun, RunState, RunStatus, StepRun,
    WorkflowDefinition, Workspace,
};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions, StepPeerDelivery};
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{AgentRegistry, EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::run_context::RunContext;
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, NodeExecutor, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext,
    StepOutcome, StepSession, StepSessionOptions,
};
use orrery_store::{InMemoryMailboxJournal, Stores};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::hook_programs::{CANARY, Programs, answered, verified};
use crate::sessions::{Sessions, assert_completed, end_turn, engine, payloads, said, session};
use crate::support::Engine;

/// Harmless peer bodies, not secrets: redaction does not touch them, so only the boundary keeps them
/// out of what a hook gets.
const BEFORE: &str = "peer-body-before-the-step";
const DURING: &str = "peer-body-during-the-turn";
const INBOX: &str = "While your last turn ran";
const WITHHELD: &str = "[Orrery: 1 message from other agents here, withheld from hooks]";

const WORKFLOW: &str = r#"
id: peers
name: peers
version: "1"
inputSchema:
  fields:
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: fake, prompt: "do the work with {{ vars.token }}" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

/// Two participants of one scope: `tx` writes to `rx`, for whom the step's turns are run. The service
/// is the daemon's own, where the TypeScript has a fake: only one with tools may send.
struct Peers {
    service: Rc<JournalPeerService>,
    rx: PeerCaller,
    tx: PeerCaller,
    sent: Cell<usize>,
}

impl Peers {
    async fn new() -> Rc<Self> {
        let journal = InMemoryMailboxJournal::new(system_clock());
        let service = JournalPeerService::new(JournalPeerServiceOptions::new(Rc::new(journal)));
        Rc::new(Peers {
            rx: join(&service, "rx", PeerDeliveryMode::Checkpoint).await,
            tx: join(&service, "tx", PeerDeliveryMode::Tools).await,
            service: Rc::new(service),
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

    fn delivery(&self) -> StepPeerDelivery {
        let rx = self.rx.clone();
        StepPeerDelivery {
            service: self.service.clone(),
            caller: Rc::new(move || Some(rx.clone())),
            receives: true,
            inbox_turns: 1,
            max_batch_messages: PeerLimits::DEFAULTS.max_batch_messages,
            max_batch_bytes: PeerLimits::DEFAULTS.max_batch_bytes,
            now: None,
            settle_receipts: None,
        }
    }

    /// Each message's delivery state, in the order sent, and whether it is marked a possible repeat.
    async fn deliveries(&self) -> Vec<(&'static str, bool)> {
        let filter = PeerMessageFilter {
            participant_id: Some(self.rx.participant_id.clone()),
            ..PeerMessageFilter::default()
        };
        let messages = self.service.messages(&self.rx.scope_id, filter).await.unwrap().items;
        let deliveries = messages.iter().map(|message| {
            let delivery = &message.deliveries[&self.rx.participant_id];
            (delivery.state.as_str(), delivery.redelivery == Some(true))
        });
        deliveries.collect()
    }
}

async fn join(service: &JournalPeerService, name: &str, delivery_mode: PeerDeliveryMode) -> PeerCaller {
    const ROOT: &str = "run_ROOT";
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
    let joined = service.register(registration).await.unwrap();
    PeerCaller {
        scope_id: joined.scope_id,
        participant_id: joined.participant_id,
        generation: joined.generation,
    }
}

/// The agent executor, whose step is a participant of `peers`.
struct Participating {
    agent: Rc<dyn NodeExecutor>,
    peers: Rc<Peers>,
}

#[async_trait(?Send)]
impl NodeExecutor for Participating {
    fn node_type(&self) -> &str {
        "agent"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let seams = StepSeams {
            peers: Some(self.peers.delivery()),
            ..StepSeams::clone(&StepSeams::of(&*ctx))
        };
        let mut services = ctx.services().clone();
        services.insert(Rc::new(seams));
        self.agent.execute(Rc::new(Serving { ctx, services })).await
    }
}

/// The step's context, with these services in place of its own.
struct Serving {
    ctx: Rc<dyn StepContext>,
    services: Services,
}

#[async_trait(?Send)]
impl StepContext for Serving {
    fn run(&self) -> &Rc<RunContext> {
        self.ctx.run()
    }
    fn step(&self) -> StepRun {
        self.ctx.step()
    }
    fn step_id(&self) -> &str {
        self.ctx.step_id()
    }
    fn node_id(&self) -> &str {
        self.ctx.node_id()
    }
    fn node(&self) -> &Rc<NodeDef> {
        self.ctx.node()
    }
    fn definition(&self) -> &Arc<WorkflowDefinition> {
        self.ctx.definition()
    }
    fn workspace(&self) -> &Workspace {
        self.ctx.workspace()
    }
    fn signal(&self) -> &AbortSignal {
        self.ctx.signal()
    }
    fn logger(&self) -> &Rc<dyn Logger> {
        self.ctx.logger()
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        self.ctx.clock()
    }
    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        self.ctx.artifact_watch_poll_ms()
    }
    fn stores(&self) -> &Rc<Stores> {
        self.ctx.stores()
    }
    fn agents(&self) -> &Rc<AgentRegistry> {
        self.ctx.agents()
    }
    fn templates(&self) -> &Rc<TemplateRegistry> {
        self.ctx.templates()
    }
    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        self.ctx.workflows()
    }
    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        self.ctx.human_input()
    }
    fn services(&self) -> &Services {
        &self.services
    }
    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.ctx.emit(event).await
    }
    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        self.ctx.eval_context(extra).await
    }
    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        self.ctx.evaluate(expression, extra).await
    }
    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        self.ctx.render(body, extra).await
    }
    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        self.ctx.resolve_inputs(refs).await
    }
    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        self.ctx.record_artifact(spec, content, extra).await
    }
    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        self.ctx.record_binary_artifact(spec, media_type, bytes, extra).await
    }
    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        self.ctx.run_child(target, options).await
    }
    async fn open_session(&self, selector: &AgentSelector, options: StepSessionOptions) -> Result<StepSession> {
        self.ctx.open_session(selector, options).await
    }
}

struct Ran {
    engine: Engine,
    state: RunState,
    peers: Rc<Peers>,
    /// What each program of the hook was given.
    envelopes: Vec<Json>,
    /// Each prompt the agent got.
    prompts: Vec<String>,
}

/// Run the workflow with a message to the step sent before it, and one during its first turn.
/// `answer`: what the `prompt.pre` hook says of the n-th prompt, from 1. The hook asks for the
/// prompt's text (`payload: full`), so the test can see what it saw.
async fn run(answer: impl Fn(usize) -> HookCommandResult + 'static) -> Ran {
    let peers = Peers::new().await;
    peers.send(BEFORE).await;
    let prompts = Rc::<RefCell<Vec<String>>>::default();
    let sessions = Sessions::new({
        let (prompts, peers) = (prompts.clone(), peers.clone());
        move |options, n| {
            let mut session = session(options, n);
            let (prompts, peers) = (prompts.clone(), peers.clone());
            session.on_prompt = Some(Box::new(move |input, _| {
                prompts.borrow_mut().push(said(&input));
                let first = prompts.borrow().len() == 1;
                let peers = peers.clone();
                Box::pin(async move {
                    if first {
                        peers.send(DURING).await;
                    }
                    end_turn()
                })
            }));
            Ok(session)
        }
    });
    let programs = Programs::answering(answer);
    let executors = builtin_executors();
    let agent = executors.get("agent").unwrap();
    executors.register(Rc::new(Participating {
        agent,
        peers: peers.clone(),
    }));
    let agents = json!([{ "id": "fake", "command": "x" }]);
    let engine = engine(WORKFLOW, agents, &sessions, |options| {
        options.executors = Some(Rc::new(executors));
    });
    let gates = programs.admission(json!({ "id": "guard", "event": "prompt.pre", "payload": "full" }));
    engine.orchestrator.lifecycle_gates.set(Some(gates));
    let state = engine.start_and_run("peers", json!({ "token": CANARY })).await;
    Ran {
        engine,
        state,
        peers,
        envelopes: programs.envelopes(),
        prompts: prompts.take(),
    }
}

impl Ran {
    async fn payloads(&self, wanted: OrreryEventType) -> Vec<Json> {
        payloads(&self.engine, &self.state.run.id, wanted).await
    }

    /// The text of each prompt as the hook saw it, checked for what it must never hold.
    fn seen(&self) -> Vec<&str> {
        let seen = self.envelopes.iter().map(|envelope| {
            let prompt = &envelope["payload"]["prompt"];
            let text = prompt["text"].as_str().unwrap();
            // A count where the peer block goes, never a body.
            assert!(text.contains(WITHHELD), "{text}");
            let never = [
                BEFORE,
                DURING,
                "Messages from other agents (Orrery peer collaboration)",
                CANARY,
            ];
            for never in never {
                assert!(!text.contains(never), "{never} in {text}");
            }
            // The digest is of the text the hook got.
            assert_eq!(prompt["digest"], format!("sha256:{}", sha256_hex(text)));
            text
        });
        seen.collect()
    }
}

fn blocked() -> HookCommandResult {
    answered(HookDecisionValue::Block, None)
}

#[test]
fn asks_the_gate_before_a_peer_only_inbox_turn_on_the_composed_prompt_with_a_count_for_the_peer_block() {
    local(async {
        let ran = run(|_| HookCommandResult {
            context: Some("Mind the peers.".to_owned()),
            ..verified()
        })
        .await;
        assert_completed(&ran.state);
        let [main, inbox] = &ran.prompts[..] else {
            panic!("{} prompts", ran.prompts.len())
        };
        assert!(main.contains(&format!("| {BEFORE}")), "{main}");
        assert!(inbox.contains(&format!("| {DURING}")), "{inbox}");

        // One gate call per prompt sent: the main prompt and the inbox follow-up.
        let seen = ran.seen();
        let of_inbox = seen.iter().map(|text| text.contains(INBOX));
        assert_eq!(of_inbox.collect::<Vec<_>>(), [false, true]);
        assert!(seen[0].contains("do the work with [REDACTED]"), "{}", seen[0]);
        assert!(!stringify(&ran.envelopes).contains(CANARY));

        // Each turn's hash is of the exact text sent, hook context included; context goes last.
        let block = "<orrery-hook id=\"guard\">\nMind the peers.\n</orrery-hook>";
        let started = ran.payloads(OrreryEventType::AgentTurnStarted).await;
        let hashes = started.iter().map(|turn| turn["promptHash"].as_str().unwrap());
        assert_eq!(hashes.collect::<Vec<_>>(), [sha256_hex(main), sha256_hex(inbox)]);
        for turn in &started {
            assert_eq!(turn["hookContext"], json!([{ "gate": "guard", "bytes": block.len() }]));
        }
        for prompt in [main, inbox] {
            assert!(prompt.ends_with(&format!("\n\n{block}")), "{prompt}");
        }
        // No peer body and no protected value in the journal.
        let events = ran.engine.orchestrator.stores().events.read(&ran.state.run.id).await;
        let events = stringify(&to_value(&events.unwrap()));
        for never in [DURING, BEFORE, CANARY] {
            assert!(!events.contains(never), "{never} in {events}");
        }
        assert_eq!(ran.peers.deliveries().await, [("received", false), ("received", false)]);
    });
}

#[test]
fn a_blocked_inbox_turn_sends_nothing_gives_its_claim_back_untouched_and_fails_the_step() {
    local(async {
        let ran = run(|n| if n == 2 { blocked() } else { verified() }).await;
        assert_eq!(ran.state.run.status, RunStatus::Failed);
        assert!(ran.seen()[1].contains(INBOX));
        // Only the main prompt went out.
        assert_eq!(ran.prompts.len(), 1);
        assert!(!ran.prompts[0].contains(DURING));
        let failed = ran.payloads(OrreryEventType::StepFailed).await;
        assert_eq!(failed.len(), 1);
        let error = json!({
            "code": "HOOK_BLOCKED",
            "message": "prompt.pre gate guard blocked the prompt",
            "details": { "followUp": 0 },
        });
        assert_includes(&failed[0], json!({ "error": error, "willRetry": false }));
        // The block came before the turn: one turn started, one delivery recorded (the main prompt's).
        assert_eq!(ran.payloads(OrreryEventType::AgentTurnStarted).await.len(), 1);
        let delivered = ran.payloads(OrreryEventType::AgentPeerDelivered).await;
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0]["mode"], "prompt");
        // Released as never sent: pending again, not a possible repeat, so it is not lost.
        assert_eq!(ran.peers.deliveries().await, [("received", false), ("pending", false)]);
    });
}

#[test]
fn a_blocked_main_prompt_sends_nothing_and_gives_the_claimed_block_back_untouched() {
    local(async {
        let ran = run(|_| blocked()).await;
        assert_eq!(ran.state.run.status, RunStatus::Failed);
        assert_eq!(ran.prompts, Vec::<String>::new());
        for never in [OrreryEventType::AgentTurnStarted, OrreryEventType::AgentPeerDelivered] {
            assert_eq!(ran.payloads(never).await, Vec::<Json>::new());
        }
        assert_eq!(ran.seen().len(), 1);
        assert_eq!(ran.peers.deliveries().await, [("pending", false)]);
    });
}
