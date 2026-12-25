//! Generated from packages/protocol/src/first-run-windows.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsDirectory {
    pub path: String,
    pub dev: String,
    pub ino: String,
    pub uid: String,
}

/// `identity`
pub static IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1550);
orrery_schema::parsed!(WindowsDirectory, IDENTITY_SCHEMA);
