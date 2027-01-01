//! The orchestrator's peer seam (#373; experimental flag `peer-collaboration`): what turns an agent
//! step whose node selects `collaboration` into a peer participant, and lets it go again.
//!
//! - **Identity.** A step visit is one participant: its address is derived from the scope and the
//!   visit's `delegation_id` (the first attempt's step run), so a retry, a resumed run or a replaced
//!   session is the same participant at the next generation, never a new one.
//! - **Open.** Before the session opens, the step's tool servers (`servers`, by default
//!   `peer_session_tools`) are offered with a seat read at every call. Once it opened, the delivery
//!   mode is read back from what the session actually serves (`delivery_mode`), the participant is
//!   registered (or, already registered by an earlier attempt or session, advanced to the next
//!   generation), and only then does the seat answer: no call reaches the service before.
//! - **Close.** On the step's completion, its final failure, a cancel or the run's end. A retry
//!   keeps it open: the next attempt advances it.
//!
//! Nothing here is authoritative: the service's journal is. The seat is the engine's binding of
//! the calling session to a participant and generation, which no agent can name.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Promise, Result, finish};
use orrery_contracts::agents::{
    AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpStdioFallback, LocalMcpTool,
    LocalMcpToolResult, PromptInput, PromptOptions, SessionLayer, TurnResult,
};
use orrery_core::peers::{
    PeerAdvance, PeerCaller, PeerRegistration, PeerService, ResolvedNodeCollaboration, peer_participant_id,
    peer_run_scope_id,
};
use orrery_guards::peer_tools::{ORRERY_PEERS_SERVER, PeerToolBinding};
use orrery_model::{
    PeerAction, PeerAttempt, PeerBinding, PeerBindingStep, PeerCloseReason, PeerCollaborationConfig, PeerDeliveryMode,
    PeerParticipant, PeerParticipantState, PeerScope, PeerScopeRun,
};

use crate::checkpoint::StepPeerDelivery;
use crate::peer_tools_handlers::PeerToolHandlersWithReceipts;
use crate::presence::HeldPresence;
use crate::refusals::{PeerSessionRefusalInput, peer_session_refusal};
use crate::tool_server::{
    PeerSessionTools, PeerSessionToolsOptions, PeerStepSeat, peer_delivery_mode, peer_session_tools, peer_tools_served,
};

/// The one server the peer tools are served under, on every route.
pub const PEER_TOOLS_SERVER_NAME: &str = ORRERY_PEERS_SERVER;

/// What a step's session is offered, for the tool servers.
pub struct PeerSessionServersInput {
    pub service: Rc<dyn PeerService>,
    /// The participant now; `None` before it registered and once the step let go of it.
    pub seat: Rc<dyn Fn() -> Option<PeerStepSeat>>,
    pub collaboration: ResolvedNodeCollaboration,
    /// The generation the session about to open holds once it opened: `None` until the seam
    /// registered or advanced the participant for this open. A server binds its calls to it, never
    /// to whatever generation the participant reaches later (`PeerSessionToolsOptions::enrolled`).
    pub enrolled: Rc<dyn Fn() -> Option<i64>>,
}

/// A local server a step's session is offered: the peer tools with their turn-end boundary, or any
/// other.
#[derive(Clone)]
pub enum PeerSessionServer {
    Tools(Rc<PeerSessionTools>),
    Other(Rc<dyn LocalMcpServer>),
}

impl PeerSessionServer {
    fn server(&self) -> Rc<dyn LocalMcpServer> {
        match self {
            PeerSessionServer::Tools(tools) => tools.clone(),
            PeerSessionServer::Other(server) => server.clone(),
        }
    }
}

/// The step session's peer tools by default: `peer_session_tools`, the one `orrery-peers` server
/// every route adapts (the relay serves it, the Claude Agent SDK and Codex app-server carry its
/// handlers in process, and the stdio shim reaches the same handlers through
/// `PeerStepSeam::handlers_of`).
pub fn default_peer_session_servers(input: PeerSessionServersInput) -> Vec<PeerSessionServer> {
    vec![PeerSessionServer::Tools(Rc::new(peer_session_tools(
        PeerSessionToolsOptions {
            service: input.service,
            seat: input.seat,
            enrolled: Some(input.enrolled),
            can: input.collaboration.can,
            limits: input.collaboration.limits,
            // A steer request is always taken: the service delivers it in-turn where the recipient
            // opted in and its route can steer, at the checkpoint otherwise (#1854).
            steer_available: Some(Rc::new(|_| true)),
            on_call: None,
        },
    )))]
}

