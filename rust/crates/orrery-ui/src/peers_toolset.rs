//! The `peers` session toolset (#1855; experimental flag `peer-collaboration`): the five peer tools
//! for `orrery mcp --toolset peers`, the stdio server an ACP agent without MCP over ACP is given.
//!
//! The token names the participant and its generation; nothing in a call's arguments does. Each
//! call runs the same `PeerToolHandlers` as every other route (orrery-peers', over the one
//! `PeerService`), so the participant's grant, generation and the run owner's live `peers.use`
//! are checked at the call exactly as on the relay. The token adds no authority of its own.
//!
//! A call is tied to what it started with: the token's participant and generation, and the turn
//! live when it arrived. The handlers get the token fence's signal (a revoked token aborts a wait),
//! and an answer is withheld when the step's turn changed while the call ran. Every durable write
//! the call causes is held to the same two things at the write itself: the handlers run inside a
//! peer write fence (`with_peer_write_fence`) that the peer service checks under the journal's lock, so
//! a write already under way appends nothing once the token is revoked (by id, subject or generation)
//! or expires, or the captured turn is no longer the live one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::session_tokens::{
    SessionSubject, SessionTokenClaims, SessionTokenRequest, SessionTokenRevocation, SessionTokenStore, SessionToolset,
    SubjectRevocation,
};
use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Result};
use orrery_contracts::agents::local_mcp::LocalMcpStdioFallback;
use orrery_guards::peer_tools::{
    PeerToolBinding, PeerToolCallContext, PeerToolHandlers, PeerToolRefusal, PeerToolRefusalCode, peer_refusal,
    peer_tool_definitions,
};
use orrery_mcp::call_peer_tool;
use orrery_model::generated::peers_tools::PEER_TOOL_ARGS;
use orrery_model::{PeerAction, PeerErrorCode, PeerToolName};
use orrery_peers::{
    PeerLifecycleEvent, PeerLifecycleKind, PeerShim, PeerShimLaunch, PeerStepSeat, with_peer_write_fence,
};
use orrery_protocol::generated::session_tools::{
    SESSION_DAEMON_URL_ENV, SESSION_TOKEN_ENV, SessionToolCallParams, SessionToolCallResult, SessionToolDefinition,
};
use orrery_protocol::session_tools::SessionToolsetName;
use tokio::task::AbortHandle;

/// The subject kind of a peer participant's token.
pub const PEER_PARTICIPANT_SUBJECT: &str = "peer-participant";

/// Which grant lists a tool, as the relay's `orrery-peers` server lists them.
fn grant_for(tool: PeerToolName) -> PeerAction {
    match tool {
        PeerToolName::PeersList => PeerAction::Discover,
        PeerToolName::PeerSend => PeerAction::Send,
        PeerToolName::InboxRead | PeerToolName::InboxWait | PeerToolName::InboxAck => PeerAction::Receive,
    }
}

/// A participant at one generation, as a token's subject.
pub fn peer_participant_subject(binding: &PeerToolBinding, can: &[PeerAction]) -> SessionSubject {
    let mut can: Vec<_> = can.iter().map(|action| action.as_str()).collect();
    can.sort_unstable();
    let attributes = [
        ("scopeId", binding.scope_id.clone()),
        ("runId", binding.run_id.clone()),
        ("stepRunId", binding.step_run_id.clone()),
        ("delegationId", binding.delegation_id.clone()),
        ("can", can.join(",")),
    ];
    SessionSubject {
        kind: PEER_PARTICIPANT_SUBJECT.to_owned(),
        id: binding.participant_id.clone(),
        generation: binding.generation,
        attributes: Some(attributes.map(|(name, value)| (name.to_owned(), value)).into()),
    }
}

/// The binding a peer token speaks for, read back from its claims.
pub fn peer_binding_of(claims: &SessionTokenClaims) -> Option<PeerToolBinding> {
    let subject = &claims.subject;
    if subject.kind != PEER_PARTICIPANT_SUBJECT {
        return None;
    }
    let attribute = |name: &str| (subject.attributes.as_ref()?.get(name)).filter(|value| !value.is_empty());
    Some(PeerToolBinding {
        scope_id: attribute("scopeId")?.clone(),
        run_id: attribute("runId")?.clone(),
        step_run_id: attribute("stepRunId")?.clone(),
        delegation_id: attribute("delegationId")?.clone(),
        participant_id: subject.id.clone(),
        generation: subject.generation,
    })
}

/// Whether the token's grant lists `tool`.
fn grants(claims: &SessionTokenClaims, tool: PeerToolName) -> bool {
    let can = (claims.subject.attributes.as_ref()).and_then(|attributes| attributes.get("can"));
    can.is_some_and(|can| can.split(',').any(|action| action == grant_for(tool).as_str()))
}

