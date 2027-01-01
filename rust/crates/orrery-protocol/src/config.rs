//! The refinements of packages/protocol/src/config.ts.

use orrery_js::json::Value;

/// `ConfigEditPathSchema`: "unsafe configuration key".
pub fn refine_config_edit_path(path: &Value) -> bool {
    path.as_array().is_some_and(|path| {
        path.iter()
            .all(|key| !matches!(key.as_str(), Some("__proto__" | "prototype" | "constructor")))
    })
}

/// `ConfigEditIntentSchema`: "set requires an explicit value", "insert requires an explicit value".
pub fn refine_config_edit_value(edit: &Value) -> bool {
    edit.get("value").is_some()
}

/// `ConfigSetParamsSchema`: exactly one of `text`, `patch` and `edits`.
pub fn refine_config_set_one_write(params: &Value) -> bool {
    ["text", "patch", "edits"]
        .iter()
        .filter(|name| params.get(**name).is_some())
        .count()
        == 1
}

/// `ConfigSetParamsSchema`: "structured operations apply only to the config document".
pub fn refine_config_set_edits(params: &Value) -> bool {
    params.get("edits").is_none() || params.get("document").and_then(Value::as_str) == Some("config")
}
