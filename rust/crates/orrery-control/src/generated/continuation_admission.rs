//! Generated from packages/daemon/src/continuation-admission.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_admission::generated::continuation_admission::ContinuationCommand;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub revision: i64,
    pub receipt: EntryReceipt,
    pub command: ContinuationCommand,
    pub principal_id: String,
    pub workspace_id: String,
    pub actor: Option<EntryActor>,
    pub boundary: EntryBoundary,
    pub dispatch: EntryDispatch,
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schemaVersion", &1)?;
        map.serialize_entry("kind", "continuation")?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("receipt", &self.receipt)?;
        map.serialize_entry("command", &self.command)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        if let Some(value) = &self.actor {
            map.serialize_entry("actor", value)?;
        }
        map.serialize_entry("boundary", &self.boundary)?;
        map.serialize_entry("dispatch", &self.dispatch)?;
        map.end()
    }
}

impl Entry {
    pub const SCHEMA_VERSION: i64 = 1;
    pub const KIND: &'static str = "continuation";
}

impl Entry {
    /// The fields without a default. The others have theirs.
    pub fn new(
        revision: i64,
        receipt: EntryReceipt,
        command: ContinuationCommand,
        principal_id: String,
        workspace_id: String,
        boundary: EntryBoundary,
        dispatch: EntryDispatch,
    ) -> Self {
        Self {
            revision,
            receipt,
            command,
            principal_id,
            workspace_id,
            actor: None,
            boundary,
            dispatch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryReceipt {
    pub operation_id: String,
    pub continuation_id: String,
    pub run_id: String,
    pub expected_boundary: String,
    pub state: EntryReceiptState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<EntryReceiptBlockedReason>,
}

impl EntryReceipt {
    /// The fields without a default. The others have theirs.
    pub fn new(
        operation_id: String,
        continuation_id: String,
        run_id: String,
        expected_boundary: String,
        state: EntryReceiptState,
    ) -> Self {
        Self {
            operation_id,
            continuation_id,
            run_id,
            expected_boundary,
            state,
            blocked_reason: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum EntryReceiptState {
        Prepared = "prepared",
        Accepted = "accepted",
        Blocked = "blocked",
        Settled = "settled",
    }
}

orrery_schema::string_enum! {
    pub enum EntryReceiptBlockedReason {
        AuthorityUnavailable = "authority-unavailable",
        Leased = "leased",
        UnsafeBoundary = "unsafe-boundary",
        GenerationUnavailable = "generation-unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryActor {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

impl EntryActor {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            credential_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryBoundary {
    pub event_id: String,
    pub event_seq: i64,
    pub workflow_id: String,
    pub workflow_version: String,
    pub workflow_revision: String,
    pub config_generation: String,
    pub step_run_id: String,
    pub attempt_id: String,
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_id: Option<String>,
}

impl EntryBoundary {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        event_id: String,
        event_seq: i64,
        workflow_id: String,
        workflow_version: String,
        workflow_revision: String,
        config_generation: String,
        step_run_id: String,
        attempt_id: String,
        request_id: String,
    ) -> Self {
        Self {
            event_id,
            event_seq,
            workflow_id,
            workflow_version,
            workflow_revision,
            config_generation,
            step_run_id,
            attempt_id,
            request_id,
            revision_id: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum EntryDispatch {
        Needed = "needed",
        Attached = "attached",
        Settled = "settled",
        Ambiguous = "ambiguous",
    }
}

/// `EntrySchema`
pub static ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 19);
orrery_schema::parsed!(Entry, ENTRY_SCHEMA);
