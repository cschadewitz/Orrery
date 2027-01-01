//! Generated from packages/protocol/src/run-follower.ts by rust/schema-export. Do not edit.

pub const FOLLOW_REFRESH_DELAY_MS: i64 = 200;

pub const FOLLOW_MAX_RESYNCS: i64 = 5;

/// Frames held above the cursor at most; past it they are dropped and the snapshot heals.
pub const FOLLOW_MAX_HELD: i64 = 1_024;
