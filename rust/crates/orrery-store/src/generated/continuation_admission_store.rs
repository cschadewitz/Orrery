//! Generated from packages/store/src/continuation-admission-store.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationLocator {
    pub continuation_id: String,
    pub operation_id: String,
    pub run_id: String,
    pub workspace_id: String,
    pub principal_id: String,
}

impl Serialize for ContinuationLocator {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schemaVersion", &1)?;
        map.serialize_entry("continuationId", &self.continuation_id)?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.end()
    }
}

impl ContinuationLocator {
    pub const SCHEMA_VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub continuation_id: String,
    pub workspace_id: String,
    pub principal_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub run_id: String,
}

/// `continuationId`
pub static CONTINUATION_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 32);
/// `operationId`
pub static OPERATION_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 33);
/// `LocatorSchema`
pub static LOCATOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 35);
/// `BindingSchema`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 36);
/// `CommandSchema`
pub static COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 37);
orrery_schema::parsed!(ContinuationLocator, LOCATOR_SCHEMA);
orrery_schema::parsed!(Binding, BINDING_SCHEMA);
orrery_schema::parsed!(Command, COMMAND_SCHEMA);
