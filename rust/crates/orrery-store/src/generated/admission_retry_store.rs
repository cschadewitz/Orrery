//! Generated from packages/store/src/admission-retry-store.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pointer {
    pub operation_id: String,
    pub r#ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub operation_id: String,
    pub r#ref: String,
    pub ordinal: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup: Option<String>,
}

impl Pending {
    /// The fields without a default. The others have theirs.
    pub fn new(operation_id: String, r#ref: String, ordinal: i64) -> Self {
        Self {
            operation_id,
            r#ref,
            ordinal,
            lookup: None,
        }
    }
}

/// A compacted claim's pointer (#399 part 3): the claim's record is gone, its tombstone stays.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TombPointer {
    pub operation_id: String,
}

impl Serialize for TombPointer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("tombstone", &1)?;
        map.end()
    }
}

impl TombPointer {
    pub const TOMBSTONE: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    /// Claims ever allocated: the entry ordinals. Compaction never lowers it.
    pub total: i64,
    /// Live (uncompacted) claims per workspace / principal digest: what the quotas count.
    pub workspaces: IndexMap<String, i64>,
    pub principals: IndexMap<String, i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
    /// Compacted claims, counted apart from the quotas (#399 part 3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tombstones: Option<CatalogTombstones>,
    /// Write-ahead for one compaction (#399 part 3). Whoever next holds the catalog mutex finishes
    /// it: the tombstone and its pointer, then the quota move and this entry's removal in one
    /// catalog publication, so a crash anywhere never moves a count twice or not at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compacting: Option<Pointer>,
}

impl Catalog {
    /// The fields without a default. The others have theirs.
    pub fn new(total: i64, workspaces: IndexMap<String, i64>, principals: IndexMap<String, i64>) -> Self {
        Self {
            total,
            workspaces,
            principals,
            pending: None,
            tombstones: None,
            compacting: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub operation_id: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub kind: RecordKind,
    pub command: Value,
    pub canonical: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<IndexMap<String, Value>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub result: Option<Value>,
    pub phase: RecordPhase,
}

impl Record {
    /// The fields without a default. The others have theirs.
    pub fn new(
        operation_id: String,
        workspace_id: String,
        principal_id: String,
        kind: RecordKind,
        command: Value,
        canonical: String,
        phase: RecordPhase,
    ) -> Self {
        Self {
            operation_id,
            workspace_id,
            principal_id,
            kind,
            command,
            canonical,
            binding: None,
            result: None,
            phase,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// The command fields a caller's authority is checked against for a tombstone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grants {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tomb {
    pub operation_id: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub kind: RecordKind,
    /// HMAC (lookup salt) of the claim's canonical command: tells a replay from a conflict.
    pub digest: String,
    pub receipt: Receipt,
    pub grants: Grants,
    pub binding: IndexMap<String, String>,
}

/// Compacted claims, counted apart from the quotas (#399 part 3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogTombstones {
    pub total: i64,
    /// Live (uncompacted) claims per workspace / principal digest: what the quotas count.
    pub workspaces: IndexMap<String, i64>,
    pub principals: IndexMap<String, i64>,
}

orrery_schema::string_enum! {
    pub enum RecordKind {
        RequestSubmit = "request.submit",
        RunAdmit = "run.admit",
        RevisionSubmit = "revision.submit",
        RevisionReplace = "revision.replace",
        RunContinue = "run.continue",
        RunRecover = "run.recover",
        InputAnswer = "input.answer",
        RunCancel = "run.cancel",
    }
}

orrery_schema::string_enum! {
    pub enum RecordPhase {
        Claimed = "claimed",
        Bound = "bound",
        Accepted = "accepted",
    }
}

/// `Pointer`
pub static POINTER_SCHEMA: Schema = Schema::at(&super::GRAPH, 3);
/// `Pending`
pub static PENDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 7);
/// `TombPointer`
pub static TOMB_POINTER_SCHEMA: Schema = Schema::at(&super::GRAPH, 9);
/// `Counts`
pub static COUNTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 11);
/// `Catalog`
pub static CATALOG_SCHEMA: Schema = Schema::at(&super::GRAPH, 16);
/// `RecordSchema`
pub static RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 25);
/// `Receipt`
pub static RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 26);
/// `Grants`
pub static GRANTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 27);
/// `TombSchema`
pub static TOMB_SCHEMA: Schema = Schema::at(&super::GRAPH, 30);
orrery_schema::parsed!(Pointer, POINTER_SCHEMA);
orrery_schema::parsed!(Pending, PENDING_SCHEMA);
orrery_schema::parsed!(TombPointer, TOMB_POINTER_SCHEMA);
orrery_schema::parsed!(Catalog, CATALOG_SCHEMA);
orrery_schema::parsed!(Record, RECORD_SCHEMA);
orrery_schema::parsed!(Receipt, RECEIPT_SCHEMA);
orrery_schema::parsed!(Grants, GRANTS_SCHEMA);
orrery_schema::parsed!(Tomb, TOMB_SCHEMA);
