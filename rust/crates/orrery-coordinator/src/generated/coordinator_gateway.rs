//! Generated from packages/daemon/src/coordinator/gateway.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchRead {
    pub run: WatchReadRun,
    pub last_seq: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchReadRun {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// `WatchReadSchema`
pub static WATCH_READ_SCHEMA: Schema = Schema::at(&super::GRAPH, 14);
orrery_schema::parsed!(WatchRead, WATCH_READ_SCHEMA);
