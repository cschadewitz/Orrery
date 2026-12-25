//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_schema::Function;
use orrery_schema::fields::key_count;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[OWN];

static OWN: &[Function] = &[
    Function::is(
        "integrations/src/jev/node.ts#JevEvalNodeSchema",
        "ad4179a49a2452ba",
        |questions| key_count(questions) >= 1,
    ),
    Function::is(
        "integrations/src/jev/node.ts#JevQuestionSchema",
        "49ca8b12918fa966",
        |choices| (2..=255).contains(&key_count(choices)),
    ),
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
