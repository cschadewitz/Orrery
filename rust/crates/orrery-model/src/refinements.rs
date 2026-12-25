//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_schema::Function;

mod agent;
mod hooks;
mod model;
mod peers;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[
    crate::agent_own_memory::FUNCTIONS,
    crate::coordinator::FUNCTIONS,
    crate::peers::FUNCTIONS,
    agent::FUNCTIONS,
    hooks::FUNCTIONS,
    model::FUNCTIONS,
    peers::FUNCTIONS,
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
