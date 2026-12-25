//! Tool call bodies as the event log keeps them.

use orrery_js::{json, string};
use orrery_model::{TOOL_BODY_MAX_CHARS, ToolCallBody};
use serde_json::Value;

/// True when `text` is a prefix of a longer body and `length` says how much longer.
pub fn tool_body_truncated(body: &ToolCallBody) -> bool {
    body.length > string::len(&body.text) as i64
}

/// Cap a tool call body for the log. Emitters call this; readers never do, so what is on disk is what
/// was decided at write time and replay is deterministic.
///
/// Nothing to store (absent, null or empty) is `None`, which is a tool call row with nothing to expand
/// rather than an empty one.
pub fn tool_call_body(value: Option<&Value>) -> Option<ToolCallBody> {
    tool_call_body_up_to(value, TOOL_BODY_MAX_CHARS as usize)
}

/// `tool_call_body` with a limit other than the log's.
pub fn tool_call_body_up_to(value: Option<&Value>, max: usize) -> Option<ToolCallBody> {
    let text = match value? {
        Value::Null => return None,
        Value::String(text) => text.clone(),
        value => json::stringify(value),
    };
    let length = string::len(&text);
    if length == 0 {
        return None;
    }
    let text = if length > max {
        string::slice(&text, 0, Some(max as isize))
    } else {
        text
    };
    Some(ToolCallBody {
        text,
        length: length as i64,
    })
}
