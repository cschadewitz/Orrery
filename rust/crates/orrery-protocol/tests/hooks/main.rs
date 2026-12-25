//! The hooks wire (docs/hooks.md, protocol 2.130 and later): the tests of
//! packages/protocol/test/hooks-*.test.ts, one module for each. What those ask of `actorForReader` and
//! `parseNotification`, which only clients call, is not here.

use orrery_base::Json;
use orrery_schema::Schema;

mod acts;
mod ask_notes;
mod tool_handlers;
mod views;

fn accepts(schema: &Schema, value: &Json) -> bool {
    schema.safe_parse(value).is_ok()
}

/// `value` with the fields of `more`.
fn with(value: &Json, more: Json) -> Json {
    let mut whole = value.as_object().unwrap().clone();
    whole.extend(more.as_object().unwrap().clone());
    Json::Object(whole)
}
