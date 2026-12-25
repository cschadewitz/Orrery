//! `PeerService`, the one service behind every peer operation (ADR 0013, "One service"): the
//! engine's lifecycle calls, the peer tools on every route, checkpoint delivery, the delegation
//! bridge and the daemon's operator methods all call these functions, so their rules cannot drift.
//!
//! Every refusal is an `OrreryError` with a peer code. A caller is always a verified participant
//! and generation that the engine bound to the calling session; nothing here accepts a sender from
//! an agent. Operator calls are authorized by the daemon's guard (`runs.read` or `runs.control` on
//! the scope's root run) before they reach the service.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, Result, Subscription};
use orrery_model::{
    PeerAction, PeerArtifactRef, PeerAttempt, PeerBinding, PeerBridgedOrigin, PeerCloseReason, PeerDeliveredVia,
    PeerDeliveryMode, PeerDeliveryState, PeerIntent, PeerMessageKind, PeerParticipant, PeerPresence, PeerPriority,
    PeerScope,
};

use super::PeerLimits;
use super::reducer::PeerMessageRecord;

/// The verified caller of a participant operation: the engine's binding, never the agent's word.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PeerCaller {
    pub scope_id: String,
    pub participant_id: String,
    pub generation: i64,
}

/// What the engine registers when a step that joins a group opens its session.
///
/// `scope` is checked, not trusted: for the `run` kind its `scope_id` must be
/// `peer_run_scope_id(root_run_id)`, and a scope already open must be the same scope. Either
/// mismatch is `PEER_INVALID`.
#[derive(Clone, Debug)]
pub struct PeerRegistration {
    pub scope: PeerScope,
    pub binding: PeerBinding,
    pub groups: Vec<String>,
    pub role: Option<String>,
    pub label: String,
    pub owner_principal_id: String,
    pub attempt: PeerAttempt,
    pub can: Vec<PeerAction>,
    pub delivery_mode: PeerDeliveryMode,
    pub steer: bool,
    pub inbox_turns: i64,
    pub bridged: Option<PeerBridgedOrigin>,
    /// The participant's effective limits (`resolve_node_collaboration`), for the service that
    /// enforces them. `None`: the service's own (the workspace's). Not journaled; given again at
    /// every open.
    pub limits: Option<PeerLimits>,
    /// Each of its groups' participant bound (`collaboration.groups.<name>.maxParticipants`).
    pub max_participants: Option<IndexMap<String, i64>>,
}

/// One participant as another participant may see it: no credentials, sessions or content.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerDirectoryEntry {
    pub participant_id: String,
    pub label: String,
    pub role: Option<String>,
    pub node_id: Option<String>,
    /// Only the groups the caller shares with it.
    pub groups: Vec<String>,
    pub delivery_mode: PeerDeliveryMode,
    pub presence: PeerPresence,
    /// It accepts steer messages (#1854).
    pub steer: bool,
    /// It may be sent to: it grants `receive` and is not closed.
    pub receives: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PeerPage<T> {
    pub items: Vec<T>,
    /// Absent on the last page. Opaque.
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PeerPageRequest {
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}

/// A send, as the tool layer turns `peer_send` arguments into it.
#[derive(Clone, Debug, Default)]
pub struct PeerSendInput {
    pub to: Vec<String>,
    pub body: String,
    pub kind: Option<PeerMessageKind>,
    pub priority: Option<PeerPriority>,
    pub intent: Option<PeerIntent>,
    pub in_reply_to: Option<String>,
    pub thread_id: Option<String>,
    pub artifact_refs: Vec<PeerArtifactRef>,
    /// The agent's key, or the tool layer's derived one (`derived_peer_idempotency_key`).
    pub idempotency_key: String,
}

/// The admission acknowledgment: the message is durable. Not receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerSendResult {
    pub message_id: String,
    /// The key was used before for the same content: this is that message, not a new one.
    pub replayed: bool,
    pub recipients: usize,
    /// ISO 8601.
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerHandedSender {
    pub participant_id: String,
    pub label: String,
    pub role: Option<String>,
}

/// A message as handed to its recipient: the verified sender and the permitted references only.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerHandedMessage {
    pub message_id: String,
    pub sender: PeerHandedSender,
    pub kind: PeerMessageKind,
    pub priority: PeerPriority,
    pub intent: PeerIntent,
    /// ISO 8601.
    pub created_at: String,
    pub in_reply_to: Option<String>,
    pub thread_id: Option<String>,
    pub body: String,
    /// References the recipient's run may read; the others are dropped.
    pub artifact_refs: Vec<PeerArtifactRef>,
    /// References dropped because the recipient may not read them, or they cannot cross daemons.
    pub dropped_refs: usize,
    /// Handed over before by a claim that may have reached the agent: a possible duplicate.
    pub redelivery: bool,
}

