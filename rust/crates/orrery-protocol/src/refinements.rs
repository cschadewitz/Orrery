//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_schema::Function;

mod operator;
mod requests;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[
    crate::coordinator::FUNCTIONS,
    crate::dashboard::FUNCTIONS,
    crate::dashboard_files::FUNCTIONS,
    crate::dashboard_sessions::FUNCTIONS,
    crate::dashboard_signin::FUNCTIONS,
    crate::devices::FUNCTIONS,
    crate::files::FUNCTIONS,
    crate::handshake::FUNCTIONS,
    crate::host_resources::FUNCTIONS,
    crate::legacy_wire::FUNCTIONS,
    crate::mobile::FUNCTIONS,
    crate::one_off::FUNCTIONS,
    crate::peers::FUNCTIONS,
    crate::read_projections::FUNCTIONS,
    crate::remotes::FUNCTIONS,
    crate::subscriptions::FUNCTIONS,
    operator::FUNCTIONS,
    requests::FUNCTIONS,
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
