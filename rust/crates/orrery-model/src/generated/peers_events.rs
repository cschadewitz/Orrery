//! Generated from packages/core/src/peers/events.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::peers_delivery::{PeerCancelledBy, PeerDeliveredVia, PeerUndeliverableReason};
use super::peers_envelope::PeerEnvelope;
use super::peers_participant::{PeerAttempt, PeerCloseReason, PeerDeliveryMode, PeerParticipant};
use super::peers_scope::PeerScope;

/// The journal format. A journal whose first event names a later version is refused, not guessed at.
pub const PEER_JOURNAL_VERSION: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PeerEvent {
    ScopeOpened(PeerEventScopeOpened),
    ParticipantRegistered(PeerEventParticipantRegistered),
    ParticipantGeneration(PeerEventParticipantGeneration),
    ParticipantClosed(PeerEventParticipantClosed),
    MessageAdmitted(PeerEventMessageAdmitted),
    MessageClaimed(PeerEventMessageClaimed),
    MessageClaimLapsed(PeerEventMessageClaimLapsed),
    MessageReceived(PeerEventMessageReceived),
    MessageAcknowledged(PeerEventMessageAcknowledged),
    MessageCancelled(PeerEventMessageCancelled),
    MessageExpired(PeerEventMessageExpired),
    MessageUndeliverable(PeerEventMessageUndeliverable),
    MessageFailed(PeerEventMessageFailed),
}

impl<'de> Deserialize<'de> for PeerEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("scope.opened") => types::read(value).map(Self::ScopeOpened),
            Some("participant.registered") => types::read(value).map(Self::ParticipantRegistered),
            Some("participant.generation") => types::read(value).map(Self::ParticipantGeneration),
            Some("participant.closed") => types::read(value).map(Self::ParticipantClosed),
            Some("message.admitted") => types::read(value).map(Self::MessageAdmitted),
            Some("message.claimed") => types::read(value).map(Self::MessageClaimed),
            Some("message.claim-lapsed") => types::read(value).map(Self::MessageClaimLapsed),
            Some("message.received") => types::read(value).map(Self::MessageReceived),
            Some("message.acknowledged") => types::read(value).map(Self::MessageAcknowledged),
            Some("message.cancelled") => types::read(value).map(Self::MessageCancelled),
            Some("message.expired") => types::read(value).map(Self::MessageExpired),
            Some("message.undeliverable") => types::read(value).map(Self::MessageUndeliverable),
            Some("message.failed") => types::read(value).map(Self::MessageFailed),
            _ => Err(types::unknown_tag("PeerEvent", "type", &value)),
        }
    }
}

impl PeerEvent {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::ScopeOpened(_) => "scope.opened",
            Self::ParticipantRegistered(_) => "participant.registered",
            Self::ParticipantGeneration(_) => "participant.generation",
            Self::ParticipantClosed(_) => "participant.closed",
            Self::MessageAdmitted(_) => "message.admitted",
            Self::MessageClaimed(_) => "message.claimed",
            Self::MessageClaimLapsed(_) => "message.claim-lapsed",
            Self::MessageReceived(_) => "message.received",
            Self::MessageAcknowledged(_) => "message.acknowledged",
            Self::MessageCancelled(_) => "message.cancelled",
            Self::MessageExpired(_) => "message.expired",
            Self::MessageUndeliverable(_) => "message.undeliverable",
            Self::MessageFailed(_) => "message.failed",
        }
    }

    pub fn seq(&self) -> i64 {
        match self {
            Self::ScopeOpened(inner) => inner.seq,
            Self::ParticipantRegistered(inner) => inner.seq,
            Self::ParticipantGeneration(inner) => inner.seq,
            Self::ParticipantClosed(inner) => inner.seq,
            Self::MessageAdmitted(inner) => inner.seq,
            Self::MessageClaimed(inner) => inner.seq,
            Self::MessageClaimLapsed(inner) => inner.seq,
            Self::MessageReceived(inner) => inner.seq,
            Self::MessageAcknowledged(inner) => inner.seq,
            Self::MessageCancelled(inner) => inner.seq,
            Self::MessageExpired(inner) => inner.seq,
            Self::MessageUndeliverable(inner) => inner.seq,
            Self::MessageFailed(inner) => inner.seq,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::ScopeOpened(inner) => &inner.at,
            Self::ParticipantRegistered(inner) => &inner.at,
            Self::ParticipantGeneration(inner) => &inner.at,
            Self::ParticipantClosed(inner) => &inner.at,
            Self::MessageAdmitted(inner) => &inner.at,
            Self::MessageClaimed(inner) => &inner.at,
            Self::MessageClaimLapsed(inner) => &inner.at,
            Self::MessageReceived(inner) => &inner.at,
            Self::MessageAcknowledged(inner) => &inner.at,
            Self::MessageCancelled(inner) => &inner.at,
            Self::MessageExpired(inner) => &inner.at,
            Self::MessageUndeliverable(inner) => &inner.at,
            Self::MessageFailed(inner) => &inner.at,
        }
    }
}