/// One claim's batch. Empty when nothing waits; then there is no claim to confirm.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeerClaimBatch {
    pub claim_id: Option<String>,
    pub messages: Vec<PeerHandedMessage>,
    /// Pending deliveries left after this batch.
    pub remaining: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct PeerClaimOptions {
    pub via: PeerDeliveredVia,
    pub max_messages: Option<i64>,
    pub max_bytes: Option<i64>,
}

impl PeerClaimOptions {
    pub fn via(via: PeerDeliveredVia) -> Self {
        PeerClaimOptions {
            via,
            max_messages: None,
            max_bytes: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PeerReleaseOptions {
    pub may_have_reached: bool,
    /// The batch never left Orrery (#1890), so retrying it cannot loop on a consumer that failed it.
    pub unused: bool,
}

/// What `unacknowledged` hands over again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeerUnacknowledged {
    pub messages: Vec<PeerHandedMessage>,
    pub remaining: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PeerBatchBounds {
    pub max_messages: Option<i64>,
    pub max_bytes: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerAckResult {
    pub acknowledged: Vec<String>,
    /// Ids that are not this participant's received messages: unknown, hidden, not yet received or
    /// already terminal.
    pub not_acknowledged: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerWaitOutcome {
    Ready {
        pending: usize,
    },
    /// The time passed with nothing waiting. An answer, never an error.
    Timeout,
    /// The wait's signal aborted (the turn ended or was cancelled).
    Cancelled,
}

#[derive(Clone, Debug, Default)]
pub struct PeerWaitOptions {
    pub timeout_ms: i64,
    pub signal: Option<AbortSignal>,
}

/// A participant as an operator sees it: the journal's record, its presence and its queue.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerParticipantSnapshot {
    pub participant: PeerParticipant,
    pub presence: PeerPresence,
    /// Live deliveries queued for it; `None` (`null`) when this daemon cannot know (a run driven
    /// elsewhere).
    pub queue_depth: Option<i64>,
    /// ISO 8601: the oldest pending delivery's admission; `Some(None)` when unknown, `None` when
    /// there is none.
    pub oldest_pending_at: Option<Option<String>>,
    /// ISO 8601: its last receipt.
    pub last_received_at: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PeerMessageFilter {
    /// Messages it sent or is a recipient of.
    pub participant_id: Option<String>,
    /// Messages with at least one delivery in this state.
    pub state: Option<PeerDeliveryState>,
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}

/// Who cancels: the sending participant (its current generation), or an operator.
#[derive(Clone, Debug)]
pub enum PeerCancelActor {
    Sender { caller: PeerCaller },
    Operator { principal_id: String },
}

/// A change to a scope's journal, for `peers.changed` and waiting tools. Names nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerChange {
    pub scope_id: String,
    pub seq: i64,
}

#[derive(Clone, Debug)]
pub struct PeerAdvance {
    pub scope_id: String,
    pub participant_id: String,
    pub attempt: PeerAttempt,
    pub delivery_mode: PeerDeliveryMode,
}

#[async_trait(?Send)]
pub trait PeerService {
    // The engine's lifecycle calls, under the run's lease fence.

    /// Register a participant, or return the one this binding already has if it is still open.
    /// Returning the existing one is only for a registration that names the same groups, binding,
    /// role, label, owner, actions, steer opt-in, inbox turns and bridge origin; any other is
    /// refused with `PEER_INVALID` and changes nothing (it never replaces the record, least of all
    /// whose `peers.use` grant applies). A new attempt or delivery mode is `advance_generation`'s,
    /// not a mismatch. A closed participant is `PEER_CLOSED`.
    async fn register(&self, input: PeerRegistration) -> Result<PeerParticipant>;
    /// A new attempt or replaced session: generation + 1; the old generation's claims lapse.
    async fn advance_generation(&self, input: PeerAdvance) -> Result<PeerParticipant>;
    /// Close a participant; its pending deliveries become `undeliverable`. Closing twice is a no-op.
    async fn close(&self, scope_id: &str, participant_id: &str, reason: PeerCloseReason) -> Result<()>;

    // A participant's own operations (the five tools, checkpoint delivery, steering).

    async fn discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>>;
    async fn send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult>;
    /// Lease the lowest pending deliveries (high priority first within the queue), bounded by count
    /// and bytes. A claim with anything claimable always hands over at least one message, even one
    /// larger than `max_bytes`, so a message under `max_body_bytes` is never stranded by a smaller
    /// batch bound.
    async fn claim(&self, caller: &PeerCaller, options: PeerClaimOptions) -> Result<PeerClaimBatch>;
    /// The batch reached the consumer: its deliveries are `received`.
    async fn confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()>;
    /// The batch did not reach the consumer, or may have: back to `pending`, marked when it may
    /// have. Claimable again after a backoff, or at once with `unused` (#1890), only with
    /// `may_have_reached: false`.
    async fn release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()>;
    /// A `pull` participant's (#1890, a principal participant) messages it has received and not yet
    /// acknowledged, lowest sequence first, handed over again flagged `redelivery` and bounded by
    /// count and bytes as a claim is (always at least one, when any). Writes nothing: no claim is
    /// made and no delivery attempt is spent, so a batch whose answer never reached the reader is
    /// read again, under the same ids, until it is acknowledged. `remaining` counts the
    /// unacknowledged ones left after this batch plus the claimable pending ones. Any other
    /// participant is refused (`PEER_UNSUPPORTED`): a step's received messages are never handed
    /// over twice.
    async fn unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged>;
    async fn acknowledge(&self, caller: &PeerCaller, message_ids: &[String]) -> Result<PeerAckResult>;
    /// Resolve when a delivery is claimable (`Ready`), the time passes (`Timeout`), or the signal
    /// aborts (`Cancelled`). The caller is checked again whenever the wait wakes: if a newer
    /// generation takes the participant mid-wait it fails with `PEER_STALE`, and if the participant
    /// closes with `PEER_CLOSED`, at once rather than at its timeout. A superseded session is never
    /// told `Ready`.
    async fn wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome>;

    // Operator reads and control, already authorized on the scope's root run.

    async fn participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>>;
    /// Metadata and per-recipient state; bodies are left out (`envelope.body` is empty).
    async fn messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>>;
    /// One message with its body, or `None` (never a different answer for a hidden one).
    async fn message(&self, scope_id: &str, message_id: &str) -> Result<Option<PeerMessageRecord>>;
    /// Cancel every live delivery. Refused with `PEER_STATE` once every delivery is past receipt.
    async fn cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()>;

    /// Changes to any scope, after they are durable.
    fn on_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Subscription;

    /// Presence-only changes (#2254): an open participant's presence may have changed (a turn began
    /// or ended, a blocking `inbox_wait` began or ended, its step took or let go of its session)
    /// with nothing written to the journal. Coalesced per scope, so a busy agent does not flood: at
    /// most one per scope per interval, and always one after the last change of a burst. `seq` is
    /// the scope's last journal sequence as the service knows it, so it can repeat an `on_change`'s.
    /// Never told to `on_change` listeners, whose callers act on journal writes. `None`: a service
    /// with no live presence has none to tell.
    fn on_presence_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Option<Subscription> {
        let _ = listener;
        None
    }
}
