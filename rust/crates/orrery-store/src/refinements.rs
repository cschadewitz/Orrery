//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_schema::Function;

use crate::hook_journal;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[hook_journal::FUNCTIONS, OWN];

static OWN: &[Function] = &[Function::is(
    "store/src/user-memory-home.ts#UserMemoryHomeBackupSchema",
    "9e1fac06aed93072",
    |owner| !owner.as_str().unwrap_or_default().contains('\n'),
)];

const USER_MEMORY_HOME: &[Function] = &[Function::is(
    "store/src/user-memory-home.ts#UserMemoryHomeBackupSchema",
    "9e1fac06aed93072",
    |owner| owner.as_str().is_some_and(|owner| !owner.contains('\n')),
)];

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