impl From<PeerEventScopeOpened> for PeerEvent {
    fn from(value: PeerEventScopeOpened) -> Self {
        Self::ScopeOpened(value)
    }
}

impl From<PeerEventParticipantRegistered> for PeerEvent {
    fn from(value: PeerEventParticipantRegistered) -> Self {
        Self::ParticipantRegistered(value)
    }
}

impl From<PeerEventParticipantGeneration> for PeerEvent {
    fn from(value: PeerEventParticipantGeneration) -> Self {
        Self::ParticipantGeneration(value)
    }
}

impl From<PeerEventParticipantClosed> for PeerEvent {
    fn from(value: PeerEventParticipantClosed) -> Self {
        Self::ParticipantClosed(value)
    }
}

impl From<PeerEventMessageAdmitted> for PeerEvent {
    fn from(value: PeerEventMessageAdmitted) -> Self {
        Self::MessageAdmitted(value)
    }
}

impl From<PeerEventMessageClaimed> for PeerEvent {
    fn from(value: PeerEventMessageClaimed) -> Self {
        Self::MessageClaimed(value)
    }
}

impl From<PeerEventMessageClaimLapsed> for PeerEvent {
    fn from(value: PeerEventMessageClaimLapsed) -> Self {
        Self::MessageClaimLapsed(value)
    }
}

impl From<PeerEventMessageReceived> for PeerEvent {
    fn from(value: PeerEventMessageReceived) -> Self {
        Self::MessageReceived(value)
    }
}

impl From<PeerEventMessageAcknowledged> for PeerEvent {
    fn from(value: PeerEventMessageAcknowledged) -> Self {
        Self::MessageAcknowledged(value)
    }
}

impl From<PeerEventMessageCancelled> for PeerEvent {
    fn from(value: PeerEventMessageCancelled) -> Self {
        Self::MessageCancelled(value)
    }
}

impl From<PeerEventMessageExpired> for PeerEvent {
    fn from(value: PeerEventMessageExpired) -> Self {
        Self::MessageExpired(value)
    }
}

impl From<PeerEventMessageUndeliverable> for PeerEvent {
    fn from(value: PeerEventMessageUndeliverable) -> Self {
        Self::MessageUndeliverable(value)
    }
}

impl From<PeerEventMessageFailed> for PeerEvent {
    fn from(value: PeerEventMessageFailed) -> Self {
        Self::MessageFailed(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PeerEventScopeOpened {
    pub seq: i64,
    pub at: String,
    pub scope: PeerScope,
}

impl Serialize for PeerEventScopeOpened {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "scope.opened")?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("scope", &self.scope)?;
        map.end()
    }
}

impl PeerEventScopeOpened {
    pub const TYPE: &'static str = "scope.opened";
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PeerEventParticipantRegistered {
    pub seq: i64,
    pub at: String,
    pub participant: PeerParticipant,
}

impl Serialize for PeerEventParticipantRegistered {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "participant.registered")?;
        map.serialize_entry("participant", &self.participant)?;
        map.end()
    }
}

