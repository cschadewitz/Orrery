//! Generated from packages/engine/src/dry-run.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// What a command step's fixture may say its command did; what it leaves out is a clean, silent exit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandFixture {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
}

/// `CommandFixtureSchema`
pub static COMMAND_FIXTURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 11);
orrery_schema::parsed!(CommandFixture, COMMAND_FIXTURE_SCHEMA);
