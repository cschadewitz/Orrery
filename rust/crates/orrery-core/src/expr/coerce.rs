//! Legacy JavaScript coercion used by workflow expressions and their executors.

use std::rc::Rc;

use super::value::JsValue;

/// `value` as JavaScript's `String(value)` writes it, arrays and objects included, unlike `str()`
/// and `json()`. Changing it would change workflow routing. Never use it to display an event.
pub fn coerce_workflow_string(value: &JsValue) -> Rc<str> {
    value.to_js_string()
}
