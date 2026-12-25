//! `subscribe`, `unsubscribe` and the notifications a subscription produces: refinements of their
//! schemas, and where the socket is.

use orrery_js::json::Value;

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

pub const SINCE_NEEDS_A_RUN: &str = "'since' needs a 'runId': a cursor is a sequence number within one run";
