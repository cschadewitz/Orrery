//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones. rust/schema-export/README.md says how to write one.

use orrery_js::json::Value;
use orrery_schema::Function;
use orrery_schema::fields::has;

use crate::principal::{Permission, UI_PERMISSIONS};

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[OWN];

static OWN: &[Function] = &[
    Function::transform(
        "daemon/src/auth/credentials.ts#CredentialRecordSchema",
        "a92d48150552577a",
        |names, _| match names {
            // A name of a later release is dropped, so its file still reads here.
            Value::Array(names) => Value::Array(names.into_iter().filter(is_ui_permission).collect()),
            other => other,
        },
    ),
    Function::is(
        "daemon/src/auth/principal.ts#SecretGrantSchema",
        "275e7ccb09339fca",
        |grant| has(grant, "purpose") == has(grant, "destination") && has(grant, "purpose") == has(grant, "source"),
    ),
];

fn is_ui_permission(name: &Value) -> bool {
    let name = name.as_str().and_then(Permission::parse);
    name.is_some_and(|name| UI_PERMISSIONS.contains(&name))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }
}