impl PeerEventParticipantRegistered {
    pub const TYPE: &'static str = "participant.registered";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventParticipantGeneration {
    pub seq: i64,
    pub at: String,
    pub participant_id: String,
    pub generation: i64,
    pub attempt: PeerAttempt,
    /// The new session's delivery mode, which may differ from the old one's.
    pub delivery_mode: PeerDeliveryMode,
}

impl Serialize for PeerEventParticipantGeneration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "participant.generation")?;
        map.serialize_entry("participantId", &self.participant_id)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("deliveryMode", &self.delivery_mode)?;
        map.end()
    }
}

impl PeerEventParticipantGeneration {
    pub const TYPE: &'static str = "participant.generation";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventParticipantClosed {
    pub seq: i64,
    pub at: String,
    pub participant_id: String,
    pub reason: PeerCloseReason,
}

impl Serialize for PeerEventParticipantClosed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "participant.closed")?;
        map.serialize_entry("participantId", &self.participant_id)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl PeerEventParticipantClosed {
    pub const TYPE: &'static str = "participant.closed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageAdmitted {
    pub seq: i64,
    pub at: String,
    pub envelope: PeerEnvelope,
    pub deliveries: Vec<PeerEventMessageAdmittedDeliveries>,
    /// How long the message's idempotency key is held after the message ends: the writer's
    /// `idempotencyRetentionMs` when it admitted it. Journal data, so a replay keeps exactly the
    /// keys the writer kept, whatever the configuration says today. Absent means the default
    /// (`PEER_LIMIT_DEFAULTS.idempotencyRetentionMs`).
    pub idempotency_retention_ms: Option<i64>,
}

impl Serialize for PeerEventMessageAdmitted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.admitted")?;
        map.serialize_entry("envelope", &self.envelope)?;
        map.serialize_entry("deliveries", &self.deliveries)?;
        if let Some(value) = &self.idempotency_retention_ms {
            map.serialize_entry("idempotencyRetentionMs", value)?;
        }
        map.end()
    }
}

impl PeerEventMessageAdmitted {
    pub const TYPE: &'static str = "message.admitted";
}

impl PeerEventMessageAdmitted {
    /// The fields without a default. The others have theirs.
    pub fn new(
        seq: i64,
        at: String,
        envelope: PeerEnvelope,
        deliveries: Vec<PeerEventMessageAdmittedDeliveries>,
    ) -> Self {
        Self {
            seq,
            at,
            envelope,
            deliveries,
            idempotency_retention_ms: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerEventMessageAdmittedDeliveries {
    pub recipient: String,
    pub seq: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageClaimed {
    pub seq: i64,
    pub at: String,
    pub recipient: String,
    pub generation: i64,
    pub claim_id: String,
    pub via: PeerDeliveredVia,
    pub message_ids: Vec<String>,
    /// ISO 8601.
    pub deadline: String,
}

impl Serialize for PeerEventMessageClaimed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.claimed")?;
        map.serialize_entry("recipient", &self.recipient)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("claimId", &self.claim_id)?;
        map.serialize_entry("via", &self.via)?;
        map.serialize_entry("messageIds", &self.message_ids)?;
        map.serialize_entry("deadline", &self.deadline)?;
        map.end()
    }
}

impl PeerEventMessageClaimed {
    pub const TYPE: &'static str = "message.claimed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageClaimLapsed {
    pub seq: i64,
    pub at: String,
    pub recipient: String,
    pub claim_id: String,
    /// ISO 8601.
    pub not_before: String,
    /// The claim may have reached the agent (a crash between hand-over and receipt).
    pub may_have_reached: bool,
}

impl Serialize for PeerEventMessageClaimLapsed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.claim-lapsed")?;
        map.serialize_entry("recipient", &self.recipient)?;
        map.serialize_entry("claimId", &self.claim_id)?;
        map.serialize_entry("notBefore", &self.not_before)?;
        map.serialize_entry("mayHaveReached", &self.may_have_reached)?;
        map.end()
    }
}

