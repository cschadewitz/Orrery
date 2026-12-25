//! Generated from packages/daemon/src/mobile-outbox.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_protocol::generated::mobile_push::{MobilePushErrorClass, MobilePushErrorReason, MobilePushProvider};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEntry {
    pub key: String,
    pub enrollment_id: String,
    pub subject: String,
    pub revision: String,
    pub tier: OutboxEntryTier,
    pub state: OutboxEntryState,
    pub created_at: String,
    pub due_at: String,
    pub expires_at: String,
    pub attempts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
}

impl OutboxEntry {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        key: String,
        enrollment_id: String,
        subject: String,
        revision: String,
        tier: OutboxEntryTier,
        state: OutboxEntryState,
        created_at: String,
        due_at: String,
        expires_at: String,
        attempts: i64,
    ) -> Self {
        Self {
            key,
            enrollment_id,
            subject,
            revision,
            tier,
            state,
            created_at,
            due_at,
            expires_at,
            attempts,
            hint: None,
            last_attempt_at: None,
            ended_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxHealth {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_accepted_at: Option<String>,
    /// The push service that accepted at `lastAcceptedAt` (#1848). A journal written before FCM has
    /// none, and only APNs could have accepted then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_by: Option<MobilePushProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_class: Option<MobilePushErrorClass>,
    /// More about `lastErrorClass`, such as `provider-not-configured`; cleared with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_reason: Option<MobilePushErrorReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_at: Option<String>,
    /// Consecutive `retry` answers since the last accepted send.
    pub failures: i64,
    /// No alert is sent to this enrollment before then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backoff_until: Option<String>,
}

impl OutboxHealth {
    /// The fields without a default. The others have theirs.
    pub fn new(failures: i64) -> Self {
        Self {
            last_accepted_at: None,
            accepted_by: None,
            last_error_class: None,
            last_error_reason: None,
            last_error_at: None,
            failures,
            backoff_until: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OutboxJournal {
    pub entries: Vec<OutboxEntry>,
    pub health: IndexMap<String, OutboxHealth>,
}

impl Serialize for OutboxJournal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("entries", &self.entries)?;
        map.serialize_entry("health", &self.health)?;
        map.end()
    }
}

impl OutboxJournal {
    pub const VERSION: i64 = 1;
}

orrery_schema::string_enum! {
    pub enum OutboxEntryTier {
        Permission = "permission",
        Gate = "gate",
        Failure = "failure",
    }
}

orrery_schema::string_enum! {
    pub enum OutboxEntryState {
        Queued = "queued",
        Sending = "sending",
        Sent = "sent",
        Expired = "expired",
        Withdrawn = "withdrawn",
        Unregistered = "unregistered",
    }
}

/// `EntrySchema`
pub static ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 57);
/// `HealthSchema`
pub static HEALTH_SCHEMA: Schema = Schema::at(&super::GRAPH, 61);
/// `JournalSchema`
pub static JOURNAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 64);
orrery_schema::parsed!(OutboxEntry, ENTRY_SCHEMA);
orrery_schema::parsed!(OutboxHealth, HEALTH_SCHEMA);
orrery_schema::parsed!(OutboxJournal, JOURNAL_SCHEMA);
