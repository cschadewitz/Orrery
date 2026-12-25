//! Generated from packages/core/src/peers/limits.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// The type of [`PEER_LIMIT_DEFAULTS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeerLimitDefaults {
    pub ttl_ms: i64,
    pub max_body_bytes: i64,
    pub max_artifact_refs: i64,
    pub mailbox_depth: i64,
    pub sends_per_minute: i64,
    pub max_fan_out: i64,
    pub max_delivery_attempts: i64,
    pub max_messages_per_scope: i64,
    pub claim_ttl_ms: i64,
    pub idempotency_retention_ms: i64,
    pub inbox_wait_default_ms: i64,
    pub inbox_wait_max_ms: i64,
    pub max_batch_messages: i64,
    pub max_batch_bytes: i64,
    pub inbox_turns: i64,
    pub steers_per_step: i64,
    pub steers_per_minute: i64,
}

pub const PEER_LIMIT_DEFAULTS: PeerLimitDefaults = PeerLimitDefaults {
    ttl_ms: 3_600_000,
    max_body_bytes: 16_384,
    max_artifact_refs: 8,
    mailbox_depth: 64,
    sends_per_minute: 30,
    max_fan_out: 8,
    max_delivery_attempts: 5,
    max_messages_per_scope: 5_000,
    claim_ttl_ms: 120_000,
    idempotency_retention_ms: 86_400_000,
    inbox_wait_default_ms: 60_000,
    inbox_wait_max_ms: 300_000,
    max_batch_messages: 16,
    max_batch_bytes: 65_536,
    inbox_turns: 1,
    steers_per_step: 3,
    steers_per_minute: 2,
};

/// The type of [`PEER_LIMIT_CEILINGS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeerLimitCeilings {
    pub ttl_ms: i64,
    pub max_body_bytes: i64,
    pub max_artifact_refs: i64,
    pub mailbox_depth: i64,
    pub sends_per_minute: i64,
    pub max_fan_out: i64,
    pub max_delivery_attempts: i64,
    pub max_messages_per_scope: i64,
    pub claim_ttl_ms: i64,
    pub idempotency_retention_ms: i64,
    pub inbox_wait_default_ms: i64,
    pub inbox_wait_max_ms: i64,
    pub max_batch_messages: i64,
    pub max_batch_bytes: i64,
    pub inbox_turns: i64,
    pub steers_per_step: i64,
    pub steers_per_minute: i64,
}

/// The most any configuration may set. The schemas' own bounds (envelope.ts) are these.
pub const PEER_LIMIT_CEILINGS: PeerLimitCeilings = PeerLimitCeilings {
    ttl_ms: 86_400_000,
    max_body_bytes: 65_536,
    max_artifact_refs: 32,
    mailbox_depth: 1_024,
    sends_per_minute: 600,
    max_fan_out: 32,
    max_delivery_attempts: 20,
    max_messages_per_scope: 100_000,
    claim_ttl_ms: 1_800_000,
    idempotency_retention_ms: 604_800_000,
    inbox_wait_default_ms: 300_000,
    inbox_wait_max_ms: 300_000,
    max_batch_messages: 64,
    max_batch_bytes: 262_144,
    inbox_turns: 3,
    steers_per_step: 10,
    steers_per_minute: 10,
};

/// A partial set of limits as configuration states them. Each within its ceiling.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerLimitsInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_body_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_artifact_refs: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mailbox_depth: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sends_per_minute: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fan_out: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_delivery_attempts: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_messages_per_scope: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_ttl_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_retention_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_wait_default_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_wait_max_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_batch_messages: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_batch_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_turns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steers_per_step: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steers_per_minute: Option<i64>,
}

/// `PeerLimitsSchema`
pub static PEER_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1291);
orrery_schema::parsed!(PeerLimitsInput, PEER_LIMITS_SCHEMA);