/// Revoke a participant's tokens as the peer service reports its lifecycle: a new generation
/// revokes the older ones, a close revokes all.
pub fn peer_token_lifecycle(tokens: Rc<SessionTokenStore>) -> Rc<dyn Fn(&PeerLifecycleEvent)> {
    Rc::new(move |event| {
        let (below, reason) = match event.kind {
            PeerLifecycleKind::Generation => (Some(event.generation), SessionTokenRevocation::GenerationAdvanced),
            PeerLifecycleKind::Closed => (None, SessionTokenRevocation::SubjectEnded),
        };
        tokens.revoke_subject(SubjectRevocation {
            kind: PEER_PARTICIPANT_SUBJECT,
            id: &event.participant_id,
            below,
            reason,
        });
    })
}

pub struct PeersToolsetOptions {
    /// Per call, the handlers behind the step session's own `orrery-peers` server
    /// (`PeerStepSeam::handlers_of`), so a shim call is held to the node's limits and its receipts
    /// settle at that session's turn end. `None` for a binding whose step holds no session here: the
    /// call is refused as outside a turn.
    pub handlers: Rc<dyn Fn(&PeerToolBinding) -> Option<Rc<dyn PeerToolHandlers>>>,
    /// The participant's live turn, for the handlers' "only during a live turn" rule. `None` when
    /// its step has no turn running: every call is then refused as outside a turn.
    pub turn_id: Rc<dyn Fn(&PeerToolBinding) -> Option<String>>,
}

struct PeersToolset(PeersToolsetOptions);

pub fn peers_toolset(options: PeersToolsetOptions) -> Rc<dyn SessionToolset> {
    Rc::new(PeersToolset(options))
}

fn refused(refusal: PeerToolRefusal) -> SessionToolCallResult {
    SessionToolCallResult {
        text: refusal.text,
        is_error: true,
    }
}

fn refuse(code: PeerToolRefusalCode) -> Result<SessionToolCallResult> {
    Ok(refused(peer_refusal(code, None)))
}

#[async_trait(?Send)]
impl SessionToolset for PeersToolset {
    async fn list(&self, claims: &SessionTokenClaims, _signal: &AbortSignal) -> Result<Vec<SessionToolDefinition>> {
        if peer_binding_of(claims).is_none() {
            return Ok(Vec::new());
        }
        Ok((peer_tool_definitions().into_iter())
            .filter(|tool| PeerToolName::parse(&tool.name).is_some_and(|name| grants(claims, name)))
            .map(|tool| SessionToolDefinition {
                name: tool.name,
                description: tool.description,
                input_schema: tool.input_schema.into_iter().collect(),
            })
            .collect())
    }

    async fn call(
        &self,
        claims: &SessionTokenClaims,
        params: SessionToolCallParams,
        signal: &AbortSignal,
        live: Rc<dyn Fn() -> bool>,
    ) -> Result<SessionToolCallResult> {
        let Some(binding) = peer_binding_of(claims) else {
            return refuse(PeerToolRefusalCode::NotParticipant);
        };
        let Some(tool) = PeerToolName::parse(&params.tool).filter(|tool| grants(claims, *tool)) else {
            return refuse(PeerToolRefusalCode::Peer(PeerErrorCode::PeerForbidden));
        };
        let args = Json::Object(params.arguments.into_iter().collect());
        let schema = PEER_TOOL_ARGS.get(tool.as_str());
        if !schema.is_some_and(|schema| schema.safe_parse(&args).is_ok()) {
            return refuse(PeerToolRefusalCode::BadInput);
        }
        let turn_id = (self.0.turn_id)(&binding);
        if signal.aborted() {
            return refuse(PeerToolRefusalCode::Peer(PeerErrorCode::PeerTokenInvalid));
        }
        let Some(handlers) = (self.0.handlers)(&binding) else {
            return refuse(PeerToolRefusalCode::NoTurn);
        };
        let context = PeerToolCallContext {
            binding: Some(binding.clone()),
            tool_call_id: format!("shim:{}:{}", claims.token_id, params.call_id),
            turn_id: turn_id.clone(),
            signal: signal.clone(),
            committing: None,
        };
        // Checked under the journal's lock before each event the call writes: the captured token,
        // still live for the same claims, and the captured turn, still the live one.
        let fence = {
            let (signal, turn_of) = (signal.clone(), self.0.turn_id.clone());
            let (binding, turn_id) = (binding.clone(), turn_id.clone());
            move || {
                if signal.aborted() || !live() {
                    return Err(OrreryError::new(
                        ErrorCode::PeerTokenInvalid,
                        "the session token is no longer live for this call",
                    ));
                }
                if turn_of(&binding) != turn_id {
                    return Err(OrreryError::new(
                        ErrorCode::PeerStale,
                        "the turn this call belongs to is over",
                    ));
                }
                Ok(())
            }
        };
        // It parses the arguments again, with the schema that took them above.
        let outcome = with_peer_write_fence(Rc::new(fence), call_peer_tool(&*handlers, tool, args, context)).await;
        // Checked against the turn captured at the start: an answer goes only to the turn that asked.
        // A send that went through stays deduplicated under its idempotency key if it is retried.
        if (self.0.turn_id)(&binding) != turn_id {
            return refuse(PeerToolRefusalCode::NoTurn);
        }
        Ok(match outcome {
            Ok(value) => SessionToolCallResult {
                text: orrery_js::json::stringify(&value),
                is_error: false,
            },
            Err(refusal) => refused(refusal),
        })
    }
}