/// One shim launch, for one session about to open (#1855).
pub trait PeerShimLaunch: LocalMcpStdioFallback {
    /// The session opened and the participant took `generation`: the token now speaks for that
    /// generation only. False when the token is gone (revoked or expired meanwhile).
    fn bind(&self, generation: i64) -> bool;
}

/// Launches the stdio shim for the seat of a session about to open, or none.
#[async_trait(?Send)]
pub trait PeerShim {
    async fn launch(&self, seat: PeerStepSeat) -> Result<Option<Rc<dyn PeerShimLaunch>>>;
}

#[derive(Clone)]
pub struct PeerStepSeamOptions {
    pub service: Rc<dyn PeerService>,
    /// The workspace's `collaboration` configuration, for a run admitted without a configuration
    /// generation. A run pinned to one always uses its generation's.
    pub collaboration: Option<Rc<dyn Fn() -> Option<PeerCollaborationConfig>>>,
    /// The step session's tool servers. Default: [`default_peer_session_servers`].
    pub servers: Option<Rc<dyn Fn(PeerSessionServersInput) -> Vec<PeerSessionServer>>>,
    /// How the open session can receive. Default: [`peer_delivery_mode`]: `tools` when it reports
    /// serving `orrery-peers`, `checkpoint` otherwise, `none` without `receive`.
    pub delivery_mode: Option<Rc<dyn Fn(&dyn AgentSession, &[PeerAction]) -> PeerDeliveryMode>>,
    /// Refuse a session that cannot do what the node asks. Default: [`peer_session_refusal`] (a node
    /// that may `send` or `discover` needs the peer tools, whether or not it may `receive`).
    pub refusal: Option<Rc<dyn Fn(&PeerSessionRefusalInput<'_>) -> Option<OrreryError>>>,
    pub now: Option<Rc<dyn Fn() -> i64>>,
    /// The stdio shim for an agent that cannot take the peer tools over ACP (#1855): `orrery mcp
    /// --toolset peers` with a provisional session token for the participant. The seat's generation
    /// is 0: it is not known until the session opens, when `bind` names the one registration
    /// reserved. `None`: such an agent gets no tools (checkpoint delivery only).
    pub shim: Option<Rc<dyn PeerShim>>,
    /// The participant's presence may read differently now (#2254): a turn the step sent began or
    /// ended, or the step took or let go of its session. `create_peer_runtime` passes the service's
    /// `presence_changed`, which coalesces them per scope; `None`: nobody is told.
    pub presence_changed: Option<Rc<dyn Fn(&str)>>,
}

impl PeerStepSeamOptions {
    pub fn new(service: Rc<dyn PeerService>) -> Self {
        PeerStepSeamOptions {
            service,
            collaboration: None,
            servers: None,
            delivery_mode: None,
            refusal: None,
            now: None,
            shim: None,
            presence_changed: None,
        }
    }
}

/// One step visit's place in a scope, as the orchestrator knows it before the session opens.
#[derive(Clone, Debug)]
pub struct PeerStepInput {
    pub root_run_id: String,
    /// The root run's starter, whose `peers.use` the participant runs under.
    pub owner_principal_id: String,
    pub run_id: String,
    pub step_run_id: String,
    /// The visit's first attempt's step run (`first_attempt_of`).
    pub delegation_id: String,
    pub node_id: String,
    pub label: String,
    pub role: Option<String>,
    pub branch_key: Option<String>,
    pub collaboration: ResolvedNodeCollaboration,
}

/// The step session a shim call names.
#[derive(Clone, Copy, Debug)]
pub struct PeerSeatKey<'a> {
    pub participant_id: &'a str,
    pub generation: i64,
    pub step_run_id: &'a str,
}

