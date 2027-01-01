//! Wire fields renamed with the product (0.9, the rename to Orrery). A daemon sends each renamed
//! field under both names, and a reader takes either. The old names go with the next protocol major.

use orrery_js::json::Value;
use orrery_schema::Function;

pub use crate::generated::legacy_wire::*;

/// `z.preprocess` of a result that holds the version: read it under its old name when a daemon from
/// before the rename sent only that.
pub fn reading_legacy_version(raw: Value) -> Value {
    let Value::Object(mut record) = raw else { return raw };
    if !record.contains_key(VERSION_FIELD)
        && let Some(version @ Value::String(_)) = record.get(LEGACY_VERSION_FIELD).cloned()
    {
        record.insert(VERSION_FIELD.to_owned(), version);
    }
    Value::Object(record)
}

pub static FUNCTIONS: &[Function] = &[Function::transform(
    "protocol/src/legacy-wire.ts#readingLegacyVersion",
    "3cba6a53d55edca8",
    |raw, _| reading_legacy_version(raw),
)];
