//! Reading plain JSON values as the TypeScript does with `value?.field`.

use orrery_base::{Json, JsonObject};

/// `value?.[key]`, for a value that may not be an object.
pub(crate) fn get<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    value.as_object()?.get(key)
}

/// `value?.a?.b`.
pub(crate) fn path<'a>(value: &'a Json, keys: &[&str]) -> Option<&'a Json> {
    keys.iter().try_fold(value, |at, key| get(at, key))
}

/// The field, when it is a string.
pub(crate) fn text<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
    get(value, key)?.as_str()
}

/// The field of a map, when it is a string.
pub(crate) fn text_of<'a>(map: &'a JsonObject, key: &str) -> Option<&'a str> {
    map.get(key)?.as_str()
}

/// `const { [key]: _, ...rest } = map`: a copy without one field, the others in their order.
pub(crate) fn without(map: &JsonObject, key: &str) -> JsonObject {
    map.iter()
        .filter(|(name, _)| *name != key)
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// The object inside a value built with `json!({...})`.
pub(crate) fn object(value: Json) -> JsonObject {
    match value {
        Json::Object(map) => map,
        _ => JsonObject::new(),
    }
}
