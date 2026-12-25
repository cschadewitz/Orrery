//! Generated from packages/core/src/peers/participant.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::peers_scope::PeerAction;

/// The binding kinds this release implements. Any other is reserved and refused.
pub const PEER_SUPPORTED_BINDING_KINDS: &[&str] = &["step", "principal"];

pub const PEER_SUPPORTED_DELIVERY_MODES: &[&str] = &["tools", "checkpoint", "none", "pull"];

/// What a participant is bound to.
/// - `step`: one visit of a workflow agent step. `delegationId` is `TurnContext.delegationId`, the
/// first attempt's step run id, the same for every retry of the visit; the participant id is
/// derived from it (`peerParticipantId`, address.ts). `runId` is the run the step belongs to,
/// which may be a child of the scope's root run.
/// - `principal` (#1890, protocol 2.104): a principal-bound participant, whose authority is its
/// verified credential (`peers.participate`, read again at every operation), not a run. This
/// release registers one only for a daemon's coordinator thread: `threadId` is the thread, and
/// `principalId` its owner, the only principal that thread may participate as. A person sending
/// from the app with no thread stays reserved. It always receives by `pull`; nothing else does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PeerBinding {
    Step(PeerBindingStep),
    Principal(PeerBindingPrincipal),
}

impl<'de> Deserialize<'de> for PeerBinding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("step") => types::read(value).map(Self::Step),
            Some("principal") => types::read(value).map(Self::Principal),
            _ => Err(types::unknown_tag("PeerBinding", "kind", &value)),
        }
    }
}

impl PeerBinding {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Step(_) => "step",
            Self::Principal(_) => "principal",
        }
    }
}

impl From<PeerBindingStep> for PeerBinding {
    fn from(value: PeerBindingStep) -> Self {
        Self::Step(value)
    }
}

impl From<PeerBindingPrincipal> for PeerBinding {
    fn from(value: PeerBindingPrincipal) -> Self {
        Self::Principal(value)
    }
}

orrery_schema::string_enum! {
    /// How a participant receives, as its open session actually supports it (never from the agent's
    /// name or configuration):
    /// - `tools`: it reads its inbox through the peer tools, and also gets checkpoint delivery.
    /// - `checkpoint`: only at prompt boundaries (the block before a prompt, inbox turns). It cannot send.
    /// - `none`: it does not receive (its node does not grant `receive`).
    /// - `pull`: a principal participant's (#1890), which reads through the daemon API
    /// (`peers.inbox`) and `peers.changed`. Only a principal participant has it, and it always has it.
    pub enum PeerDeliveryMode {
        Tools = "tools",
        Checkpoint = "checkpoint",
        None = "none",
        Pull = "pull",
    }
}

orrery_schema::string_enum! {
    /// Presence, computed when read from the live process and never stored or guessed from history
    /// (`livePeerPresence` in the engine, #2254):
    /// - `listening`: its turn is inside a blocking `inbox_wait`.
    /// - `busy`: a turn is running.
    /// - `idle`: the session is held and no turn runs (between follow-ups).
    /// - `disconnected`: registered, but no live process holds the run's lease, or this daemon holds
    /// it and no session answers for the participant here yet (before its session opens, between
    /// attempts).
    /// - `terminal`: the participant is closed.
    /// - `unknown`: this daemon cannot tell: another process drives the run, or the participant is not
    /// one of this daemon's steps (a bridged participant, whose remote daemon drives it, or a
    /// principal participant, which reads by pull).
    pub enum PeerPresence {
        Listening = "listening",
        Busy = "busy",
        Idle = "idle",
        Disconnected = "disconnected",
        Terminal = "terminal",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    /// Why a participant closed. A closed participant never reopens; a replayed registration cannot.
    pub enum PeerCloseReason {
        StepCompleted = "step-completed",
        StepFailed = "step-failed",
        Cancelled = "cancelled",
        RunEnded = "run-ended",
        Revoked = "revoked",
    }
}

/// The current attempt. Attributes only, never authority; replaced as a whole on a new generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerAttempt {
    /// The current attempt's step run. A principal participant has no step: for it this is the
    /// coordinator thread it is bound to (`binding.threadId`), an attribute like the rest.
    pub step_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    /// The daemon workspace the attempt runs in. A bridged participant's is the remote daemon's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

impl PeerAttempt {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String) -> Self {
        Self {
            step_run_id,
            session_id: None,
            agent_id: None,
            host_id: None,
            workspace_id: None,
        }
    }
}

/// A participant mirrored into its home scope from a delegated remote run (the delegation bridge,
/// #376). Its authority is checked at both ends; this records only where it came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerBridgedOrigin {
    /// The remote daemon's workspace identity.
    pub workspace_id: String,
    /// The participant's id in the remote daemon's own scope.
    pub remote_participant_id: String,
}

