//! Generated from packages/core/src/memory/promotion.ts by rust/schema-export. Do not edit.

/// The promotion policy's name, recorded on every move it makes (`origin.policy`).
pub const MEMORY_PROMOTION_POLICY: &str = "promotion-v1";

/// The type of [`NO_MEMORY_COUNTS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoMemoryCounts {
    pub reads: i64,
    pub confirmations: i64,
}

pub const NO_MEMORY_COUNTS: NoMemoryCounts = NoMemoryCounts {
    reads: 0,
    confirmations: 0,
};
