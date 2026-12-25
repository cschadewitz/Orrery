//! What the schemas of the records here ask of each field.

use orrery_base::{Json, JsonObject};
use orrery_js::regexp::RegExp;
use orrery_js::string;

/// `z.literal(1)`.
pub(crate) fn is_one(fields: &JsonObject, name: &str) -> bool {
    fields.get(name).and_then(Json::as_i64) == Some(1)
}

/// `z.string().min(1).max(max)`.
pub(crate) fn text(value: &Json, max: usize) -> Option<String> {
    let text = value.as_str()?;
    (1..=max)
        .contains(&string::code_point_len(text))
        .then(|| text.to_owned())
}

/// `z.string().regex(pattern)`.
pub(crate) fn matching(value: &Json, pattern: &RegExp) -> Option<String> {
    let text = value.as_str()?;
    pattern.test(text).then(|| text.to_owned())
}

/// `z.number().int().nonnegative()`.
pub(crate) fn count(value: &Json) -> Option<i64> {
    const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
    value.as_i64().filter(|number| (0..=MAX_SAFE_INTEGER).contains(number))
}

/// An `optional()` field: `Some(None)` where it is not there, `None` where what is there is wrong.
pub(crate) fn optional<T>(fields: &JsonObject, name: &str, read: impl FnOnce(&Json) -> Option<T>) -> Option<Option<T>> {
    match fields.get(name) {
        None => Some(None),
        Some(value) => read(value).map(Some),
    }
}
