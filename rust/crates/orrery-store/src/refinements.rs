//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_model::HookEventName;
use orrery_model::hooks::is_hook_gate_event;
use orrery_schema::Function;

use orrery_model::HookEventName;
use orrery_model::hooks::is_hook_gate_event;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[
];

const HOOK_JOURNAL: &[Function] = &[Function::is(
    "store/src/hook-journal.ts#ObserveEventSchema",
    "b297f59733b95e83",
    |name| {
        !name
            .as_str()
            .and_then(HookEventName::parse)
            .is_some_and(is_hook_gate_event)
    },
)];

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
