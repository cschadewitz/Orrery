//! `subscribe`, `unsubscribe` and the notifications a subscription produces: refinements of their
//! schemas, and where the socket is.

use orrery_js::json::Value;
use orrery_schema::Function;

use crate::url_text::without_trailing_slashes;

pub use crate::generated::subscriptions::*;

/// The `http(s)://host:port` a client reads from turned into the socket URL beside it.
pub fn socket_url_for(http_url: &str) -> String {
    let socket = match http_url.strip_prefix("http") {
        Some(rest) => format!("ws{rest}"),
        None => http_url.to_owned(),
    };
    format!("{}{SOCKET_PATH}", without_trailing_slashes(&socket))
}

/// Refines `SubscribeParamsSchema`.
pub fn since_has_a_run(params: &Value) -> bool {
    params.get("since").is_none() || params.get("runId").is_some()
}

/// Refines `InputInvalidatedParamsSchema`.
fn invalidates_its_own_run(params: &Value) -> bool {
    params.get("runId") == params.get("target").and_then(|target| target.get("runId"))
}

pub static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/subscriptions.ts#InputInvalidatedParamsSchema",
        "b61a1678b36b3c00",
        invalidates_its_own_run,
    ),
    Function::is(
        "protocol/src/subscriptions.ts#SubscribeParamsSchema",
        "b0964336a464948a",
        since_has_a_run,
    ),
];