/// The participants whose step holds an open session in this process, by participant id.
type OpenParticipants = Rc<RefCell<HashMap<String, Rc<PeerStepParticipant>>>>;

pub struct PeerStepSeam {
    pub options: Rc<PeerStepSeamOptions>,
    open: OpenParticipants,
}

impl PeerStepSeam {
    pub fn new(options: PeerStepSeamOptions) -> Self {
        PeerStepSeam {
            options: Rc::new(options),
            open: OpenParticipants::default(),
        }
    }

    pub fn service(&self) -> &Rc<dyn PeerService> {
        &self.options.service
    }

    /// The participant of one step visit. Nothing is written until its session opens.
    pub fn for_step(&self, input: PeerStepInput) -> Rc<PeerStepParticipant> {
        PeerStepParticipant::new(self.options.clone(), input, self.open.clone())
    }

    fn held(&self, participant_id: &str) -> Option<Rc<PeerStepParticipant>> {
        self.open.borrow().get(participant_id).cloned()
    }

    fn held_by(&self, seat: PeerSeatKey<'_>) -> Option<Rc<PeerStepParticipant>> {
        let held = self.held(seat.participant_id)?;
        let now = held.seat()?.binding;
        (now.generation == seat.generation && now.step_run_id == seat.step_run_id).then_some(held)
    }

    /// The live turn a shim call of `seat` belongs to (#1855): the id of the turn the step's session
    /// is running now, as the session itself reports it, while that step holds the session in this
    /// process at that generation. `None` between turns, once the step let go of its session or
    /// participant, and for any other generation or step: the call is then refused as outside a
    /// turn. Each turn has its own id, so a call still running when its turn ends is never answered
    /// to the next one (the toolset checks the turn again before it answers).
    pub fn turn_of(&self, seat: PeerSeatKey<'_>) -> Option<String> {
        self.held_by(seat)?.live_turn()
    }

    /// What this process's step holds for `participant` (#2254): `Busy` while a turn the step sent on
    /// its session runs, `Idle` while the step holds the session between turns, `None` when no step
    /// here holds a session for the participant at its current generation (before the session opens,
    /// between attempts, once the step let go, or another process drives it). Read from the step's
    /// own calls (`PeerStepParticipant::tracked`), never from the agent's say-so.
    pub fn held_presence(&self, participant: &PeerParticipant) -> Option<HeldPresence> {
        let held = self.held(&participant.participant_id)?;
        (held.seat()?.binding.generation == participant.generation).then(|| held.held_presence())?
    }

    /// The handlers behind the step session's `orrery-peers` server, for a shim call of `seat`
    /// (#1855): the same handlers the relay and the in-process routes use, so the shim's
    /// `inbox_read` receipts settle at that session's turn end too, under the node's own limits.
    /// `None` unless the step holds its session in this process at that generation and step.
    pub fn handlers_of(&self, seat: PeerSeatKey<'_>) -> Option<Rc<dyn PeerToolHandlersWithReceipts>> {
        Some(self.held_by(seat)?.tools()?.handlers())
    }
}

/// The shim bound to the session the step holds now.
struct Bound {
    session: Rc<dyn AgentSession>,
    launch: Rc<dyn PeerShimLaunch>,
}

/// What the last `servers()` offered the session about to open, enrolled by `opened`.
struct Offered {
    enrolled: Rc<Cell<Option<i64>>>,
    tools: Option<Rc<PeerSessionTools>>,
}

pub struct PeerStepParticipant {
    pub scope_id: String,
    pub participant_id: String,
    pub input: PeerStepInput,
    options: Rc<PeerStepSeamOptions>,
    registry: OpenParticipants,
    me: Weak<PeerStepParticipant>,
    participant: RefCell<Option<PeerParticipant>>,
    closed: Cell<bool>,
    /// The session the participant answers for, while the step holds it.
    session: RefCell<Option<Rc<dyn AgentSession>>>,
    /// The shim launched for the session about to open, if the agent asked for one.
    launch: RefCell<Option<Rc<dyn PeerShimLaunch>>>,
    /// The shim bound to the session the step holds now (#1855): its token is revoked when the step
    /// puts that session back or lets go, so it never outlives the session it was issued for, even
    /// while the participant stays registered (a retry, or a run paused at a gate).
    bound: RefCell<Option<Bound>>,
    offered: RefCell<Option<Offered>>,
    /// The open session's `orrery-peers` server, once it opened with one.
    served: RefCell<Option<Rc<PeerSessionTools>>>,
    /// The sessions with turns the step sent that have not ended yet (`tracked`), once for each turn.
    turns: RefCell<Vec<Rc<dyn AgentSession>>>,
}

