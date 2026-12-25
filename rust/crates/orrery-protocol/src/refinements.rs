//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones.

use orrery_schema::Function;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[
    crate::coordinator::FUNCTIONS,
    crate::handshake::FUNCTIONS,
    crate::legacy_wire::FUNCTIONS,
    crate::peers::FUNCTIONS,
    crate::subscriptions::FUNCTIONS,
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
