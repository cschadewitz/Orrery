//! What the schemas of packages/protocol/src/coordinator.ts check beyond their shape.

use orrery_schema::Function;
use serde_json::Value;

/// The functions those schemas call.
pub static FUNCTIONS: &[Function] = &[Function::is(
    "protocol/src/coordinator.ts#CoordinatorProposedViewSchema",
    "f2cac89fafd3cff1",
    proposed_view_names_its_revision,
)];

/// A revision names its view and expected revision; a new view names neither.
fn proposed_view_names_its_revision(proposed: &Value) -> bool {
    let named = proposed.get("viewId").is_some() && proposed.get("expectedRevision").is_some();
    (proposed.get("kind").and_then(Value::as_str) == Some("revision")) == named
}