fn let_go_of_participant() -> OrreryError {
    OrreryError::new(ErrorCode::PeerClosed, "the step let go of its participant")
}

impl PeerStepParticipant {
    fn new(options: Rc<PeerStepSeamOptions>, input: PeerStepInput, registry: OpenParticipants) -> Rc<Self> {
        let scope_id = peer_run_scope_id(&input.root_run_id);
        Rc::new_cyclic(|me| PeerStepParticipant {
            participant_id: peer_participant_id(&scope_id, &input.delegation_id),
            scope_id,
            input,
            options,
            registry,
            me: me.clone(),
            participant: RefCell::default(),
            closed: Cell::default(),
            session: RefCell::default(),
            launch: RefCell::default(),
            bound: RefCell::default(),
            offered: RefCell::default(),
            served: RefCell::default(),
            turns: RefCell::default(),
        })
    }

    fn this(&self) -> Rc<Self> {
        self.me
            .upgrade()
            .unwrap_or_else(|| unreachable!("a borrowed participant is alive"))
    }

    fn seat_at(&self, generation: i64) -> PeerStepSeat {
        PeerStepSeat {
            binding: PeerToolBinding {
                scope_id: self.scope_id.clone(),
                participant_id: self.participant_id.clone(),
                generation,
                run_id: self.input.run_id.clone(),
                step_run_id: self.input.step_run_id.clone(),
                delegation_id: self.input.delegation_id.clone(),
            },
            can: self.input.collaboration.can.clone(),
            steer: self.input.collaboration.steer,
        }
    }

    fn generation(&self) -> Option<i64> {
        let generation = self.participant.borrow().as_ref()?.generation;
        (!self.closed.get()).then_some(generation)
    }

    /// The seat now: `None` before the session opened and once the step let go.
    pub fn seat(&self) -> Option<PeerStepSeat> {
        Some(self.seat_at(self.generation()?))
    }

    pub fn caller(&self) -> Option<PeerCaller> {
        Some(PeerCaller {
            scope_id: self.scope_id.clone(),
            participant_id: self.participant_id.clone(),
            generation: self.generation()?,
        })
    }

    /// The servers to offer the session about to open. They answer only once `opened` enrolled them
    /// at the generation the open registered: before that, every call is `PEER_NOT_PARTICIPANT`.
    pub fn servers(&self) -> Vec<Rc<dyn LocalMcpServer>> {
        let enrolled = Rc::new(Cell::new(None));
        let (me, holds) = (self.me.clone(), enrolled.clone());
        let input = PeerSessionServersInput {
            service: self.options.service.clone(),
            seat: Rc::new(move || me.upgrade()?.seat()),
            collaboration: self.input.collaboration.clone(),
            enrolled: Rc::new(move || holds.get()),
        };
        let servers = match &self.options.servers {
            Some(servers) => servers(input),
            None => default_peer_session_servers(input),
        };
        let tools = servers.iter().find_map(|server| match server {
            PeerSessionServer::Tools(tools) => Some(tools.clone()),
            PeerSessionServer::Other(_) => None,
        });
        *self.offered.borrow_mut() = Some(Offered { enrolled, tools });
        let shimmed = |server: Rc<dyn LocalMcpServer>| match &self.options.shim {
            Some(shim) if server.name() == PEER_TOOLS_SERVER_NAME => Rc::new(ShimmedServer {
                server,
                shim: shim.clone(),
                participant: self.me.clone(),
            }),
            _ => server,
        };
        servers.iter().map(|server| shimmed(server.server())).collect()
    }