#[derive(Clone)]
pub struct PeerShimLauncherOptions {
    pub tokens: Rc<SessionTokenStore>,
    /// The daemon's loopback URL, once it listens. `None`: no shim (the daemon is not serving yet).
    pub endpoint: Rc<dyn Fn() -> Option<String>>,
    /// How to start the CLI, as this daemon was started.
    pub command: String,
    pub args: Vec<String>,
    /// Variables the shim needs besides its own (the experimental flag it serves). Never a credential.
    pub env: IndexMap<String, String>,
}

struct PeerShimLauncher(PeerShimLauncherOptions);

/// The engine's `shim` for a peer participant (#1855): `orrery mcp --toolset peers`, with a session
/// token in the stdio server's environment only. The token is issued provisional, before the
/// session opens, and works only once `bind` names the generation the open actually reserved for
/// this participant (never one predicted from a snapshot); before that it can only list the
/// tools, and such a listing is what `served` waits for (readiness, not proof of which process
/// listed). Renewed while it lives once bound; revoked when the participant advances or closes,
/// or by `release`: when the open fails, and when the step puts the session back or lets go of its
/// participant (`PeerStepParticipant`), so it never outlives the session it was issued for.
pub fn peer_shim_launcher(options: PeerShimLauncherOptions) -> Rc<dyn PeerShim> {
    Rc::new(PeerShimLauncher(options))
}

#[async_trait(?Send)]
impl PeerShim for PeerShimLauncher {
    async fn launch(&self, seat: PeerStepSeat) -> Result<Option<Rc<dyn PeerShimLaunch>>> {
        let options = &self.0;
        let Some(endpoint) = (options.endpoint)().filter(|endpoint| !endpoint.is_empty()) else {
            return Ok(None);
        };
        let binding = PeerToolBinding {
            generation: 0,
            ..seat.binding
        };
        let issued = options.tokens.issue(SessionTokenRequest {
            toolset: SessionToolsetName::Peers,
            subject: peer_participant_subject(&binding, &seat.can),
            pending: true,
        })?;
        let mut args = options.args.clone();
        args.extend(["mcp", "--toolset", "peers"].map(str::to_owned));
        let mut env = options.env.clone();
        env.insert(SESSION_DAEMON_URL_ENV.to_owned(), endpoint);
        env.insert(SESSION_TOKEN_ENV.to_owned(), issued.secret);
        Ok(Some(Rc::new(Launch {
            tokens: options.tokens.clone(),
            token_id: issued.claims.token_id,
            command: options.command.clone(),
            args,
            env,
            renewal: RefCell::default(),
            released: Cell::new(false),
        })))
    }
}

/// One shim launch, for one session about to open.
struct Launch {
    tokens: Rc<SessionTokenStore>,
    token_id: String,
    command: String,
    args: Vec<String>,
    env: IndexMap<String, String>,
    renewal: RefCell<Option<AbortHandle>>,
    released: Cell<bool>,
}

#[async_trait(?Send)]
impl LocalMcpStdioFallback for Launch {
    fn command(&self) -> &str {
        &self.command
    }

    fn args(&self) -> &[String] {
        &self.args
    }

    fn env(&self) -> &IndexMap<String, String> {
        &self.env
    }

    /// A call authenticated with the token listed the tools within `timeout_ms`: readiness. It shows a
    /// process holding the token reached the daemon, not that the shim was that process.
    async fn served(&self, timeout_ms: u64) -> Result<bool> {
        if self.released.get() {
            return Ok(false);
        }
        Ok((self.tokens)
            .when_served(&self.token_id, Duration::from_millis(timeout_ms))
            .await)
    }

    /// This launch will not be the participant's session: its token is revoked. Idempotent.
    fn release(&self) {
        if self.released.replace(true) {
            return;
        }
        if let Some(renewal) = self.renewal.take() {
            renewal.abort();
        }
        (self.tokens).revoke(&self.token_id, SessionTokenRevocation::SubjectEnded);
    }
}

impl PeerShimLaunch for Launch {
    fn bind(&self, generation: i64) -> bool {
        if self.released.get() || !matches!(self.tokens.bind(&self.token_id, generation), Ok(Some(_))) {
            return false;
        }
        // Renewed while the participant holds this generation: an advance or close revokes the
        // token, the next renewal finds it gone, and the renewing stops.
        let every = Duration::from_millis(u64::try_from(self.tokens.ttl_ms() / 2).unwrap_or(0).max(1));
        let (tokens, token_id) = (self.tokens.clone(), self.token_id.clone());
        let renewal = orrery_base::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                if tokens.renew(&token_id).is_none() {
                    return;
                }
            }
        });
        self.renewal.replace(Some(renewal.abort_handle()));
        true
    }
}
