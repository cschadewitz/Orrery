//! What `remotes.enroll` refuses beyond the shape of its params. From packages/protocol/src/remotes.ts,
//! whose schemas are in `generated`.

use orrery_js::json::Value;
use orrery_schema::Function;

/// The last `refine` of a chain has the name without a number.
pub(crate) static FUNCTIONS: &[Function] = &[
    // Issuing a new credential cannot be combined with a saved one.
    Function::is(
        "protocol/src/remotes.ts#RemotesEnrollParamsSchema.3",
        "c83e9fd6e6ceb7d5",
        |params| !(params.get("credential").is_some() && params.get("rotate") == Some(&Value::Bool(true))),
    ),
    // Only a delegation credential can be pasted.
    Function::is(
        "protocol/src/remotes.ts#RemotesEnrollParamsSchema.2",
        "58830a0da66aeb55",
        |params| !(params.get("credential").is_some() && !for_delegation(params)),
    ),
    // A delegation credential does not expire.
    Function::is(
        "protocol/src/remotes.ts#RemotesEnrollParamsSchema",
        "d7fa145e6b276ea5",
        |params| !(params.get("expiresAt").is_some() && for_delegation(params)),
    ),
];

/// Whether the credential is for delegation, which is also what no purpose means.
fn for_delegation(params: &Value) -> bool {
    params.get("purpose").is_none_or(|purpose| purpose == "delegation")
}
