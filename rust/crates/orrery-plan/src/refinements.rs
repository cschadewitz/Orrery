//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_js::json::{Map, Value};
use orrery_schema::Function;
use orrery_schema::fields::field;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[OWN];

static OWN: &[Function] = &[Function::transform(
    "engine/src/plan/nodes.ts#PolicyOverridesSchema",
    "bdc87ca4efe8d8df",
    |value, _| {
        // An explicitly undefined override must not erase the plan's existing value.
        let given = |key: &&str| Some(((*key).to_owned(), field(&value, key)?.clone()));
        Value::Object(OVERRIDES.iter().filter_map(given).collect::<Map<_, _>>())
    },
)];

/// What a node may override, in the order it is written.
const OVERRIDES: [&str; 7] = [
    "strategy",
    "weights",
    "concurrency",
    "riskAppetite",
    "holdAboveAppetite",
    "mitigateFirst",
    "orderSoftDependencies",
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
