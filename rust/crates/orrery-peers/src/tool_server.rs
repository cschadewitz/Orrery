//! A step session's peer tools (#376; experimental flag `peer-collaboration`): what the engine gives
//! an agent step that joins a collaboration group, over `PeerService`.
//!
//! - [`PeerSessionTools`] is the `orrery-peers` local server for one session (served by the ACP
//!   relay to an agent that offers MCP over ACP; the Claude Agent SDK and Codex app-server routes
//!   adapt the same handlers). Its binding is read from the step at every call, so a call from a
//!   session whose participant moved to a newer generation is refused by the service as stale, and
//!   one after the participant closed as closed.
//! - [`peer_delivery_mode`] says how the open session can actually receive: `tools` when it was
//!   served the peer server (or its route carries Orrery's tools in process), `checkpoint`
//!   otherwise, and `none` when the node does not grant `receive`. Never from the agent's name or
//!   configuration.
//!
//! The orchestrator (through `PeerStepSeam`) registers the participant, then passes
//! `PeerSessionTools` among the session's local MCP servers and reports the mode it read back.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, Result};
use orrery_contracts::agents::{
    AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_core::peers::{PeerCaller, PeerLimits, PeerService};
use orrery_guards::peer_tools::{ORRERY_PEERS_SERVER, PeerToolBinding};
use orrery_mcp::{PeerToolsMcpServer, PeerToolsMcpServerOptions};
use orrery_model::{PeerAction, PeerDeliveryMode};

use crate::peer_tools_handlers::{
    PeerToolCallRecord, PeerToolHandlerOptions, PeerToolHandlersWithReceipts, ServicePeerTools, peer_tool_handlers,
};

/// The participant a step's session acts as, as the engine holds it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerStepSeat {
    pub binding: PeerToolBinding,
    /// The node's grant (`collaboration.can`).
    pub can: Vec<PeerAction>,
    /// It opted in to in-turn steering (`collaboration.steer`).
    pub steer: bool,
}

pub struct PeerSessionToolsOptions {
    pub service: Rc<dyn PeerService>,
    /// The participant now; `None` once the step let go of it. Read at every call.
    pub seat: Rc<dyn Fn() -> Option<PeerStepSeat>>,
    /// The grant the session opens with: which tools are listed.
    pub can: Vec<PeerAction>,
    pub limits: PeerLimits,
    /// Whether a steer request could be tried in the recipient's turn; `None`: never.
    pub steer_available: Option<Rc<dyn Fn(&PeerToolBinding) -> bool>>,
    /// Each call's outcome, for the step's record: ids and codes only.
    pub on_call: Option<Rc<dyn Fn(&PeerToolCallRecord)>>,
    /// The generation the session was enrolled at, once it opened (the orchestrator's seam sets it
    /// when it registered or advanced the participant for this open), or `None` before. Without
    /// this reader: the seat's generation when [`peer_session_tools`] is called, which must then
    /// come after the participant registered.
    pub enrolled: Option<Rc<dyn Fn() -> Option<i64>>>,
}

/// The handlers a session's routes adapt, bound to the step's participant.
pub fn peer_session_handlers(options: &PeerSessionToolsOptions) -> Rc<ServicePeerTools> {
    peer_tool_handlers(
        options.service.clone(),
        PeerToolHandlerOptions {
            limits: Some(options.limits),
            steer_available: options.steer_available.clone(),
            on_outcome: options.on_call.clone(),
        },
    )
}

/// The participant and generation a session acts as, once it is enrolled.
struct Enrolment {
    seat: Rc<dyn Fn() -> Option<PeerStepSeat>>,
    enrolled: Option<Rc<dyn Fn() -> Option<i64>>>,
    /// The seat's when the tools were made, for a session without `enrolled`.
    snapshot: Option<PeerCaller>,
    /// The last enrolment seen, so the turn-end settlement still names it once the step let go.
    last: RefCell<Option<PeerCaller>>,
}

fn caller_of(binding: &PeerToolBinding, generation: i64) -> PeerCaller {
    PeerCaller {
        scope_id: binding.scope_id.clone(),
        participant_id: binding.participant_id.clone(),
        generation,
    }
}

