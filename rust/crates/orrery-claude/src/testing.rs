//! What the unit tests share.

use orrery_vectors::Answer;
use serde_json::Value;

/// A value the TypeScript returned, or `undefined`.
pub(crate) fn answer(value: Option<Value>) -> Answer {
    value.map_or_else(Answer::undefined, |value| {
        Answer::Output(orrery_js::json::stringify(&value))
    })
}