    /// The shim for the session about to open, in place of one launched before.
    async fn launch_shim(self: Rc<Self>, shim: Rc<dyn PeerShim>) -> Result<Option<Rc<dyn LocalMcpStdioFallback>>> {
        let seat = self.launch_seat().await?;
        if let Some(earlier) = self.launch.borrow().clone() {
            earlier.release();
        }
        let launch = shim.launch(seat).await?;
        self.launch.borrow_mut().clone_from(&launch);
        Ok(launch.map(|launch| launch as Rc<dyn LocalMcpStdioFallback>))
    }

    /// The seat a shim is launched for, before the session opens. Its generation is 0: the one the
    /// session will hold is reserved by `opened`, which binds the launch's token to it.
    async fn launch_seat(&self) -> Result<PeerStepSeat> {
        if self.closed.get() {
            return Err(let_go_of_participant());
        }
        let snapshots = self.options.service.participants(&self.scope_id).await?;
        let mine = snapshots
            .iter()
            .find(|s| s.participant.participant_id == self.participant_id);
        if mine.is_some_and(|mine| mine.participant.state == PeerParticipantState::Closed) {
            return Err(OrreryError::new(ErrorCode::PeerClosed, "the participant is closed"));
        }
        Ok(self.seat_at(0))
    }

    /// The session opened: refuse it if it cannot do what the node asks, then register the
    /// participant, or advance the one an earlier attempt or session registered.
    pub async fn opened(&self, session: Rc<dyn AgentSession>, agent_id: &str) -> Result<PeerParticipant> {
        let (this, agent_id) = (self.this(), agent_id.to_owned());
        finish(async move { this.do_open(session, &agent_id).await }).await
    }

    async fn do_open(&self, session: Rc<dyn AgentSession>, agent_id: &str) -> Result<PeerParticipant> {
        // The shim launched for this open (if any) is bound to the generation reserved here, or
        // revoked if the open does not go through.
        let launch = self.launch.take();
        let offered = self.offered.take();
        let participant = match self.register(&session, agent_id).await {
            Ok(participant) => participant,
            Err(error) => {
                if let Some(launch) = launch {
                    launch.release();
                }
                return Err(error);
            }
        };
        if let Some(launch) = launch {
            // One shim per held session: one an earlier open of this step bound is let go now (its
            // generation is behind already, so the service's advance revoked it too).
            self.release_bound();
            if launch.bind(participant.generation) {
                let session = session.clone();
                *self.bound.borrow_mut() = Some(Bound { session, launch });
            }
        }
        // The servers offered to this open now answer, as this generation only.
        if let Some(offered) = offered {
            offered.enrolled.set(Some(participant.generation));
            *self.served.borrow_mut() = offered.tools;
        }
        *self.session.borrow_mut() = Some(session);
        let mut registry = self.registry.borrow_mut();
        registry.insert(self.participant_id.clone(), self.this());
        drop(registry);
        self.presence_changed();
        Ok(participant)
    }

    /// The id of the turn the step's session is running now, or `None` (see `PeerStepSeam::turn_of`).
    pub fn live_turn(&self) -> Option<String> {
        self.generation()?;
        let session = self.session.borrow().clone()?;
        session.active_turn_id()
    }

    /// The step's view of `session` (#2254): the same session, whose `prompt` counts the turns the
    /// step sends while they run, so presence reads `Busy` from a turn the daemon itself started and
    /// has not seen end, on every route. Everything else is the session's own.
    pub fn tracked(&self, session: Rc<dyn AgentSession>) -> Rc<dyn AgentSession> {
        let step = self.this();
        Rc::new(TrackedSession { session, step })
    }

    /// Tell whoever follows presence that this participant's may have changed (#2254).
    fn presence_changed(&self) {
        if let Some(changed) = &self.options.presence_changed {
            changed(&self.scope_id);
        }
    }

    /// What the step holds while it holds its session (`PeerStepSeam::held_presence`).
    pub fn held_presence(&self) -> Option<HeldPresence> {
        self.generation()?;
        let session = self.session.borrow().clone()?;
        let busy = self.turns.borrow().iter().any(|turn| Rc::ptr_eq(turn, &session));
        Some(if busy { HeldPresence::Busy } else { HeldPresence::Idle })
    }