impl PeerEventMessageClaimLapsed {
    pub const TYPE: &'static str = "message.claim-lapsed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageReceived {
    pub seq: i64,
    pub at: String,
    pub recipient: String,
    pub generation: i64,
    pub claim_id: String,
    pub message_ids: Vec<String>,
}

impl Serialize for PeerEventMessageReceived {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.received")?;
        map.serialize_entry("recipient", &self.recipient)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("claimId", &self.claim_id)?;
        map.serialize_entry("messageIds", &self.message_ids)?;
        map.end()
    }
}

impl PeerEventMessageReceived {
    pub const TYPE: &'static str = "message.received";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageAcknowledged {
    pub seq: i64,
    pub at: String,
    pub recipient: String,
    pub generation: i64,
    pub message_ids: Vec<String>,
}

impl Serialize for PeerEventMessageAcknowledged {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.acknowledged")?;
        map.serialize_entry("recipient", &self.recipient)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("messageIds", &self.message_ids)?;
        map.end()
    }
}

impl PeerEventMessageAcknowledged {
    pub const TYPE: &'static str = "message.acknowledged";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageCancelled {
    pub seq: i64,
    pub at: String,
    pub message_id: String,
    pub by: PeerCancelledBy,
    /// The operator who cancelled: required for `by: operator`, absent for `by: sender`. Kept for
    /// the audit log, so an operator's cancel is bound to an identity, not only a role; never shown
    /// to agents.
    pub principal_id: Option<String>,
    pub recipients: Option<Vec<String>>,
}

impl Serialize for PeerEventMessageCancelled {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.cancelled")?;
        map.serialize_entry("messageId", &self.message_id)?;
        map.serialize_entry("by", &self.by)?;
        if let Some(value) = &self.principal_id {
            map.serialize_entry("principalId", value)?;
        }
        if let Some(value) = &self.recipients {
            map.serialize_entry("recipients", value)?;
        }
        map.end()
    }
}

impl PeerEventMessageCancelled {
    pub const TYPE: &'static str = "message.cancelled";
}

impl PeerEventMessageCancelled {
    /// The fields without a default. The others have theirs.
    pub fn new(seq: i64, at: String, message_id: String, by: PeerCancelledBy) -> Self {
        Self {
            seq,
            at,
            message_id,
            by,
            principal_id: None,
            recipients: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageExpired {
    pub seq: i64,
    pub at: String,
    pub message_id: String,
    pub recipients: Vec<String>,
}

impl Serialize for PeerEventMessageExpired {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.expired")?;
        map.serialize_entry("messageId", &self.message_id)?;
        map.serialize_entry("recipients", &self.recipients)?;
        map.end()
    }
}

impl PeerEventMessageExpired {
    pub const TYPE: &'static str = "message.expired";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageUndeliverable {
    pub seq: i64,
    pub at: String,
    pub message_id: String,
    pub recipient: String,
    pub reason: PeerUndeliverableReason,
}

impl Serialize for PeerEventMessageUndeliverable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.undeliverable")?;
        map.serialize_entry("messageId", &self.message_id)?;
        map.serialize_entry("recipient", &self.recipient)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl PeerEventMessageUndeliverable {
    pub const TYPE: &'static str = "message.undeliverable";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEventMessageFailed {
    pub seq: i64,
    pub at: String,
    pub message_id: String,
    pub recipient: String,
}

impl Serialize for PeerEventMessageFailed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "message.failed")?;
        map.serialize_entry("messageId", &self.message_id)?;
        map.serialize_entry("recipient", &self.recipient)?;
        map.end()
    }
}

impl PeerEventMessageFailed {
    pub const TYPE: &'static str = "message.failed";
}

/// `generation`
pub static GENERATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2199);
/// `PeerEventSchema`
pub static PEER_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2231);
orrery_schema::parsed!(PeerEvent, PEER_EVENT_SCHEMA);
