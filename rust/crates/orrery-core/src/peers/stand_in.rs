//! Hand-written stand-ins for the types SCHEMA generates into `orrery-model`. Deleted when those arrive.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

macro_rules! text_enum {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $text),+ } }
            pub fn parse(text: &str) -> Option<Self> { Self::ALL.iter().copied().find(|v| v.as_str() == text) }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }
    };
}

text_enum!(PeerScopeKind { Run = "run", Workspace = "workspace" });
text_enum!(PeerAction { Discover = "discover", Send = "send", Receive = "receive" });
text_enum!(PeerDeliveryMode { Tools = "tools", Checkpoint = "checkpoint", None = "none", Pull = "pull" });
text_enum!(PeerPresence {
    Listening = "listening", Busy = "busy", Idle = "idle", Disconnected = "disconnected",
    Terminal = "terminal", Unknown = "unknown",
});
text_enum!(PeerCloseReason {
    StepCompleted = "step-completed", StepFailed = "step-failed", Cancelled = "cancelled",
    RunEnded = "run-ended", Revoked = "revoked",
});
text_enum!(PeerParticipantState { Registered = "registered", Closed = "closed" });
text_enum!(PeerMessageKind { Note = "note", Question = "question", Answer = "answer", Status = "status" });
text_enum!(PeerPriority { Normal = "normal", High = "high" });
text_enum!(PeerIntent { Inbox = "inbox", Steer = "steer" });
text_enum!(PeerDeliveryState {
    Pending = "pending", Claimed = "claimed", Received = "received", Acknowledged = "acknowledged",
    Expired = "expired", Cancelled = "cancelled", Undeliverable = "undeliverable", Failed = "failed",
});
text_enum!(PeerUndeliverableReason {
    RecipientClosed = "recipient-closed", Revoked = "revoked", BridgeRefused = "bridge-refused",
});
text_enum!(PeerCancelledBy { Sender = "sender", Operator = "operator" });
text_enum!(PeerDeliveredVia { Tools = "tools", Checkpoint = "checkpoint", Steer = "steer" });

