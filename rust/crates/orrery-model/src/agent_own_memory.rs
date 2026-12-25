//! What a record of an agent's own memory (#1399) must agree on, from
//! packages/core/src/model/agent-own-memory.ts: a switch sent has a value and an unknown effect; no
//! switch has neither and is assumed on.

use orrery_js::json::Value;
use orrery_schema::Function;

/// The names count from the last `refine` to the first.
pub static FUNCTIONS: &[Function] = &[
    Function::is(
        "core/src/model/agent-own-memory.ts#AgentOwnMemoryRecordSchema.3",
        "a1cff4e9177ba904",
        |record| no_switch(record) == record.get("sent").is_none(),
    ),
    Function::is(
        "core/src/model/agent-own-memory.ts#AgentOwnMemoryRecordSchema.2",
        "3e1f36870f9be41d",
        |record| no_switch(record) == (record["effect"] == "assumed-on"),
    ),
    Function::is(
        "core/src/model/agent-own-memory.ts#AgentOwnMemoryRecordSchema",
        "b2475e24f031b463",
        |record| !no_switch(record) || record["acceptanceCoveredAdapter"] == false,
    ),
];

fn no_switch(record: &Value) -> bool {
    record["switch"] == "none"
}
