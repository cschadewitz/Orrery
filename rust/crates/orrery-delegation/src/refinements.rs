//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_js::json::Value;
use orrery_schema::fields::{field, has, is_true, text};
use orrery_schema::{Function, Given};

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[OWN];

static OWN: &[Function] = &[
    Function::is_given(
        "daemon/src/delegation/enrollment.ts#coherent",
        "1ef75e687b15e727",
        names_its_own_file,
    ),
    Function::is(
        "daemon/src/delegation/enrollment.ts#coherent.2",
        "412a8f67cda5dd12",
        |record| {
            let issued = is_true(record, "issued");
            issued == has(record, "label") && (!issued || has(record, "tokenFile"))
        },
    ),
];

/// `purposeTokenFileName`: a credential generation's own file, beside its purpose's record.
fn names_its_own_file(record: &Value, given: &Given) -> bool {
    let purpose = given.value("purpose").as_str().unwrap_or_default();
    let (profile, credential) = (text(record, "profile"), text(record, "credentialId"));
    let own = match purpose {
        "delegation" => format!("{profile}.{credential}.token"),
        _ => format!("{profile}.{purpose}.{credential}.token"),
    };
    field(record, "tokenFile").is_none_or(|file| *file == own)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
