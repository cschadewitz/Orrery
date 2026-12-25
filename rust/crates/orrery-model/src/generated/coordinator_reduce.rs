//! Generated from packages/core/src/coordinator/reduce.ts by rust/schema-export. Do not edit.

/// The type of [`EMPTY_COORDINATOR_STATE`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmptyCoordinatorState {
    pub next_seq: i64,
}

pub const EMPTY_COORDINATOR_STATE: EmptyCoordinatorState = EmptyCoordinatorState { next_seq: 0 };