impl Enrolment {
    fn now(&self) -> Option<PeerCaller> {
        let Some(enrolled) = &self.enrolled else {
            return self.snapshot.clone();
        };
        let (generation, seat) = (enrolled(), (self.seat)());
        let caller = caller_of(&seat?.binding, generation?);
        *self.last.borrow_mut() = Some(caller.clone());
        Some(caller)
    }

    fn binding(&self) -> Option<PeerToolBinding> {
        let seat = (self.seat)();
        let mine = self.now();
        let (seat, mine) = (seat?, mine?);
        (seat.binding.participant_id == mine.participant_id).then_some(PeerToolBinding {
            generation: mine.generation,
            ..seat.binding
        })
    }
}

/// `orrery-peers` for one step session, and its turn-end receipt boundary.
pub struct PeerSessionTools {
    server: PeerToolsMcpServer,
    handlers: Rc<ServicePeerTools>,
    enrolment: Rc<Enrolment>,
}

/// `orrery-peers` for one step session. The session is bound to the participant generation it was
/// enrolled with (`enrolled`, set by the orchestrator's seam once the session opened and the
/// participant registered or advanced for it; without it, the seat when this is called): a call from
/// it after the participant moved to a newer generation still names the old one, and the service
/// refuses it as stale, never served as the replacement. Before enrolment, and for a seat that is
/// gone or is another participant's, there is no binding (`PEER_NOT_PARTICIPANT`).
pub fn peer_session_tools(options: PeerSessionToolsOptions) -> PeerSessionTools {
    let handlers = peer_session_handlers(&options);
    let snapshot = match options.enrolled {
        Some(_) => None,
        None => (options.seat)().map(|seat| caller_of(&seat.binding, seat.binding.generation)),
    };
    let enrolment = Rc::new(Enrolment {
        seat: options.seat,
        enrolled: options.enrolled,
        last: RefCell::new(snapshot.clone()),
        snapshot,
    });
    let bound = enrolment.clone();
    let server = PeerToolsMcpServer::new(PeerToolsMcpServerOptions {
        handlers: handlers.clone(),
        binding: Rc::new(move || bound.binding()),
        can: options.can,
        inbox_wait_max_ms: Some(options.limits.inbox_wait_max_ms),
    });
    PeerSessionTools {
        server,
        handlers,
        enrolment,
    }
}

impl PeerSessionTools {
    /// The handlers behind the server, for the session's other route to the same tools (the stdio
    /// shim, #1855): its receipts then settle at this session's turn end like the relay's.
    pub fn handlers(&self) -> Rc<dyn PeerToolHandlersWithReceipts> {
        self.handlers.clone()
    }

    /// The session's turn ended: its open `inbox_read` batches go back as possibly delivered
    /// (`PeerToolHandlersWithReceipts::settle_receipts`). The executor calls it after every turn.
    pub async fn settle_receipts(&self) {
        let mine = self.enrolment.now().or_else(|| self.enrolment.last.borrow().clone());
        if let Some(mine) = mine {
            self.handlers.settle_receipts(&mine).await;
        }
    }
}

#[async_trait(?Send)]
impl LocalMcpServer for PeerSessionTools {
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
}

/// Whether the open session was served the peer tools, as it reports itself: whatever its node may do
/// with them.
pub fn peer_tools_served(session: &dyn AgentSession) -> bool {
    let served = session.served_local_mcp_servers();
    served.iter().flatten().any(|name| name == ORRERY_PEERS_SERVER)
}

/// How `session` can receive peer messages. Every route says itself whether it serves the peer tools,
/// those that carry them in Orrery's own process included (the Claude Agent SDK's `orrery` server,
/// Codex app-server's dynamic tools).
pub fn peer_delivery_mode(session: &dyn AgentSession, can: &[PeerAction]) -> PeerDeliveryMode {
    if !can.contains(&PeerAction::Receive) {
        return PeerDeliveryMode::None;
    }
    match peer_tools_served(session) {
        true => PeerDeliveryMode::Tools,
        false => PeerDeliveryMode::Checkpoint,
    }
}