    /// The step put its session back (to a pool, or closed it): no turn of it is this step's any more.
    pub fn session_released(&self, session: &Rc<dyn AgentSession>) {
        let mine = |held: Option<&Rc<dyn AgentSession>>| held.is_some_and(|held| Rc::ptr_eq(held, session));
        let held = mine(self.session.borrow().as_ref());
        if held {
            self.session.take();
            self.presence_changed();
        }
        // The shim's token ends with the session it was issued for, whatever the participant does next.
        let bound = mine(self.bound.borrow().as_ref().map(|bound| &bound.session));
        if bound {
            self.release_bound();
        }
    }

    /// The open session's `orrery-peers` server, while the step holds it.
    pub fn tools(&self) -> Option<Rc<PeerSessionTools>> {
        let holds = self.session.borrow().is_some() && !self.closed.get();
        holds.then(|| self.served.borrow().clone())?
    }

    async fn register(&self, session: &Rc<dyn AgentSession>, agent_id: &str) -> Result<PeerParticipant> {
        if self.closed.get() {
            return Err(let_go_of_participant());
        }
        let (input, options) = (&self.input, &self.options);
        let collaboration = &input.collaboration;
        let mode = match &options.delivery_mode {
            Some(mode) => mode(&**session, &collaboration.can),
            None => peer_delivery_mode(&**session, &collaboration.can),
        };
        let asked = PeerSessionRefusalInput {
            node_id: &input.node_id,
            agent_id,
            can: &collaboration.can,
            // Not the mode alone: a node that may not `receive` has mode `none` with the tools served.
            tools: peer_tools_served(&**session),
        };
        let refusal = match &options.refusal {
            Some(refusal) => refusal(&asked),
            None => peer_session_refusal(&asked),
        };
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        let attempt = PeerAttempt {
            session_id: Some(session.id().to_owned()),
            agent_id: Some(agent_id.to_owned()),
            ..PeerAttempt::new(input.step_run_id.clone())
        };
        let step = PeerBindingStep::new(input.run_id.clone(), input.delegation_id.clone(), input.node_id.clone());
        let said = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        let registration = PeerRegistration {
            scope: PeerScope::Run(PeerScopeRun {
                scope_id: self.scope_id.clone(),
                root_run_id: input.root_run_id.clone(),
            }),
            binding: PeerBinding::Step(PeerBindingStep {
                branch_key: said(&input.branch_key),
                ..step
            }),
            groups: collaboration.groups.clone(),
            role: said(&input.role),
            label: input.label.clone(),
            owner_principal_id: input.owner_principal_id.clone(),
            attempt: attempt.clone(),
            can: collaboration.can.clone(),
            delivery_mode: mode,
            steer: collaboration.steer,
            inbox_turns: collaboration.inbox_turns,
            bridged: None,
            limits: Some(collaboration.limits),
            max_participants: Some(collaboration.max_participants.clone()),
        };
        let registered = options.service.register(registration).await?;
        // A participant this visit registered before (an earlier attempt, a replaced session or a
        // resumed run) is the same one at the next generation: the old session's calls are now stale.
        let fresh = registered.generation == 1
            && registered.attempt.step_run_id == attempt.step_run_id
            && registered.attempt.session_id == attempt.session_id;
        let participant = if fresh {
            registered
        } else {
            let advance = PeerAdvance {
                scope_id: self.scope_id.clone(),
                participant_id: self.participant_id.clone(),
                attempt,
                delivery_mode: mode,
            };
            options.service.advance_generation(advance).await?
        };
        *self.participant.borrow_mut() = Some(participant.clone());
        Ok(participant)
    }

    /// Checkpoint delivery's view of this participant (`StepContext.peers`).
    pub fn delivery(&self) -> StepPeerDelivery {
        let limits = &self.input.collaboration.limits;
        let (caller, settles) = (self.this(), self.this());
        StepPeerDelivery {
            service: self.options.service.clone(),
            caller: Rc::new(move || caller.caller()),
            receives: self.input.collaboration.can.contains(&PeerAction::Receive),
            inbox_turns: self.input.collaboration.inbox_turns,
            max_batch_messages: limits.max_batch_messages,
            max_batch_bytes: limits.max_batch_bytes,
            // What the session's peer tools (relay, in process or shim) handed out in a turn and the
            // agent never acknowledged goes back as possibly delivered at that turn's end (#376).
            settle_receipts: Some(Rc::new(move || {
                let served = settles.served.borrow().clone();
                match served {
                    Some(tools) => Promise::spawn(async move { tools.settle_receipts().await }),
                    None => Promise::resolved(()),
                }
            })),
            now: self.options.now.clone(),
        }
    }