orrery_schema::string_enum! {
    pub enum PeerParticipantState {
        Registered = "registered",
        Closed = "closed",
    }
}

/// A participant as the mailbox journal holds it. Presence is not here: it is computed on read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerParticipant {
    pub participant_id: String,
    pub scope_id: String,
    /// At least one; a participant is found only by members of a group it is in.
    pub groups: Vec<String>,
    pub binding: PeerBinding,
    /// The workflow's role name. An attribute.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// A display label, such as the node's title. An attribute.
    pub label: String,
    /// The root run's recorded starter (#365): whose `peers.use` grant this participant runs under.
    /// A principal participant's is its own principal (`binding.principalId`), whose
    /// `peers.participate` it runs under.
    pub owner_principal_id: String,
    /// Starts at 1; advances on every new attempt and every replaced session.
    pub generation: i64,
    pub attempt: PeerAttempt,
    /// What its node grants (`collaboration.can`).
    pub can: Vec<PeerAction>,
    /// The new session's delivery mode, which may differ from the old one's.
    pub delivery_mode: PeerDeliveryMode,
    /// Its node opted in to in-turn steering (`collaboration.steer: true`, #1854). Default off.
    pub steer: bool,
    /// Extra inbox turns its step may take per visit (`collaboration.inboxTurns`, default 1, 0 off).
    pub inbox_turns: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bridged: Option<PeerBridgedOrigin>,
    pub state: PeerParticipantState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_reason: Option<PeerCloseReason>,
    /// ISO 8601, as every time in the journal.
    pub registered_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
}

impl PeerParticipant {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        participant_id: String,
        scope_id: String,
        groups: Vec<String>,
        binding: PeerBinding,
        label: String,
        owner_principal_id: String,
        generation: i64,
        attempt: PeerAttempt,
        can: Vec<PeerAction>,
        delivery_mode: PeerDeliveryMode,
        steer: bool,
        inbox_turns: i64,
        state: PeerParticipantState,
        registered_at: String,
    ) -> Self {
        Self {
            participant_id,
            scope_id,
            groups,
            binding,
            role: None,
            label,
            owner_principal_id,
            generation,
            attempt,
            can,
            delivery_mode,
            steer,
            inbox_turns,
            bridged: None,
            state,
            close_reason: None,
            registered_at,
            closed_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerBindingStep {
    pub run_id: String,
    pub delegation_id: String,
    pub node_id: String,
    /// Which parallel branch or dispatched item, where the node runs in more than one.
    pub branch_key: Option<String>,
}

impl Serialize for PeerBindingStep {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "step")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("delegationId", &self.delegation_id)?;
        map.serialize_entry("nodeId", &self.node_id)?;
        if let Some(value) = &self.branch_key {
            map.serialize_entry("branchKey", value)?;
        }
        map.end()
    }
}

impl PeerBindingStep {
    pub const KIND: &'static str = "step";
}

impl PeerBindingStep {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, delegation_id: String, node_id: String) -> Self {
        Self {
            run_id,
            delegation_id,
            node_id,
            branch_key: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerBindingPrincipal {
    pub principal_id: String,
    /// The coordinator thread it is bound to (#1890). Absent: reserved (a person with no thread).
    pub thread_id: Option<String>,
}

impl Serialize for PeerBindingPrincipal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "principal")?;
        map.serialize_entry("principalId", &self.principal_id)?;
        if let Some(value) = &self.thread_id {
            map.serialize_entry("threadId", value)?;
        }
        map.end()
    }
}

impl PeerBindingPrincipal {
    pub const KIND: &'static str = "principal";
}

impl PeerBindingPrincipal {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            thread_id: None,
        }
    }
}

/// `PeerBindingSchema`
pub static PEER_BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 2161);
/// `PeerDeliveryModeSchema`
pub static PEER_DELIVERY_MODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2162);
/// `PeerPresenceSchema`
pub static PEER_PRESENCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2163);
/// `PeerCloseReasonSchema`
pub static PEER_CLOSE_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 2164);
/// `PeerAttemptSchema`
pub static PEER_ATTEMPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2165);
/// `PeerBridgedOriginSchema`
pub static PEER_BRIDGED_ORIGIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 2166);
/// `PeerParticipantStateSchema`
pub static PEER_PARTICIPANT_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2167);
/// `PeerParticipantSchema`
pub static PEER_PARTICIPANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2172);
orrery_schema::parsed!(PeerBinding, PEER_BINDING_SCHEMA);
orrery_schema::parsed!(PeerAttempt, PEER_ATTEMPT_SCHEMA);
orrery_schema::parsed!(PeerBridgedOrigin, PEER_BRIDGED_ORIGIN_SCHEMA);
orrery_schema::parsed!(PeerParticipant, PEER_PARTICIPANT_SCHEMA);
