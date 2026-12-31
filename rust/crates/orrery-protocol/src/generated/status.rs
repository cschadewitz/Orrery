//! Generated from packages/protocol/src/status.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;

pub const DISPLAY_STATUSES: &[&str] = &[
    "running",
    "waiting",
    "succeeded",
    "failed",
    "cancelled",
    "blocked",
    "held",
    "stale",
];

orrery_schema::string_enum! {
    pub enum DisplayStatus {
        Running = "running",
        Waiting = "waiting",
        Succeeded = "succeeded",
        Failed = "failed",
        Cancelled = "cancelled",
        Blocked = "blocked",
        Held = "held",
        Stale = "stale",
    }
}

/// `DisplayStatusSchema`
pub static DISPLAY_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 6);