    /// Let the participant go for good. Its pending deliveries become `undeliverable`. Idempotent.
    pub async fn close(&self, reason: PeerCloseReason) -> Result<()> {
        if self.closed.replace(true) {
            return Ok(());
        }
        self.let_go();
        let this = self.this();
        finish(async move {
            let service = &this.options.service;
            if this.participant.borrow().is_none() {
                // Never opened in this process: close what an earlier one may have registered.
                let all = service.participants(&this.scope_id).await.unwrap_or_default();
                if !all.iter().any(|s| s.participant.participant_id == this.participant_id) {
                    return Ok(());
                }
            }
            service.close(&this.scope_id, &this.participant_id, reason).await
        })
        .await
    }

    /// Stop answering for the step without closing (a retry follows; the next attempt advances it).
    pub fn detach(&self) {
        self.participant.take();
        self.let_go();
    }

    fn let_go(&self) {
        if self.session.borrow().is_some() {
            self.presence_changed();
        }
        self.session.take();
        if let Some(launch) = self.launch.take() {
            launch.release();
        }
        self.release_bound();
        let mut registry = self.registry.borrow_mut();
        let mine = registry
            .get(&self.participant_id)
            .is_some_and(|held| std::ptr::eq(&**held, self));
        let held = if mine {
            registry.remove(&self.participant_id)
        } else {
            None
        };
        drop(registry);
        drop(held);
    }

    fn release_bound(&self) {
        if let Some(bound) = self.bound.take() {
            bound.launch.release();
        }
    }
}

/// `orrery-peers` with the stdio shim an agent without MCP over ACP is given instead (#1855).
struct ShimmedServer {
    server: Rc<dyn LocalMcpServer>,
    shim: Rc<dyn PeerShim>,
    participant: Weak<PeerStepParticipant>,
}

#[async_trait(?Send)]
impl LocalMcpServer for ShimmedServer {
    fn name(&self) -> &str {
        self.server.name()
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        self.server.server_info()
    }
    fn instructions(&self) -> Option<&str> {
        self.server.instructions()
    }
    fn tools(&self) -> &[LocalMcpTool] {
        self.server.tools()
    }
    fn timeout_ms(&self) -> Option<u64> {
        self.server.timeout_ms()
    }
    async fn call(
        &self,
        tool: &str,
        args: Json,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        self.server.call(tool, args, signal, context).await
    }
    fn has_stdio_fallback(&self) -> bool {
        true
    }
    async fn stdio_fallback(&self) -> Result<Option<Rc<dyn LocalMcpStdioFallback>>> {
        let participant = self.participant.upgrade().ok_or_else(let_go_of_participant)?;
        // To its end: a launch made for nobody must still be held here, to be released.
        finish(participant.launch_shim(self.shim.clone())).await
    }
}

/// `PeerStepParticipant::tracked`.
struct TrackedSession {
    session: Rc<dyn AgentSession>,
    step: Rc<PeerStepParticipant>,
}

/// One turn the step sent, until it ends.
struct Turn<'a>(&'a TrackedSession);

impl<'a> Turn<'a> {
    fn begin(tracked: &'a TrackedSession) -> Self {
        tracked.step.turns.borrow_mut().push(tracked.session.clone());
        tracked.step.presence_changed();
        Turn(tracked)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let TrackedSession { session, step } = self.0;
        let mut turns = step.turns.borrow_mut();
        let ended = turns.iter().position(|turn| Rc::ptr_eq(turn, session));
        let ended = ended.map(|at| turns.swap_remove(at));
        drop(turns);
        drop(ended);
        step.presence_changed();
    }
}

#[async_trait(?Send)]
impl SessionLayer for TrackedSession {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }
    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let _turn = Turn::begin(self);
        self.session.prompt(input, options).await
    }
}
