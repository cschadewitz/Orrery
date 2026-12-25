//! Generated from packages/core/src/memory/admission.ts by rust/schema-export. Do not edit.

/// The `auto` method's policy name, recorded on every admission it makes (`origin.policy`).
pub const MEMORY_ADMISSION_POLICY: &str = "admission-v1";

/// At least this many different actions of the owner, for `auto` to admit a note.
pub const MEMORY_ADMISSION_MIN_SOURCES: i64 = 2;