text_enum!(PeerToolName {
    PeersList = "peers_list", PeerSend = "peer_send", InboxRead = "inbox_read", InboxWait = "inbox_wait",
    InboxAck = "inbox_ack",
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PeerScope {
    Run(PeerScopeRun),
    Workspace(PeerScopeWorkspace),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerScopeRun {
    pub scope_id: String,
    pub root_run_id: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerScopeWorkspace {
    pub scope_id: String,
    pub workspace_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PeerBinding {
    Step(PeerBindingStep),
    Principal(PeerBindingPrincipal),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerBindingStep {
    pub run_id: String,
    pub delegation_id: String,
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_key: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerBindingPrincipal {
    pub principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerAttempt {
    pub step_run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerBridgedOrigin {
    pub workspace_id: String,
    pub remote_participant_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerParticipant {
    pub participant_id: String,
    pub scope_id: String,
    pub groups: Vec<String>,
    pub binding: PeerBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub label: String,
    pub owner_principal_id: String,
    pub generation: i64,
    pub attempt: PeerAttempt,
    pub can: Vec<PeerAction>,
    pub delivery_mode: PeerDeliveryMode,
    pub steer: bool,
    pub inbox_turns: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridged: Option<PeerBridgedOrigin>,
    pub state: PeerParticipantState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_reason: Option<PeerCloseReason>,
    pub registered_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSender {
    pub participant_id: String,
    pub generation: i64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerArtifactRef {
    pub artifact_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerProvenance {
    pub workflow_id: String,
    pub workflow_version: String,
    pub configuration_generation: String,
    pub group: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEnvelope {
    pub message_id: String,
    pub scope_id: String,
    pub sender: PeerSender,
    pub recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    pub kind: PeerMessageKind,
    pub priority: PeerPriority,
    pub intent: PeerIntent,
    pub created_at: String,
    pub expires_at: String,
    pub body: String,
    pub artifact_refs: Vec<PeerArtifactRef>,
    pub idempotency_key: String,
    pub content_hash: String,
    pub provenance: PeerProvenance,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerClaim {
    pub claim_id: String,
    pub generation: i64,
    pub via: PeerDeliveredVia,
    pub deadline: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerDelivery {
    pub recipient: String,
    pub seq: i64,
    pub state: PeerDeliveryState,
    pub attempts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<PeerClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_via: Option<PeerDeliveredVia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redelivery: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undeliverable_reason: Option<PeerUndeliverableReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_by: Option<PeerCancelledBy>,
    pub updated_at: String,
}

macro_rules! peer_events {
    ($($variant:ident = $tag:literal => $body:ident { $($(#[$attr:meta])* $field:ident : $ty:ty),* $(,)? }),+ $(,)?) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "type")]
        pub enum PeerEvent { $(#[serde(rename = $tag)] $variant($body)),+ }
        $(
            #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
            #[serde(rename_all = "camelCase")]
            pub struct $body { pub seq: i64, pub at: String, $($(#[$attr])* pub $field: $ty),* }
        )+
    };
}
peer_events! {
    ScopeOpened = "scope.opened" => PeerEventScopeOpened { scope: PeerScope },
    ParticipantRegistered = "participant.registered" => PeerEventParticipantRegistered { participant: PeerParticipant },
    ParticipantGeneration = "participant.generation" => PeerEventParticipantGeneration {
        participant_id: String, generation: i64, attempt: PeerAttempt, delivery_mode: PeerDeliveryMode,
    },
    ParticipantClosed = "participant.closed" => PeerEventParticipantClosed { participant_id: String, reason: PeerCloseReason },
    MessageAdmitted = "message.admitted" => PeerEventMessageAdmitted {
        envelope: PeerEnvelope,
        deliveries: Vec<PeerEventMessageAdmittedDelivery>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idempotency_retention_ms: Option<i64>,
    },
    MessageClaimed = "message.claimed" => PeerEventMessageClaimed {
        recipient: String, generation: i64, claim_id: String, via: PeerDeliveredVia, message_ids: Vec<String>, deadline: String,
    },
    MessageClaimLapsed = "message.claim-lapsed" => PeerEventMessageClaimLapsed {
        recipient: String, claim_id: String, not_before: String, may_have_reached: bool,
    },
    MessageReceived = "message.received" => PeerEventMessageReceived {
        recipient: String, generation: i64, claim_id: String, message_ids: Vec<String>,
    },
    MessageAcknowledged = "message.acknowledged" => PeerEventMessageAcknowledged {
        recipient: String, generation: i64, message_ids: Vec<String>,
    },
    MessageCancelled = "message.cancelled" => PeerEventMessageCancelled {
        message_id: String, by: PeerCancelledBy,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        principal_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipients: Option<Vec<String>>,
    },
    MessageExpired = "message.expired" => PeerEventMessageExpired { message_id: String, recipients: Vec<String> },
    MessageUndeliverable = "message.undeliverable" => PeerEventMessageUndeliverable {
        message_id: String, recipient: String, reason: PeerUndeliverableReason,
    },
    MessageFailed = "message.failed" => PeerEventMessageFailed { message_id: String, recipient: String },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeerEventMessageAdmittedDelivery {
    pub recipient: String,
    pub seq: i64,
}

macro_rules! limits {
    ($($field:ident = $default:expr, $ceiling:expr);+ $(;)?) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct PeerLimits { $(pub $field: i64),+ }
        #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        pub struct PeerLimitsInput { $(#[serde(default, skip_serializing_if = "Option::is_none")] pub $field: Option<i64>),+ }
        pub const PEER_LIMIT_DEFAULTS: PeerLimits = PeerLimits { $($field: $default),+ };
        pub const PEER_LIMIT_CEILINGS: PeerLimits = PeerLimits { $($field: $ceiling),+ };
        impl PeerLimits {
            /// Every limit of `self` replaced by what `with` makes of it and the same one of `input`.
            pub(crate) fn overlay(&self, input: &PeerLimitsInput, with: impl Fn(i64, i64) -> i64) -> PeerLimits {
                PeerLimits { $($field: input.$field.map_or(self.$field, |value| with(self.$field, value))),+ }
            }
        }
    };
}
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
limits! {
    ttl_ms = HOUR, 24 * HOUR;
    max_body_bytes = 16 * 1024, 64 * 1024;
    max_artifact_refs = 8, 32;
    mailbox_depth = 64, 1_024;
    sends_per_minute = 30, 600;
    max_fan_out = 8, 32;
    max_delivery_attempts = 5, 20;
    max_messages_per_scope = 5_000, 100_000;
    claim_ttl_ms = 2 * MINUTE, 30 * MINUTE;
    idempotency_retention_ms = 24 * HOUR, 7 * 24 * HOUR;
    inbox_wait_default_ms = MINUTE, 5 * MINUTE;
    inbox_wait_max_ms = 5 * MINUTE, 5 * MINUTE;
    max_batch_messages = 16, 64;
    max_batch_bytes = 64 * 1024, 256 * 1024;
    inbox_turns = 1, 3;
    steers_per_step = 3, 10;
    steers_per_minute = 2, 10;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerGroupConfig {
    pub max_participants: i64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeerCollaborationConfig {
    pub groups: IndexMap<String, PeerGroupConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<PeerLimitsInput>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NodeCollaborationGroup {
    One(String),
    Many(Vec<String>),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeCollaboration {
    pub group: NodeCollaborationGroup,
    pub can: Vec<PeerAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_turns: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<PeerLimitsInput>,
}
