//! Generated from packages/core/src/peers/envelope.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

pub const PEER_ENVELOPE_VERSION: i64 = 1;

orrery_schema::string_enum! {
    /// What a message is, for the recipient and for people reading the queue. Never authority.
    pub enum PeerMessageKind {
        Note = "note",
        Question = "question",
        Answer = "answer",
        Status = "status",
    }
}

orrery_schema::string_enum! {
    /// Ordering only: `high` moves a message ahead within its recipient's queue. Never authority.
    pub enum PeerPriority {
        Normal = "normal",
        High = "high",
    }
}

orrery_schema::string_enum! {
    /// How the sender asks for the message to be delivered (#1854):
    /// - `inbox`: by tools or at the next checkpoint.
    /// - `steer`: into the recipient's running turn, where its node opted in (`collaboration.steer`)
    /// and its session has a native steer; otherwise exactly as `inbox`. A request, never authority:
    /// it cannot cancel a turn, start a second prompt or skip any check.
    pub enum PeerIntent {
        Inbox = "inbox",
        Steer = "steer",
    }
}

/// The verified sender: the participant and the generation that sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSender {
    pub participant_id: String,
    pub generation: i64,
}

/// A reference to an artifact. Checked at admission and again at every dereference: it must be
/// visible to the recipient's run under the ancestry rule, or it is dropped from what the recipient
/// sees. Holding the id grants nothing. References do not cross daemons in this release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerArtifactRef {
    pub artifact_id: String,
    /// The run the sender saw the artifact in, when it named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

impl PeerArtifactRef {
    /// The fields without a default. The others have theirs.
    pub fn new(artifact_id: String) -> Self {
        Self {
            artifact_id,
            run_id: None,
        }
    }
}

/// What the message was admitted under: the run's pinned workflow and configuration (#332).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerProvenance {
    pub workflow_id: String,
    pub workflow_version: String,
    /// The configuration generation the run was admitted under (#332).
    pub configuration_generation: String,
    /// The group the sender and every recipient share, through which the message was allowed.
    pub group: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerEnvelope {
    pub message_id: String,
    pub scope_id: String,
    pub sender: PeerSender,
    /// Participant ids, each once, at most the fan-out ceiling. Never a group or a wildcard.
    pub recipients: Vec<String>,
    pub in_reply_to: Option<String>,
    pub thread_id: Option<String>,
    pub kind: PeerMessageKind,
    pub priority: PeerPriority,
    pub intent: PeerIntent,
    /// ISO 8601.
    pub created_at: String,
    /// ISO 8601. After `createdAt`, by at most the TTL ceiling.
    pub expires_at: String,
    /// UTF-8, redacted with the run's secret values before it is stored.
    pub body: String,
    pub artifact_refs: Vec<PeerArtifactRef>,
    pub idempotency_key: String,
    /// sha256 hex of the canonical content (`peerContentHash`, address.ts): same key, same hash.
    pub content_hash: String,
    pub provenance: PeerProvenance,
}

impl Serialize for PeerEnvelope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("messageId", &self.message_id)?;
        map.serialize_entry("scopeId", &self.scope_id)?;
        map.serialize_entry("sender", &self.sender)?;
        map.serialize_entry("recipients", &self.recipients)?;
        if let Some(value) = &self.in_reply_to {
            map.serialize_entry("inReplyTo", value)?;
        }
        if let Some(value) = &self.thread_id {
            map.serialize_entry("threadId", value)?;
        }
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("priority", &self.priority)?;
        map.serialize_entry("intent", &self.intent)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.serialize_entry("body", &self.body)?;
        map.serialize_entry("artifactRefs", &self.artifact_refs)?;
        map.serialize_entry("idempotencyKey", &self.idempotency_key)?;
        map.serialize_entry("contentHash", &self.content_hash)?;
        map.serialize_entry("provenance", &self.provenance)?;
        map.end()
    }
}

impl PeerEnvelope {
    pub const V: i64 = 1;
}

impl PeerEnvelope {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        message_id: String,
        scope_id: String,
        sender: PeerSender,
        recipients: Vec<String>,
        kind: PeerMessageKind,
        priority: PeerPriority,
        intent: PeerIntent,
        created_at: String,
        expires_at: String,
        body: String,
        artifact_refs: Vec<PeerArtifactRef>,
        idempotency_key: String,
        content_hash: String,
        provenance: PeerProvenance,
    ) -> Self {
        Self {
            message_id,
            scope_id,
            sender,
            recipients,
            in_reply_to: None,
            thread_id: None,
            kind,
            priority,
            intent,
            created_at,
            expires_at,
            body,
            artifact_refs,
            idempotency_key,
            content_hash,
            provenance,
        }
    }
}

/// An idempotency key: the agent's, or the tool layer's derived one (participant, generation, call).
pub type PeerIdempotencyKey = String;

/// `PeerMessageKindSchema`
pub static PEER_MESSAGE_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 2173);
/// `PeerPrioritySchema`
pub static PEER_PRIORITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2174);
/// `PeerIntentSchema`
pub static PEER_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2175);
/// `PeerSenderSchema`
pub static PEER_SENDER_SCHEMA: Schema = Schema::at(&super::GRAPH, 2176);
/// `PeerArtifactRefSchema`
pub static PEER_ARTIFACT_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2177);
/// `PeerProvenanceSchema`
pub static PEER_PROVENANCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2178);
/// `PeerIdempotencyKeySchema`
pub static PEER_IDEMPOTENCY_KEY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2179);
/// `PeerEnvelopeSchema`
pub static PEER_ENVELOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2183);
orrery_schema::parsed!(PeerSender, PEER_SENDER_SCHEMA);
orrery_schema::parsed!(PeerArtifactRef, PEER_ARTIFACT_REF_SCHEMA);
orrery_schema::parsed!(PeerProvenance, PEER_PROVENANCE_SCHEMA);
orrery_schema::parsed!(PeerEnvelope, PEER_ENVELOPE_SCHEMA);
